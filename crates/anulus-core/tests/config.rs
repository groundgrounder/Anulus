use anulus_core::{
    BriefVersion,
    config::{
        ApprovalDecision, ApprovalMode, ApprovalPolicy, Config, EXAMPLE_TOML,
        evaluate_approval_command,
    },
};
use std::{fs, os::unix::fs::symlink, path::Path};

#[test]
fn loads_complete_config_from_file_and_resolves_paths() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let source = EXAMPLE_TOML.replace(
        "[approval]",
        "[paths]\nverify_report = 'checks/{task_id}-{brief_version}.md'\n\n[approval]",
    );
    fs::write(&path, source).unwrap();
    let config = Config::load(&path, root.path()).unwrap();
    assert_eq!(config.level1.id, "root");
    assert_eq!(config.level1.path, root.path().join("work"));
    assert_eq!(config.level2[0].id, "app/core");
    assert_eq!(
        config.level3[0].workspace.path,
        root.path().join("code/app-worker")
    );
    assert_eq!(config.level3[0].level2, config.level2[0].id);
    assert_eq!(config.engines.len(), 2);
    assert_eq!(config.engines["engine-a"].exec_args, ["exec"]);
    assert_eq!(config.engines["engine-a"].tui_args, ["interactive"]);
    assert_eq!(
        config.approval.allowlist_patterns().collect::<Vec<_>>(),
        ["^git status$"]
    );
    assert_eq!(
        config.approval.denylist_patterns().collect::<Vec<_>>(),
        ["^git status --ignored$"]
    );
    let task = config
        .resolve_task_paths("app/core", "TASK-1", BriefVersion::FIRST)
        .unwrap();
    assert_eq!(
        task.brief,
        root.path().join("work/app/prompts/TASK-1-v1.md")
    );
    assert_eq!(
        task.report,
        root.path().join("work/app/reports/TASK-1-v1.md")
    );
    assert_eq!(
        task.verify_report,
        root.path().join("work/app/checks/TASK-1-v1.md")
    );
    assert_eq!(
        task.evidence,
        root.path().join("artifacts/app/core/TASK-1-v1")
    );
    assert_eq!(
        config.resolve_ledger_path("app/core", "host-a").unwrap(),
        root.path().join("work/app/runs/host-a.jsonl")
    );
}

#[test]
fn uses_documented_defaults_and_config_relative_topology() {
    let root = tempfile::tempdir().unwrap();
    let source = "[level1]\nid = 'root'\npath = 'work'\n[engines.engine-a]\nprogram = 'engine-a'";
    let config = Config::parse(source, root.path(), root.path()).unwrap();
    assert_eq!(config.level1.path, root.path().join("work"));
    assert!(!config.confirm_before_dispatch);
    assert_eq!(config.approval.mode, ApprovalMode::Manual);
    assert_eq!(config.interactive_retry_limit, 20);
    assert_eq!(config.handoff_retry_limit, 2);
    assert_eq!(config.trial_min_samples, 5);
    let pty = &config.engines["engine-a"].pty_inject;
    assert!(pty.bracketed_paste);
    assert_eq!(pty.paste_submit_delay_ms, 120);
    assert_eq!(pty.submit_byte, 0x0d);
    assert_eq!(pty.idle_grace_ms, 3000);
    assert_eq!(
        config
            .resolve_task_paths("root", "TASK-1", BriefVersion::FIRST)
            .unwrap()
            .evidence,
        root.path().join("work/evidence/TASK-1-v1")
    );
}

