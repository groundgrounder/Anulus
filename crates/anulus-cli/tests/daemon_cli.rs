use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role,
    agent::{AgentEvent, SessionState},
    daemon::instance_key,
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::Value;
use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

const WORKSPACE: &str = "area";
const BIN: &str = env!("CARGO_BIN_EXE_anulus");

struct CliDaemonFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
}

impl CliDaemonFixture {
    fn new(deep_data_dir: bool, idle_timeout_sec: u64, on_ui_close: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for name in ["root", WORKSPACE, "skills/level2-core"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("skills/level2-core/SKILL.md"), "# skill\n").unwrap();
        let data_dir = if deep_data_dir {
            let deep = root.join(
                "long-segment-alpha-0123456789/long-segment-beta-0123456789/long-segment-gamma-0123456789/data",
            );
            fs::create_dir_all(&deep).unwrap();
            assert!(deep.as_os_str().as_encoded_bytes().len() > 108);
            deep
        } else {
            let dir = root.join("data");
            fs::create_dir_all(&dir).unwrap();
            dir
        };
        let mock = root.join("mock_protocol_engine.py");
        fs::write(
            &mock,
            include_str!("fixtures/mock_protocol_engine.py")
                .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
        )
        .unwrap();
        let config_path = root.join("config.toml");
        let config = format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "{WORKSPACE}"
path = "{WORKSPACE}"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "desktop", "--ffi"]
protocol_permission_mode = "interactive"
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = {idle_timeout_sec}
on_ui_close = "{on_ui_close}"
"#
        );
        fs::write(&config_path, config).unwrap();
        let skills_dir = root.join("skills");
        Self {
            _tmp: tmp,
            root,
            config_path,
            data_dir,
            skills_dir,
        }
    }

    fn load_config(&self) -> Config {
        Config::load(&self.config_path, &self.root).unwrap()
    }

    fn options(&self) -> HostOptions {
        HostOptions::new("cli-test", PathBuf::from(BIN), self.skills_dir.clone())
            .with_data_dir(self.data_dir.clone())
    }

    fn status_json(&self) -> Value {
        let output = Command::new(BIN)
            .args(["daemon", "status"])
            .arg(&self.config_path)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .arg("--home-dir")
            .arg(&self.root)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn stop_json(&self) -> Value {
        let output = Command::new(BIN)
            .args(["daemon", "stop"])
            .arg(&self.config_path)
            .arg("--data-dir")
            .arg(&self.data_dir)
            .arg("--home-dir")
            .arg(&self.root)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {label}");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn concurrent_attach_or_spawn_creates_one_daemon_and_auto_exits_when_idle() {
    let fixture = CliDaemonFixture::new(true, 1, "detach");
    let barrier = Arc::new(Barrier::new(2));

    let spawn_client = |barrier: Arc<Barrier>| {
        let config_path = fixture.config_path.clone();
        let home = fixture.root.clone();
        let config = fixture.load_config();
        let options = fixture.options();
        thread::spawn(move || {
            barrier.wait();
            AnulusHost::attach_or_spawn(&config_path, &home, config, options).unwrap()
        })
    };

    let t1 = spawn_client(barrier.clone());
    let t2 = spawn_client(barrier);
    let client_a = t1.join().unwrap();
    let client_b = t2.join().unwrap();
    assert!(client_a.is_remote());
    assert!(client_b.is_remote());

    let status = fixture.status_json();
    assert_eq!(status["running"], true);
    assert_eq!(status["connected_clients"], 2);
    let pid = status["pid"].as_u64().unwrap();
    assert!(pid > 0);
    let socket_path = PathBuf::from(status["socket_path"].as_str().unwrap());
    assert!(socket_path.as_os_str().as_encoded_bytes().len() <= 96);
    assert_eq!(mode(&socket_path), 0o600);
    assert_eq!(mode(socket_path.parent().unwrap()), 0o700);
    let key = instance_key(&fixture.config_path, &fixture.data_dir).unwrap();
    let ep_path = fixture
        .data_dir
        .join("daemon")
        .join(format!("endpoint-{key}.json"));
    assert_eq!(mode(&fixture.data_dir.join("daemon")), 0o700);
    assert_eq!(mode(&ep_path), 0o600);

    let session = client_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            WORKSPACE,
            "general",
        ))
        .unwrap();
    wait_until("session ready", Duration::from_secs(5), || {
        client_b
            .session_protocol(&session)
            .is_some_and(|state| state.state == SessionState::Ready)
    });
    let (_, rx_b) = client_b.subscribe_session_events(&session).unwrap();

    // Detaching Client A must keep daemon and session alive for Client B.
    client_a.request_session_shutdown();
    drop(client_a);
    let mid = fixture.status_json();
    assert_eq!(mid["running"], true);
    assert_eq!(mid["pid"], pid);
    assert_eq!(mid["connected_clients"], 1);
    assert_eq!(mid["active_sessions"], 1);

    client_b.submit_turn(&session, "PING".into()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = false;
    while Instant::now() < deadline {
        if let Ok(HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })) =
            rx_b.recv_timeout(Duration::from_millis(50))
        {
            finished = true;
            break;
        }
    }
    assert!(
        finished,
        "expected TurnFinished on client B after A detached"
    );

    client_b.kill_session(&session).unwrap();
    wait_until("session exited", Duration::from_secs(5), || {
        client_b
            .session_protocol(&session)
            .is_some_and(|state| state.state == SessionState::Exited)
    });
    drop(rx_b);
    drop(client_b);

    wait_until("daemon auto-exit", Duration::from_secs(6), || {
        fixture.status_json()["running"] == false && !ep_path.exists()
    });
}

