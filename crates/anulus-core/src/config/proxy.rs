//! Resolve local proxy policy into process-local launch options.

use super::{ConfigError, EngineConfig, nonblank};
use crate::paths::identifier;
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

const PROXY_KEYS: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "FTP_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "ftp_proxy",
];
const BYPASS_KEYS: [&str; 2] = ["NO_PROXY", "no_proxy"];
const LOOPBACK: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyConfig {
    pub strict_direct: bool,
    pub default_profile: Option<String>,
    pub profiles: BTreeMap<String, ProxyProfile>,
    pub rules: Vec<ProxyRule>,
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProxyConfig")
            .field("strict_direct", &self.strict_direct)
            .field("default_profile", &self.default_profile)
            .field("profiles", &self.profiles.keys().collect::<Vec<_>>())
            .field("rules", &self.rules)
            .finish()
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyProfile {
    pub env: BTreeMap<String, String>,
    pub pre_command: Option<String>,
    pub wrapper: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProxyRule {
    pub engines: Vec<String>,
    pub model_families: Vec<String>,
    pub models: Vec<String>,
    pub profile: Option<String>,
    pub enabled: bool,
}

impl Default for ProxyRule {
    fn default() -> Self {
        Self {
            engines: Vec::new(),
            model_families: Vec::new(),
            models: Vec::new(),
            profile: None,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyOverride {
    #[default]
    FollowRules,
    ForceEnable(Option<String>),
    ForceDisable,
}

#[derive(Clone)]
pub enum ProxyPlan {
    Inherit,
    Direct,
    Enabled(ProxyProfile),
}

impl ProxyConfig {
    pub(crate) fn validate(
        &self,
        engines: &BTreeMap<String, EngineConfig>,
    ) -> Result<(), ConfigError> {
        let invalid = |message: &str| ConfigError::Invalid(message.into());
        if self
            .default_profile
            .as_ref()
            .is_some_and(|name| !self.profiles.contains_key(name))
        {
            return Err(invalid("proxy.default_profile names an unknown profile"));
        }
        for (name, profile) in &self.profiles {
            if !identifier(name)
                || profile.env.iter().any(|(key, value)| {
                    !nonblank(key)
                        || key.contains('=')
                        || key.starts_with("ANULUS_")
                        || value.contains('\0')
                })
                || profile
                    .pre_command
                    .as_deref()
                    .is_some_and(|cmd| !nonblank(cmd))
                || profile
                    .wrapper
                    .first()
                    .is_some_and(|program| !nonblank(program))
                || profile.wrapper.iter().any(|arg| arg.contains('\0'))
            {
                return Err(invalid("invalid proxy profile"));
            }
        }
        for rule in &self.rules {
            if (rule.engines.is_empty() && rule.model_families.is_empty() && rule.models.is_empty())
                || rule.engines.iter().any(|name| !engines.contains_key(name))
                || rule.model_families.iter().any(|family| !nonblank(family))
                || rule.models.iter().any(|model| {
                    let pattern = normalized_model(model);
                    let stem = pattern.strip_suffix('*').unwrap_or(pattern);
                    !nonblank(stem) || stem.contains('*')
                })
                || rule
                    .profile
                    .as_ref()
                    .is_some_and(|profile| !self.profiles.contains_key(profile))
                || (rule.enabled && self.profile(rule.profile.as_deref()).is_none())
            {
                return Err(invalid("invalid proxy rule or missing proxy profile"));
            }
        }
        Ok(())
    }

    fn profile(&self, name: Option<&str>) -> Option<&ProxyProfile> {
        match name.or(self.default_profile.as_deref()) {
            Some(name) => self.profiles.get(name),
            None if self.profiles.len() == 1 => self.profiles.values().next(),
            None => None,
        }
    }
}

/// Dimensions supplied by one rule must all match. The most specific
/// matching rule wins, and declaration order breaks ties.
pub fn resolve_proxy_plan(
    config: &ProxyConfig,
    engine: &str,
    model: Option<&str>,
    model_family: Option<&str>,
    default_family: Option<&str>,
    session_override: &ProxyOverride,
) -> Result<ProxyPlan, ConfigError> {
    let model = model
        .filter(|model| !model.trim().is_empty())
        .map(normalized_model);
    let family = model_family
        .map(str::trim)
        .filter(|family| !family.is_empty() && !family.eq_ignore_ascii_case("unknown"))
        .or(default_family);
    let mut matched = None;
    for rule in &config.rules {
        if (!rule.engines.is_empty() && !rule.engines.iter().any(|name| name == engine))
            || (!rule.model_families.is_empty()
                && !family.is_some_and(|family| {
                    rule.model_families
                        .iter()
                        .any(|candidate| candidate.trim().eq_ignore_ascii_case(family.trim()))
                }))
            || (!rule.models.is_empty()
                && !model.is_some_and(|model| {
                    rule.models.iter().any(|candidate| {
                        let pattern = normalized_model(candidate);
                        match pattern.strip_suffix('*') {
                            Some(prefix) => model
                                .get(..prefix.len())
                                .is_some_and(|part| part.eq_ignore_ascii_case(prefix)),
                            None => pattern.eq_ignore_ascii_case(model),
                        }
                    })
                }))
        {
            continue;
        }
        let rank = if !rule.models.is_empty() {
            3
        } else if !rule.model_families.is_empty() {
            2
        } else {
            1
        };
        if matched.is_none_or(|(previous, _)| rank > previous) {
            matched = Some((rank, rule));
        }
    }
    let rule = matched.map(|(_, rule)| rule);
    let explicit = match session_override {
        ProxyOverride::ForceDisable => return Ok(ProxyPlan::Direct),
        ProxyOverride::ForceEnable(profile) => profile.as_deref().or_else(|| {
            rule.filter(|rule| rule.enabled)
                .and_then(|rule| rule.profile.as_deref())
        }),
        ProxyOverride::FollowRules => match rule {
            Some(rule) if rule.enabled => rule.profile.as_deref(),
            _ if config.strict_direct => return Ok(ProxyPlan::Direct),
            _ => return Ok(ProxyPlan::Inherit),
        },
    };
    config
        .profile(explicit)
        .cloned()
        .map(ProxyPlan::Enabled)
        .ok_or_else(|| ConfigError::Invalid("no applicable proxy profile is configured".into()))
}

fn normalized_model(model: &str) -> &str {
    model.trim().rsplit('/').next().unwrap_or_default()
}

pub fn apply_proxy_to_command(command: &mut CommandBuilder, plan: &ProxyPlan) {
    let profile = match plan {
        ProxyPlan::Inherit => return,
        ProxyPlan::Direct => {
            for key in PROXY_KEYS.into_iter().chain(BYPASS_KEYS) {
                command.env_remove(key);
            }
            return;
        }
        ProxyPlan::Enabled(profile) => profile,
    };
    let mut argv = profile
        .wrapper
        .iter()
        .map(OsStr::new)
        .chain(command.get_argv().iter().map(|arg| arg.as_os_str()))
        .map(OsStr::to_os_string)
        .collect::<Vec<_>>();
    if let Some(pre_command) = &profile.pre_command {
        // The script is local configuration. Engine arguments are positional.
        argv.splice(
            ..0,
            [
                "sh".into(),
                "-c".into(),
                proxy_script(pre_command),
                "anulus-proxy".into(),
            ],
        );
    }
    *command.get_argv_mut() = argv;
    let mut bypass = Vec::<String>::new();
    for key in BYPASS_KEYS {
        let inherited = command.get_env(key).and_then(OsStr::to_str);
        let configured = profile.env.get(key).map(String::as_str);
        for value in inherited
            .into_iter()
            .chain(configured)
            .flat_map(|values| values.split(','))
        {
            let value = value.trim();
            if !value.is_empty()
                && !bypass
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(value))
            {
                bypass.push(value.to_owned());
            }
        }
    }
    for (key, value) in &profile.env {
        command.env(key, value);
    }
    for address in LOOPBACK {
        if !bypass
            .iter()
            .any(|value| value.eq_ignore_ascii_case(address))
        {
            bypass.push(address.to_owned());
        }
    }
    let bypass = bypass.join(",");
    for key in BYPASS_KEYS {
        command.env(key, &bypass);
    }
}

pub struct ProtocolProxyLaunch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: BTreeMap<OsString, Option<OsString>>,
}

pub fn apply_proxy_to_protocol(
    program: PathBuf,
    args: Vec<OsString>,
    plan: &ProxyPlan,
    parent: &BTreeMap<OsString, OsString>,
    mut env: BTreeMap<OsString, Option<OsString>>,
) -> ProtocolProxyLaunch {
    let mut argv = Vec::new();
    match plan {
        ProxyPlan::Inherit => {}
        ProxyPlan::Direct => {
            for key in PROXY_KEYS.into_iter().chain(BYPASS_KEYS) {
                env.insert(key.into(), None);
            }
        }
        ProxyPlan::Enabled(profile) => {
            let mut bypass = Vec::new();
            for key in BYPASS_KEYS {
                let inherited = env
                    .get(OsStr::new(key))
                    .map_or_else(|| parent.get(OsStr::new(key)), Option::as_ref);
                bypass.extend(inherited.into_iter().cloned());
                bypass.extend(profile.env.get(key).map(OsString::from));
            }
            env.extend(
                profile
                    .env
                    .iter()
                    .map(|(key, value)| (key.into(), Some(value.into()))),
            );
            let mut joined = OsString::new();
            for value in bypass {
                if !joined.is_empty() {
                    joined.push(",");
                }
                joined.push(value);
            }
            env.insert("NO_PROXY".into(), Some(joined));
            env.insert("no_proxy".into(), None);
            if let Some(script) = &profile.pre_command {
                argv.extend([
                    "sh".into(),
                    "-c".into(),
                    proxy_script(script),
                    "anulus-proxy".into(),
                ]);
            }
            argv.extend(profile.wrapper.iter().map(OsString::from));
        }
    }
    // Keep the overlay (including removals) so the runtime can apply it to the inherited environment.
    let (merged, _) =
        anulus_agent::build_environment(parent, &env, &anulus_agent::ProxyPolicy::Follow, None);
    for key in BYPASS_KEYS {
        env.insert(key.into(), merged.get(OsStr::new(key)).cloned());
    }
    argv.push(program.into_os_string());
    argv.extend(args);
    let mut argv = argv.into_iter();
    ProtocolProxyLaunch {
        program: argv.next().expect("launch has a program").into(),
        args: argv.collect(),
        env,
    }
}

fn proxy_script(pre_command: &str) -> OsString {
    format!("anulus_launch() {{\n{pre_command}\n}}\nanulus_launch && exec \"$@\"").into()
}

/// Resolve programs relative to the launch directory only when the
/// configuration specifies a path. Bare names remain searchable via PATH.
pub(crate) fn launch_program(program: &str, cwd: &Path) -> std::path::PathBuf {
    if program.contains('/') {
        cwd.join(program)
    } else {
        program.into()
    }
}
