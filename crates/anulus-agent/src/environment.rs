use crate::{ProxyEndpoint, ProxyPolicy};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

const PROXIES: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "FTP_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "ftp_proxy",
];
const BYPASS: [&str; 2] = ["NO_PROXY", "no_proxy"];

pub type Environment = BTreeMap<OsString, OsString>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvironmentSummary {
    pub mode: &'static str,
    pub changed_keys: usize,
}

/// A host may supply the already matched proxy for Follow. No proxy discovery or
/// networking takes place here. Unset keys are applied before the chosen policy.
pub fn build_environment(
    parent: &Environment,
    overrides: &BTreeMap<OsString, Option<OsString>>,
    proxy: &ProxyPolicy,
    matched_proxy: Option<&ProxyEndpoint>,
) -> (Environment, EnvironmentSummary) {
    let mut environment = parent.clone();
    for (key, value) in overrides {
        if let Some(value) = value {
            environment.insert(key.clone(), value.clone());
        } else {
            environment.remove(key);
        }
    }
    let (mode, endpoint) = match proxy {
        ProxyPolicy::Follow => ("follow", matched_proxy),
        ProxyPolicy::ForceProxy(endpoint) => ("force_proxy", Some(endpoint)),
        ProxyPolicy::ForceDirect => ("force_direct", None),
    };
    if let Some(endpoint) = endpoint {
        for key in PROXIES {
            environment.insert(key.into(), endpoint.url().clone());
        }
    } else if matches!(proxy, ProxyPolicy::ForceDirect) {
        for key in PROXIES {
            environment.remove(OsStr::new(key));
        }
    }

    // Environment entries are OS strings. Split and trim the ASCII delimiters
    // without changing non-UTF-8 byte sequences supplied by the host.
    let mut bypass = Vec::<Vec<u8>>::new();
    for raw in BYPASS
        .iter()
        .filter_map(|key| environment.get(OsStr::new(key)))
        .map(|value| value.as_encoded_bytes())
        .chain([b"127.0.0.1,localhost,::1".as_slice()])
    {
        for entry in raw.split(|byte| *byte == b',').map(<[u8]>::trim_ascii) {
            let entry = if entry.eq_ignore_ascii_case(b"localhost") {
                b"localhost"
            } else {
                entry
            };
            if !entry.is_empty() && !bypass.iter().any(|item| item.eq_ignore_ascii_case(entry)) {
                bypass.push(entry.to_vec());
            }
        }
    }
    let joined = bypass.join(&b',');
    // OS strings use an ASCII-compatible encoding. All cuts and joins were at
    // ASCII boundaries, and inserted text is ASCII.
    let joined = unsafe { OsString::from_encoded_bytes_unchecked(joined) };
    for key in BYPASS {
        environment.insert(key.into(), joined.clone());
    }

    let changed_keys = environment
        .iter()
        .filter(|(key, value)| parent.get(*key) != Some(*value))
        .count()
        + parent
            .keys()
            .filter(|key| !environment.contains_key(*key))
            .count();
    (environment, EnvironmentSummary { mode, changed_keys })
}