#[test]
fn rejects_invalid_schema_and_dangerous_paths() {
    let root = tempfile::tempdir().unwrap();
    for (from, to, expected) in [
        ("id = \"app/core\"", "id = 'root'", "duplicate workspace ID"),
        ("path = \"~/work\"", "path = ' '", "invalid path"),
        (
            "level2 = \"app/core\"",
            "level2 = 'missing'",
            "unknown level2 workspace",
        ),
        ("path = \"~/work\"", "path = '../escape'", "parent path"),
        (
            "program = \"engine-a\"",
            "program = ' '",
            "invalid engine template",
        ),
        (
            "submit_byte = 0x0d",
            "submit_byte = 0x0a",
            "LF is forbidden",
        ),
        ("'^git status --ignored$'", "'['", "regex parse error"),
        (
            "{workspace}/{task_id}-{brief_version}",
            "../outside/{task_id}",
            "parent path",
        ),
        (
            "{workspace}/{task_id}-{brief_version}",
            "/outside/{task_id}",
            "outside the configured root",
        ),
        (
            "{workspace}/{task_id}-{brief_version}",
            "{unknown}",
            "invalid path template",
        ),
        ("[level1]", "[[level1]]", "invalid type"),
    ] {
        let error = Config::parse(
            &EXAMPLE_TOML.replacen(from, to, 1),
            root.path(),
            root.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains(expected),
            "expected {expected:?} in {error:?}"
        );
    }
    let cfg = Config::parse(EXAMPLE_TOML, root.path(), root.path()).unwrap();
    for task in ["../OTHER", "/OTHER", "."] {
        assert!(
            cfg.resolve_task_paths("app/core", task, BriefVersion::FIRST)
                .is_err()
        );
    }
    assert!(cfg.resolve_ledger_path("app/core", "../host").is_err());
    assert!(cfg.resolve_ledger_path("not-found", "host").is_err());
    fs::create_dir_all(root.path().join("work/app")).unwrap();
    symlink(root.path(), root.path().join("work/app/reports")).unwrap();
    assert!(
        cfg.resolve_task_paths("app/core", "TASK-1", BriefVersion::FIRST)
            .is_err()
    );
}

#[test]
fn expands_absolute_home_template_inside_trusted_evidence_root() {
    let root = tempfile::tempdir().unwrap();
    let source = EXAMPLE_TOML.replace(
        "{workspace}/{task_id}-{brief_version}",
        "~/artifacts/{workspace}/{task_id}-{brief_version}",
    );
    let cfg = Config::parse(&source, root.path(), root.path()).unwrap();
    assert_eq!(
        cfg.resolve_task_paths("app/core", "TASK-1", BriefVersion::FIRST)
            .unwrap()
            .evidence,
        root.path().join("artifacts/app/core/TASK-1-v1")
    );
}

#[test]
fn approval_modes_and_unconditional_manual_review() {
    use ApprovalDecision::{Approve, RequireManual};
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), root.path().join("escape")).unwrap();
    let deny =
        ApprovalPolicy::new(ApprovalMode::Denylist, &[".*"], &["^git status --ignored$"]).unwrap();
    let broad = ApprovalPolicy::new(
        ApprovalMode::Allowlist,
        &[".*"],
        &["^git status --ignored$"],
    )
    .unwrap();
    let allow = ApprovalPolicy::new(
        ApprovalMode::Allowlist,
        &["^git status$"],
        &["^git status --ignored$"],
    )
    .unwrap();
    let decide =
        |command, policy: &ApprovalPolicy| evaluate_approval_command(command, root.path(), policy);
    assert_eq!(
        decide("git status", &ApprovalPolicy::default()),
        RequireManual
    );
    assert_eq!(decide("git status", &allow), Approve);
    assert_eq!(decide("ls -la", &allow), RequireManual);
    for command in [
        "git status --short",
        "echo 'hello world'",
        "ls -la",
        "mkdir 'local folder'",
        "touch local.txt",
    ] {
        assert_eq!(decide(command, &deny), Approve, "{command}");
    }
    for command in [
        "",
        "  ",
        "sudo id",
        "rm -rf path",
        "rm -fr path",
        "rm --force --recursive path",
        "git push",
        "git reset --hard",
        "git -C . push",
        "touch /etc/settings",
        "touch ~/.ssh/key",
        "touch .ssh/key",
        "touch .git/config",
        "touch ../escape",
        "touch escape/key",
        "git status --ignored",
        "'git' status --ignored",
        "echo hello; git push",
        "echo hello\nls",
        "echo hello && ls",
        "echo hello | ls",
        "echo hello >/etc/settings",
        "echo $(date)",
        "echo 'unfinished",
        "bash -c 'echo hello'",
        "env git push",
        "find . -delete",
    ] {
        assert_eq!(decide(command, &deny), RequireManual, "{command}");
        assert_eq!(decide(command, &broad), RequireManual, "{command}");
    }
    assert_eq!(
        evaluate_approval_command("touch /etc/settings", Path::new("/"), &deny),
        RequireManual
    );
    assert_eq!(
        evaluate_approval_command("git status", Path::new("."), &deny),
        RequireManual
    );
}
