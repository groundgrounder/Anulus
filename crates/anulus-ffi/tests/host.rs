use anulus_ffi::*;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

const ENGINE_VALUE: &str = "offline-engine-secret";
const PROXY_URL: &str = "http://offline-user:offline-proxy-secret@127.0.0.1:9";
const FALLBACK_PROXY: &str = "http://fallback-user:fallback-password@127.0.0.1:9";
const WORKSPACE: &str = "area1-info-true";

struct Fixture {
    _owned: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_proxy_rule(false, true)
    }

    fn with_proxy_rule(strict_direct: bool, enabled: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        for name in ["root", WORKSPACE, "skills", "credentials"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let mock = root.join("mock_protocol_engine.py");
        fs::write(
            &mock,
            include_str!("../../anulus-cli/tests/fixtures/mock_protocol_engine.py")
                .replace("EXAMPLE_ENGINE_VALUE", "EXAMPLE_API_KEY"),
        )
        .unwrap();
        let credentials = root.join("credentials");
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
protocol_args = ["-u", {mock:?}, "acp", "desktop", "--ffi", "--cred-dir", {credentials:?}]
protocol_read_only_args = ["--readonly"]
read_only_args = ["--legacy-read-only"]
protocol_model_arg = "--model"
model_arg = "--legacy-model"
default_family = "offline"
protocol_permission_mode = "interactive"
protocol_env_unset = ["EXAMPLE_UNSET"]
enforce_landlock = false

[engines.example.protocol_env]
EXAMPLE_API_KEY = "{ENGINE_VALUE}"
EXAMPLE_MODEL_TOKEN = "sample-v2"
NO_COLOR = "1"
RUST_LOG = "info"
CI = "true"

[engines.review]
program = "python3"
protocol = "codex"
codex_sandbox = "workspace-write"
codex_approval_policy = "on-request"

[profiles]
general = [{{engine = "example"}}]

[proxy]
strict_direct = {strict_direct}
default_profile = "example"

[proxy.profiles.example.env]
HTTP_PROXY = "{PROXY_URL}"

[[proxy.rules]]
engines = ["example"]
profile = "example"
enabled = {enabled}
"#,
        );
        fs::write(root.join("config.toml"), config).unwrap();
        Self {
            _owned: directory,
            root,
        }
    }

    fn host(&self) -> Arc<AnulusHostHandle> {
        let path = |name| self.root.join(name).into_os_string().into_string().unwrap();
        AnulusHostHandle::open(
            path("config.toml"),
            path(""),
            "contract".into(),
            "/usr/bin/false".into(),
            path("skills"),
            Some(path("data")),
            None,
        )
        .unwrap()
    }

    fn request() -> SessionRequestInput {
        SessionRequestInput {
            role: RoleInfo::L2Interactive,
            workspace: WORKSPACE.into(),
            profile: "general".into(),
            stack_override: Vec::new(),
            model_override: None,
            proxy_override: ProxyOverrideInput::FollowRules,
            label: None,
            permission_mode: None,
        }
    }
}

