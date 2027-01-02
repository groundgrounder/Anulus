mod replay;

use crate::protocol::controls::{self, AcpControls, Control};
use crate::protocol::user_input::UserInputRoute;
use crate::protocol::{self, Approval, ApprovalRoute, Choice, Finish, Protocol, Update, allowed};
use crate::wire::{self, Lines, Message};
use crate::*;
use replay::Replay;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(10);
const IDLE_POLL: Duration = Duration::from_millis(250);
const ACTIVE_POLL: Duration = Duration::from_millis(50);
const MAX_EVENTS: usize = 128;
const MAX_APPROVALS: usize = 8;
const MAX_ITEMS: usize = 4096;
const MAX_COMMANDS: usize = 16;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const MAX_DELTA_BATCH: usize = 64 * 1024;

/// A monotonic clock, replaceable for deterministic timeout tests.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

pub struct AgentRuntime {
    factory: Mutex<Box<dyn TransportFactory>>,
    clock: Arc<dyn Clock>,
    timeouts: Timeouts,
}

impl Default for AgentRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRuntime {
    pub fn new() -> Self {
        Self::with_transport_factory(ProcessTransport::spawn)
    }

    pub fn with_transport_factory(factory: impl TransportFactory + 'static) -> Self {
        Self {
            factory: Mutex::new(Box::new(factory)),
            clock: Arc::new(SystemClock),
            timeouts: Timeouts::default(),
        }
    }

    pub fn with_clock(mut self, clock: impl Clock + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    /// Run only the initialize exchange and reap the process before returning.
    pub fn probe(&self, config: SessionConfig) -> RuntimeResult<ProbeOutcome> {
        self.probe_inner(config, &[])
    }

    pub fn probe_cancellable(
        &self,
        config: SessionConfig,
        cancel: Arc<AtomicBool>,
    ) -> RuntimeResult<ProbeOutcome> {
        self.probe_inner(config, &[cancel.as_ref()])
    }

    pub fn probe_cancellable_flags(
        &self,
        config: SessionConfig,
        cancel_flags: &[&AtomicBool],
    ) -> RuntimeResult<ProbeOutcome> {
        self.probe_inner(config, cancel_flags)
    }

    fn probe_inner(
        &self,
        config: SessionConfig,
        cancel: &[&AtomicBool],
    ) -> RuntimeResult<ProbeOutcome> {
        check_probe_cancel(cancel)?;
        let protocol = Protocol::new(&config)?;
        let transport = {
            let mut factory = self.factory.lock().unwrap();
            check_probe_cancel(cancel)?;
            factory.spawn(&config)?
        };
        let (mut worker, _events) =
            Worker::new(protocol, transport, self.clock.clone(), self.timeouts);
        let result = check_probe_cancel(cancel).and_then(|()| worker.probe(cancel));
        worker.terminate(true, None);
        worker.shared.info.lock().unwrap().close_result.clone()?;
        check_probe_cancel(cancel)?;
        result
    }

    /// Open and negotiate a session. Call this on a worker if the host owns a UI thread.
    pub fn start(&self, config: SessionConfig) -> RuntimeResult<SessionHandle> {
        self.open(config, None, false)
    }

    /// Negotiate a fresh process for the supplied engine identity.
    pub fn resume(
        &self,
        config: SessionConfig,
        external_id: EngineSessionId,
    ) -> RuntimeResult<SessionHandle> {
        if external_id.0.trim().is_empty() {
            return Err(RuntimeError::new(ErrorCode::InvalidInput, "resume_id"));
        }
        self.open(config, Some(external_id), false)
    }

    /// Spawn a session with cancellable negotiation and deliver any opening failure as an event.
    pub fn start_background(
        &self,
        config: SessionConfig,
        external_id: Option<EngineSessionId>,
    ) -> RuntimeResult<SessionHandle> {
        if external_id
            .as_ref()
            .is_some_and(|id| id.0.trim().is_empty())
        {
            return Err(RuntimeError::new(ErrorCode::InvalidInput, "resume_id"));
        }
        self.open(config, external_id, true)
    }

    fn open(
        &self,
        config: SessionConfig,
        resume: Option<EngineSessionId>,
        background: bool,
    ) -> RuntimeResult<SessionHandle> {
        let protocol = Protocol::new(&config)?;
        let transport = self.factory.lock().unwrap().spawn(&config)?;
        let (mut worker, events) =
            Worker::new(protocol, transport, self.clock.clone(), self.timeouts);
        let shared = worker.shared.clone();
        let (commands, receive_command) = mpsc::sync_channel(MAX_COMMANDS);
        if !background && let Err(error) = worker.open(resume.as_ref()) {
            worker.terminate(false, Some(error.clone()));
            return Err(error);
        }
        let join = thread::Builder::new()
            .name("agent-session".into())
            .spawn(move || {
                if background && let Err(error) = worker.open(resume.as_ref()) {
                    let requested = worker.shared.closing.load(Ordering::Acquire);
                    worker.terminate(requested, (!requested).then_some(error));
                    return;
                }
                worker.run(&receive_command);
            })
            .map_err(|_| RuntimeError::new(ErrorCode::SpawnFailed, "session_worker"))?;
        Ok(SessionHandle {
            commands,
            events: Arc::new(Mutex::new(events)),
            shared,
            join: Mutex::new(Some(join)),
        })
    }
}

struct Info {
    state: SessionState,
    identity: Option<SessionIdentity>,
    controls: SessionControls,
    replay: Vec<ReplayedEntry>,
    permission_mode: PermissionMode,
    close_result: RuntimeResult<()>,
}

struct Shared {
    info: Mutex<Info>,
    closing: AtomicBool,
    catalog_pending: AtomicBool,
    transport_waker: Option<crate::transport::TransportWaker>,
    event_waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Shared {
    fn wake_transport(&self) {
        if let Some(waker) = &self.transport_waker {
            waker();
        }
    }

    fn notify_events(&self) {
        let waker = self.event_waker.lock().unwrap().clone();
        if let Some(waker) = waker {
            waker();
        }
    }
}

pub struct SessionHandle {
    commands: SyncSender<Command>,
    events: Arc<Mutex<Receiver<AgentEvent>>>,
    shared: Arc<Shared>,
    join: Mutex<Option<JoinHandle<()>>>,
}

type Reply<T> = SyncSender<RuntimeResult<T>>;

enum Command {
    Submit(TurnInput, Reply<TurnId>),
    Cancel(TurnId, Reply<()>),
    Decide(ApprovalId, ApprovalDecision, Reply<()>),
    RespondUserInput(UserInputId, UserInputResponse, Reply<()>),
    SetControl(Control, String, Reply<()>),
    SetPermissionMode(PermissionMode, Reply<()>),
}

impl SessionHandle {
    pub fn submit(&self, input: TurnInput) -> RuntimeResult<TurnId> {
        self.call(|reply| Command::Submit(input, reply))
    }

    pub fn cancel(&self, turn: TurnId) -> RuntimeResult<()> {
        self.call(|reply| Command::Cancel(turn, reply))
    }

    pub fn decide(&self, id: ApprovalId, decision: ApprovalDecision) -> RuntimeResult<()> {
        self.call(|reply| Command::Decide(id, decision, reply))
    }

    pub fn respond_user_input(
        &self,
        id: UserInputId,
        response: UserInputResponse,
    ) -> RuntimeResult<()> {
        self.call(|reply| Command::RespondUserInput(id, response, reply))
    }

    /// Signal shutdown from a caller that cannot wait for the worker to join.
    pub fn close_request(&self) -> impl Fn() + Send + use<> {
        let shared = self.shared.clone();
        move || {
            shared.closing.store(true, Ordering::Release);
            shared.wake_transport();
        }
    }

    pub fn close(&self) -> RuntimeResult<()> {
        self.shared.closing.store(true, Ordering::Release);
        self.shared.wake_transport();
        let mut join = self.join.lock().unwrap();
        if let Some(join) = join.take() {
            join.join().map_err(|_| closed("session_worker"))?;
        }
        self.shared.info.lock().unwrap().close_result.clone()
    }

    /// Register a callback invoked whenever new events are published, session state changes, or exit completes.
    pub fn set_event_waker(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *self.shared.event_waker.lock().unwrap() = Some(waker.clone());
        waker();
    }

    pub fn events(&self) -> EventReceiver {
        EventReceiver(self.events.clone())
    }

    pub fn identity(&self) -> SessionIdentity {
        self.confirmed_identity().expect("opened session")
    }

    pub fn confirmed_identity(&self) -> Option<SessionIdentity> {
        self.shared.info.lock().unwrap().identity.clone()
    }

    pub fn controls(&self) -> SessionControls {
        self.shared.info.lock().unwrap().controls.clone()
    }

    pub fn catalog_pending(&self) -> bool {
        self.shared.catalog_pending.load(Ordering::Acquire)
    }

    pub fn set_model(&self, model_id: impl Into<String>) -> RuntimeResult<()> {
        self.call(|reply| Command::SetControl(Control::Model, model_id.into(), reply))
    }

    pub fn set_thought_level(&self, level_id: impl Into<String>) -> RuntimeResult<()> {
        self.call(|reply| Command::SetControl(Control::ThoughtLevel, level_id.into(), reply))
    }

    pub fn permission_mode(&self) -> PermissionMode {
        self.shared.info.lock().unwrap().permission_mode
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) -> RuntimeResult<()> {
        self.call(|reply| Command::SetPermissionMode(mode, reply))
    }

    pub fn replayed_entries(&self) -> Vec<ReplayedEntry> {
        self.shared.info.lock().unwrap().replay.clone()
    }

    pub fn state(&self) -> SessionState {
        self.shared.info.lock().unwrap().state
    }

