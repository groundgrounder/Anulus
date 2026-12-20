use anulus_core::{
    BriefVersion, EngineAdapter, ProtocolKind, ProtocolPermissionMode,
    config::{Config, EXAMPLE_TOML, HomeMode},
};
use std::{fs, os::unix::fs::symlink};

#[test]
fn parses_optional_positive_turn_timeouts() {
    let root = tempfile::tempdir().unwrap();
    let parse = |source: &str| Config::parse(source, root.path(), root.path());
    let defaults = parse(EXAMPLE_TOML).unwrap();
    assert_eq!(defaults.first_response_timeout_sec, None);
    assert_eq!(defaults.turn_idle_timeout_sec, None);
    assert_eq!(defaults.turn_timeout_sec, None);
    let source = format!(
        "first_response_timeout_sec = 420\nturn_idle_timeout_sec = 45\nturn_timeout_sec = 1800\n{EXAMPLE_TOML}"
    );
    let configured = parse(&source).unwrap();
    assert_eq!(configured.first_response_timeout_sec, Some(420));
    assert_eq!(configured.turn_idle_timeout_sec, Some(45));
    assert_eq!(configured.turn_timeout_sec, Some(1800));
    for key in [
        "first_response_timeout_sec",
        "turn_idle_timeout_sec",
        "turn_timeout_sec",
    ] {
        let source = format!("{key} = 0\n{EXAMPLE_TOML}");
        assert!(
            parse(&source)
                .unwrap_err()
                .to_string()
                .contains(&format!("{key} must be greater than 0"))
        );
    }
}

