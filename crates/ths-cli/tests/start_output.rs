#![cfg(unix)]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    process::{Child, Command, Stdio},
    sync::Arc,
    sync::{
        atomic::{AtomicBool, AtomicU16, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

static NEXT_PORT_OFFSET: AtomicU16 = AtomicU16::new(20_000);

fn next_port_offset(offsets: &AtomicU16) -> u16 {
    loop {
        let offset = offsets.fetch_add(10, Ordering::Relaxed);
        assert!(offset <= 32_730, "no free port set for the startup fixture");
        // Startup checks all four ports before the fake readiness servers bind.
        let listeners: std::io::Result<Vec<_>> = [32_805, 18_232, 18_233, 9_067]
            .into_iter()
            .map(|port| TcpListener::bind(("127.0.0.1", port + offset)))
            .collect();
        match listeners {
            Ok(_) => return offset,
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(error) => panic!("checking startup fixture ports at offset {offset}: {error}"),
        }
    }
}

#[test]
fn fixture_skips_each_occupied_published_port() {
    let offsets = AtomicU16::new(30_000);
    for port in [32_805, 18_232, 18_233, 9_067] {
        let (offset, listener) = loop {
            let offset = next_port_offset(&offsets);
            if let Ok(listener) = TcpListener::bind(("127.0.0.1", port + offset)) {
                break (offset, listener);
            }
        };
        offsets.store(offset, Ordering::Relaxed);
        let selected = next_port_offset(&offsets);
        assert_ne!(
            selected,
            offset,
            "fixture selected occupied port {}",
            listener.local_addr().unwrap()
        );
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    name: String,
    port_offset: u16,
    stop_server: Arc<std::sync::atomic::AtomicBool>,
    server: Option<thread::JoinHandle<()>>,
}

impl Fixture {
    fn new() -> Self {
        Self::build(true)
    }

    /// No launcher-triggered service: the test binds the ports it assigns to its instances.
    fn without_server() -> Self {
        Self::build(false)
    }

    fn build(serve: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let port_offset = next_port_offset(&NEXT_PORT_OFFSET);
        let commands_path = directory.path().join("commands");
        let stop_server = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_stop = Arc::clone(&stop_server);
        let server = serve.then(|| {
            thread::spawn(move || {
                while !server_stop.load(Ordering::Relaxed)
                    && !fs::read_to_string(&commands_path)
                        .is_ok_and(|commands| commands.contains("start -a"))
                {
                    thread::sleep(Duration::from_millis(5));
                }
                if server_stop.load(Ordering::Relaxed) {
                    return;
                }
                let listeners = [
                    TcpListener::bind(("127.0.0.1", 18_232 + port_offset)).unwrap(),
                    TcpListener::bind(("127.0.0.1", 32_805 + port_offset)).unwrap(),
                ];
                for listener in &listeners {
                    listener.set_nonblocking(true).unwrap();
                }
                accept_ready(&listeners, &server_stop);
            })
        });
        for (name, script) in [
            ("docker", include_str!("fixtures/docker.sh")),
            ("curl", include_str!("fixtures/curl.sh")),
        ] {
            let path = directory.path().join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self {
            directory,
            name: format!("output-{}", uuid::Uuid::new_v4().simple()),
            port_offset,
            stop_server,
            server,
        }
    }

    fn start(&self, json: bool, fail_init: bool, deleted_elsewhere: bool) -> Child {
        let mut command = self.command();
        if json {
            command.arg("--json");
        }
        // Each subprocess gets its own configuration and fake executables.
        // No real Docker resources are touched by these lifecycle tests.
        command
            .args([
                "--name",
                &self.name,
                "start",
                "--docker",
                "--no-open",
                "--port-offset",
                &self.port_offset.to_string(),
            ])
            .env("THS_TEST_FAIL_INIT", if fail_init { "1" } else { "0" })
            .env(
                "THS_TEST_DELETE_ELSEWHERE",
                if deleted_elsewhere { "1" } else { "0" },
            )
            .spawn()
            .unwrap()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ths"));
        command
            .env("HOME", self.directory.path())
            .env("XDG_CONFIG_HOME", self.directory.path())
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.directory.path().display()),
            )
            .env("THS_TEST_STATE", self.directory.path().join("state"))
            .env("THS_TEST_COMMANDS", self.directory.path().join("commands"))
            .env("THS_TEST_NAME", &self.name)
            .env("THS_TEST_PORT", (18_232 + self.port_offset).to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// A command for another instance of this fixture; the fake Docker labels and inspects by name.
    fn command_for(&self, name: &str) -> Command {
        let mut command = self.command();
        command.env("THS_TEST_NAME", name);
        command
    }

    /// Start a free-port instance that reports the given dashboard, rpc, p2p, and lightwalletd ports.
    fn start_free(&self, name: &str, ports: &[u16; 4]) -> Child {
        self.command_for(name)
            .env("THS_TEST_DASHBOARD", ports[0].to_string())
            .env("THS_TEST_RPC", ports[1].to_string())
            .env("THS_TEST_P2P", ports[2].to_string())
            .env("THS_TEST_LIGHTWALLETD", ports[3].to_string())
            .args([
                "--name",
                name,
                "--json",
                "start",
                "--docker",
                "--free-ports",
                "--no-open",
            ])
            .spawn()
            .unwrap()
    }

    fn start_with_browser_failure(&self) -> Child {
        self.start_with_browser_opener(
            "#!/bin/sh\nprintf '%s\\n' called > \"$THS_TEST_OPEN_MARKER\"\nexit 1\n",
        )
    }

    fn start_with_browser_opener(&self, script: &str) -> Child {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let opener_path = self.directory.path().join(opener);
        fs::write(&opener_path, script).unwrap();
        fs::set_permissions(opener_path, fs::Permissions::from_mode(0o755)).unwrap();

        self.command()
            .args([
                "--json",
                "--name",
                &self.name,
                "start",
                "--docker",
                "--port-offset",
                &self.port_offset.to_string(),
            ])
            .env("THS_TEST_FAIL_INIT", "0")
            .env("THS_TEST_DELETE_ELSEWHERE", "0")
            .env(
                "THS_TEST_OPEN_MARKER",
                self.directory.path().join("open-marker"),
            )
            .spawn()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop_server.store(true, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            server.join().unwrap();
        }
    }
}

fn respond_ready(mut stream: TcpStream) {
    let mut request = [0; 2048];
    let _ = stream.read(&mut request);
    let body = if request.starts_with(b"GET /api/v1/accounts ") {
        r#"[{"id":1,"transparent_address":"transparent","unified_address":"unified","transparent_zatoshi":0,"ironwood_zatoshi":123}]"#
    } else {
        r#"{"result":"test-tip","node_height":1,"lightwalletd_height":1,"wallet_scanned_height":1,"wallet_sync_state":"ready","wallet_sync":{"state":"ready","error":null},"settled":true,"settlement_blocker":null}"#
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .unwrap();
}

fn accept_ready(listeners: &[TcpListener], stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let mut accepted = false;
        for listener in listeners {
            match listener.accept() {
                Ok((stream, _)) => {
                    accepted = true;
                    respond_ready(stream);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("readiness fixture server failed: {error}"),
            }
        }
        if !accepted {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Answers readiness on ports the test chose, so concurrent instances report distinct endpoints.
struct ReadyServer {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ReadyServer {
    fn new(listeners: Vec<TcpListener>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::spawn(move || accept_ready(&listeners, &worker_stop));
        Self {
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for ReadyServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn finish(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("launcher did not exit within the fixture deadline");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn output_after_shutdown(
    json: bool,
    fail_init: bool,
    deleted_elsewhere: bool,
) -> (bool, String, String, String, u16) {
    let fixture = Fixture::new();
    output_after_shutdown_with(&fixture, json, fail_init, deleted_elsewhere)
}

fn output_after_shutdown_with(
    fixture: &Fixture,
    json: bool,
    fail_init: bool,
    deleted_elsewhere: bool,
) -> (bool, String, String, String, u16) {
    let mut child = fixture.start(json, fail_init, deleted_elsewhere);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::channel();
    let stdout_thread = thread::spawn(move || {
        let mut output = String::new();
        for line in BufReader::new(stdout).lines() {
            output.push_str(&line.unwrap());
            output.push('\n');
            if serde_json::from_str::<serde_json::Value>(&output).is_ok()
                || (!json && output.contains("is ready"))
            {
                let _ = ready_sender.send(());
            }
        }
        output
    });
    let stderr_thread = thread::spawn(move || std::io::read_to_string(stderr).unwrap());
    if !fail_init {
        let saw_ready = ready_receiver.recv_timeout(Duration::from_secs(20)).is_ok();
        if !saw_ready {
            let _ = child.kill();
            child.wait().unwrap();
            panic!(
                "launcher did not become ready; stderr: {}",
                stderr_thread.join().unwrap(),
            );
        }
        if deleted_elsewhere {
            // Simulate another command deleting only this fixture's fake resources.
            for kind in ["container", "volume", "network"] {
                let resources = fixture.directory.path().join("state").join(kind);
                for resource in fs::read_dir(resources).unwrap() {
                    fs::remove_file(resource.unwrap().path()).unwrap();
                }
            }
            fs::write(fixture.directory.path().join("state/deleted"), "").unwrap();
        } else {
            assert!(
                Command::new("/bin/kill")
                    .args(["-INT", &child.id().to_string()])
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }
    let success = finish(&mut child).success();
    let stdout = stdout_thread.join().unwrap();
    let stderr = stderr_thread.join().unwrap();
    for kind in ["container", "volume", "network"] {
        let resources = fixture.directory.path().join("state").join(kind);
        assert!(
            fs::read_dir(&resources)
                .unwrap_or_else(|error| panic!(
                    "reading {}: {error}; launcher stderr: {stderr}",
                    resources.display()
                ))
                .next()
                .is_none(),
            "fake {kind} resources were not removed; launcher stderr: {stderr}"
        );
    }
    (
        success,
        stdout,
        stderr,
        fs::read_to_string(fixture.directory.path().join("commands")).unwrap(),
        fixture.port_offset,
    )
}

fn assert_repeated_cleanup_reports_missing(fixture: &Fixture) {
    let owner = format!("{}.owner", fixture.name);
    assert!(
        contains_file_named(fixture.directory.path(), &owner),
        "startup did not leave the historical owner token"
    );

    for arguments in [
        vec!["--name", &fixture.name, "stop"],
        vec!["--name", &fixture.name, "reset", "--force"],
    ] {
        let output = fixture.command().args(arguments).output().unwrap();

        assert!(!output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains(&format!("environment {} does not exist", fixture.name)),
            "{stderr}"
        );
        assert!(!stdout.contains("Deleted"), "{stdout}");
        assert!(!stdout.contains("Stopped and deleted"), "{stdout}");
    }
}

fn contains_file_named(directory: &std::path::Path, name: &str) -> bool {
    fs::read_dir(directory).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            entry.file_name() == name
                || (entry.path().is_dir() && contains_file_named(&entry.path(), name))
        })
    })
}

fn start_with_slow_create(fixture: &Fixture, kind: &str, seconds: u32, own_group: bool) -> Child {
    let mut command = fixture.command();
    command
        .args([
            "--name",
            &fixture.name,
            "start",
            "--docker",
            "--no-open",
            "--port-offset",
            &fixture.port_offset.to_string(),
        ])
        .env("THS_TEST_SLOW_CREATE", kind)
        .env("THS_TEST_SLOW_CREATE_SECONDS", seconds.to_string());
    if own_group {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn().unwrap()
}

fn wait_for_command(fixture: &Fixture, line: &str) {
    let commands = fixture.directory.path().join("commands");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fs::read_to_string(&commands).is_ok_and(|commands| commands.contains(line)) {
        assert!(Instant::now() < deadline, "never saw `{line}`");
        thread::sleep(Duration::from_millis(10));
    }
}

fn assert_nothing_left(fixture: &Fixture, context: &str) {
    for resource in ["container", "volume", "network"] {
        let created = fixture.directory.path().join("state").join(resource);
        assert!(
            fs::read_dir(&created).map_or(true, |mut entries| entries.next().is_none()),
            "{resource} left behind {context}"
        );
    }
    assert!(
        !contains_file_named(fixture.directory.path(), "lifecycle-recovery.json"),
        "recovery state left behind {context}"
    );
}

#[test]
fn a_shutdown_during_a_network_or_volume_create_lets_it_finish_and_cleans_up() {
    use nix::sys::signal::Signal;
    for (kind, signal, own_group) in [
        ("network", Signal::SIGTERM, false),
        ("volume", Signal::SIGTERM, false),
        ("network", Signal::SIGINT, true),
        ("volume", Signal::SIGINT, true),
    ] {
        let fixture = Fixture::new();
        let mut child = start_with_slow_create(&fixture, kind, 1, own_group);
        wait_for_command(&fixture, &format!("{kind} create"));
        let pid = nix::unistd::Pid::from_raw(child.id() as i32);
        if own_group {
            nix::sys::signal::killpg(pid, signal).unwrap();
        } else {
            nix::sys::signal::kill(pid, signal).unwrap();
        }

        finish(&mut child);

        let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
        assert!(
            commands.contains(&format!("finished {kind} create")),
            "{signal} cancelled the {kind} create"
        );
        assert_nothing_left(&fixture, &format!("after {signal} during a {kind} create"));
        let (started, _, stderr, _, _) = output_after_shutdown_with(&fixture, false, false, false);
        assert!(
            started,
            "a new start failed after an interrupted {kind} create: {stderr}"
        );
    }
}

#[test]
fn stop_recovers_a_launcher_killed_during_a_network_or_volume_create() {
    for (kind, finished_before_stop) in [
        ("network", true),
        ("volume", true),
        ("network", false),
        ("volume", false),
    ] {
        let fixture = Fixture::new();
        let mut child = start_with_slow_create(&fixture, kind, 2, false);
        wait_for_command(&fixture, &format!("{kind} create"));
        child.kill().unwrap();
        child.wait().unwrap();
        if finished_before_stop {
            wait_for_command(&fixture, &format!("finished {kind} create"));
        }
        assert!(contains_file_named(
            fixture.directory.path(),
            "lifecycle-recovery.json"
        ));

        let stopped = fixture
            .command()
            .args(["--name", &fixture.name, "stop"])
            .output()
            .unwrap();

        assert!(
            stopped.status.success(),
            "{}",
            String::from_utf8_lossy(&stopped.stderr)
        );
        let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
        assert!(
            commands.contains(&format!("finished {kind} create")),
            "stop returned before the orphaned {kind} create ended"
        );
        assert_nothing_left(&fixture, &format!("after stop recovered a {kind} create"));
        let (started, _, stderr, _, _) = output_after_shutdown_with(&fixture, false, false, false);
        assert!(started, "a new start failed after recovery: {stderr}");
    }
}

#[test]
fn run_and_wallet_balances_bypass_proxy_settings() {
    for proxied in [false, true] {
        let fixture = Fixture::new();
        let mut command = fixture.command();
        for variable in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            command.env_remove(variable);
            if proxied {
                command.env(variable, "http://127.0.0.1:1");
            }
        }
        let output = command
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .args([
                "--name",
                &fixture.name,
                "run",
                "--docker",
                "--timeout",
                "10",
                "--",
                env!("CARGO_BIN_EXE_ths"),
                "--name",
                &fixture.name,
                "--json",
                "wallet",
                "balances",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "proxied={proxied}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("\"ironwood_zatoshi\": 123"));
    }
}

#[test]
fn run_advertises_allocated_service_ports_to_the_app() {
    let fixture = Fixture::new();
    let mut child = fixture
        .command()
        .args(["--name", &fixture.name, "run", "--docker", "--", "true"])
        .spawn()
        .unwrap();
    let success = finish(&mut child).success();
    let output = child.wait_with_output().unwrap();
    assert!(success, "{}", String::from_utf8_lossy(&output.stderr));
    let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
    let app = commands
        .lines()
        .find(|line| line.starts_with(&format!("create --name ths-{}-app ", fixture.name)))
        .unwrap();
    let port = 18_232 + fixture.port_offset;
    for expected in [
        format!("THS_PUBLIC_ZAKURA_RPC=http://127.0.0.1:{port}"),
        format!("THS_PUBLIC_LIGHTWALLETD=http://127.0.0.1:{port}"),
        format!("THS_PUBLIC_P2P=127.0.0.1:{port}"),
    ] {
        assert!(app.contains(&expected), "missing {expected}: {app}");
    }
    assert!(app.contains("-p 127.0.0.1::8080"));
    // Docker assigns the dashboard port only when the app starts, so the app is told port 0 and
    // the server reports the port a caller actually reached (see `public_dashboard_endpoint`).
    assert!(
        app.contains("THS_PUBLIC_DASHBOARD=http://127.0.0.1:0"),
        "dashboard port is unassigned at create time: {app}"
    );
}

/// Docker `--json` prints one pretty-printed document, so read until the output parses.
fn startup_endpoints(child: &mut Child) -> serde_json::Value {
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut output = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "launcher exited before printing its endpoints: {output:?}"
        );
        output.push_str(&line);
        if let Ok(endpoints) = serde_json::from_str(&output) {
            return endpoints;
        }
    }
}

/// `--free-ports` must let two Docker starts share a machine instead of claiming the fixed defaults.
#[test]
fn docker_start_takes_free_ports_for_concurrent_instances() {
    let fixture = Fixture::without_server();
    // Bind every port up front so no other test or process can take one while the starts run.
    let listeners: Vec<TcpListener> = (0..8)
        .map(|_| {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            listener.set_nonblocking(true).unwrap();
            listener
        })
        .collect();
    let ports: Vec<u16> = listeners
        .iter()
        .map(|listener| listener.local_addr().unwrap().port())
        .collect();
    let _servers = ReadyServer::new(listeners);
    // Raw values are dashboard, rpc, p2p, lightwalletd.
    let expected = |ports: &[u16; 4]| {
        serde_json::json!({
            "dashboard": format!("http://127.0.0.1:{}", ports[0]),
            "rpc": format!("http://127.0.0.1:{}", ports[1]),
            "lightwalletd": format!("http://127.0.0.1:{}", ports[3]),
            "p2p": format!("127.0.0.1:{}", ports[2]),
            "network": "regtest",
            "tls": false,
        })
    };
    let first_ports: [u16; 4] = ports[0..4].try_into().unwrap();
    let second_ports: [u16; 4] = ports[4..8].try_into().unwrap();
    let mut first = fixture.start_free("free-a", &first_ports);
    let mut second = fixture.start_free("free-b", &second_ports);
    for (name, child, ports) in [
        ("free-a", &mut first, &first_ports),
        ("free-b", &mut second, &second_ports),
    ] {
        let printed = startup_endpoints(child);
        assert_eq!(printed, expected(ports), "{name} reported other ports");
        let recorded = fixture
            .command_for(name)
            .args(["--name", name, "--json", "endpoints"])
            .output()
            .unwrap();
        assert!(recorded.status.success());
        let recorded: serde_json::Value = serde_json::from_slice(&recorded.stdout).unwrap();
        assert_eq!(recorded, printed, "{name} did not record its own ports");
    }
    let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
    for (name, service, container_port) in [
        ("free-a", "app", "8080"),
        ("free-a", "zakura", "18232"),
        ("free-a", "zakura", "18233"),
        ("free-a", "zakura", "9067"),
        ("free-b", "app", "8080"),
        ("free-b", "zakura", "18232"),
        ("free-b", "zakura", "18233"),
        ("free-b", "zakura", "9067"),
    ] {
        let create = commands
            .lines()
            .find(|line| line.starts_with(&format!("create --name ths-{name}-{service} ")))
            .unwrap_or_else(|| panic!("{name} did not create its {service} container"));
        assert!(
            create.contains(&format!("-p 127.0.0.1::{container_port}")),
            "{name} {service} pinned a host port: {create}"
        );
    }
    for (name, child) in [("free-a", &mut first), ("free-b", &mut second)] {
        let stopped = fixture
            .command_for(name)
            .args(["--name", name, "stop"])
            .output()
            .unwrap();
        assert!(
            stopped.status.success(),
            "stopping {name} failed: {}",
            String::from_utf8_lossy(&stopped.stderr)
        );
        assert!(finish(child).success(), "{name} did not exit cleanly");
    }
    assert_nothing_left(&fixture, "after concurrent free-port starts");
}

#[test]
fn json_start_stdout_is_one_document_after_interrupt_and_cleanup() {
    let (success, stdout, stderr, commands, port_offset) =
        output_after_shutdown(true, false, false);
    assert!(success, "{stderr}");
    let endpoints: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(endpoints["network"], "regtest");
    assert_eq!(
        endpoints["dashboard"],
        format!("http://127.0.0.1:{}", 32_805 + port_offset)
    );
    for diagnostic in [
        "Docker test-docker",
        "Preparing a fresh",
        "Starting",
        "disposable test mnemonic",
        "init diagnostic",
        "Stopping and deleting",
        "Deleted",
        "docker lifecycle output",
    ] {
        assert!(
            stderr.contains(diagnostic),
            "missing {diagnostic}: {stderr}"
        );
    }
    assert!(commands.contains("rm -f"));
    assert!(commands.contains("volume rm"));
    assert!(commands.contains("network rm"));
}

#[test]
fn json_start_failure_keeps_stdout_empty_through_partial_cleanup() {
    let (success, stdout, stderr, commands, _) = output_after_shutdown(true, true, false);
    assert!(!success);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("disposable test mnemonic"));
    assert!(stderr.contains("nonzero exit"), "{stderr}");
    assert!(commands.contains("rm -f"));
    assert!(commands.contains("volume rm"));
    assert!(commands.contains("network rm"));
}

#[test]
fn repeated_cleanup_after_successful_shutdown_reports_missing() {
    let fixture = Fixture::new();
    let (success, _, stderr, _, _) = output_after_shutdown_with(&fixture, false, false, false);
    assert!(success, "{stderr}");

    assert_repeated_cleanup_reports_missing(&fixture);
}

#[test]
fn repeated_cleanup_after_early_startup_failure_reports_missing() {
    let fixture = Fixture::new();
    let (success, _, _, _, _) = output_after_shutdown_with(&fixture, false, true, false);
    assert!(!success);

    assert_repeated_cleanup_reports_missing(&fixture);
}

#[test]
fn human_start_keeps_lifecycle_and_docker_output_on_stdout() {
    let (success, stdout, stderr, _, _) = output_after_shutdown(false, false, false);
    assert!(success, "{stderr}");
    for diagnostic in [
        "Docker test-docker",
        "Preparing a fresh",
        "is ready",
        "disposable test mnemonic",
        "Stopping and deleting",
        "Deleted",
        "docker lifecycle output",
    ] {
        assert!(
            stdout.contains(diagnostic),
            "missing {diagnostic}: {stdout}"
        );
    }
    assert_eq!(stdout.matches("Docker test-docker").count(), 1);
    assert!(stderr.contains("init diagnostic"));
    assert!(!stderr.contains("Preparing a fresh"));
}

#[test]
fn docker_start_replaces_a_legacy_instance() {
    // An earlier release ran lightwalletd in its own container, and its zakura container did
    // not publish the lightwalletd port. Starting over such an instance must remove both before
    // creating the new zakura container, which now serves that port.
    let fixture = Fixture::new();
    let prefix = format!("ths-{}", fixture.name);
    let state = fixture.directory.path().join("state");
    for (kind, names) in [
        ("container", vec!["app", "zakura", "lightwalletd", "init"]),
        ("volume", vec!["chain", "wallet", "lightwalletd", "config"]),
    ] {
        fs::create_dir_all(state.join(kind)).unwrap();
        for name in names {
            fs::write(state.join(kind).join(format!("{prefix}-{name}")), "").unwrap();
        }
    }
    fs::create_dir_all(state.join("network")).unwrap();
    fs::write(state.join("network").join(&prefix), "").unwrap();

    let (success, _, stderr, commands, port_offset) =
        output_after_shutdown_with(&fixture, false, false, false);

    assert!(success, "{stderr}");
    let commands: Vec<_> = commands.lines().collect();
    let position = |what: &str, matches: &dyn Fn(&str) -> bool| {
        commands
            .iter()
            .position(|command| matches(command))
            .unwrap_or_else(|| panic!("no {what} in {commands:#?}"))
    };
    let removed = |service: &str| {
        let container = format!("{prefix}-{service}");
        position(&format!("removal of {container}"), &|command: &str| {
            command.starts_with("rm ") && command.split(' ').any(|word| word == container)
        })
    };
    let zakura = format!("create --name {prefix}-zakura ");
    let created = position("zakura create", &|command: &str| {
        command.starts_with(&zakura)
    });
    assert!(removed("zakura") < created, "{commands:#?}");
    assert!(removed("lightwalletd") < created, "{commands:#?}");
    assert!(
        commands[created].contains(&format!("127.0.0.1:{}:9067", 9_067 + port_offset)),
        "{}",
        commands[created]
    );
    assert!(
        !commands
            .iter()
            .any(|command| command.starts_with(&format!("create --name {prefix}-lightwalletd"))),
        "{commands:#?}"
    );
}

#[test]
fn status_matches_list_and_fails_when_a_service_has_stopped() {
    let fixture = Fixture::new();
    let mut child = fixture.start(false, false, false);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::channel();
    let stdout_thread = thread::spawn(move || {
        let mut output = String::new();
        for line in BufReader::new(stdout).lines() {
            let line = line.unwrap();
            if line.contains("is ready") {
                let _ = ready_sender.send(());
            }
            output.push_str(&line);
            output.push('\n');
        }
        output
    });
    let stderr_thread = thread::spawn(move || std::io::read_to_string(stderr).unwrap());
    assert!(
        ready_receiver.recv_timeout(Duration::from_secs(20)).is_ok(),
        "launcher did not become ready"
    );

    let healthy = fixture
        .command()
        .args(["--name", &fixture.name, "status"])
        .output()
        .unwrap();
    assert!(healthy.status.success());
    assert!(
        String::from_utf8(healthy.stdout)
            .unwrap()
            .starts_with(&format!("{}: running\n", fixture.name))
    );

    let degraded_human = fixture
        .command()
        .args(["--name", &fixture.name, "status"])
        .env("THS_TEST_EXITED_SERVICE", "zakura")
        .output()
        .unwrap();
    assert!(!degraded_human.status.success());
    assert!(degraded_human.stderr.is_empty());
    assert!(
        String::from_utf8(degraded_human.stdout)
            .unwrap()
            .starts_with(&format!("{}: degraded\n", fixture.name))
    );

    let degraded = fixture
        .command()
        .args(["--json", "--name", &fixture.name, "status"])
        .env("THS_TEST_EXITED_SERVICE", "zakura")
        .output()
        .unwrap();
    assert!(!degraded.status.success());
    assert!(degraded.stderr.is_empty());
    let degraded: serde_json::Value = serde_json::from_slice(&degraded.stdout).unwrap();
    assert_eq!(degraded["running"], false);
    assert_eq!(degraded["state"], "degraded");
    assert_eq!(degraded["containers"][1]["service"], "zakura");
    assert_eq!(degraded["containers"][1]["state"], "exited");

    let listed = fixture
        .command()
        .args(["--json", "list"])
        .env("THS_TEST_EXITED_SERVICE", "zakura")
        .output()
        .unwrap();
    assert!(listed.status.success());
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(degraded["state"], listed[0]["state"]);

    let stopped = fixture
        .command()
        .args(["--name", &fixture.name, "stop"])
        .output()
        .unwrap();
    assert!(
        stopped.status.success(),
        "ths stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert!(finish(&mut child).success());
    stdout_thread.join().unwrap();
    let stderr = stderr_thread.join().unwrap();
    assert!(stderr.contains("init diagnostic"));
}

#[test]
fn status_rejects_an_unknown_environment_without_a_raw_docker_error() {
    let fixture = Fixture::new();
    let output = fixture
        .command()
        .args(["--name", "ghost", "status"])
        .env("THS_TEST_MISSING_INSPECT", "1")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("environment ghost is not running"),
        "{stderr}"
    );
    assert!(!stderr.contains("no such object"), "{stderr}");
}

#[test]
fn status_rejects_an_unrecorded_environment_with_only_a_foreign_container() {
    let fixture = Fixture::new();
    let containers = fixture.directory.path().join("state/container");
    fs::create_dir_all(&containers).unwrap();
    fs::write(containers.join("ths-ghost-app"), "").unwrap();

    let output = fixture
        .command()
        .args(["--name", "ghost", "status"])
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("environment ghost is not running"),
        "{stderr}"
    );
    assert!(!stderr.contains("no such object"), "{stderr}");

    let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
    assert!(
        !commands
            .lines()
            .any(|command| command.starts_with("inspect --format")),
        "{commands}"
    );
}

#[test]
fn cleanup_commands_reject_an_unknown_environment() {
    let fixture = Fixture::new();
    for arguments in [
        vec!["--name", "ghost", "stop"],
        vec!["--name", "ghost", "reset", "--force"],
    ] {
        let output = fixture.command().args(arguments).output().unwrap();

        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("environment ghost does not exist"),
            "{stderr}"
        );
        assert!(!stderr.contains("Stopped and deleted"), "{stderr}");
        assert!(!stderr.contains("Deleted ghost"), "{stderr}");
    }
}

#[test]
fn json_start_stdout_is_one_document_after_external_deletion() {
    let (success, stdout, stderr, commands, _) = output_after_shutdown(true, false, true);
    assert!(success, "{stderr}");
    let endpoints: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(endpoints["network"], "regtest");
    assert!(stderr.contains("was stopped and deleted by another command"));
    assert!(!stderr.contains("Stopping and deleting"));
    assert!(commands.contains("events --since"));
    assert!(!commands.contains("rm -f"));
    assert!(!commands.contains("volume rm"));
    assert!(!commands.contains("network rm"));
}

#[test]
fn json_start_browser_open_failure_keeps_stdout_parseable_through_stop() {
    let fixture = Fixture::new();
    let doctor = fixture
        .command()
        .args(["--json", "doctor", "--docker"])
        .output()
        .unwrap();
    assert!(doctor.status.success());
    let doctor: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    let instance_dir =
        std::path::PathBuf::from(doctor["config_dir"].as_str().unwrap()).join(&fixture.name);
    let mut child = fixture.start_with_browser_failure();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (ready_sender, ready_receiver) = mpsc::channel();
    let stdout_thread = thread::spawn(move || {
        let mut output = String::new();
        for line in BufReader::new(stdout).lines() {
            output.push_str(&line.unwrap());
            output.push('\n');
            if serde_json::from_str::<serde_json::Value>(&output).is_ok() {
                let _ = ready_sender.send(());
            }
        }
        output
    });
    let (warning_sender, warning_receiver) = mpsc::channel();
    let stderr_thread = thread::spawn(move || {
        let mut output = String::new();
        for line in BufReader::new(stderr).lines() {
            let line = line.unwrap();
            if line.contains("could not open the dashboard automatically") {
                let _ = warning_sender.send(());
            }
            output.push_str(&line);
            output.push('\n');
        }
        output
    });

    assert!(
        ready_receiver.recv_timeout(Duration::from_secs(20)).is_ok(),
        "launcher did not print endpoints"
    );
    let marker = fixture.directory.path().join("open-marker");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.exists(), "browser opener was not invoked");
    assert!(
        instance_dir.join("instance.json").exists(),
        "instance metadata was not written to the configured directory"
    );
    assert!(
        warning_receiver
            .recv_timeout(Duration::from_secs(20))
            .is_ok(),
        "launcher did not report the browser failure"
    );

    let stop_deadline = Instant::now() + Duration::from_secs(20);
    let stopped = loop {
        let stopped = fixture
            .command()
            .args(["--name", &fixture.name, "stop"])
            .output()
            .unwrap();
        if stopped.status.success()
            || !String::from_utf8_lossy(&stopped.stderr).contains("already in use")
            || Instant::now() >= stop_deadline
        {
            break stopped;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(
        stopped.status.success(),
        "ths stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let status = finish(&mut child);
    let stdout = stdout_thread.join().unwrap();
    let stderr = stderr_thread.join().unwrap();
    assert!(status.success(), "launcher exited {status}: {stderr}");
    let endpoints: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let dashboard = endpoints["dashboard"].as_str().unwrap();
    assert!(
        stderr.contains("could not open the dashboard automatically"),
        "{stderr}"
    );
    assert!(stderr.contains(dashboard), "{stderr}");
    assert!(
        stderr.contains(&format!("ths --name {} open", fixture.name)),
        "{stderr}"
    );

    for kind in ["container", "volume", "network"] {
        let resources = fixture.directory.path().join("state").join(kind);
        assert!(
            fs::read_dir(resources).unwrap().next().is_none(),
            "fake {kind} resources were not removed"
        );
    }
    assert!(!instance_dir.exists(), "instance metadata was not removed");
    let commands = fs::read_to_string(fixture.directory.path().join("commands")).unwrap();
    assert!(commands.contains("rm -f"));
    assert!(commands.contains("volume rm"));
    assert!(commands.contains("network rm"));
    assert_eq!(commands.matches("rm -f").count(), 3, "{commands}");
    assert_eq!(commands.matches("volume rm").count(), 4, "{commands}");
    assert_eq!(commands.matches("network rm").count(), 1, "{commands}");
}

#[test]
fn json_start_stops_cleanly_during_browser_open() {
    let fixture = Fixture::new();
    let mut child = fixture.start_with_browser_opener(
        "#!/bin/sh\nprintf '%s\\n' called > \"$THS_TEST_OPEN_MARKER\"\nsleep 30\n",
    );
    let marker = fixture.directory.path().join("open-marker");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !marker.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(marker.exists(), "browser opener was not invoked");

    let stopped = fixture
        .command()
        .args(["--name", &fixture.name, "stop"])
        .output()
        .unwrap();
    assert!(
        stopped.status.success(),
        "ths stop failed: {}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    let status = finish(&mut child);
    let stdout = std::io::read_to_string(child.stdout.take().unwrap()).unwrap();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();
    assert!(status.success(), "launcher exited {status}: {stderr}");
    serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
}

#[test]
fn standalone_build_and_pull_keep_docker_output_on_stdout() {
    let fixture = Fixture::new();
    for args in [["build", "--dev"].as_slice(), ["pull"].as_slice()] {
        let output = fixture.command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("Docker test-docker"));
        assert!(stdout.contains("docker lifecycle output"));
        assert!(stdout.contains("Runtime images are ready."));
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn json_start_preflight_failures_keep_stdout_empty() {
    let fixture = Fixture::new();
    // Release launchers pull missing images first, keeping Docker's progress off stdout.
    let missing_image: &[&str] = if cfg!(feature = "release-distribution") {
        &["Pulling ", "docker lifecycle output", "required image"]
    } else {
        &["required image"]
    };
    for (fault, diagnostics) in [
        ("THS_TEST_FAIL_DOCTOR", &["Docker is not reachable"][..]),
        ("THS_TEST_MISSING_IMAGE", missing_image),
    ] {
        let output = fixture
            .command()
            .args(["--json", "start", "--docker", "--no-open"])
            .env(fault, "1")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        for diagnostic in diagnostics {
            assert!(
                stderr.contains(diagnostic),
                "expected {diagnostic}: {stderr}"
            );
        }
    }
}

#[test]
fn detached_docker_start_runs_until_stop() {
    let fixture = Fixture::new();
    let started = fixture
        .command()
        .args(["--json", "--name", &fixture.name, "start", "--docker"])
        .args([
            "--detach",
            "--port-offset",
            &fixture.port_offset.to_string(),
        ])
        .env("THS_TEST_FAIL_INIT", "0")
        .env("THS_TEST_DELETE_ELSEWHERE", "0")
        .output()
        .unwrap();
    let commands_path = fixture.directory.path().join("commands");
    let commands = fs::read_to_string(&commands_path).unwrap();
    let stopped = fixture
        .command()
        .args(["--name", &fixture.name, "stop"])
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&started.stderr);
    assert!(started.status.success(), "{stderr}");
    let endpoints: serde_json::Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(endpoints["network"], "regtest");
    assert!(stderr.contains("Preparing a fresh"), "{stderr}");
    assert!(!commands.contains("volume rm"), "{commands}");
    assert!(
        stopped.status.success(),
        "{}",
        String::from_utf8_lossy(&stopped.stderr)
    );
    assert_nothing_left(&fixture, "after stopping a detached start");
}
