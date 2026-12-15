use super::*;
use crate::{
    config::{
        HomeMode, ProtocolKind, ProtocolPermissionMode,
        proxy::{apply_proxy_to_protocol, launch_program},
    },
    ledger::Usage,
};
use anulus_agent::{
    Adapter, AgentEvent, AgentRuntime, ApprovalDecision, ApprovalId, Capabilities, EngineSessionId,
    ErrorCode, ExitOutcome, McpServer, PermissionMode, RuntimeError, SessionConfig, SessionHandle,
    SessionState, TurnId, TurnInput, TurnUsage, UsageScope,
};
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
};

const HISTORY_LIMIT: usize = 4096;
const INBOX_LIMIT: usize = 256;
const MAX_PROMPT_BYTES: usize = 128 * 1024;
const WORKER_POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SessionExit {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    User,
    Dispatch,
    Receipt,
    Reply,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostSessionEvent {
    TurnSubmitted {
        turn: TurnId,
        text: String,
        origin: TurnOrigin,
    },
    Agent(AgentEvent),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProtocolSessionOverview {
    pub protocol: ProtocolKind,
    pub state: SessionState,
    pub pending_approvals: Vec<u64>,
    pub pending_inbox_count: usize,
    pub active_turn: Option<u64>,
    pub capabilities: Option<Capabilities>,
    pub engine_session_id: Option<String>,
    pub exit: Option<SessionExit>,
}

struct QueuedTurn {
    text: String,
    origin: TurnOrigin,
}

pub(super) struct ProtocolLaunch {
    pub kind: ProtocolKind,
    pub config: SessionConfig,
    pub external_id: Option<EngineSessionId>,
    pub initial_prompt: Option<String>,
    pub home_mode: HomeMode,
    pub isolate_omp: bool,
    pub read_only_launcher: Option<PathBuf>,
    pub writable: Vec<PathBuf>,
    pub secret_token: Option<String>,
}

impl ProtocolLaunch {
    pub fn from_session(
        state: &State,
        launch: &SessionLaunch<'_>,
        mut identity_env: BTreeMap<String, String>,
        proxy: &crate::config::ProxyPlan,
        initial_prompt: Option<String>,
        read_only: bool,
    ) -> Result<Self> {
        let engine_id = &launch.stack.engine;
        let engine = &state.config.engines[engine_id];
        let kind = state.config.effective_protocol(engine_id);
        let adapter = match kind {
            ProtocolKind::Acp => Adapter::Acp,
            ProtocolKind::Codex => Adapter::Codex,
        };
        let spec = launch
            .stack
            .protocol_launch_spec(&state.config, read_only)
            .map_err(HostError::operation)?;
        let program_path = launch_program(&spec.program, launch.cwd);
        if program_path.components().count() > 1 && !program_path.is_file() {
            return Err(HostError::operation(format!(
                "engine executable not found: {}",
                program_path.display()
            )));
        }
        let parent: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        let mut env: BTreeMap<OsString, Option<OsString>> = parent
            .keys()
            .filter(|key| key.as_encoded_bytes().starts_with(b"ANULUS_"))
            .map(|key| (key.clone(), None))
            .collect();
        env.extend(
            engine
                .protocol_env
                .iter()
                .map(|(key, value)| (key.into(), Some(value.into()))),
        );
        env.extend(
            engine
                .protocol_env_unset
                .iter()
                .map(|key| (key.into(), None)),
        );
        identity_env.insert("ANULUS_EXECUTION_CWD".into(), path_value(launch.cwd)?);
        identity_env.insert(
            "ANULUS_MCP_PROGRAM".into(),
            path_value(&state.options.mcp_program)?,
        );
        let secret_token = identity_env.get("ANULUS_SESSION_TOKEN").cloned();
        let mcp = McpServer::Stdio {
            name: "anulus".into(),
            command: state.options.mcp_program.clone(),
            args: vec!["mcp".into()],
            env: identity_env
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
            auto_approve: true,
        };
        let command = apply_proxy_to_protocol(
            program_path,
            spec.args.into_iter().map(OsString::from).collect(),
            proxy,
            &parent,
            env,
        );
        let permission_mode = if read_only && adapter == Adapter::Codex {
            PermissionMode::ReadOnly
        } else {
            match engine.protocol_permission_mode.unwrap_or_default() {
                ProtocolPermissionMode::Interactive => PermissionMode::Interactive,
                ProtocolPermissionMode::AutoApprove => PermissionMode::AutoApprove,
                ProtocolPermissionMode::ReadOnly => PermissionMode::ReadOnly,
            }
        };
        let writable: Vec<PathBuf> = launch
            .job
            .filter(|job| job.role != Role::L2Handoff)
            .map(|job| {
                let report = dispatch::result_path(job.role, &job.paths);
                vec![
                    report
                        .parent()
                        .expect("resolved report has a parent")
                        .into(),
                    job.paths.evidence.clone(),
                ]
            })
            .unwrap_or_default();
        let mut codex_extra_config = BTreeMap::new();
        if adapter == Adapter::Codex {
            let mut projects = serde_json::Map::new();
            projects.insert(path_value(launch.cwd)?, json!({"trust_level":"trusted"}));
            codex_extra_config.insert("projects".into(), Value::Object(projects));
            let workspace_write = engine
                .codex_sandbox
                .as_deref()
                .map_or(permission_mode != PermissionMode::ReadOnly, |sandbox| {
                    sandbox == "workspace-write"
                });
            if workspace_write && !writable.is_empty() {
                codex_extra_config.insert(
                    "sandbox_workspace_write".into(),
                    json!({"writable_roots":writable}),
                );
            }
        }
        Ok(Self {
            kind,
            config: SessionConfig {
                adapter,
                command: command.program,
                args: command.args,
                cwd: launch.cwd.into(),
                env: command.env,
                proxy: anulus_agent::ProxyPolicy::Follow,
                home_mode: anulus_agent::HomeMode::Native,
                permission_mode,
                mcp: vec![mcp],
                model: launch.stack.model.clone(),
                codex_sandbox: engine.codex_sandbox.clone(),
                codex_approval_policy: engine.codex_approval_policy.clone(),
                codex_extra_config,
            },
            external_id: launch.external_id.cloned(),
            initial_prompt,
            home_mode: state.config.effective_home_mode(engine_id),
            isolate_omp: adapter == Adapter::Acp
                && state.config.effective_adapter(engine_id) == crate::EngineAdapter::Omp,
            read_only_launcher: (read_only
                && adapter == Adapter::Acp
                && state.config.should_enforce_landlock(engine_id))
            .then(|| state.options.mcp_program.clone()),
            writable,
            secret_token,
        })
    }

    fn prepare(&mut self) -> std::io::Result<Option<tempfile::TempDir>> {
        if let Some(projects) = self
            .config
            .codex_extra_config
            .get_mut("projects")
            .and_then(Value::as_object_mut)
            && let Some(root) = git::common_worktree_root(&self.config.cwd)
        {
            projects.insert(
                root.to_string_lossy().into_owned(),
                json!({"trust_level":"trusted"}),
            );
        }
        if self.home_mode != HomeMode::Isolated
            && !self.isolate_omp
            && self.read_only_launcher.is_none()
        {
            return Ok(None);
        }
        let directory = tempfile::Builder::new()
            .prefix("anulus-engine-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        if self.home_mode == HomeMode::Isolated {
            for (key, _) in std::env::vars_os() {
                let bytes = key.as_encoded_bytes();
                if bytes.starts_with(b"GEMINI_")
                    || bytes.starts_with(b"OMP_")
                    || bytes == b"PI_CODING_AGENT_DIR"
                {
                    self.config.env.entry(key).or_insert(None);
                }
            }
            let home = directory.path().join("home");
            for (key, path) in [
                ("HOME", home.clone()),
                ("CODEX_HOME", home.join(".codex")),
                ("XDG_CONFIG_HOME", home.join(".config")),
                ("XDG_CACHE_HOME", home.join(".cache")),
                ("XDG_DATA_HOME", home.join(".local/share")),
                ("XDG_STATE_HOME", home.join(".local/state")),
                ("XDG_RUNTIME_DIR", directory.path().join("run")),
                ("TMPDIR", directory.path().join("tmp")),
            ] {
                fs::create_dir_all(&path)?;
                if key == "XDG_RUNTIME_DIR" {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
                }
                self.config
                    .env
                    .insert(key.into(), Some(path.into_os_string()));
            }
        }
        if self.isolate_omp {
            let key = OsStr::new("OMP_DAEMON_DIR");
            let configured = self.config.env.get(key).map_or_else(
                || self.home_mode == HomeMode::Native && std::env::var_os(key).is_some(),
                |value| value.is_some(),
            );
            if !configured {
                self.config
                    .env
                    .insert(key.into(), Some(directory.path().as_os_str().into()));
            }
            let path = directory.path().join("session.yaml");
            use std::io::Write;
            let mut overlay = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            overlay.write_all(b"mcp:\n  shared: false\n  startupTimeoutMs: 5000\n")?;
            let mut arg = OsString::from("--config=");
            arg.push(path);
            self.config.args.push(arg);
        }
        if let Some(launcher) = &self.read_only_launcher {
            let writable = self
                .writable
                .iter()
                .map(PathBuf::as_path)
                .collect::<Vec<_>>();
            let mut argv =
                crate::engines::read_only_arguments(&self.config.cwd, directory.path(), &writable)?;
            argv.push(self.config.command.as_os_str().into());
            argv.append(&mut self.config.args);
            self.config.command = launcher.clone();
            self.config.args = argv;
        }
        Ok(Some(directory))
    }
}

type EventSubscription = (Vec<HostSessionEvent>, Receiver<HostSessionEvent>);

pub(super) struct ProtocolSession {
    kind: ProtocolKind,
    view: Arc<Mutex<SessionView>>,
    control: Sender<Control>,
    worker: JoinHandle<()>,
    started: bool,
}

struct SessionView {
    state: SessionState,
    observed: Observability,
    capabilities: Option<Capabilities>,
    approvals: BTreeSet<ApprovalId>,
    pending: usize,
    active: bool,
    active_turn: Option<TurnId>,
    closing: bool,
    outcome_pending: bool,
    exit: Option<SessionExit>,
    secret_token: Option<String>,
    history: VecDeque<HostSessionEvent>,
    subscribers: Vec<Sender<HostSessionEvent>>,
}

impl Default for SessionView {
    fn default() -> Self {
        Self {
            state: SessionState::Starting,
            observed: Observability::default(),
            capabilities: None,
            approvals: BTreeSet::new(),
            pending: 0,
            active: false,
            active_turn: None,
            closing: false,
            outcome_pending: false,
            exit: None,
            secret_token: None,
            history: VecDeque::new(),
            subscribers: Vec::new(),
        }
    }
}

impl SessionView {
    fn redact(&self, mut event: HostSessionEvent) -> HostSessionEvent {
        let Some(token) = self.secret_token.as_deref().filter(|t| !t.is_empty()) else {
            return event;
        };
        let scrub = |text: &mut String| {
            if text.contains(token) {
                *text = text.replace(token, "[redacted]");
            }
        };
        match &mut event {
            HostSessionEvent::TurnSubmitted { text, .. } => scrub(text),
            HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. })
            | HostSessionEvent::Agent(AgentEvent::ThoughtDelta { text, .. }) => scrub(text),
            HostSessionEvent::Agent(AgentEvent::ToolUpdated(update)) => {
                if let Some(title) = &mut update.title {
                    scrub(title);
                }
                for item in &mut update.structured_content {
                    scrub(&mut item.0);
                }
            }
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request)) => {
                if let Some(title) = &mut request.title {
                    scrub(title);
                }
            }
            _ => {}
        }
        event
    }

    fn publish(&mut self, event: HostSessionEvent) {
        let event = self.redact(event);
        if self.history.len() == HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.subscribers
            .retain(|sender| sender.send(event.clone()).is_ok());
        self.history.push_back(event);
    }
}

