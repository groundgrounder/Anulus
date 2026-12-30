use anulus_core::{
    AnulusHost, Config, HostSessionEvent, Role,
    agent::{AgentEvent, ApprovalDecision, SessionState, UserInputAnswer, UserInputResponse},
    daemon::{DaemonServeOptions, instance_key, query_status, serve_daemon, stop_daemon},
    orchestrator::{HostOptions, SessionRequest},
};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const ENGINE_SECRET: &str = "shared-daemon-engine-secret-99";
const PROXY_URL: &str = "http://daemon-user:shared-daemon-proxy-secret-88@127.0.0.1:8080";
const PROXY_SECRET: &str = "shared-daemon-proxy-secret-88";
const WORKSPACE: &str = "area";

struct DaemonFixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    config_path: PathBuf,
    data_dir: PathBuf,
    skills_dir: PathBuf,
}

impl DaemonFixture {
    fn new(deep_data_dir: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for name in ["root", WORKSPACE, "skills"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        let data_dir = if deep_data_dir {
            let deep = root.join(
                "very-long-runtime-directory-segment-one/very-long-runtime-directory-segment-two/very-long-runtime-directory-segment-three/data",
            );
            fs::create_dir_all(&deep).unwrap();
            assert!(
                deep.as_os_str().as_encoded_bytes().len() > 108,
                "data_dir should exceed sun_path length: {}",
                deep.display()
            );
            deep
        } else {
            let dir = root.join("data");
            fs::create_dir_all(&dir).unwrap();
            dir
        };
        let mock = root.join("mock_protocol_engine.py");
        fs::write(
            &mock,
            include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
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
protocol_model_arg = "--model"
protocol_permission_mode = "interactive"
enforce_landlock = false

[engines.example.protocol_env]
EXAMPLE_API_KEY = "{ENGINE_SECRET}"
HTTP_PROXY = "{PROXY_URL}"

[profiles]
general = [{{ engine = "example" }}]

[host]
shared_daemon = true
idle_timeout_sec = 5
on_ui_close = "detach"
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
        HostOptions::new(
            "daemon-test",
            PathBuf::from("/usr/bin/false"),
            self.skills_dir.clone(),
        )
        .with_data_dir(self.data_dir.clone())
    }

    fn start_daemon(&self, idle_timeout: Duration) -> (Arc<AtomicBool>, thread::JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let config_path = self.config_path.clone();
        let home_dir = self.root.clone();
        let config = self.load_config();
        let options = self.options();
        let handle = thread::spawn(move || {
            serve_daemon(
                DaemonServeOptions {
                    config_path,
                    home_dir,
                    config,
                    options,
                    idle_timeout,
                },
                || stop_flag.load(Ordering::Acquire),
            )
            .unwrap();
        });
        wait_until("daemon ready", Duration::from_secs(5), || {
            query_status(&self.config_path, &self.data_dir).is_ok_and(|status| status.running)
        });
        (stop, handle)
    }
}

fn wait_until(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {label}");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn endpoint_file(fixture: &DaemonFixture) -> PathBuf {
    let key = instance_key(&fixture.config_path, &fixture.data_dir).unwrap();
    fixture
        .data_dir
        .join("daemon")
        .join(format!("endpoint-{key}.json"))
}

fn read_endpoint_json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn send_raw_frame(socket: &Path, payload: &serde_json::Value) -> serde_json::Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    let mut line = serde_json::to_vec(payload).unwrap();
    line.push(b'\n');
    stream.write_all(&line).unwrap();
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    reader.read_line(&mut response).unwrap();
    serde_json::from_str(&response).unwrap()
}

fn turn_count(json: &str) -> usize {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    value["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| matches!(entry["kind"].as_str(), Some("user" | "governance")))
        .count()
}

#[test]
fn long_data_dir_uses_short_private_socket_and_rejects_unauthorized_clients() {
    let fixture = DaemonFixture::new(true);
    let (_stop, handle) = fixture.start_daemon(Duration::from_secs(5));

    let ep_path = endpoint_file(&fixture);
    assert_eq!(mode(&fixture.data_dir.join("daemon")), 0o700);
    assert_eq!(mode(&ep_path), 0o600);
    let ep = read_endpoint_json(&ep_path);
    let socket_path = PathBuf::from(ep["socket_path"].as_str().unwrap());
    let token = ep["token"].as_str().unwrap().to_owned();
    assert!(socket_path.as_os_str().as_encoded_bytes().len() <= 96);
    assert_eq!(mode(&socket_path), 0o600);
    assert_eq!(mode(socket_path.parent().unwrap()), 0o700);

    let unauthorized_rpc = send_raw_frame(
        &socket_path,
        &json!({
            "token": "0".repeat(token.len()),
            "request": { "op": "status" }
        }),
    );
    assert_eq!(unauthorized_rpc["type"], "error");
    assert_eq!(unauthorized_rpc["error"]["kind"], "unauthorized");
    assert!(!unauthorized_rpc.to_string().contains(&token));

    let unauthorized_sub = send_raw_frame(
        &socket_path,
        &json!({
            "token": "wrong-token",
            "request": { "op": "subscribe_session_events", "session_id": "missing", "client_id": null }
        }),
    );
    assert_eq!(unauthorized_sub["type"], "unauthorized");
    assert!(!unauthorized_sub.to_string().contains(&token));

    let status = query_status(&fixture.config_path, &fixture.data_dir).unwrap();
    assert!(status.running);
    assert_eq!(status.pid, Some(std::process::id()));
    assert_eq!(status.active_sessions, 0);

    assert!(
        stop_daemon(
            &fixture.config_path,
            &fixture.data_dir,
            Duration::from_secs(5)
        )
        .unwrap()
    );
    handle.join().unwrap();
    assert!(!ep_path.exists());
    assert!(!socket_path.exists());
    assert!(!socket_path.parent().unwrap().exists());
    assert!(
        !stop_daemon(
            &fixture.config_path,
            &fixture.data_dir,
            Duration::from_secs(5)
        )
        .unwrap()
    );
}

#[test]
fn dual_clients_sync_events_approvals_inputs_redaction_detach_and_idle_exit() {
    let fixture = DaemonFixture::new(false);
    let (_stop, handle) = fixture.start_daemon(Duration::from_millis(250));

    let client_a = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    let client_b = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    assert!(client_a.is_remote());
    assert!(client_b.is_remote());

    let session_id = client_a
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            WORKSPACE,
            "general",
        ))
        .unwrap();
    wait_until("session ready", Duration::from_secs(5), || {
        client_b
            .session_protocol(&session_id)
            .is_some_and(|protocol| {
                protocol.state == SessionState::Ready
                    && protocol.capabilities.is_some()
                    && protocol.engine_session_id.is_some()
                    && !protocol.controls.models.is_empty()
            })
    });

