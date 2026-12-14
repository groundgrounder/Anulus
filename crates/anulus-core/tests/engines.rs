use anulus_core::{
    config::{HomeMode, ProxyPlan},
    engines::{
        EngineAdapter, EngineLaunchPlan, LaunchOptions, ObservationInput, extract_observability,
    },
    routing::{LaunchMode, LaunchSpec},
};
use chrono::{DateTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::SystemTime,
};

fn sample_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("ANULUS_BUS_ADDR".into(), "unix:///tmp/example.sock".into()),
        ("ANULUS_SESSION_ID".into(), "session-example".into()),
        ("ANULUS_ROLE".into(), "L3".into()),
        ("ANULUS_WORKSPACE".into(), "workspace/example".into()),
        ("ANULUS_SESSION_TOKEN".into(), "a".repeat(64)),
        ("ANULUS_JOB_ID".into(), "job-example".into()),
    ])
}

#[test]
fn three_engines_get_private_configuration_real_cwd_and_zero_secret_files() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original");
    fs::create_dir(&original).unwrap();
    let marker = original.join(".mcp.json");
    fs::write(&marker, "existing project configuration").unwrap();
    let env = sample_env();
    for (adapter, suffix) in [
        (EngineAdapter::Agy, ".gemini/config/mcp_config.json"),
        (EngineAdapter::Codex, ".codex/config.toml"),
        (EngineAdapter::Omp, "omp-plugin/mcp.json"),
    ] {
        let executable = root.path().join("anulus with spaces");
        let plan = EngineLaunchPlan::prepare(
            adapter,
            LaunchSpec {
                program: "engine-example".into(),
                args: vec!["--model".into(), "family-a-pro".into()],
            },
            &original,
            &executable,
            env.clone(),
            &ProxyPlan::Inherit,
        )
        .unwrap();
        assert_eq!(plan.configured_cwd, original);
        assert_eq!(
            plan.directory().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let path = plan.config_file.as_ref().unwrap();
        assert!(path.starts_with(plan.directory()) && path.ends_with(suffix));
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let source = fs::read_to_string(path).unwrap();
        assert!(!source.contains(&env["ANULUS_SESSION_TOKEN"]));
        if adapter == EngineAdapter::Codex {
            let cfg: toml::Value = toml::from_str(&source).unwrap();
            let entry = &cfg["mcp_servers"]["anulus"];
            assert_eq!(entry["command"].as_str(), executable.to_str());
            assert_eq!(entry["required"].as_bool(), Some(true));
            assert_eq!(entry["args"][0].as_str(), Some("mcp"));
        } else if adapter == EngineAdapter::Agy {
            let cfg: serde_json::Value = serde_json::from_str(&source).unwrap();
            let entry = &cfg["mcpServers"]["anulus"];
            assert_eq!(entry["command"].as_str(), executable.to_str());
            assert_eq!(entry["args"][0], "mcp");
        } else {
            let cfg: serde_json::Value = serde_json::from_str(&source).unwrap();
            let entry = &cfg["mcpServers"]["anulus"];
            assert_eq!(entry["type"], "stdio");
            assert_eq!(entry["command"], "./anulus-mcp.sh");
        }
        assert_eq!(
            plan.environment_value("ANULUS_JOB_ID").unwrap(),
            "job-example"
        );
        assert_eq!(
            plan.environment_value("ANULUS_SESSION_TOKEN").unwrap(),
            env["ANULUS_SESSION_TOKEN"].as_str()
        );
        let directory = plan.directory().to_owned();
        drop(plan);
        assert!(!directory.exists());
    }
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "existing project configuration"
    );
}