enum Control {
    Start,
    Queue(QueuedTurn),
    Cancel,
    Decide(ApprovalId, ApprovalDecision),
    Close { cancel: bool },
}

impl ProtocolSession {
    pub fn spawn(runtime: Arc<AgentRuntime>, mut launch: ProtocolLaunch) -> Result<Self> {
        let view = Arc::new(Mutex::new(SessionView {
            secret_token: launch.secret_token.clone(),
            ..SessionView::default()
        }));
        let shared = view.clone();
        let kind = launch.kind;
        let (control, commands) = mpsc::channel();
        if launch.initial_prompt.is_some() {
            view.lock().unwrap().pending = 1;
        }
        let worker = thread::Builder::new()
            .name("anulus-protocol".into())
            .spawn(move || {
                if !matches!(commands.recv(), Ok(Control::Start)) {
                    return;
                }
                let paths = match launch.prepare() {
                    Ok(paths) => paths,
                    Err(_) => {
                        fail_start(
                            &shared,
                            RuntimeError::new(ErrorCode::InvalidConfig, "session_environment"),
                        );
                        return;
                    }
                };
                match runtime.start_background(launch.config, launch.external_id) {
                    Ok(handle) => run_session(handle, &commands, &shared, launch.initial_prompt),
                    Err(error) => fail_start(&shared, error),
                }
                drop(paths);
            })
            .map_err(HostError::operation)?;
        Ok(Self {
            kind,
            view,
            control,
            worker,
            started: false,
        })
    }

