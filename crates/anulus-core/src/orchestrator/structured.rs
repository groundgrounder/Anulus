use super::*;
use crate::{
    config::{HomeMode, ProtocolKind, ProtocolPermissionMode, proxy::launch_program},
    ledger::Usage,
    paths::{OPEN_NOFOLLOW_NONBLOCK, current_uid},
    session_history::HistoryStore,
};
use anulus_agent::{
    AccessScope, Adapter, AgentEvent, AgentRuntime, ApprovalDecision, ApprovalId, Capabilities,
    EngineSessionId, ErrorCode, ExitOutcome, ItemId, McpServer, PermissionMode, ReplayedEntry,
    RuntimeError, SessionConfig, SessionControls, SessionHandle, SessionState, TurnId, TurnInput,
    TurnStatus, TurnUsage, UsageScope, UserInputId, UserInputRequest, UserInputResponse,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError},
};

const TURN_TEXT_LIMIT: usize = 2048;
const HISTORY_LIMIT: usize = 4096;
const SUBSCRIBER_CHANNEL_LIMIT: usize = 1024;
const INBOX_LIMIT: usize = 256;
const MAX_PROMPT_BYTES: usize = 128 * 1024;

pub(super) fn sweep_orphan_job_temp_dirs(root: &Path) {
    let Some(uid) = current_uid() else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with("anulus-job-")
        {
            continue;
        }
        let Ok(dir_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !dir_meta.file_type().is_dir() || dir_meta.uid() != uid {
            continue;
        }
        let lock_path = path.join(".anulus-job.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(lock_meta) => {
                if !lock_meta.file_type().is_file() || lock_meta.uid() != uid {
                    continue;
                }
                let Ok(lock) = fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
                    .open(&lock_path)
                else {
                    continue;
                };
                let Ok(opened_meta) = lock.metadata() else {
                    continue;
                };
                if !opened_meta.file_type().is_file()
                    || opened_meta.uid() != uid
                    || (opened_meta.dev(), opened_meta.ino()) != (lock_meta.dev(), lock_meta.ino())
                {
                    continue;
                }
                if lock.try_lock().is_ok() {
                    let _ = fs::remove_dir_all(&path);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let old_enough = dir_meta
                    .modified()
                    .and_then(|modified| modified.elapsed().map_err(std::io::Error::other))
                    .is_ok_and(|age| age > Duration::from_secs(60));
                if old_enough {
                    let _ = fs::remove_dir_all(path);
                }
            }
            Err(_) => {}
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionExit {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOrigin {
    User,
    Dispatch,
    Receipt,
    Reply,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct QueuedUserTurn {
    pub id: u64,
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[allow(clippy::large_enum_variant)]
pub enum HostSessionEvent {
    QueueUpdated(Vec<QueuedUserTurn>),
    TurnSubmitted {
        turn: TurnId,
        text: String,
        origin: TurnOrigin,
    },
    Agent(AgentEvent),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ProtocolSessionOverview {
    pub protocol: ProtocolKind,
    pub state: SessionState,
    pub pending_approvals: Vec<u64>,
    pub pending_inbox_count: usize,
    pub queued_user_turns: Vec<QueuedUserTurn>,
    pub permission_mode: PermissionMode,
    pub access_mode: AccessMode,
    pub permission_locked: bool,
    pub can_switch_permission_live: bool,
    pub controls: SessionControls,
    pub active_turn: Option<u64>,
    pub capabilities: Option<Capabilities>,
    pub engine_session_id: Option<String>,
    pub exit: Option<SessionExit>,
}

struct QueuedTurn {
    id: u64,
    text: String,
    extra_context: Option<String>,
    origin: TurnOrigin,
    receipts: Vec<UndeliveredReceipt>,
}

pub(super) struct ProtocolLaunch {
    pub kind: ProtocolKind,
    pub config: SessionConfig,
    pub external_id: Option<EngineSessionId>,
    pub initial_prompt: Option<String>,
    pub home_mode: HomeMode,
    pub isolate_omp: bool,
    pub read_only_launcher: Option<PathBuf>,
    landlock_writable_dirs: Vec<PathBuf>,
    landlock_writable_files: Vec<PathBuf>,
    pub secret_token: Option<String>,
    error_filter: RuntimeOutputFilter,
    path_env: Option<OsString>,
    job_temp_id: Option<String>,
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
        let spec = launch
            .stack
            .protocol_launch_spec(&state.config, read_only)
            .map_err(HostError::operation)?;
        identity_env.insert("ANULUS_EXECUTION_CWD".into(), path_value(launch.cwd)?);
        identity_env.insert(
            "ANULUS_MCP_PROGRAM".into(),
            path_value(&state.options.mcp_program)?,
        );
        let secret_token = identity_env.get("ANULUS_SESSION_TOKEN").cloned();
        let mut error_secrets = BTreeSet::new();
        for value in identity_env.values() {
            super::remember_secret(&mut error_secrets, value);
        }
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
        let (writable_roots, landlock_writable_dirs, landlock_writable_files) = launch
            .job
            .filter(|job| job.role != Role::L2Handoff)
            .map(|job| {
                let report = dispatch::result_path(job.role, &job.paths);
                (
                    vec![
                        report
                            .parent()
                            .expect("resolved report has a parent")
                            .into(),
                        job.paths.evidence.clone(),
                    ],
                    vec![job.paths.evidence.clone()],
                    vec![report.to_path_buf()],
                )
            })
            .unwrap_or_default();
        let engine = &state.config.engines[engine_id];
        let permission_mode = launch
            .permission_mode
            .or(engine.protocol_permission_mode)
            .unwrap_or_default()
            .into();
        let clear_never_approval =
            launch.permission_mode == Some(ProtocolPermissionMode::Interactive);
        Self::build(
            state,
            engine_id,
            spec,
            launch.cwd,
            proxy,
            vec![mcp],
            error_secrets,
            secret_token,
            launch.stack.model.clone(),
            launch.stack.thought_level.clone(),
            launch.external_id.cloned(),
            initial_prompt,
            read_only,
            permission_mode,
            clear_never_approval,
            writable_roots,
            landlock_writable_dirs,
            landlock_writable_files,
            launch.job.map(|job| job.id.clone()),
        )
    }

    pub fn for_probe(
        state: &State,
        engine_id: &str,
        cwd: &Path,
        proxy: &crate::config::ProxyPlan,
    ) -> Result<Self> {
        let engine = state
            .config
            .engines
            .get(engine_id)
            .ok_or_else(|| HostError::invalid(format!("unknown engine: {engine_id}")))?;
        let stack = SelectedStack {
            engine: engine_id.into(),
            model: None,
            model_family: engine.default_family.clone().unwrap_or_default(),
            thought_level: None,
        };
        let spec = stack
            .protocol_launch_spec(&state.config, true)
            .map_err(HostError::operation)?;
        Self::build(
            state,
            engine_id,
            spec,
            cwd,
            proxy,
            Vec::new(),
            BTreeSet::new(),
            None,
            None,
            None,
            None,
            None,
            true,
            PermissionMode::Interactive,
            true,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        state: &State,
        engine_id: &str,
        spec: crate::routing::LaunchSpec,
        cwd: &Path,
        proxy: &crate::config::ProxyPlan,
        mcp: Vec<McpServer>,
        mut error_secrets: BTreeSet<String>,
        secret_token: Option<String>,
        model: Option<String>,
        thought_level: Option<String>,
        external_id: Option<EngineSessionId>,
        initial_prompt: Option<String>,
        read_only: bool,
        permission_mode: PermissionMode,
        clear_never_approval: bool,
        writable_roots: Vec<PathBuf>,
        landlock_writable_dirs: Vec<PathBuf>,
        landlock_writable_files: Vec<PathBuf>,
        job_temp_id: Option<String>,
    ) -> Result<Self> {
        let engine = &state.config.engines[engine_id];
        let kind = state.config.effective_protocol(engine_id);
        let adapter = match kind {
            ProtocolKind::Acp => Adapter::Acp,
            ProtocolKind::Codex => Adapter::Codex,
        };
        #[cfg(not(target_os = "linux"))]
        if read_only && adapter == Adapter::Acp && engine.enforce_landlock == Some(true) {
            return Err(HostError::operation(
                "enforce_landlock is only supported on Linux",
            ));
        }
        let program_path = launch_program(&spec.program, cwd);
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
        if let Some(path) = &state.options.path_env {
            env.insert("PATH".into(), Some(path.clone()));
        }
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
        let command = crate::config::apply_proxy_to_protocol_with_inherited(
            program_path,
            spec.args.into_iter().map(OsString::from).collect(),
            proxy,
            &parent,
            env,
            &state.options.inherited_proxy_env,
        );
        for (key, value) in &command.env {
            if key.as_encoded_bytes().starts_with(b"ANULUS_")
                && let Some(value) = value.as_deref().and_then(OsStr::to_str)
            {
                super::remember_secret(&mut error_secrets, value);
            }
        }
        let error_filter = RuntimeOutputFilter {
            secrets: RwLock::new(error_secrets),
            ..RuntimeOutputFilter::default()
        };
        let access_scope = if read_only {
            AccessScope::ReadOnly
        } else {
            AccessScope::Write
        };
        let mut codex_approval_policy = engine.codex_approval_policy.clone();
        if adapter == Adapter::Codex
            && clear_never_approval
            && codex_approval_policy.as_deref() == Some("never")
        {
            codex_approval_policy = None;
        }
        let mut codex_extra_config = BTreeMap::new();
        if adapter == Adapter::Codex {
            let mut projects = serde_json::Map::new();
            projects.insert(path_value(cwd)?, json!({"trust_level":"trusted"}));
            codex_extra_config.insert("projects".into(), Value::Object(projects));
        }
        Ok(Self {
            kind,
            config: SessionConfig {
                adapter,
                command: command.program,
                args: command.args,
                cwd: cwd.into(),
                env: command.env,
                proxy: anulus_agent::ProxyPolicy::Follow,
                home_mode: anulus_agent::HomeMode::Native,
                permission_mode,
                access_scope,
                writable_roots,
                mcp,
                model,
                thought_level,
                codex_sandbox: engine.codex_sandbox.clone(),
                codex_approval_policy,
                codex_extra_config,
            },
            external_id,
            initial_prompt,
            home_mode: state.config.effective_home_mode(engine_id),
            isolate_omp: adapter == Adapter::Acp
                && state.config.effective_adapter(engine_id) == crate::EngineAdapter::Omp,
            #[cfg(target_os = "linux")]
            read_only_launcher: (read_only
                && adapter == Adapter::Acp
                && state.config.should_enforce_landlock(engine_id))
            .then(|| state.options.mcp_program.clone()),
            #[cfg(not(target_os = "linux"))]
            read_only_launcher: None,
            landlock_writable_dirs,
            landlock_writable_files,
            secret_token,
            error_filter,
            path_env: state.options.path_env.clone(),
            job_temp_id,
        })
    }

    fn prepare(&mut self) -> std::io::Result<Option<SessionScratchGuard>> {
        if let Some(projects) = self
            .config
            .codex_extra_config
            .get_mut("projects")
            .and_then(Value::as_object_mut)
            && let Some(root) =
                git::common_worktree_root(self.path_env.as_deref(), &self.config.cwd)
        {
            projects.insert(
                root.to_string_lossy().into_owned(),
                json!({"trust_level":"trusted"}),
            );
        }
        if self.job_temp_id.is_none()
            && self.home_mode != HomeMode::Isolated
            && !self.isolate_omp
            && self.read_only_launcher.is_none()
        {
            return Ok(None);
        }
        let prefix = self.job_temp_id.as_deref().map_or_else(
            || "anulus-engine-".to_owned(),
            |job_id| {
                let safe_id: String = job_id
                    .chars()
                    .filter(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
                    })
                    .take(64)
                    .collect();
                format!("anulus-job-{safe_id}-")
            },
        );
        let directory = tempfile::Builder::new()
            .prefix(&prefix)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let mut lock = None;
        if self.job_temp_id.is_some() {
            let lock_file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.path().join(".anulus-job.lock"))?;
            lock_file.try_lock()?;
            lock = Some(lock_file);
            if self.home_mode != HomeMode::Isolated {
                let tmp = directory.path().join("tmp");
                fs::create_dir(&tmp)?;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700))?;
                self.config.env.insert("TMPDIR".into(), Some(tmp.into()));
            }
        }
        if self.home_mode == HomeMode::Isolated {
            let isolated_root = if self.job_temp_id.is_some() {
                let root = directory.path().join("anulus-engine-session");
                fs::create_dir(&root)?;
                root
            } else {
                directory.path().to_owned()
            };
            prepare_isolated_home(&isolated_root, &mut self.config.env)?;
            if self.job_temp_id.is_some() {
                fs::set_permissions(isolated_root.join("tmp"), fs::Permissions::from_mode(0o700))?;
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
        let mut created_empty_files = Vec::new();
        if let Some(launcher) = &self.read_only_launcher {
            let writable_dirs = self
                .landlock_writable_dirs
                .iter()
                .map(PathBuf::as_path)
                .collect::<Vec<_>>();
            let writable_files = self
                .landlock_writable_files
                .iter()
                .map(PathBuf::as_path)
                .collect::<Vec<_>>();
            let (mut argv, precreated) = crate::engines::read_only_arguments(
                &self.config.cwd,
                directory.path(),
                &writable_dirs,
                &writable_files,
            )?;
            created_empty_files = precreated;
            argv.push(self.config.command.as_os_str().into());
            argv.append(&mut self.config.args);
            self.config.command = launcher.clone();
            self.config.args = argv;
        }
        Ok(Some(SessionScratchGuard {
            directory: Some(directory),
            lock,
            created_empty_files,
        }))
    }
}

struct SessionScratchGuard {
    directory: Option<tempfile::TempDir>,
    lock: Option<File>,
    created_empty_files: Vec<PathBuf>,
}

pub(super) fn prepare_isolated_home(
    isolated_root: &Path,
    env: &mut BTreeMap<OsString, Option<OsString>>,
) -> std::io::Result<()> {
    for (key, _) in std::env::vars_os() {
        let bytes = key.as_encoded_bytes();
        if bytes.starts_with(b"GEMINI_")
            || bytes.starts_with(b"OMP_")
            || bytes == b"PI_CODING_AGENT_DIR"
        {
            env.entry(key).or_insert(None);
        }
    }
    let home = isolated_root.join("home");
    for (key, path) in [
        ("HOME", home.clone()),
        ("CODEX_HOME", home.join(".codex")),
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("XDG_CACHE_HOME", home.join(".cache")),
        ("XDG_DATA_HOME", home.join(".local/share")),
        ("XDG_STATE_HOME", home.join(".local/state")),
        ("XDG_RUNTIME_DIR", isolated_root.join("run")),
        ("TMPDIR", isolated_root.join("tmp")),
    ] {
        fs::create_dir_all(&path)?;
        if key == "XDG_RUNTIME_DIR" {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        }
        env.insert(key.into(), Some(path.into_os_string()));
    }
    Ok(())
}

impl Drop for SessionScratchGuard {
    fn drop(&mut self) {
        for path in self.created_empty_files.drain(..) {
            if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
                let _ = fs::remove_file(&path);
            }
        }
        if let Some(directory) = self.directory.take() {
            let _ = directory.close();
        }
        drop(self.lock.take());
    }
}

type EventSubscription = (Vec<HostSessionEvent>, Receiver<HostSessionEvent>);

pub(super) type SessionWake = Arc<dyn Fn() + Send + Sync>;

#[must_use]
#[derive(Default)]
pub(super) struct WakeList(Vec<SessionWake>);

impl WakeList {
    pub(super) fn push(&mut self, wake: SessionWake) {
        self.0.push(wake);
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub(super) fn fire(self) {
        for wake in self.0 {
            wake();
        }
    }
}

struct ViewLock(Mutex<SessionView>);

struct ViewWakeGuard<'a> {
    guard: Option<std::sync::MutexGuard<'a, SessionView>>,
}

impl ViewLock {
    fn new(view: SessionView) -> Self {
        Self(Mutex::new(view))
    }

    fn lock_and_wake(&self) -> ViewWakeGuard<'_> {
        ViewWakeGuard {
            guard: Some(self.0.lock().unwrap()),
        }
    }

    fn lock_raw(&self) -> std::sync::MutexGuard<'_, SessionView> {
        self.0.lock().unwrap()
    }
}

impl std::ops::Deref for ViewWakeGuard<'_> {
    type Target = SessionView;

    fn deref(&self) -> &Self::Target {
        self.guard.as_ref().expect("view guard alive")
    }
}

impl std::ops::DerefMut for ViewWakeGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.guard.as_mut().expect("view guard alive")
    }
}

