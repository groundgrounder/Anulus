use crate::AnulusFfiError;
use anulus_core::{
    Config, EngineAdapter, ExecutionWorkspaceConfigEntry, HomeMode, ProtocolKind,
    ProtocolPermissionMode, RuntimeSettings, WorkspaceConfigEntry, WorkspacesConfig,
    config::{ConfigError, EngineConfig, proxy::ProxyConfig},
};
use std::{collections::HashMap, fmt, io, path::Path};

macro_rules! mapped_enum {
    ($name:ident, $source:ident, $($variant:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
        pub enum $name { $($variant),+ }
        impl From<$source> for $name {
            fn from(value: $source) -> Self {
                match value { $($source::$variant => Self::$variant),+ }
            }
        }
        impl From<$name> for $source {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => Self::$variant),+ }
            }
        }
    };
}
pub(crate) use mapped_enum;

mapped_enum!(ProtocolKindInfo, ProtocolKind, Acp, Codex);
mapped_enum!(
    EngineAdapterInfo,
    EngineAdapter,
    Agy,
    Codex,
    Omp,
    Configured
);
mapped_enum!(HomeModeInfo, HomeMode, Native, Isolated);
mapped_enum!(
    PermissionModeInfo,
    ProtocolPermissionMode,
    Interactive,
    AutoApprove
);

#[derive(Clone, Eq, PartialEq, uniffi::Record)]
pub struct RuntimeSettingsInfo {
    pub confirm_before_dispatch: bool,
    pub skip_auto_verify: bool,
    pub strict_direct: bool,
    pub proxy_toml: String,
    pub external_editor: Option<Vec<String>>,
}

impl fmt::Debug for RuntimeSettingsInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeSettingsInfo")
            .field("confirm_before_dispatch", &self.confirm_before_dispatch)
            .field("skip_auto_verify", &self.skip_auto_verify)
            .field("strict_direct", &self.strict_direct)
            .field("proxy_toml", &"[redacted]")
            .field("external_editor", &self.external_editor)
            .finish()
    }
}

#[derive(Clone, Eq, PartialEq, uniffi::Record)]
pub struct RuntimeSettingsUpdateInput {
    pub confirm_before_dispatch: bool,
    pub skip_auto_verify: bool,
    pub strict_direct: bool,
    pub proxy_toml: String,
    pub external_editor: Option<Vec<String>>,
}

impl fmt::Debug for RuntimeSettingsUpdateInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeSettingsUpdateInput")
            .field("confirm_before_dispatch", &self.confirm_before_dispatch)
            .field("skip_auto_verify", &self.skip_auto_verify)
            .field("strict_direct", &self.strict_direct)
            .field("proxy_toml", &"[redacted]")
            .field("external_editor", &self.external_editor)
            .finish()
    }
}

impl TryFrom<RuntimeSettings> for RuntimeSettingsInfo {
    type Error = AnulusFfiError;

    fn try_from(value: RuntimeSettings) -> Result<Self, Self::Error> {
        Ok(Self {
            confirm_before_dispatch: value.confirm_before_dispatch,
            skip_auto_verify: value.skip_auto_verify,
            strict_direct: value.proxy.strict_direct,
            proxy_toml: value
                .proxy_toml()
                .map_err(|_| AnulusFfiError::operation("could not serialize proxy settings"))?,
            external_editor: value.external_editor,
        })
    }
}

impl TryFrom<RuntimeSettingsUpdateInput> for RuntimeSettings {
    type Error = AnulusFfiError;

    fn try_from(value: RuntimeSettingsUpdateInput) -> Result<Self, Self::Error> {
        let mut proxy: ProxyConfig = toml::from_str(&value.proxy_toml)
            .map_err(|_| AnulusFfiError::invalid("invalid proxy_toml"))?;
        proxy.strict_direct = value.strict_direct;
        Ok(Self {
            confirm_before_dispatch: value.confirm_before_dispatch,
            skip_auto_verify: value.skip_auto_verify,
            proxy,
            external_editor: value.external_editor,
        })
    }
}

#[derive(Clone, Eq, PartialEq, uniffi::Record)]
pub struct EngineConfigEntryInfo {
    pub id: String,
    pub program: String,
    pub adapter: Option<EngineAdapterInfo>,
    pub home_mode: Option<HomeModeInfo>,
    pub read_only_args: Vec<String>,
    pub enforce_landlock: Option<bool>,
    pub model_arg: Option<String>,
    pub default_family: Option<String>,
    pub protocol: Option<ProtocolKindInfo>,
    pub protocol_args: Vec<String>,
    pub protocol_read_only_args: Vec<String>,
    pub protocol_model_arg: Option<String>,
    pub protocol_env: HashMap<String, String>,
    pub protocol_env_unset: Vec<String>,
    pub protocol_permission_mode: Option<PermissionModeInfo>,
    pub codex_sandbox: Option<String>,
    pub codex_approval_policy: Option<String>,
}

impl From<(String, EngineConfig)> for EngineConfigEntryInfo {
    fn from((id, value): (String, EngineConfig)) -> Self {
        Self {
            id,
            program: value.program,
            adapter: value.adapter.map(Into::into),
            home_mode: value.home_mode.map(Into::into),
            read_only_args: value.read_only_args,
            enforce_landlock: value.enforce_landlock,
            model_arg: value.model_arg,
            default_family: value.default_family,
            protocol: value.protocol.map(Into::into),
            protocol_args: value.protocol_args,
            protocol_read_only_args: value.protocol_read_only_args,
            protocol_model_arg: value.protocol_model_arg,
            protocol_env: value.protocol_env.into_iter().collect(),
            protocol_env_unset: value.protocol_env_unset,
            protocol_permission_mode: value.protocol_permission_mode.map(Into::into),
            codex_sandbox: value.codex_sandbox,
            codex_approval_policy: value.codex_approval_policy,
        }
    }
}

