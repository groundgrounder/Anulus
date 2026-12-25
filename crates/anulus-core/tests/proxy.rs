use anulus_core::config::{
    Config, ProxyConfig, ProxyOverride, ProxyPlan, ProxyProfile,
    proxy::{
        apply_proxy_to_protocol, apply_proxy_to_protocol_with_inherited,
        validate_inherited_proxy_env,
    },
    resolve_proxy_plan,
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    process::Command,
};

#[test]
fn engine_model_family_priority_overrides_and_system_inheritance() {
    let root = tempfile::tempdir().unwrap();
    let source = format!(
        "{}\n{}",
        anulus_core::config::EXAMPLE_TOML,
        r#"
[proxy]
default_profile = "local"

[proxy.profiles.local.env]
HTTPS_PROXY = "http://127.0.0.1:8181"

[proxy.profiles.alternate.env]
HTTPS_PROXY = "http://127.0.0.1:8282"

[[proxy.rules]]
engines = ["engine-a"]

[[proxy.rules]]
model_families = ["FAMILY-B"]
engines = ["engine-a"]
profile = "alternate"

[[proxy.rules]]
models = ["family-a-pro*"]

[[proxy.rules]]
models = ["family-a-pro*"]
profile = "alternate"

[[proxy.rules]]
models = ["family-b-private"]
enabled = false
"#
    );
    let mut config = Config::parse(&source, root.path(), root.path()).unwrap();
    let choose = |engine, model, family, default_family, session| {
        let plan = resolve_proxy_plan(
            &config.proxy,
            engine,
            model,
            family,
            default_family,
            &session,
        )
        .unwrap();
        match plan {
            ProxyPlan::Enabled(profile) => profile.env["HTTPS_PROXY"]
                .rsplit(':')
                .next()
                .unwrap()
                .to_owned(),
            ProxyPlan::Inherit => "inherit".into(),
            ProxyPlan::Direct => "direct".into(),
        }
    };
    use ProxyOverride::*;
    assert_eq!(
        choose("engine-a", Some("other"), None, None, FollowRules),
        "8181"
    );
    assert_eq!(
        choose(
            "engine-b",
            Some("provider-x/FAMILY-A-PRO-v2"),
            None,
            None,
            FollowRules
        ),
        "8181"
    );
    assert_eq!(
        choose("engine-b", Some("family-b-mini"), None, None, FollowRules),
        "inherit"
    );
    assert_eq!(
        choose("engine-a", None, None, Some("family-b"), FollowRules),
        "8282"
    );
    assert_eq!(
        choose(
            "engine-a",
            Some("family-a-pro"),
            Some("family-b"),
            None,
            FollowRules
        ),
        "8181"
    );
    assert_eq!(
        choose(
            "engine-a",
            Some("family-b-private"),
            Some("family-b"),
            None,
            FollowRules
        ),
        "inherit"
    );
    assert_eq!(
        choose("engine-a", Some("family-a-pro"), None, None, ForceDisable),
        "direct"
    );
    assert_eq!(
        choose(
            "engine-b",
            Some("family-b-mini"),
            None,
            None,
            ForceEnable(None)
        ),
        "8181"
    );
    assert_eq!(
        choose(
            "engine-b",
            Some("family-b-mini"),
            None,
            None,
            ForceEnable(Some("alternate".into()))
        ),
        "8282"
    );
    config.proxy.strict_direct = true;
    assert!(matches!(
        resolve_proxy_plan(&config.proxy, "engine-b", None, None, None, &FollowRules).unwrap(),
        ProxyPlan::Direct
    ));
}