fn eventually(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !predicate() {
        assert!(Instant::now() < deadline, "protocol state timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn ffi_overview_exposes_redacted_receipts_and_dismisses_them() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let receipt_path = fixture.root.join("data/undelivered_receipts.json");
    fs::create_dir_all(receipt_path.parent().unwrap()).unwrap();
    fs::write(
        &receipt_path,
        serde_json::json!([{
            "receipt_id": "receipt-ffi",
            "workspace": WORKSPACE,
            "caller_session_id": "session-ffi",
            "job_id": "job-ffi",
            "batch_id": null,
            "role": "L3",
            "task_id": "TASK-FFI",
            "brief_version": "v1",
            "status": "delivered",
            "reason_code": "spec_gap",
            "engine": ENGINE_VALUE,
            "model": "offline-model",
            "report_path": "/tmp/receipt-report.md",
            "artifact_version": "artifact-ffi",
            "execution_cwd": "/tmp/ffi-workspace",
            "summary": format!("summary {ENGINE_VALUE}"),
            "envelope": format!("envelope {ENGINE_VALUE}"),
            "created_at": "2026-12-20T00:00:00Z"
        }])
        .to_string(),
    )
    .unwrap();

    let overview = host.overview().unwrap();
    let receipt = overview
        .undelivered_receipts
        .iter()
        .find(|receipt| receipt.receipt_id == "receipt-ffi")
        .unwrap();
    assert_eq!(receipt.role, RoleInfo::L3);
    assert_eq!(receipt.reason_code, "spec_gap");
    assert_eq!(receipt.summary, "summary [redacted]");
    assert_eq!(receipt.envelope, "envelope [redacted]");
    assert!(!format!("{receipt:?}").contains(ENGINE_VALUE));

    host.dismiss_undelivered_receipt("receipt-ffi".into())
        .unwrap();
    assert!(host.overview().unwrap().undelivered_receipts.is_empty());
    assert!(
        host.dismiss_undelivered_receipt("receipt-ffi".into())
            .is_err()
    );
    assert!(
        host.dismiss_undelivered_receipt("receipt-unknown".into())
            .is_err()
    );
    host.close_host();
}

fn wait_state(host: &AnulusHostHandle, session: &str, state: SessionStateInfo) {
    eventually(|| {
        host.session_protocol(session.into())
            .unwrap()
            .is_some_and(|session| session.state == state)
    });
}

fn finish(stream: &SessionEventStream) -> Vec<HostSessionEventInfo> {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut events = Vec::new();
    loop {
        let batch = stream.poll_events(100);
        assert!(
            !batch.disconnected && Instant::now() < deadline,
            "turn did not finish"
        );
        let finished = batch
            .events
            .iter()
            .any(|event| matches!(event, HostSessionEventInfo::TurnFinished { .. }));
        events.extend(batch.events);
        if finished {
            return events;
        }
    }
}

#[test]
fn ffi_answers_acp_and_codex_questions_in_auto_approve_without_echoing_secrets() {
    let fixture = Fixture::new();
    let config = fixture.root.join("config.toml");
    let content = fs::read_to_string(&config).unwrap().replace(
        "protocol = \"codex\"",
        &format!(
            "protocol = \"codex\"\nprotocol_args = [\"-u\", {:?}, \"codex\", \"desktop\"]",
            fixture.root.join("mock_protocol_engine.py"),
        ),
    );
    fs::write(&config, content).unwrap();
    let host = fixture.host();
    for (engine, secret) in [
        ("example", "unit-passphrase"),
        ("review", "codex-passphrase"),
    ] {
        let mut request = Fixture::request();
        request.stack_override.push(StackCandidateInput {
            engine: engine.into(),
            model: None,
            model_family: None,
            thought_level: None,
        });
        request.permission_mode = Some(PermissionModeInfo::AutoApprove);
        let session = host.open_session(request).unwrap();
        wait_state(&host, &session, SessionStateInfo::Ready);
        let stream = host.subscribe_session_events(session.clone()).unwrap();
        host.submit_turn(session.clone(), "DEMO_INPUT".into())
            .unwrap();
        let mut requested = None;
        eventually(|| {
            requested = stream
                .poll_events(100)
                .events
                .into_iter()
                .find_map(|event| match event {
                    HostSessionEventInfo::UserInputRequested { request } => Some(request),
                    _ => None,
                });
            requested.is_some()
        });
        let request = requested.unwrap();
        assert_eq!(
            host.pending_user_inputs(session.clone()).unwrap(),
            std::slice::from_ref(&request)
        );
        wait_state(&host, &session, SessionStateInfo::AwaitingApproval);
        assert!(host.has_running_work());
        assert!(request.fields[1].is_secret && request.fields[1].default_values.is_empty());
        let display = format!("{request:?}");
        assert!(!display.contains(ENGINE_VALUE));
        assert!(!display.contains("hidden-fixture-default"));
        assert!(matches!(
            host.respond_user_input(session.clone(), request.id, Some(vec![])),
            Err(AnulusFfiError::Invalid { .. })
        ));
        assert_eq!(host.pending_user_inputs(session.clone()).unwrap().len(), 1);
        let answers = vec![
            UserInputAnswerInput {
                field_id: request.fields[0].id.clone(),
                values: vec![request.fields[0].options[0].value.clone()],
                bool_value: None,
            },
            UserInputAnswerInput {
                field_id: request.fields[1].id.clone(),
                values: vec![secret.into()],
                bool_value: None,
            },
        ];
        host.respond_user_input(session.clone(), request.id, Some(answers))
            .unwrap();
        let events = finish(&stream);
        assert!(events.iter().any(|event| matches!(event,
            HostSessionEventInfo::UserInputResolved { id, disposition: UserInputDispositionInfo::Submitted } if *id == request.id)));
        assert!(events.iter().any(|event| matches!(
            event,
            HostSessionEventInfo::TurnFinished {
                status: TurnStatusInfo::Completed,
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(event,
            HostSessionEventInfo::TextDelta { text, .. } if text.contains("Echo: [redacted]"))));
        assert!(events.iter().any(|event| matches!(event,
            HostSessionEventInfo::ToolUpdated { update } if format!("{update:?}").contains("Secret echo: [redacted]"))));
        assert!(!format!("{events:?}").contains(secret));
        assert!(
            host.pending_user_inputs(session.clone())
                .unwrap()
                .is_empty()
        );
        wait_state(&host, &session, SessionStateInfo::Ready);
    }
    host.close_host();
}

#[test]
fn inherited_proxy_applies_only_in_inherit_mode_and_can_be_cleared() {
    let fixture = Fixture::with_proxy_rule(false, false);
    let host = fixture.host();
    let fallback = HashMap::from([
        ("HTTP_PROXY".into(), FALLBACK_PROXY.into()),
        ("NO_PROXY".into(), "fallback-only.invalid".into()),
    ]);
    host.set_inherited_proxy_env(fallback.clone()).unwrap();
    for invalid in [
        HashMap::from([("PATH".into(), "/tmp".into())]),
        HashMap::from([("ANULUS_SECRET".into(), "hidden".into())]),
        HashMap::from([("HTTPS_PROXY".into(), "bad\0value".into())]),
    ] {
        assert!(matches!(
            host.set_inherited_proxy_env(invalid),
            Err(AnulusFfiError::Invalid { .. })
        ));
    }
    let open = |fixture: &Fixture, host: &AnulusHostHandle, proxy_override| {
        let request = SessionRequestInput {
            proxy_override,
            ..Fixture::request()
        };
        let session = host.open_session(request).unwrap();
        wait_state(host, &session, SessionStateInfo::Ready);
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(
                fixture
                    .root
                    .join("credentials")
                    .join(format!("{session}.ready")),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let inherited = open(&fixture, &host, ProxyOverrideInput::FollowRules);
    assert!(inherited["proxy"].as_str() == Some(FALLBACK_PROXY));
    assert_eq!(inherited["fallback_bypass"].as_bool(), Some(true));

    for (override_mode, expected) in [
        (ProxyOverrideInput::ForceDisable, None),
        (
            ProxyOverrideInput::ForceEnable {
                profile: Some("example".into()),
            },
            Some(PROXY_URL),
        ),
    ] {
        let environment = open(&fixture, &host, override_mode);
        assert!(environment["proxy"].as_str() == expected);
        assert_eq!(environment["fallback_bypass"].as_bool(), Some(false));
    }

    host.set_inherited_proxy_env(HashMap::new()).unwrap();
    let cleared = open(&fixture, &host, ProxyOverrideInput::FollowRules);
    assert!(cleared["proxy"].as_str() == std::env::var("HTTP_PROXY").ok().as_deref());
    assert_eq!(cleared["fallback_bypass"].as_bool(), Some(false));
    host.close_host();

    let strict_fixture = Fixture::with_proxy_rule(true, false);
    let strict_host = strict_fixture.host();
    strict_host.set_inherited_proxy_env(fallback).unwrap();
    let direct = open(
        &strict_fixture,
        &strict_host,
        ProxyOverrideInput::FollowRules,
    );
    assert!(direct["proxy"].is_null());
    assert_eq!(direct["fallback_bypass"].as_bool(), Some(false));
    strict_host.close_host();
}

#[test]
fn ffi_redacts_subagent_and_plan_metadata() {
    let fixture = Fixture::with_proxy_rule(false, false);
    let host = fixture.host();
    host.set_inherited_proxy_env(HashMap::from([(
        "HTTP_PROXY".into(),
        FALLBACK_PROXY.into(),
    )]))
    .unwrap();
    let session = host
        .resume_session(Fixture::request(), "prior-session".into())
        .unwrap();
    let stream = host.subscribe_session_events(session.clone()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let expected = SubagentInfo {
        action: "run".into(),
        role: Some("reviewer".into()),
        agent_type: Some("Review".into()),
        agent_id: Some("agent-[redacted]".into()),
        prompt: Some("Review [redacted] via [redacted]".into()),
        agent_status: Some("completed".into()),
    };
    let replay = host.session_replayed_entries(session.clone()).unwrap();
    assert!(replay.iter().any(
        |entry| entry.title.as_deref() == Some("Subagent · reviewer")
            && entry.subagent.as_ref() == Some(&expected)
    ));
    host.submit_turn(session, "FFI_METADATA".into()).unwrap();
    let events = finish(&stream);
    assert!(events.iter().any(|event| matches!(event, HostSessionEventInfo::ToolUpdated { update }
        if update.title.as_deref() == Some("Subagent · reviewer") && update.subagent.as_ref() == Some(&expected))));
    assert!(events.iter().any(|event| matches!(event, HostSessionEventInfo::PlanUpdated { turn_id, explanation, entries }
        if *turn_id > 0 && explanation.as_deref() == Some("Review [redacted]")
            && entries == &[
                PlanEntryInfo { content: "Check route [redacted]".into(), status: PlanEntryStatusInfo::InProgress },
                PlanEntryInfo { content: "Read report".into(), status: PlanEntryStatusInfo::Completed },
            ])));
    host.close_host();
}

#[test]
fn lifecycle_controls_approvals_queue_and_history_survive_reopen() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let bus = host.bus_address().unwrap();
    let socket = Path::new(bus.strip_prefix("unix://").unwrap());
    assert!(socket.exists());
    assert!(!host.has_active_sessions());
    assert_eq!(host.choices().unwrap().engines, ["example", "review"]);
    let session = host.open_session(Fixture::request()).unwrap();
    let stream = host.subscribe_session_events(session.clone()).unwrap();
    let mut observed = stream.initial_events();
    assert!(stream.initial_events().is_empty());

    wait_state(&host, &session, SessionStateInfo::Ready);
    assert!(host.has_active_sessions());
    assert!(!host.has_running_work());
    host.submit_turn(session.clone(), "FFI_CHUNKS".into())
        .unwrap();
    observed.extend(finish(&stream));
    assert_eq!(
        observed
            .iter()
            .filter(|event| matches!(event, HostSessionEventInfo::Ready { .. }))
            .count(),
        1
    );
    assert!(observed.iter().any(|event| matches!(event, HostSessionEventInfo::TextDelta { text, .. } if text == "first fragment, second fragment")));

    host.set_session_model(session.clone(), "sample-pro".into())
        .unwrap();
    host.set_session_thought_level(session.clone(), "high".into())
        .unwrap();
    let controls = host.session_controls(session.clone()).unwrap().unwrap();
    assert_eq!(controls.current_model_id.as_deref(), Some("sample-pro"));
    assert_eq!(controls.current_thought_level_id.as_deref(), Some("high"));

    host.submit_turn(session.clone(), "DEMO_APPROVAL".into())
        .unwrap();
    let mut approval = None;
    eventually(|| {
        approval = stream
            .poll_events(100)
            .events
            .into_iter()
            .find_map(|event| match event {
                HostSessionEventInfo::ApprovalRequested { request } => Some(request.id),
                _ => None,
            });
        approval.is_some()
    });
    host.decide_approval(
        session.clone(),
        approval.unwrap(),
        ApprovalDecisionInput::Deny,
    )
    .unwrap();
    assert!(finish(&stream).iter().any(|event| matches!(
        event,
        HostSessionEventInfo::ApprovalResolved {
            disposition: ApprovalDispositionInfo::Denied,
            ..
        }
    )));

    wait_state(&host, &session, SessionStateInfo::Ready);
    host.set_session_permission_mode(session.clone(), PermissionModeInfo::AutoApprove)
        .unwrap();
    assert_eq!(
        host.session_protocol(session.clone())
            .unwrap()
            .unwrap()
            .permission_mode,
        PermissionModeInfo::AutoApprove
    );
    host.submit_turn(session.clone(), "DEMO_HOLD".into())
        .unwrap();
    wait_state(&host, &session, SessionStateInfo::Running);
    assert!(host.has_running_work());
    host.submit_turn(session.clone(), "queued to remove".into())
        .unwrap();
    let queued = host
        .session_protocol(session.clone())
        .unwrap()
        .unwrap()
        .queued_user_turns
        .remove(0);
    assert_eq!(
        host.cancel_queued_turn(session.clone(), queued.id).unwrap(),
        Some(queued.text)
    );
    host.cancel_turn(session.clone()).unwrap();
    finish(&stream);

    let stale_transcript = encode_transcript_json(vec![TranscriptEntryInfo::User {
        text: "stale transcript".into(),
    }]);
    host.save_session_transcript(session.clone(), stale_transcript.clone())
        .unwrap();
    let flushed = host
        .load_session_transcript(session.clone())
        .unwrap()
        .unwrap();
    assert!(flushed.contains("FFI_CHUNKS"));
    assert!(flushed.contains("DEMO_APPROVAL"));
    assert!(flushed.contains("DEMO_HOLD"));
    assert!(!flushed.contains("stale transcript"));

    let transcript = encode_transcript_json(vec![
        TranscriptEntryInfo::User {
            text: "FFI_CHUNKS".into(),
        },
        TranscriptEntryInfo::User {
            text: "DEMO_APPROVAL".into(),
        },
        TranscriptEntryInfo::User {
            text: "DEMO_HOLD".into(),
        },
        TranscriptEntryInfo::User {
            text: "stored transcript".into(),
        },
    ]);
    host.save_session_transcript(session.clone(), transcript.clone())
        .unwrap();
    host.update_session_title(session.clone(), "Saved title".into())
        .unwrap();
    host.close_host();
    host.close_host();
    assert!(stream.poll_events(0).disconnected);
    assert!(matches!(host.choices(), Err(AnulusFfiError::Closed)));
    assert!(!socket.exists() && !socket.parent().unwrap().exists());

    let host = fixture.host();
    let history = host.list_session_history(Some(WORKSPACE.into())).unwrap();
    assert!(history.iter().any(|entry| entry.session_id == session
        && entry.title == "Saved title"
        && entry.has_transcript));
    assert_eq!(
        host.load_session_transcript(session.clone()).unwrap(),
        Some(transcript)
    );
    assert_eq!(
        host.resume_history_session(session.clone(), Fixture::request())
            .unwrap(),
        session
    );
    wait_state(&host, &session, SessionStateInfo::Ready);
    assert!(
        host.session_replayed_entries(session.clone())
            .unwrap()
            .iter()
            .any(|entry| entry.text.as_deref() == Some("Prior answer"))
    );
    host.kill_session(session.clone()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Exited);
    host.close_host();
}

#[test]
fn interactive_turn_role_and_usage_survive_ffi_conversion() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let directory = fixture.root.join(WORKSPACE).join("runs");
    fs::create_dir_all(&directory).unwrap();
    let rows = ["L1", "L2_INTERACTIVE"]
        .into_iter()
        .enumerate()
        .map(|(index, role)| {
            serde_json::json!({
                "ts": format!("2026-01-01T00:00:0{index}Z"),
                "event_id": format!("interactive-{index}"), "host": "contract",
                "task_id": "sess-fixture", "session_id": "sess-fixture",
                "role": role, "event": "interactive_turn", "duration_sec": 4,
                "usage": {"input_tokens": 20, "cache_read_tokens": 0},
            })
        })
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    fs::write(directory.join("interactive.jsonl"), rows).unwrap();

    let report = host.stats_report(None, None).unwrap();
    assert_eq!(report.overall.total_runs, 0);
    assert_eq!(report.overall.tokens.input, "40");
    assert_eq!(report.overall.mean_duration_sec, Some(4.0));
    assert_eq!(report.overall.cache_hit_rate, Some(0.0));
    assert_eq!(report.runs.len(), 2);
    for (run, role) in report
        .runs
        .iter()
        .zip([RoleInfo::L1, RoleInfo::L2Interactive])
    {
        assert_eq!(run.role, role);
        assert_eq!(run.latest_event, EventKindInfo::InteractiveTurn);
        assert_eq!(run.usage.as_ref().unwrap().cache_read_tokens, Some(0));
    }
    assert!(
        host.record_human_event(
            WORKSPACE.into(),
            "TASK".into(),
            EventKindInfo::InteractiveTurn,
            None,
            None,
            "test".into(),
        )
        .is_err()
    );
}

#[test]
fn filtered_stats_validate_bounds_and_scrub_brief_versions() {
    let fixture = Fixture::new();
    let hidden_version = "v123456789";
    let config = fixture.root.join("config.toml");
    let configured = fs::read_to_string(&config)
        .unwrap()
        .replace("sample-v2", hidden_version);
    fs::write(config, configured).unwrap();
    let host = fixture.host();

    let directory = fixture.root.join(WORKSPACE).join("runs");
    fs::create_dir_all(&directory).unwrap();
    let mut lines = String::new();
    for (index, version) in ["v1", "v2", hidden_version, "v4"].into_iter().enumerate() {
        let run = serde_json::json!({
            "ts": format!("2026-01-01T00:00:0{index}Z"), "event_id": format!("run-{index}"),
            "host": "contract", "task_id": format!("TASK-{index}"), "role": "L3",
            "event": "delivered", "brief_version": version,
            "usage": {"input_tokens": 150, "cache_read_tokens": 850, "cost_estimated": false},
        });
        lines.push_str(&run.to_string());
        lines.push('\n');
    }
    fs::write(directory.join("imported-example.jsonl"), lines).unwrap();
    let identity = StatsFilterInput {
        workspace: Some(WORKSPACE.into()),
        host_filter: Some("contract".into()),
        ..StatsFilterInput::default()
    };
    let filter = StatsFilterInput {
        start_rfc3339: Some("2026-01-01T01:00:01+01:00".into()),
        end_rfc3339: Some("2026-01-01T00:00:03Z".into()),
        ..identity.clone()
    };
    let report = host.stats_report_filtered(filter.clone()).unwrap();
    assert_eq!(report.overall.total_runs, 2);
    assert_eq!(report.overall.cache_hit_rate, Some(0.85));
    assert_eq!(report.runs[0].task_id, "TASK-1");
    assert_eq!(report.runs[0].brief_version.as_deref(), Some("v2"));
    assert_eq!(report.runs[1].task_id, "TASK-2");
    assert_eq!(report.runs[1].brief_version, None);
    let json = host
        .export_stats_filtered(StatsFormat::Json, filter.clone())
        .unwrap();
    assert!(json.contains("TASK-1") && json.contains("TASK-2"));
    assert!(!json.contains("TASK-0") && !json.contains("TASK-3") && !json.contains(hidden_version));
    assert_eq!(
        host.stats_report_filtered(StatsFilterInput {
            start_rfc3339: Some(" \t".into()),
            end_rfc3339: Some("".into()),
            ..identity.clone()
        })
        .unwrap(),
        host.stats_report(identity.workspace.clone(), identity.host_filter.clone())
            .unwrap()
    );
    for format in [StatsFormat::Json, StatsFormat::Csv, StatsFormat::Markdown] {
        assert_eq!(
            host.export_stats_filtered(format, identity.clone())
                .unwrap(),
            host.export_stats(
                format,
                identity.workspace.clone(),
                identity.host_filter.clone()
            )
            .unwrap()
        );
    }
    let boundary = filter.end_rfc3339.as_deref().unwrap();
    for (start, end) in [
        (ENGINE_VALUE, boundary),
        (boundary, ENGINE_VALUE),
        (boundary, boundary),
        ("2026-01-01T00:00:04Z", boundary),
    ] {
        let invalid = StatsFilterInput {
            start_rfc3339: Some(start.into()),
            end_rfc3339: Some(end.into()),
            ..identity.clone()
        };
        for error in [
            host.stats_report_filtered(invalid.clone()).unwrap_err(),
            host.export_stats_filtered(StatsFormat::Json, invalid)
                .unwrap_err(),
        ] {
            assert!(matches!(&error, AnulusFfiError::Invalid { .. }));
            assert!(!error.to_string().contains(ENGINE_VALUE));
        }
    }
}

#[test]
fn settings_are_atomic_and_runtime_interfaces_scrub_secrets() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let session = host.open_session(Fixture::request()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let stream = host.subscribe_session_events(session.clone()).unwrap();
    let credentials: serde_json::Value = serde_json::from_slice(
        &fs::read(fixture.root.join(format!("credentials/{session}.cred"))).unwrap(),
    )
    .unwrap();
    let token = credentials["ANULUS_SESSION_TOKEN"].as_str().unwrap();
    let split = token.len() / 2;
    let secrets = [
        token,
        &token[..split],
        &token[split..],
        ENGINE_VALUE,
        PROXY_URL,
        "offline-proxy-secret",
        "offline-user",
    ];
    let clean = |content: &str| secrets.iter().all(|secret| !content.contains(secret));

    host.submit_turn(session.clone(), "FFI_SECRETS".into())
        .unwrap();
    let events = finish(&stream);
    let visible = format!("{events:?}");
    assert!(clean(&visible));
    let reply: String = events
        .iter()
        .filter_map(|event| match event {
            HostSessionEventInfo::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(reply.contains("token: [redacted]"));
    assert!(reply.contains("Step 1: info is true"));
    let thoughts: String = events
        .iter()
        .filter_map(|event| match event {
            HostSessionEventInfo::ThoughtDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thoughts, "environment: [redacted]");
    assert!(events.iter().any(|event| matches!(event,
        HostSessionEventInfo::ToolUpdated { update } if update.content == ["[redacted]"]
    )));
    host.submit_turn(session.clone(), "FFI_ERROR".into())
        .unwrap();
    let errors = finish(&stream);
    let detail = errors
        .iter()
        .find_map(|event| match event {
            HostSessionEventInfo::Error {
                detail: Some(detail),
                ..
            } => Some(detail),
            _ => None,
        })
        .unwrap();
    assert!(detail.contains("Quota exhausted: [redacted]"));
    assert!(clean(detail));
    assert!(!detail.contains(WORKSPACE));
    let state = host.overview().unwrap();
    let overview_session = state
        .sessions
        .iter()
        .find(|item| item.session_id == session)
        .unwrap();
    assert_eq!(overview_session.workspace, WORKSPACE);
    assert_eq!(
        Path::new(&overview_session.cwd),
        fixture.root.join(WORKSPACE)
    );
    assert!(
        state
            .workspaces
            .iter()
            .any(|workspace| workspace.id == WORKSPACE)
    );
    let controls = host.session_controls(session.clone()).unwrap().unwrap();
    assert_eq!(controls.current_model_id.as_deref(), Some("[redacted]"));
    assert!(
        controls
            .models
            .iter()
            .any(|model| model.id == "[redacted]" && model.name == "[redacted]")
    );
    let overview = format!(
        "{:?}{:?}{:?}{:?}",
        state,
        host.session_protocol(session.clone()).unwrap(),
        host.session_observability(session.clone()).unwrap(),
        host.session_replayed_entries(session.clone()).unwrap()
    );
    assert!(clean(&overview));
    let snapshot = host
        .subscribe_session_events(session.clone())
        .unwrap()
        .initial_events();
    assert!(clean(&format!("{snapshot:?}")));

    let secret_text = [
        token,
        ENGINE_VALUE,
        PROXY_URL,
        "offline-proxy-secret",
        "offline-user",
    ]
    .join(" ");
    wait_state(&host, &session, SessionStateInfo::Ready);
    host.submit_turn(session.clone(), "DEMO_HOLD".into())
        .unwrap();
    wait_state(&host, &session, SessionStateInfo::Running);
    host.submit_turn(session.clone(), secret_text.clone())
        .unwrap();
    let protocol = host.session_protocol(session.clone()).unwrap().unwrap();
    let queued = protocol.queued_user_turns.first().unwrap();
    assert!(clean(&queued.text) && queued.text.contains("[redacted]"));
    assert_eq!(
        host.cancel_queued_turn(session.clone(), queued.id).unwrap(),
        Some(queued.text.clone())
    );
    host.cancel_turn(session.clone()).unwrap();
    assert!(clean(&format!("{:?}", finish(&stream))));
    let transcript = encode_transcript_json(vec![TranscriptEntryInfo::User {
        text: secret_text.clone(),
    }]);
    host.save_session_transcript(session.clone(), transcript)
        .unwrap();
    let stored = host
        .load_session_transcript(session.clone())
        .unwrap()
        .unwrap();
    assert!(clean(&stored) && stored.contains("[redacted]"));
    host.update_session_title(session.clone(), secret_text.clone())
        .unwrap();
    let history = host.list_session_history(None).unwrap();
    assert!(clean(&format!("{history:?}")));
    assert!(
        history
            .iter()
            .any(|entry| entry.session_id == session && entry.workspace == WORKSPACE)
    );
    host.record_human_event(
        WORKSPACE.into(),
        "RECEIPT".into(),
        EventKindInfo::ManualOverride,
        None,
        None,
        secret_text.clone(),
    )
    .unwrap();
    let run = serde_json::json!({
        "ts": "2026-01-01T00:00:00Z", "event_id": "fixture-run",
        "host": "contract", "task_id": "RECEIPT", "role": "L3", "event": "delivered",
        "engine": "example", "model": "sample-v2", "summary": secret_text,
    });
    fs::write(
        fixture.root.join(WORKSPACE).join("runs/fixture.jsonl"),
        format!("{run}\n"),
    )
    .unwrap();
    let report = host
        .stats_report(Some(WORKSPACE.into()), Some("contract".into()))
        .unwrap();
    assert!(report.runs.iter().any(|run| run.task_id == "RECEIPT"));
    assert!(clean(&format!("{report:?}")));
    for format in [StatsFormat::Json, StatsFormat::Csv, StatsFormat::Markdown] {
        let exported = host.export_stats(format, None, None).unwrap();
        assert!(clean(&exported));
    }

    let settings = host.runtime_settings().unwrap();
    let engines = host.configured_engines().unwrap();
    assert!(settings.proxy_toml.contains(PROXY_URL));
    assert_eq!(engines[0].protocol_env["EXAMPLE_API_KEY"], ENGINE_VALUE);
    let update = RuntimeSettingsUpdateInput {
        confirm_before_dispatch: true,
        skip_auto_verify: true,
        strict_direct: true,
        proxy_toml: settings.proxy_toml,
        external_editor: Some(vec!["sample-editor".into()]),
    };
    host.save_settings_and_engines(update.clone(), engines.clone())
        .unwrap();
    assert!(host.configured_engines().unwrap() == engines);
    assert!(host.runtime_settings().unwrap().strict_direct);
    assert!(host.runtime_settings().unwrap().skip_auto_verify);
    let config = fixture.root.join("config.toml");
    let before = fs::read(&config).unwrap();
    assert!(
        host.save_settings_and_engines(update.clone(), Vec::new())
            .is_err()
    );
    let mut invalid = engines;
    invalid[0]
        .protocol_env
        .insert("RESERVED".into(), "incoming-secret\0".into());
    let error = host
        .save_settings_and_engines(update, invalid)
        .unwrap_err()
        .to_string();
    assert!(error.contains("protocol_env") && !error.contains("incoming-secret"));
    assert_eq!(fs::read(config).unwrap(), before);
    host.close_host();
}

#[test]
fn closing_an_idle_subscription_wakes_a_waiting_client() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let session = host.open_session(Fixture::request()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let stream = host.subscribe_session_events(session).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    thread::scope(|scope| {
        let started = barrier.clone();
        let stream = stream.clone();
        let receiver = scope.spawn(move || {
            started.wait();
            stream.poll_events(5_000)
        });
        barrier.wait();
        thread::sleep(Duration::from_millis(20));
        let close = Instant::now();
        host.close_host();
        assert!(receiver.join().unwrap().disconnected);
        assert!(close.elapsed() < Duration::from_secs(1));
    });
}

#[test]
fn slow_model_control_allows_parallel_host_calls_and_interruptible_close() {
    for close_host in [false, true] {
        let fixture = Fixture::new();
        let path = fixture.root.join("config.toml");
        let marker = fixture.root.join("model-control-received");
        let config = fs::read_to_string(&path).unwrap().replace(
            &format!("{:?}]", fixture.root.join("credentials")),
            &format!(
                "{:?}, \"--hold-control\", {marker:?}]",
                fixture.root.join("credentials")
            ),
        );
        fs::write(&path, config).unwrap();
        let host = fixture.host();
        let session = host.open_session(Fixture::request()).unwrap();
        wait_state(&host, &session, SessionStateInfo::Ready);
        let controls = host.session_controls(session.clone()).unwrap().unwrap();
        let other = controls
            .models
            .iter()
            .find(|model| Some(&model.id) != controls.current_model_id.as_ref())
            .unwrap()
            .id
            .clone();
        let model_host = host.clone();
        let model_session = session.clone();
        let control = thread::spawn(move || model_host.set_session_model(model_session, other));
        eventually(|| marker.exists());

        let start = Instant::now();
        assert!(
            host.overview()
                .unwrap()
                .sessions
                .iter()
                .any(|item| item.session_id == session)
        );
        assert!(!host.has_running_work());
        assert!(host.cancel_turn(session.clone()).is_err());
        if close_host {
            host.close_host();
            assert!(host.overview().is_err());
        } else {
            host.kill_session(session.clone()).unwrap();
            wait_state(&host, &session, SessionStateInfo::Exited);
        }
        assert!(control.join().unwrap().is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn reports_proxy_error_and_external_settings_conflict() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let settings = host.runtime_settings().unwrap();
    let engines = host.configured_engines().unwrap();
    let mut changes = RuntimeSettingsUpdateInput {
        confirm_before_dispatch: settings.confirm_before_dispatch,
        skip_auto_verify: settings.skip_auto_verify,
        strict_direct: settings.strict_direct,
        proxy_toml: "[profiles.bad]\npre_command = ''".into(),
        external_editor: settings.external_editor.clone(),
    };
    let error = host
        .save_settings_and_engines(changes.clone(), engines.clone())
        .unwrap_err();
    assert!(format!("{error:?}").contains("invalid proxy_toml"));
    changes.proxy_toml = settings.proxy_toml;
    changes.external_editor = Some(vec!["fixture-form-editor".into()]);
    let path = fixture.root.join("config.toml");
    let source = format!(
        "external_editor = ['fixture-disk-editor']\n{}",
        fs::read_to_string(&path).unwrap()
    );
    fs::write(&path, &source).unwrap();
    let error = host
        .save_settings_and_engines(changes, engines)
        .unwrap_err();
    assert!(
        format!("{error:?}")
            .contains("configuration file changed on disk; reload settings before saving")
    );
    assert_eq!(fs::read_to_string(path).unwrap(), source);
}

#[test]
fn ffi_redacts_engine_identifiers_and_requested_models() {
    let fixture = Fixture::new();
    let path = fixture.root.join("config.toml");
    let marker = format!("{:?}]", fixture.root.join("credentials"));
    let source = fs::read_to_string(&path).unwrap().replace(
        &marker,
        &format!(
            "{:?}, \"--fixture-session-id\", \"{ENGINE_VALUE}\"]",
            fixture.root.join("credentials")
        ),
    );
    fs::write(path, source).unwrap();
    let host = fixture.host();
    let mut request = Fixture::request();
    request.model_override = Some(ENGINE_VALUE.into());
    let id = host.open_session(request).unwrap();
    wait_state(&host, &id, SessionStateInfo::Ready);
    let protocol = host.session_protocol(id.clone()).unwrap().unwrap();
    assert_eq!(
        protocol.engine_session_id.as_deref(),
        Some("engine-[redacted]")
    );
    let overview = host.overview().unwrap();
    let session = overview
        .sessions
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert_eq!(session.requested_model.as_deref(), Some("[redacted]"));
    let history = host.list_session_history(None).unwrap();
    let entry = history.iter().find(|entry| entry.session_id == id).unwrap();
    assert_eq!(
        entry.external_session_id.as_deref(),
        Some("engine-[redacted]")
    );
}

#[test]
fn ffi_overview_propagates_and_scrubs_task_plan_metadata() {
    let fixture = Fixture::new();
    let ws = fixture.root.join(WORKSPACE);
    let sub_name = format!("alpha-{ENGINE_VALUE}");
    let sub = ws.join(&sub_name);
    fs::create_dir_all(&sub).unwrap();
    fs::write(
        sub.join("plan.yaml"),
        "tasks:\n  - id: T-01\n    stage: Subproject Task\n",
    )
    .unwrap();
    let plain = ws.join("beta");
    fs::create_dir_all(&plain).unwrap();
    fs::write(
        plain.join("plan.yaml"),
        "tasks:\n  - id: T-02\n    name: Plain Task\n",
    )
    .unwrap();

    let host = fixture.host();
    let overview = host.overview().unwrap();
    let plain_task = overview
        .tasks
        .iter()
        .find(|task| task.task_id == "T-02")
        .unwrap();
    assert_eq!(plain_task.project.as_deref(), Some("beta"));
    assert_eq!(plain_task.plan_path.as_deref(), Some("beta/plan.yaml"));
    assert_eq!(plain_task.plan_line, Some(2));
    assert_eq!(plain_task.title, "Plain Task");

    let secret_task = overview
        .tasks
        .iter()
        .find(|task| task.task_id == "T-01")
        .unwrap();
    assert_eq!(secret_task.project.as_deref(), Some("alpha-[redacted]"));
    assert_eq!(
        secret_task.plan_path.as_deref(),
        Some("alpha-[redacted]/plan.yaml")
    );
    assert_eq!(secret_task.plan_line, Some(2));
    assert!(!format!("{secret_task:?}").contains(ENGINE_VALUE));
    host.close_host();
}

#[test]
fn full_settings_merges_profiles_and_rejects_invalid_changes_atomically() {
    let fixture = Fixture::new();
    let path = fixture.root.join("config.toml");
    let source = fs::read_to_string(&path).unwrap().replace(
        "[profiles]",
        r#"[profiles]
old = [{engine = "review"}]"#,
    );
    fs::write(&path, format!("evidence_root = 'artifacts'\n{source}")).unwrap();
    let host = fixture.host();
    let original = host.runtime_settings().unwrap();
    let baseline_update = RuntimeSettingsUpdateInput {
        confirm_before_dispatch: original.confirm_before_dispatch,
        skip_auto_verify: original.skip_auto_verify,
        strict_direct: original.strict_direct,
        proxy_toml: original.proxy_toml,
        external_editor: original.external_editor,
    };
    let mut update = baseline_update.clone();
    update.confirm_before_dispatch = !update.confirm_before_dispatch;
    update.skip_auto_verify = !update.skip_auto_verify;
    let mut workspaces = host.configured_workspaces().unwrap();
    workspaces.level2.push(WorkspaceConfigEntryInfo {
        id: "added".into(),
        path: "added".into(),
    });
    let mut engines = host.configured_engines().unwrap();
    engines.retain(|engine| engine.id != "review");
    let mut added = engines[0].clone();
    added.id = "replacement".into();
    engines.push(added);
    let candidate = ProfileCandidateConfigInfo {
        engine: "replacement".into(),
        model: Some("sample-pro".into()),
        model_family: Some("sample".into()),
        thought_level: Some("high".into()),
    };
    let profiles = vec![
        ProfileConfigEntryInfo {
            id: "general".into(),
            candidates: vec![candidate.clone()],
            description: Some("  Primary development route  ".into()),
        },
        ProfileConfigEntryInfo {
            id: "deep".into(),
            candidates: vec![candidate],
            description: None,
        },
    ];
    let expected_general = ProfileConfigEntryInfo {
        description: Some("Primary development route".into()),
        ..profiles[0].clone()
    };
    let mut disk: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    let disk_profiles = disk["profiles"].as_table_mut().unwrap();
    disk_profiles.insert("external".into(), disk_profiles["general"].clone());
    let external_descriptions =
        toml::from_str::<toml::Value>("external = 'Externally added description'").unwrap();
    disk.insert("profile_descriptions".into(), external_descriptions);
    let external_rules = toml::Value::Array(vec![
        toml::from_str::<toml::Value>("prefix = 'sample-'\nfamily = 'sample'").unwrap(),
    ]);
    disk.insert("family_rules".into(), external_rules.clone());
    let paths =
        toml::from_str::<toml::Value>("brief = 'briefs/{task_id}-{brief_version}.md'").unwrap();
    disk.insert("paths".into(), paths.clone());
    fs::write(&path, toml::to_string(&disk).unwrap()).unwrap();

    let choices = host
        .save_full_settings(
            update.clone(),
            workspaces.clone(),
            engines.clone(),
            profiles.clone(),
        )
        .unwrap();
    assert_eq!(choices.engines, ["example", "replacement"]);
    assert_eq!(choices.profiles, ["deep", "external", "general"]);
    let saved_profiles = host.configured_profiles().unwrap();
    assert_eq!(saved_profiles[0], profiles[1]);
    assert_eq!(
        saved_profiles[1].description.as_deref(),
        Some("Externally added description")
    );
    assert_eq!(saved_profiles[2], expected_general);
    assert_eq!(host.configured_workspaces().unwrap(), workspaces);
    assert!(host.configured_engines().unwrap() == engines);
    let settings = host.runtime_settings().unwrap();
    assert_eq!(
        settings.confirm_before_dispatch,
        update.confirm_before_dispatch
    );
    assert_eq!(settings.skip_auto_verify, update.skip_auto_verify);
    let persisted: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    assert_eq!(persisted["family_rules"], external_rules);
    assert_eq!(persisted["paths"], paths);
    assert_eq!(persisted["evidence_root"].as_str(), Some("artifacts"));
    assert!(persisted["engines"].get("review").is_none());
    assert!(persisted["profiles"].get("old").is_none());
    let reopened = fixture.host();
    assert_eq!(reopened.configured_profiles().unwrap(), saved_profiles);
    reopened.close_host();

    let before = fs::read(&path).unwrap();
    for invalid in [
        ProfileConfigEntryInfo {
            id: "bad/id".into(),
            ..profiles[0].clone()
        },
        ProfileConfigEntryInfo {
            candidates: vec![],
            ..profiles[0].clone()
        },
        ProfileConfigEntryInfo {
            candidates: vec![ProfileCandidateConfigInfo {
                engine: "review".into(),
                ..profiles[0].candidates[0].clone()
            }],
            ..profiles[0].clone()
        },
        ProfileConfigEntryInfo {
            description: Some("line1\nline2".into()),
            ..profiles[0].clone()
        },
        ProfileConfigEntryInfo {
            description: Some("a".repeat(281)),
            ..profiles[0].clone()
        },
    ] {
        assert!(
            host.save_full_settings(
                baseline_update.clone(),
                workspaces.clone(),
                engines.clone(),
                vec![invalid]
            )
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(host.configured_profiles().unwrap(), saved_profiles);
        assert_eq!(host.runtime_settings().unwrap(), settings);
    }

    // The unchanged external profile still points to the engine used by this session.
    let mut session_request = Fixture::request();
    session_request.profile = "external".into();
    let session = host.open_session(session_request).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let mut moved = workspaces.clone();
    moved
        .level2
        .iter_mut()
        .find(|entry| entry.id == WORKSPACE)
        .unwrap()
        .path = "moved".into();
    let error = host
        .save_full_settings(
            update.clone(),
            moved,
            engines.clone(),
            saved_profiles.clone(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("active session"));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(host.configured_workspaces().unwrap(), workspaces);

    let mut conflict: toml::Table = persisted;
    conflict["profiles"]["general"][0]["thought_level"] = "low".into();
    let external = toml::to_string(&conflict).unwrap();
    fs::write(&path, &external).unwrap();
    let mut form = saved_profiles.clone();
    form[2].candidates[0].thought_level = Some("medium".into());
    let error = host
        .save_full_settings(update.clone(), workspaces.clone(), engines.clone(), form)
        .unwrap_err();
    assert!(error.to_string().contains("changed on disk"));
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    assert_eq!(host.configured_profiles().unwrap(), saved_profiles);

    // Clearing all descriptions removes `[profile_descriptions]` from config.toml.
    let reopened = fixture.host();
    let mut cleared = reopened.configured_profiles().unwrap();
    for entry in &mut cleared {
        entry.description = Some("   ".into());
    }
    reopened
        .save_full_settings(update, workspaces, engines, cleared)
        .unwrap();
    assert!(
        reopened
            .configured_profiles()
            .unwrap()
            .iter()
            .all(|entry| entry.description.is_none())
    );
    let final_doc: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    assert!(!final_doc.contains_key("profile_descriptions"));
    reopened.close_host();
}

#[test]
fn engine_catalog_round_trips_probes_scrubs_and_persists_across_reopen() {
    let fixture = Fixture::new();
    let probe_peer = fixture.root.join("mock_probe.py");
    fs::write(
        &probe_peer,
        r#"
import json, sys
for line in sys.stdin:
    if not line.strip():
        continue
    req = json.loads(line)
    method = req.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}}}}), flush=True)
    elif method == "session/new":
        assert req["params"]["mcpServers"] == []
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {
            "sessionId": "probe-1",
            "models": {"currentModelId": "sample-v2"},
            "configOptions": [
                {"id": "model", "category": "model", "currentValue": "sample-v2", "options": [
                    {"value": "sample-v2", "name": "sample-v2"},
                    {"value": "sample-pro", "name": "sample-pro"}
                ]},
                {"id": "thought_level", "category": "thought_level", "currentValue": "medium", "options": [
                    {"value": "medium", "name": "medium"},
                    {"value": "high", "name": "high"}
                ]}
            ]
        }}), flush=True)
    elif method == "session/close":
        print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {}}), flush=True)
"#,
    )
    .unwrap();
    let config_path = fixture.root.join("config.toml");
    let config = fs::read_to_string(&config_path).unwrap()
        + &format!(
            r#"
[engines.probe]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {probe_peer:?}]
enforce_landlock = false

[engines.probe.protocol_env]
EXAMPLE_API_KEY = "{ENGINE_VALUE}"
EXAMPLE_MODEL_TOKEN = "sample-v2"
"#
        );
    fs::write(&config_path, config).unwrap();
    let host = fixture.host();
    assert!(host.cached_engine_catalog().unwrap().is_empty());

    assert!(matches!(
        host.probe_engine_catalog("missing".into()),
        Err(AnulusFfiError::Invalid { .. })
    ));

    let probed = host.probe_engine_catalog("probe".into()).unwrap();
    assert_eq!(probed.engine, "probe");
    assert!(probed.updated_at_ms > 0);
    assert!(
        probed
            .models
            .iter()
            .any(|model| model.id == "[redacted]" && model.name == "[redacted]")
    );
    assert!(
        probed
            .models
            .iter()
            .any(|model| model.id == "sample-pro" && model.name == "sample-pro")
    );
    assert!(!probed.thought_levels.is_empty());
    let debug = format!("{probed:?}");
    for secret in [ENGINE_VALUE, PROXY_URL, "offline-proxy-secret", "sample-v2"] {
        assert!(!debug.contains(secret), "catalog leaked {secret}");
    }
    assert!(host.list_session_history(None).unwrap().is_empty());
    assert_eq!(host.cached_engine_catalog().unwrap(), vec![probed.clone()]);
    host.close_host();

    let reopened = fixture.host();
    assert_eq!(reopened.cached_engine_catalog().unwrap(), vec![probed]);
    reopened.close_host();
}

