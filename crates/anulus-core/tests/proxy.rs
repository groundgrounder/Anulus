use anulus_core::config::{
    Config, ProxyOverride, ProxyPlan, apply_proxy_to_command, resolve_proxy_plan,
};
use portable_pty::CommandBuilder;
use std::{ffi::OsStr, process::Command};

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

    let mut command = CommandBuilder::new("true");
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        command.env(key, "original");
    }
    apply_proxy_to_command(&mut command, &ProxyPlan::Inherit);
    assert_eq!(command.get_env("https_proxy"), Some(OsStr::new("original")));
    apply_proxy_to_command(&mut command, &ProxyPlan::Direct);
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        assert_eq!(command.get_env(key), None);
    }
}

#[test]
fn proxy_assembly_composes_wrapper_shell_and_preserves_untrusted_argv() {
    let root = tempfile::tempdir().unwrap();
    let profile = toml::from_str(
        r#"
pre_command = "export PRE_RAN=pre"
wrapper = ["sh", "-c", "export WRAPPER_RAN=wrapper; exec \"$@\"", "example-wrapper"]
[env]
HTTPS_PROXY = "http://127.0.0.1:8181"
NO_PROXY = "example.invalid,localhost"
"#,
    )
    .unwrap();
    let mut command = CommandBuilder::new("sh");
    let tricky = [
        "white space",
        "quotes \"' 中文",
        concat!("$", "(touch unintended)"),
        "; touch unintended",
    ];
    command.args([
        "-c",
        r#"printf '%s\n' "$PRE_RAN" "$WRAPPER_RAN" "$HTTPS_PROXY" "$NO_PROXY" "$no_proxy" "$@""#,
        "example",
    ]);
    command.args(tricky);
    command.env("NO_PROXY", "inherited.invalid");
    command.env("no_proxy", "::1");
    apply_proxy_to_command(&mut command, &ProxyPlan::Enabled(profile));
    let argv = command.get_argv();
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root.path())
        .envs(
            command
                .iter_extra_env_as_str()
                .map(|(key, value)| (key.to_owned(), value.to_owned())),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(&lines[..3], &["pre", "wrapper", "http://127.0.0.1:8181"]);
    assert_eq!(lines[3], lines[4]);
    for host in [
        "127.0.0.1",
        "localhost",
        "::1",
        "example.invalid",
        "inherited.invalid",
    ] {
        assert!(lines[3].split(',').any(|address| address == host));
    }
    assert_eq!(&lines[5..], &tricky);
    assert!(!root.path().join("unintended").exists());
}

#[test]
fn protocol_proxy_preserves_argv_and_protects_loopback_in_both_spellings() {
    use anulus_core::config::{ProxyConfig, ProxyProfile, proxy::apply_proxy_to_protocol};
    use std::{collections::BTreeMap, ffi::OsString};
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
    assert_eq!(enabled.env[OsStr::new("no_proxy")].as_ref(), Some(bypass));
    for entry in [
        "example.invalid",
        "other.invalid",
        "configured.invalid",
        "localhost",
        "::1",
        "127.0.0.1",
    ] {
        assert_eq!(
            bypass
                .to_str()
                .unwrap()
                .split(',')
                .filter(|value| *value == entry)
                .count(),
            1
        );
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
