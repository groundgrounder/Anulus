use super::ProtocolKind;
use crate::EngineAdapter;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtocolAgentPreset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub command: &'static str,
    pub protocol: ProtocolKind,
    pub adapter: EngineAdapter,
    pub default_args: &'static [&'static str],
}

impl ProtocolAgentPreset {
    const fn acp(
        id: &'static str,
        display_name: &'static str,
        command: &'static str,
        default_args: &'static [&'static str],
    ) -> Self {
        Self {
            id,
            display_name,
            command,
            protocol: ProtocolKind::Acp,
            adapter: EngineAdapter::Configured,
            default_args,
        }
    }
}

const PROTOCOL_AGENT_PRESETS: [ProtocolAgentPreset; 13] = [
    ProtocolAgentPreset {
        adapter: EngineAdapter::Agy,
        ..ProtocolAgentPreset::acp("agy", "Antigravity", "agy", &["acp"])
    },
    ProtocolAgentPreset {
        adapter: EngineAdapter::Omp,
        ..ProtocolAgentPreset::acp("omp", "Oh My Pi", "omp", &["--mode=acp"])
    },
    ProtocolAgentPreset {
        id: "codex",
        display_name: "Codex",
        command: "codex",
        protocol: ProtocolKind::Codex,
        adapter: EngineAdapter::Codex,
        default_args: &["app-server", "--stdio"],
    },
    ProtocolAgentPreset::acp("claude-code", "Claude Code", "claude-agent-acp", &[]),
    ProtocolAgentPreset::acp("opencode", "OpenCode", "opencode", &["acp"]),
    ProtocolAgentPreset::acp("hermes", "Hermes", "hermes", &["acp"]),
    ProtocolAgentPreset::acp("pi", "Pi", "pi-acp", &[]),
    ProtocolAgentPreset::acp("gemini", "Gemini CLI", "gemini", &["--acp"]),
    ProtocolAgentPreset::acp("copilot", "GitHub Copilot", "copilot", &["--acp"]),
    ProtocolAgentPreset::acp("kimi", "Kimi CLI", "kimi", &["acp"]),
    ProtocolAgentPreset::acp("qwen", "Qwen Code", "qwen", &["--acp"]),
    ProtocolAgentPreset::acp("goose", "Goose", "goose", &["acp"]),
    ProtocolAgentPreset::acp("kiro", "Kiro CLI", "kiro-cli", &["acp"]),
];

pub fn protocol_agent_presets() -> &'static [ProtocolAgentPreset] {
    &PROTOCOL_AGENT_PRESETS
}

/// Merge search directories in precedence order without inspecting the filesystem.
pub fn build_agent_search_paths(
    login_path: Option<&OsStr>,
    current_path: Option<&OsStr>,
    home_dir: Option<&Path>,
) -> OsString {
    const USER_DIRS: &[&str] = &[
        ".local/bin",
        ".cargo/bin",
        ".npm-global/bin",
        ".bun/bin",
        ".opencode/bin",
        ".volta/bin",
        ".claude/local",
        ".hermes/bin",
        ".mise/shims",
        ".asdf/shims",
        ".fnm/aliases/default/bin",
        ".pnpm",
        #[cfg(target_os = "macos")]
        "Library/pnpm",
    ];
    const SYSTEM_DIRS: &[&str] = &[
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ];

    let mut seen = BTreeSet::new();
    let paths = login_path
        .into_iter()
        .chain(current_path)
        .flat_map(std::env::split_paths)
        .chain(
            home_dir
                .into_iter()
                .flat_map(|home| USER_DIRS.iter().map(move |dir| home.join(dir))),
        )
        .chain(SYSTEM_DIRS.iter().map(PathBuf::from))
        .filter(|path| {
            !path.as_os_str().is_empty()
                && !path.as_os_str().as_encoded_bytes().contains(&b':')
                && seen.insert(path.clone().into_os_string())
        });
    std::env::join_paths(paths).expect("search directories do not contain the path separator")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredProtocolAgent {
    pub id: String,
    pub display_name: String,
    pub command: String,
    pub resolved_path: PathBuf,
    pub protocol: ProtocolKind,
    pub adapter: EngineAdapter,
    pub default_args: Vec<String>,
}

pub fn discover_protocol_agents(path_env: Option<&OsStr>) -> Vec<DiscoveredProtocolAgent> {
    let inherited;
    let path = match path_env {
        Some(path) => path,
        None => {
            inherited = std::env::var_os("PATH");
            let Some(path) = inherited.as_deref() else {
                return Vec::new();
            };
            path
        }
    };
    let directories: Vec<_> = std::env::split_paths(path).collect();
    let mut seen = BTreeSet::new();
    protocol_agent_presets()
        .iter()
        .filter_map(|preset| {
            let resolved_path = directories.iter().find_map(|directory| {
                let path = directory.join(preset.command);
                let meta = fs::metadata(&path).ok()?;
                (meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                    .then(|| path.canonicalize().ok())
                    .flatten()
            })?;
            seen.insert(resolved_path.clone())
                .then(|| DiscoveredProtocolAgent {
                    id: preset.id.to_owned(),
                    display_name: preset.display_name.to_owned(),
                    command: preset.command.to_owned(),
                    resolved_path,
                    protocol: preset.protocol,
                    adapter: preset.adapter,
                    default_args: preset
                        .default_args
                        .iter()
                        .map(|arg| (*arg).to_owned())
                        .collect(),
                })
        })
        .collect()
}