impl Drop for ViewWakeGuard<'_> {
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

pub(super) struct ProtocolSession {
    kind: ProtocolKind,
    view: Arc<ViewLock>,
    control: Sender<Control>,
    wake_pending: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    finished: Arc<AtomicBool>,
    started: bool,
}

#[derive(Clone, Default)]
pub(super) struct SessionFeedback {
    pub text: String,
    pub error: Option<String>,
}

struct PendingDelta {
    thought: bool,
    turn: TurnId,
    item: ItemId,
    text: String,
}

struct PendingUserInput {
    request: UserInputRequest,
    field_ids: BTreeMap<String, String>,
    option_values: BTreeMap<String, BTreeMap<String, String>>,
}

pub(super) struct HostedEventRing {
    events: VecDeque<crate::daemon::RemoteJobEvent>,
    next_seq: u64,
    capacity: usize,
}

impl HostedEventRing {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            next_seq: 1,
            capacity: capacity.max(1),
        }
    }

    pub(super) fn push(&mut self, event: HostSessionEvent) {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.events
            .push_back(crate::daemon::RemoteJobEvent { seq, event });
        while self.events.len() > self.capacity {
            self.events.pop_front();
        }
    }

    pub(super) fn events_after(
        &self,
        after_seq: u64,
        max_events: usize,
    ) -> (Vec<crate::daemon::RemoteJobEvent>, u64, bool, u64, u64) {
        let earliest_seq = self.events.front().map_or(0, |item| item.seq);
        let latest_seq = self.next_seq.saturating_sub(1);
        let mut out = Vec::new();
        let mut last_seq = after_seq;
        for item in &self.events {
            if item.seq > after_seq {
                last_seq = item.seq;
                out.push(item.clone());
                if out.len() >= max_events {
                    break;
                }
            }
        }
        let next = if out.is_empty() {
            latest_seq.max(after_seq)
        } else {
            last_seq
        };
        let has_more = self.events.back().is_some_and(|last| last.seq > next);
        (out, next, has_more, earliest_seq, latest_seq)
    }
}

enum SubscriberSink {
    Channel(SyncSender<HostSessionEvent>),
    Ring(std::sync::Weak<Mutex<HostedEventRing>>),
}

struct EventSubscriber {
    sink: SubscriberSink,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct SessionView {
    state: SessionState,
    observed: Observability,
    session_confirmed_model: Option<String>,
    capabilities: Option<Capabilities>,
    approvals: BTreeSet<ApprovalId>,
    user_inputs: BTreeMap<UserInputId, PendingUserInput>,
    inbox: VecDeque<QueuedTurn>,
    orphaned_receipts: Vec<UndeliveredReceipt>,
    next_queued_id: u64,
    permission_mode: PermissionMode,
    access_mode: AccessMode,
    can_switch_permission_live: bool,
    controls: SessionControls,
    replay: Vec<ReplayedEntry>,
    active: bool,
    active_turn: Option<TurnId>,
    closing: bool,
    interrupt_control: Option<Box<dyn Fn() + Send>>,
    outcome_pending: bool,
    ever_ready: bool,
    submitted_turns: u64,
    exit_requested: bool,
    had_abnormal_error: bool,
    exit: Option<SessionExit>,
    secret_token: Option<String>,
    error_filter: RuntimeOutputFilter,
    output_filter: Arc<RuntimeOutputFilter>,
    pending_delta: Option<PendingDelta>,
    completed_turns: u64,
    // Each dispatched session belongs to one job, including across resumes.
    last_handled_turn: u64,
    last_turn_status: Option<TurnStatus>,
    last_turn_text: String,
    last_turn_error: Option<String>,
    last_session_error: Option<String>,
    last_idle_activity: Option<Instant>,
    history: VecDeque<HostSessionEvent>,
    subscribers: Vec<EventSubscriber>,
    pending_wakes: Vec<SessionWake>,
    wake_supervisor: Option<Arc<Mutex<Option<thread::Thread>>>>,
}

impl Default for SessionView {
    fn default() -> Self {
        Self {
            state: SessionState::Starting,
            observed: Observability::default(),
            session_confirmed_model: None,
            capabilities: None,
            approvals: BTreeSet::new(),
            user_inputs: BTreeMap::new(),
            inbox: VecDeque::new(),
            orphaned_receipts: Vec::new(),
            next_queued_id: 1,
            permission_mode: PermissionMode::Interactive,
            access_mode: AccessMode::Write,
            can_switch_permission_live: true,
            controls: SessionControls::default(),
            replay: Vec::new(),
            active: false,
            active_turn: None,
            closing: false,
            interrupt_control: None,
            outcome_pending: false,
            ever_ready: false,
            submitted_turns: 0,
            exit_requested: false,
            had_abnormal_error: false,
            exit: None,
            secret_token: None,
            error_filter: RuntimeOutputFilter::default(),
            output_filter: Arc::default(),
            pending_delta: None,
            completed_turns: 0,
            last_handled_turn: 0,
            last_turn_status: None,
            last_turn_text: String::new(),
            last_turn_error: None,
            last_session_error: None,
            last_idle_activity: None,
            history: VecDeque::new(),
            subscribers: Vec::new(),
            pending_wakes: Vec::new(),
            wake_supervisor: None,
        }
    }
}

impl SessionView {
    fn scrub(&self, text: &mut String) {
        if let Some(token) = self.secret_token.as_deref().filter(|t| !t.is_empty())
            && text.contains(token)
        {
            *text = text.replace(token, "[redacted]");
        }
        self.output_filter.scrub(text);
    }

    fn redact_user_input(&self, request: &mut UserInputRequest) {
        let scrub = |text: &mut String| self.scrub(text);
        request.title.iter_mut().for_each(scrub);
        for field in &mut request.fields {
            scrub(&mut field.label);
            field
                .header
                .iter_mut()
                .chain(&mut field.description)
                .for_each(scrub);
            if field
                .default_values
                .iter()
                .any(|value| self.contains_secret(value))
            {
                field.default_values.clear();
            }
            for option in &mut field.options {
                scrub(&mut option.label);
                option.description.iter_mut().for_each(scrub);
            }
        }
    }

    fn contains_secret(&self, value: &str) -> bool {
        let mut scrubbed = value.to_owned();
        self.scrub(&mut scrubbed);
        scrubbed != value
    }

    fn present_user_input(&self, mut request: UserInputRequest) -> PendingUserInput {
        let mut ids: BTreeSet<_> = request
            .fields
            .iter()
            .map(|field| field.id.clone())
            .collect();
        let mut field_ids = BTreeMap::new();
        let mut option_values = BTreeMap::new();
        for (index, field) in request.fields.iter_mut().enumerate() {
            if self.contains_secret(&field.id) {
                let id = input_alias(&mut ids, format!("[field {}]", index + 1));
                field_ids.insert(id.clone(), std::mem::replace(&mut field.id, id));
            }
            let mut values: BTreeSet<_> = field
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect();
            for (index, option) in field.options.iter_mut().enumerate() {
                if self.contains_secret(&option.value) {
                    let value = input_alias(&mut values, format!("[option {}]", index + 1));
                    option_values
                        .entry(field.id.clone())
                        .or_insert_with(BTreeMap::new)
                        .insert(value.clone(), std::mem::replace(&mut option.value, value));
                }
            }
        }
        self.redact_user_input(&mut request);
        PendingUserInput {
            request,
            field_ids,
            option_values,
        }
    }

    fn prepare_user_input(
        &self,
        id: UserInputId,
        response: &mut UserInputResponse,
    ) -> anulus_agent::RuntimeResult<()> {
        let pending = self
            .user_inputs
            .get(&id)
            .ok_or_else(|| RuntimeError::new(ErrorCode::InvalidInput, "user_input"))?;
        if let UserInputResponse::Submit(answers) = response {
            pending.request.validate_answers(answers)?;
            for answer in answers {
                let is_secret = pending
                    .request
                    .fields
                    .iter()
                    .any(|field| field.id == answer.field_id && field.is_secret);
                if let Some(options) = pending.option_values.get(&answer.field_id) {
                    for value in &mut answer.values {
                        if let Some(original) = options.get(value) {
                            value.clone_from(original);
                        }
                    }
                }
                if let Some(original) = pending.field_ids.get(&answer.field_id) {
                    answer.field_id.clone_from(original);
                }
                if is_secret {
                    for value in &answer.values {
                        self.output_filter.remember_user_input(value);
                    }
                }
            }
        }
        Ok(())
    }

