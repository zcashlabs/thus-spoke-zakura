use super::*;
use std::io::{Read, Seek, SeekFrom, Write};

pub(super) const LOG_BUFFER_BYTES: usize = 8 * 1024;

impl Runtime {
    pub fn logs(
        &self,
        name: &InstanceName,
        service: Option<&str>,
        follow: bool,
        tail: Option<u64>,
        head: Option<u64>,
    ) -> Result<()> {
        if self.instance_dir(name).join("native.json").exists()
            || self
                .read_instance(name)
                .is_ok_and(|instance| instance.backend == Backend::Native)
        {
            return self.native_logs(name, service, follow, tail, head);
        }
        let service = service.unwrap_or("app");
        let container = format!("{}-{service}", prefix(name));
        if let Some(lines) = head {
            return print_log_head(&container, lines);
        }
        let args = logs_args(&container, follow, tail);
        stream_docker_logs(&args, follow)
    }
}

fn stream_docker_logs(args: &[String], follow: bool) -> Result<()> {
    let mut command = docker_cli();
    command.args(args);
    let status = if follow {
        let shutdown = Shutdown::install()?;
        let mut child = command.spawn().context("running Docker")?;
        let poll = LifecyclePolicy::default().poll;
        loop {
            if let Some(signal) = shutdown.received_signal() {
                // A signal sent to this PID alone does not reach the Docker client.
                stop_log_child(&mut child)?;
                return signal_hook::low_level::emulate_default_handler(signal)
                    .context("restoring Docker log interruption");
            }
            if let Some(status) = child.try_wait().context("checking docker logs")? {
                break status;
            }
            thread::sleep(poll);
        }
    } else {
        command.status().context("running Docker")?
    };
    if docker_logs_failed(&status) {
        bail!("docker {} failed", args.join(" "));
    }
    Ok(())
}

/// The reader closing the pipe is not a failed `docker logs`. The process is
/// killed by SIGPIPE, or it exits with the shell's `128 + SIGPIPE` status.
pub(super) fn docker_logs_failed(status: &std::process::ExitStatus) -> bool {
    !status.success() && !reader_closed(status)
}

fn reader_closed(status: &std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGPIPE) || status.code() == Some(128 + libc::SIGPIPE)
    }
    #[cfg(not(unix))]
    {
        // 128 + SIGPIPE. SIGPIPE is 13 on the Unix targets this launcher runs.
        status.code() == Some(141)
    }
}

pub(super) fn logs_args(container: &str, follow: bool, tail: Option<u64>) -> Vec<String> {
    let mut args = vec!["logs".to_owned()];
    if follow {
        args.push("--follow".to_owned());
    }
    if let Some(lines) = tail {
        args.extend(["--tail".to_owned(), lines.to_string()]);
    }
    args.push(container.to_owned());
    args
}

/// docker has no head option, so stream both of its output streams through
/// one pipe and stop the `docker logs` process once enough lines have been printed.
pub(super) fn print_log_head(container: &str, lines: u64) -> Result<()> {
    let (reader, writer) = std::io::pipe().context("creating log pipe")?;
    let mut child = Command::new("docker")
        .args(["logs", container])
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()
        .context("running Docker")?;
    let status = match copied_log_lines(copy_lines(
        BufReader::with_capacity(LOG_BUFFER_BYTES, reader),
        std::io::stdout().lock(),
        lines,
        LogOutput::Docker,
    )) {
        Ok(LogCopy::ReaderClosed) => {
            // stdout's reader is gone. Stop the producer and do not report it.
            stop_log_child(&mut child)?;
            return Ok(());
        }
        Ok(LogCopy::Printed(printed)) if printed == lines => stop_log_child(&mut child)?,
        Ok(LogCopy::Printed(_)) => child.wait()?,
        Err(error) => {
            stop_log_child(&mut child)
                .with_context(|| format!("copying Docker logs: {error:#}"))?;
            return Err(error);
        }
    };
    // a killed `docker logs` leaves no exit code, so only its own failures count
    if status.code().is_some_and(|code| code != 0) && docker_logs_failed(&status) {
        bail!("docker logs {container} failed");
    }
    Ok(())
}