#[test]
fn ffi_agent_presets_and_expanded_discovery_share_the_same_commands() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let presets = protocol_agent_presets();
    assert_eq!(presets.len(), 13);
    assert_eq!(presets[2].protocol, ProtocolKindInfo::Codex);
    assert_eq!(presets[3].command, "claude-agent-acp");
    assert_eq!(presets[12].command, "kiro-cli");
    let bin = fixture.root.join(".bun/bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = fixture.root.join("must-not-run");
    for preset in &presets {
        let file = bin.join(&preset.command);
        fs::write(&file, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = effective_agent_path(None, None, fixture.root.to_str().unwrap().into());
    assert!(std::env::split_paths(&path).any(|entry| entry == bin));

    let found = discover_protocol_agents_ffi(Some(bin.to_str().unwrap().into()));
    assert_eq!(found.len(), 13);
    for (agent, preset) in found.iter().zip(presets) {
        assert_eq!(agent.id, preset.id);
        assert_eq!(agent.display_name, preset.display_name);
        assert_eq!(agent.command, preset.command);
        assert_eq!(agent.protocol, preset.protocol);
        assert_eq!(agent.adapter, preset.adapter);
        assert_eq!(agent.default_args, preset.default_args);
    }
    assert!(!marker.exists());
}

#[test]
fn ffi_draft_probe_is_explicit_cancellable_and_keeps_auth_errors_recognizable() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let marker = fixture.root.join("probe-started");
    let draft = |mode: &str| {
        let mut engine = host.configured_engines().unwrap().remove(0);
        engine.id = "unsaved".into();
        engine.program = "/bin/sh".into();
        engine.protocol_args = vec![
            "-c".into(),
            r#"
IFS= read -r request || exit 2
case "$request" in *'"method":"initialize"'*) ;; *) exit 3 ;; esac
touch "$1"
case "$2" in
  success)
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Draft","version":"1.0","title":"Draft title"},"agentCapabilities":{"loadSession":true},"authMethods":[{"id":"login"}]}}'
    ;;
  auth)
    printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"%s"}}\n' "$TEST_VALUE"
    ;;
  error)
    printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"detail %s %s"}}\n' "$TEST_VALUE" "$http_proxy"
    ;;
  cancel) exec sleep 120 ;;
