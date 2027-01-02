//! Remote client for the single-instance shared host daemon.

use super::{
    CAPABILITY_FEDERATION_OVERVIEW, autostart_lock_path, canonicalize_key_path,
    cleanup_stale_endpoint_if_unlocked, daemon_lock_path, endpoint_path, ensure_daemon_dir,
    instance_key, open_lock_file,
    protocol::{
        AuthEnvelope, MAX_RPC_FRAME_BYTES, MAX_STREAM_FRAME_BYTES, RPC_TIMEOUT, RpcRequest,
        RpcResponse, SubscribeFrame, encode_frame, read_frame_buffered, write_encoded_frame,
        write_frame,
    },
    read_endpoint, rpc_call_transport,
    transport::{DaemonStream, DaemonTransport, StreamCanceler},
    wire_types::{EndpointInfo, WireError},
};
use crate::{
    Config, FederationOverview, HostOverview, HostOverviewUpdate, HostSessionEvent,
    PendingDispatch, ProtocolPermissionMode, ProtocolSessionOverview, SessionHistoryEntry,
    SessionOpeningMeta, SessionOrigin,
    bus::{IDENTITY_ENV, random_hex},
    config::HostUiClosePolicy,
    engines::Observability,
    orchestrator::{HostError, HostOptions, SessionRequest, parse_peer_session_id},
    paths::normalize_lexical_absolute,
};
use anulus_agent::{
    ApprovalDecision, ApprovalId, EngineSessionId, ReplayedEntry, SessionControls, UserInputId,
    UserInputRequest, UserInputResponse,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, BufReader, Read},
    os::unix::process::CommandExt,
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

/// Callback that explicitly closes a single session event subscription stream.
pub type SubscriptionCloser = Arc<dyn Fn() + Send + Sync>;

/// Handle for a live session event subscription that supports explicit single-stream closure
/// (shutting down the underlying socket and waking/stopping any background reader thread).
pub struct SessionEventSubscription {
    pub initial: Vec<HostSessionEvent>,
    pub receiver: mpsc::Receiver<HostSessionEvent>,
    closer: Option<SubscriptionCloser>,
}

impl SessionEventSubscription {
    pub(crate) fn new(
        initial: Vec<HostSessionEvent>,
        receiver: mpsc::Receiver<HostSessionEvent>,
        closer: Option<SubscriptionCloser>,
    ) -> Self {
        Self {
            initial,
            receiver,
            closer,
        }
    }

    /// Explicitly close this subscription stream, shutting down any underlying transport
    /// connection so the reader thread terminates immediately.
    pub fn close(&self) {
        if let Some(closer) = &self.closer {
            closer();
        }
    }

    pub fn into_parts(
        self,
    ) -> (
        Vec<HostSessionEvent>,
        mpsc::Receiver<HostSessionEvent>,
        Option<SubscriptionCloser>,
    ) {
        (self.initial, self.receiver, self.closer)
    }
}