#[test]
fn loads_complete_config_from_file_and_resolves_paths() {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let path = root.path().join("config.toml");
    let source = EXAMPLE_TOML.replace(
        "[profiles]",
        "[paths]\nverify_report = 'checks/{task_id}-{brief_version}.md'\n\n[profiles]",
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
    assert_eq!(config.effective_protocol("engine-a"), ProtocolKind::Acp);
    assert_eq!(config.effective_protocol("engine-b"), ProtocolKind::Codex);
    assert_eq!(config.engines["engine-a"].protocol_args, ["acp"]);
    assert_eq!(
        config.engines["engine-b"].protocol_args,
        ["app-server", "--stdio"]
    );
    assert_eq!(config.home_mode, HomeMode::Isolated);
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
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let source = "[level1]\nid = 'root'\npath = 'work'\n[engines.engine-a]\nprogram = 'engine-a'\nprotocol = 'acp'";
    let config = Config::parse(source, root.path(), root.path()).unwrap();
    assert_eq!(config.level1.path, root.path().join("work"));
    assert!(!config.confirm_before_dispatch);
    assert_eq!(config.home_mode, HomeMode::Isolated);
    assert_eq!(config.interactive_retry_limit, 20);
    assert_eq!(config.handoff_retry_limit, 2);
    assert_eq!(config.trial_min_samples, 5);
    assert_eq!(config.effective_protocol("engine-a"), ProtocolKind::Acp);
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
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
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
fn resolves_home_mode_adapter_protocol_and_landlock_defaults_with_per_engine_overrides() {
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

[engines.by-basename]
program = "/usr/local/bin/agy"
home_mode = "isolated"

[engines.forced-landlock]
program = "omp"
enforce_landlock = true

[engines.explicit-generic]
program = "codex"
adapter = "generic"
protocol = "acp"
"#;
    let config = Config::parse(source, root.path(), root.path()).unwrap();
    assert_eq!(config.home_mode, HomeMode::Native);

    assert_eq!(
        config.effective_adapter("custom-codex"),
        EngineAdapter::Codex
    );
    assert_eq!(
        config.effective_protocol("custom-codex"),
        ProtocolKind::Codex
    );
    assert_eq!(config.effective_home_mode("custom-codex"), HomeMode::Native);
    assert!(!config.should_enforce_landlock("custom-codex"));
    assert_eq!(
        config.engines["custom-codex"].read_only_args,
        ["-s", "read-only"]
    );

    assert_eq!(config.effective_adapter("by-basename"), EngineAdapter::Agy);
    assert_eq!(config.effective_protocol("by-basename"), ProtocolKind::Acp);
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
        config.effective_protocol("forced-landlock"),
        ProtocolKind::Acp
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
    assert_eq!(
        config.effective_protocol("explicit-generic"),
        ProtocolKind::Acp
    );
}

#[test]
fn protocol_options_require_protocol_on_generic_and_reject_bad_combinations() {
    let root = tempfile::tempdir().unwrap();
    let base = "[level1]\nid = 'root'\npath = 'work'\n[engines.sample]\nprogram = 'sample'\n";
    let parse = |extra| Config::parse(&format!("{base}{extra}"), root.path(), root.path());
    assert!(
        parse("")
            .unwrap_err()
            .to_string()
            .contains("missing protocol")
    );
    let config = parse(
        r#"
protocol = "codex"
protocol_args = ["app-server", "--stdio"]
protocol_permission_mode = "auto_approve"
protocol_env_unset = ["OLD"]
codex_sandbox = "workspace-write"
codex_approval_policy = "never"
protocol_env = { EXAMPLE = "value" }
"#,
    )
    .unwrap();
    assert_eq!(config.effective_protocol("sample"), ProtocolKind::Codex);
    let engine = &config.engines["sample"];
    assert_eq!(
        engine.protocol_permission_mode,
        Some(ProtocolPermissionMode::AutoApprove)
    );
    assert_eq!(engine.protocol_env["EXAMPLE"], "value");
    for protocol in ["acp", "codex"] {
        let legacy: anulus_core::config::EngineConfig = toml::from_str(&format!(
            "program = 'sample'\nprotocol = '{protocol}'\nprotocol_permission_mode = 'read_only'"
        ))
        .unwrap();
        assert_eq!(
            legacy.protocol_permission_mode,
            Some(ProtocolPermissionMode::Interactive)
        );
        assert!(
            toml::to_string(&legacy)
                .unwrap()
                .contains("protocol_permission_mode = \"interactive\"")
        );
    }
    for (extra, error) in [
        ("protocol = 'pty'", "unknown variant"),
        ("protocol = 'rpc'", "unknown variant"),
        ("tui_args = ['interactive']", "unknown field"),
        ("exec_args = ['exec']", "unknown field"),
        (
            "protocol = 'acp'\ncodex_sandbox = 'read-only'",
            "codex_sandbox",
        ),
        (
            "protocol = 'codex'\ncodex_sandbox = 'full-access'",
            "codex_sandbox",
        ),
        (
            "protocol = 'codex'\ncodex_approval_policy = 'always'",
            "codex_approval_policy",
        ),
        (
            "protocol = 'codex'\nprotocol_env = {'ANULUS_TOKEN' = 'wrong'}",
            "protocol environment",
        ),
        (
            "protocol = 'codex'\nprotocol_env = {'A=B' = 'wrong'}",
            "protocol environment",
        ),
        (
            "protocol = 'codex'\nprotocol_env_unset = [' ']",
            "protocol environment",
        ),
        (
            "protocol = 'codex'\nprotocol_args = [\"\\u0000\"]",
            "protocol arguments",
        ),
        (
            "protocol = 'codex'\nprotocol_env = { SAMPLE = \"\\u0000\" }",
            "protocol environment",
        ),
    ] {
        assert!(
            parse(extra).unwrap_err().to_string().contains(error),
            "{extra}"
        );
    }
}

#[test]
fn discovers_protocol_commands_without_launching_them() {
    use anulus_core::discover_protocol_agents;
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = root.path().join("must-not-run");
    for (command, mode) in [
        ("agy", 0o755),
        ("omp", 0o700),
        ("codex", 0o755),
        ("skip", 0o644),
    ] {
        let program = bin.join(command);
        fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(mode)).unwrap();
    }
    let agents = discover_protocol_agents(Some(bin.as_os_str()));
    assert_eq!(agents.len(), 3);
    for (index, id, protocol, adapter, args) in [
        (
            0,
            "agy",
            ProtocolKind::Acp,
            EngineAdapter::Agy,
            &["acp"][..],
        ),
        (
            1,
            "omp",
            ProtocolKind::Acp,
            EngineAdapter::Omp,
            &["--mode=acp"][..],
        ),
        (
            2,
            "codex",
            ProtocolKind::Codex,
            EngineAdapter::Codex,
            &["app-server", "--stdio"][..],
        ),
    ] {
        let agent = &agents[index];
        assert_eq!(agent.id, id);
        assert_eq!(agent.command, id);
        assert_eq!(agent.protocol, protocol);
        assert_eq!(agent.adapter, adapter);
        assert_eq!(agent.default_args, args);
        assert_eq!(agent.resolved_path, bin.join(id).canonicalize().unwrap());
    }
    fs::remove_file(bin.join("omp")).unwrap();
    symlink("agy", bin.join("omp")).unwrap();
    fs::remove_file(bin.join("codex")).unwrap();
    symlink("skip", bin.join("codex")).unwrap();
    let agents = discover_protocol_agents(Some(bin.as_os_str()));
    assert_eq!(
        agents
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        ["agy"]
    );
    assert!(!marker.exists());
}

#[test]
fn engine_updates_preserve_other_config_values_and_reject_broken_references() {
    use anulus_core::{AnulusHost, orchestrator::HostOptions};

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config.toml");
    let source = EXAMPLE_TOML.replace(
        "[profiles]",
        "[engines.proxy-only]\nprogram = 'proxy-only'\nprotocol = 'acp'\n\n[profiles]",
    ) + "\n[proxy]\nstrict_direct = true\n[[proxy.rules]]\nengines = ['proxy-only']\nenabled = false\n";
    fs::write(&path, &source).unwrap();
    let config = Config::load(&path, root.path()).unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new(
            "offline",
            root.path().join("anulus"),
            root.path().join("skills"),
        ),
    )
    .unwrap();
    let mut engines = host.configured_engines();
    engines
        .get_mut("engine-a")
        .unwrap()
        .protocol_env
        .insert("SAMPLE".into(), "VALUE".into());
    engines.insert("new-engine".into(), engines["engine-b"].clone());
    Config::save_engines(&path, root.path(), &engines).unwrap();
    let mut before: toml::Table = toml::from_str(&source).unwrap();
    let mut after: toml::Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    before.remove("engines");
    after.remove("engines");
    assert_eq!(before, after);
    engines.get_mut("new-engine").unwrap().program = "example".into();
    host.update_engines(engines.clone(), Some(&path)).unwrap();
    assert_eq!(Config::load(&path, root.path()).unwrap().engines, engines);
    assert_eq!(host.configured_engines(), engines);
    let bytes = fs::read(&path).unwrap();
    for (removed, expected) in [
        ("engine-a", "profile general"),
        ("proxy-only", "proxy rule"),
    ] {
        let mut invalid = engines.clone();
        invalid.remove(removed);
        assert!(
            host.update_engines(invalid.clone(), Some(&path))
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
        assert!(
            Config::save_engines(&path, root.path(), &invalid)
                .unwrap_err()
                .to_string()
                .contains(expected)
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let mut invalid = engines.clone();
    invalid.get_mut("engine-a").unwrap().codex_approval_policy = Some("never".into());
    assert!(host.update_engines(invalid.clone(), Some(&path)).is_err());
    assert!(Config::save_engines(&path, root.path(), &invalid).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(host.configured_engines(), engines);
}

#[test]
fn task_artifacts_reject_terminal_links_and_workspace_root_templates() {
    let temp = tempfile::tempdir().unwrap();
    let source = |report: &str| {
        format!(
            "[level1]\nid='root'\npath='.'\n[engines.mock]\nprogram='mock'\nprotocol='acp'\n[paths]\nreport='{report}'"
        )
    };
    let root = temp.path();
    for dir in ["prompts", "reports"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    fs::write(root.join("plan.yaml"), "tasks: []").unwrap();
    let resolve = |source: String| {
        Config::parse(&source, root, root)
            .unwrap()
            .resolve_task_paths("root", "TEST", BriefVersion::FIRST)
    };
    let valid = source("reports/{task_id}-{brief_version}.md");
    let paths = resolve(valid.clone()).unwrap();
    for artifact in [&paths.brief, &paths.report, &paths.verify_report] {
        symlink("../plan.yaml", artifact).unwrap();
        assert!(
            resolve(valid.clone())
                .unwrap_err()
                .to_string()
                .contains("symbolic link")
        );
        fs::remove_file(artifact).unwrap();
    }
    let root_level = source("{task_id}-{brief_version}.md");
    assert!(
        Config::parse(&root_level, root, root)
            .unwrap_err()
            .to_string()
            .contains("subdirectory")
    );
    assert_eq!(
        fs::read_to_string(root.join("plan.yaml")).unwrap(),
        "tasks: []"
    );
}
