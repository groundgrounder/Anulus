use anulus_agent::*;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

#[test]
fn proxy_policies_merge_after_overrides_and_always_bypass_loopback() {
    let parent = Environment::from([
        ("HOME".into(), "native".into()),
        ("HTTP_PROXY".into(), "from-parent".into()),
        ("https_proxy".into(), "from-parent".into()),
        ("NO_PROXY".into(), "one, LOCALHOST, ONE".into()),
        ("no_proxy".into(), "two, 127.0.0.1".into()),
        ("DROP".into(), "present".into()),
    ]);
    let overrides = BTreeMap::from([
        ("DROP".into(), None),
        ("HTTP_PROXY".into(), Some("from-profile".into())),
        ("FOO".into(), Some("profile-value".into())),
    ]);
    let read = |env: &Environment, key: &str| env.get(OsStr::new(key)).cloned();
    let endpoint = ProxyEndpoint::new("configured");
    let (follow, summary) = build_environment(&parent, &overrides, &ProxyPolicy::Follow, None);
    assert_eq!(read(&follow, "HTTP_PROXY"), Some("from-profile".into()));
    assert_eq!(read(&follow, "https_proxy"), Some("from-parent".into()));
    assert_eq!(read(&follow, "HOME"), Some("native".into()));
    assert_eq!(read(&follow, "DROP"), None);
    assert_eq!(read(&follow, "FOO"), Some("profile-value".into()));
    assert_eq!(
        summary,
        EnvironmentSummary {
            mode: "follow",
            changed_keys: 5
        }
    );

    let (matched, _) =
        build_environment(&parent, &overrides, &ProxyPolicy::Follow, Some(&endpoint));
    let (forced, summary) = build_environment(
        &parent,
        &overrides,
        &ProxyPolicy::ForceProxy(endpoint),
        None,
    );
    let (direct, _) = build_environment(&parent, &overrides, &ProxyPolicy::ForceDirect, None);
    assert_eq!(summary.mode, "force_proxy");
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
        assert_eq!(read(&matched, key), Some("configured".into()));
        assert_eq!(read(&forced, key), Some("configured".into()));
        assert_eq!(read(&direct, key), None);
    }
    for env in [follow, matched, forced, direct] {
        let expect = Some(OsString::from("one,localhost,two,127.0.0.1,::1"));
        assert_eq!(read(&env, "NO_PROXY"), expect);
        assert_eq!(read(&env, "no_proxy"), expect);
    }

    let (empty, _) = build_environment(
        &Environment::new(),
        &BTreeMap::new(),
        &ProxyPolicy::ForceDirect,
        None,
    );
    assert_eq!(
        read(&empty, "NO_PROXY"),
        Some("127.0.0.1,localhost,::1".into())
    );
    assert_eq!(read(&empty, "no_proxy"), read(&empty, "NO_PROXY"));
}