    fn redact(&self, mut event: HostSessionEvent) -> HostSessionEvent {
        let scrub = |text: &mut String| self.scrub(text);
        match &mut event {
            HostSessionEvent::TurnSubmitted { text, .. } => scrub(text),
            HostSessionEvent::QueueUpdated(items) => {
                for item in items {
                    scrub(&mut item.text);
                }
            }
            HostSessionEvent::Agent(AgentEvent::Error(error)) => {
                if let Some(detail) = &mut error.detail {
                    let bounded = detail.len() >= 508;
                    self.error_filter.redact_error(error);
                    if bounded && let Some(detail) = &mut error.detail {
                        // The first filter may have shortened the string. Treat
                        // the final suffix as incomplete for both filters.
                        *detail = self.output_filter.take_text(detail, false);
                    } else {
                        self.output_filter.redact_error(error);
                    }
                }
            }
            HostSessionEvent::Agent(AgentEvent::Ready { identity, .. }) => {
                scrub(&mut identity.engine_session_id.0);
                for model in [
                    &mut identity.model.session_confirmed,
                    &mut identity.model.turn_confirmed,
                ]
                .into_iter()
                .flatten()
                {
                    scrub(&mut model.0);
                }
            }
            HostSessionEvent::Agent(AgentEvent::ControlsUpdated(controls)) => {
                self.output_filter.scrub_controls(controls);
            }
            HostSessionEvent::Agent(AgentEvent::TurnFinished {
                resolved_model: Some(model),
                ..
            }) => scrub(&mut model.0),
            HostSessionEvent::Agent(AgentEvent::ToolUpdated(update)) => {
                if let Some(kind) = &mut update.kind {
                    scrub(kind);
                }
                if let Some(title) = &mut update.title {
                    scrub(title);
                }
                if let Some(status) = &mut update.status {
                    scrub(status);
                }
                for text in &mut update.content {
                    scrub(text);
                }
                for item in &mut update.structured_content {
                    scrub(&mut item.0);
                }
                if let Some(info) = &mut update.subagent {
                    scrub(&mut info.action);
                    for value in [
                        &mut info.role,
                        &mut info.agent_type,
                        &mut info.agent_id,
                        &mut info.prompt,
                        &mut info.agent_status,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        scrub(value);
                    }
                }
            }
            HostSessionEvent::Agent(AgentEvent::PlanUpdated {
                explanation,
                entries,
                ..
            }) => {
                if let Some(explanation) = explanation {
                    scrub(explanation);
                }
                for entry in entries {
                    scrub(&mut entry.content);
                }
            }
            HostSessionEvent::Agent(AgentEvent::ApprovalRequested(request)) => {
                if let Some(title) = &mut request.title {
                    scrub(title);
                }
                for option in &mut request.options {
                    scrub(&mut option.label);
                }
            }
            HostSessionEvent::Agent(AgentEvent::UserInputRequested(request)) => {
                self.redact_user_input(request);
            }
            _ => {}
        }
        event
    }

    fn publish(&mut self, event: HostSessionEvent) {
        let event = self.redact(event);
        if let HostSessionEvent::Agent(AgentEvent::Error(error)) = &event {
            let is_idle_eof = error.code == ErrorCode::TransportClosed
                && error.stage == "eof"
                && !self.active
                && self.active_turn.is_none();
            let is_closing_transport = error.code == ErrorCode::TransportClosed && self.closing;
            if !is_idle_eof && !is_closing_transport {
                self.had_abnormal_error = true;
            }
            // EOF and teardown errors can follow the provider error that explains the exit.
            if error.code != ErrorCode::TransportClosed || self.last_session_error.is_none() {
                self.last_session_error = Some(error.to_string());
            }
            if error.code != ErrorCode::TransportClosed || self.last_turn_error.is_none() {
                self.last_turn_error = Some(error.to_string());
            }
        }
        self.publish_redacted(event);
    }

    fn take_wakes(&mut self) -> WakeList {
        WakeList(std::mem::take(&mut self.pending_wakes))
    }

    fn publish_redacted(&mut self, event: HostSessionEvent) {
        if matches!(event, HostSessionEvent::QueueUpdated(_)) {
            self.history
                .retain(|past| !matches!(past, HostSessionEvent::QueueUpdated(_)));
        }
        if let HostSessionEvent::Agent(AgentEvent::UserInputResolved { id, .. }) = &event {
            self.history.retain(|past| !matches!(past,
                HostSessionEvent::Agent(AgentEvent::UserInputRequested(request)) if request.id == *id));
        }
        if self.history.len() == HISTORY_LIMIT {
            self.history.pop_front();
        }
        let pending_wakes = &mut self.pending_wakes;
        self.subscribers.retain(|subscriber| {
            let keep = match &subscriber.sink {
                SubscriberSink::Channel(sender) => sender.try_send(event.clone()).is_ok(),
                SubscriberSink::Ring(weak) => {
                    if let Some(ring) = weak.upgrade() {
                        ring.lock().unwrap().push(event.clone());
                        true
                    } else {
                        false
                    }
                }
            };
            if let Some(wake) = &subscriber.wake {
                pending_wakes.push(wake.clone());
            }
            keep
        });
        self.history.push_back(event);
    }

    fn has_ready_inbox(&self) -> bool {
        !self.closing
            && !self.outcome_pending
            && self.capabilities.is_some()
            && !self.inbox.is_empty()
    }

    fn supervisor_thread(&self) -> Option<thread::Thread> {
        self.wake_supervisor
            .as_ref()
            .and_then(|slot| slot.lock().unwrap().clone())
    }

    fn delta(&mut self, thought: bool, turn: TurnId, item: ItemId, text: String) {
        if self.pending_delta.as_ref().is_some_and(|pending| {
            (pending.thought, pending.turn, pending.item) != (thought, turn, item)
        }) {
            // Release the prior item's suffix before publishing the new item.
            self.flush_delta();
        }
        let mut pending = self.pending_delta.take().unwrap_or(PendingDelta {
            thought,
            turn,
            item,
            text: String::new(),
        });
        pending.text.push_str(&text);
        let safe = self.output_filter.take_text(&mut pending.text, false);
        if !pending.text.is_empty() {
            self.pending_delta = Some(pending);
        }
        self.publish_delta(thought, turn, item, safe);
    }

    fn flush_delta(&mut self) {
        if let Some(pending) = self.pending_delta.take() {
            let safe = self.output_filter.text(pending.text);
            self.publish_delta(pending.thought, pending.turn, pending.item, safe);
        }
    }

    fn publish_delta(&mut self, thought: bool, turn: TurnId, item: ItemId, text: String) {
        if text.is_empty() {
            return;
        }
        let event = if thought {
            AgentEvent::ThoughtDelta { turn, item, text }
        } else {
            self.last_turn_text.push_str(&text);
            let excess = self.last_turn_text.len().saturating_sub(TURN_TEXT_LIMIT);
            let start = self.last_turn_text.ceil_char_boundary(excess);
            self.last_turn_text.drain(..start);
            AgentEvent::TextDelta { turn, item, text }
        };
        self.publish_redacted(HostSessionEvent::Agent(event));
    }

    fn queued_user_turns(&self) -> Vec<QueuedUserTurn> {
        self.inbox
            .iter()
            .filter(|item| item.origin == TurnOrigin::User)
            .map(|item| {
                let text = self
                    .secret_token
                    .as_deref()
                    .filter(|token| !token.is_empty())
                    .map_or_else(
                        || item.text.clone(),
                        |token| item.text.replace(token, "[redacted]"),
                    );
                QueuedUserTurn {
                    id: item.id,
                    text: self.output_filter.text(text),
                }
            })
            .collect()
    }

    fn queue_updated(&mut self) {
        self.publish(HostSessionEvent::QueueUpdated(self.queued_user_turns()));
    }

    fn clear_inbox(&mut self) {
        let mut had_user = false;
        while let Some(item) = self.inbox.pop_front() {
            if item.origin == TurnOrigin::User {
                had_user = true;
            } else if item.origin == TurnOrigin::Receipt && !item.receipts.is_empty() {
                self.orphaned_receipts.extend(item.receipts);
            }
        }
        if had_user {
            self.queue_updated();
        }
    }

    fn validate(&self, text: &str) -> Result<()> {
        if self.closing || self.exit.is_some() {
            return Err(HostError::invalid("protocol session is closing"));
        }
        if text.trim().is_empty() {
            return Err(HostError::invalid("invalid protocol input: empty message"));
        }
        if text.len() > MAX_PROMPT_BYTES {
            return Err(HostError::invalid(
                "invalid protocol input: message exceeds 128 KiB limit",
            ));
        }
        if self.inbox.len() >= INBOX_LIMIT {
            return Err(HostError::invalid("full inbox"));
        }
        Ok(())
    }

    fn claim_submission(&mut self) -> Option<QueuedTurn> {
        if self.closing || self.outcome_pending || self.capabilities.is_none() {
            return None;
        }
        let item = self.inbox.pop_front()?;
        self.active = true;
        if item.origin == TurnOrigin::User {
            self.queue_updated();
        }
        Some(item)
    }
}

fn input_alias(used: &mut BTreeSet<String>, mut value: String) -> String {
    while !used.insert(value.clone()) {
        value.push('_');
    }
    value
}

pub(super) enum SessionChange {
    Model(String),
    ThoughtLevel(String),
    PermissionMode(PermissionMode),
}

enum Control {
    Start,
    Wake,
    Change(SessionChange, Sender<anulus_agent::RuntimeResult<()>>),
    Cancel,
    Decide(ApprovalId, ApprovalDecision),
    RespondUserInput(
        UserInputId,
        UserInputResponse,
        Sender<anulus_agent::RuntimeResult<()>>,
    ),
    Close {
        cancel: bool,
    },
}

fn wake_session(control: &Sender<Control>, wake_pending: &AtomicBool) {
    if !wake_pending.swap(true, Ordering::AcqRel) {
        let _ = control.send(Control::Wake);
    }
}

pub(super) struct HistorySession {
    pub store: Arc<HistoryStore>,
    pub id: String,
}

pub(super) struct CatalogRecorder {
    pub engine: String,
    pub store: Arc<EngineCatalogStore>,
}

#[cfg(test)]
struct AppendGate {
    entered: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

#[cfg(test)]
impl AppendGate {
    fn wait(&self) {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.release.lock().unwrap().recv();
    }
}

pub(super) struct InteractiveTurnRecorder {
    ledger_path: PathBuf,
    workspace_root: PathBuf,
    ledger_cache: Arc<Mutex<status::LedgerCache>>,
    host: String,
    session_id: String,
    role: Role,
    engine: String,
    default_family: Option<String>,
    family_rules: Vec<crate::routing::FamilyRule>,
    #[cfg(test)]
    append_gate: Option<Arc<AppendGate>>,
}

impl InteractiveTurnRecorder {
    pub(super) fn new(state: &State, launch: &SessionLaunch<'_>) -> Option<Self> {
        Some(Self {
            ledger_path: state
                .config
                .resolve_ledger_path(launch.workspace, &state.options.host)
                .ok()?,
            workspace_root: state.config.project(launch.workspace).ok()?.path.clone(),
            ledger_cache: state.ledger_cache.clone(),
            host: state.options.host.clone(),
            session_id: launch.id.into(),
            role: launch.role,
            engine: launch.stack.engine.clone(),
            default_family: state
                .config
                .engines
                .get(&launch.stack.engine)
                .and_then(|engine| engine.default_family.clone()),
            family_rules: state.config.family_rules.clone(),
            #[cfg(test)]
            append_gate: None,
        })
    }

    fn event(&self, view: &SessionView, usage: Usage, duration: Duration) -> Option<Event> {
        let mut event = Event::new(
            self.host.clone(),
            self.session_id.clone(),
            self.role,
            EventKind::InteractiveTurn,
        )
        .ok()?;
        event.session_id = Some(self.session_id.clone());
        event.engine_session_id = view.observed.engine_session_id.clone();
        event.engine = Some(self.engine.clone());
        event.model = view
            .observed
            .model
            .clone()
            .or_else(|| view.controls.current_model_id.clone());
        let family = classify_model_family(
            event.model.as_deref(),
            None,
            self.default_family.as_deref(),
            &self.family_rules,
        );
        event.model_family = (family != crate::routing::UNKNOWN_FAMILY).then_some(family);
        event.duration_sec = Some(duration.as_secs());
        event.usage = Some(usage);
        view.output_filter.scrub_ledger_event(&mut event);
        Some(event)
    }

    #[cfg(test)]
    pub(super) fn event_for_test(
        &self,
        observed_model: Option<&str>,
        current_model_id: Option<&str>,
    ) -> Option<Event> {
        let mut view = SessionView::default();
        view.observed.model = observed_model.map(str::to_owned);
        view.controls.current_model_id = current_model_id.map(str::to_owned);
        self.event(&view, Usage::default(), Duration::from_secs(5))
    }

    fn append(&self, event: &Event) {
        #[cfg(test)]
        if let Some(gate) = &self.append_gate {
            gate.wait();
        }
        // The workspace or ledger may have changed since the session opened.
        if resolve_under(&self.workspace_root, &self.ledger_path)
            .is_ok_and(|path| path == self.ledger_path)
            && crate::ledger::append_event(&self.ledger_path, event).is_ok()
        {
            self.ledger_cache
                .lock()
                .unwrap()
                .invalidate(&self.ledger_path);
        }
    }
}

impl HistorySession {
    fn flush_turn_transcript(
        &self,
        events: &[HostSessionEvent],
        replay: &[ReplayedEntry],
        filter: &RuntimeOutputFilter,
    ) {
        let submitted_count = crate::session_history::count_submitted_turns(events);
        if submitted_count == 0 {
            return;
        }
        let existing_turns = self.store.transcript_turn_count(&self.id).ok().flatten();
        if existing_turns.is_some_and(|count| count >= submitted_count) {
            return;
        }
        if let Some(json) = crate::session_history::encode_session_transcript(events, replay, true)
        {
            let _ = self.store.save_transcript_bounded(&self.id, &json, filter);
        }
    }

