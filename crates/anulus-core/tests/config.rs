use anulus_core::{
    BriefVersion, EngineAdapter,
    config::{ApprovalConfig, Config, EXAMPLE_TOML, HomeMode},
};
use std::{fs, os::unix::fs::symlink};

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
    assert_eq!(config.home_mode, HomeMode::Isolated);
    assert_eq!(config.approval, ApprovalConfig { indicator: true });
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
    assert_eq!(config.home_mode, HomeMode::Isolated);
    assert_eq!(config.approval, ApprovalConfig { indicator: true });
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
        (
            "indicator = true",
            "mode = 'denylist'",
            "unknown field `mode`",
        ),
        (
            "home_mode = \"isolated\"",
            "home_mode = \"invalid\"",
            "unknown variant",
        ),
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
fn resolves_home_mode_adapter_and_landlock_defaults_with_per_engine_overrides() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"
home_mode = "native"

[level1]
id = "root"
path = "work"

[engines.custom-codex]
program = "wrapper-bin"
adapter = "codex"
read_only_args = ["-s", "read-only"]
initial_prompt_arg = "--prompt"

[engines.by-basename]
program = "/usr/local/bin/agy"
home_mode = "isolated"

[engines.forced-landlock]
program = "omp"
enforce_landlock = true

[engines.explicit-generic]
program = "codex"
adapter = "generic"

[approval]
indicator = false
"#;
    let config = Config::parse(source, root.path(), root.path()).unwrap();
    assert_eq!(config.home_mode, HomeMode::Native);
    assert!(!config.approval.indicator);

    assert_eq!(
        config.effective_adapter("custom-codex"),
        EngineAdapter::Codex
    );
    assert_eq!(config.effective_home_mode("custom-codex"), HomeMode::Native);
    assert!(!config.should_enforce_landlock("custom-codex"));
    assert_eq!(
        config.engines["custom-codex"].read_only_args,
        ["-s", "read-only"]
    );
    assert_eq!(
        config.engines["custom-codex"].initial_prompt_arg.as_deref(),
        Some("--prompt")
    );

    assert_eq!(config.effective_adapter("by-basename"), EngineAdapter::Agy);
    assert_eq!(
        config.effective_home_mode("by-basename"),
        HomeMode::Isolated
    );
    assert!(config.should_enforce_landlock("by-basename"));

    assert_eq!(
        config.effective_adapter("forced-landlock"),
        EngineAdapter::Omp
    );
    assert_eq!(
        config.effective_home_mode("forced-landlock"),
        HomeMode::Native
    );
    assert!(config.should_enforce_landlock("forced-landlock"));

    assert_eq!(
        config.effective_adapter("explicit-generic"),
        EngineAdapter::Configured
    );
}