struct ActiveSubscription {
    sub_id: u64,
    canceler: Arc<StreamCanceler>,
    closed: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

struct SubscriptionRegistry {
    detached: bool,
    next_inflight_id: u64,
    inflight: BTreeMap<u64, Arc<StreamCanceler>>,
    active: BTreeMap<u64, ActiveSubscription>,
}

impl SubscriptionRegistry {
    fn new() -> Self {
        Self {
            detached: false,
            next_inflight_id: 1,
            inflight: BTreeMap::new(),
            active: BTreeMap::new(),
        }
    }
}

struct ActiveLease {
    _stream: BufReader<DaemonStream>,
    canceler: StreamCanceler,
}

struct PersistentRpcConn {
    reader: BufReader<DaemonStream>,
    canceler: Arc<StreamCanceler>,
}

impl Drop for PersistentRpcConn {
    fn drop(&mut self) {
        self.canceler.cancel();
    }
}

/// Transparent client handle connected to a local or remote shared host daemon.
pub struct DaemonClient {
    transport: DaemonTransport,
    peer_id: Option<String>,
    daemon_pid: u32,
    client_id: String,
    pub(super) home_dir: PathBuf,
    rpc_conn: Mutex<Option<PersistentRpcConn>>,
    inflight_rpc_cancelers: Mutex<BTreeMap<u64, Arc<StreamCanceler>>>,
    next_rpc_call_id: std::sync::atomic::AtomicU64,
    capabilities: Mutex<Option<BTreeSet<String>>>,
    lease: Mutex<Option<ActiveLease>>,
    subscriptions: Arc<Mutex<SubscriptionRegistry>>,
    #[cfg(test)]
    subscribe_handshake_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    pub(super) auto_stop_on_close: AtomicBool,
    detached: AtomicBool,
    cached_bus_address: Mutex<String>,
    pub(crate) stopping: Arc<AtomicBool>,
    pub(crate) shutdown_requested: Arc<AtomicBool>,
}

/// Ensure a local shared daemon is running for `(config_path, options.data_dir)` and return its
/// endpoint without holding a client lease.
pub(crate) fn ensure_running_endpoint(
    config_path: &Path,
    home_dir: &Path,
    _config: &Config,
    options: &HostOptions,
) -> Result<EndpointInfo, HostError> {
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

    let deadline = Instant::now() + AUTOSTART_WAIT_TIMEOUT;
    let mut child: Option<SpawnedDaemon> = None;

    let endpoint = loop {
        if let Ok(Some(endpoint)) = read_endpoint(&ep_path)
            && !cleanup_stale_endpoint_if_unlocked(
                &ep_path,
                &daemon_lock,
                Some(&endpoint.socket_path),
            )
        {
            let transport =
                DaemonTransport::unix(endpoint.socket_path.clone(), endpoint.token.clone());
            if matches!(
                rpc_call_transport(&transport, RpcRequest::Status, RPC_TIMEOUT),
                Ok(RpcResponse::Status { .. })
            ) {
                break endpoint;
            }
        }
        if let Some(spawned) = child.as_mut() {
            if let Some(status) = spawned.child.try_wait().map_err(HostError::operation)? {
                if let Ok(Some(endpoint)) = read_endpoint(&ep_path)
                    && !cleanup_stale_endpoint_if_unlocked(
                        &ep_path,
                        &daemon_lock,
                        Some(&endpoint.socket_path),
                    )
                {
                    let transport =
                        DaemonTransport::unix(endpoint.socket_path.clone(), endpoint.token.clone());
                    if matches!(
                        rpc_call_transport(&transport, RpcRequest::Status, RPC_TIMEOUT),
                        Ok(RpcResponse::Status { .. })
                    ) {
                        break endpoint;
                    }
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
    Ok(endpoint)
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

        let (endpoint, transport, lease) = loop {
            if let Ok(Some(endpoint)) = read_endpoint(&ep_path)
                && !cleanup_stale_endpoint_if_unlocked(
                    &ep_path,
                    &daemon_lock,
                    Some(&endpoint.socket_path),
                )
            {
                let transport =
                    DaemonTransport::unix(endpoint.socket_path.clone(), endpoint.token.clone());
                if let Ok(lease) = open_lease(&transport, &client_id) {
                    break (endpoint, transport, lease);
                }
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
                    {
                        let transport = DaemonTransport::unix(
                            endpoint.socket_path.clone(),
                            endpoint.token.clone(),
                        );
                        if let Ok(lease) = open_lease(&transport, &client_id) {
                            break (endpoint, transport, lease);
                        }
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

        let client = Arc::new(Self {
            transport,
            peer_id: None,
            daemon_pid: endpoint.pid,
            client_id,
            home_dir,
            rpc_conn: Mutex::new(None),
            inflight_rpc_cancelers: Mutex::new(BTreeMap::new()),
            next_rpc_call_id: std::sync::atomic::AtomicU64::new(1),
            capabilities: Mutex::new(None),
            lease: Mutex::new(Some(lease)),
            subscriptions: Arc::new(Mutex::new(SubscriptionRegistry::new())),
            #[cfg(test)]
            subscribe_handshake_hook: Mutex::new(None),
            auto_stop_on_close: AtomicBool::new(auto_stop_on_close),
            detached: AtomicBool::new(false),
            cached_bus_address: Mutex::new(String::new()),
            stopping,
            shutdown_requested,
        });
        let _ = client.bus_address();
        // Negotiate Hello capabilities once on attach; older v0.5.2 daemons do not implement
        // Hello and close the frame, which we cache as an empty capability set.
        if client.hello().is_err() {
            client.mark_legacy_capabilities();
        }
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

    /// Attach to an already-running local shared daemon without spawning one or acquiring a lease.
    /// Returns `Ok(None)` when no active daemon is running for `(config_path, options.data_dir)`.
    pub fn attach_existing(
        config_path: &Path,
        home_dir: &Path,
        options: &HostOptions,
        stopping: Arc<AtomicBool>,
        shutdown_requested: Arc<AtomicBool>,
    ) -> Result<Option<Arc<Self>>, HostError> {
        let Some(data_dir_raw) = options.data_dir.as_deref() else {
            return Ok(None);
        };
        let logical_config_path = normalize_lexical_absolute(config_path)
            .map_err(|error| HostError::invalid(format!("config path: {error}")))?;
        let home_dir = normalize_lexical_absolute(home_dir)
            .map_err(|error| HostError::invalid(format!("home directory: {error}")))?;
        let data_dir = canonicalize_key_path(data_dir_raw)
            .map_err(|error| HostError::invalid(format!("data directory: {error}")))?;
        let dir = super::daemon_dir(&data_dir);
        let key = instance_key(&logical_config_path, &data_dir).map_err(HostError::operation)?;
        let ep_path = endpoint_path(&dir, &key);
        let daemon_lock = daemon_lock_path(&dir, &key);
        let Ok(Some(endpoint)) = read_endpoint(&ep_path) else {
            return Ok(None);
        };
        if cleanup_stale_endpoint_if_unlocked(&ep_path, &daemon_lock, Some(&endpoint.socket_path)) {
            return Ok(None);
        }
        let transport = DaemonTransport::unix(endpoint.socket_path.clone(), endpoint.token.clone());
        let client_id = random_hex::<16>().map_err(HostError::operation)?;
        let client = Arc::new(Self {
            transport,
            peer_id: None,
            daemon_pid: endpoint.pid,
            client_id,
            home_dir,
            rpc_conn: Mutex::new(None),
            inflight_rpc_cancelers: Mutex::new(BTreeMap::new()),
            next_rpc_call_id: std::sync::atomic::AtomicU64::new(1),
            capabilities: Mutex::new(None),
            lease: Mutex::new(None),
            subscriptions: Arc::new(Mutex::new(SubscriptionRegistry::new())),
            #[cfg(test)]
            subscribe_handshake_hook: Mutex::new(None),
            auto_stop_on_close: AtomicBool::new(false),
            detached: AtomicBool::new(false),
            cached_bus_address: Mutex::new(String::new()),
            stopping,
            shutdown_requested,
        });
        if !matches!(
            client.call(RpcRequest::Status),
            Ok(RpcResponse::Status { .. })
        ) {
            client.detach();
            return Ok(None);
        }
        let _ = client.bus_address();
        if client.hello().is_err() {
            client.mark_legacy_capabilities();
        }
        Ok(Some(client))
    }

    /// Connect to a configured remote peer without acquiring a long-lived lease.
    pub fn connect_peer(
        peer_id: &str,
        config: &Config,
        data_dir: Option<&Path>,
    ) -> Result<Arc<Self>, HostError> {
        let transport = DaemonTransport::from_peer(peer_id, config, data_dir)?;
        Self::connect_transport(
            transport,
            config.home_dir().to_path_buf(),
            false,
            Some(peer_id.to_owned()),
        )
    }

    /// Attach to a configured remote peer with a live lease and verified `Hello` handshake.
    pub fn attach_peer(
        peer_id: &str,
        config: &Config,
        data_dir: Option<&Path>,
    ) -> Result<Arc<Self>, HostError> {
        let transport = DaemonTransport::from_peer(peer_id, config, data_dir)?;
        Self::connect_transport(
            transport,
            config.home_dir().to_path_buf(),
            true,
            Some(peer_id.to_owned()),
        )
    }

    /// Attach directly via an explicit `DaemonTransport` (for tests or custom bridge wrappers).
    pub fn attach_transport(
        transport: DaemonTransport,
        home_dir: PathBuf,
        with_lease: bool,
    ) -> Result<Arc<Self>, HostError> {
        Self::connect_transport(transport, home_dir, with_lease, None)
    }

    fn connect_transport(
        transport: DaemonTransport,
        home_dir: PathBuf,
        with_lease: bool,
        peer_id: Option<String>,
    ) -> Result<Arc<Self>, HostError> {
        let client_id = random_hex::<16>().map_err(HostError::operation)?;
        let lease = if with_lease {
            Some(open_lease(&transport, &client_id)?)
        } else {
            None
        };
        let client = Arc::new(Self {
            transport,
            peer_id,
            daemon_pid: 0,
            client_id,
            home_dir,
            rpc_conn: Mutex::new(None),
            inflight_rpc_cancelers: Mutex::new(BTreeMap::new()),
            next_rpc_call_id: std::sync::atomic::AtomicU64::new(1),
            capabilities: Mutex::new(None),
            lease: Mutex::new(lease),
            subscriptions: Arc::new(Mutex::new(SubscriptionRegistry::new())),
            #[cfg(test)]
            subscribe_handshake_hook: Mutex::new(None),
            auto_stop_on_close: AtomicBool::new(false),
            detached: AtomicBool::new(false),
            cached_bus_address: Mutex::new(String::new()),
            stopping: Arc::new(AtomicBool::new(false)),
            shutdown_requested: Arc::new(AtomicBool::new(false)),
        });
        // Verify connectivity, TLS fingerprint pin, token auth, and negotiated capabilities via Hello.
        if let Err(error) = client.hello() {
            client.detach();
            return Err(error);
        }
        Ok(client)
    }

    pub(super) fn cache_capabilities(&self, capabilities: &[String]) {
        *self.capabilities.lock().unwrap() = Some(capabilities.iter().cloned().collect());
    }

    fn mark_legacy_capabilities(&self) {
        *self.capabilities.lock().unwrap() = Some(BTreeSet::new());
    }

    /// Returns `Some(true)` if the peer advertised `capability` in `Hello`, `Some(false)` if
    /// negotiated without it (or attached to a legacy pre-`Hello` daemon), or `None` if not yet
    /// negotiated.
    pub fn has_capability(&self, capability: &str) -> Option<bool> {
        self.capabilities
            .lock()
            .unwrap()
            .as_ref()
            .map(|caps| caps.contains(capability))
    }

    pub fn daemon_pid(&self) -> u32 {
        self.daemon_pid
    }

    /// Returns `true` when attached to a remote peer over SSH bridge or TLS rather than a local
    /// shared daemon socket.
    pub fn is_remote_peer(&self) -> bool {
        self.peer_id.is_some()
    }

    /// Returns the configured peer ID when attached to a remote peer host.
    pub fn remote_peer_id(&self) -> Option<&str> {
        self.peer_id.as_deref()
    }

    pub fn bus_address(&self) -> String {
        if let Ok(RpcResponse::String { value }) = self.call(RpcRequest::BusAddress) {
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
        drop(self.rpc_conn.lock().unwrap().take());
        let inflight: Vec<_> = {
            let mut guard = self.inflight_rpc_cancelers.lock().unwrap();
            std::mem::take(&mut *guard).into_values().collect()
        };
        for canceler in inflight {
            canceler.cancel();
        }
        let (inflight_subs, subs): (Vec<Arc<StreamCanceler>>, Vec<ActiveSubscription>) = {
            let mut guard = self.subscriptions.lock().unwrap();
            guard.detached = true;
            (
                std::mem::take(&mut guard.inflight).into_values().collect(),
                std::mem::take(&mut guard.active).into_values().collect(),
            )
        };
        for canceler in inflight_subs {
            canceler.cancel();
        }
        let current_tid = thread::current().id();
        for mut sub in subs {
            sub.closed.store(true, Ordering::Release);
            sub.canceler.cancel();
            let _ = rpc_call_transport(
                &self.transport,
                RpcRequest::Unsubscribe { sub_id: sub.sub_id },
                Duration::from_secs(2),
            );
            if let Some(reader) = sub.reader.take()
                && reader.thread().id() != current_tid
            {
                let _ = reader.join();
            }
        }
        if let Some(lease) = self.lease.lock().unwrap().take() {
            lease.canceler.cancel();
            drop(lease);
        }
        if self.auto_stop_on_close.load(Ordering::Acquire) {
            let _ = rpc_call_transport(
                &self.transport,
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
        let is_shutdown = matches!(
            request,
            RpcRequest::Shutdown | RpcRequest::ShutdownIfIdle { .. }
        );
        let frame = encode_frame(
            &AuthEnvelope {
                token: self.transport.token().to_owned(),
                request,
            },
            MAX_RPC_FRAME_BYTES,
        )
        .map_err(HostError::operation)?;

        let mut cached = self.rpc_conn.lock().unwrap().take();
        for attempt in 0..2 {
            let was_cached = cached.is_some();
            let mut conn = match cached.take() {
                Some(conn) => conn,
                None => {
                    let (stream, canceler) =
                        self.transport.connect().map_err(HostError::operation)?;
                    PersistentRpcConn {
                        reader: BufReader::new(stream),
                        canceler: Arc::new(canceler),
                    }
                }
            };
            let call_id = self.next_rpc_call_id.fetch_add(1, Ordering::Relaxed);
            {
                let mut guard = self.inflight_rpc_cancelers.lock().unwrap();
                if self.detached.load(Ordering::Acquire) {
                    return Err(HostError::operation("daemon client detached"));
                }
                guard.insert(call_id, conn.canceler.clone());
            }
            let rpc_res = (|| -> io::Result<RpcResponse> {
                write_encoded_frame(conn.reader.get_mut(), &frame, timeout)?;
                read_frame_buffered::<RpcResponse>(
                    &mut conn.reader,
                    MAX_RPC_FRAME_BYTES,
                    Some(timeout),
                )?
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "daemon closed connection before replying",
                    )
                })
            })();
            self.inflight_rpc_cancelers.lock().unwrap().remove(&call_id);
            match rpc_res {
                Ok(response) => {
                    let keep_conn = !is_shutdown
                        && !self.detached.load(Ordering::Acquire)
                        && !matches!(
                            response,
                            RpcResponse::Error {
                                error: WireError::Unauthorized
                            }
                        );
                    if keep_conn {
                        let mut slot = self.rpc_conn.lock().unwrap();
                        if slot.is_none() && !self.detached.load(Ordering::Acquire) {
                            *slot = Some(conn);
                        }
                    }
                    if let RpcResponse::Error { error } = response {
                        return Err(error.into());
                    }
                    return Ok(response);
                }
                Err(error) => {
                    drop(conn);
                    if was_cached && attempt == 0 && !self.detached.load(Ordering::Acquire) {
                        continue;
                    }
                    return Err(HostError::operation(error));
                }
            }
        }
        unreachable!("persistent RPC loop runs at most two attempts")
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

    pub fn local_overview_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<HostOverviewUpdate, HostError> {
        self.local_overview_if_changed_with_timeout(since_revision, RPC_TIMEOUT)
    }

    pub(crate) fn local_overview_if_changed_with_timeout(
        &self,
        since_revision: Option<u64>,
        timeout: Duration,
    ) -> Result<HostOverviewUpdate, HostError> {
        match self.call_with_timeout(RpcRequest::LocalOverview { since_revision }, timeout) {
            Ok(RpcResponse::OverviewUpdate { value }) => Ok(value),
            Ok(other) => Err(unexpected("local overview update", other)),
            Err(local_error) => {
                // Gracefully fall back for older daemons that do not implement LocalOverview.
                let fallback_resp = self
                    .call_with_timeout(RpcRequest::OverviewIfChanged { since_revision }, timeout)
                    .map_err(|_| local_error)?;
                let mut update = match fallback_resp {
                    RpcResponse::OverviewUpdate { value } => value,
                    other => return Err(unexpected("overview update", other)),
                };
                if let Some(overview) = update.overview.as_mut() {
                    overview
                        .sessions
                        .retain(|session| parse_peer_session_id(&session.session_id).is_none());
                }
                Ok(update)
            }
        }
    }

    pub fn federation_overview(&self) -> Result<FederationOverview, HostError> {
        match self.has_capability(CAPABILITY_FEDERATION_OVERVIEW) {
            Some(false) => return Ok(FederationOverview::default()),
            Some(true) => {}
            None => {
                let hello = self.hello()?;
                if !hello
                    .capabilities
                    .iter()
                    .any(|cap| cap == CAPABILITY_FEDERATION_OVERVIEW)
                {
                    return Ok(FederationOverview::default());
                }
            }
        }
        match self.call(RpcRequest::FederationOverview)? {
            RpcResponse::FederationOverview { value } => Ok(value),
            other => Err(unexpected("federation overview", other)),
        }
    }

    pub fn open_session_on_peer(
        &self,
        peer_id: &str,
        request: SessionRequest,
    ) -> Result<String, HostError> {
        self.call_string(RpcRequest::OpenPeerSession {
            peer_id: peer_id.to_owned(),
            request: request.into(),
        })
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
        self.open_session_with_opening(request, None, None)
    }

    pub fn open_session_with_opening(
        &self,
        request: SessionRequest,
        opened_by: Option<SessionOrigin>,
        initial_draft: Option<String>,
    ) -> Result<String, HostError> {
        self.call_string(RpcRequest::OpenSession {
            request: request.into(),
            opened_by,
            initial_draft,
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
            local_only: false,
        })? {
            RpcResponse::HistoryList { value } => Ok(value),
            other => Err(unexpected("history list", other)),
        }
    }

    pub(crate) fn list_local_session_history_with_timeout(
        &self,
        workspace: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<SessionHistoryEntry>, HostError> {
        match self.call_with_timeout(
            RpcRequest::ListSessionHistory {
                workspace: workspace.map(str::to_owned),
                local_only: true,
            },
            timeout,
        )? {
            RpcResponse::HistoryList { value } => Ok(value),
            other => Err(unexpected("history list", other)),
        }
    }

    pub fn session_opening_meta(&self, session_id: &str) -> Option<SessionOpeningMeta> {
        match self.call(RpcRequest::SessionOpeningMeta {
            session_id: session_id.to_owned(),
        }) {
            Ok(RpcResponse::SessionOpeningMeta { value }) => value,
            _ => None,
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
        let sub = self.subscribe_session_events_handle(session_id, wake)?;
        Some((sub.initial, sub.receiver))
    }

    pub fn subscribe_session_events_handle(
        &self,
        session_id: &str,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Option<SessionEventSubscription> {
        {
            let guard = self.subscriptions.lock().unwrap();
            if guard.detached || self.detached.load(Ordering::Acquire) {
                return None;
            }
        }
        let (mut stream, canceler) = self.transport.connect().ok()?;
        let canceler = Arc::new(canceler);
        let inflight_id = {
            let mut guard = self.subscriptions.lock().unwrap();
            if guard.detached || self.detached.load(Ordering::Acquire) {
                drop(guard);
                canceler.cancel();
                return None;
            }
            let id = guard.next_inflight_id;
            guard.next_inflight_id = guard.next_inflight_id.saturating_add(1);
            guard.inflight.insert(id, canceler.clone());
            id
        };
        let handshake = (|| -> Option<(BufReader<DaemonStream>, u64, Vec<HostSessionEvent>)> {
            let envelope = AuthEnvelope {
                token: self.transport.token().to_owned(),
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
            match first {
                SubscribeFrame::Initial { sub_id, events } => Some((reader, sub_id, events)),
                SubscribeFrame::NotFound
                | SubscribeFrame::Unauthorized
                | SubscribeFrame::Ended
                | SubscribeFrame::Event { .. } => None,
            }
        })();
        let Some((mut reader, sub_id, initial)) = handshake else {
            self.subscriptions
                .lock()
                .unwrap()
                .inflight
                .remove(&inflight_id);
            canceler.cancel();
            return None;
        };
        #[cfg(test)]
        if let Some(hook) = self.subscribe_handshake_hook.lock().unwrap().clone() {
            hook();
        }
        let closed = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let thread_closed = closed.clone();
        let transport = self.transport.clone();
        let registry = self.subscriptions.clone();
        {
            let mut guard = self.subscriptions.lock().unwrap();
            guard.inflight.remove(&inflight_id);
            if guard.detached || self.detached.load(Ordering::Acquire) {
                drop(guard);
                canceler.cancel();
                drop(reader);
                let _ = rpc_call_transport(
                    &self.transport,
                    RpcRequest::Unsubscribe { sub_id },
                    Duration::from_millis(500),
                );
                return None;
            }
            guard
                .active
                .retain(|_, entry| entry.reader.as_ref().is_none_or(|h| !h.is_finished()));
            let Ok(reader_handle) = thread::Builder::new()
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
                        let _ = rpc_call_transport(
                            &transport,
                            RpcRequest::Unsubscribe { sub_id },
                            Duration::from_secs(2),
                        );
                    }
                    registry.lock().unwrap().active.remove(&sub_id);
                })
            else {
                drop(guard);
                canceler.cancel();
                let _ = rpc_call_transport(
                    &self.transport,
                    RpcRequest::Unsubscribe { sub_id },
                    Duration::from_millis(500),
                );
                return None;
            };
            guard.active.insert(
                sub_id,
                ActiveSubscription {
                    sub_id,
                    canceler: canceler.clone(),
                    closed: closed.clone(),
                    reader: Some(reader_handle),
                },
            );
        }
        let close_registry = self.subscriptions.clone();
        let close_transport = self.transport.clone();
        let closer: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let (removed, already_detached) = {
                let mut guard = close_registry.lock().unwrap();
                (guard.active.remove(&sub_id), guard.detached)
            };
            if let Some(mut sub) = removed {
                sub.closed.store(true, Ordering::Release);
                sub.canceler.cancel();
                if !already_detached {
                    let _ = rpc_call_transport(
                        &close_transport,
                        RpcRequest::Unsubscribe { sub_id: sub.sub_id },
                        Duration::from_secs(2),
                    );
                }
                if let Some(reader) = sub.reader.take()
                    && reader.thread().id() != thread::current().id()
                {
                    let _ = reader.join();
                }
            } else {
                // Ensure the socket is shut down even if already popped from active.
                closed.store(true, Ordering::Release);
                canceler.cancel();
            }
        });
        Some(SessionEventSubscription::new(initial, rx, Some(closer)))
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

fn open_lease(transport: &DaemonTransport, client_id: &str) -> Result<ActiveLease, HostError> {
    let (mut stream, canceler) = transport.connect().map_err(HostError::operation)?;
    let envelope = AuthEnvelope {
        token: transport.token().to_owned(),
        request: RpcRequest::Lease {
            client_id: client_id.to_owned(),
        },
    };
    write_frame(&mut stream, &envelope, MAX_RPC_FRAME_BYTES, RPC_TIMEOUT)
        .map_err(HostError::operation)?;
    let mut reader = BufReader::new(stream);
    match read_frame_buffered::<RpcResponse>(&mut reader, MAX_RPC_FRAME_BYTES, Some(RPC_TIMEOUT))
        .map_err(HostError::operation)?
    {
        Some(RpcResponse::Unit) => Ok(ActiveLease {
            _stream: reader,
            canceler,
        }),
        Some(RpcResponse::Error { error }) => {
            canceler.cancel();
            Err(error.into())
        }
        _ => {
            canceler.cancel();
            Err(HostError::operation("unexpected daemon lease response"))
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{
        protocol::{PROTOCOL_VERSION, RpcResponse, SubscribeFrame},
        wire_types::HostHello,
    };
    use std::{
        io::Read,
        os::unix::net::UnixListener,
        sync::{Barrier, atomic::AtomicBool},
    };

    #[test]
    fn subscribe_handshake_and_detach_race_leaves_no_orphan_reader_thread() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("mock.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let sub_socket_closed = Arc::new(AtomicBool::new(false));
        let server_stop = stop_server.clone();
        let server_closed = sub_socket_closed.clone();

        let server = thread::spawn(move || {
            let mut conns = Vec::new();
            let _ = listener.set_nonblocking(true);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !server_stop.load(Ordering::Acquire) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let closed_flag = server_closed.clone();
                        conns.push(thread::spawn(move || {
                            let mut reader = BufReader::new(DaemonStream::Unix(stream));
                            while let Ok(Some(env)) = read_frame_buffered::<AuthEnvelope>(
                                &mut reader,
                                MAX_RPC_FRAME_BYTES,
                                Some(Duration::from_secs(2)),
                            ) {
                                match env.request {
                                    RpcRequest::Hello => {
                                        let _ = write_frame(
                                            reader.get_mut(),
                                            &RpcResponse::Hello {
                                                value: HostHello {
                                                    protocol_version: PROTOCOL_VERSION,
                                                    app_version: "0.5.2".into(),
                                                    host_id: "mock".into(),
                                                    os: std::env::consts::OS.into(),
                                                    arch: std::env::consts::ARCH.into(),
                                                    capabilities: Vec::new(),
                                                    workspaces: Vec::new(),
                                                    repos: Vec::new(),
                                                },
                                            },
                                            MAX_RPC_FRAME_BYTES,
                                            RPC_TIMEOUT,
                                        );
                                    }
                                    RpcRequest::SubscribeSessionEvents { .. } => {
                                        let _ = write_frame(
                                            reader.get_mut(),
                                            &SubscribeFrame::Initial {
                                                sub_id: 7,
                                                events: Vec::new(),
                                            },
                                            MAX_STREAM_FRAME_BYTES,
                                            RPC_TIMEOUT,
                                        );
                                        // Wait until client closes the subscription socket.
                                        let mut buf = [0u8; 16];
                                        let _ = reader
                                            .get_mut()
                                            .set_read_timeout(Some(Duration::from_secs(3)));
                                        let _ = reader.read(&mut buf);
                                        closed_flag.store(true, Ordering::Release);
                                        return;
                                    }
                                    RpcRequest::Unsubscribe { .. } => {
                                        let _ = write_frame(
                                            reader.get_mut(),
                                            &RpcResponse::Unit,
                                            MAX_RPC_FRAME_BYTES,
                                            RPC_TIMEOUT,
                                        );
                                        return;
                                    }
                                    _ => return,
                                }
                            }
                        }));
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for h in conns {
                let _ = h.join();
            }
        });

        let transport = DaemonTransport::unix(sock_path, "test-token".into());
        let client = DaemonClient::attach_transport(transport, dir.path().to_path_buf(), false)
            .expect("attach mock transport");

        let entered_hook = Arc::new(Barrier::new(2));
        let release_hook = Arc::new(Barrier::new(2));
        let hook_enter = entered_hook.clone();
        let hook_release = release_hook.clone();
        *client.subscribe_handshake_hook.lock().unwrap() = Some(Arc::new(move || {
            hook_enter.wait();
            hook_release.wait();
        }));

        let sub_client = client.clone();
        let sub_thread =
            thread::spawn(move || sub_client.subscribe_session_events_handle("sess_race", None));

        // Wait until subscribe_session_events_handle has finished Initial handshake and is
        // paused right before registering in SubscriptionRegistry.
        entered_hook.wait();
        // Concurrently detach the client!
        client.detach();
        // Let subscribe thread proceed into the critical section.
        release_hook.wait();

        let sub_result = sub_thread.join().unwrap();
        assert!(
            sub_result.is_none(),
            "subscription completing after detach must be rejected without spawning a reader"
        );
        {
            let reg = client.subscriptions.lock().unwrap();
            assert!(reg.detached);
            assert!(reg.inflight.is_empty());
            assert!(reg.active.is_empty());
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while !sub_socket_closed.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            sub_socket_closed.load(Ordering::Acquire),
            "rejected post-detach subscription must immediately close its socket"
        );

        stop_server.store(true, Ordering::Release);
        server.join().unwrap();
    }
}
