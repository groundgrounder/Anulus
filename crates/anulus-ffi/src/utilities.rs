use crate::AnulusFfiError;
use anulus_core::{build_agent_search_paths, discover_protocol_agents};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

#[uniffi::export]
pub fn default_host_id() -> String {
    let hostname = Command::new("/bin/hostname")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_default();
    let identifier: String = hostname
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || "._-".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if matches!(identifier.as_str(), "" | "." | "..") {
        "localhost".into()
    } else {
        identifier
    }
}

#[uniffi::export]
pub fn effective_agent_path(
    login_path: Option<String>,
    current_path: Option<String>,
    home_dir: String,
) -> String {
    build_agent_search_paths(
        login_path.as_deref().map(OsStr::new),
        current_path.as_deref().map(OsStr::new),
        Some(Path::new(&home_dir)),
    )
    .to_string_lossy()
    .into_owned()
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ProtocolAgentPresetInfo {
    pub id: String,
    pub display_name: String,
    pub command: String,
    pub protocol: crate::ProtocolKindInfo,
    pub adapter: crate::EngineAdapterInfo,
    pub default_args: Vec<String>,
}

#[uniffi::export]
pub fn protocol_agent_presets() -> Vec<ProtocolAgentPresetInfo> {
    anulus_core::protocol_agent_presets()
        .iter()
        .map(|preset| ProtocolAgentPresetInfo {
            id: preset.id.into(),
            display_name: preset.display_name.into(),
            command: preset.command.into(),
            protocol: preset.protocol.into(),
            adapter: preset.adapter.into(),
            default_args: preset
                .default_args
                .iter()
                .map(|arg| (*arg).into())
                .collect(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DiscoveredAgentInfo {
    pub id: String,
    pub display_name: String,
    pub command: String,
    pub resolved_path: String,
    pub protocol: crate::ProtocolKindInfo,
    pub adapter: crate::EngineAdapterInfo,
    pub default_args: Vec<String>,
}

#[uniffi::export]
pub fn discover_protocol_agents_ffi(path_env: Option<String>) -> Vec<DiscoveredAgentInfo> {
    discover_protocol_agents(path_env.as_deref().map(OsStr::new))
        .into_iter()
        .map(|agent| DiscoveredAgentInfo {
            id: agent.id,
            display_name: agent.display_name,
            command: agent.command,
            resolved_path: agent.resolved_path.to_string_lossy().into_owned(),
            protocol: agent.protocol.into(),
            adapter: agent.adapter.into(),
            default_args: agent.default_args,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct CommandProbeInfo {
    pub executable: bool,
    pub resolved_path: Option<String>,
}

#[uniffi::export]
pub fn probe_command_executable(command: String, path_env: Option<String>) -> CommandProbeInfo {
    fn executable(path: PathBuf) -> Option<String> {
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
            return None;
        }
        path.canonicalize()
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }

    let command = Path::new(&command);
    let resolved_path = if command.is_absolute() {
        executable(command.into())
    } else if command.as_os_str().as_encoded_bytes().contains(&b'/')
        || command.as_os_str().is_empty()
    {
        None
    } else {
        path_env
            .map(Into::into)
            .or_else(|| std::env::var_os("PATH"))
            .and_then(|path| {
                std::env::split_paths(&path).find_map(|dir| executable(dir.join(command)))
            })
    };
    CommandProbeInfo {
        executable: resolved_path.is_some(),
        resolved_path,
    }
}

#[uniffi::export]
pub fn parse_shell_arguments(raw: String) -> Result<Vec<String>, AnulusFfiError> {
    shell_words::split(&raw)
        .map_err(|_| AnulusFfiError::invalid("unbalanced shell argument quoting"))
}

#[uniffi::export]
pub fn format_shell_arguments(args: Vec<String>) -> String {
    shell_words::join(args)
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ConfigSummaryInfo {
    pub level1: String,
    pub level2_count: u64,
    pub level3_count: u64,
    pub engine_count: u64,
    pub profile_count: u64,
}

#[uniffi::export]
pub fn validate_config_file(
    config_path: String,
    home_dir: String,
) -> Result<ConfigSummaryInfo, AnulusFfiError> {
    let config = crate::settings::load_config(Path::new(&config_path), Path::new(&home_dir))?;
    Ok(ConfigSummaryInfo {
        level1: config.level1.id,
        level2_count: config.level2.len() as u64,
        level3_count: config.level3.len() as u64,
        engine_count: config.engines.len() as u64,
        profile_count: config.profiles.len() as u64,
    })
}