esac
"#.into(),
            "probe".into(),
            marker.to_str().unwrap().into(),
            mode.into(),
        ];
        engine.protocol_env = [("TEST_VALUE".into(), "draft-fixture-value".into())].into();
        engine
    };

    let failure = host.probe_protocol_engine(
        draft("success"),
        Some("[bad".into()),
        Some(true),
        None,
        None,
    );
    assert!(matches!(failure, Err(AnulusFfiError::Invalid { .. })));
    assert!(format!("{failure:?}").contains("invalid proxy_toml"));
    assert!(!marker.exists());

    let result = host
        .probe_protocol_engine(draft("success"), None, None, None, None)
        .unwrap();
    assert_eq!(result.protocol, ProtocolKindInfo::Acp);
    assert_eq!(result.server_name.as_deref(), Some("Draft"));
    assert_eq!(result.server_version.as_deref(), Some("1.0"));
    assert_eq!(result.server_title.as_deref(), Some("Draft title"));
    assert_eq!(result.auth_methods, ["login"]);
    assert!(result.capabilities.load_session);
    fs::remove_file(&marker).unwrap();

    let result = host
        .probe_protocol_engine(draft("auth"), None, None, None, None)
        .unwrap_err();
    let error = format!("{result:?}");
    assert!(error.contains("auth_required"));
    assert!(!error.contains("draft-fixture-value"));
    fs::remove_file(&marker).unwrap();

    let proxy = r#"
    [profiles.draft.env]
    http_proxy = "http://fixture-user:proxy-fixture-value@localhost:9"
    [[rules]]
    engines = ["unsaved"]
    profile = "draft"
    "#;
    let result = host
        .probe_protocol_engine(draft("error"), Some(proxy.into()), None, None, None)
        .unwrap_err();
    let error = format!("{result:?}");
    assert!(error.contains("detail [redacted] [redacted]"), "{error}");
    assert!(!error.contains("draft-fixture-value"));
    assert!(!error.contains("proxy-fixture-value"));
    fs::remove_file(&marker).unwrap();

    let cancel = ProtocolProbeCancellation::new();
    thread::scope(|scope| {
        let token = cancel.clone();
        let worker = scope
            .spawn(|| host.probe_protocol_engine(draft("cancel"), None, None, None, Some(token)));
        eventually(|| marker.exists());
        cancel.cancel();
        let error = worker.join().unwrap().unwrap_err();
        assert!(format!("{error:?}").contains("cancelled"));
    });
    assert!(!fixture.root.join("data/engine_catalog.json").exists());
    assert!(host.cached_engine_catalog().unwrap().is_empty());
    assert!(
        !host
            .configured_engines()
            .unwrap()
            .iter()
            .any(|engine| engine.id == "unsaved")
    );
}

