mod common;

use anulus_core::{
    AccessMode, BriefVersion, Event, EventKind, Plan, ReasonCode, Role, Usage,
    ledger::{
        ActiveJob, HeaderKind, LedgerDirectory, LedgerError, LightHeader, ScopedEvent, TaskStatus,
        Tier, append_event, derive_task_state, ensure_light_header, read_workspace_ledgers,
    },
};
use chrono::NaiveDate;
use common::event;
use std::{fs, sync::Barrier, thread};

const TIME: &str = "2026-05-12T08:00:00Z";

#[test]
fn interactive_turns_do_not_participate_in_task_state() {
    use anulus_core::ledger::PlanTask;
    let task = PlanTask {
        id: "TASK-1".into(),
        ..PlanTask::default()
    };
    let scoped = |event| ScopedEvent {
        workspace: "app".into(),
        event,
    };
    let mut delivered = event("delivered", TIME, EventKind::Delivered);
    delivered.brief_version = Some(BriefVersion::FIRST);
    let mut turn = event("turn", "2026-05-12T08:00:01Z", EventKind::InteractiveTurn);
    turn.role = EventKind::InteractiveTurn.default_record_role();
    turn.brief_version = Some("v9".parse().unwrap());
    assert_eq!(turn.role, Role::L2Interactive);
    assert_eq!(
        serde_json::to_value(&turn).unwrap()["event"],
        "interactive_turn"
    );
    let expected = derive_task_state("app", &task, &[scoped(delivered.clone())], &[]);
    assert_eq!(expected.pending_verify_version, Some(BriefVersion::FIRST));
    assert_eq!(
        derive_task_state(
            "app",
            &task,
            &[scoped(delivered), scoped(turn.clone())],
            &[]
        ),
        expected
    );
    assert_eq!(
        derive_task_state("app", &task, &[scoped(turn)], &[]),
        derive_task_state("app", &task, &[], &[])
    );
}

#[test]
fn loads_legacy_and_v2_plan_without_writing_and_tolerates_missing_fields() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plan.yaml");
    let legacy = "\u{feff}meta:\r\n  version: v1.4\r\n  updated: 2026-01-03\r\ntasks:\r\n  - id: TASK-1\r\n    title: 旧版任务\r\n    status: 已完成\r\n    brief_version: v2\r\n    report: reports/TASK-1-v2.md\r\n    received_at: 2026-01-01T12:00:00+08:00\r\n    depends_on: BASE\r\n";
    let current = "meta:\n  active_phase: Prototype\n  alternate_keys: [one, two]\ntasks:\n  - id: TASK-1\n    title: 新版任务\n    tier: 严格\n    depends_on: [BASE, PREP]\n    due: 2026-05-12\n  - id: TASK-2\n    title: Minimal\nopen_questions: [{id: Q-1, question: When?}]\ndecision_log: [{id: D-1, conclusion: Continue}]\n";
    for source in [legacy, current] {
        fs::write(&path, source).unwrap();
        let plan = Plan::load(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), source.as_bytes());
        let task = &plan.tasks[0];
        assert_eq!(task.id, "TASK-1");
        assert_eq!(task.disposition(), "继续");
        if source == legacy {
            assert_eq!(task.status.as_deref(), Some("已完成"));
            assert_eq!(task.brief_version.unwrap().to_string(), "v2");
            assert_eq!(task.depends_on, ["BASE"]);
            assert_eq!(
                task.received_at.as_deref(),
                Some("2026-01-01T12:00:00+08:00")
            );
            let state = derive_task_state("app", task, &[], &[]);
            assert_eq!(state.status, TaskStatus::Completed);
            assert_eq!(state.current_brief_version, Some("v2".parse().unwrap()));
            assert_eq!(state.next_brief_version, Some("v3".parse().unwrap()));
        } else {
            assert_eq!(task.tier, Tier::Strict);
            assert_eq!(task.depends_on, ["BASE", "PREP"]);
            assert_eq!(task.due.as_deref(), Some("2026-05-12"));
            assert_eq!(plan.tasks[1].tier, Tier::Standard);
            assert!(plan.tasks[1].depends_on.is_empty());
            assert_eq!(plan.open_questions.len(), 1);
            assert_eq!(plan.decision_log.len(), 1);
        }
    }
    fs::write(&path, "tasks: [").unwrap();
    assert!(
        matches!(Plan::load(&path), Err(LedgerError::Plan { path: named, .. }) if path == named)
    );
}

