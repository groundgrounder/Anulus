use anulus_core::{
    Config, ProfileDescriptions, StackCandidate,
    config::EXAMPLE_TOML,
    routing::{
        FamilyRule, Profiles, RECOMMENDED_PROFILES, REQUIRED_PROFILES, RoutingError,
        classify_model_family, default_profile_description, effective_profile_descriptions,
        select_l3_candidate, select_verify_candidate,
    },
};

fn candidate(engine: &str, model: Option<&str>, family: Option<&str>) -> StackCandidate {
    StackCandidate {
        engine: engine.into(),
        model: model.map(str::to_owned),
        model_family: family.map(str::to_owned),
        thought_level: None,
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
    assert_eq!(REQUIRED_PROFILES, ["general", "verify"]);
    assert_eq!(
        RECOMMENDED_PROFILES,
        ["fast", "general", "code", "writing", "analysis", "verify"]
    );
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
fn aliases_preserve_exact_matches_and_fall_back_in_order() {
    let temp = tempfile::tempdir().unwrap();
    let mut cfg = Config::parse(EXAMPLE_TOML, temp.path(), temp.path()).unwrap();
    let primary = candidate("engine-a", None, Some("primary"));
    let alternate = candidate("engine-b", None, Some("alternate"));
    let execution_pairs = [
        ("fast", "cheap"),
        ("general", "default"),
        ("code", "code_strict"),
        ("analysis", "deep"),
        ("analysis", "hardcore"),
        ("deep", "hardcore"),
    ];
    for (canonical, old) in execution_pairs {
        for (configured, requested) in [(canonical, old), (old, canonical)] {
            cfg.profiles.clear();
            cfg.profiles
                .insert(configured.into(), vec![primary.clone()]);
            let select = |cfg: &Config| {
                select_l3_candidate(cfg, requested, None, None)
                    .unwrap()
                    .engine
            };
            assert_eq!(select(&cfg), "engine-a", "{requested} -> {configured}");
            cfg.profiles
                .insert(requested.into(), vec![alternate.clone()]);
            assert_eq!(select(&cfg), "engine-b", "{requested} exact");
        }
    }
    for general in ["general", "default"] {
        cfg.profiles.clear();
        cfg.profiles.insert(general.into(), vec![primary.clone()]);
        for profile in [
            "fast",
            "cheap",
            "code",
            "code_strict",
            "writing",
            "analysis",
            "deep",
            "hardcore",
        ] {
            assert_eq!(
                select_l3_candidate(&cfg, profile, None, None)
                    .unwrap()
                    .engine,
                "engine-a"
            );
        }
        assert!(matches!(
            select_l3_candidate(&cfg, "unconfigured", None, None),
            Err(RoutingError::MissingProfile(_))
        ));
    }

    let verify = |cfg: &Config, profile: &str| {
        select_verify_candidate(cfg, profile, "engine-c", "other", None)
            .unwrap()
            .engine
    };
    cfg.profiles.clear();
    cfg.profiles.insert("verify".into(), vec![primary.clone()]);
    for old in ["verify_cross", "verify_standard", "verify_strict"] {
        assert_eq!(verify(&cfg, old), "engine-a", "{old} -> verify");
    }
    cfg.profiles
        .insert("verify_standard".into(), vec![primary.clone()]);
    cfg.profiles.insert("verify_cross".into(), vec![alternate]);
    assert_eq!(verify(&cfg, "verify_cross"), "engine-b"); // exact
    assert_eq!(verify(&cfg, "verify_strict"), "engine-a"); // prefer verify
    cfg.profiles.remove("verify");
    assert_eq!(verify(&cfg, "verify"), "engine-b");
    assert_eq!(verify(&cfg, "verify_strict"), "engine-b");
    cfg.profiles.remove("verify_cross");
    assert_eq!(verify(&cfg, "verify"), "engine-a");
}

#[test]
fn thought_level_round_trips_and_rejects_invalid_text() {
    let temp = tempfile::tempdir().unwrap();
    let parse = |src: &str| Config::parse(src, temp.path(), temp.path());
    let source = EXAMPLE_TOML.replace(
        "model = \"family-a-2\"",
        "model = \"family-a-2\", thought_level = \"high\"",
    );
    let cfg = parse(&source).unwrap();
    let chosen = select_l3_candidate(&cfg, "general", None, None).unwrap();
    assert_eq!(chosen.thought_level.as_deref(), Some("high"));
    let encoded = toml::to_string(&cfg.profiles).unwrap();
    assert_eq!(
        toml::from_str::<anulus_core::routing::Profiles>(&encoded).unwrap(),
        cfg.profiles
    );
    let encoded_candidate = serde_json::to_value(&cfg.profiles["verify"][0]).unwrap();
    assert!(encoded_candidate.get("thought_level").is_none());
    for (literal, value) in [("   ", "   "), (r"\u0000", "\0")] {
        let invalid = source.replace(
            "thought_level = \"high\"",
            &format!("thought_level = \"{literal}\""),
        );
        assert!(parse(&invalid).is_err());
        let mut candidate = cfg.profiles["general"][0].clone();
        candidate.thought_level = Some(value.into());
        assert!(matches!(
            select_l3_candidate(&cfg, "general", Some(&[candidate]), None),
            Err(RoutingError::InvalidCandidate)
        ));
    }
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
fn known_family_falls_back_to_first_other_engine_with_unknown_family() {
    let temp = tempfile::tempdir().unwrap();
    let source = EXAMPLE_TOML.replace("default_family = \"family-b\"", "");
    let mut cfg = Config::parse(&source, temp.path(), temp.path()).unwrap();
    cfg.engines.get_mut("engine-a").unwrap().default_family = None;
    cfg.engines
        .insert("engine-c".into(), cfg.engines["engine-b"].clone());

    let rejected = [
        candidate("engine-a", None, None),
        candidate("engine-b", None, Some("family-a")),
    ];
    assert!(matches!(
        select_verify_candidate(&cfg, "verify", "engine-a", "family-a", Some(&rejected)),
        Err(RoutingError::NoHeterogeneousCandidate(_))
    ));
    let candidates = [
        rejected[0].clone(),
        candidate("engine-b", None, None),
        candidate("engine-c", None, None),
    ];
    let chosen =
        select_verify_candidate(&cfg, "verify", " ENGINE-A ", "family-a", Some(&candidates))
            .unwrap();
    assert_eq!(chosen.engine, "engine-b");
    assert_eq!(chosen.model_family, "unknown");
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

#[test]
fn builtin_and_effective_profile_descriptions_resolve_defaults_and_overrides() {
    for (id, expected) in [
        (
            "fast",
            "Small scoped changes: localized edits (1-4 files), copy/config tweaks, and targeted reworks",
        ),
        (
            "general",
            "Default everyday route: routine development, UI/multimodal tasks, cross-domain work, and fallback",
        ),
        (
            "code",
            "Complex code implementation: multi-module features, heavy refactoring, hard debugging, and full regressions",
        ),
        (
            "writing",
            "Long-form drafting, documentation, editing, and prose polish",
        ),
        (
            "analysis",
            "Deep read-only analysis and auditing: complex architecture and hard root-cause diagnosis (not for coding)",
        ),
        (
            "deep",
            "Deep read-only analysis and auditing: complex architecture and hard root-cause diagnosis (not for coding)",
        ),
        ("verify", "Independent heterogeneous read-only verification"),
    ] {
        assert!(RECOMMENDED_PROFILES.contains(&id) || id == "deep");
        assert_eq!(default_profile_description(id), Some(expected));
    }
    assert_eq!(default_profile_description("verify_light"), None);
    assert_eq!(default_profile_description("custom"), None);

    let sample = vec![candidate("engine-a", None, None)];
    let mut profiles = Profiles::new();
    profiles.insert("general".into(), sample.clone());
    profiles.insert("code".into(), sample.clone());
    profiles.insert("verify_light".into(), sample.clone());
    profiles.insert("undescribed_custom".into(), sample);

    let mut custom = ProfileDescriptions::new();
    custom.insert("code".into(), "Backend Rust implementation".into());
    custom.insert("verify_light".into(), "Fast scoped verification".into());
    custom.insert("verify".into(), "Unconfigured required override".into());
    custom.insert("orphan".into(), "Ignored orphan".into());

    let effective = effective_profile_descriptions(&profiles, &custom);
    assert_eq!(
        effective.get("general").map(String::as_str),
        default_profile_description("general")
    );
    assert_eq!(
        effective.get("code").map(String::as_str),
        Some("Backend Rust implementation")
    );
    assert_eq!(
        effective.get("verify_light").map(String::as_str),
        Some("Fast scoped verification")
    );
    assert_eq!(
        effective.get("verify").map(String::as_str),
        Some("Unconfigured required override")
    );
    assert!(!effective.contains_key("deep"));
    assert!(!effective.contains_key("undescribed_custom"));
    assert!(!effective.contains_key("orphan"));
}
