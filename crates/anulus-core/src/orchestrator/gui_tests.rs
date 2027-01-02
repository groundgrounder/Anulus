use super::*;
use crate::{HomeMode, RuntimeSettings, ledger::TaskStatus};
use anulus_agent::{AgentEvent, PermissionMode, SessionState, TurnStatus, UserInputResponse};
use std::sync::mpsc::RecvTimeoutError;

const MOCK_ACP: &str = r#"import json, os, sys, threading, time
from pathlib import Path

session = "engine-gui-mock"
env = {}
pending = None
scratch_records = os.environ.get("FIXTURE_SCRATCH_RECORDS")

def reply(frame, result):
    print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": result}), flush=True)

def finish(frame, reason):
    reply(frame, {"stopReason": reason, "modelId": "confirmed-mock",
                  "usage": {"inputTokens": 4, "outputTokens": 2}})

def finish_scratch_turn(frame, release):
    while not release.exists():
        time.sleep(0.01)
    if release.read_text() == "exit":
        os._exit(41)
    finish(frame, "end_turn")

for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
        }}), flush=True)
    elif method in ("session/new", "session/load"):
        env = {item["name"]: item["value"] for item in params["mcpServers"][0]["env"]}
        if "--fail-open" in sys.argv:
            print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"error":{"code":429,"message":"Fixture quota reached"}}), flush=True)
            continue
        credential = os.environ.get("FIXTURE_API_KEY")
        if credential:
            session = "engine-" + credential
        if method == "session/load" and credential:
            print(json.dumps({"jsonrpc": "2.0", "method":"session/update", "params":{
                "sessionId":params["sessionId"], "update":{
                    "sessionUpdate":"agent_message_chunk",
                    "content":{"type":"text","text":"Prior output " + credential}
                }
            }}), flush=True)
        if scratch_records:
            scratch_id = env["ANULUS_SESSION_ID"]
            scratch_tmp = Path(os.environ["TMPDIR"])
            (scratch_tmp / scratch_id).write_text(scratch_id)
            record = Path(scratch_records) / scratch_id
            staged_record = record.with_suffix(".new")
            staged_record.write_text(str(scratch_tmp))
            staged_record.rename(record)
        print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": {
            "sessionId": params.get("sessionId", session),
            "models": {"currentModelId": credential or "confirmed-mock"},
        }}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "user-input" or (text.startswith("[ANULUS START]") and Path("ask-user-input").is_file()):
            pending = frame
            print(json.dumps({"jsonrpc": "2.0", "method":"elicitation/create", "id":"native-input", "params":{
                "sessionId": session, "message":"Enter a passphrase",
                "requestedSchema":{"required":["code"],"properties":{"code":{"type":"string","format":"password"}}},
            }}), flush=True)
            continue
        if text == "no-usage":
            reply(frame, {"stopReason": "end_turn", "usage": {"inputTokens": 0, "cachedReadTokens": 0}})
            continue
        if text == "interactive-usage":
            reply(frame, {"stopReason": "end_turn", "modelId": "gpt-" + os.environ.get("FIXTURE_API_KEY", "mock"),
                          "usage": {"inputTokens": 7, "outputTokens": 3, "cachedReadTokens": 0}})
            continue
        if scratch_records and env.get("ANULUS_JOB_ID") and text.startswith("[ANULUS START]"):
            threading.Thread(target=finish_scratch_turn,
                             args=(frame, record.with_suffix(".release")), daemon=True).start()
            continue
        if "--capture-evidence" in sys.argv:
            with open("evidence-path.txt", "w", encoding="utf-8") as path:
                path.write(env.get("ANULUS_EVIDENCE_DIR", ""))
        if text == "burst":
            for i in range(60):
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": session,
                    "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"{i:04d}:" + "x" * 16 + "\n"}},
                }}), flush=True)
                if i < 10:
                    time.sleep(0.002)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "END-BURST"}},
            }}), flush=True)
        else:
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "RX " + text}},
            }}), flush=True)
        if text == "hold" or (text.startswith("[ANULUS START]") and env.get("ANULUS_JOB_ID")):
            pending = frame
        else:
            finish(frame, "end_turn")
    elif frame.get("id") == "native-input":
        if frame["result"]["action"] == "accept":
            code = frame["result"]["content"]["code"]
            for text in ("Echo " + code[:3], code[3:]):
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": session, "update": {"sessionUpdate":"agent_message_chunk",
                    "content":{"type":"text","text":text}},
                }}), flush=True)
        finish(pending, "end_turn")
        pending = None
    elif method == "session/cancel" and pending is not None:
        finish(pending, "cancelled")
        pending = None
    elif method == "session/close":
        if scratch_records and env.get("ANULUS_JOB_ID"):
            record.with_suffix(".closed").write_text((scratch_tmp / scratch_id).read_text())
        reply(frame, {})
        break
"#;

struct Fixture {
    root: tempfile::TempDir,
    host: AnulusHost,
    parent: String,
}

fn wait(mut test: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(6);
    while !test() {
        assert!(Instant::now() < deadline, "host fixture timed out");
        thread::sleep(Duration::from_millis(15));
    }
}

impl Fixture {
    fn new() -> Self {
        Self::with_scratch_mode(None)
    }

    fn with_scratch_mode(scratch_mode: Option<HomeMode>) -> Self {
        let root = tempfile::tempdir().unwrap();
        for path in [
            "root",
            "area/prompts",
            "area/reports",
            "code/one",
            "code/two",
        ] {
            fs::create_dir_all(root.path().join(path)).unwrap();
        }
        fs::write(
            root.path().join("area/prompts/TASK-v1.md"),
            "# Fixture\n\nScope: fixture checkout.\nA1: run the mock protocol.\n",
        )
        .unwrap();
        fs::write(
            root.path().join("area/plan.yaml"),
            "tasks:\n  - id: TASK\n    title: Example task\n",
        )
        .unwrap();
        let script = root.path().join("mock_acp.py");
        fs::write(&script, MOCK_ACP).unwrap();
        let handoff_workspace = if scratch_mode.is_some() {
            fs::create_dir(root.path().join("target")).unwrap();
            "\n[[level2]]\nid = \"target\"\npath = \"target\""
        } else {
            ""
        };
        let config = format!(
            r#"confirm_before_dispatch = true
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[[level3]]
id = "area/code"
path = "code"
level2 = "area"

[engines.mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {script:?}]
enforce_landlock = false
[engines.review]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {script:?}]
enforce_landlock = false
default_family = "review"

[profiles]
general = [{{engine = "mock"}}]
verify_strict = [{{engine = "review", model_family = "review"}}]
{handoff_workspace}
"#,
        );
        let start = root.path().join("config.toml");
        fs::write(&start, config).unwrap();
        let mut config = Config::load(&start, root.path()).unwrap();
        if let Some(mode) = scratch_mode {
            config.home_mode = mode;
            let records = root.path().join("scratch-records");
            fs::create_dir(&records).unwrap();
            for engine in config.engines.values_mut() {
                engine.protocol_env.insert(
                    "FIXTURE_SCRATCH_RECORDS".into(),
                    path_value(&records).unwrap(),
                );
            }
        }
        let host = AnulusHost::new(
            config,
            HostOptions::new("sample", "/bin/false".into(), root.path().into())
                .with_data_dir(root.path().join("history")),
        )
        .unwrap();
        let parent = host
            .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
            .unwrap();
        wait(|| {
            host.session_protocol(&parent)
                .is_some_and(|proto| proto.state == SessionState::Ready)
        });
        Self { root, host, parent }
    }

    fn dispatch(&self, dir: &str) -> (String, String) {
        let identity = Identity {
            session_id: self.parent.clone(),
            role: Role::L2Interactive,
            workspace: "area".into(),
        };
        let result = State::call(
            &self.host.state,
            &identity,
            Tool::AnulusDispatch,
            json!({
                "role":"L3","task_id":"TASK","brief_version":"v1","tier":"strict",
                "execution_cwd":self.root.path().join("code").join(dir),
                "report_path":format!("reports/TASK-{dir}.md"),
                "batch_id":"parallel", "auto_verify":false,
            }),
        );
        assert_eq!(result["ok"], true, "{result}");
        (
            result["job_id"].as_str().unwrap().into(),
            result["session_id"].as_str().unwrap().into(),
        )
    }
}

#[test]
fn host_keeps_dispatched_user_input_pending_and_redacts_the_answer() {
    let fixture = Fixture::new();
    fs::write(fixture.root.path().join("code/one/ask-user-input"), "").unwrap();
    let (job, session) = fixture.dispatch("one");
    let host = &fixture.host;
    host.confirm_dispatch(&job, true).unwrap();
    let (_, stream) = host.subscribe_session_events(&session).unwrap();
    wait(|| {
        host.pending_user_inputs(&session)
            .is_ok_and(|inputs| inputs.len() == 1)
    });
    let request = host.pending_user_inputs(&session).unwrap().pop().unwrap();
    let overview = host.overview_status().unwrap();
    assert!(overview.tasks[0].derived.awaiting_approval);
    let session_overview = host.session_protocol(&session).unwrap();
    assert_eq!(session_overview.state, SessionState::AwaitingApproval);
    assert!(session_overview.pending_approvals.is_empty());
    assert!(host.has_running_work());

    let secret = "test-user-input-passphrase";
    host.respond_user_input(
        &session,
        request.id,
        UserInputResponse::Submit(vec![anulus_agent::UserInputAnswer {
            field_id: request.fields[0].id.clone(),
            values: vec![secret.into()],
            bool_value: None,
        }]),
    )
    .unwrap();
    let mut text = String::new();
    loop {
        match stream.recv_timeout(Duration::from_secs(5)).unwrap() {
            HostSessionEvent::Agent(AgentEvent::TextDelta { text: next, .. }) => {
                text.push_str(&next)
            }
            HostSessionEvent::Agent(AgentEvent::TurnFinished { status, .. }) => {
                assert_eq!(status, TurnStatus::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "Echo [redacted]");
    assert!(host.pending_user_inputs(&session).unwrap().is_empty());
    assert!(
        !host.overview_status().unwrap().tasks[0]
            .derived
            .awaiting_approval
    );
    let ledger = fs::read_to_string(fixture.root.path().join("area/runs/sample.jsonl")).unwrap();
    assert!(!ledger.contains(secret));
}

#[test]
fn gui_atomic_event_subscription_replays_history_and_streams_turns() {
    let fixture = Fixture::new();
    fixture
        .host
        .submit_turn(&fixture.parent, "burst".into())
        .unwrap();
    thread::sleep(Duration::from_millis(12));
    let (mut events, receiver) = fixture
        .host
        .subscribe_session_events(&fixture.parent)
        .unwrap();
    while !events.iter().any(|event| {
        matches!(
            event,
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                status: TurnStatus::Completed,
                ..
            })
        )
    }) {
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(event) => events.push(event),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                panic!("structured session event stream incomplete")
            }
        }
    }
    assert!(events.iter().any(|event| matches!(
        event,
        HostSessionEvent::TurnSubmitted {
            text,
            origin: TurnOrigin::User,
            ..
        } if text == "burst"
    )));
    let collected: String = events
        .iter()
        .filter_map(|event| match event {
            HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. }) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let expected = (0..60)
        .map(|index| format!("{index:04}:{}\n", "x".repeat(16)))
        .collect::<String>();
    assert_eq!(collected, format!("{expected}END-BURST"));
}

#[test]
fn interactive_usage_is_available_on_completion_without_creating_tasks() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let secret = "fixture-interactive-key";
    let mut engines = host.configured_engines();
    engines
        .get_mut("mock")
        .unwrap()
        .protocol_env
        .insert("FIXTURE_API_KEY".into(), secret.into());
    host.update_settings_and_engines(host.runtime_settings(), engines, None)
        .unwrap();
    let l1 = host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();

    let filter = crate::StatsFilter::default();
    assert!(host.stats_report(&filter).unwrap().runs.is_empty());
    let before = host.overview_status().unwrap();
    for (session, role, workspace) in [
        (&fixture.parent, Role::L2Interactive, "area"),
        (&l1, Role::L1, "root"),
    ] {
        let (_, events) = host.subscribe_session_events(session).unwrap();
        for prompt in ["no-usage", "interactive-usage", "interactive-usage"] {
            host.submit_turn(session, prompt.into()).unwrap();
            loop {
                if let HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }) =
                    events.recv_timeout(Duration::from_secs(5)).unwrap()
                {
                    break;
                }
            }
        }
        let report = host.stats_report(&filter).unwrap();
        let runs = report
            .runs
            .iter()
            .filter(|run| run.task_id == *session)
            .collect::<Vec<_>>();
        assert_eq!(runs.len(), 2);
        for run in runs {
            assert_eq!(run.workspace, workspace);
            assert_eq!(run.latest_event, EventKind::InteractiveTurn);
            assert_eq!(run.role, role);
            assert_eq!(run.job_id, None);
            assert_eq!(run.profile, None);
            assert_eq!(run.summary, None);
            assert!(run.duration_sec.is_some());
            assert_eq!(run.usage.as_ref().unwrap().input_tokens, Some(7));
            assert_eq!(run.usage.as_ref().unwrap().output_tokens, Some(3));
            assert_eq!(run.usage.as_ref().unwrap().cache_read_tokens, Some(0));
        }
    }
    let shard = fixture.root.path().join("root/runs/sample.jsonl");
    let raw = fs::read_to_string(&shard).unwrap();
    assert!(!raw.contains(secret));
    assert!(!raw.contains("interactive-usage"));
    for record in raw.lines() {
        let event: Event = serde_json::from_str(record).unwrap();
        assert_eq!(event.session_id.as_deref(), Some(l1.as_str()));
        assert_eq!(
            event.engine_session_id.as_deref(),
            Some("engine-[redacted]")
        );
        assert_eq!(event.model.as_deref(), Some("gpt-[redacted]"));
        assert_eq!(event.model_family.as_deref(), Some("gpt"));
    }
    let report = host.stats_report(&filter).unwrap();
    assert_eq!(report.overall.total_runs, 0);
    assert_eq!(report.overall.tokens.input, 28);
    assert_eq!(report.overall.cache_hit_rate, Some(0.0));
    let after = host.overview_status().unwrap();
    let task_states = |overview: HostOverview| {
        overview
            .tasks
            .into_iter()
            .map(|task| ((task.workspace, task.task_id), task.derived))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(task_states(after), task_states(before));

    let result = State::call(
        &host.state,
        &caller(&fixture),
        Tool::AnulusRecordEvent,
        json!({"task_id":"TASK", "event":"interactive_turn"}),
    );
    assert_ne!(result["ok"], true);

    // An unwritable append still lets the engine finish and publish the turn.
    fs::write(&shard, "interrupted write").unwrap();
    let (_, events) = host.subscribe_session_events(&l1).unwrap();
    host.submit_turn(&l1, "interactive-usage".into()).unwrap();
    loop {
        if let HostSessionEvent::Agent(AgentEvent::TurnFinished { status, .. }) =
            events.recv_timeout(Duration::from_secs(5)).unwrap()
        {
            assert_eq!(status, TurnStatus::Completed);
            break;
        }
    }
    assert_eq!(fs::read_to_string(shard).unwrap(), "interrupted write");
}

#[test]
fn gui_overview_signoff_and_exit_retry_release_locks() {
    let fixture = Fixture::new();
    let (first, first_session) = fixture.dispatch("one");
    let (second, second_session) = fixture.dispatch("two");
    let host = &fixture.host;
    let overview = host.overview_status().unwrap();
    assert_eq!(
        overview
            .workspaces
            .iter()
            .map(|workspace| workspace.role)
            .collect::<Vec<_>>(),
        [Role::L1, Role::L2Interactive, Role::L3]
    );
    assert_eq!(overview.workspaces[2].parent.as_deref(), Some("area"));
    assert_eq!(overview.pending_dispatches.len(), 2);
    assert_eq!(overview.batches[0].total, 2);
    assert!(overview.tasks[0].derived.awaiting_approval);
    host.confirm_dispatch(&first, true).unwrap();
    host.confirm_dispatch(&second, true).unwrap();
    let overview = host.overview_status().unwrap();
    assert!(overview.pending_dispatches.is_empty());
    assert_eq!(overview.locks.len(), 2);
    let first_row = overview
        .sessions
        .iter()
        .find(|session| session.session_id == first_session)
        .unwrap();
    assert_eq!(
        first_row.parent_session_id.as_deref(),
        Some(fixture.parent.as_str())
    );
    assert_eq!(first_row.batch_id.as_deref(), Some("parallel"));
    let path = fixture.root.path().join("area/runs/sample.jsonl");
    let backup = fixture.root.path().join("ledger.backup");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();
    host.kill_session(&first_session).unwrap();
    wait(|| {
        host.overview_status()
            .unwrap()
            .diagnostics
            .contains_key(&first_session)
    });
    let overview = host.overview_status().unwrap();
    assert!(overview.diagnostics[&first_session].contains("3 attempts"));
    assert_eq!(overview.locks.len(), 1);
    assert_eq!(overview.batches[0].completed, 1);
    assert!(
        overview
            .sessions
            .iter()
            .find(|session| session.session_id == first_session)
            .unwrap()
            .protocol
            .exit
            .is_some()
    );
    assert!(!host.state.lock().unwrap().registry.contains(&first_session));
    let (_, receiver) = host.subscribe_session_events(&first_session).unwrap();
    assert!(matches!(
        receiver.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));

    fs::remove_dir(&path).unwrap();
    fs::rename(backup, &path).unwrap();
    host.kill_session(&second_session).unwrap();
    wait(|| host.overview_status().unwrap().locks.is_empty());
    for (task, kind) in [
        ("TASK", EventKind::HumanSignedOff),
        ("OTHER", EventKind::ManualOverride),
    ] {
        assert_eq!(
            host.record_human_event("area", task, kind, None, None, "confirmed")
                .unwrap()["ok"],
            true
        );
    }
    assert!(
        host.overview_status()
            .unwrap()
            .tasks
            .iter()
            .all(|task| task.derived.status == TaskStatus::Completed)
    );
    assert!(
        host.record_human_event("area", "TASK", EventKind::Dispatched, None, None, "")
            .is_err()
    );
    assert_eq!(
        host.stats_report(&crate::StatsFilter::default())
            .unwrap()
            .overall
            .total_runs,
        2
    );
}

#[test]
fn gui_settings_round_trip_and_invalid_edits_leave_file_in_place() {
    let fixture = Fixture::new();
    let path = fixture.root.path().join("config.toml");
    let new = RuntimeSettings {
        external_editor: Some(vec!["editor".into(), "--wait".into()]),
        confirm_before_dispatch: false,
        skip_auto_verify: true,
        ..fixture.host.runtime_settings()
    };
    fixture
        .host
        .update_runtime_settings(new, Some(&path))
        .unwrap();
    let read = Config::load(&path, fixture.root.path()).unwrap();
    assert!(!read.confirm_before_dispatch);
    assert!(read.skip_auto_verify);
    assert_eq!(
        read.external_editor,
        Some(vec!["editor".into(), "--wait".into()])
    );
    assert_eq!(read.level2[0].id, "area");
    assert!(!fixture.host.runtime_settings().confirm_before_dispatch);
    assert!(fixture.host.runtime_settings().skip_auto_verify);
    let saved = fs::read(&path).unwrap();
    for argv in [
        vec![],
        vec![" ".into()],
        vec!["editor".into(), "bad\0arg".into()],
    ] {
        let invalid = RuntimeSettings {
            external_editor: Some(argv),
            ..Default::default()
        };
        assert!(Config::save_runtime_settings(&path, fixture.root.path(), &invalid).is_err());
        assert!(
            fixture
                .host
                .update_runtime_settings(invalid, Some(&path))
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), saved);
    }
    let mut invalid_proxy = fixture.host.runtime_settings();
    invalid_proxy.proxy.rules.push(crate::config::ProxyRule {
        engines: vec!["unknown".into()],
        ..Default::default()
    });
    assert!(
        fixture
            .host
            .update_runtime_settings(invalid_proxy, Some(&path))
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), saved);

    fixture
        .host
        .update_runtime_settings(RuntimeSettings::default(), Some(&path))
        .unwrap();
    assert!(
        Config::load(&path, fixture.root.path())
            .unwrap()
            .external_editor
            .is_none()
    );
}

