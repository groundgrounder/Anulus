use anulus_core::{
    BriefVersion, EngineAdapter, ProtocolKind, ProtocolPermissionMode,
    config::{
        Config, EXAMPLE_TOML, HomeMode, HostDaemonConfig, HostUiClosePolicy, TuiConfig,
        TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage, resolve_default_config_path,
        resolve_default_data_dir,
    },
};
use std::{ffi::OsStr, fs, os::unix::fs::symlink, path::Path};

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
    assert_eq!(config.effective_protocol("engine-a"), ProtocolKind::Acp);
    let legacy_source = format!("trial_min_samples = 5\n{source}");
    let legacy = Config::parse(&legacy_source, root.path(), root.path()).unwrap();
    assert_eq!(legacy.handoff_retry_limit, 2);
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
    use anulus_core::{discover_protocol_agents, protocol_agent_presets};
    use std::os::unix::fs::PermissionsExt;

    let presets = protocol_agent_presets();
    let expected = [
        ("agy", "Antigravity", "agy", &["acp"][..]),
        ("omp", "Oh My Pi", "omp", &["--mode=acp"][..]),
        ("codex", "Codex", "codex", &["app-server", "--stdio"][..]),
        ("claude-code", "Claude Code", "claude-agent-acp", &[][..]),
        ("opencode", "OpenCode", "opencode", &["acp"][..]),
        ("hermes", "Hermes", "hermes", &["acp"][..]),
        ("pi", "Pi", "pi-acp", &[][..]),
        ("gemini", "Gemini CLI", "gemini", &["--acp"][..]),
        ("copilot", "GitHub Copilot", "copilot", &["--acp"][..]),
        ("kimi", "Kimi CLI", "kimi", &["acp"][..]),
        ("qwen", "Qwen Code", "qwen", &["--acp"][..]),
        ("goose", "Goose", "goose", &["acp"][..]),
        ("kiro", "Kiro CLI", "kiro-cli", &["acp"][..]),
    ];
    assert_eq!(presets.len(), expected.len());
    assert_eq!(anulus_core::config::protocol_agent_presets(), presets);
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let marker = root.path().join("must-not-run");
    for (index, (preset, (id, name, command, args))) in presets.iter().zip(expected).enumerate() {
        assert_eq!(preset.id, id);
        assert_eq!(preset.display_name, name);
        assert_eq!(preset.command, command);
        assert_eq!(preset.default_args, args);
        let (protocol, adapter) = match index {
            0 => (ProtocolKind::Acp, EngineAdapter::Agy),
            1 => (ProtocolKind::Acp, EngineAdapter::Omp),
            2 => (ProtocolKind::Codex, EngineAdapter::Codex),
            _ => (ProtocolKind::Acp, EngineAdapter::Configured),
        };
        assert_eq!((preset.protocol, preset.adapter), (protocol, adapter));
        let program = bin.join(command);
        fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let agents = discover_protocol_agents(Some(bin.as_os_str()));
    assert_eq!(agents.len(), presets.len());
    for (agent, preset) in agents.iter().zip(presets) {
        assert_eq!(agent.id, preset.id);
        assert_eq!(agent.display_name, preset.display_name);
        assert_eq!(agent.command, preset.command);
        assert_eq!(agent.protocol, preset.protocol);
        assert_eq!(agent.adapter, preset.adapter);
        assert_eq!(agent.default_args, preset.default_args);
        assert_eq!(
            agent.resolved_path,
            bin.join(preset.command).canonicalize().unwrap()
        );
    }

    fs::remove_file(bin.join("omp")).unwrap();
    symlink("agy", bin.join("omp")).unwrap();
    fs::set_permissions(bin.join("codex"), fs::Permissions::from_mode(0o600)).unwrap();
    let agents = discover_protocol_agents(Some(bin.as_os_str()));
    assert_eq!(agents.len(), 11);
    assert_eq!(agents[0].id, "agy");
    assert_eq!(agents[1].id, "claude-code");
    assert!(!marker.exists());
}