#[test]
fn merges_host_files_across_workspaces_by_instant_and_event_id() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app/runs");
    let docs = temp.path().join("docs/runs");
    let host_a = app.join("host-a.jsonl");
    let host_b = app.join("host-b.jsonl");
    let other = docs.join("host-a.jsonl");
    let earlier = event("e-02", "2026-05-12T10:00:02+02:00", EventKind::Dispatched);
    let duplicate = event("e-01", "2026-05-12T04:00:02-04:00", EventKind::Dispatched);
    let later = event("e-03", "2026-05-12T08:00:02.001Z", EventKind::Delivered);
    append_event(&host_a, &later).unwrap();
    append_event(&host_a, &duplicate).unwrap();
    let mut from_b = earlier;
    from_b.host = "host-b".into();
    append_event(&host_b, &from_b).unwrap();
    append_event(&other, &duplicate).unwrap();
    append_event(
        &other,
        &event("e-04", "2026-05-12T09:59:59+02:00", EventKind::VerifyPassed),
    )
    .unwrap();
    fs::write(app.join("README.txt"), "ignored").unwrap();

    let sources = [
        LedgerDirectory {
            workspace: "docs",
            directory: &docs,
        },
        LedgerDirectory {
            workspace: "app",
            directory: &app,
        },
    ];
    let rows = read_workspace_ledgers(&sources).unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.event.event_id.as_str())
            .collect::<Vec<_>>(),
        ["e-04", "e-01", "e-02", "e-03"]
    );
    assert_eq!(rows[1].workspace, "app");
    assert_eq!(rows[2].event.host, "host-b");
    assert_eq!(
        rows,
        read_workspace_ledgers(&[sources[1], sources[0]]).unwrap()
    );

    use std::io::Write;
    let mut file = fs::File::options().append(true).open(&host_b).unwrap();
    file.write_all(b"{ broken }\n").unwrap();
    let error = read_workspace_ledgers(&sources).unwrap_err();
    assert!(error.to_string().contains("host-b.jsonl:2:"));
    assert!(matches!(error, LedgerError::JsonLine { path, line: 2, .. } if path == host_b));
}

#[test]
fn concurrent_appends_leave_one_complete_line_per_event() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("runs");
    let path = dir.join("host-a.jsonl");
    let start = Barrier::new(6);
    thread::scope(|threads| {
        for worker in 0..6 {
            let path = &path;
            let start = &start;
            threads.spawn(move || {
                start.wait();
                for index in 0..15 {
                    let mut entry = event(
                        &format!("worker-{worker}-{index:02}"),
                        TIME,
                        EventKind::Delivered,
                    );
                    entry.summary = Some("换行\n这是一段较长的摘要。".repeat(1000));
                    append_event(path, &entry).unwrap();
                }
            });
        }
    });
    let rows = read_workspace_ledgers(&[LedgerDirectory {
        workspace: "app",
        directory: &dir,
    }])
    .unwrap();
    assert_eq!(rows.len(), 90);
    let contents = fs::read_to_string(&path).unwrap();
    assert!(contents.ends_with('\n'));
    assert_eq!(contents.lines().count(), 90);
    fs::write(&path, b"{truncated").unwrap();
    let error = append_event(&path, &event("new", TIME, EventKind::Failed)).unwrap_err();
    assert!(error.to_string().contains("missing its final newline"));
    assert_eq!(fs::read(&path).unwrap(), b"{truncated");
}

