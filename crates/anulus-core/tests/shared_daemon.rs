use anulus_core::{
    AnulusHost, BriefVersion, Config, Event, EventKind, HostSessionEvent, ReasonCode, Role,
    StatsFilter, StatsReport, Usage,
    agent::{AgentEvent, ApprovalDecision, SessionState, UserInputAnswer, UserInputResponse},
    daemon::{DaemonServeOptions, instance_key, query_status, serve_daemon, stop_daemon},
    ledger::append_event,
    orchestrator::{HostOptions, SessionRequest},
    stats::{AttributedQuality, CostTotals, FamilyStats, GroupStats, Metrics, ModelStats},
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

fn parse_ts(raw: &str) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(raw).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn make_event(
    event_id: &str,
    ts: &str,
    host: &str,
    task_id: &str,
    job_id: Option<&str>,
    parent_job_id: Option<&str>,
    role: Role,
    kind: EventKind,
    engine: &str,
    model: &str,
    model_family: &str,
    profile: &str,
    duration_sec: Option<u64>,
    reason_code: Option<ReasonCode>,
    usage: Option<Usage>,
    summary: &str,
) -> Event {
    let mut event = Event::new(host.into(), task_id.into(), role, kind).unwrap();
    event.event_id = event_id.into();
    event.ts = parse_ts(ts);
    event.job_id = job_id.map(Into::into);
    event.parent_job_id = parent_job_id.map(Into::into);
    event.brief_version = Some(BriefVersion::FIRST);
    event.engine = Some(engine.into());
    event.model = Some(model.into());
    event.model_family = Some(model_family.into());
    event.profile = Some(profile.into());
    event.duration_sec = duration_sec;
    event.reason_code = reason_code;
    event.usage = usage;
    event.summary = Some(summary.into());
    event
}

fn assert_f64_close(left: f64, right: f64, context: &str) {
    assert!(
        (left - right).abs() <= 1e-15,
        "{context}: left={left:?}, right={right:?}"
    );
}

fn assert_opt_f64_close(left: Option<f64>, right: Option<f64>, context: &str) {
    match (left, right) {
        (Some(a), Some(b)) => assert_f64_close(a, b, context),
        (None, None) => {}
        _ => panic!("{context}: left={left:?}, right={right:?}"),
    }
}

fn assert_cost_eq(left: &CostTotals, right: &CostTotals, context: &str) {
    // serde_json without float_roundtrip may shift summed f64 costs by 1 ULP across JSON IPC.
    assert_f64_close(
        left.actual_usd,
        right.actual_usd,
        &format!("{context}.actual_usd"),
    );
    assert_f64_close(
        left.estimated_usd,
        right.estimated_usd,
        &format!("{context}.estimated_usd"),
    );
    assert_eq!(
        left.actual_samples, right.actual_samples,
        "{context}.actual_samples"
    );
    assert_eq!(
        left.estimated_samples, right.estimated_samples,
        "{context}.estimated_samples"
    );
}

fn assert_metrics_eq(left: &Metrics, right: &Metrics, context: &str) {
    assert_eq!(left.total_runs, right.total_runs, "{context}.total_runs");
    assert_eq!(left.deliveries, right.deliveries, "{context}.deliveries");
    assert_eq!(
        left.verify_passed, right.verify_passed,
        "{context}.verify_passed"
    );
    assert_eq!(
        left.verify_rework, right.verify_rework,
        "{context}.verify_rework"
    );
    assert_opt_f64_close(
        left.rework_rate,
        right.rework_rate,
        &format!("{context}.rework_rate"),
    );
    assert_opt_f64_close(
        left.tech_bug_rework_rate,
        right.tech_bug_rework_rate,
        &format!("{context}.tech_bug_rework_rate"),
    );
    assert_eq!(
        left.reason_codes, right.reason_codes,
        "{context}.reason_codes"
    );
    assert_eq!(left.failures, right.failures, "{context}.failures");
    assert_eq!(left.env_issues, right.env_issues, "{context}.env_issues");
    assert_opt_f64_close(
        left.mean_duration_sec,
        right.mean_duration_sec,
        &format!("{context}.mean_duration_sec"),
    );
    assert_opt_f64_close(
        left.median_duration_sec,
        right.median_duration_sec,
        &format!("{context}.median_duration_sec"),
    );
    assert_eq!(
        left.p90_duration_sec, right.p90_duration_sec,
        "{context}.p90_duration_sec"
    );
    assert_eq!(left.tokens, right.tokens, "{context}.tokens");
    assert_opt_f64_close(
        left.cache_hit_rate,
        right.cache_hit_rate,
        &format!("{context}.cache_hit_rate"),
    );
    assert_cost_eq(&left.cost, &right.cost, &format!("{context}.cost"));
}

fn assert_model_stats_eq(left: &[ModelStats], right: &[ModelStats], context: &str) {
    assert_eq!(left.len(), right.len(), "{context}.len");
    for (idx, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(a.name, b.name, "{context}[{idx}].name");
        assert_metrics_eq(&a.metrics, &b.metrics, &format!("{context}[{idx}].metrics"));
    }
}

fn assert_group_stats_eq(left: &[GroupStats], right: &[GroupStats], context: &str) {
    assert_eq!(left.len(), right.len(), "{context}.len");
    for (idx, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(a.name, b.name, "{context}[{idx}].name");
        assert_metrics_eq(&a.metrics, &b.metrics, &format!("{context}[{idx}].metrics"));
    }
}

fn assert_family_stats_eq(left: &[FamilyStats], right: &[FamilyStats], context: &str) {
    assert_eq!(left.len(), right.len(), "{context}.len");
    for (idx, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(a.name, b.name, "{context}[{idx}].name");
        assert_metrics_eq(&a.metrics, &b.metrics, &format!("{context}[{idx}].metrics"));
        assert_model_stats_eq(&a.models, &b.models, &format!("{context}[{idx}].models"));
    }
}

fn assert_quality_eq(left: &[AttributedQuality], right: &[AttributedQuality], context: &str) {
    assert_eq!(left.len(), right.len(), "{context}.len");
    for (idx, (a, b)) in left.iter().zip(right.iter()).enumerate() {
        assert_eq!(
            a.model_family, b.model_family,
            "{context}[{idx}].model_family"
        );
        assert_eq!(a.model, b.model, "{context}[{idx}].model");
        assert_eq!(
            a.verify_passed, b.verify_passed,
            "{context}[{idx}].verify_passed"
        );
        assert_eq!(
            a.verify_rework, b.verify_rework,
            "{context}[{idx}].verify_rework"
        );
        assert_eq!(a.tech_bug, b.tech_bug, "{context}[{idx}].tech_bug");
        assert_f64_close(
            a.rework_rate,
            b.rework_rate,
            &format!("{context}[{idx}].rework_rate"),
        );
        assert_f64_close(
            a.tech_bug_rework_rate,
            b.tech_bug_rework_rate,
            &format!("{context}[{idx}].tech_bug_rework_rate"),
        );
    }
}

fn assert_stats_report_eq(left: &StatsReport, right: &StatsReport, label: &str) {
    assert_metrics_eq(&left.overall, &right.overall, &format!("{label}.overall"));
    assert_family_stats_eq(
        &left.by_model_family,
        &right.by_model_family,
        &format!("{label}.by_model_family"),
    );
    assert_model_stats_eq(
        &left.by_model,
        &right.by_model,
        &format!("{label}.by_model"),
    );
    assert_group_stats_eq(
        &left.by_engine,
        &right.by_engine,
        &format!("{label}.by_engine"),
    );
    assert_group_stats_eq(
        &left.by_profile,
        &right.by_profile,
        &format!("{label}.by_profile"),
    );
    assert_group_stats_eq(
        &left.by_workspace,
        &right.by_workspace,
        &format!("{label}.by_workspace"),
    );
    assert_eq!(left.runs, right.runs, "{label}.runs");
    assert_quality_eq(
        &left.l3_attributed_quality,
        &right.l3_attributed_quality,
        &format!("{label}.l3_attributed_quality"),
    );
}

#[test]
fn shared_daemon_stats_report_matches_local_host_for_default_and_filtered_queries() {
    let fixture = DaemonFixture::new(false);
    let area_ledger = fixture.root.join(WORKSPACE).join("runs/seed.jsonl");
    let root_ledger = fixture.root.join("root/runs/seed.jsonl");

    // Seed multi-workspace, multi-host events covering Delivered, VerifyPassed,
    // VerifyRework (with parent_job_id + TechBug), and InteractiveTurn with
    // cache_write = 0 / > 0 plus actual and estimated costs.
    for event in [
        make_event(
            "evt_l3_1",
            "2027-01-01T01:00:00+00:00",
            "host-a",
            "TASK-1",
            Some("job_l3_1"),
            None,
            Role::L3,
            EventKind::Delivered,
            "example",
            "alpha-1",
            "alpha",
            "general",
            Some(120),
            Some(ReasonCode::Ok),
            Some(Usage {
                input_tokens: Some(100),
                output_tokens: Some(40),
                cache_read_tokens: Some(25),
                cache_write_tokens: Some(0),
                reasoning_tokens: Some(10),
                cost_usd: Some(0.12),
                cost_estimated: false,
            }),
            "l3 delivery 1",
        ),
        make_event(
            "evt_ver_1",
            "2027-01-01T02:00:00+00:00",
            "host-a",
            "TASK-1",
            Some("job_ver_1"),
            Some("job_l3_1"),
            Role::Verify,
            EventKind::VerifyPassed,
            "example",
            "beta-1",
            "beta",
            "verify",
            Some(30),
            Some(ReasonCode::Ok),
            Some(Usage {
                input_tokens: Some(50),
                output_tokens: Some(20),
                cache_read_tokens: Some(10),
                cache_write_tokens: Some(12),
                reasoning_tokens: Some(5),
                cost_usd: Some(0.05),
                cost_estimated: true,
            }),
            "verify passed 1",
        ),
        make_event(
            "evt_l3_2",
            "2027-01-01T03:00:00+00:00",
            "host-a",
            "TASK-2",
            Some("job_l3_2"),
            None,
            Role::L3,
            EventKind::Delivered,
            "example",
            "alpha-1",
            "alpha",
            "general",
            Some(90),
            Some(ReasonCode::Ok),
            Some(Usage {
                input_tokens: Some(80),
                output_tokens: Some(30),
                cache_read_tokens: Some(16),
                cache_write_tokens: Some(18),
                reasoning_tokens: Some(8),
                cost_usd: Some(0.09),
                cost_estimated: false,
            }),
            "l3 delivery 2",
        ),
        make_event(
            "evt_ver_2",
            "2027-01-01T04:00:00+00:00",
            "host-b",
            "TASK-2",
            Some("job_ver_2"),
            Some("job_l3_2"),
            Role::Verify,
            EventKind::VerifyRework,
            "example",
            "gamma-1",
            "gamma",
            "verify",
            Some(45),
            Some(ReasonCode::TechBug),
            Some(Usage {
                input_tokens: Some(70),
                output_tokens: Some(25),
                cache_read_tokens: Some(15),
                cache_write_tokens: Some(0),
                reasoning_tokens: Some(7),
                cost_usd: Some(0.07),
                cost_estimated: true,
            }),
            "verify rework 2",
        ),
    ] {
        append_event(&area_ledger, &event).unwrap();
    }

    for event in [
        make_event(
            "evt_int_1",
            "2027-01-01T05:00:00+00:00",
            "host-a",
            "INT-1",
            None,
            None,
            Role::L2Interactive,
            EventKind::InteractiveTurn,
            "example",
            "alpha-1",
            "alpha",
            "l2",
            Some(10),
            None,
            Some(Usage {
                input_tokens: Some(90),
                output_tokens: Some(25),
                cache_read_tokens: Some(20),
                cache_write_tokens: Some(24),
                reasoning_tokens: Some(6),
                cost_usd: Some(0.06),
                cost_estimated: false,
            }),
            "interactive turn 1",
        ),
        make_event(
            "evt_int_2",
            "2027-01-01T06:00:00+00:00",
            "host-b",
            "INT-2",
            None,
            None,
            Role::L2Interactive,
            EventKind::InteractiveTurn,
            "example",
            "beta-1",
            "beta",
            "l2",
            Some(12),
            None,
            Some(Usage {
                input_tokens: Some(70),
                output_tokens: Some(20),
                cache_read_tokens: Some(15),
                cache_write_tokens: Some(0),
                reasoning_tokens: Some(4),
                cost_usd: Some(0.04),
                cost_estimated: true,
            }),
            "interactive turn 2",
        ),
    ] {
        append_event(&root_ledger, &event).unwrap();
    }

    let local_host = AnulusHost::new(fixture.load_config(), fixture.options()).unwrap();
    let (_stop, handle) = fixture.start_daemon(Duration::from_secs(5));
    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    assert!(client.is_remote());

    let start = parse_ts("2027-01-01T03:00:00+00:00");
    let end = parse_ts("2027-01-01T05:30:00+00:00");
    let cases = [
        ("default", StatsFilter::default()),
        (
            "workspace=area",
            StatsFilter {
                workspace: Some(WORKSPACE),
                ..StatsFilter::default()
            },
        ),
        (
            "workspace=root",
            StatsFilter {
                workspace: Some("root"),
                ..StatsFilter::default()
            },
        ),
        (
            "host=host-a",
            StatsFilter {
                host: Some("host-a"),
                ..StatsFilter::default()
            },
        ),
        (
            "host=host-b",
            StatsFilter {
                host: Some("host-b"),
                ..StatsFilter::default()
            },
        ),
        (
            "start",
            StatsFilter {
                start: Some(start),
                ..StatsFilter::default()
            },
        ),
        (
            "start+end",
            StatsFilter {
                start: Some(start),
                end: Some(end),
                ..StatsFilter::default()
            },
        ),
        (
            "workspace+host+start",
            StatsFilter {
                workspace: Some(WORKSPACE),
                host: Some("host-a"),
                start: Some(start),
                ..StatsFilter::default()
            },
        ),
    ];

    for (label, filter) in cases {
        let local = local_host.stats_report(&filter).unwrap();
        let remote = client.stats_report(&filter).unwrap();
        assert_stats_report_eq(&remote, &local, label);
        if label == "default" {
            assert_eq!(remote.overall.tokens.input, 460);
            assert_eq!(remote.overall.tokens.output, 160);
            assert_eq!(remote.overall.tokens.cache_read, 101);
            assert_eq!(remote.overall.tokens.cache_write, 54);
            assert_eq!(remote.overall.tokens.reasoning, 40);
            assert!(remote.overall.cost.actual_samples > 0);
            assert!(remote.overall.cost.estimated_samples > 0);
            assert!(!remote.l3_attributed_quality.is_empty());
        }
    }

    client.request_session_shutdown();
    drop(client);
    assert!(
        stop_daemon(
            &fixture.config_path,
            &fixture.data_dir,
            Duration::from_secs(5)
        )
        .unwrap()
    );
    handle.join().unwrap();
}

#[test]
fn shared_daemon_stats_report_drains_large_multichunk_response() {
    let fixture = DaemonFixture::new(false);
    let area_ledger = fixture.root.join(WORKSPACE).join("runs/large.jsonl");
    let root_ledger = fixture.root.join("root/runs/large.jsonl");
    let padding = "summary-segment-".repeat(16);

    for idx in 0..250usize {
        let ts = format!(
            "2027-01-01T{:02}:{:02}:{:02}+00:00",
            idx / 3600,
            (idx / 60) % 60,
            idx % 60
        );
        let host = if idx % 2 == 0 { "host-a" } else { "host-b" };
        let path = if idx % 3 == 0 {
            &root_ledger
        } else {
            &area_ledger
        };
        let event = make_event(
            &format!("evt_bulk_{idx:04}"),
            &ts,
            host,
            &format!("BULK-{idx:04}"),
            Some(&format!("job_bulk_{idx:04}")),
            None,
            Role::L3,
            EventKind::Delivered,
            "example",
            "alpha-1",
            "alpha",
            "general",
            Some(10 + (idx as u64 % 50)),
            Some(ReasonCode::Ok),
            Some(Usage {
                input_tokens: Some(1_000 + idx as u64),
                output_tokens: Some(250 + idx as u64),
                cache_read_tokens: Some(100),
                cache_write_tokens: Some(if idx % 2 == 0 { 0 } else { 20 }),
                reasoning_tokens: Some(15),
                cost_usd: Some(0.01),
                cost_estimated: idx % 2 == 1,
            }),
            &format!("bulk delivery {idx:04} {padding}"),
        );
        append_event(path, &event).unwrap();
    }

    let local_host = AnulusHost::new(fixture.load_config(), fixture.options()).unwrap();
    let local = local_host.stats_report(&StatsFilter::default()).unwrap();
    let encoded_size = serde_json::to_vec(&local).unwrap().len();
    assert!(
        encoded_size > 64 * 1024,
        "expected serialized stats report > 64 KB, got {encoded_size} bytes"
    );

    let (_stop, handle) = fixture.start_daemon(Duration::from_secs(5));
    let client = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    assert!(client.is_remote());

    let remote = client.stats_report(&StatsFilter::default()).unwrap();
    assert_eq!(remote, local);

    client.request_session_shutdown();
    drop(client);
    assert!(
        stop_daemon(
            &fixture.config_path,
            &fixture.data_dir,
            Duration::from_secs(5)
        )
        .unwrap()
    );
    handle.join().unwrap();
}

#[test]
fn leaseless_subscription_reclaims_active_streams_on_eof_and_writes_zero_bytes_when_idle() {
    use std::io::Read;

    let fixture = DaemonFixture::new(false);
    let (_stop, handle) = fixture.start_daemon(Duration::from_secs(10));

    let ep = read_endpoint_json(&endpoint_file(&fixture));
    let socket_path = PathBuf::from(ep["socket_path"].as_str().unwrap());
    let token = ep["token"].as_str().unwrap().to_owned();

    // Open one idle session via an attached client.
    let controller = AnulusHost::attach_or_spawn(
        &fixture.config_path,
        &fixture.root,
        fixture.load_config(),
        fixture.options(),
    )
    .unwrap();
    let session = controller
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            WORKSPACE,
            "general",
        ))
        .unwrap();
    wait_until("session ready", Duration::from_secs(5), || {
        controller
            .session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    let open_leaseless_sub = |sock: &Path, tok: &str, sid: &str| -> BufReader<UnixStream> {
        let mut stream = UnixStream::connect(sock).unwrap();
        let req = json!({
            "token": tok,
            "request": {
                "op": "subscribe_session_events",
                "session_id": sid,
                "client_id": null
            }
        });
        let mut payload = serde_json::to_vec(&req).unwrap();
        payload.push(b'\n');
        stream.write_all(&payload).unwrap();
        stream.flush().unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let frame: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(frame["type"], "initial", "{frame}");
        reader
    };

    let mut sub_alive = open_leaseless_sub(&socket_path, &token, &session);
    let sub_abrupt = open_leaseless_sub(&socket_path, &token, &session);
    wait_until("2 active streams", Duration::from_secs(5), || {
        query_status(&fixture.config_path, &fixture.data_dir).is_ok_and(|st| st.active_streams == 2)
    });

    // Wait several idle peer-check intervals (>250ms) and verify 0 bytes were written to sub_alive.
    thread::sleep(Duration::from_millis(250));
    sub_alive.get_mut().set_nonblocking(true).unwrap();
    let mut probe = [0u8; 16];
    let err = sub_alive.read(&mut probe).unwrap_err();
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::WouldBlock,
        "server must write 0 bytes to an idle live subscription"
    );

    // Abruptly close sub_abrupt socket without Lease or Unsubscribe RPC.
    drop(sub_abrupt);
    let reclaim_start = Instant::now();
    wait_until(
        "abruptly closed lease-less stream reclaimed",
        Duration::from_secs(3),
        || {
            query_status(&fixture.config_path, &fixture.data_dir)
                .is_ok_and(|st| st.active_streams == 1)
        },
    );
    assert!(
        reclaim_start.elapsed() < Duration::from_secs(2),
        "abruptly closed lease-less subscription must be reclaimed promptly"
    );

    // Verify sub_alive STILL received 0 bytes while idle.
    let err2 = sub_alive.read(&mut probe).unwrap_err();
    assert_eq!(
        err2.kind(),
        std::io::ErrorKind::WouldBlock,
        "server must still write 0 bytes to live idle subscription"
    );

    // Abruptly close the last lease-less subscription and confirm active_streams drops to 0.
    drop(sub_alive);
    wait_until(
        "all lease-less streams reclaimed",
        Duration::from_secs(3),
        || {
            query_status(&fixture.config_path, &fixture.data_dir)
                .is_ok_and(|st| st.active_streams == 0)
        },
    );

    controller.kill_session(&session).unwrap();
    controller.request_session_shutdown();
    drop(controller);
    assert!(
        stop_daemon(
            &fixture.config_path,
            &fixture.data_dir,
            Duration::from_secs(5)
        )
        .unwrap()
    );
    handle.join().unwrap();
}