#[test]
fn native_mode_preserves_host_env_real_cwd_and_delivers_initial_prompt() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    let executable = root.path().join("anulus");
    let env = sample_env();
    let prompt = "[ANULUS START] role=L3 execution_cwd=\"/tmp/project\"";
    let baseline = portable_pty::CommandBuilder::new("true");

    for adapter in [EngineAdapter::Agy, EngineAdapter::Codex, EngineAdapter::Omp] {
        let plan = EngineLaunchPlan::prepare_with_options(
            adapter,
            LaunchSpec {
                program: "custom-wrapper".into(),
                args: vec!["--model".into(), "family-a-pro".into()],
            },
            &project,
            &executable,
            env.clone(),
            &ProxyPlan::Inherit,
            LaunchOptions {
                home_mode: HomeMode::Native,
                launch_mode: LaunchMode::Tui,
                initial_prompt: Some(prompt),
                initial_prompt_arg: None,
                observe_home: Some(root.path()),
            },
        )
        .unwrap();
        assert_eq!(plan.home_mode, HomeMode::Native);
        assert_eq!(plan.configured_cwd, project);
        if adapter == EngineAdapter::Agy {
            assert!(plan.agy_mcp_warmup);
            assert!(!plan.prompt_delivered_via_cli);
        } else {
            assert!(!plan.agy_mcp_warmup);
            assert!(plan.prompt_delivered_via_cli);
        }
        for key in [
            "HOME",
            "CODEX_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "TMPDIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            assert_eq!(
                plan.environment_value(key),
                baseline.get_env(key),
                "{adapter:?} modified {key}"
            );
        }
        let argv: Vec<String> = plan
            .argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        match adapter {
            EngineAdapter::Codex => {
                assert!(plan.config_file.is_none());
                assert!(
                    argv.iter()
                        .any(|arg| arg.starts_with("mcp_servers.anulus.command="))
                );
                assert!(
                    argv.iter()
                        .any(|arg| arg
                            == "mcp_servers.anulus.default_tools_approval_mode=\"approve\"")
                );
                assert_eq!(argv.last().map(String::as_str), Some(prompt));
            }
            EngineAdapter::Agy => {
                let path = plan.config_file.as_ref().unwrap();
                assert!(path.ends_with(".agents/plugins/anulus/mcp_config.json"));
                assert!(
                    !fs::read_to_string(path)
                        .unwrap()
                        .contains(&env["ANULUS_SESSION_TOKEN"])
                );
                assert!(argv.iter().any(|arg| arg == "--add-dir"));
                assert!(argv.iter().any(|arg| arg == "--settings"));
                assert!(!argv.iter().any(|arg| arg == "-i"));
            }
            EngineAdapter::Omp => {
                let path = plan.config_file.as_ref().unwrap();
                assert!(path.ends_with("omp-plugin/mcp.json"));
                assert!(
                    !fs::read_to_string(path)
                        .unwrap()
                        .contains(&env["ANULUS_SESSION_TOKEN"])
                );
                assert!(argv.iter().any(|arg| arg == "--plugin-dir"));
                assert!(argv.iter().any(|arg| arg.starts_with("--config=")));
                assert!(argv.iter().any(|arg| arg == "--only-mcp=anulus:anulus"));
                assert!(argv.iter().any(|arg| arg.starts_with("--session-id=")));
                assert_eq!(argv.last().map(String::as_str), Some(prompt));
            }
            EngineAdapter::Configured => unreachable!(),
        }
    }

    let generic = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Configured,
        LaunchSpec {
            program: "mock-cli".into(),
            args: Vec::new(),
        },
        &project,
        &executable,
        env.clone(),
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: Some(prompt),
            initial_prompt_arg: None,
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    assert!(!generic.prompt_delivered_via_cli);

    let custom_arg = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Configured,
        LaunchSpec {
            program: "mock-cli".into(),
            args: Vec::new(),
        },
        &project,
        &executable,
        env.clone(),
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: Some(prompt),
            initial_prompt_arg: Some("--prompt="),
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    assert!(custom_arg.prompt_delivered_via_cli);
    assert_eq!(
        custom_arg.argv().last().unwrap().to_string_lossy(),
        format!("--prompt={prompt}")
    );

    // Explicit initial_prompt_arg disables AgyMcpWarmup to prevent command collision.
    for initial_prompt in [Some(prompt), None] {
        let agy_custom = EngineLaunchPlan::prepare_with_options(
            EngineAdapter::Agy,
            LaunchSpec {
                program: "agy".into(),
                args: Vec::new(),
            },
            &project,
            &executable,
            env.clone(),
            &ProxyPlan::Inherit,
            LaunchOptions {
                home_mode: HomeMode::Native,
                launch_mode: LaunchMode::Tui,
                initial_prompt,
                initial_prompt_arg: Some("-i"),
                observe_home: Some(root.path()),
            },
        )
        .unwrap();
        assert!(!agy_custom.agy_mcp_warmup);
        assert_eq!(
            agy_custom.prompt_delivered_via_cli,
            initial_prompt.is_some()
        );
    }

    // Explicit --session-id on OMP is preserved without injecting a duplicate random UUID.
    let omp_custom_id = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Omp,
        LaunchSpec {
            program: "omp".into(),
            args: vec!["--session-id=custom-omp-session".into()],
        },
        &project,
        &executable,
        env,
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: None,
            initial_prompt_arg: None,
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    let session_id_flags: Vec<_> = omp_custom_id
        .argv()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .filter(|arg| arg == "--session-id" || arg.starts_with("--session-id="))
        .collect();
    assert_eq!(session_id_flags, vec!["--session-id=custom-omp-session"]);
}