    fn call<T>(&self, build: impl FnOnce(Reply<T>) -> Command) -> RuntimeResult<T> {
        if self.shared.closing.load(Ordering::Acquire) {
            return Err(closed("session"));
        }
        let (reply, result) = mpsc::sync_channel(1);
        match self.commands.try_send(build(reply)) {
            Ok(()) => {
                self.shared.wake_transport();
                loop {
                    if self.shared.closing.load(Ordering::Acquire) {
                        return Err(closed("session"));
                    }
                    match result.recv_timeout(POLL) {
                        Ok(reply) if !self.shared.closing.load(Ordering::Acquire) => return reply,
                        Ok(_) => return Err(closed("session")),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return Err(closed("session")),
                    }
                }
            }
            Err(TrySendError::Full(_)) => Err(RuntimeError::new(ErrorCode::QueueFull, "command")),
            Err(TrySendError::Disconnected(_)) => Err(closed("session")),
        }
    }
}

#[derive(Clone)]
pub struct EventReceiver(Arc<Mutex<Receiver<AgentEvent>>>);

impl EventReceiver {
    pub fn recv(&self) -> Result<AgentEvent, mpsc::RecvError> {
        self.0.lock().unwrap().recv()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<AgentEvent, RecvTimeoutError> {
        self.0.lock().unwrap().recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<AgentEvent, mpsc::TryRecvError> {
        self.0.lock().unwrap().try_recv()
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

struct Worker {
    protocol: Protocol,
    transport: Box<dyn Transport>,
    clock: Arc<dyn Clock>,
    timeouts: Timeouts,
    shared: Arc<Shared>,
    events: Publisher,
    lines: Lines,
    incoming: VecDeque<RuntimeResult<Message>>,
    deferred: VecDeque<Command>,
    rpc_serial: u64,
    turn_serial: u64,
    item_serial: u64,
    approval_serial: u64,
    user_input_serial: u64,
    late_controls: BTreeMap<u64, &'static str>,
    active: Option<Active>,
    last_completed_turn: Option<TurnId>,
    idle_items: BTreeMap<String, Item>,
    idle_text_bytes: usize,
    previous_turns: VecDeque<String>,
    identity: Option<SessionIdentity>,
    caps: Capabilities,
    controls: SessionControls,
    acp_controls: AcpControls,
    codex_model_list: Option<u64>,
    codex_model_cursors: BTreeSet<String>,
    codex_override: bool,
}

struct Active {
    id: TurnId,
    prompt: u64,
    interrupt: Option<u64>,
    external: Option<String>,
    started: Instant,
    begun: Instant,
    last_activity: Instant,
    heard: bool,
    text_bytes: usize,
    cancel_requested: bool,
    cancelling: Option<Instant>,
    timed_out_stage: Option<&'static str>,
    usage: Option<TurnUsage>,
    session_usage: Option<TurnUsage>,
    unspecified_usage: Option<TurnUsage>,
    approvals: BTreeMap<ApprovalId, PendingApproval>,
    user_inputs: BTreeMap<UserInputId, PendingUserInput>,
    human_wait_started: Option<Instant>,
    handled_requests: usize,
    items: BTreeMap<String, Item>,
    error_emitted: bool,
}

impl Active {
    fn has_active_tool(&self) -> bool {
        self.items.values().any(|item| {
            item.is_tool && !item.status.as_deref().is_some_and(is_terminal_tool_status)
        })
    }
}

struct Item {
    id: ItemId,
    is_tool: bool,
    kind: Option<String>,
    title: Option<String>,
    status: Option<String>,
}

fn is_terminal_tool_status(status: &str) -> bool {
    matches!(
        status.trim().to_ascii_lowercase().as_str(),
        "completed"
            | "failed"
            | "cancelled"
            | "canceled"
            | "error"
            | "errored"
            | "declined"
            | "denied"
            | "rejected"
            | "aborted"
            | "done"
            | "succeeded"
            | "success"
            | "ok"
    )
}

struct PendingApproval {
    wire_id: Value,
    approval: Approval,
    begun: Instant,
}

struct PendingUserInput {
    wire_id: Value,
    route: UserInputRoute,
    request: UserInputRequest,
}

#[derive(Clone)]
enum RequestRoute {
    Approval(ApprovalRoute),
    UserInput(UserInputRoute),
}

impl RequestRoute {
    fn for_method(adapter: Adapter, method: &str, params: &Value) -> Option<Self> {
        Some(match (adapter, method) {
            (Adapter::Acp, "session/request_permission")
                if protocol::acp::is_permission_choice(params) =>
            {
                Self::UserInput(UserInputRoute::AcpPermissionChoice {
                    reject_option_id: None,
                })
            }
            (Adapter::Acp, "session/request_permission") => {
                Self::Approval(ApprovalRoute::AcpPermission)
            }
            (Adapter::Acp, "elicitation/create")
            | (Adapter::Codex, "mcpServer/elicitation/request") => {
                Self::UserInput(UserInputRoute::Form)
            }
            (Adapter::Codex, "item/tool/requestUserInput") => {
                Self::UserInput(UserInputRoute::CodexTool)
            }
            (
                Adapter::Codex,
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval",
            ) => Self::Approval(ApprovalRoute::Codex),
            _ => return None,
        })
    }

    fn decline(&self) -> Value {
        match self {
            Self::Approval(route) => route.result(None),
            Self::UserInput(route) => route.result(UserInputDisposition::Declined),
        }
    }
}

enum WaitMode<'a> {
    Open,
    Probe(&'a [&'a AtomicBool]),
    Control(&'a Receiver<Command>),
    Close,
}

impl Worker {
    fn new(
        protocol: Protocol,
        transport: Box<dyn Transport>,
        clock: Arc<dyn Clock>,
        timeouts: Timeouts,
    ) -> (Self, Receiver<AgentEvent>) {
        let transport_waker = transport.waker();
        let shared = Arc::new(Shared {
            info: Mutex::new(Info {
                state: SessionState::Starting,
                identity: None,
                controls: SessionControls::default(),
                replay: Vec::new(),
                permission_mode: protocol.mode,
                close_result: Ok(()),
            }),
            closing: AtomicBool::new(false),
            catalog_pending: AtomicBool::new(protocol.adapter == Adapter::Codex),
            transport_waker,
            event_waker: Mutex::new(None),
        });
        let (send_event, events) = mpsc::sync_channel(32);
        let worker = Self {
            protocol,
            transport,
            clock,
            timeouts,
            shared: shared.clone(),
            events: Publisher {
                sender: send_event,
                pending: VecDeque::new(),
                overflow: false,
                waker: Some(shared),
            },
            lines: Lines::default(),
            incoming: VecDeque::new(),
            deferred: VecDeque::new(),
            rpc_serial: 0,
            turn_serial: 0,
            item_serial: 0,
            approval_serial: 0,
            user_input_serial: 0,
            late_controls: BTreeMap::new(),
            active: None,
            last_completed_turn: None,
            idle_items: BTreeMap::new(),
            idle_text_bytes: 0,
            previous_turns: VecDeque::new(),
            identity: None,
            caps: Capabilities::default(),
            controls: SessionControls::default(),
            acp_controls: AcpControls::default(),
            codex_model_list: None,
            codex_model_cursors: BTreeSet::new(),
            codex_override: false,
        };
        (worker, events)
    }

    fn initialize(&mut self, mode: WaitMode<'_>) -> RuntimeResult<Value> {
        let request = self.request("initialize", self.protocol.initialize())?;
        self.wait_response(
            request,
            self.timeouts.handshake,
            "initialize",
            mode,
            |_, _, _| {},
        )?
        .map_err(|error| self.open_error(error, ErrorCode::ProtocolError, "initialize"))
    }

    fn open_error(
        &self,
        error: wire::RemoteError,
        code: ErrorCode,
        stage: &'static str,
    ) -> RuntimeError {
        if self.protocol.adapter == Adapter::Acp && error.code == -32000 {
            return RuntimeError::protocol(ErrorCode::ProtocolError, "auth_required", Some(-32000));
        }
        error.at(code, stage)
    }

    fn probe(&mut self, cancel: &[&AtomicBool]) -> RuntimeResult<ProbeOutcome> {
        let result = self.initialize(WaitMode::Probe(cancel))?;
        let capabilities = self.protocol.capabilities(&result)?;
        let adapter = self.protocol.adapter;
        let (info, user_agent) = match adapter {
            Adapter::Acp => (&result["agentInfo"], ""),
            Adapter::Codex => (
                &result["serverInfo"],
                result["userAgent"].as_str().unwrap_or_default(),
            ),
        };
        let (fallback_name, fallback_version) =
            user_agent.split_once('/').unwrap_or((user_agent, ""));
        let field = |key: &str| protocol::bounded_optional_text(info[key].as_str(), 256);
        let server = AgentServerInfo {
            name: field("name")
                .or_else(|| protocol::bounded_optional_text(Some(fallback_name), 256)),
            version: field("version")
                .or_else(|| protocol::bounded_optional_text(Some(fallback_version), 256)),
            title: field("title"),
        };
        let auth_methods = if adapter == Adapter::Acp {
            result["authMethods"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|method| {
                    protocol::bounded_optional_text(method["name"].as_str(), 256)
                        .or_else(|| protocol::bounded_optional_text(method["id"].as_str(), 256))
                })
                .take(16)
                .collect()
        } else {
            Vec::new()
        };
        Ok(ProbeOutcome {
            adapter,
            server,
            capabilities,
            auth_methods,
        })
    }

    fn open(&mut self, resume: Option<&EngineSessionId>) -> RuntimeResult<()> {
        self.set_state(SessionState::Handshaking);
        let result = self.initialize(WaitMode::Open)?;
        self.caps = self.protocol.capabilities(&result)?;
        if self.protocol.adapter == Adapter::Codex {
            self.send(json!({"method":"initialized"}))?;
        }
        self.set_state(SessionState::Opening);
        let (method, params) = self.protocol.open(resume, &self.caps)?;
        let open = self.request(method, params)?;
        let mut replay = Replay::default();
        let mut opening_controls: BTreeMap<String, AcpControls> = BTreeMap::new();
        let result = self
            .wait_response(
                open,
                self.timeouts.opening,
                method,
                WaitMode::Open,
                |worker, name, params| {
                    if method == "session/load"
                        && name == "session/update"
                        && worker.protocol.session_of(params) == resume.map(|id| id.0.as_str())
                    {
                        worker.acp_controls.notification(params);
                        replay.capture(&params["update"]);
                    } else if method == "session/new"
                        && name == "session/update"
                        && AcpControls::is_notification(params)
                        && let Some(session) = worker.protocol.session_of(params)
                    {
                        if let Some(controls) = opening_controls.get_mut(session) {
                            controls.notification(params);
                        } else if opening_controls.len() < MAX_APPROVALS {
                            let mut controls = AcpControls::default();
                            controls.notification(params);
                            opening_controls.insert(session.to_owned(), controls);
                        }
                    }
                },
            )?
            .map_err(|error| {
                let kind = if resume.is_some() {
                    ErrorCode::ResumeUnavailable
                } else {
                    ErrorCode::ProtocolError
                };
                self.open_error(error, kind, method)
            })?;
        let mut identity = self.protocol.identity(&result, resume)?;
        match self.protocol.adapter {
            Adapter::Acp => {
                if let Some(controls) = opening_controls.remove(&identity.engine_session_id.0) {
                    self.acp_controls = controls;
                }
                self.acp_controls.read(&result);
                self.identity = Some(identity.clone());
                self.configure_acp_model(&result)?;
                self.configure_acp_thought_level()?;
                self.controls = self.acp_controls.controls();
                identity.model.session_confirmed =
                    self.controls.current_model_id.clone().map(ModelId);
            }
            Adapter::Codex => {
                if resume.is_some() {
                    replay.capture_codex(&result["thread"]["turns"]);
                }
                self.controls.current_model_id = identity
                    .model
                    .session_confirmed
                    .as_ref()
                    .map(|id| id.0.clone());
                self.controls.current_thought_level_id = self
                    .protocol
                    .thought_level
                    .clone()
                    .or_else(|| result["reasoningEffort"].as_str().map(str::to_owned));
                self.codex_override = self.protocol.thought_level.is_some();
            }
        }
        {
            let mut info = self.shared.info.lock().unwrap();
            info.identity = Some(identity.clone());
            info.controls = self.controls.clone();
            info.replay = replay.entries;
        }
        self.identity = Some(identity.clone());
        self.set_state(SessionState::Ready);
        self.events.emit(AgentEvent::Ready {
            identity,
            capabilities: self.caps.clone(),
        });
        Ok(())
    }

    fn configure_acp_model(&mut self, opening: &Value) -> RuntimeResult<()> {
        let Some(model) = self
            .protocol
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_owned)
        else {
            return Ok(());
        };
        if self.acp_controls.prefer_confirmed_model(&model) {
            return Ok(());
        }
        if self.acp_controls.model_config_id().is_none() && !opening["models"].is_object() {
            self.wait_acp_opening_controls(&model)?;
            if self.acp_controls.prefer_confirmed_model(&model) {
                return Ok(());
            }
        }
        if let Some(config_id) = self.acp_controls.model_config_id() {
            let params = json!({"sessionId":self.session().0,"configId":config_id,"value":model});
            match self.acp_control_response(
                "session/set_config_option",
                params,
                self.timeouts.opening,
                Control::Model,
                None,
                false,
            )? {
                Ok(_) => return Ok(()),
                Err(error) if error.code == -32601 => {}
                Err(error) => {
                    return Err(error.at(ErrorCode::ProtocolError, "session/set_config_option"));
                }
            }
        } else if !opening["models"].is_object() {
            let params = json!({"sessionId":self.session().0,"configId":"model","value":model});
            match self.acp_control_response(
                "session/set_config_option",
                params,
                self.timeouts.opening,
                Control::Model,
                None,
                true,
            )? {
                Ok(_) => return Ok(()),
                Err(error) if matches!(error.code, -32601 | -32602) => {
                    return Err(RuntimeError::new(
                        ErrorCode::UnsupportedCapability,
                        "acp_model",
                    ));
                }
                Err(error) => {
                    return Err(error.at(ErrorCode::ProtocolError, "session/set_config_option"));
                }
            }
        }
        let method = "session/set_model";
        let params = json!({"sessionId":self.session().0,"modelId":model});
        let result = self
            .acp_control_response(
                method,
                params,
                self.timeouts.opening,
                Control::Model,
                None,
                false,
            )?
            .map_err(|error| error.at(ErrorCode::ProtocolError, method))?;
        self.acp_controls.read_legacy_response(&result);
        Ok(())
    }

    fn wait_acp_opening_controls(&mut self, requested_model: &str) -> RuntimeResult<()> {
        let grace = self.timeouts.opening.min(Duration::from_secs(3));
        let start = self.clock.now();
        loop {
            if self.shared.closing.load(Ordering::Acquire) {
                return Err(closed("acp_model"));
            }
            if self.events.overflow {
                return Err(RuntimeError::new(ErrorCode::QueueFull, "events"));
            }
            if self.incoming.is_empty()
                && (self.acp_controls.prefer_confirmed_model(requested_model)
                    || self.acp_controls.model_config_id().is_some())
            {
                return Ok(());
            }
            let elapsed = self.clock.now().duration_since(start);
            let message = if !self.incoming.is_empty() {
                self.receive(Duration::ZERO)?
            } else if elapsed >= grace {
                return Ok(());
            } else {
                self.receive(POLL.min(grace.saturating_sub(elapsed)))?
            };
            if let Some(message) = message {
                match message {
                    Ok(Message::Response {
                        id: Some(response),
                        result,
                    }) if self.late_controls.contains_key(&response) => {
                        self.response(response, result)?;
                    }
                    Ok(Message::Response {
                        id: None,
                        result: Err(error),
                    }) => {
                        self.events.emit(AgentEvent::Error(
                            error.at(ErrorCode::ProtocolError, "acp_model"),
                        ));
                    }
                    Ok(Message::Request { id, method, .. }) => {
                        self.refuse_opening_request(&id, &method)?;
                    }
                    Ok(Message::Notification { method, params }) => {
                        self.acp_controls_notification(&method, &params);
                    }
                    Ok(_) => {}
                    Err(error) => self.events.emit(AgentEvent::Error(error)),
                }
            }
            self.events.flush();
        }
    }

    fn refuse_opening_request(&mut self, id: &Value, method: &str) -> RuntimeResult<()> {
        let Some(route) = RequestRoute::for_method(self.protocol.adapter, method, &Value::Null)
        else {
            return self.unsupported(id);
        };
        self.respond(id, route.decline())
    }

    fn configure_acp_thought_level(&mut self) -> RuntimeResult<()> {
        let Some(level) = self.protocol.thought_level.as_deref() else {
            return Ok(());
        };
        if self
            .acp_controls
            .controls()
            .current_thought_level_id
            .as_deref()
            == Some(level)
        {
            return Ok(());
        }
        let control = Control::ThoughtLevel;
        let Ok((method, params)) = self.acp_controls.request(control, self.session(), level) else {
            return Ok(());
        };
        self.acp_control_response(method, params, self.timeouts.opening, control, None, false)?
            .map_err(|error| error.at(ErrorCode::ProtocolError, method))?;
        Ok(())
    }

    fn acp_control_response(
        &mut self,
        method: &'static str,
        params: Value,
        timeout: Duration,
        control: Control,
        commands: Option<&Receiver<Command>>,
        probe_model: bool,
    ) -> RuntimeResult<Result<Value, wire::RemoteError>> {
        let config_id = params["configId"].as_str().map(str::to_owned);
        let requested = params["value"].as_str().map(str::to_owned);
        let id = self.request(method, params)?;
        let mut notified = false;
        let mode = commands.map_or(WaitMode::Open, WaitMode::Control);
        let result = self.wait_response(id, timeout, method, mode, |worker, name, params| {
            if let Some(updated) = worker.acp_controls_notification_for_control(
                name,
                params,
                control,
                config_id.as_deref(),
            ) {
                notified |= updated;
            }
        });
        if let Ok(Ok(response)) = &result
            && let Some(config_id) = config_id.as_deref()
        {
            let response_updated = self
                .acp_controls
                .read_for_control(response, control, config_id);
            if !notified
                && !response_updated
                && !response["configOptions"].is_array()
                && let Some(requested) = requested
            {
                if probe_model {
                    self.acp_controls.set_probed_model(config_id, requested);
                } else {
                    self.acp_controls.set_current(control, config_id, requested);
                }
            }
        }
        if self.state() != SessionState::Opening
            && result
                .as_ref()
                .is_err_and(|error| error.code == ErrorCode::Timeout)
        {
            if self.late_controls.len() == MAX_ITEMS {
                self.late_controls.pop_first();
            }
            self.late_controls.insert(id, method);
        }
        result
    }

    fn run(&mut self, commands: &Receiver<Command>) {
        let result = self.run_until_exit(commands);
        let requested = result.is_ok() && self.shared.closing.load(Ordering::Acquire);
        self.terminate(requested, result.err());
    }

    fn run_until_exit(&mut self, commands: &Receiver<Command>) -> RuntimeResult<()> {
        if self.protocol.adapter == Adapter::Codex && !self.shared.closing.load(Ordering::Acquire) {
            self.codex_model_list = self.request("model/list", json!({})).ok();
            if self.codex_model_list.is_none() {
                self.shared.catalog_pending.store(false, Ordering::Release);
            }
        }
        loop {
            self.events.flush();
            if self.shared.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            if self.events.overflow {
                return Err(RuntimeError::new(ErrorCode::QueueFull, "events"));
            }
            if let Some(command) = self.deferred.pop_front() {
                self.command(command, commands);
            } else if let Ok(command) = commands.try_recv() {
                self.command(command, commands);
            }
            self.check_deadlines()?;
            let wait = self.receive_wait_timeout();
            let result = match self.receive(wait) {
                Ok(result) => result,
                Err(error) => return Err(self.timeout_stage().map_or(error, timeout)),
            };
            if let Some(result) = result {
                match result {
                    Ok(message) => self
                        .message(message)
                        .map_err(|error| self.timeout_stage().map_or(error, timeout))?,
                    Err(error) => self.events.emit(AgentEvent::Error(error)),
                }
            }
        }
    }

    fn command(&mut self, command: Command, commands: &Receiver<Command>) {
        match command {
            Command::Submit(input, reply) => {
                let _ = reply.send(self.submit(input));
            }
            Command::Cancel(turn, reply) => {
                let _ = reply.send(self.cancel(turn));
            }
            Command::Decide(id, decision, reply) => {
                let _ = reply.send(self.decide(id, decision));
            }
            Command::RespondUserInput(id, response, reply) => {
                let _ = reply.send(self.respond_user_input(id, response));
            }
            Command::SetControl(control, value, reply) => {
                let _ = reply.send(self.set_control(control, value, commands));
            }
            Command::SetPermissionMode(mode, reply) => {
                let _ = reply.send(self.set_permission_mode(mode));
            }
        }
    }

    fn set_permission_mode(&mut self, mode: PermissionMode) -> RuntimeResult<()> {
        let auto_resolve = self.protocol.mode == PermissionMode::Interactive
            && mode == PermissionMode::AutoApprove;
        self.protocol.mode = mode;
        self.shared.info.lock().unwrap().permission_mode = mode;
        if auto_resolve
            && let Some(active) = self
                .active
                .as_ref()
                .filter(|active| active.cancelling.is_none())
        {
            let ids = active.approvals.keys().copied().collect::<Vec<_>>();
            let mut result = Ok(());
            for id in ids {
                let pending = &self.active.as_ref().unwrap().approvals[&id];
                let decision = if self.approval_expired(pending, self.clock.now()) {
                    self.reject(id, ApprovalDisposition::Expired, true)
                } else {
                    match self.auto_decide(id) {
                        Err(error) if error.code == ErrorCode::ApprovalExpired => {
                            self.reject(id, ApprovalDisposition::Expired, true)
                        }
                        decision => decision,
                    }
                };
                result = decision.and(result);
            }
            result?;
        }
        Ok(())
    }

    fn auto_decide(&mut self, id: ApprovalId) -> RuntimeResult<()> {
        let choices = &self.active.as_ref().unwrap().approvals[&id]
            .approval
            .choices;
        if choices
            .iter()
            .any(|choice| choice.option.kind == ApprovalOptionKind::AllowOnce)
        {
            self.decide(id, ApprovalDecision::AllowOnce)?;
        }
        Ok(())
    }

    fn set_control(
        &mut self,
        control: Control,
        value: String,
        commands: &Receiver<Command>,
    ) -> RuntimeResult<()> {
        if self.active.is_some() {
            return Err(RuntimeError::new(ErrorCode::TurnBusy, control.stage()));
        }
        match self.protocol.adapter {
            Adapter::Acp => {
                let (method, params) =
                    self.acp_controls.request(control, self.session(), &value)?;
                let result = self
                    .acp_control_response(
                        method,
                        params,
                        self.timeouts.handshake,
                        control,
                        Some(commands),
                        false,
                    )?
                    .map_err(|error| {
                        let kind = if error.code == -32601 {
                            ErrorCode::UnsupportedCapability
                        } else {
                            ErrorCode::ProtocolError
                        };
                        error.at(kind, method)
                    })?;
                if method == "session/set_model" {
                    self.apply_acp_control(method, &result);
                } else {
                    self.publish_controls(self.acp_controls.controls());
                }
            }
            Adapter::Codex => {
                let mut controls = self.controls.clone();
                match control {
                    Control::Model => {
                        controls::check_choice(
                            controls.models.iter().map(|model| model.id.as_str()),
                            control,
                            &value,
                        )?;
                        let changed = controls.current_model_id.as_ref() != Some(&value);
                        controls.current_model_id = Some(value);
                        controls::codex_thought_levels(&mut controls, changed);
                    }
                    Control::ThoughtLevel => {
                        controls::check_choice(
                            controls
                                .thought_levels
                                .iter()
                                .map(|level| level.id.as_str()),
                            control,
                            &value,
                        )?;
                        controls.current_thought_level_id = Some(value);
                    }
                }
                self.codex_override = true;
                self.publish_controls(controls);
            }
        }
        Ok(())
    }

    fn apply_acp_control(&mut self, method: &str, result: &Value) {
        if method == "session/set_model" {
            self.acp_controls.read_legacy_response(result);
        } else {
            self.acp_controls.read(result);
        }
        self.publish_controls(self.acp_controls.controls());
    }

    fn publish_controls(&mut self, controls: SessionControls) {
        self.publish_controls_with_catalog(controls, false);
    }

    fn publish_controls_with_catalog(&mut self, controls: SessionControls, clear_pending: bool) {
        if self.controls == controls {
            if clear_pending {
                self.shared.catalog_pending.store(false, Ordering::Release);
            }
            return;
        }
        self.controls = controls.clone();
        {
            let mut info = self.shared.info.lock().unwrap();
            info.controls = controls.clone();
            if self.protocol.adapter == Adapter::Acp {
                let identity = self.identity.as_mut().unwrap();
                identity.model.session_confirmed = controls.current_model_id.clone().map(ModelId);
                info.identity = Some(identity.clone());
            }
            if clear_pending {
                self.shared.catalog_pending.store(false, Ordering::Release);
            }
        }
        self.events.emit(AgentEvent::ControlsUpdated(controls));
    }

    fn acp_controls_notification(&mut self, method: &str, params: &Value) -> bool {
        let applied = method == "session/update"
            && self.protocol.session_of(params) == Some(self.session().0.as_str())
            && self.acp_controls.notification(params);
        if applied && self.state() != SessionState::Opening {
            self.publish_controls(self.acp_controls.controls());
        }
        applied
    }

    fn acp_controls_notification_for_control(
        &mut self,
        method: &str,
        params: &Value,
        control: Control,
        config_id: Option<&str>,
    ) -> Option<bool> {
        if method != "session/update"
            || self.protocol.session_of(params) != Some(self.session().0.as_str())
        {
            return None;
        }
        let updated = self
            .acp_controls
            .notification_for_control(params, control, config_id)?;
        if self.state() != SessionState::Opening {
            self.publish_controls(self.acp_controls.controls());
        }
        Some(updated)
    }

    fn submit(&mut self, input: TurnInput) -> RuntimeResult<TurnId> {
        if self.active.is_some() {
            return Err(RuntimeError::new(ErrorCode::TurnBusy, "submit"));
        }
        if input.text.trim().is_empty() || input.text.len() > wire::MAX_FRAME {
            return Err(RuntimeError::new(ErrorCode::InvalidInput, "prompt"));
        }
        let (method, mut params) = self.protocol.prompt(self.session(), input);
        if self.codex_override {
            if let Some(model) = &self.controls.current_model_id {
                params["model"] = json!(model);
            }
            if let Some(effort) = &self.controls.current_thought_level_id {
                params["effort"] = json!(effort);
            }
        }
        let now = self.clock.now();
        let prompt = self.request(method, params)?;
        self.idle_items.clear();
        self.idle_text_bytes = 0;
        self.turn_serial += 1;
        let id = TurnId(self.turn_serial);
        self.active = Some(Active {
            id,
            prompt,
            interrupt: None,
            external: None,
            started: now,
            begun: now,
            last_activity: now,
            heard: false,
            text_bytes: 0,
            cancel_requested: false,
            cancelling: None,
            timed_out_stage: None,
            usage: None,
            session_usage: None,
            unspecified_usage: None,
            approvals: BTreeMap::new(),
            user_inputs: BTreeMap::new(),
            human_wait_started: None,
            handled_requests: 0,
            items: BTreeMap::new(),
            error_emitted: false,
        });
        self.turn_model(None);
        self.set_state(SessionState::Running);
        self.events.emit(AgentEvent::TurnStarted { turn: id });
        Ok(id)
    }

    fn cancel(&mut self, id: TurnId) -> RuntimeResult<()> {
        let active = self
            .active
            .as_mut()
            .filter(|turn| turn.id == id)
            .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidInput, "cancel_turn"))?;
        if active.cancelling.is_some() {
            return Ok(());
        }
        active.cancel_requested = true;
        let rejected = self
            .clear_user_inputs(true)
            .and(self.reject_approvals(ApprovalDisposition::Cancelled, true));
        let interrupted = match self.protocol.adapter {
            Adapter::Acp => {
                let sent_at = self.clock.now();
                self.send(
                    json!({"method":"session/cancel","params":{"sessionId":self.session().0}}),
                )
                .map(|()| self.cancel_sent_at(sent_at))
            }
            Adapter::Codex => {
                let sent_at = self.clock.now();
                let result = self.interrupt();
                if result.is_ok()
                    && self
                        .active
                        .as_ref()
                        .is_some_and(|active| active.cancelling.is_none())
                {
                    self.cancel_sent_at(sent_at);
                }
                result
            }
        };
        rejected.and(interrupted)
    }

