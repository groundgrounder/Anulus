use super::ProtocolKind;
use crate::EngineAdapter;
use std::{collections::BTreeSet, ffi::OsStr, fs, os::unix::fs::PermissionsExt, path::PathBuf};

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
    let presets: [(_, _, _, _, &[_]); 3] = [
        (
            "agy",
            "Antigravity",
            ProtocolKind::Acp,
            EngineAdapter::Agy,
            &["acp"],
        ),
        (
            "omp",
            "Oh My Pi",
            ProtocolKind::Acp,
            EngineAdapter::Omp,
            &["--mode=acp"],
        ),
        (
            "codex",
            "Codex",
            ProtocolKind::Codex,
            EngineAdapter::Codex,
            &["app-server", "--stdio"],
        ),
    ];
    let mut seen = BTreeSet::new();
    presets
        .into_iter()
        .filter_map(|(id, display, protocol, adapter, args)| {
            let resolved_path = directories.iter().find_map(|directory| {
                let path = directory.join(id);
                let meta = fs::metadata(&path).ok()?;
                (meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                    .then(|| path.canonicalize().ok())
                    .flatten()
            })?;
            seen.insert(resolved_path.clone())
                .then(|| DiscoveredProtocolAgent {
                    id: id.to_owned(),
                    display_name: display.to_owned(),
                    command: id.to_owned(),
                    resolved_path,
                    protocol,
                    adapter,
                    default_args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                })
        })
        .collect()
}