    pub fn activate(&mut self) {
        if !self.started {
            self.started = true;
            let _ = self.control.send(Control::Start);
        }
    }

    pub fn validate(&self, text: &str) -> Result<()> {
        let view = self.view.lock().unwrap();
        if view.closing || view.exit.is_some() {
            return Err(HostError::invalid("protocol session is closing"));
        }
        if text.trim().is_empty() || text.len() > MAX_PROMPT_BYTES || view.pending >= INBOX_LIMIT {
            return Err(HostError::invalid("invalid protocol input or full inbox"));
        }
        Ok(())
    }

    pub fn enqueue(&self, text: String, origin: TurnOrigin) -> Result<()> {
        self.validate(&text)?;
        let mut view = self.view.lock().unwrap();
        if view.closing || view.exit.is_some() {
            return Err(HostError::invalid("protocol session is closing"));
        }
        self.send(Control::Queue(QueuedTurn { text, origin }))?;
        view.pending += 1;
        Ok(())
    }

    pub fn cancel(&self) -> Result<()> {
        if !self.view.lock().unwrap().active {
            return Err(HostError::invalid("protocol session has no active turn"));
        }
        self.send(Control::Cancel)
    }

    pub fn decide(&self, id: ApprovalId, decision: ApprovalDecision) -> Result<()> {
        if !self.view.lock().unwrap().approvals.contains(&id) {
            return Err(HostError::invalid("protocol approval is no longer pending"));
        }
        self.send(Control::Decide(id, decision))
    }