#[test]
fn shared_daemon_bus_and_attach_work_under_long_tmpdir() {
    let fixture = CliDaemonFixture::new(false, 60, "detach");
    let long_tmp = fixture.root.join(
        "long-tmpdir-segment-one-0123456789/long-tmpdir-segment-two-0123456789/long-tmpdir-segment-three-0123456789",
    );
    fs::create_dir_all(&long_tmp).unwrap();
    assert!(long_tmp.as_os_str().as_encoded_bytes().len() > 100);

    let mut child = Command::new(BIN)
        .env("TMPDIR", &long_tmp)
        .env_remove("XDG_RUNTIME_DIR")
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .args(["--host-id", "cli-test", "--skills-root"])
        .arg(&fixture.skills_dir)
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("long TMPDIR daemon ready", Duration::from_secs(5), || {
        fixture.status_json()["running"] == true
    });
    let pid_before = fixture.status_json()["pid"].as_u64().unwrap();

    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    assert!(client.is_remote());
    let status = fixture.status_json();
    assert_eq!(status["running"], true);
    assert_eq!(status["pid"].as_u64(), Some(pid_before));

    let bus_address = client.bus_address();
    let bus_path = PathBuf::from(
        bus_address
            .strip_prefix("unix://")
            .expect("bus address must use unix:// scheme"),
    );
    assert!(
        bus_path.as_os_str().as_encoded_bytes().len() <= 96,
        "bus socket path exceeds sanity limit: {}",
        bus_path.display()
    );
    assert!(!bus_path.starts_with(&long_tmp));
    assert!(
        bus_path.exists(),
        "bus socket missing: {}",
        bus_path.display()
    );
    UnixStream::connect(&bus_path).expect("bus listener must accept connections");

    let stop = Command::new(BIN)
        .env("TMPDIR", &long_tmp)
        .env_remove("XDG_RUNTIME_DIR")
        .args(["daemon", "stop"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let stopped: Value = serde_json::from_slice(&stop.stdout).unwrap();
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["was_running"], true);
    let exited = child.wait().unwrap();
    assert!(exited.success(), "unexpected daemon exit: {exited}");
    assert_eq!(fixture.status_json()["running"], false);
    drop(client);
}

#[test]
fn daemon_serve_idle_timeout_ms_and_stop_subcommand_work_end_to_end() {
    let fixture = CliDaemonFixture::new(false, 30, "detach");

    // 1. Auto-exit via --idle-timeout-ms 250 with no connected clients.
    let mut child = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .args(["--host-id", "cli-test", "--skills-root"])
        .arg(&fixture.skills_dir)
        .args(["--idle-timeout-ms", "250"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("daemon serving", Duration::from_secs(5), || {
        fixture.status_json()["running"] == true
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let exited = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "daemon did not exit on idle timeout"
        );
        thread::sleep(Duration::from_millis(15));
    };
    assert!(exited.success(), "unexpected exit status: {exited}");
    assert_eq!(fixture.status_json()["running"], false);

    // 2. Explicit `anulus daemon stop` terminates a live daemon and is idempotent.
    let mut child = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .args(["--host-id", "cli-test", "--skills-root"])
        .arg(&fixture.skills_dir)
        .args(["--idle-timeout-ms", "30000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("daemon serving again", Duration::from_secs(5), || {
        fixture.status_json()["running"] == true
    });
    let stopped = fixture.stop_json();
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["was_running"], true);
    let status = child.wait().unwrap();
    assert!(status.success(), "unexpected stop exit status: {status}");
    assert_eq!(fixture.status_json()["running"], false);

    let stopped_again = fixture.stop_json();
    assert_eq!(stopped_again["status"], "stopped");
    assert_eq!(stopped_again["was_running"], false);
}

#[test]
fn auto_stop_policy_stops_idle_daemon_on_ui_close() {
    let fixture = CliDaemonFixture::new(false, 60, "auto_stop");
    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    assert!(client.is_remote());
    assert_eq!(fixture.status_json()["running"], true);
    client.request_session_shutdown();
    drop(client);
    wait_until("auto_stop daemon exited", Duration::from_secs(5), || {
        fixture.status_json()["running"] == false
    });
}

#[test]
fn auto_stop_policy_is_reliable_across_ten_cycles_and_reload_updates_live_client() {
    let fixture = CliDaemonFixture::new(false, 86_400, "auto_stop");
    for trial in 0..10 {
        let client = AnulusHost::attach_or_spawn(
            &fixture.config_path,
            &fixture.root,
            fixture.load_config(),
            fixture.options(),
        )
        .unwrap();
        assert!(client.is_remote(), "trial {trial}");
        client.request_session_shutdown();
        drop(client);
        wait_until(
            &format!("auto_stop cycle {trial} exited"),
            Duration::from_secs(5),
            || fixture.status_json()["running"] == false,
        );
    }

    // Start in detach mode, reload config switching to auto_stop, and verify exit stops daemon.
    let detach_fixture = CliDaemonFixture::new(false, 86_400, "detach");
    let client = AnulusHost::attach_or_spawn(
        &detach_fixture.config_path,
        &detach_fixture.root,
        detach_fixture.load_config(),
        detach_fixture.options(),
    )
    .unwrap();
    assert_eq!(detach_fixture.status_json()["running"], true);
    let updated = fs::read_to_string(&detach_fixture.config_path)
        .unwrap()
        .replace("on_ui_close = \"detach\"", "on_ui_close = \"auto_stop\"");
    fs::write(&detach_fixture.config_path, updated).unwrap();
    client.reload_config(&detach_fixture.config_path).unwrap();
    client.request_session_shutdown();
    drop(client);
    wait_until(
        "reloaded auto_stop daemon exited",
        Duration::from_secs(5),
        || detach_fixture.status_json()["running"] == false,
    );
}

#[test]
fn sigkill_stale_socket_recovers_fast_cleans_temp_dir_and_reaps_zombie() {
    let fixture = CliDaemonFixture::new(true, 60, "detach");
    let mut child = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .args(["--host-id", "cli-test", "--skills-root"])
        .arg(&fixture.skills_dir)
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until(
        "daemon ready before sigkill",
        Duration::from_secs(5),
        || fixture.status_json()["running"] == true,
    );
    let status = fixture.status_json();
    let old_socket = PathBuf::from(status["socket_path"].as_str().unwrap());
    let old_dir = old_socket.parent().unwrap().to_path_buf();
    assert!(old_socket.exists());
    assert!(old_dir.exists());
    assert!(
        old_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("anulus-d-"))
    );

    child.kill().unwrap();
    let _ = child.wait();

    let started = Instant::now();
    let stale_status = fixture.status_json();
    let status_elapsed = started.elapsed();
    assert_eq!(stale_status["running"], false);
    assert!(
        status_elapsed < Duration::from_millis(500),
        "stale daemon status took {status_elapsed:?}"
    );
    assert!(!old_socket.exists(), "stale socket remained");
    assert!(!old_dir.exists(), "stale anulus-d-* dir remained");

    // Verify re-attach after another SIGKILL cleans stale temp dir and leaves no zombie after stop.
    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    let live_status = fixture.status_json();
    assert_eq!(live_status["running"], true);
    let pid = live_status["pid"].as_u64().unwrap();
    let stopped = fixture.stop_json();
    assert_eq!(stopped["was_running"], true);

    thread::sleep(Duration::from_millis(250));
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some(after_comm) = stat.rsplit(')').next()
        {
            let state = after_comm.split_whitespace().next().unwrap_or("");
            assert_ne!(
                state, "Z",
                "auto-spawned daemon left zombie process: {stat}"
            );
        }
    }
    let _ = pid;
    drop(client);

    // Second SIGKILL cycle: direct attach_or_spawn must clean stale socket/dir without status_json.
    let mut child = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&fixture.config_path)
        .arg("--data-dir")
        .arg(&fixture.data_dir)
        .arg("--home-dir")
        .arg(&fixture.root)
        .args(["--host-id", "cli-test", "--skills-root"])
        .arg(&fixture.skills_dir)
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until(
        "second daemon ready before sigkill",
        Duration::from_secs(5),
        || fixture.status_json()["running"] == true,
    );
    let status = fixture.status_json();
    let killed_socket = PathBuf::from(status["socket_path"].as_str().unwrap());
    let killed_dir = killed_socket.parent().unwrap().to_path_buf();
    assert!(killed_socket.exists());
    assert!(
        killed_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("anulus-d-")),
        "expected fallback anulus-d-* dir, got {}",
        killed_dir.display()
    );
    child.kill().unwrap();
    let _ = child.wait();

    let started = Instant::now();
    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    let recover_elapsed = started.elapsed();
    assert_eq!(fixture.status_json()["running"], true);
    assert!(
        recover_elapsed < Duration::from_millis(1500),
        "direct reattach after SIGKILL took {recover_elapsed:?}"
    );
    assert!(
        !killed_socket.exists(),
        "stale socket remained after reattach"
    );
    assert!(
        !killed_dir.exists(),
        "stale anulus-d-* dir remained after reattach"
    );
    let stopped = fixture.stop_json();
    assert_eq!(stopped["was_running"], true);
    drop(client);
}