#[test]
fn ffi_draft_probe_clamps_timeout_bounds() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let marker = fixture.root.join("clamp-started");
    let make_draft = |mode: &str| {
        let mut engine = host.configured_engines().unwrap().remove(0);
        engine.id = "timeout-probe".into();
        engine.program = "/bin/sh".into();
        engine.protocol_args = vec![
            "-c".into(),
            r#"
IFS= read -r request || exit 2
touch "$1"
case "$2" in
  sleep) exec sleep 120 ;;
  fast)
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Fast","version":"1.2.3"}}}'
    ;;
esac
"#
            .into(),
            "probe".into(),
            marker.to_str().unwrap().into(),
            mode.into(),
        ];
        engine.protocol_env = [("NO_COLOR".into(), "1".into())].into();
        engine
    };

    // Lower bound: values below 500ms must clamp up to at least 500ms rather than timing out immediately.
    let start = Instant::now();
    let err = host
        .probe_protocol_engine(make_draft("sleep"), None, None, Some(1), None)
        .unwrap_err();
    let elapsed = start.elapsed();
    assert!(
        format!("{err:?}").contains("Timeout") || format!("{err:?}").contains("timeout"),
        "{err:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(450),
        "expected timeout clamped to >=500ms, got {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "expected timeout clamped well below 8s default, got {elapsed:?}"
    );
    fs::remove_file(&marker).unwrap();

    // Upper bound: values above 30_000ms must clamp cleanly without overflow and allow fast probes & cancellation.
    let ok = host
        .probe_protocol_engine(make_draft("fast"), None, None, Some(u32::MAX), None)
        .unwrap();
    assert_eq!(ok.server_name.as_deref(), Some("Fast"));
    assert_eq!(ok.server_version.as_deref(), Some("1.2.3"));
    fs::remove_file(&marker).unwrap();

    let cancel = ProtocolProbeCancellation::new();
    thread::scope(|scope| {
        let token = cancel.clone();
        let worker = scope.spawn(|| {
            host.probe_protocol_engine(make_draft("sleep"), None, None, Some(u32::MAX), Some(token))
        });
        eventually(|| marker.exists());
        cancel.cancel();
        let error = worker.join().unwrap().unwrap_err();
        assert!(format!("{error:?}").contains("cancelled"), "{error:?}");
    });
}

#[test]
fn ffi_initializes_minimal_config_once_and_refuses_existing_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let config_path = root.join("config").join("config.toml");
    let workspace_path = root.join("workspace");
    let config_string = config_path.to_string_lossy().into_owned();
    let home_string = home.to_string_lossy().into_owned();
    let workspace_string = workspace_path.to_string_lossy().into_owned();

    assert!(is_config_file_missing(config_string.clone()));
    assert!(!is_config_file_missing(String::new()));
    initialize_minimal_config(
        config_string.clone(),
        home_string.clone(),
        "  root  ".into(),
        format!("  {workspace_string}  "),
    )
    .unwrap();
    assert!(!is_config_file_missing(config_string.clone()));
    assert!(workspace_path.is_dir());

    let saved = anulus_core::Config::load(&config_path, &home).unwrap();
    assert_eq!(saved.home_mode, anulus_core::HomeMode::Native);

    let host = AnulusHostHandle::open(
        config_string.clone(),
        home_string.clone(),
        "contract".into(),
        "/usr/bin/false".into(),
        root.join("skills").to_string_lossy().into_owned(),
        Some(root.join("data").to_string_lossy().into_owned()),
        None,
    )
    .unwrap();
    let workspaces = host.configured_workspaces().unwrap();
    assert_eq!(workspaces.level1.id, "root");
    assert_eq!(workspaces.level1.path, workspace_string);
    assert!(workspaces.level2.is_empty());
    host.close_host();

    let before = fs::read(&config_path).unwrap();
    for (id, path) in [("other", workspace_string.as_str()), ("root", "other-ws")] {
        let error = initialize_minimal_config(
            config_string.clone(),
            home_string.clone(),
            id.into(),
            path.into(),
        )
        .unwrap_err();
        assert!(matches!(error, AnulusFfiError::Invalid { .. }), "{error:?}");
        assert_eq!(fs::read(&config_path).unwrap(), before);
    }

    let corrupt_path = root.join("corrupt.toml");
    let corrupt_bytes = b"[level1\nbroken".to_vec();
    fs::write(&corrupt_path, &corrupt_bytes).unwrap();
    let error = initialize_minimal_config(
        corrupt_path.to_string_lossy().into_owned(),
        home_string.clone(),
        "root".into(),
        workspace_string.clone(),
    )
    .unwrap_err();
    assert!(matches!(error, AnulusFfiError::Invalid { .. }));
    assert_eq!(fs::read(&corrupt_path).unwrap(), corrupt_bytes);

    let fresh_dir = root.join("fresh");
    let error = initialize_minimal_config(
        fresh_dir.join("config.toml").to_string_lossy().into_owned(),
        home_string,
        "bad id".into(),
        workspace_string,
    )
    .unwrap_err();
    assert!(matches!(error, AnulusFfiError::Invalid { .. }));
    assert!(!fresh_dir.exists());
}

#[test]
fn reload_config_keeps_live_session_and_rejects_invalid_or_active_workspace_edits() {
    let fixture = Fixture::new();
    let config_path = fixture.root.join("config.toml");
    let original = fs::read_to_string(&config_path).unwrap();
    let idle_dir = fixture.root.join("idle");
    fs::create_dir(&idle_dir).unwrap();

    let host = fixture.host();
    let bus_before = host.bus_address().unwrap();
    let session = host.open_session(Fixture::request()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);

    let updated = original
        .replace(
            "[level1]",
            "confirm_before_dispatch = true\nskip_auto_verify = true\nexternal_editor = [\"hx\"]\n\n[level1]",
        )
        .replace(
            "EXAMPLE_API_KEY = \"offline-engine-secret\"",
            "EXAMPLE_API_KEY = \"offline-engine-secret\"\nEXAMPLE_RELOAD_SECRET = \"ffi-reload-secret\"",
        )
        .replace(
            "general = [{engine = \"example\"}]",
            "general = [{engine = \"example\"}]\nfast = [{engine = \"example\"}]",
        )
        .replace(
            "[profiles]",
            r#"[engines.extra]
program = "python3"
protocol = "codex"
codex_sandbox = "workspace-write"
codex_approval_policy = "on-request"

[profiles]"#,
        )
        + "\n[[level2]]\nid = \"idle\"\npath = \"idle\"\n";
    fs::write(&config_path, &updated).unwrap();

    let choices = host.reload_config().unwrap();
    assert!(choices.profiles.contains(&"fast".to_string()));
    assert!(choices.engines.contains(&"extra".to_string()));
    let settings = host.runtime_settings().unwrap();
    assert!(settings.confirm_before_dispatch);
    assert!(settings.skip_auto_verify);
    assert_eq!(settings.external_editor, Some(vec!["hx".into()]));
    assert!(
        host.configured_workspaces()
            .unwrap()
            .level2
            .iter()
            .any(|ws| ws.id == "idle")
    );
    assert_eq!(host.bus_address().unwrap(), bus_before);
    assert_eq!(
        host.session_protocol(session.clone())
            .unwrap()
            .unwrap()
            .state,
        SessionStateInfo::Ready
    );
    let updated_title = host
        .update_session_title(session.clone(), "Title ffi-reload-secret".into())
        .unwrap();
    assert_eq!(updated_title.title, "Title [redacted]");

    // Invalid TOML must not echo secrets or interrupt the running session.
    fs::write(
        &config_path,
        format!("[engines.example.protocol_env]\nLEAKED = \"{ENGINE_VALUE}-toml-secret\"\n[broken"),
    )
    .unwrap();
    let err = host.reload_config().unwrap_err();
    assert!(matches!(err, AnulusFfiError::Invalid { .. }), "{err:?}");
    let err_text = err.to_string();
    assert!(!err_text.contains(ENGINE_VALUE), "{err_text}");
    assert!(!err_text.contains("toml-secret"), "{err_text}");
    assert_eq!(
        host.runtime_settings().unwrap().external_editor,
        Some(vec!["hx".into()])
    );
    assert_eq!(
        host.session_protocol(session.clone())
            .unwrap()
            .unwrap()
            .state,
        SessionStateInfo::Ready
    );

    // Modifying the workspace with an active session must be rejected cleanly.
    let moved = updated.replace(
        &format!("id = \"{WORKSPACE}\"\npath = \"{WORKSPACE}\""),
        &format!("id = \"{WORKSPACE}\"\npath = \"moved\""),
    );
    fs::write(&config_path, &moved).unwrap();
    let err = host.reload_config().unwrap_err();
    assert!(matches!(err, AnulusFfiError::Invalid { .. }), "{err:?}");
    assert!(
        err.to_string()
            .contains("has an active session, job, or directory lock"),
        "{err}"
    );
    assert_eq!(
        host.session_protocol(session.clone())
            .unwrap()
            .unwrap()
            .state,
        SessionStateInfo::Ready
    );
    assert_eq!(
        host.configured_workspaces()
            .unwrap()
            .level2
            .iter()
            .find(|ws| ws.id == WORKSPACE)
            .unwrap()
            .path,
        WORKSPACE
    );

    host.close_host();
    assert!(matches!(host.reload_config(), Err(AnulusFfiError::Closed)));
}

#[test]
fn close_host_returns_immediately_during_slow_protocol_probe_and_cancels_it() {
    let fixture = Fixture::new();
    let host = fixture.host();
    let marker = fixture.root.join("slow-probe-started");
    let mut draft = host.configured_engines().unwrap().remove(0);
    draft.id = "slow-probe".into();
    draft.program = "/bin/sh".into();
    draft.protocol_args = vec![
        "-c".into(),
        r#"
IFS= read -r request || exit 2
touch "$1"
exec sleep 120
"#
        .into(),
        "probe".into(),
        marker.to_str().unwrap().into(),
    ];

    let probe_host = host.clone();
    let probe_thread = thread::spawn(move || {
        probe_host.probe_protocol_engine(draft, None, None, Some(30_000), None)
    });
    eventually(|| marker.exists());

    // Closing the host must NOT block for 30s on the probe's RwLock read guard.
    let started = Instant::now();
    host.close_host();
    let close_elapsed = started.elapsed();
    assert!(
        close_elapsed < Duration::from_secs(1),
        "close_host blocked for {close_elapsed:?} during slow probe"
    );

    // Concurrent FFI calls immediately observe Closed after close_host().
    assert!(matches!(host.overview(), Err(AnulusFfiError::Closed)));
    assert!(matches!(host.choices(), Err(AnulusFfiError::Closed)));

    // The in-flight probe must cancel promptly via host shutdown signal.
    let probe_err = probe_thread.join().unwrap().unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "in-flight probe did not cancel promptly after close_host"
    );
    assert!(
        format!("{probe_err:?}").contains("cancelled"),
        "{probe_err:?}"
    );
}