    fn record(&self, event: &HostSessionEvent, observed_model: Option<String>) -> Result<()> {
        match event {
            HostSessionEvent::Agent(AgentEvent::Ready { identity, .. }) => self.store.ready(
                &self.id,
                identity.engine_session_id.0.clone(),
                identity
                    .model
                    .session_confirmed
                    .as_ref()
                    .map(|model| model.0.clone()),
            ),
            HostSessionEvent::TurnSubmitted {
                text,
                origin: TurnOrigin::User,
                ..
            } => self.store.first_user_message(&self.id, text),
            HostSessionEvent::Agent(AgentEvent::TurnFinished { resolved_model, .. }) => {
                self.store.turn_finished(
                    &self.id,
                    resolved_model
                        .as_ref()
                        .map(|model| model.0.clone())
                        .or(observed_model),
                )
            }
            HostSessionEvent::Agent(AgentEvent::Exited(_)) => Ok(()),
            _ => Ok(()),
        }
    }
}

impl ProtocolSession {
    #[cfg(test)]
    pub fn spawn(
        runtime: Arc<AgentRuntime>,
        launch: ProtocolLaunch,
        history: Option<HistorySession>,
        catalog: Option<CatalogRecorder>,
        interactive: Option<InteractiveTurnRecorder>,
        output_filter: Arc<RuntimeOutputFilter>,
    ) -> Result<Self> {
        Self::spawn_with_wake(
            runtime,
            launch,
            history,
            catalog,
            interactive,
            output_filter,
            None,
        )
    }

    pub fn spawn_with_wake(
        runtime: Arc<AgentRuntime>,
        mut launch: ProtocolLaunch,
        history: Option<HistorySession>,
        catalog: Option<CatalogRecorder>,
        interactive: Option<InteractiveTurnRecorder>,
        output_filter: Arc<RuntimeOutputFilter>,
        wake_supervisor: Option<Arc<Mutex<Option<thread::Thread>>>>,
    ) -> Result<Self> {
        let permission_mode = launch.config.permission_mode;
        let access_mode = match launch.config.access_scope {
            AccessScope::ReadOnly => AccessMode::ReadOnly,
            AccessScope::Write => AccessMode::Write,
        };
        let can_switch_permission_live = launch.config.adapter != Adapter::Codex
            || launch.config.effective_codex_approval_policy() != "never";
        let inbox = launch
            .initial_prompt
            .take()
            .into_iter()
            .map(|text| QueuedTurn {
                id: 0,
                text,
                extra_context: None,
                origin: TurnOrigin::Dispatch,
                receipts: Vec::new(),
            })
            .collect();
        let view = Arc::new(ViewLock::new(SessionView {
            secret_token: launch.secret_token.take(),
            error_filter: std::mem::take(&mut launch.error_filter),
            output_filter,
            inbox,
            permission_mode,
            access_mode,
            can_switch_permission_live,
            wake_supervisor: wake_supervisor.clone(),
            ..SessionView::default()
        }));
        let shared = view.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let finished_signal = finished.clone();
        let kind = launch.kind;
        let (control, commands) = mpsc::channel();
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_wake_tx = control.clone();
        let worker_wake_flag = wake_pending.clone();
        let worker = thread::Builder::new()
            .name("anulus-protocol".into())
            .spawn(move || {
                let notify_finished = || {
                    finished_signal.store(true, Ordering::Release);
                    if let Some(wake) = &wake_supervisor
                        && let Some(thread) = wake.lock().unwrap().as_ref()
                    {
                        thread.unpark();
                    }
                };
                loop {
                    match commands.recv() {
                        Ok(Control::Start) => break,
                        Ok(Control::Wake) => {
                            worker_wake_flag.store(false, Ordering::Release);
                        }
                        _ => {
                            notify_finished();
                            return;
                        }
                    }
                }
                let paths = match launch.prepare() {
                    Ok(paths) => paths,
                    Err(_) => {
                        fail_start(
                            &shared,
                            history.as_ref(),
                            RuntimeError::new(ErrorCode::InvalidConfig, "session_environment"),
                        );
                        notify_finished();
                        return;
                    }
                };
                match runtime.start_background(launch.config, launch.external_id) {
                    Ok(handle) => run_session(
                        handle,
                        &commands,
                        &worker_wake_tx,
                        worker_wake_flag,
                        &shared,
                        history.as_ref(),
                        catalog.as_ref(),
                        interactive.as_ref(),
                    ),
                    Err(error) => fail_start(&shared, history.as_ref(), error),
                }
                drop(paths);
                notify_finished();
            })
            .map_err(HostError::operation)?;
        Ok(Self {
            kind,
            view,
            control,
            wake_pending,
            worker,
            finished,
            started: false,
        })
    }

    pub fn activate(&mut self) {
        if !self.started {
            self.started = true;
            let _ = self.control.send(Control::Start);
        }
    }

    #[cfg(test)]
    pub fn enqueue(&self, text: String, origin: TurnOrigin) -> Result<()> {
        self.enqueue_after(text, origin, None, || Ok(()))?.fire();
        Ok(())
    }

    pub fn enqueue_receipts(
        &self,
        text: String,
        receipts: Vec<UndeliveredReceipt>,
    ) -> Result<WakeList> {
        self.enqueue_with_receipts(text, TurnOrigin::Receipt, None, receipts, || Ok(()))
    }

    pub fn enqueue_after(
        &self,
        text: String,
        origin: TurnOrigin,
        extra_context: Option<String>,
        before_enqueue: impl FnOnce() -> Result<()>,
    ) -> Result<WakeList> {
        self.enqueue_with_receipts(text, origin, extra_context, Vec::new(), before_enqueue)
    }

    fn enqueue_with_receipts(
        &self,
        text: String,
        origin: TurnOrigin,
        extra_context: Option<String>,
        receipts: Vec<UndeliveredReceipt>,
        before_enqueue: impl FnOnce() -> Result<()>,
    ) -> Result<WakeList> {
        let wakes = {
            let mut view = self.view.lock_raw();
            view.validate(&text)?;
            let id = view.next_queued_id;
            let next_id = id
                .checked_add(1)
                .ok_or_else(|| HostError::invalid("protocol queue ID space exhausted"))?;
            before_enqueue()?;
            view.next_queued_id = next_id;
            view.inbox.push_back(QueuedTurn {
                id,
                text,
                extra_context,
                origin,
                receipts,
            });
            if origin == TurnOrigin::User {
                view.queue_updated();
            }
            view.take_wakes()
        };
        wake_session(&self.control, &self.wake_pending);
        Ok(wakes)
    }

    pub fn take_orphaned_receipts(&self) -> Vec<UndeliveredReceipt> {
        std::mem::take(&mut self.view.lock_raw().orphaned_receipts)
    }

    #[cfg(test)]
    pub fn cancel_queued_turn(&self, id: u64) -> Option<String> {
        let (text, wakes) = self.cancel_queued_turn_deferred(id)?;
        wakes.fire();
        Some(text)
    }

    pub fn cancel_queued_turn_deferred(&self, id: u64) -> Option<(String, WakeList)> {
        let mut view = self.view.lock_raw();
        let index = view
            .inbox
            .iter()
            .position(|item| item.id == id && item.origin == TurnOrigin::User)?;
        let item = view.inbox.remove(index)?;
        view.queue_updated();
        let wakes = view.take_wakes();
        Some((item.text, wakes))
    }

    pub fn change_session(
        &self,
        change: SessionChange,
    ) -> Result<Receiver<anulus_agent::RuntimeResult<()>>> {
        {
            let view = self.view.lock_raw();
            if matches!(
                change,
                SessionChange::PermissionMode(PermissionMode::Interactive)
            ) && !view.can_switch_permission_live
            {
                return Err(HostError::invalid(
                    "engine approval policy is set to never; start a new session with interactive permission",
                ));
            }
            if view.closing || view.exit.is_some() || view.capabilities.is_none() {
                return Err(HostError::invalid("protocol session is not ready"));
            }
        }
        let (reply, result) = mpsc::channel();
        self.send(Control::Change(change, reply))?;
        Ok(result)
    }

    pub fn has_running_work(&self) -> bool {
        let view = self.view.lock_raw();
        view.active
            || view.state == SessionState::Cancelling
            || !view.approvals.is_empty()
            || !view.user_inputs.is_empty()
            || !view.inbox.is_empty()
    }

    pub fn replayed_entries(&self) -> Vec<ReplayedEntry> {
        self.view.lock_raw().replay.clone()
    }

    pub fn cancel(&self) -> Result<()> {
        if !self.view.lock_raw().active {
            return Err(HostError::invalid("protocol session has no active turn"));
        }
        self.send(Control::Cancel)
    }

    pub fn decide(&self, id: ApprovalId, decision: ApprovalDecision) -> Result<()> {
        if !self.view.lock_raw().approvals.contains(&id) {
            return Err(HostError::invalid("protocol approval is no longer pending"));
        }
        self.send(Control::Decide(id, decision))
    }

    pub fn respond_user_input(
        &self,
        id: UserInputId,
        response: UserInputResponse,
    ) -> Result<Receiver<anulus_agent::RuntimeResult<()>>> {
        let (reply, result) = mpsc::channel();
        self.send(Control::RespondUserInput(id, response, reply))?;
        Ok(result)
    }

    pub fn pending_user_inputs(&self) -> Vec<UserInputRequest> {
        let view = self.view.lock_raw();
        view.user_inputs
            .values()
            .map(|pending| {
                let mut request = pending.request.clone();
                view.redact_user_input(&mut request);
                request
            })
            .collect()
    }

    fn send(&self, control: Control) -> Result<()> {
        self.control
            .send(control)
            .map_err(|_| HostError::invalid("protocol session is no longer active"))
    }

    pub fn close(&self, cancel: bool) {
        self.close_deferred(cancel).fire();
    }

    pub fn close_deferred(&self, cancel: bool) -> WakeList {
        let mut view = self.view.lock_raw();
        if !view.closing && view.exit.is_none() {
            view.closing = true;
            view.state = SessionState::Closing;
            if let Some(interrupt) = &view.interrupt_control {
                interrupt();
            }
            view.clear_inbox();
            let _ = self.control.send(Control::Close { cancel });
        }
        view.take_wakes()
    }

    pub fn kind(&self) -> ProtocolKind {
        self.kind
    }

    pub fn last_idle_activity(&self) -> Option<Instant> {
        self.view.lock_raw().last_idle_activity
    }

    pub fn defer_outcome(&self) -> bool {
        let mut view = self.view.lock_raw();
        view.outcome_pending = view.active;
        view.outcome_pending
    }

    pub fn is_busy(&self) -> bool {
        self.view.lock_raw().active
    }

    pub fn is_idle(&self) -> bool {
        let view = self.view.lock_raw();
        view.state == SessionState::Ready && !view.active && view.inbox.is_empty() && !view.closing
    }

    pub fn has_pending_inbox(&self) -> bool {
        !self.view.lock_raw().inbox.is_empty()
    }

    pub fn completed_turns(&self) -> u64 {
        self.view.lock_raw().completed_turns
    }

    pub fn next_queued_turn_floor(&self) -> u64 {
        let view = self.view.lock_raw();
        view.completed_turns
            .saturating_add(u64::from(view.active))
            .saturating_add(view.inbox.len() as u64)
    }

    pub fn unreported_turn(&self) -> Option<(TurnStatus, SessionFeedback)> {
        let mut view = self.view.lock_raw();
        if view.completed_turns <= view.last_handled_turn
            || view.state != SessionState::Ready
            || view.active
            || !view.inbox.is_empty()
            || view.outcome_pending
            || view.closing
            || view.exit.is_some()
        {
            return None;
        }
        let status = view.last_turn_status?;
        view.last_handled_turn = view.completed_turns;
        Some((
            status,
            SessionFeedback {
                text: view.last_turn_text.clone(),
                error: view.last_turn_error.clone(),
            },
        ))
    }

    pub fn exit_feedback(&self) -> SessionFeedback {
        let view = self.view.lock_raw();
        SessionFeedback {
            text: view.last_turn_text.clone(),
            error: view
                .last_turn_error
                .clone()
                .or_else(|| view.last_session_error.clone()),
        }
    }

    pub fn awaiting_approval(&self) -> bool {
        let view = self.view.lock_raw();
        !view.approvals.is_empty() || !view.user_inputs.is_empty()
    }

    pub fn was_ready(&self) -> bool {
        let view = self.view.lock_raw();
        view.ever_ready || view.capabilities.is_some()
    }

    pub fn was_exit_requested(&self) -> bool {
        self.view.lock_raw().exit_requested
    }

    pub fn had_abnormal_error(&self) -> bool {
        self.view.lock_raw().had_abnormal_error
    }

    pub fn can_retry_startup(&self) -> bool {
        let view = self.view.lock_raw();
        !view.exit_requested
            && !view.closing
            && !view.ever_ready
            && view.capabilities.is_none()
            && view.submitted_turns == 0
            && view.completed_turns == 0
    }