#[test]
fn gui_labels_ledger_cache_and_exited_session_cap_work_together() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let mut labeled_req = SessionRequest::new(Role::L1, "root", "general");
    labeled_req.label = Some("  主控会话  ".into());
    let labeled_id = host.open_session(labeled_req).unwrap();
    let overview = host.overview_status().unwrap();
    let labeled = overview
        .sessions
        .iter()
        .find(|session| session.session_id == labeled_id)
        .unwrap();
    assert_eq!(labeled.label.as_deref(), Some("主控会话"));

    // Record an event, verify cache reads once and reuses cached parse when file is unchanged.
    host.record_human_event(
        "area",
        "CACHE",
        EventKind::HumanSignedOff,
        None,
        None,
        "initial",
    )
    .unwrap();
    let _ = host.overview_status().unwrap();
    let after_first = host
        .state
        .lock()
        .unwrap()
        .ledger_cache
        .lock()
        .unwrap()
        .reads;
    assert_eq!(after_first, 1);
    let _ = host.overview_status().unwrap();
    let after_second = host
        .state
        .lock()
        .unwrap()
        .ledger_cache
        .lock()
        .unwrap()
        .reads;
    assert_eq!(after_second, 1);
    host.record_human_event(
        "area",
        "CACHE2",
        EventKind::ManualOverride,
        None,
        None,
        "second",
    )
    .unwrap();
    let _ = host.overview_status().unwrap();
    let after_third = host
        .state
        .lock()
        .unwrap()
        .ledger_cache
        .lock()
        .unwrap()
        .reads;
    assert_eq!(after_third, 2);

    // Verify exited session retention is capped at MAX_EXITED_SESSIONS.
    {
        let mut state = host.state.lock().unwrap();
        let template = overview.sessions[0].clone();
        for index in 0..(MAX_EXITED_SESSIONS + 12) {
            let mut item = template.clone();
            let id = format!("exited_{index:03}");
            item.session_id = id.clone();
            state.record_exited(
                id,
                ExitedSessionEntry {
                    overview: item,
                    events: Vec::new(),
                    clean_exit: false,
                },
            );
        }
        assert_eq!(state.exited.len(), MAX_EXITED_SESSIONS);
        assert!(!state.exited.contains_key("exited_000"));
        assert!(
            state
                .exited
                .contains_key(&format!("exited_{:03}", MAX_EXITED_SESSIONS + 11))
        );
    }
}

#[test]
fn gui_overview_tracks_pending_and_active_handoff_sessions() {
    let root = tempfile::tempdir().unwrap();
    for path in [
        "root",
        "origin/handoffs",
        "target/prompts",
        "target/reports",
        "repo",
    ] {
        fs::create_dir_all(root.path().join(path)).unwrap();
    }
    fs::write(
        root.path()
            .join("origin/handoffs/2026-12-14-to-target-bug.md"),
        "# Phenomenon\n",
    )
    .unwrap();
    let script = root.path().join("mock_acp.py");
    fs::write(&script, MOCK_ACP).unwrap();
    let config_text = format!(
        r#"confirm_before_dispatch = true
[level1]
id = "root"
path = "root"
[[level2]]
id = "origin"
path = "origin"
[[level2]]
id = "target"
path = "target"
[[level3]]
id = "target/repo"
path = "repo"
level2 = "target"
[engines.mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {script:?}]
[profiles]
general = [{{engine = "mock"}}]
"#
    );
    let config_path = root.path().join("config.toml");
    fs::write(&config_path, config_text).unwrap();
    let config = Config::load(&config_path, root.path()).unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new("sample", "/bin/false".into(), root.path().into()),
    )
    .unwrap();
    let origin = host
        .open_session(SessionRequest::new(
            Role::L2Interactive,
            "origin",
            "general",
        ))
        .unwrap();
    wait(|| {
        host.session_protocol(&origin)
            .is_some_and(|proto| proto.state == SessionState::Ready)
    });
    let identity = Identity {
        session_id: origin.clone(),
        role: Role::L2Interactive,
        workspace: "origin".into(),
    };
    let pending = State::call(
        &host.state,
        &identity,
        Tool::AnulusHandoff,
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report",
            "summary": "repro"
        }),
    );
    assert_eq!(pending["ok"], true, "{pending}");
    assert_eq!(pending["status"], "awaiting_approval");
    let overview = host.overview_status().unwrap();
    assert_eq!(overview.pending_dispatches.len(), 1);
    assert_eq!(overview.pending_dispatches[0].role, Role::L2Handoff);
    assert_eq!(overview.pending_dispatches[0].target, "target");
    assert_eq!(overview.pending_dispatches[0].parent_session_id, origin);

    let rejected = host
        .confirm_dispatch(pending["job_id"].as_str().unwrap(), false)
        .unwrap();
    assert_eq!(rejected["status"], "rejected");
    assert!(
        host.overview_status()
            .unwrap()
            .pending_dispatches
            .is_empty()
    );
    assert!(
        !host
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.role == Role::L2Handoff)
    );

    host.set_session_permission_mode(&origin, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    let pending2 = State::call(
        &host.state,
        &identity,
        Tool::AnulusHandoff,
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "delivery_request"
        }),
    );
    let approved = host
        .confirm_dispatch(pending2["job_id"].as_str().unwrap(), true)
        .unwrap();
    assert_eq!(approved["status"], "running");
    let handoff_session = approved["session_id"].as_str().unwrap().to_owned();
    let overview = host.overview_status().unwrap();
    let row = overview
        .sessions
        .iter()
        .find(|s| s.session_id == handoff_session)
        .unwrap();
    assert_eq!(row.protocol.permission_mode, PermissionMode::AutoApprove);
    assert_eq!(row.brief_version, None);
    assert_eq!(row.role, Role::L2Handoff);
    assert_eq!(row.workspace, "target");
    assert_eq!(row.handoff_origin.as_deref(), Some("origin"));
    assert_eq!(row.parent_session_id.as_deref(), Some(origin.as_str()));
    host.set_session_permission_mode(&origin, ProtocolPermissionMode::Interactive)
        .unwrap();
    let next = State::call(
        &host.state,
        &identity,
        Tool::AnulusHandoff,
        json!({
            "target_workspace": "target",
            "handoff_path": "handoffs/2026-12-14-to-target-bug.md",
            "kind": "bug_report"
        }),
    );
    assert_eq!(next["ok"], true, "{next}");
    let next = host
        .confirm_dispatch(next["job_id"].as_str().unwrap(), true)
        .unwrap();
    let protocol = host
        .session_protocol(next["session_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(protocol.permission_mode, PermissionMode::Interactive);
}

#[test]
fn dispatch_retries_after_ledger_write_failure_and_withdraws_on_caller_exit() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let (job, session) = fixture.dispatch("one");
    let ledger_dir = fixture.root.path().join("area/runs");
    fs::write(&ledger_dir, "not a directory").unwrap();
    assert!(host.confirm_dispatch(&job, true).is_err());
    assert!(
        !fixture
            .root
            .path()
            .join("history/sessions")
            .join(&session)
            .exists()
    );
    assert!(host.overview_status().unwrap().locks.is_empty());
    fs::remove_file(ledger_dir).unwrap();
    assert_eq!(
        host.confirm_dispatch(&job, true).unwrap()["session_id"],
        session
    );
    assert!(host.session_protocol(&session).is_some());
    let (pending, _) = fixture.dispatch("two");
    host.kill_session(&fixture.parent).unwrap();
    wait(|| host.state.lock().unwrap().jobs[&pending].phase == Phase::Complete);
    let state = host.state.lock().unwrap();
    let cancelled = &state.jobs[&pending];
    assert!(cancelled.started.is_none());
    assert!(cancelled.result.as_ref().unwrap().aborted);
    assert!(state.read_events(Some("area")).unwrap().iter().any(|row| {
        row.event.job_id.as_deref() == Some(&pending)
            && row.event.event == EventKind::Aborted
            && row.event.brief_version.is_none()
    }));
    assert_eq!(state.locks.snapshot().len(), 1);
}

#[test]
fn batch_notification_retries_after_the_callers_queue_frees_a_slot() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    host.submit_turn(&fixture.parent, "hold".into()).unwrap();
    wait(|| {
        host.session_protocol(&fixture.parent)
            .unwrap()
            .active_turn
            .is_some()
    });
    let mut count = 0;
    while host
        .submit_turn(&fixture.parent, format!("queued {count}"))
        .is_ok()
    {
        count += 1;
    }
    assert!(count > 0);
    let identity = Identity {
        session_id: fixture.parent.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };
    let receipt = State::call(
        &host.state,
        &identity,
        Tool::AnulusDispatch,
        json!({
            "role":"L3","task_id":"TASK","brief_version":"v1","tier":"strict",
            "execution_cwd":fixture.root.path().join("code/one"),
            "batch_id":"retry","notify_mode":"on_batch_complete",
        }),
    );
    assert_eq!(receipt["ok"], true, "{receipt}");
    let job = receipt["job_id"].as_str().unwrap();
    host.confirm_dispatch(job, false).unwrap();
    let key = (fixture.parent.clone(), String::from("retry"));
    {
        let state = host.state.lock().unwrap();
        assert!(state.batches[&key].sealed);
        assert!(!state.batches[&key].notified);
    }
    let queued = host
        .session_protocol(&fixture.parent)
        .unwrap()
        .queued_user_turns;
    for turn in queued {
        host.cancel_queued_turn(&fixture.parent, turn.id).unwrap();
    }
    wait(|| host.state.lock().unwrap().batches[&key].notified);
    let (_, stream) = host.subscribe_session_events(&fixture.parent).unwrap();
    host.cancel_turn(&fixture.parent).unwrap();
    let mut observed = 0;
    let deadline = Instant::now() + Duration::from_secs(2);
    while let Ok(event) = stream.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if matches!(event, HostSessionEvent::TurnSubmitted {
            text, origin: TurnOrigin::Receipt, ..
        } if text.starts_with("[ANULUS BATCH OUTCOME] batch=retry "))
        {
            observed += 1;
        }
    }
    assert_eq!(observed, 1);
}

#[test]
fn status_returns_latest_events_and_preserves_queries_when_one_plan_is_invalid() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let l1 = host
        .open_session(SessionRequest::new(Role::L1, "root", "general"))
        .unwrap();
    let credentials = Credentials::issue(&l1, Role::L1, "root").unwrap();
    host.state
        .lock()
        .unwrap()
        .registry
        .register(credentials.clone());
    fs::write(fixture.root.path().join("root/plan.yaml"), "tasks: [").unwrap();
    let runs = fixture.root.path().join("area/runs");
    fs::create_dir(&runs).unwrap();
    let lines = (0..2000)
        .map(|index| {
            json!({
                "ts":"2026-12-19T00:00:00Z", "event_id":format!("fixture-{index:04}"),
                "host":"host-a", "task_id":"TASK", "role":"L3",
                "event":"delivered", "summary":"x".repeat(1100)
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(runs.join("host-a.jsonl"), lines + "\n").unwrap();

    let status = |args| {
        crate::bus::invoke(
            &host.bus_address(),
            credentials.clone(),
            Tool::AnulusStatus,
            args,
        )
        .unwrap()
    };
    let response = status(json!({}));
    assert_eq!(response["events_total"], 2000);
    assert_eq!(response["events_truncated"], true);
    let events = response["events"].as_array().unwrap();
    assert_eq!(events.len(), 200);
    assert_eq!(events[0]["event_id"], "fixture-1800");
    assert_eq!(events[199]["event_id"], "fixture-1999");
    assert_eq!(response["diagnostics"][0]["workspace"], "root");
    assert_eq!(response["projects"][0]["workspace"], "area");
    assert_eq!(response["caller"]["role"], "L1");
    for key in ["locks", "jobs", "sessions"] {
        assert!(response[key].is_array());
    }
    let response = status(json!({"events_limit":2000,"stats":true}));
    let bytes = serde_json::to_vec(&response).unwrap().len();
    let run_rows = response["stats"]["runs"].as_array().unwrap().len();
    println!("status fixture: events_total=2000 frame_bytes={bytes} retained_runs={run_rows}");
    assert!(bytes <= 900 * 1024);
    assert_eq!(response["stats"]["overall"]["total_runs"], 2000);
    assert_eq!(response["stats_runs_truncated"], true);
    assert_eq!(response["events_truncated"], true);
    assert!(response["events"].as_array().unwrap().is_empty());
    assert!(!response["stats"]["runs"].as_array().unwrap().is_empty());
    assert!(
        status(json!({"events_limit":0}))["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn settings_merge_respects_disk_edits_and_refreshes_credential_filter() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let path = fixture.root.path().join("config.toml");
    let original = fs::read_to_string(&path).unwrap();
    let from_disk = original.replace(
        "[engines.mock]",
        "[engines.mock.protocol_env]\nFIXTURE_API_KEY = \"fixture-disk-secret\"\n\n[engines.mock]",
    );
    fs::write(&path, from_disk).unwrap();
    let mut settings = host.runtime_settings();
    settings.external_editor = Some(vec!["fixture-editor".into()]);
    host.update_settings_and_engines(settings, host.configured_engines(), Some(&path))
        .unwrap();
    assert_eq!(
        host.configured_engines()["mock"].protocol_env["FIXTURE_API_KEY"],
        "fixture-disk-secret"
    );
    let filter = host.runtime_output_filter();
    assert_eq!(filter.text("fixture-disk-secret".into()), "[redacted]");
    let mut settings = host.runtime_settings();
    settings
        .proxy
        .profiles
        .entry("fixture".into())
        .or_default()
        .env
        .insert(
            "HTTPS_PROXY".into(),
            " https://proxy-user:proxy%40fixture@fixture.invalid ".into(),
        );
    host.update_runtime_settings(settings, Some(&path)).unwrap();
    assert_eq!(
        filter.text("proxy%40fixture proxy@fixture".into()),
        "[redacted] [redacted]"
    );
    let mut engines = host.configured_engines();
    engines.get_mut("mock").unwrap().program = "fixture-form-engine".into();
    let edited = fs::read_to_string(&path)
        .unwrap()
        .replace("program = \"python3\"", "program = \"fixture-disk-engine\"");
    fs::write(&path, &edited).unwrap();
    let error = host
        .update_settings_and_engines(host.runtime_settings(), engines, Some(&path))
        .unwrap_err();
    assert!(error.to_string().contains("conflict"));
    assert_eq!(fs::read_to_string(path).unwrap(), edited);
    assert_eq!(host.configured_engines()["mock"].program, "python3");
}

#[test]
fn history_outcomes_and_replays_filter_runtime_credentials() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let secret = "fixture-history-key";
    let quoted = "fixture\"escaped\\line\nsecret";
    let mut engines = host.configured_engines();
    let env = &mut engines.get_mut("mock").unwrap().protocol_env;
    env.insert("FIXTURE_API_KEY".into(), secret.into());
    env.insert("FIXTURE_TOKEN".into(), quoted.into());
    host.update_settings_and_engines(host.runtime_settings(), engines, None)
        .unwrap();
    let mut request = SessionRequest::new(Role::L2Interactive, "area", "general");
    request.label = Some(format!("Label {secret}"));
    let replay = host
        .resume_session(
            request,
            anulus_agent::EngineSessionId("fixture-resume".into()),
        )
        .unwrap();
    wait(|| !host.session_replayed_entries(&replay).is_empty());
    assert_eq!(
        host.session_replayed_entries(&replay)[0].text.as_deref(),
        Some("Prior output [redacted]")
    );
    let meta = |session: &str| {
        fs::read_to_string(
            fixture
                .root
                .path()
                .join("history/sessions")
                .join(session)
                .join("meta.json"),
        )
        .unwrap()
    };
    let contents = meta(&replay);
    assert!(!contents.contains(secret));
    assert!(contents.contains("Label [redacted]"));
    host.save_session_transcript(&replay, &json!([{"text": secret}]).to_string())
        .unwrap();
    let stored = fs::read_to_string(
        fixture
            .root
            .path()
            .join("history/sessions")
            .join(&replay)
            .join("transcript.json"),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&stored).unwrap()[0]["text"],
        "[redacted]"
    );
    let title = host
        .update_session_title(&replay, &format!("Title {secret}"))
        .unwrap();
    assert_eq!(title.title, "Title [redacted]");
    assert!(!meta(&replay).contains(secret));

    let (job, session) = fixture.dispatch("one");
    host.confirm_dispatch(&job, true).unwrap();
    wait(|| host.session_protocol(&session).unwrap().state == SessionState::Running);
    let contents = meta(&session);
    assert!(!contents.contains(secret));
    assert!(contents.contains("engine-[redacted]"));
    let l3 = Identity {
        session_id: session,
        role: Role::L3,
        workspace: "area/code".into(),
    };
    let escaped = serde_json::to_string(quoted).unwrap();
    let result = State::call(
        &host.state,
        &l3,
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job, "status":"gap_blocked", "reason_code":"spec_gap",
            "summary":format!("need {secret} and {escaped}"),
            "details":{"missing_items":[secret, quoted]}
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let ledger = fs::read_to_string(fixture.root.path().join("area/runs/sample.jsonl")).unwrap();
    assert!(!ledger.contains(secret));
    assert!(!ledger.contains(escaped.trim_matches('"')));
    assert!(ledger.contains("need [redacted]"));
    let parent = Identity {
        session_id: fixture.parent.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };
    let status = State::call(
        &host.state,
        &parent,
        Tool::AnulusStatus,
        json!({"job_id":job}),
    );
    assert!(status.to_string().contains("need [redacted]"));
    assert!(!status.to_string().contains(secret));
    assert!(!status.to_string().contains("fixture\\\"escaped"));
}

#[test]
fn completed_handoff_keeps_delivery_of_child_that_was_verifying() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let (handoff_id, _) = fixture.dispatch("two");
    let (l3_id, l3_session) = fixture.dispatch("one");
    host.confirm_dispatch(&l3_id, true).unwrap();
    wait(|| host.session_protocol(&l3_session).unwrap().state == SessionState::Running);
    let mut state = host.state.lock().unwrap();
    let parent = state.jobs.get_mut(&handoff_id).unwrap();
    parent.role = Role::L2Handoff;
    let handoff_session = parent.session_id.clone();
    let child = state.jobs.get_mut(&l3_id).unwrap();
    child.caller_session = handoff_session;
    child.phase = Phase::Verifying;
    let mut delivery = JobResult::internal(ReasonCode::Ok, "delivery survives");
    delivery.status = OutcomeStatus::Delivered;
    child.result = Some(delivery);
    state.finish(
        &handoff_id,
        JobResult::internal(ReasonCode::EnvIssue, "handoff ended"),
    );
    let child = &state.jobs[&l3_id];
    assert_eq!(child.phase, Phase::Complete);
    let result = child.result.as_ref().unwrap();
    assert_eq!(result.status, OutcomeStatus::Delivered);
    assert_eq!(result.summary, "delivery survives");
    assert!(!state.read_events(Some("area")).unwrap().iter().any(|row| {
        row.event.job_id.as_deref() == Some(&l3_id) && row.event.event == EventKind::Aborted
    }));
}

#[test]
fn long_protocol_input_has_a_distinct_validation_error() {
    let fixture = Fixture::new();
    let submit = |text: String| {
        fixture
            .host
            .submit_turn(&fixture.parent, text)
            .unwrap_err()
            .to_string()
    };
    assert!(submit(" ".into()).contains("invalid protocol input: empty message"));
    assert!(
        submit("x".repeat(128 * 1024 + 1))
            .contains("invalid protocol input: message exceeds 128 KiB limit")
    );
}

#[test]
fn git_probe_runs_without_holding_the_global_state_lock() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let fixture = Fixture::new();
    let host = &fixture.host;
    let bin = fixture.root.path().join("mock-bin");
    fs::create_dir(&bin).unwrap();
    let entered = bin.join("entered");
    let proceed = bin.join("proceed");
    let shim = bin.join("git");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\n: > {entered:?}\nwhile [ ! -f {proceed:?} ]; do sleep 0.01; done\necho \"fatal: not a git repository (or any of the parent directories): .git\" >&2\nexit 128\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
    let original = std::env::var_os("PATH").unwrap_or_default();
    host.state.lock().unwrap().options.path_env = Some(
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original))).unwrap(),
    );
    thread::scope(|scope| {
        let dispatch = scope.spawn(|| fixture.dispatch("one"));
        wait(|| entered.exists());
        let deadline = Instant::now() + Duration::from_millis(500);
        let available = loop {
            if host.state.try_lock().is_ok() {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(2));
        };
        fs::write(proceed, "").unwrap();
        assert!(available, "git ran under the global state lock");
        let (job, _) = dispatch.join().unwrap();
        assert!(
            host.overview_status()
                .unwrap()
                .pending_dispatches
                .iter()
                .any(|pending| pending.job_id == job)
        );
    });
}