#[test]
fn ffi_probe_error_scrubs_host_secrets_and_runtime_settings_debug_hides_proxy_toml() {
    let fixture = Fixture::new();
    let host = fixture.host();

    let settings = host.runtime_settings().unwrap();
    let info_debug = format!("{settings:?}");
    assert!(!info_debug.contains("offline-proxy-secret"), "{info_debug}");
    assert!(info_debug.contains("[redacted]"), "{info_debug}");

    let update = RuntimeSettingsUpdateInput {
        confirm_before_dispatch: settings.confirm_before_dispatch,
        skip_auto_verify: settings.skip_auto_verify,
        strict_direct: settings.strict_direct,
        proxy_toml: settings.proxy_toml.clone(),
        external_editor: settings.external_editor.clone(),
    };
    let update_debug = format!("{update:?}");
    assert!(
        !update_debug.contains("offline-proxy-secret"),
        "{update_debug}"
    );
    assert!(update_debug.contains("[redacted]"), "{update_debug}");

    // Even when a draft probe triggers a HostError containing a host secret, FFI redacts it.
    let mut bad_draft = host.configured_engines().unwrap().remove(0);
    bad_draft.id = format!("draft-{ENGINE_VALUE}");
    bad_draft.program = "/bin/sh".into();
    bad_draft.protocol_args = vec![
        "-c".into(),
        format!(
            r#"
IFS= read -r request || exit 2
printf '{{"jsonrpc":"2.0","id":1,"error":{{"code":-32603,"message":"leaked {ENGINE_VALUE}"}}}}\n'
"#
        ),
    ];
    let err = host
        .probe_protocol_engine(bad_draft, None, None, Some(3_000), None)
        .unwrap_err();
    let rendered = format!("{err:?}");
    assert!(!rendered.contains(ENGINE_VALUE), "{rendered}");
    assert!(rendered.contains("[redacted]"), "{rendered}");
    host.close_host();
}

#[test]
fn ffi_acp_anyof_allow_other_and_multi_allow_once_permission_bypass_auto_approve() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    for name in ["root", WORKSPACE, "skills"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let mock = root.join("mock_acp_ask.py");
    fs::write(
        &mock,
        r#"import json, sys

session = "s-acp-ask"
active = None

def emit(frame):
    frame["jsonrpc"] = "2.0"
    print(json.dumps(frame), flush=True)

def reply(req_id, result):
    emit({"id": req_id, "result": result})

def say(text):
    emit({
        "method": "session/update",
        "params": {
            "sessionId": session,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": text},
            },
        },
    })

def finish():
    global active
    reply(active["id"], {"stopReason": "end_turn", "modelId": "sample-v2"})
    active = None

for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        reply(frame["id"], {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
        })
    elif method == "session/new":
        reply(frame["id"], {
            "sessionId": session,
            "models": {"currentModelId": "sample-v2"},
        })
    elif method == "session/prompt":
        active = frame
        text = params["prompt"][0]["text"]
        if text == "ASK_ANYOF":
            emit({
                "id": "ask-anyof-1",
                "method": "elicitation/create",
                "params": {
                    "sessionId": session,
                    "mode": "form",
                    "message": "Choose target",
                    "requestedSchema": {
                        "type": "object",
                        "required": ["target"],
                        "properties": {
                            "target": {
                                "title": "Target",
                                "anyOf": [
                                    {"const": "staging", "title": "Staging"},
                                    {"const": "prod", "title": "Production"},
                                    {"type": "string"},
                                ],
                            }
                        },
                    },
                },
            })
        elif text == "ASK_MULTI_PERM":
            emit({
                "id": "ask-perm-2",
                "method": "session/request_permission",
                "params": {
                    "sessionId": session,
                    "toolCall": {
                        "toolCallId": "perm-multi",
                        "title": "Pick deployment lane",
                    },
                    "options": [
                        {"optionId": "lane-a", "kind": "allow_once", "name": "Lane A"},
                        {"optionId": "lane-b", "kind": "allow_once", "name": "Lane B"},
                        {"optionId": "lane-cancel", "kind": "reject_once", "name": "Cancel"},
                    ],
                },
            })
        else:
            say("ECHO:" + text)
            finish()
    elif method == "session/cancel":
        if active is not None:
            reply(active["id"], {"stopReason": "cancelled"})
            active = None
    elif method == "session/close":
        reply(frame["id"], {})
    elif frame.get("id") == "ask-anyof-1":
        result = frame["result"]
        assert result["action"] == "accept", result
        say("ANYOF:" + result["content"]["target"])
        finish()
    elif frame.get("id") == "ask-perm-2":
        result = frame["result"]
        assert result["outcome"]["outcome"] == "selected", result
        say("PERM:" + result["outcome"]["optionId"])
        finish()
"#,
    )
    .unwrap();
    let config = format!(
        r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "{WORKSPACE}"
path = "{WORKSPACE}"

[engines.acp_ask]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}]
protocol_permission_mode = "interactive"
enforce_landlock = false

[profiles]
general = [{{engine = "acp_ask"}}]
"#
    );
    fs::write(root.join("config.toml"), config).unwrap();
    let path = |name: &str| root.join(name).into_os_string().into_string().unwrap();
    let host = AnulusHostHandle::open(
        path("config.toml"),
        path(""),
        "contract".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();

    let mut req = Fixture::request();
    req.permission_mode = Some(PermissionModeInfo::AutoApprove);
    let session = host.open_session(req).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let stream = host.subscribe_session_events(session.clone()).unwrap();

    // 1. ACP elicitation/create with anyOf + {"type": "string"} exposes allow_other and accepts custom text.
    host.submit_turn(session.clone(), "ASK_ANYOF".into())
        .unwrap();
    let mut anyof_request = None;
    eventually(|| {
        anyof_request = stream
            .poll_events(100)
            .events
            .into_iter()
            .find_map(|event| match event {
                HostSessionEventInfo::UserInputRequested { request } => Some(request),
                _ => None,
            });
        anyof_request.is_some()
    });
    let anyof_request = anyof_request.unwrap();
    assert_eq!(anyof_request.fields.len(), 1);
    assert_eq!(
        anyof_request.fields[0].kind,
        UserInputFieldKindInfo::SingleSelect
    );
    assert!(anyof_request.fields[0].allow_other);
    assert_eq!(anyof_request.fields[0].options.len(), 2);
    wait_state(&host, &session, SessionStateInfo::AwaitingApproval);
    host.respond_user_input(
        session.clone(),
        anyof_request.id,
        Some(vec![UserInputAnswerInput {
            field_id: anyof_request.fields[0].id.clone(),
            values: vec!["custom-canary-target".into()],
            bool_value: None,
        }]),
    )
    .unwrap();
    let anyof_events = finish(&stream);
    assert!(anyof_events.iter().any(|event| matches!(
        event,
        HostSessionEventInfo::TextDelta { text, .. } if text.contains("ANYOF:custom-canary-target")
    )));
    assert!(anyof_events.iter().any(|event| matches!(
        event,
        HostSessionEventInfo::TurnFinished {
            status: TurnStatusInfo::Completed,
            ..
        }
    )));
    wait_state(&host, &session, SessionStateInfo::Ready);

    // 2. ACP session/request_permission with >= 2 allow_once options bypasses AutoApprove and emits UserInputRequested.
    host.submit_turn(session.clone(), "ASK_MULTI_PERM".into())
        .unwrap();
    let mut perm_request = None;
    eventually(|| {
        let events = stream.poll_events(100).events;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, HostSessionEventInfo::ApprovalRequested { .. })),
            "multi allow_once permission must degrade to UserInputRequested"
        );
        perm_request = events.into_iter().find_map(|event| match event {
            HostSessionEventInfo::UserInputRequested { request } => Some(request),
            _ => None,
        });
        perm_request.is_some()
    });
    let perm_request = perm_request.unwrap();
    assert_eq!(perm_request.fields.len(), 1);
    assert_eq!(
        perm_request.fields[0].kind,
        UserInputFieldKindInfo::SingleSelect
    );
    assert!(!perm_request.fields[0].allow_other);
    assert_eq!(perm_request.fields[0].options.len(), 2);
    wait_state(&host, &session, SessionStateInfo::AwaitingApproval);
    host.respond_user_input(
        session.clone(),
        perm_request.id,
        Some(vec![UserInputAnswerInput {
            field_id: perm_request.fields[0].id.clone(),
            values: vec!["lane-b".into()],
            bool_value: None,
        }]),
    )
    .unwrap();
    let perm_events = finish(&stream);
    assert!(perm_events.iter().any(|event| matches!(
        event,
        HostSessionEventInfo::TextDelta { text, .. } if text.contains("PERM:lane-b")
    )));
    assert!(perm_events.iter().any(|event| matches!(
        event,
        HostSessionEventInfo::TurnFinished {
            status: TurnStatusInfo::Completed,
            ..
        }
    )));
    assert!(host.pending_user_inputs(session).unwrap().is_empty());

    host.close_host();
}

#[test]
fn ffi_overview_if_changed_dismiss_exited_and_async_stream_work_end_to_end() {
    use std::future::Future;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    fn flag_waker(flag: Arc<AtomicBool>) -> Waker {
        unsafe fn clone(ptr: *const ()) -> RawWaker {
            let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
            let cloned = arc.clone();
            std::mem::forget(arc);
            RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
        }
        unsafe fn wake(ptr: *const ()) {
            let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
            arc.store(true, Ordering::Release);
        }
        unsafe fn wake_by_ref(ptr: *const ()) {
            let arc = unsafe { &*(ptr as *const AtomicBool) };
            arc.store(true, Ordering::Release);
        }
        unsafe fn drop_waker(ptr: *const ()) {
            unsafe { drop(Arc::from_raw(ptr as *const AtomicBool)) };
        }
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop_waker);
        unsafe { Waker::from_raw(RawWaker::new(Arc::into_raw(flag) as *const (), &VTABLE)) }
    }

    let fixture = Fixture::new();
    let host = fixture.host();

    let first = host.overview_if_changed(None).unwrap();
    assert!(first.overview.is_some());
    let second = host.overview_if_changed(Some(first.revision)).unwrap();
    assert_eq!(second.revision, first.revision);
    assert!(second.overview.is_none());

    let session = host.open_session(Fixture::request()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);
    let after_open = host.overview_if_changed(Some(first.revision)).unwrap();
    assert!(after_open.revision > first.revision);
    assert!(after_open.overview.is_some());
    assert!(matches!(
        host.dismiss_exited_session(session.clone()),
        Err(AnulusFfiError::Invalid { .. })
    ));

    // Async next_events() wakes immediately when the session emits events through TurnFinished.
    let stream = host.subscribe_session_events(session.clone()).unwrap();
    let _ = stream.initial_events();
    host.submit_turn(session.clone(), "HELLO_ASYNC".into())
        .unwrap();
    let mut saw_submitted = false;
    let mut saw_finished = false;
    let turn_deadline = Instant::now() + Duration::from_secs(5);
    while !(saw_submitted && saw_finished) && Instant::now() < turn_deadline {
        let mut next_fut = Box::pin(stream.next_events());
        let woken = Arc::new(AtomicBool::new(false));
        let waker = flag_waker(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let batch = match next_fut.as_mut().poll(&mut cx) {
            Poll::Ready(batch) => batch,
            Poll::Pending => {
                while !woken.load(Ordering::Acquire) && Instant::now() < turn_deadline {
                    thread::sleep(Duration::from_millis(2));
                }
                assert!(woken.load(Ordering::Acquire), "next_events waker timed out");
                match next_fut.as_mut().poll(&mut cx) {
                    Poll::Ready(batch) => batch,
                    Poll::Pending => panic!("expected Ready after wake"),
                }
            }
        };
        assert!(!batch.disconnected);
        for event in batch.events {
            if matches!(event, HostSessionEventInfo::TurnSubmitted { .. }) {
                saw_submitted = true;
            }
            if matches!(event, HostSessionEventInfo::TurnFinished { .. }) {
                saw_finished = true;
            }
        }
    }
    assert!(saw_submitted);
    assert!(saw_finished);

    let cancel_woken = Arc::new(AtomicBool::new(false));
    let cancel_waker = flag_waker(cancel_woken.clone());
    let mut cancel_cx = Context::from_waker(&cancel_waker);
    let mut cancel_fut = Box::pin(stream.next_events());
    // Drain any remaining buffered events before asserting Pending + cancel_wait.
    while let Poll::Ready(b) = cancel_fut.as_mut().poll(&mut cancel_cx) {
        assert!(!b.disconnected);
        cancel_fut = Box::pin(stream.next_events());
    }
    let start_cancel = Instant::now();
    stream.cancel_wait();
    assert!(cancel_woken.load(Ordering::Acquire));
    assert!(matches!(
        cancel_fut.as_mut().poll(&mut cancel_cx),
        Poll::Ready(SessionEventBatch {
            disconnected: true,
            ..
        })
    ));
    assert!(start_cancel.elapsed() < Duration::from_millis(50));
    stream.close_stream();

    // Clean exit removes session from overview, keeps session_protocol() Exited, and persists history.
    host.kill_session(session.clone()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Exited);
    let after_kill = host.overview().unwrap();
    assert!(
        !after_kill
            .sessions
            .iter()
            .any(|row| row.session_id == session)
    );
    let history = host.list_session_history(None).unwrap();
    let entry = history
        .iter()
        .find(|row| row.session_id == session)
        .unwrap();
    assert!(entry.has_transcript);
    assert_eq!(entry.job_id, None);
    assert_eq!(entry.task_id, None);
    assert_eq!(entry.brief_version, None);
    assert_eq!(entry.status, HistorySessionStatusInfo::Exited);
    let loaded = host.load_session_transcript(session).unwrap().unwrap();
    assert!(!parse_transcript_json(loaded).is_empty());

    host.close_host();
}