    fn send(&self, control: Control) -> Result<()> {
        self.control
            .send(control)
            .map_err(|_| HostError::invalid("protocol session is no longer active"))
    }

    pub fn close(&self, cancel: bool) {
        let mut view = self.view.lock().unwrap();
        if !view.closing && view.exit.is_none() {
            view.closing = true;
            view.state = SessionState::Closing;
            view.pending = 0;
            let _ = self.control.send(Control::Close { cancel });
        }
    }

    pub fn defer_outcome(&self) -> bool {
        let mut view = self.view.lock().unwrap();
        view.outcome_pending = view.active;
        view.outcome_pending
    }

    pub fn is_busy(&self) -> bool {
        self.view.lock().unwrap().active
    }

    pub fn awaiting_approval(&self) -> bool {
        !self.view.lock().unwrap().approvals.is_empty()
    }

    pub fn exit(&self) -> Option<SessionExit> {
        self.view.lock().unwrap().exit.clone()
    }

    pub fn overview(&self) -> ProtocolSessionOverview {
        let view = self.view.lock().unwrap();
        ProtocolSessionOverview {
            protocol: self.kind,
            state: view.state,
            pending_approvals: view.approvals.iter().map(|id| id.0).collect(),
            pending_inbox_count: view.pending,
            active_turn: view.active_turn.map(|id| id.0),
            capabilities: view.capabilities.clone(),
            engine_session_id: view.observed.engine_session_id.clone(),
            exit: view.exit.clone(),
        }
    }

    pub fn observed(&self) -> Observability {
        self.view.lock().unwrap().observed.clone()
    }

    pub fn subscribe(&self) -> EventSubscription {
        let (sender, receiver) = mpsc::channel();
        let mut view = self.view.lock().unwrap();
        if view.exit.is_none() {
            view.subscribers.push(sender);
        }
        (view.history.iter().cloned().collect(), receiver)
    }

    pub fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }

    pub fn join(self) -> Vec<HostSessionEvent> {
        let _ = self.worker.join();
        self.view.lock().unwrap().history.iter().cloned().collect()
    }
}

