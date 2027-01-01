//! Remote client for the single-instance shared host daemon.

use super::{
    autostart_lock_path, canonicalize_key_path, cleanup_stale_endpoint_if_unlocked, connect_socket,
    daemon_lock_path, endpoint_path, ensure_daemon_dir, instance_key, open_lock_file,
    protocol::{
        AuthEnvelope, MAX_RPC_FRAME_BYTES, MAX_STREAM_FRAME_BYTES, RPC_TIMEOUT, RpcRequest,
        RpcResponse, SubscribeFrame, read_frame_buffered, write_frame,
    },
    read_endpoint, rpc_call,
    wire_types::EndpointInfo,
};
use crate::{
    Config, HostOverview, HostOverviewUpdate, HostSessionEvent, PendingDispatch,
    ProtocolPermissionMode, ProtocolSessionOverview, SessionHistoryEntry,
    bus::{IDENTITY_ENV, random_hex},
    config::HostUiClosePolicy,
    engines::Observability,
    orchestrator::{HostError, HostOptions, SessionRequest},
    paths::normalize_lexical_absolute,
};
use anulus_agent::{
    ApprovalDecision, ApprovalId, EngineSessionId, ReplayedEntry, SessionControls, UserInputId,
    UserInputRequest, UserInputResponse,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{BufReader, Read},
    net::Shutdown,
    os::unix::{net::UnixStream, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const AUTOSTART_WAIT_TIMEOUT: Duration = Duration::from_secs(15);
const AUTOSTART_POLL_DELAY: Duration = Duration::from_millis(15);
const MAX_CAPTURED_STDERR_BYTES: usize = 4096;
const STDERR_DRAIN_WAIT: Duration = Duration::from_millis(200);

struct SpawnedDaemon {
    child: Child,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_done: mpsc::Receiver<()>,
}

impl SpawnedDaemon {
    fn captured_stderr(&self) -> String {
        let _ = self.stderr_done.recv_timeout(STDERR_DRAIN_WAIT);
        let bytes = self.stderr.lock().unwrap();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    fn reap_in_background(mut self) {
        let _ = thread::Builder::new()
            .name("anulus-daemon-reaper".into())
            .spawn(move || {
                let _ = self.child.wait();
            });
    }
}

struct ActiveSubscription {
    sub_id: u64,
    stream: Arc<UnixStream>,
    closed: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

/// Transparent client handle connected to a local shared host daemon.
pub struct DaemonClient {
    endpoint: EndpointInfo,
    client_id: String,
    pub(super) home_dir: PathBuf,
    lease_stream: Mutex<Option<UnixStream>>,
    subscriptions: Arc<Mutex<Vec<ActiveSubscription>>>,
    pub(super) auto_stop_on_close: AtomicBool,
    detached: AtomicBool,
    cached_bus_address: Mutex<String>,
    pub(super) stopping: Arc<AtomicBool>,
    pub(super) shutdown_requested: Arc<AtomicBool>,
}

impl DaemonClient {
    /// Attach to an existing daemon for `(config_path, data_dir)` or spawn one under an
    /// exclusive autostart lock so concurrent clients start exactly one daemon process.
    pub fn attach_or_spawn(
        config_path: &Path,
        home_dir: &Path,
        config: &Config,
        options: &HostOptions,
        stopping: Arc<AtomicBool>,
        shutdown_requested: Arc<AtomicBool>,
    ) -> Result<Arc<Self>, HostError> {
        let data_dir_raw = options
            .data_dir
            .as_deref()
            .ok_or_else(|| HostError::invalid("shared daemon requires data_dir"))?;
        // Keep the logical symlink path for `anulus daemon serve` so relative workspace
        // entries resolve against the same parent directory as `--standalone`.
        let logical_config_path = normalize_lexical_absolute(config_path)
            .map_err(|error| HostError::invalid(format!("config path: {error}")))?;
        let home_dir = normalize_lexical_absolute(home_dir)
            .map_err(|error| HostError::invalid(format!("home directory: {error}")))?;
        let data_dir = canonicalize_key_path(data_dir_raw)
            .map_err(|error| HostError::invalid(format!("data directory: {error}")))?;
        let dir = ensure_daemon_dir(&data_dir).map_err(HostError::operation)?;
        let key = instance_key(&logical_config_path, &data_dir).map_err(HostError::operation)?;
        let ep_path = endpoint_path(&dir, &key);
        let daemon_lock = daemon_lock_path(&dir, &key);
        let autostart_lock =
            open_lock_file(&autostart_lock_path(&dir, &key)).map_err(HostError::operation)?;
        autostart_lock.lock().map_err(HostError::operation)?;

        let client_id = random_hex::<16>().map_err(HostError::operation)?;
        let auto_stop_on_close = config.host.on_ui_close == HostUiClosePolicy::AutoStop;
        let deadline = Instant::now() + AUTOSTART_WAIT_TIMEOUT;
        let mut child: Option<SpawnedDaemon> = None;

        let (endpoint, lease_stream) = loop {
            if let Ok(Some(endpoint)) = read_endpoint(&ep_path)
                && !cleanup_stale_endpoint_if_unlocked(
                    &ep_path,
                    &daemon_lock,
                    Some(&endpoint.socket_path),
                )
                && let Ok(stream) = open_lease(&endpoint, &client_id)
            {
                break (endpoint, stream);
            }
            if let Some(spawned) = child.as_mut() {
                if let Some(status) = spawned.child.try_wait().map_err(HostError::operation)? {
                    // Check once more in case another daemon won the lock and started cleanly.
                    if let Ok(Some(endpoint)) = read_endpoint(&ep_path)
                        && !cleanup_stale_endpoint_if_unlocked(
                            &ep_path,
                            &daemon_lock,
                            Some(&endpoint.socket_path),
                        )
                        && let Ok(stream) = open_lease(&endpoint, &client_id)
                    {
                        break (endpoint, stream);
                    }
                    let stderr_text = spawned.captured_stderr();
                    if stderr_text.is_empty() {
                        return Err(HostError::operation(format!(
                            "shared daemon exited before ready ({status})"
                        )));
                    }
                    return Err(HostError::operation(format!(
                        "shared daemon exited before ready ({status}): {stderr_text}"
                    )));
                }
            } else if cleanup_stale_endpoint_if_unlocked(&ep_path, &daemon_lock, None) {
                child = Some(
                    spawn_daemon_process(&logical_config_path, &data_dir, &home_dir, options)
                        .map_err(HostError::operation)?,
                );
            }
            if Instant::now() >= deadline {
                if let Some(spawned) = child.take() {
                    spawned.reap_in_background();
                }
                return Err(HostError::operation(
                    "timed out waiting for shared daemon to become ready",
                ));
            }
            thread::sleep(AUTOSTART_POLL_DELAY);
        };
        if let Some(spawned) = child.take() {
            spawned.reap_in_background();
        }
        drop(autostart_lock);

        let bus_address = match rpc_call(&endpoint, RpcRequest::BusAddress, RPC_TIMEOUT) {
            Ok(RpcResponse::String { value }) => value,
            _ => String::new(),
        };
        let client = Arc::new(Self {
            endpoint,
            client_id,
            home_dir,
            lease_stream: Mutex::new(Some(lease_stream)),
            subscriptions: Arc::new(Mutex::new(Vec::new())),
            auto_stop_on_close: AtomicBool::new(auto_stop_on_close),
            detached: AtomicBool::new(false),
            cached_bus_address: Mutex::new(bus_address),
            stopping,
            shutdown_requested,
        });
        if !options.inherited_proxy_env.is_empty() {
            let env = options
                .inherited_proxy_env
                .iter()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
                .collect();
            client.set_inherited_proxy_env(env)?;
        }
        Ok(client)
    }

    pub fn daemon_pid(&self) -> u32 {
        self.endpoint.pid
    }

    pub fn bus_address(&self) -> String {
        if let Ok(RpcResponse::String { value }) =
            rpc_call(&self.endpoint, RpcRequest::BusAddress, RPC_TIMEOUT)
        {
            *self.cached_bus_address.lock().unwrap() = value.clone();
            return value;
        }
        self.cached_bus_address.lock().unwrap().clone()
    }

    /// Idempotently detach this client without stopping active sessions on the daemon.
    /// If `on_ui_close = "auto_stop"` is configured, requests idle shutdown after releasing lease.
    pub fn detach(&self) {
        if self.detached.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stopping.store(true, Ordering::Release);
        self.shutdown_requested.store(true, Ordering::Release);
        let subs: Vec<ActiveSubscription> = {
            let mut guard = self.subscriptions.lock().unwrap();
            std::mem::take(&mut *guard)
        };
        for mut sub in subs {
            sub.closed.store(true, Ordering::Release);
            let _ = sub.stream.shutdown(Shutdown::Both);
            let _ = rpc_call(
                &self.endpoint,
                RpcRequest::Unsubscribe { sub_id: sub.sub_id },
                Duration::from_secs(2),
            );
            if let Some(reader) = sub.reader.take() {
                let _ = reader.join();
            }
        }
        if let Some(stream) = self.lease_stream.lock().unwrap().take() {
            let _ = stream.shutdown(Shutdown::Both);
            drop(stream);
        }
        if self.auto_stop_on_close.load(Ordering::Acquire) {
            let _ = rpc_call(
                &self.endpoint,
                RpcRequest::ShutdownIfIdle {
                    releasing_client_id: Some(self.client_id.clone()),
                },
                Duration::from_secs(2),
            );
        }
    }

    /// Explicitly request graceful shutdown of the shared daemon process.
    pub fn shutdown_daemon(&self) -> Result<(), HostError> {
        let result = self.call_unit(RpcRequest::Shutdown);
        self.detach();
        result
    }

    pub(super) fn call(&self, request: RpcRequest) -> Result<RpcResponse, HostError> {
        self.call_with_timeout(request, RPC_TIMEOUT)
    }

    pub(super) fn call_with_timeout(
        &self,
        request: RpcRequest,
        timeout: Duration,
    ) -> Result<RpcResponse, HostError> {
        let response = rpc_call(&self.endpoint, request, timeout)?;
        if let RpcResponse::Error { error } = response {
            return Err(error.into());
        }
        Ok(response)
    }

    pub(super) fn call_unit(&self, request: RpcRequest) -> Result<(), HostError> {
        match self.call(request)? {
            RpcResponse::Unit => Ok(()),
            other => Err(unexpected("unit", other)),
        }
    }

    fn call_bool(&self, request: RpcRequest) -> Result<bool, HostError> {
        match self.call(request)? {
            RpcResponse::Bool { value } => Ok(value),
            other => Err(unexpected("bool", other)),
        }
    }

    fn call_string(&self, request: RpcRequest) -> Result<String, HostError> {
        match self.call(request)? {
            RpcResponse::String { value } => Ok(value),
            other => Err(unexpected("string", other)),
        }
    }

    fn call_opt_string(&self, request: RpcRequest) -> Result<Option<String>, HostError> {
        match self.call(request)? {
            RpcResponse::OptString { value } => Ok(value),
            other => Err(unexpected("optional string", other)),
        }
    }

    pub fn overview_status(&self) -> Result<HostOverview, HostError> {
        match self.call(RpcRequest::OverviewStatus)? {
            RpcResponse::Overview { value } => Ok(value),
            other => Err(unexpected("overview", other)),
        }
    }

    pub fn overview_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<HostOverviewUpdate, HostError> {
        match self.call(RpcRequest::OverviewIfChanged { since_revision })? {
            RpcResponse::OverviewUpdate { value } => Ok(value),
            other => Err(unexpected("overview update", other)),
        }
    }

    pub fn interactive_activity(&self) -> (Vec<String>, Vec<PendingDispatch>) {
        match self.call(RpcRequest::InteractiveActivity) {
            Ok(RpcResponse::InteractiveActivity { sessions, pending }) => (sessions, pending),
            _ => (Vec::new(), Vec::new()),
        }
    }

    pub fn has_active_sessions(&self) -> bool {
        self.call_bool(RpcRequest::HasActiveSessions)
            .unwrap_or(false)
    }

    pub fn has_running_work(&self) -> bool {
        self.call_bool(RpcRequest::HasRunningWork).unwrap_or(false)
    }

    pub fn open_session(&self, request: SessionRequest) -> Result<String, HostError> {
        self.call_string(RpcRequest::OpenSession {
            request: request.into(),
        })
    }

    pub fn resume_session(
        &self,
        request: SessionRequest,
        external_id: EngineSessionId,
    ) -> Result<String, HostError> {
        self.call_string(RpcRequest::ResumeSession {
            request: request.into(),
            external_id,
        })
    }

    pub fn resume_history_session(
        &self,
        history_session_id: &str,
        request: SessionRequest,
    ) -> Result<String, HostError> {
        self.call_string(RpcRequest::ResumeHistorySession {
            history_session_id: history_session_id.to_owned(),
            request: request.into(),
        })
    }

    pub fn list_session_history(
        &self,
        workspace: Option<&str>,
    ) -> Result<Vec<SessionHistoryEntry>, HostError> {
        match self.call(RpcRequest::ListSessionHistory {
            workspace: workspace.map(str::to_owned),
        })? {
            RpcResponse::HistoryList { value } => Ok(value),
            other => Err(unexpected("history list", other)),
        }
    }

    pub fn save_session_transcript(&self, session_id: &str, json: &str) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SaveSessionTranscript {
            session_id: session_id.to_owned(),
            json: json.to_owned(),
        })
    }

    pub fn save_session_transcript_bounded(
        &self,
        session_id: &str,
        json: &str,
    ) -> Result<bool, HostError> {
        self.call_bool(RpcRequest::SaveSessionTranscriptBounded {
            session_id: session_id.to_owned(),
            json: json.to_owned(),
        })
    }

    pub fn load_session_transcript(&self, session_id: &str) -> Result<Option<String>, HostError> {
        self.call_opt_string(RpcRequest::LoadSessionTranscript {
            session_id: session_id.to_owned(),
        })
    }

    pub fn update_session_title(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<SessionHistoryEntry, HostError> {
        match self.call(RpcRequest::UpdateSessionTitle {
            session_id: session_id.to_owned(),
            title: title.to_owned(),
        })? {
            RpcResponse::HistoryEntry { value } => Ok(value),
            other => Err(unexpected("history entry", other)),
        }
    }

    pub fn submit_turn(&self, session_id: &str, text: String) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SubmitTurn {
            session_id: session_id.to_owned(),
            text,
        })
    }

    pub fn set_inherited_proxy_env(&self, env: BTreeMap<String, String>) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SetInheritedProxyEnv { env })
    }

    pub fn cancel_queued_turn(
        &self,
        session_id: &str,
        queued_id: u64,
    ) -> Result<Option<String>, HostError> {
        self.call_opt_string(RpcRequest::CancelQueuedTurn {
            session_id: session_id.to_owned(),
            queued_id,
        })
    }

    pub fn set_session_model(&self, session_id: &str, model_id: String) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SetSessionModel {
            session_id: session_id.to_owned(),
            model_id,
        })
    }

    pub fn set_session_thought_level(
        &self,
        session_id: &str,
        level_id: String,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SetSessionThoughtLevel {
            session_id: session_id.to_owned(),
            level_id,
        })
    }

    pub fn set_session_permission_mode(
        &self,
        session_id: &str,
        mode: ProtocolPermissionMode,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::SetSessionPermissionMode {
            session_id: session_id.to_owned(),
            mode,
        })
    }

    pub fn session_controls(&self, session_id: &str) -> Option<SessionControls> {
        match self.call(RpcRequest::SessionControls {
            session_id: session_id.to_owned(),
        }) {
            Ok(RpcResponse::Controls { value }) => value,
            _ => None,
        }
    }

    pub fn session_replayed_entries(&self, session_id: &str) -> Vec<ReplayedEntry> {
        match self.call(RpcRequest::SessionReplayedEntries {
            session_id: session_id.to_owned(),
        }) {
            Ok(RpcResponse::ReplayedEntries { value }) => value,
            _ => Vec::new(),
        }
    }

    pub fn cancel_turn(&self, session_id: &str) -> Result<(), HostError> {
        self.call_unit(RpcRequest::CancelTurn {
            session_id: session_id.to_owned(),
        })
    }

    pub fn decide_approval(
        &self,
        session_id: &str,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::DecideApproval {
            session_id: session_id.to_owned(),
            approval_id,
            decision,
        })
    }

    pub fn respond_user_input(
        &self,
        session_id: &str,
        id: UserInputId,
        response: UserInputResponse,
    ) -> Result<(), HostError> {
        self.call_unit(RpcRequest::RespondUserInput {
            session_id: session_id.to_owned(),
            id,
            response,
        })
    }

    pub fn pending_user_inputs(
        &self,
        session_id: &str,
    ) -> Result<Vec<UserInputRequest>, HostError> {
        match self.call(RpcRequest::PendingUserInputs {
            session_id: session_id.to_owned(),
        })? {
            RpcResponse::UserInputs { value } => Ok(value),
            other => Err(unexpected("user inputs", other)),
        }
    }

    pub fn subscribe_session_events_with_wake(
        &self,
        session_id: &str,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Option<(Vec<HostSessionEvent>, mpsc::Receiver<HostSessionEvent>)> {
        if self.detached.load(Ordering::Acquire) {
            return None;
        }
        let mut stream = connect_socket(&self.endpoint.socket_path).ok()?;
        let envelope = AuthEnvelope {
            token: self.endpoint.token.clone(),
            request: RpcRequest::SubscribeSessionEvents {
                session_id: session_id.to_owned(),
                client_id: Some(self.client_id.clone()),
            },
        };
        write_frame(&mut stream, &envelope, MAX_RPC_FRAME_BYTES, RPC_TIMEOUT).ok()?;
        let mut reader = BufReader::new(stream);
        let first = read_frame_buffered::<SubscribeFrame>(
            &mut reader,
            MAX_STREAM_FRAME_BYTES,
            Some(RPC_TIMEOUT),
        )
        .ok()??;
        let (sub_id, initial) = match first {
            SubscribeFrame::Initial { sub_id, events } => (sub_id, events),
            SubscribeFrame::NotFound | SubscribeFrame::Unauthorized | SubscribeFrame::Ended => {
                return None;
            }
            SubscribeFrame::Event { .. } => return None,
        };
        let handle_stream = Arc::new(reader.get_ref().try_clone().ok()?);
        let closed = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let thread_closed = closed.clone();
        let endpoint = self.endpoint.clone();
        let registry = self.subscriptions.clone();
        let reader_handle = thread::Builder::new()
            .name("anulus-daemon-sub".into())
            .spawn(move || {
                let mut should_unsubscribe = false;
                while !thread_closed.load(Ordering::Acquire) {
                    match read_frame_buffered::<SubscribeFrame>(
                        &mut reader,
                        MAX_STREAM_FRAME_BYTES,
                        None,
                    ) {
                        Ok(Some(SubscribeFrame::Event { event })) => {
                            if tx.send(event).is_err() {
                                should_unsubscribe = true;
                                break;
                            }
                            if let Some(wake) = &wake {
                                wake();
                            }
                        }
                        Ok(Some(SubscribeFrame::Ended)) | Ok(None) | Err(_) => break,
                        Ok(Some(
                            SubscribeFrame::Initial { .. }
                            | SubscribeFrame::NotFound
                            | SubscribeFrame::Unauthorized,
                        )) => break,
                    }
                }
                drop(tx);
                if let Some(wake) = &wake {
                    wake();
                }
                if should_unsubscribe && !thread_closed.load(Ordering::Acquire) {
                    let _ = rpc_call(
                        &endpoint,
                        RpcRequest::Unsubscribe { sub_id },
                        Duration::from_secs(2),
                    );
                }
                let mut guard = registry.lock().unwrap();
                guard.retain(|entry| entry.sub_id != sub_id);
            })
            .ok()?;
        let mut guard = self.subscriptions.lock().unwrap();
        guard.retain(|entry| entry.reader.as_ref().is_none_or(|h| !h.is_finished()));
        guard.push(ActiveSubscription {
            sub_id,
            stream: handle_stream,
            closed,
            reader: Some(reader_handle),
        });
        Some((initial, rx))
    }

    pub fn dismiss_exited_session(&self, session_id: &str) -> Result<(), HostError> {
        self.call_unit(RpcRequest::DismissExitedSession {
            session_id: session_id.to_owned(),
        })
    }

    pub fn dismiss_undelivered_receipt(&self, receipt_id: &str) -> Result<(), HostError> {
        self.call_unit(RpcRequest::DismissUndeliveredReceipt {
            receipt_id: receipt_id.to_owned(),
        })
    }

    pub fn confirm_dispatch(&self, job_id: &str, allow: bool) -> Result<Value, HostError> {
        match self.call(RpcRequest::ConfirmDispatch {
            job_id: job_id.to_owned(),
            allow,
        })? {
            RpcResponse::Json { value } => Ok(value),
            other => Err(unexpected("json", other)),
        }
    }

    pub fn session_protocol(&self, session_id: &str) -> Option<ProtocolSessionOverview> {
        match self.call(RpcRequest::SessionProtocol {
            session_id: session_id.to_owned(),
        }) {
            Ok(RpcResponse::SessionProtocol { value }) => value,
            _ => None,
        }
    }

    pub fn session_observability(&self, session_id: &str) -> Option<Observability> {
        match self.call(RpcRequest::SessionObservability {
            session_id: session_id.to_owned(),
        }) {
            Ok(RpcResponse::Observability { value }) => value,
            _ => None,
        }
    }

    pub fn kill_session(&self, session_id: &str) -> Result<(), HostError> {
        self.call_unit(RpcRequest::KillSession {
            session_id: session_id.to_owned(),
        })
    }
}