#[test]
fn event_and_reason_wire_names_and_observability_round_trip() {
    use EventKind::*;
    for (kind, name) in [
        (Dispatched, "dispatched"),
        (Replied, "replied"),
        (Aborted, "aborted"),
        (Delivered, "delivered"),
        (GapBlocked, "gap_blocked"),
        (ExternalBlocked, "external_blocked"),
        (VerifyStarted, "verify_started"),
        (VerifyPassed, "verify_passed"),
        (VerifyRework, "verify_rework"),
        (NeedsHuman, "needs_human"),
        (HumanSignedOff, "human_signed_off"),
        (LightDone, "light_done"),
        (ManualOverride, "manual_override"),
        (HandoffStarted, "handoff_started"),
        (HandoffDelivered, "handoff_delivered"),
        (HandoffEscalated, "handoff_escalated"),
        (Failed, "failed"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<EventKind>(serde_json::json!(name)).unwrap(),
            kind
        );
    }
    use ReasonCode::*;
    for (code, name) in [
        (Ok, "ok"),
        (TechBug, "tech_bug"),
        (SpecGap, "spec_gap"),
        (WhitelistGap, "whitelist_gap"),
        (EnvIssue, "env_issue"),
        (HumanGate, "human_gate"),
        (ExternalDep, "external_dep"),
        (ScopeConflict, "scope_conflict"),
    ] {
        assert_eq!(serde_json::to_value(code).unwrap(), name);
        assert_eq!(
            serde_json::from_value::<ReasonCode>(serde_json::json!(name)).unwrap(),
            code
        );
    }
    let usage = Usage {
        input_tokens: Some(30),
        output_tokens: Some(10),
        cache_read_tokens: Some(5),
        cache_write_tokens: None,
        reasoning_tokens: Some(3),
        cost_usd: Some(0.5),
        cost_estimated: true,
    };
    let mut original = event("e-01", "2026-05-12T10:00:02+02:00", Failed);
    original.role = Role::L2Handoff;
    original.access_mode = Some(AccessMode::ReadOnly);
    original.job_id = Some("job-a".into());
    original.batch_id = Some("batch-a".into());
    original.parent_job_id = Some("job-parent".into());
    original.session_id = Some("session-a".into());
    original.engine_session_id = Some("engine-session-a".into());
    original.exit_code = Some(0);
    original.signal = Some(15);
    original.usage = Some(usage);
    let mut wire = serde_json::to_value(&original).unwrap();
    assert_eq!(wire["session_id"], "session-a");
    assert_eq!(wire["role"], "L2_HANDOFF");
    assert_eq!(wire["access_mode"], "read_only");
    assert_eq!(wire["usage"]["cache_read_tokens"], 5);
    assert_eq!(wire["usage"]["reasoning_tokens"], 3);
    assert_eq!(wire["exit_code"], 0);
    assert_eq!(wire["signal"], 15);
    assert_eq!(
        serde_json::from_value::<Event>(wire.clone()).unwrap(),
        original
    );
    wire["ts"] = serde_json::json!("2026-05-12T10:00:02");
    assert!(serde_json::from_value::<Event>(wire).is_err());
    let sparse: Event = serde_json::from_value(serde_json::json!({
        "ts": TIME, "event_id": "light-1", "event": "light_done", "task_id": "TASK-1",
        "role": "L2_INTERACTIVE", "host": "host-a"
    }))
    .unwrap();
    assert_eq!(sparse.role, Role::L2Interactive);
    assert!(sparse.usage.is_none());
}