fn fail_start(view: &Mutex<SessionView>, error: RuntimeError) {
    let mut view = view.lock().unwrap();
    view.publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
    session_exit(
        &mut view,
        ExitOutcome {
            group_reaped: true,
            ..ExitOutcome::default()
        },
    );
}

fn session_exit(view: &mut SessionView, exit: ExitOutcome) {
    view.state = SessionState::Exited;
    view.active = false;
    view.active_turn = None;
    view.pending = 0;
    view.approvals.clear();
    view.exit = Some(SessionExit {
        exit_code: exit.code,
        signal: exit.signal,
    });
    view.publish(HostSessionEvent::Agent(AgentEvent::Exited(exit)));
    view.subscribers.clear();
}

fn run_session(
    handle: SessionHandle,
    commands: &Receiver<Control>,
    view: &Mutex<SessionView>,
    initial: Option<String>,
) {
    let mut inbox: VecDeque<QueuedTurn> = initial
        .into_iter()
        .map(|text| QueuedTurn {
            text,
            origin: TurnOrigin::Dispatch,
        })
        .collect();
    let mut active = None;
    let mut usage = UsageAccumulator::default();
    let mut command = None;
    let mut closing = false;
    loop {
        {
            let mut view = view.lock().unwrap();
            loop {
                let event = match handle.events().try_recv() {
                    Ok(event) => event,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        session_exit(&mut view, ExitOutcome::default());
                        return;
                    }
                };
                match &event {
                    AgentEvent::Ready { capabilities, .. } => {
                        view.capabilities = Some(capabilities.clone())
                    }
                    AgentEvent::ApprovalRequested(request) => {
                        view.approvals.insert(request.id);
                    }
                    AgentEvent::ApprovalResolved { id, .. } => {
                        view.approvals.remove(id);
                    }
                    AgentEvent::UsageUpdated {
                        turn,
                        usage: update,
                    } => {
                        usage.update(*turn, update.clone());
                        view.observed.usage = usage.total();
                    }
                    AgentEvent::TurnFinished {
                        turn,
                        usage: update,
                        resolved_model,
                        ..
                    } => {
                        active = None;
                        view.active = false;
                        view.active_turn = None;
                        if let Some(model) = resolved_model {
                            usage.latest_model = Some(model.0.clone());
                        }
                        if let Some(update) = update {
                            usage.update(Some(*turn), update.clone());
                            view.observed.usage = usage.total();
                        }
                    }
                    AgentEvent::Exited(exit) => {
                        refresh_identity(&handle, &mut view, &usage);
                        session_exit(&mut view, *exit);
                        return;
                    }
                    _ => {}
                }
                view.publish(HostSessionEvent::Agent(event));
            }
            refresh_identity(&handle, &mut view, &usage);
            if !view.closing {
                view.state = handle.state();
            }
        }
        while let Some(control) = command.take().or_else(|| commands.try_recv().ok()) {
            let result = match control {
                Control::Start => continue,
                Control::Queue(item) => {
                    inbox.push_back(item);
                    continue;
                }
                Control::Cancel => active.map_or(Ok(()), |turn| handle.cancel(turn)),
                Control::Decide(id, decision) => handle.decide(id, decision),
                Control::Close { cancel } => {
                    inbox.clear();
                    closing = true;
                    if cancel && let Some(turn) = active {
                        let _ = handle.cancel(turn);
                    }
                    handle.close()
                }
            };
            if let Err(error) = result {
                view.lock()
                    .unwrap()
                    .publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
            }
        }
        if !closing
            && active.is_none()
            && handle.state() == SessionState::Ready
            && let Some(item) = inbox.front()
            && claim_submission(view)
        {
            let text = item.text.clone();
            let origin = item.origin;
            let submitted = handle.submit(TurnInput { text: text.clone() });
            let mut view = view.lock().unwrap();
            match submitted {
                Ok(turn) => {
                    active = Some(turn);
                    inbox.pop_front();
                    view.pending = view.pending.saturating_sub(1);
                    view.active_turn = Some(turn);
                    if !view.closing {
                        view.state = SessionState::Running;
                    }
                    view.publish(HostSessionEvent::TurnSubmitted { turn, text, origin });
                }
                Err(error) => {
                    view.active = false;
                    view.active_turn = None;
                    if error.code != ErrorCode::TurnBusy {
                        inbox.pop_front();
                        view.pending = view.pending.saturating_sub(1);
                        view.publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
                    }
                }
            }
        }
        match commands.recv_timeout(WORKER_POLL) {
            Ok(control) => command = Some(control),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.close();
                return;
            }
        }
    }
}