#[test]
fn open_shared_detaches_without_killing_and_supports_explicit_shutdown() {
    use anulus_core::{
        Config,
        daemon::{DaemonServeOptions, query_status, serve_daemon},
        orchestrator::HostOptions,
    };
    use std::sync::atomic::AtomicBool;

    let fixture = Fixture::new();
    let config_path = fixture.root.join("config.toml");
    let data_dir = fixture.root.join("data");
    let skills_dir = fixture.root.join("skills");
    let home_dir = fixture.root.clone();
    let config = Config::load(&config_path, &home_dir).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let cfg_path_thread = config_path.clone();
    let home_thread = home_dir.clone();
    let data_thread = data_dir.clone();
    let server = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: cfg_path_thread,
                home_dir: home_thread,
                config,
                options: HostOptions::new(
                    "ffi-shared",
                    PathBuf::from("/usr/bin/false"),
                    skills_dir,
                )
                .with_data_dir(data_thread),
                idle_timeout: Duration::from_secs(30),
            },
            || stop_flag.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    });

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if query_status(&config_path, &data_dir).is_ok_and(|s| s.running) {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let path = |name| {
        fixture
            .root
            .join(name)
            .into_os_string()
            .into_string()
            .unwrap()
    };
    let first = AnulusHostHandle::open_shared(
        path("config.toml"),
        path(""),
        "ffi-shared".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();
    assert!(first.is_shared_daemon());
    let session = first.open_session(Fixture::request()).unwrap();
    wait_state(&first, &session, SessionStateInfo::Ready);
    first.close_host();

    let status = query_status(&config_path, &data_dir).unwrap();
    assert!(status.running);
    assert_eq!(status.active_sessions, 1);

    let second = AnulusHostHandle::open_shared(
        path("config.toml"),
        path(""),
        "ffi-shared".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();
    assert!(second.is_shared_daemon());
    assert!(second.session_protocol(session).unwrap().is_some());
    second.shutdown_shared_daemon().unwrap();
    second.close_host();
    server.join().unwrap();
    assert!(!query_status(&config_path, &data_dir).unwrap().running);
}

#[test]
fn ffi_open_peer_tls_hello_remote_fs_and_pairing_lifecycle() {
    use anulus_core::{
        Config,
        daemon::{DaemonServeOptions, query_status, serve_daemon},
        orchestrator::HostOptions,
    };
    use std::{os::unix::fs::PermissionsExt, sync::atomic::AtomicBool};

    let fixture = Fixture::new();
    let ws_dir = fixture.root.join(WORKSPACE);
    fs::create_dir_all(ws_dir.join("notes")).unwrap();
    fs::write(ws_dir.join("notes/hello.md"), "# Remote Hello\n").unwrap();
    fs::write(ws_dir.join("notes/blob.bin"), [0u8, 1, 2, 3]).unwrap();

    let server_config_path = fixture.root.join("config.toml");
    let server_config_raw = format!(
        "{}\n[host]\nid = \"ffi-tls-node\"\n\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n",
        fs::read_to_string(&server_config_path).unwrap()
    );
    fs::write(&server_config_path, server_config_raw).unwrap();

    let data_dir = fixture.root.join("data");
    let skills_dir = fixture.root.join("skills");
    let home_dir = fixture.root.clone();
    let server_config = Config::load(&server_config_path, &home_dir).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let cfg_path_thread = server_config_path.clone();
    let home_thread = home_dir.clone();
    let data_thread = data_dir.clone();
    let server = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: cfg_path_thread,
                home_dir: home_thread,
                config: server_config,
                options: HostOptions::new(
                    "ffi-tls-fallback",
                    PathBuf::from("/usr/bin/false"),
                    skills_dir,
                )
                .with_data_dir(data_thread),
                idle_timeout: Duration::from_secs(30),
            },
            || stop_flag.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    });

    eventually(|| {
        query_status(&server_config_path, &data_dir)
            .is_ok_and(|status| status.running && status.tls_listen_addr.is_some())
    });
    let status = query_status(&server_config_path, &data_dir).unwrap();
    let listen = status.tls_listen_addr.clone().unwrap();
    let cert_fp = status.tls_cert_sha256.clone().unwrap();

    let path = |name| {
        fixture
            .root
            .join(name)
            .into_os_string()
            .into_string()
            .unwrap()
    };

    // Local shared handle owns pairing / listing / revoking.
    let local = AnulusHostHandle::open_shared(
        path("config.toml"),
        path(""),
        "ffi-tls-fallback".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();
    assert!(local.is_shared_daemon());
    assert!(!local.is_remote_peer());
    assert_eq!(local.remote_peer_id(), None);
    let local_hello = local.host_hello().unwrap();
    assert_eq!(local_hello.host_id, "ffi-tls-node");
    assert!(
        local_hello
            .capabilities
            .iter()
            .any(|c| c == "tls_transport")
    );

    let bundle = local.pair_remote_client("desktop-test".into()).unwrap();
    assert_eq!(bundle.host_id, "ffi-tls-node");
    assert_eq!(bundle.address, listen);
    assert_eq!(bundle.cert_fingerprint, cert_fp);
    assert!(!bundle.token.is_empty());
    assert!(!format!("{bundle:?}").contains(&bundle.token));
    let clients_json = fs::read_to_string(data_dir.join("daemon/clients.json")).unwrap();
    assert!(!clients_json.contains(&bundle.token));

    let listed = local.list_paired_clients().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].client_id, bundle.client_id);
    assert_eq!(listed[0].label, "desktop-test");
    assert!(!listed[0].revoked);

    // Open a session on the local daemon so the remote peer can inspect its workspace.
    let session = local.open_session(Fixture::request()).unwrap();
    wait_state(&local, &session, SessionStateInfo::Ready);

    // Configure client TOML pointing to the loopback TLS daemon.
    let token_dir = data_dir.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let token_path = token_dir.join("loopback.token");
    fs::write(&token_path, &bundle.token).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
    let client_config_path = fixture.root.join("client.toml");
    let client_config_raw = format!(
        r#"
[level1]
id = "root"
path = "root"

[[level2]]
id = "{WORKSPACE}"
path = "{WORKSPACE}"

[engines.example]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "example" }}]