#[test]
fn attach_or_spawn_surfaces_daemon_startup_stderr() {
    let fixture = CliDaemonFixture::new(false, 60, "detach");
    let failing = fixture.root.join("failing_daemon.sh");
    fs::write(
        &failing,
        "#!/bin/sh\necho 'CUSTOM_DAEMON_STDERR_MARKER' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&failing, fs::Permissions::from_mode(0o755)).unwrap();
    let opts = HostOptions::new("cli-test", failing, fixture.skills_dir.clone())
        .with_data_dir(fixture.data_dir.clone());
    let err = match AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        opts,
    ) {
        Ok(_) => panic!("expected failing daemon spawn to return error"),
        Err(err) => err.to_string(),
    };
    assert!(
        err.contains("CUSTOM_DAEMON_STDERR_MARKER"),
        "expected stderr detail in error, got: {err}"
    );
}

#[test]
fn symlink_config_shared_daemon_resolves_symlink_parent_workspace() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let real_dir = root.join("real");
    let link_dir = root.join("link");
    let data_dir = root.join("data");
    let skills_dir = root.join("skills/level2-core");
    for dir in [
        real_dir.join("rel_ws"),
        link_dir.join("rel_ws"),
        data_dir.clone(),
        skills_dir.clone(),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(skills_dir.join("SKILL.md"), "# skill\n").unwrap();
    fs::write(real_dir.join("rel_ws/marker.txt"), "FROM_REAL_DIR\n").unwrap();
    fs::write(link_dir.join("rel_ws/marker.txt"), "FROM_LINK_DIR\n").unwrap();
    let real_cfg = real_dir.join("config.toml");
    let link_cfg = link_dir.join("config.toml");
    fs::write(
        &real_cfg,
        r#"
[level1]
id = "ws"
path = "rel_ws"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{ engine = "demo" }]

[host]
shared_daemon = true
idle_timeout_sec = 60
on_ui_close = "auto_stop"
"#,
    )
    .unwrap();
    symlink(&real_cfg, &link_cfg).unwrap();

    let cfg = Config::load(&link_cfg, &root).unwrap();
    assert_eq!(cfg.level1.path, link_dir.join("rel_ws"));
    let opts = HostOptions::new("cli-test", PathBuf::from(BIN), root.join("skills"))
        .with_data_dir(data_dir);
    let client = AnulusHost::attach_or_spawn(&link_cfg, &root, cfg, opts).unwrap();
    let overview = client.overview_status().unwrap();
    let ws = overview.workspaces.iter().find(|w| w.id == "ws").unwrap();
    assert_eq!(ws.path, link_dir.join("rel_ws"));
    client.request_session_shutdown();
    drop(client);
}