#[test]
fn codex_native_trusts_both_linked_worktree_and_common_git_repo_root() {
    let root = tempfile::tempdir().unwrap();
    let main_repo = root.path().join("main-repo");
    let wt_admin = main_repo.join(".git/worktrees/wt-1");
    let linked_wt = root.path().join("main-repo-handoff-fix");
    let subdir = linked_wt.join("sub");
    fs::create_dir_all(&wt_admin).unwrap();
    fs::create_dir_all(&subdir).unwrap();
    fs::write(wt_admin.join("commondir"), "../..\n").unwrap();
    fs::write(
        linked_wt.join(".git"),
        format!("gitdir: {}\n", wt_admin.display()),
    )
    .unwrap();

    let plan = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Codex,
        LaunchSpec {
            program: "codex".into(),
            args: Vec::new(),
        },
        &subdir,
        Path::new("/bin/true"),
        sample_env(),
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: None,
            initial_prompt_arg: None,
            observe_home: Some(root.path()),
        },
    )
    .unwrap();
    let argv: Vec<String> = plan
        .argv()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let projects_arg = argv
        .iter()
        .find(|arg| arg.starts_with("projects="))
        .expect("missing projects override");
    let parsed: toml::Value = toml::from_str(projects_arg).expect("valid TOML inline table");
    let subdir_key = subdir.to_string_lossy();
    let main_canon = main_repo.canonicalize().unwrap();
    let main_key = main_canon.to_string_lossy();
    assert_eq!(
        parsed["projects"][subdir_key.as_ref()]["trust_level"].as_str(),
        Some("trusted")
    );
    assert_eq!(
        parsed["projects"][main_key.as_ref()]["trust_level"].as_str(),
        Some("trusted")
    );
}

#[test]
fn structured_observations_never_infer_missing_fields() {
    let extract = |adapter, stream, session_records| {
        extract_observability(
            adapter,
            ObservationInput {
                stream,
                session_records,
            },
        )
    };
    let agy = extract(
        EngineAdapter::Agy,
        r#"
{"event":"init","init":{"conversation_id":"agy-event-session"}}
{"event":"result","result":{"conversation_id":"agy-event-session","usage":{"input_tokens":7,"output_tokens":3,"thinking_tokens":2,"cache_read_tokens":1}}}
"#,
        r#"{"type":"PLANNER_RESPONSE","model":"family-a-pro","input_tokens":100,"output_tokens":50}"#,
    );
    assert_eq!(agy.model.as_deref(), Some("family-a-pro"));
    assert_eq!(agy.engine_session_id.as_deref(), Some("agy-event-session"));
    let usage = agy.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.reasoning_tokens
        ),
        (Some(7), Some(3), Some(1), Some(2))
    );
    assert_eq!(usage.cost_usd, None);

    // Agy TUI mode has non-JSON PTY output and sums PLANNER_RESPONSE usage from transcript_full.jsonl.
    let agy_tui = extract(
        EngineAdapter::Agy,
        "\x1b[2Jinteractive terminal text\r\n",
        r#"
{"type":"PLANNER_RESPONSE","model":"family-a-pro","input_tokens":10,"output_tokens":4,"cache_read_tokens":2,"thinking_tokens":1}
{"type":"PLANNER_RESPONSE","model":"family-a-pro","input_tokens":20,"output_tokens":6,"cache_read_tokens":8}
"#,
    );
    assert_eq!(agy_tui.model.as_deref(), Some("family-a-pro"));
    let tui_usage = agy_tui.usage.unwrap();
    assert_eq!(
        (
            tui_usage.input_tokens,
            tui_usage.output_tokens,
            tui_usage.cache_read_tokens,
            tui_usage.reasoning_tokens
        ),
        (Some(30), Some(10), Some(10), Some(1))
    );

    let codex = extract(
        EngineAdapter::Codex,
        r#"
{"type":"thread.started","thread_id":"codex-example"}
{"type":"turn.completed","usage":{"input_tokens":9,"output_tokens":4,"cached_input_tokens":3,"reasoning_output_tokens":2}}
"#,
        r#"{"type":"turn_context","payload":{"model":"family-b-mini"}}"#,
    );
    assert_eq!(codex.model.as_deref(), Some("family-b-mini"));
    assert_eq!(codex.engine_session_id.as_deref(), Some("codex-example"));
    let usage = codex.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.reasoning_tokens
        ),
        (Some(9), Some(4), Some(3), Some(2))
    );
    assert_eq!(usage.cost_usd, None);

    // OMP TUI mode has non-empty PTY bytes and must still fall back to session_records.
    let omp_tui = extract(
        EngineAdapter::Omp,
        "\x1b[?2004hOMP TUI banner\r\nWorking...\r\n",
        r#"
{"type":"session","id":"omp-tui-id","cwd":"/tmp/work"}
{"type":"message","message":{"role":"assistant","model":"family-b-mini","usage":{"input":15,"output":5,"cacheRead":3,"cost":{"total":0.12}}}}
"#,
    );
    assert_eq!(omp_tui.engine_session_id.as_deref(), Some("omp-tui-id"));
    assert_eq!(omp_tui.model.as_deref(), Some("family-b-mini"));
    let omp_usage = omp_tui.usage.unwrap();
    assert_eq!(
        (omp_usage.input_tokens, omp_usage.output_tokens),
        (Some(15), Some(5))
    );
    assert_eq!(omp_usage.cost_usd, Some(0.12));
    assert!(omp_usage.cost_estimated);

    for adapter in [
        EngineAdapter::Agy,
        EngineAdapter::Codex,
        EngineAdapter::Omp,
        EngineAdapter::Configured,
    ] {
        assert_eq!(
            extract(
                adapter,
                r#"{"model":"display-only","provider":"example"}"#,
                ""
            ),
            Default::default()
        );
    }
}