[peers.loopback]
transport = "tls"
address = "{listen}"
cert_sha256 = "{cert_fp}"
token_file = "daemon/peer-tokens/loopback.token"
"#
    );
    fs::write(&client_config_path, client_config_raw).unwrap();

    let peer = AnulusHostHandle::open_peer(
        path("client.toml"),
        path(""),
        "loopback".into(),
        Some(path("data")),
    )
    .unwrap();
    assert!(peer.is_shared_daemon());
    assert!(peer.is_remote_peer());
    assert_eq!(peer.remote_peer_id().as_deref(), Some("loopback"));
    let peers = peer.configured_peers();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].peer_id, "loopback");
    assert_eq!(peers[0].transport, "tls");
    assert_eq!(peers[0].target, listen);

    let peer_hello = peer.host_hello().unwrap();
    assert_eq!(peer_hello.host_id, "ffi-tls-node");
    assert_eq!(peer_hello.protocol_version, 1);

    let dir = peer
        .list_session_dir(session.clone(), "notes".into(), 100)
        .unwrap();
    assert_eq!(dir.session_id, session);
    assert_eq!(dir.rel_path, "notes");
    assert!(
        dir.entries
            .iter()
            .any(|entry| entry.name == "hello.md" && entry.kind == RemoteEntryKindInfo::File)
    );
    assert!(
        dir.entries
            .iter()
            .any(|entry| entry.name == "blob.bin" && entry.kind == RemoteEntryKindInfo::File)
    );

    let text_file = peer
        .read_session_file(session.clone(), "notes/hello.md".into(), 1024)
        .unwrap();
    assert!(!text_file.is_binary);
    assert!(!text_file.truncated);
    assert_eq!(text_file.content.as_deref(), Some("# Remote Hello\n"));

    let bin_file = peer
        .read_session_file(session.clone(), "notes/blob.bin".into(), 1024)
        .unwrap();
    assert!(bin_file.is_binary);
    assert_eq!(bin_file.content, None);

    assert!(
        peer.list_session_dir(session.clone(), "../escape".into(), 50)
            .is_err()
    );
    assert!(matches!(
        peer.pair_remote_client("blocked".into()),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.list_paired_clients(),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.revoke_paired_client(bundle.client_id.clone()),
        Err(AnulusFfiError::Invalid { .. })
    ));

    // Thin-client isolation: all local config mutations, proxy injection, engine probing,
    // and daemon shutdown calls MUST be rejected with Invalid before touching the remote host.
    let remote_cfg_before = fs::read_to_string(&server_config_path).unwrap();
    assert!(matches!(
        peer.reload_config(),
        Err(AnulusFfiError::Invalid { .. })
    ));
    let rt_settings = RuntimeSettingsUpdateInput {
        confirm_before_dispatch: false,
        skip_auto_verify: false,
        external_editor: None,
        strict_direct: false,
        proxy_toml: String::new(),
    };
    let current_engines = peer.configured_engines().unwrap();
    let current_workspaces = peer.configured_workspaces().unwrap();
    let current_profiles = peer.configured_profiles().unwrap();
    assert!(matches!(
        peer.save_settings_and_engines(rt_settings.clone(), current_engines.clone()),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.save_all_settings(
            rt_settings.clone(),
            current_workspaces.clone(),
            current_engines.clone()
        ),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.save_full_settings(
            rt_settings,
            current_workspaces,
            current_engines.clone(),
            current_profiles
        ),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.set_inherited_proxy_env(HashMap::from([(
            "HTTP_PROXY".into(),
            "http://127.0.0.1:7890".into()
        )])),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.probe_protocol_engine(current_engines[0].clone(), None, None, Some(1000), None),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert!(matches!(
        peer.shutdown_shared_daemon(),
        Err(AnulusFfiError::Invalid { .. })
    ));
    assert_eq!(
        fs::read_to_string(&server_config_path).unwrap(),
        remote_cfg_before
    );
    assert!(
        query_status(&server_config_path, &data_dir)
            .unwrap()
            .running,
        "remote daemon must still be running after rejected thin-client calls"
    );

    peer.close_host();

    assert!(
        local
            .revoke_paired_client(bundle.client_id.clone())
            .unwrap()
    );
    assert!(!local.revoke_paired_client("missing-client".into()).unwrap());
    let after_revoke = local.list_paired_clients().unwrap();
    assert!(after_revoke[0].revoked);

    // Revoked client token can no longer open a peer handle.
    assert!(
        AnulusHostHandle::open_peer(
            path("client.toml"),
            path(""),
            "loopback".into(),
            Some(path("data")),
        )
        .is_err()
    );

    local.shutdown_shared_daemon().unwrap();
    local.close_host();
    server.join().unwrap();

    // Offline local handle (AnulusHostHandle::open, no running daemon) must still honor
    // `[host].id` from config.toml instead of the caller-passed fallback host_id.
    let offline_local = AnulusHostHandle::open(
        path("config.toml"),
        path(""),
        "ignored-fallback-host".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();
    let offline_bundle = offline_local
        .pair_remote_client("offline-host-id-test".into())
        .unwrap();
    assert_eq!(offline_bundle.host_id, "ffi-tls-node");
    offline_local.close_host();
}

#[test]
fn ffi_shared_daemon_unified_federation_open_on_peer_and_remote_fs() {
    use anulus_core::{
        Config,
        daemon::{DaemonServeOptions, query_status, serve_daemon},
        orchestrator::HostOptions,
    };
    use anulus_ffi::{PeerSessionRefInfo, parse_peer_session_id};
    use std::{os::unix::fs::PermissionsExt, sync::atomic::AtomicBool};

    assert_eq!(
        parse_peer_session_id("peer:peer_b:sess_123".into()),
        Some(PeerSessionRefInfo {
            peer_id: "peer_b".into(),
            raw_session_id: "sess_123".into(),
        })
    );
    assert_eq!(parse_peer_session_id("sess_local".into()), None);
    assert_eq!(parse_peer_session_id("peer::sess_123".into()), None);

    // Start remote TLS peer daemon (`peer_b`).
    let remote_fixture = Fixture::new();
    let remote_ws = remote_fixture.root.join(WORKSPACE);
    fs::create_dir_all(remote_ws.join("docs")).unwrap();
    fs::write(remote_ws.join("docs/unified.md"), "# Unified FFI Remote\n").unwrap();
    let remote_cfg_path = remote_fixture.root.join("config.toml");
    let remote_cfg_raw = format!(
        "{}\n[host]\nid = \"peer-b-node\"\n\n[host.network]\nenabled = true\nlisten = \"127.0.0.1:0\"\n",
        fs::read_to_string(&remote_cfg_path).unwrap()
    );
    fs::write(&remote_cfg_path, remote_cfg_raw).unwrap();
    let remote_data = remote_fixture.root.join("data");
    let remote_skills = remote_fixture.root.join("skills");
    let remote_home = remote_fixture.root.clone();
    let remote_cfg = Config::load(&remote_cfg_path, &remote_home).unwrap();
    let remote_stop = Arc::new(AtomicBool::new(false));
    let remote_stop_flag = remote_stop.clone();
    let r_cfg_t = remote_cfg_path.clone();
    let r_home_t = remote_home.clone();
    let r_data_t = remote_data.clone();
    let remote_server = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: r_cfg_t,
                home_dir: r_home_t,
                config: remote_cfg,
                options: HostOptions::new(
                    "peer-b-node",
                    PathBuf::from("/usr/bin/false"),
                    remote_skills,
                )
                .with_data_dir(r_data_t),
                idle_timeout: Duration::from_secs(30),
            },
            || remote_stop_flag.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    });
    eventually(|| {
        query_status(&remote_cfg_path, &remote_data)
            .is_ok_and(|status| status.running && status.tls_listen_addr.is_some())
    });
    let r_status = query_status(&remote_cfg_path, &remote_data).unwrap();
    let r_listen = r_status.tls_listen_addr.unwrap();
    let r_fp = r_status.tls_cert_sha256.unwrap();
    let r_bundle = anulus_core::daemon::pair_client(
        &remote_cfg_path,
        &Config::load(&remote_cfg_path, &remote_home).unwrap(),
        &remote_data,
        "peer-b-node",
        "local-host",
    )
    .unwrap();

    // Start local shared daemon configured with `[peers.peer_b]`.
    let local_fixture = Fixture::new();
    let local_data = local_fixture.root.join("data");
    let token_dir = local_data.join("daemon/peer-tokens");
    fs::create_dir_all(&token_dir).unwrap();
    let token_path = token_dir.join("peer_b.token");
    fs::write(&token_path, &r_bundle.token).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();

    let local_cfg_path = local_fixture.root.join("config.toml");
    let local_cfg_raw = format!(
        "{}\n[host]\nid = \"local-node\"\n\n[peers.peer_b]\ntransport = \"tls\"\naddress = \"{r_listen}\"\ncert_sha256 = \"{r_fp}\"\ntoken_file = \"daemon/peer-tokens/peer_b.token\"\n",
        fs::read_to_string(&local_cfg_path).unwrap()
    );
    fs::write(&local_cfg_path, local_cfg_raw).unwrap();
    let local_skills = local_fixture.root.join("skills");
    let local_home = local_fixture.root.clone();
    let local_cfg = Config::load(&local_cfg_path, &local_home).unwrap();
    let local_stop = Arc::new(AtomicBool::new(false));
    let local_stop_flag = local_stop.clone();
    let l_cfg_t = local_cfg_path.clone();
    let l_home_t = local_home.clone();
    let l_data_t = local_data.clone();
    let local_server = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: l_cfg_t,
                home_dir: l_home_t,
                config: local_cfg,
                options: HostOptions::new(
                    "local-node",
                    PathBuf::from("/usr/bin/false"),
                    local_skills,
                )
                .with_data_dir(l_data_t),
                idle_timeout: Duration::from_secs(30),
            },
            || local_stop_flag.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    });
    eventually(|| query_status(&local_cfg_path, &local_data).is_ok_and(|status| status.running));

    let lpath = |name: &str| {
        local_fixture
            .root
            .join(name)
            .into_os_string()
            .into_string()
            .unwrap()
    };
    let handle = AnulusHostHandle::open_shared(
        lpath("config.toml"),
        lpath(""),
        "local-node".into(),
        "/usr/bin/false".into(),
        lpath("skills"),
        Some(lpath("data")),
        None,
    )
    .unwrap();
    assert!(handle.is_shared_daemon());

    eventually(|| {
        handle
            .federation_overview()
            .is_ok_and(|fed| fed.peers.iter().any(|p| p.peer_id == "peer_b" && p.online))
    });

    let fed = handle.federation_overview().unwrap();
    assert_eq!(fed.peers.len(), 1);
    assert_eq!(fed.peers[0].peer_id, "peer_b");
    assert_eq!(fed.peers[0].transport, "tls");
    assert!(fed.peers[0].online);
    assert_eq!(
        fed.workspace_online_peers.get(WORKSPACE),
        Some(&vec!["peer_b".to_owned()])
    );

    let peer_sess = handle
        .open_session_on_peer("peer_b".into(), Fixture::request())
        .unwrap();
    let parsed = parse_peer_session_id(peer_sess.clone()).unwrap();
    assert_eq!(parsed.peer_id, "peer_b");
    assert!(!parsed.raw_session_id.is_empty());

    let ov = handle.overview().unwrap();
    assert!(ov.sessions.iter().any(|s| s.session_id == peer_sess));
    assert_eq!(
        handle
            .federation_overview()
            .unwrap()
            .session_peers
            .get(&peer_sess)
            .map(String::as_str),
        Some("peer_b")
    );

    let dir = handle
        .list_session_dir(peer_sess.clone(), "docs".into(), 100)
        .unwrap();
    assert_eq!(dir.session_id, peer_sess);
    assert!(
        dir.entries
            .iter()
            .any(|e| e.name == "unified.md" && e.kind == RemoteEntryKindInfo::File)
    );
    let file = handle
        .read_session_file(peer_sess.clone(), "docs/unified.md".into(), 1024)
        .unwrap();
    assert_eq!(file.session_id, peer_sess);
    assert_eq!(file.content.as_deref(), Some("# Unified FFI Remote\n"));

    handle.kill_session(peer_sess).unwrap();
    handle.shutdown_shared_daemon().unwrap();
    handle.close_host();
    local_server.join().unwrap();

    anulus_core::daemon::stop_daemon(&remote_cfg_path, &remote_data, Duration::from_secs(5))
        .unwrap();
    remote_server.join().unwrap();
}

#[test]
fn ffi_stream_cancel_wait_resumes_and_close_stream_terminates_daemon_reader() {
    use anulus_core::{
        Config,
        daemon::{DaemonServeOptions, query_status, serve_daemon, stop_daemon},
        orchestrator::HostOptions,
    };
    use std::sync::atomic::AtomicBool;
    use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

    fn flag_waker(flag: Arc<AtomicBool>) -> Waker {
        unsafe fn clone(ptr: *const ()) -> RawWaker {
            let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
            let cloned = arc.clone();
            std::mem::forget(arc);
            RawWaker::new(Arc::into_raw(cloned) as *const (), &VTABLE)
        }
        unsafe fn wake(ptr: *const ()) {
            let arc = unsafe { Arc::from_raw(ptr as *const AtomicBool) };
            arc.store(true, std::sync::atomic::Ordering::Release);
        }
        unsafe fn wake_by_ref(ptr: *const ()) {
            let arc = unsafe { &*(ptr as *const AtomicBool) };
            arc.store(true, std::sync::atomic::Ordering::Release);
        }
        unsafe fn drop_waker(ptr: *const ()) {
            unsafe { drop(Arc::from_raw(ptr as *const AtomicBool)) };
        }
        static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop_waker);
        let raw = RawWaker::new(Arc::into_raw(flag) as *const (), &VTABLE);
        unsafe { Waker::from_raw(raw) }
    }

    let fixture = Fixture::new();
    let cfg_path = fixture.root.join("config.toml");
    let data_dir = fixture.root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let skills = fixture.root.join("skills");
    let home = fixture.root.clone();
    let cfg = Config::load(&cfg_path, &home).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let cfg_t = cfg_path.clone();
    let home_t = home.clone();
    let data_t = data_dir.clone();
    let server = thread::spawn(move || {
        serve_daemon(
            DaemonServeOptions {
                config_path: cfg_t,
                home_dir: home_t,
                config: cfg,
                options: HostOptions::new("ffi-local", PathBuf::from("/usr/bin/false"), skills)
                    .with_data_dir(data_t),
                idle_timeout: Duration::from_secs(30),
            },
            || stop_flag.load(std::sync::atomic::Ordering::Acquire),
        )
        .unwrap();
    });
    eventually(|| query_status(&cfg_path, &data_dir).is_ok_and(|st| st.running));

    let path = |name: &str| {
        fixture
            .root
            .join(name)
            .into_os_string()
            .into_string()
            .unwrap()
    };
    let host = AnulusHostHandle::open_shared(
        path("config.toml"),
        path(""),
        "ffi-local".into(),
        "/usr/bin/false".into(),
        path("skills"),
        Some(path("data")),
        None,
    )
    .unwrap();
    assert!(host.is_shared_daemon());

    let session = host.open_session(Fixture::request()).unwrap();
    wait_state(&host, &session, SessionStateInfo::Ready);

    let stream = host.subscribe_session_events(session.clone()).unwrap();
    let _ = stream.initial_events();
    eventually(|| query_status(&cfg_path, &data_dir).is_ok_and(|st| st.active_streams == 1));

    // 1. Drain any buffered events until next_events() is Pending, then cancel_wait().
    let woken1 = Arc::new(AtomicBool::new(false));
    let waker1 = flag_waker(woken1.clone());
    let mut cx1 = Context::from_waker(&waker1);
    let mut fut1 = Box::pin(stream.next_events());
    while let Poll::Ready(batch) = fut1.as_mut().poll(&mut cx1) {
        assert!(!batch.disconnected);
        fut1 = Box::pin(stream.next_events());
    }
    stream.cancel_wait();
    assert!(woken1.load(std::sync::atomic::Ordering::Acquire));
    assert!(matches!(
        fut1.as_mut().poll(&mut cx1),
        Poll::Ready(SessionEventBatch {
            disconnected: true,
            ..
        })
    ));

    // 2. Subsequent next_events() on the SAME stream still consumes newly emitted events!
    host.submit_turn(session.clone(), "AFTER_CANCEL_FFI".into())
        .unwrap();
    let mut saw_finished = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !saw_finished && Instant::now() < deadline {
        let mut fut = Box::pin(stream.next_events());
        let woken = Arc::new(AtomicBool::new(false));
        let waker = flag_waker(woken.clone());
        let mut cx = Context::from_waker(&waker);
        let batch = match fut.as_mut().poll(&mut cx) {
            Poll::Ready(batch) => batch,
            Poll::Pending => {
                while !woken.load(std::sync::atomic::Ordering::Acquire) && Instant::now() < deadline
                {
                    thread::sleep(Duration::from_millis(2));
                }
                match fut.as_mut().poll(&mut cx) {
                    Poll::Ready(batch) => batch,
                    Poll::Pending => panic!("expected Ready after wake on resumed stream"),
                }
            }
        };
        assert!(!batch.disconnected);
        if batch
            .events
            .iter()
            .any(|ev| matches!(ev, HostSessionEventInfo::TurnFinished { .. }))
        {
            saw_finished = true;
        }
    }
    assert!(
        saw_finished,
        "resumed next_events() after cancel_wait() must receive subsequent turn events"
    );

    // 3. close_stream() immediately shuts down the underlying connection and drops active_streams to 0
    // on the idle session (without waiting for any new session event!).
    let close_start = Instant::now();
    stream.close_stream();
    eventually(|| query_status(&cfg_path, &data_dir).is_ok_and(|st| st.active_streams == 0));
    assert!(
        close_start.elapsed() < Duration::from_secs(2),
        "close_stream must promptly terminate underlying reader and server subscription"
    );

    host.kill_session(session).unwrap();
    host.shutdown_shared_daemon().unwrap();
    host.close_host();
    let _ = stop_daemon(&cfg_path, &data_dir, Duration::from_secs(5));
    server.join().unwrap();
}