#[test]
fn custom_report_uses_verification_template_directory_and_extension() {
    let fixture = Fixture::new();
    let path = fixture.root.path().join("config.toml");
    let source = fs::read_to_string(&path).unwrap()
        + "\n[paths]\nverify_report = 'checks/{task_id}-{brief_version}.txt'\n";
    let config = Config::parse(&source, fixture.root.path(), fixture.root.path()).unwrap();
    fixture.host.state.lock().unwrap().config = config;
    let (job, _) = fixture.dispatch("one");
    let state = fixture.host.state.lock().unwrap();
    assert!(
        state.jobs[&job]
            .paths
            .verify_report
            .ends_with("checks/TASK-one-verify.txt")
    );
}

#[test]
fn confirmation_rejects_a_report_replaced_with_a_symlink() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let (job, session) = fixture.dispatch("one");
    let report = fixture.root.path().join("area/reports/TASK-one.md");
    symlink("../plan.yaml", &report).unwrap();
    let error = fixture.host.confirm_dispatch(&job, true).unwrap_err();
    assert!(error.to_string().contains("symbolic link"));
    assert!(fixture.host.session_protocol(&session).is_none());
    assert!(fixture.host.overview_status().unwrap().locks.is_empty());
}

fn caller(fixture: &Fixture) -> Identity {
    Identity {
        session_id: fixture.parent.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    }
}

#[test]
fn dispatched_and_interactive_scratch_lifecycle() {
    const FIXTURE_PROCESS: &str = "ANULUS_TEST_SCRATCH_PROCESS";
    if std::env::var_os(FIXTURE_PROCESS).is_none() {
        // Give the host and its engines an inherited TMPDIR without changing the test runner's
        // environment or inspecting scratch directories belonging to other tests.
        let tmp = tempfile::tempdir().unwrap();
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "orchestrator::gui_tests::dispatched_and_interactive_scratch_lifecycle",
                "--nocapture",
            ])
            .env(FIXTURE_PROCESS, "1")
            .env("TMPDIR", tmp.path())
            .output()
            .unwrap();
        assert!(
            run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&run.stdout),
            String::from_utf8_lossy(&run.stderr)
        );
        return;
    }

    for mode in [HomeMode::Native, HomeMode::Isolated] {
        let fixture = Fixture::with_scratch_mode(Some(mode));
        let host = &fixture.host;
        let inherited = std::env::temp_dir();
        let l1 = host
            .open_session(SessionRequest::new(Role::L1, "root", "general"))
            .unwrap();
        let interactive = [&l1, &fixture.parent].map(|session| {
            let record = scratch_record(&fixture, session);
            let tmp = PathBuf::from(fs::read_to_string(record).unwrap());
            match mode {
                HomeMode::Native => assert_eq!(tmp, inherited),
                HomeMode::Isolated => {
                    let root = tmp.parent().unwrap();
                    assert_eq!(root.parent(), Some(inherited.as_path()));
                    assert!(
                        root.file_name()
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .starts_with("anulus-engine-")
                    );
                    assert_eq!(tmp, root.join("tmp"));
                }
            }
            (tmp.join(session), session)
        });
        assert!(fs::read_dir(&inherited).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("anulus-job-")
        }));

        for (task, verify_exit) in [
            ("SCRATCH-DELIVER", ScratchExit::Success),
            ("SCRATCH-VERIFY-EXIT", ScratchExit::Unexpected),
        ] {
            run_scratch_job(&fixture, mode, Role::L3, task, ScratchExit::Success);
            run_scratch_job(&fixture, mode, Role::Verify, task, verify_exit);
        }
        run_scratch_job(
            &fixture,
            mode,
            Role::L3,
            "SCRATCH-ABORT",
            ScratchExit::Abort,
        );
        run_scratch_job(
            &fixture,
            mode,
            Role::L3,
            "SCRATCH-EXEC-EXIT",
            ScratchExit::Unexpected,
        );
        run_scratch_job(&fixture, mode, Role::L2Handoff, "", ScratchExit::Success);
        run_scratch_job(&fixture, mode, Role::L2Handoff, "", ScratchExit::Unexpected);

        for (payload, session) in interactive {
            assert_eq!(fs::read_to_string(payload).unwrap(), *session);
            wait(|| host.session_protocol(session).unwrap().state == SessionState::Ready);
        }
    }
}

#[derive(Clone, Copy)]
enum ScratchExit {
    Success,
    Abort,
    Unexpected,
}

fn scratch_record(fixture: &Fixture, session: &str) -> PathBuf {
    let record = fixture.root.path().join("scratch-records").join(session);
    wait(|| record.is_file());
    record
}

fn run_scratch_job(fixture: &Fixture, mode: HomeMode, role: Role, task: &str, exit: ScratchExit) {
    use std::os::unix::fs::PermissionsExt;

    let host = &fixture.host;
    let parent = caller(fixture);
    let dispatched = if role == Role::L2Handoff {
        let path = fixture.root.path().join("area/handoffs/scratch.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "# Fixture handoff\n\nCheck the scratch directory.\n").unwrap();
        State::call(
            &host.state,
            &parent,
            Tool::AnulusHandoff,
            json!({
                "target_workspace": "target", "handoff_path": "handoffs/scratch.md", "kind": "bug_report",
            }),
        )
    } else {
        if role == Role::L3 {
            let brief = fixture
                .root
                .path()
                .join(format!("area/prompts/{task}-v1.md"));
            fs::write(
                brief,
                "# Fixture\n\nScope: fixture checkout.\nA1: check the scratch directory.\n",
            )
            .unwrap();
        }
        State::call(
            &host.state,
            &parent,
            Tool::AnulusDispatch,
            json!({
                "role": role, "task_id": task, "brief_version": "v1", "tier": "strict",
                "execution_cwd": fixture.root.path().join("code/one"), "auto_verify": false,
            }),
        )
    };
    assert_eq!(dispatched["ok"], true, "{mode:?} {role}: {dispatched}");
    let job_id = dispatched["job_id"].as_str().unwrap();
    let session = dispatched["session_id"].as_str().unwrap();
    host.confirm_dispatch(job_id, true).unwrap();
    let job = host.state.lock().unwrap().jobs[job_id].clone();
    let identity = Identity {
        session_id: session.into(),
        role,
        workspace: job.target.clone(),
    };
    let record = scratch_record(fixture, session);
    let tmp = PathBuf::from(fs::read_to_string(&record).unwrap());
    let scratch_root = std::env::temp_dir();
    let root = scratch_root.join(
        tmp.strip_prefix(&scratch_root)
            .unwrap()
            .iter()
            .next()
            .unwrap(),
    );
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(&format!("anulus-job-{job_id}-"))
    );
    match mode {
        HomeMode::Native => assert_eq!(tmp, root.join("tmp")),
        HomeMode::Isolated => {
            assert_eq!(tmp, root.join("anulus-engine-session/tmp"));
            assert!(!root.join("tmp").exists());
        }
    }
    for path in [&root, &tmp] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let assert_payload = || assert_eq!(fs::read_to_string(tmp.join(session)).unwrap(), session);
    wait(|| host.session_protocol(session).unwrap().state == SessionState::Running);
    assert_payload();

    let release_turn = |action: &str| {
        let signal = record.with_extension("signal");
        fs::write(&signal, action).unwrap();
        fs::rename(signal, record.with_extension("release")).unwrap();
    };
    let expected = match exit {
        ScratchExit::Success => {
            let (status, expected) = if role == Role::Verify {
                ("passed", OutcomeStatus::Passed)
            } else {
                ("delivered", OutcomeStatus::Delivered)
            };
            if role != Role::L2Handoff {
                let report = dispatch::result_path(role, &job.paths);
                fs::write(
                    report,
                    "# Fixture result\n\nA1: scratch directory checked.\n",
                )
                .unwrap();
            }
            let result = State::call(
                &host.state,
                &identity,
                Tool::AnulusReportOutcome,
                json!({
                    "job_id": job_id, "status": status, "reason_code": "ok", "artifact_version": "fixture",
                }),
            );
            assert_eq!(result["ok"], true, "{result}");
            assert_payload();
            release_turn("finish");
            expected
        }
        ScratchExit::Abort => {
            let result = State::call(
                &host.state,
                &identity,
                Tool::AnulusReportOutcome,
                json!({
                    "job_id": job_id, "status": "gap_blocked", "reason_code": "spec_gap",
                }),
            );
            assert_eq!(result["ok"], true, "{result}");
            release_turn("finish");
            wait(|| host.session_protocol(session).unwrap().state == SessionState::Ready);
            let overview = host.overview_status().unwrap();
            assert!(
                overview
                    .sessions
                    .iter()
                    .any(|row| row.session_id == session && row.waiting_reply)
            );
            structured::sweep_orphan_job_temp_dirs(&scratch_root);
            assert_payload();
            let result = State::call(
                &host.state,
                &parent,
                Tool::AnulusReply,
                json!({
                    "job_id": job_id, "action": "abort", "message": "Abort scratch fixture",
                }),
            );
            assert_eq!(result["status"], "aborted", "{result}");
            OutcomeStatus::Failed
        }
        ScratchExit::Unexpected => {
            release_turn("exit");
            OutcomeStatus::Failed
        }
    };

    // The supervisor records the exit after the worker has finished and dropped its scratch guard.
    wait(|| host.state.lock().unwrap().exited.contains_key(session));
    assert!(
        !root.exists(),
        "scratch root remains after {mode:?} {role} exit"
    );
    let state = host.state.lock().unwrap();
    let result = state.jobs[job_id].result.as_ref().unwrap();
    assert_eq!(state.jobs[job_id].phase, Phase::Complete);
    assert_eq!(result.status, expected);
    assert_eq!(result.aborted, matches!(exit, ScratchExit::Abort));
    assert_eq!(
        result.missing_outcome,
        matches!(exit, ScratchExit::Unexpected)
    );
    if matches!(exit, ScratchExit::Unexpected) {
        let exit = state.exited[session]
            .overview
            .protocol
            .exit
            .as_ref()
            .unwrap();
        assert_eq!(exit.exit_code, Some(41));
        assert!(!record.with_extension("closed").exists());
    } else {
        assert_eq!(
            fs::read_to_string(record.with_extension("closed")).unwrap(),
            session
        );
    }
}

#[test]
fn dispatch_inherits_current_mode_for_both_access_modes() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let (first, first_session) = fixture.dispatch("one");
    let (second, second_session) = fixture.dispatch("two");
    host.set_session_permission_mode(&fixture.parent, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    host.confirm_dispatch(&first, true).unwrap();
    assert_eq!(
        host.session_protocol(&first_session)
            .unwrap()
            .permission_mode,
        PermissionMode::AutoApprove
    );
    host.set_session_permission_mode(&fixture.parent, ProtocolPermissionMode::Interactive)
        .unwrap();
    host.confirm_dispatch(&second, true).unwrap();
    assert_eq!(
        host.session_protocol(&second_session)
            .unwrap()
            .permission_mode,
        PermissionMode::Interactive
    );
    for row in host.overview_status().unwrap().sessions {
        if row.session_id == fixture.parent {
            assert_eq!(row.brief_version, None);
        } else {
            assert_eq!(row.brief_version.as_deref(), Some("v1"));
        }
    }
    host.set_session_permission_mode(&fixture.parent, ProtocolPermissionMode::AutoApprove)
        .unwrap();
    let cwd = fixture.root.path().join("code/readonly");
    fs::create_dir(&cwd).unwrap();
    let readonly = State::call(
        &host.state,
        &caller(&fixture),
        Tool::AnulusDispatch,
        json!({
            "role":"L3","task_id":"TASK","brief_version":"v1","tier":"strict",
            "execution_cwd":cwd,"report_path":"reports/TASK-readonly.md",
            "access_mode":"read_only","batch_id":"parallel","auto_verify":false,
        }),
    );
    assert_eq!(readonly["ok"], true, "{readonly}");
    let session = readonly["session_id"].as_str().unwrap();
    host.confirm_dispatch(readonly["job_id"].as_str().unwrap(), true)
        .unwrap();
    let view = host.session_protocol(session).unwrap();
    assert_eq!(view.permission_mode, PermissionMode::AutoApprove);
    assert_eq!(view.access_mode, AccessMode::ReadOnly);
    assert!(!view.permission_locked);
    assert!(view.can_switch_permission_live);
    wait(|| {
        host.session_protocol(session)
            .is_some_and(|view| view.capabilities.is_some())
    });
    for mode in [
        ProtocolPermissionMode::Interactive,
        ProtocolPermissionMode::AutoApprove,
    ] {
        host.set_session_permission_mode(session, mode).unwrap();
        let view = host.session_protocol(session).unwrap();
        assert_eq!(view.permission_mode, mode.into());
        assert_eq!(view.access_mode, AccessMode::ReadOnly);
    }
    let view = host.session_protocol(&first_session).unwrap();
    assert_eq!(view.access_mode, AccessMode::Write);
    assert!(!view.permission_locked);
}

#[test]
fn overview_title_tracks_the_first_message_and_an_explicit_rename() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let title = || {
        host.overview_status()
            .unwrap()
            .sessions
            .into_iter()
            .find(|session| session.session_id == fixture.parent)
            .unwrap()
            .title
    };
    assert_eq!(title(), None);
    let private = "synthetic-title-token";
    host.state
        .lock()
        .unwrap()
        .output_filter
        .remember_environment([("FIXTURE_API_TOKEN".into(), private.into())]);
    host.submit_turn(&fixture.parent, format!("Question {private}"))
        .unwrap();
    assert_eq!(title().as_deref(), Some("Question [redacted]"));
    host.update_session_title(&fixture.parent, &format!("Renamed {private}"))
        .unwrap();
    assert_eq!(title().as_deref(), Some("Renamed [redacted]"));
}

#[test]
fn workspace_updates_validate_before_writing_and_merge_unrelated_disk_edits() {
    use crate::config::WorkspaceConfigEntry;
    let fixture = Fixture::new();
    let host = &fixture.host;
    let path = fixture.root.path().join("config.toml");
    let original = fs::read_to_string(&path).unwrap();
    let mut settings = host.runtime_settings();
    let mut engines = host.configured_engines();
    let before = host.configured_workspaces();
    let (pending, _) = fixture.dispatch("one");

    let mut edited = before.clone();
    edited.level1.path = "".into();
    assert!(
        host.update_all_settings(settings.clone(), edited, engines.clone(), &path)
            .is_err()
    );
    let mut edited = before.clone();
    edited.level2[0].id = "invalid id".into();
    assert!(
        host.update_all_settings(settings.clone(), edited, engines.clone(), &path)
            .is_err()
    );
    let mut edited = before.clone();
    edited.level2.push(edited.level1.clone());
    assert!(
        host.update_all_settings(settings.clone(), edited, engines.clone(), &path)
            .is_err()
    );
    let mut edited = before.clone();
    edited.level3[0].level2 = "missing".into();
    assert!(
        host.update_all_settings(settings.clone(), edited, engines.clone(), &path)
            .is_err()
    );
    let mut edited = before.clone();
    edited.level2[0].path = "~/replacement".into();
    assert!(
        host.update_all_settings(settings.clone(), edited, engines.clone(), &path)
            .unwrap_err()
            .to_string()
            .contains("active session")
    );
    let mut edited = before.clone();
    edited.level3.clear();
    assert!(
        host.update_all_settings(settings.clone(), edited.clone(), engines.clone(), &path)
            .unwrap_err()
            .to_string()
            .contains("active session, job, or directory lock")
    );
    host.confirm_dispatch(&pending, false).unwrap();
    {
        let mut state = host.state.lock().unwrap();
        state
            .locks
            .acquire(
                &fixture.root.path().join("code/one"),
                "external-lock",
                Role::L3,
                AccessMode::Write,
            )
            .unwrap();
    }
    assert!(
        host.update_all_settings(settings.clone(), edited.clone(), engines.clone(), &path)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(host.configured_workspaces(), before);
    host.state.lock().unwrap().locks.release("external-lock");

    let unrelated = original.replace(
        "[profiles]",
        r#"[paths]
ledger = "runs/{host}.jsonl"

[profiles]"#,
    );
    fs::write(&path, &unrelated).unwrap();
    edited.level1.path = "~/new-root".into();
    edited.level2.push(WorkspaceConfigEntry {
        id: "extra".into(),
        path: "~/extra".into(),
    });
    settings.confirm_before_dispatch = false;
    engines.get_mut("mock").unwrap().default_family = Some("changed".into());
    host.update_all_settings(settings.clone(), edited.clone(), engines.clone(), &path)
        .unwrap();
    assert_eq!(host.configured_workspaces(), edited);
    assert_eq!(
        host.runtime_settings().confirm_before_dispatch,
        settings.confirm_before_dispatch
    );
    assert_eq!(host.configured_engines(), engines);
    assert!(
        host.overview_status()
            .unwrap()
            .workspaces
            .iter()
            .any(|entry| entry.id == "extra")
    );
    let on_disk = fs::read_to_string(&path).unwrap();
    let parsed: toml::Value = toml::from_str(&on_disk).unwrap();
    assert_eq!(
        parsed["paths"]["ledger"].as_str(),
        Some("runs/{host}.jsonl")
    );
    assert_eq!(
        parsed["profiles"]["general"][0]["engine"].as_str(),
        Some("mock")
    );
    assert!(on_disk.contains("~/new-root"));
    fs::write(&path, on_disk.replace("~/new-root", "~/disk-root")).unwrap();
    let mut conflict = edited.clone();
    conflict.level1.path = "~/form-root".into();
    assert!(
        host.update_all_settings(settings, conflict, engines, &path)
            .unwrap_err()
            .to_string()
            .contains("conflict")
    );
    assert!(fs::read_to_string(&path).unwrap().contains("~/disk-root"));
    assert_eq!(host.configured_workspaces(), edited);
}

#[test]
fn dispatch_schema_errors_identify_known_fields_without_echoing_arguments() {
    let fixture = Fixture::new();
    for (args, expected) in [
        (
            json!({"role":"L3","brief_version":"v1","execution_cwd":"fixture-value"}),
            "missing field `task_id`",
        ),
        (
            json!({"role":"L3","task_id":"TASK","brief_version":"v1","execution_cwd":"code","fixture-value":42}),
            "unknown field",
        ),
        (
            json!({"role":"fixture-value","task_id":"TASK","brief_version":"v1","execution_cwd":"code"}),
            "field `role`",
        ),
        (
            json!({"role":"L3","task_id":{"fixture-value":true},"brief_version":"v1","execution_cwd":"code"}),
            "field `task_id`",
        ),
    ] {
        let response = State::call(
            &fixture.host.state,
            &caller(&fixture),
            Tool::AnulusDispatch,
            args,
        );
        let error = response.to_string();
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("fixture-value"));
    }
}