#[test]
fn derives_seven_statuses_versions_and_live_approval() {
    use EventKind::*;
    use TaskStatus::*;
    let task = Plan::parse("tasks: [{id: TASK-1, title: Test}]")
        .unwrap()
        .tasks
        .remove(0);
    let state = derive_task_state("app", &task, &[], &[]);
    assert_eq!(state.status, Pending);
    assert_eq!(state.current_brief_version, None);
    assert_eq!(state.next_brief_version, Some(BriefVersion::FIRST));
    for (kind, expected) in [
        (Dispatched, Running),
        (Replied, Running),
        (VerifyStarted, Running),
        (HandoffStarted, Running),
        (Delivered, PendingVerification),
        (VerifyRework, Rework),
        (EventKind::NeedsHuman, TaskStatus::NeedsHuman),
        (GapBlocked, Blocked),
        (ExternalBlocked, Blocked),
        (Aborted, Blocked),
        (Failed, Blocked),
        (HandoffEscalated, Blocked),
        (VerifyPassed, Completed),
        (HumanSignedOff, Completed),
        (LightDone, Completed),
        (ManualOverride, Completed),
        (HandoffDelivered, Completed),
    ] {
        let mut row = event("id", TIME, kind);
        row.brief_version = Some(BriefVersion::FIRST);
        row.job_id = Some("job-a".into());
        row.exit_code = Some(0);
        let row = ScopedEvent {
            workspace: "app".into(),
            event: row,
        };
        let state = derive_task_state("app", &task, std::slice::from_ref(&row), &[]);
        assert_eq!(state.status, expected, "{kind:?}");
        assert_eq!(
            state.status.as_str(),
            serde_json::to_value(expected).unwrap()
        );
        assert_eq!(state.current_brief_version, Some(BriefVersion::FIRST));
        assert_eq!(state.next_brief_version, Some("v2".parse().unwrap()));
        assert_eq!(
            state.pending_verify_version,
            (expected == PendingVerification).then_some(BriefVersion::FIRST)
        );

        let active = ActiveJob {
            workspace: "app",
            task_id: &task.id,
            job_id: "job-a",
            brief_version: BriefVersion::FIRST,
            awaiting_approval: true,
        };
        let state = derive_task_state("app", &task, std::slice::from_ref(&row), &[active]);
        assert_eq!(state.status, expected);
        assert_eq!(state.awaiting_approval, expected == Running);
    }
}

#[test]
fn ignores_old_versions_and_foreign_workspaces_while_parallel_work_remains_live() {
    let task = Plan::parse("tasks: [{id: TASK-1, title: Test}]")
        .unwrap()
        .tasks
        .remove(0);
    let mut current = event("e-01", TIME, EventKind::Delivered);
    current.brief_version = Some("v2".parse().unwrap());
    current.job_id = Some("job-a".into());
    let mut old = current.clone();
    old.event_id = "e-02".into();
    old.brief_version = Some(BriefVersion::FIRST);
    old.event = EventKind::Failed;
    let mut foreign = current.clone();
    foreign.event_id = "e-03".into();
    foreign.brief_version = Some("v5".parse().unwrap());
    let rows = [
        ScopedEvent {
            workspace: "other".into(),
            event: foreign,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: old,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: current,
        },
    ];
    let active = ActiveJob {
        workspace: "app",
        task_id: &task.id,
        job_id: "job-b",
        brief_version: "v2".parse().unwrap(),
        awaiting_approval: true,
    };
    let state = derive_task_state("app", &task, &rows, &[active]);
    assert_eq!(state.status, TaskStatus::Running);
    assert!(state.awaiting_approval);
    assert_eq!(state.next_brief_version, Some("v3".parse().unwrap()));
    let state = derive_task_state("app", &task, &rows, &[]);
    assert_eq!(state.status, TaskStatus::PendingVerification);
    assert_eq!(state.pending_verify_version, Some("v2".parse().unwrap()));
}

