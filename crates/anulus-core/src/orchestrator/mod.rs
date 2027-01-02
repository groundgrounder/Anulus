//! The host owns authentication, structured protocol sessions, and the dispatch state machine.

mod dispatch;
pub(crate) mod git;
mod handoff;
mod open_session;
mod outcome;
mod overview;
mod peer_federation;
mod probe;
mod protocol;
mod receipts;
mod remote_dispatch;
mod status;
mod structured;
pub use overview::{
    BatchOverview, HostOverview, HostOverviewUpdate, PendingDispatch, SessionOverview,
    TaskOverview, WorkspaceOverview,
};
pub use peer_federation::{
    FederationOverview, PeerConnectionStatus, format_peer_session_id, format_role_workspace_key,
    parse_peer_session_id,
};
pub(crate) use probe::run_protocol_probe;
pub use receipts::UndeliveredReceipt;
use receipts::{AckReceipt, ReceiptCaller, ReceiptStore};
pub use status::read_configured_ledgers;
use structured::{
    CatalogRecorder, HistorySession, InteractiveTurnRecorder, ProtocolLaunch, ProtocolSession,
    SessionChange, WakeList,
};
pub use structured::{
    HostSessionEvent, ProtocolSessionOverview, QueuedUserTurn, SessionExit, TurnOrigin,
};

use crate::{
    Config, EngineCatalogEntry, EngineCatalogStore, GuardrailError, HistorySessionStatus,
    ProtocolPermissionMode, Role, SessionHistoryEntry, SessionOpeningMeta, SessionOrigin,
    bus::{Bus, Credentials, Identity, Registry, random_hex, unauthorized},
    config::{ProxyOverride, TaskPaths, resolve_proxy_plan},
    engines::{Observability, build_session_prompt},
    guardrails::{
        BriefVersion, DispatchKind, OutcomeStatus, Tool, WorkspaceLockTable, check_permission,
    },
    ledger::{AccessMode, Event, EventKind, ReasonCode, Tier},
    paths::{identifier, resolve_absolute, resolve_under},
    routing::{SelectedStack, StackCandidate, classify_model_family, select_l3_candidate},
    session_history::{HistoryStore, usable_id},
};
use chrono::{DateTime, Utc};
use protocol::{Dispatch, Handoff, NotifyMode, OpenSession, Outcome, Record, Reply, Status};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

const TICK: Duration = Duration::from_millis(25);
const SUPERVISOR_IDLE_TICK: Duration = Duration::from_millis(250);
const PEER_HISTORY_RPC_TIMEOUT: Duration = Duration::from_secs(3);
const EXIT_ATTEMPTS: u8 = 3;
pub(crate) const MAX_EXITED_SESSIONS: usize = 64;
pub(crate) const MAX_COMPLETED_JOBS: usize = 256;
pub(crate) const MAX_COMPLETED_BATCHES: usize = 128;
pub(crate) const MAX_EPHEMERAL_SESSION_TOKENS: usize = 256;

#[derive(Clone)]
pub struct HostOptions {
    pub host: String,
    pub mcp_program: PathBuf,
    /// Root containing the installed level1-core, level2-core, level3-core and verify-core skills.
    pub skills_root: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub path_env: Option<OsString>,
    pub inherited_proxy_env: BTreeMap<OsString, OsString>,
    pub(crate) remote_job_gc_policy: crate::daemon::remote_jobs::RemoteJobGcPolicy,
}

impl HostOptions {
    pub fn new(host: impl Into<String>, mcp_program: PathBuf, skills_root: PathBuf) -> Self {
        Self {
            host: host.into(),
            mcp_program,
            skills_root,
            data_dir: None,
            path_env: None,
            inherited_proxy_env: BTreeMap::new(),
            remote_job_gc_policy: crate::daemon::remote_jobs::RemoteJobGcPolicy::default(),
        }
    }

    pub fn with_path_env(mut self, path: OsString) -> Self {
        self.path_env = Some(path);
        self
    }

    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        self.data_dir = Some(dir);
        self
    }

    pub fn with_inherited_proxy_env(mut self, env: BTreeMap<OsString, OsString>) -> Self {
        self.inherited_proxy_env = env;
        self
    }

    /// Override remote-job GC TTLs and cadence (intended for deterministic integration tests).
    #[doc(hidden)]
    pub fn with_remote_job_gc_tuning(
        mut self,
        job_ttl: Duration,
        staging_ttl: Duration,
        gc_min_interval: Duration,
    ) -> Self {
        self.remote_job_gc_policy = crate::daemon::remote_jobs::RemoteJobGcPolicy {
            job_ttl_secs: job_ttl.as_secs(),
            staging_ttl_secs: staging_ttl.as_secs(),
            gc_min_interval,
        };
        self
    }
}

pub struct SessionRequest {
    pub role: Role,
    pub workspace: String,
    pub profile: String,
    pub stack_override: Vec<StackCandidate>,
    pub model_override: Option<String>,
    pub proxy_override: ProxyOverride,
    pub label: Option<String>,
    pub permission_mode: Option<ProtocolPermissionMode>,
}

impl SessionRequest {
    pub fn new(role: Role, workspace: impl Into<String>, profile: impl Into<String>) -> Self {
        Self {
            role,
            workspace: workspace.into(),
            profile: profile.into(),
            stack_override: Vec::new(),
            model_override: None,
            proxy_override: ProxyOverride::FollowRules,
            label: None,
            permission_mode: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(transparent)]
    Guardrail(#[from] GuardrailError),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Operation(String),
}

impl HostError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub(crate) fn operation(error: impl std::fmt::Display) -> Self {
        Self::Operation(error.to_string())
    }

    fn response(&self) -> Value {
        match self {
            Self::Guardrail(error) => {
                let mut response = json!(error);
                if let Some(next) = error.next_brief_version {
                    response["next_brief_version"] = json!(next);
                }
                response
            }
            Self::Invalid(message) => {
                json!({"ok":false,"error_code":"ERR_INVALID_ARGUMENT","message":message})
            }
            Self::Operation(message) => {
                json!({"ok":false,"error_code":"ERR_RUNTIME","message":message})
            }
        }
    }
}

type Result<T> = std::result::Result<T, HostError>;

#[derive(Default)]
struct SessionTokenStore {
    /// Eviction order for session tokens (oldest first).
    order: VecDeque<String>,
    /// Map from `session_id` to raw `ANULUS_SESSION_TOKEN`.
    tokens: BTreeMap<String, String>,
    /// Exact and JSON-escaped variants of all currently retained session tokens.
    values: BTreeSet<String>,
}

impl SessionTokenStore {
    fn insert(&mut self, session_id: &str, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let changed = self
            .tokens
            .insert(session_id.to_owned(), token.to_owned())
            .as_deref()
            != Some(token);
        if changed {
            self.order.retain(|existing| existing != session_id);
            self.order.push_back(session_id.to_owned());
            remember_secret(&mut self.values, token);
        }
        changed
    }

    fn prune(&mut self, protected: &BTreeSet<String>) -> bool {
        let mut unprotected_count = self
            .order
            .iter()
            .filter(|id| !protected.contains(id.as_str()))
            .count();
        if unprotected_count <= MAX_EPHEMERAL_SESSION_TOKENS {
            return false;
        }
        let mut kept = VecDeque::with_capacity(self.order.len());
        let mut removed_any = false;
        while let Some(id) = self.order.pop_front() {
            if !protected.contains(id.as_str()) && unprotected_count > MAX_EPHEMERAL_SESSION_TOKENS
            {
                self.tokens.remove(&id);
                unprotected_count -= 1;
                removed_any = true;
            } else {
                kept.push_back(id);
            }
        }
        self.order = kept;
        if removed_any {
            let mut values = BTreeSet::new();
            for token in self.tokens.values() {
                remember_secret(&mut values, token);
            }
            self.values = values;
        }
        removed_any
    }
}

/// Redacts values a local UI must not return from its runtime APIs.
#[derive(Default)]
pub struct RuntimeOutputFilter {
    /// Permanent configuration, environment, and user-entered secrets.
    pub(super) secrets: RwLock<BTreeSet<String>>,
    /// Bounded ephemeral per-session `ANULUS_SESSION_TOKEN` store.
    session_tokens: RwLock<SessionTokenStore>,
    version: AtomicU64,
}

impl RuntimeOutputFilter {
    pub(crate) fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    fn bump_version(&self) {
        self.version.fetch_add(1, Ordering::Release);
    }

    fn has_any_secrets(&self) -> bool {
        !self.secrets.read().unwrap().is_empty()
            || !self.session_tokens.read().unwrap().values.is_empty()
    }

    fn remember_session_token(&self, session_id: &str, token: &str, protected: &BTreeSet<String>) {
        let changed = {
            let mut store = self.session_tokens.write().unwrap();
            let inserted = store.insert(session_id, token);
            let pruned = store.prune(protected);
            inserted || pruned
        };
        if changed {
            self.bump_version();
        }
    }

    fn prune_session_tokens(&self, protected: &BTreeSet<String>) {
        if self.session_tokens.write().unwrap().prune(protected) {
            self.bump_version();
        }
    }

    #[cfg(test)]
    pub(crate) fn session_token_count(&self) -> usize {
        self.session_tokens.read().unwrap().tokens.len()
    }

    fn remember_user_input(&self, value: &str) {
        if rememberable_user_secret(value) {
            let mut secrets = self.secrets.write().unwrap();
            let before = secrets.len();
            remember_secret(&mut secrets, value);
            if secrets.len() != before {
                self.bump_version();
            }
        }
    }

    fn remember_config(&self, config: &Config) {
        let configured = config
            .engines
            .values()
            .flat_map(|engine| &engine.protocol_env);
        let proxies = config.proxy.profiles.values().flat_map(|proxy| &proxy.env);
        let mut secrets = self.secrets.write().unwrap();
        let before = secrets.len();
        for (name, value) in configured.chain(proxies) {
            remember_env_value(&mut secrets, name, value);
        }
        if secrets.len() != before {
            self.bump_version();
        }
    }

    fn remember_environment(&self, environment: impl IntoIterator<Item = (OsString, OsString)>) {
        let mut secrets = self.secrets.write().unwrap();
        let before = secrets.len();
        for (name, value) in environment {
            if let (Some(name), Some(value)) = (name.to_str(), value.to_str()) {
                remember_env_value(&mut secrets, name, value);
            }
        }
        if secrets.len() != before {
            self.bump_version();
        }
    }

    fn scrub(&self, text: &mut String) {
        *text = self.text(std::mem::take(text));
    }

    fn scrub_opt(&self, value: &mut Option<String>) {
        if let Some(text) = value.as_mut() {
            self.scrub(text);
        }
    }

    fn scrub_all(&self, fields: &mut [&mut String]) {
        for field in fields {
            self.scrub(field);
        }
    }

    fn scrub_opts(&self, fields: &mut [&mut Option<String>]) {
        for field in fields {
            self.scrub_opt(field);
        }
    }

    fn scrub_value(&self, value: &mut Value) -> bool {
        match value {
            Value::String(text) => {
                let next = self.text(text.clone());
                let changed = next != *text;
                if changed {
                    *text = next;
                }
                changed
            }
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |acc, item| acc | self.scrub_value(item)),
            Value::Object(fields) => {
                std::mem::take(fields)
                    .into_iter()
                    .fold(false, |mut acc, (k, mut v)| {
                        acc |= self.scrub_value(&mut v);
                        let sk = self.text(k.clone());
                        acc |= sk != k;
                        fields.insert(sk, v);
                        acc
                    })
            }
            _ => false,
        }
    }

    pub(crate) fn scrub_json(&self, text: &str) -> Result<String> {
        let invalid = |error| HostError::invalid(format!("invalid transcript JSON: {error}"));
        if !self.has_any_secrets() {
            serde_json::from_str::<serde::de::IgnoredAny>(text).map_err(invalid)?;
            return Ok(text.into());
        }
        let mut value: Value = serde_json::from_str(text).map_err(invalid)?;
        Ok(if self.scrub_value(&mut value) {
            value.to_string()
        } else {
            text.into()
        })
    }

    pub fn scrub_json_lossy(&self, text: String) -> String {
        if !self.has_any_secrets() {
            return text;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(mut value) => {
                if self.scrub_value(&mut value) {
                    value.to_string()
                } else {
                    text
                }
            }
            Err(_) => self.text(text),
        }
    }

    pub fn scrub_controls(&self, controls: &mut anulus_agent::SessionControls) {
        let scrub_level = |level: &mut anulus_agent::ThoughtLevelOption| {
            self.scrub_all(&mut [&mut level.id, &mut level.name]);
            self.scrub_opt(&mut level.description);
        };
        self.scrub_opts(&mut [
            &mut controls.current_model_id,
            &mut controls.current_thought_level_id,
            &mut controls.model_config_id,
            &mut controls.thought_level_config_id,
        ]);
        for model in &mut controls.models {
            self.scrub_all(&mut [&mut model.id, &mut model.name]);
            self.scrub_opts(&mut [&mut model.description, &mut model.default_thought_level_id]);
            model.thought_levels.iter_mut().for_each(scrub_level);
        }
        controls.thought_levels.iter_mut().for_each(scrub_level);
    }

    pub fn scrub_user_input_request(&self, request: &mut anulus_agent::UserInputRequest) {
        self.scrub_opt(&mut request.title);
        for field in &mut request.fields {
            self.scrub_all(&mut [&mut field.id, &mut field.label]);
            self.scrub_opts(&mut [&mut field.header, &mut field.description]);
            if field.is_secret {
                field.default_values.clear();
                field.default_bool = None;
            } else if field
                .default_values
                .iter()
                .any(|v| self.text(v.clone()) != *v)
            {
                field.default_values.clear();
            }
            for option in &mut field.options {
                self.scrub_all(&mut [&mut option.value, &mut option.label]);
                self.scrub_opt(&mut option.description);
            }
        }
    }

    pub fn scrub_overview(&self, overview: &mut HostOverview) {
        for s in &mut overview.sessions {
            self.scrub_opts(&mut [
                &mut s.label,
                &mut s.title,
                &mut s.brief_version,
                &mut s.model,
                &mut s.requested_model,
                &mut s.protocol.engine_session_id,
            ]);
            s.protocol
                .queued_user_turns
                .iter_mut()
                .for_each(|t| self.scrub(&mut t.text));
            self.scrub_controls(&mut s.protocol.controls);
        }
        for t in &mut overview.tasks {
            self.scrub(&mut t.title);
            self.scrub_opts(&mut [&mut t.project, &mut t.plan_path]);
        }
        overview.diagnostics = std::mem::take(&mut overview.diagnostics)
            .into_iter()
            .map(|(k, v)| (self.text(k), self.text(v)))
            .collect();
        for r in &mut overview.undelivered_receipts {
            self.scrub_receipt(r);
            self.scrub_all(&mut [
                &mut r.receipt_id,
                &mut r.workspace,
                &mut r.caller_session_id,
                &mut r.job_id,
                &mut r.status,
            ]);
            r.brief_version = r
                .brief_version
                .and_then(|v| self.text(v.to_string()).parse().ok());
        }
    }

    pub fn scrub_stats_report(&self, report: &mut crate::StatsReport) {
        for family in &mut report.by_model_family {
            self.scrub(&mut family.name);
            family
                .models
                .iter_mut()
                .for_each(|m| self.scrub_opt(&mut m.name));
        }
        report
            .by_model
            .iter_mut()
            .for_each(|m| self.scrub_opt(&mut m.name));
        for group in report
            .by_engine
            .iter_mut()
            .chain(&mut report.by_profile)
            .chain(&mut report.by_workspace)
        {
            self.scrub_opt(&mut group.name);
        }
        for rec in &mut report.l3_attributed_quality {
            self.scrub(&mut rec.model_family);
            self.scrub_opt(&mut rec.model);
        }
        for run in &mut report.runs {
            run.brief_version = run
                .brief_version
                .and_then(|v| self.text(v.into()).parse().ok());
            self.scrub_all(&mut [
                &mut run.workspace,
                &mut run.host,
                &mut run.task_id,
                &mut run.event_id,
            ]);
            self.scrub_opts(&mut [
                &mut run.job_id,
                &mut run.engine,
                &mut run.model,
                &mut run.model_family,
                &mut run.profile,
                &mut run.summary,
            ]);
        }
    }

    fn scrub_history(&self, entry: &mut SessionHistoryEntry) {
        self.scrub(&mut entry.title);
        for field in [
            &mut entry.external_session_id,
            &mut entry.label,
            &mut entry.model,
            &mut entry.job_id,
            &mut entry.task_id,
            &mut entry.brief_version,
        ]
        .into_iter()
        .flatten()
        {
            self.scrub(field);
        }
    }

    pub(super) fn scrub_receipt(&self, receipt: &mut UndeliveredReceipt) {
        for text in [
            &mut receipt.batch_id,
            &mut receipt.model,
            &mut receipt.artifact_version,
        ]
        .into_iter()
        .flatten()
        .chain([
            &mut receipt.task_id,
            &mut receipt.engine,
            &mut receipt.summary,
            &mut receipt.envelope,
        ]) {
            self.scrub(text);
        }
        if let Some(report) = &receipt.report_path {
            receipt.report_path = Some(self.text(report.to_string_lossy().into()).into());
        }
        receipt.execution_cwd = self
            .text(receipt.execution_cwd.to_string_lossy().into())
            .into();
    }

    fn scrub_ledger_event(&self, event: &mut Event) {
        for text in [
            &mut event.job_id,
            &mut event.batch_id,
            &mut event.parent_job_id,
            &mut event.session_id,
            &mut event.engine_session_id,
            &mut event.engine,
            &mut event.model,
            &mut event.model_family,
            &mut event.profile,
            &mut event.artifact_version,
            &mut event.summary,
        ]
        .into_iter()
        .flatten()
        .chain([&mut event.event_id, &mut event.task_id, &mut event.host])
        {
            self.scrub(text);
        }
        if let Some(report) = &event.report_path {
            event.report_path = Some(self.text(report.to_string_lossy().into()).into());
        }
    }

    pub fn redact_error(&self, error: &mut anulus_agent::RuntimeError) {
        if let Some(detail) = &mut error.detail {
            *detail = if detail.len() >= 508 {
                // Agent details can end midway through a credential at the 512-byte limit.
                self.take_text(detail, false)
            } else {
                self.text(std::mem::take(detail))
            };
        }
    }

    pub fn text(&self, mut text: String) -> String {
        self.take_text(&mut text, true)
    }

    /// Take a safe prefix, retaining an incomplete credential until the next delta.
    pub fn take_text(&self, text: &mut String, finished: bool) -> String {
        let secrets = self.secrets.read().unwrap();
        let tokens = self.session_tokens.read().unwrap();
        if secrets.is_empty() && tokens.values.is_empty() {
            return std::mem::take(text);
        }
        let all_secrets = || secrets.iter().chain(tokens.values.iter());
        let mut safe_end = text.len();
        if !finished {
            let max_len = all_secrets().map(String::len).max().unwrap_or(0);
            safe_end = text
                .char_indices()
                .rev()
                .map(|(index, _)| index)
                .take_while(|index| text.len() - index < max_len)
                .filter(|&index| {
                    let suffix = &text[index..];
                    all_secrets()
                        .any(|secret| secret.len() > suffix.len() && secret.starts_with(suffix))
                })
                .last()
                .unwrap_or(safe_end);
        }
        let mut output = String::new();
        let mut consumed = 0;
        while consumed < safe_end {
            let remaining = &text[consumed..];
            let next = all_secrets()
                .filter_map(|secret| remaining.find(secret).map(|start| (start, secret.len())))
                .filter(|(start, _)| consumed + start < safe_end)
                .min_by_key(|(start, len)| (*start, std::cmp::Reverse(*len)));
            let Some((start, len)) = next else {
                output.push_str(&text[consumed..safe_end]);
                consumed = safe_end;
                break;
            };
            output.push_str(&remaining[..start]);
            output.push_str("[redacted]");
            consumed += start + len;
        }
        text.drain(..consumed);
        output
    }
}

const SENSITIVE_ENV_WORDS: [&str; 9] = [
    "KEY",
    "TOKEN",
    "SECRET",
    "PASS",
    "CREDENTIAL",
    "AUTH",
    "COOKIE",
    "PRIVATE",
    "PROXY",
];