fn claim_submission(view: &Mutex<SessionView>) -> bool {
    let mut view = view.lock().unwrap();
    if view.closing || view.outcome_pending || view.capabilities.is_none() {
        return false;
    }
    view.active = true;
    true
}

fn refresh_identity(handle: &SessionHandle, view: &mut SessionView, usage: &UsageAccumulator) {
    if let Some(identity) = handle.confirmed_identity() {
        view.observed.engine_session_id = Some(identity.engine_session_id.0);
        view.observed.model = identity
            .model
            .turn_confirmed
            .map(|id| id.0)
            .or_else(|| usage.latest_model.clone())
            .or_else(|| identity.model.session_confirmed.map(|id| id.0));
    }
}

#[derive(Default)]
struct UsageAccumulator {
    cumulative: Option<TurnUsage>,
    turns: BTreeMap<TurnId, TurnUsage>,
    unspecified: BTreeMap<Option<TurnId>, TurnUsage>,
    latest_model: Option<String>,
}

impl UsageAccumulator {
    fn update(&mut self, turn: Option<TurnId>, usage: TurnUsage) {
        match usage.scope {
            UsageScope::Session => {
                if let Some(existing) = &mut self.cumulative {
                    if usage.input.is_some() {
                        existing.input = usage.input;
                    }
                    if usage.output.is_some() {
                        existing.output = usage.output;
                    }
                    if usage.cache_read.is_some() {
                        existing.cache_read = usage.cache_read;
                    }
                    if usage.cache_write.is_some() {
                        existing.cache_write = usage.cache_write;
                    }
                    if usage.reasoning.is_some() {
                        existing.reasoning = usage.reasoning;
                    }
                    if usage.total.is_some() {
                        existing.total = usage.total;
                    }
                    if usage.cost.is_some() {
                        existing.cost = usage.cost;
                    }
                } else {
                    self.cumulative = Some(usage);
                }
            }
            UsageScope::Turn => {
                if let Some(turn) = turn {
                    self.turns.insert(turn, usage);
                }
            }
            UsageScope::Unspecified => {
                self.unspecified.insert(turn, usage);
            }
        }
    }

    fn total(&self) -> Option<Usage> {
        let usage = Usage {
            input_tokens: self.aggregate(|usage| usage.input, u64::saturating_add),
            output_tokens: self.aggregate(|usage| usage.output, u64::saturating_add),
            cache_read_tokens: self.aggregate(|usage| usage.cache_read, u64::saturating_add),
            cache_write_tokens: self.aggregate(|usage| usage.cache_write, u64::saturating_add),
            reasoning_tokens: self.aggregate(|usage| usage.reasoning, u64::saturating_add),
            cost_usd: self.aggregate(
                |usage| {
                    usage
                        .cost
                        .as_ref()
                        .filter(|cost| cost.currency.eq_ignore_ascii_case("usd"))
                        .map(|cost| cost.amount)
                },
                |a, b| a + b,
            ),
            cost_estimated: false,
        };
        (usage != Usage::default()).then_some(usage)
    }

