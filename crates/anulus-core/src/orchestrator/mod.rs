//! The host owns authentication, the live PTYs and the dispatch state machine.

mod dispatch;
mod outcome;
mod overview;
mod protocol;
mod status;
pub use overview::{
    BatchOverview, HostOverview, PendingDispatch, SessionOverview, TaskOverview, WorkspaceOverview,
};
pub use status::read_configured_ledgers;

use crate::{
    Config, GuardrailError, Role,
    bus::{Bus, Credentials, Identity, Registry, random_hex, unauthorized},
    config::{ProxyOverride, TaskPaths, resolve_proxy_plan},
    engines::{EngineAdapter, EngineLaunchPlan, Observability},
    guardrails::{
        BriefVersion, DispatchKind, OutcomeStatus, Tool, WorkspaceLockTable, check_permission,
    },
    ledger::{AccessMode, Event, EventKind, ReasonCode, Tier},
    paths::{identifier, resolve_under},
    routing::{
        LaunchMode, SelectedStack, StackCandidate, classify_model_family, select_l3_candidate,
    },
    runtime::{PtyPool, PtySession, PtySnapshot},
};
use chrono::{DateTime, Utc};
use portable_pty::PtySize;
use protocol::{Dispatch, NotifyMode, Outcome, Record, Reply, Status};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

const TICK: Duration = Duration::from_millis(25);
const EXIT_ATTEMPTS: u8 = 3;
const RETIRE_GRACE: Duration = Duration::from_millis(500);

#[derive(Clone)]
pub struct HostOptions {
    pub host: String,
    pub mcp_program: PathBuf,
    /// Root containing the installed level1-core, level2-core, level3-core and verify-core skills.
    pub skills_root: PathBuf,
    pub pty_size: PtySize,
}

impl HostOptions {
    pub fn new(host: impl Into<String>, mcp_program: PathBuf, skills_root: PathBuf) -> Self {
        Self {
            host: host.into(),
            mcp_program,
            skills_root,
            pty_size: PtySize {
                rows: 36,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            },
        }
    }
}

pub struct SessionRequest {
    pub role: Role,
    pub workspace: String,
    pub profile: String,
    pub mode: LaunchMode,
    pub stack_override: Vec<StackCandidate>,
    pub model_override: Option<String>,
    pub proxy_override: ProxyOverride,
}

