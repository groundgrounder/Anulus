mod common;

use anulus_core::{
    BriefVersion, Config, ErrorCode, EventKind, ReasonCode, Role,
    config::{ApprovalDecision, ApprovalMode, ApprovalPolicy, evaluate_approval_command},
    guardrails::validate_call_chain,
    ledger::{
        HeaderKind, LedgerDirectory, LightHeader, Plan, ScopedEvent, append_event,
        ensure_light_header, read_workspace_ledgers,
    },
    routing::select_verify_candidate,
    stats::{aggregate, export_markdown},
};
use std::{fs, os::unix::fs::symlink};

#[test]
fn development_commands_respect_manual_and_hard_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let policy =
        ApprovalPolicy::new(ApprovalMode::Denylist, &[] as &[&str], &["git show"]).unwrap();
    for cmd in [
        "cargo test",
        "cargo check",
        "cargo fmt --check",
        "cargo clippy",
        "git diff",
        "git log",
        "git branch --show-current",
        "rg spelling src",
        "pytest -q",
        "mkdir -p example/child",
        "head -n 5 README.md",
        "tail -n 2 README.md",
    ] {
        assert_eq!(
            evaluate_approval_command(cmd, root.path(), &policy),
            ApprovalDecision::Approve,
            "{cmd}"
        );
    }
    symlink("/", root.path().join("alias")).unwrap();
    for cmd in [
        "cat",
        "head",
        "tail",
        "wc",
        "stat",
        "git show",
        "git push",
        "git reset --hard",
        "sudo touch x",
        "rm -rf x",
        "cargo run",
        "pytest --override-ini",
        "rg --pre x .",
        "cat ../outside",
        "cat alias/etc/passwd",
        "cat .ssh/id",
        "cat .env",
        "mkdir -p .git/hooks",
        "echo x; true",
        "echo x\nwhoami",
    ] {
        assert_eq!(
            evaluate_approval_command(cmd, root.path(), &policy),
            ApprovalDecision::RequireManual,
            "{cmd}"
        );
    }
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
"#;
    let source = anulus_core::config::EXAMPLE_TOML.replace(
        "verify_cross = [{ engine = \"engine-a\" }, { engine = \"engine-b\" }]",
        "verify_cross = [{ engine = \"engine-a\" }, { engine = \"engine-unknown\" }, { engine = \"engine-b\" }]",
    );
    let config = Config::parse(&format!("{source}{extra}"), root.path(), root.path()).unwrap();
    let known =
        select_verify_candidate(&config, "verify_cross", " engine-a ", "family-a", None).unwrap();
    assert_eq!(known.engine, "engine-b");
    let unknown =
        select_verify_candidate(&config, "verify_cross", " engine-a ", " unknown ", None).unwrap();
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
fn yaml_null_lists_and_symlink_ledger_are_readable() {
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
        &common::event("event", "2026-01-01T00:00:00Z", EventKind::LightDone),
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
    assert_eq!(rows[0].event.event_id, "event");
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
