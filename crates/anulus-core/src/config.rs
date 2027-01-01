//! Local TOML configuration and paths rooted in the configured workspace topology.

mod discovery;
pub mod proxy;

pub use discovery::{
    DiscoveredProtocolAgent, ProtocolAgentPreset, build_agent_search_paths,
    discover_protocol_agents, protocol_agent_presets,
};

pub use proxy::{
    ProtocolProxyLaunch, ProxyConfig, ProxyOverride, ProxyPlan, ProxyProfile, ProxyRule,
    apply_proxy_to_protocol, apply_proxy_to_protocol_with_inherited, resolve_proxy_plan,
    validate_inherited_proxy_env,
};

use crate::{
    engines::EngineAdapter,
    guardrails::BriefVersion,
    paths::{
        expand_home, identifier, resolve_absolute, resolve_artifact, resolve_under, workspace_id,
    },
    routing::{
        FamilyRule, MAX_PROFILE_DESCRIPTION_CHARS, ProfileDescriptions, Profiles, REQUIRED_PROFILES,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

/// A complete, generic TOML configuration.
pub const EXAMPLE_TOML: &str = include_str!("config/example.toml");

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("cannot serialize TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("{context}: {source}")]
    Path {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Workspace(String),
}

fn path_error(context: impl Into<String>) -> impl FnOnce(io::Error) -> ConfigError {
    move |source| ConfigError::Path {
        context: context.into(),
        source,
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HomeMode {
    #[default]
    Isolated,
    Native,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostUiClosePolicy {
    #[default]
    Detach,
    AutoStop,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostDaemonConfig {
    pub shared_daemon: bool,
    pub idle_timeout_sec: u64,
    pub on_ui_close: HostUiClosePolicy,
}

impl Default for HostDaemonConfig {
    fn default() -> Self {
        Self {
            shared_daemon: true,
            idle_timeout_sec: 30,
            on_ui_close: HostUiClosePolicy::Detach,
        }
    }
}

impl HostDaemonConfig {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if !(1..=86_400).contains(&self.idle_timeout_sec) {
            return Err(ConfigError::Invalid(
                "host.idle_timeout_sec must be between 1 and 86400".into(),
            ));
        }
        Ok(())
    }
}

const fn default_idle_timeout_sec() -> u64 {
    30
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostNetworkConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    pub allow_wildcard_bind: bool,
}

impl HostNetworkConfig {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if !self.enabled {
            return Ok(());
        }
        let raw = self.listen.as_deref().map(str::trim).unwrap_or_default();
        if raw.is_empty() {
            return Err(ConfigError::Invalid(
                "host.network.listen is required when host.network.enabled = true".into(),
            ));
        }
        let addr: SocketAddr = raw.parse().map_err(|_| {
            ConfigError::Invalid(format!(
                "host.network.listen must be a valid SocketAddr: {raw}"
            ))
        })?;
        if addr.ip().is_unspecified() && !self.allow_wildcard_bind {
            return Err(ConfigError::Invalid(format!(
                "host.network.listen refuses wildcard address {addr} unless allow_wildcard_bind = true"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerTransport {
    Ssh,
    Tls,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PeerConfig {
    pub transport: PeerTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_target: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_anulus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_config: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_data_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,
}

impl PeerConfig {
    pub(crate) fn validate(&self, id: &str) -> Result<(), ConfigError> {
        if !identifier(id) {
            return Err(ConfigError::Invalid(format!("invalid peer ID: {id}")));
        }
        match self.transport {
            PeerTransport::Ssh => {
                let target = self.ssh_target.as_deref().unwrap_or_default();
                if target.is_empty()
                    || target != target.trim()
                    || target.starts_with('-')
                    || target
                        .chars()
                        .any(|ch| ch.is_control() || ch.is_whitespace())
                {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id}.ssh_target must be non-empty, free of whitespace/control chars, and must not start with '-'"
                    )));
                }
                if self.ssh_args.iter().any(|arg| arg.contains('\0')) {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id}.ssh_args must not contain NUL bytes"
                    )));
                }
                for (name, value) in [
                    ("remote_anulus", self.remote_anulus.as_deref()),
                    ("remote_config", self.remote_config.as_deref()),
                    ("remote_data_dir", self.remote_data_dir.as_deref()),
                ] {
                    if value.is_some_and(|raw| !nonblank(raw)) {
                        return Err(ConfigError::Invalid(format!(
                            "peers.{id}.{name} must be non-blank"
                        )));
                    }
                }
                if self.address.is_some()
                    || self.cert_sha256.is_some()
                    || self.token_file.is_some()
                    || self.token_env.is_some()
                {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id} uses ssh transport and cannot specify TLS fields"
                    )));
                }
            }
            PeerTransport::Tls => {
                let address = self.address.as_deref().map(str::trim).unwrap_or_default();
                if !is_valid_tls_address(address) {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id}.address must be a valid host:port or SocketAddr"
                    )));
                }
                let fp = self
                    .cert_sha256
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                if fp.len() != 64 || !fp.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id}.cert_sha256 must be a 64-character hex SHA-256 fingerprint"
                    )));
                }
                let has_file = self.token_file.is_some();
                let has_env = self.token_env.is_some();
                if !has_file && !has_env {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id} requires token_file or token_env"
                    )));
                }
                if let Some(file) = self.token_file.as_deref() {
                    if !nonblank(file) {
                        return Err(ConfigError::Invalid(format!(
                            "peers.{id}.token_file must be non-blank"
                        )));
                    }
                    let path = Path::new(file);
                    if path.components().any(|part| part == Component::ParentDir) {
                        return Err(ConfigError::Invalid(format!(
                            "peers.{id}.token_file must not contain '..'"
                        )));
                    }
                }
                if let Some(env_name) = self.token_env.as_deref()
                    && (env_name.is_empty()
                        || env_name.contains(['=', '\0'])
                        || env_name
                            .chars()
                            .any(|ch| ch.is_whitespace() || ch.is_control()))
                {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id}.token_env must be a valid environment variable name"
                    )));
                }
                if self.ssh_target.is_some()
                    || !self.ssh_args.is_empty()
                    || self.remote_anulus.is_some()
                    || self.remote_config.is_some()
                    || self.remote_data_dir.is_some()
                {
                    return Err(ConfigError::Invalid(format!(
                        "peers.{id} uses tls transport and cannot specify SSH fields"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn is_valid_tls_address(address: &str) -> bool {
    if address.is_empty()
        || address
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return false;
    }
    if address.parse::<SocketAddr>().is_ok() {
        return true;
    }
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && !host.contains(['/', '\\', '@', ':'])
        && port.parse::<u16>().is_ok_and(|value| value > 0)
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawHostConfig {
    #[serde(default = "default_true")]
    shared_daemon: bool,
    #[serde(default = "default_idle_timeout_sec")]
    idle_timeout_sec: u64,
    on_ui_close: HostUiClosePolicy,
    id: Option<String>,
    network: HostNetworkConfig,
}

impl Default for RawHostConfig {
    fn default() -> Self {
        Self {
            shared_daemon: true,
            idle_timeout_sec: default_idle_timeout_sec(),
            on_ui_close: HostUiClosePolicy::Detach,
            id: None,
            network: HostNetworkConfig::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TuiLanguage {
    #[default]
    En,
    Zh,
}

impl<'de> Deserialize<'de> for TuiLanguage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "en_us" => Ok(Self::En),
            "zh" | "zh-hans" | "zh-cn" | "zh_hans" | "zh_cn" => Ok(Self::Zh),
            _ => Err(serde::de::Error::custom(format!(
                "invalid tui.language {raw:?}: expected \"en\" or \"zh\""
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TuiKeymapMode {
    #[default]
    Default,
    Vim,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TuiGraphicsProtocol {
    #[default]
    Auto,
    KittyUnicode,
    Ascii,
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TuiConfig {
    pub language: TuiLanguage,
    pub theme: String,
    pub keymap: TuiKeymapMode,
    pub graphics_protocol: TuiGraphicsProtocol,
    #[serde(default = "default_true")]
    pub mouse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<Vec<String>>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            language: TuiLanguage::En,
            theme: "catppuccin_mocha".into(),
            keymap: TuiKeymapMode::Default,
            graphics_protocol: TuiGraphicsProtocol::Auto,
            mouse: true,
            editor: None,
        }
    }
}

impl TuiConfig {
    pub(crate) fn validate(&self) -> Result<(), ConfigError> {
        if self.theme.trim().is_empty() || self.theme.chars().any(char::is_control) {
            return Err(ConfigError::Invalid(
                "tui.theme must be nonblank and contain no control characters".into(),
            ));
        }
        validate_editor_named("tui.editor", self.editor.as_deref())?;
        Ok(())
    }
}

#[derive(Debug)]
pub struct Config {
    pub level1: Workspace,
    pub level2: Vec<Workspace>,
    pub level3: Vec<ExecutionWorkspace>,
    pub engines: BTreeMap<String, EngineConfig>,
    pub profiles: Profiles,
    pub profile_descriptions: ProfileDescriptions,
    pub family_rules: Vec<FamilyRule>,
    pub proxy: ProxyConfig,
    pub host: HostDaemonConfig,
    pub host_id: Option<String>,
    pub host_network: HostNetworkConfig,
    pub peers: BTreeMap<String, PeerConfig>,
    pub tui: TuiConfig,
    pub home_mode: HomeMode,
    pub confirm_before_dispatch: bool,
    pub skip_auto_verify: bool,
    pub external_editor: Option<Vec<String>>,
    pub interactive_retry_limit: u32,
    pub handoff_retry_limit: u32,
    pub first_response_timeout_sec: Option<u64>,
    pub turn_idle_timeout_sec: Option<u64>,
    pub turn_timeout_sec: Option<u64>,
    pub paths: PathTemplates,
    pub evidence_dir_template: String,
    base_dir: PathBuf,
    home_dir: PathBuf,
    evidence_root: Option<PathBuf>,
    workspaces: WorkspacesConfig,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    level1: Option<WorkspaceConfigEntry>,
    level2: Vec<WorkspaceConfigEntry>,
    level3: Vec<ExecutionWorkspaceConfigEntry>,
    engines: BTreeMap<String, EngineConfig>,
    profiles: Profiles,
    profile_descriptions: ProfileDescriptions,
    family_rules: Vec<FamilyRule>,
    proxy: ProxyConfig,
    host: RawHostConfig,
    peers: BTreeMap<String, PeerConfig>,
    tui: TuiConfig,
    home_mode: HomeMode,
    confirm_before_dispatch: bool,
    skip_auto_verify: bool,
    external_editor: Option<Vec<String>>,
    interactive_retry_limit: u32,
    handoff_retry_limit: u32,
    #[serde(default, skip_serializing, rename = "trial_min_samples")]
    _legacy_trial_min_samples: Option<usize>,
    first_response_timeout_sec: Option<u64>,
    turn_idle_timeout_sec: Option<u64>,
    turn_timeout_sec: Option<u64>,
    paths: PathTemplates,
    evidence_root: Option<String>,
    evidence_dir_template: String,
}

impl Default for RawConfig {
    fn default() -> Self {
        Self {
            level1: None,
            level2: Vec::new(),
            level3: Vec::new(),
            engines: BTreeMap::new(),
            profiles: BTreeMap::new(),
            profile_descriptions: BTreeMap::new(),
            family_rules: Vec::new(),
            proxy: ProxyConfig::default(),
            host: RawHostConfig::default(),
            peers: BTreeMap::new(),
            tui: TuiConfig::default(),
            home_mode: HomeMode::Isolated,
            confirm_before_dispatch: false,
            skip_auto_verify: false,
            external_editor: None,
            interactive_retry_limit: 20,
            handoff_retry_limit: 2,
            _legacy_trial_min_samples: None,
            first_response_timeout_sec: None,
            turn_idle_timeout_sec: None,
            turn_timeout_sec: None,
            paths: PathTemplates::default(),
            evidence_root: None,
            evidence_dir_template: "{task_id}-{brief_version}".into(),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Workspace {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ExecutionWorkspace {
    pub workspace: Workspace,
    pub level2: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfigEntry {
    pub id: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionWorkspaceConfigEntry {
    pub id: String,
    pub path: String,
    pub level2: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspacesConfig {
    pub level1: WorkspaceConfigEntry,
    pub level2: Vec<WorkspaceConfigEntry>,
    pub level3: Vec<ExecutionWorkspaceConfigEntry>,
}

impl WorkspacesConfig {
    pub(crate) fn entry(&self, id: &str) -> Option<(&str, Option<&str>)> {
        std::iter::once(&self.level1)
            .chain(&self.level2)
            .find(|entry| entry.id == id)
            .map(|entry| (entry.path.as_str(), None))
            .or_else(|| {
                self.level3
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| (entry.path.as_str(), Some(entry.level2.as_str())))
            })
    }

    fn merge(&self, form: &Self, disk: &Self) -> Result<Self, ConfigError> {
        let mut ids = BTreeSet::new();
        for id in std::iter::once(&form.level1.id)
            .chain(form.level2.iter().map(|entry| &entry.id))
            .chain(form.level3.iter().map(|entry| &entry.id))
        {
            validate_workspace_id(&mut ids, id)?;
        }
        Ok(Self {
            level1: merge_setting("level1", &self.level1, &form.level1, &disk.level1)?.clone(),
            level2: merge_workspace_list(
                "level2",
                &self.level2,
                &form.level2,
                &disk.level2,
                |entry| &entry.id,
            )?,
            level3: merge_workspace_list(
                "level3",
                &self.level3,
                &form.level3,
                &disk.level3,
                |entry| &entry.id,
            )?,
        })
    }
}

fn merge_workspace_list<T: Clone + Eq>(
    name: &str,
    baseline: &[T],
    form: &[T],
    disk: &[T],
    id: impl Fn(&T) -> &String,
) -> Result<Vec<T>, ConfigError> {
    let mut seen = BTreeSet::new();
    let mut merged = Vec::new();
    for key in form.iter().chain(disk).chain(baseline).map(&id) {
        if seen.insert(key)
            && let Some(entry) = merge_setting(
                &format!("{name}.{key}"),
                &baseline.iter().find(|entry| id(entry) == key),
                &form.iter().find(|entry| id(entry) == key),
                &disk.iter().find(|entry| id(entry) == key),
            )?
        {
            merged.push((*entry).clone());
        }
    }
    Ok(merged)
}

fn validate_workspace_id(ids: &mut BTreeSet<String>, id: &str) -> Result<(), ConfigError> {
    if !workspace_id(id) {
        return Err(ConfigError::Workspace("invalid workspace ID".into()));
    }
    if !ids.insert(id.to_owned()) {
        return Err(ConfigError::Workspace(format!(
            "duplicate workspace ID: {id}"
        )));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    Acp,
    Codex,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolPermissionMode {
    #[default]
    #[serde(alias = "read_only")]
    Interactive,
    AutoApprove,
}

impl From<ProtocolPermissionMode> for anulus_agent::PermissionMode {
    fn from(mode: ProtocolPermissionMode) -> Self {
        match mode {
            ProtocolPermissionMode::Interactive => Self::Interactive,
            ProtocolPermissionMode::AutoApprove => Self::AutoApprove,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub program: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<EngineAdapter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_mode: Option<HomeMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_landlock: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_arg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProtocolKind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocol_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocol_read_only_args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_model_arg: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub protocol_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocol_env_unset: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_permission_mode: Option<ProtocolPermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_sandbox: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_approval_policy: Option<String>,
}

impl EngineConfig {
    pub fn resolve_protocol(&self, id: &str) -> Result<ProtocolKind, ConfigError> {
        if let Some(protocol) = self.protocol {
            return Ok(protocol);
        }
        match EngineAdapter::resolve(id, &self.program, self.adapter) {
            EngineAdapter::Codex => Ok(ProtocolKind::Codex),
            EngineAdapter::Agy | EngineAdapter::Omp => Ok(ProtocolKind::Acp),
            EngineAdapter::Configured => Err(ConfigError::Invalid(format!(
                "engine {id}: missing protocol (expected \"acp\" or \"codex\")"
            ))),
        }
    }

    pub(crate) fn validate(&self, id: &str) -> Result<(), ConfigError> {
        if !identifier(id)
            || !nonblank(&self.program)
            || self
                .default_family
                .as_deref()
                .is_some_and(|family| !nonblank(family))
        {
            return Err(ConfigError::Invalid(format!(
                "invalid engine template: {id}"
            )));
        }
        self.validate_protocol(id)
    }

    fn validate_protocol(&self, id: &str) -> Result<(), ConfigError> {
        let fail = |field| ConfigError::Invalid(format!("engine {id}: invalid {field}"));
        let protocol = self.resolve_protocol(id)?;
        if self
            .protocol_args
            .iter()
            .chain(&self.protocol_read_only_args)
            .chain(&self.read_only_args)
            .any(|arg| arg.contains('\0'))
            || self
                .protocol_model_arg
                .as_deref()
                .is_some_and(|arg| !nonblank(arg))
            || self.model_arg.as_deref().is_some_and(|arg| !nonblank(arg))
        {
            return Err(fail("protocol arguments"));
        }
        if self
            .protocol_env
            .keys()
            .chain(&self.protocol_env_unset)
            .any(|key| {
                key.is_empty()
                    || key.contains(char::is_whitespace)
                    || key.contains(['=', '\0'])
                    || key.starts_with("ANULUS_")
            })
            || self.protocol_env.values().any(|value| value.contains('\0'))
        {
            return Err(fail("protocol environment"));
        }
        if let Some(sandbox) = self.codex_sandbox.as_deref()
            && (protocol != ProtocolKind::Codex
                || !matches!(
                    sandbox,
                    "read-only" | "workspace-write" | "danger-full-access"
                ))
        {
            return Err(fail("codex_sandbox"));
        }
        if let Some(policy) = self.codex_approval_policy.as_deref()
            && (protocol != ProtocolKind::Codex
                || !matches!(policy, "untrusted" | "on-failure" | "on-request" | "never"))
        {
            return Err(fail("codex_approval_policy"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PathTemplates {
    pub brief: String,
    pub report: String,
    pub verify_report: String,
    pub ledger: String,
}

impl Default for PathTemplates {
    fn default() -> Self {
        Self {
            brief: "prompts/{task_id}-{brief_version}.md".into(),
            report: "reports/{task_id}-{brief_version}.md".into(),
            verify_report: "reports/{task_id}-{brief_version}-verify.md".into(),
            ledger: "runs/{host}.jsonl".into(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskPaths {
    pub brief: PathBuf,
    pub report: PathBuf,
    pub verify_report: PathBuf,
    pub evidence: PathBuf,
}

/// Settings that can change without restarting the host.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct RuntimeSettings {
    pub confirm_before_dispatch: bool,
    pub skip_auto_verify: bool,
    pub proxy: ProxyConfig,
    pub external_editor: Option<Vec<String>>,
}

pub(crate) struct SettingsMerge<'a> {
    pub(crate) settings: RuntimeSettings,
    pub(crate) engines: BTreeMap<String, EngineConfig>,
    pub(crate) workspaces: Option<&'a WorkspacesConfig>,
    pub(crate) profiles: Option<&'a Profiles>,
    pub(crate) profile_descriptions: Option<&'a ProfileDescriptions>,
}

impl RuntimeSettings {
    pub fn proxy_toml(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(&self.proxy)?)
    }
}

fn validate_editor(editor: Option<&[String]>) -> Result<(), ConfigError> {
    validate_editor_named("external_editor", editor)
}

fn validate_editor_named(field: &str, editor: Option<&[String]>) -> Result<(), ConfigError> {
    if let Some(args) = editor
        && (args.first().is_none_or(|program| !nonblank(program))
            || args.iter().any(|arg| arg.contains('\0')))
    {
        return Err(ConfigError::Invalid(format!(
            "{field} requires a nonempty program and NUL-free arguments"
        )));
    }
    Ok(())
}

enum EditTable<'a> {
    Table(&'a mut toml_edit::Table),
    Inline(&'a mut toml_edit::InlineTable),
}

impl EditTable<'_> {
    fn set(&mut self, key: &str, value: toml_edit::Value) {
        match self {
            Self::Table(table) => {
                let mut next = value;
                if let Some(existing) = table.get(key).and_then(toml_edit::Item::as_value) {
                    *next.decor_mut() = existing.decor().clone();
                }
                table[key] = toml_edit::Item::Value(next);
            }
            Self::Inline(inline) => {
                let mut next = value;
                if let Some(existing) = inline.get(key) {
                    *next.decor_mut() = existing.decor().clone();
                }
                inline.insert(key, next);
            }
        }
    }
}

fn ensure_edit_table<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    section: &str,
) -> Result<EditTable<'a>, ConfigError> {
    if !doc.contains_key(section) {
        let mut table = toml_edit::Table::new();
        table.set_implicit(false);
        doc.insert(section, toml_edit::Item::Table(table));
    }
    match doc.get_mut(section) {
        Some(toml_edit::Item::Table(table)) => Ok(EditTable::Table(table)),
        Some(toml_edit::Item::Value(toml_edit::Value::InlineTable(inline))) => {
            Ok(EditTable::Inline(inline))
        }
        _ => Err(ConfigError::Invalid(format!(
            "section [{section}] must be a table"
        ))),
    }
}

fn validate_engines(
    engines: &BTreeMap<String, EngineConfig>,
    profiles: &Profiles,
    proxy: &ProxyConfig,
) -> Result<(), ConfigError> {
    for (id, engine) in engines {
        engine.validate(id)?;
    }
    for (profile, candidates) in profiles {
        if let Some(candidate) = candidates
            .iter()
            .find(|candidate| !engines.contains_key(&candidate.engine))
        {
            return Err(ConfigError::Invalid(format!(
                "profile {profile} references unknown engine {}",
                candidate.engine
            )));
        }
        if !identifier(profile)
            || candidates.is_empty()
            || candidates
                .iter()
                .any(|candidate| !id_and_candidate_valid(engines, candidate))
        {
            return Err(ConfigError::Invalid(format!(
                "invalid profile candidate chain: {profile}"
            )));
        }
    }
    if let Some(engine) = proxy
        .rules
        .iter()
        .flat_map(|rule| &rule.engines)
        .find(|engine| !engines.contains_key(*engine))
    {
        return Err(ConfigError::Invalid(format!(
            "proxy rule references unknown engine {engine}"
        )));
    }
    proxy.validate(engines)
}

impl Config {
    /// Report whether `path` names an absent configuration file without
    /// dereferencing symbolic links or creating any directories.
    pub fn is_file_missing(path: &Path) -> bool {
        if path.as_os_str().is_empty() {
            return false;
        }
        match fs::symlink_metadata(path) {
            Err(error) => error.kind() == io::ErrorKind::NotFound,
            Ok(_) => false,
        }
    }

    /// Create a minimal native-home configuration and its workspace directory
    /// without ever overwriting an existing filesystem entry at `path`.
    pub fn initialize_minimal(
        path: &Path,
        home_dir: &Path,
        level1_id: &str,
        level1_path: &str,
    ) -> Result<Self, ConfigError> {
        if path.as_os_str().is_empty() {
            return Err(ConfigError::Invalid(
                "configuration file needs a parent".into(),
            ));
        }
        let location = std::path::absolute(path).map_err(path_error("configuration file"))?;
        let base = location
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration file needs a parent".into()))?;
        let id = level1_id.trim();
        if id.is_empty() || id.contains('\0') {
            return Err(ConfigError::Workspace("invalid workspace ID".into()));
        }
        let mut ids = BTreeSet::new();
        validate_workspace_id(&mut ids, id)?;
        let raw_path = level1_path.trim();
        if raw_path.is_empty() || raw_path.contains('\0') {
            return Err(ConfigError::Workspace(format!(
                "workspace {id}: invalid path"
            )));
        }
        match fs::symlink_metadata(&location) {
            Ok(_) => {
                return Err(ConfigError::Path {
                    context: "configuration file already exists".into(),
                    source: io::Error::from(io::ErrorKind::AlreadyExists),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(path_error("configuration file")(error)),
        }
        let resolved_base = resolve_absolute(base).map_err(path_error("configuration base"))?;
        let resolved_home = resolve_absolute(home_dir).map_err(path_error("home directory"))?;
        let root = expand_home(raw_path, &resolved_home).map_err(path_error(raw_path))?;
        let resolved_level1 =
            resolve_absolute(&resolved_base.join(root)).map_err(path_error(raw_path))?;
        match fs::symlink_metadata(&resolved_level1) {
            Ok(metadata) if !metadata.is_dir() => {
                return Err(ConfigError::Workspace(format!(
                    "workspace {id}: path is not a directory"
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(path_error(raw_path)(error)),
        }
        let mut document = toml::Table::new();
        document.insert("home_mode".into(), toml::Value::String("native".into()));
        document.insert(
            "level1".into(),
            toml::Value::try_from(WorkspaceConfigEntry {
                id: id.to_owned(),
                path: raw_path.to_owned(),
            })?,
        );
        let source = toml::to_string_pretty(&document)?;
        let saved = Self::parse(&source, base, home_dir)?;
        fs::create_dir_all(&saved.level1.path).map_err(path_error("workspace directory"))?;
        fs::create_dir_all(base).map_err(path_error("configuration directory"))?;
        let mut staged =
            tempfile::NamedTempFile::new_in(base).map_err(path_error("stage configuration"))?;
        staged
            .write_all(source.as_bytes())
            .map_err(path_error("write configuration"))?;
        staged
            .as_file()
            .sync_all()
            .map_err(path_error("sync configuration"))?;
        staged.persist_noclobber(&location).map_err(|error| {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                ConfigError::Path {
                    context: "configuration file already exists".into(),
                    source: io::Error::from(io::ErrorKind::AlreadyExists),
                }
            } else {
                path_error("write configuration")(error.error)
            }
        })?;
        Ok(saved)
    }

    /// Load a file. Relative workspace roots are relative to the configuration file.
    pub fn load(path: &Path, home_dir: &Path) -> Result<Self, ConfigError> {
        let source = fs::read_to_string(path).map_err(path_error(path.display().to_string()))?;
        let base = std::path::absolute(path).map_err(path_error("configuration path"))?;
        let base = base
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration file needs a parent".into()))?;
        Self::parse(&source, base, home_dir)
    }

    /// Parse and validate TOML using explicit absolute base and home directories.
    pub fn parse(source: &str, base_dir: &Path, home_dir: &Path) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(source)?;
        for (name, value) in [
            ("first_response_timeout_sec", raw.first_response_timeout_sec),
            ("turn_idle_timeout_sec", raw.turn_idle_timeout_sec),
            ("turn_timeout_sec", raw.turn_timeout_sec),
        ] {
            if value == Some(0) {
                return Err(ConfigError::Invalid(format!(
                    "{name} must be greater than 0"
                )));
            }
        }
        let base_dir = resolve_absolute(base_dir).map_err(path_error("configuration base"))?;
        let home_dir = resolve_absolute(home_dir).map_err(path_error("home directory"))?;
        let resolve_root = |value: &str| {
            let path = expand_home(value, &home_dir).map_err(path_error(value))?;
            resolve_absolute(&base_dir.join(path)).map_err(path_error(value))
        };
        let workspaces = WorkspacesConfig {
            level1: raw
                .level1
                .ok_or_else(|| ConfigError::Workspace("missing level1 workspace".into()))?,
            level2: raw.level2,
            level3: raw.level3,
        };
        let mut ids = BTreeSet::new();
        let mut workspace = |id: &str, path: &str| {
            validate_workspace_id(&mut ids, id)?;
            if !nonblank(path) {
                return Err(ConfigError::Workspace(format!(
                    "workspace {id}: invalid path"
                )));
            }
            Ok(Workspace {
                id: id.to_owned(),
                path: resolve_root(path)?,
            })
        };
        let level1 = workspace(&workspaces.level1.id, &workspaces.level1.path)?;
        let level2: Vec<_> = workspaces
            .level2
            .iter()
            .map(|entry| workspace(&entry.id, &entry.path))
            .collect::<Result<_, _>>()?;
        let level3: Vec<_> = workspaces
            .level3
            .iter()
            .map(|entry| {
                if !level2.iter().any(|parent| parent.id == entry.level2) {
                    return Err(ConfigError::Workspace(format!(
                        "execution workspace {} references unknown level2 workspace {}",
                        entry.id, entry.level2
                    )));
                }
                Ok(ExecutionWorkspace {
                    workspace: workspace(&entry.id, &entry.path)?,
                    level2: entry.level2.clone(),
                })
            })
            .collect::<Result<_, _>>()?;
        validate_engines(&raw.engines, &raw.profiles, &raw.proxy)?;
        let profile_descriptions = normalize_profile_descriptions(&raw.profile_descriptions)?;
        if raw
            .family_rules
            .iter()
            .any(|rule| !nonblank(&rule.prefix) || !nonblank(&rule.family))
        {
            return Err(ConfigError::Invalid(
                "model family rules require nonempty prefixes and families".into(),
            ));
        }
        let evidence_root = raw.evidence_root.as_deref().map(resolve_root).transpose()?;
        validate_editor(raw.external_editor.as_deref())?;
        let host = HostDaemonConfig {
            shared_daemon: raw.host.shared_daemon,
            idle_timeout_sec: raw.host.idle_timeout_sec,
            on_ui_close: raw.host.on_ui_close,
        };
        host.validate()?;
        if let Some(id) = raw.host.id.as_deref()
            && !identifier(id)
        {
            return Err(ConfigError::Invalid(format!("invalid host.id: {id}")));
        }
        raw.host.network.validate()?;
        for (peer_id, peer) in &raw.peers {
            peer.validate(peer_id)?;
        }
        raw.tui.validate()?;
        let config = Self {
            level1,
            level2,
            level3,
            workspaces,
            base_dir,
            home_dir,
            evidence_root,
            engines: raw.engines,
            profiles: raw.profiles,
            profile_descriptions,
            family_rules: raw.family_rules,
            proxy: raw.proxy,
            host,
            host_id: raw.host.id,
            host_network: raw.host.network,
            peers: raw.peers,
            tui: raw.tui,
            home_mode: raw.home_mode,
            confirm_before_dispatch: raw.confirm_before_dispatch,
            skip_auto_verify: raw.skip_auto_verify,
            external_editor: raw.external_editor,
            interactive_retry_limit: raw.interactive_retry_limit,
            handoff_retry_limit: raw.handoff_retry_limit,
            first_response_timeout_sec: raw.first_response_timeout_sec,
            turn_idle_timeout_sec: raw.turn_idle_timeout_sec,
            turn_timeout_sec: raw.turn_timeout_sec,
            paths: raw.paths,
            evidence_dir_template: raw.evidence_dir_template,
        };
        let sample = config.level2.iter().chain(std::iter::once(&config.level1));
        for project in sample {
            config.resolve_task_paths(&project.id, "TASK", BriefVersion::FIRST)?;
            config.resolve_ledger_path(&project.id, "host")?;
        }
        Ok(config)
    }

    pub fn configured_workspaces(&self) -> &WorkspacesConfig {
        &self.workspaces
    }

    pub(crate) fn workspace_path(&self, id: &str) -> Option<&Path> {
        std::iter::once(&self.level1)
            .chain(&self.level2)
            .chain(self.level3.iter().map(|entry| &entry.workspace))
            .find(|entry| entry.id == id)
            .map(|entry| entry.path.as_path())
    }

    pub(crate) fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    pub(crate) fn home_dir(&self) -> &Path {
        &self.home_dir
    }

    pub fn effective_host_id<'a>(&'a self, fallback: &'a str) -> &'a str {
        self.host_id.as_deref().unwrap_or(fallback)
    }

    pub(crate) fn to_raw_toml(&self) -> Result<String, ConfigError> {
        // Convert FamilyRule items via toml::Value since FamilyRule lives in routing.rs.
        let mut table = toml::Table::new();
        table.insert(
            "level1".into(),
            toml::Value::try_from(&self.workspaces.level1)?,
        );
        table.insert(
            "level2".into(),
            toml::Value::try_from(&self.workspaces.level2)?,
        );
        table.insert(
            "level3".into(),
            toml::Value::try_from(&self.workspaces.level3)?,
        );
        table.insert("engines".into(), toml::Value::try_from(&self.engines)?);
        table.insert("profiles".into(), toml::Value::try_from(&self.profiles)?);
        table.insert(
            "profile_descriptions".into(),
            toml::Value::try_from(&self.profile_descriptions)?,
        );
        let family_rules: Vec<toml::Value> = self
            .family_rules
            .iter()
            .map(|rule| {
                let mut entry = toml::Table::new();
                entry.insert("prefix".into(), toml::Value::String(rule.prefix.clone()));
                entry.insert("family".into(), toml::Value::String(rule.family.clone()));
                toml::Value::Table(entry)
            })
            .collect();
        table.insert("family_rules".into(), toml::Value::Array(family_rules));
        table.insert("proxy".into(), toml::Value::try_from(&self.proxy)?);
        let mut host_table = match toml::Value::try_from(&self.host)? {
            toml::Value::Table(table) => table,
            _ => return Err(ConfigError::Invalid("host must be a table".into())),
        };
        if let Some(id) = &self.host_id {
            host_table.insert("id".into(), toml::Value::String(id.clone()));
        }
        if self.host_network != HostNetworkConfig::default() {
            host_table.insert("network".into(), toml::Value::try_from(&self.host_network)?);
        }
        table.insert("host".into(), toml::Value::Table(host_table));
        if !self.peers.is_empty() {
            table.insert("peers".into(), toml::Value::try_from(&self.peers)?);
        }
        table.insert("tui".into(), toml::Value::try_from(&self.tui)?);
        table.insert("home_mode".into(), toml::Value::try_from(self.home_mode)?);
        table.insert(
            "confirm_before_dispatch".into(),
            toml::Value::Boolean(self.confirm_before_dispatch),
        );
        table.insert(
            "skip_auto_verify".into(),
            toml::Value::Boolean(self.skip_auto_verify),
        );
        if let Some(editor) = &self.external_editor {
            table.insert("external_editor".into(), toml::Value::try_from(editor)?);
        }
        table.insert(
            "interactive_retry_limit".into(),
            toml::Value::Integer(i64::from(self.interactive_retry_limit)),
        );
        table.insert(
            "handoff_retry_limit".into(),
            toml::Value::Integer(i64::from(self.handoff_retry_limit)),
        );
        if let Some(value) = self.first_response_timeout_sec {
            table.insert(
                "first_response_timeout_sec".into(),
                toml::Value::Integer(
                    i64::try_from(value)
                        .map_err(|_| ConfigError::Invalid("timeout exceeds i64 range".into()))?,
                ),
            );
        }
        if let Some(value) = self.turn_idle_timeout_sec {
            table.insert(
                "turn_idle_timeout_sec".into(),
                toml::Value::Integer(
                    i64::try_from(value)
                        .map_err(|_| ConfigError::Invalid("timeout exceeds i64 range".into()))?,
                ),
            );
        }
        if let Some(value) = self.turn_timeout_sec {
            table.insert(
                "turn_timeout_sec".into(),
                toml::Value::Integer(
                    i64::try_from(value)
                        .map_err(|_| ConfigError::Invalid("timeout exceeds i64 range".into()))?,
                ),
            );
        }
        table.insert("paths".into(), toml::Value::try_from(&self.paths)?);
        if let Some(root) = &self.evidence_root {
            table.insert(
                "evidence_root".into(),
                toml::Value::String(root.to_string_lossy().into_owned()),
            );
        }
        table.insert(
            "evidence_dir_template".into(),
            toml::Value::String(self.evidence_dir_template.clone()),
        );
        Ok(toml::to_string_pretty(&table)?)
    }

    pub fn effective_home_mode(&self, engine_id: &str) -> HomeMode {
        self.engines
            .get(engine_id)
            .and_then(|engine| engine.home_mode)
            .unwrap_or(self.home_mode)
    }

    pub fn effective_adapter(&self, engine_id: &str) -> EngineAdapter {
        self.engines
            .get(engine_id)
            .map(|engine| EngineAdapter::resolve(engine_id, &engine.program, engine.adapter))
            .unwrap_or_else(|| EngineAdapter::for_engine(engine_id))
    }

    pub fn effective_protocol(&self, engine_id: &str) -> ProtocolKind {
        self.engines
            .get(engine_id)
            .and_then(|engine| engine.resolve_protocol(engine_id).ok())
            .unwrap_or(ProtocolKind::Acp)
    }

    pub fn should_enforce_landlock(&self, engine_id: &str) -> bool {
        let mode = self.effective_home_mode(engine_id);
        self.engines
            .get(engine_id)
            .and_then(|engine| engine.enforce_landlock)
            .unwrap_or(mode == HomeMode::Isolated)
    }

    pub fn runtime_settings(&self) -> RuntimeSettings {
        RuntimeSettings {
            confirm_before_dispatch: self.confirm_before_dispatch,
            skip_auto_verify: self.skip_auto_verify,
            proxy: self.proxy.clone(),
            external_editor: self.external_editor.clone(),
        }
    }

    pub(crate) fn validate_runtime_settings(
        &self,
        settings: &RuntimeSettings,
    ) -> Result<(), ConfigError> {
        validate_editor(settings.external_editor.as_deref())?;
        settings.proxy.validate(&self.engines)
    }

    pub(crate) fn apply_runtime_settings(&mut self, settings: RuntimeSettings) {
        self.confirm_before_dispatch = settings.confirm_before_dispatch;
        self.skip_auto_verify = settings.skip_auto_verify;
        self.proxy = settings.proxy;
        self.external_editor = settings.external_editor;
    }

    /// Validate the replacement file before atomically publishing it in the same directory.
    /// Retain the untouched values, including local path spellings and engine configuration.
    pub fn save_runtime_settings(
        path: &Path,
        home: &Path,
        settings: &RuntimeSettings,
    ) -> Result<(), ConfigError> {
        Self::save_table(path, home, |document, _| {
            let keys = toml::Value::try_from(settings).map_err(ConfigError::Serialize)?;
            let toml::Value::Table(keys) = keys else {
                return Err(ConfigError::Invalid("settings must be a table".into()));
            };
            document.remove("external_editor");
            document.extend(keys);
            Ok(())
        })
        .map(|_| ())
    }

    pub(crate) fn validate_engine_update(
        &self,
        engines: &BTreeMap<String, EngineConfig>,
    ) -> Result<(), ConfigError> {
        validate_engines(engines, &self.profiles, &self.proxy)
    }

    /// Atomically persist only the `[tui]` table while preserving comments and untouched sections.
    pub fn save_tui_settings(&self, tui: TuiConfig, location: &Path) -> Result<Self, ConfigError> {
        tui.validate()?;
        Self::save_toml_document(
            location,
            self.home_dir(),
            |doc, _| {
                let lang = match tui.language {
                    TuiLanguage::En => "en",
                    TuiLanguage::Zh => "zh",
                };
                let keymap = match tui.keymap {
                    TuiKeymapMode::Default => "default",
                    TuiKeymapMode::Vim => "vim",
                };
                let proto = match tui.graphics_protocol {
                    TuiGraphicsProtocol::Auto => "auto",
                    TuiGraphicsProtocol::KittyUnicode => "kitty_unicode",
                    TuiGraphicsProtocol::Ascii => "ascii",
                };
                let mut table = ensure_edit_table(doc, "tui")?;
                table.set("language", toml_edit::Value::from(lang));
                table.set("theme", toml_edit::Value::from(tui.theme.as_str()));
                table.set("keymap", toml_edit::Value::from(keymap));
                table.set("graphics_protocol", toml_edit::Value::from(proto));
                table.set("mouse", toml_edit::Value::from(tui.mouse));
                if let Some(editor) = &tui.editor {
                    let mut array = toml_edit::Array::new();
                    for part in editor {
                        array.push(part.as_str());
                    }
                    table.set("editor", toml_edit::Value::Array(array));
                }
                Ok(())
            },
            |_| Ok(()),
        )
    }

    /// Atomically persist only the `[host]` table while preserving comments and untouched sections.
    pub fn save_host_daemon_settings(
        &self,
        host: HostDaemonConfig,
        location: &Path,
    ) -> Result<Self, ConfigError> {
        host.validate()?;
        Self::save_toml_document(
            location,
            self.home_dir(),
            |doc, _| {
                let on_ui_close = match host.on_ui_close {
                    HostUiClosePolicy::Detach => "detach",
                    HostUiClosePolicy::AutoStop => "auto_stop",
                };
                let mut table = ensure_edit_table(doc, "host")?;
                table.set("shared_daemon", toml_edit::Value::from(host.shared_daemon));
                table.set(
                    "idle_timeout_sec",
                    toml_edit::Value::from(i64::try_from(host.idle_timeout_sec).map_err(|_| {
                        ConfigError::Invalid("host.idle_timeout_sec exceeds i64 range".into())
                    })?),
                );
                table.set("on_ui_close", toml_edit::Value::from(on_ui_close));
                Ok(())
            },
            |_| Ok(()),
        )
    }

    /// Atomically persist updated `[profiles]` chains while preserving comments and untouched sections.
    pub fn save_routing_profiles(
        &self,
        profiles: &Profiles,
        location: &Path,
    ) -> Result<Self, ConfigError> {
        Self::save_toml_document(
            location,
            self.home_dir(),
            |doc, disk| {
                validate_engines(&disk.engines, profiles, &disk.proxy)?;
                let mut table = ensure_edit_table(doc, "profiles")?;
                for (name, candidates) in profiles {
                    if disk.profiles.get(name) == Some(candidates) {
                        continue;
                    }
                    let mut array = toml_edit::Array::new();
                    for candidate in candidates {
                        let mut item = toml_edit::InlineTable::new();
                        item.insert("engine", toml_edit::Value::from(candidate.engine.as_str()));
                        if let Some(model) = &candidate.model {
                            item.insert("model", toml_edit::Value::from(model.as_str()));
                        }
                        if let Some(family) = &candidate.model_family {
                            item.insert("model_family", toml_edit::Value::from(family.as_str()));
                        }
                        if let Some(thought) = &candidate.thought_level {
                            item.insert("thought_level", toml_edit::Value::from(thought.as_str()));
                        }
                        array.push_formatted(toml_edit::Value::InlineTable(item));
                    }
                    table.set(name, toml_edit::Value::Array(array));
                }
                Ok(())
            },
            |_| Ok(()),
        )
    }

    pub fn save_engines(
        path: &Path,
        home: &Path,
        engines: &BTreeMap<String, EngineConfig>,
    ) -> Result<(), ConfigError> {
        Self::save_table(path, home, |document, _| {
            let table = toml::Value::try_from(engines)?;
            document.insert("engines".to_owned(), table);
            Ok(())
        })
        .map(|_| ())
    }

    pub(crate) fn validate_settings_and_engines(
        &self,
        settings: &RuntimeSettings,
        engines: &BTreeMap<String, EngineConfig>,
    ) -> Result<(), ConfigError> {
        validate_editor(settings.external_editor.as_deref())?;
        validate_engines(engines, &self.profiles, &settings.proxy)
    }

    /// Atomically update runtime settings and engine configurations together after full validation.
    pub fn save_settings_and_engines(
        path: &Path,
        home: &Path,
        settings: &RuntimeSettings,
        engines: &BTreeMap<String, EngineConfig>,
    ) -> Result<(), ConfigError> {
        Self::save_table(path, home, |document, _| {
            let keys = toml::Value::try_from(settings).map_err(ConfigError::Serialize)?;
            let toml::Value::Table(keys) = keys else {
                return Err(ConfigError::Invalid("settings must be a table".into()));
            };
            let engines_table = toml::Value::try_from(engines)?;
            document.remove("external_editor");
            document.extend(keys);
            document.insert("engines".to_owned(), engines_table);
            Ok(())
        })
        .map(|_| ())
    }

    pub(crate) fn merge_settings_and_engines(
        &self,
        path: &Path,
        settings: RuntimeSettings,
        engines: BTreeMap<String, EngineConfig>,
    ) -> Result<Self, ConfigError> {
        self.merge_all_settings(
            path,
            SettingsMerge {
                settings,
                engines,
                workspaces: None,
                profiles: None,
                profile_descriptions: None,
            },
            |_| Ok(()),
        )
    }

    pub(crate) fn merge_all_settings(
        &self,
        path: &Path,
        update: SettingsMerge<'_>,
        validate: impl FnOnce(&Self) -> Result<(), ConfigError>,
    ) -> Result<Self, ConfigError> {
        let SettingsMerge {
            settings,
            engines,
            workspaces,
            profiles,
            profile_descriptions,
        } = update;
        Self::save_validated_table(
            path,
            self.home_dir(),
            |document, disk| {
                if let Some(workspaces) = workspaces {
                    let merged = self.workspaces.merge(workspaces, &disk.workspaces)?;
                    document.insert("level1".into(), toml::Value::try_from(merged.level1)?);
                    document.insert("level2".into(), toml::Value::try_from(merged.level2)?);
                    document.insert("level3".into(), toml::Value::try_from(merged.level3)?);
                }
                let baseline = self.runtime_settings();
                let disk_settings = disk.runtime_settings();
                let settings = RuntimeSettings {
                    confirm_before_dispatch: *merge_setting(
                        "confirm_before_dispatch",
                        &baseline.confirm_before_dispatch,
                        &settings.confirm_before_dispatch,
                        &disk_settings.confirm_before_dispatch,
                    )?,
                    skip_auto_verify: *merge_setting(
                        "skip_auto_verify",
                        &baseline.skip_auto_verify,
                        &settings.skip_auto_verify,
                        &disk_settings.skip_auto_verify,
                    )?,
                    proxy: merge_setting(
                        "proxy",
                        &baseline.proxy,
                        &settings.proxy,
                        &disk_settings.proxy,
                    )?
                    .clone(),
                    external_editor: merge_setting(
                        "external_editor",
                        &baseline.external_editor,
                        &settings.external_editor,
                        &disk_settings.external_editor,
                    )?
                    .clone(),
                };
                let engines =
                    merge_named_entries("engines", &self.engines, &engines, &disk.engines)?;
                let final_profiles = if let Some(profiles) = profiles {
                    let profiles =
                        merge_named_entries("profiles", &self.profiles, profiles, &disk.profiles)?;
                    document.insert("profiles".into(), toml::Value::try_from(&profiles)?);
                    profiles
                } else {
                    disk.profiles.clone()
                };
                if let Some(descriptions) = profile_descriptions {
                    let normalized = normalize_profile_descriptions(descriptions)?;
                    let mut merged = merge_named_entries(
                        "profile_descriptions",
                        &self.profile_descriptions,
                        &normalized,
                        &disk.profile_descriptions,
                    )?;
                    merged.retain(|key, value| {
                        !value.trim().is_empty()
                            && (final_profiles.contains_key(key)
                                || REQUIRED_PROFILES.contains(&key.as_str()))
                    });
                    if merged.is_empty() {
                        document.remove("profile_descriptions");
                    } else {
                        document.insert(
                            "profile_descriptions".into(),
                            toml::Value::try_from(&merged)?,
                        );
                    }
                }
                let keys = toml::Value::try_from(&settings)?;
                let toml::Value::Table(keys) = keys else {
                    return Err(ConfigError::Invalid("settings must be a table".into()));
                };
                document.remove("external_editor");
                document.extend(keys);
                document.insert("engines".into(), toml::Value::try_from(&engines)?);
                Ok(())
            },
            validate,
        )
    }

    fn save_table(
        path: &Path,
        home: &Path,
        update: impl FnOnce(&mut toml::Table, &Self) -> Result<(), ConfigError>,
    ) -> Result<Self, ConfigError> {
        Self::save_validated_table(path, home, update, |_| Ok(()))
    }

    fn save_validated_table(
        path: &Path,
        home: &Path,
        update: impl FnOnce(&mut toml::Table, &Self) -> Result<(), ConfigError>,
        validate: impl FnOnce(&Self) -> Result<(), ConfigError>,
    ) -> Result<Self, ConfigError> {
        let location = std::path::absolute(path).map_err(path_error("configuration file"))?;
        let base = location
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration file needs a parent".into()))?;
        let path = location
            .canonicalize()
            .map_err(path_error("configuration file"))?;
        let destination = path
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration target needs a parent".into()))?;
        let (mut locked_file, metadata) = loop {
            let file = fs::File::open(&path).map_err(path_error("open configuration"))?;
            file.lock().map_err(path_error("lock configuration"))?;
            let metadata = file
                .metadata()
                .map_err(path_error("configuration metadata"))?;
            let current = fs::metadata(&path).map_err(path_error("configuration metadata"))?;
            if (current.dev(), current.ino()) == (metadata.dev(), metadata.ino()) {
                break (file, metadata);
            }
        };
        let mut original = String::new();
        locked_file
            .read_to_string(&mut original)
            .map_err(path_error("read configuration"))?;
        if !crate::agent::is_path_writable(&path)
            .map_err(path_error("configuration permissions"))?
        {
            return Err(ConfigError::Path {
                context: "configuration file is read-only".into(),
                source: io::Error::from(io::ErrorKind::PermissionDenied),
            });
        }
        let mut document: toml::Table = toml::from_str(&original)?;
        let disk = Self::parse(&original, base, home)?;
        update(&mut document, &disk)?;
        let source = toml::to_string_pretty(&document)?;
        let saved = Self::parse(&source, base, home)?;
        validate(&saved)?;
        let mut staged = tempfile::NamedTempFile::new_in(destination)
            .map_err(path_error("stage configuration"))?;
        staged
            .write_all(source.as_bytes())
            .map_err(path_error("write configuration"))?;
        staged
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(path_error("configuration permissions"))?;
        staged
            .as_file()
            .sync_all()
            .map_err(path_error("sync configuration"))?;
        if location
            .canonicalize()
            .map_err(path_error("configuration file"))?
            != path
            || fs::read_to_string(&path).map_err(path_error("read configuration"))? != original
        {
            return Err(ConfigError::Invalid(
                "configuration file modified externally".into(),
            ));
        }
        staged
            .persist(&path)
            .map_err(|error| path_error("replace configuration")(error.error))?;
        fs::File::open(destination)
            .and_then(|dir| dir.sync_all())
            .map_err(path_error("sync configuration directory"))?;
        drop(locked_file);
        Ok(saved)
    }

    fn save_toml_document(
        path: &Path,
        home: &Path,
        update: impl FnOnce(&mut toml_edit::DocumentMut, &Self) -> Result<(), ConfigError>,
        validate: impl FnOnce(&Self) -> Result<(), ConfigError>,
    ) -> Result<Self, ConfigError> {
        let location = std::path::absolute(path).map_err(path_error("configuration file"))?;
        let base = location
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration file needs a parent".into()))?;
        let path = location
            .canonicalize()
            .map_err(path_error("configuration file"))?;
        let destination = path
            .parent()
            .ok_or_else(|| ConfigError::Invalid("configuration target needs a parent".into()))?;
        let (mut locked_file, metadata) = loop {
            let file = fs::File::open(&path).map_err(path_error("open configuration"))?;
            file.lock().map_err(path_error("lock configuration"))?;
            let metadata = file
                .metadata()
                .map_err(path_error("configuration metadata"))?;
            let current = fs::metadata(&path).map_err(path_error("configuration metadata"))?;
            if (current.dev(), current.ino()) == (metadata.dev(), metadata.ino()) {
                break (file, metadata);
            }
        };
        let mut original = String::new();
        locked_file
            .read_to_string(&mut original)
            .map_err(path_error("read configuration"))?;
        if !crate::agent::is_path_writable(&path)
            .map_err(path_error("configuration permissions"))?
        {
            return Err(ConfigError::Path {
                context: "configuration file is read-only".into(),
                source: io::Error::from(io::ErrorKind::PermissionDenied),
            });
        }
        let mut doc: toml_edit::DocumentMut = original
            .parse()
            .map_err(|error: toml_edit::TomlError| ConfigError::Invalid(error.to_string()))?;
        let disk = Self::parse(&original, base, home)?;
        update(&mut doc, &disk)?;
        let source = doc.to_string();
        let saved = Self::parse(&source, base, home)?;
        validate(&saved)?;
        let mut staged = tempfile::NamedTempFile::new_in(destination)
            .map_err(path_error("stage configuration"))?;
        staged
            .write_all(source.as_bytes())
            .map_err(path_error("write configuration"))?;
        staged
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(path_error("configuration permissions"))?;
        staged
            .as_file()
            .sync_all()
            .map_err(path_error("sync configuration"))?;
        if location
            .canonicalize()
            .map_err(path_error("configuration file"))?
            != path
            || fs::read_to_string(&path).map_err(path_error("read configuration"))? != original
        {
            return Err(ConfigError::Invalid(
                "configuration file modified externally".into(),
            ));
        }
        staged
            .persist(&path)
            .map_err(|error| path_error("replace configuration")(error.error))?;
        fs::File::open(destination)
            .and_then(|dir| dir.sync_all())
            .map_err(path_error("sync configuration directory"))?;
        drop(locked_file);
        Ok(saved)
    }

    /// Resolve the three text artifacts and the evidence directory for a task.
    pub fn resolve_task_paths(
        &self,
        workspace: &str,
        task_id: &str,
        version: BriefVersion,
    ) -> Result<TaskPaths, ConfigError> {
        if !identifier(task_id) {
            return Err(ConfigError::Invalid("invalid task ID".into()));
        }
        let project = self.project(workspace)?;
        let version = version.to_string();
        let values = [
            ("workspace", workspace),
            ("task_id", task_id),
            ("brief_version", version.as_str()),
        ];
        let default_evidence_root = project.path.join("evidence");
        let evidence_root = match self.evidence_root.as_deref() {
            Some(root) => root,
            None => &resolve_under(&project.path, &default_evidence_root)
                .map_err(path_error("evidence root"))?,
        };
        let paths = TaskPaths {
            brief: self.resolve_template(&project.path, &self.paths.brief, &values, true)?,
            report: self.resolve_template(&project.path, &self.paths.report, &values, true)?,
            verify_report: self.resolve_template(
                &project.path,
                &self.paths.verify_report,
                &values,
                true,
            )?,
            evidence: self.resolve_template(
                evidence_root,
                &self.evidence_dir_template,
                &values,
                false,
            )?,
        };
        if paths.brief == paths.report
            || paths.brief == paths.verify_report
            || paths.report == paths.verify_report
        {
            return Err(ConfigError::Invalid(
                "brief, report, and verification report paths must be distinct".into(),
            ));
        }
        Ok(paths)
    }

    pub(crate) fn resolve_subproject_evidence(
        &self,
        workspace: &str,
        task_id: &str,
        version: BriefVersion,
        subproject: &Path,
        default: &Path,
    ) -> Result<PathBuf, ConfigError> {
        let project = self.project(workspace)?;
        let template = &self.evidence_dir_template;
        let Some(root) = &self.evidence_root else {
            let relative = default.strip_prefix(&project.path).map_err(|_| {
                ConfigError::Invalid("evidence directory is outside workspace".into())
            })?;
            return resolve_under(&project.path, &subproject.join(relative))
                .map_err(path_error(template));
        };
        if !template.contains("{workspace}") {
            let relative = default.strip_prefix(root).map_err(|_| {
                ConfigError::Invalid("evidence directory is outside its root".into())
            })?;
            return resolve_under(root, &subproject.join(relative)).map_err(path_error(template));
        }
        let workspace = Path::new(workspace).join(subproject);
        let workspace = workspace
            .to_str()
            .ok_or_else(|| ConfigError::Invalid("invalid subproject path".into()))?;
        self.resolve_template(
            root,
            template,
            &[
                ("workspace", workspace),
                ("task_id", task_id),
                ("brief_version", &version.to_string()),
            ],
            false,
        )
    }

    pub(crate) fn validate_evidence_path(
        &self,
        workspace: &str,
        path: &Path,
    ) -> Result<(), ConfigError> {
        let root = match &self.evidence_root {
            Some(root) => root.as_path(),
            None => &self.project(workspace)?.path,
        };
        let resolved = resolve_under(root, path).map_err(path_error("evidence directory"))?;
        if resolved != path || resolved == root {
            return Err(ConfigError::Invalid(
                "evidence directory changed after dispatch".into(),
            ));
        }
        Ok(())
    }

    pub fn resolve_ledger_path(&self, workspace: &str, host: &str) -> Result<PathBuf, ConfigError> {
        if !identifier(host) {
            return Err(ConfigError::Invalid("invalid ledger host".into()));
        }
        let project = self.project(workspace)?;
        self.resolve_template(
            &project.path,
            &self.paths.ledger,
            &[("workspace", workspace), ("host", host)],
            false,
        )
    }

    pub(crate) fn project(&self, id: &str) -> Result<&Workspace, ConfigError> {
        self.level2
            .iter()
            .chain(std::iter::once(&self.level1))
            .find(|workspace| workspace.id == id)
            .ok_or_else(|| ConfigError::Invalid(format!("unknown governance workspace: {id}")))
    }

    fn resolve_template(
        &self,
        root: &Path,
        template: &str,
        values: &[(&str, &str)],
        artifact: bool,
    ) -> Result<PathBuf, ConfigError> {
        let invalid = || ConfigError::Invalid(format!("invalid path template: {template}"));
        let mut result = String::new();
        let mut remaining = template;
        while let Some((literal, placeholder)) = remaining.split_once('{') {
            if literal.contains('}') {
                return Err(invalid());
            }
            let (name, tail) = placeholder.split_once('}').ok_or_else(invalid)?;
            let (_, value) = values
                .iter()
                .find(|(key, _)| *key == name)
                .ok_or_else(invalid)?;
            result.push_str(literal);
            result.push_str(value);
            remaining = tail;
        }
        if remaining.contains('}') {
            return Err(invalid());
        }
        result.push_str(remaining);
        let path = expand_home(&result, &self.home_dir).map_err(path_error(template))?;
        let path = if artifact {
            resolve_artifact(root, &path)
        } else {
            resolve_under(root, &path)
        }
        .map_err(path_error(template))?;
        if path == root {
            return Err(invalid());
        }
        Ok(path)
    }
}

fn merge_named_entries<T: Clone + Eq>(
    table: &str,
    baseline: &BTreeMap<String, T>,
    form: &BTreeMap<String, T>,
    disk: &BTreeMap<String, T>,
) -> Result<BTreeMap<String, T>, ConfigError> {
    let mut merged = BTreeMap::new();
    for id in baseline
        .keys()
        .chain(form.keys())
        .chain(disk.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        if let Some(value) = merge_setting(
            &format!("{table}.{id}"),
            &baseline.get(id),
            &form.get(id),
            &disk.get(id),
        )? {
            merged.insert(id.clone(), (*value).clone());
        }
    }
    Ok(merged)
}

fn merge_setting<'a, T: Eq>(
    name: &str,
    baseline: &T,
    form: &'a T,
    disk: &'a T,
) -> Result<&'a T, ConfigError> {
    if form == baseline {
        return Ok(disk);
    }
    if disk == baseline || form == disk {
        return Ok(form);
    }
    Err(ConfigError::Invalid(format!(
        "configuration conflict: {name} was modified externally"
    )))
}

pub fn is_valid_engine_id(value: &str) -> bool {
    identifier(value)
}

fn nonblank_os_path(value: Option<&OsStr>, home: &Path) -> Option<PathBuf> {
    let raw = value?;
    if raw.is_empty() {
        return None;
    }
    if let Some(text) = raw.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return None;
        }
        return Some(expand_home(trimmed, home).unwrap_or_else(|_| PathBuf::from(trimmed)));
    }
    Some(PathBuf::from(raw))
}

/// Resolve the default configuration file path across CLI, daemon, and desktop hosts.
///
/// Precedence: `cli_config` > `ANULUS_CONFIG` > `$XDG_CONFIG_HOME/anulus/config.toml` > `~/.config/anulus/config.toml`.
pub fn resolve_default_config_path(
    cli_config: Option<&Path>,
    env_config: Option<&OsStr>,
    xdg_config_home: Option<&OsStr>,
    home: &Path,
) -> PathBuf {
    if let Some(path) = cli_config.and_then(|path| nonblank_os_path(Some(path.as_os_str()), home)) {
        return path;
    }
    if let Some(path) = nonblank_os_path(env_config, home) {
        return path;
    }
    if let Some(xdg) = nonblank_os_path(xdg_config_home, home) {
        return xdg.join("anulus/config.toml");
    }
    home.join(".config/anulus/config.toml")
}

/// Resolve the default runtime data directory across CLI, daemon, and desktop hosts.
///
/// Precedence: `ANULUS_DATA_DIR` > macOS `~/Library/Application Support/Anulus` /
/// non-macOS `$XDG_DATA_HOME/anulus` or `~/.local/share/anulus`.
pub fn resolve_default_data_dir(
    env_data_dir: Option<&OsStr>,
    xdg_data_home: Option<&OsStr>,
    home: &Path,
) -> PathBuf {
    if let Some(path) = nonblank_os_path(env_data_dir, home) {
        return path;
    }
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Anulus")
    } else if let Some(xdg) = nonblank_os_path(xdg_data_home, home) {
        xdg.join("anulus")
    } else {
        home.join(".local/share/anulus")
    }
}

pub(crate) fn nonblank(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn normalize_profile_descriptions(
    raw: &ProfileDescriptions,
) -> Result<ProfileDescriptions, ConfigError> {
    let mut normalized = ProfileDescriptions::new();
    for (key, value) in raw {
        if !identifier(key) {
            return Err(ConfigError::Invalid(format!(
                "invalid profile description key: {key}"
            )));
        }
        if value.contains(['\n', '\r', '\0']) {
            return Err(ConfigError::Invalid(format!(
                "invalid profile description for {key}: must be a single line"
            )));
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > MAX_PROFILE_DESCRIPTION_CHARS {
            return Err(ConfigError::Invalid(format!(
                "invalid profile description for {key}: exceeds {MAX_PROFILE_DESCRIPTION_CHARS} characters"
            )));
        }
        normalized.insert(key.clone(), trimmed.to_owned());
    }
    Ok(normalized)
}

fn id_and_candidate_valid(
    engines: &BTreeMap<String, EngineConfig>,
    candidate: &crate::StackCandidate,
) -> bool {
    engines.contains_key(&candidate.engine)
        && candidate.model.as_deref().is_none_or(nonblank)
        && candidate.model_family.as_deref().is_none_or(nonblank)
        && candidate.thought_level.as_deref().is_none_or(nonblank)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn sample_config_toml() -> &'static str {
        r#"
confirm_before_dispatch = true

[level1]
id = "daily"
path = "root"

[[level2]]
id = "studio"
path = "area"

[engines.primary]
program = "agy"
adapter = "agy"
home_mode = "native"
read_only_args = ["--ro"]
enforce_landlock = false
model_arg = "--legacy-model"
default_family = "gemini"
protocol = "acp"
protocol_args = ["acp"]
protocol_read_only_args = ["--plan-only"]
protocol_model_arg = "--model"
protocol_permission_mode = "interactive"

[engines.secondary]
program = "codex"
protocol = "codex"
protocol_args = ["app-server", "--stdio"]
codex_sandbox = "workspace-write"
codex_approval_policy = "on-request"

[profiles]
general = [{ engine = "primary" }]

[proxy]
strict_direct = true
default_profile = "local"

[proxy.profiles.local.env]
HTTP_PROXY = "http://127.0.0.1:9"

[[proxy.rules]]
engines = ["secondary"]
profile = "local"
"#
    }

    #[test]
    fn save_settings_and_engines_handles_joint_add_remove_profile_guard_and_advanced_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, sample_config_toml()).unwrap();

        let loaded = Config::load(&path, &home).unwrap();
        assert!(is_valid_engine_id("my_tool-1.0"));
        assert!(!is_valid_engine_id(""));
        assert!(!is_valid_engine_id(".."));
        assert!(!is_valid_engine_id("bad/name"));
        assert!(!is_valid_engine_id("bad name"));

        // 1. Jointly add a new engine AND reference it from a new proxy rule in one atomic save.
        let mut settings = loaded.runtime_settings();
        let mut engines = loaded.engines.clone();
        engines.insert(
            "omp".into(),
            EngineConfig {
                program: "omp".into(),
                adapter: Some(EngineAdapter::Omp),
                home_mode: None,
                read_only_args: Vec::new(),
                enforce_landlock: None,
                model_arg: None,
                default_family: None,
                protocol: Some(ProtocolKind::Acp),
                protocol_args: vec!["--mode=acp".into()],
                protocol_read_only_args: Vec::new(),
                protocol_model_arg: None,
                protocol_env: BTreeMap::new(),
                protocol_env_unset: Vec::new(),
                protocol_permission_mode: None,
                codex_sandbox: None,
                codex_approval_policy: None,
            },
        );
        settings.proxy.rules.push(ProxyRule {
            engines: vec!["omp".into()],
            model_families: Vec::new(),
            models: Vec::new(),
            profile: Some("local".into()),
            enabled: true,
        });
        settings.confirm_before_dispatch = false;
        loaded
            .validate_settings_and_engines(&settings, &engines)
            .unwrap();
        Config::save_settings_and_engines(&path, &home, &settings, &engines).unwrap();

        let after_add = Config::load(&path, &home).unwrap();
        assert!(!after_add.confirm_before_dispatch);
        assert!(after_add.engines.contains_key("omp"));
        assert_eq!(after_add.proxy.rules.len(), 2);
        // Unexposed advanced fields on `primary` and `secondary` remained intact.
        assert_eq!(after_add.engines["primary"], loaded.engines["primary"]);
        assert_eq!(after_add.engines["secondary"], loaded.engines["secondary"]);

        // 2. Jointly delete `secondary` AND remove its proxy rule in one atomic save.
        let mut settings = after_add.runtime_settings();
        let mut engines = after_add.engines.clone();
        engines.remove("secondary");
        settings
            .proxy
            .rules
            .retain(|rule| !rule.engines.iter().any(|name| name == "secondary"));
        after_add
            .validate_settings_and_engines(&settings, &engines)
            .unwrap();
        Config::save_settings_and_engines(&path, &home, &settings, &engines).unwrap();

        let after_remove = Config::load(&path, &home).unwrap();
        assert!(!after_remove.engines.contains_key("secondary"));
        assert_eq!(after_remove.proxy.rules.len(), 1);
        assert_eq!(after_remove.proxy.rules[0].engines, ["omp"]);

        // 3. Removing `primary` (still referenced by `profiles.general`) fails with 0 disk mutation.
        let before_bytes = fs::read(&path).unwrap();
        let mut broken_engines = after_remove.engines.clone();
        broken_engines.remove("primary");
        let broken_settings = after_remove.runtime_settings();
        assert!(
            after_remove
                .validate_settings_and_engines(&broken_settings, &broken_engines)
                .is_err()
        );
        assert!(
            Config::save_settings_and_engines(&path, &home, &broken_settings, &broken_engines)
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before_bytes);
    }

    #[test]
    fn skip_auto_verify_defaults_false_round_trips_and_three_way_merges() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, sample_config_toml()).unwrap();

        let baseline = Config::load(&path, &home).unwrap();
        assert!(!baseline.skip_auto_verify);
        assert!(!baseline.runtime_settings().skip_auto_verify);

        // Save round-trip flips skip_auto_verify to true and back.
        let mut enabled = baseline.runtime_settings();
        enabled.skip_auto_verify = true;
        Config::save_runtime_settings(&path, &home, &enabled).unwrap();
        let on_disk = Config::load(&path, &home).unwrap();
        assert!(on_disk.skip_auto_verify);
        assert!(on_disk.runtime_settings().skip_auto_verify);

        // Three-way merge: unchanged form keeps disk change (false -> true).
        let merged = baseline
            .merge_all_settings(
                &path,
                SettingsMerge {
                    settings: baseline.runtime_settings(),
                    engines: baseline.engines.clone(),
                    workspaces: None,
                    profiles: None,
                    profile_descriptions: None,
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(merged.skip_auto_verify);

        // Three-way merge: changed form with unchanged disk applies form (true -> false).
        let mut form_disabled = on_disk.runtime_settings();
        form_disabled.skip_auto_verify = false;
        let merged_form = on_disk
            .merge_all_settings(
                &path,
                SettingsMerge {
                    settings: form_disabled,
                    engines: on_disk.engines.clone(),
                    workspaces: None,
                    profiles: None,
                    profile_descriptions: None,
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(!merged_form.skip_auto_verify);
        assert!(!Config::load(&path, &home).unwrap().skip_auto_verify);

        // Three-way merge: matching concurrent edits (both false -> true) converge cleanly.
        let mut disk_enabled = merged_form.runtime_settings();
        disk_enabled.skip_auto_verify = true;
        Config::save_runtime_settings(&path, &home, &disk_enabled).unwrap();
        let mut form_enabled = baseline.runtime_settings();
        form_enabled.skip_auto_verify = true;
        let converged = baseline
            .merge_all_settings(
                &path,
                SettingsMerge {
                    settings: form_enabled,
                    engines: baseline.engines.clone(),
                    workspaces: None,
                    profiles: None,
                    profile_descriptions: None,
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(converged.skip_auto_verify);
        assert!(Config::load(&path, &home).unwrap().skip_auto_verify);
    }

    #[test]
    fn is_file_missing_distinguishes_absent_from_every_existing_form() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(!Config::is_file_missing(Path::new("")));
        assert!(Config::is_file_missing(&root.join("missing.toml")));

        let empty = root.join("empty.toml");
        fs::write(&empty, b"").unwrap();
        assert!(!Config::is_file_missing(&empty));

        let corrupt = root.join("corrupt.toml");
        fs::write(&corrupt, b"[level1\nbroken").unwrap();
        assert!(!Config::is_file_missing(&corrupt));

        let unreadable = root.join("unreadable.toml");
        fs::write(&unreadable, b"x = 1").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(!Config::is_file_missing(&unreadable));
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o644)).unwrap();

        let directory = root.join("directory.toml");
        fs::create_dir(&directory).unwrap();
        assert!(!Config::is_file_missing(&directory));

        let target = root.join("target.toml");
        fs::write(&target, b"x = 1").unwrap();
        let link = root.join("link.toml");
        symlink(&target, &link).unwrap();
        assert!(!Config::is_file_missing(&link));

        let dangling = root.join("dangling.toml");
        symlink(root.join("absent.toml"), &dangling).unwrap();
        assert!(!Config::is_file_missing(&dangling));

        let parent_file = root.join("parent-file");
        fs::write(&parent_file, b"x = 1").unwrap();
        assert!(!Config::is_file_missing(&parent_file.join("config.toml")));
    }

    #[test]
    fn initialize_minimal_creates_native_config_and_workspace_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();

        let path = root.join("nested/config/config.toml");
        let saved =
            Config::initialize_minimal(&path, &home, "  root  ", "  ~/my \"quoted\" workspace  ")
                .unwrap();
        assert_eq!(saved.home_mode, HomeMode::Native);
        assert_eq!(saved.level1.id, "root");
        assert_eq!(
            saved.level1.path,
            home.canonicalize().unwrap().join("my \"quoted\" workspace")
        );
        assert!(saved.level1.path.is_dir());
        assert!(path.is_file());
        let reloaded = Config::load(&path, &home).unwrap();
        assert_eq!(reloaded.home_mode, HomeMode::Native);
        assert_eq!(
            reloaded.configured_workspaces().level1.path,
            "~/my \"quoted\" workspace"
        );
        assert!(
            Config::initialize_minimal(&path, &home, "root", "other")
                .unwrap_err()
                .to_string()
                .contains("already exists")
        );

        let absolute_path = root.join("second/config.toml");
        let absolute_ws = root.join("absolute \"ws\" dir");
        let raw_absolute = format!("  {}  ", absolute_ws.display());
        let saved =
            Config::initialize_minimal(&absolute_path, &home, "area", &raw_absolute).unwrap();
        assert_eq!(saved.level1.id, "area");
        assert_eq!(saved.level1.path, absolute_ws);
        assert!(absolute_ws.is_dir());
        assert!(absolute_path.is_file());
    }

    #[test]
    fn initialize_minimal_reuses_existing_non_empty_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let workspace = root.join("existing-workspace");
        fs::create_dir_all(&workspace).unwrap();
        fs::write(workspace.join("keep.txt"), b"keep").unwrap();
        let config_dir = root.join("existing-config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("other.txt"), b"other").unwrap();
        let path = config_dir.join("config.toml");

        Config::initialize_minimal(&path, &home, "root", &workspace.to_string_lossy()).unwrap();
        assert_eq!(fs::read(workspace.join("keep.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(config_dir.join("other.txt")).unwrap(), b"other");
        assert!(path.is_file());
    }

    #[test]
    fn initialize_minimal_refuses_to_overwrite_existing_config_entities() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let workspace = root.join("ws");
        let workspace_arg = workspace.to_string_lossy().into_owned();

        let corrupt = root.join("corrupt.toml");
        let corrupt_bytes = b"[level1\nbroken".to_vec();
        fs::write(&corrupt, &corrupt_bytes).unwrap();
        let error =
            Config::initialize_minimal(&corrupt, &home, "root", &workspace_arg).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Path { source, .. } if source.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&corrupt).unwrap(), corrupt_bytes);

        let valid = root.join("valid.toml");
        let valid_source = "home_mode = \"native\"\n[level1]\nid = \"old\"\npath = \"old-ws\"\n";
        fs::write(&valid, valid_source).unwrap();
        let error = Config::initialize_minimal(&valid, &home, "root", &workspace_arg).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Path { source, .. } if source.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read_to_string(&valid).unwrap(), valid_source);

        let directory = root.join("config-dir.toml");
        fs::create_dir(&directory).unwrap();
        let error =
            Config::initialize_minimal(&directory, &home, "root", &workspace_arg).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Path { source, .. } if source.kind() == io::ErrorKind::AlreadyExists)
        );
        assert!(directory.is_dir());
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);

        let target = root.join("link-target.toml");
        let dangling = root.join("dangling.toml");
        symlink(&target, &dangling).unwrap();
        let error =
            Config::initialize_minimal(&dangling, &home, "root", &workspace_arg).unwrap_err();
        assert!(
            matches!(&error, ConfigError::Path { source, .. } if source.kind() == io::ErrorKind::AlreadyExists)
        );
        assert!(
            fs::symlink_metadata(&dangling)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!target.exists());
        assert!(!workspace.exists());
    }

    #[test]
    fn initialize_minimal_rejects_invalid_inputs_before_creating_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let config_dir = root.join("absent-config");
        let path = config_dir.join("config.toml");

        for id in ["", "   ", "bad id", "bad\0id", "..", "."] {
            let error = Config::initialize_minimal(&path, &home, id, "ws").unwrap_err();
            assert!(matches!(error, ConfigError::Workspace(_)), "{id:?}");
            assert!(!config_dir.exists());
        }
        for level1_path in ["", "   ", "bad\0path"] {
            let error = Config::initialize_minimal(&path, &home, "root", level1_path).unwrap_err();
            assert!(
                matches!(error, ConfigError::Workspace(_)),
                "{level1_path:?}"
            );
            assert!(!config_dir.exists());
        }

        let existing_file = root.join("plain-file");
        fs::write(&existing_file, b"not a directory").unwrap();
        let error =
            Config::initialize_minimal(&path, &home, "root", &existing_file.to_string_lossy())
                .unwrap_err();
        assert!(matches!(error, ConfigError::Workspace(_)));
        assert!(!config_dir.exists());
        assert_eq!(fs::read(&existing_file).unwrap(), b"not a directory");

        let error = Config::initialize_minimal(Path::new(""), &home, "root", "ws").unwrap_err();
        assert!(matches!(error, ConfigError::Invalid(_)));
    }

    #[test]
    fn save_runtime_settings_preserves_original_file_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, sample_config_toml()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let loaded = Config::load(&path, &home).unwrap();
        let mut settings = loaded.runtime_settings();
        settings.confirm_before_dispatch = false;
        Config::save_runtime_settings(&path, &home, &settings).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }

    #[test]
    fn save_tui_host_and_routing_preserve_comments_and_untouched_sections() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let path = dir.path().join("config.toml");
        let original = r#"# Header configuration comment
confirm_before_dispatch = true # keep dispatch policy

[level1]
id = "root"
path = "root"

[engines.alpha]
program = "true"
protocol = "acp"

[engines.beta]
program = "true"
protocol = "acp"

# Routing comment
[profiles]
general = [{ engine = "alpha" }, { engine = "beta" }] # primary route
verify = [{ engine = "beta" }]

# Host sync comment
[host]
shared_daemon = true # keep shared comment
idle_timeout_sec = 30
on_ui_close = "detach"

# TUI preferences comment
[tui]
language = "en" # keep lang comment
theme = "catppuccin_mocha"
keymap = "default"
graphics_protocol = "auto"
"#;
        fs::write(&path, original).unwrap();
        let loaded = Config::load(&path, &home).unwrap();

        let next_tui = TuiConfig {
            language: TuiLanguage::Zh,
            theme: "tokyonight_night".into(),
            keymap: TuiKeymapMode::Vim,
            graphics_protocol: TuiGraphicsProtocol::KittyUnicode,
            mouse: true,
            editor: None,
        };
        let after_tui = loaded.save_tui_settings(next_tui.clone(), &path).unwrap();

        let next_host = HostDaemonConfig {
            shared_daemon: false,
            idle_timeout_sec: 120,
            on_ui_close: HostUiClosePolicy::AutoStop,
        };
        let after_host = after_tui
            .save_host_daemon_settings(next_host.clone(), &path)
            .unwrap();

        let mut next_profiles = after_host.profiles.clone();
        let chain = next_profiles.get_mut("general").unwrap();
        chain.swap(0, 1);
        let after_profiles = after_host
            .save_routing_profiles(&next_profiles, &path)
            .unwrap();

        let updated_raw = fs::read_to_string(&path).unwrap();
        for comment in [
            "# Header configuration comment",
            "# keep dispatch policy",
            "# Routing comment",
            "# primary route",
            "# Host sync comment",
            "# keep shared comment",
            "# TUI preferences comment",
            "# keep lang comment",
        ] {
            assert!(
                updated_raw.contains(comment),
                "missing comment {comment:?} in:\n{updated_raw}"
            );
        }
        assert_eq!(after_profiles.tui, next_tui);
        assert_eq!(after_profiles.host, next_host);
        assert_eq!(after_profiles.profiles["general"][0].engine, "beta");
        assert_eq!(after_profiles.profiles["general"][1].engine, "alpha");
        assert!(after_profiles.confirm_before_dispatch);

        let reparsed = Config::load(&path, &home).unwrap();
        assert_eq!(reparsed.tui, next_tui);
        assert_eq!(reparsed.host, next_host);
        assert_eq!(reparsed.profiles["general"][0].engine, "beta");
    }
}
