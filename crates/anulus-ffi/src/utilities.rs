use crate::AnulusFfiError;
use anulus_core::{build_agent_search_paths, discover_protocol_agents};
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn find_executable_in_path(program: &OsStr, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let program_path = Path::new(program);
    if program_path.is_absolute() {
        let meta = fs::metadata(program_path).ok()?;
        return (meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .then(|| program_path.to_path_buf());
    }
    let path = path_env?;
    std::env::split_paths(path).find_map(|dir| {
        let candidate = dir.join(program_path);
        let meta = fs::metadata(&candidate).ok()?;
        (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then_some(candidate)
    })
}

fn run_hostname_command(program: &OsStr, path_env: Option<&OsStr>) -> Option<String> {
    let resolved = find_executable_in_path(program, path_env)?;
    Command::new(resolved)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|raw| raw.trim().to_owned())
        .filter(|trimmed| !trimmed.is_empty())
}

fn resolve_default_host_id(
    path_env: Option<&OsStr>,
    fallback_bin: &Path,
    env_hostname: Option<&str>,
    proc_hostname: Option<&str>,
) -> String {
    let hostname = run_hostname_command(OsStr::new("hostname"), path_env)
        .or_else(|| run_hostname_command(fallback_bin.as_os_str(), path_env))
        .or_else(|| {
            env_hostname
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            proc_hostname
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    anulus_core::ledger::sanitize_host(&hostname)
}

#[uniffi::export]
pub fn default_host_id() -> String {
    let path_env = std::env::var_os("PATH");
    let env_hostname = std::env::var("HOSTNAME").ok();
    let proc_hostname = fs::read_to_string("/proc/sys/kernel/hostname").ok();
    resolve_default_host_id(
        path_env.as_deref(),
        Path::new("/bin/hostname"),
        env_hostname.as_deref(),
        proc_hostname.as_deref(),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_host_id_resolves_hostname_via_path_without_bin_hostname() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_bin = tmp.path().join("bin");
        fs::create_dir_all(&fake_bin).unwrap();
        let fake_hostname = fake_bin.join("hostname");
        fs::write(&fake_hostname, "#!/bin/sh\necho nixos-workstation\n").unwrap();
        fs::set_permissions(&fake_hostname, fs::Permissions::from_mode(0o755)).unwrap();

        let missing_bin_hostname = tmp.path().join("nonexistent-bin-hostname");
        let resolved = resolve_default_host_id(
            Some(fake_bin.as_os_str()),
            &missing_bin_hostname,
            Some("env-fallback"),
            Some("proc-fallback"),
        );
        assert_eq!(resolved, "nixos-workstation");

        // When neither PATH hostname nor /bin/hostname exists, falls back to HOSTNAME then proc.
        let empty_dir = tmp.path().join("empty");
        fs::create_dir_all(&empty_dir).unwrap();
        let env_resolved = resolve_default_host_id(
            Some(empty_dir.as_os_str()),
            &missing_bin_hostname,
            Some("env-host.local"),
            Some("proc-host"),
        );
        assert_eq!(env_resolved, "env-host.local");

        let proc_resolved = resolve_default_host_id(
            Some(empty_dir.as_os_str()),
            &missing_bin_hostname,
            None,
            Some("kernel-host"),
        );
        assert_eq!(proc_resolved, "kernel-host");

        let default_fallback = resolve_default_host_id(
            Some(empty_dir.as_os_str()),
            &missing_bin_hostname,
            None,
            None,
        );
        assert_eq!(default_fallback, "localhost");
    }
}
