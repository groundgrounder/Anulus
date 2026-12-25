use anulus_core::{
    AnulusHost, Config,
    agent::Adapter,
    config::EngineConfig,
    orchestrator::{HostError, HostOptions},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[test]
fn draft_probe_validates_proxy_redacts_output_and_cleans_its_working_directory() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    fs::create_dir(root_path.join("project")).unwrap();
    let script = root_path.join("draft-agent");
    fs::write(
        &script,
        r#"#!/bin/sh
test -z "${ANULUS_JOB_ID+x}" || exit 2
test "$HOME" = "$1" || exit 3
printf '%s' "$PWD" > "$1/probe-cwd"
/usr/bin/touch scratch
IFS= read -r request || exit 4
case "$request" in *'"method":"initialize"'*) ;; *) exit 5 ;; esac
case "$2" in
  success)
    printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Draft ACP","version":"1.0","title":"%s"},"authMethods":[{"name":"Sign in","token":"ignored"}]}}\n' "$http_proxy"
    ;;
  auth)
    printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"%s"}}\n' "$DRAFT_VALUE"
    ;;
  error)
    printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"detailed rejection %s %s"}}\n' "$DRAFT_VALUE" "$http_proxy"
    ;;
esac
if IFS= read -r unexpected; then /usr/bin/touch "$1/unexpected"; fi
if [ "$2" = cancel ]; then exec sleep 120; fi
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let config = Config::parse(
        "home_mode = 'native'\n[level1]\nid = 'root'\npath = 'project'\n",
        &root_path,
        &root_path,
    )
    .unwrap();
    let data_dir = root_path.join("data");
    let host = AnulusHost::new(
        config,
        HostOptions::new("probe", "/bin/false".into(), root_path.join("skills"))
            .with_path_env(root_path.clone().into_os_string())
            .with_data_dir(data_dir.clone())
            .with_inherited_proxy_env(
                [(
                    "http_proxy".into(),
                    "http://demo-user:sample-proxy-value@localhost:9".into(),
                )]
                .into_iter()
                .collect(),
            ),
    )
    .unwrap();
    let engine = |mode: &str| -> EngineConfig {
        toml::from_str(&format!(
            "program = 'draft-agent'\nprotocol = 'acp'\nprotocol_args = [{:?}, {mode:?}]\n[protocol_env]\nDRAFT_VALUE = 'sample-draft-value'",
            root_path.to_str().unwrap()
        ))
        .unwrap()
    };
    let probe = |mode, proxy, strict, cancellation| {
        host.probe_protocol_engine(
            "draft",
            engine(mode),
            proxy,
            strict,
            Duration::from_secs(3),
            cancellation,
        )
    };
    let cwd_marker = root_path.join("probe-cwd");
    for proxy in [
        "[broken",
        "[profiles.bad]\npre_command = ''",
        "[[rules]]\nengines = ['unknown']",
    ] {
        assert!(matches!(
            probe("success", Some(proxy), None, None),
            Err(HostError::Invalid(message)) if message == "invalid proxy_toml"
        ));
        assert!(!cwd_marker.exists());
    }

    let check_cwd = || {
        let cwd = PathBuf::from(fs::read_to_string(&cwd_marker).unwrap());
        assert!(cwd.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        assert!(!cwd.exists());
        fs::remove_file(&cwd_marker).unwrap();
    };
    let outcome = probe("success", None, None, None).unwrap();
    assert_eq!(outcome.adapter, Adapter::Acp);
    assert_eq!(outcome.server.name.as_deref(), Some("Draft ACP"));
    assert_eq!(outcome.server.version.as_deref(), Some("1.0"));
    assert_eq!(outcome.server.title.as_deref(), Some("[redacted]"));
    assert_eq!(outcome.auth_methods, ["Sign in"]);
    check_cwd();

    let outcome = probe("success", None, Some(true), None).unwrap();
    assert!(outcome.server.title.is_none());
    check_cwd();

    let error = probe("auth", None, None, None).unwrap_err().to_string();
    assert!(error.contains("auth_required"));
    assert!(!error.contains("sample-draft-value"));
    check_cwd();

    let proxy = r#"
    [profiles.draft.env]
    http_proxy = "http://demo-draft:sample-proxy-override@localhost:9"
    [[rules]]
    engines = ["draft"]
    profile = "draft"
    "#;
    let error = probe("error", Some(proxy), None, None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("detailed rejection [redacted] [redacted]"),
        "{error}"
    );
    assert!(!error.contains("sample-draft-value"));
    assert!(!error.contains("sample-proxy-override"));
    check_cwd();

    let flag = Arc::new(AtomicBool::new(false));
    thread::scope(|scope| {
        let cancel = flag.clone();
        let worker = scope.spawn(|| probe("cancel", None, None, Some(cancel)));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !cwd_marker.exists() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        flag.store(true, Ordering::Release);
        assert!(
            worker
                .join()
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
    });
    check_cwd();
    assert!(!root_path.join("unexpected").exists());
    assert!(!data_dir.join("engine_catalog.json").exists());
    assert!(host.configured_engines().is_empty());
    assert_eq!(fs::read_dir(root_path.join("project")).unwrap().count(), 0);
}

#[test]
fn draft_probe_preserves_short_env_substrings_and_full_255_byte_metadata() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    fs::create_dir(root_path.join("project")).unwrap();
    let title_255 = format!("{}sample", "x".repeat(249));
    assert_eq!(title_255.len(), 255);
    let script = root_path.join("meta-agent");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
IFS= read -r request || exit 2
case "$request" in *'"method":"initialize"'*) ;; *) exit 3 ;; esac
case "$1" in
  success)
    printf '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentInfo":{{"name":"Meta","version":"1.2.3","title":"{title_255}"}},"authMethods":[{{"name":"OAuth"}}]}}}}\n'
    ;;
  http_error)
    printf '{{"jsonrpc":"2.0","id":1,"error":{{"code":-32603,"message":"HTTP 401 %s"}}}}\n' "$DRAFT_VALUE"
    ;;
