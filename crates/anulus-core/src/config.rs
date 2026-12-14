//! Local TOML configuration and paths rooted in the configured workspace topology.

mod approval;
pub mod proxy;

pub use approval::ApprovalConfig;
pub use proxy::{
    ProxyConfig, ProxyOverride, ProxyPlan, ProxyProfile, ProxyRule, apply_proxy_to_command,
    resolve_proxy_plan,
};

use crate::{
    engines::EngineAdapter,
    guardrails::BriefVersion,
    paths::{expand_home, identifier, resolve_absolute, resolve_under, workspace_id},
    routing::{FamilyRule, Profiles},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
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

#[derive(Debug)]
pub struct Config {
    pub level1: Workspace,
    pub level2: Vec<Workspace>,
    pub level3: Vec<ExecutionWorkspace>,
    pub engines: BTreeMap<String, EngineConfig>,
    pub profiles: Profiles,
    pub family_rules: Vec<FamilyRule>,
    pub approval: ApprovalConfig,
    pub proxy: ProxyConfig,
    pub home_mode: HomeMode,
    pub confirm_before_dispatch: bool,
    pub external_editor: Option<Vec<String>>,
    pub interactive_retry_limit: u32,
    pub handoff_retry_limit: u32,
    pub trial_min_samples: usize,
    pub paths: PathTemplates,
    pub evidence_dir_template: String,
    home_dir: PathBuf,
    evidence_root: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    level1: Option<RawWorkspace>,
    level2: Vec<RawWorkspace>,
    level3: Vec<RawExecutionWorkspace>,
    engines: BTreeMap<String, EngineConfig>,
    profiles: Profiles,
    family_rules: Vec<FamilyRule>,
    approval: ApprovalConfig,
    proxy: ProxyConfig,
    home_mode: HomeMode,
    confirm_before_dispatch: bool,
    external_editor: Option<Vec<String>>,
    interactive_retry_limit: u32,
    handoff_retry_limit: u32,
    trial_min_samples: usize,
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
            family_rules: Vec::new(),
            approval: ApprovalConfig::default(),
            proxy: ProxyConfig::default(),
            home_mode: HomeMode::Isolated,
            confirm_before_dispatch: false,
            external_editor: None,
            interactive_retry_limit: 20,
            handoff_retry_limit: 2,
            trial_min_samples: 5,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorkspace {
    id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExecutionWorkspace {
    id: String,
    path: String,
    level2: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    #[default]
    Pty,
    Acp,
    Codex,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolPermissionMode {
    #[default]
    Interactive,
    AutoApprove,
    ReadOnly,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub program: String,
    #[serde(default)]
    pub adapter: Option<EngineAdapter>,
    #[serde(default)]
    pub home_mode: Option<HomeMode>,
    #[serde(default)]
    pub tui_args: Vec<String>,
    #[serde(default)]
    pub exec_args: Vec<String>,
    #[serde(default)]
    pub read_only_args: Vec<String>,
    #[serde(default)]
    pub enforce_landlock: Option<bool>,
    pub model_arg: Option<String>,
    pub initial_prompt_arg: Option<String>,
    pub default_family: Option<String>,
    pub protocol: Option<ProtocolKind>,
    #[serde(default)]
    pub protocol_args: Vec<String>,
    #[serde(default)]
    pub protocol_read_only_args: Vec<String>,
    pub protocol_model_arg: Option<String>,
    #[serde(default)]
    pub protocol_env: BTreeMap<String, String>,
    #[serde(default)]
    pub protocol_env_unset: Vec<String>,
    pub protocol_permission_mode: Option<ProtocolPermissionMode>,
    pub codex_sandbox: Option<String>,
    pub codex_approval_policy: Option<String>,
    #[serde(default)]
    pub pty_inject: PtyInject,
}

impl EngineConfig {
    pub fn effective_protocol(&self) -> ProtocolKind {
        self.protocol.unwrap_or_default()
    }

    pub(crate) fn accepts_model(&self) -> bool {
        self.effective_protocol() != ProtocolKind::Pty || self.model_arg.is_some()
    }

    fn validate_protocol(&self, id: &str) -> Result<(), ConfigError> {
        let fail = |field| ConfigError::Invalid(format!("engine {id}: invalid {field}"));
        let protocol = self.effective_protocol();
        let structured = protocol != ProtocolKind::Pty;
        if (!self.protocol_args.is_empty()
            || !self.protocol_read_only_args.is_empty()
            || self.protocol_model_arg.is_some()
            || !self.protocol_env.is_empty()
            || !self.protocol_env_unset.is_empty()
            || self.protocol_permission_mode.is_some())
            && !structured
        {
            return Err(fail("protocol options for PTY"));
        }
        if self
            .protocol_args
            .iter()
            .chain(&self.protocol_read_only_args)
            .any(|arg| arg.contains('\0'))
            || self
                .protocol_model_arg
                .as_deref()
                .is_some_and(|arg| !nonblank(arg))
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
        if protocol == ProtocolKind::Acp
            && self.protocol_permission_mode == Some(ProtocolPermissionMode::ReadOnly)
        {
            return Err(fail(
                "ACP protocol_permission_mode read_only; use protocol_read_only_args",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PtyInject {
    pub bracketed_paste: bool,
    pub paste_submit_delay_ms: u64,
    pub submit_byte: u8,
    pub idle_grace_ms: u64,
}

impl Default for PtyInject {
    fn default() -> Self {
        Self {
            bracketed_paste: true,
            paste_submit_delay_ms: 120,
            submit_byte: b'\r',
            idle_grace_ms: 3000,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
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
#[derive(Clone, Debug, Default, Serialize)]
pub struct RuntimeSettings {
    pub confirm_before_dispatch: bool,
    pub approval: ApprovalConfig,
    pub proxy: ProxyConfig,
    pub external_editor: Option<Vec<String>>,
}

impl RuntimeSettings {
    pub fn proxy_toml(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(&self.proxy)?)
    }
}

fn validate_editor(editor: Option<&[String]>) -> Result<(), ConfigError> {
    if let Some(args) = editor
        && (args.first().is_none_or(|program| !nonblank(program))
            || args.iter().any(|arg| arg.contains('\0')))
    {
        return Err(ConfigError::Invalid(
            "external_editor requires a nonempty program and NUL-free arguments".into(),
        ));
    }
    Ok(())
}

impl Config {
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
        let base_dir = resolve_absolute(base_dir).map_err(path_error("configuration base"))?;
        let home_dir = resolve_absolute(home_dir).map_err(path_error("home directory"))?;
        let resolve_root = |value: &str| {
            let path = expand_home(value, &home_dir).map_err(path_error(value))?;
            resolve_absolute(&base_dir.join(path)).map_err(path_error(value))
        };
        let mut ids = BTreeSet::new();
        let mut workspace = |id: String, path: &str| {
            if !workspace_id(&id) || !ids.insert(id.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "invalid or duplicate workspace ID: {id}"
                )));
            }
            Ok(Workspace {
                id,
                path: resolve_root(path)?,
            })
        };
        let root = raw
            .level1
            .ok_or_else(|| ConfigError::Invalid("missing level1 workspace".into()))?;
        let level1 = workspace(root.id, &root.path)?;
        let level2: Vec<_> = raw
            .level2
            .into_iter()
            .map(|entry| workspace(entry.id, &entry.path))
            .collect::<Result<_, _>>()?;
        let level3: Vec<_> = raw
            .level3
            .into_iter()
            .map(|entry| {
                if !level2.iter().any(|parent| parent.id == entry.level2) {
                    return Err(ConfigError::Invalid(format!(
                        "execution workspace {} references unknown level2 workspace {}",
                        entry.id, entry.level2
                    )));
                }
                Ok(ExecutionWorkspace {
                    workspace: workspace(entry.id, &entry.path)?,
                    level2: entry.level2,
                })
            })
            .collect::<Result<_, _>>()?;
        for (id, engine) in &raw.engines {
            engine.validate_protocol(id)?;
            if !identifier(id)
                || !nonblank(&engine.program)
                || engine
                    .model_arg
                    .as_deref()
                    .is_some_and(|arg| !nonblank(arg))
                || engine
                    .initial_prompt_arg
                    .as_deref()
                    .is_some_and(|arg| !nonblank(arg))
                || engine
                    .default_family
                    .as_deref()
                    .is_some_and(|family| !nonblank(family))
                || engine
                    .tui_args
                    .iter()
                    .chain(&engine.exec_args)
                    .chain(&engine.read_only_args)
                    .any(|arg| arg.contains('\0'))
            {
                return Err(ConfigError::Invalid(format!(
                    "invalid engine template: {id}"
                )));
            }
            if engine.pty_inject.submit_byte == b'\n' {
                return Err(ConfigError::Invalid(format!(
                    "engine {id}: LF is forbidden as a PTY submit byte"
                )));
            }
        }
        for (profile, candidates) in &raw.profiles {
            if !identifier(profile)
                || candidates.is_empty()
                || candidates
                    .iter()
                    .any(|candidate| !id_and_candidate_valid(&raw.engines, candidate))
            {
                return Err(ConfigError::Invalid(format!(
                    "invalid profile candidate chain: {profile}"
                )));
            }
        }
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
        raw.proxy.validate(&raw.engines)?;
        validate_editor(raw.external_editor.as_deref())?;
        let config = Self {
            level1,
            level2,
            level3,
            home_dir,
            evidence_root,
            engines: raw.engines,
            profiles: raw.profiles,
            family_rules: raw.family_rules,
            approval: raw.approval,
            proxy: raw.proxy,
            home_mode: raw.home_mode,
            confirm_before_dispatch: raw.confirm_before_dispatch,
            external_editor: raw.external_editor,
            interactive_retry_limit: raw.interactive_retry_limit,
            handoff_retry_limit: raw.handoff_retry_limit,
            trial_min_samples: raw.trial_min_samples,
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

    pub(crate) fn home_dir(&self) -> &Path {
        &self.home_dir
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
            approval: self.approval,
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
        self.approval = settings.approval;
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
        let original = fs::read_to_string(&path).map_err(path_error("read configuration"))?;
        let mut document: toml::Table = toml::from_str(&original)?;
        let keys = toml::Value::try_from(settings).map_err(ConfigError::Serialize)?;
        let toml::Value::Table(keys) = keys else {
            return Err(ConfigError::Invalid("settings must be a table".into()));
        };
        document.remove("external_editor");
        document.extend(keys);
        let source = toml::to_string_pretty(&document)?;
        Self::parse(&source, base, home)?;
        let mut staged = tempfile::NamedTempFile::new_in(destination)
            .map_err(path_error("stage configuration"))?;
        staged
            .write_all(source.as_bytes())
            .map_err(path_error("write configuration"))?;
        staged
            .as_file()
            .sync_all()
            .map_err(path_error("sync configuration"))?;
        staged
            .persist(&path)
            .map_err(|error| path_error("replace configuration")(error.error))?;
        Ok(())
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
            brief: self.resolve_template(&project.path, &self.paths.brief, &values)?,
            report: self.resolve_template(&project.path, &self.paths.report, &values)?,
            verify_report: self.resolve_template(
                &project.path,
                &self.paths.verify_report,
                &values,
            )?,
            evidence: self.resolve_template(evidence_root, &self.evidence_dir_template, &values)?,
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

    pub fn resolve_ledger_path(&self, workspace: &str, host: &str) -> Result<PathBuf, ConfigError> {
        if !identifier(host) {
            return Err(ConfigError::Invalid("invalid ledger host".into()));
        }
        let project = self.project(workspace)?;
        self.resolve_template(
            &project.path,
            &self.paths.ledger,
            &[("workspace", workspace), ("host", host)],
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
        let path = resolve_under(root, &path).map_err(path_error(template))?;
        if path == root {
            return Err(invalid());
        }
        Ok(path)
    }
}

pub(crate) fn nonblank(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn id_and_candidate_valid(
    engines: &BTreeMap<String, EngineConfig>,
    candidate: &crate::StackCandidate,
) -> bool {
    engines.get(&candidate.engine).is_some_and(|engine| {
        candidate
            .model
            .as_deref()
            .is_none_or(|model| nonblank(model) && engine.accepts_model())
            && candidate.model_family.as_deref().is_none_or(nonblank)
    })
}