#[test]
fn daemon_pair_clients_revoke_and_bridge_subcommands_work_end_to_end() {
    use anulus_core::daemon::{DaemonClient, DaemonTransport};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for name in ["root", WORKSPACE, "data", "skills/level2-core"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    fs::write(root.join("skills/level2-core/SKILL.md"), "# skill\n").unwrap();
    let mock = root.join("mock_protocol_engine.py");
    fs::write(
        &mock,
        include_str!("fixtures/mock_protocol_engine.py")
            .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
    )
    .unwrap();
    let config_path = root.join("config.toml");
    let data_dir = root.join("data");
    let skills_dir = root.join("skills");
    fs::write(
        &config_path,
        format!(
            r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "{WORKSPACE}"
path = "{WORKSPACE}"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}, "acp", "desktop", "--ffi"]
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 60
on_ui_close = "detach"
id = "node-cli"

[host.network]
enabled = true
listen = "127.0.0.1:0"
"#
        ),
    )
    .unwrap();

    let mut child = Command::new(BIN)
        .args(["daemon", "serve"])
        .arg(&config_path)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .args(["--skills-root"])
        .arg(&skills_dir)
        .args(["--idle-timeout-ms", "60000"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let status_cmd = || {
        let out = Command::new(BIN)
            .args(["daemon", "status"])
            .arg(&config_path)
            .arg("--data-dir")
            .arg(&data_dir)
            .arg("--home-dir")
            .arg(&root)
            .arg("--json")
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    wait_until("tls daemon running", Duration::from_secs(5), || {
        status_cmd()["running"] == true
    });
    let st = status_cmd();
    assert_eq!(st["host_id"], "node-cli");
    let listen_addr = st["tls_listen_addr"].as_str().unwrap().to_owned();
    assert!(!listen_addr.ends_with(":0"));
    let cert_fp = st["tls_cert_sha256"].as_str().unwrap().to_owned();
    assert_eq!(cert_fp.len(), 64);

    // Pair a client and verify permissions & digest-only storage.
    let pair_out = Command::new(BIN)
        .args(["daemon", "pair"])
        .arg(&config_path)
        .args(["--label", "laptop"])
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        pair_out.status.success(),
        "{}",
        String::from_utf8_lossy(&pair_out.stderr)
    );
    let bundle: Value = serde_json::from_slice(&pair_out.stdout).unwrap();
    assert_eq!(bundle["host_id"], "node-cli");
    assert_eq!(bundle["listen"], listen_addr);
    assert_eq!(bundle["cert_sha256"], cert_fp);
    let client_id = bundle["client_id"].as_str().unwrap().to_owned();
    let token = bundle["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);
    let clients_json_path = data_dir.join("daemon/clients.json");
    assert_eq!(mode(&clients_json_path), 0o600);
    assert_eq!(mode(&data_dir.join("daemon/tls-cert.pem")), 0o600);
    assert_eq!(mode(&data_dir.join("daemon/tls-key.pem")), 0o600);
    let disk_clients = fs::read_to_string(&clients_json_path).unwrap();
    assert!(!disk_clients.contains(&token));
    assert!(disk_clients.contains("token_sha256"));

    // List paired clients (no token or digest exposed).
    let list_out = Command::new(BIN)
        .args(["daemon", "clients", "list"])
        .arg(&config_path)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_raw = String::from_utf8(list_out.stdout).unwrap();
    assert!(!list_raw.contains("token_sha256") && !list_raw.contains(&token));
    let listed: Vec<Value> = serde_json::from_str(&list_raw).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["client_id"], client_id);
    assert_eq!(listed[0]["revoked"], false);

    // Real `anulus daemon bridge` subprocess passthrough via DaemonTransport::local_bridge.
    let bridge = DaemonTransport::local_bridge(
        PathBuf::from(BIN),
        vec![
            "daemon".into(),
            "bridge".into(),
            config_path.to_string_lossy().into_owned(),
            "--data-dir".into(),
            data_dir.to_string_lossy().into_owned(),
            "--home-dir".into(),
            root.to_string_lossy().into_owned(),
            "--skills-root".into(),
            skills_dir.to_string_lossy().into_owned(),
        ],
    );
    let bridged_client = DaemonClient::attach_transport(bridge, root.clone(), true).unwrap();
    let hello = bridged_client.hello().unwrap();
    assert_eq!(hello.host_id, "node-cli");
    assert!(hello.capabilities.iter().any(|c| c == "remote_fs_read"));
    assert!(
        hello
            .capabilities
            .iter()
            .any(|c| c == "open_l2_interactive")
    );
    assert!(hello.capabilities.iter().any(|c| c == "tls_transport"));
    let session = bridged_client
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            WORKSPACE,
            "general",
        ))
        .unwrap();
    wait_until("bridged session ready", Duration::from_secs(5), || {
        bridged_client
            .session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, rx) = bridged_client
        .subscribe_session_events_with_wake(&session, None)
        .unwrap();
    bridged_client.submit_turn(&session, "PING".into()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut got_finish = false;
    while Instant::now() < deadline {
        if let Ok(HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })) =
            rx.recv_timeout(Duration::from_millis(50))
        {
            got_finish = true;
            break;
        }
    }
    assert!(got_finish, "expected TurnFinished through daemon bridge");
    bridged_client.kill_session(&session).unwrap();
    bridged_client.detach();

    // Attach a live TLS client with a lease and active event subscription, then revoke via CLI
    // and verify the daemon immediately severs both the subscription stream and the lease.
    let token_file = data_dir.join("daemon/cli-peer.token");
    fs::write(&token_file, &token).unwrap();
    let tls_peer_cfg = Config::parse(
        &format!(
            r#"
[level1]
id = "root"
path = "root"

[engines.example]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "example" }}]