#[test]
fn protocol_proxy_assembly_executes_wrapper_shell_and_preserves_untrusted_argv() {
    let root = tempfile::tempdir().unwrap();
    let profile: ProxyProfile = toml::from_str(
        r#"
pre_command = "echo preflight-output; export PRE_RAN=pre"
wrapper = ["sh", "-c", "export WRAPPER_RAN=wrapper; exec \"$@\"", "example-wrapper"]
[env]
HTTPS_PROXY = "http://127.0.0.1:8181"
NO_PROXY = "example.invalid,localhost"
"#,
    )
    .unwrap();
    let tricky = [
        "white space",
        "quotes \"' 中文",
        concat!("$", "(touch unintended)"),
        "; touch unintended",
    ];
    let mut args = vec![
        OsString::from("-c"),
        OsString::from(
            r#"printf '%s\n' "$PRE_RAN" "$WRAPPER_RAN" "$HTTPS_PROXY" "$https_proxy" "${all_proxy-unset}" "$NO_PROXY" "$no_proxy" "$@""#,
        ),
        OsString::from("example"),
    ];
    args.extend(tricky.iter().map(OsString::from));
    let parent = BTreeMap::from([
        (
            OsString::from("NO_PROXY"),
            OsString::from("inherited.invalid"),
        ),
        (OsString::from("no_proxy"), OsString::from("::1")),
    ]);
    let spec = apply_proxy_to_protocol(
        "sh".into(),
        args,
        &ProxyPlan::Enabled(profile),
        &parent,
        BTreeMap::new(),
    );
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .current_dir(root.path())
        .env("https_proxy", "http://inherited.invalid")
        .env("all_proxy", "http://inherited.invalid");
    for (key, value) in &spec.env {
        match value {
            Some(v) => {
                cmd.env(key, v);
            }
            None => {
                cmd.env_remove(key);
            }
        }
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "preflight-output"
    );
    let output = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(
        &lines[..5],
        &[
            "pre",
            "wrapper",
            "http://127.0.0.1:8181",
            "http://127.0.0.1:8181",
            "unset"
        ]
    );
    assert_eq!(lines[5], lines[6]);
    for host in [
        "127.0.0.1",
        "localhost",
        "::1",
        "example.invalid",
        "inherited.invalid",
    ] {
        assert!(lines[5].split(',').any(|address| address == host));
    }
    assert_eq!(&lines[7..], &tricky);
    assert!(!root.path().join("unintended").exists());
}

#[test]
fn protocol_proxy_preserves_argv_and_protects_loopback_in_both_spellings() {
    let parent = BTreeMap::from([
        (
            OsString::from("NO_PROXY"),
            OsString::from("example.invalid, localhost"),
        ),
        (OsString::from("no_proxy"), OsString::from("other.invalid")),
    ]);
    let profile = ProxyProfile {
        env: BTreeMap::from([
            ("HTTPS_PROXY".into(), "http://example.invalid".into()),
            ("no_proxy".into(), "configured.invalid,127.0.0.1".into()),
        ]),
        pre_command: Some("export PROXY_READY=1".into()),
        wrapper: vec!["wrap".into(), "--literal".into()],
    };
    let enabled = apply_proxy_to_protocol(
        "agent".into(),
        vec!["a b".into()],
        &ProxyPlan::Enabled(profile),
        &parent,
        BTreeMap::new(),
    );
    assert_eq!(enabled.program.to_str(), Some("sh"));
    assert!(enabled.args[1].to_str().unwrap().ends_with("exec \"$@\""));
    assert_eq!(
        enabled.args[2..],
        ["anulus-proxy", "wrap", "--literal", "agent", "a b"]
    );
    assert_eq!(
        enabled.env[OsStr::new("HTTPS_PROXY")].as_deref(),
        Some(OsStr::new("http://example.invalid"))
    );
    let bypass = enabled.env[OsStr::new("NO_PROXY")].as_ref().unwrap();
    let lower_bypass = enabled.env[OsStr::new("no_proxy")].as_ref().unwrap();
    for entry in [
        "example.invalid",
        "other.invalid",
        "configured.invalid",
        "localhost",
        "::1",
        "127.0.0.1",
    ] {
        for value in [bypass, lower_bypass] {
            assert_eq!(
                value
                    .to_str()
                    .unwrap()
                    .split(',')
                    .filter(|value| *value == entry)
                    .count(),
                1
            );
        }
    }

    for (proxy, mode) in [
        (ProxyConfig::default(), ProxyOverride::ForceDisable),
        (
            ProxyConfig {
                strict_direct: true,
                ..ProxyConfig::default()
            },
            ProxyOverride::FollowRules,
        ),
    ] {
        let direct = resolve_proxy_plan(&proxy, "sample", None, None, None, &mode).unwrap();
        let spec =
            apply_proxy_to_protocol("agent".into(), vec![], &direct, &parent, BTreeMap::new());
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "FTP_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "ftp_proxy",
        ] {
            assert_eq!(spec.env[OsStr::new(key)], None);
        }
        for key in ["NO_PROXY", "no_proxy"] {
            assert_eq!(
                spec.env[OsStr::new(key)].as_deref(),
                Some(OsStr::new("127.0.0.1,localhost,::1"))
            );
        }
    }
}

