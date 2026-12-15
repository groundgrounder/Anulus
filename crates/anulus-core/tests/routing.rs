use anulus_core::{
    Config, StackCandidate,
    config::EXAMPLE_TOML,
    routing::{
        BUILTIN_PROFILES, FamilyRule, RoutingError, classify_model_family, select_l3_candidate,
        select_verify_candidate,
    },
};

fn candidate(engine: &str, model: Option<&str>, family: Option<&str>) -> StackCandidate {
    StackCandidate {
        engine: engine.into(),
        model: model.map(str::to_owned),
        model_family: family.map(str::to_owned),
    }
}

#[test]
fn family_rules_handle_explicit_provider_case_builtin_and_fallback() {
    let rules = [FamilyRule {
        prefix: "GPT-next".into(),
        family: "Custom".into(),
    }];
    for (model, explicit, fallback, expected) in [
        (
            Some("provider/gpt-next-1"),
            Some("Pinned"),
            Some("fallback"),
            "pinned",
        ),
        (
            Some("Provider/GpT-NeXT-1"),
            None,
            Some("fallback"),
            "custom",
        ),
        (Some("provider/region/CLAUDE-4"), None, None, "claude"),
        (Some("o3-mini"), None, None, "gpt"),
        (Some("mixtral-8x7b"), None, None, "mistral"),
        (Some("other"), None, Some("FALLBACK"), "fallback"),
        (Some("commandment"), None, None, "unknown"),
        (None, None, Some(" "), "unknown"),
    ] {
        assert_eq!(
            classify_model_family(model, explicit, fallback, &rules),
            expected
        );
    }
}

#[test]
fn locked_tracking_and_model_override_argv() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = Config::parse(EXAMPLE_TOML, temp.path(), temp.path()).unwrap();
    let locked = select_l3_candidate(&cfg, "general", None, None).unwrap();
    assert_eq!(
        locked.protocol_launch_spec(&cfg, false).unwrap().args,
        ["acp", "--model", "family-a-2"]
    );
    let candidates = [
        candidate("missing", None, None),
        candidate("engine-a", None, Some("old-family")),
    ];
    let tracking = select_l3_candidate(&cfg, "manual-profile", Some(&candidates), None).unwrap();
    assert_eq!(tracking.model, None);
    assert_eq!(
        tracking.protocol_launch_spec(&cfg, false).unwrap().args,
        ["acp"]
    );
    let override_model = select_l3_candidate(
        &cfg,
        "manual-profile",
        Some(&candidates),
        Some("provider/gemini-next"),
    )
    .unwrap();
    assert_eq!(override_model.model_family, "gemini");
    assert_eq!(
        override_model
            .protocol_launch_spec(&cfg, false)
            .unwrap()
            .args,
        ["acp", "--model", "provider/gemini-next"]
    );
    // Protocol engines without model_arg / protocol_model_arg pass model over RPC instead of CLI argv.
    let rpc_model = select_l3_candidate(
        &cfg,
        "general",
        Some(&[candidate("engine-b", None, None)]),
        Some("new"),
    )
    .unwrap();
    assert_eq!(rpc_model.model.as_deref(), Some("new"));
    assert_eq!(
        rpc_model.protocol_launch_spec(&cfg, false).unwrap().args,
        ["app-server", "--stdio"]
    );
    assert_eq!(BUILTIN_PROFILES.len(), 8);
    let custom_src = EXAMPLE_TOML.replace(
        "[profiles]",
        "[profiles]\nmy_profile = [{ engine = 'engine-b' }]",
    );
    let custom = Config::parse(&custom_src, temp.path(), temp.path()).unwrap();
    assert_eq!(
        select_l3_candidate(&custom, "my_profile", None, None)
            .unwrap()
            .engine,
        "engine-b"
    );
    assert_eq!(
        select_l3_candidate(&custom, "cheap", None, None).unwrap(),
        locked
    );
}

#[test]
fn known_family_uses_first_proven_alternate_and_all_verify_tiers() {
    let temp = tempfile::tempdir().unwrap();
    let source = EXAMPLE_TOML.replace(
        "[profiles]",
        "[profiles]\nverify_standard = [{ engine = 'engine-b', model_family = 'family-a' }, { engine = 'engine-a', model_family = 'family-c' }]\nverify_strict = [{ engine = 'engine-a', model_family = 'family-d' }, { engine = 'engine-b' }]",
    );
    let cfg = Config::parse(&source, temp.path(), temp.path()).unwrap();
    for (profile, expected) in [
        ("verify_cross", "family-b"),
        ("verify_standard", "family-c"),
        ("verify_strict", "family-d"),
    ] {
        assert_eq!(
            select_verify_candidate(&cfg, profile, "engine-a", "FAMILY-A", None)
                .unwrap()
                .model_family,
            expected
        );
    }
    let explicit = [
        candidate("engine-b", None, Some("family-a")),
        candidate("engine-a", None, Some("family-c")),
    ];
    assert_eq!(
        select_verify_candidate(
            &cfg,
            "verify_cross",
            "engine-a",
            "family-a",
            Some(&explicit)
        )
        .unwrap()
        .model_family,
        "family-c"
    );
    assert!(matches!(
        select_verify_candidate(
            &cfg,
            "verify_cross",
            "engine-a",
            "family-a",
            Some(&explicit[..1])
        ),
        Err(RoutingError::NoHeterogeneousCandidate(_))
    ));
}

#[test]
fn unknown_family_uses_other_engine_or_returns_explicit_error() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = Config::parse(EXAMPLE_TOML, temp.path(), temp.path()).unwrap();
    let chosen =
        select_verify_candidate(&cfg, "verify_strict", "engine-a", "unknown", None).unwrap();
    assert_eq!(chosen.engine, "engine-b");
    let same = [candidate("engine-a", Some("new-name"), Some("some-family"))];
    assert!(matches!(
        select_verify_candidate(&cfg, "verify_cross", "engine-a", "UNKNOWN", Some(&same)),
        Err(RoutingError::NoHeterogeneousCandidate(_))
    ));
}

#[test]
fn protocol_routes_models_independently_and_assembles_read_only_argv() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"
[level1]
id = "root"
path = "work"

[engines.sample]
program = "sample"
protocol = "acp"
protocol_args = ["acp", "--mode=write"]
protocol_read_only_args = ["--mode", "read"]

[profiles]
general = [{engine = "sample", model = "sample-model"}]
"#;
    let parse = |source| Config::parse(source, root.path(), root.path()).unwrap();
    let config = parse(source);
    let selected =
        anulus_core::routing::select_l3_candidate(&config, "general", None, Some("override"))
            .unwrap();
    assert_eq!(selected.model.as_deref(), Some("override"));
    assert_eq!(
        selected.protocol_launch_spec(&config, true).unwrap().args,
        ["acp", "--mode", "read"]
    );
    let source = source.replace(
        "protocol_read_only_args = [\"--mode\", \"read\"]",
        "protocol_read_only_args = [\"--mode\", \"read\"]\nprotocol_model_arg = \"--model=\"",
    );
    let config = parse(&source);
    assert_eq!(
        selected.protocol_launch_spec(&config, false).unwrap().args,
        ["acp", "--mode=write", "--model=override"]
    );
}
