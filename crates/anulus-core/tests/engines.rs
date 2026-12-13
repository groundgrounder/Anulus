use anulus_core::{
    config::ProxyPlan,
    engines::{EngineAdapter, EngineLaunchPlan, ObservationInput, extract_observability},
    routing::LaunchSpec,
};
use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt};

#[test]
fn three_engines_get_private_configuration_and_distinct_launch_contexts() {
    let root = tempfile::tempdir().unwrap();
    let original = root.path().join("original");
    fs::create_dir(&original).unwrap();
    let marker = original.join(".mcp.json");
    fs::write(&marker, "existing project configuration").unwrap();
    let env = BTreeMap::from([
        ("ANULUS_BUS_ADDR".into(), "unix:///tmp/example.sock".into()),
        ("ANULUS_SESSION_ID".into(), "session-example".into()),
        ("ANULUS_ROLE".into(), "L3".into()),
        ("ANULUS_WORKSPACE".into(), "workspace/example".into()),
        ("ANULUS_SESSION_TOKEN".into(), "a".repeat(64)),
        ("ANULUS_JOB_ID".into(), "job-example".into()),
    ]);
    for (adapter, suffix) in [
        (EngineAdapter::Agy, ".gemini/config/mcp_config.json"),
        (EngineAdapter::Codex, ".codex/config.toml"),
        (EngineAdapter::Omp, ".mcp.json"),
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
        assert_eq!(
            plan.directory().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let path = plan.config_file.as_ref().unwrap();
        assert!(path.starts_with(plan.directory()) && path.ends_with(suffix));
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let source = fs::read_to_string(path).unwrap();
        if adapter == EngineAdapter::Codex {
            let cfg: toml::Value = toml::from_str(&source).unwrap();
            let entry = &cfg["mcp_servers"]["anulus"];
            assert_eq!(entry["command"].as_str(), executable.to_str());
            assert_eq!(entry["required"].as_bool(), Some(true));
            assert_eq!(entry["args"][0].as_str(), Some("mcp"));
            assert!(!source.contains(&env["ANULUS_SESSION_TOKEN"]));
        } else {
            let cfg: serde_json::Value = serde_json::from_str(&source).unwrap();
            let entry = &cfg["mcpServers"]["anulus"];
            assert_eq!(entry["command"].as_str(), executable.to_str());
            assert_eq!(entry["args"][0], "mcp");
            assert_eq!(
                entry["env"]["ANULUS_SESSION_TOKEN"],
                env["ANULUS_SESSION_TOKEN"]
            );
        }
        assert_eq!(
            plan.environment_value("ANULUS_JOB_ID").unwrap(),
            "job-example"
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
{"type":"init","conversation_id":"agy-example"}
{"type":"result","conversation_id":"agy-example","usage":{"input_tokens":7,"output_tokens":3,"thinking_tokens":2,"cache_read_tokens":1}}
"#,
        r#"{"type":"PLANNER_RESPONSE","model":"family-a-pro"}"#,
    );
    assert_eq!(agy.model.as_deref(), Some("family-a-pro"));
    assert_eq!(agy.engine_session_id.as_deref(), Some("agy-example"));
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

    let omp = extract(
        EngineAdapter::Omp,
        r#"
{"type":"session","id":"omp-example"}
{"type":"message_end","message":{"role":"assistant","model":"family-b-mini","usage":{"input":4,"output":2,"cacheRead":5,"reasoningTokens":1,"cost":{"total":0.25}}}}
{"type":"message_end","message":{"role":"user","model":"ignored","usage":{"input":800}}}
{"type":"message_end","message":{"role":"assistant","model":"family-b-mini","usage":{"input":7,"output":3,"cacheRead":6,"cost":{"total":0.5}}}}
"#,
        "",
    );
    assert_eq!(omp.model.as_deref(), Some("family-b-mini"));
    assert_eq!(omp.engine_session_id.as_deref(), Some("omp-example"));
    let usage = omp.usage.unwrap();
    assert_eq!(
        (
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            usage.reasoning_tokens
        ),
        (Some(11), Some(5), Some(11), Some(1))
    );
    assert_eq!(usage.cost_usd, Some(0.75));
    assert!(usage.cost_estimated);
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
