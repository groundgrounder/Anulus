mod common;

use anulus_core::{
    BriefVersion, Config, ErrorCode, EventKind, ReasonCode, Role,
    guardrails::validate_call_chain,
    ledger::{
        HeaderKind, LedgerDirectory, LightHeader, Plan, ScopedEvent, append_event,
        ensure_light_header, read_workspace_ledgers,
    },
    routing::{select_l3_candidate, select_verify_candidate},
    stats::{aggregate, export_markdown},
};
use std::{fs, os::unix::fs::symlink};

#[test]
fn read_only_args_replace_conflicting_flags_and_preserve_others() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"
[level1]
id = "root"
path = "work"

[engines.custom-codex]
program = "wrapper"
adapter = "codex"
protocol_args = ["app-server", "--stdio", "-a", "on-request", "-s", "workspace-write"]
read_only_args = ["-s", "read-only"]
model_arg = "--model"

[engines.custom-agy]
program = "agy"
protocol_args = ["acp", "--mode", "accept-edits", "--sandbox"]
read_only_args = ["--mode", "plan"]
model_arg = "--model"

[profiles]
general = [{ engine = "custom-codex", model = "sample-model" }]
plan = [{ engine = "custom-agy", model = "sample-model" }]
"#;
    let config = Config::parse(source, root.path(), root.path()).unwrap();
    let codex_stack = select_l3_candidate(&config, "general", None, None).unwrap();
    let write_spec = codex_stack.protocol_launch_spec(&config, false).unwrap();
    assert_eq!(
        write_spec.args,
        [
            "app-server",
            "--stdio",
            "-a",
            "on-request",
            "-s",
            "workspace-write",
            "--model",
            "sample-model"
        ]
    );
    let ro_spec = codex_stack.protocol_launch_spec(&config, true).unwrap();
    assert_eq!(
        ro_spec.args,
        [
            "app-server",
            "--stdio",
            "-a",
            "on-request",
            "-s",
            "read-only",
            "--model",
            "sample-model"
        ]
    );

    let agy_stack = select_l3_candidate(&config, "plan", None, None).unwrap();
    let agy_ro = agy_stack.protocol_launch_spec(&config, true).unwrap();
    assert_eq!(
        agy_ro.args,
        [
            "acp",
            "--sandbox",
            "--mode",
            "plan",
            "--model",
            "sample-model"
        ]
    );
}

#[test]
fn bom_remains_first_and_header_is_idempotent() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("brief.md");
    fs::write(&path, "\u{feff}# 示例\r\n").unwrap();
    let header = LightHeader {
        task_id: "TASK-1",
        brief_version: BriefVersion::FIRST,
        date: "2026-01-01".parse().unwrap(),
        kind: HeaderKind::Brief { tier: "strict" },
    };
    assert!(ensure_light_header(&path, header).unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "\u{feff}> TASK-1 · v1 · strict · 2026-01-01\n\n# 示例\r\n"
    );
    assert!(!ensure_light_header(&path, header).unwrap());
}

#[test]
fn verifier_trims_engine_and_skips_unknown_when_family_is_known() {
    let root = tempfile::tempdir().unwrap();
    let extra = r#"
[engines.engine-unknown]
program = "engine-unknown"
protocol = "acp"
"#;
    let source = anulus_core::config::EXAMPLE_TOML.replace(
        "verify = [{ engine = \"engine-a\" }, { engine = \"engine-b\" }]",
        "verify = [{ engine = \"engine-a\" }, { engine = \"engine-unknown\" }, { engine = \"engine-b\" }]",
    );
    let config = Config::parse(&format!("{source}{extra}"), root.path(), root.path()).unwrap();
    let known = select_verify_candidate(&config, "verify", " engine-a ", "family-a", None).unwrap();
    assert_eq!(known.engine, "engine-b");
    let unknown =
        select_verify_candidate(&config, "verify", " engine-a ", " unknown ", None).unwrap();
    assert_eq!(unknown.engine, "engine-unknown");
}

#[test]
fn blank_target_is_rejected() {
    assert_eq!(
        validate_call_chain(Role::L2Interactive, &["workspace"], " ")
            .unwrap_err()
            .error_code,
        ErrorCode::ErrCycleDetected
    );
}

#[test]
fn yaml_null_lists_are_readable_and_symlink_ledgers_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    let plan = Plan::parse("open_questions:\ntasks: null\ndecision_log:\nissues: null\n").unwrap();
    assert!(
        plan.open_questions.is_empty()
            && plan.tasks.is_empty()
            && plan.decision_log.is_empty()
            && plan.issues.is_empty()
    );
    let actual = root.path().join("shard");
    append_event(
        &actual,
        &common::event(
            "symlinked-event",
            "2026-01-01T00:00:00Z",
            EventKind::LightDone,
        ),
    )
    .unwrap();
    let regular = root.path().join("host.jsonl");
    append_event(
        &regular,
        &common::event(
            "regular-event",
            "2026-01-01T00:00:01Z",
            EventKind::LightDone,
        ),
    )
    .unwrap();
    symlink(&actual, root.path().join("alias.jsonl")).unwrap();
    symlink(
        root.path().join("absent"),
        root.path().join("dangling.jsonl"),
    )
    .unwrap();
    let rows = read_workspace_ledgers(&[LedgerDirectory {
        workspace: "workspace",
        directory: root.path(),
    }])
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].event.event_id, "regular-event");
}

#[test]
fn verification_quality_is_attributed_to_the_actual_l3_family_and_model() {
    let mut delivery = common::event("delivery", "2026-01-01T00:00:00Z", EventKind::Delivered);
    delivery.job_id = Some("l3".into());
    delivery.model = Some("family-a-real".into());
    delivery.model_family = Some("family-a".into());
    let mut rows = vec![ScopedEvent {
        workspace: "workspace".into(),
        event: delivery,
    }];
    for (id, kind, reason) in [
        ("pass", EventKind::VerifyPassed, ReasonCode::Ok),
        ("tech", EventKind::VerifyRework, ReasonCode::TechBug),
        ("gap", EventKind::VerifyRework, ReasonCode::SpecGap),
    ] {
        let mut event = common::event(id, "2026-01-01T00:00:01Z", kind);
        event.job_id = Some(id.into());
        event.parent_job_id = Some("l3".into());
        event.reason_code = Some(reason);
        event.role = Role::Verify;
        event.model = Some("family-b-verifier".into());
        event.model_family = Some("family-b".into());
        rows.push(ScopedEvent {
            workspace: "workspace".into(),
            event,
        });
    }
    let report = aggregate(&rows, Default::default(), 5).unwrap();
    assert_eq!(report.overall.total_runs, 4);
    assert_eq!(report.l3_attributed_quality.len(), 1);
    let quality = &report.l3_attributed_quality[0];
    assert_eq!(quality.model_family, "family-a");
    assert_eq!(quality.model.as_deref(), Some("family-a-real"));
    assert_eq!(
        (
            quality.verify_passed,
            quality.verify_rework,
            quality.tech_bug
        ),
        (1, 2, 1)
    );
    assert!(export_markdown(&report).contains("| family-a | family-a-real | 1 | 2 | 1 |"));
}