#[test]
fn headers_preserve_utf8_body_and_are_atomic_and_idempotent() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 5, 12).unwrap();
    let body = "# 中文正文\r\n\r\n```text\r\n> 这不是抬头\r\n```\r\n末尾";
    for (name, kind, expected) in [
        (
            "brief.md",
            HeaderKind::Brief { tier: "严格" },
            "> TASK-1 · v1 · 严格 · 2026-05-12\n\n",
        ),
        (
            "report.md",
            HeaderKind::Report {
                artifact_version: "a1b2c3d",
                status: "待验收",
            },
            "> TASK-1 · v1 · a1b2c3d · 2026-05-12 · 待验收\n\n",
        ),
        (
            "verify.md",
            HeaderKind::Report {
                artifact_version: "a1b2c3d",
                status: "已完成",
            },
            "> TASK-1 · v1 · a1b2c3d · 2026-05-12 · 已完成\n\n",
        ),
    ] {
        let file = temp.path().join(name);
        fs::write(&file, body).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let header = LightHeader {
            task_id: "TASK-1",
            brief_version: BriefVersion::FIRST,
            date,
            kind,
        };
        let count = thread::scope(|threads| {
            let handles: Vec<_> = (0..4)
                .map(|_| threads.spawn(|| ensure_light_header(&file, header).unwrap()))
                .collect();
            handles
                .into_iter()
                .map(|handle| usize::from(handle.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(count, 1);
        assert_eq!(
            fs::read(&file).unwrap(),
            format!("{expected}{body}").as_bytes()
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(!ensure_light_header(&file, header).unwrap());
        assert_eq!(
            fs::read(&file).unwrap(),
            format!("{expected}{body}").as_bytes()
        );
    }
    let invalid = temp.path().join("invalid.md");
    fs::write(&invalid, [0xff, 0x0a]).unwrap();
    assert!(
        ensure_light_header(
            &invalid,
            LightHeader {
                task_id: "TASK-1",
                brief_version: BriefVersion::FIRST,
                date,
                kind: HeaderKind::Brief { tier: "严格" }
            }
        )
        .is_err()
    );
    assert_eq!(fs::read(&invalid).unwrap(), [0xff, 0x0a]);
}

#[test]
fn tolerant_plan_parse_handles_nested_lists_fallbacks_shapes_and_line_numbers() {
    let source = concat!(
        "\u{feff}",
        r#"meta: not-a-map
open_questions: 42
issues: "bad"
decision_log:
  - id: T-01
    conclusion: ignore decision id for line lookup
tasks:
  - id: T-01
    name: Name Fallback
    tier: light
    brief_version: ""
    status: 123
    due: [2026-01-01]
    notes:
      - first note
      - 999
      - second note
    report:
      path: reports/T-01-v1.md
      extra: ignored
    acceptance_record:
      path: reports/T-01-v1-verify.md
    depends_on: [BASE, 42, "  "]
  - title: Missing ID skipped
  - id: "   "
    title: Blank ID skipped
  - id: 404
    title: Numeric ID skipped
  - stage: Stage Fallback
    id: "T-02"  # inline comment
    tier: unknown-tier
    brief_version: draft
    notes:
      nested: ignored
    report: 123
    depends_on: null
workflow:
  p1_tasks:
    - id: 'T-03'
      tier: 严格
      brief_version: v3
      notes: single line note
      report: reports/T-03-v3.md
      depends_on: T-01
  _tasks:
    - id: BAD-1
  a__tasks:
    - id: BAD-2
  Tasks:
    - id: BAD-3
phases:
  - id: PHASE-1
    core_tasks: [{ id: T-04, title: Flow One }, { id: T-05, name: Flow Two }]
archive_notes:
  2026: ok
  body: |
    id: T-01
"#
    );

    let plan = Plan::parse(source).unwrap();
    assert!(plan.meta.is_empty());
    assert!(plan.open_questions.is_empty());
    assert!(plan.issues.is_empty());
    assert_eq!(plan.decision_log.len(), 1);
    assert_eq!(
        plan.tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        ["T-01", "T-02", "T-03", "T-04", "T-05"]
    );

    let t1 = &plan.tasks[0];
    assert_eq!(t1.title, "Name Fallback");
    assert_eq!(t1.tier, Tier::Light);
    assert_eq!(t1.brief_version, None);
    assert_eq!(t1.status, None);
    assert_eq!(t1.due, None);
    assert_eq!(t1.notes.as_deref(), Some("first note\nsecond note"));
    assert_eq!(
        t1.report.as_deref(),
        Some(std::path::Path::new("reports/T-01-v1.md"))
    );
    assert_eq!(
        t1.acceptance_record.as_deref(),
        Some(std::path::Path::new("reports/T-01-v1-verify.md"))
    );
    assert_eq!(t1.depends_on, ["BASE"]);
    assert_eq!(t1.line, Some(8));

    let t2 = &plan.tasks[1];
    assert_eq!(t2.title, "Stage Fallback");
    assert_eq!(t2.tier, Tier::Standard);
    assert_eq!(t2.brief_version, None);
    assert_eq!(t2.notes, None);
    assert_eq!(t2.report, None);
    assert!(t2.depends_on.is_empty());
    assert_eq!(t2.line, Some(30));

    let t3 = &plan.tasks[2];
    assert_eq!(t3.title, "T-03");
    assert_eq!(t3.tier, Tier::Strict);
    assert_eq!(t3.brief_version.unwrap().to_string(), "v3");
    assert_eq!(t3.notes.as_deref(), Some("single line note"));
    assert_eq!(t3.depends_on, ["T-01"]);
    assert_eq!(t3.line, Some(39));

    assert_eq!(plan.tasks[3].title, "Flow One");
    assert_eq!(plan.tasks[3].line, Some(53));
    assert_eq!(plan.tasks[4].title, "Flow Two");
    assert_eq!(plan.tasks[4].line, Some(53));

    assert!(Plan::parse("tasks: [").is_err());
}

#[test]
fn plan_parse_repairs_bare_colons_preserving_line_numbers_and_rejects_broken_yaml() {
    let source = concat!(
        "meta:\r\n",
        "  note: 历史记录: 兼容说明\r\n",
        "tasks:\r\n",
        "  - id: T-01\r\n",
        "    title: 首项任务\r\n",
        "    outcome: 说明文字（返回 {ok: true, state} 详情）\r\n",
        "    notes: 参见 http://example.com/docs: 已确认 # 尾注\r\n",
        "  - id: T-02\r\n",
        "    title: 次项任务\r\n",
        "    notes: |\r\n",
        "      block: keep me unquoted: really\r\n",
        "    outcome: 待补充:\r\n",
        "  - id: T-03\r\n",
        "    title: 含引号和反斜杠\r\n",
        "    notes: 输出 \"ok: true\" 路径 a\\b\r\n",
        "  - id: T-04\r\n",
        "    title: 已加引号与流式对象保持原样\r\n",
        "    notes: \"已引号: 不改\"\r\n",
        "    extra: {ok: true, count: 2}\r\n",
        "    url: http://example.com:8080/health\r\n",
        "  - notes: |-\r\n",
        "      dash-block: keep: untouched\r\n",
        "    id: T-05\r\n",
        "    outcome: 紧跟块标量后的裸冒号: 已修复\r\n",
    );
    let plan = Plan::parse(source).unwrap();
    assert_eq!(
        plan.meta.get("note").and_then(|v| v.as_str()),
        Some("历史记录: 兼容说明")
    );
    assert_eq!(plan.tasks.len(), 5);
    assert_eq!(plan.tasks[0].id, "T-01");
    assert_eq!(plan.tasks[0].line, Some(4));
    assert_eq!(
        plan.tasks[0].notes.as_deref(),
        Some("参见 http://example.com/docs: 已确认")
    );
    assert_eq!(plan.tasks[1].id, "T-02");
    assert_eq!(plan.tasks[1].line, Some(8));
    assert_eq!(
        plan.tasks[1].notes.as_deref(),
        Some("block: keep me unquoted: really")
    );
    assert_eq!(plan.tasks[2].id, "T-03");
    assert_eq!(plan.tasks[2].line, Some(13));
    assert_eq!(
        plan.tasks[2].notes.as_deref(),
        Some("输出 \"ok: true\" 路径 a\\b")
    );
    assert_eq!(plan.tasks[3].id, "T-04");
    assert_eq!(plan.tasks[3].line, Some(16));
    assert_eq!(plan.tasks[3].notes.as_deref(), Some("已引号: 不改"));
    assert_eq!(plan.tasks[4].id, "T-05");
    assert_eq!(plan.tasks[4].line, Some(23));
    assert_eq!(
        plan.tasks[4].notes.as_deref(),
        Some("dash-block: keep: untouched")
    );

    // Ensure a bare colon with tab whitespace is also repaired.
    let with_tab = "tasks:\n  - id: TAB-1\n    title: Tab\n    notes: prefix:\tsuffix\n";
    let tab_plan = Plan::parse(with_tab).unwrap();
    assert_eq!(tab_plan.tasks[0].line, Some(2));
    assert_eq!(tab_plan.tasks[0].notes.as_deref(), Some("prefix:\tsuffix"));

    // Truly malformed YAML (including alongside a repairable bare-colon line) must still fail.
    for broken in [
        "tasks: [\n",
        "tasks:\n  - id: T-01\n    meta: {ok: true\n",
        "tasks:\n  - id: T-01\n    outcome: 说明（{ok: true}）\nbroken: [\n",
    ] {
        assert!(
            Plan::parse(broken).is_err(),
            "expected error for:\n{broken}"
        );
    }
}

#[test]
fn discover_plans_scans_two_levels_and_skips_symlinks_and_non_project_dirs() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let external = tempfile::tempdir().unwrap();

    fs::write(root.join("plan.yaml"), "tasks: []\n").unwrap();
    for rel in [
        "beta",
        "alpha",
        "group/sub",
        "a/b/c",
        ".hidden",
        "prompts",
        "reports",
        "handoffs",
        "runs",
        "evidence",
        "codex",
        "archive",
        "Archive",
        "node_modules",
        "target",
        "build",
        "dist",
        "vendor",
    ] {
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("plan.yaml"), "tasks: []\n").unwrap();
    }
    fs::write(external.path().join("plan.yaml"), "tasks: []\n").unwrap();
    symlink(external.path(), root.join("linked_dir")).unwrap();
    symlink(
        external.path().join("plan.yaml"),
        root.join("gamma/plan.yaml"),
    )
    .ok();
    fs::create_dir_all(root.join("linked_file")).unwrap();
    symlink(
        external.path().join("plan.yaml"),
        root.join("linked_file/plan.yaml"),
    )
    .unwrap();

    let discovered = anulus_core::ledger::discover_plans(root).unwrap();
    let summary: Vec<_> = discovered
        .iter()
        .map(|entry| (entry.project.as_deref(), entry.plan_path.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            (None, "plan.yaml"),
            (Some("alpha"), "alpha/plan.yaml"),
            (Some("beta"), "beta/plan.yaml"),
            (Some("group/sub"), "group/sub/plan.yaml"),
        ]
    );
}

#[test]
fn plan_parse_handles_multibyte_escape_without_panicking() {
    // Valid YAML whose flow-like substring inside a single-quoted scalar reaches
    // `extract_flow_id_values` -> `parse_yaml_scalar` -> `decode_double_quoted("\"\中\"")`,
    // plus a bare-colon scalar carrying `"\中"` that triggers `repair_bare_colon_scalars`.
    let source = concat!(
        "tasks:\n",
        "  - id: T-UTF8\n",
        "    title: Multibyte escape safety\n",
        "    notes: 'example { id: \"\\中\" } and \"\\文\"'\n",
        "  - id: T-REPAIR\n",
        "    title: bare: \"\\中\" # inline \"\\字\"\n",
    );
    let plan = Plan::parse(source).unwrap();
    assert_eq!(plan.tasks.len(), 2);
    assert_eq!(plan.tasks[0].id, "T-UTF8");
    assert_eq!(plan.tasks[0].line, Some(2));
    assert_eq!(plan.tasks[1].id, "T-REPAIR");
    assert_eq!(plan.tasks[1].line, Some(5));

    // Malformed YAML with double-quoted `"\中"` keys/values must also never panic.
    let malformed = "tasks:\n  - id: \"\\中\"\n    \"\\中\": value: extra\n";
    let _ = Plan::parse(malformed);
}

#[test]
fn ensure_light_header_rejects_fifo_oversized_and_five_field_brief_headers() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 5, 12).unwrap();
    let brief_header = LightHeader {
        task_id: "TASK-1",
        brief_version: BriefVersion::FIRST,
        date,
        kind: HeaderKind::Brief { tier: "strict" },
    };

    // 1. FIFO must be rejected immediately without blocking.
    let fifo = temp.path().join("blocked.md");
    let status = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(status.success(), "mkfifo failed");
    let err = ensure_light_header(&fifo, brief_header).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // 2. Oversized (>4 MiB) regular file must be rejected.
    let huge = temp.path().join("huge.md");
    fs::write(&huge, vec![b'a'; 4 * 1024 * 1024 + 1]).unwrap();
    let err = ensure_light_header(&huge, brief_header).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // 3. A 5-field report-like line is NOT recognized as a Brief header.
    let brief = temp.path().join("brief.md");
    let five_field = "> TASK-1 · v1 · art · 2026-05-12 · delivered\n\n# Body\n";
    fs::write(&brief, five_field).unwrap();
    assert!(ensure_light_header(&brief, brief_header).unwrap());
    let updated = fs::read_to_string(&brief).unwrap();
    assert!(updated.starts_with("> TASK-1 · v1 · strict · 2026-05-12\n\n"));
    assert!(updated.ends_with(five_field));
}

