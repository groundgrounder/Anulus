use crate::i18n::{Key, text};
use anulus_core::{
    DiscoveredProtocolAgent, EngineCatalogEntry, ExecutionWorkspaceConfigEntry,
    ProtocolAgentPreset, ProtocolKind, ProtocolPermissionMode, RuntimeSettings, StackCandidate,
    WorkspaceConfigEntry, WorkspacesConfig,
    agent::{Adapter, ModelOption, ProbeOutcome, ThoughtLevelOption},
    config::{EngineConfig, ProxyConfig, is_valid_engine_id},
    routing::{
        MAX_PROFILE_DESCRIPTION_CHARS, ProfileDescriptions, Profiles, RECOMMENDED_PROFILES,
        REQUIRED_PROFILES, VERIFY_PROFILE,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const MAX_FINGERPRINT_BYTES: u64 = 2_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsTab {
    General,
    Workspaces,
    Tools,
    Routing,
}

impl SettingsTab {
    pub const ALL: [Self; 4] = [Self::General, Self::Workspaces, Self::Tools, Self::Routing];

    pub const fn as_name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Workspaces => "workspaces",
            Self::Tools => "tools",
            Self::Routing => "routing",
        }
    }

    #[cfg(test)]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "general" => Some(Self::General),
            "workspaces" => Some(Self::Workspaces),
            "tools" | "engines" => Some(Self::Tools),
            "routing" => Some(Self::Routing),
            _ => None,
        }
    }

    pub const fn title_key(self) -> Key {
        match self {
            Self::General => Key::SettingsGeneralTab,
            Self::Workspaces => Key::SettingsWorkspacesTab,
            Self::Tools => Key::SettingsToolsTab,
            Self::Routing => Key::SettingsRoutingTab,
        }
    }

    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::General => "preferences-system-symbolic",
            Self::Workspaces => "folder-symbolic",
            Self::Tools => "system-run-symbolic",
            Self::Routing => "media-playlist-shuffle-symbolic",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileMetaStamp {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

pub fn read_file_meta_stamp(path: &Path) -> Option<FileMetaStamp> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    Some(FileMetaStamp {
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigFingerprint {
    bytes: Option<Vec<u8>>,
}

pub fn read_config_fingerprint(path: &Path) -> ConfigFingerprint {
    if path.as_os_str().is_empty() {
        return ConfigFingerprint { bytes: None };
    }
    let bytes = fs::File::open(path).ok().and_then(|file| {
        let mut buf = Vec::new();
        file.take(MAX_FINGERPRINT_BYTES)
            .read_to_end(&mut buf)
            .ok()?;
        Some(buf)
    });
    ConfigFingerprint { bytes }
}

pub fn abbreviate_home_path(path: &Path, home: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut candidates = Vec::with_capacity(2);
    if !home.as_os_str().is_empty() {
        candidates.push(home.to_path_buf());
        if let Ok(canon) = home.canonicalize()
            && canon != home
        {
            candidates.push(canon);
        }
    }
    for candidate in candidates {
        let clean = candidate.to_string_lossy();
        let clean = clean.trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        if trimmed == clean {
            return "~".to_owned();
        }
        if let Some(rest) = trimmed
            .strip_prefix(clean)
            .and_then(|s| s.strip_prefix('/'))
        {
            return format!("~/{rest}");
        }
    }
    trimmed.to_owned()
}

pub fn is_valid_workspace_id(value: &str) -> bool {
    !value.is_empty() && value.split('/').all(is_valid_engine_id)
}

pub fn unique_workspace_id(base: &str, existing: &BTreeSet<String>) -> String {
    let sanitized = if is_valid_workspace_id(base) {
        base
    } else {
        "workspace"
    };
    if !existing.contains(sanitized) {
        return sanitized.to_owned();
    }
    for suffix in 2u32.. {
        let candidate = format!("{sanitized}-{suffix}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn sanitize_id_component(raw: &str) -> String {
    let parts: Vec<&str> = raw
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')))
        .filter(|part| !part.is_empty())
        .collect();
    let joined = parts.join("-");
    if is_valid_engine_id(&joined) {
        joined
    } else {
        "workspace".to_owned()
    }
}

pub fn suggested_workspace_id_for_dir(dir: &Path, existing: &BTreeSet<String>) -> String {
    let leaf = dir
        .file_name()
        .and_then(OsStr::to_str)
        .map(sanitize_id_component)
        .unwrap_or_else(|| "workspace".to_owned());
    if !existing.contains(&leaf) {
        return leaf;
    }
    if let Some(parent) = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
    {
        let parent_part = sanitize_id_component(parent);
        let compound = format!("{parent_part}/{leaf}");
        return unique_workspace_id(&compound, existing);
    }
    unique_workspace_id(&leaf, existing)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceDraft {
    pub key: u64,
    pub id: String,
    pub path: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExecutionWorkspaceDraft {
    pub key: u64,
    pub id: String,
    pub path: String,
    pub level2: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspacesDraft {
    pub level1: WorkspaceDraft,
    pub level2: Vec<WorkspaceDraft>,
    pub level3: Vec<ExecutionWorkspaceDraft>,
}

impl WorkspacesDraft {
    pub fn from_config(config: &WorkspacesConfig, seq: &mut u64) -> Self {
        let mut alloc = || {
            let key = *seq;
            *seq += 1;
            key
        };
        let level1 = WorkspaceDraft {
            key: alloc(),
            id: config.level1.id.clone(),
            path: config.level1.path.clone(),
        };
        let level2 = config
            .level2
            .iter()
            .map(|entry| WorkspaceDraft {
                key: alloc(),
                id: entry.id.clone(),
                path: entry.path.clone(),
            })
            .collect();
        let level3 = config
            .level3
            .iter()
            .map(|entry| ExecutionWorkspaceDraft {
                key: alloc(),
                id: entry.id.clone(),
                path: entry.path.clone(),
                level2: entry.level2.clone(),
            })
            .collect();
        Self {
            level1,
            level2,
            level3,
        }
    }

    pub fn existing_ids(&self, exclude_key: Option<u64>) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for entry in std::iter::once(&self.level1).chain(&self.level2) {
            if Some(entry.key) != exclude_key {
                let id = entry.id.trim();
                if !id.is_empty() {
                    ids.insert(id.to_owned());
                }
            }
        }
        for entry in &self.level3 {
            if Some(entry.key) != exclude_key {
                let id = entry.id.trim();
                if !id.is_empty() {
                    ids.insert(id.to_owned());
                }
            }
        }
        ids
    }

    pub fn available_level2_ids(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for entry in &self.level2 {
            let id = entry.id.trim();
            if !id.is_empty() && seen.insert(id.to_owned()) {
                out.push(id.to_owned());
            }
        }
        out
    }

    pub fn to_workspaces_config(&self) -> Result<WorkspacesConfig, (Key, String)> {
        let mut seen_ids = BTreeSet::new();
        let l1_id = self.level1.id.trim();
        let l1_path = self.level1.path.trim();
        if !is_valid_workspace_id(l1_id) {
            return Err((
                Key::SettingsWorkspaceIdError,
                format!("invalid level1 workspace ID: {l1_id:?}"),
            ));
        }
        if l1_path.is_empty() || l1_path.contains('\0') {
            return Err((
                Key::SettingsWorkspacePathError,
                format!("workspace {l1_id}: path must be nonempty"),
            ));
        }
        seen_ids.insert(l1_id.to_owned());

        let mut l2_entries = Vec::with_capacity(self.level2.len());
        let mut valid_l2 = BTreeSet::new();
        for item in &self.level2 {
            let id = item.id.trim();
            let path = item.path.trim();
            if !is_valid_workspace_id(id) {
                return Err((
                    Key::SettingsWorkspaceIdError,
                    format!("invalid level2 workspace ID: {id:?}"),
                ));
            }
            if !seen_ids.insert(id.to_owned()) {
                return Err((
                    Key::SettingsWorkspaceDuplicateError,
                    format!("duplicate workspace ID: {id}"),
                ));
            }
            if path.is_empty() || path.contains('\0') {
                return Err((
                    Key::SettingsWorkspacePathError,
                    format!("workspace {id}: path must be nonempty"),
                ));
            }
            valid_l2.insert(id.to_owned());
            l2_entries.push(WorkspaceConfigEntry {
                id: id.to_owned(),
                path: path.to_owned(),
            });
        }

        let mut l3_entries = Vec::with_capacity(self.level3.len());
        for item in &self.level3 {
            let id = item.id.trim();
            let path = item.path.trim();
            let level2 = item.level2.trim();
            if !is_valid_workspace_id(id) {
                return Err((
                    Key::SettingsWorkspaceIdError,
                    format!("invalid level3 workspace ID: {id:?}"),
                ));
            }
            if !seen_ids.insert(id.to_owned()) {
                return Err((
                    Key::SettingsWorkspaceDuplicateError,
                    format!("duplicate workspace ID: {id}"),
                ));
            }
            if path.is_empty() || path.contains('\0') {
                return Err((
                    Key::SettingsWorkspacePathError,
                    format!("workspace {id}: path must be nonempty"),
                ));
            }
            if level2.is_empty() || !valid_l2.contains(level2) {
                return Err((
                    Key::SettingsWorkspaceLevel2Error,
                    format!(
                        "execution workspace {id} references unknown level2 workspace {level2:?}"
                    ),
                ));
            }
            l3_entries.push(ExecutionWorkspaceConfigEntry {
                id: id.to_owned(),
                path: path.to_owned(),
                level2: level2.to_owned(),
            });
        }

        Ok(WorkspacesConfig {
            level1: WorkspaceConfigEntry {
                id: l1_id.to_owned(),
                path: l1_path.to_owned(),
            },
            level2: l2_entries,
            level3: l3_entries,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionProbeSuccess {
    pub server_label: String,
    pub capability_keys: Vec<Key>,
}

impl ConnectionProbeSuccess {
    pub fn from_outcome(outcome: &ProbeOutcome) -> Self {
        let fallback_name = match outcome.adapter {
            Adapter::Acp => text(Key::ProtocolAcpLabel),
            Adapter::Codex => text(Key::ProtocolCodexLabel),
        };
        let base_name = outcome
            .server
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                outcome
                    .server
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(fallback_name);
        let server_label = match outcome
            .server
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(version) => format!("{base_name} {version}"),
            None => base_name.to_owned(),
        };
        let caps = &outcome.capabilities;
        let mut capability_keys = Vec::new();
        if caps.load_session || caps.resume_session {
            capability_keys.push(Key::SettingsConnectionCapResume);
        }
        if caps.mcp_stdio {
            capability_keys.push(Key::SettingsConnectionCapMcp);
        }
        if caps.interactive_approval {
            capability_keys.push(Key::SettingsConnectionCapApproval);
        }
        if caps.read_only {
            capability_keys.push(Key::SettingsConnectionCapReadOnly);
        }
        Self {
            server_label,
            capability_keys,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConnectionProbeState {
    Idle,
    Probing,
    Succeeded(ConnectionProbeSuccess),
    Failed(Key, String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PersistedLaunchSnapshot {
    pub protocol: ProtocolKind,
    pub program: String,
    pub args_text: String,
    pub env_add_text: String,
    pub env_unset_text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineDraft {
    pub key: u64,
    pub persisted_id: Option<String>,
    pub initial_snapshot: Option<PersistedLaunchSnapshot>,
    pub id: String,
    pub protocol: ProtocolKind,
    pub program: String,
    pub args_text: String,
    pub permission_mode: ProtocolPermissionMode,
    pub permission_modified: bool,
    pub env_add_text: String,
    pub env_unset_text: String,
    pub base: EngineConfig,
}

impl EngineDraft {
    fn from_config(
        key: u64,
        id: String,
        config: EngineConfig,
        persisted_id: Option<String>,
    ) -> Self {
        let protocol = config.resolve_protocol(&id).unwrap_or(ProtocolKind::Acp);
        let program = config.program.clone();
        let args_text = shell_words::join(&config.protocol_args);
        let permission_mode = config
            .protocol_permission_mode
            .unwrap_or(ProtocolPermissionMode::Interactive);
        let env_add_text = config
            .protocol_env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let env_unset_text = config.protocol_env_unset.join("\n");
        let initial_snapshot = persisted_id.as_ref().map(|_| PersistedLaunchSnapshot {
            protocol,
            program: program.clone(),
            args_text: args_text.clone(),
            env_add_text: env_add_text.clone(),
            env_unset_text: env_unset_text.clone(),
        });
        Self {
            key,
            persisted_id,
            initial_snapshot,
            id,
            protocol,
            program,
            args_text,
            permission_mode,
            permission_modified: false,
            env_add_text,
            env_unset_text,
            base: config,
        }
    }

    pub fn launch_snapshot(&self) -> PersistedLaunchSnapshot {
        PersistedLaunchSnapshot {
            protocol: self.protocol,
            program: self.program.clone(),
            args_text: self.args_text.clone(),
            env_add_text: self.env_add_text.clone(),
            env_unset_text: self.env_unset_text.clone(),
        }
    }

    pub fn from_existing(key: u64, id: String, config: EngineConfig) -> Self {
        let persisted_id = Some(id.clone());
        Self::from_config(key, id, config, persisted_id)
    }

    pub fn from_protocol_preset(key: u64, id: String, preset: &ProtocolAgentPreset) -> Self {
        let config = EngineConfig {
            program: preset.command.to_owned(),
            adapter: Some(preset.adapter),
            home_mode: None,
            read_only_args: Vec::new(),
            enforce_landlock: None,
            model_arg: None,
            default_family: None,
            protocol: Some(preset.protocol),
            protocol_args: preset
                .default_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
            protocol_read_only_args: Vec::new(),
            protocol_model_arg: None,
            protocol_env: BTreeMap::new(),
            protocol_env_unset: Vec::new(),
            protocol_permission_mode: None,
            codex_sandbox: None,
            codex_approval_policy: None,
        };
        Self::from_config(key, id, config, None)
    }

    pub fn from_custom(key: u64, id: String) -> Self {
        let config = EngineConfig {
            program: String::new(),
            adapter: None,
            home_mode: None,
            read_only_args: Vec::new(),
            enforce_landlock: None,
            model_arg: None,
            default_family: None,
            protocol: Some(ProtocolKind::Acp),
            protocol_args: Vec::new(),
            protocol_read_only_args: Vec::new(),
            protocol_model_arg: None,
            protocol_env: BTreeMap::new(),
            protocol_env_unset: Vec::new(),
            protocol_permission_mode: None,
            codex_sandbox: None,
            codex_approval_policy: None,
        };
        Self::from_config(key, id, config, None)
    }

    pub fn from_discovered(key: u64, id: String, agent: &DiscoveredProtocolAgent) -> Self {
        let config = EngineConfig {
            program: agent.command.clone(),
            adapter: Some(agent.adapter),
            home_mode: None,
            read_only_args: Vec::new(),
            enforce_landlock: None,
            model_arg: None,
            default_family: None,
            protocol: Some(agent.protocol),
            protocol_args: agent.default_args.clone(),
            protocol_read_only_args: Vec::new(),
            protocol_model_arg: None,
            protocol_env: BTreeMap::new(),
            protocol_env_unset: Vec::new(),
            protocol_permission_mode: None,
            codex_sandbox: None,
            codex_approval_policy: None,
        };
        Self::from_config(key, id, config, None)
    }

    pub fn owned_persisted_id(&self) -> Option<&str> {
        let persisted = self.persisted_id.as_deref()?;
        let id = self.id.trim();
        (id == persisted).then_some(persisted)
    }

    pub fn launch_config_matches_persisted(&self) -> bool {
        let Some(persisted) = self.owned_persisted_id() else {
            return false;
        };
        if !is_valid_engine_id(persisted) {
            return false;
        }
        let snap = self.initial_snapshot.as_ref();

        let base_protocol = self
            .base
            .resolve_protocol(persisted)
            .unwrap_or(ProtocolKind::Acp);
        let protocol_matches =
            snap.is_some_and(|s| self.protocol == s.protocol) || self.protocol == base_protocol;
        if !protocol_matches {
            return false;
        }

        let program_matches = snap.is_some_and(|s| self.program == s.program) || {
            let trimmed = self.program.trim();
            !trimmed.is_empty() && !trimmed.contains('\0') && trimmed == self.base.program.trim()
        };
        if !program_matches {
            return false;
        }

        let args_matches = snap.is_some_and(|s| self.args_text == s.args_text) || {
            let parsed = if self.args_text.trim().is_empty() {
                Ok(Vec::new())
            } else {
                shell_words::split(&self.args_text)
            };
            parsed.is_ok_and(|args| {
                !args.iter().any(|arg| arg.contains('\0')) && args == self.base.protocol_args
            })
        };
        if !args_matches {
            return false;
        }

        let env_add_matches = snap.is_some_and(|s| self.env_add_text == s.env_add_text)
            || parse_env_add(&self.env_add_text).is_ok_and(|env| env == self.base.protocol_env);
        if !env_add_matches {
            return false;
        }

        let env_unset_matches = snap.is_some_and(|s| self.env_unset_text == s.env_unset_text)
            || parse_env_unset(&self.env_unset_text)
                .is_ok_and(|unset| unset == self.base.protocol_env_unset);
        if !env_unset_matches {
            return false;
        }

        true
    }

    pub fn probeable_persisted_id(&self, drafts: &[EngineDraft]) -> Option<String> {
        let persisted = self.owned_persisted_id()?;
        if has_id_conflict(self.key, drafts) || !self.launch_config_matches_persisted() {
            return None;
        }
        Some(persisted.to_owned())
    }

    pub fn display_id(&self) -> &str {
        let trimmed = self.id.trim();
        if trimmed.is_empty() {
            text(Key::SettingsUnnamedTool)
        } else {
            trimmed
        }
    }

    pub fn subtitle(&self) -> String {
        let cmd = self.program.trim();
        let command_part = if cmd.is_empty() {
            text(Key::SettingsCommandMissing)
        } else {
            cmd
        };
        format!("{} · {}", protocol_label(self.protocol), command_part)
    }

    pub fn has_codex_specific_options(&self) -> bool {
        self.base.codex_sandbox.is_some() || self.base.codex_approval_policy.is_some()
    }

    pub fn env_entry_count(&self) -> usize {
        let add = self
            .env_add_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        let unset = self
            .env_unset_text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        add + unset
    }

    pub fn to_engine_config(&self) -> Result<(String, EngineConfig), (Key, String)> {
        let id = self.id.trim();
        if !is_valid_engine_id(id) {
            return Err((
                Key::SettingsEngineIdError,
                format!("invalid engine id: {id:?}"),
            ));
        }
        let program = self.program.trim();
        if program.is_empty() || program.contains('\0') {
            return Err((
                Key::SettingsEngineCommandError,
                format!("engine {id}: command must be nonempty"),
            ));
        }
        let protocol_args = if self.args_text.trim().is_empty() {
            Vec::new()
        } else {
            shell_words::split(&self.args_text).map_err(|error| {
                (
                    Key::SettingsEngineArgsError,
                    format!("engine {id}: {error}"),
                )
            })?
        };
        if protocol_args.iter().any(|arg| arg.contains('\0')) {
            return Err((
                Key::SettingsEngineArgsError,
                format!("engine {id}: arguments contain NUL byte"),
            ));
        }
        let protocol_env = parse_env_add(&self.env_add_text)?;
        let protocol_env_unset = parse_env_unset(&self.env_unset_text)?;

        // Incrementally overlay form fields on a clone of the original EngineConfig
        // so unexposed advanced fields remain intact.
        let mut config = self.base.clone();
        config.program = program.to_owned();
        config.protocol = Some(self.protocol);
        config.protocol_args = protocol_args;
        config.protocol_env = protocol_env;
        config.protocol_env_unset = protocol_env_unset;
        config.protocol_permission_mode = if !self.permission_modified
            && self.base.protocol_permission_mode.is_none()
            && self.permission_mode == ProtocolPermissionMode::Interactive
        {
            None
        } else {
            Some(self.permission_mode)
        };
        if self.protocol == ProtocolKind::Acp {
            config.codex_sandbox = None;
            config.codex_approval_policy = None;
        }
        Ok((id.to_owned(), config))
    }
}

pub fn protocol_label(protocol: ProtocolKind) -> &'static str {
    match protocol {
        ProtocolKind::Acp => text(Key::ProtocolAcpLabel),
        ProtocolKind::Codex => text(Key::ProtocolCodexLabel),
    }
}

pub fn permission_options() -> &'static [ProtocolPermissionMode] {
    &[
        ProtocolPermissionMode::Interactive,
        ProtocolPermissionMode::AutoApprove,
    ]
}

pub fn permission_option_label(mode: ProtocolPermissionMode) -> &'static str {
    match mode {
        ProtocolPermissionMode::Interactive => text(Key::ChatPermissionAsk),
        ProtocolPermissionMode::AutoApprove => text(Key::ChatPermissionAuto),
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RoutingSection {
    Execution,
    Verification,
}

impl RoutingSection {
    pub const fn title_key(self) -> Key {
        match self {
            Self::Execution => Key::SettingsRouteExecutionSection,
            Self::Verification => Key::SettingsRouteVerifySection,
        }
    }

    pub const fn default_profile_id(self) -> &'static str {
        match self {
            Self::Execution => "custom",
            Self::Verification => "verify_custom",
        }
    }

    pub const fn selection_hint_key(self) -> Key {
        match self {
            Self::Execution => Key::SettingsRouteExecutionHint,
            Self::Verification => Key::SettingsRouteVerificationHint,
        }
    }

    pub fn for_profile_name(name: &str) -> Self {
        let trimmed = name.trim();
        if trimmed == VERIFY_PROFILE || trimmed.starts_with("verify_") {
            Self::Verification
        } else {
            Self::Execution
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteCandidateDraft {
    pub key: u64,
    pub engine_key: Option<u64>,
    pub dangling_engine: Option<String>,
    pub model: String,
    pub thought_level: String,
    pub model_family: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteProfileDraft {
    pub key: u64,
    pub name: String,
    pub is_required: bool,
    pub candidates: Vec<RouteCandidateDraft>,
    pub custom_description: String,
}

impl RouteProfileDraft {
    pub fn section(&self) -> RoutingSection {
        RoutingSection::for_profile_name(&self.name)
    }

    pub fn description_key(&self) -> Option<Key> {
        match self.name.as_str() {
            "fast" => Some(Key::SettingsRouteDescFast),
            "general" => Some(Key::SettingsRouteDescGeneral),
            "code" => Some(Key::SettingsRouteDescCode),
            "writing" => Some(Key::SettingsRouteDescWriting),
            "analysis" | "deep" => Some(Key::SettingsRouteDescAnalysis),
            VERIFY_PROFILE => Some(Key::SettingsRouteDescVerify),
            _ => None,
        }
    }

    pub fn default_description(&self) -> Option<&'static str> {
        self.description_key().map(text)
    }

    pub fn display_description(&self) -> Option<String> {
        let trimmed = self.custom_description.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_owned())
        } else {
            self.default_description().map(str::to_owned)
        }
    }

    pub fn normalize_single_line_description(raw: &str) -> String {
        raw.replace("\r\n", " ").replace(['\n', '\r'], " ")
    }

    pub fn validate_description(&self) -> Result<Option<String>, (Key, String)> {
        if self.custom_description.contains(['\n', '\r', '\0']) {
            return Err((
                Key::SettingsRouteDescriptionError,
                format!(
                    "profile {}: description must be a single line without NUL",
                    self.name
                ),
            ));
        }
        let trimmed = self.custom_description.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.chars().count() > MAX_PROFILE_DESCRIPTION_CHARS {
            return Err((
                Key::SettingsRouteDescriptionError,
                format!(
                    "profile {}: description exceeds {MAX_PROFILE_DESCRIPTION_CHARS} characters",
                    self.name
                ),
            ));
        }
        Ok(Some(trimmed.to_owned()))
    }

    pub fn from_profiles(
        profiles: &Profiles,
        descriptions: &ProfileDescriptions,
        engines: &[EngineDraft],
        seq: &mut u64,
    ) -> Vec<Self> {
        let mut alloc = || {
            let key = *seq;
            *seq += 1;
            key
        };
        let engine_key_by_id: BTreeMap<&str, u64> = engines
            .iter()
            .map(|draft| (draft.id.as_str(), draft.key))
            .collect();
        let mut make_profile = |name: String, candidates: &[StackCandidate], is_required: bool| {
            let mapped = candidates
                .iter()
                .map(|candidate| {
                    let engine_key = engine_key_by_id.get(candidate.engine.as_str()).copied();
                    RouteCandidateDraft {
                        key: alloc(),
                        engine_key,
                        dangling_engine: engine_key.is_none().then(|| candidate.engine.clone()),
                        model: candidate.model.clone().unwrap_or_default(),
                        thought_level: candidate.thought_level.clone().unwrap_or_default(),
                        model_family: candidate.model_family.clone(),
                    }
                })
                .collect();
            let custom_description = descriptions.get(&name).cloned().unwrap_or_default();
            Self {
                key: alloc(),
                name,
                is_required,
                candidates: mapped,
                custom_description,
            }
        };

        let mut out = Vec::new();
        for required in REQUIRED_PROFILES {
            let candidates = profiles.get(required).map(Vec::as_slice).unwrap_or(&[]);
            out.push(make_profile(required.to_owned(), candidates, true));
        }
        for (name, candidates) in profiles {
            if !REQUIRED_PROFILES.contains(&name.as_str()) {
                out.push(make_profile(name.clone(), candidates, false));
            }
        }
        out.sort_by_cached_key(|profile| {
            let recommended_rank = RECOMMENDED_PROFILES
                .iter()
                .position(|recommended| *recommended == profile.name)
                .unwrap_or(RECOMMENDED_PROFILES.len());
            (
                profile.section(),
                !profile.is_required,
                recommended_rank,
                profile.name.clone(),
            )
        });
        out
    }
}

pub fn cached_models_for_engine<'a>(
    catalog: &'a BTreeMap<String, EngineCatalogEntry>,
    engine_id: &str,
) -> &'a [ModelOption] {
    let key = engine_id.trim();
    if key.is_empty() {
        return &[];
    }
    catalog
        .get(key)
        .map(|entry| entry.models.as_slice())
        .unwrap_or(&[])
}

pub fn cached_thought_levels_for_engine<'a>(
    catalog: &'a BTreeMap<String, EngineCatalogEntry>,
    engine_id: &str,
    model_id: &str,
) -> &'a [ThoughtLevelOption] {
    let key = engine_id.trim();
    if key.is_empty() {
        return &[];
    }
    let Some(entry) = catalog.get(key) else {
        return &[];
    };
    let trimmed_model = model_id.trim();
    if !trimmed_model.is_empty()
        && let Some(model) = entry.models.iter().find(|m| m.id == trimmed_model)
        && !model.thought_levels.is_empty()
    {
        return model.thought_levels.as_slice();
    }
    entry.thought_levels.as_slice()
}

pub fn classify_catalog_probe_error(raw: &str) -> Key {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("auth_required") {
        Key::ChatErrAuthRequired
    } else if lower.contains("unknown engine")
        || lower.contains("not configured")
        || lower.contains("no longer configured")
    {
        Key::SettingsCatalogSaveFirstHint
    } else if lower.contains("timeout") || lower.contains("timed out") {
        Key::ChatErrTimeout
    } else if lower.contains("no such file")
        || lower.contains("permission denied")
        || lower.contains("failed to spawn")
        || lower.contains("command not found")
    {
        Key::ChatErrSpawnFailed
    } else {
        Key::SettingsCatalogProbeError
    }
}

pub fn classify_connection_probe_error(raw: &str) -> Key {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("auth_required") {
        Key::ChatErrAuthRequired
    } else if lower.contains("invalid proxy_toml") {
        Key::ProxyError
    } else if lower.contains("cancelled") || lower.contains("canceled") {
        Key::SettingsConnectionCancelled
    } else if lower.contains("invalid protocol engine draft") {
        Key::SettingsConnectionInvalidDraft
    } else if lower.contains("timeout") || lower.contains("timed out") {
        Key::ChatErrTimeout
    } else if lower.contains("no such file")
        || lower.contains("permission denied")
        || lower.contains("failed to spawn")
        || lower.contains("command not found")
        || lower.contains("executable not found")
        || lower.contains("spawnfailed")
    {
        Key::ChatErrSpawnFailed
    } else if lower.contains("transportclosed") || lower.contains("host is closing") {
        Key::ChatErrTransportClosed
    } else {
        Key::SettingsConnectionFailed
    }
}

pub fn validate_draft_for_connection_probe(
    draft: &EngineDraft,
    proxy_toml: &str,
) -> Result<(String, EngineConfig), (Key, String)> {
    let (engine_id, config) = draft.to_engine_config()?;
    toml::from_str::<ProxyConfig>(proxy_toml)
        .map_err(|error| (Key::ProxyError, error.to_string()))?;
    Ok((engine_id, config))
}

pub fn unique_profile_id(base: &str, profiles: &[RouteProfileDraft]) -> String {
    let used: BTreeSet<&str> = profiles.iter().map(|p| p.name.trim()).collect();
    if !used.contains(base) {
        return base.to_owned();
    }
    for suffix in 2u32.. {
        let candidate = format!("{base}-{suffix}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!()
}

pub fn unique_engine_id(base: &str, drafts: &[EngineDraft]) -> String {
    let used: BTreeSet<&str> = drafts.iter().map(|draft| draft.id.trim()).collect();
    if !used.contains(base) {
        return base.to_owned();
    }
    for suffix in 2u32.. {
        let candidate = format!("{base}-{suffix}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!()
}

pub fn has_id_conflict(target_key: u64, drafts: &[EngineDraft]) -> bool {
    let Some(target) = drafts.iter().find(|draft| draft.key == target_key) else {
        return false;
    };
    let id = target.id.trim();
    !is_valid_engine_id(id)
        || drafts
            .iter()
            .any(|other| other.key != target_key && other.id.trim() == id)
}

fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && !key.contains(char::is_whitespace)
        && !key.contains(['=', '\0'])
        && !key.starts_with("ANULUS_")
}

pub fn parse_env_add(input: &str) -> Result<BTreeMap<String, String>, (Key, String)> {
    let mut map = BTreeMap::new();
    for (index, raw_line) in input.lines().enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.trim().is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err((
                Key::SettingsEngineEnvError,
                format!("line {}: expected KEY=VALUE", index + 1),
            ));
        };
        if !valid_env_key(key) || value.contains('\0') {
            return Err((
                Key::SettingsEngineEnvError,
                format!("line {}: invalid environment entry ({key})", index + 1),
            ));
        }
        map.insert(key.to_owned(), value.to_owned());
    }
    Ok(map)
}

pub fn parse_env_unset(input: &str) -> Result<Vec<String>, (Key, String)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, raw_line) in input.lines().enumerate() {
        let key = raw_line.trim();
        if key.is_empty() {
            continue;
        }
        if !valid_env_key(key) {
            return Err((
                Key::SettingsEngineEnvError,
                format!("line {}: invalid unset variable ({key})", index + 1),
            ));
        }
        if seen.insert(key.to_owned()) {
            out.push(key.to_owned());
        }
    }
    Ok(out)
}

#[cfg(test)]
thread_local! {
    static THREAD_PROBE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn test_current_thread_probe_calls() -> usize {
    THREAD_PROBE_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub fn test_reset_current_thread_probe_calls() {
    THREAD_PROBE_CALLS.with(|count| count.set(0));
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandProbe {
    Empty,
    Found(PathBuf),
    NotFound,
}

fn is_executable_file(path: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(path).ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        .then(|| path.canonicalize().ok())
        .flatten()
}

pub fn probe_command_in_path(command: &str, path_env: Option<&OsStr>) -> CommandProbe {
    #[cfg(test)]
    THREAD_PROBE_CALLS.with(|count| count.set(count.get() + 1));
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return CommandProbe::Empty;
    }
    if trimmed.contains('/') {
        return is_executable_file(Path::new(trimmed))
            .map(CommandProbe::Found)
            .unwrap_or(CommandProbe::NotFound);
    }
    let inherited;
    let path = match path_env {
        Some(path) => path,
        None => {
            inherited = std::env::var_os("PATH");
            let Some(path) = inherited.as_deref() else {
                return CommandProbe::NotFound;
            };
            path
        }
    };
    for directory in std::env::split_paths(path) {
        if let Some(resolved) = is_executable_file(&directory.join(trimmed)) {
            return CommandProbe::Found(resolved);
        }
    }
    CommandProbe::NotFound
}

pub fn resolve_programs_in_path<'a>(
    programs: impl IntoIterator<Item = &'a str>,
    path_env: Option<&OsStr>,
) -> BTreeMap<String, PathBuf> {
    let mut resolved = BTreeMap::new();
    for raw in programs {
        let trimmed = raw.trim();
        if trimmed.is_empty() || resolved.contains_key(trimmed) {
            continue;
        }
        if let CommandProbe::Found(path) = probe_command_in_path(trimmed, path_env) {
            resolved.insert(trimmed.to_owned(), path);
        }
    }
    resolved
}

pub fn filter_unconfigured_discovered_cached(
    discovered: &[DiscoveredProtocolAgent],
    drafts: &[EngineDraft],
    resolved_programs: &BTreeMap<String, PathBuf>,
) -> Vec<DiscoveredProtocolAgent> {
    let configured_ids: BTreeSet<&str> = drafts.iter().map(|draft| draft.id.trim()).collect();
    let configured_programs: Vec<&str> = drafts
        .iter()
        .map(|draft| draft.program.trim())
        .filter(|program| !program.is_empty())
        .collect();
    let program_basenames: BTreeSet<&str> = configured_programs
        .iter()
        .filter_map(|program| Path::new(program).file_name().and_then(OsStr::to_str))
        .collect();
    let resolved_paths: BTreeSet<&Path> = configured_programs
        .iter()
        .filter_map(|program| resolved_programs.get(*program).map(PathBuf::as_path))
        .collect();

    discovered
        .iter()
        .filter(|agent| {
            !configured_ids.contains(agent.id.as_str())
                && !configured_programs.contains(&agent.command.as_str())
                && !configured_programs
                    .iter()
                    .any(|program| Path::new(program) == agent.resolved_path.as_path())
                && !program_basenames.contains(agent.command.as_str())
                && !resolved_paths.contains(agent.resolved_path.as_path())
        })
        .cloned()
        .collect()
}

#[cfg(test)]
pub fn filter_unconfigured_discovered(
    discovered: &[DiscoveredProtocolAgent],
    drafts: &[EngineDraft],
    path_env: Option<&OsStr>,
) -> Vec<DiscoveredProtocolAgent> {
    let resolved =
        resolve_programs_in_path(drafts.iter().map(|draft| draft.program.as_str()), path_env);
    filter_unconfigured_discovered_cached(discovered, drafts, &resolved)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsSaveError {
    pub tab: SettingsTab,
    pub key: Key,
    pub detail: String,
    pub engine_key: Option<u64>,
    pub profile_key: Option<u64>,
    pub external_conflict: bool,
}

impl SettingsSaveError {
    pub fn new(tab: SettingsTab, key: Key, detail: String) -> Self {
        Self {
            tab,
            key,
            detail,
            engine_key: None,
            profile_key: None,
            external_conflict: key == Key::SettingsDiskConflictError,
        }
    }
}

pub struct ValidatedSettings {
    pub runtime: RuntimeSettings,
    pub workspaces: WorkspacesConfig,
    pub engines: BTreeMap<String, EngineConfig>,
    pub profiles: Profiles,
    pub profile_descriptions: ProfileDescriptions,
}

pub struct SettingsSubmission {
    pub confirm: bool,
    pub skip_auto_verify: bool,
    pub direct: bool,
    pub proxy: String,
    pub external: String,
    pub workspaces: WorkspacesDraft,
    pub drafts: Vec<EngineDraft>,
    pub profiles: Vec<RouteProfileDraft>,
    pub expected_fingerprint: Option<ConfigFingerprint>,
}

impl SettingsSubmission {
    pub fn validate(self) -> Result<ValidatedSettings, SettingsSaveError> {
        let external_editor = if self.external.trim().is_empty() {
            None
        } else {
            let parsed = shell_words::split(&self.external).map_err(|error| {
                SettingsSaveError::new(SettingsTab::General, Key::EditorError, error.to_string())
            })?;
            if parsed.first().is_none_or(|p| p.trim().is_empty())
                || parsed.iter().any(|arg| arg.contains('\0'))
            {
                return Err(SettingsSaveError::new(
                    SettingsTab::General,
                    Key::EditorError,
                    "external_editor requires a nonempty program".into(),
                ));
            }
            Some(parsed)
        };
        let mut proxy = toml::from_str::<ProxyConfig>(&self.proxy).map_err(|error| {
            SettingsSaveError::new(SettingsTab::General, Key::ProxyError, error.to_string())
        })?;
        proxy.strict_direct = self.direct;
        let runtime = RuntimeSettings {
            confirm_before_dispatch: self.confirm,
            skip_auto_verify: self.skip_auto_verify,
            proxy,
            external_editor,
        };

        let workspaces = self
            .workspaces
            .to_workspaces_config()
            .map_err(|(key, detail)| {
                SettingsSaveError::new(SettingsTab::Workspaces, key, detail)
            })?;

        let mut engines = BTreeMap::new();
        let mut engine_ids_by_key = BTreeMap::new();
        for draft in &self.drafts {
            let (id, config) = draft.to_engine_config().map_err(|(key, detail)| {
                let mut err = SettingsSaveError::new(SettingsTab::Tools, key, detail);
                err.engine_key = Some(draft.key);
                err
            })?;
            if engines.insert(id.clone(), config).is_some() {
                let mut err = SettingsSaveError::new(
                    SettingsTab::Tools,
                    Key::SettingsEngineDuplicateError,
                    format!("duplicate engine id: {id}"),
                );
                err.engine_key = Some(draft.key);
                return Err(err);
            }
            engine_ids_by_key.insert(draft.key, id);
        }

        let mut profiles = Profiles::new();
        let mut profile_descriptions = ProfileDescriptions::new();
        let mut seen_profiles = BTreeSet::new();
        for profile in &self.profiles {
            let id = profile.name.trim();
            if !is_valid_engine_id(id) {
                let mut err = SettingsSaveError::new(
                    SettingsTab::Routing,
                    Key::SettingsRouteIdError,
                    format!("invalid profile id: {id:?}"),
                );
                err.profile_key = Some(profile.key);
                return Err(err);
            }
            if !seen_profiles.insert(id.to_owned()) {
                let mut err = SettingsSaveError::new(
                    SettingsTab::Routing,
                    Key::SettingsRouteDuplicateError,
                    format!("duplicate profile id: {id}"),
                );
                err.profile_key = Some(profile.key);
                return Err(err);
            }
            let validated_desc = profile.validate_description().map_err(|(key, detail)| {
                let mut err = SettingsSaveError::new(SettingsTab::Routing, key, detail);
                err.profile_key = Some(profile.key);
                err
            })?;
            if let Some(description) = validated_desc {
                profile_descriptions.insert(id.to_owned(), description);
            }
            if profile.is_required && profile.candidates.is_empty() {
                continue;
            }
            if profile.candidates.is_empty() {
                let mut err = SettingsSaveError::new(
                    SettingsTab::Routing,
                    Key::SettingsRouteEmptyError,
                    format!("profile {id} has no candidates"),
                );
                err.profile_key = Some(profile.key);
                return Err(err);
            }
            let mut chain = Vec::with_capacity(profile.candidates.len());
            for candidate in &profile.candidates {
                let Some(engine_id) = candidate
                    .engine_key
                    .and_then(|key| engine_ids_by_key.get(&key))
                else {
                    let mut err = SettingsSaveError::new(
                        SettingsTab::Routing,
                        Key::SettingsEngineProfileRefError,
                        format!(
                            "profile {id} references unknown engine {}",
                            candidate.dangling_engine.as_deref().unwrap_or("?")
                        ),
                    );
                    err.profile_key = Some(profile.key);
                    return Err(err);
                };
                if candidate.model.contains('\0') || candidate.thought_level.contains('\0') {
                    let mut err = SettingsSaveError::new(
                        SettingsTab::Routing,
                        Key::SettingsRouteCandidateError,
                        format!("profile {id}: candidate contains NUL byte"),
                    );
                    err.profile_key = Some(profile.key);
                    return Err(err);
                }
                let model = {
                    let trimmed = candidate.model.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                };
                let thought_level = {
                    let trimmed = candidate.thought_level.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                };
                chain.push(StackCandidate {
                    engine: engine_id.clone(),
                    model,
                    model_family: candidate.model_family.clone(),
                    thought_level,
                });
            }
            profiles.insert(id.to_owned(), chain);
        }

        Ok(ValidatedSettings {
            runtime,
            workspaces,
            engines,
            profiles,
            profile_descriptions,
        })
    }
}

pub fn classify_host_save_error(detail: &str) -> (SettingsTab, Key) {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("configuration conflict") || lower.contains("modified externally") {
        (SettingsTab::General, Key::SettingsDiskConflictError)
    } else if lower.contains("has an active session")
        || lower.contains("directory lock")
        || (lower.contains("workspace") && lower.contains("cannot be changed"))
    {
        (SettingsTab::Workspaces, Key::SettingsWorkspaceActiveError)
    } else if lower.contains("duplicate workspace id") {
        (
            SettingsTab::Workspaces,
            Key::SettingsWorkspaceDuplicateError,
        )
    } else if lower.contains("unknown level2 workspace")
        || lower.contains("unknown governance workspace")
    {
        (SettingsTab::Workspaces, Key::SettingsWorkspaceLevel2Error)
    } else if lower.contains("invalid workspace id") || lower.contains("missing level1 workspace") {
        (SettingsTab::Workspaces, Key::SettingsWorkspaceIdError)
    } else if lower.contains("workspace") && lower.contains("invalid path") {
        (SettingsTab::Workspaces, Key::SettingsWorkspacePathError)
    } else if lower.contains("profile_descriptions") || lower.contains("profile description") {
        (SettingsTab::Routing, Key::SettingsRouteDescriptionError)
    } else if lower.contains("profile ") && lower.contains("references unknown engine") {
        (SettingsTab::Routing, Key::SettingsEngineProfileRefError)
    } else if lower.contains("invalid profile candidate chain") {
        (SettingsTab::Routing, Key::SettingsRouteEmptyError)
    } else if lower.contains("proxy rule")
        || lower.contains("proxy.default_profile")
        || lower.contains("invalid proxy")
    {
        (SettingsTab::General, Key::ProxyError)
    } else if lower.contains("protocol environment") {
        (SettingsTab::Tools, Key::SettingsEngineEnvError)
    } else if lower.contains("external_editor") {
        (SettingsTab::General, Key::EditorError)
    } else if lower.contains("engine ") {
        (SettingsTab::Tools, Key::SettingsError)
    } else {
        (SettingsTab::General, Key::SettingsError)
    }
}