    fn cancel_sent(&mut self) {
        self.cancel_sent_at(self.clock.now());
    }

    fn cancel_sent_at(&mut self, at: Instant) {
        self.active.as_mut().unwrap().cancelling = Some(at);
        self.set_state(SessionState::Cancelling);
    }

    fn interrupt(&mut self) -> RuntimeResult<()> {
        let Some(active) = self.active.as_ref() else {
            return Ok(());
        };
        if active.interrupt.is_none()
            && active.cancel_requested
            && let Some(external) = &active.external
        {
            let sent_at = self.clock.now();
            let id = self.request(
                "turn/interrupt",
                json!({"threadId":self.session().0,"turnId":external}),
            )?;
            self.active.as_mut().unwrap().interrupt = Some(id);
            if self.active.as_ref().unwrap().cancelling.is_none() {
                self.cancel_sent_at(sent_at);
            }
        }
        Ok(())
    }

    fn interrupt_deferred(&mut self) -> RuntimeResult<()> {
        if let Err(error) = self.interrupt() {
            if let Some(stage) = self.timeout_stage() {
                return Err(timeout(stage));
            }
            self.events.emit(AgentEvent::Error(error));
        }
        Ok(())
    }

    fn decide(&mut self, id: ApprovalId, decision: ApprovalDecision) -> RuntimeResult<()> {
        let active = self.active.as_ref().ok_or_else(expired)?;
        let pending = active.approvals.get(&id).ok_or_else(expired)?;
        if active.cancelling.is_some() || self.approval_expired(pending, self.clock.now()) {
            return Err(expired());
        }
        let choices = &pending.approval.choices;
        let choice = match decision {
            ApprovalDecision::Select(index) => Some(
                choices
                    .get(index)
                    .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidInput, "approval_option"))?,
            ),
            ApprovalDecision::AllowOnce => Some(option(choices, ApprovalOptionKind::AllowOnce)?),
            ApprovalDecision::AllowAlways => {
                Some(option(choices, ApprovalOptionKind::AllowAlways)?)
            }
            ApprovalDecision::Deny => denial(choices),
        };
        let result = pending.approval.route.result(choice);
        let disposition = if choice.is_some_and(allowed) {
            ApprovalDisposition::Allowed
        } else {
            ApprovalDisposition::Denied
        };
        let wire_id = pending.wire_id.clone();
        let now = self.clock.now();
        self.respond(&wire_id, result)?;
        self.resolve_at(id, disposition, now);
        Ok(())
    }