esac
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let config = Config::parse(
        "home_mode = 'native'\n[level1]\nid = 'root'\npath = 'project'\n",
        &root_path,
        &root_path,
    )
    .unwrap();
    let host = AnulusHost::new(
        config,
        HostOptions::new("probe-meta", "/bin/false".into(), root_path.join("skills"))
            .with_path_env(root_path.clone().into_os_string())
            .with_data_dir(root_path.join("data")),
    )
    .unwrap();
    let engine = |mode: &str| -> EngineConfig {
        toml::from_str(&format!(
            "program = 'meta-agent'\nprotocol = 'acp'\nprotocol_args = [{mode:?}]\n[protocol_env]\nNO_COLOR = '1'\nSHLVL = '1'\nDRAFT_VALUE = 'sample-draft-value'"
        ))
        .unwrap()
    };

    let outcome = host
        .probe_protocol_engine(
            "meta",
            engine("success"),
            None,
            None,
            Duration::from_secs(3),
            None,
        )
        .unwrap();
    assert_eq!(outcome.server.version.as_deref(), Some("1.2.3"));
    assert_eq!(outcome.server.title.as_deref(), Some(title_255.as_str()));

    let error = host
        .probe_protocol_engine(
            "meta",
            engine("http_error"),
            None,
            None,
            Duration::from_secs(3),
            None,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("HTTP 401 [redacted]"), "{error}");
    assert!(!error.contains("sample-draft-value"), "{error}");
}

#[test]
fn draft_probe_obeys_isolated_home_mode_and_cancels_on_host_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().canonicalize().unwrap();
    fs::create_dir(root_path.join("project")).unwrap();
    let marker = root_path.join("isolated-probe-env");
    let script = root_path.join("isolated-agent");
    fs::write(
        &script,
        r#"#!/bin/sh
IFS= read -r request || exit 2
case "$request" in *'"method":"initialize"'*) ;; *) exit 3 ;; esac
printf 'HOME=%s\nXDG=%s\nTMPDIR=%s\n' "$HOME" "$XDG_CONFIG_HOME" "$TMPDIR" > "$1"
case "$2" in
  success)
    printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"Isolated","version":"1.0"}}}\n'
    ;;
  hold)
    exec sleep 120
    ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let config = Config::parse(
        "home_mode = 'isolated'\n[level1]\nid = 'root'\npath = 'project'\n",
        &root_path,
        &root_path,
    )
    .unwrap();
    let host = Arc::new(
        AnulusHost::new(
            config,
            HostOptions::new("probe-iso", "/bin/false".into(), root_path.join("skills"))
                .with_path_env(root_path.clone().into_os_string()),
        )
        .unwrap(),
    );
    let make_engine = |mode: &str| -> EngineConfig {
        toml::from_str(&format!(
            "program = 'isolated-agent'\nprotocol = 'acp'\nprotocol_args = [{:?}, {mode:?}]",
            marker.to_str().unwrap()
        ))
        .unwrap()
    };

    let outcome = host
        .probe_protocol_engine(
            "iso",
            make_engine("success"),
            None,
            None,
            Duration::from_secs(3),
            None,
        )
        .unwrap();
    assert_eq!(outcome.server.name.as_deref(), Some("Isolated"));
    let env_dump = fs::read_to_string(&marker).unwrap();
    let home_line = env_dump
        .lines()
        .find_map(|line| line.strip_prefix("HOME="))
        .unwrap();
    assert_ne!(
        PathBuf::from(home_line),
        root_path,
        "isolated probe must not inherit native HOME"
    );
    assert!(
        home_line.contains("anulus-engine-"),
        "expected isolated engine scratch home, got {home_line}"
    );
    assert!(
        !PathBuf::from(home_line).exists(),
        "isolated probe home must be cleaned up after probe"
    );
    fs::remove_file(&marker).unwrap();

    // Host shutdown must promptly cancel an in-flight probe without an explicit cancellation flag.
    let worker_host = host.clone();
    let hold_engine = make_engine("hold");
    let worker = thread::spawn(move || {
        worker_host.probe_protocol_engine(
            "iso",
            hold_engine,
            None,
            None,
            Duration::from_secs(30),
            None,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while !marker.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    host.request_session_shutdown();
    let err = worker.join().unwrap().unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "probe took {:?} to cancel after shutdown",
        started.elapsed()
    );
    assert!(err.to_string().contains("cancelled"), "{err}");
}
