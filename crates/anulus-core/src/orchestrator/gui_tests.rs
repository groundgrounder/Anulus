use super::*;
use crate::{RuntimeSettings, ledger::TaskStatus};
use std::sync::mpsc::RecvTimeoutError;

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
        fs::write(root.path().join("area/prompts/TASK-v1.md"), "# Fixture\n").unwrap();
        fs::write(
            root.path().join("area/plan.yaml"),
            "tasks:\n  - id: TASK\n    title: Example task\n",
        )
        .unwrap();
        let script = root.path().join("loop.py");
        fs::write(
            &script,
            r#"import os, sys, time, tty
tty.setraw(0)
print("PTY-READY", flush=True)
while True:
    value = bytearray()
    while True:
        key = os.read(0, 1)
        if not key:
            sys.exit()
        if key == b"\r":
            break
        value.extend(key)
    if value == b"exit":
        break
    if value == b"burst":
        for i in range(800):
            print(f"{i:04d}:" + "x" * 800, flush=True)
            if i < 20:
                time.sleep(.002)
        print("END-BURST", flush=True)
    else:
        print("RX " + value.decode().replace("\x1b[200~", "").replace("\x1b[201~", ""), flush=True)
"#,
        )
        .unwrap();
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
tui_args = ["-u", {script:?}]
[profiles]
general = [{{engine = "mock"}}]
"#,
        );
        let start = root.path().join("config.toml");
        fs::write(&start, config).unwrap();
        let config = Config::load(&start, root.path()).unwrap();
        let host = AnulusHost::new(
            config,
            HostOptions::new("sample", "/bin/false".into(), root.path().into()),
        )
        .unwrap();
        let parent = host
            .open_session(SessionRequest::new(Role::L2Interactive, "area", "general"))
            .unwrap();
        wait(|| {
            host.terminal_output(&parent)
                .is_some_and(|output| String::from_utf8_lossy(&output).contains("PTY-READY"))
        });
        Self { root, host, parent }
    }

    fn dispatch(&self, dir: &str) -> (String, String) {
        let identity = Identity {
            session_id: self.parent.clone(),
            role: Role::L2Interactive,
            workspace: "area".into(),
        };
        let result = self.host.state.lock().unwrap().call(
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
fn gui_atomic_pty_subscription_keeps_tail_and_continuous_stream() {
    let fixture = Fixture::new();
    fixture
        .host
        .write_user(&fixture.parent, b"burst\r")
        .unwrap();
    thread::sleep(Duration::from_millis(18));
    let (mut data, receiver) = fixture
        .host
        .subscribe_output_with_tail(&fixture.parent)
        .unwrap();
    assert!(data.starts_with(b"PTY-READY\n"));
    while !data.ends_with(b"END-BURST\n") {
        match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(chunk) => data.extend(chunk),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                panic!("PTY output incomplete")
            }
        }
    }
    let expected = (0..800)
        .map(|index| format!("{index:04}:{}\n", "x".repeat(800)))
        .collect::<String>();
    assert_eq!(data, format!("PTY-READY\n{expected}END-BURST\n").as_bytes());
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
            .pty
            .exit
            .is_some()
    );
    assert!(!host.state.lock().unwrap().registry.contains(&first_session));
    let (_, receiver) = host.subscribe_output_with_tail(&first_session).unwrap();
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
fn gui_forced_delivery_clears_busy_override_and_submits_once() {
    let fixture = Fixture::new();
    let host = &fixture.host;
    {
        let mut state = host.state.lock().unwrap();
        let session = state.pool.get_mut(&fixture.parent).unwrap();
        session.set_interaction(true, true, Some(true));
        session.enqueue("receipt".into()).unwrap();
    }
    assert!(host.session_snapshot(&fixture.parent).unwrap().busy);
    host.deliver_pending(&fixture.parent).unwrap();
    wait(|| {
        host.terminal_output(&fixture.parent)
            .is_some_and(|tail| String::from_utf8_lossy(&tail).contains("RX receipt"))
    });
    let snapshot = host.session_snapshot(&fixture.parent).unwrap();
    assert!(!snapshot.needs_manual_submit);
    assert_eq!(snapshot.pending_inbox_count, 0);
}

#[test]
fn gui_settings_round_trip_and_invalid_edits_leave_file_in_place() {
    let fixture = Fixture::new();
    let path = fixture.root.path().join("config.toml");
    let new = RuntimeSettings {
        external_editor: Some(vec!["editor".into(), "--wait".into()]),
        confirm_before_dispatch: false,
        ..fixture.host.runtime_settings()
    };
    fixture
        .host
        .update_runtime_settings(new, Some(&path))
        .unwrap();
    let read = Config::load(&path, fixture.root.path()).unwrap();
    assert!(!read.confirm_before_dispatch);
    assert_eq!(
        read.external_editor,
        Some(vec!["editor".into(), "--wait".into()])
    );
    assert_eq!(read.level2[0].id, "area");
    assert!(!fixture.host.runtime_settings().confirm_before_dispatch);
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
fn gui_write_user_bypasses_state_lock_and_ledger_cache_tracks_changes() {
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

    // Hold the main State mutex while another thread sends interactive keystrokes.
    let state_guard = host.state.lock().unwrap();
    let handle = host.input_handle(&fixture.parent).unwrap();
    let writer = thread::spawn(move || {
        handle.write_user(b"ping-lock-free\r").unwrap();
    });
    writer.join().unwrap();
    drop(state_guard);
    wait(|| {
        host.terminal_output(&fixture.parent)
            .is_some_and(|tail| String::from_utf8_lossy(&tail).contains("RX ping-lock-free"))
    });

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
            state.record_exited(id, (item, Vec::new(), None));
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
    let script = root.path().join("loop.py");
    fs::write(
        &script,
        r#"import os, sys, tty
tty.setraw(0)
print("PTY-READY", flush=True)
while True:
    ch = os.read(0, 1)
    if not ch:
        break
"#,
    )
    .unwrap();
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
tui_args = ["-u", {script:?}]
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
        host.terminal_output(&origin)
            .is_some_and(|out| String::from_utf8_lossy(&out).contains("PTY-READY"))
    });
    let identity = Identity {
        session_id: origin.clone(),
        role: Role::L2Interactive,
        workspace: "origin".into(),
    };
    let pending = host.state.lock().unwrap().call(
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

    let pending2 = host.state.lock().unwrap().call(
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
    assert_eq!(row.role, Role::L2Handoff);
    assert_eq!(row.workspace, "target");
    assert_eq!(row.handoff_origin.as_deref(), Some("origin"));
    assert_eq!(row.parent_session_id.as_deref(), Some(origin.as_str()));
}
