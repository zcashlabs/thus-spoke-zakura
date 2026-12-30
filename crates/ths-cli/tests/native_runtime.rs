#![cfg(unix)]
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicU16, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
/// `start` uses fixed ports, so every native start in this binary gets its own offset.
fn port_offset() -> String {
    static NEXT: AtomicU16 = AtomicU16::new(1000);
    NEXT.fetch_add(10, Ordering::Relaxed).to_string()
}
fn fixture_binary() -> &'static Path {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("ths-native-fixture-{}", std::process::id()));
        assert!(
            Command::new("rustc")
                .arg("--edition=2024")
                .arg(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/native_service.rs"
                ))
                .arg("-o")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        path
    })
}
struct Fixture {
    temp: TempDir,
}
impl Fixture {
    fn new(mode: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Self {
            temp: tempfile::tempdir().unwrap(),
        };
        let root = fixture.temp.path();
        fs::create_dir(root.join("bin")).unwrap();
        fs::create_dir(root.join("web")).unwrap();
        fs::write(root.join("web/index.html"), "native").unwrap();
        for service in ["ztreamerd", "ths-server"] {
            let file = root.join("bin").join(service);
            fs::write(
                &file,
                format!(
                    "#!/bin/sh\nexec '{}' '{}' '{}' \"$@\"\n",
                    fixture_binary().display(),
                    service,
                    mode
                ),
            )
            .unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let target = format!(
            "{}-{}",
            std::env::consts::ARCH,
            if cfg!(target_os = "macos") {
                "apple-darwin"
            } else {
                "unknown-linux-gnu"
            }
        );
        fs::write(root.join("manifest.json"),serde_json::to_vec(&serde_json::json!({"format":1,"ths_version":env!("CARGO_PKG_VERSION"),"target":target,"ztreamer_commit":"121360607b4a5a15a5bfff57fd558a1f10d9a80e"})).unwrap()).unwrap();
        fixture
    }
    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ths"));
        cmd.env("HOME", self.temp.path())
            .env("XDG_CONFIG_HOME", self.temp.path().join("config-home"))
            .env("HTTP_PROXY", "http://foreign.invalid:1")
            .env("ZEBRA_CONFIG", "foreign")
            // Release builds check for updates on human-readable `start`.
            .env("THS_RELEASE_API_URL", "http://127.0.0.1:9/")
            .arg("--name")
            .arg(name);
        cmd
    }
    fn run(&self, name: &str, args: &[&str]) -> std::process::Output {
        self.command(name)
            .arg("run")
            .arg("--runtime-dir")
            .arg(self.temp.path())
            .args(["--timeout", "8", "--"])
            .args(args)
            .output()
            .unwrap()
    }
    fn state(&self, name: &str) -> PathBuf {
        let output = self
            .command(name)
            .args(["--json", "doctor", "--runtime-dir"])
            .arg(self.temp.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        Path::new(doctor["config_dir"].as_str().unwrap()).join(name)
    }
    fn start(&self, name: &str) -> (Child, serde_json::Value) {
        self.start_with_args(name, &[])
    }
    fn start_free(&self, name: &str) -> (Child, serde_json::Value) {
        let mut child = self
            .command(name)
            .args([
                "--json",
                "start",
                "--free-ports",
                "--no-open",
                "--timeout",
                "8",
                "--runtime-dir",
            ])
            .arg(self.temp.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let endpoint =
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("startup failed: {line:?}"));
        (child, endpoint)
    }
    fn start_with_args(&self, name: &str, args: &[&str]) -> (Child, serde_json::Value) {
        let mut child = self
            .command(name)
            .args([
                "--json",
                "start",
                "--port-offset",
                &port_offset(),
                "--no-open",
                "--timeout",
                "8",
                "--runtime-dir",
            ])
            .arg(self.temp.path())
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let endpoint =
            serde_json::from_str(&line).unwrap_or_else(|_| panic!("startup failed: {line:?}"));
        (child, endpoint)
    }
}
fn wait(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "child did not stop");
        thread::sleep(Duration::from_millis(30));
    }
}
#[test]
fn native_run_preserves_exit_codes_and_environment() {
    let fixture = Fixture::new("normal");
    let output=fixture.run("native-success",&["/bin/sh","-c","test \"$THS_NETWORK\" = regtest && test \"$THS_LIGHTWALLETD_TLS\" = false && test -n \"$THS_API_URL\" && echo child-output"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"child-output\n");
    let output = fixture.run("native-failure", &["/bin/sh", "-c", "exit 23"]);
    assert_eq!(
        output.status.code(),
        Some(23),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn native_start_forwards_upgrade_heights_and_run_uses_height_one() {
    let fixture = Fixture::new("normal");
    let (mut owner, _) = fixture.start_with_args("late-nu7", &["--nu7-height", "150"]);
    let height = fs::read_to_string(fixture.state("late-nu7").join("nu7-height")).unwrap();
    let nu8 = fs::read_to_string(fixture.state("late-nu7").join("nu8-height")).unwrap();
    let stopped = fixture.command("late-nu7").arg("stop").output().unwrap();
    assert!(wait(&mut owner).success());
    assert!(stopped.status.success());
    assert_eq!(height, "150");
    // Without `--nu8-height`, the server's `init` activates NU8 with NU7.
    assert_eq!(nu8, "default");

    let (mut owner, _) =
        fixture.start_with_args("late-nu8", &["--nu7-height", "150", "--nu8-height", "200"]);
    let nu8 = fs::read_to_string(fixture.state("late-nu8").join("nu8-height")).unwrap();
    let stopped = fixture.command("late-nu8").arg("stop").output().unwrap();
    assert!(wait(&mut owner).success());
    assert!(stopped.status.success());
    assert_eq!(nu8, "200");

    let state = fixture.state("default-nu7");
    let output = fixture.run(
        "default-nu7",
        &[
            "/bin/sh",
            "-c",
            "test \"$(cat \"$1/nu7-height\")\" = 1 && test \"$(cat \"$1/nu8-height\")\" = default",
            "sh",
            state.to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn native_run_reports_a_signaled_child_as_failure() {
    let fixture = Fixture::new("normal");
    let output = fixture.run("signaled-child", &["/bin/sh", "-c", "kill -TERM $$"]);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn native_fixture_waits_for_the_complete_http_request_line() {
    use std::io::Write;
    let fixture = Fixture::new("normal");
    let (mut owner, endpoints) = fixture.start("split-request");
    let url = reqwest::Url::parse(endpoints["dashboard"].as_str().unwrap()).unwrap();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", url.port().unwrap())).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    stream.write_all(b"GET /api/v1/act").unwrap();
    let premature = stream.peek(&mut [0]);
    let mut response = String::new();
    if premature.is_err() {
        stream
            .write_all(b"ivity HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream.read_to_string(&mut response).unwrap();
    }
    drop(stream);
    let stopped = fixture
        .command("split-request")
        .arg("stop")
        .output()
        .unwrap();
    let exit = wait(&mut owner);
    assert!(stopped.status.success());
    assert!(exit.success());
    assert!(
        matches!(premature, Err(ref error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)),
        "fixture responded before receiving the request path: {premature:?}"
    );
    assert!(response.ends_with("\r\n\r\n[]"), "{response}");
}

#[test]
fn native_stop_does_not_report_an_unfinished_run_as_success() {
    let fixture = Fixture::new("normal");
    let marker = fixture.temp.path().join("child-started");
    let mut child = fixture
        .command("stopped-run")
        .args(["run", "--runtime-dir"])
        .arg(fixture.temp.path())
        .args([
            "--timeout",
            "8",
            "--",
            "/bin/sh",
            "-c",
            "touch \"$1\"; exec sleep 300",
            "sh",
        ])
        .arg(&marker)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let stopped = fixture.command("stopped-run").arg("stop").output().unwrap();
    let exit = wait(&mut child);
    assert!(marker.exists(), "application never started");
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_eq!(
        exit.code(),
        Some(1),
        "stopping an unfinished run must fail the test"
    );
    assert!(!fixture.state("stopped-run").exists());
}

#[test]
fn native_run_forwards_each_shutdown_signal_to_the_application() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
        let fixture = Fixture::new("normal");
        let marker = fixture.temp.path().join("signal");
        let mut child = fixture.command("signal-run")
            .args(["run", "--runtime-dir"])
            .arg(fixture.temp.path())
            .args(["--timeout", "8", "--", "/bin/sh", "-c",
                "trap 'echo INT > \"$1\"; exit 0' INT; trap 'echo TERM > \"$1\"; exit 0' TERM; trap 'echo HUP > \"$1\"; exit 0' HUP; echo ready > \"$1\"; while :; do sleep 0.1; done", "sh"])
            .arg(&marker).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        kill(Pid::from_raw(child.id() as i32), signal).unwrap();
        let exit = wait(&mut child);
        assert_eq!(exit.code(), Some(1));
        let expected = match signal {
            Signal::SIGINT => "INT\n",
            Signal::SIGTERM => "TERM\n",
            _ => "HUP\n",
        };
        assert_eq!(fs::read_to_string(marker).unwrap(), expected);
        assert!(!fixture.state("signal-run").exists());
    }
}

#[test]
fn native_activity_watch_avoids_docker_and_ends_when_its_instance_is_replaced() {
    use std::os::unix::fs::PermissionsExt;
    for name in ["activity-ok", "activity-error"] {
        let fixture = Fixture::new("normal");
        let (mut owner, _) = fixture.start(name);
        let docker = fixture.temp.path().join("bin/docker");
        let invoked = fixture.temp.path().join("docker-invoked");
        fs::write(
            &docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$DOCKER_MARKER\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        let stdout = fixture.temp.path().join("watch.stdout");
        let stderr = fixture.temp.path().join("watch.stderr");
        let mut watcher = fixture
            .command(name)
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin",
                    fixture.temp.path().join("bin").display()
                ),
            )
            .env("DOCKER_MARKER", &invoked)
            .args(["--json", "wallet", "activity", "--watch"])
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        let response = if name == "activity-ok" {
            &stdout
        } else {
            &stderr
        };
        let deadline = Instant::now() + Duration::from_secs(8);
        while fs::metadata(response).unwrap().len() == 0 && Instant::now() < deadline {
            if watcher.try_wait().unwrap().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let observed = fs::read_to_string(response).unwrap();
        let stop = fixture.command(name).arg("stop").output().unwrap();
        let owner_exit = wait(&mut owner);
        let (mut replacement, _) = fixture.start(name);
        let deadline = Instant::now() + Duration::from_secs(5);
        while watcher.try_wait().unwrap().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if watcher.try_wait().unwrap().is_none() {
            nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(watcher.id() as i32),
                nix::sys::signal::Signal::SIGINT,
            )
            .unwrap();
        }
        let watch_exit = wait(&mut watcher);
        let replacement_status = fixture
            .command(name)
            .args(["--json", "status"])
            .output()
            .unwrap();
        let replacement_stop = fixture.command(name).arg("stop").output().unwrap();
        let replacement_exit = wait(&mut replacement);
        assert!(stop.status.success());
        assert!(owner_exit.success());
        assert!(
            !watch_exit.success(),
            "watch must detect replacement of the original instance"
        );
        assert!(replacement_status.status.success());
        assert!(replacement_stop.status.success());
        assert!(replacement_exit.success());
        assert!(
            !observed.is_empty(),
            "{name}: watch did not produce a snapshot or error; stderr: {}",
            fs::read_to_string(&stderr).unwrap()
        );
        if name == "activity-ok" {
            assert_eq!(observed, "[]\n");
        } else {
            assert!(
                observed.contains("Watching activity-error") && observed.contains("unreachable"),
                "{observed}"
            );
        }
        assert!(
            !invoked.exists(),
            "native watch called Docker: {}",
            fs::read_to_string(&invoked).unwrap_or_default()
        );
    }
}
#[test]
fn native_rejects_bad_identity_genesis_and_initializer_failure() {
    for (mode, expected) in [
        ("wrong-identity", "identity"),
        ("wrong-genesis", "genesis"),
        ("init-fail", "initializer"),
    ] {
        let fixture = Fixture::new(mode);
        let output = fixture.run("bad-service", &["/usr/bin/true"]);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
#[test]
fn native_start_stop_status_and_concurrent_instances_without_docker() {
    let fixture = Fixture::new("normal");
    let (mut a, ae) = fixture.start("native-a");
    let (mut b, be) = fixture.start("native-b");
    assert_ne!(ae["rpc"], be["rpc"]);
    for name in ["native-a", "native-b"] {
        let output = fixture
            .command(name)
            .args(["--json", "status"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output = fixture
            .command(name)
            .args(["--json", "endpoints"])
            .output()
            .unwrap();
        assert!(output.status.success());
    }
    let output = fixture.command("native-a").arg("stop").output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(wait(&mut a).success());
    assert!(b.try_wait().unwrap().is_none());
    assert!(
        fixture
            .command("native-b")
            .args(["reset", "--force"])
            .status()
            .unwrap()
            .success()
    );
    assert!(wait(&mut b).success());
}
/// `--free-ports` must let two starts share a machine without `--port-offset`, as `run` does.
#[test]
fn native_start_takes_free_ports_for_concurrent_instances() {
    let fixture = Fixture::new("normal");
    // Hold the dashboard default for both startups, as a running `default` instance would, so a
    // start that ignored `--free-ports` could not come up. A process that already holds it is
    // equivalent, and a free port may legitimately equal a released default, so the starts are
    // judged on their own endpoints rather than on the defaults being absent.
    let default_dashboard = std::net::TcpListener::bind(("127.0.0.1", 32_805)).ok();
    let (mut a, ae) = fixture.start_free("free-a");
    let (mut b, be) = fixture.start_free("free-b");
    drop(default_dashboard);
    for key in ["dashboard", "rpc", "lightwalletd", "p2p"] {
        assert_ne!(ae[key], be[key], "free-port starts shared the {key} port");
    }
    for (name, expected) in [("free-a", &ae), ("free-b", &be)] {
        let status = fixture
            .command(name)
            .args(["--json", "status"])
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let recorded = fixture
            .command(name)
            .args(["--json", "endpoints"])
            .output()
            .unwrap();
        assert!(recorded.status.success());
        let recorded: serde_json::Value = serde_json::from_slice(&recorded.stdout).unwrap();
        assert_eq!(
            &recorded, expected,
            "{name} did not record its allocated ports"
        );
    }
    for (name, owner) in [("free-a", &mut a), ("free-b", &mut b)] {
        assert!(
            fixture
                .command(name)
                .arg("stop")
                .output()
                .unwrap()
                .status
                .success(),
            "stopping {name} failed"
        );
        assert!(wait(owner).success(), "{name} did not exit cleanly");
    }
}

#[test]
fn native_browser_failure_keeps_environment_running_until_stop() {
    use std::os::unix::fs::PermissionsExt;
    for mode in ["missing", "failed"] {
        let fixture = Fixture::new("normal");
        let name = "browser-failure";
        let opener_dir = fixture.temp.path().join("opener");
        fs::create_dir(&opener_dir).unwrap();
        if mode == "failed" {
            let opener = opener_dir.join(if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            });
            fs::write(&opener, "#!/bin/sh\necho opener-output\nexit 7\n").unwrap();
            fs::set_permissions(opener, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let stderr_path = fixture.temp.path().join("launcher-stderr");
        let mut child = fixture
            .command(name)
            .env("PATH", &opener_dir)
            .args([
                "--json",
                "start",
                "--port-offset",
                &port_offset(),
                "--timeout",
                "8",
                "--runtime-dir",
            ])
            .arg(fixture.temp.path())
            .stdout(Stdio::piped())
            .stderr(fs::File::create(&stderr_path).unwrap())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut output = String::new();
        stdout.read_line(&mut output).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let warning = loop {
            let stderr = fs::read_to_string(&stderr_path).unwrap();
            if stderr.contains("could not open the dashboard automatically") {
                break true;
            }
            if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(20));
        };
        let running = child.try_wait().unwrap().is_none();
        let status = fixture
            .command(name)
            .args(["--json", "status"])
            .output()
            .unwrap();
        let stopped = fixture.command(name).arg("stop").output().unwrap();
        let exit = wait(&mut child);
        stdout.read_to_string(&mut output).unwrap();
        let stderr = fs::read_to_string(&stderr_path).unwrap();

        assert!(
            running,
            "{mode} browser opener stopped the environment: {stderr}"
        );
        assert!(
            warning,
            "{mode} browser opener failure was not reported: {stderr}"
        );
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(
            stopped.status.success(),
            "{}",
            String::from_utf8_lossy(&stopped.stderr)
        );
        assert!(exit.success(), "{mode}: {exit}: {stderr}");
        let endpoints: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(endpoints["network"], "regtest");
        assert!(
            !fixture
                .command(name)
                .arg("endpoints")
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

#[test]
fn native_initialization_and_slow_http_have_absolute_deadlines() {
    for mode in ["init-hang", "drip"] {
        let fixture = Fixture::new(mode);
        let start = Instant::now();
        let output = fixture
            .command("deadline")
            .args([
                "start",
                "--port-offset",
                &port_offset(),
                "--no-open",
                "--timeout",
                "1",
                "--runtime-dir",
            ])
            .arg(fixture.temp.path())
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            start.elapsed() < Duration::from_secs(7),
            "{mode}: {:?}",
            start.elapsed()
        );
    }
}

#[test]
fn native_never_adopts_a_foreign_listener() {
    let fixture = Fixture::new("foreign-listener");
    let output = fixture
        .command("foreign-listener")
        .args([
            "start",
            "--port-offset",
            &port_offset(),
            "--no-open",
            "--timeout",
            "1",
            "--runtime-dir",
        ])
        .arg(fixture.temp.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("timed out"));
}
#[test]
fn native_cleans_initializer_and_application_descendants() {
    let fixture = Fixture::new("init-descendant");
    let pidfile = fixture.temp.path().join("application-descendant");
    let script = format!("sleep 300 & echo $! > '{}'", pidfile.display());
    let output = fixture.run("descendants", &["/bin/sh", "-c", &script]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pid: i32 = fs::read_to_string(pidfile).unwrap().trim().parse().unwrap();
    assert!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err());
}
#[test]
fn native_service_exit_stops_application() {
    let fixture = Fixture::new("service-fail");
    let start = Instant::now();
    let output = fixture.run("service-failure", &["/bin/sleep", "30"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("app exited"));
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn native_interrupted_startup_removes_state_and_allows_the_same_name() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
        let fixture = Fixture::new("init-hang");
        let state = fixture.state("cancel-start");
        let mut child = fixture
            .command("cancel-start")
            .args([
                "start",
                "--port-offset",
                &port_offset(),
                "--no-open",
                "--timeout",
                "30",
                "--runtime-dir",
            ])
            .arg(fixture.temp.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !state.join("init.pid").exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "startup exited before initialization"
            );
            assert!(Instant::now() < deadline, "initializer did not start");
            thread::sleep(Duration::from_millis(20));
        }
        let pid = fs::read_to_string(state.join("init.pid"))
            .unwrap()
            .parse::<i32>()
            .unwrap();
        kill(Pid::from_raw(child.id() as i32), signal).unwrap();
        let exit = wait(&mut child);
        let stopped = kill(Pid::from_raw(pid), None) == Err(nix::errno::Errno::ESRCH);
        if !stopped {
            // Stop this fixture's group even when testing the old unhandled-HUP bug.
            nix::sys::signal::killpg(Pid::from_raw(pid), Signal::SIGTERM).unwrap();
        }
        assert!(!exit.success());
        assert!(stopped, "{signal}: initializer survived launcher exit");
        assert!(
            !state.exists(),
            "{signal}: interrupted startup retained its instance"
        );

        let server = fixture.temp.path().join("bin/ths-server");
        let script = fs::read_to_string(&server)
            .unwrap()
            .replace("'init-hang'", "'normal'");
        fs::write(server, script).unwrap();
        let output = fixture.run("cancel-start", &["/usr/bin/true"]);
        assert!(
            output.status.success(),
            "{signal}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!state.exists());
    }
}

#[test]
fn native_hangup_stops_services_removes_state_and_preserves_another_instance() {
    use nix::{
        sys::signal::{Signal, kill, killpg},
        unistd::Pid,
    };
    let fixture = Fixture::new("normal");
    let (mut child, endpoints) = fixture.start("hangup");
    let (mut other, _) = fixture.start("survivor");
    let state = fixture.state("hangup");
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(state.join("native.json")).unwrap()).unwrap();
    let pids: Vec<Pid> = record["pids"]
        .as_object()
        .unwrap()
        .values()
        .map(|pid| Pid::from_raw(pid.as_i64().unwrap() as i32))
        .collect();
    kill(Pid::from_raw(child.id() as i32), Signal::SIGHUP).unwrap();
    let exit = wait(&mut child);
    let remaining: Vec<_> = pids
        .into_iter()
        .filter(|pid| kill(*pid, None) != Err(nix::errno::Errno::ESRCH))
        .collect();
    let listeners_closed = ["dashboard", "rpc", "lightwalletd"].into_iter().all(|key| {
        let url = reqwest::Url::parse(endpoints[key].as_str().unwrap()).unwrap();
        std::net::TcpStream::connect(("127.0.0.1", url.port().unwrap())).is_err()
    });
    // The regression must also clean up if the launcher still exits without a handler.
    for pid in &remaining {
        killpg(*pid, Signal::SIGTERM).unwrap();
    }
    let other_running = fixture
        .command("survivor")
        .args(["--json", "status"])
        .output()
        .unwrap();
    let other_stop = fixture.command("survivor").arg("stop").output().unwrap();
    let other_exit = wait(&mut other);

    assert_eq!(exit.code(), Some(129));
    assert!(
        remaining.is_empty(),
        "native services survived SIGHUP: {remaining:?}"
    );
    assert!(
        listeners_closed,
        "native listeners remained open after SIGHUP"
    );
    assert!(!state.exists());
    assert!(other_running.status.success());
    assert!(other_stop.status.success());
    assert!(other_exit.success());
    assert!(fixture.run("hangup", &["/usr/bin/true"]).status.success());
}

#[test]
fn native_stale_state_never_signals_persisted_pids_or_deletes_data() {
    let fixture = Fixture::new("init-fail");
    assert!(!fixture.run("stale", &["/usr/bin/true"]).status.success());
    let output = fixture
        .command("stale")
        .args(["--json", "doctor", "--runtime-dir"])
        .arg(fixture.temp.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let state = Path::new(doctor["config_dir"].as_str().unwrap()).join("stale");
    fs::write(
        state.join("native.json"),
        serde_json::to_vec(
            &serde_json::json!({"cleaned": false,"pids":{"app":std::process::id()}}),
        )
        .unwrap(),
    )
    .unwrap();
    let output = fixture.command("stale").arg("stop").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("refusing to signal persisted PIDs"));
    assert!(state.exists());
    // Even corrupt main metadata cannot send native recovery into Docker deletion.
    fs::write(state.join("instance.json"), b"invalid").unwrap();
    assert!(
        !fixture
            .command("stale")
            .arg("stop")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(state.exists());
}

#[test]
fn native_name_collision_preserves_the_existing_owner() {
    let fixture = Fixture::new("normal");
    let (mut child, _) = fixture.start("collision");
    let output = fixture.run("collision", &["/usr/bin/true"]);
    assert!(!output.status.success());
    assert!(child.try_wait().unwrap().is_none());
    assert!(
        fixture
            .command("collision")
            .arg("stop")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(wait(&mut child).success());
}

#[test]
fn docker_start_and_run_cannot_delete_abandoned_native_state() {
    use std::os::unix::fs::PermissionsExt;
    for mode in ["start", "run"] {
        let fixture = Fixture::new("init-fail");
        assert!(
            !fixture
                .run("abandoned", &["/usr/bin/true"])
                .status
                .success()
        );
        let output = fixture
            .command("abandoned")
            .args(["--json", "doctor", "--runtime-dir"])
            .arg(fixture.temp.path())
            .output()
            .unwrap();
        let doctor: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let state = Path::new(doctor["config_dir"].as_str().unwrap()).join("abandoned");
        fs::write(state.join("native.json"), br#"{"cleaned":false,"pids":{}}"#).unwrap();
        fs::write(state.join("wallet/keep"), "wallet data").unwrap();
        let docker = fixture.temp.path().join("docker");
        fs::write(&docker, "#!/bin/sh\ncase \"$1 $2\" in\n'version --format') echo fixture;;\n'image inspect'|'container ls'|'network ls'|'volume ls') exit 0;;\n*) exit 1;;\nesac\n").unwrap();
        fs::set_permissions(docker, fs::Permissions::from_mode(0o755)).unwrap();
        let mut command = fixture.command("abandoned");
        command.env(
            "PATH",
            format!("{}:/usr/bin:/bin", fixture.temp.path().display()),
        );
        if mode == "start" {
            command.args(["--json", "start", "--docker", "--no-open"]);
        } else {
            command.args(["run", "--docker", "--", "/usr/bin/true"]);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert_eq!(
            fs::read_to_string(state.join("wallet/keep"))
                .ok()
                .as_deref(),
            Some("wallet data"),
            "Docker {mode} removed native state: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// `output` waits for end of file, so these also prove the background launcher holds neither
/// pipe: `$(ths start --detach)` must return.
fn start_detached(fixture: &Fixture, name: &str, json: bool) -> std::process::Output {
    let mut command = fixture.command(name);
    if json {
        command.arg("--json");
    }
    command
        .args(["start", "-d", "--free-ports", "--timeout", "8"])
        .arg("--runtime-dir")
        .arg(fixture.temp.path())
        .output()
        .unwrap()
}

#[test]
fn detached_start_returns_once_ready_and_stop_deletes_it() {
    let fixture = Fixture::new("normal");
    let name = "detached";
    let started = start_detached(&fixture, name, true);
    let stderr = String::from_utf8_lossy(&started.stderr).into_owned();
    let again = start_detached(&fixture, name, false);
    let status = fixture
        .command(name)
        .args(["--json", "status"])
        .output()
        .unwrap();
    let stopped = fixture.command(name).arg("stop").output().unwrap();

    assert!(started.status.success(), "{stderr}");
    let endpoints: serde_json::Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(endpoints["network"], "regtest");
    assert!(!again.status.success(), "a second start took the same name");
    assert!(!again.stderr.is_empty(), "a refused start gave no reason");
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stdout)
    );
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert!(!fixture.state(name).exists());
}

#[test]
fn detached_start_prints_how_to_delete_it() {
    let fixture = Fixture::new("normal");
    let started = start_detached(&fixture, "human", false);
    let stopped = fixture.command("human").arg("stop").output().unwrap();
    let stdout = String::from_utf8_lossy(&started.stdout);
    assert!(started.status.success());
    assert!(stdout.contains("human is ready"), "{stdout}");
    assert!(stdout.contains("ths --name human stop"), "{stdout}");
    assert!(stopped.status.success());
}

#[test]
fn detached_start_reports_a_failed_startup() {
    let fixture = Fixture::new("init-fail");
    let started = start_detached(&fixture, "failed", true);
    let stderr = String::from_utf8_lossy(&started.stderr);
    assert!(!started.status.success());
    assert!(started.stdout.is_empty());
    assert!(stderr.contains("initializer exited with"), "{stderr}");
}

#[test]
fn interrupting_a_detached_start_before_ready_deletes_it() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    let fixture = Fixture::new("init-hang");
    let name = "interrupted";
    let mut child = fixture
        .command(name)
        .args(["start", "--detach", "--free-ports", "--timeout", "60"])
        .arg("--runtime-dir")
        .arg(fixture.temp.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let state = fixture.state(name);
    let deadline = Instant::now() + Duration::from_secs(10);
    while !state.join("logs/init.log").exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    kill(Pid::from_raw(child.id() as i32), Signal::SIGINT).unwrap();
    let exit = wait(&mut child);
    assert!(!exit.success(), "an interrupted start reported success");
    assert!(!state.exists(), "an interrupted start left its environment");
}