    let first_update = client_b.overview_if_changed(None).unwrap();
    assert!(
        first_update
            .overview
            .as_ref()
            .unwrap()
            .sessions
            .iter()
            .any(|row| row.session_id == session_id)
    );
    let first_unchanged = client_b
        .overview_if_changed(Some(first_update.revision))
        .unwrap();
    let second_unchanged = client_b
        .overview_if_changed(Some(first_update.revision))
        .unwrap();
    assert!(first_unchanged.overview.is_none());
    assert!(second_unchanged.overview.is_none());
    assert_eq!(first_unchanged.revision, first_update.revision);
    assert_eq!(second_unchanged.revision, first_update.revision);

    let wake_count_a = Arc::new(AtomicUsize::new(0));
    let wake_count_b = Arc::new(AtomicUsize::new(0));
    let wc_a = wake_count_a.clone();
    let wc_b = wake_count_b.clone();
    let (init_a, rx_a) = client_a
        .subscribe_session_events_with_wake(
            &session_id,
            Some(Arc::new(move || {
                wc_a.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .unwrap();
    let (init_b, rx_b) = client_b
        .subscribe_session_events_with_wake(
            &session_id,
            Some(Arc::new(move || {
                wc_b.fetch_add(1, Ordering::Relaxed);
            })),
        )
        .unwrap();
    assert!(!init_a.is_empty());
    assert!(!init_b.is_empty());

    fn drain_until(
        rx: &mpsc::Receiver<HostSessionEvent>,
        label: &str,
        mut stop: impl FnMut(&HostSessionEvent) -> bool,
    ) -> Vec<HostSessionEvent> {
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => {
                    let done = stop(&event);
                    collected.push(event);
                    if done {
                        return collected;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!(
            "timed out waiting for {label}; saw {} events",
            collected.len()
        );
    }

    // Turn 1: secrets must be redacted across streaming events and persisted transcript.
    client_a
        .submit_turn(&session_id, "FFI_SECRETS".into())
        .unwrap();
    let turn1_b = drain_until(&rx_b, "turn 1 finish on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    let joined_b = format!("{turn1_b:?}");
    assert!(
        joined_b.contains("[redacted]"),
        "expected redaction: {joined_b}"
    );
    assert!(
        !joined_b.contains(ENGINE_SECRET),
        "engine secret leaked: {joined_b}"
    );
    assert!(
        !joined_b.contains(PROXY_URL) && !joined_b.contains(PROXY_SECRET),
        "proxy secret leaked: {joined_b}"
    );
    assert!(wake_count_b.load(Ordering::Relaxed) > 0);
    let _ = drain_until(&rx_a, "turn 1 finish on A", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    wait_until("turn 1 transcript flushed", Duration::from_secs(5), || {
        client_b
            .load_session_transcript(&session_id)
            .ok()
            .flatten()
            .is_some_and(|raw| turn_count(&raw) >= 1)
    });
    let t1_disk = client_b
        .load_session_transcript(&session_id)
        .unwrap()
        .unwrap();
    assert!(!t1_disk.contains(ENGINE_SECRET));
    assert!(!t1_disk.contains(PROXY_URL) && !t1_disk.contains(PROXY_SECRET));
    assert!(t1_disk.contains("[redacted]"));

    // Turn 2: Client A triggers approval; Client B decides it; Client A observes resolution.
    client_a
        .submit_turn(&session_id, "DEMO_APPROVAL".into())
        .unwrap();
    let req_b = drain_until(&rx_b, "approval request on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(_))
        )
    });
    let approval_id = req_b
        .iter()
        .find_map(|event| match event {
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(req)) => Some(req.id),
            _ => None,
        })
        .unwrap();
    client_b
        .decide_approval(&session_id, approval_id, ApprovalDecision::AllowOnce)
        .unwrap();
    let resolved_a = drain_until(&rx_a, "approval resolved on A", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    assert!(resolved_a.iter().any(|event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::ApprovalResolved { .. })
        )
    }));
    let _ = drain_until(&rx_b, "turn 2 finish on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });

    // Turn 3: Client A triggers user input; Client B responds; both finish.
    client_a
        .submit_turn(&session_id, "DEMO_INPUT".into())
        .unwrap();
    let input_b = drain_until(&rx_b, "user input request on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::UserInputRequested(_))
        )
    });
    let input_req = input_b
        .iter()
        .find_map(|event| match event {
            HostSessionEvent::Agent(AgentEvent::UserInputRequested(req)) => Some(req.clone()),
            _ => None,
        })
        .unwrap();
    assert!(
        !client_b
            .pending_user_inputs(&session_id)
            .unwrap()
            .is_empty()
    );
    client_b
        .respond_user_input(
            &session_id,
            input_req.id,
            UserInputResponse::Submit(vec![
                UserInputAnswer {
                    field_id: "q1".into(),
                    values: vec!["blue".into()],
                    bool_value: None,
                },
                UserInputAnswer {
                    field_id: "q2".into(),
                    values: vec!["pass-value".into()],
                    bool_value: None,
                },
            ]),
        )
        .unwrap();
    let input_done_a = drain_until(&rx_a, "user input resolved on A", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    assert!(input_done_a.iter().any(|event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::UserInputResolved { .. })
        )
    }));
    let _ = drain_until(&rx_b, "turn 3 finish on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    wait_until("turn 3 transcript flushed", Duration::from_secs(5), || {
        client_b
            .load_session_transcript(&session_id)
            .ok()
            .flatten()
            .is_some_and(|raw| turn_count(&raw) >= 3)
    });

    // Stale snapshots from lagging clients must never overwrite newer disk transcripts.
    let stale_one_turn = json!({
        "version": 1,
        "entries": [
            {"kind": "user", "text": "stale"},
            {"kind": "assistant", "text": "stale", "thoughts": [], "tools": [], "approvals": [], "status": "completed"}
        ]
    })
    .to_string();
    assert!(
        !client_b
            .save_session_transcript_bounded(&session_id, &stale_one_turn)
            .unwrap()
    );
    client_a
        .save_session_transcript(&session_id, &stale_one_turn)
        .unwrap();
    let persisted = client_b
        .load_session_transcript(&session_id)
        .unwrap()
        .unwrap();
    assert_eq!(turn_count(&persisted), 3);

    // Detach Client A while session is running; Client B keeps working normally.
    client_a.request_session_shutdown();
    drop(rx_a);
    drop(client_a);
    let mid_status = query_status(&fixture.config_path, &fixture.data_dir).unwrap();
    assert!(mid_status.running);
    assert_eq!(mid_status.active_sessions, 1);
    assert_eq!(mid_status.connected_clients, 1);

    client_b
        .submit_turn(&session_id, "AFTER_DETACH".into())
        .unwrap();
    let _ = drain_until(&rx_b, "turn 4 finish on B", |event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
        )
    });
    assert!(wake_count_a.load(Ordering::Relaxed) > 0);

    // Kill session cleanly, detach Client B, and confirm idle auto-exit cleans endpoint & socket.
    client_b.kill_session(&session_id).unwrap();
    wait_until("session exited", Duration::from_secs(5), || {
        client_b
            .session_protocol(&session_id)
            .is_some_and(|state| state.state == SessionState::Exited)
    });
    drop(rx_b);
    drop(client_b);

    let ep_path = endpoint_file(&fixture);
    wait_until("daemon idle auto-exit", Duration::from_secs(5), || {
        !ep_path.exists()
            && !query_status(&fixture.config_path, &fixture.data_dir)
                .unwrap()
                .running
    });
    handle.join().unwrap();
}