    fn resolve(&mut self, id: ApprovalId, disposition: ApprovalDisposition) {
        self.resolve_at(id, disposition, self.clock.now());
    }

    fn resolve_at(&mut self, id: ApprovalId, disposition: ApprovalDisposition, now: Instant) {
        let (resolved, empty) = {
            let active = self.active.as_mut().unwrap();
            let resolved = active.approvals.remove(&id);
            let empty = active.approvals.is_empty() && active.user_inputs.is_empty();
            if resolved.is_some() {
                active.handled_requests += 1;
                active.last_activity = now;
                if !active.heard {
                    active.begun = now;
                }
                if empty && let Some(wait_started) = active.human_wait_started.take() {
                    active.started += now.duration_since(wait_started);
                }
                (true, empty)
            } else {
                (false, empty)
            }
        };
        if empty && self.state() == SessionState::AwaitingApproval {
            self.set_state(SessionState::Running);
        }
        if resolved {
            self.events
                .emit(AgentEvent::ApprovalResolved { id, disposition });
        }
    }

    fn reject(
        &mut self,
        id: ApprovalId,
        disposition: ApprovalDisposition,
        write: bool,
    ) -> RuntimeResult<()> {
        let pending = &self.active.as_ref().unwrap().approvals[&id];
        let wire_id = pending.wire_id.clone();
        let route = pending.approval.route;
        let choice = match (disposition, route) {
            (ApprovalDisposition::Cancelled, ApprovalRoute::AcpPermission) => None,
            _ => denial(&pending.approval.choices),
        };
        let result = route.result(choice);
        let sent = if write {
            self.respond(&wire_id, result)
        } else {
            Ok(())
        };
        self.resolve(id, disposition);
        sent
    }