    fn aggregate<T>(
        &self,
        field: impl Fn(&TurnUsage) -> Option<T>,
        sum: impl Fn(T, T) -> T,
    ) -> Option<T> {
        self.cumulative.as_ref().and_then(&field).or_else(|| {
            let turns = self
                .turns
                .keys()
                .copied()
                .chain(self.unspecified.keys().filter_map(|turn| *turn))
                .collect::<BTreeSet<_>>();
            turns
                .into_iter()
                .filter_map(|turn| {
                    self.turns
                        .get(&turn)
                        .and_then(&field)
                        .or_else(|| self.unspecified.get(&Some(turn)).and_then(&field))
                })
                .reduce(sum)
                .or_else(|| self.unspecified.get(&None).and_then(field))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anulus_agent::ReportedCost;

    fn usage(scope: UsageScope, input: u64) -> TurnUsage {
        TurnUsage {
            input: Some(input),
            output: None,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            total: None,
            cost: None,
            scope,
        }
    }

    #[test]
    fn usage_uses_latest_snapshots_without_counting_overlapping_scopes() {
        let mut accumulator = UsageAccumulator::default();
        let (first, second) = (Some(TurnId(1)), Some(TurnId(2)));
        accumulator.update(first, usage(UsageScope::Unspecified, 7));
        accumulator.update(first, usage(UsageScope::Unspecified, 9));
        assert_eq!(accumulator.total().unwrap().input_tokens, Some(9));
        accumulator.update(first, usage(UsageScope::Turn, 5));
        accumulator.update(first, usage(UsageScope::Turn, 8));
        let mut last = usage(UsageScope::Turn, 3);
        last.cache_write = Some(6);
        last.cost = Some(ReportedCost {
            amount: 0.25,
            currency: "usd".into(),
            scope: UsageScope::Turn,
        });
        accumulator.update(second, last.clone());
        accumulator.update(second, last);
        let total = accumulator.total().unwrap();
        assert_eq!(total.input_tokens, Some(11));
        assert_eq!(total.cache_write_tokens, Some(6));
        assert_eq!(total.cost_usd, Some(0.25));
        assert_eq!(total.output_tokens, None);
        assert!(!total.cost_estimated);
        accumulator.update(None, usage(UsageScope::Session, 22));
        accumulator.update(None, usage(UsageScope::Session, 15));
        let total = accumulator.total().unwrap();
        assert_eq!(total.input_tokens, Some(15));
        assert_eq!(total.cache_write_tokens, Some(6));
        assert_eq!(total.cost_usd, Some(0.25));
        assert_eq!(total.reasoning_tokens, None);
    }

    #[test]
    fn session_scope_usage_merges_fields_without_dropping_prior_cost_or_tokens() {
        let mut accumulator = UsageAccumulator::default();
        accumulator.update(
            Some(TurnId(1)),
            TurnUsage {
                input: Some(100),
                output: Some(25),
                cache_read: Some(40),
                cache_write: Some(10),
                reasoning: Some(12),
                total: Some(125),
                cost: Some(ReportedCost {
                    amount: 0.045,
                    currency: "USD".into(),
                    scope: UsageScope::Session,
                }),
                scope: UsageScope::Session,
            },
        );
        // Subsequent session snapshot updates input/output/total while omitting cost, cache_read, and reasoning.
        accumulator.update(
            Some(TurnId(2)),
            TurnUsage {
                input: Some(210),
                output: Some(60),
                cache_read: None,
                cache_write: Some(15),
                reasoning: None,
                total: Some(270),
                cost: None,
                scope: UsageScope::Session,
            },
        );
        let total = accumulator.total().unwrap();
        assert_eq!(total.input_tokens, Some(210));
        assert_eq!(total.output_tokens, Some(60));
        assert_eq!(total.cache_read_tokens, Some(40));
        assert_eq!(total.cache_write_tokens, Some(15));
        assert_eq!(total.reasoning_tokens, Some(12));
        assert_eq!(total.cost_usd, Some(0.045));
        assert!(!total.cost_estimated);
    }

    #[test]
    fn closing_before_handshake_joins_without_starting_the_child() {
        let launch = ProtocolLaunch {
            kind: ProtocolKind::Acp,
            config: SessionConfig {
                adapter: Adapter::Acp,
                command: "/nonexistent/anulus-not-started".into(),
                args: Vec::new(),
                cwd: std::env::temp_dir(),
                env: BTreeMap::new(),
                proxy: anulus_agent::ProxyPolicy::Follow,
                home_mode: anulus_agent::HomeMode::Native,
                permission_mode: PermissionMode::Interactive,
                mcp: Vec::new(),
                model: None,
                codex_sandbox: None,
                codex_approval_policy: None,
                codex_extra_config: BTreeMap::new(),
            },
            external_id: None,
            initial_prompt: None,
            home_mode: HomeMode::Isolated,
            isolate_omp: false,
            read_only_launcher: None,
            writable: Vec::new(),
            secret_token: None,
        };
        let session = ProtocolSession::spawn(Arc::new(AgentRuntime::new()), launch).unwrap();
        session.close(true);
        assert!(session.join().is_empty());
    }
}