fn remember_secret(secrets: &mut BTreeSet<String>, value: &str) {
    if value.is_empty() {
        return;
    }
    secrets.insert(value.into());
    if let Ok(escaped) = serde_json::to_string(value) {
        secrets.insert(escaped[1..escaped.len() - 1].into());
    }
    let separator = |ch: char| ch.is_whitespace() || ch.is_control();
    if value.chars().any(separator) {
        // Remote error details fold whitespace and control characters before redaction.
        let normalized = value
            .split(separator)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !normalized.is_empty() {
            secrets.insert(normalized);
        }
    }
}

fn specific_secret(value: &str) -> bool {
    let value = value.trim();
    value.chars().take(6).count() == 6
        && !matches!(
            value.to_ascii_lowercase().as_str(),
            "true" | "false" | "default" | "enabled" | "disabled" | "none" | "null"
        )
}

fn rememberable_user_secret(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.chars().take(6).count() < 6 {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "true"
            | "false"
            | "default"
            | "enabled"
            | "disabled"
            | "none"
            | "null"
            | "status"
            | "passed"
            | "failed"
            | "rework"
            | "delivered"
            | "aborted"
            | "running"
            | "pending"
            | "complete"
            | "completed"
            | "standard"
            | "strict"
            | "general"
            | "verify"
            | "verify_passed"
            | "verify_rework"
            | "needs_human"
            | "gap_blocked"
            | "external_blocked"
            | "escalated"
            | "read_only"
            | "workspace"
            | "session"
            | "receipt"
            | "summary"
            | "message"
            | "unknown"
            | "protocol"
            | "engine"
            | "events"
            | "projects"
            | "batches"
            | "diagnostics"
            | "caller"
            | "redacted"
            | "[redacted]"
            | "reason_code"
            | "job_id"
            | "task_id"
            | "batch_id"
            | "session_id"
            | "receipt_id"
            | "report_path"
            | "artifact_version"
            | "brief_version"
            | "execution_cwd"
            | "envelope"
    )
}

fn url_authority(value: &str) -> Option<&str> {
    let (scheme, location) = value.trim().split_once("://")?;
    if !scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"+.-".contains(&ch))
    {
        return None;
    }
    location
        .split(['/', '?', '#'])
        .next()
        .filter(|authority| !authority.is_empty())
}

fn url_credentials(authority: &str) -> Option<&str> {
    let (credentials, host) = authority.rsplit_once('@')?;
    (!credentials.is_empty() && !host.is_empty()).then_some(credentials)
}

fn remember_env_value(secrets: &mut BTreeSet<String>, name: &str, value: &str) {
    if name.eq_ignore_ascii_case("NO_PROXY") {
        return;
    }
    let credentials = url_authority(value).and_then(url_credentials);
    let name = name.to_ascii_uppercase();
    let proxy_address = matches!(
        name.as_str(),
        "HTTP_PROXY" | "HTTPS_PROXY" | "FTP_PROXY" | "ALL_PROXY"
    );
    if credentials.is_some()
        || name == "ANULUS_SESSION_TOKEN"
        || (proxy_address && url_authority(value).is_some())
        || (!proxy_address
            && name != "PROXY_MODE"
            && specific_secret(value)
            && SENSITIVE_ENV_WORDS.iter().any(|word| name.contains(word)))
    {
        remember_secret(secrets, value);
        remember_secret(secrets, value.trim());
    }
    for part in credentials
        .into_iter()
        .flat_map(|value| value.splitn(2, ':'))
    {
        if part.chars().count() >= 4 {
            remember_secret(secrets, part);
        }
        if let Some(decoded) = percent_decode(part).filter(|part| part.chars().count() >= 4) {
            remember_secret(secrets, &decoded);
        }
    }
}

fn percent_decode(value: &str) -> Option<String> {
    let mut bytes = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

fn scrub_opening_meta(
    mut meta: SessionOpeningMeta,
    filter: &RuntimeOutputFilter,
) -> SessionOpeningMeta {
    if let Some(origin) = meta.opened_by.as_mut() {
        origin.host_id = filter.text(std::mem::take(&mut origin.host_id));
        origin.session_id = filter.text(std::mem::take(&mut origin.session_id));
    }
    if let Some(draft) = meta.initial_draft.as_mut() {
        *draft = filter.text(std::mem::take(draft));
    }
    meta
}

fn build_timeouts(config: &Config) -> anulus_agent::Timeouts {
    let mut timeouts = anulus_agent::Timeouts::default();
    if let Some(seconds) = config.first_response_timeout_sec {
        timeouts.first_response = Duration::from_secs(seconds);
    }
    if let Some(seconds) = config.turn_idle_timeout_sec {
        timeouts.turn_idle = Some(Duration::from_secs(seconds));
    }
    if let Some(seconds) = config.turn_timeout_sec {
        timeouts.turn = Some(Duration::from_secs(seconds));
    }
    timeouts
}

pub(super) fn validate_data_dir_isolation(
    data_dir: Option<&Path>,
    config: &Config,
) -> std::result::Result<(), crate::config::ConfigError> {
    let Some(path) = data_dir else {
        return Ok(());
    };
    let canonical_data = resolve_absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let workspaces = std::iter::once(&config.level1)
        .chain(&config.level2)
        .chain(config.level3.iter().map(|entry| &entry.workspace));
    if canonical_data.ancestors().any(|ancestor| {
        let marker = ancestor.join(".git");
        marker.is_file() || marker.join("HEAD").is_file()
    }) || workspaces.into_iter().any(|workspace| {
        let ws = resolve_absolute(&workspace.path).unwrap_or_else(|_| workspace.path.clone());
        canonical_data.starts_with(&ws) || ws.starts_with(&canonical_data)
    }) {
        return Err(crate::config::ConfigError::Workspace(
            "data directory must be outside repositories and configured workspaces".into(),
        ));
    }
    Ok(())
}

struct StateLock(Mutex<State>);

struct StateGuard<'a> {
    guard: Option<std::sync::MutexGuard<'a, State>>,
}

impl StateLock {
    fn new(state: State) -> Self {
        Self(Mutex::new(state))
    }

    fn lock(&self) -> std::sync::LockResult<StateGuard<'_>> {
        match self.0.lock() {
            Ok(guard) => Ok(StateGuard { guard: Some(guard) }),
            Err(poisoned) => Err(std::sync::PoisonError::new(StateGuard {
                guard: Some(poisoned.into_inner()),
            })),
        }
    }

    #[cfg(test)]
    fn try_lock(&self) -> std::sync::TryLockResult<StateGuard<'_>> {
        match self.0.try_lock() {
            Ok(guard) => Ok(StateGuard { guard: Some(guard) }),
            Err(std::sync::TryLockError::WouldBlock) => Err(std::sync::TryLockError::WouldBlock),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Err(
                std::sync::TryLockError::Poisoned(std::sync::PoisonError::new(StateGuard {
                    guard: Some(poisoned.into_inner()),
                })),
            ),
        }
    }
}

impl std::ops::Deref for StateGuard<'_> {
    type Target = State;

    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("state guard alive")
    }
}

impl std::ops::DerefMut for StateGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("state guard alive")
    }
}

impl Drop for StateGuard<'_> {
    fn drop(&mut self) {
        let wakes = match self.guard.take() {
            Some(mut guard) => {
                let wakes = guard.take_wakes();
                drop(guard);
                wakes
            }
            None => WakeList::default(),
        };
        if !std::thread::panicking() {
            wakes.fire();
        }
    }
}

pub struct AnulusHost {
    bus: Option<Bus>,
    state: Arc<StateLock>,
    stopping: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
    history: Option<Arc<HistoryStore>>,
    catalog: Arc<EngineCatalogStore>,
    remote: Option<Arc<crate::daemon::DaemonClient>>,
    remote_job_store: Arc<crate::daemon::remote_jobs::RemoteJobStore>,
    origin_remote_store: Arc<crate::daemon::remote_jobs::OriginRemoteJobStore>,
    peer_federation: Option<Arc<peer_federation::PeerFederation>>,
}

impl AnulusHost {
    /// Attach to the local shared host daemon for `(config_path, options.data_dir)`, spawning it
    /// on demand if absent, or fall back to an in-process local host when `data_dir` is `None`
    /// or `config.host.shared_daemon` is disabled.
    pub fn attach_or_spawn(
        config_path: &Path,
        home_dir: &Path,
        config: Config,
        options: HostOptions,
    ) -> Result<Self> {
        if options.data_dir.is_none() || !config.host.shared_daemon {
            return Self::new(config, options);
        }
        crate::config::validate_inherited_proxy_env(&options.inherited_proxy_env)
            .map_err(|error| HostError::invalid(error.to_string()))?;
        if !identifier(&options.host)
            || !options.mcp_program.is_absolute()
            || !options.skills_root.is_absolute()
        {
            return Err(HostError::invalid(
                "host requires a valid host ID and absolute executable and skills paths",
            ));
        }
        let data_dir = options
            .data_dir
            .as_deref()
            .map(|path| {
                let path = resolve_absolute(path)
                    .map_err(|error| HostError::invalid(format!("data directory: {error}")))?;
                validate_data_dir_isolation(Some(&path), &config)
                    .map_err(|error| HostError::invalid(error.to_string()))?;
                Ok::<_, HostError>(path)
            })
            .transpose()?;
        let output_filter = Arc::new(RuntimeOutputFilter::default());
        output_filter.remember_config(&config);
        output_filter.remember_environment(std::env::vars_os());
        output_filter.remember_environment(options.inherited_proxy_env.clone());
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let remote = crate::daemon::DaemonClient::attach_or_spawn(
            config_path,
            home_dir,
            &config,
            &options,
            stopping.clone(),
            shutdown_requested.clone(),
        )?;
        Self::from_remote_client(
            config,
            data_dir,
            output_filter,
            options,
            stopping,
            shutdown_requested,
            remote,
        )
    }

    /// Attach to an already-running local shared host daemon without spawning one; falls back
    /// to an in-process standalone host when no active daemon is running.
    pub fn attach_existing_or_standalone(
        config_path: &Path,
        home_dir: &Path,
        config: Config,
        options: HostOptions,
    ) -> Result<Self> {
        if options.data_dir.is_none() || !config.host.shared_daemon {
            return Self::new(config, options);
        }
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let Some(remote) = crate::daemon::DaemonClient::attach_existing(
            config_path,
            home_dir,
            &options,
            stopping.clone(),
            shutdown_requested.clone(),
        )?
        else {
            return Self::new(config, options);
        };
        let data_dir = options
            .data_dir
            .as_deref()
            .map(|path| {
                resolve_absolute(path)
                    .map_err(|error| HostError::invalid(format!("data directory: {error}")))
            })
            .transpose()?;
        let output_filter = Arc::new(RuntimeOutputFilter::default());
        output_filter.remember_config(&config);
        output_filter.remember_environment(std::env::vars_os());
        output_filter.remember_environment(options.inherited_proxy_env.clone());
        Self::from_remote_client(
            config,
            data_dir,
            output_filter,
            options,
            stopping,
            shutdown_requested,
            remote,
        )
    }