#[derive(Debug)]
pub(super) enum LogCopy {
    Printed(u64),
    ReaderClosed,
}

/// `ReaderClosed` is a broken pipe on the way out. Other write errors still fail.
pub(super) fn copied_log_lines(result: std::io::Result<u64>) -> Result<LogCopy> {
    match result {
        Ok(printed) => Ok(LogCopy::Printed(printed)),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(LogCopy::ReaderClosed),
        Err(error) => Err(error.into()),
    }
}

fn stop_log_child(child: &mut Child) -> Result<ExitStatus> {
    if let Some(status) = child.try_wait().context("checking docker logs")? {
        return Ok(status);
    }
    let kill = child.kill();
    let policy = LifecyclePolicy::default();
    let deadline = Deadline::after(policy.startup_docker);
    loop {
        if let Some(status) = child.try_wait().context("waiting for docker logs")? {
            return Ok(status);
        }
        if deadline.expired() {
            kill.context("stopping docker logs")?;
            bail!("timed out waiting for docker logs to stop");
        }
        thread::sleep(policy.poll.min(deadline.remaining()));
    }
}

pub(super) enum LogOutput<'a> {
    Docker,
    Native(&'a Shutdown),
}

pub(super) fn copy_lines(
    mut reader: impl BufRead,
    mut out: impl Write,
    limit: u64,
    output: LogOutput<'_>,
) -> std::io::Result<u64> {
    let normalize_endings = matches!(output, LogOutput::Native(_));
    let mut copied = 0;
    let mut partial_line = false;
    let mut pending_cr = false;
    while copied < limit {
        if let LogOutput::Native(shutdown) = output
            && shutdown.try_interrupted()
        {
            break;
        }
        let chunk = match reader.fill_buf() {
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if chunk.is_empty() {
            if partial_line {
                if pending_cr {
                    out.write_all(b"\r")?;
                }
                if normalize_endings {
                    out.write_all(b"\n")?;
                }
                copied += 1;
            }
            break;
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let len = newline.map_or(chunk.len(), |idx| idx + 1);
        let data = &chunk[..len];
        if normalize_endings {
            // Native snapshots historically print CRLF as LF. Hold one byte if
            // the delimiter might span two buffers.
            if pending_cr && data != b"\n" {
                out.write_all(b"\r")?;
            }
            pending_cr = newline.is_none() && data.ends_with(b"\r");
            if let Some(prefix) = data.strip_suffix(b"\r\n") {
                out.write_all(prefix)?;
                out.write_all(b"\n")?;
            } else {
                out.write_all(&data[..len - usize::from(pending_cr)])?;
            }
        } else {
            out.write_all(data)?;
        }
        reader.consume(len);
        partial_line = newline.is_none();
        copied += u64::from(!partial_line);
    }
    out.flush()?;
    Ok(copied)
}

pub(super) fn tail_start(
    file: &mut File,
    end: u64,
    mut lines: u64,
    shutdown: &Shutdown,
) -> std::io::Result<Option<u64>> {
    debug_assert!(lines > 0);
    let mut buffer = [0; LOG_BUFFER_BYTES];
    // The last byte never separates two lines, even when it is a newline.
    let mut offset = end.saturating_sub(1);
    while offset > 0 {
        if shutdown.try_interrupted() {
            return Ok(None);
        }
        let len = offset.min(LOG_BUFFER_BYTES as u64) as usize;
        offset -= len as u64;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut buffer[..len])?;
        for (index, &byte) in buffer[..len].iter().enumerate().rev() {
            if byte == b'\n' {
                lines -= 1;
                if lines == 0 {
                    return Ok(Some(offset + index as u64 + 1));
                }
            }
        }
    }
    Ok(Some(0))
}
