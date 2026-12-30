use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role,
    agent::{AgentEvent, SessionState},
    daemon::instance_key,
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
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
        for name in ["root", WORKSPACE, "skills"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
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