#[test]
fn builds_agent_paths_in_precedence_order() {
    use anulus_core::build_agent_search_paths;
    use std::{ffi::OsStr, path::Path};

    let path = build_agent_search_paths(
        Some(OsStr::new("/login:/bin::/login")),
        Some(OsStr::new("/current:/login:/user/.cargo/bin")),
        Some(Path::new("/user")),
    );
    let paths = std::env::split_paths(&path).collect::<Vec<_>>();
    let expected = [
        "/login",
        "/bin",
        "/current",
        "/user/.cargo/bin",
        "/user/.local/bin",
        "/user/.npm-global/bin",
        "/user/.bun/bin",
        "/user/.opencode/bin",
        "/user/.volta/bin",
        "/user/.claude/local",
        "/user/.hermes/bin",
        "/user/.mise/shims",
        "/user/.asdf/shims",
        "/user/.fnm/aliases/default/bin",
        "/user/.pnpm",
        #[cfg(target_os = "macos")]
        "/user/Library/pnpm",
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/bin",
        "/usr/sbin",
        "/sbin",
    ];
    assert_eq!(paths, expected.map(std::path::PathBuf::from));
    assert_eq!(
        build_agent_search_paths(None, None, None),
        build_agent_search_paths(None, None, Some(Path::new("/invalid:path")))
    );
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

#[test]
fn profile_descriptions_parse_validate_merge_and_preserve_legacy_configs() {
    use anulus_core::{
        AnulusHost, ProfileDescriptions, orchestrator::HostOptions,
        routing::MAX_PROFILE_DESCRIPTION_CHARS,
    };

    let root = tempfile::tempdir().unwrap();
    // Legacy config without `[profile_descriptions]` parses cleanly with empty map.
    let legacy = Config::parse(EXAMPLE_TOML, root.path(), root.path()).unwrap();
    assert!(legacy.profile_descriptions.is_empty());

    // Trims whitespace, ignores blank entries, and accepts exact 280 Unicode chars.
    let exact_280: String = "测".repeat(MAX_PROFILE_DESCRIPTION_CHARS);
    let valid_src = format!(
        r#"{EXAMPLE_TOML}
[profile_descriptions]
general = "  Routine team workflow  "
verify = "   "
code = "{exact_280}"
"#
    );
    let parsed = Config::parse(&valid_src, root.path(), root.path()).unwrap();
    assert_eq!(
        parsed
            .profile_descriptions
            .get("general")
            .map(String::as_str),
        Some("Routine team workflow")
    );
    assert!(!parsed.profile_descriptions.contains_key("verify"));
    assert_eq!(
        parsed.profile_descriptions.get("code").map(String::as_str),
        Some(exact_280.as_str())
    );

    // Rejects invalid keys, newlines, NUL bytes, and >280 chars.
    let too_long: String = "a".repeat(MAX_PROFILE_DESCRIPTION_CHARS + 1);
    for bad_section in [
        "[profile_descriptions]\n\"bad/key\" = \"ok\"\n".to_owned(),
        "[profile_descriptions]\n\"..\" = \"ok\"\n".to_owned(),
        "[profile_descriptions]\ngeneral = \"line1\\nline2\"\n".to_owned(),
        "[profile_descriptions]\ngeneral = \"line1\\rline2\"\n".to_owned(),
        "[profile_descriptions]\ngeneral = \"bad\\u0000text\"\n".to_owned(),
        format!("[profile_descriptions]\ngeneral = \"{too_long}\"\n"),
    ] {
        let error = Config::parse(
            &format!("{EXAMPLE_TOML}\n{bad_section}"),
            root.path(),
            root.path(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("profile description"),
            "unexpected error for {bad_section:?}: {error}"
        );
    }

    // Host persistence: legacy `update_full_settings` keeps on-disk `[profile_descriptions]`.
    let path = root.path().join("config.toml");
    let with_custom = EXAMPLE_TOML.replace(
        "[profiles]",
        "[profiles]\ncustom_route = [{ engine = \"engine-a\" }]",
    ) + "\n[profile_descriptions]\ngeneral = \"Disk general\"\ncustom_route = \"Custom route\"\n";
    fs::write(&path, &with_custom).unwrap();
    let host = AnulusHost::new(
        Config::load(&path, root.path()).unwrap(),
        HostOptions::new(
            "offline",
            root.path().join("anulus"),
            root.path().join("skills"),
        ),
    )
    .unwrap();
    assert_eq!(
        host.configured_profile_descriptions()
            .get("general")
            .map(String::as_str),
        Some("Disk general")
    );

    // Existing 5-arg signature must preserve on-disk `[profile_descriptions]`.
    host.update_full_settings(
        host.runtime_settings(),
        host.configured_workspaces(),
        host.configured_engines(),
        host.configured_profiles(),
        &path,
    )
    .unwrap();
    assert_eq!(
        Config::load(&path, root.path())
            .unwrap()
            .profile_descriptions
            .get("custom_route")
            .map(String::as_str),
        Some("Custom route")
    );

    // Three-way merge: external edit to an untouched built-in key is preserved while
    // deleted custom route's orphaned description is pruned.
    let mut disk: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    disk["profile_descriptions"]
        .as_table_mut()
        .unwrap()
        .insert("deep".into(), "External deep note".into());
    fs::write(&path, toml::to_string_pretty(&disk).unwrap()).unwrap();

    let mut next_profiles = host.configured_profiles();
    next_profiles.remove("custom_route");
    let mut next_descriptions = host.configured_profile_descriptions();
    next_descriptions.insert("general".into(), "  Updated general  ".into());
    next_descriptions.insert("verify".into(), "   ".into());
    host.update_full_settings_with_descriptions(
        host.runtime_settings(),
        host.configured_workspaces(),
        host.configured_engines(),
        next_profiles.clone(),
        next_descriptions,
        &path,
    )
    .unwrap();

    let reloaded = Config::load(&path, root.path()).unwrap();
    assert_eq!(
        reloaded
            .profile_descriptions
            .get("general")
            .map(String::as_str),
        Some("Updated general")
    );
    assert_eq!(reloaded.profile_descriptions.get("deep"), None);
    assert!(!reloaded.profile_descriptions.contains_key("custom_route"));
    assert!(!reloaded.profile_descriptions.contains_key("verify"));

    // Conflict detection when same description key was modified externally.
    let mut conflict_disk: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    conflict_disk["profile_descriptions"]
        .as_table_mut()
        .unwrap()
        .insert("general".into(), "Externally edited".into());
    let conflict_text = toml::to_string_pretty(&conflict_disk).unwrap();
    fs::write(&path, &conflict_text).unwrap();
    let mut conflicting_form = host.configured_profile_descriptions();
    conflicting_form.insert("general".into(), "Local conflicting edit".into());
    let err = host
        .update_full_settings_with_descriptions(
            host.runtime_settings(),
            host.configured_workspaces(),
            host.configured_engines(),
            next_profiles.clone(),
            conflicting_form,
            &path,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("conflict"));
    assert_eq!(fs::read_to_string(&path).unwrap(), conflict_text);

    // Clearing all descriptions removes `[profile_descriptions]` completely from TOML.
    let clean_host = AnulusHost::new(
        Config::load(&path, root.path()).unwrap(),
        HostOptions::new(
            "offline",
            root.path().join("anulus"),
            root.path().join("skills"),
        ),
    )
    .unwrap();
    clean_host
        .update_full_settings_with_descriptions(
            clean_host.runtime_settings(),
            clean_host.configured_workspaces(),
            clean_host.configured_engines(),
            clean_host.configured_profiles(),
            ProfileDescriptions::new(),
            &path,
        )
        .unwrap();
    let cleared_doc: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    assert!(!cleared_doc.contains_key("profile_descriptions"));
    assert!(clean_host.configured_profile_descriptions().is_empty());
}

#[test]
fn parses_host_and_tui_defaults_and_rejects_invalid_values() {
    let root = tempfile::tempdir().unwrap();
    let parse = |source: &str| Config::parse(source, root.path(), root.path());
    let defaults = parse(EXAMPLE_TOML).unwrap();
    assert_eq!(defaults.host, HostDaemonConfig::default());
    assert!(defaults.host.shared_daemon);
    assert_eq!(defaults.host.idle_timeout_sec, 30);
    assert_eq!(defaults.host.on_ui_close, HostUiClosePolicy::Detach);
    assert_eq!(defaults.tui, TuiConfig::default());
    assert_eq!(defaults.tui.language, TuiLanguage::En);
    assert_eq!(defaults.tui.theme, "catppuccin_mocha");
    assert_eq!(defaults.tui.keymap, TuiKeymapMode::Default);
    assert_eq!(defaults.tui.graphics_protocol, TuiGraphicsProtocol::Auto);
    assert!(defaults.tui.mouse);

    let custom = format!(
        r#"
{EXAMPLE_TOML}

[host]
shared_daemon = false
idle_timeout_sec = 120
on_ui_close = "auto_stop"

[tui]
language = "zh-hans"
theme = "nord"
keymap = "vim"
graphics_protocol = "kitty_unicode"
"#
    );
    let parsed = parse(&custom).unwrap();
    assert!(!parsed.host.shared_daemon);
    assert_eq!(parsed.host.idle_timeout_sec, 120);
    assert_eq!(parsed.host.on_ui_close, HostUiClosePolicy::AutoStop);
    assert_eq!(parsed.tui.language, TuiLanguage::Zh);
    assert_eq!(
        serde_json::to_string(&parsed.tui.language).unwrap(),
        "\"zh\""
    );
    assert_eq!(parsed.tui.theme, "nord");
    assert_eq!(parsed.tui.keymap, TuiKeymapMode::Vim);
    assert_eq!(
        parsed.tui.graphics_protocol,
        TuiGraphicsProtocol::KittyUnicode
    );

    for (alias, expected) in [
        ("en", TuiLanguage::En),
        ("en-us", TuiLanguage::En),
        ("EN_US", TuiLanguage::En),
        ("zh", TuiLanguage::Zh),
        ("zh-cn", TuiLanguage::Zh),
        ("ZH-HANS", TuiLanguage::Zh),
    ] {
        let src = format!("{EXAMPLE_TOML}\n[tui]\nlanguage = \"{alias}\"\n");
        assert_eq!(parse(&src).unwrap().tui.language, expected);
    }

    for invalid in [
        format!("{EXAMPLE_TOML}\n[host]\nidle_timeout_sec = 0\n"),
        format!("{EXAMPLE_TOML}\n[host]\nidle_timeout_sec = 86401\n"),
        format!("{EXAMPLE_TOML}\n[host]\nunknown_key = true\n"),
        format!("{EXAMPLE_TOML}\n[tui]\nunknown_key = true\n"),
        format!("{EXAMPLE_TOML}\n[tui]\ntheme = \"   \"\n"),
        format!("{EXAMPLE_TOML}\n[tui]\ntheme = \"bad\\ntheme\"\n"),
        format!("{EXAMPLE_TOML}\n[tui]\nlanguage = \"fr\"\n"),
    ] {
        assert!(parse(&invalid).is_err(), "expected error for: {invalid}");
    }
}

#[test]
fn desktop_full_save_preserves_host_and_tui_tables_and_dedicated_saves_preserve_rest() {
    use anulus_core::{AnulusHost, orchestrator::HostOptions, routing::ProfileDescriptions};

    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    let path = root.path().join("config.toml");
    let source = r#"
[level1]
id = "root"
path = "ws"

[engines.engine-a]
program = "engine-a"
protocol = "acp"

[profiles]
general = [{ engine = "engine-a" }]

[host]
shared_daemon = false
idle_timeout_sec = 90
on_ui_close = "auto_stop"

[tui]
language = "zh-cn"
theme = "tokyonight"
keymap = "vim"
graphics_protocol = "ascii"
"#;
    fs::write(&path, source).unwrap();

    let loaded = Config::load(&path, root.path()).unwrap();
    let host = AnulusHost::new(
        loaded,
        HostOptions::new(
            "offline",
            root.path().join("anulus"),
            root.path().join("skills"),
        ),
    )
    .unwrap();
    let mut settings = host.runtime_settings();
    settings.confirm_before_dispatch = true;
    host.update_full_settings_with_descriptions(
        settings,
        host.configured_workspaces(),
        host.configured_engines(),
        host.configured_profiles(),
        ProfileDescriptions::new(),
        &path,
    )
    .unwrap();

    let after_full = Config::load(&path, root.path()).unwrap();
    assert!(after_full.confirm_before_dispatch);
    assert!(!after_full.host.shared_daemon);
    assert_eq!(after_full.host.idle_timeout_sec, 90);
    assert_eq!(after_full.host.on_ui_close, HostUiClosePolicy::AutoStop);
    assert_eq!(after_full.tui.language, TuiLanguage::Zh);
    assert_eq!(after_full.tui.theme, "tokyonight");
    assert_eq!(after_full.tui.keymap, TuiKeymapMode::Vim);
    assert_eq!(after_full.tui.graphics_protocol, TuiGraphicsProtocol::Ascii);

    let updated_tui = TuiConfig {
        language: TuiLanguage::En,
        theme: "catppuccin_mocha".into(),
        keymap: TuiKeymapMode::Default,
        graphics_protocol: TuiGraphicsProtocol::KittyUnicode,
        mouse: false,
        editor: None,
    };
    let after_tui = after_full
        .save_tui_settings(updated_tui.clone(), &path)
        .unwrap();
    assert_eq!(after_tui.tui, updated_tui);
    assert!(!after_tui.tui.mouse);
    assert_eq!(after_tui.host, after_full.host);
    assert!(after_tui.confirm_before_dispatch);

    let updated_host = HostDaemonConfig {
        shared_daemon: true,
        idle_timeout_sec: 45,
        on_ui_close: HostUiClosePolicy::Detach,
    };
    let after_host = after_tui
        .save_host_daemon_settings(updated_host.clone(), &path)
        .unwrap();
    assert_eq!(after_host.host, updated_host);
    assert_eq!(after_host.tui, updated_tui);
    assert!(after_host.confirm_before_dispatch);

    let reloaded = Config::load(&path, root.path()).unwrap();
    assert_eq!(reloaded.host, updated_host);
    assert_eq!(reloaded.tui, updated_tui);
    assert!(reloaded.confirm_before_dispatch);
}

#[test]
fn resolves_default_config_and_data_paths_with_expected_precedence() {
    let home = Path::new("/tmp/anulus-home");
    assert_eq!(
        resolve_default_config_path(
            Some(Path::new("~/cli.toml")),
            Some(OsStr::new("~/env.toml")),
            Some(OsStr::new("/tmp/xdg-config")),
            home,
        ),
        home.join("cli.toml")
    );
    assert_eq!(
        resolve_default_config_path(
            Some(Path::new("   ")),
            Some(OsStr::new("~/env.toml")),
            Some(OsStr::new("/tmp/xdg-config")),
            home,
        ),
        home.join("env.toml")
    );
    assert_eq!(
        resolve_default_config_path(
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("~/xdg-cfg")),
            home,
        ),
        home.join("xdg-cfg/anulus/config.toml")
    );
    assert_eq!(
        resolve_default_config_path(None, None, None, home),
        home.join(".config/anulus/config.toml")
    );

    assert_eq!(
        resolve_default_data_dir(
            Some(OsStr::new("~/custom-data")),
            Some(OsStr::new("/tmp/xdg-data")),
            home,
        ),
        home.join("custom-data")
    );
    let expected_default = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Anulus")
    } else {
        Path::new("/tmp/xdg-data/anulus").to_path_buf()
    };
    assert_eq!(
        resolve_default_data_dir(None, Some(OsStr::new("/tmp/xdg-data")), home),
        expected_default
    );
    let expected_home_fallback = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Anulus")
    } else {
        home.join(".local/share/anulus")
    };
    assert_eq!(
        resolve_default_data_dir(Some(OsStr::new("  ")), None, home),
        expected_home_fallback
    );
}