#[test]
fn abort_reply_retires_child_and_leaves_only_batch_notifications() {
    let fixture = Fixture::new();
    for (index, mode) in ["each", "on_batch_complete"].into_iter().enumerate() {
        let task = format!("ABORT-{index}");
        let cwd = fixture.root.path().join(format!("code/abort-{index}"));
        fs::create_dir(&cwd).unwrap();
        fs::write(
            fixture
                .root
                .path()
                .join(format!("area/prompts/{task}-v1.md")),
            "# Fixture

Scope: checkout.
A1: simulated turn.
",
        )
        .unwrap();
        let host = &fixture.host;
        let id = caller(&fixture);
        let dispatch = State::call(
            &host.state,
            &id,
            Tool::AnulusDispatch,
            json!({
                "role":"L3","task_id":task,"brief_version":"v1","tier":"strict",
                "execution_cwd":cwd,"batch_id":format!("batch-{index}"),"notify_mode":mode,"auto_verify":false,
            }),
        );
        assert_eq!(dispatch["ok"], true, "{dispatch}");
        let job = dispatch["job_id"].as_str().unwrap();
        let child = dispatch["session_id"].as_str().unwrap();
        host.confirm_dispatch(job, true).unwrap();
        let child_identity = Identity {
            session_id: child.into(),
            role: Role::L3,
            workspace: "area/code".into(),
        };
        let gap = State::call(
            &host.state,
            &child_identity,
            Tool::AnulusReportOutcome,
            json!({
                "job_id":job,"status":"gap_blocked","reason_code":"spec_gap","summary":"Need clarification",
            }),
        );
        assert_eq!(gap["ok"], true, "{gap}");
        let (_, events) = host.subscribe_session_events(&fixture.parent).unwrap();
        let aborted = State::call(
            &host.state,
            &id,
            Tool::AnulusReply,
            json!({
                "job_id":job,"action":"abort","message":"Stop fixture job",
            }),
        );
        assert_eq!(aborted, json!({"ok":true,"job_id":job,"status":"aborted"}));
        wait(|| host.session_protocol(child).unwrap().state == SessionState::Exited);
        assert!(!host.state.lock().unwrap().registry.contains(child));
        assert!(
            host.overview_status()
                .unwrap()
                .locks
                .iter()
                .all(|lock| lock.job_id != job)
        );
        assert!(
            fs::read_to_string(fixture.root.path().join("area/runs/sample.jsonl"))
                .unwrap()
                .lines()
                .any(|row| row.contains(job) && row.contains(r#""event":"aborted""#))
        );
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut saw_batch = false;
        while let Ok(event) =
            events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if let HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::Receipt,
                ..
            } = event
            {
                assert!(!(text.starts_with("[ANULUS OUTCOME]") && text.contains("status=aborted")));
                saw_batch |= text.starts_with("[ANULUS BATCH");
            }
        }
        assert_eq!(saw_batch, mode == "on_batch_complete");
    }
}

#[test]
fn opening_failure_with_zero_exit_code_is_recorded_as_failed() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    {
        let mut state = host.state.lock().unwrap();
        state
            .config
            .engines
            .get_mut("mock")
            .unwrap()
            .protocol_args
            .push("--fail-open".into());
    }
    let failed = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| host.session_protocol(&failed).unwrap().state == SessionState::Exited);
    assert_eq!(
        host.session_protocol(&failed)
            .unwrap()
            .exit
            .unwrap()
            .exit_code,
        Some(0)
    );
    let history = host.history.as_ref().unwrap();
    assert_eq!(
        history.get(&failed).unwrap().status,
        HistorySessionStatus::Failed
    );
    host.kill_session(&fixture.parent).unwrap();
    wait(|| host.session_protocol(&fixture.parent).unwrap().state == SessionState::Exited);
    assert_eq!(
        history.get(&fixture.parent).unwrap().status,
        HistorySessionStatus::Exited
    );
}

#[test]
fn dispatch_evidence_follows_the_validated_subproject_in_all_root_modes() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let root = fixture.root.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("area/subproj/prompts")).unwrap();
    fs::create_dir_all(root.join("area/subproj/reports")).unwrap();
    fs::copy(
        root.join("area/prompts/TASK-v1.md"),
        root.join("area/subproj/prompts/TASK-v1.md"),
    )
    .unwrap();
    let source = fs::read_to_string(root.join("config.toml")).unwrap();
    let id = caller(&fixture);
    let request = json!({
        "role":"L3","task_id":"TASK","brief_version":"v1","tier":"strict",
        "execution_cwd":root.join("code/one"),"brief_path":"subproj/prompts/TASK-v1.md","auto_verify":false,
    });
    for (extra, expected) in [
        ("", "area/subproj/evidence/TASK-v1"),
        (
            r#"evidence_root = "external"
"#,
            "external/subproj/TASK-v1",
        ),
        (
            r#"evidence_root = "external"
evidence_dir_template = "{workspace}/evidence/{task_id}-{brief_version}"
"#,
            "external/area/subproj/evidence/TASK-v1",
        ),
    ] {
        let mut state = host.state.lock().unwrap();
        state.config = Config::parse(&format!("{extra}{source}"), &root, &root).unwrap();
        let (job, _) = state
            .prepare_dispatch(&id, decode(Tool::AnulusDispatch, request.clone()).unwrap())
            .unwrap();
        assert_eq!(job.paths.evidence, root.join(expected));
    }
    let mut from_report = request.clone();
    from_report.as_object_mut().unwrap().remove("brief_path");
    from_report["report_path"] = json!("subproj/reports/TASK-v1.md");
    {
        let mut state = host.state.lock().unwrap();
        let (job, _) = state
            .prepare_dispatch(
                &id,
                decode(Tool::AnulusDispatch, from_report.clone()).unwrap(),
            )
            .unwrap();
        assert_eq!(
            job.paths.evidence,
            root.join("external/area/subproj/evidence/TASK-v1")
        );
        let mut single = from_report;
        single.as_object_mut().unwrap().remove("report_path");
        let (job, _) = state
            .prepare_dispatch(&id, decode(Tool::AnulusDispatch, single).unwrap())
            .unwrap();
        assert_eq!(
            job.paths.evidence,
            root.join("external/area/evidence/TASK-v1")
        );
        let mut escape = request.clone();
        escape["brief_path"] = json!("subproj/../prompts/TASK-v1.md");
        assert!(
            state
                .prepare_dispatch(&id, decode(Tool::AnulusDispatch, escape).unwrap())
                .is_err()
        );
        fs::create_dir_all(root.join("external/area")).unwrap();
        std::os::unix::fs::symlink(root.join("code"), root.join("external/area/subproj")).unwrap();
        assert!(
            state
                .prepare_dispatch(&id, decode(Tool::AnulusDispatch, request.clone()).unwrap())
                .is_err()
        );
        fs::remove_file(root.join("external/area/subproj")).unwrap();
        state
            .config
            .engines
            .get_mut("mock")
            .unwrap()
            .protocol_args
            .push("--capture-evidence".into());
    }
    let dispatched = State::call(&host.state, &id, Tool::AnulusDispatch, request);
    assert_eq!(dispatched["ok"], true, "{dispatched}");
    let job_id = dispatched["job_id"].as_str().unwrap();
    let linked = root.join("external/area/subproj");
    std::os::unix::fs::symlink(root.join("code"), &linked).unwrap();
    assert!(host.confirm_dispatch(job_id, true).is_err());
    assert!(!root.join("code/evidence").exists());
    fs::remove_file(linked).unwrap();
    host.confirm_dispatch(job_id, true).unwrap();
    let captured = root.join("code/one/evidence-path.txt");
    wait(|| fs::read_to_string(&captured).is_ok_and(|path| !path.is_empty()));
    assert_eq!(
        fs::read_to_string(captured).unwrap(),
        root.join("external/area/subproj/evidence/TASK-v1")
            .to_str()
            .unwrap()
    );
}

const FLAKY_ACP: &str = r#"import json, os, sys, time

counter_path = sys.argv[1]
mode = sys.argv[2]
release_path = sys.argv[3]

count = 0
if os.path.exists(counter_path):
    with open(counter_path, "r", encoding="utf-8") as fh:
        text = fh.read().strip()
        if text:
            count = int(text)
count += 1
with open(counter_path, "w", encoding="utf-8") as fh:
    fh.write(str(count))

def reply(frame, result):
    print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": result}), flush=True)

def reply_error(frame, code, message):
    print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "error": {"code": code, "message": message}}), flush=True)

session = f"flaky-{count}"
for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    if method == "initialize":
        reply(frame, {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
        })
    elif method == "session/new":
        if mode == "fail-always" or (mode == "fail-once" and count == 1):
            reply(frame, {"sessionId": session})
        else:
            reply(frame, {
                "sessionId": session,
                "models": {"currentModelId": "requested-model"},
            })
    elif method == "session/set_config_option":
        reply_error(frame, -32601, "Method not found")
    elif method == "session/prompt":
        if mode == "crash-after-ready":
            sys.exit(1)
        deadline = time.time() + 10.0
        while not os.path.exists(release_path) and time.time() < deadline:
            time.sleep(0.01)
        reply(frame, {
            "stopReason": "end_turn",
            "modelId": "requested-model",
            "usage": {"inputTokens": 3, "outputTokens": 2},
        })
    elif method == "session/close":
        reply(frame, {})
        break
"#;

fn configure_flaky_engine(fixture: &Fixture, mode: &str) -> (PathBuf, PathBuf) {
    let script = fixture.root.path().join(format!("flaky_{mode}.py"));
    let counter = fixture.root.path().join(format!("flaky_{mode}.count"));
    let release = fixture.root.path().join(format!("flaky_{mode}.release"));
    fs::write(&script, FLAKY_ACP).unwrap();
    let mut state = fixture.host.state.lock().unwrap();
    state.agent_runtime = Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(
        anulus_agent::Timeouts {
            opening: Duration::from_millis(80),
            ..anulus_agent::Timeouts::default()
        },
    ));
    let mut engine = state.config.engines["mock"].clone();
    engine.protocol_args = vec![
        "-u".into(),
        script.to_string_lossy().into_owned(),
        counter.to_string_lossy().into_owned(),
        mode.into(),
        release.to_string_lossy().into_owned(),
    ];
    state.config.engines.insert("flaky".into(), engine);
    state.config.profiles.insert(
        "flaky".into(),
        vec![StackCandidate {
            engine: "flaky".into(),
            model: Some("requested-model".into()),
            model_family: Some("mock".into()),
            thought_level: None,
        }],
    );
    (counter, release)
}

fn dispatch_flaky(fixture: &Fixture, dir: &str) -> (String, String) {
    let result = State::call(
        &fixture.host.state,
        &caller(fixture),
        Tool::AnulusDispatch,
        json!({
            "role":"L3","task_id":"TASK","brief_version":"v1","tier":"strict",
            "execution_cwd":fixture.root.path().join("code").join(dir),
            "report_path":format!("reports/TASK-{dir}.md"),
            "profile":"flaky","auto_verify":false,
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    (
        result["job_id"].as_str().unwrap().into(),
        result["session_id"].as_str().unwrap().into(),
    )
}

#[test]
fn dispatched_job_retries_once_after_pre_ready_acp_model_failure_and_delivers() {
    let fixture = Fixture::new();
    let (counter, release) = configure_flaky_engine(&fixture, "fail-once");
    let (_, parent_events) = fixture
        .host
        .subscribe_session_events(&fixture.parent)
        .unwrap();
    let (job_id, initial_session) = dispatch_flaky(&fixture, "one");
    fixture.host.confirm_dispatch(&job_id, true).unwrap();

    // Wait for attempt 1 to fail pre-Ready and attempt 2 to start running in-place.
    wait(|| {
        let state = fixture.host.state.lock().unwrap();
        let job = &state.jobs[&job_id];
        job.phase == Phase::Running
            && job.startup_retries == 1
            && job.session_id != initial_session
            && state
                .protocols
                .get(&job.session_id)
                .is_some_and(|proto| proto.overview().state == SessionState::Running)
    });

    let retry_session = {
        let state = fixture.host.state.lock().unwrap();
        let job = &state.jobs[&job_id];
        assert_eq!(job.startup_retries, 1);
        assert!(
            state
                .locks
                .snapshot()
                .iter()
                .any(|lock| lock.job_id == job_id)
        );
        job.session_id.clone()
    };
    assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "2");

    let report = fixture.root.path().join("area/reports/TASK-one.md");
    fs::write(&report, "# Report\n\nA1: recovered\n").unwrap();
    let l3 = Identity {
        session_id: retry_session,
        role: Role::L3,
        workspace: "area/code".into(),
    };
    let outcome = State::call(
        &fixture.host.state,
        &l3,
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job_id,
            "status": "delivered",
            "reason_code": "ok",
            "report_path": "reports/TASK-one.md",
            "artifact_version": "v1",
            "summary": "Recovered on startup retry",
        }),
    );
    assert_eq!(outcome["ok"], true, "{outcome}");
    fs::write(&release, "go").unwrap();

    wait(|| fixture.host.state.lock().unwrap().jobs[&job_id].phase == Phase::Complete);

    let events = fixture
        .host
        .state
        .lock()
        .unwrap()
        .read_events(Some("area"))
        .unwrap();
    let job_events: Vec<_> = events
        .iter()
        .filter(|row| row.event.job_id.as_deref() == Some(job_id.as_str()))
        .map(|row| row.event.event)
        .collect();
    assert_eq!(
        job_events,
        vec![EventKind::Dispatched, EventKind::Delivered]
    );

    let mut receipts = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match parent_events.recv_timeout(Duration::from_millis(50)) {
            Ok(HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::Receipt,
                ..
            }) => {
                receipts.push(text);
                break;
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    thread::sleep(Duration::from_millis(100));
    while let Ok(event) = parent_events.try_recv() {
        if let HostSessionEvent::TurnSubmitted {
            text,
            origin: TurnOrigin::Receipt,
            ..
        } = event
        {
            receipts.push(text);
        }
    }
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    assert!(receipts[0].contains("status=delivered"), "{}", receipts[0]);
    assert!(!receipts[0].contains("status=failed"), "{}", receipts[0]);
}

#[test]
fn dispatched_job_stops_after_one_startup_retry_and_reports_failed_to_l2() {
    let fixture = Fixture::new();
    let (counter, _release) = configure_flaky_engine(&fixture, "fail-always");
    let (_, parent_events) = fixture
        .host
        .subscribe_session_events(&fixture.parent)
        .unwrap();
    let (job_id, _initial_session) = dispatch_flaky(&fixture, "one");
    fixture.host.confirm_dispatch(&job_id, true).unwrap();

    wait(|| fixture.host.state.lock().unwrap().jobs[&job_id].phase == Phase::Complete);
    // Give supervisor extra ticks to verify no infinite retry occurs.
    thread::sleep(Duration::from_millis(120));

    assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "2");
    {
        let state = fixture.host.state.lock().unwrap();
        assert_eq!(state.jobs[&job_id].startup_retries, 1);
        assert!(state.locks.snapshot().is_empty());
        let failed = state
            .read_events(Some("area"))
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.event.job_id.as_deref() == Some(job_id.as_str())
                    && row.event.event == EventKind::Failed
            })
            .collect::<Vec<_>>();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].event.reason_code, Some(ReasonCode::EnvIssue));
        assert!(
            failed[0]
                .event
                .summary
                .as_deref()
                .is_some_and(|summary| summary.contains("UnsupportedCapability (acp_model)")),
            "{:?}",
            failed[0].event.summary
        );
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_failed = false;
    while Instant::now() < deadline {
        match parent_events.recv_timeout(Duration::from_millis(50)) {
            Ok(HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::Receipt,
                ..
            }) => {
                assert!(text.contains("status=failed"), "{text}");
                assert!(text.contains("reason=env_issue"), "{text}");
                saw_failed = true;
                break;
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(saw_failed, "expected L2 to receive failed receipt");
}

#[test]
fn dispatched_job_never_retries_after_reaching_ready_and_starting_first_turn() {
    let fixture = Fixture::new();
    let (counter, _release) = configure_flaky_engine(&fixture, "crash-after-ready");
    let (_, parent_events) = fixture
        .host
        .subscribe_session_events(&fixture.parent)
        .unwrap();
    let (job_id, initial_session) = dispatch_flaky(&fixture, "one");
    fixture.host.confirm_dispatch(&job_id, true).unwrap();

    wait(|| fixture.host.state.lock().unwrap().jobs[&job_id].phase == Phase::Complete);
    thread::sleep(Duration::from_millis(120));

    assert_eq!(fs::read_to_string(&counter).unwrap().trim(), "1");
    {
        let state = fixture.host.state.lock().unwrap();
        let job = &state.jobs[&job_id];
        assert_eq!(job.startup_retries, 0);
        assert_eq!(job.session_id, initial_session);
        assert!(state.locks.snapshot().is_empty());
        let failed = state
            .read_events(Some("area"))
            .unwrap()
            .into_iter()
            .filter(|row| {
                row.event.job_id.as_deref() == Some(job_id.as_str())
                    && row.event.event == EventKind::Failed
            })
            .collect::<Vec<_>>();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].event.reason_code, Some(ReasonCode::EnvIssue));
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_failed = false;
    while Instant::now() < deadline {
        match parent_events.recv_timeout(Duration::from_millis(50)) {
            Ok(HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::Receipt,
                ..
            }) => {
                assert!(text.contains("status=failed"), "{text}");
                assert!(text.contains("reason=env_issue"), "{text}");
                saw_failed = true;
                break;
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(saw_failed, "expected L2 to receive failed receipt");
}

#[test]
fn reload_config_applies_changes_in_place_and_updates_filter() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let config_path = fixture.root.path().join("config.toml");
    let bus_before = host.bus_address();
    let idle_dir = fixture.root.path().join("idle");
    fs::create_dir(&idle_dir).unwrap();

    let updated = fs::read_to_string(&config_path)
        .unwrap()
        .replace(
            "confirm_before_dispatch = true",
            "confirm_before_dispatch = false\nskip_auto_verify = true",
        )
        .replace(
            "default_family = \"review\"",
            "default_family = \"review\"\n\n[engines.mock.protocol_env]\nFIXTURE_RELOAD_SECRET = \"reload-live-secret\"",
        )
        .replace(
            "verify_strict = [{engine = \"review\", model_family = \"review\"}]",
            "verify_strict = [{engine = \"review\", model_family = \"review\"}]\nfast = [{engine = \"mock\"}]",
        )
        + r#"
[[level2]]
id = "idle"
path = "idle"

[proxy]
strict_direct = true
default_profile = "reload"

[proxy.profiles.reload.env]
HTTPS_PROXY = "http://reload-user:reload-proxy-pass@127.0.0.1:9"
"#;
    fs::write(&config_path, &updated).unwrap();

    host.reload_config(&config_path).unwrap();

    assert_eq!(host.bus_address(), bus_before);
    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    let settings = host.runtime_settings();
    assert!(!settings.confirm_before_dispatch);
    assert!(settings.skip_auto_verify);
    assert!(settings.proxy.strict_direct);
    assert!(host.configured_profiles().contains_key("fast"));
    assert_eq!(
        host.configured_engines()["mock"].protocol_env["FIXTURE_RELOAD_SECRET"],
        "reload-live-secret"
    );
    assert!(
        host.configured_workspaces()
            .level2
            .iter()
            .any(|ws| ws.id == "idle")
    );
    let filter = host.runtime_output_filter();
    assert_eq!(
        filter.text("leaked reload-live-secret".into()),
        "leaked [redacted]"
    );
    assert_eq!(
        filter.text("leaked reload-proxy-pass".into()),
        "leaked [redacted]"
    );
}

#[test]
fn reload_config_refreshes_runtime_timeouts_without_interrupting_live_session() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let config_path = fixture.root.path().join("config.toml");

    {
        let initial = host.state.lock().unwrap().agent_runtime.timeouts();
        assert_eq!(initial.first_response, Duration::from_secs(300));
        assert_eq!(initial.turn_idle, None);
        assert_eq!(initial.turn, None);
    }

    let updated = format!(
        "first_response_timeout_sec = 420\nturn_idle_timeout_sec = 90\nturn_timeout_sec = 1800\n{}",
        fs::read_to_string(&config_path).unwrap()
    );
    fs::write(&config_path, updated).unwrap();

    host.reload_config(&config_path).unwrap();

    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    let refreshed = host.state.lock().unwrap().agent_runtime.timeouts();
    assert_eq!(refreshed.first_response, Duration::from_secs(420));
    assert_eq!(refreshed.turn_idle, Some(Duration::from_secs(90)));
    assert_eq!(refreshed.turn, Some(Duration::from_secs(1800)));

    let cleared = fs::read_to_string(&config_path)
        .unwrap()
        .replace("turn_idle_timeout_sec = 90\n", "");
    fs::write(&config_path, cleared).unwrap();

    host.reload_config(&config_path).unwrap();

    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    let after_clear = host.state.lock().unwrap().agent_runtime.timeouts();
    assert_eq!(after_clear.first_response, Duration::from_secs(420));
    assert_eq!(after_clear.turn_idle, None);
    assert_eq!(after_clear.turn, Some(Duration::from_secs(1800)));
}