#[test]
fn append_cli_event_falls_back_to_engine_default_family() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let area = root.join("area");
    fs::create_dir_all(&area).unwrap();
    let config = anulus_core::Config::parse(
        r#"
[level1]
id = "root"
path = "."

[[level2]]
id = "area"
path = "area"

[engines.custom]
program = "echo"
protocol = "acp"
default_family = "vendor-x"

[profiles]
general = [{ engine = "custom" }]
"#,
        &root,
        &root,
    )
    .unwrap();
    let mut row = event("cli-1", TIME, EventKind::Delivered);
    row.engine = Some("custom".into());
    row.model = Some("opaque-model-id".into());
    row.model_family = None;
    anulus_core::ledger::append_cli_event(&config, "area", &mut row).unwrap();
    assert_eq!(row.model_family.as_deref(), Some("vendor-x"));
}

#[test]
fn versionless_aborted_does_not_regress_finalized_or_pending_verification_task() {
    let task = Plan::parse("tasks: [{id: TASK-1, title: Test}]")
        .unwrap()
        .tasks
        .remove(0);
    let mut aborted = event("abort-declined", "2026-05-12T09:00:00Z", EventKind::Aborted);
    aborted.brief_version = None;
    aborted.reason_code = Some(ReasonCode::HumanGate);

    let mut delivered = event("deliv-1", TIME, EventKind::Delivered);
    delivered.brief_version = Some(BriefVersion::FIRST);
    let rows = [
        ScopedEvent {
            workspace: "app".into(),
            event: delivered,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: aborted.clone(),
        },
    ];
    let state = derive_task_state("app", &task, &rows, &[]);
    assert_eq!(state.status, TaskStatus::PendingVerification);
    assert_eq!(state.pending_verify_version, Some(BriefVersion::FIRST));

    let mut passed = event("pass-1", TIME, EventKind::VerifyPassed);
    passed.brief_version = Some(BriefVersion::FIRST);
    let passed_rows = [
        ScopedEvent {
            workspace: "app".into(),
            event: passed,
        },
        ScopedEvent {
            workspace: "app".into(),
            event: aborted.clone(),
        },
    ];
    assert_eq!(
        derive_task_state("app", &task, &passed_rows, &[]).status,
        TaskStatus::Completed
    );

    let legacy_done = anulus_core::ledger::PlanTask {
        id: "TASK-1".into(),
        status: Some("已完成".into()),
        ..Default::default()
    };
    assert_eq!(
        derive_task_state(
            "app",
            &legacy_done,
            &[ScopedEvent {
                workspace: "app".into(),
                event: aborted,
            }],
            &[]
        )
        .status,
        TaskStatus::Completed
    );
}