#[test]
fn inherited_proxy_fallback_is_whitelisted_and_respects_engine_overrides() {
    let valid = BTreeMap::from([
        (
            OsString::from("HTTPS_PROXY"),
            OsString::from("http://proxy.invalid"),
        ),
        (
            OsString::from("NO_PROXY"),
            OsString::from("example.invalid"),
        ),
    ]);
    validate_inherited_proxy_env(&valid).unwrap();
    for invalid in [
        BTreeMap::from([(OsString::from("PATH"), OsString::from("/tmp"))]),
        BTreeMap::from([(OsString::from("ANULUS_TOKEN"), OsString::from("x"))]),
        BTreeMap::from([(OsString::from("HTTPS_PROXY"), OsString::from("x\0y"))]),
    ] {
        assert!(validate_inherited_proxy_env(&invalid).is_err());
    }
    let fallback = BTreeMap::from([
        (
            OsString::from("HTTPS_PROXY"),
            OsString::from("http://fallback.invalid"),
        ),
        (
            OsString::from("NO_PROXY"),
            OsString::from("fallback.invalid"),
        ),
    ]);
    let engine = BTreeMap::from([
        (
            OsString::from("https_proxy"),
            Some(OsString::from("http://engine.invalid")),
        ),
        (
            OsString::from("no_proxy"),
            Some(OsString::from("engine.invalid")),
        ),
    ]);
    let inherited = apply_proxy_to_protocol_with_inherited(
        "agent".into(),
        vec![],
        &ProxyPlan::Inherit,
        &BTreeMap::new(),
        engine,
        &fallback,
    );
    assert_eq!(
        inherited.env[OsStr::new("https_proxy")].as_deref(),
        Some(OsStr::new("http://engine.invalid"))
    );
    assert!(!inherited.env.contains_key(OsStr::new("HTTPS_PROXY")));
    assert!(
        inherited.env[OsStr::new("no_proxy")]
            .as_deref()
            .unwrap()
            .to_str()
            .unwrap()
            .contains("engine.invalid")
    );

    let fallback_only = apply_proxy_to_protocol_with_inherited(
        "agent".into(),
        vec![],
        &ProxyPlan::Inherit,
        &BTreeMap::new(),
        BTreeMap::new(),
        &fallback,
    );
    assert_eq!(
        fallback_only.env[OsStr::new("HTTPS_PROXY")].as_deref(),
        Some(OsStr::new("http://fallback.invalid"))
    );
    assert_eq!(
        fallback_only.env[OsStr::new("NO_PROXY")].as_deref(),
        Some(OsStr::new("fallback.invalid,127.0.0.1,localhost,::1"))
    );
    let (with_runtime_defaults, _) = anulus_core::agent::build_environment(
        &BTreeMap::new(),
        &fallback_only.env,
        &anulus_core::agent::ProxyPolicy::Follow,
        None,
    );
    assert!(
        with_runtime_defaults[OsStr::new("NO_PROXY")]
            .to_str()
            .unwrap()
            .contains("127.0.0.1")
    );

    let direct = apply_proxy_to_protocol_with_inherited(
        "agent".into(),
        vec![],
        &ProxyPlan::Direct,
        &BTreeMap::new(),
        BTreeMap::new(),
        &fallback,
    );
    assert_eq!(direct.env[OsStr::new("HTTPS_PROXY")], None);
}

#[test]
fn engine_proxy_unset_takes_precedence_over_inherited_proxy() {
    let parent = BTreeMap::from([("HTTPS_PROXY".into(), "http://parent.invalid".into())]);
    let fallback = BTreeMap::from([
        ("HTTPS_PROXY".into(), "http://fallback.invalid".into()),
        ("https_proxy".into(), "http://fallback.invalid".into()),
    ]);
    let launch = apply_proxy_to_protocol_with_inherited(
        "agent".into(),
        vec![],
        &ProxyPlan::Inherit,
        &parent,
        BTreeMap::from([("HTTPS_PROXY".into(), None)]),
        &fallback,
    );
    assert_eq!(launch.env[OsStr::new("HTTPS_PROXY")], None);
    assert!(!launch.env.contains_key(OsStr::new("https_proxy")));
    let (environment, _) = anulus_core::agent::build_environment(
        &parent,
        &launch.env,
        &anulus_core::agent::ProxyPolicy::Follow,
        None,
    );
    assert!(!environment.contains_key(OsStr::new("HTTPS_PROXY")));
    assert!(!environment.contains_key(OsStr::new("https_proxy")));
}