#[test]
fn reload_config_rejects_syntax_errors_and_active_workspace_changes_without_disconnect() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let config_path = fixture.root.path().join("config.toml");
    let original = fs::read_to_string(&config_path).unwrap();

    // Invalid TOML syntax leaves the live session and previous config intact.
    fs::write(&config_path, "confirm_before_dispatch = [broken").unwrap();
    assert!(host.reload_config(&config_path).is_err());
    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    assert!(host.runtime_settings().confirm_before_dispatch);

    // Modifying the active workspace path is rejected.
    let moved = original
        .replace(
            "confirm_before_dispatch = true",
            "confirm_before_dispatch = false",
        )
        .replace(
            "id = \"area\"\npath = \"area\"",
            "id = \"area\"\npath = \"moved\"",
        );
    fs::write(&config_path, &moved).unwrap();
    let error = host.reload_config(&config_path).unwrap_err();
    assert!(matches!(error, HostError::Invalid(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("has an active session, job, or directory lock"),
        "{error}"
    );
    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    assert!(host.runtime_settings().confirm_before_dispatch);
    assert_eq!(
        host.configured_workspaces()
            .level2
            .iter()
            .find(|ws| ws.id == "area")
            .unwrap()
            .path,
        "area"
    );

    // Deleting the active workspace is also rejected.
    let deleted = original
        .replace(
            "[[level2]]\nid = \"area\"\npath = \"area\"\n\n[[level3]]\nid = \"area/code\"\npath = \"code\"\nlevel2 = \"area\"\n",
            "",
        );
    fs::write(&config_path, &deleted).unwrap();
    let error = host.reload_config(&config_path).unwrap_err();
    assert!(matches!(error, HostError::Invalid(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("has an active session, job, or directory lock"),
        "{error}"
    );
    assert_eq!(
        host.session_protocol(&fixture.parent).unwrap().state,
        SessionState::Ready
    );
    assert!(
        host.configured_workspaces()
            .level2
            .iter()
            .any(|ws| ws.id == "area")
    );
}

#[test]
fn interactive_turn_falls_back_to_current_model_and_engine_default_family() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let mut engines = host.configured_engines();
    engines.get_mut("mock").unwrap().default_family = Some("gpt".into());
    host.update_settings_and_engines(host.runtime_settings(), engines, None)
        .unwrap();

    let state = host.state.lock().unwrap();
    let stack = crate::routing::SelectedStack {
        engine: "mock".into(),
        model: None,
        model_family: "gpt".into(),
        thought_level: None,
    };
    let proxy_override = ProxyOverride::default();
    let chain = vec!["area".to_string()];
    let launch = SessionLaunch {
        id: "sess-fallback",
        role: Role::L1,
        workspace: "area",
        cwd: fixture.root.path(),
        stack: &stack,
        proxy_override: &proxy_override,
        chain: &chain,
        job: None,
        label: None,
        external_id: None,
        permission_mode: None,
        reuse_history: false,
    };
    let recorder = structured::InteractiveTurnRecorder::new(&state, &launch).unwrap();
    drop(state);

    // Falls back to controls.current_model_id when observed.model is missing.
    let from_controls = recorder
        .event_for_test(None, Some("claude-sonnet-4"))
        .unwrap();
    assert_eq!(from_controls.model.as_deref(), Some("claude-sonnet-4"));
    assert_eq!(from_controls.model_family.as_deref(), Some("claude"));

    // Falls back to engine default_family when both observed and controls model are missing.
    let from_default = recorder.event_for_test(None, None).unwrap();
    assert_eq!(from_default.model, None);
    assert_eq!(from_default.model_family.as_deref(), Some("gpt"));

    // Prefers observed.model when present.
    let from_observed = recorder
        .event_for_test(Some("deepseek-r1"), Some("claude-sonnet-4"))
        .unwrap();
    assert_eq!(from_observed.model.as_deref(), Some("deepseek-r1"));
    assert_eq!(from_observed.model_family.as_deref(), Some("deepseek"));

    // Without default_family or model, model_family stays None instead of "unknown".
    let mut engines = host.configured_engines();
    engines.get_mut("mock").unwrap().default_family = None;
    host.update_settings_and_engines(host.runtime_settings(), engines, None)
        .unwrap();
    let state = host.state.lock().unwrap();
    let no_default_recorder = structured::InteractiveTurnRecorder::new(&state, &launch).unwrap();
    drop(state);
    let unknown = no_default_recorder.event_for_test(None, None).unwrap();
    assert_eq!(unknown.model, None);
    assert_eq!(unknown.model_family, None);
}

#[test]
fn skip_auto_verify_bypasses_auto_verify_supports_hot_reload_and_keeps_manual_verify() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let config_path = fixture.root.path().join("config.toml");
    let (_, parent_events) = host.subscribe_session_events(&fixture.parent).unwrap();
    let parent_identity = Identity {
        session_id: fixture.parent.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };

    // Helper: write a valid brief and confirm a write-mode L3 with auto_verify=true.
    let dispatch_l3 = |task_id: &str, dir: &str| -> (String, String, PathBuf) {
        let brief = fixture
            .root
            .path()
            .join(format!("area/prompts/{task_id}-v1.md"));
        fs::write(
            brief,
            "# Fixture\n\nScope: fixture checkout.\nA1: verify skip_auto_verify.\n",
        )
        .unwrap();
        let dispatched = State::call(
            &host.state,
            &parent_identity,
            Tool::AnulusDispatch,
            json!({
                "role": "L3",
                "task_id": task_id,
                "brief_version": "v1",
                "tier": "strict",
                "execution_cwd": fixture.root.path().join("code").join(dir),
                "auto_verify": true,
            }),
        );
        assert_eq!(dispatched["ok"], true, "{dispatched}");
        let job_id = dispatched["job_id"].as_str().unwrap().to_owned();
        let session_id = dispatched["session_id"].as_str().unwrap().to_owned();
        host.confirm_dispatch(&job_id, true).unwrap();
        let report_path = {
            let state = host.state.lock().unwrap();
            dispatch::result_path(Role::L3, &state.jobs[&job_id].paths).to_path_buf()
        };
        (job_id, session_id, report_path)
    };

    let wait_receipt = |needle: &str| -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match parent_events.recv_timeout(Duration::from_millis(50)) {
                Ok(HostSessionEvent::TurnSubmitted {
                    text,
                    origin: TurnOrigin::Receipt,
                    ..
                }) if text.contains(needle) => return text,
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        panic!("timed out waiting for receipt containing {needle}");
    };

    // 1. Pre-enable skip_auto_verify = true: delivered L3 skips VERIFY and returns directly to L2.
    let mut settings = host.runtime_settings();
    settings.skip_auto_verify = true;
    host.update_runtime_settings(settings, Some(&config_path))
        .unwrap();

    let (job1, sess1, report1) = dispatch_l3("SKIP1", "one");
    fs::write(&report1, "# Report\n\nA1: ok.\n").unwrap();
    let outcome1 = State::call(
        &host.state,
        &Identity {
            session_id: sess1,
            role: Role::L3,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job1,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "skip1-v1",
            "summary": "Delivered without auto verify",
        }),
    );
    assert_eq!(outcome1["ok"], true, "{outcome1}");
    let receipt1 = wait_receipt(&job1);
    assert!(receipt1.contains("role=L3"), "{receipt1}");
    assert!(receipt1.contains("status=delivered"), "{receipt1}");
    assert!(receipt1.contains("verify_report=null"), "{receipt1}");
    {
        let state = host.state.lock().unwrap();
        assert!(
            !state.jobs.values().any(|job| job.role == Role::Verify),
            "no VERIFY job should be spawned when skip_auto_verify is true"
        );
    }

    // 2. Hot-reload mid-flight: dispatch L3 while false, flip to true via reload_config before delivery.
    let mut settings = host.runtime_settings();
    settings.skip_auto_verify = false;
    host.update_runtime_settings(settings, Some(&config_path))
        .unwrap();
    let (job2, sess2, report2) = dispatch_l3("SKIP2", "two");
    let reloaded_toml = fs::read_to_string(&config_path)
        .unwrap()
        .replace("skip_auto_verify = false", "skip_auto_verify = true");
    fs::write(&config_path, reloaded_toml).unwrap();
    host.reload_config(&config_path).unwrap();
    assert!(host.runtime_settings().skip_auto_verify);

    fs::write(&report2, "# Report\n\nA1: hot reload ok.\n").unwrap();
    let outcome2 = State::call(
        &host.state,
        &Identity {
            session_id: sess2,
            role: Role::L3,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job2,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "skip2-v1",
            "summary": "Delivered after hot reload",
        }),
    );
    assert_eq!(outcome2["ok"], true, "{outcome2}");
    let receipt2 = wait_receipt(&job2);
    assert!(receipt2.contains("role=L3"), "{receipt2}");
    assert!(receipt2.contains("status=delivered"), "{receipt2}");
    {
        let state = host.state.lock().unwrap();
        assert!(
            !state.jobs.values().any(|job| job.role == Role::Verify),
            "hot-reloading skip_auto_verify=true must skip auto verification for in-flight L3"
        );
        let events = state.read_events(Some("area")).unwrap();
        assert!(
            !events
                .iter()
                .any(|row| row.event.event == EventKind::VerifyStarted),
            "ledger must not contain verify_started after skipped auto verification"
        );
    }

    // 3. Explicit manual VERIFY dispatch remains unaffected when skip_auto_verify = true.
    let manual_verify = State::call(
        &host.state,
        &parent_identity,
        Tool::AnulusDispatch,
        json!({
            "role": "VERIFY",
            "task_id": "SKIP1",
            "brief_version": "v1",
            "tier": "strict",
            "kind": "verify",
            "execution_cwd": fixture.root.path().join("code/one"),
            "verify_profile": "verify_strict",
        }),
    );
    assert_eq!(manual_verify["ok"], true, "{manual_verify}");
    let verify_job = manual_verify["job_id"].as_str().unwrap().to_owned();
    let verify_sess = manual_verify["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&verify_job, true).unwrap();
    let verify_report = {
        let state = host.state.lock().unwrap();
        dispatch::result_path(Role::Verify, &state.jobs[&verify_job].paths).to_path_buf()
    };
    fs::write(&verify_report, "# Verify\n\nA1: passed.\n").unwrap();
    let verify_outcome = State::call(
        &host.state,
        &Identity {
            session_id: verify_sess,
            role: Role::Verify,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": verify_job,
            "status": "passed",
            "reason_code": "ok",
            "artifact_version": "skip1-v1",
            "summary": "Manual verify passed",
        }),
    );
    assert_eq!(verify_outcome["ok"], true, "{verify_outcome}");
    let verify_receipt = wait_receipt(&verify_job);
    assert!(verify_receipt.contains("role=VERIFY"), "{verify_receipt}");
    assert!(verify_receipt.contains("status=passed"), "{verify_receipt}");

    let events = host
        .state
        .lock()
        .unwrap()
        .read_events(Some("area"))
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|row| row.event.event == EventKind::Delivered)
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row.event.event == EventKind::VerifyStarted)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|row| row.event.event == EventKind::VerifyPassed)
            .count(),
        1
    );
}

#[test]
fn plan_cache_reuses_scans_invalidates_changes_guards_racy_writes_and_drops_corrupt_plans() {
    let root = tempfile::tempdir().unwrap();
    let l1 = root.path().join("root");
    let l2 = root.path().join("area");
    let l3 = root.path().join("worker");
    let skills = root.path().join("skills");
    for dir in [&l1, &l2, &l3, &skills] {
        fs::create_dir_all(dir).unwrap();
    }
    let area_plan = l2.join("plan.yaml");
    fs::write(
        &area_plan,
        "tasks:\n  - id: T-INIT\n    title: Initial task\n",
    )
    .unwrap();
    let source = format!(
        r#"
[level1]
id = "root"
path = {l1:?}

[[level2]]
id = "area"
path = {l2:?}

[[level3]]
id = "area/worker"
path = {l3:?}
level2 = "area"

[engines.engine-a]
program = "engine-a"
protocol = "acp"

[profiles]
general = [{{ engine = "engine-a" }}]
"#
    );
    let config = Config::parse(&source, root.path(), root.path()).unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new("host-cache", root.path().join("anulus"), skills),
    )
    .unwrap();

    let counters = || {
        let state = host.state.lock().unwrap();
        let cache = state.plan_cache.lock().unwrap();
        (cache.discovery_scans, cache.plan_reads)
    };
    let task_ids = || {
        let mut ids: Vec<String> = host
            .overview_status()
            .unwrap()
            .tasks
            .into_iter()
            .map(|task| task.task_id)
            .collect();
        ids.sort();
        ids
    };

    // ③ Default 1s racily-clean guard: rapid same-length overwrites never serve stale data.
    assert_eq!(task_ids(), vec!["T-INIT"]);
    let (scans_1, reads_1) = counters();
    assert_eq!(scans_1, 2); // root + area (reused across overview and read_events)
    assert_eq!(reads_1, 1);

    fs::write(
        &area_plan,
        "tasks:\n  - id: T-NEXT\n    title: Initial task\n",
    )
    .unwrap();
    assert_eq!(task_ids(), vec!["T-NEXT"]);
    let (scans_2, reads_2) = counters();
    assert!(scans_2 > scans_1);
    assert!(reads_2 > reads_1);

    // ① Steady state with racy_window = ZERO (simulating >1s mtime age): zero rescans/rereads.
    host.state
        .lock()
        .unwrap()
        .plan_cache
        .lock()
        .unwrap()
        .set_racy_window(Duration::ZERO);
    let (scans_base, reads_base) = counters();
    assert_eq!(task_ids(), vec!["T-NEXT"]);
    assert_eq!(counters(), (scans_base, reads_base));
    assert_eq!(task_ids(), vec!["T-NEXT"]);
    assert_eq!(counters(), (scans_base, reads_base));
    assert_eq!(task_ids(), vec!["T-NEXT"]);
    assert_eq!(counters(), (scans_base, reads_base));

    // ② Modifying plan.yaml content (new len) immediately invalidates cached plan.
    fs::write(
        &area_plan,
        "tasks:\n  - id: T-UPDATED\n    title: Updated plan task\n",
    )
    .unwrap();
    assert_eq!(task_ids(), vec!["T-UPDATED"]);
    let (scans_after_edit, reads_after_edit) = counters();
    assert_eq!(scans_after_edit, scans_base); // directory mtime unchanged
    assert_eq!(reads_after_edit, reads_base + 1);

    // ② Adding and deleting a subproject plan.yaml immediately invalidates discovery cache.
    let sub_dir = l2.join("subproj");
    fs::create_dir_all(&sub_dir).unwrap();
    let sub_plan = sub_dir.join("plan.yaml");
    fs::write(&sub_plan, "tasks:\n  - id: T-SUB\n    title: Subproject\n").unwrap();
    assert_eq!(task_ids(), vec!["T-SUB", "T-UPDATED"]);
    let (scans_after_add, reads_after_add) = counters();
    assert_eq!(scans_after_add, scans_after_edit + 1);
    assert_eq!(reads_after_add, reads_after_edit + 1);

    fs::remove_file(&sub_plan).unwrap();
    assert_eq!(task_ids(), vec!["T-UPDATED"]);
    let (scans_after_del, reads_after_del) = counters();
    assert_eq!(scans_after_del, scans_after_add + 1);
    assert_eq!(reads_after_del, reads_after_add);

    // ④ Corrupt plan.yaml evicts the old cached entry and surfaces diagnostics immediately.
    fs::write(&area_plan, "tasks: [unterminated").unwrap();
    let corrupt_overview = host.overview_status().unwrap();
    assert!(corrupt_overview.tasks.is_empty());
    assert!(corrupt_overview.diagnostics.contains_key("area:plan"));
    let (scans_corrupt, reads_corrupt) = counters();
    assert_eq!(reads_corrupt, reads_after_del + 1);

    // Subsequent poll against unchanged corrupt file still reports diagnostic (not stale task).
    let still_corrupt = host.overview_status().unwrap();
    assert!(still_corrupt.tasks.is_empty());
    assert!(still_corrupt.diagnostics.contains_key("area:plan"));
    assert_eq!(counters(), (scans_corrupt, reads_corrupt + 1));

    // Restoring valid YAML recovers cleanly.
    fs::write(
        &area_plan,
        "tasks:\n  - id: T-FIXED\n    title: Fixed plan task\n",
    )
    .unwrap();
    let recovered = host.overview_status().unwrap();
    assert!(!recovered.diagnostics.contains_key("area:plan"));
    assert_eq!(
        recovered
            .tasks
            .iter()
            .map(|t| t.task_id.as_str())
            .collect::<Vec<_>>(),
        vec!["T-FIXED"]
    );

    // Hot config reload clears plan cache entries.
    let (scans_before_reload, reads_before_reload) = counters();
    let reloaded = Config::parse(&source, root.path(), root.path()).unwrap();
    host.apply_config(reloaded).unwrap();
    assert_eq!(task_ids(), vec!["T-FIXED"]);
    let (scans_after_reload, reads_after_reload) = counters();
    assert_eq!(scans_after_reload, scans_before_reload + 2);
    assert_eq!(reads_after_reload, reads_before_reload + 1);
}