fn open_lease(endpoint: &EndpointInfo, client_id: &str) -> Result<UnixStream, HostError> {
    let mut stream = connect_socket(&endpoint.socket_path).map_err(HostError::operation)?;
    let envelope = AuthEnvelope {
        token: endpoint.token.clone(),
        request: RpcRequest::Lease {
            client_id: client_id.to_owned(),
        },
    };
    write_frame(&mut stream, &envelope, MAX_RPC_FRAME_BYTES, RPC_TIMEOUT)
        .map_err(HostError::operation)?;
    let peer = stream.try_clone().map_err(HostError::operation)?;
    let mut reader = BufReader::new(peer);
    match read_frame_buffered::<RpcResponse>(&mut reader, MAX_RPC_FRAME_BYTES, Some(RPC_TIMEOUT))
        .map_err(HostError::operation)?
    {
        Some(RpcResponse::Unit) => Ok(stream),
        Some(RpcResponse::Error { error }) => Err(error.into()),
        _ => Err(HostError::operation("unexpected daemon lease response")),
    }
}

fn spawn_daemon_process(
    config_path: &Path,
    data_dir: &Path,
    home_dir: &Path,
    options: &HostOptions,
) -> std::io::Result<SpawnedDaemon> {
    let mut command = Command::new(&options.mcp_program);
    command
        .arg("daemon")
        .arg("serve")
        .arg(config_path)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--home-dir")
        .arg(home_dir)
        .arg("--host-id")
        .arg(&options.host)
        .arg("--skills-root")
        .arg(&options.skills_root);
    if let Some(path_env) = &options.path_env {
        command.arg("--path-env").arg(path_env);
    }
    for key in IDENTITY_ENV {
        command.env_remove(key);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = command.spawn()?;
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    if let Some(mut pipe) = child.stderr.take() {
        let buffer = stderr.clone();
        let _ = thread::Builder::new()
            .name("anulus-daemon-stderr".into())
            .spawn(move || {
                let mut chunk = [0u8; 512];
                loop {
                    match pipe.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut captured = buffer.lock().unwrap();
                            if captured.len() < MAX_CAPTURED_STDERR_BYTES {
                                let remaining = MAX_CAPTURED_STDERR_BYTES - captured.len();
                                captured.extend_from_slice(&chunk[..n.min(remaining)]);
                            }
                        }
                    }
                }
                let _ = done_tx.send(());
            });
    } else {
        let _ = done_tx.send(());
    }
    Ok(SpawnedDaemon {
        child,
        stderr,
        stderr_done: done_rx,
    })
}

pub(super) fn unexpected(expected: &str, actual: RpcResponse) -> HostError {
    HostError::operation(format!(
        "unexpected daemon response: expected {expected}, got {:?}",
        std::mem::discriminant(&actual)
    ))
}