impl SessionRequest {
    pub fn new(role: Role, workspace: impl Into<String>, profile: impl Into<String>) -> Self {
        Self {
            role,
            workspace: workspace.into(),
            profile: profile.into(),
            mode: LaunchMode::Tui,
            stack_override: Vec::new(),
            model_override: None,
            proxy_override: ProxyOverride::FollowRules,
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
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    fn operation(error: impl std::fmt::Display) -> Self {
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

pub struct AnulusHost {
    bus: Option<Bus>,
    state: Arc<Mutex<State>>,
    stopping: Arc<AtomicBool>,
    supervisor: Option<JoinHandle<()>>,
}

impl AnulusHost {
    pub fn new(config: Config, options: HostOptions) -> Result<Self> {
        if !identifier(&options.host)
            || !options.mcp_program.is_absolute()
            || !options.skills_root.is_absolute()
            || options.pty_size.rows == 0
            || options.pty_size.cols == 0
        {
            return Err(HostError::invalid(
                "host requires a valid host ID, absolute executable and skills paths, and a nonzero PTY size",
            ));
        }
        let registry = Arc::new(Registry::default());
        let state = Arc::new(Mutex::new(State {
            config,
            options,
            registry: registry.clone(),
            bus_address: String::new(),
            locks: WorkspaceLockTable::default(),
            pool: PtyPool::default(),
            sessions: BTreeMap::new(),
            exited: BTreeMap::new(),
            exit_retries: BTreeMap::new(),
            jobs: BTreeMap::new(),
            batches: BTreeMap::new(),
            retired: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
        }));
        let weak = Arc::downgrade(&state);
        let bus = Bus::start(registry, move |identity, tool, args| {
            weak.upgrade().map_or_else(unauthorized, |state| {
                state.lock().unwrap().call(&identity, tool, args)
            })
        })
        .map_err(HostError::operation)?;
        state.lock().unwrap().bus_address = bus.address();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_signal = stopping.clone();
        let managed = state.clone();
        let supervisor = thread::Builder::new()
            .name("anulus-supervisor".into())
            .spawn(move || {
                while !stop_signal.load(Ordering::Acquire) {
                    managed.lock().unwrap().tick();
                    thread::park_timeout(TICK);
                }
            })
            .map_err(HostError::operation)?;
        Ok(Self {
            bus: Some(bus),
            state,
            stopping,
            supervisor: Some(supervisor),
        })
    }

    pub fn bus_address(&self) -> String {
        self.bus.as_ref().expect("host owns its bus").address()
    }

    pub fn open_session(&self, request: SessionRequest) -> Result<String> {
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
        let id = new_id("sess")?;
        let chain = vec![request.workspace.clone()];
        state.spawn(SessionLaunch {
            id: &id,
            role: request.role,
            workspace: &request.workspace,
            cwd: &cwd,
            stack: &stack,
            mode: request.mode,
            proxy_override: &request.proxy_override,
            chain: &chain,
            job: None,
        })?;
        Ok(id)
    }

    pub fn confirm_dispatch(&self, job_id: &str, allow: bool) -> Result<Value> {
        self.state.lock().unwrap().confirm(job_id, allow)
    }

    pub fn session_snapshot(&self, id: &str) -> Option<PtySnapshot> {
        self.state
            .lock()
            .unwrap()
            .pool
            .get(id)
            .map(PtySession::snapshot)
    }

    pub fn terminal_output(&self, id: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .pool
            .get(id)
            .map(PtySession::output_tail)
    }

    pub fn subscribe_output(&self, id: &str) -> Option<std::sync::mpsc::Receiver<Vec<u8>>> {
        self.state
            .lock()
            .unwrap()
            .pool
            .get(id)
            .map(PtySession::subscribe_output)
    }

    pub fn subscribe_output_with_tail(
        &self,
        id: &str,
    ) -> Option<(Vec<u8>, std::sync::mpsc::Receiver<Vec<u8>>)> {
        let state = self.state.lock().unwrap();
        if let Some(session) = state.pool.get(id) {
            return Some(session.subscribe_output_with_tail());
        }
        state.exited.get(id).map(|(_, tail)| {
            let (_, receiver) = std::sync::mpsc::channel();
            (tail.clone(), receiver)
        })
    }

    pub fn resize(&self, id: &str, size: PtySize) -> Result<()> {
        self.with_session(id, |session| {
            session.resize(size).map_err(HostError::operation)
        })
    }

    pub fn write_user(&self, id: &str, bytes: &[u8]) -> Result<()> {
        self.with_session(id, |session| {
            session.write_user(bytes).map_err(HostError::operation)
        })
    }

    pub fn kill_session(&self, id: &str) -> Result<()> {
        self.with_session(id, |session| session.kill().map_err(HostError::operation))
    }

    pub fn set_interaction(
        &self,
        id: &str,
        editor_empty: bool,
        focused: bool,
        busy: Option<bool>,
    ) -> Result<()> {
        self.with_session(id, |session| {
            session.set_interaction(editor_empty, focused, busy);
            Ok(())
        })
    }

    pub fn deliver_pending(&self, id: &str) -> Result<()> {
        self.with_session(id, |session| {
            session.force_delivery();
            Ok(())
        })
    }

    fn with_session<T>(
        &self,
        id: &str,
        action: impl FnOnce(&mut PtySession) -> Result<T>,
    ) -> Result<T> {
        let mut state = self.state.lock().unwrap();
        let session = state
            .pool
            .get_mut(id)
            .ok_or_else(|| HostError::invalid("unknown live session"))?;
        action(session)
    }
}

impl Drop for AnulusHost {
    fn drop(&mut self) {
        drop(self.bus.take());
        self.stopping.store(true, Ordering::Release);
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.thread().unpark();
            let _ = supervisor.join();
        }
    }
}

struct Session {
    cwd: PathBuf,
    engine: String,
    requested_model: Option<String>,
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
    mode: LaunchMode,
    proxy_override: &'a ProxyOverride,
    chain: &'a [String],
    job: Option<&'a Job>,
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
    paths: TaskPaths,
    chain: Vec<String>,
    stack: SelectedStack,
    profile: String,
    proxy: ProxyOverride,
    batch: Option<String>,
    parent: Option<String>,
    auto_verify: bool,
    verify_profile: Option<String>,
    phase: Phase,
    started: Option<Instant>,
    summary: Option<String>,
    result: Option<JobResult>,
    gap_replies: u32,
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

struct State {
    config: Config,
    options: HostOptions,
    registry: Arc<Registry>,
    bus_address: String,
    locks: WorkspaceLockTable,
    pool: PtyPool,
    sessions: BTreeMap<String, Session>,
    exited: BTreeMap<String, (SessionOverview, Vec<u8>)>,
    exit_retries: BTreeMap<String, (u8, Instant)>,
    jobs: BTreeMap<String, Job>,
    batches: BTreeMap<(String, String), Batch>,
    retired: BTreeMap<String, Instant>,
    diagnostics: BTreeMap<String, String>,
}

impl State {
    fn call(&mut self, identity: &Identity, tool: Tool, args: Value) -> Value {
        if !self.registry.contains(&identity.session_id) {
            return unauthorized();
        }
        use Tool::*;
        let result = check_permission(identity.role, tool).map_err(HostError::from).and_then(|()| {
            match tool {
                AnulusDispatch => self.dispatch(identity, decode::<Dispatch>(args)?),
                AnulusReply => self.reply(identity, decode::<Reply>(args)?),
                AnulusReportOutcome => self.outcome(identity, decode::<Outcome>(args)?),
                AnulusRecordEvent => self.record(identity, decode::<Record>(args)?),
                AnulusStatus => self.status(identity, decode::<Status>(args)?),
                AnulusHandoff => Ok(json!({"ok":false,"error_code":"ERR_NOT_IMPLEMENTED","message":"anulus_handoff is reserved for v0.2"})),
            }
        });
        result.unwrap_or_else(|error| error.response())
    }

    fn spawn(&mut self, launch: SessionLaunch<'_>) -> Result<()> {
        let SessionLaunch {
            id,
            role,
            workspace,
            cwd,
            stack,
            mode,
            proxy_override,
            chain,
            job,
        } = launch;
        let engine = &self.config.engines[&stack.engine];
        let credentials = Credentials::issue(id, role, workspace).map_err(HostError::operation)?;
        let mut env = credentials.environment(&self.bus_address);
        let skill = match role {
            Role::L1 => "level1-core",
            Role::L2Interactive | Role::L2Handoff => "level2-core",
            Role::L3 => "level3-core",
            Role::Verify => "verify-core",
        };
        env.insert(
            "ANULUS_SKILL_PATH".into(),
            path_value(&self.options.skills_root.join(skill).join("SKILL.md"))?,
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
        for (key, value) in [
            (
                "ANULUS_BRIEF_PATH",
                job.map(|job| job.paths.brief.as_path()),
            ),
            (
                "ANULUS_REPORT_PATH",
                job.map(|job| job.paths.report.as_path()),
            ),
            (
                "ANULUS_VERIFY_REPORT_PATH",
                job.filter(|job| job.role == Role::Verify)
                    .map(|job| job.paths.verify_report.as_path()),
            ),
            (
                "ANULUS_EVIDENCE_DIR",
                job.map(|job| job.paths.evidence.as_path()),
            ),
        ] {
            env.insert(
                key.into(),
                value.map(path_value).transpose()?.unwrap_or_default(),
            );
        }
        env.insert(
            "ANULUS_ACCESS_MODE".into(),
            if job.is_some_and(|job| job.access == AccessMode::ReadOnly) || role == Role::Verify {
                "read_only"
            } else {
                "write"
            }
            .into(),
        );
        if let Some(job) = job {
            fs::create_dir_all(&job.paths.evidence).map_err(HostError::operation)?;
        }
        let spec = stack
            .launch_spec(&self.config, mode)
            .map_err(HostError::operation)?;
        let proxy = resolve_proxy_plan(
            &self.config.proxy,
            &stack.engine,
            stack.model.as_deref(),
            Some(&stack.model_family),
            engine.default_family.as_deref(),
            proxy_override,
        )
        .map_err(HostError::operation)?;
        let mut plan = EngineLaunchPlan::prepare(
            EngineAdapter::for_engine(&stack.engine),
            spec,
            cwd,
            &self.options.mcp_program,
            env,
            &proxy,
        )
        .map_err(HostError::operation)?;
        if job.is_some_and(|job| job.access == AccessMode::ReadOnly) || role == Role::Verify {
            let writable = job.map(|job| {
                let report = dispatch::result_path(role, &job.paths);
                [
                    report.parent().expect("resolved report has a parent"),
                    job.paths.evidence.as_path(),
                ]
            });
            plan.protect_execution(
                &self.options.mcp_program,
                writable
                    .as_slice()
                    .first()
                    .map(|dirs| dirs.as_slice())
                    .unwrap_or_default(),
            )
            .map_err(HostError::operation)?;
        }
        let prompt = job.map(|_| plan.session_prompt(role));
        self.registry.register(credentials);
        let attempt = (|| {
            let mut session =
                PtySession::spawn(plan, self.options.pty_size, engine.pty_inject.clone(), None)
                    .map_err(HostError::operation)?;
            if let Some(prompt) = prompt {
                session.enqueue(prompt).map_err(HostError::operation)?;
            }
            self.pool
                .insert(id.into(), session)
                .map_err(HostError::operation)
        })();
        if attempt.is_err() {
            self.registry.revoke(id);
        }
        attempt?;
        self.sessions.insert(
            id.into(),
            Session {
                cwd: cwd.into(),
                engine: stack.engine.clone(),
                requested_model: stack.model.clone(),
                role,
                workspace: workspace.into(),
                chain: chain.to_vec(),
                job_id: job.map(|job| job.id.clone()),
            },
        );
        Ok(())
    }

    fn tick(&mut self) {
        let ids: Vec<_> = self.pool.ids().map(str::to_owned).collect();
        for id in ids {
            let Some(session) = self.pool.get_mut(&id) else {
                continue;
            };
            if self
                .retired
                .get(&id)
                .is_some_and(|when| Instant::now() >= *when)
            {
                let _ = session.kill();
            }
            match session.poll_exit() {
                Ok(Some(exit)) => {
                    self.finish_exit(&id, exit);
                }
                Ok(None) if !self.retired.contains_key(&id) => {
                    if let Err(error) = session.schedule_input(&self.config.approval) {
                        self.diagnostics.insert(id, error.to_string());
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    self.diagnostics.insert(id, error.to_string());
                }
            }
        }
    }

    fn finish_exit(&mut self, id: &str, exit: crate::runtime::PtyExit) {
        self.registry.revoke(id);
        let (attempts, deadline) = self
            .exit_retries
            .get(id)
            .copied()
            .unwrap_or((0, Instant::now()));
        if Instant::now() < deadline {
            return;
        }
        if let Err(error) = self.on_exit(id, exit.clone()) {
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
            self.finish_unlogged_exit(id, exit);
        }
        if let Some(pty) = self.pool.remove(id)
            && let Some(session) = self.sessions.remove(id)
        {
            let overview = self.session_overview(id, &session, &pty);
            self.exited.insert(id.into(), (overview, pty.output_tail()));
        }
        self.exit_retries.remove(id);
        self.retired.remove(id);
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

    fn append(&self, workspace: &str, event: &Event) -> Result<()> {
        let path = self
            .config
            .resolve_ledger_path(workspace, &self.options.host)
            .map_err(HostError::operation)?;
        crate::ledger::append_event(&path, event).map_err(HostError::operation)
    }

    fn make_event(&self, task: &str, role: Role, kind: EventKind) -> Result<Event> {
        Ok(Event {
            ts: DateTime::<Utc>::from(SystemTime::now()).fixed_offset(),
            event_id: new_id("evt")?,
            host: self.options.host.clone(),
            task_id: task.into(),
            job_id: None,
            parent_job_id: None,
            batch_id: None,
            session_id: None,
            engine_session_id: None,
            role,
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
        })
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
        event.access_mode = Some(job.access);
        event.brief_version = Some(job.version);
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
            self.config.engines[&job.stack.engine]
                .default_family
                .as_deref(),
            &self.config.family_rules,
        )
    }

    fn observed(&self, job: &Job) -> Observability {
        self.pool
            .get(&job.session_id)
            .map(PtySession::observe)
            .unwrap_or_default()
    }
}

fn new_id(prefix: &str) -> Result<String> {
    Ok(format!(
        "{prefix}_{}",
        random_hex::<16>().map_err(HostError::operation)?
    ))
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|_| HostError::invalid("arguments do not match the tool schema"))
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