fn init_fixture_git_repo(repo: &Path) {
    use std::process::Command;
    fs::create_dir_all(repo).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"]);
    fs::write(repo.join("README.md"), "initial\n").unwrap();
    run(&["add", "."]);
    run(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "Init",
    ]);
}

#[test]
fn same_git_repo_sibling_subdirs_share_worktree_root_lock_and_reject_dot_git() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let repo = fixture.root.path().join("code/git-repo");
    let pkg_a = repo.join("pkg-a");
    let pkg_b = repo.join("pkg-b");
    fs::create_dir_all(&pkg_a).unwrap();
    fs::create_dir_all(&pkg_b).unwrap();
    fs::write(pkg_a.join("a.txt"), "a\n").unwrap();
    fs::write(pkg_b.join("b.txt"), "b\n").unwrap();
    init_fixture_git_repo(&repo);
    let repo_canonical = repo.canonicalize().unwrap();
    let pkg_a_canonical = pkg_a.canonicalize().unwrap();

    for task in ["GIT-A", "GIT-B", "GIT-RO1", "GIT-RO2", "GIT-META"] {
        fs::write(
            fixture
                .root
                .path()
                .join(format!("area/prompts/{task}-v1.md")),
            "# Brief\n\nScope: repo.\nA1: verify.\n",
        )
        .unwrap();
    }
    let parent = caller(&fixture);

    // Reject `<repo>/.git` as execution_cwd.
    let dot_git = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "GIT-META",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": repo.join(".git"),
            "access_mode": "read_only",
            "auto_verify": false,
        }),
    );
    assert_eq!(dot_git["error_code"], "ERR_DIRTY_WORKTREE", "{dot_git}");

    // Write dispatch on sibling `pkg-a` acquires lock on canonical `worktree_toplevel` (`repo`),
    // while keeping the engine's `execution_cwd` inside `pkg-a`.
    let write_a = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "GIT-A",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": pkg_a,
            "access_mode": "write",
            "auto_verify": false,
        }),
    );
    assert_eq!(write_a["ok"], true, "{write_a}");
    let job_a = write_a["job_id"].as_str().unwrap().to_owned();
    let sess_a = write_a["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&job_a, true).unwrap();
    let overview = host.overview_status().unwrap();
    assert_eq!(overview.locks.len(), 1);
    assert_eq!(overview.locks[0].path, repo_canonical);
    assert_eq!(
        overview
            .sessions
            .iter()
            .find(|s| s.session_id == sess_a)
            .unwrap()
            .cwd,
        pkg_a_canonical
    );

    // Sibling write dispatch on `pkg-b` must be blocked by the worktree-root write lock.
    let write_b = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "GIT-B",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": pkg_b,
            "access_mode": "write",
            "auto_verify": false,
        }),
    );
    assert_eq!(write_b["ok"], true, "{write_b}");
    let err_b = host
        .confirm_dispatch(write_b["job_id"].as_str().unwrap(), true)
        .unwrap_err();
    assert!(
        matches!(err_b, HostError::Guardrail(ref g) if g.error_code == crate::ErrorCode::ErrWorkspaceLocked),
        "expected ERR_WORKSPACE_LOCKED, got {err_b:?}"
    );
    host.confirm_dispatch(write_b["job_id"].as_str().unwrap(), false)
        .unwrap();

    // Concurrent read-only dispatch on `pkg-b` is also blocked while `pkg-a` holds the write lock.
    let ro_1 = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "GIT-RO1",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": pkg_b,
            "access_mode": "read_only",
            "auto_verify": false,
        }),
    );
    let err_ro = host
        .confirm_dispatch(ro_1["job_id"].as_str().unwrap(), true)
        .unwrap_err();
    assert!(
        matches!(err_ro, HostError::Guardrail(ref g) if g.error_code == crate::ErrorCode::ErrWorkspaceLocked),
        "expected ERR_WORKSPACE_LOCKED, got {err_ro:?}"
    );

    // Once writer exits and releases the lock, two read-only dispatches on `pkg-a` and `pkg-b`
    // share the worktree-root read-only lock concurrently.
    host.kill_session(&sess_a).unwrap();
    wait(|| host.session_protocol(&sess_a).unwrap().state == SessionState::Exited);
    assert!(host.overview_status().unwrap().locks.is_empty());

    host.confirm_dispatch(ro_1["job_id"].as_str().unwrap(), true)
        .unwrap();
    let ro_2 = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "GIT-RO2",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": pkg_a,
            "access_mode": "read_only",
            "auto_verify": false,
        }),
    );
    host.confirm_dispatch(ro_2["job_id"].as_str().unwrap(), true)
        .unwrap();
    let locks = host.overview_status().unwrap().locks;
    assert_eq!(locks.len(), 2);
    assert!(
        locks
            .iter()
            .all(|lock| lock.path == repo_canonical && lock.access_mode == AccessMode::ReadOnly)
    );
}

#[test]
fn orphan_gap_blocked_l3_can_be_taken_over_by_new_l2_and_handoff_survives_child_gap_blocked() {
    let fixture = Fixture::new();
    let host = &fixture.host;

    // 1. Original L2 dispatches L3 jobs J1 & J2, both enter GapBlocked, then original L2 exits.
    for task in ["ORPHAN-1", "ORPHAN-2"] {
        fs::write(
            fixture
                .root
                .path()
                .join(format!("area/prompts/{task}-v1.md")),
            "# Brief\n\nScope: checkout.\nA1: verify.\n",
        )
        .unwrap();
    }
    let parent1 = caller(&fixture);
    let dispatch_and_block = |task: &str, dir: &str| -> (String, String) {
        let resp = State::call(
            &host.state,
            &parent1,
            Tool::AnulusDispatch,
            json!({
                "role": "L3",
                "task_id": task,
                "brief_version": "v1",
                "tier": "standard",
                "execution_cwd": fixture.root.path().join("code").join(dir),
                "auto_verify": false,
            }),
        );
        assert_eq!(resp["ok"], true, "{resp}");
        let job_id = resp["job_id"].as_str().unwrap().to_owned();
        let sess_id = resp["session_id"].as_str().unwrap().to_owned();
        host.confirm_dispatch(&job_id, true).unwrap();
        let blocked = State::call(
            &host.state,
            &Identity {
                session_id: sess_id.clone(),
                role: Role::L3,
                workspace: "area/code".into(),
            },
            Tool::AnulusReportOutcome,
            json!({
                "job_id": job_id,
                "status": "gap_blocked",
                "reason_code": "spec_gap",
                "summary": "Waiting for clarification",
            }),
        );
        assert_eq!(blocked["ok"], true, "{blocked}");
        (job_id, sess_id)
    };
    let (job1, sess1) = dispatch_and_block("ORPHAN-1", "one");
    let (job2, sess2) = dispatch_and_block("ORPHAN-2", "two");

    // Close original L2 session.
    host.kill_session(&fixture.parent).unwrap();
    wait(|| host.session_protocol(&fixture.parent).unwrap().state == SessionState::Exited);

    // Open a successor L2_INTERACTIVE in the same workspace and take over both orphan jobs.
    let parent2_id = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| host.session_protocol(&parent2_id).unwrap().state == SessionState::Ready);
    let parent2 = Identity {
        session_id: parent2_id.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };

    // Resume takeover transfers caller_session to parent2 and transitions job1 back to Running.
    let resumed = State::call(
        &host.state,
        &parent2,
        Tool::AnulusReply,
        json!({
            "job_id": job1,
            "action": "resume",
            "message": "Takeover clarification",
        }),
    );
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_eq!(resumed["status"], "running");
    {
        let state = host.state.lock().unwrap();
        assert_eq!(state.jobs[&job1].caller_session, parent2_id);
        assert_eq!(state.jobs[&job1].phase, Phase::Running);
    }

    // Abort takeover aborts job2 and releases its checkout lock once child exits.
    let aborted = State::call(
        &host.state,
        &parent2,
        Tool::AnulusReply,
        json!({
            "job_id": job2,
            "action": "abort",
            "message": "Abort orphan job",
        }),
    );
    assert_eq!(aborted["ok"], true, "{aborted}");
    assert_eq!(aborted["status"], "aborted");
    wait(|| host.session_protocol(&sess2).unwrap().state == SessionState::Exited);
    assert!(
        !host
            .overview_status()
            .unwrap()
            .locks
            .iter()
            .any(|lock| lock.job_id == job2)
    );

    // Clean up job1.
    host.kill_session(&sess1).unwrap();
    wait(|| host.session_protocol(&sess1).unwrap().state == SessionState::Exited);

    // 2. L2_HANDOFF waiting on a child L3 that enters GapBlocked is NOT falsely killed during tick.
    let handoff_session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| host.session_protocol(&handoff_session).unwrap().state == SessionState::Ready);
    {
        let mut state = host.state.lock().unwrap();
        let paths = state
            .config
            .resolve_task_paths("area", "HO-GAP", BriefVersion::FIRST)
            .unwrap();
        let stack =
            crate::routing::select_l3_candidate(&state.config, "general", None, None).unwrap();
        state.jobs.insert(
            "job_ho".into(),
            Job {
                id: "job_ho".into(),
                session_id: handoff_session.clone(),
                caller_session: parent2_id.clone(),
                workspace: "area".into(),
                target: "area".into(),
                role: Role::L2Handoff,
                task: "HO-GAP".into(),
                version: BriefVersion::FIRST,
                tier: Tier::Standard,
                kind: DispatchKind::Initial,
                access: AccessMode::Write,
                cwd: fixture.root.path().join("area"),
                lock_path: fixture.root.path().join("area"),
                paths: paths.clone(),
                chain: vec!["area".into()],
                stack: stack.clone(),
                profile: "general".into(),
                proxy: ProxyOverride::FollowRules,
                batch: None,
                parent: None,
                auto_verify: false,
                verify_profile: None,
                verify_host: None,
                phase: Phase::Running,
                started: Some(Instant::now()),
                summary: None,
                result: None,
                gap_replies: 0,
                block_epoch: 0,
                gap_notified_turn: None,
                startup_retries: 0,
                handoff: None,
                created_worktree: None,
                verify_worktree: None,
                worktree_branch: None,
                delivery_meta: None,
                read_only_snapshot: None,
            },
        );
        state.jobs.insert(
            "job_child_gap".into(),
            Job {
                id: "job_child_gap".into(),
                session_id: "sess_child_gap".into(),
                caller_session: handoff_session.clone(),
                workspace: "area".into(),
                target: "area/code".into(),
                role: Role::L3,
                task: "CHILD-GAP".into(),
                version: BriefVersion::FIRST,
                tier: Tier::Standard,
                kind: DispatchKind::Initial,
                access: AccessMode::Write,
                cwd: fixture.root.path().join("code/one"),
                lock_path: fixture.root.path().join("code/one"),
                paths,
                chain: vec!["area".into(), "area/code".into()],
                stack,
                profile: "general".into(),
                proxy: ProxyOverride::FollowRules,
                batch: None,
                parent: None,
                auto_verify: false,
                verify_profile: None,
                verify_host: None,
                phase: Phase::GapBlocked,
                started: Some(Instant::now()),
                summary: None,
                result: None,
                gap_replies: 0,
                block_epoch: 0,
                gap_notified_turn: None,
                startup_retries: 0,
                handoff: None,
                created_worktree: None,
                verify_worktree: None,
                worktree_branch: None,
                delivery_meta: None,
                read_only_snapshot: None,
            },
        );
        state
            .waiting_handoff_turns
            .insert("job_ho".into(), structured::SessionFeedback::default());
        state.tick();
        state.tick();
        assert_eq!(state.jobs["job_ho"].phase, Phase::Running);
        assert_eq!(state.jobs["job_child_gap"].phase, Phase::GapBlocked);
        assert!(state.waiting_handoff_turns.contains_key("job_ho"));
    }
}

#[test]
fn busy_session_close_full_inbox_and_host_drop_preserve_receipts_and_pending_outcomes() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let data_dir = fixture.root.path().join("history");

    // 1. Closing a busy L2 session with a queued TurnOrigin::Receipt persists the receipt.
    host.submit_turn(&fixture.parent, "hold".into()).unwrap();
    wait(|| {
        host.session_protocol(&fixture.parent)
            .unwrap()
            .active_turn
            .is_some()
    });
    fs::write(
        fixture.root.path().join("area/prompts/REC1-v1.md"),
        "# Brief\n\nScope: checkout.\nA1: ok.\n",
    )
    .unwrap();
    let parent1 = caller(&fixture);
    let d1 = State::call(
        &host.state,
        &parent1,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "REC1",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.root.path().join("code/one"),
            "auto_verify": false,
        }),
    );
    let job1 = d1["job_id"].as_str().unwrap().to_owned();
    let sess1 = d1["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&job1, true).unwrap();
    let report1 = fixture.root.path().join("area/reports/REC1-v1.md");
    fs::write(&report1, "# Report\n\nA1: ok.\n").unwrap();
    let out1 = State::call(
        &host.state,
        &Identity {
            session_id: sess1.clone(),
            role: Role::L3,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job1,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "rec1-v1",
            "summary": "Delivered while caller busy",
        }),
    );
    assert_eq!(out1["ok"], true, "{out1}");
    wait(|| {
        host.session_protocol(&fixture.parent)
            .unwrap()
            .pending_inbox_count
            == 1
    });
    // Close the busy parent BEFORE it can consume the queued receipt.
    host.kill_session(&fixture.parent).unwrap();
    wait(|| host.session_protocol(&fixture.parent).unwrap().state == SessionState::Exited);
    let receipts = host.overview_status().unwrap().undelivered_receipts;
    assert!(
        receipts.iter().any(|r| r.job_id == job1),
        "queued receipt lost on busy session close: {receipts:?}"
    );
    assert!(data_dir.join("undelivered_receipts.json").is_file());

    // 2. Full inbox on an active L2 session also persists TurnOrigin::Receipt without dropping it.
    let parent2_id = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| host.session_protocol(&parent2_id).unwrap().state == SessionState::Ready);
    host.submit_turn(&parent2_id, "hold".into()).unwrap();
    wait(|| {
        host.session_protocol(&parent2_id)
            .unwrap()
            .active_turn
            .is_some()
    });
    let mut queued = 0;
    while host
        .submit_turn(&parent2_id, format!("fill {queued}"))
        .is_ok()
    {
        queued += 1;
    }
    assert!(queued >= 256);
    fs::write(
        fixture.root.path().join("area/prompts/REC2-v1.md"),
        "# Brief\n\nScope: checkout.\nA1: ok.\n",
    )
    .unwrap();
    let parent2 = Identity {
        session_id: parent2_id.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };
    let d2 = State::call(
        &host.state,
        &parent2,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "REC2",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.root.path().join("code/two"),
            "auto_verify": false,
        }),
    );
    let job2 = d2["job_id"].as_str().unwrap().to_owned();
    let sess2 = d2["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&job2, true).unwrap();
    let report2 = fixture.root.path().join("area/reports/REC2-v1.md");
    fs::write(&report2, "# Report\n\nA1: ok.\n").unwrap();
    let out2 = State::call(
        &host.state,
        &Identity {
            session_id: sess2.clone(),
            role: Role::L3,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job2,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "rec2-v1",
            "summary": "Delivered while caller inbox full",
        }),
    );
    assert_eq!(out2["ok"], true, "{out2}");
    wait(|| {
        host.overview_status()
            .unwrap()
            .undelivered_receipts
            .iter()
            .any(|r| r.job_id == job2)
    });

    // 3. AnulusHost::drop commits residual pending_outcomes and flushes ReceiptStore.
    fs::write(
        fixture.root.path().join("area/prompts/REC3-v1.md"),
        "# Brief\n\nScope: checkout.\nA1: ok.\n",
    )
    .unwrap();
    let d3 = State::call(
        &host.state,
        &parent2,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "REC3",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": fixture.root.path().join("code/one"),
            "auto_verify": false,
        }),
    );
    let job3 = d3["job_id"].as_str().unwrap().to_owned();
    let sess3 = d3["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&job3, true).unwrap();
    wait(|| host.session_protocol(&sess3).unwrap().active_turn.is_some());
    let report3 = fixture.root.path().join("area/reports/REC3-v1.md");
    fs::write(&report3, "# Report\n\nA1: ok.\n").unwrap();
    // Submit outcome while sess3's turn is still active -> enters pending_outcomes.
    let out3 = State::call(
        &host.state,
        &Identity {
            session_id: sess3,
            role: Role::L3,
            workspace: "area/code".into(),
        },
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job3,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "rec3-v1",
            "summary": "Committed on host drop",
        }),
    );
    assert_eq!(out3["ok"], true, "{out3}");
    assert!(
        host.state
            .lock()
            .unwrap()
            .pending_outcomes
            .contains_key(&job3)
    );
    let root_path = fixture.root.path().to_path_buf();
    let _keep_dir = fixture.root;
    drop(fixture.host);

    // Ledger and undelivered_receipts.json must both contain the dropped pending_outcome!
    let ledger = fs::read_to_string(root_path.join("area/runs/sample.jsonl")).unwrap();
    assert!(
        ledger.contains(&job3) && ledger.contains("Committed on host drop"),
        "pending_outcome missing from ledger after drop: {ledger}"
    );
    let receipts_json =
        fs::read_to_string(root_path.join("history/undelivered_receipts.json")).unwrap();
    assert!(
        receipts_json.contains(&job3),
        "pending_outcome receipt missing after drop: {receipts_json}"
    );
}

#[test]
fn read_only_unexpected_exit_after_mutation_records_scope_conflict() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let repo = fixture.root.path().join("code/ro-repo");
    init_fixture_git_repo(&repo);
    fs::write(
        fixture.root.path().join("area/prompts/ROEXIT-v1.md"),
        "# Brief\n\nScope: repo.\nA1: verify.\n",
    )
    .unwrap();
    let parent = caller(&fixture);
    let dispatched = State::call(
        &host.state,
        &parent,
        Tool::AnulusDispatch,
        json!({
            "role": "L3",
            "task_id": "ROEXIT",
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": repo,
            "access_mode": "read_only",
            "auto_verify": false,
        }),
    );
    assert_eq!(dispatched["ok"], true, "{dispatched}");
    let job_id = dispatched["job_id"].as_str().unwrap().to_owned();
    let sess_id = dispatched["session_id"].as_str().unwrap().to_owned();
    host.confirm_dispatch(&job_id, true).unwrap();
    wait(|| {
        host.session_protocol(&sess_id)
            .unwrap()
            .active_turn
            .is_some()
    });

    // Mutate tracked file inside the read-only Git repo, then terminate the session without an outcome.
    fs::write(repo.join("README.md"), "mutated by read-only session\n").unwrap();
    host.kill_session(&sess_id).unwrap();
    wait(|| host.session_protocol(&sess_id).unwrap().state == SessionState::Exited);

    let events = host
        .state
        .lock()
        .unwrap()
        .read_events(Some("area"))
        .unwrap();
    let failed = events
        .iter()
        .find(|row| {
            row.event.job_id.as_deref() == Some(job_id.as_str())
                && row.event.event == EventKind::Failed
        })
        .expect("failed event recorded on unexpected exit");
    assert_eq!(failed.event.reason_code, Some(ReasonCode::ScopeConflict));
    assert!(
        failed
            .event
            .summary
            .as_deref()
            .unwrap_or("")
            .contains("read-only Git worktree changed")
    );
}