#[test]
fn enabled_proxy_ignores_fallback_and_clearing_it_restores_parent_proxy() {
    let parent = BTreeMap::from([
        ("HTTPS_PROXY".into(), "http://parent.invalid".into()),
        ("NO_PROXY".into(), "parent.invalid".into()),
    ]);
    let mut fallback = BTreeMap::from([
        ("HTTPS_PROXY".into(), "http://fallback.invalid".into()),
        ("FTP_PROXY".into(), "http://fallback.invalid".into()),
        ("NO_PROXY".into(), "fallback.invalid".into()),
    ]);
    let launch = |plan, fallback: &BTreeMap<OsString, OsString>| {
        let launch = apply_proxy_to_protocol_with_inherited(
            "agent".into(),
            vec![],
            &plan,
            &parent,
            BTreeMap::new(),
            fallback,
        );
        anulus_core::agent::build_environment(
            &parent,
            &launch.env,
            &anulus_core::agent::ProxyPolicy::Follow,
            None,
        )
        .0
    };
    let enabled = launch(
        ProxyPlan::Enabled(ProxyProfile {
            env: BTreeMap::from([("HTTPS_PROXY".into(), "http://enabled.invalid".into())]),
            ..ProxyProfile::default()
        }),
        &fallback,
    );
    assert_eq!(enabled[OsStr::new("HTTPS_PROXY")], "http://enabled.invalid");
    assert!(!enabled.contains_key(OsStr::new("FTP_PROXY")));
    assert_eq!(
        enabled[OsStr::new("NO_PROXY")],
        "parent.invalid,127.0.0.1,localhost,::1"
    );

    let inherited = launch(ProxyPlan::Inherit, &fallback);
    assert_eq!(
        inherited[OsStr::new("HTTPS_PROXY")],
        "http://fallback.invalid"
    );
    fallback.clear();
    let cleared = launch(ProxyPlan::Inherit, &fallback);
    assert_eq!(
        cleared[OsStr::new("HTTPS_PROXY")],
        parent[OsStr::new("HTTPS_PROXY")]
    );
    assert!(!cleared.contains_key(OsStr::new("FTP_PROXY")));
    assert_eq!(
        cleared[OsStr::new("NO_PROXY")],
        "parent.invalid,127.0.0.1,localhost,::1"
    );
}

#[test]
fn inherit_plan_preserves_both_uppercase_and_lowercase_inherited_proxy_keys() {
    let parent = BTreeMap::from([("http_proxy".into(), "http://stale-parent.invalid".into())]);
    let inherited = BTreeMap::from([
        ("HTTP_PROXY".into(), "http://live.invalid:8080".into()),
        ("http_proxy".into(), "http://live.invalid:8080".into()),
        ("HTTPS_PROXY".into(), "http://live.invalid:8080".into()),
        ("https_proxy".into(), "http://live.invalid:8080".into()),
        ("FTP_PROXY".into(), "http://live.invalid:8080".into()),
        ("ftp_proxy".into(), "http://live.invalid:8080".into()),
    ]);
    let launch = apply_proxy_to_protocol_with_inherited(
        "agent".into(),
        vec![],
        &ProxyPlan::Inherit,
        &parent,
        BTreeMap::new(),
        &inherited,
    );
    for key in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "FTP_PROXY",
        "ftp_proxy",
    ] {
        assert_eq!(
            launch.env.get(OsStr::new(key)),
            Some(&Some(OsString::from("http://live.invalid:8080"))),
            "missing inherited key {key}"
        );
    }
    let (env, _) = anulus_core::agent::build_environment(
        &parent,
        &launch.env,
        &anulus_core::agent::ProxyPolicy::Follow,
        None,
    );
    assert_eq!(env[OsStr::new("http_proxy")], "http://live.invalid:8080");
    assert_eq!(env[OsStr::new("HTTP_PROXY")], "http://live.invalid:8080");
}

#[test]
fn proxy_profile_validation_rejects_whitespace_control_and_nul_in_keys_or_pre_command() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("ws")).unwrap();
    for bad in [
        "[proxy.profiles.p.env]\n\"HTTP PROXY\" = 'http://127.0.0.1:8080'\n",
        "[proxy.profiles.p.env]\n\"BAD\\nKEY\" = 'http://127.0.0.1:8080'\n",
        "[proxy.profiles.p.env]\n\"BAD\\u0000KEY\" = 'http://127.0.0.1:8080'\n",
        "[proxy.profiles.p]\npre_command = \"echo ok\\u0000bad\"\n",
    ] {
        let toml = format!("[level1]\nid = 'root'\npath = 'ws'\n{bad}");
        assert!(
            anulus_core::Config::parse(&toml, root, root).is_err(),
            "expected invalid proxy config for: {bad}"
        );
    }
}