    fn reject_approvals(
        &mut self,
        disposition: ApprovalDisposition,
        write: bool,
    ) -> RuntimeResult<()> {
        let ids = self
            .active
            .as_ref()
            .map(|active| active.approvals.keys().copied().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut result = Ok(());
        for id in ids {
            result = self.reject(id, disposition, write).and(result);
        }
        result
    }

    fn approval_expired(&self, pending: &PendingApproval, now: Instant) -> bool {
        self.timeouts
            .approval
            .is_some_and(|limit| now.duration_since(pending.begun) >= limit)
    }

    fn respond_user_input(
        &mut self,
        id: UserInputId,
        response: UserInputResponse,
    ) -> RuntimeResult<()> {
        let pending = self
            .active
            .as_ref()
            .and_then(|active| active.user_inputs.get(&id))
            .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidInput, "user_input"))?;
        let (result, disposition) = match response {
            UserInputResponse::Submit(answers) => (
                pending.route.submit(&pending.request.fields, &answers)?,
                UserInputDisposition::Submitted,
            ),
            UserInputResponse::Decline => (
                pending.route.result(UserInputDisposition::Declined),
                UserInputDisposition::Declined,
            ),
        };
        let wire_id = pending.wire_id.clone();
        let now = self.clock.now();
        self.respond(&wire_id, result)?;
        self.resolve_user_input_at(id, disposition, now);
        Ok(())
    }

    fn resolve_user_input(&mut self, id: UserInputId, disposition: UserInputDisposition) {
        self.resolve_user_input_at(id, disposition, self.clock.now());
    }

    fn resolve_user_input_at(
        &mut self,
        id: UserInputId,
        disposition: UserInputDisposition,
        now: Instant,
    ) {
        let active = self.active.as_mut().unwrap();
        active.user_inputs.remove(&id).unwrap();
        active.handled_requests += 1;
        active.last_activity = now;
        if active.user_inputs.is_empty() && active.approvals.is_empty() {
            if let Some(started) = active.human_wait_started.take() {
                active.started += now.duration_since(started);
            }
            if self.state() == SessionState::AwaitingApproval {
                self.set_state(SessionState::Running);
            }
        }
        self.events
            .emit(AgentEvent::UserInputResolved { id, disposition });
    }

    fn clear_user_inputs(&mut self, write: bool) -> RuntimeResult<()> {
        let mut result = Ok(());
        let ids = self
            .active
            .iter()
            .flat_map(|active| active.user_inputs.keys().copied())
            .collect::<Vec<_>>();
        let disposition = UserInputDisposition::Cancelled;
        for id in ids {
            let pending = &self.active.as_ref().unwrap().user_inputs[&id];
            if write {
                let wire_id = pending.wire_id.clone();
                result = result.and(self.respond(&wire_id, pending.route.result(disposition)));
            }
            self.resolve_user_input(id, disposition);
        }
        result
    }

    fn receive_wait_timeout(&self) -> Duration {
        let has_waker = self.shared.transport_waker.is_some();
        if !has_waker {
            return POLL;
        }
        if self.active.is_none() && self.late_controls.is_empty() {
            return IDLE_POLL;
        }
        let mut wait = ACTIVE_POLL;
        if let Some(active) = self.active.as_ref() {
            let now = self.clock.now();
            if let Some(cancelled) = active.cancelling {
                wait = wait.min(
                    self.timeouts
                        .cancel
                        .saturating_sub(now.duration_since(cancelled)),
                );
            } else {
                if let Some(limit) = self.timeouts.approval {
                    for pending in active.approvals.values() {
                        wait = wait.min(limit.saturating_sub(now.duration_since(pending.begun)));
                    }
                }
                if active.user_inputs.is_empty() && active.approvals.is_empty() {
                    if let Some(limit) = self.timeouts.turn {
                        wait = wait.min(limit.saturating_sub(now.duration_since(active.started)));
                    }
                    if !active.has_active_tool()
                        && let Some(limit) = self.timeouts.turn_idle
                    {
                        wait = wait
                            .min(limit.saturating_sub(now.duration_since(active.last_activity)));
                    }
                    if !active.heard {
                        wait = wait.min(
                            self.timeouts
                                .first_response
                                .saturating_sub(now.duration_since(active.begun)),
                        );
                    }
                }
            }
        }
        wait
    }

    fn timeout_stage(&self) -> Option<&'static str> {
        self.active.as_ref()?.timed_out_stage
    }

    fn check_deadlines(&mut self) -> RuntimeResult<()> {
        let Some(active) = self.active.as_ref() else {
            return Ok(());
        };
        let now = self.clock.now();
        if let Some(cancelled) = active.cancelling {
            return if now.duration_since(cancelled) >= self.timeouts.cancel {
                Err(timeout(active.timed_out_stage.unwrap_or("cancel")))
            } else {
                Ok(())
            };
        }
        let expired = active
            .approvals
            .iter()
            .filter(|(_, pending)| self.approval_expired(pending, now))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in expired {
            self.reject(id, ApprovalDisposition::Expired, true)?;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.cancelling.is_some())
        {
            return Ok(());
        }
        let active = self.active.as_ref().unwrap();
        if !active.user_inputs.is_empty() || !active.approvals.is_empty() {
            return Ok(());
        }
        let now = self.clock.now();
        let stage = if self
            .timeouts
            .turn
            .is_some_and(|limit| now.duration_since(active.started) >= limit)
        {
            "turn"
        } else if active.approvals.is_empty() {
            if !active.has_active_tool()
                && self
                    .timeouts
                    .turn_idle
                    .is_some_and(|limit| now.duration_since(active.last_activity) >= limit)
            {
                "turn_idle"
            } else if !active.heard
                && now.duration_since(active.begun) >= self.timeouts.first_response
            {
                "first_response"
            } else {
                return Ok(());
            }
        } else {
            return Ok(());
        };
        let turn = active.id;
        self.active.as_mut().unwrap().timed_out_stage = Some(stage);
        self.cancel(turn).map_err(|_| timeout(stage))?;
        // Codex may not have sent the turn ID yet. Start the grace period
        // even then, and send the interrupt when the ID arrives.
        if self.active.as_ref().unwrap().cancelling.is_none() {
            self.cancel_sent();
        }
        Ok(())
    }

    fn message(&mut self, message: Message) -> RuntimeResult<()> {
        match message {
            Message::Response {
                id: Some(id),
                result,
            } => self.response(id, result),
            Message::Response {
                id: None,
                result: Err(error),
            } => {
                self.events.emit(AgentEvent::Error(
                    error.at(ErrorCode::ProtocolError, "response"),
                ));
                Ok(())
            }
            Message::Response { .. } => Ok(()),
            Message::Request { id, method, params } => self.inbound_request(id, &method, &params),
            Message::Notification { method, params } => self.notification(&method, &params),
        }
    }

    fn response(&mut self, id: u64, result: Result<Value, wire::RemoteError>) -> RuntimeResult<()> {
        if let Some(method) = self.late_controls.remove(&id) {
            if let Ok(result) = result {
                self.apply_acp_control(method, &result);
            }
            return Ok(());
        }
        if self.codex_model_list == Some(id) {
            self.codex_model_list = None;
            let mut next_controls = None;
            if let Ok(result) = result
                && let Some(models) = controls::codex_models(&result)
            {
                let mut controls = self.controls.clone();
                let mut observed = controls
                    .models
                    .iter()
                    .map(|model| model.id.clone())
                    .collect::<BTreeSet<_>>();
                controls.models.extend(
                    models
                        .into_iter()
                        .filter(|model| observed.insert(model.id.clone())),
                );
                controls::codex_thought_levels(&mut controls, false);
                next_controls = Some(controls);
                if let Some(cursor) = result["nextCursor"]
                    .as_str()
                    .filter(|cursor| !cursor.is_empty())
                    && self.codex_model_cursors.len() < MAX_ITEMS
                    && self.codex_model_cursors.insert(cursor.to_owned())
                {
                    self.codex_model_list =
                        self.request("model/list", json!({"cursor":cursor})).ok();
                }
            }
            let clear_pending = self.codex_model_list.is_none();
            if let Some(controls) = next_controls {
                self.publish_controls_with_catalog(controls, clear_pending);
            } else if clear_pending {
                self.shared.catalog_pending.store(false, Ordering::Release);
            }
            return Ok(());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if active.interrupt == Some(id) {
            if let Err(error) = result {
                if let Some(stage) = active.timed_out_stage {
                    return Err(timeout(stage));
                }
                self.events.emit(AgentEvent::Error(
                    error.at(ErrorCode::ProtocolError, "interrupt"),
                ));
            }
            return Ok(());
        }
        if id != active.prompt {
            return Ok(());
        }
        active.heard = true;
        active.last_activity = self.clock.now();
        match (self.protocol.adapter, result) {
            (_, Err(error)) => {
                self.events.emit(AgentEvent::Error(
                    error.at(ErrorCode::ProtocolError, "prompt"),
                ));
                self.finish(
                    Finish {
                        status: TurnStatus::Failed,
                        error: None,
                        usage: None,
                        model: None,
                    },
                    true,
                )
            }
            (Adapter::Acp, Ok(result)) => self.finish(protocol::acp_finished(&result)?, true),
            (Adapter::Codex, Ok(result)) => {
                let id = result["turn"]["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| protocol::error("turn_identity"))?;
                if active
                    .external
                    .as_deref()
                    .is_some_and(|current| current != id)
                    || self.previous_turns.iter().any(|past| past == id)
                {
                    return Err(protocol::error("turn_identity"));
                }
                active.external = Some(id.into());
                self.interrupt_deferred()
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Value) -> RuntimeResult<()> {
        if self.protocol.session_of(params) != Some(self.session().0.as_str()) {
            return Ok(());
        }
        let updates = match self.protocol.adapter {
            Adapter::Acp if method == "session/update" => {
                if let Some(active) = &mut self.active {
                    active.heard = true;
                    active.last_activity = self.clock.now();
                }
                self.acp_controls_notification(method, params);
                protocol::acp_updates(params)
            }
            Adapter::Acp => return Ok(()),
            Adapter::Codex => {
                if method == "error" {
                    let id = params["turnId"].as_str();
                    if id.is_none()
                        || self.active.as_ref().is_some_and(|active| {
                            active.external.as_deref() == id
                                || (active.external.is_none()
                                    && !self
                                        .previous_turns
                                        .iter()
                                        .any(|past| Some(past.as_str()) == id))
                        })
                    {
                        if params["willRetry"].as_bool() == Some(true) {
                            if let Some(active) = &mut self.active
                                && id.is_some_and(|id| active.external.as_deref() == Some(id))
                            {
                                active.heard = true;
                                active.last_activity = self.clock.now();
                            }
                            return Ok(());
                        }
                        if let Some(active) = &mut self.active
                            && (id.is_none() || active.external.as_deref() == id)
                        {
                            active.heard = true;
                            active.last_activity = self.clock.now();
                            active.error_emitted = true;
                        }
                        let detail = wire::error_text(&params["error"]["message"])
                            .or_else(|| wire::error_text(&params["error"]["additionalDetails"]))
                            .or_else(|| wire::error_text(&params["error"]["additional_details"]))
                            .or_else(|| wire::error_text(&params["error"]["codexErrorInfo"]))
                            .or_else(|| wire::error_text(&params["error"]["codex_error_info"]))
                            .or_else(|| wire::error_text(&params["message"]))
                            .or_else(|| wire::error_text(&params["error"]))
                            .map(str::to_owned)
                            .or_else(|| {
                                (!params["error"]["codexErrorInfo"].is_null())
                                    .then(|| params["error"]["codexErrorInfo"].to_string())
                            })
                            .or_else(|| {
                                (!params["error"]["codex_error_info"].is_null())
                                    .then(|| params["error"]["codex_error_info"].to_string())
                            });
                        self.events.emit(AgentEvent::Error(
                            protocol::error(protocol::codex_error_stage(
                                &params["error"],
                                "codex_notification",
                            ))
                            .with_detail(detail.as_deref().unwrap_or_default()),
                        ));
                    }
                    return Ok(());
                }
                let Some(active) = self.active.as_mut() else {
                    return Ok(());
                };
                let id = if matches!(method, "turn/started" | "turn/completed") {
                    params["turn"]["id"].as_str()
                } else {
                    params["turnId"].as_str()
                };
                let Some(id) = id else {
                    return Ok(());
                };
                if method == "turn/started"
                    && active.external.is_none()
                    && !self.previous_turns.iter().any(|past| past == id)
                {
                    active.external = Some(id.into());
                    active.heard = true;
                    active.last_activity = self.clock.now();
                    return self.interrupt_deferred();
                }
                if active.external.as_deref() != Some(id) {
                    return Ok(());
                }
                active.heard = true;
                active.last_activity = self.clock.now();
                if method == "turn/started" {
                    return Ok(());
                }
                protocol::codex_updates(method, params)?
            }
        };
        for update in updates {
            self.update(update)?;
        }
        Ok(())
    }

    fn inbound_request(&mut self, id: Value, method: &str, params: &Value) -> RuntimeResult<()> {
        let Some(route) = RequestRoute::for_method(self.protocol.adapter, method, params) else {
            return self.unsupported(&id);
        };
        if self.protocol.session_of(params) != Some(self.session().0.as_str()) {
            return self.respond(&id, route.decline());
        }
        let Some(active) = self.active.as_mut() else {
            return self.respond(&id, route.decline());
        };
        if self.protocol.adapter == Adapter::Codex
            && !(method == "mcpServer/elicitation/request" && params["turnId"].is_null())
            && (active.external.is_none()
                || params["turnId"].as_str() != active.external.as_deref())
        {
            return self.respond(&id, route.decline());
        }
        if active
            .approvals
            .values()
            .any(|pending| pending.wire_id == id)
            || active
                .user_inputs
                .values()
                .any(|pending| pending.wire_id == id)
        {
            return Ok(());
        }
        if active.handled_requests + active.approvals.len() + active.user_inputs.len() >= MAX_ITEMS
        {
            self.respond(&id, route.decline())?;
            return Err(RuntimeError::new(ErrorCode::QueueFull, "approval_history"));
        }
        if id
            .as_str()
            .is_some_and(|id| id.len() > protocol::MAX_APPROVAL_TEXT)
        {
            active.handled_requests += 1;
            return self.respond(&id, route.decline());
        }
        if matches!(route, RequestRoute::UserInput(_))
            && !protocol::user_input::within_budget(params)
        {
            active.handled_requests += 1;
            return self.respond(&id, route.decline());
        }
        let Some(approval) = self.protocol.approval(method, params) else {
            if let RequestRoute::UserInput(route) = route {
                return self.inbound_user_input(id, route, method, params);
            }
            active.handled_requests += 1;
            return self.respond(&id, route.decline());
        };
        active.last_activity = self.clock.now();
        let can_allow = approval.choices.iter().any(allowed);
        if !can_allow
            || active.cancelling.is_some()
            || active.approvals.len() >= MAX_APPROVALS
            || !self.protocol.permits_approval(&approval)
        {
            active.heard = true;
            active.handled_requests += 1;
            return self.respond(&id, approval.route.result(denial(&approval.choices)));
        }
        self.approval_serial += 1;
        let approval_id = ApprovalId(self.approval_serial);
        let turn = active.id;
        let item = approval
            .item
            .as_ref()
            .map(|raw| self.item(raw).map(|item| item.id))
            .transpose()?;
        let request = ApprovalRequest {
            id: approval_id,
            turn,
            item,
            title: approval.title.clone(),
            options: approval
                .choices
                .iter()
                .map(|choice| choice.option.clone())
                .collect(),
        };
        let now = self.clock.now();
        let active = self.active.as_mut().unwrap();
        active.human_wait_started.get_or_insert(now);
        active.approvals.insert(
            approval_id,
            PendingApproval {
                wire_id: id,
                approval,
                begun: now,
            },
        );
        self.set_state(SessionState::AwaitingApproval);
        self.events.emit(AgentEvent::ApprovalRequested(request));
        if self.protocol.mode == PermissionMode::AutoApprove {
            self.auto_decide(approval_id)?;
        }
        Ok(())
    }

    fn inbound_user_input(
        &mut self,
        wire_id: Value,
        route: UserInputRoute,
        method: &str,
        params: &Value,
    ) -> RuntimeResult<()> {
        let active = self.active.as_mut().unwrap();
        if active.cancel_requested || active.user_inputs.len() >= MAX_APPROVALS {
            let disposition = if active.cancel_requested {
                UserInputDisposition::Cancelled
            } else {
                UserInputDisposition::Declined
            };
            active.handled_requests += 1;
            return self.respond(&wire_id, route.result(disposition));
        }
        let Some((route, form)) = self.protocol.user_input(method, params) else {
            active.handled_requests += 1;
            return self.respond(&wire_id, route.result(UserInputDisposition::Declined));
        };
        self.user_input_serial += 1;
        let id = UserInputId(self.user_input_serial);
        let turn = active.id;
        let item = form
            .item
            .as_deref()
            .map(|raw| self.item(raw).map(|item| item.id))
            .transpose()?;
        let request = UserInputRequest {
            id,
            turn,
            item,
            title: form.title,
            fields: form.fields,
        };
        let active = self.active.as_mut().unwrap();
        let now = self.clock.now();
        active.human_wait_started.get_or_insert(now);
        active.last_activity = now;
        active.heard = true;
        active.user_inputs.insert(
            id,
            PendingUserInput {
                wire_id,
                route,
                request: request.clone(),
            },
        );
        self.set_state(SessionState::AwaitingApproval);
        self.events.emit(AgentEvent::UserInputRequested(request));
        Ok(())
    }

    fn update(&mut self, update: Update) -> RuntimeResult<()> {
        match update {
            Update::Usage(usage) => self.usage(usage),
            update if self.active.is_none() => {
                if self.protocol.adapter == Adapter::Acp
                    && let Some(turn) = self.last_completed_turn
                {
                    self.idle_acp_update(turn, update);
                }
            }
            Update::Text {
                item,
                text,
                thought,
            } => {
                let active = self.active.as_mut().unwrap();
                active.text_bytes += text.len();
                if active.text_bytes > MAX_TEXT {
                    return Err(RuntimeError::new(ErrorCode::QueueFull, "text"));
                }
                let turn = active.id;
                let item = self.item(&item)?.id;
                self.events.emit(if thought {
                    AgentEvent::ThoughtDelta { turn, item, text }
                } else {
                    AgentEvent::TextDelta { turn, item, text }
                });
            }
            Update::Tool { item, tool } => {
                let turn = self.active.as_ref().unwrap().id;
                let item = self.item(&item)?;
                item.is_tool = true;
                item.kind = tool.kind.or(item.kind.take());
                item.title = tool.title.or(item.title.take());
                item.status = tool.status.or(item.status.take());
                let update = ToolUpdate {
                    turn,
                    item: item.id,
                    kind: item.kind.clone(),
                    title: item.title.clone(),
                    status: item.status.clone(),
                    structured_content: tool.structured,
                    content: tool.content,
                    subagent: tool.subagent,
                };
                self.events.emit(AgentEvent::ToolUpdated(update));
            }
            Update::ClearTool { item } => {
                if let Some(entry) = self.active.as_mut().unwrap().items.get_mut(&item) {
                    entry.is_tool = false;
                }
            }
            Update::Plan {
                explanation,
                entries,
            } => {
                let turn = self.active.as_ref().unwrap().id;
                self.events.emit(AgentEvent::PlanUpdated {
                    turn,
                    explanation,
                    entries,
                });
            }
            Update::Finished(finish) => self.finish(finish, true)?,
        }
        Ok(())
    }

    fn idle_acp_update(&mut self, turn: TurnId, update: Update) {
        match update {
            Update::Text {
                item,
                text,
                thought,
            } => {
                if self.idle_text_bytes.saturating_add(text.len()) > MAX_TEXT {
                    return;
                }
                let Some(item_id) = self.idle_item(&item).map(|entry| entry.id) else {
                    return;
                };
                self.idle_text_bytes += text.len();
                self.events.emit(if thought {
                    AgentEvent::ThoughtDelta {
                        turn,
                        item: item_id,
                        text,
                    }
                } else {
                    AgentEvent::TextDelta {
                        turn,
                        item: item_id,
                        text,
                    }
                });
            }
            Update::Tool { item, tool } => {
                let Some(entry) = self.idle_item(&item) else {
                    return;
                };
                entry.is_tool = true;
                entry.kind = tool.kind.or(entry.kind.take());
                entry.title = tool.title.or(entry.title.take());
                entry.status = tool.status.or(entry.status.take());
                let update = ToolUpdate {
                    turn,
                    item: entry.id,
                    kind: entry.kind.clone(),
                    title: entry.title.clone(),
                    status: entry.status.clone(),
                    structured_content: tool.structured,
                    content: tool.content,
                    subagent: tool.subagent,
                };
                self.events.emit(AgentEvent::ToolUpdated(update));
            }
            Update::ClearTool { item } => {
                if let Some(entry) = self.idle_items.get_mut(&item) {
                    entry.is_tool = false;
                }
            }
            Update::Plan {
                explanation,
                entries,
            } => {
                self.events.emit(AgentEvent::PlanUpdated {
                    turn,
                    explanation,
                    entries,
                });
            }
            Update::Usage(_) | Update::Finished(_) => {}
        }
    }

    fn idle_item(&mut self, raw: &str) -> Option<&mut Item> {
        if self.idle_items.len() >= MAX_ITEMS && !self.idle_items.contains_key(raw) {
            return None;
        }
        Some(self.idle_items.entry(raw.into()).or_insert_with(|| {
            self.item_serial += 1;
            Item {
                id: ItemId(self.item_serial),
                is_tool: false,
                kind: None,
                title: None,
                status: None,
            }
        }))
    }

    fn item(&mut self, raw: &str) -> RuntimeResult<&mut Item> {
        let items = &mut self.active.as_mut().unwrap().items;
        if items.len() >= MAX_ITEMS && !items.contains_key(raw) {
            return Err(RuntimeError::new(ErrorCode::QueueFull, "items"));
        }
        Ok(items.entry(raw.into()).or_insert_with(|| {
            self.item_serial += 1;
            Item {
                id: ItemId(self.item_serial),
                is_tool: false,
                kind: None,
                title: None,
                status: None,
            }
        }))
    }

    fn usage(&mut self, mut usage: TurnUsage) {
        if let Some(cost) = usage.cost.as_ref()
            && cost.scope != usage.scope
        {
            let mut reported = TurnUsage::empty(cost.scope);
            reported.cost = usage.cost.take();
            self.merge_usage(reported);
        }
        if !usage.is_empty() {
            self.merge_usage(usage);
        }
    }

    fn merge_usage(&mut self, usage: TurnUsage) {
        let Some(active) = self.active.as_mut() else {
            if usage.scope != UsageScope::Turn {
                self.events
                    .emit(AgentEvent::UsageUpdated { turn: None, usage });
            }
            return;
        };
        let source = match usage.scope {
            UsageScope::Turn => &mut active.usage,
            UsageScope::Session => &mut active.session_usage,
            UsageScope::Unspecified => &mut active.unspecified_usage,
        };
        let mut merged = source
            .clone()
            .unwrap_or_else(|| TurnUsage::empty(usage.scope));
        merged.merge(usage);
        if source.as_ref() != Some(&merged) {
            *source = Some(merged.clone());
            self.events.emit(AgentEvent::UsageUpdated {
                turn: Some(active.id),
                usage: merged,
            });
        }
    }

    fn finish(&mut self, mut finish: Finish, write: bool) -> RuntimeResult<()> {
        let rejected = self
            .clear_user_inputs(write)
            .and(self.reject_approvals(ApprovalDisposition::Cancelled, write));
        if let Some(usage) = finish.usage {
            self.usage(usage);
        }
        if let Some(active) = self.active.take() {
            if let Some(stage) = active.timed_out_stage {
                finish.status = TurnStatus::Failed;
                finish.error = Some(timeout(stage));
            }
            if let Some(error) = finish.error.filter(|_| !active.error_emitted) {
                self.events.emit(AgentEvent::Error(error));
            }
            if let Some(external) = active.external {
                if self.previous_turns.len() == MAX_EVENTS {
                    self.previous_turns.pop_front();
                }
                self.previous_turns.push_back(external);
            }
            self.last_completed_turn = Some(active.id);
            self.turn_model(finish.model.clone());
            if self.state() != SessionState::Closing {
                self.set_state(SessionState::Ready);
            }
            self.events.emit(AgentEvent::TurnFinished {
                turn: active.id,
                status: finish.status,
                usage: active.usage,
                resolved_model: finish.model,
            });
        }
        rejected
    }

    fn terminate(&mut self, requested: bool, error: Option<RuntimeError>) {
        self.shared.catalog_pending.store(false, Ordering::Release);
        self.set_state(SessionState::Closing);
        let mut close_result = Ok(());
        let reported_timeout = self.timeout_stage().is_some();
        if self.active.is_some() {
            let status = if requested {
                TurnStatus::Cancelled
            } else {
                TurnStatus::Failed
            };
            close_result = self.finish(
                Finish {
                    status,
                    error: None,
                    usage: None,
                    model: None,
                },
                requested,
            );
        }
        if requested && self.caps.close_session && self.identity.is_some() {
            close_result = self.close_protocol().and(close_result);
        }
        if self.identity.is_none() {
            self.timeouts.exit_grace = Duration::from_millis(20);
            self.timeouts.term_grace = Duration::from_millis(60);
        }
        if let Some(error) = error
            && !reported_timeout
        {
            self.events.emit(AgentEvent::Error(error));
        }
        let mut outcome = match self.transport.shutdown(&self.timeouts) {
            Ok(outcome) => outcome,
            Err(error) => {
                self.events.emit(AgentEvent::Error(error.clone()));
                close_result = Err(error);
                ExitOutcome::default()
            }
        };
        if let Err(error) = &close_result
            && error.stage != "reap_group"
            && error.stage != "reap"
        {
            self.events.emit(AgentEvent::Error(error.clone()));
        }
        outcome.requested = requested;
        {
            let mut info = self.shared.info.lock().unwrap();
            info.state = SessionState::Exited;
            info.close_result = close_result;
        }
        self.events.emit(AgentEvent::Exited(outcome));
        self.events.complete();
        self.shared.notify_events();
    }

    fn close_protocol(&mut self) -> RuntimeResult<()> {
        let id = self.request("session/close", json!({"sessionId":self.session().0}))?;
        self.wait_response(
            id,
            self.timeouts.protocol_close,
            "session/close",
            WaitMode::Close,
            |_, _, _| {},
        )?
        .map_err(|error| error.at(ErrorCode::ProtocolError, "session/close"))?;
        Ok(())
    }

    fn wait_response(
        &mut self,
        id: u64,
        duration: Duration,
        stage: &'static str,
        mode: WaitMode<'_>,
        mut on_notification: impl FnMut(&mut Self, &str, &Value),
    ) -> RuntimeResult<Result<Value, wire::RemoteError>> {
        let start = self.clock.now();
        loop {
            match &mode {
                WaitMode::Open if self.shared.closing.load(Ordering::Acquire) => {
                    return Err(closed(stage));
                }
                WaitMode::Control(commands) => {
                    if self.shared.closing.load(Ordering::Acquire) {
                        return Err(closed(stage));
                    }
                    if let Ok(command) = commands.try_recv() {
                        match command {
                            command @ (Command::Submit(_, _) | Command::SetControl(_, _, _))
                                if self.deferred.len() < MAX_COMMANDS =>
                            {
                                self.deferred.push_back(command)
                            }
                            Command::Submit(_, reply) => {
                                let _ = reply
                                    .send(Err(RuntimeError::new(ErrorCode::QueueFull, "command")));
                            }
                            Command::SetControl(_, _, reply) => {
                                let _ = reply
                                    .send(Err(RuntimeError::new(ErrorCode::QueueFull, "command")));
                            }
                            command => self.command(command, commands),
                        }
                    }
                }
                WaitMode::Probe(cancel) => check_probe_cancel(cancel)?,
                WaitMode::Open | WaitMode::Close => {}
            }
            if self.events.overflow {
                return Err(RuntimeError::new(ErrorCode::QueueFull, "events"));
            }
            let elapsed = self.clock.now().duration_since(start);
            if elapsed >= duration {
                return Err(timeout(stage));
            }
            if let Some(message) = self.receive(POLL.min(duration.saturating_sub(elapsed)))? {
                match message {
                    Ok(Message::Response {
                        id: Some(response),
                        result,
                    }) if response == id => return Ok(result),
                    Ok(Message::Response {
                        id: Some(response),
                        result,
                    }) if self.late_controls.contains_key(&response) => {
                        self.response(response, result)?;
                    }
                    Ok(Message::Response {
                        id: None,
                        result: Err(error),
                    }) => {
                        self.events
                            .emit(AgentEvent::Error(error.at(ErrorCode::ProtocolError, stage)));
                    }
                    Ok(Message::Request { .. }) if matches!(mode, WaitMode::Probe(_)) => {}
                    Ok(Message::Request { id, method, .. }) => {
                        self.refuse_opening_request(&id, &method)?;
                    }
                    Ok(Message::Notification { method, params }) => {
                        on_notification(self, &method, &params);
                    }
                    Ok(_) => {}
                    Err(error) => self.events.emit(AgentEvent::Error(error)),
                }
            }
            self.events.flush();
        }
    }

    fn receive(&mut self, wait: Duration) -> RuntimeResult<Option<RuntimeResult<Message>>> {
        if let Some(message) = self.incoming.pop_front() {
            return Ok(Some(message));
        }
        match self.transport.receive(wait)? {
            Some(TransportEvent::Bytes(bytes)) => {
                let adapter = self.protocol.adapter;
                self.lines.push(&bytes, |line| {
                    self.incoming
                        .push_back(line.and_then(|line| wire::parse(adapter, line)))
                });
                Ok(self.incoming.pop_front())
            }
            Some(TransportEvent::Eof) => {
                if self.lines.truncated() {
                    self.events.emit(AgentEvent::Error(wire::invalid()));
                }
                Err(closed("eof"))
            }
            None => Ok(None),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> RuntimeResult<u64> {
        self.rpc_serial += 1;
        let id = self.rpc_serial;
        self.send(json!({"id":id,"method":method,"params":params}))?;
        Ok(id)
    }

    fn respond(&mut self, id: &Value, result: Value) -> RuntimeResult<()> {
        self.send(json!({"id":id,"result":result}))
    }

    fn unsupported(&mut self, id: &Value) -> RuntimeResult<()> {
        self.send(json!({"id":id,"error":{"code":-32601,"message":"Host method unavailable"}}))
    }

    fn send(&mut self, value: Value) -> RuntimeResult<()> {
        wire::send(self.protocol.adapter, self.transport.as_mut(), value)
    }

    fn session(&self) -> &EngineSessionId {
        &self.identity.as_ref().unwrap().engine_session_id
    }

    fn state(&self) -> SessionState {
        self.shared.info.lock().unwrap().state
    }

    fn set_state(&self, state: SessionState) {
        let changed = {
            let mut info = self.shared.info.lock().unwrap();
            let changed = info.state != state;
            info.state = state;
            changed
        };
        if changed {
            self.shared.notify_events();
        }
    }

    fn turn_model(&mut self, model: Option<ModelId>) {
        if let Some(identity) = self.identity.as_mut() {
            identity.model.turn_confirmed = model;
            self.shared.info.lock().unwrap().identity = Some(identity.clone());
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.state() != SessionState::Exited {
            let _ = self.transport.shutdown(&self.timeouts);
        }
    }
}

fn timeout(stage: &'static str) -> RuntimeError {
    RuntimeError::new(ErrorCode::Timeout, stage)
}
fn check_probe_cancel(cancel: &[&AtomicBool]) -> RuntimeResult<()> {
    if cancel.iter().any(|flag| flag.load(Ordering::Acquire)) {
        return Err(closed("cancelled"));
    }
    Ok(())
}

fn closed(stage: &'static str) -> RuntimeError {
    RuntimeError::new(ErrorCode::TransportClosed, stage)
}
fn expired() -> RuntimeError {
    RuntimeError::new(ErrorCode::ApprovalExpired, "decision")
}

fn option(choices: &[Choice], kind: ApprovalOptionKind) -> RuntimeResult<&Choice> {
    choices
        .iter()
        .find(|choice| choice.option.kind == kind)
        .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidInput, "approval_option"))
}

fn denial(choices: &[Choice]) -> Option<&Choice> {
    choices
        .iter()
        .find(|choice| choice.option.kind == ApprovalOptionKind::RejectOnce)
}

struct Publisher {
    sender: SyncSender<AgentEvent>,
    pending: VecDeque<AgentEvent>,
    overflow: bool,
    waker: Option<Arc<Shared>>,
}

impl Publisher {
    fn emit(&mut self, event: AgentEvent) {
        self.flush();
        if self
            .pending
            .back_mut()
            .is_some_and(|last| merge_delta(last, &event))
        {
            return;
        }
        if self.pending.len() >= MAX_EVENTS {
            if !essential(&event) {
                return;
            }
            if self.pending.len() >= MAX_EVENTS + MAX_APPROVALS + 8 {
                self.overflow = true;
                return;
            }
        }
        self.pending.push_back(event);
        self.flush();
    }

    fn flush(&mut self) {
        let mut sent = false;
        while let Some(event) = self.pending.pop_front() {
            match self.sender.try_send(event) {
                Ok(()) => sent = true,
                Err(TrySendError::Full(event)) => {
                    self.pending.push_front(event);
                    break;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.pending.clear();
                    break;
                }
            }
        }
        if sent && let Some(shared) = &self.waker {
            shared.notify_events();
        }
    }

    fn complete(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(125);
        loop {
            self.flush();
            if self.pending.is_empty() {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(POLL.min(remaining));
        }
        self.pending.clear();
    }
}

fn essential(event: &AgentEvent) -> bool {
    matches!(
        event,
        AgentEvent::ApprovalRequested(_)
            | AgentEvent::ApprovalResolved { .. }
            | AgentEvent::UserInputRequested(_)
            | AgentEvent::UserInputResolved { .. }
            | AgentEvent::TurnFinished { .. }
            | AgentEvent::Error(_)
            | AgentEvent::Exited(_)
    )
}

fn merge_delta(left: &mut AgentEvent, right: &AgentEvent) -> bool {
    match (left, right) {
        (
            AgentEvent::TextDelta {
                turn: a,
                item: b,
                text,
            },
            AgentEvent::TextDelta {
                turn: c,
                item: d,
                text: next,
            },
        )
        | (
            AgentEvent::ThoughtDelta {
                turn: a,
                item: b,
                text,
            },
            AgentEvent::ThoughtDelta {
                turn: c,
                item: d,
                text: next,
            },
        ) if a == c && b == d && text.len() + next.len() <= MAX_DELTA_BATCH => {
            text.push_str(next);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_reserves_space_for_critical_events_and_flushes_with_a_deadline() {
        let (sender, _receiver) = mpsc::sync_channel(0);
        let mut events = Publisher {
            sender,
            pending: VecDeque::new(),
            overflow: false,
            waker: None,
        };
        for n in 0..(MAX_EVENTS + 8) {
            events.emit(AgentEvent::TextDelta {
                turn: TurnId(1),
                item: ItemId(n as u64),
                text: "delta".into(),
            });
        }
        assert_eq!(events.pending.len(), MAX_EVENTS);
        assert!(!events.overflow);
        for _ in 0..MAX_APPROVALS + 8 {
            events.emit(AgentEvent::Error(timeout("fixture")));
        }
        assert!(!events.overflow);
        events.emit(AgentEvent::Error(timeout("fixture")));
        assert!(events.overflow);
        let start = Instant::now();
        events.complete();
        assert!(start.elapsed() <= Duration::from_millis(250));
        assert!(events.pending.is_empty());
    }

    #[test]
    fn waiting_command_returns_when_closing_even_if_the_worker_retains_the_reply() {
        let (commands, receiver) = mpsc::sync_channel(1);
        let (sender, events) = mpsc::sync_channel(1);
        let shared = Arc::new(Shared {
            info: Mutex::new(Info {
                state: SessionState::Ready,
                identity: None,
                controls: SessionControls::default(),
                replay: Vec::new(),
                permission_mode: PermissionMode::Interactive,
                close_result: Ok(()),
            }),
            closing: AtomicBool::new(false),
            catalog_pending: AtomicBool::new(false),
            transport_waker: None,
            event_waker: Mutex::new(None),
        });
        let caller_shared = Arc::clone(&shared);
        let caller = thread::spawn(move || {
            let handle = SessionHandle {
                commands,
                events: Arc::new(Mutex::new(events)),
                shared: caller_shared,
                join: Mutex::new(None),
            };
            handle.set_model("sample")
        });
        let _command = receiver.recv_timeout(Duration::from_secs(1)).unwrap();
        let start = Instant::now();
        shared.closing.store(true, Ordering::Release);
        assert_eq!(
            caller.join().unwrap().unwrap_err().code,
            ErrorCode::TransportClosed
        );
        assert!(start.elapsed() <= Duration::from_millis(100));
        drop(sender);
    }
}