#[test]
fn short_secret_user_inputs_do_not_break_receipt_persistence_and_outcome_bounds_hold() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let filter = host.runtime_output_filter();

    // Short / reserved `is_secret` inputs must not corrupt JSON keys, receipts, or anulus_status.
    filter.remember_user_input("ok");
    filter.remember_user_input("id");
    filter.remember_user_input("status");
    // A real long secret IS remembered and redacted in receipt text fields without corrupting keys.
    let real_secret = "super-secret-receipt-token-42";
    filter.remember_user_input(real_secret);

    let (job_id, sess_id) = fixture.dispatch("one");
    host.confirm_dispatch(&job_id, true).unwrap();
    wait(|| {
        host.session_protocol(&sess_id)
            .unwrap()
            .active_turn
            .is_some()
    });

    let l3_caller = Identity {
        session_id: sess_id.clone(),
        role: Role::L3,
        workspace: "area/code".into(),
    };

    // 1. Oversized Outcome.summary (> 16 KiB) must be rejected.
    let too_big = State::call(
        &host.state,
        &l3_caller,
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job_id,
            "status": "failed",
            "reason_code": "tech_bug",
            "summary": "x".repeat(16 * 1024 + 1),
        }),
    );
    assert_eq!(too_big["ok"], false, "{too_big}");
    assert_eq!(too_big["error_code"], "ERR_INVALID_ARGUMENT");

    // 2. Invalid or oversized artifact_version must be rejected even when report_path is None.
    for bad_artifact in [
        "bad\nartifact".to_owned(),
        "a · b".to_owned(),
        "v".repeat(257),
    ] {
        let rejected = State::call(
            &host.state,
            &l3_caller,
            Tool::AnulusReportOutcome,
            json!({
                "job_id": job_id,
                "status": "failed",
                "reason_code": "tech_bug",
                "artifact_version": bad_artifact,
                "summary": "bad artifact check",
            }),
        );
        assert_eq!(rejected["ok"], false, "{rejected}");
        assert_eq!(rejected["error_code"], "ERR_INVALID_ARGUMENT");
    }

    // 3. Close the parent L2 first so the outcome persists to ReceiptStore via make_receipt.
    host.kill_session(&fixture.parent).unwrap();
    wait(|| host.session_protocol(&fixture.parent).unwrap().state == SessionState::Exited);

    let report_path = fixture.root.path().join("area/reports/TASK-one.md");
    fs::write(&report_path, "# Report\n\nA1: ok.\n").unwrap();
    let delivered = State::call(
        &host.state,
        &l3_caller,
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job_id,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "art-ok-1",
            "summary": format!("ok id done with {real_secret}"),
        }),
    );
    assert_eq!(delivered["ok"], true, "{delivered}");
    host.cancel_turn(&sess_id).unwrap();
    wait(|| host.session_protocol(&sess_id).unwrap().state == SessionState::Exited);

    // Receipt must be persisted cleanly with intact keys/enums AND redacted real_secret.
    let receipts = host.state.lock().unwrap().receipts.list().unwrap();
    let receipt = receipts
        .iter()
        .find(|item| item.job_id == job_id)
        .expect("receipt persisted despite short secrets");
    assert_eq!(receipt.reason_code, ReasonCode::Ok);
    assert_eq!(receipt.status, "delivered");
    assert!(!receipt.summary.contains(real_secret));
    assert!(receipt.summary.contains("[redacted]"));
    assert!(receipt.summary.contains("ok id"));

    // anulus_status must also remain valid with intact `"ok": true` and `"job_id"` keys!
    let new_l2 = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| host.session_protocol(&new_l2).unwrap().state == SessionState::Ready);
    let status = State::call(
        &host.state,
        &Identity {
            session_id: new_l2,
            role: Role::L2Interactive,
            workspace: "area".into(),
        },
        Tool::AnulusStatus,
        json!({}),
    );
    assert_eq!(status["ok"], true, "{status}");
    assert!(
        status["undelivered_receipts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["job_id"] == job_id)
    );
}

#[test]
fn hot_reload_blocks_data_dir_overlap_active_job_engine_and_path_changes_and_refreshes_caches() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let config_path = fixture.root.path().join("config.toml");

    // 1. Hot reload must reject a workspace overlapping data_dir (`root/history`).
    let mut bad_ws = host.configured_workspaces();
    bad_ws.level2.push(crate::config::WorkspaceConfigEntry {
        id: "overlap".into(),
        path: "history".into(),
    });
    let overlap_err = host
        .update_all_settings(
            host.runtime_settings(),
            bad_ws,
            host.configured_engines(),
            &config_path,
        )
        .unwrap_err();
    assert!(
        overlap_err
            .to_string()
            .contains("data directory must be outside"),
        "{overlap_err}"
    );

    // 2. While a job is awaiting approval / running, removing its engine or mutating paths/evidence fails.
    let (job_id, _sess_id) = fixture.dispatch("one");

    let mut engines_without_mock = host.configured_engines();
    assert!(engines_without_mock.remove("mock").is_some());
    let eng_err = host.update_engines(engines_without_mock, None).unwrap_err();
    assert!(
        eng_err
            .to_string()
            .contains("referenced by an active or pending job"),
        "{eng_err}"
    );

    let mut altered_paths = Config::load(&config_path, fixture.root.path()).unwrap();
    altered_paths.paths.report = "alt_reports/{task_id}-{brief_version}.md".into();
    let path_err = host.apply_config(altered_paths).unwrap_err();
    assert!(
        path_err
            .to_string()
            .contains("workspace artifact paths cannot be changed"),
        "{path_err}"
    );

    let mut altered_evidence = Config::load(&config_path, fixture.root.path()).unwrap();
    altered_evidence.evidence_dir_template = "alt_evidence/{task_id}-{brief_version}".into();
    let ev_err = host.apply_config(altered_evidence).unwrap_err();
    assert!(
        ev_err
            .to_string()
            .contains("evidence directory template cannot be changed"),
        "{ev_err}"
    );

    // Decline the pending dispatch so no live jobs remain.
    host.confirm_dispatch(&job_id, false).unwrap();

    // 3. update_all_settings refreshes plan_cache, ledger_cache, AND agent_runtime timeouts.
    let _ = host.overview_status().unwrap();
    let updated_toml = format!(
        "first_response_timeout_sec = 515\n{}",
        fs::read_to_string(&config_path).unwrap()
    );
    fs::write(&config_path, updated_toml).unwrap();
    let mut new_settings = host.runtime_settings();
    new_settings.confirm_before_dispatch = false;
    host.update_all_settings(
        new_settings,
        host.configured_workspaces(),
        host.configured_engines(),
        &config_path,
    )
    .unwrap();
    assert_eq!(
        host.state
            .lock()
            .unwrap()
            .agent_runtime
            .timeouts()
            .first_response,
        Duration::from_secs(515)
    );
}

#[test]
fn job_event_falls_back_for_start_and_early_exit_without_overwriting_replied() {
    let fixture = Fixture::new();
    let mut engines = fixture.host.configured_engines();
    engines.get_mut("mock").unwrap().default_family = Some("Gemini".into());
    fixture.host.update_engines(engines, None).unwrap();
    let state = fixture.host.state.lock().unwrap();
    let mut job = Job {
        id: "job-fallback".into(),
        session_id: "sess-fallback".into(),
        caller_session: fixture.parent.clone(),
        workspace: "area".into(),
        target: "area/worker".into(),
        role: Role::L3,
        task: "TASK-FB".into(),
        version: BriefVersion::FIRST,
        tier: Tier::Standard,
        kind: DispatchKind::Initial,
        access: AccessMode::Write,
        cwd: fixture.root.path().to_path_buf(),
        lock_path: fixture.root.path().to_path_buf(),
        paths: state
            .config
            .resolve_task_paths("area", "TASK-FB", BriefVersion::FIRST)
            .unwrap(),
        chain: vec!["L2".into()],
        stack: SelectedStack {
            engine: "mock".into(),
            model: Some("gemini-test".into()),
            model_family: "gemini".into(),
            thought_level: None,
        },
        profile: "general".into(),
        proxy: ProxyOverride::default(),
        batch: None,
        parent: None,
        auto_verify: false,
        verify_profile: None,
        verify_host: None,
        phase: Phase::Running,
        started: None,
        summary: None,
        result: None,
        gap_replies: 0,
        block_epoch: 0,
        gap_notified_turn: None,
        startup_retries: 0,
        handoff: None,
        created_worktree: None,
        verify_worktree: None,
        worktree_branch: None,
        delivery_meta: None,
        read_only_snapshot: None,
    };

    for kind in [
        EventKind::Dispatched,
        EventKind::VerifyStarted,
        EventKind::HandoffStarted,
        EventKind::Failed,
        EventKind::Aborted,
    ] {
        let ev = state.job_event(&job, kind, None).unwrap();
        assert_eq!(ev.model.as_deref(), Some("gemini-test"), "{kind:?}");
        assert_eq!(ev.model_family.as_deref(), Some("gemini"), "{kind:?}");
    }
    let pre_handshake_fail = state
        .job_event(&job, EventKind::Failed, Some(Observability::default()))
        .unwrap();
    assert_eq!(pre_handshake_fail.model.as_deref(), Some("gemini-test"));
    assert_eq!(pre_handshake_fail.model_family.as_deref(), Some("gemini"));

    let replied = state.job_event(&job, EventKind::Replied, None).unwrap();
    assert_eq!(replied.model, None);
    assert_eq!(replied.model_family, None);

    // Unknown/blank family keeps event.model_family as None.
    job.stack.model_family = crate::routing::UNKNOWN_FAMILY.into();
    let unknown_ev = state.job_event(&job, EventKind::Dispatched, None).unwrap();
    assert_eq!(unknown_ev.model.as_deref(), Some("gemini-test"));
    assert_eq!(unknown_ev.model_family, None);

    // Observed model overrides static fallback.
    let observed_ev = state
        .job_event(
            &job,
            EventKind::Failed,
            Some(Observability {
                model: Some("observed-model".into()),
                ..Observability::default()
            }),
        )
        .unwrap();
    assert_eq!(observed_ev.model.as_deref(), Some("observed-model"));
    assert_eq!(observed_ev.model_family.as_deref(), Some("gemini"));

    // Legacy null-family record in ledger is attributed to engine default_family via both
    // host.stats_report and status(stats=true).
    let mut legacy = Event::new(
        "test-host".into(),
        "TASK-LEG".into(),
        Role::L3,
        EventKind::Failed,
    )
    .unwrap();
    legacy.job_id = Some("job-legacy".into());
    legacy.engine = Some("mock".into());
    state.append("area", &legacy).unwrap();
    let status_val = state
        .status(
            &Identity {
                session_id: fixture.parent.clone(),
                role: Role::L2Interactive,
                workspace: "area".into(),
            },
            Status {
                workspace: None,
                job_id: None,
                batch_id: None,
                task_id: None,
                host: None,
                events_limit: Some(0),
                stats: true,
                group_by: None,
            },
        )
        .unwrap();
    drop(state);

    let report = fixture
        .host
        .stats_report(&crate::StatsFilter::default())
        .unwrap();
    let legacy_run = report
        .runs
        .iter()
        .find(|r| r.job_id.as_deref() == Some("job-legacy"))
        .unwrap();
    assert_eq!(legacy_run.model_family.as_deref(), Some("gemini"));
    assert_eq!(report.by_model_family[0].name, "gemini");

    let status_runs = status_val["stats"]["runs"].as_array().unwrap();
    let status_legacy = status_runs
        .iter()
        .find(|r| r["job_id"] == "job-legacy")
        .unwrap();
    assert_eq!(status_legacy["model_family"], "gemini");
}

#[test]
fn clean_exit_archives_transcript_hides_from_overview_and_dismiss_clears_abnormal() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    let mut settings = host.runtime_settings();
    settings.skip_auto_verify = true;
    host.update_runtime_settings(settings, None).unwrap();

    // 1. Background dispatched L3 job that never had UI save_session_transcript_bounded called:
    //    report delivered -> clean_exit -> hidden from overview, events emptied in memory,
    //    readable title + job_id/task_id/brief_version + redacted v1 transcript persisted,
    //    lazy subscribe_session_events reconstructs events without re-caching in State.exited.
    let (job_id, child_session) = fixture.dispatch("one");
    host.confirm_dispatch(&job_id, true).unwrap();
    wait(|| {
        host.session_protocol(&child_session)
            .is_some_and(|proto| proto.state == SessionState::Running)
    });
    let report_path = {
        let state = host.state.lock().unwrap();
        dispatch::result_path(Role::L3, &state.jobs[&job_id].paths).to_path_buf()
    };
    fs::create_dir_all(report_path.parent().unwrap()).unwrap();
    fs::write(&report_path, "# Task delivery\n").unwrap();
    let child_identity = Identity {
        session_id: child_session.clone(),
        role: Role::L3,
        workspace: "area/code".into(),
    };
    let outcome = State::call(
        &host.state,
        &child_identity,
        Tool::AnulusReportOutcome,
        json!({
            "job_id": job_id,
            "status": "delivered",
            "reason_code": "ok",
            "artifact_version": "art-1",
            "summary": "Delivered cleanly",
        }),
    );
    assert_eq!(outcome["ok"], true, "{outcome}");
    let _ = host.cancel_turn(&child_session);
    wait(|| {
        host.session_protocol(&child_session)
            .is_some_and(|proto| proto.state == SessionState::Exited)
    });

    // Clean exit removes L3 session from overview.sessions, keeps session_protocol Exited, and clears events buffer.
    let overview = host.overview_status().unwrap();
    assert!(
        !overview
            .sessions
            .iter()
            .any(|row| row.session_id == child_session)
    );
    assert_eq!(
        host.session_protocol(&child_session).unwrap().state,
        SessionState::Exited
    );
    {
        let state = host.state.lock().unwrap();
        let entry = &state.exited[&child_session];
        assert!(entry.clean_exit);
        assert!(entry.events.is_empty());
    }

    // History metadata carries readable title, job_id, task_id, brief_version, Exited status, and transcript.
    let history_entry = host
        .list_session_history(Some("area/code"))
        .unwrap()
        .into_iter()
        .find(|entry| entry.session_id == child_session)
        .expect("dispatched job must appear in history");
    assert!(history_entry.has_transcript);
    assert_eq!(history_entry.status, HistorySessionStatus::Exited);
    assert_eq!(history_entry.job_id.as_deref(), Some(job_id.as_str()));
    assert_eq!(history_entry.task_id.as_deref(), Some("TASK"));
    assert_eq!(history_entry.brief_version.as_deref(), Some("v1"));
    assert!(!history_entry.title.starts_with("sess_"));
    assert!(history_entry.title.contains("TASK"));

    let transcript_raw = host
        .load_session_transcript(&child_session)
        .unwrap()
        .expect("fallback transcript must be written on exit");
    let transcript_val: serde_json::Value = serde_json::from_str(&transcript_raw).unwrap();
    assert_eq!(transcript_val["version"], 1);
    let entries = transcript_val["entries"].as_array().unwrap();
    assert!(!entries.is_empty());
    assert!(entries.iter().any(|entry| entry["kind"] == "governance"));
    assert!(!transcript_raw.contains("ANULUS_SESSION_TOKEN"));

    // Lazy subscribe reconstructs events from disk without populating State.exited.events.
    let (reconstructed, rx) = host.subscribe_session_events(&child_session).unwrap();
    assert!(!reconstructed.is_empty());
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    assert!(
        host.state.lock().unwrap().exited[&child_session]
            .events
            .is_empty()
    );

    // 2. UI-saved up-to-date transcript is NOT overwritten on clean exit.
    let ui_session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| {
        host.session_protocol(&ui_session)
            .is_some_and(|proto| proto.state == SessionState::Ready)
    });
    host.submit_turn(&ui_session, "interactive-usage".into())
        .unwrap();
    wait(|| {
        host.session_protocol(&ui_session)
            .is_some_and(|proto| proto.state == SessionState::Ready && proto.active_turn.is_none())
    });
    let ui_transcript = json!({
        "version": 1,
        "entries": [
            {"kind": "user", "text": "ui-saved-turn"},
            {"kind": "assistant", "text": "ui-rich-block", "thoughts": ["t"], "tools": [], "approvals": [], "status": "completed"}
        ]
    })
    .to_string();
    host.save_session_transcript_bounded(&ui_session, &ui_transcript)
        .unwrap();
    host.kill_session(&ui_session).unwrap();
    wait(|| {
        host.session_protocol(&ui_session)
            .is_some_and(|proto| proto.state == SessionState::Exited)
    });
    assert_eq!(
        host.load_session_transcript(&ui_session)
            .unwrap()
            .as_deref(),
        Some(ui_transcript.as_str())
    );

    // 3. Running session rejects dismiss_exited_session; abnormal exit stays visible until dismissed.
    assert!(matches!(
        host.dismiss_exited_session(&fixture.parent),
        Err(HostError::Invalid(_))
    ));
    {
        let mut state = host.state.lock().unwrap();
        state
            .config
            .engines
            .get_mut("mock")
            .unwrap()
            .protocol_args
            .push("--fail-open".into());
    }
    let failed = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| {
        host.session_protocol(&failed)
            .is_some_and(|proto| proto.state == SessionState::Exited)
    });
    assert!(
        host.overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|row| row.session_id == failed)
    );
    host.dismiss_exited_session(&failed).unwrap();
    assert!(
        !host
            .overview_status()
            .unwrap()
            .sessions
            .iter()
            .any(|row| row.session_id == failed)
    );
    assert!(
        host.state
            .lock()
            .unwrap()
            .history
            .as_ref()
            .unwrap()
            .get(&failed)
            .is_ok()
    );
    assert!(matches!(
        host.dismiss_exited_session(&failed),
        Err(HostError::Invalid(_))
    ));
}