    pub fn exit(&self) -> Option<SessionExit> {
        self.view.lock_raw().exit.clone()
    }

    pub fn overview(&self) -> ProtocolSessionOverview {
        let view = self.view.lock_raw();
        let mut controls = view.controls.clone();
        view.output_filter.scrub_controls(&mut controls);
        let engine_session_id = view
            .observed
            .engine_session_id
            .as_ref()
            .map(|id| view.output_filter.text(id.clone()));
        ProtocolSessionOverview {
            protocol: self.kind,
            state: view.state,
            pending_approvals: view.approvals.iter().map(|id| id.0).collect(),
            pending_inbox_count: view.inbox.len(),
            queued_user_turns: view.queued_user_turns(),
            permission_mode: view.permission_mode,
            access_mode: view.access_mode,
            permission_locked: false,
            can_switch_permission_live: view.can_switch_permission_live,
            controls,
            active_turn: view.active_turn.map(|id| id.0),
            capabilities: view.capabilities.clone(),
            engine_session_id,
            exit: view.exit.clone(),
        }
    }

    pub fn observed(&self) -> Observability {
        self.view.lock_raw().observed.clone()
    }

    #[cfg(test)]
    pub fn subscribe(&self) -> EventSubscription {
        self.subscribe_with_wake(None)
    }

    pub fn subscribe_with_wake(
        &self,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> EventSubscription {
        let (sender, receiver) = mpsc::sync_channel(SUBSCRIBER_CHANNEL_LIMIT);
        let mut view = self.view.lock_raw();
        if view.exit.is_none() {
            view.subscribers.push(EventSubscriber {
                sink: SubscriberSink::Channel(sender),
                wake,
            });
        }
        (view.history.iter().cloned().collect(), receiver)
    }

    pub fn subscribe_ring(&self, ring: Arc<Mutex<HostedEventRing>>, wake: Option<SessionWake>) {
        let mut view = self.view.lock_raw();
        {
            let mut target = ring.lock().unwrap();
            for event in &view.history {
                target.push(event.clone());
            }
        }
        if view.exit.is_none() {
            view.subscribers.push(EventSubscriber {
                sink: SubscriberSink::Ring(Arc::downgrade(&ring)),
                wake,
            });
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire) || self.worker.is_finished()
    }

    pub fn join_with_final_state(
        self,
    ) -> (
        Vec<HostSessionEvent>,
        Observability,
        Vec<UndeliveredReceipt>,
    ) {
        let _ = self.worker.join();
        let mut view = self.view.lock_raw();
        let history = view.history.iter().cloned().collect();
        let observed = view.observed.clone();
        let orphaned = std::mem::take(&mut view.orphaned_receipts);
        (history, observed, orphaned)
    }

    #[cfg(test)]
    pub fn join(self) -> Vec<HostSessionEvent> {
        self.join_with_final_state().0
    }
}

fn fail_start(view: &ViewLock, history: Option<&HistorySession>, error: RuntimeError) {
    view.lock_and_wake()
        .publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
    session_exit(
        view,
        history,
        ExitOutcome {
            group_reaped: true,
            ..ExitOutcome::default()
        },
    );
}

fn record_history(view: &ViewLock, history: Option<&HistorySession>, event: &HostSessionEvent) {
    let Some(history) = history else {
        return;
    };
    let observed_model = if matches!(
        event,
        HostSessionEvent::Agent(AgentEvent::TurnFinished {
            resolved_model: None,
            ..
        })
    ) {
        let view = view.lock_raw();
        view.observed
            .model
            .clone()
            .map(|model| view.output_filter.text(model))
    } else {
        None
    };
    if history.record(event, observed_model).is_err() {
        view.lock_and_wake()
            .publish(HostSessionEvent::Agent(AgentEvent::Error(
                RuntimeError::new(ErrorCode::InvalidConfig, "session_history"),
            )));
    }
}

fn session_exit(view: &ViewLock, history: Option<&HistorySession>, exit: ExitOutcome) {
    let event = HostSessionEvent::Agent(AgentEvent::Exited(exit));
    record_history(view, history, &event);
    let supervisor = {
        let mut view = view.lock_and_wake();
        let requested = exit.requested || view.closing;
        if !requested && (view.active || view.active_turn.is_some()) {
            view.had_abnormal_error = true;
        }
        view.flush_delta();
        view.state = SessionState::Exited;
        view.active = false;
        view.active_turn = None;
        view.clear_inbox();
        view.approvals.clear();
        view.user_inputs.clear();
        view.exit_requested = requested;
        view.exit = Some(SessionExit {
            exit_code: exit.code,
            signal: exit.signal,
        });
        view.publish(event);
        let dropped: Vec<_> = view
            .subscribers
            .drain(..)
            .filter_map(|subscriber| subscriber.wake)
            .collect();
        view.pending_wakes.extend(dropped);
        view.supervisor_thread()
    };
    if let Some(thread) = supervisor {
        thread.unpark();
    }
}

struct ActiveTurn {
    id: TurnId,
    accounting: Option<TurnAccounting>,
}

struct TurnAccounting {
    started: Instant,
    baseline: Usage,
    reported_cache_read: bool,
}

impl TurnAccounting {
    fn new(usage: &UsageAccumulator) -> Self {
        Self {
            started: Instant::now(),
            baseline: usage.total().unwrap_or_default(),
            reported_cache_read: false,
        }
    }