#[test]
fn save_config_rejects_read_only_0444_file_and_supports_tui_editor_field() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let path = root.join("config.toml");
    let source = r#"
[level1]
id = "root"
path = "root"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{ engine = "demo" }]

[tui]
language = "en"
theme = "catppuccin_mocha"
editor = ["nvim", "--clean"]
"#;
    fs::write(&path, source).unwrap();

    // TuiConfig.editor loads cleanly and is preserved across save_tui_settings.
    let loaded = Config::load(&path, &home).unwrap();
    assert_eq!(
        loaded.tui.editor,
        Some(vec!["nvim".to_owned(), "--clean".to_owned()])
    );

    let mut next_tui = loaded.tui.clone();
    next_tui.theme = "tokyonight_night".into();
    let saved = loaded.save_tui_settings(next_tui, &path).unwrap();
    assert_eq!(
        saved.tui.editor,
        Some(vec!["nvim".to_owned(), "--clean".to_owned()])
    );

    // 0444 read-only config must not be overwritten via rename(2).
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    let before = fs::read(&path).unwrap();
    let mut attempt_tui = saved.tui.clone();
    attempt_tui.language = TuiLanguage::Zh;
    assert!(saved.save_tui_settings(attempt_tui, &path).is_err());
    assert!(
        saved
            .save_host_daemon_settings(HostDaemonConfig::default(), &path)
            .is_err()
    );
    let mut runtime = saved.runtime_settings();
    runtime.confirm_before_dispatch = true;
    assert!(Config::save_runtime_settings(&path, &home, &runtime).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

    // Legacy config lacking [tui].editor continues to parse with editor = None.
    let legacy = source.replace("editor = [\"nvim\", \"--clean\"]\n", "");
    let legacy_cfg = Config::parse(&legacy, &root, &home).unwrap();
    assert_eq!(legacy_cfg.tui.editor, None);

    // Invalid [tui].editor is rejected.
    let bad = source.replace("[\"nvim\", \"--clean\"]", "[\"\"]");
    assert!(Config::parse(&bad, &root, &home).is_err());
}