#[test]
fn ledger_cache_overview_if_changed_and_bounded_memory_work() {
    let fixture = Fixture::new();
    let host = &fixture.host;

    // Seed ledger with InteractiveTurn + task events and verify zero re-reads on unchanged polls.
    let ledger_path = fixture.root.path().join("area/runs/sample.jsonl");
    let mut turn_ev = Event::new(
        "sample".into(),
        "sess-chat".into(),
        Role::L2Interactive,
        EventKind::InteractiveTurn,
    )
    .unwrap();
    turn_ev.usage = Some(crate::Usage {
        input_tokens: Some(10),
        ..Default::default()
    });
    crate::ledger::append_event(&ledger_path, &turn_ev).unwrap();
    host.record_human_event(
        "area",
        "CACHE-TASK",
        EventKind::HumanSignedOff,
        None,
        None,
        "done",
    )
    .unwrap();

    let first = host.overview_if_changed(None).unwrap();
    assert!(first.overview.is_some());
    let reads_after_first = host
        .state
        .lock()
        .unwrap()
        .ledger_cache
        .lock()
        .unwrap()
        .reads;

    let second = host.overview_if_changed(Some(first.revision)).unwrap();
    assert_eq!(second.revision, first.revision);
    assert!(second.overview.is_none());
    let reads_after_second = host
        .state
        .lock()
        .unwrap()
        .ledger_cache
        .lock()
        .unwrap()
        .reads;
    assert_eq!(reads_after_second, reads_after_first);

    // Changing ledger bumps revision and returns Some(overview).
    host.record_human_event(
        "area",
        "CACHE-TASK-2",
        EventKind::ManualOverride,
        None,
        None,
        "updated",
    )
    .unwrap();
    let third = host.overview_if_changed(Some(first.revision)).unwrap();
    assert!(third.revision > first.revision);
    assert!(third.overview.is_some());

    // Bounded memory: jobs, batches, and ephemeral session tokens respect their caps while protecting live/exited sessions.
    let mut state = host.state.lock().unwrap();
    let live_session = fixture.parent.clone();
    let live_token = "live-session-secret-token-999999";
    let retained_exited_id = "sess-retained-exited";
    let retained_token = "retained-exited-secret-token-888888";
    let mut retained_overview = state.structured_overview(
        &live_session,
        &state.sessions[&live_session],
        &state.protocols[&live_session],
    );
    retained_overview.session_id = retained_exited_id.into();
    state.record_exited(
        retained_exited_id.into(),
        ExitedSessionEntry {
            overview: retained_overview,
            events: Vec::new(),
            clean_exit: false,
        },
    );
    let mut protected = state.protected_token_sessions();
    protected.insert(live_session.clone());
    protected.insert(retained_exited_id.into());
    state
        .output_filter
        .remember_session_token(&live_session, live_token, &protected);
    state
        .output_filter
        .remember_session_token(retained_exited_id, retained_token, &protected);

    for idx in 0..(MAX_EPHEMERAL_SESSION_TOKENS + 25) {
        let sid = format!("dead-sess-{idx:04}");
        let tok = format!("dead-token-{idx:04}-abcdef");
        state
            .output_filter
            .remember_session_token(&sid, &tok, &protected);
    }
    assert_eq!(
        state.output_filter.session_token_count(),
        MAX_EPHEMERAL_SESSION_TOKENS + 2
    );
    assert_eq!(state.output_filter.text(live_token.into()), "[redacted]");
    assert_eq!(
        state.output_filter.text(retained_token.into()),
        "[redacted]"
    );

    // Completed jobs and settled batches are pruned FIFO.
    let template_job = Job {
        id: "template".into(),
        session_id: "sess-old".into(),
        caller_session: live_session.clone(),
        workspace: "area".into(),
        target: "area/code".into(),
        role: Role::L3,
        task: "TASK".into(),
        version: BriefVersion::FIRST,
        tier: crate::ledger::Tier::Standard,
        kind: DispatchKind::Initial,
        access: AccessMode::ReadOnly,
        cwd: fixture.root.path().join("code/one"),
        lock_path: fixture.root.path().join("code/one"),
        paths: state
            .config
            .resolve_task_paths("area", "TASK", BriefVersion::FIRST)
            .unwrap(),
        chain: vec!["area".into(), "area/code".into()],
        stack: SelectedStack {
            engine: "mock".into(),
            model: None,
            model_family: "mock".into(),
            thought_level: None,
        },
        profile: "general".into(),
        proxy: ProxyOverride::FollowRules,
        batch: None,
        parent: None,
        auto_verify: false,
        verify_profile: None,
        verify_host: None,
        phase: Phase::Complete,
        started: None,
        summary: None,
        result: None,
        gap_replies: 0,
        block_epoch: 0,
        gap_notified_turn: None,
        startup_retries: 0,
        handoff: None,
        created_worktree: None,
        verify_worktree: None,
        worktree_branch: None,
        delivery_meta: None,
        read_only_snapshot: None,
    };
    for idx in 0..(MAX_COMPLETED_JOBS + 20) {
        let mut job = template_job.clone();
        job.id = format!("job-done-{idx:04}");
        job.session_id = format!("sess-done-{idx:04}");
        state.jobs.insert(job.id.clone(), job);
        state.record_completed_job(&format!("job-done-{idx:04}"));
    }
    for idx in 0..(MAX_COMPLETED_BATCHES + 10) {
        let key = (live_session.clone(), format!("batch-done-{idx:04}"));
        state.batches.insert(
            key.clone(),
            Batch {
                task: "TASK".into(),
                workspace: "area".into(),
                version: BriefVersion::FIRST,
                mode: NotifyMode::OnBatchComplete,
                members: Vec::new(),
                sealed: true,
                notified: true,
            },
        );
        state.record_completed_batch(key);
    }
    state.prune_completed_records();
    assert_eq!(state.jobs.len(), MAX_COMPLETED_JOBS);
    assert_eq!(state.batches.len(), MAX_COMPLETED_BATCHES);
    assert!(!state.jobs.contains_key("job-done-0000"));
    assert!(
        state
            .jobs
            .contains_key(&format!("job-done-{:04}", MAX_COMPLETED_JOBS + 19))
    );
    assert!(
        !state
            .batches
            .contains_key(&(live_session.clone(), "batch-done-0000".into()))
    );
    assert!(state.batches.contains_key(&(
        live_session,
        format!("batch-done-{:04}", MAX_COMPLETED_BATCHES + 9)
    )));
    // Completed jobs never retain read_only_snapshot.
    assert!(
        state
            .jobs
            .values()
            .all(|job| job.read_only_snapshot.is_none())
    );
    drop(state);
    // Completed batch with zero visible member sessions is hidden from overview.batches.
    let ov = host.overview_status().unwrap();
    assert!(ov.batches.is_empty());
}

#[test]
fn reentrant_wake_callback_queries_session_protocol_and_overview_without_deadlock() {
    let fixture = Fixture::new();
    let host = Arc::new(fixture.host);
    let session = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| {
        host.session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });

    let wake_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let wake_host = host.clone();
    let wake_session = session.clone();
    let wake_counter = wake_count.clone();
    let (_, rx) = host
        .subscribe_session_events_with_wake(
            &session,
            Some(Arc::new(move || {
                // Synchronously re-enter read-only host APIs from inside wake!
                // Both State lock and SessionView lock MUST already be released.
                let proto = wake_host.session_protocol(&wake_session);
                assert!(proto.is_some());
                let overview = wake_host.overview_status().unwrap();
                assert!(!overview.workspaces.is_empty());
                wake_counter.fetch_add(1, Ordering::AcqRel);
            })),
        )
        .unwrap();

    // 1. Trigger QueueUpdated (under State lock) + TurnSubmitted/TextDelta/TurnFinished (under view lock).
    host.submit_turn(&session, "hold".into()).unwrap();
    wait(|| {
        host.session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Running)
    });
    host.submit_turn(&session, "queued-to-cancel".into())
        .unwrap();
    let queued_id = host
        .session_protocol(&session)
        .unwrap()
        .queued_user_turns
        .first()
        .expect("queued turn present")
        .id;
    // 2. Trigger cancel_queued_turn QueueUpdated under State lock.
    assert_eq!(
        host.cancel_queued_turn(&session, queued_id)
            .unwrap()
            .as_deref(),
        Some("queued-to-cancel")
    );
    // 3. Trigger cancel + TurnFinished + kill_session (close under State lock + Exited under view lock).
    host.cancel_turn(&session).unwrap();
    wait(|| {
        host.session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    host.kill_session(&session).unwrap();
    wait(|| {
        host.session_protocol(&session)
            .is_some_and(|p| p.state == SessionState::Exited)
    });
    let _ = rx.try_iter().count();
    assert!(
        wake_count.load(Ordering::Acquire) >= 3,
        "expected multiple re-entrant wake callbacks, got {}",
        wake_count.load(Ordering::Acquire)
    );
}

#[test]
fn acp_multiturn_continuation_smoothly_finishes_l3_and_verify_and_bounds_empty_turns() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path();
    for dir in [
        "root",
        "area/prompts",
        "area/reports",
        "area/evidence",
        "skills",
        "repo",
    ] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::write(base.join("skills/level2-core.md"), "# L2\n").unwrap();
    fs::create_dir_all(base.join("skills/level2-core")).unwrap();
    fs::create_dir_all(base.join("skills/level3-core")).unwrap();
    fs::create_dir_all(base.join("skills/verify-core")).unwrap();
    fs::write(base.join("skills/level2-core/SKILL.md"), "# L2\n").unwrap();
    fs::write(base.join("skills/level3-core/SKILL.md"), "# L3\n").unwrap();
    fs::write(base.join("skills/verify-core/SKILL.md"), "# VERIFY\n").unwrap();

    // Initialize a clean git repository for write/read-only dispatch.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(base.join("repo"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    fs::write(base.join("repo/README.md"), "base\n").unwrap();
    git(&["add", "README.md"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "init",
    ]);

    // Mock ACP engine that directly speaks to the Anulus Unix bus to simulate:
    // - CONT-L3: Turn 1 ends cleanly without outcome -> Turn 2 ([ANULUS CONTINUE]) calls anulus_report_outcome(delivered)
    // - SPONT-L3: Turn 1 ends cleanly without outcome -> background thread spontaneously streams session/update and calls anulus_report_outcome(delivered)
    // - CONT-VER: VERIFY Turn 1 ends cleanly without outcome -> Turn 2 ([ANULUS CONTINUE]) calls anulus_report_outcome(passed)
    // - SPIN-L3: Every turn ends cleanly without outcome -> bounded cap converges to gap_blocked
    // - SPIN-VER: Every VERIFY turn ends cleanly without outcome -> bounded cap converges to failed
    let mock_script = base.join("mock_acp_bg.py");
    fs::write(
        &mock_script,
        r##"import json, os, socket, sys, threading, time
from pathlib import Path

session = "engine-bg-mock"
env = {}

def send_bus(tool, arguments):
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    addr = env["ANULUS_BUS_ADDR"]
    if addr.startswith("unix://"):
        addr = addr[len("unix://"):]
    sock.connect(addr)
    req = {
        "session_id": env["ANULUS_SESSION_ID"],
        "role": env["ANULUS_ROLE"],
        "workspace": env["ANULUS_WORKSPACE"],
        "token": env["ANULUS_SESSION_TOKEN"],
        "tool": tool,
        "arguments": arguments,
    }
    sock.sendall((json.dumps(req) + "\n").encode("utf-8"))
    data = b""
    while not data.endswith(b"\n"):
        chunk = sock.recv(4096)
        if not chunk:
            break
        data += chunk
    sock.close()
    return json.loads(data.decode("utf-8"))

def emit(obj):
    obj["jsonrpc"] = "2.0"
    print(json.dumps(obj), flush=True)

def say(text):
    emit({
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}},
        },
    })

def finish(frame):
    emit({
        "id": frame["id"],
        "result": {
            "stopReason": "end_turn",
            "modelId": "mock-acp-bg",
            "usage": {"inputTokens": 4, "outputTokens": 2},
        },
    })

def report_now(status, path_key):
    report_path = Path(env[path_key])
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text("# Report\nAll checks passed.\n", encoding="utf-8")
    res = send_bus("anulus_report_outcome", {
        "job_id": env["ANULUS_JOB_ID"],
        "status": status,
        "reason_code": "ok",
        "report_path": str(report_path),
        "artifact_version": "bg-v1",
        "summary": "background task collected",
    })
    assert res.get("ok"), res

def spontaneous_wakeup():
    time.sleep(0.12)
    emit({
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {
                "sessionUpdate": "tool_call_update",
                "toolCallId": "bg-build-1",
                "title": "cargo test",
                "status": "completed",
                "content": [{"type": "content", "content": {"type": "text", "text": "ok"}}],
            },
        },
    })
    time.sleep(0.08)
    say("spontaneous wakeup complete")
    report_now("delivered", "ANULUS_REPORT_PATH")

for raw in sys.stdin:
    frame = json.loads(raw)
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        emit({
            "id": frame["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
            },
        })
    elif method in ("session/new", "session/load"):
        env = {item["name"]: item["value"] for item in params["mcpServers"][0]["env"]}
        emit({
            "id": frame["id"],
            "result": {"sessionId": session, "models": {"currentModelId": "mock-acp-bg"}},
        })
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        brief = Path(env.get("ANULUS_BRIEF_PATH", "")).name
        role = env.get("ANULUS_ROLE", "")
        if text.startswith("[ANULUS START]"):
            if role == "VERIFY" and brief.startswith("CONT-L3"):
                say("background verification running")
                finish(frame)
            elif role == "VERIFY" and brief.startswith("SPONT-L3"):
                say("still stuck on VERIFY")
                finish(frame)
            elif brief.startswith("CONT-L3"):
                say("background cargo test running")
                finish(frame)
            elif brief.startswith("SPONT-L3"):
                say("background cargo test started")
                finish(frame)
                threading.Thread(target=spontaneous_wakeup, daemon=True).start()
            elif brief.startswith("SPIN-L3"):
                say("still stuck on L3")
                finish(frame)
            else:
                say("L2 ready")
                finish(frame)
        elif text.startswith("[ANULUS CONTINUE]"):
            if role == "VERIFY" and brief.startswith("CONT-L3"):
                say("collected background VERIFY task")
                report_now("passed", "ANULUS_VERIFY_REPORT_PATH")
                finish(frame)
            elif role == "L3" and brief.startswith("CONT-L3"):
                say("collected background L3 task")
                report_now("delivered", "ANULUS_REPORT_PATH")
                finish(frame)
            else:
                say("still no outcome")
                finish(frame)
        else:
            say("ok")
            finish(frame)
    elif method == "session/close":
        emit({"id": frame["id"], "result": {}})
        break
"##,
    )
    .unwrap();

    for task in ["CONT-L3", "SPONT-L3", "SPIN-L3"] {
        fs::write(
            base.join(format!("area/prompts/{task}-v1.md")),
            format!("# {task}\nTest ACP multi-turn background continuation.\n"),
        )
        .unwrap();
    }

    let cfg_source = format!(
        r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "area"
path = "area"

[[level3]]
id = "repo"
path = "repo"
level2 = "area"

[engines.acp_bg]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {0:?}]
enforce_landlock = false
default_family = "mock"

[engines.acp_bg_verify]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {0:?}]
enforce_landlock = false
default_family = "mock_verify"

[profiles]
general = [{{ engine = "acp_bg" }}]
verify_standard = [{{ engine = "acp_bg_verify" }}]
"#,
        mock_script
    );
    let config = Config::parse(&cfg_source, base, base).unwrap();
    let options = HostOptions::new(
        "host-bg",
        PathBuf::from("/usr/bin/false"),
        base.join("skills"),
    );
    let host = AnulusHost::new(config, options).unwrap();
    let l2 = host
        .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
        .unwrap();
    wait(|| {
        host.session_protocol(&l2)
            .is_some_and(|p| p.state == SessionState::Ready)
    });
    let l2_id = Identity {
        session_id: l2.clone(),
        role: Role::L2Interactive,
        workspace: "area".into(),
    };

    let dispatch_one = |role: &str, task: &str, access: &str| -> String {
        let mut args = json!({
            "role": role,
            "task_id": task,
            "brief_version": "v1",
            "tier": "standard",
            "execution_cwd": base.join("repo"),
            "access_mode": access,
            "profile": if role == "VERIFY" { "verify_standard" } else { "general" },
            "auto_verify": false,
        });
        if role == "VERIFY" {
            args["kind"] = json!("verify");
        }
        let res = State::call(&host.state, &l2_id, Tool::AnulusDispatch, args);
        assert_eq!(res["ok"], true, "{task}: {res}");
        res["job_id"].as_str().unwrap().to_owned()
    };

    // 1. L3 continuation: Turn 1 TurnFinished -> continuation prompt -> Delivered (never GapBlocked!).
    let cont_l3 = dispatch_one("L3", "CONT-L3", "read_only");
    wait(|| host.state.lock().unwrap().jobs[&cont_l3].phase == Phase::Complete);
    let res = host.state.lock().unwrap().jobs[&cont_l3]
        .result
        .clone()
        .unwrap();
    assert_eq!(
        res.status,
        OutcomeStatus::Delivered,
        "CONT-L3: {}",
        res.summary
    );
    assert_eq!(res.reason, ReasonCode::Ok, "CONT-L3: {}", res.summary);
    assert!(!res.missing_outcome);

    // 2. L3 spontaneous background wakeup: Turn 1 TurnFinished -> spontaneous updates -> Delivered!
    let spont_l3 = dispatch_one("L3", "SPONT-L3", "read_only");
    wait(|| host.state.lock().unwrap().jobs[&spont_l3].phase == Phase::Complete);
    let res = host.state.lock().unwrap().jobs[&spont_l3]
        .result
        .clone()
        .unwrap();
    assert_eq!(
        res.status,
        OutcomeStatus::Delivered,
        "SPONT-L3: {}",
        res.summary
    );
    assert_eq!(res.reason, ReasonCode::Ok, "SPONT-L3: {}", res.summary);

    // 3. VERIFY continuation on CONT-L3: Turn 1 TurnFinished -> continuation prompt -> Passed!
    let cont_ver = dispatch_one("VERIFY", "CONT-L3", "read_only");
    wait(|| host.state.lock().unwrap().jobs[&cont_ver].phase == Phase::Complete);
    let res = host.state.lock().unwrap().jobs[&cont_ver]
        .result
        .clone()
        .unwrap();
    assert_eq!(
        res.status,
        OutcomeStatus::Passed,
        "CONT-VER: {}",
        res.summary
    );
    assert_eq!(res.reason, ReasonCode::Ok, "CONT-VER: {}", res.summary);

    // 4. L3 continuous empty turns without outcome: deterministically converges to GapBlocked at finite cap!
    let spin_l3 = dispatch_one("L3", "SPIN-L3", "read_only");
    wait(|| host.state.lock().unwrap().jobs[&spin_l3].phase == Phase::GapBlocked);
    let res = host.state.lock().unwrap().jobs[&spin_l3]
        .result
        .clone()
        .unwrap();
    assert_eq!(
        res.status,
        OutcomeStatus::GapBlocked,
        "SPIN-L3: {}",
        res.summary
    );
    assert_eq!(res.reason, ReasonCode::SpecGap, "SPIN-L3: {}", res.summary);
    assert!(res.missing_outcome);
    assert!(res.summary.contains("still stuck on L3"), "{}", res.summary);
    assert_eq!(res.details["continuation_attempts"], json!(3));

    // 5. VERIFY continuous empty turns without outcome on SPONT-L3: deterministically converges to Failed at finite cap!
    let spin_ver = dispatch_one("VERIFY", "SPONT-L3", "read_only");
    wait(|| host.state.lock().unwrap().jobs[&spin_ver].phase == Phase::Complete);
    let res = host.state.lock().unwrap().jobs[&spin_ver]
        .result
        .clone()
        .unwrap();
    assert_eq!(
        res.status,
        OutcomeStatus::Failed,
        "SPIN-VER: {}",
        res.summary
    );
    assert_eq!(
        res.reason,
        ReasonCode::EnvIssue,
        "SPIN-VER: {}",
        res.summary
    );
    assert!(res.missing_outcome);
    assert!(
        res.summary.contains("still stuck on VERIFY"),
        "{}",
        res.summary
    );
    assert_eq!(res.details["continuation_attempts"], json!(3));
}