impl From<EngineConfigEntryInfo> for (String, EngineConfig) {
    fn from(value: EngineConfigEntryInfo) -> Self {
        (
            value.id,
            EngineConfig {
                program: value.program,
                adapter: value.adapter.map(Into::into),
                home_mode: value.home_mode.map(Into::into),
                read_only_args: value.read_only_args,
                enforce_landlock: value.enforce_landlock,
                model_arg: value.model_arg,
                default_family: value.default_family,
                protocol: value.protocol.map(Into::into),
                protocol_args: value.protocol_args,
                protocol_read_only_args: value.protocol_read_only_args,
                protocol_model_arg: value.protocol_model_arg,
                protocol_env: value.protocol_env.into_iter().collect(),
                protocol_env_unset: value.protocol_env_unset,
                protocol_permission_mode: value.protocol_permission_mode.map(Into::into),
                codex_sandbox: value.codex_sandbox,
                codex_approval_policy: value.codex_approval_policy,
            },
        )
    }
}

#[uniffi::export]
pub fn is_config_file_missing(config_path: String) -> bool {
    Config::is_file_missing(Path::new(&config_path))
}

#[uniffi::export]
pub fn initialize_minimal_config(
    config_path: String,
    home_dir: String,
    level1_id: String,
    level1_path: String,
) -> Result<(), AnulusFfiError> {
    Config::initialize_minimal(
        Path::new(&config_path),
        Path::new(&home_dir),
        &level1_id,
        &level1_path,
    )
    .map(|_| ())
    .map_err(|error| match error {
        ConfigError::Path { source, .. } => match source.kind() {
            io::ErrorKind::AlreadyExists => AnulusFfiError::invalid("config_path already exists"),
            io::ErrorKind::InvalidInput => AnulusFfiError::invalid("invalid config_path settings"),
            _ => AnulusFfiError::operation("could not initialize config_path"),
        },
        ConfigError::Invalid(_) | ConfigError::Workspace(_) => {
            AnulusFfiError::invalid("invalid config_path settings")
        }
        ConfigError::Toml(_) | ConfigError::Serialize(_) => {
            AnulusFfiError::operation("could not initialize config_path")
        }
    })
}

pub(crate) fn load_config(path: &Path, home: &Path) -> Result<Config, AnulusFfiError> {
    Config::load(path, home).map_err(|error| match error {
        ConfigError::Path { .. } => {
            AnulusFfiError::operation("could not read config_path or resolve its configured paths")
        }
        ConfigError::Toml(_) => AnulusFfiError::invalid("invalid config_path TOML"),
        _ => AnulusFfiError::invalid("invalid config_path settings"),
    })
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WorkspaceConfigEntryInfo {
    pub id: String,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ExecutionWorkspaceConfigEntryInfo {
    pub id: String,
    pub path: String,
    pub level2: String,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WorkspacesConfigInfo {
    pub level1: WorkspaceConfigEntryInfo,
    pub level2: Vec<WorkspaceConfigEntryInfo>,
    pub level3: Vec<ExecutionWorkspaceConfigEntryInfo>,
}

impl From<WorkspacesConfig> for WorkspacesConfigInfo {
    fn from(value: WorkspacesConfig) -> Self {
        let convert = |entry: WorkspaceConfigEntry| WorkspaceConfigEntryInfo {
            id: entry.id,
            path: entry.path,
        };
        Self {
            level1: convert(value.level1),
            level2: value.level2.into_iter().map(convert).collect(),
            level3: value
                .level3
                .into_iter()
                .map(|entry| ExecutionWorkspaceConfigEntryInfo {
                    id: entry.id,
                    path: entry.path,
                    level2: entry.level2,
                })
                .collect(),
        }
    }
}

impl From<WorkspacesConfigInfo> for WorkspacesConfig {
    fn from(value: WorkspacesConfigInfo) -> Self {
        let convert = |entry: WorkspaceConfigEntryInfo| WorkspaceConfigEntry {
            id: entry.id,
            path: entry.path,
        };
        Self {
            level1: convert(value.level1),
            level2: value.level2.into_iter().map(convert).collect(),
            level3: value
                .level3
                .into_iter()
                .map(|entry| ExecutionWorkspaceConfigEntry {
                    id: entry.id,
                    path: entry.path,
                    level2: entry.level2,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ProfileCandidateConfigInfo {
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub thought_level: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ProfileConfigEntryInfo {
    pub id: String,
    pub candidates: Vec<ProfileCandidateConfigInfo>,
    pub description: Option<String>,
}

impl From<anulus_core::StackCandidate> for ProfileCandidateConfigInfo {
    fn from(candidate: anulus_core::StackCandidate) -> Self {
        Self {
            engine: candidate.engine,
            model: candidate.model,
            model_family: candidate.model_family,
            thought_level: candidate.thought_level,
        }
    }
}

impl From<ProfileCandidateConfigInfo> for anulus_core::StackCandidate {
    fn from(candidate: ProfileCandidateConfigInfo) -> Self {
        Self {
            engine: candidate.engine,
            model: candidate.model,
            model_family: candidate.model_family,
            thought_level: candidate.thought_level,
        }
    }
}
