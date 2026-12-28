//! `ths start --detach`: the ordinary foreground launcher, left running in the background.
//!
//! The background launcher keeps owning the environment, so `wait`, `status`, `stop` and
//! `reset` treat it like one started in another terminal, for both runtimes.
use super::*;
use std::{
    io::{Read, Write},
    os::unix::{
        fs::DirBuilderExt,
        process::{CommandExt, ExitStatusExt},
    },
};

const POLL: Duration = Duration::from_millis(50);

impl Runtime {
    /// Starts this command again without `--detach`, returns once it reports its endpoints,
    /// and forwards its diagnostics until then. A launcher that ends first has already
    /// cleaned up, and its exit code is returned.
    pub(crate) fn start_detached(&self, name: &InstanceName, json: bool) -> Result<u8> {
        let shutdown = Shutdown::install()?;
        let directory = self.root.join(".detached");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&directory)?;
        // Unique until ready: a second start of a running name must not touch its log.
        let id = uuid::Uuid::new_v4();
        let endpoints_path = directory.join(format!("{id}.json"));
        let log_path = directory.join(format!("{id}.log"));
        let mut launcher = Command::new(std::env::current_exe().context("finding ths")?);
        launcher
            .args(foreground_args(std::env::args_os().skip(1)))
            .stdin(Stdio::null())
            .stdout(File::create(&endpoints_path)?)
            .stderr(File::create(&log_path)?)
            // Ctrl+C and closing the terminal reach this command only.
            .process_group(0);
        let started = launcher
            .spawn()
            .context("starting the background launcher")
            .and_then(|mut child| {
                follow_until_ready(&mut child, &endpoints_path, &log_path, &shutdown)
            });
        let _ = fs::remove_file(&endpoints_path);
        match started {
            Ok(Started::Ready(endpoints)) => {
                fs::rename(&log_path, directory.join(format!("{name}.log")))?;
                if json {
                    println!("{}", serde_json::to_string(&endpoints)?);
                } else {
                    println!("{name} is ready 🌸\n{}", endpoint_lines(&endpoints));
                    println!(
                        "\nRunning in the background. Delete it with `ths --name {name} stop`."
                    );
                }
                Ok(0)
            }
            Ok(Started::Ended(status)) => {
                let _ = fs::remove_file(&log_path);
                if status.success() {
                    bail!("environment {name} was stopped before it was ready");
                }
                Ok(status
                    .code()
                    .or_else(|| status.signal().map(|signal| 128 + signal))
                    .and_then(|code| u8::try_from(code).ok())
                    .unwrap_or(1))
            }
            Err(error) => Err(error),
        }
    }
}

#[derive(Debug)]
enum Started {
    Ready(Endpoints),
    Ended(ExitStatus),
}

/// The same command in the foreground, reporting its endpoints as JSON.
fn foreground_args(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    let mut args: Vec<_> = args
        .filter(|arg| arg != "-d" && arg != "--detach")
        .collect();
    for flag in ["--no-open", "--json"] {
        if !args.iter().any(|arg| arg == flag) {
            args.push(flag.into());
        }
    }
    args
}

fn follow_until_ready(
    child: &mut Child,
    endpoints_path: &Path,
    log_path: &Path,
    shutdown: &Shutdown,
) -> Result<Started> {
    let mut log = File::open(log_path)?;
    let mut forwarded = false;
    loop {
        // Read before the log, so everything an ended launcher wrote is forwarded.
        let ended = child.try_wait()?;
        forward(&mut log)?;
        if let Some(status) = ended {
            return Ok(Started::Ended(status));
        }
        // A partly written document does not parse yet.
        if let Ok(endpoints) = serde_json::from_slice(&fs::read(endpoints_path)?) {
            return Ok(Started::Ready(endpoints));
        }
        if !forwarded && let Some(signal) = shutdown.received_signal() {
            // The launcher deletes what it started, then exits.
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(child.id() as i32),
                nix::sys::signal::Signal::try_from(signal)?,
            )
            .context("interrupting the background launcher")?;
            forwarded = true;
        }
        thread::sleep(POLL);
    }
}

fn forward(log: &mut File) -> Result<()> {
    let mut bytes = Vec::new();
    log.read_to_end(&mut bytes)?;
    std::io::stderr().write_all(&bytes)?;
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/runtime/detach_tests.rs"]
mod tests;