    fn from_remote_client(
        config: Config,
        data_dir: Option<PathBuf>,
        output_filter: Arc<RuntimeOutputFilter>,
        options: HostOptions,
        stopping: Arc<AtomicBool>,
        shutdown_requested: Arc<AtomicBool>,
        remote: Arc<crate::daemon::DaemonClient>,
    ) -> Result<Self> {
        let timeouts = build_timeouts(&config);
        let catalog = Arc::new(EngineCatalogStore::open(None));
        let supervisor_thread = Arc::new(Mutex::new(None));
        let registry = Arc::new(Registry::default());
        let remote_job_store = Arc::new(
            crate::daemon::remote_jobs::RemoteJobStore::open_with_policy(
                None,
                crate::daemon::remote_jobs::RemoteJobGcPolicy::default(),
            )?,
        );
        let origin_remote_store = Arc::new(crate::daemon::remote_jobs::OriginRemoteJobStore::open(
            None,
        )?);
        let state = Arc::new(StateLock::new(State {
            config,
            data_dir,
            output_filter,
            options,
            registry,
            stopping: stopping.clone(),
            shutdown_requested: shutdown_requested.clone(),
            supervisor_thread,
            bus_address: String::new(),
            locks: WorkspaceLockTable::default(),
            protocols: BTreeMap::new(),
            agent_runtime: Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts)),
            history: None,
            catalog: catalog.clone(),
            discarded_protocols: Vec::new(),
            pending_outcomes: BTreeMap::new(),
            pending_auto_verify: BTreeMap::new(),
            pending_completions: BTreeMap::new(),
            waiting_handoff_turns: BTreeMap::new(),
            pending_acp_continuations: BTreeMap::new(),
            sessions: BTreeMap::new(),
            closing_rollbacks: BTreeMap::new(),
            exited: BTreeMap::new(),
            exited_order: VecDeque::new(),
            killed_sessions: BTreeSet::new(),
            final_observed: BTreeMap::new(),
            exit_retries: BTreeMap::new(),
            jobs: BTreeMap::new(),
            pending_open_sessions: BTreeMap::new(),
            session_opening_meta: BTreeMap::new(),
            remote_job_store: remote_job_store.clone(),
            origin_remote_store: origin_remote_store.clone(),
            hosted_remote_jobs: BTreeMap::new(),
            remote_jobs: BTreeMap::new(),
            remote_sessions: BTreeMap::new(),
            pending_remote_seals: Vec::new(),
            pending_remote_auto_verifies: Vec::new(),
            pending_remote_cancels: Vec::new(),
            pending_verify_worktree_cleanups: Vec::new(),
            background_threads: Vec::new(),
            completed_job_order: VecDeque::new(),
            batches: BTreeMap::new(),
            completed_batch_order: VecDeque::new(),
            receipt_callers: BTreeMap::new(),
            receipts: ReceiptStore::open(None)?,
            diagnostics: BTreeMap::new(),
            ledger_cache: Arc::default(),
            plan_cache: Arc::default(),
            checkout_rollbacks: Vec::new(),
            overview_snapshot: None,
            local_overview_snapshot: None,
            peer_federation: None,
            pending_wakes: WakeList::default(),
        }));
        Ok(Self {
            bus: None,
            state,
            stopping,
            shutdown_requested,
            supervisor: None,
            history: None,
            catalog,
            remote: Some(remote),
            remote_job_store,
            origin_remote_store,
            peer_federation: None,
        })
    }

    /// Attach to a configured remote peer daemon using its SSH bridge or pinned TLS 1.3 transport.
    pub fn attach_peer(peer_id: &str, config: &Config, data_dir: Option<&Path>) -> Result<Self> {
        let remote = crate::daemon::DaemonClient::attach_peer(peer_id, config, data_dir)?;
        let cloned = Config::parse(
            &config.to_raw_toml().map_err(HostError::operation)?,
            config.base_dir(),
            config.home_dir(),
        )
        .map_err(HostError::operation)?;
        let host_id = cloned.effective_host_id("remote").to_owned();
        let options = HostOptions::new(
            host_id,
            PathBuf::from("/usr/bin/false"),
            cloned.home_dir().to_path_buf(),
        );
        let output_filter = Arc::new(RuntimeOutputFilter::default());
        output_filter.remember_config(&cloned);
        output_filter.remember_environment(std::env::vars_os());
        let stopping = remote.stopping.clone();
        let shutdown_requested = remote.shutdown_requested.clone();
        let timeouts = build_timeouts(&cloned);
        let catalog = Arc::new(EngineCatalogStore::open(None));
        let supervisor_thread = Arc::new(Mutex::new(None));
        let registry = Arc::new(Registry::default());
        let remote_job_store = Arc::new(
            crate::daemon::remote_jobs::RemoteJobStore::open_with_policy(
                None,
                crate::daemon::remote_jobs::RemoteJobGcPolicy::default(),
            )?,
        );
        let origin_remote_store = Arc::new(crate::daemon::remote_jobs::OriginRemoteJobStore::open(
            None,
        )?);
        let state = Arc::new(StateLock::new(State {
            config: cloned,
            data_dir: data_dir.map(Path::to_path_buf),
            output_filter,
            options,
            registry,
            stopping: stopping.clone(),
            shutdown_requested: shutdown_requested.clone(),
            supervisor_thread,
            bus_address: String::new(),
            locks: WorkspaceLockTable::default(),
            protocols: BTreeMap::new(),
            agent_runtime: Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts)),
            history: None,
            catalog: catalog.clone(),
            discarded_protocols: Vec::new(),
            pending_outcomes: BTreeMap::new(),
            pending_auto_verify: BTreeMap::new(),
            pending_completions: BTreeMap::new(),
            waiting_handoff_turns: BTreeMap::new(),
            pending_acp_continuations: BTreeMap::new(),
            sessions: BTreeMap::new(),
            closing_rollbacks: BTreeMap::new(),
            exited: BTreeMap::new(),
            exited_order: VecDeque::new(),
            killed_sessions: BTreeSet::new(),
            final_observed: BTreeMap::new(),
            exit_retries: BTreeMap::new(),
            jobs: BTreeMap::new(),
            pending_open_sessions: BTreeMap::new(),
            session_opening_meta: BTreeMap::new(),
            remote_job_store: remote_job_store.clone(),
            origin_remote_store: origin_remote_store.clone(),
            hosted_remote_jobs: BTreeMap::new(),
            remote_jobs: BTreeMap::new(),
            remote_sessions: BTreeMap::new(),
            pending_remote_seals: Vec::new(),
            pending_remote_auto_verifies: Vec::new(),
            pending_remote_cancels: Vec::new(),
            pending_verify_worktree_cleanups: Vec::new(),
            background_threads: Vec::new(),
            completed_job_order: VecDeque::new(),
            batches: BTreeMap::new(),
            completed_batch_order: VecDeque::new(),
            receipt_callers: BTreeMap::new(),
            receipts: ReceiptStore::open(None)?,
            diagnostics: BTreeMap::new(),
            ledger_cache: Arc::default(),
            plan_cache: Arc::default(),
            checkout_rollbacks: Vec::new(),
            overview_snapshot: None,
            local_overview_snapshot: None,
            peer_federation: None,
            pending_wakes: WakeList::default(),
        }));
        Ok(Self {
            bus: None,
            state,
            stopping,
            shutdown_requested,
            supervisor: None,
            history: None,
            catalog,
            remote: Some(remote),
            remote_job_store,
            origin_remote_store,
            peer_federation: None,
        })
    }

    pub fn hello(&self) -> Result<crate::daemon::HostHello> {
        if let Some(remote) = &self.remote {
            return remote.hello();
        }
        self.local_hello(false)
    }

    pub fn pair_client(&self, label: &str) -> Result<crate::daemon::PairingBundle> {
        if let Some(remote) = &self.remote {
            return remote.pair_client(label);
        }
        Err(HostError::invalid(
            "pairing requires a running shared daemon with TLS enabled",
        ))
    }

    pub fn revoke_paired_client(&self, client_id: &str) -> Result<bool> {
        if let Some(remote) = &self.remote {
            return remote.revoke_paired_client(client_id);
        }
        let data_dir = self
            .state
            .lock()
            .unwrap()
            .data_dir
            .clone()
            .ok_or_else(|| HostError::invalid("shared daemon requires data_dir"))?;
        crate::daemon::revoke_paired_client(&data_dir, client_id).map_err(HostError::operation)
    }

    pub fn list_paired_clients(&self) -> Result<Vec<crate::daemon::PairedClientInfo>> {
        if let Some(remote) = &self.remote {
            return remote.list_paired_clients();
        }
        let data_dir = self
            .state
            .lock()
            .unwrap()
            .data_dir
            .clone()
            .ok_or_else(|| HostError::invalid("shared daemon requires data_dir"))?;
        crate::daemon::list_paired_clients(&data_dir).map_err(HostError::operation)
    }

    pub(crate) fn local_hello(&self, tls_enabled: bool) -> Result<crate::daemon::HostHello> {
        let state = self.state.lock().unwrap();
        let mut capabilities = vec![
            "remote_fs_read".to_owned(),
            "open_l2_interactive".to_owned(),
            "federated_dispatch_verify".to_owned(),
            "federated_dispatch_l3".to_owned(),
            crate::daemon::CAPABILITY_FEDERATION_OVERVIEW.to_owned(),
        ];
        if tls_enabled {
            capabilities.push("tls_transport".to_owned());
        }
        let workspaces = std::iter::once(state.config.level1.id.clone())
            .chain(state.config.level2.iter().map(|entry| entry.id.clone()))
            .collect();
        let repos = state
            .config
            .level3
            .iter()
            .map(|entry| entry.workspace.id.clone())
            .collect();
        Ok(crate::daemon::HostHello {
            protocol_version: 1,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            host_id: state
                .config
                .effective_host_id(&state.options.host)
                .to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            capabilities,
            workspaces,
            repos,
        })
    }

    fn peer_client(&self, peer_id: &str) -> Result<Arc<crate::daemon::DaemonClient>> {
        if let Some(federation) = &self.peer_federation
            && let Some(client) = federation.cached_client(peer_id)
        {
            return Ok(client);
        }
        let (transport, home_dir) = {
            let state = self.state.lock().unwrap();
            let transport = crate::daemon::DaemonTransport::from_peer(
                peer_id,
                &state.config,
                state.data_dir.as_deref(),
            )?;
            (transport, state.config.home_dir().to_path_buf())
        };
        let client = crate::daemon::DaemonClient::attach_transport(transport, home_dir, false)?;
        if let Some(federation) = &self.peer_federation {
            return Ok(federation.install_or_get_client(peer_id, client));
        }
        Ok(client)
    }

    fn remote_proxy_fs_target(&self, session_id: &str) -> Option<RemoteProxyFsTarget> {
        let state = self.state.lock().unwrap();
        let proxy = state.remote_sessions.get(session_id)?;
        let peer_id = state
            .remote_jobs
            .get(&proxy.job_id)
            .map(|job| job.peer_id.clone());
        Some(RemoteProxyFsTarget {
            peer_id,
            remote_session_id: proxy.remote_session_id.clone(),
            transport: proxy.transport.clone(),
            home_dir: proxy.home_dir.clone(),
            filter: state.output_filter.clone(),
        })
    }

    pub fn list_session_dir(
        &self,
        session_id: &str,
        rel_path: &str,
        max_entries: usize,
    ) -> Result<crate::daemon::RemoteDirListing> {
        if let Some(remote) = &self.remote {
            return remote.list_session_dir(session_id, rel_path, max_entries);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            let client = self.peer_client(peer_id)?;
            let mut listing = client.list_session_dir(raw_id, rel_path, max_entries)?;
            listing.session_id = session_id.to_owned();
            return Ok(listing);
        }
        if let Some(target) = self.remote_proxy_fs_target(session_id) {
            let remote_sid = target
                .remote_session_id
                .ok_or_else(|| HostError::operation("remote session is still starting"))?;
            let cached = target.peer_id.as_deref().and_then(|pid| {
                self.peer_federation
                    .as_ref()
                    .and_then(|fed| fed.cached_client(pid))
            });
            let (client, transient) = match cached {
                Some(client) => (client, false),
                None => (
                    crate::daemon::DaemonClient::attach_transport(
                        target.transport,
                        target.home_dir,
                        false,
                    )?,
                    true,
                ),
            };
            let result = client.list_session_dir(&remote_sid, rel_path, max_entries);
            if transient {
                client.detach();
            }
            let mut listing = result?;
            listing.session_id = session_id.to_owned();
            return Ok(listing);
        }
        let root = {
            let state = self.state.lock().unwrap();
            state
                .sessions
                .get(session_id)
                .map(|session| session.cwd.clone())
                .or_else(|| {
                    state
                        .exited
                        .get(session_id)
                        .map(|entry| entry.overview.cwd.clone())
                })
                .ok_or_else(|| HostError::invalid("unknown session"))?
        };
        crate::daemon::remote_fs::list_dir(session_id, &root, rel_path, max_entries)
    }

    pub fn read_session_file(
        &self,
        session_id: &str,
        rel_path: &str,
        max_bytes: usize,
    ) -> Result<crate::daemon::RemoteFileContent> {
        if let Some(remote) = &self.remote {
            return remote.read_session_file(session_id, rel_path, max_bytes);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            let client = self.peer_client(peer_id)?;
            let mut content = client.read_session_file(raw_id, rel_path, max_bytes)?;
            content.session_id = session_id.to_owned();
            if let Some(text) = content.content.take() {
                content.content = Some(self.runtime_output_filter().text(text));
            }
            return Ok(content);
        }
        if let Some(target) = self.remote_proxy_fs_target(session_id) {
            let remote_sid = target
                .remote_session_id
                .ok_or_else(|| HostError::operation("remote session is still starting"))?;
            let cached = target.peer_id.as_deref().and_then(|pid| {
                self.peer_federation
                    .as_ref()
                    .and_then(|fed| fed.cached_client(pid))
            });
            let (client, transient) = match cached {
                Some(client) => (client, false),
                None => (
                    crate::daemon::DaemonClient::attach_transport(
                        target.transport,
                        target.home_dir,
                        false,
                    )?,
                    true,
                ),
            };
            let result = client.read_session_file(&remote_sid, rel_path, max_bytes);
            if transient {
                client.detach();
            }
            let mut content = result?;
            content.session_id = session_id.to_owned();
            if let Some(text) = content.content.take() {
                content.content = Some(target.filter.text(text));
            }
            return Ok(content);
        }
        let (root, filter) = {
            let state = self.state.lock().unwrap();
            let root = state
                .sessions
                .get(session_id)
                .map(|session| session.cwd.clone())
                .or_else(|| {
                    state
                        .exited
                        .get(session_id)
                        .map(|entry| entry.overview.cwd.clone())
                })
                .ok_or_else(|| HostError::invalid("unknown session"))?;
            (root, state.output_filter.clone())
        };
        let mut content =
            crate::daemon::remote_fs::read_file(session_id, &root, rel_path, max_bytes)?;
        if let Some(text) = content.content.take() {
            content.content = Some(filter.text(text));
        }
        Ok(content)
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Returns `true` when attached to a remote SSH/TLS peer daemon rather than a local host or
    /// local shared daemon socket.
    pub fn is_remote_peer(&self) -> bool {
        self.remote
            .as_deref()
            .is_some_and(crate::daemon::DaemonClient::is_remote_peer)
    }

    /// Returns the configured peer ID when attached to a remote peer daemon.
    pub fn remote_peer_id(&self) -> Option<&str> {
        self.remote
            .as_deref()
            .and_then(crate::daemon::DaemonClient::remote_peer_id)
    }

    pub(super) fn reject_remote_peer(&self, operation: &str) -> Result<()> {
        if self.is_remote_peer() {
            return Err(HostError::invalid(format!(
                "{operation} is not available in remote peer thin-client mode"
            )));
        }
        Ok(())
    }

    /// Return the effective host ID for this host (respecting `[host].id` over the fallback).
    pub fn effective_host_id(&self) -> String {
        if let Some(remote) = &self.remote
            && let Ok(hello) = remote.hello()
        {
            return hello.host_id;
        }
        let state = self.state.lock().unwrap();
        state
            .config
            .effective_host_id(&state.options.host)
            .to_owned()
    }

    /// Gracefully stop the connected shared daemon process (or request shutdown for a local host).
    pub fn shutdown_shared_daemon(&self) -> Result<()> {
        self.reject_remote_peer("shutdown_shared_daemon")?;
        if let Some(remote) = &self.remote {
            remote.shutdown_daemon()
        } else {
            self.request_session_shutdown();
            Ok(())
        }
    }

    pub(crate) fn gc_remote_jobs(&self) -> usize {
        if self.remote.is_some() {
            return 0;
        }
        remote_dispatch::gc_remote_jobs_for_state(&self.state, &self.remote_job_store)
    }

    pub(crate) fn active_session_count(&self) -> usize {
        let state = self.state.lock().unwrap();
        state.protocols.len() + state.remote_sessions.len()
    }

    pub(crate) fn has_retained_abnormal_exits(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .exited
            .values()
            .any(|entry| !entry.clean_exit)
    }

    pub fn new(config: Config, options: HostOptions) -> Result<Self> {
        structured::sweep_orphan_job_temp_dirs(&std::env::temp_dir());
        crate::config::validate_inherited_proxy_env(&options.inherited_proxy_env)
            .map_err(|error| HostError::invalid(error.to_string()))?;
        if !identifier(&options.host)
            || !options.mcp_program.is_absolute()
            || !options.skills_root.is_absolute()
        {
            return Err(HostError::invalid(
                "host requires a valid host ID and absolute executable and skills paths",
            ));
        }
        let data_dir = options
            .data_dir
            .as_deref()
            .map(|path| {
                let path = resolve_absolute(path)
                    .map_err(|error| HostError::invalid(format!("data directory: {error}")))?;
                validate_data_dir_isolation(Some(&path), &config)
                    .map_err(|error| HostError::invalid(error.to_string()))?;
                Ok::<_, HostError>(path)
            })
            .transpose()?;
        let history = data_dir
            .clone()
            .map(HistoryStore::open)
            .transpose()?
            .map(Arc::new);
        let initial_diagnostics = history
            .as_ref()
            .map(|store| store.take_startup_diagnostics())
            .unwrap_or_default();
        let catalog = Arc::new(EngineCatalogStore::open(data_dir.as_deref()));
        let receipts = ReceiptStore::open(data_dir.as_deref())?;
        let registry = Arc::new(Registry::default());
        let output_filter = Arc::new(RuntimeOutputFilter::default());
        output_filter.remember_config(&config);
        output_filter.remember_environment(std::env::vars_os());
        output_filter.remember_environment(options.inherited_proxy_env.clone());
        let timeouts = build_timeouts(&config);
        let stopping = Arc::new(AtomicBool::new(false));
        let shutdown_requested = Arc::new(AtomicBool::new(false));
        let supervisor_thread = Arc::new(Mutex::new(None));
        let remote_job_store = Arc::new(
            crate::daemon::remote_jobs::RemoteJobStore::open_with_policy(
                data_dir.as_deref(),
                options.remote_job_gc_policy,
            )?,
        );
        let origin_remote_store = Arc::new(crate::daemon::remote_jobs::OriginRemoteJobStore::open(
            data_dir.as_deref(),
        )?);
        let peer_federation = Some(peer_federation::PeerFederation::new(
            &config,
            data_dir.as_deref(),
            output_filter.clone(),
        ));
        let state = Arc::new(StateLock::new(State {
            config,
            data_dir,
            output_filter,
            options,
            registry: registry.clone(),
            stopping: stopping.clone(),
            shutdown_requested: shutdown_requested.clone(),
            supervisor_thread: supervisor_thread.clone(),
            bus_address: String::new(),
            locks: WorkspaceLockTable::default(),
            protocols: BTreeMap::new(),
            agent_runtime: Arc::new(anulus_agent::AgentRuntime::new().with_timeouts(timeouts)),
            history: history.clone(),
            catalog: catalog.clone(),
            discarded_protocols: Vec::new(),
            pending_outcomes: BTreeMap::new(),
            pending_auto_verify: BTreeMap::new(),
            pending_completions: BTreeMap::new(),
            waiting_handoff_turns: BTreeMap::new(),
            pending_acp_continuations: BTreeMap::new(),
            sessions: BTreeMap::new(),
            closing_rollbacks: BTreeMap::new(),
            exited: BTreeMap::new(),
            exited_order: VecDeque::new(),
            killed_sessions: BTreeSet::new(),
            final_observed: BTreeMap::new(),
            exit_retries: BTreeMap::new(),
            jobs: BTreeMap::new(),
            pending_open_sessions: BTreeMap::new(),
            session_opening_meta: BTreeMap::new(),
            remote_job_store: remote_job_store.clone(),
            origin_remote_store: origin_remote_store.clone(),
            hosted_remote_jobs: BTreeMap::new(),
            remote_jobs: BTreeMap::new(),
            remote_sessions: BTreeMap::new(),
            pending_remote_seals: Vec::new(),
            pending_remote_auto_verifies: Vec::new(),
            pending_remote_cancels: Vec::new(),
            pending_verify_worktree_cleanups: Vec::new(),
            background_threads: Vec::new(),
            completed_job_order: VecDeque::new(),
            batches: BTreeMap::new(),
            completed_batch_order: VecDeque::new(),
            receipt_callers: BTreeMap::new(),
            receipts,
            diagnostics: initial_diagnostics,
            ledger_cache: Arc::default(),
            plan_cache: Arc::default(),
            checkout_rollbacks: Vec::new(),
            overview_snapshot: None,
            local_overview_snapshot: None,
            peer_federation: peer_federation.clone(),
            pending_wakes: WakeList::default(),
        }));
        let weak = Arc::downgrade(&state);
        let bus = Bus::start(registry, move |identity, tool, args| {
            weak.upgrade().map_or_else(unauthorized, |state| {
                State::call(&state, &identity, tool, args)
            })
        })
        .map_err(HostError::operation)?;
        state.lock().unwrap().bus_address = bus.address();
        let stop_signal = stopping.clone();
        let managed = state.clone();
        let gc_store = remote_job_store.clone();
        let supervisor = thread::Builder::new()
            .name("anulus-supervisor".into())
            .spawn(move || {
                while !stop_signal.load(Ordering::Acquire) {
                    let (
                        rollbacks,
                        verify_cleanups,
                        remote_seals,
                        remote_auto_verifies,
                        remote_cancels,
                        path_env,
                        idle,
                    ) = {
                        let mut state = managed.lock().unwrap();
                        state.tick();
                        let rollbacks = std::mem::take(&mut state.checkout_rollbacks);
                        let verify_cleanups =
                            std::mem::take(&mut state.pending_verify_worktree_cleanups);
                        let remote_seals = std::mem::take(&mut state.pending_remote_seals);
                        let remote_auto_verifies =
                            std::mem::take(&mut state.pending_remote_auto_verifies);
                        let remote_cancels = std::mem::take(&mut state.pending_remote_cancels);
                        let idle = rollbacks.is_empty()
                            && verify_cleanups.is_empty()
                            && remote_seals.is_empty()
                            && remote_auto_verifies.is_empty()
                            && remote_cancels.is_empty()
                            && !state.has_pending_supervisor_work();
                        (
                            rollbacks,
                            verify_cleanups,
                            remote_seals,
                            remote_auto_verifies,
                            remote_cancels,
                            state.options.path_env.clone(),
                            idle,
                        )
                    };
                    if !rollbacks.is_empty() {
                        let mut completed = Vec::with_capacity(rollbacks.len());
                        for pending in rollbacks {
                            git::rollback_isolated_worktree(path_env.as_deref(), &pending.created);
                            completed.push(pending);
                        }
                        let mut state = managed.lock().unwrap();
                        for pending in completed {
                            state.finish_rollback(pending);
                        }
                    }
                    for wt in verify_cleanups {
                        git::cleanup_remote_worktree(
                            path_env.as_deref(),
                            &wt.repo_root,
                            &wt.worktree_dir,
                            wt.branch.as_deref(),
                            wt.incoming_ref.as_deref(),
                        );
                    }
                    for seal in remote_seals {
                        let seal_state = managed.clone();
                        let name =
                            format!("anulus-seal-{}", &seal.job_id[..seal.job_id.len().min(12)]);
                        if let Ok(handle) = thread::Builder::new()
                            .name(name)
                            .spawn(move || remote_dispatch::run_hosted_seal(seal_state, seal))
                        {
                            managed.lock().unwrap().background_threads.push(handle);
                        }
                    }
                    for rv in remote_auto_verifies {
                        let rv_state = managed.clone();
                        let name = format!(
                            "anulus-rverify-{}",
                            &rv.parent_job_id[..rv.parent_job_id.len().min(10)]
                        );
                        if let Ok(handle) = thread::Builder::new().name(name).spawn(move || {
                            remote_dispatch::run_local_to_remote_auto_verify(rv_state, rv);
                        }) {
                            managed.lock().unwrap().background_threads.push(handle);
                        }
                    }
                    for rc in remote_cancels {
                        let rc_state = managed.clone();
                        let name =
                            format!("anulus-rcancel-{}", &rc.job_id[..rc.job_id.len().min(10)]);
                        if let Ok(handle) = thread::Builder::new().name(name).spawn(move || {
                            remote_dispatch::run_remote_cancel_and_ack(rc_state, rc);
                        }) {
                            managed.lock().unwrap().background_threads.push(handle);
                        }
                    }
                    remote_dispatch::gc_remote_jobs_for_state(&managed, &gc_store);
                    thread::park_timeout(if idle { SUPERVISOR_IDLE_TICK } else { TICK });
                }
            })
            .map_err(HostError::operation)?;
        *supervisor_thread.lock().unwrap() = Some(supervisor.thread().clone());
        remote_dispatch::recover_origin_remote_jobs(&state);
        Ok(Self {
            bus: Some(bus),
            state,
            stopping,
            shutdown_requested,
            supervisor: Some(supervisor),
            history,
            catalog,
            remote: None,
            remote_job_store,
            origin_remote_store,
            peer_federation,
        })
    }

    pub fn runtime_output_filter(&self) -> Arc<RuntimeOutputFilter> {
        let state = self.state.lock().unwrap();
        state.output_filter.remember_config(&state.config);
        state.output_filter.clone()
    }

    pub fn bus_address(&self) -> String {
        if let Some(remote) = &self.remote {
            return remote.bus_address();
        }
        self.bus.as_ref().expect("host owns its bus").address()
    }

    pub fn open_session(&self, request: SessionRequest) -> Result<String> {
        self.open_session_with_opening(request, None)
    }

    pub(crate) fn open_session_with_opening(
        &self,
        request: SessionRequest,
        opening: Option<SessionOpeningMeta>,
    ) -> Result<String> {
        if let Some(remote) = &self.remote {
            let (opened_by, initial_draft) = opening
                .map(|meta| (meta.opened_by, meta.initial_draft))
                .unwrap_or((None, None));
            return remote.open_session_with_opening(request, opened_by, initial_draft);
        }
        let has_local = self
            .state
            .lock()
            .unwrap()
            .has_local_workspace(request.role, &request.workspace);
        if !has_local
            && let Some(federation) = &self.peer_federation
            && let Some(peer_id) =
                federation.first_online_peer_for_workspace(request.role, &request.workspace)
        {
            return self.open_session_on_peer_with_opening(&peer_id, request, opening);
        }
        self.open_or_resume(request, None, None, opening)
    }

    pub(crate) fn open_session_local_with_opening(
        &self,
        request: SessionRequest,
        opening: Option<SessionOpeningMeta>,
    ) -> Result<String> {
        if let Some(remote) = &self.remote {
            let (opened_by, initial_draft) = opening
                .map(|meta| (meta.opened_by, meta.initial_draft))
                .unwrap_or((None, None));
            return remote.open_session_with_opening(request, opened_by, initial_draft);
        }
        self.open_or_resume(request, None, None, opening)
    }

    /// Open a new session on a configured remote peer, immediately refresh its federated snapshot,
    /// and return the unified namespaced session ID (`peer:<peer_id>:<raw_session_id>`).
    pub fn open_session_on_peer(&self, peer_id: &str, request: SessionRequest) -> Result<String> {
        self.open_session_on_peer_with_opening(peer_id, request, None)
    }

    fn open_session_on_peer_with_opening(
        &self,
        peer_id: &str,
        request: SessionRequest,
        opening: Option<SessionOpeningMeta>,
    ) -> Result<String> {
        if let Some(remote) = &self.remote {
            return remote.open_session_on_peer(peer_id, request);
        }
        let client = self.peer_client(peer_id)?;
        let (opened_by, initial_draft) = opening
            .map(|meta| (meta.opened_by, meta.initial_draft))
            .unwrap_or((None, None));
        let raw_session_id = client.open_session_with_opening(request, opened_by, initial_draft)?;
        if parse_peer_session_id(&raw_session_id).is_some() {
            return Err(HostError::operation(
                "remote peer returned a nested peer session ID",
            ));
        }
        if let Some(federation) = &self.peer_federation {
            federation.refresh_peer_with_client(peer_id, &client);
        }
        Ok(format_peer_session_id(peer_id, &raw_session_id))
    }

    pub fn resume_session(
        &self,
        request: SessionRequest,
        external_id: anulus_agent::EngineSessionId,
    ) -> Result<String> {
        if let Some(remote) = &self.remote {
            return remote.resume_session(request, external_id);
        }
        if external_id.0.trim().is_empty() {
            return Err(HostError::invalid("external session ID must not be blank"));
        }
        self.open_or_resume(request, Some(external_id), None, None)
    }

    pub(crate) fn list_local_session_history(
        &self,
        workspace: Option<&str>,
    ) -> Result<Vec<SessionHistoryEntry>> {
        let filter = self.runtime_output_filter();
        let mut entries = self
            .history
            .as_ref()
            .map_or_else(Vec::new, |history| history.list(workspace));
        for entry in &mut entries {
            filter.scrub_history(entry);
        }
        Ok(entries)
    }

    pub fn list_session_history(
        &self,
        workspace: Option<&str>,
    ) -> Result<Vec<SessionHistoryEntry>> {
        if let Some(remote) = &self.remote {
            return remote.list_session_history(workspace);
        }
        let filter = self.runtime_output_filter();
        let mut entries = self.list_local_session_history(workspace)?;
        let local_job_ids: BTreeSet<String> = entries
            .iter()
            .filter_map(|entry| entry.job_id.clone())
            .collect();
        if let Some(federation) = &self.peer_federation {
            for (peer_id, client) in federation.online_peer_clients() {
                let Ok(remote_entries) = client
                    .list_local_session_history_with_timeout(workspace, PEER_HISTORY_RPC_TIMEOUT)
                else {
                    continue;
                };
                for mut remote_entry in remote_entries {
                    if parse_peer_session_id(&remote_entry.session_id).is_some() {
                        continue;
                    }
                    if remote_entry
                        .job_id
                        .as_deref()
                        .is_some_and(|job_id| local_job_ids.contains(job_id))
                    {
                        continue;
                    }
                    remote_entry.session_id =
                        format_peer_session_id(&peer_id, &remote_entry.session_id);
                    filter.scrub_history(&mut remote_entry);
                    entries.push(remote_entry);
                }
            }
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at_ms));
        Ok(entries)
    }

    /// Return persisted opening metadata (`opened_by`, `initial_draft`) for a session opened
    /// via `anulus_open_session`. Supports local sessions, shared daemon, and `peer:<id>:<raw>`.
    pub fn session_opening_meta(&self, session_id: &str) -> Option<SessionOpeningMeta> {
        if let Some(remote) = &self.remote {
            return remote.session_opening_meta(session_id);
        }
        let filter = self.runtime_output_filter();
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)
                .ok()?
                .session_opening_meta(raw_id)
                .map(|meta| scrub_opening_meta(meta, &filter));
        }
        let in_memory = self
            .state
            .lock()
            .unwrap()
            .session_opening_meta
            .get(session_id)
            .cloned();
        let meta = in_memory.or_else(|| {
            self.history
                .as_ref()
                .and_then(|history| history.get_opening_meta(session_id))
        })?;
        Some(scrub_opening_meta(meta, &filter))
    }

    /// Return any unsubmitted initial draft preserved for a session opened with `auto_submit = false`.
    pub fn session_initial_draft(&self, session_id: &str) -> Option<String> {
        self.session_opening_meta(session_id)
            .and_then(|meta| meta.initial_draft)
    }

    /// Return the `opened_by` origin metadata for a session created via `anulus_open_session`.
    pub fn session_opened_by(&self, session_id: &str) -> Option<SessionOrigin> {
        self.session_opening_meta(session_id)
            .and_then(|meta| meta.opened_by)
    }

    pub fn save_session_transcript(&self, session_id: &str, json: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.save_session_transcript(session_id, json);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .save_session_transcript(raw_id, json);
        }
        self.history.as_ref().map_or(Ok(()), |history| {
            history.save_transcript(session_id, json, &self.runtime_output_filter())
        })
    }

    pub fn save_session_transcript_bounded(&self, session_id: &str, json: &str) -> Result<bool> {
        if let Some(remote) = &self.remote {
            return remote.save_session_transcript_bounded(session_id, json);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .save_session_transcript_bounded(raw_id, json);
        }
        self.history.as_ref().map_or(Ok(false), |history| {
            history.save_transcript_bounded(session_id, json, &self.runtime_output_filter())
        })
    }

    pub fn load_session_transcript(&self, session_id: &str) -> Result<Option<String>> {
        if let Some(remote) = &self.remote {
            return remote.load_session_transcript(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .load_session_transcript(raw_id)?
                .map(|json| self.runtime_output_filter().scrub_json(&json))
                .transpose();
        }
        let Some(history) = &self.history else {
            return Ok(None);
        };
        history
            .load_transcript(session_id)?
            .map(|json| self.runtime_output_filter().scrub_json(&json))
            .transpose()
    }

    pub fn update_session_title(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<SessionHistoryEntry> {
        if let Some(remote) = &self.remote {
            return remote.update_session_title(session_id, title);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            let client = self.peer_client(peer_id)?;
            let filter = self.runtime_output_filter();
            let mut entry = client.update_session_title(raw_id, &filter.text(title.into()))?;
            filter.scrub_history(&mut entry);
            entry.session_id = session_id.to_owned();
            if let Some(federation) = &self.peer_federation {
                federation.refresh_peer_with_client(peer_id, &client);
            }
            return Ok(entry);
        }
        let filter = self.runtime_output_filter();
        let mut entry = self
            .history
            .as_ref()
            .ok_or_else(|| HostError::invalid("session history is disabled"))?
            .update_title(session_id, &filter.text(title.into()))?;
        filter.scrub_history(&mut entry);
        let updated_title = overview::history_title(&entry, &filter);
        if let Some(exited) = self.state.lock().unwrap().exited.get_mut(session_id) {
            exited.overview.title = updated_title;
        }
        Ok(entry)
    }

    pub fn resume_history_session(
        &self,
        history_session_id: &str,
        request: SessionRequest,
    ) -> Result<String> {
        if let Some(remote) = &self.remote {
            return remote.resume_history_session(history_session_id, request);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(history_session_id) {
            let client = self.peer_client(peer_id)?;
            let resumed_raw = client.resume_history_session(raw_id, request)?;
            if let Some(federation) = &self.peer_federation {
                federation.refresh_peer_with_client(peer_id, &client);
            }
            let namespaced = if parse_peer_session_id(&resumed_raw).is_some() {
                resumed_raw
            } else {
                format_peer_session_id(peer_id, &resumed_raw)
            };
            return Ok(namespaced);
        }
        self.open_or_resume(request, None, Some(history_session_id), None)
    }

    fn open_or_resume(
        &self,
        request: SessionRequest,
        mut external_id: Option<anulus_agent::EngineSessionId>,
        history_id: Option<&str>,
        opening: Option<SessionOpeningMeta>,
    ) -> Result<String> {
        let mut state = self.state.lock().unwrap();
        let cwd = match request.role {
            Role::L1 if request.workspace == state.config.level1.id => {
                state.config.level1.path.clone()
            }
            Role::L2Interactive | Role::L2Handoff => state
                .config
                .level2
                .iter()
                .find(|workspace| workspace.id == request.workspace)
                .ok_or_else(|| HostError::invalid("unknown level2 workspace"))?
                .path
                .clone(),
            Role::L3 | Role::Verify => state
                .config
                .level3
                .iter()
                .find(|entry| entry.workspace.id == request.workspace)
                .ok_or_else(|| HostError::invalid("unknown level3 workspace"))?
                .workspace
                .path
                .clone(),
            _ => {
                return Err(HostError::invalid(
                    "workspace does not match the session role",
                ));
            }
        };
        let stack = select_l3_candidate(
            &state.config,
            &request.profile,
            Some(&request.stack_override),
            request.model_override.as_deref(),
        )
        .map_err(HostError::operation)?;
        let id = if let Some(id) = history_id {
            let store = self
                .history
                .as_ref()
                .ok_or_else(|| HostError::invalid("session history is disabled"))?;
            let entry = store.get(id)?;
            if entry.status == HistorySessionStatus::Running || state.sessions.contains_key(id) {
                return Err(HostError::invalid("history session is already running"));
            }
            if entry.workspace != request.workspace
                || entry.role != request.role
                || entry.engine != stack.engine
                || entry.adapter != state.config.effective_protocol(&stack.engine)
            {
                return Err(HostError::invalid(
                    "resume requires the saved workspace, role and engine",
                ));
            }
            let external = usable_id(&entry)
                .ok_or_else(|| HostError::invalid("history session has no external session ID"))?;
            external_id = Some(anulus_agent::EngineSessionId(external.into()));
            id.to_owned()
        } else {
            new_id("sess")?
        };
        let chain = vec![request.workspace.clone()];
        let label = normalize_label(request.label);
        state.spawn(SessionLaunch {
            id: &id,
            role: request.role,
            workspace: &request.workspace,
            cwd: &cwd,
            stack: &stack,
            proxy_override: &request.proxy_override,
            chain: &chain,
            job: None,
            label: label.as_deref(),
            external_id: external_id.as_ref(),
            permission_mode: request.permission_mode,
            reuse_history: history_id.is_some(),
        })?;
        if let Some(meta) = opening {
            state.record_session_opening_meta(&id, meta);
        }
        if history_id.is_some() {
            state.exited.remove(&id);
            state.exited_order.retain(|old| old != &id);
            state.diagnostics.remove(&id);
            state.killed_sessions.remove(&id);
        }
        state.activate_protocol(&id);
        Ok(id)
    }

    pub fn submit_turn(&self, session_id: &str, text: String) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.submit_turn(session_id, text);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self.peer_client(peer_id)?.submit_turn(raw_id, text);
        }
        self.state
            .lock()
            .unwrap()
            .submit_user_turn(session_id, text)
    }

    pub fn set_inherited_proxy_env(&self, env: BTreeMap<String, String>) -> Result<()> {
        self.reject_remote_peer("set_inherited_proxy_env")?;
        if let Some(remote) = &self.remote {
            let os_env: BTreeMap<OsString, OsString> = env
                .iter()
                .map(|(key, value)| (OsString::from(key), OsString::from(value)))
                .collect();
            crate::config::validate_inherited_proxy_env(&os_env)
                .map_err(|error| HostError::invalid(error.to_string()))?;
            self.runtime_output_filter()
                .remember_environment(os_env.clone());
            self.state.lock().unwrap().options.inherited_proxy_env = os_env;
            return remote.set_inherited_proxy_env(env);
        }
        let env = env
            .into_iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value)))
            .collect();
        crate::config::validate_inherited_proxy_env(&env)
            .map_err(|error| HostError::invalid(error.to_string()))?;
        self.runtime_output_filter()
            .remember_environment(env.clone());
        self.state.lock().unwrap().options.inherited_proxy_env = env;
        Ok(())
    }

    pub fn cancel_queued_turn(&self, session_id: &str, queued_id: u64) -> Result<Option<String>> {
        if let Some(remote) = &self.remote {
            return remote.cancel_queued_turn(session_id, queued_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .cancel_queued_turn(raw_id, queued_id);
        }
        let mut state = self.state.lock().unwrap();
        if let Some(session) = state.protocols.get(session_id) {
            let Some((text, wakes)) = session.cancel_queued_turn_deferred(queued_id) else {
                return Ok(None);
            };
            state.defer_wakes(wakes);
            return Ok(Some(text));
        }
        if state.exited.contains_key(session_id) {
            return Ok(None);
        }
        Err(HostError::invalid("unknown protocol session"))
    }

    pub fn set_session_model(&self, session_id: &str, model_id: String) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.set_session_model(session_id, model_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .set_session_model(raw_id, model_id);
        }
        self.change_session(session_id, SessionChange::Model(model_id))
    }

    pub fn set_session_thought_level(&self, session_id: &str, level_id: String) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.set_session_thought_level(session_id, level_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .set_session_thought_level(raw_id, level_id);
        }
        self.change_session(session_id, SessionChange::ThoughtLevel(level_id))
    }

    pub fn set_session_permission_mode(
        &self,
        session_id: &str,
        mode: ProtocolPermissionMode,
    ) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.set_session_permission_mode(session_id, mode);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .set_session_permission_mode(raw_id, mode);
        }
        self.change_session(session_id, SessionChange::PermissionMode(mode.into()))
    }

    fn change_session(&self, id: &str, change: SessionChange) -> Result<()> {
        let reply = self
            .state
            .lock()
            .unwrap()
            .protocol_session(id)?
            .change_session(change)?;
        reply
            .recv()
            .map_err(HostError::operation)?
            .map_err(|mut error| {
                self.runtime_output_filter().redact_error(&mut error);
                HostError::operation(error)
            })
    }

    pub fn session_controls(&self, session_id: &str) -> Option<anulus_agent::SessionControls> {
        if let Some(remote) = &self.remote {
            return remote.session_controls(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self.peer_client(peer_id).ok()?.session_controls(raw_id);
        }
        self.session_protocol(session_id)
            .map(|overview| overview.controls)
    }

    pub fn session_replayed_entries(&self, session_id: &str) -> Vec<anulus_agent::ReplayedEntry> {
        if let Some(remote) = &self.remote {
            return remote.session_replayed_entries(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self.peer_client(peer_id).map_or_else(
                |_| Vec::new(),
                |client| client.session_replayed_entries(raw_id),
            );
        }
        self.state
            .lock()
            .unwrap()
            .protocols
            .get(session_id)
            .map_or_else(Vec::new, ProtocolSession::replayed_entries)
    }

    pub fn cancel_turn(&self, session_id: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.cancel_turn(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self.peer_client(peer_id)?.cancel_turn(raw_id);
        }
        let remote_handle = self.state.lock().unwrap().remote_session_handle(session_id);
        if let Some(handle) = remote_handle {
            return remote_dispatch::remote_cancel(&handle, false);
        }
        self.state
            .lock()
            .unwrap()
            .protocol_session(session_id)?
            .cancel()
    }

    pub fn decide_approval(
        &self,
        session_id: &str,
        approval_id: anulus_agent::ApprovalId,
        decision: anulus_agent::ApprovalDecision,
    ) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.decide_approval(session_id, approval_id, decision);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .decide_approval(raw_id, approval_id, decision);
        }
        let remote_handle = self.state.lock().unwrap().remote_session_handle(session_id);
        if let Some(handle) = remote_handle {
            return remote_dispatch::remote_decide_approval(&handle, approval_id, decision);
        }
        self.state
            .lock()
            .unwrap()
            .protocol_session(session_id)?
            .decide(approval_id, decision)
    }

    pub fn respond_user_input(
        &self,
        session_id: &str,
        id: anulus_agent::UserInputId,
        response: anulus_agent::UserInputResponse,
    ) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.respond_user_input(session_id, id, response);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)?
                .respond_user_input(raw_id, id, response);
        }
        let remote_handle = self.state.lock().unwrap().remote_session_handle(session_id);
        if let Some(handle) = remote_handle {
            return remote_dispatch::remote_respond_user_input(&handle, id, response);
        }
        let reply = self
            .state
            .lock()
            .unwrap()
            .protocol_session(session_id)?
            .respond_user_input(id, response)?;
        reply
            .recv()
            .map_err(HostError::operation)?
            .map_err(|mut error| {
                self.runtime_output_filter().redact_error(&mut error);
                if error.code == anulus_agent::ErrorCode::InvalidInput {
                    HostError::invalid(error.to_string())
                } else {
                    HostError::operation(error)
                }
            })
    }

    pub fn pending_user_inputs(
        &self,
        session_id: &str,
    ) -> Result<Vec<anulus_agent::UserInputRequest>> {
        if let Some(remote) = &self.remote {
            return remote.pending_user_inputs(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self.peer_client(peer_id)?.pending_user_inputs(raw_id);
        }
        let state = self.state.lock().unwrap();
        if let Some(proxy) = state.remote_sessions.get(session_id) {
            return Ok(proxy.pending_user_inputs.clone());
        }
        if state.exited.contains_key(session_id) {
            return Ok(Vec::new());
        }
        Ok(state.protocol_session(session_id)?.pending_user_inputs())
    }

    pub fn subscribe_session_events(
        &self,
        session_id: &str,
    ) -> Option<(
        Vec<HostSessionEvent>,
        std::sync::mpsc::Receiver<HostSessionEvent>,
    )> {
        self.subscribe_session_events_with_wake(session_id, None)
    }

    pub fn subscribe_session_events_with_wake(
        &self,
        session_id: &str,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Option<(
        Vec<HostSessionEvent>,
        std::sync::mpsc::Receiver<HostSessionEvent>,
    )> {
        let sub = self.subscribe_session_events_handle(session_id, wake)?;
        Some((sub.initial, sub.receiver))
    }

    pub fn subscribe_session_events_handle(
        &self,
        session_id: &str,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Option<crate::daemon::SessionEventSubscription> {
        if let Some(remote) = &self.remote {
            return remote.subscribe_session_events_handle(session_id, wake);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            return self
                .peer_client(peer_id)
                .ok()?
                .subscribe_session_events_handle(raw_id, wake);
        }
        let fallback_exit = {
            let mut state = self.state.lock().unwrap();
            if let Some(session) = state.protocols.get(session_id) {
                let (initial, receiver) = session.subscribe_with_wake(wake);
                return Some(crate::daemon::SessionEventSubscription::new(
                    initial, receiver, None,
                ));
            }
            if let Some(proxy) = state.remote_sessions.get_mut(session_id) {
                let (initial, receiver) = proxy.subscribe(wake);
                return Some(crate::daemon::SessionEventSubscription::new(
                    initial, receiver, None,
                ));
            }
            let entry = state.exited.get(session_id)?;
            if !entry.events.is_empty() || !entry.clean_exit {
                let (_, receiver) = std::sync::mpsc::channel();
                return Some(crate::daemon::SessionEventSubscription::new(
                    entry.events.clone(),
                    receiver,
                    None,
                ));
            }
            entry.overview.protocol.exit.clone()
        };
        let events = self
            .history
            .as_ref()
            .and_then(|history| history.load_transcript(session_id).ok().flatten())
            .and_then(|json| self.runtime_output_filter().scrub_json(&json).ok())
            .map(|json| {
                crate::session_history::decode_transcript_events(&json, fallback_exit.as_ref())
            })
            .unwrap_or_default();
        let (_, receiver) = std::sync::mpsc::channel();
        Some(crate::daemon::SessionEventSubscription::new(
            events, receiver, None,
        ))
    }

    /// Dismiss a retained exited session (and any associated session diagnostic) from host overview memory.
    pub fn dismiss_exited_session(&self, session_id: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.dismiss_exited_session(session_id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(session_id) {
            let client = self.peer_client(peer_id)?;
            client.dismiss_exited_session(raw_id)?;
            if let Some(federation) = &self.peer_federation {
                federation.refresh_peer_with_client(peer_id, &client);
            }
            return Ok(());
        }
        let mut state = self.state.lock().unwrap();
        if state.protocols.contains_key(session_id)
            || state.closing_rollbacks.contains_key(session_id)
        {
            return Err(HostError::invalid("session is still active"));
        }
        let removed_exited = state.exited.remove(session_id).is_some();
        if removed_exited {
            state.exited_order.retain(|old| old != session_id);
        }
        let removed_diag = state.diagnostics.remove(session_id).is_some();
        state.killed_sessions.remove(session_id);
        if !removed_exited && !removed_diag {
            return Err(HostError::invalid("unknown exited session"));
        }
        state.prune_completed_records();
        let protected = state.protected_token_sessions();
        state.output_filter.prune_session_tokens(&protected);
        Ok(())
    }

    pub fn confirm_dispatch(&self, job_id: &str, allow: bool) -> Result<Value> {
        if let Some(remote) = &self.remote {
            return remote.confirm_dispatch(job_id, allow);
        }
        if let Some((peer_id, raw_job_id)) = parse_peer_session_id(job_id) {
            let client = self.peer_client(peer_id)?;
            let mut value = client.confirm_dispatch(raw_job_id, allow)?;
            if let Some(obj) = value.as_object_mut() {
                if let Some(raw_sid) = obj.get("session_id").and_then(Value::as_str)
                    && parse_peer_session_id(raw_sid).is_none()
                {
                    obj.insert(
                        "session_id".into(),
                        json!(format_peer_session_id(peer_id, raw_sid)),
                    );
                }
                if let Some(raw_jid) = obj.get("job_id").and_then(Value::as_str)
                    && parse_peer_session_id(raw_jid).is_none()
                {
                    obj.insert(
                        "job_id".into(),
                        json!(format_peer_session_id(peer_id, raw_jid)),
                    );
                }
            }
            self.runtime_output_filter().scrub_value(&mut value);
            if let Some(federation) = &self.peer_federation {
                federation.refresh_peer_with_client(peer_id, &client);
            }
            return Ok(value);
        }
        dispatch::confirm_dispatch(&self.state, job_id, allow)
    }

    pub fn session_protocol(&self, id: &str) -> Option<ProtocolSessionOverview> {
        if let Some(remote) = &self.remote {
            return remote.session_protocol(id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(id) {
            return self.peer_client(peer_id).ok()?.session_protocol(raw_id);
        }
        self.state.lock().unwrap().protocol_overview(id)
    }

    pub fn session_observability(&self, id: &str) -> Option<Observability> {
        if let Some(remote) = &self.remote {
            return remote.session_observability(id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(id) {
            return self
                .peer_client(peer_id)
                .ok()?
                .session_observability(raw_id);
        }
        self.state.lock().unwrap().live_observability(id)
    }

    /// Interrupt session work before a caller joins the host's workers.
    /// In remote shared-daemon mode, only detaches this client without stopping daemon sessions.
    pub fn request_session_shutdown(&self) {
        if let Some(remote) = &self.remote {
            remote.detach();
            return;
        }
        self.shutdown_requested.store(true, Ordering::Release);
        let mut state = self.state.lock().unwrap();
        let mut orphaned = Vec::new();
        let mut wakes = WakeList::default();
        for session in state.protocols.values() {
            wakes.extend(session.close_deferred(true));
            orphaned.extend(session.take_orphaned_receipts());
        }
        state.defer_wakes(wakes);
        for hosted in state.hosted_remote_jobs.values() {
            hosted.notify_change();
        }
        for proxy in state.remote_sessions.values() {
            proxy.signal_stop();
        }
        if !orphaned.is_empty() {
            state.retain_receipts(Ok(orphaned));
        }
    }

    pub fn kill_session(&self, id: &str) -> Result<()> {
        if let Some(remote) = &self.remote {
            return remote.kill_session(id);
        }
        if let Some((peer_id, raw_id)) = parse_peer_session_id(id) {
            let client = self.peer_client(peer_id)?;
            client.kill_session(raw_id)?;
            if let Some(federation) = &self.peer_federation {
                federation.refresh_peer_with_client(peer_id, &client);
            }
            return Ok(());
        }
        let is_remote_proxy = self.state.lock().unwrap().remote_sessions.contains_key(id);
        if is_remote_proxy {
            return remote_dispatch::kill_remote_proxy_session(&self.state, id);
        }
        self.state.lock().unwrap().kill_live_session(id)
    }
}

impl Drop for AnulusHost {
    fn drop(&mut self) {
        if let Some(remote) = self.remote.take() {
            remote.detach();
            return;
        }
        drop(self.bus.take());
        self.stopping.store(true, Ordering::Release);
        self.shutdown_requested.store(true, Ordering::Release);
        if let Some(federation) = self.peer_federation.take() {
            federation.shutdown();
        }
        {
            let state = self.state.lock().unwrap();
            for hosted in state.hosted_remote_jobs.values() {
                hosted.notify_change();
            }
            for proxy in state.remote_sessions.values() {
                proxy.signal_stop();
            }
            for rm in state.remote_jobs.values() {
                rm.signal_stop();
            }
        }
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.thread().unpark();
            let _ = supervisor.join();
        }
        let bg_threads = {
            let mut state = self.state.lock().unwrap();
            std::mem::take(&mut state.background_threads)
        };
        for handle in bg_threads {
            let _ = handle.join();
        }
        let (protocols, discarded) = {
            let mut state = self.state.lock().unwrap();
            (
                std::mem::take(&mut state.protocols),
                std::mem::take(&mut state.discarded_protocols),
            )
        };
        for session in protocols.values().chain(&discarded) {
            session.close(true);
        }
        let mut orphaned = Vec::new();
        let mut final_observed = BTreeMap::new();
        let mut dropped_history = Vec::new();
        for (id, session) in protocols {
            let replay = session.replayed_entries();
            let (history, observed, receipts) = session.join_with_final_state();
            let exit = history.iter().rev().find_map(|event| match event {
                HostSessionEvent::Agent(anulus_agent::AgentEvent::Exited(exit)) => Some(*exit),
                _ => None,
            });
            dropped_history.push((id.clone(), history, replay, exit));
            final_observed.insert(id, observed);
            orphaned.extend(receipts);
        }
        for session in discarded {
            let (_, _, receipts) = session.join_with_final_state();
            orphaned.extend(receipts);
        }
        let (rollbacks, verify_cleanups, path_env) = {
            let mut state = self.state.lock().unwrap();
            state.final_observed.extend(final_observed);
            if !orphaned.is_empty() {
                state.retain_receipts(Ok(orphaned));
            }
            let pending_outcomes = std::mem::take(&mut state.pending_outcomes);
            for (id, result) in pending_outcomes {
                state.commit_pending_outcome(&id, result);
            }
            let pending_completions = std::mem::take(&mut state.pending_completions);
            for (id, completion) in pending_completions {
                state.finalize_job(&id, completion);
            }
            state.notify_batches();
            for (id, history, replay, exit) in dropped_history {
                let job_result = state
                    .sessions
                    .get(&id)
                    .and_then(|session| session.job_id.as_deref())
                    .and_then(|job_id| state.jobs.get(job_id))
                    .and_then(|job| job.result.as_ref());
                let clean_exit = if state.diagnostics.contains_key(&id) {
                    false
                } else if let Some(result) = job_result {
                    result.aborted || !result.missing_outcome
                } else {
                    exit.is_some_and(|outcome| outcome.requested || outcome.code == Some(0))
                };
                state.persist_exit_history(&id, clean_exit, &history, &replay, true);
            }
            let _ = state.receipts.flush_now();
            let mut verify_cleanups = std::mem::take(&mut state.pending_verify_worktree_cleanups);
            for job in state.jobs.values_mut() {
                if let Some(wt) = job.verify_worktree.take() {
                    verify_cleanups.push(wt);
                }
            }
            (
                std::mem::take(&mut state.checkout_rollbacks),
                verify_cleanups,
                state.options.path_env.clone(),
            )
        };
        for pending in rollbacks {
            git::rollback_isolated_worktree(path_env.as_deref(), &pending.created);
        }
        for wt in verify_cleanups {
            git::cleanup_remote_worktree(
                path_env.as_deref(),
                &wt.repo_root,
                &wt.worktree_dir,
                wt.branch.as_deref(),
                wt.incoming_ref.as_deref(),
            );
        }
    }
}

struct RemoteProxyFsTarget {
    peer_id: Option<String>,
    remote_session_id: Option<String>,
    transport: crate::daemon::DaemonTransport,
    home_dir: PathBuf,
    filter: Arc<RuntimeOutputFilter>,
}

struct Session {
    cwd: PathBuf,
    engine: String,
    requested_model: Option<String>,
    label: Option<String>,
    role: Role,
    workspace: String,
    chain: Vec<String>,
    job_id: Option<String>,
}

struct SessionLaunch<'a> {
    id: &'a str,
    role: Role,
    workspace: &'a str,
    cwd: &'a Path,
    stack: &'a SelectedStack,
    proxy_override: &'a ProxyOverride,
    chain: &'a [String],
    job: Option<&'a Job>,
    label: Option<&'a str>,
    external_id: Option<&'a anulus_agent::EngineSessionId>,
    permission_mode: Option<ProtocolPermissionMode>,
    reuse_history: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    AwaitingApproval,
    Running,
    GapBlocked,
    Verifying,
    Complete,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::AwaitingApproval => "awaiting_approval",
            Self::Running => "running",
            Self::GapBlocked => "gap_blocked",
            Self::Verifying => "verifying",
            Self::Complete => "complete",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct DeliveryMetadata {
    pub delivery_host: String,
    pub remote_branch: Option<String>,
    pub delivery_commit: Option<String>,
}

#[derive(Clone)]
struct Job {
    id: String,
    session_id: String,
    caller_session: String,
    workspace: String,
    target: String,
    role: Role,
    task: String,
    version: BriefVersion,
    tier: Tier,
    kind: DispatchKind,
    access: AccessMode,
    cwd: PathBuf,
    lock_path: PathBuf,
    paths: TaskPaths,
    chain: Vec<String>,
    stack: SelectedStack,
    profile: String,
    proxy: ProxyOverride,
    batch: Option<String>,
    parent: Option<String>,
    auto_verify: bool,
    verify_profile: Option<String>,
    verify_host: Option<String>,
    phase: Phase,
    started: Option<Instant>,
    summary: Option<String>,
    result: Option<JobResult>,
    gap_replies: u32,
    block_epoch: u64,
    gap_notified_turn: Option<u64>,
    startup_retries: u8,
    handoff: Option<handoff::HandoffMeta>,
    created_worktree: Option<git::WorktreeCreation>,
    verify_worktree: Option<git::RemoteWorktree>,
    worktree_branch: Option<String>,
    delivery_meta: Option<DeliveryMetadata>,
    read_only_snapshot: Option<Arc<git::GitReadOnlySnapshot>>,
}

#[derive(Clone)]
struct JobResult {
    status: OutcomeStatus,
    aborted: bool,
    reason: ReasonCode,
    report: Option<PathBuf>,
    artifact: Option<String>,
    summary: String,
    observed: Observability,
    details: Value,
    l3_report: Option<PathBuf>,
    verify_report: Option<PathBuf>,
    passed: bool,
    missing_outcome: bool,
}

struct Batch {
    task: String,
    workspace: String,
    version: BriefVersion,
    mode: NotifyMode,
    members: Vec<String>,
    sealed: bool,
    notified: bool,
}

struct PendingCompletion {
    result: JobResult,
    notify_caller: bool,
}

struct PendingRollback {
    job_id: String,
    session_id: String,
    overview: SessionOverview,
    history: Vec<HostSessionEvent>,
    replay: Vec<anulus_agent::ReplayedEntry>,
    created: git::WorktreeCreation,
}

pub(super) struct ExitedSessionEntry {
    pub(super) overview: SessionOverview,
    pub(super) events: Vec<HostSessionEvent>,
    pub(super) clean_exit: bool,
}

struct OverviewSnapshot {
    revision: u64,
    filter_version: u64,
    federation_version: u64,
    overview: HostOverview,
}

struct State {
    config: Config,
    data_dir: Option<PathBuf>,
    output_filter: Arc<RuntimeOutputFilter>,
    options: HostOptions,
    registry: Arc<Registry>,
    stopping: Arc<AtomicBool>,
    shutdown_requested: Arc<AtomicBool>,
    supervisor_thread: Arc<Mutex<Option<thread::Thread>>>,
    bus_address: String,
    locks: WorkspaceLockTable,
    protocols: BTreeMap<String, ProtocolSession>,
    agent_runtime: Arc<anulus_agent::AgentRuntime>,
    history: Option<Arc<HistoryStore>>,
    catalog: Arc<EngineCatalogStore>,
    discarded_protocols: Vec<ProtocolSession>,
    pending_outcomes: BTreeMap<String, JobResult>,
    pending_auto_verify: BTreeMap<String, JobResult>,
    pending_completions: BTreeMap<String, PendingCompletion>,
    waiting_handoff_turns: BTreeMap<String, structured::SessionFeedback>,
    pending_acp_continuations: BTreeMap<String, outcome::AcpContinuation>,
    sessions: BTreeMap<String, Session>,
    closing_rollbacks: BTreeMap<String, SessionOverview>,
    exited: BTreeMap<String, ExitedSessionEntry>,
    exited_order: VecDeque<String>,
    killed_sessions: BTreeSet<String>,
    final_observed: BTreeMap<String, Observability>,
    exit_retries: BTreeMap<String, (u8, Instant)>,
    jobs: BTreeMap<String, Job>,
    pending_open_sessions: BTreeMap<String, open_session::PendingOpenSession>,
    session_opening_meta: BTreeMap<String, SessionOpeningMeta>,
    remote_job_store: Arc<crate::daemon::remote_jobs::RemoteJobStore>,
    origin_remote_store: Arc<crate::daemon::remote_jobs::OriginRemoteJobStore>,
    hosted_remote_jobs: BTreeMap<String, remote_dispatch::HostedRemoteJob>,
    remote_jobs: BTreeMap<String, remote_dispatch::RemoteOriginJob>,
    remote_sessions: BTreeMap<String, remote_dispatch::RemoteProxySession>,
    pending_remote_seals: Vec<remote_dispatch::HostedSealTask>,
    pending_remote_auto_verifies: Vec<remote_dispatch::PendingRemoteAutoVerify>,
    pending_remote_cancels: Vec<remote_dispatch::PendingRemoteCancel>,
    pending_verify_worktree_cleanups: Vec<git::RemoteWorktree>,
    background_threads: Vec<JoinHandle<()>>,
    completed_job_order: VecDeque<String>,
    batches: BTreeMap<(String, String), Batch>,
    completed_batch_order: VecDeque<(String, String)>,
    receipt_callers: BTreeMap<String, ReceiptCaller>,
    receipts: ReceiptStore,
    diagnostics: BTreeMap<String, String>,
    ledger_cache: Arc<Mutex<status::LedgerCache>>,
    plan_cache: Arc<Mutex<status::PlanCache>>,
    checkout_rollbacks: Vec<PendingRollback>,
    overview_snapshot: Option<OverviewSnapshot>,
    local_overview_snapshot: Option<OverviewSnapshot>,
    peer_federation: Option<Arc<peer_federation::PeerFederation>>,
    pending_wakes: WakeList,
}

impl State {
    pub(super) fn defer_wakes(&mut self, wakes: WakeList) {
        self.pending_wakes.extend(wakes);
    }

    fn take_wakes(&mut self) -> WakeList {
        std::mem::take(&mut self.pending_wakes)
    }

    fn call(state: &Arc<StateLock>, identity: &Identity, tool: Tool, mut args: Value) -> Value {
        let mut guard = state.lock().unwrap();
        if !guard.registry.contains(&identity.session_id) {
            return unauthorized();
        }
        let filter = guard.output_filter.clone();
        filter.scrub_value(&mut args);
        use Tool::*;
        let response = check_permission(identity.role, tool)
            .map_err(HostError::from)
            .and_then(|()| match tool {
                AnulusDispatch => {
                    drop(guard);
                    dispatch::dispatch(state, identity, decode::<Dispatch>(tool, args)?)
                }
                AnulusReply => {
                    let req = decode::<Reply>(tool, args)?;
                    if guard.is_remote_job(&req.job_id) {
                        drop(guard);
                        remote_dispatch::reply_remote(state, identity, req)
                    } else {
                        guard.reply(identity, req)
                    }
                }
                AnulusReportOutcome => guard.outcome(identity, decode::<Outcome>(tool, args)?),
                AnulusRecordEvent => guard.record(identity, decode::<Record>(tool, args)?),
                AnulusStatus => {
                    let req = decode::<Status>(tool, args)?;
                    let non_leaf = !matches!(identity.role, Role::L3 | Role::Verify);
                    let peer_specs = non_leaf.then(|| guard.peer_probe_specs());
                    let mut response = guard.status(identity, req)?;
                    drop(guard);
                    if let Some(specs) = peer_specs {
                        let peers = remote_dispatch::probe_peers(
                            specs,
                            remote_dispatch::PEER_PROBE_TIMEOUT,
                        );
                        response["available_peers"] = json!(peers);
                        filter.scrub_value(&mut response["available_peers"]);
                        status::fit_status_frame(&mut response)?;
                    }
                    Ok(response)
                }
                AnulusHandoff => guard.handoff(identity, decode::<Handoff>(tool, args)?),
                AnulusAckReceipt => guard.ack_receipt(identity, decode::<AckReceipt>(tool, args)?),
                AnulusOpenSession => {
                    drop(guard);
                    open_session::open_session(state, identity, decode::<OpenSession>(tool, args)?)
                }
            });
        match response {
            Ok(response) if tool == AnulusStatus => response,
            response => {
                let mut response = response.unwrap_or_else(|error| error.response());
                filter.scrub_value(&mut response);
                response
            }
        }
    }

    fn skill_path(&self, role: Role) -> PathBuf {
        let skill = match role {
            Role::L1 => "level1-core",
            Role::L2Interactive | Role::L2Handoff => "level2-core",
            Role::L3 => "level3-core",
            Role::Verify => "verify-core",
        };
        self.options.skills_root.join(skill).join("SKILL.md")
    }

    fn spawn(&mut self, launch: SessionLaunch<'_>) -> Result<()> {
        let SessionLaunch {
            id,
            role,
            workspace,
            cwd,
            stack,
            proxy_override,
            chain,
            job,
            label,
            ..
        } = launch;
        let engine = self.config.engines.get(&stack.engine).ok_or_else(|| {
            HostError::invalid(format!("engine {} is no longer configured", stack.engine))
        })?;
        let credentials = Credentials::issue(id, role, workspace).map_err(HostError::operation)?;
        self.output_filter.remember_config(&self.config);
        let mut protected = self.protected_token_sessions();
        protected.insert(id.into());
        self.output_filter
            .remember_session_token(id, credentials.token(), &protected);
        let mut env = credentials.environment(&self.bus_address);
        env.insert(
            "ANULUS_SKILL_PATH".into(),
            path_value(&self.skill_path(role))?,
        );
        env.insert(
            "ANULUS_JOB_ID".into(),
            job.map(|job| job.id.clone()).unwrap_or_default(),
        );
        env.insert(
            "ANULUS_BATCH_ID".into(),
            job.and_then(|job| job.batch.clone()).unwrap_or_default(),
        );
        env.insert("ANULUS_CALL_CHAIN".into(), json!(chain).to_string());
        let task_job = job.filter(|job| job.role != Role::L2Handoff);
        for (key, value) in [
            (
                "ANULUS_BRIEF_PATH",
                task_job.map(|job| job.paths.brief.as_path()),
            ),
            (
                "ANULUS_REPORT_PATH",
                task_job.map(|job| job.paths.report.as_path()),
            ),
            (
                "ANULUS_VERIFY_REPORT_PATH",
                task_job
                    .filter(|job| job.role == Role::Verify)
                    .map(|job| job.paths.verify_report.as_path()),
            ),
            (
                "ANULUS_EVIDENCE_DIR",
                task_job.map(|job| job.paths.evidence.as_path()),
            ),
        ] {
            env.insert(
                key.into(),
                value.map(path_value).transpose()?.unwrap_or_default(),
            );
        }
        if let Some(meta) = job.and_then(|job| job.handoff.as_ref()) {
            env.insert("ANULUS_HANDOFF_PATH".into(), path_value(&meta.path)?);
            env.insert("ANULUS_HANDOFF_KIND".into(), meta.kind.as_str().into());
            env.insert("ANULUS_HANDOFF_ORIGIN".into(), meta.origin.clone());
        }
        let is_read_only =
            task_job.is_some_and(|job| job.access == AccessMode::ReadOnly) || role == Role::Verify;
        env.insert(
            "ANULUS_ACCESS_MODE".into(),
            if is_read_only { "read_only" } else { "write" }.into(),
        );
        if let Some(job) = task_job {
            if !self.is_hosted_remote_job(&job.id) {
                self.config
                    .validate_evidence_path(&job.workspace, &job.paths.evidence)
                    .map_err(HostError::operation)?;
            }
            fs::create_dir_all(&job.paths.evidence).map_err(HostError::operation)?;
        }
        let proxy = resolve_proxy_plan(
            &self.config.proxy,
            &stack.engine,
            stack.model.as_deref(),
            Some(&stack.model_family),
            engine.default_family.as_deref(),
            proxy_override,
        )
        .map_err(HostError::operation)?;
        let prompt = job.map(|job| {
            let mut text = build_session_prompt(role, cwd, &env);
            if role == Role::L2Handoff
                && let Some(summary) = job
                    .summary
                    .as_deref()
                    .map(line_text)
                    .filter(|value| !value.trim().is_empty())
            {
                text.push_str(" Summary: ");
                text.push_str(summary.trim());
            }
            text
        });
        let protocol_launch =
            ProtocolLaunch::from_session(self, &launch, env, &proxy, prompt, is_read_only)?;
        let history_recorder = self.history.as_ref().map(|store| HistorySession {
            store: store.clone(),
            id: id.into(),
        });
        let protocol_kind = protocol_launch.kind;
        let catalog_recorder = Some(CatalogRecorder {
            engine: stack.engine.clone(),
            store: self.catalog.clone(),
        });
        let interactive_recorder =
            if job.is_none() && matches!(role, Role::L1 | Role::L2Interactive) {
                InteractiveTurnRecorder::new(self, &launch)
            } else {
                None
            };
        let protocol = ProtocolSession::spawn_with_wake(
            self.agent_runtime.clone(),
            protocol_launch,
            history_recorder,
            catalog_recorder,
            interactive_recorder,
            self.output_filter.clone(),
            Some(self.supervisor_thread.clone()),
        )?;
        if let Some(history) = &self.history {
            let (job_id, task_id, brief_version, default_title) = if let Some(job) = job {
                let version = (job.role != Role::L2Handoff).then(|| job.version.to_string());
                let title = if label.is_none() {
                    if job.role == Role::L2Handoff {
                        job.summary
                            .as_deref()
                            .and_then(|summary| {
                                summary
                                    .trim()
                                    .lines()
                                    .next()
                                    .map(str::trim)
                                    .filter(|line| !line.is_empty())
                            })
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                let origin = job
                                    .handoff
                                    .as_ref()
                                    .map_or(job.target.as_str(), |meta| meta.origin.as_str());
                                format!("{} · {origin}", job.role)
                            })
                    } else if let Some(ver) = &version {
                        format!("{} · {} · {ver}", job.task, job.role)
                    } else {
                        format!("{} · {}", job.task, job.role)
                    }
                } else {
                    String::new()
                };
                (
                    Some(self.output_filter.text(job.id.clone())),
                    Some(self.output_filter.text(job.task.clone())),
                    version.map(|v| self.output_filter.text(v)),
                    self.output_filter.text(title),
                )
            } else {
                (None, None, None, String::new())
            };
            if let Err(error) = history.start(
                SessionHistoryEntry {
                    format: 1,
                    session_id: id.into(),
                    workspace: workspace.into(),
                    role,
                    engine: stack.engine.clone(),
                    adapter: protocol_kind,
                    external_session_id: None,
                    label: label.map(|label| self.output_filter.text(label.into())),
                    title: default_title,
                    model: None,
                    job_id,
                    task_id,
                    brief_version,
                    created_at_ms: 0,
                    updated_at_ms: 0,
                    status: HistorySessionStatus::Running,
                    has_transcript: false,
                },
                launch.reuse_history,
            ) {
                let wakes = protocol.close_deferred(true);
                self.defer_wakes(wakes);
                self.discarded_protocols.push(protocol);
                return Err(error);
            }
        }
        self.registry.register(credentials);
        self.protocols.insert(id.into(), protocol);
        if job.is_none() && matches!(role, Role::L1 | Role::L2Interactive) {
            self.receipt_callers.insert(
                id.into(),
                ReceiptCaller {
                    role,
                    workspace: workspace.into(),
                    introduced: false,
                },
            );
        }
        self.sessions.insert(
            id.into(),
            Session {
                cwd: cwd.into(),
                engine: stack.engine.clone(),
                requested_model: stack.model.clone(),
                label: label.map(str::to_owned),
                role,
                workspace: workspace.into(),
                chain: chain.to_vec(),
                job_id: job.map(|job| job.id.clone()),
            },
        );
        Ok(())
    }

    fn drain_orphaned_receipts(&mut self) {
        let mut orphaned = Vec::new();
        for session in self.protocols.values().chain(&self.discarded_protocols) {
            orphaned.extend(session.take_orphaned_receipts());
        }
        if !orphaned.is_empty() {
            self.retain_receipts(Ok(orphaned));
        }
    }

    fn tick(&mut self) {
        self.drain_orphaned_receipts();
        for handle in self
            .background_threads
            .extract_if(.., |handle| handle.is_finished())
        {
            let _ = handle.join();
        }
        if let Err(error) = self.receipts.retry() {
            self.diagnostics
                .insert("undelivered_receipts".into(), error.to_string());
        }
        let finished_discarded: Vec<_> = self
            .discarded_protocols
            .extract_if(.., |session| session.is_finished())
            .collect();
        let mut orphaned = Vec::new();
        for session in finished_discarded {
            let (_, _, receipts) = session.join_with_final_state();
            orphaned.extend(receipts);
        }
        if !orphaned.is_empty() {
            self.retain_receipts(Ok(orphaned));
        }
        let retiring_pending: Vec<_> = self
            .pending_outcomes
            .keys()
            .filter_map(|id| {
                let job = self.jobs.get(id)?;
                let session = self.protocols.get(&job.session_id)?;
                (!session.is_busy()).then(|| (id.clone(), job.session_id.clone()))
            })
            .collect();
        for (job_id, session_id) in retiring_pending {
            self.registry.revoke(&session_id);
            if let Some(session) = self.protocols.get(&session_id) {
                let wakes = session.close_deferred(false);
                self.defer_wakes(wakes);
            } else if let Some(result) = self.pending_outcomes.remove(&job_id) {
                self.commit_pending_outcome(&job_id, result);
            }
        }
        let orphan_pending: Vec<_> = self
            .pending_outcomes
            .keys()
            .filter(|id| {
                self.jobs
                    .get(*id)
                    .is_none_or(|job| !self.protocols.contains_key(&job.session_id))
            })
            .cloned()
            .collect();
        for id in orphan_pending {
            if let Some(result) = self.pending_outcomes.remove(&id) {
                self.commit_pending_outcome(&id, result);
            }
        }
        let running: Vec<_> = self
            .jobs
            .values()
            .filter(|job| {
                job.phase == Phase::Running && !self.pending_outcomes.contains_key(&job.id)
            })
            .map(|job| job.id.clone())
            .collect();
        for id in running {
            let job = &self.jobs[&id];
            if job.phase == Phase::Running
                && let Some((status, feedback)) = self
                    .protocols
                    .get(&job.session_id)
                    .and_then(ProtocolSession::unreported_turn)
            {
                self.handle_unreported_turn(&id, status, feedback);
            }
        }
        self.advance_acp_continuations();
        let exited: Vec<_> = self
            .protocols
            .iter()
            .filter_map(|(id, session)| {
                session
                    .is_finished()
                    .then(|| session.exit().map(|exit| (id.clone(), exit)))
                    .flatten()
            })
            .collect();
        for (id, exit) in exited {
            self.finish_exit(&id, exit);
        }
        let waiting = std::mem::take(&mut self.waiting_handoff_turns);
        for (id, feedback) in waiting {
            let job = &self.jobs[&id];
            if job.phase != Phase::Running || self.pending_outcomes.contains_key(&id) {
                continue;
            }
            if self.handoff_has_waiting_child(job) {
                self.waiting_handoff_turns.insert(id, feedback);
            } else if self
                .protocols
                .get(&job.session_id)
                .is_some_and(ProtocolSession::is_idle)
            {
                self.handle_unreported_turn(&id, anulus_agent::TurnStatus::Completed, feedback);
            } else {
                self.waiting_handoff_turns.insert(id, feedback);
            }
        }
        self.drain_orphaned_receipts();
        self.notify_batches();
    }

    fn finish_exit(&mut self, id: &str, exit: SessionExit) {
        self.registry.revoke(id);
        let (attempts, deadline) = self
            .exit_retries
            .get(id)
            .copied()
            .unwrap_or((0, Instant::now()));
        if Instant::now() < deadline {
            return;
        }
        let has_pending_outcome = self
            .sessions
            .get(id)
            .and_then(|session| session.job_id.as_deref())
            .is_some_and(|job_id| {
                self.jobs
                    .get(job_id)
                    .is_some_and(|job| job.session_id == id)
                    && self.pending_outcomes.contains_key(job_id)
            });
        if !has_pending_outcome && let Err(error) = self.on_exit(id, exit.clone()) {
            let attempts = attempts + 1;
            if attempts < EXIT_ATTEMPTS {
                let deadline = Instant::now() + Duration::from_millis(100 << (attempts - 1));
                self.exit_retries.insert(id.into(), (attempts, deadline));
                return;
            }
            self.diagnostics.insert(
                id.into(),
                format!("Failed to write exit event after {attempts} attempts: {error}"),
            );
            self.finish_unlogged_exit(id, exit.clone());
        }
        if let Some(protocol) = self.protocols.remove(id)
            && let Some(session) = self.sessions.remove(id)
        {
            let mut exited_job_id = None;
            let mut rollback = None;
            if let Some(job_id) = session.job_id.as_deref()
                && let Some(job) = self.jobs.get_mut(job_id)
                && job.session_id == id
            {
                exited_job_id = Some(job.id.clone());
                if let Some(checkout) = job.created_worktree.take()
                    && !protocol.was_ready()
                {
                    rollback = Some(checkout);
                }
            }
            self.cancel_pending_dispatches(id);
            let overview = self.structured_overview_raw(id, &session, &protocol);
            let killed_explicitly = self.killed_sessions.remove(id);
            let clean_exit = self.compute_clean_exit(
                id,
                exited_job_id.as_deref(),
                &protocol,
                &exit,
                killed_explicitly,
            );
            let replay = protocol.replayed_entries();
            let (mut history, observed, orphaned) = protocol.join_with_final_state();
            if !orphaned.is_empty() {
                self.retain_receipts(Ok(orphaned));
            }
            if let (Some(job_id), Some(created)) = (exited_job_id.clone(), rollback) {
                let mut closing_overview = overview.clone();
                closing_overview.protocol.state = anulus_agent::SessionState::Closing;
                closing_overview.protocol.exit = None;
                self.closing_rollbacks.insert(id.into(), closing_overview);
                self.final_observed.insert(id.into(), observed);
                self.checkout_rollbacks.push(PendingRollback {
                    job_id,
                    session_id: id.into(),
                    overview,
                    history,
                    replay,
                    created,
                });
            } else {
                self.persist_exit_history(id, clean_exit, &history, &replay, false);
                if clean_exit && self.history.is_some() {
                    history = Vec::new();
                }
                self.record_exited(
                    id.into(),
                    ExitedSessionEntry {
                        overview,
                        events: history,
                        clean_exit,
                    },
                );
                if let Some(job_id) = exited_job_id {
                    self.locks.release(&job_id);
                    if let Some(pending) = self.pending_outcomes.remove(&job_id) {
                        self.final_observed.insert(id.into(), observed);
                        self.commit_pending_outcome(&job_id, pending);
                        self.final_observed.remove(id);
                    }
                    if let Some(delivery) = self.pending_auto_verify.remove(&job_id) {
                        self.launch_auto_verify(&job_id, delivery);
                    }
                    if let Some(completion) = self.pending_completions.remove(&job_id) {
                        self.finalize_job(&job_id, completion);
                    }
                }
                self.prune_completed_records();
                let protected = self.protected_token_sessions();
                self.output_filter.prune_session_tokens(&protected);
            }
        }
        self.exit_retries.remove(id);
    }

    fn finish_rollback(&mut self, mut pending: PendingRollback) {
        self.closing_rollbacks.remove(&pending.session_id);
        let session_id = pending.session_id.clone();
        self.killed_sessions.remove(&session_id);
        self.persist_exit_history(&session_id, false, &pending.history, &pending.replay, false);
        pending.replay.clear();
        self.record_exited(
            pending.session_id,
            ExitedSessionEntry {
                overview: pending.overview,
                events: pending.history,
                clean_exit: false,
            },
        );
        self.locks.release(&pending.job_id);
        if let Some(outcome) = self.pending_outcomes.remove(&pending.job_id) {
            self.commit_pending_outcome(&pending.job_id, outcome);
        }
        self.final_observed.remove(&session_id);
        if let Some(delivery) = self.pending_auto_verify.remove(&pending.job_id) {
            self.launch_auto_verify(&pending.job_id, delivery);
        }
        if let Some(completion) = self.pending_completions.remove(&pending.job_id) {
            self.finalize_job(&pending.job_id, completion);
        }
        self.prune_completed_records();
        let protected = self.protected_token_sessions();
        self.output_filter.prune_session_tokens(&protected);
    }

    fn compute_clean_exit(
        &self,
        id: &str,
        exited_job_id: Option<&str>,
        protocol: &ProtocolSession,
        exit: &SessionExit,
        killed_explicitly: bool,
    ) -> bool {
        if self.diagnostics.contains_key(id) {
            return false;
        }
        if let Some(job_id) = exited_job_id {
            let result = self
                .pending_outcomes
                .get(job_id)
                .or_else(|| {
                    self.pending_completions
                        .get(job_id)
                        .map(|completion| &completion.result)
                })
                .or_else(|| self.jobs.get(job_id).and_then(|job| job.result.as_ref()));
            return match result {
                Some(result) => result.aborted || killed_explicitly || !result.missing_outcome,
                None => killed_explicitly,
            };
        }
        protocol.was_exit_requested()
            || killed_explicitly
            || (protocol.was_ready()
                && exit.exit_code == Some(0)
                && exit.signal.is_none()
                && !protocol.had_abnormal_error())
    }

    fn persist_exit_history(
        &self,
        id: &str,
        clean_exit: bool,
        history: &[HostSessionEvent],
        replay: &[anulus_agent::ReplayedEntry],
        only_if_missing: bool,
    ) {
        let Some(store) = &self.history else {
            return;
        };
        let submitted_count = crate::session_history::count_submitted_turns(history);
        let existing_turns = store.transcript_turn_count(id).ok().flatten();
        let should_write_fallback = match existing_turns {
            None => true,
            Some(count) => !only_if_missing && count < submitted_count,
        };
        if should_write_fallback
            && let Some(json) =
                crate::session_history::encode_session_transcript(history, replay, clean_exit)
        {
            let _ = store.save_transcript_bounded(id, &json, &self.output_filter);
        }
        let _ = store.exit(id, clean_exit);
    }

    fn record_exited(&mut self, id: String, session: ExitedSessionEntry) {
        if self.exited.contains_key(&id) {
            self.exited_order.retain(|existing| existing != &id);
        }
        self.exited.insert(id.clone(), session);
        self.exited_order.push_back(id);
        while self.exited.len() > MAX_EXITED_SESSIONS {
            if let Some(oldest) = self.exited_order.pop_front() {
                self.exited.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn protected_token_sessions(&self) -> BTreeSet<String> {
        self.protocols
            .keys()
            .chain(self.sessions.keys())
            .chain(self.closing_rollbacks.keys())
            .chain(self.exited.keys())
            .cloned()
            .collect()
    }

    pub(super) fn unpark_supervisor(&self) {
        if let Some(thread) = self.supervisor_thread.lock().unwrap().as_ref() {
            thread.unpark();
        }
    }

    pub(super) fn register_batch_member(&mut self, job: &Job, mode: NotifyMode) {
        // Only root jobs belong to batch.members; child auto-verify jobs update their parent's
        // result instead of double-counting the batch total.
        if job.parent.is_some() {
            return;
        }
        if let Some(batch) = &job.batch {
            let key = (job.caller_session.clone(), batch.clone());
            let entry = self.batches.entry(key).or_insert_with(|| Batch {
                task: job.task.clone(),
                workspace: job.workspace.clone(),
                version: job.version,
                mode,
                members: Vec::new(),
                sealed: false,
                notified: false,
            });
            if !entry.members.iter().any(|existing| existing == &job.id) {
                entry.members.push(job.id.clone());
            }
        }
    }

    fn has_pending_supervisor_work(&self) -> bool {
        !self.exit_retries.is_empty()
            || !self.discarded_protocols.is_empty()
            || !self.checkout_rollbacks.is_empty()
            || !self.pending_verify_worktree_cleanups.is_empty()
            || !self.pending_remote_seals.is_empty()
            || !self.pending_remote_auto_verifies.is_empty()
            || !self.pending_remote_cancels.is_empty()
            || !self.pending_outcomes.is_empty()
            || !self.pending_auto_verify.is_empty()
            || !self.pending_completions.is_empty()
            || !self.pending_acp_continuations.is_empty()
            || !self.waiting_handoff_turns.is_empty()
            || self.protocols.values().any(ProtocolSession::is_finished)
    }

    fn record_completed_job(&mut self, job_id: &str) {
        if !self.completed_job_order.iter().any(|id| id == job_id) {
            self.completed_job_order.push_back(job_id.to_owned());
        }
    }

    fn record_completed_batch(&mut self, key: (String, String)) {
        if !self.completed_batch_order.iter().any(|item| item == &key) {
            self.completed_batch_order.push_back(key);
        }
    }

    fn is_job_protected(&self, job_id: &str) -> bool {
        let Some(job) = self.jobs.get(job_id) else {
            return false;
        };
        job.phase != Phase::Complete
            || self.pending_outcomes.contains_key(job_id)
            || self.pending_auto_verify.contains_key(job_id)
            || self.pending_completions.contains_key(job_id)
            || self.hosted_remote_jobs.contains_key(job_id)
            || self.protocols.contains_key(&job.session_id)
            || self.remote_sessions.contains_key(&job.session_id)
            || self.sessions.contains_key(&job.session_id)
            || self.closing_rollbacks.contains_key(&job.session_id)
            || self.exited.contains_key(&job.session_id)
            || self.diagnostics.contains_key(job_id)
            || self.diagnostics.contains_key(&job.session_id)
    }

    fn prune_completed_records(&mut self) {
        // Prune settled batches first so they no longer pin completed member jobs.
        let mut protected_batches = BTreeSet::new();
        for (key, batch) in &self.batches {
            let active_member = batch.members.iter().any(|member| {
                self.is_job_protected(member)
                    || self.jobs.values().any(|job| {
                        job.parent.as_deref() == Some(member.as_str())
                            && self.is_job_protected(&job.id)
                    })
            });
            if !batch.notified || active_member {
                protected_batches.insert(key.clone());
            }
        }
        let mut prunable_batches = self
            .batches
            .keys()
            .filter(|key| !protected_batches.contains(*key))
            .count();
        if prunable_batches > MAX_COMPLETED_BATCHES {
            let mut retained = VecDeque::with_capacity(self.completed_batch_order.len());
            while let Some(key) = self.completed_batch_order.pop_front() {
                if !self.batches.contains_key(&key) {
                    continue;
                }
                if !protected_batches.contains(&key) && prunable_batches > MAX_COMPLETED_BATCHES {
                    self.batches.remove(&key);
                    prunable_batches -= 1;
                } else {
                    retained.push_back(key);
                }
            }
            self.completed_batch_order = retained;
        }

        // Now prune completed jobs not pinned by live/exited sessions, diagnostics, remaining batches, or protected children.
        let mut protected_jobs: BTreeSet<String> = self
            .jobs
            .keys()
            .filter(|id| self.is_job_protected(id))
            .cloned()
            .collect();
        for batch in self.batches.values() {
            for member in &batch.members {
                protected_jobs.insert(member.clone());
            }
        }
        let parents: Vec<String> = self
            .jobs
            .values()
            .filter(|job| protected_jobs.contains(&job.id))
            .filter_map(|job| job.parent.clone())
            .collect();
        for parent in parents {
            protected_jobs.insert(parent);
        }
        let mut prunable_jobs = self
            .jobs
            .keys()
            .filter(|id| !protected_jobs.contains(*id))
            .count();
        if prunable_jobs > MAX_COMPLETED_JOBS {
            let mut retained = VecDeque::with_capacity(self.completed_job_order.len());
            while let Some(id) = self.completed_job_order.pop_front() {
                if !self.jobs.contains_key(&id) {
                    continue;
                }
                if !protected_jobs.contains(&id) && prunable_jobs > MAX_COMPLETED_JOBS {
                    self.jobs.remove(&id);
                    self.remote_jobs.remove(&id);
                    prunable_jobs -= 1;
                } else {
                    retained.push_back(id);
                }
            }
            self.completed_job_order = retained;
        }
    }

    fn is_shutting_down(&self) -> bool {
        self.stopping.load(Ordering::Acquire) || self.shutdown_requested.load(Ordering::Acquire)
    }

    fn activate_protocol(&mut self, id: &str) {
        if let Some(session) = self.protocols.get_mut(id) {
            session.activate();
        }
    }

    fn protocol_session(&self, id: &str) -> Result<&ProtocolSession> {
        self.protocols
            .get(id)
            .ok_or_else(|| HostError::invalid("unknown live protocol session"))
    }

    fn discard_launch(&mut self, id: &str) {
        self.registry.revoke(id);
        if let Some(protocol) = self.protocols.remove(id) {
            let wakes = protocol.close_deferred(true);
            self.defer_wakes(wakes);
            self.discarded_protocols.push(protocol);
            if let Some(history) = &self.history
                && let Err(error) = history.discard_start(id)
            {
                self.diagnostics.insert(id.into(), error.to_string());
            }
        }
        self.sessions.remove(id);
        self.session_opening_meta.remove(id);
    }

    fn has_local_workspace(&self, role: Role, workspace: &str) -> bool {
        match role {
            Role::L1 => self.config.level1.id == workspace,
            Role::L2Interactive | Role::L2Handoff => {
                self.config.level2.iter().any(|entry| entry.id == workspace)
            }
            Role::L3 | Role::Verify => self
                .config
                .level3
                .iter()
                .any(|entry| entry.workspace.id == workspace),
        }
    }

    pub(super) fn record_session_opening_meta(
        &mut self,
        session_id: &str,
        meta: SessionOpeningMeta,
    ) {
        let scrubbed = scrub_opening_meta(meta, &self.output_filter);
        self.session_opening_meta
            .insert(session_id.to_owned(), scrubbed.clone());
        if let Some(history) = &self.history
            && let Err(error) = history.set_opening_meta(session_id, scrubbed, &self.output_filter)
        {
            self.diagnostics
                .insert(session_id.into(), error.to_string());
        }
    }

    pub(super) fn clear_session_initial_draft(&mut self, session_id: &str) {
        if let Some(meta) = self.session_opening_meta.get_mut(session_id) {
            meta.initial_draft = None;
        }
        if let Some(history) = &self.history
            && let Err(error) = history.clear_initial_draft(session_id)
        {
            self.diagnostics
                .insert(session_id.into(), error.to_string());
        }
    }

    fn kill_live_session(&mut self, id: &str) -> Result<()> {
        let (wakes, orphaned) = {
            let session = self
                .protocols
                .get(id)
                .ok_or_else(|| HostError::invalid("unknown live session"))?;
            self.killed_sessions.insert(id.to_owned());
            let wakes = session.close_deferred(true);
            (wakes, session.take_orphaned_receipts())
        };
        self.defer_wakes(wakes);
        if !orphaned.is_empty() {
            self.retain_receipts(Ok(orphaned));
        }
        Ok(())
    }

    fn awaiting_approval(&self, id: &str) -> bool {
        self.protocols
            .get(id)
            .is_some_and(ProtocolSession::awaiting_approval)
            || self
                .remote_sessions
                .get(id)
                .is_some_and(|proxy| !proxy.protocol.pending_approvals.is_empty())
    }

    fn live_observability(&self, id: &str) -> Option<Observability> {
        self.protocols
            .get(id)
            .map(ProtocolSession::observed)
            .or_else(|| {
                self.remote_sessions
                    .get(id)
                    .map(|proxy| proxy.observed.clone())
            })
            .or_else(|| self.final_observed.get(id).cloned())
    }

    fn protocol_overview(&self, id: &str) -> Option<ProtocolSessionOverview> {
        self.protocols
            .get(id)
            .map(|protocol| {
                let mut overview = protocol.overview();
                if overview.state == anulus_agent::SessionState::Exited {
                    overview.state = anulus_agent::SessionState::Closing;
                    overview.exit = None;
                }
                overview
            })
            .or_else(|| {
                self.remote_sessions
                    .get(id)
                    .map(|proxy| proxy.protocol.clone())
            })
            .or_else(|| {
                self.closing_rollbacks
                    .get(id)
                    .map(|overview| overview.protocol.clone())
            })
            .or_else(|| {
                self.exited
                    .get(id)
                    .map(|entry| entry.overview.protocol.clone())
            })
    }

    fn governance(&self, identity: &Identity) -> Result<&str> {
        self.sessions
            .get(&identity.session_id)
            .filter(|session| {
                session.role == identity.role && session.workspace == identity.workspace
            })
            .map(|session| session.workspace.as_str())
            .ok_or_else(|| HostError::invalid("session is no longer active"))
    }

    fn child_path(&self, workspace: &str, file: &Path) -> Result<PathBuf> {
        let project = self
            .config
            .project(workspace)
            .map_err(HostError::operation)?;
        let path = resolve_under(&project.path, file).map_err(HostError::operation)?;
        if path == project.path || path.is_dir() {
            return Err(HostError::invalid("path must name a workspace file"));
        }
        Ok(path)
    }

    fn ledger_report_path(&self, workspace: &str, report: &Path) -> Result<PathBuf> {
        let root = &self
            .config
            .project(workspace)
            .map_err(HostError::operation)?
            .path;
        report
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .map_err(HostError::operation)
    }

    fn append(&self, workspace: &str, event: &Event) -> Result<()> {
        let path = self
            .config
            .resolve_ledger_path(workspace, &self.options.host)
            .map_err(HostError::operation)?;
        let mut event = event.clone();
        self.output_filter.scrub_ledger_event(&mut event);
        crate::ledger::append_event(&path, &event).map_err(HostError::operation)?;
        self.ledger_cache.lock().unwrap().invalidate(&path);
        Ok(())
    }

    fn make_event(&self, task: &str, role: Role, kind: EventKind) -> Result<Event> {
        Event::new(self.options.host.clone(), task.into(), role, kind).map_err(HostError::operation)
    }

    fn job_event(
        &self,
        job: &Job,
        kind: EventKind,
        observed: Option<Observability>,
    ) -> Result<Event> {
        let mut event = self.make_event(&job.task, job.role, kind)?;
        event.job_id = Some(job.id.clone());
        event.batch_id.clone_from(&job.batch);
        event.parent_job_id.clone_from(&job.parent);
        event.session_id = Some(job.session_id.clone());
        event.access_mode = (job.role != Role::L2Handoff).then_some(job.access);
        event.brief_version = (job.role != Role::L2Handoff).then_some(job.version);
        event.engine = Some(job.stack.engine.clone());
        event.profile = Some(job.profile.clone());
        event.duration_sec = job.started.map(|start| start.elapsed().as_secs());
        if let Some(observed) = observed {
            event.model_family = observed
                .model
                .as_deref()
                .map(|model| self.observed_family(job, model));
            event.model = observed.model;
            event.engine_session_id = observed.engine_session_id;
            event.usage = observed.usage;
        }
        if event.model.is_none()
            && matches!(
                kind,
                EventKind::Dispatched
                    | EventKind::VerifyStarted
                    | EventKind::HandoffStarted
                    | EventKind::Failed
                    | EventKind::Aborted
            )
        {
            event.model.clone_from(&job.stack.model);
            if !job.stack.model_family.trim().is_empty()
                && job.stack.model_family != crate::routing::UNKNOWN_FAMILY
            {
                event.model_family = Some(job.stack.model_family.clone());
            }
        }
        Ok(event)
    }

    fn observed_family(&self, job: &Job, model: &str) -> String {
        let same = |left: &str, right: &str| {
            let left = left.trim().rsplit('/').next().unwrap_or_default();
            let right = right.trim().rsplit('/').next().unwrap_or_default();
            left.eq_ignore_ascii_case(right)
        };
        let configured = job
            .stack
            .model
            .as_deref()
            .filter(|requested| same(requested, model))
            .map(|_| job.stack.model_family.as_str());
        classify_model_family(
            Some(model),
            configured,
            self.config
                .engines
                .get(&job.stack.engine)
                .and_then(|engine| engine.default_family.as_deref()),
            &self.config.family_rules,
        )
    }

    fn observed(&self, job: &Job) -> Observability {
        self.live_observability(&job.session_id).unwrap_or_default()
    }
}

fn normalize_label(label: Option<String>) -> Option<String> {
    label
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn new_id(prefix: &str) -> Result<String> {
    Ok(format!(
        "{prefix}_{}",
        random_hex::<16>().map_err(HostError::operation)?
    ))
}

fn decode<T: DeserializeOwned>(tool: Tool, value: Value) -> Result<T> {
    T::deserialize(&value).map_err(|error| {
        let message = error.to_string();
        let name = serde_json::to_value(tool).expect("tool names serialize");
        let schema_reason = crate::bus::schema::tools()
            .into_iter()
            .find(|schema| schema["name"] == name)
            .and_then(|schema| schema_error(&schema["inputSchema"], &value));
        let reason = schema_reason.unwrap_or_else(|| {
            // Serde names missing fields from the destination struct. Its other
            // diagnostics may contain caller-supplied data.
            if message.starts_with("missing field `") {
                message
            } else {
                "invalid field type or value".into()
            }
        });
        HostError::invalid(format!("arguments do not match the tool schema: {reason}"))
    })
}

fn schema_error(schema: &Value, value: &Value) -> Option<String> {
    if let Some(expected) = schema["type"].as_str() {
        let matches = match expected {
            "object" => value.is_object(),
            "string" => value.is_string(),
            "array" => value.is_array(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            _ => true,
        };
        if !matches {
            return Some(format!("invalid type, expected {expected}"));
        }
    }
    if let Some(expected) = schema["enum"].as_array()
        && !expected.contains(value)
    {
        return Some(format!(
            "unknown variant, expected one of {}",
            schema["enum"]
        ));
    }
    if let (Some(properties), Some(fields)) = (schema["properties"].as_object(), value.as_object())
    {
        if fields.keys().any(|name| !properties.contains_key(name)) {
            let names = properties
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            return Some(format!("unknown field, expected one of {names}"));
        }
        for field in schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !fields.contains_key(field) {
                return Some(format!("missing field `{field}`"));
            }
        }
        for (name, spec) in properties {
            if let Some(data) = fields.get(name)
                && !data.is_null()
                && let Some(error) = schema_error(spec, data)
            {
                return Some(format!("field `{name}`: {error}"));
            }
        }
    }
    if let Some(items) = value.as_array()
        && let Some(item_schema) = schema.get("items")
    {
        return items
            .iter()
            .find_map(|item| schema_error(item_schema, item));
    }
    None
}

fn path_value(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| HostError::invalid("workspace path is not UTF-8"))
}

fn denied(message: &str) -> HostError {
    GuardrailError::new(crate::ErrorCode::ErrRoleForbidden, message).into()
}

fn line_text(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                ch
            }
        })
        .take(4096)
        .collect()
}

fn current_date() -> chrono::NaiveDate {
    DateTime::<Utc>::from(SystemTime::now()).date_naive()
}

#[cfg(test)]
mod gui_tests;

#[cfg(test)]
mod output_filter_tests {
    use super::*;

    #[test]
    fn remembers_credentials_and_keeps_ordinary_environment_values() {
        let directory = tempfile::tempdir().unwrap();
        let config = Config::parse(
            r#"
[level1]
id = "root"
path = "."

[engines.fixture]
program = "example"
protocol = "acp"

[engines.fixture.protocol_env]
NO_COLOR = "1"
RUST_LOG = "info"
CI = "true"
PRIVATE_KEY = "abc"
AUTH_MODE = "disabled"
example_api_key = "fixture-engine-key"
SERVICE_ENDPOINT = "git+ssh://fixture-service-user:fixture-service-password@service.invalid"

[proxy.profiles.fixture.env]
HTTP_PROXY = "socks5://bob:fixture-proxy-password@proxy.invalid"
NO_PROXY = "internal.example"
PROXY_MODE = "automatic"
"#,
            directory.path(),
            directory.path(),
        )
        .unwrap();
        let filter = RuntimeOutputFilter::default();
        filter.remember_config(&config);
        filter.remember_environment(
            [
                ("ANULUS_SESSION_TOKEN", "xYz"),
                ("UPSTREAM_API_KEY", "fixture-inherited-key"),
                ("https_proxy", "http://proxy.invalid"),
                ("all_proxy", "127.0.0.1:8080"),
                ("no_proxy", "service.invalid"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        );

        for secret in [
            "xYz",
            "fixture-inherited-key",
            "fixture-engine-key",
            "git+ssh://fixture-service-user:fixture-service-password@service.invalid",
            "fixture-service-user",
            "fixture-service-password",
            "socks5://bob:fixture-proxy-password@proxy.invalid",
            "fixture-proxy-password",
            "http://proxy.invalid",
        ] {
            assert_eq!(filter.text(secret.into()), "[redacted]");
        }
        let ordinary = "Step 1: info is true. abc disabled automatic bob internal.example service.invalid 127.0.0.1:8080";
        assert_eq!(filter.text(ordinary.into()), ordinary);
    }
}

#[cfg(test)]
mod multiproject_tests {
    use super::*;
    use crate::ledger::{LedgerDirectory, append_event, read_workspace_ledgers};
    use std::os::unix::fs::symlink;

    fn write_brief(path: &Path, task_id: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!(
                "# Brief\n\n## Scope\nDeliverable whitelist for {task_id}.\n\n## Acceptance\n- A1: pass\n"
            ),
        )
        .unwrap();
    }

    fn sample_event(id: &str, task_id: &str, kind: EventKind, ts: &str) -> Event {
        Event {
            ts: ts.parse().unwrap(),
            event_id: id.into(),
            host: "host-a".into(),
            task_id: task_id.into(),
            job_id: None,
            batch_id: None,
            parent_job_id: None,
            session_id: None,
            engine_session_id: None,
            role: Role::L2Interactive,
            access_mode: None,
            brief_version: None,
            event: kind,
            engine: None,
            model: None,
            model_family: None,
            profile: None,
            artifact_version: None,
            report_path: None,
            reason_code: None,
            duration_sec: None,
            exit_code: None,
            signal: None,
            usage: None,
            summary: None,
        }
    }

    fn make_host(root: &Path) -> (AnulusHost, PathBuf, PathBuf) {
        let domain = root.join("domain");
        let origin = root.join("origin");
        let global = root.join("global");
        let repo_a = root.join("repo-alpha");
        let skills = root.join("skills");
        for dir in [&domain, &origin, &global, &repo_a, &skills] {
            fs::create_dir_all(dir).unwrap();
        }
        let mock = root.join("mock_engine.py");
        fs::write(&mock, "import sys\nsys.exit(0)\n").unwrap();
        let config_src = format!(
            r#"
[level1]
id = "global"
path = {global:?}

[[level2]]
id = "domain"
path = {domain:?}

[[level2]]
id = "origin"
path = {origin:?}

[[level3]]
id = "domain/repo-alpha"
path = {repo_a:?}
level2 = "domain"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}]
default_family = "family-a"
enforce_landlock = false

[engines.verifier]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}]
default_family = "family-b"
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]
verify_standard = [{{ engine = "verifier" }}]
"#
        );
        let config = Config::parse(&config_src, root, root).unwrap();
        let host = AnulusHost::new(
            config,
            HostOptions::new("host-a", PathBuf::from("/usr/bin/false"), skills),
        )
        .unwrap();
        (host, domain, origin)
    }

    #[test]
    fn overview_status_and_ledgers_support_multiproject_workspaces() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (host, domain, _origin) = make_host(&root);

        fs::write(
            domain.join("plan.yaml"),
            "tasks:\n  - id: ROOT-1\n    title: Root Task\n",
        )
        .unwrap();
        fs::create_dir_all(domain.join("alpha/runs")).unwrap();
        fs::write(
            domain.join("alpha/plan.yaml"),
            "workflow:\n  p1_tasks:\n    - id: ALP-1\n      stage: Alpha Stage\n",
        )
        .unwrap();
        fs::create_dir_all(domain.join("group/beta")).unwrap();
        fs::write(
            domain.join("group/beta/plan.yaml"),
            "tasks:\n  - id: BET-1\n    name: Beta Name\n",
        )
        .unwrap();
        fs::create_dir_all(domain.join("broken")).unwrap();
        fs::write(domain.join("broken/plan.yaml"), "tasks: [\n").unwrap();

        // Legacy subproject runs/ merged read-only and deduplicated against root runs/.
        let root_runs = domain.join("runs/host-a.jsonl");
        let dup_event = sample_event(
            "evt-dup",
            "ALP-1",
            EventKind::LightDone,
            "2026-05-01T00:00:00Z",
        );
        let legacy_only = sample_event(
            "evt-leg",
            "LEG-9",
            EventKind::HumanSignedOff,
            "2026-05-01T01:00:00Z",
        );
        append_event(&root_runs, &dup_event).unwrap();
        append_event(&domain.join("alpha/runs/legacy.jsonl"), &dup_event).unwrap();
        append_event(&domain.join("alpha/runs/legacy.jsonl"), &legacy_only).unwrap();

        // Symlinked subproject runs/ must be ignored.
        let outside_runs = root.join("outside-runs");
        fs::create_dir_all(&outside_runs).unwrap();
        append_event(
            &outside_runs.join("ext.jsonl"),
            &sample_event(
                "evt-ext",
                "EXT-1",
                EventKind::LightDone,
                "2026-05-01T02:00:00Z",
            ),
        )
        .unwrap();
        symlink(&outside_runs, domain.join("group/beta/runs")).unwrap();

        let overview = host.overview_status().unwrap();
        assert_eq!(
            overview
                .diagnostics
                .get("domain/broken:plan")
                .map(String::is_empty),
            Some(false)
        );
        assert!(!overview.diagnostics.contains_key("domain/alpha:plan"));

        let root_task = overview
            .tasks
            .iter()
            .find(|task| task.task_id == "ROOT-1")
            .unwrap();
        assert_eq!(root_task.project, None);
        assert_eq!(root_task.plan_path.as_deref(), Some("plan.yaml"));
        assert_eq!(root_task.plan_line, Some(2));

        let alpha_task = overview
            .tasks
            .iter()
            .find(|task| task.task_id == "ALP-1")
            .unwrap();
        assert_eq!(alpha_task.project.as_deref(), Some("alpha"));
        assert_eq!(alpha_task.plan_path.as_deref(), Some("alpha/plan.yaml"));
        assert_eq!(alpha_task.plan_line, Some(3));
        assert_eq!(alpha_task.title, "Alpha Stage");
        assert_eq!(
            alpha_task.derived.status,
            crate::ledger::TaskStatus::Completed
        );

        let beta_task = overview
            .tasks
            .iter()
            .find(|task| task.task_id == "BET-1")
            .unwrap();
        assert_eq!(beta_task.project.as_deref(), Some("group/beta"));
        assert_eq!(beta_task.plan_path.as_deref(), Some("group/beta/plan.yaml"));
        assert_eq!(beta_task.plan_line, Some(2));
        assert_eq!(beta_task.title, "Beta Name");

        // Orphan ledger event from alpha/runs/legacy.jsonl is visible with None plan metadata.
        let orphan = overview
            .tasks
            .iter()
            .find(|task| task.task_id == "LEG-9")
            .unwrap();
        assert_eq!(orphan.project, None);
        assert_eq!(orphan.plan_path, None);
        assert_eq!(orphan.plan_line, None);
        // Symlinked beta/runs must never be merged.
        assert!(!overview.tasks.iter().any(|task| task.task_id == "EXT-1"));

        // Status response includes root + valid subprojects and isolates broken plan.
        let state = host.state.lock().unwrap();
        let identity = Identity {
            session_id: "sess-l2".into(),
            role: Role::L2Interactive,
            workspace: "domain".into(),
        };
        let events = state.read_events(Some("domain")).unwrap();
        assert_eq!(
            events
                .iter()
                .map(|row| row.event.event_id.as_str())
                .collect::<Vec<_>>(),
            ["evt-dup", "evt-leg"]
        );
        let (projects, diagnostics) = state.plan_status(
            Some("domain"),
            &Status {
                workspace: Some("domain".into()),
                job_id: None,
                batch_id: None,
                task_id: None,
                events_limit: Some(10),
                stats: false,
                group_by: None,
                host: None,
            },
            &events,
            &[],
        );
        let _ = identity;
        assert_eq!(projects.len(), 3);
        assert_eq!(projects[0]["plan_path"], json!("plan.yaml"));
        assert!(projects[0].get("project").is_none());
        assert_eq!(projects[1]["project"], json!("alpha"));
        assert_eq!(projects[1]["plan_path"], json!("alpha/plan.yaml"));
        assert_eq!(projects[2]["project"], json!("group/beta"));
        assert_eq!(projects[2]["plan_path"], json!("group/beta/plan.yaml"));
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["project"], json!("broken"));
        drop(state);

        // New writes still target root runs/<host>.jsonl.
        host.record_human_event(
            "domain",
            "ROOT-1",
            EventKind::HumanSignedOff,
            None,
            None,
            "done",
        )
        .unwrap();
        let root_only = read_workspace_ledgers(&[LedgerDirectory {
            workspace: "domain",
            directory: &domain.join("runs"),
        }])
        .unwrap();
        assert!(root_only.iter().any(|row| row.event.task_id == "ROOT-1"));
        let alpha_only = read_workspace_ledgers(&[LedgerDirectory {
            workspace: "domain",
            directory: &domain.join("alpha/runs"),
        }])
        .unwrap();
        assert!(!alpha_only.iter().any(|row| row.event.task_id == "ROOT-1"));
    }

    #[test]
    fn subproject_dispatch_and_handoff_allow_valid_prefixes_and_block_escapes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (host, domain, origin) = make_host(&root);
        let repo_a = root.join("repo-alpha");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();

        let alpha_brief = domain.join("alpha/prompts/ALP-01-v1.md");
        write_brief(&alpha_brief, "ALP-01");
        let nested_brief = domain.join("beta/codex/prompts/BET-01-v1.md");
        write_brief(&nested_brief, "BET-01");
        let deep_brief = domain.join("a/b/c/d/prompts/DEEP-01-v1.md");
        write_brief(&deep_brief, "DEEP-01");
        let hidden_brief = domain.join(".hidden/prompts/HID-01-v1.md");
        write_brief(&hidden_brief, "HID-01");
        let wrong_dir_brief = domain.join("alpha/other/OTH-01-v1.md");
        write_brief(&wrong_dir_brief, "OTH-01");
        let wrong_ext_brief = domain.join("alpha/prompts/EXT-01-v1.txt");
        write_brief(&wrong_ext_brief, "EXT-01");
        let root_brief = domain.join("ROOT-01-v1.md");
        write_brief(&root_brief, "ROOT-01");

        // Symlinked directory and file escapes.
        fs::create_dir_all(domain.join("sym_parent")).unwrap();
        symlink(&outside, domain.join("sym_parent/prompts")).unwrap();
        symlink(&outside, domain.join("sym_proj")).unwrap();
        fs::create_dir_all(domain.join("alpha/prompts")).unwrap();
        let ext_file = outside.join("esc.md");
        write_brief(&ext_file, "ESC-01");
        symlink(&ext_file, domain.join("alpha/prompts/ESC-01-v1.md")).unwrap();

        let mut state = host.state.lock().unwrap();
        let l2_domain = Identity {
            session_id: "sess-domain".into(),
            role: Role::L2Interactive,
            workspace: "domain".into(),
        };
        state.registry.register(
            Credentials::issue(&l2_domain.session_id, l2_domain.role, &l2_domain.workspace)
                .unwrap(),
        );
        state.sessions.insert(
            l2_domain.session_id.clone(),
            Session {
                role: Role::L2Interactive,
                workspace: "domain".into(),
                cwd: domain.clone(),
                engine: "example".into(),
                requested_model: None,
                job_id: None,
                chain: vec!["domain".into()],
                label: None,
            },
        );

        let req =
            |task_id: &str, brief_path: &str, role: Role, report_path: Option<&str>| Dispatch {
                role,
                task_id: task_id.into(),
                brief_version: "v1".into(),
                tier: Tier::Standard,
                brief_path: Some(PathBuf::from(brief_path)),
                report_path: report_path.map(PathBuf::from),
                execution_cwd: repo_a.clone(),
                target_workspace: Some("domain/repo-alpha".into()),
                access_mode: Some(AccessMode::ReadOnly),
                profile: Some("general".into()),
                stack_override: None,
                model_override: None,
                proxy_override: ProxyOverride::FollowRules,
                kind: None,
                parent_job_id: None,
                auto_verify: Some(false),
                verify_profile: None,
                batch_id: None,
                notify_mode: NotifyMode::Each,
                summary: None,
                target_host: None,
                verify_host: None,
            };

        // Valid 1-segment subproject auto-derives report and verify_report.
        let (job, _) = state
            .prepare_dispatch(
                &l2_domain,
                req("ALP-01", "alpha/prompts/ALP-01-v1.md", Role::L3, None),
            )
            .unwrap();
        assert_eq!(job.paths.report, domain.join("alpha/reports/ALP-01-v1.md"));
        assert_eq!(
            job.paths.verify_report,
            domain.join("alpha/reports/ALP-01-v1-verify.md")
        );

        // Valid 2-segment subproject (`beta/codex/prompts/...`).
        let (nested_job, _) = state
            .prepare_dispatch(
                &l2_domain,
                req("BET-01", "beta/codex/prompts/BET-01-v1.md", Role::L3, None),
            )
            .unwrap();
        assert_eq!(
            nested_job.paths.report,
            domain.join("beta/codex/reports/BET-01-v1.md")
        );
        assert_eq!(
            nested_job.paths.verify_report,
            domain.join("beta/codex/reports/BET-01-v1-verify.md")
        );

        // VERIFY inherits parent.report_path subproject prefix.
        let mut dispatched = sample_event(
            "evt-disp",
            "ALP-01",
            EventKind::Dispatched,
            "2026-05-01T00:00:00Z",
        );
        dispatched.role = Role::L3;
        dispatched.job_id = Some("job-alp-l3".into());
        dispatched.brief_version = Some(BriefVersion::FIRST);
        dispatched.report_path = Some(PathBuf::from("alpha/reports/ALP-01-v1.md"));
        let mut delivered = sample_event(
            "evt-del",
            "ALP-01",
            EventKind::Delivered,
            "2026-05-01T00:01:00Z",
        );
        delivered.role = Role::L3;
        delivered.job_id = Some("job-alp-l3".into());
        delivered.brief_version = Some(BriefVersion::FIRST);
        delivered.report_path = Some(PathBuf::from("alpha/reports/ALP-01-v1.md"));
        delivered.engine = Some("example".into());
        delivered.model_family = Some("family-a".into());
        append_event(&domain.join("runs/host-a.jsonl"), &dispatched).unwrap();
        append_event(&domain.join("runs/host-a.jsonl"), &delivered).unwrap();
        let (verify_job, _) = state
            .prepare_dispatch(
                &l2_domain,
                Dispatch {
                    parent_job_id: Some("job-alp-l3".into()),
                    profile: Some("verify_standard".into()),
                    ..req("ALP-01", "alpha/prompts/ALP-01-v1.md", Role::Verify, None)
                },
            )
            .unwrap();
        assert_eq!(
            verify_job.paths.verify_report,
            domain.join("alpha/reports/ALP-01-v1-verify.md")
        );

        // Symlinked reports dir escapes must fail during derivation.
        fs::create_dir_all(domain.join("bad_rep/prompts")).unwrap();
        write_brief(&domain.join("bad_rep/prompts/BR-01-v1.md"), "BR-01");
        symlink(&outside, domain.join("bad_rep/reports")).unwrap();
        assert!(
            state
                .prepare_dispatch(
                    &l2_domain,
                    req("BR-01", "bad_rep/prompts/BR-01-v1.md", Role::L3, None),
                )
                .is_err()
        );

        // Adversarial dispatch cases.
        for bad_brief in [
            "alpha/../alpha/prompts/ALP-01-v1.md",
            "ROOT-01-v1.md",
            "runs/ALP-01-v1.md",
            "plan.yaml",
            "a/b/c/d/prompts/DEEP-01-v1.md",
            ".hidden/prompts/HID-01-v1.md",
            "alpha/other/OTH-01-v1.md",
            "alpha/prompts/EXT-01-v1.txt",
            "sym_parent/prompts/esc.md",
            "sym_proj/esc.md",
            "alpha/prompts/ESC-01-v1.md",
        ] {
            assert!(
                state
                    .prepare_dispatch(&l2_domain, req("BAD-01", bad_brief, Role::L3, None))
                    .is_err(),
                "expected dispatch rejection for {bad_brief}"
            );
        }

        // Handoff validation: allow root, 1-segment, and 2-segment subprojects.
        state.config.confirm_before_dispatch = true;
        let l2_origin = Identity {
            session_id: "sess-origin".into(),
            role: Role::L2Interactive,
            workspace: "origin".into(),
        };
        state.sessions.insert(
            l2_origin.session_id.clone(),
            Session {
                role: Role::L2Interactive,
                workspace: "origin".into(),
                cwd: origin.clone(),
                engine: "example".into(),
                requested_model: None,
                job_id: None,
                chain: vec!["origin".into()],
                label: None,
            },
        );
        for ok_handoff in [
            "handoffs/root.md",
            "alpha/handoffs/sub.md",
            "group/alpha/handoffs/deep.md",
        ] {
            let file = origin.join(ok_handoff);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "# Handoff\n\nObserved issue.\n").unwrap();
            assert!(
                state
                    .handoff(
                        &l2_origin,
                        protocol::Handoff {
                            target_workspace: "domain".into(),
                            handoff_path: PathBuf::from(ok_handoff),
                            kind: protocol::HandoffKind::BugReport,
                            summary: None,
                        },
                    )
                    .is_ok(),
                "expected handoff allowed for {ok_handoff}"
            );
        }
        // Adversarial handoff paths.
        fs::create_dir_all(origin.join("a/b/c/handoffs")).unwrap();
        fs::write(origin.join("a/b/c/handoffs/too-deep.md"), "# deep\n").unwrap();
        fs::create_dir_all(origin.join(".hidden/handoffs")).unwrap();
        fs::write(origin.join(".hidden/handoffs/hid.md"), "# hid\n").unwrap();
        fs::write(origin.join("alpha/handoffs/not-md.txt"), "txt\n").unwrap();
        fs::write(origin.join("root.md"), "# root\n").unwrap();
        fs::create_dir_all(origin.join("sym_ho")).unwrap();
        symlink(
            origin.join("alpha/handoffs"),
            origin.join("sym_ho/handoffs"),
        )
        .unwrap();
        symlink(
            origin.join("alpha/handoffs/sub.md"),
            origin.join("alpha/handoffs/sym.md"),
        )
        .unwrap();
        for bad_handoff in [
            "alpha/../handoffs/root.md",
            "root.md",
            "a/b/c/handoffs/too-deep.md",
            ".hidden/handoffs/hid.md",
            "alpha/handoffs/not-md.txt",
            "alpha/other/sub.md",
            "sym_ho/handoffs/sub.md",
            "alpha/handoffs/sym.md",
        ] {
            assert!(
                state
                    .handoff(
                        &l2_origin,
                        protocol::Handoff {
                            target_workspace: "domain".into(),
                            handoff_path: PathBuf::from(bad_handoff),
                            kind: protocol::HandoffKind::BugReport,
                            summary: None,
                        },
                    )
                    .is_err(),
                "expected handoff rejection for {bad_handoff}"
            );
        }
        drop(state);
    }

    fn init_git_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let run = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        fs::write(dir.join("README.md"), "# repo\n").unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/file.txt"), "hello\n").unwrap();
        run(&["add", "."]);
        run(&[
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=tester@example.com",
            "commit",
            "-m",
            "initial",
        ]);
    }

    #[test]
    fn container_level3_handoff_isolates_child_repos_and_blocks_escapes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let container = root.join("repos");
        let repo_a = container.join("repo-a");
        let repo_b = container.join("repo-b");
        let plain_dir = container.join("plain-dir");
        let outside_repo = root.join("outside-repo");
        let outside_sub = outside_repo.join("sub");
        let domain = root.join("domain");
        let global = root.join("global");
        let skills = root.join("skills");

        init_git_repo(&repo_a);
        init_git_repo(&repo_b);
        // Dirty repo-b must not interfere with isolating clean repo-a.
        fs::write(repo_b.join("dirty.txt"), "uncommitted\n").unwrap();
        fs::create_dir_all(&plain_dir).unwrap();
        init_git_repo(&outside_repo);
        fs::create_dir_all(&outside_sub).unwrap();
        fs::create_dir_all(&domain).unwrap();
        fs::create_dir_all(&global).unwrap();
        fs::create_dir_all(&skills).unwrap();

        // Embedded linked worktree inside container pointing to outside-repo must be rejected.
        let escaped_wt = container.join("escaped-wt");
        let add_escaped = std::process::Command::new("git")
            .arg("-C")
            .arg(&outside_repo)
            .args([
                "worktree",
                "add",
                "-b",
                "ext-branch",
                escaped_wt.to_str().unwrap(),
                "HEAD",
            ])
            .output()
            .unwrap();
        assert!(add_escaped.status.success());

        // Linked worktree of outside_repo outside container (testing external parent sub-dir rejection).
        let outside_wt = root.join("outside-wt");
        let add_outside_wt = std::process::Command::new("git")
            .arg("-C")
            .arg(&outside_repo)
            .args([
                "worktree",
                "add",
                "-b",
                "ext-wt-branch",
                outside_wt.to_str().unwrap(),
                "HEAD",
            ])
            .output()
            .unwrap();
        assert!(add_outside_wt.status.success());

        // 1. Container level3: plan_handoff_write isolates repo-a and repo-a/sub cleanly.
        assert!(!git::linked_worktree(&repo_a, &container));
        assert_eq!(
            git::plan_handoff_write(None, &repo_a, &container).unwrap(),
            git::WorktreePlan::CreateIsolated {
                repo_root: repo_a.clone(),
                subdir: PathBuf::new(),
            }
        );
        assert_eq!(
            git::plan_handoff_write(None, &repo_a.join("sub"), &container).unwrap(),
            git::WorktreePlan::CreateIsolated {
                repo_root: repo_a.clone(),
                subdir: PathBuf::from("sub"),
            }
        );

        let created = git::create_isolated_worktree(None, &repo_a, Path::new(""), "HO-01").unwrap();
        assert!(created.worktree_dir.starts_with(&container));
        let wt_name = created.worktree_dir.file_name().unwrap().to_str().unwrap();
        assert!(wt_name.starts_with("repo-a-handoff-ho-01-"));
        assert!(created.branch.starts_with("handoff/ho-01-"));

        // 2. Existing linked worktree of repo-a inside container is recognized and reused.
        assert!(git::linked_worktree(&created.worktree_dir, &container));
        assert_eq!(
            git::plan_handoff_write(None, &created.worktree_dir, &container).unwrap(),
            git::WorktreePlan::ReuseLinked {
                branch: Some(created.branch.clone()),
            }
        );

        // Linked worktree of repo-a living outside the container is also recognized as belonging to repo-a.
        let external_sibling_wt = root.join("repo-a-external-wt");
        let add_repo_a_wt = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_a)
            .args([
                "worktree",
                "add",
                "-b",
                "handoff/ext-reuse",
                external_sibling_wt.to_str().unwrap(),
                "HEAD",
            ])
            .output()
            .unwrap();
        assert!(add_repo_a_wt.status.success());
        assert!(git::linked_worktree(&external_sibling_wt, &container));
        assert_eq!(
            git::plan_handoff_write(None, &external_sibling_wt, &container).unwrap(),
            git::WorktreePlan::ReuseLinked {
                branch: Some("handoff/ext-reuse".to_owned()),
            }
        );

        // 3. Pure non-git directory inside container uses DirectNonGit; corrupt .git markers stay rejected.
        assert_eq!(
            git::plan_handoff_write(None, &plain_dir, &container).unwrap(),
            git::WorktreePlan::DirectNonGit
        );
        let corrupt_git = container.join("corrupt-git");
        let corrupt_sub = corrupt_git.join("nested");
        fs::create_dir_all(&corrupt_sub).unwrap();
        fs::write(
            corrupt_git.join(".git"),
            "gitdir: /nonexistent/anulus-corrupt-git\n",
        )
        .unwrap();
        for candidate in [&corrupt_git, &corrupt_sub] {
            let err = git::plan_handoff_write(None, candidate, &container).unwrap_err();
            assert_eq!(err.response()["error_code"], "ERR_DIRTY_WORKTREE");
            let message = err.to_string();
            assert!(
                message.contains("invalid .git marker")
                    || message.contains("cannot inspect Git worktree"),
                "unexpected error message: {message}"
            );
        }

        // 4. Embedded linked worktree pointing to outside-repo is NOT trusted and is rejected.
        assert!(!git::linked_worktree(&escaped_wt, &container));
        let escaped_err = git::plan_handoff_write(None, &escaped_wt, &container).unwrap_err();
        assert_eq!(escaped_err.response()["error_code"], "ERR_DIRTY_WORKTREE");
        assert!(
            escaped_err
                .to_string()
                .contains("is not a standalone git repository root")
        );

        // 5. level3 pointing to a subdirectory of an external parent repo is still strictly rejected.
        for candidate in [&outside_sub, &outside_wt.join("sub")] {
            assert!(!git::linked_worktree(candidate, &outside_sub));
            let err = git::plan_handoff_write(None, candidate, &outside_sub).unwrap_err();
            assert_eq!(err.response()["error_code"], "ERR_DIRTY_WORKTREE");
            assert!(
                err.to_string()
                    .contains("is not a standalone git repository root")
            );
        }

        // 6. Full dispatch prepare path for L2_HANDOFF against container level3 succeeds on both tracks.
        let mock = root.join("mock_engine.py");
        fs::write(&mock, "import sys\nsys.exit(0)\n").unwrap();
        let config_src = format!(
            r#"
[level1]
id = "global"
path = {global:?}

[[level2]]
id = "domain"
path = {domain:?}

[[level3]]
id = "repos"
path = {container:?}
level2 = "domain"

[engines.example]
program = "python3"
adapter = "generic"
home_mode = "isolated"
protocol = "acp"
protocol_args = ["-u", {mock:?}]
default_family = "family-a"
enforce_landlock = false

[profiles]
general = [{{ engine = "example" }}]
"#
        );
        let config = Config::parse(&config_src, &root, &root).unwrap();
        let host = AnulusHost::new(
            config,
            HostOptions::new("host-a", PathBuf::from("/usr/bin/false"), skills),
        )
        .unwrap();
        let brief_a = domain.join("prompts/HO-A-v1.md");
        write_brief(&brief_a, "HO-A");
        let brief_b = domain.join("prompts/HO-B-v1.md");
        write_brief(&brief_b, "HO-B");

        let mut state = host.state.lock().unwrap();
        let handoff_id = Identity {
            session_id: "sess-ho".into(),
            role: Role::L2Handoff,
            workspace: "domain".into(),
        };
        state.registry.register(
            Credentials::issue(
                &handoff_id.session_id,
                handoff_id.role,
                &handoff_id.workspace,
            )
            .unwrap(),
        );
        state.sessions.insert(
            handoff_id.session_id.clone(),
            Session {
                role: Role::L2Handoff,
                workspace: "domain".into(),
                cwd: domain.clone(),
                engine: "example".into(),
                requested_model: None,
                job_id: Some("job-ho".into()),
                chain: vec!["origin".into(), "domain".into()],
                label: None,
            },
        );
        let make_dispatch = |task_id: &str, brief: &str, cwd: PathBuf| Dispatch {
            role: Role::L3,
            task_id: task_id.into(),
            brief_version: "v1".into(),
            tier: Tier::Standard,
            brief_path: Some(PathBuf::from(brief)),
            report_path: None,
            execution_cwd: cwd,
            target_workspace: Some("repos".into()),
            access_mode: Some(AccessMode::Write),
            profile: Some("general".into()),
            stack_override: None,
            model_override: None,
            proxy_override: ProxyOverride::FollowRules,
            kind: None,
            parent_job_id: None,
            auto_verify: Some(false),
            verify_profile: None,
            batch_id: None,
            notify_mode: NotifyMode::Each,
            summary: None,
            target_host: None,
            verify_host: None,
        };

        let (job_a, root_a) = state
            .prepare_dispatch(
                &handoff_id,
                make_dispatch("HO-A", "prompts/HO-A-v1.md", repo_a.clone()),
            )
            .unwrap();
        assert_eq!(job_a.cwd, repo_a);
        assert_eq!(root_a, container);

        let (job_b, root_b) = state
            .prepare_dispatch(
                &handoff_id,
                make_dispatch("HO-B", "prompts/HO-B-v1.md", created.worktree_dir.clone()),
            )
            .unwrap();
        assert_eq!(job_b.cwd, created.worktree_dir);
        assert_eq!(root_b, container);
        assert_eq!(
            git::plan_handoff_write(None, &job_a.cwd, &root_a).unwrap(),
            git::WorktreePlan::CreateIsolated {
                repo_root: repo_a.clone(),
                subdir: PathBuf::new(),
            }
        );
        assert_eq!(
            git::plan_handoff_write(None, &job_b.cwd, &root_b).unwrap(),
            git::WorktreePlan::ReuseLinked {
                branch: Some(created.branch.clone()),
            }
        );
        drop(state);

        git::rollback_isolated_worktree(None, &created);
        let _ = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_a)
            .args([
                "worktree",
                "remove",
                "--force",
                external_sibling_wt.to_str().unwrap(),
            ])
            .output();
    }

    #[test]
    fn build_timeouts_keeps_idle_disabled_unless_explicit() {
        let root = tempfile::tempdir().unwrap();
        let parse = |extra: &str| {
            Config::parse(
                &format!("{extra}{}", crate::config::EXAMPLE_TOML),
                root.path(),
                root.path(),
            )
            .unwrap()
        };

        let defaults = build_timeouts(&parse(""));
        assert_eq!(defaults.first_response, Duration::from_secs(300));
        assert_eq!(defaults.turn_idle, None);
        assert_eq!(defaults.turn, None);

        let short_first = build_timeouts(&parse("first_response_timeout_sec = 120\n"));
        assert_eq!(short_first.first_response, Duration::from_secs(120));
        assert_eq!(short_first.turn_idle, None);

        let high_first = build_timeouts(&parse("first_response_timeout_sec = 900\n"));
        assert_eq!(high_first.first_response, Duration::from_secs(900));
        assert_eq!(high_first.turn_idle, None);

        let explicit_idle = build_timeouts(&parse(
            "first_response_timeout_sec = 900\nturn_idle_timeout_sec = 120\nturn_timeout_sec = 1800\n",
        ));
        assert_eq!(explicit_idle.first_response, Duration::from_secs(900));
        assert_eq!(explicit_idle.turn_idle, Some(Duration::from_secs(120)));
        assert_eq!(explicit_idle.turn, Some(Duration::from_secs(1800)));
    }
}