#[test]
fn native_observation_avoids_historical_and_claimed_sessions() {
    let root = tempfile::tempdir().unwrap();
    let fake_home = root.path().join("home");
    let project = root.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let old_dir = fake_home.join(".gemini/antigravity-cli/brain/old-conv/.system_generated/logs");
    let claimed_dir =
        fake_home.join(".gemini/antigravity-cli/brain/claimed-conv/.system_generated/logs");
    let fresh_dir =
        fake_home.join(".gemini/antigravity-cli/brain/fresh-conv/.system_generated/logs");
    for dir in [&old_dir, &claimed_dir, &fresh_dir] {
        fs::create_dir_all(dir).unwrap();
    }
    let now = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    fs::write(
        old_dir.join("transcript_full.jsonl"),
        "{\"type\":\"USER_INPUT\",\"created_at\":\"2020-01-01T00:00:00Z\"}\n{\"type\":\"PLANNER_RESPONSE\",\"model\":\"old-model\",\"input_tokens\":999}\n",
    )
    .unwrap();
    fs::write(
        claimed_dir.join("transcript_full.jsonl"),
        format!(
            "{{\"type\":\"USER_INPUT\",\"created_at\":\"{now}\"}}\n{{\"type\":\"PLANNER_RESPONSE\",\"model\":\"other-model\",\"input_tokens\":50}}\n"
        ),
    )
    .unwrap();

    let plan = EngineLaunchPlan::prepare_with_options(
        EngineAdapter::Agy,
        LaunchSpec {
            program: "agy".into(),
            args: Vec::new(),
        },
        &project,
        Path::new("/bin/true"),
        sample_env(),
        &ProxyPlan::Inherit,
        LaunchOptions {
            home_mode: HomeMode::Native,
            launch_mode: LaunchMode::Tui,
            initial_prompt: None,
            initial_prompt_arg: None,
            observe_home: Some(&fake_home),
        },
    )
    .unwrap();

    let claimed = BTreeSet::from(["claimed-conv".to_owned()]);
    // Before our conversation exists, observe must NOT steal old-conv or claimed-conv.
    assert_eq!(
        plan.observe_excluding("interactive text", &claimed),
        Default::default()
    );

    fs::write(
        fresh_dir.join("transcript_full.jsonl"),
        format!(
            "{{\"type\":\"USER_INPUT\",\"created_at\":\"{now}\",\"content\":\"session-example\"}}\n{{\"type\":\"PLANNER_RESPONSE\",\"model\":\"fresh-model\",\"input_tokens\":12,\"output_tokens\":3}}\n"
        ),
    )
    .unwrap();
    let observed = plan.observe_excluding("interactive text", &claimed);
    assert_eq!(observed.engine_session_id.as_deref(), Some("fresh-conv"));
    assert_eq!(observed.model.as_deref(), Some("fresh-model"));
    assert_eq!(observed.usage.unwrap().input_tokens, Some(12));
}