[peers.cli_tls]
transport = "tls"
address = "{listen_addr}"
cert_sha256 = "{cert_fp}"
token_file = {token_file:?}
"#
        ),
        &root,
        &root,
    )
    .unwrap();
    let tls_client = DaemonClient::attach_peer("cli_tls", &tls_peer_cfg, Some(&data_dir)).unwrap();
    let tls_session = tls_client
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            WORKSPACE,
            "general",
        ))
        .unwrap();
    wait_until("cli tls session ready", Duration::from_secs(5), || {
        tls_client
            .session_protocol(&tls_session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let (_, tls_rx) = tls_client
        .subscribe_session_events_with_wake(&tls_session, None)
        .unwrap();
    wait_until("cli tls lease active", Duration::from_secs(3), || {
        status_cmd()["connected_clients"] == 1
    });

    // Revoke client via CLI and confirm immediate online stream & lease disconnect; unknown ID fails.
    let revoke_out = Command::new(BIN)
        .args(["daemon", "clients", "revoke", &client_id])
        .arg(&config_path)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    assert!(revoke_out.status.success());
    let disconnect_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match tls_rx.recv_timeout(Duration::from_millis(25)) {
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(_) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                assert!(
                    Instant::now() < disconnect_deadline,
                    "CLI revoke did not disconnect active TLS event stream promptly"
                );
            }
        }
    }
    wait_until("cli tls lease severed", Duration::from_secs(3), || {
        status_cmd()["connected_clients"] == 0
    });
    tls_client.detach();
    let revoke_missing = Command::new(BIN)
        .args(["daemon", "clients", "revoke", "cli_nonexistent"])
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .output()
        .unwrap();
    assert!(!revoke_missing.status.success());

    let list_after = Command::new(BIN)
        .args(["daemon", "clients", "list"])
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .arg("--json")
        .output()
        .unwrap();
    let listed_after: Vec<Value> = serde_json::from_slice(&list_after.stdout).unwrap();
    assert_eq!(listed_after[0]["revoked"], true);

    let stop_out = Command::new(BIN)
        .args(["daemon", "stop"])
        .arg(&config_path)
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--home-dir")
        .arg(&root)
        .output()
        .unwrap();
    assert!(stop_out.status.success());
    assert!(child.wait().unwrap().success());
}