#[test]
fn federation_host_network_and_peers_parse_validate_and_preserve_on_save() {
    use anulus_core::{HostNetworkConfig, PeerTransport};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir_all(root.join("ws")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let path = root.join("config.toml");
    let valid_fp = "0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789abcdef";

    let source = format!(
        r#"
[level1]
id = "root"
path = "ws"

[engines.demo]
program = "true"
protocol = "acp"

[profiles]
general = [{{ engine = "demo" }}]

# Host federation comment
[host]
shared_daemon = true
idle_timeout_sec = 45
on_ui_close = "detach"
id = "node-alpha"

[host.network]
enabled = true
listen = "127.0.0.1:0"
allow_wildcard_bind = false

[peers.beta_ssh]
transport = "ssh"
ssh_target = "user@host-beta"
ssh_args = ["-p", "2222"]
remote_anulus = "anulus"
remote_config = "~/.config/anulus/config.toml"
remote_data_dir = "~/.local/share/anulus"

[peers.gamma_tls]
transport = "tls"
address = "127.0.0.1:7432"
cert_sha256 = "{valid_fp}"
token_file = "daemon/peer-tokens/gamma.token"
token_env = "ANULUS_GAMMA_TOKEN"
"#
    );
    fs::write(&path, &source).unwrap();

    let loaded = Config::load(&path, &home).unwrap();
    assert_eq!(loaded.host_id.as_deref(), Some("node-alpha"));
    assert_eq!(loaded.effective_host_id("fallback"), "node-alpha");
    assert_eq!(
        loaded.host_network,
        HostNetworkConfig {
            enabled: true,
            listen: Some("127.0.0.1:0".into()),
            allow_wildcard_bind: false,
        }
    );
    assert_eq!(loaded.peers.len(), 2);
    assert_eq!(loaded.peers["beta_ssh"].transport, PeerTransport::Ssh);
    assert_eq!(
        loaded.peers["beta_ssh"].ssh_target.as_deref(),
        Some("user@host-beta")
    );
    assert_eq!(loaded.peers["gamma_tls"].transport, PeerTransport::Tls);
    assert_eq!(
        loaded.peers["gamma_tls"].cert_sha256.as_deref(),
        Some(valid_fp)
    );

    // save_host_daemon_settings preserves [host].id, [host.network], [peers.*], and comments.
    let updated_host = HostDaemonConfig {
        shared_daemon: false,
        idle_timeout_sec: 90,
        on_ui_close: HostUiClosePolicy::AutoStop,
    };
    let saved = loaded
        .save_host_daemon_settings(updated_host.clone(), &path)
        .unwrap();
    assert_eq!(saved.host, updated_host);
    assert_eq!(saved.host_id.as_deref(), Some("node-alpha"));
    assert_eq!(saved.host_network, loaded.host_network);
    assert_eq!(saved.peers, loaded.peers);
    let raw = fs::read_to_string(&path).unwrap();
    assert!(raw.contains("# Host federation comment"));
    assert!(raw.contains("id = \"node-alpha\""));
    assert!(raw.contains("[host.network]"));
    assert!(raw.contains("[peers.beta_ssh]"));
    assert!(raw.contains("[peers.gamma_tls]"));

    // Re-loading preserves everything including full settings update round-trip.
    let reloaded = Config::load(&path, &home).unwrap();
    assert_eq!(reloaded.host_id.as_deref(), Some("node-alpha"));
    assert_eq!(reloaded.host_network, loaded.host_network);
    assert_eq!(reloaded.peers, loaded.peers);

    // Wildcard bind allowed only when allow_wildcard_bind = true.
    let base = "[level1]\nid = 'root'\npath = 'ws'\n[engines.demo]\nprogram = 'true'\nprotocol = 'acp'\n[profiles]\ngeneral = [{ engine = 'demo' }]\n";
    for addr in ["0.0.0.0:7432", "[::]:7432"] {
        let disallowed = format!("{base}[host.network]\nenabled = true\nlisten = '{addr}'\n");
        assert!(
            Config::parse(&disallowed, &root, &home).is_err(),
            "wildcard {addr} must be rejected without opt-in"
        );
        let allowed = format!(
            "{base}[host.network]\nenabled = true\nlisten = '{addr}'\nallow_wildcard_bind = true\n"
        );
        assert!(Config::parse(&allowed, &root, &home).is_ok());
    }

    // Invalid network, host.id, and peer configs must be rejected (including plaintext token).
    for bad_cfg in [
        format!("{base}[host]\nid = '../bad'\n"),
        format!("{base}[host.network]\nenabled = true\n"),
        format!("{base}[host.network]\nenabled = true\nlisten = 'not-an-addr'\n"),
        format!("{base}[peers.'../bad']\ntransport = 'ssh'\nssh_target = 'host'\n"),
        format!("{base}[peers.a]\ntransport = 'ssh'\nssh_target = '-oProxyCommand=bad'\n"),
        format!("{base}[peers.a]\ntransport = 'ssh'\nssh_target = ''\n"),
        format!("{base}[peers.a]\ntransport = 'ssh'\nssh_target = 'host with space'\n"),
        format!(
            "{base}[peers.a]\ntransport = 'ssh'\nssh_target = 'host'\naddress = '127.0.0.1:1'\n"
        ),
        format!(
            "{base}[peers.a]\ntransport = 'tls'\naddress = '127.0.0.1:7432'\ncert_sha256 = '{valid_fp}'\ntoken = 'plaintext-secret'\n"
        ),
        format!(
            "{base}[peers.a]\ntransport = 'tls'\naddress = 'bad'\ncert_sha256 = '{valid_fp}'\ntoken_env = 'TOK'\n"
        ),
        format!(
            "{base}[peers.a]\ntransport = 'tls'\naddress = '127.0.0.1:7432'\ncert_sha256 = 'deadbeef'\ntoken_env = 'TOK'\n"
        ),
        format!(
            "{base}[peers.a]\ntransport = 'tls'\naddress = '127.0.0.1:7432'\ncert_sha256 = '{valid_fp}'\n"
        ),
        format!(
            "{base}[peers.a]\ntransport = 'tls'\naddress = '127.0.0.1:7432'\ncert_sha256 = '{valid_fp}'\ntoken_file = '../escape.token'\n"
        ),
    ] {
        assert!(
            Config::parse(&bad_cfg, &root, &home).is_err(),
            "expected config rejection for:\n{bad_cfg}"
        );
    }
}