    fn delta(&self, after: &Usage) -> Option<Usage> {
        let delta = |after: Option<u64>, before: Option<u64>| {
            let value = after?.saturating_sub(before.unwrap_or(0));
            (value > 0).then_some(value)
        };
        let cost_usd = after
            .cost_usd
            .map(|after| after - self.baseline.cost_usd.unwrap_or(0.0))
            .filter(|value| value.is_finite() && *value > 1e-12);
        let mut usage = Usage {
            input_tokens: delta(after.input_tokens, self.baseline.input_tokens),
            output_tokens: delta(after.output_tokens, self.baseline.output_tokens),
            cache_read_tokens: delta(after.cache_read_tokens, self.baseline.cache_read_tokens),
            cache_write_tokens: delta(after.cache_write_tokens, self.baseline.cache_write_tokens),
            reasoning_tokens: delta(after.reasoning_tokens, self.baseline.reasoning_tokens),
            cost_usd,
            cost_estimated: false,
        };
        if usage == Usage::default() {
            return None;
        }
        if self.reported_cache_read {
            usage.cache_read_tokens = usage.cache_read_tokens.or(Some(0));
        }
        Some(usage)
    }
}

fn drain_handle_events(
    handle: &SessionHandle,
    view: &ViewLock,
    history: Option<&HistorySession>,
    catalog: Option<&CatalogRecorder>,
    interactive: Option<&InteractiveTurnRecorder>,
    active: &mut Option<ActiveTurn>,
    usage: &mut UsageAccumulator,
) -> bool {
    loop {
        let event_result = handle.events().try_recv();
        let event = match event_result {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                session_exit(view, history, ExitOutcome::default());
                return true;
            }
        };
        if handle_agent_event(
            event,
            handle,
            view,
            history,
            catalog,
            interactive,
            active,
            usage,
        ) {
            return true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_agent_event(
    event: AgentEvent,
    handle: &SessionHandle,
    view: &ViewLock,
    history: Option<&HistorySession>,
    catalog: Option<&CatalogRecorder>,
    interactive: Option<&InteractiveTurnRecorder>,
    active: &mut Option<ActiveTurn>,
    usage: &mut UsageAccumulator,
) -> bool {
    if let AgentEvent::Exited(exit) = event {
        session_exit(view, history, exit);
        return true;
    }
    let event = match event {
        AgentEvent::TextDelta { turn, item, text } => {
            let supervisor = {
                let mut guard = view.lock_and_wake();
                guard.delta(false, turn, item, text);
                if !guard.active {
                    guard.last_idle_activity = Some(Instant::now());
                    guard.supervisor_thread()
                } else {
                    None
                }
            };
            if let Some(thread) = supervisor {
                thread.unpark();
            }
            return false;
        }
        AgentEvent::ThoughtDelta { turn, item, text } => {
            let supervisor = {
                let mut guard = view.lock_and_wake();
                guard.delta(true, turn, item, text);
                if !guard.active {
                    guard.last_idle_activity = Some(Instant::now());
                    guard.supervisor_thread()
                } else {
                    None
                }
            };
            if let Some(thread) = supervisor {
                thread.unpark();
            }
            return false;
        }
        event => event,
    };
    let mut event = HostSessionEvent::Agent(event);
    let history_event = view.lock_raw().redact(event.clone());
    record_history(view, history, &history_event);
    let view_mutex = view;
    let mut view = view_mutex.lock_and_wake();
    let mut catalog_update: Option<(SessionControls, Arc<RuntimeOutputFilter>)> = None;
    let mut interactive_event = None;
    let mut finished_turn: Option<TurnStatus> = None;
    if let HostSessionEvent::Agent(event) = &mut event {
        match event {
            AgentEvent::Ready {
                identity,
                capabilities,
            } => {
                view.ever_ready = true;
                view.capabilities = Some(capabilities.clone());
                view.observed.engine_session_id = Some(identity.engine_session_id.0.clone());
                view.observed.model = identity
                    .model
                    .session_confirmed
                    .as_ref()
                    .map(|model| model.0.clone());
                view.session_confirmed_model = view.observed.model.clone();
                view.controls = handle.controls();
                if catalog.is_some() && !view.controls.models.is_empty() {
                    catalog_update = Some((view.controls.clone(), view.output_filter.clone()));
                }
                let mut replay = handle.replayed_entries();
                for entry in &mut replay {
                    view.output_filter.scrub(&mut entry.id);
                    for text in [
                        &mut entry.text,
                        &mut entry.tool_kind,
                        &mut entry.title,
                        &mut entry.status,
                    ]
                    .into_iter()
                    .flatten()
                    .chain(&mut entry.content)
                    {
                        view.output_filter.scrub(text);
                    }
                    if let Some(info) = &mut entry.subagent {
                        view.output_filter.scrub(&mut info.action);
                        for text in [
                            &mut info.role,
                            &mut info.agent_type,
                            &mut info.agent_id,
                            &mut info.prompt,
                            &mut info.agent_status,
                        ]
                        .into_iter()
                        .flatten()
                        {
                            view.output_filter.scrub(text);
                        }
                    }
                }
                view.replay = replay;
            }
            AgentEvent::ControlsUpdated(controls) => {
                if handle
                    .confirmed_identity()
                    .is_some_and(|identity| identity.adapter == Adapter::Acp)
                {
                    if view.session_confirmed_model != controls.current_model_id {
                        view.observed.model.clone_from(&controls.current_model_id);
                    }
                    view.session_confirmed_model
                        .clone_from(&controls.current_model_id);
                }
                view.controls.clone_from(controls);
                if catalog.is_some() && !controls.models.is_empty() {
                    catalog_update = Some((controls.clone(), view.output_filter.clone()));
                }
            }
            AgentEvent::ApprovalRequested(request) => {
                view.approvals.insert(request.id);
            }
            AgentEvent::ApprovalResolved { id, .. } => {
                view.approvals.remove(id);
            }
            AgentEvent::UserInputRequested(request) => {
                let pending = view.present_user_input(request.clone());
                request.clone_from(&pending.request);
                view.user_inputs.insert(request.id, pending);
                if !view.closing {
                    view.state = SessionState::AwaitingApproval;
                }
            }
            AgentEvent::UserInputResolved { id, .. } => {
                view.user_inputs.remove(id);
                if view.state == SessionState::AwaitingApproval
                    && view.user_inputs.is_empty()
                    && view.approvals.is_empty()
                {
                    view.state = SessionState::Running;
                }
            }
            AgentEvent::UsageUpdated {
                turn,
                usage: update,
            } => {
                usage.update(*turn, update.clone());
                view.observed.usage = usage.total();
                if let Some(active) = active.as_mut()
                    && let Some(accounting) = active.accounting.as_mut()
                {
                    if turn.is_none() {
                        // An idle update can already be queued when submit returns.
                        accounting.baseline = view.observed.usage.clone().unwrap_or_default();
                    } else if *turn == Some(active.id) {
                        accounting.reported_cache_read |= update.cache_read.is_some();
                    }
                }
            }
            AgentEvent::TurnStarted { .. } => {
                view.last_turn_text.clear();
                view.last_turn_error = None;
            }
            AgentEvent::TurnFinished {
                turn,
                status,
                usage: update,
                resolved_model,
            } => {
                view.flush_delta();
                let finished = active.take();
                if let Some(model) = resolved_model {
                    view.observed.model = Some(model.0.clone());
                }
                if let Some(update) = update {
                    usage.update(Some(*turn), update.clone());
                    view.observed.usage = usage.total();
                }
                if let Some(recorder) = interactive
                    && let Some(finished) = finished.filter(|active| active.id == *turn)
                    && let Some(mut accounting) = finished.accounting
                    && let Some(after) = &view.observed.usage
                {
                    accounting.reported_cache_read |= update
                        .as_ref()
                        .is_some_and(|update| update.cache_read.is_some());
                    if let Some(delta) = accounting.delta(after) {
                        interactive_event =
                            recorder.event(&view, delta, accounting.started.elapsed());
                    }
                }
                finished_turn = Some(*status);
            }
            AgentEvent::ToolUpdated(_) | AgentEvent::PlanUpdated { .. } if !view.active => {
                view.last_idle_activity = Some(Instant::now());
            }
            _ => {}
        }
    }
    let mut wake_supervisor_thread = if !view.active
        && matches!(
            &event,
            HostSessionEvent::Agent(
                AgentEvent::ToolUpdated(_)
                    | AgentEvent::PlanUpdated { .. }
                    | AgentEvent::UsageUpdated { .. }
            )
        ) {
        view.supervisor_thread()
    } else {
        None
    };
    let finished_event = match finished_turn {
        Some(status) => Some((status, event)),
        None => {
            view.publish(event);
            None
        }
    };
    if let (Some(recorder), Some((controls, filter))) = (catalog, catalog_update) {
        drop(view);
        let _ = recorder
            .store
            .record_if_changed(&recorder.engine, &controls, &filter);
        view = view_mutex.lock_and_wake();
    }
    if let (Some(recorder), Some(event)) = (interactive, interactive_event) {
        drop(view);
        recorder.append(&event);
        view = view_mutex.lock_and_wake();
    }
    if let Some((status, event)) = finished_event {
        let redacted_event = view.redact(event);
        if let Some(history) = history {
            let events: Vec<HostSessionEvent> = view
                .history
                .iter()
                .cloned()
                .chain(std::iter::once(redacted_event.clone()))
                .collect();
            let replay = view.replay.clone();
            let filter = view.output_filter.clone();
            drop(view);
            history.flush_turn_transcript(&events, &replay, &filter);
            view = view_mutex.lock_and_wake();
        }
        // Publish Ready only after the interactive turn is durably appended,
        // its transcript is flushed, and its ledger cache entry is invalidated.
        view.completed_turns = view.completed_turns.saturating_add(1);
        view.last_turn_status = Some(status);
        if !view.closing {
            view.state = handle.state();
        }
        view.active = false;
        view.active_turn = None;
        wake_supervisor_thread = view.supervisor_thread();
        view.publish_redacted(redacted_event);
    }
    drop(view);
    if let Some(thread) = wake_supervisor_thread {
        thread.unpark();
    }
    false
}

/// Request a non-blocking shutdown on `handle`, drain its bounded event channel until `Exited` or
/// `Disconnected` so the worker thread cannot stall emitting terminal events, then join it.
fn close_and_drain(
    handle: &SessionHandle,
    view: &ViewLock,
    history: Option<&HistorySession>,
    catalog: Option<&CatalogRecorder>,
    interactive: Option<&InteractiveTurnRecorder>,
    active: &mut Option<ActiveTurn>,
    usage: &mut UsageAccumulator,
) {
    handle.close_request()();
    loop {
        if drain_handle_events(handle, view, history, catalog, interactive, active, usage) {
            break;
        }
        match handle.events().recv() {
            Ok(event) => {
                if handle_agent_event(
                    event,
                    handle,
                    view,
                    history,
                    catalog,
                    interactive,
                    active,
                    usage,
                ) {
                    break;
                }
            }
            Err(_) => {
                session_exit(
                    view,
                    history,
                    ExitOutcome {
                        requested: true,
                        ..ExitOutcome::default()
                    },
                );
                break;
            }
        }
    }
    let _ = handle.close();
}

#[allow(clippy::too_many_arguments)]
fn run_session(
    handle: SessionHandle,
    commands: &Receiver<Control>,
    wake_tx: &Sender<Control>,
    wake_pending: Arc<AtomicBool>,
    view: &ViewLock,
    history: Option<&HistorySession>,
    catalog: Option<&CatalogRecorder>,
    interactive: Option<&InteractiveTurnRecorder>,
) {
    let event_wake_tx = wake_tx.clone();
    let event_wake_flag = wake_pending.clone();
    handle.set_event_waker(Arc::new(move || {
        wake_session(&event_wake_tx, &event_wake_flag);
    }));
    let mut active = None;
    let mut usage = UsageAccumulator::default();
    let mut command = None;
    loop {
        if drain_handle_events(
            &handle,
            view,
            history,
            catalog,
            interactive,
            &mut active,
            &mut usage,
        ) {
            return;
        }
        {
            let mut view = view.lock_raw();
            if !view.closing {
                let state = handle.state();
                // The runtime flips to Ready before emitting Ready/TurnFinished.
                // Expose Ready only after the Ready event has been drained, and
                // only when a still-active turn has finished its interactive
                // ledger append and transcript flush.
                if state != SessionState::Ready {
                    view.state = state;
                } else if active.is_none() && view.ever_ready {
                    view.state = SessionState::Ready;
                }
            }
        }
        while let Some(control) = command.take().or_else(|| commands.try_recv().ok()) {
            let result = match control {
                Control::Start | Control::Wake => continue,
                Control::Change(change, reply) => {
                    {
                        let mut view = view.lock_raw();
                        if view.closing {
                            let _ = reply.send(Err(RuntimeError::new(
                                ErrorCode::TransportClosed,
                                "control",
                            )));
                            continue;
                        }
                        view.interrupt_control = Some(Box::new(handle.close_request()));
                    }
                    let result = match change {
                        SessionChange::Model(model) => handle.set_model(model),
                        SessionChange::ThoughtLevel(level) => handle.set_thought_level(level),
                        SessionChange::PermissionMode(mode) => handle.set_permission_mode(mode),
                    };
                    let exited = drain_handle_events(
                        &handle,
                        view,
                        history,
                        catalog,
                        interactive,
                        &mut active,
                        &mut usage,
                    );
                    {
                        let mut view = view.lock_raw();
                        view.interrupt_control = None;
                        view.permission_mode = handle.permission_mode();
                        view.controls = handle.controls();
                    }
                    let _ = reply.send(result);
                    if exited {
                        return;
                    }
                    continue;
                }
                Control::Cancel => active
                    .as_ref()
                    .map_or(Ok(()), |turn| handle.cancel(turn.id)),
                Control::Decide(id, decision) => handle.decide(id, decision),
                Control::RespondUserInput(id, mut response, reply) => {
                    let prepared = view.lock_raw().prepare_user_input(id, &mut response);
                    let result = prepared.and_then(|()| handle.respond_user_input(id, response));
                    let exited = drain_handle_events(
                        &handle,
                        view,
                        history,
                        catalog,
                        interactive,
                        &mut active,
                        &mut usage,
                    );
                    let _ = reply.send(result);
                    if exited {
                        return;
                    }
                    continue;
                }
                Control::Close { cancel } => {
                    if cancel && let Some(turn) = &active {
                        let _ = handle.cancel(turn.id);
                    }
                    close_and_drain(
                        &handle,
                        view,
                        history,
                        catalog,
                        interactive,
                        &mut active,
                        &mut usage,
                    );
                    return;
                }
            };
            if let Err(error) = result {
                view.lock_and_wake()
                    .publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
            }
        }
        let claimed = if active.is_none() && handle.state() == SessionState::Ready {
            view.lock_and_wake().claim_submission()
        } else {
            None
        };
        if let Some(item) = claimed {
            match handle.submit(TurnInput {
                text: item.text.clone(),
                extra_context: item.extra_context.clone(),
            }) {
                Ok(turn) => {
                    active = Some(ActiveTurn {
                        id: turn,
                        accounting: interactive.map(|_| TurnAccounting::new(&usage)),
                    });
                    let event = HostSessionEvent::TurnSubmitted {
                        turn,
                        text: item.text,
                        origin: item.origin,
                    };
                    let event = view.lock_raw().redact(event);
                    record_history(view, history, &event);
                    let mut view = view.lock_and_wake();
                    let target = view.controls.current_model_id.as_deref();
                    if handle
                        .confirmed_identity()
                        .is_some_and(|identity| identity.adapter == Adapter::Acp)
                        || target == view.session_confirmed_model.as_deref()
                    {
                        view.observed.model = view.session_confirmed_model.clone();
                    } else {
                        // A Codex selection is a request until the engine identifies the turn's model.
                        view.observed.model = None;
                    }
                    view.submitted_turns = view.submitted_turns.saturating_add(1);
                    view.active_turn = Some(turn);
                    view.last_idle_activity = None;
                    if !view.closing {
                        view.state = SessionState::Running;
                    }
                    view.publish(event);
                }
                Err(error) => {
                    let mut view = view.lock_and_wake();
                    view.active = false;
                    view.active_turn = None;
                    if error.code == ErrorCode::TurnBusy && !view.closing {
                        let user = item.origin == TurnOrigin::User;
                        view.inbox.push_front(item);
                        if user {
                            view.queue_updated();
                        }
                    } else {
                        if item.origin == TurnOrigin::Receipt && !item.receipts.is_empty() {
                            view.orphaned_receipts.extend(item.receipts);
                        }
                        view.completed_turns = view.completed_turns.saturating_add(1);
                        view.last_turn_status = Some(TurnStatus::Failed);
                        view.last_turn_text.clear();
                        view.last_turn_error = None;
                        view.publish(HostSessionEvent::Agent(AgentEvent::Error(error)));
                    }
                }
            }
        }
        if active.is_none()
            && handle.state() == SessionState::Ready
            && view.lock_raw().has_ready_inbox()
        {
            continue;
        }
        if wake_pending.swap(false, Ordering::AcqRel) {
            continue;
        }
        match commands.recv() {
            Ok(control) => command = Some(control),
            Err(_) => {
                close_and_drain(
                    &handle,
                    view,
                    history,
                    catalog,
                    interactive,
                    &mut active,
                    &mut usage,
                );
                return;
            }
        }
    }
}

pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const PROBE_POLL: Duration = Duration::from_millis(25);

#[allow(clippy::too_many_arguments)]
pub(super) fn run_probe(
    engine_id: &str,
    probe_epoch: u64,
    launch: &mut ProtocolLaunch,
    agent_runtime: Arc<AgentRuntime>,
    output_filter: Arc<RuntimeOutputFilter>,
    catalog: Arc<EngineCatalogStore>,
    stopping: &AtomicBool,
    shutdown_requested: &AtomicBool,
    timeout: Duration,
) -> Result<EngineCatalogEntry> {
    if stopping.load(Ordering::Acquire)
        || shutdown_requested.load(Ordering::Acquire)
        || !catalog.is_probe_current(engine_id, probe_epoch)
    {
        return Err(HostError::operation(
            output_filter.text("engine catalog probe cancelled".into()),
        ));
    }
    let isolated_paths = launch.prepare().map_err(HostError::operation)?;
    let redact_err = |mut error: RuntimeError| {
        launch.error_filter.redact_error(&mut error);
        output_filter.redact_error(&mut error);
        HostError::operation(error)
    };
    let handle = agent_runtime
        .start_background(launch.config.clone(), None)
        .map_err(redact_err)?;
    let result = collect_probe_controls(
        engine_id,
        probe_epoch,
        &handle,
        launch,
        &output_filter,
        &catalog,
        stopping,
        shutdown_requested,
        timeout,
    );
    handle.close_request()();
    let events = handle.events();
    loop {
        match events.recv_timeout(PROBE_POLL) {
            Ok(AgentEvent::Exited(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    let _ = handle.close();
    drop(isolated_paths);
    let controls = result?;
    catalog
        .record_probe(engine_id, probe_epoch, &controls, &output_filter)?
        .ok_or_else(|| {
            HostError::operation(
                output_filter.text(format!("engine {engine_id} reported no models")),
            )
        })
}

#[allow(clippy::too_many_arguments)]
fn collect_probe_controls(
    engine_id: &str,
    probe_epoch: u64,
    handle: &SessionHandle,
    launch: &ProtocolLaunch,
    output_filter: &RuntimeOutputFilter,
    catalog: &EngineCatalogStore,
    stopping: &AtomicBool,
    shutdown_requested: &AtomicBool,
    timeout: Duration,
) -> Result<SessionControls> {
    let deadline = Instant::now() + timeout;
    let is_codex = launch.config.adapter == Adapter::Codex;
    let mut ready = false;
    let mut captured: Option<SessionControls> = None;
    let mut last_error: Option<String> = None;
    let events = handle.events();

    loop {
        if stopping.load(Ordering::Acquire)
            || shutdown_requested.load(Ordering::Acquire)
            || !catalog.is_probe_current(engine_id, probe_epoch)
        {
            return Err(HostError::operation(
                output_filter.text("engine catalog probe cancelled".into()),
            ));
        }
        if !handle.catalog_pending() {
            let latest = handle.controls();
            if !latest.models.is_empty() {
                return Ok(latest);
            }
            if let Some(controls) = captured {
                return Ok(controls);
            }
            if is_codex && ready {
                return Err(HostError::operation(
                    output_filter.text(format!("engine {engine_id} reported no models")),
                ));
            }
        }
        let now = Instant::now();
        if now >= deadline {
            if let Some(controls) = captured {
                return Ok(controls);
            }
            return Err(HostError::operation(output_filter.text(format!(
                "timed out waiting for model catalog from engine {engine_id}"
            ))));
        }
        let wait = deadline.saturating_duration_since(now).min(PROBE_POLL);
        match events.recv_timeout(wait) {
            Ok(AgentEvent::Ready { .. }) => {
                ready = true;
                let pending = handle.catalog_pending();
                let controls = handle.controls();
                if !controls.models.is_empty() {
                    if !pending {
                        return Ok(controls);
                    }
                    captured = Some(controls);
                } else if is_codex && !pending {
                    return Err(HostError::operation(
                        output_filter.text(format!("engine {engine_id} reported no models")),
                    ));
                }
            }
            Ok(AgentEvent::ControlsUpdated(controls)) => {
                if !handle.catalog_pending() {
                    let latest = handle.controls();
                    if !latest.models.is_empty() {
                        return Ok(latest);
                    }
                    if !controls.models.is_empty() {
                        return Ok(controls);
                    }
                } else if !controls.models.is_empty() {
                    captured = Some(controls);
                }
            }
            Ok(AgentEvent::Error(mut error)) => {
                launch.error_filter.redact_error(&mut error);
                output_filter.redact_error(&mut error);
                let message = error.to_string();
                if captured.is_none() {
                    return Err(HostError::operation(output_filter.text(message)));
                }
                last_error = Some(message);
            }
            Ok(AgentEvent::Exited(exit)) => {
                if let Some(controls) = captured {
                    return Ok(controls);
                }
                let message = last_error.unwrap_or_else(|| {
                    format!(
                        "engine {engine_id} exited before reporting models (code: {:?}, signal: {:?})",
                        exit.code, exit.signal
                    )
                });
                return Err(HostError::operation(output_filter.text(message)));
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(controls) = captured {
                    return Ok(controls);
                }
                let message = last_error.unwrap_or_else(|| {
                    format!("engine {engine_id} disconnected before reporting models")
                });
                return Err(HostError::operation(output_filter.text(message)));
            }
        }
    }
}

#[derive(Default)]
struct UsageAccumulator {
    cumulative: Option<TurnUsage>,
    turns: BTreeMap<TurnId, TurnUsage>,
    unspecified: BTreeMap<Option<TurnId>, TurnUsage>,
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
            cost_usd: self
                .aggregate(
                    |usage| {
                        usage
                            .cost
                            .as_ref()
                            .filter(|cost| {
                                cost.currency.eq_ignore_ascii_case("usd")
                                    && cost.amount.is_finite()
                                    && cost.amount >= 0.0
                            })
                            .map(|cost| cost.amount)
                    },
                    |a, b| a + b,
                )
                .filter(|cost| cost.is_finite()),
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

    #[test]
    fn turn_accounting_differences_session_snapshots_and_mixed_scopes() {
        use anulus_agent::ReportedCost;
        let amount = |amount| ReportedCost {
            amount,
            currency: "USD".into(),
            scope: UsageScope::Session,
        };
        let empty = |scope| TurnUsage {
            input: None,
            output: None,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            total: None,
            cost: None,
            scope,
        };
        let mut usage = UsageAccumulator::default();
        // A resumed session has both a cumulative snapshot and historical cost.
        usage.update(
            None,
            TurnUsage {
                input: Some(1000),
                output: Some(200),
                cache_read: Some(500),
                cost: Some(amount(2.0)),
                ..empty(UsageScope::Session)
            },
        );
        let mut accounting = TurnAccounting::new(&usage);
        let turn = Some(TurnId(1));
        for (last, cumulative, output) in [(17, 1017, 204), (3, 1020, 206)] {
            usage.update(
                turn,
                TurnUsage {
                    input: Some(last),
                    cache_write: Some(4),
                    ..empty(UsageScope::Turn)
                },
            );
            usage.update(
                turn,
                TurnUsage {
                    input: Some(cumulative),
                    output: Some(output),
                    cache_read: Some(500),
                    cost: Some(amount(2.25)),
                    ..empty(UsageScope::Session)
                },
            );
            accounting.reported_cache_read = true;
        }
        usage.update(
            turn,
            TurnUsage {
                input: Some(99),
                cache_write: Some(4),
                reasoning: Some(2),
                ..empty(UsageScope::Unspecified)
            },
        );
        let total = usage.total().unwrap();
        assert_eq!(
            accounting.delta(&total),
            Some(Usage {
                input_tokens: Some(20),
                output_tokens: Some(6),
                cache_read_tokens: Some(0),
                cache_write_tokens: Some(4),
                reasoning_tokens: Some(2),
                cost_usd: Some(0.25),
                cost_estimated: false,
            })
        );

        let mut next = TurnAccounting::new(&usage);
        next.reported_cache_read = true;
        let no_usage = Usage {
            input_tokens: Some(1019),
            cost_usd: Some(2.25 + 1e-13),
            ..total.clone()
        };
        assert_eq!(next.delta(&total), None);
        assert_eq!(next.delta(&no_usage), None);
        let without_cache_report = TurnAccounting::new(&usage);
        assert_eq!(
            without_cache_report.delta(&Usage {
                cost_usd: Some(2.5),
                ..total
            }),
            Some(Usage {
                cost_usd: Some(0.25),
                ..Usage::default()
            })
        );
    }

    #[test]
    fn orphan_job_temp_sweep_respects_locks_age_and_directory_names() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let orphan = root.path().join("anulus-job-orphan");
        fs::create_dir(&orphan).unwrap();
        fs::write(orphan.join("payload"), "temporary").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(orphan.join(".anulus-job.lock"))
            .unwrap();
        let old = root.path().join("anulus-job-old-without-lock");
        let young = root.path().join("anulus-job-young-without-lock");
        for path in [&old, &young] {
            fs::create_dir(path).unwrap();
        }
        File::open(&old)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        let active = root.path().join("anulus-job-active");
        fs::create_dir(&active).unwrap();
        fs::write(active.join("payload"), "keep").unwrap();
        let active_lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(active.join(".anulus-job.lock"))
            .unwrap();
        active_lock.try_lock().unwrap();
        let unrelated = root.path().join("anulus-bus-still-here");
        let pasted = root.path().join("anulus-pasted-images");
        for path in [&unrelated, &pasted] {
            fs::create_dir(path).unwrap();
            // Give the sweep an opportunity to delete these if it ignores the prefix.
            File::create(path.join(".anulus-job.lock")).unwrap();
        }
        let link = root.path().join("anulus-job-link");
        symlink(&pasted, &link).unwrap();

        sweep_orphan_job_temp_dirs(root.path());

        assert!(!orphan.exists());
        assert!(!old.exists());
        assert!(young.is_dir());
        assert_eq!(fs::read_to_string(active.join("payload")).unwrap(), "keep");
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(unrelated.is_dir());
        assert!(pasted.is_dir());
    }

    #[test]
    fn orphan_job_temp_sweep_skips_fifo_and_symlink_lock_files() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let root = tempfile::tempdir().unwrap();
        let fifo_dir = root.path().join("anulus-job-fifo");
        fs::create_dir(&fifo_dir).unwrap();
        let fifo_lock = fifo_dir.join(".anulus-job.lock");
        let status = Command::new("mkfifo").arg(&fifo_lock).status().unwrap();
        assert!(status.success(), "mkfifo failed");

        let external = root.path().join("keep-external.txt");
        fs::write(&external, "untouched").unwrap();
        let symlink_dir = root.path().join("anulus-job-symlink-lock");
        fs::create_dir(&symlink_dir).unwrap();
        symlink(&external, symlink_dir.join(".anulus-job.lock")).unwrap();

        sweep_orphan_job_temp_dirs(root.path());

        assert!(
            fifo_dir.is_dir(),
            "FIFO lock dir must be skipped without blocking"
        );
        assert!(symlink_dir.is_dir(), "symlink lock dir must not be removed");
        assert_eq!(fs::read_to_string(&external).unwrap(), "untouched");
    }

    #[test]
    fn session_view_redact_scrubs_controls_updated() {
        use anulus_agent::{ModelOption, ThoughtLevelOption};

        let secret = "controls-secret-987654";
        let filter = Arc::new(RuntimeOutputFilter::default());
        filter.remember_user_input(secret);
        let view = SessionView {
            output_filter: filter,
            ..SessionView::default()
        };
        let event = HostSessionEvent::Agent(AgentEvent::ControlsUpdated(SessionControls {
            current_model_id: Some(format!("model-{secret}")),
            current_thought_level_id: Some(format!("level-{secret}")),
            model_config_id: Some(format!("mcfg-{secret}")),
            thought_level_config_id: Some(format!("tcfg-{secret}")),
            models: vec![ModelOption {
                id: format!("id-{secret}"),
                name: format!("Name {secret}"),
                description: Some(format!("Desc {secret}")),
                default_thought_level_id: Some(format!("def-{secret}")),
                thought_levels: vec![ThoughtLevelOption {
                    id: format!("tl-id-{secret}"),
                    name: format!("tl-name-{secret}"),
                    description: Some(format!("tl-desc-{secret}")),
                }],
            }],
            thought_levels: vec![ThoughtLevelOption {
                id: format!("top-id-{secret}"),
                name: format!("top-name-{secret}"),
                description: Some(format!("top-desc-{secret}")),
            }],
        }));
        let HostSessionEvent::Agent(AgentEvent::ControlsUpdated(redacted)) = view.redact(event)
        else {
            panic!("expected ControlsUpdated");
        };
        let serialized = serde_json::to_string(&redacted).unwrap();
        assert!(!serialized.contains(secret), "secret leaked: {serialized}");
        assert!(serialized.contains("[redacted]"));
    }

    #[test]
    fn launched_job_temp_dir_is_kept_until_guard_drop() {
        let root = tempfile::tempdir().unwrap();
        let directory = tempfile::Builder::new()
            .prefix("anulus-job-test-")
            .tempdir_in(root.path())
            .unwrap();
        let path = directory.path().to_owned();
        let lock_file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path.join(".anulus-job.lock"))
            .unwrap();
        lock_file.try_lock().unwrap();
        let guard = SessionScratchGuard {
            directory: Some(directory),
            lock: Some(lock_file),
            created_empty_files: Vec::new(),
        };
        assert!(path.exists());
        drop(guard);
        assert!(!path.exists());
    }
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
    fn invalid_reported_costs_do_not_poison_usage() {
        let mut costs = UsageAccumulator::default();
        for (index, amount) in [0.25, -1.0, f64::NAN, f64::INFINITY]
            .into_iter()
            .enumerate()
        {
            let mut report = usage(UsageScope::Turn, 1);
            report.cost = Some(ReportedCost {
                amount,
                currency: "USD".into(),
                scope: UsageScope::Turn,
            });
            costs.update(Some(TurnId(index as u64)), report);
        }
        let total = costs.total().unwrap();
        assert_eq!(total.input_tokens, Some(4));
        assert_eq!(total.cost_usd, Some(0.25));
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
    fn host_path_is_applied_to_engine_and_git_without_overriding_engine_env() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let git = root.join("git");
        fs::write(&git, "#!/bin/sh\nprintf '/fixture/.git\n'\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            git::common_worktree_root(Some(root.as_os_str()), &root),
            Some(PathBuf::from("/fixture"))
        );
        for (engine_env, expected) in [
            ("", Some(root.as_os_str())),
            (
                "protocol_env = { PATH = '/engine/bin' }",
                Some(OsStr::new("/engine/bin")),
            ),
            ("protocol_env_unset = ['PATH']", None),
        ] {
            let config = Config::parse(
                &format!(
                    r#"
                [level1]
                id = "root"
                path = "."
                [engines.example]
                program = "example-agent"
                protocol = "acp"
                {engine_env}
            "#
                ),
                &root,
                &root,
            )
            .unwrap();
            let options = HostOptions::new("test-host", "/usr/bin/false".into(), root.clone())
                .with_path_env(root.as_os_str().to_owned());
            let host = AnulusHost::new(config, options).unwrap();
            let state = host.state.lock().unwrap();
            let stack = crate::routing::SelectedStack {
                engine: "example".into(),
                model: None,
                model_family: "example".into(),
                thought_level: Some("high".into()),
            };
            let launch = SessionLaunch {
                id: "test",
                role: Role::L1,
                workspace: "root",
                cwd: &root,
                stack: &stack,
                proxy_override: &crate::config::proxy::ProxyOverride::FollowRules,
                chain: &[],
                job: None,
                label: None,
                external_id: None,
                permission_mode: None,
                reuse_history: false,
            };
            let protocol = ProtocolLaunch::from_session(
                &state,
                &launch,
                BTreeMap::new(),
                &crate::config::ProxyPlan::Inherit,
                None,
                false,
            )
            .unwrap();
            assert_eq!(protocol.config.thought_level.as_deref(), Some("high"));
            assert_eq!(
                protocol
                    .config
                    .env
                    .get(OsStr::new("PATH"))
                    .unwrap()
                    .as_deref(),
                expected
            );
        }
    }

    fn dormant_session() -> ProtocolSession {
        dormant_session_with_runtime(Arc::new(AgentRuntime::new()))
    }

    fn dormant_launch() -> ProtocolLaunch {
        ProtocolLaunch {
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
                access_scope: AccessScope::Write,
                writable_roots: Vec::new(),
                mcp: Vec::new(),
                model: None,
                thought_level: None,
                codex_sandbox: None,
                codex_approval_policy: None,
                codex_extra_config: BTreeMap::new(),
            },
            external_id: None,
            initial_prompt: None,
            home_mode: HomeMode::Isolated,
            isolate_omp: false,
            read_only_launcher: None,
            landlock_writable_dirs: Vec::new(),
            landlock_writable_files: Vec::new(),
            secret_token: None,
            error_filter: RuntimeOutputFilter::default(),
            path_env: None,
            job_temp_id: None,
        }
    }

    fn dormant_session_with_runtime(runtime: Arc<AgentRuntime>) -> ProtocolSession {
        ProtocolSession::spawn(runtime, dormant_launch(), None, None, None, Arc::default()).unwrap()
    }

    #[test]
    fn ready_is_published_only_after_interactive_turn_is_persisted() {
        use anulus_agent::{Timeouts, Transport, TransportEvent};

        struct CompletePrompt(Vec<Vec<u8>>);

        impl Transport for CompletePrompt {
            fn send(&mut self, frame: Vec<u8>) -> anulus_agent::RuntimeResult<()> {
                let request: Value = serde_json::from_slice(&frame).unwrap();
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({"protocolVersion":1}),
                    Some("session/new") => json!({"sessionId":"fixture"}),
                    Some("session/prompt") => json!({
                        "stopReason":"end_turn",
                        "usage":{"inputTokens":7,"outputTokens":3,"totalTokens":10}
                    }),
                    other => panic!("unexpected method {other:?}"),
                };
                self.0.push(
                    format!(
                        "{}\n",
                        json!({"jsonrpc":"2.0","id":request["id"],"result":result})
                    )
                    .into_bytes(),
                );
                Ok(())
            }

            fn receive(
                &mut self,
                wait: Duration,
            ) -> anulus_agent::RuntimeResult<Option<TransportEvent>> {
                if self.0.is_empty() {
                    thread::sleep(wait);
                }
                Ok(self.0.pop().map(TransportEvent::Bytes))
            }

            fn shutdown(&mut self, _: &Timeouts) -> anulus_agent::RuntimeResult<ExitOutcome> {
                Ok(ExitOutcome {
                    group_reaped: true,
                    ..Default::default()
                })
            }
        }

        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let ledger_path = root.join("runs/host.jsonl");
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let gate = Arc::new(AppendGate {
            entered: std::sync::Mutex::new(entered_tx),
            release: std::sync::Mutex::new(release_rx),
        });
        let recorder = InteractiveTurnRecorder {
            ledger_path: ledger_path.clone(),
            workspace_root: root,
            ledger_cache: Arc::new(Mutex::new(status::LedgerCache::default())),
            host: "test-host".into(),
            session_id: "gate-session".into(),
            role: Role::L2Interactive,
            engine: "mock".into(),
            default_family: None,
            family_rules: Vec::new(),
            append_gate: Some(gate),
        };
        let runtime = Arc::new(AgentRuntime::with_transport_factory(|_: &SessionConfig| {
            Ok(Box::new(CompletePrompt(Vec::new())) as Box<dyn Transport>)
        }));
        let mut session = ProtocolSession::spawn(
            runtime,
            dormant_launch(),
            None,
            None,
            Some(recorder),
            Arc::default(),
        )
        .unwrap();
        let (_, event_rx) = session.subscribe();
        session
            .enqueue("interactive gate".into(), TurnOrigin::User)
            .unwrap();
        session.activate();

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let blocked = session.overview();
        assert_ne!(blocked.state, SessionState::Ready);
        assert!(blocked.active_turn.is_some());
        assert!(
            !fs::read_to_string(&ledger_path)
                .unwrap_or_default()
                .contains("interactive_turn")
        );

        release_tx.send(()).unwrap();
        loop {
            if let HostSessionEvent::Agent(AgentEvent::TurnFinished { .. }) =
                event_rx.recv_timeout(Duration::from_secs(5)).unwrap()
            {
                break;
            }
        }
        let finished = session.overview();
        assert_eq!(finished.state, SessionState::Ready);
        assert_eq!(finished.active_turn, None);
        let raw = fs::read_to_string(&ledger_path).unwrap();
        assert_eq!(
            raw.lines()
                .filter(|line| {
                    serde_json::from_str::<Event>(line).unwrap().event == EventKind::InteractiveTurn
                })
                .count(),
            1
        );
        session.close(true);
        session.join();
    }

    #[test]
    fn failed_submit_counts_as_a_failed_unreported_turn() {
        use anulus_agent::{Timeouts, Transport, TransportEvent};

        #[derive(Default)]
        struct RejectPrompt(Option<Vec<u8>>);

        impl Transport for RejectPrompt {
            fn send(&mut self, frame: Vec<u8>) -> anulus_agent::RuntimeResult<()> {
                let request: Value = serde_json::from_slice(&frame).unwrap();
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({"protocolVersion":1}),
                    Some("session/new") => json!({"sessionId":"fixture"}),
                    Some("session/prompt") => {
                        return Err(RuntimeError::new(ErrorCode::QueueFull, "write"));
                    }
                    other => panic!("unexpected method {other:?}"),
                };
                self.0 = Some(
                    format!(
                        "{}\n",
                        json!({"jsonrpc":"2.0","id":request["id"],"result":result})
                    )
                    .into_bytes(),
                );
                Ok(())
            }

            fn receive(
                &mut self,
                wait: Duration,
            ) -> anulus_agent::RuntimeResult<Option<TransportEvent>> {
                if self.0.is_none() {
                    thread::sleep(wait);
                }
                Ok(self.0.take().map(TransportEvent::Bytes))
            }

            fn shutdown(&mut self, _: &Timeouts) -> anulus_agent::RuntimeResult<ExitOutcome> {
                Ok(ExitOutcome {
                    group_reaped: true,
                    ..Default::default()
                })
            }
        }

        let mut session =
            dormant_session_with_runtime(Arc::new(AgentRuntime::with_transport_factory(
                |_: &SessionConfig| Ok(Box::new(RejectPrompt::default()) as Box<dyn Transport>),
            )));
        let (_, events) = session.subscribe();
        session
            .enqueue("dispatch turn".into(), TurnOrigin::Dispatch)
            .unwrap();
        session.activate();
        loop {
            let event = events.recv_timeout(Duration::from_secs(2)).unwrap();
            if matches!(event, HostSessionEvent::Agent(AgentEvent::Error(error)) if error.code == ErrorCode::QueueFull)
            {
                break;
            }
        }
        assert!(matches!(
            session.unreported_turn(),
            Some((TurnStatus::Failed, _))
        ));
        session.close(true);
        session.join();
    }

    #[test]
    fn closing_before_handshake_joins_without_starting_the_child() {
        let session = dormant_session();
        session.close(true);
        assert!(session.join().is_empty());
    }

    #[test]
    fn queue_cancellation_never_exposes_or_removes_system_turns() {
        let session = dormant_session();
        let (_, stream) = session.subscribe();
        for (text, origin) in [
            ("dispatch", TurnOrigin::Dispatch),
            ("reply", TurnOrigin::Reply),
            ("first", TurnOrigin::User),
            ("receipt", TurnOrigin::Receipt),
            ("second", TurnOrigin::User),
        ] {
            session.enqueue(text.into(), origin).unwrap();
        }
        let overview = session.overview();
        assert_eq!(overview.pending_inbox_count, 5);
        assert_eq!(
            overview
                .queued_user_turns
                .iter()
                .map(|item| item.id)
                .collect::<Vec<_>>(),
            [3, 5]
        );
        for id in [0, 1, 2, 4, 6] {
            assert_eq!(session.cancel_queued_turn(id), None);
        }
        assert_eq!(session.cancel_queued_turn(3).as_deref(), Some("first"));
        assert_eq!(session.cancel_queued_turn(5).as_deref(), Some("second"));
        assert_eq!(session.overview().pending_inbox_count, 3);
        assert!(session.overview().queued_user_turns.is_empty());
        assert!(
            stream
                .try_iter()
                .any(|event| event == HostSessionEvent::QueueUpdated(Vec::new()))
        );
        session.close(true);
        assert!(session.overview().queued_user_turns.is_empty());
        session.join();
    }

    #[test]
    fn hosted_event_ring_survives_burst_beyond_channel_limit() {
        use anulus_agent::{Timeouts, Transport, TransportEvent};

        struct BurstTransport {
            pending: VecDeque<Vec<u8>>,
        }

        impl Transport for BurstTransport {
            fn send(&mut self, frame: Vec<u8>) -> anulus_agent::RuntimeResult<()> {
                let request: Value = serde_json::from_slice(&frame).unwrap();
                match request["method"].as_str() {
                    Some("initialize") => {
                        self.pending.push_back(
                            format!(
                                "{}\n",
                                json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":1}})
                            )
                            .into_bytes(),
                        );
                    }
                    Some("session/new") => {
                        self.pending.push_back(
                            format!(
                                "{}\n",
                                json!({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"burst-sess"}})
                            )
                            .into_bytes(),
                        );
                    }
                    Some("session/prompt") => {
                        // Emit > SUBSCRIBER_CHANNEL_LIMIT (1024) distinct non-delta tool updates
                        // so a fixed 1024-slot sync_channel would overflow and evict a subscriber.
                        for idx in 0..1_400usize {
                            self.pending.push_back(
                                format!(
                                    "{}\n",
                                    json!({
                                        "jsonrpc": "2.0",
                                        "method": "session/update",
                                        "params": {
                                            "sessionId": "burst-sess",
                                            "update": {
                                                "sessionUpdate": "tool_call_update",
                                                "toolCallId": format!("t-{}", idx % 32),
                                                "title": format!("step-{idx}"),
                                                "status": "in_progress"
                                            }
                                        }
                                    })
                                )
                                .into_bytes(),
                            );
                        }
                        self.pending.push_back(
                            format!(
                                "{}\n",
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "session/update",
                                    "params": {
                                        "sessionId": "burst-sess",
                                        "update": {
                                            "sessionUpdate": "agent_message_chunk",
                                            "content": {"type":"text","text":"BURST-TAIL-MARKER"}
                                        }
                                    }
                                })
                            )
                            .into_bytes(),
                        );
                        self.pending.push_back(
                            format!(
                                "{}\n",
                                json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}})
                            )
                            .into_bytes(),
                        );
                    }
                    _ => {}
                }
                Ok(())
            }

            fn receive(
                &mut self,
                wait: Duration,
            ) -> anulus_agent::RuntimeResult<Option<TransportEvent>> {
                if let Some(bytes) = self.pending.pop_front() {
                    return Ok(Some(TransportEvent::Bytes(bytes)));
                }
                thread::sleep(wait.min(Duration::from_millis(5)));
                Ok(None)
            }

            fn shutdown(&mut self, _: &Timeouts) -> anulus_agent::RuntimeResult<ExitOutcome> {
                Ok(ExitOutcome {
                    group_reaped: true,
                    ..Default::default()
                })
            }
        }

        let mut session = dormant_session_with_runtime(Arc::new(
            AgentRuntime::with_transport_factory(|_: &SessionConfig| {
                Ok(Box::new(BurstTransport {
                    pending: VecDeque::new(),
                }) as Box<dyn Transport>)
            }),
        ));
        let ring = Arc::new(Mutex::new(HostedEventRing::new(4096)));
        let wake_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wake_counter = wake_hits.clone();
        session.subscribe_ring(
            ring.clone(),
            Some(Arc::new(move || {
                wake_counter.fetch_add(1, Ordering::Relaxed);
            })),
        );
        session.enqueue("go".into(), TurnOrigin::Dispatch).unwrap();
        session.activate();

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let has_finished = {
                let guard = ring.lock().unwrap();
                let (events, _, _, _, latest) = guard.events_after(0, 4096);
                latest > 1_400
                    && events.iter().any(|ev| {
                        matches!(
                            ev.event,
                            HostSessionEvent::Agent(AgentEvent::TurnFinished { .. })
                        )
                    })
            };
            if has_finished {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "hosted event ring did not receive post-burst TurnFinished"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let (events, _, _, _, latest) = ring.lock().unwrap().events_after(0, 4096);
        assert!(
            latest > 1_400,
            "expected >1400 sequenced events, got {latest}"
        );
        assert!(
            events.iter().any(|ev| matches!(
                &ev.event,
                HostSessionEvent::Agent(AgentEvent::TextDelta { text, .. })
                    if text.contains("BURST-TAIL-MARKER")
            )),
            "ring must retain tail events after >1024 burst"
        );
        assert!(wake_hits.load(Ordering::Relaxed) > 1_400);
        session.close(true);
        session.join();
    }
}
