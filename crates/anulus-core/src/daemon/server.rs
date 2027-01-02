//! Shared host daemon server loop, RPC dispatcher, and 0Hz event streamer.

use super::{
    MAX_UNIX_SOCKET_PATH_BYTES, canonicalize_key_path, clients, daemon_lock_path, endpoint_path,
    ensure_daemon_dir, instance_key, open_lock_file,
    protocol::{
        AuthEnvelope, MAX_RPC_FRAME_BYTES, MAX_STREAM_FRAME_BYTES, PROTOCOL_VERSION, RPC_TIMEOUT,
        RpcRequest, RpcResponse, SubscribeFrame, read_frame_buffered, write_frame,
    },
    server_dispatch::dispatch_request,
    short_socket_root, tls,
    transport::{DaemonStream, StreamCanceler},
    wire_types::{DaemonStatus, EndpointInfo, WireError},
    write_endpoint,
};
use crate::{
    AnulusHost,
    bus::random_hex,
    orchestrator::{HostError, HostOptions},
    paths::normalize_lexical_absolute,
};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufReader, Read},
    net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MAX_CONNECTIONS: usize = 128;
const IDLE_CHECK_INTERVAL: Duration = Duration::from_millis(100);
const PERSISTENT_RPC_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const SUBSCRIPTION_PEER_CHECK_INTERVAL: Duration = Duration::from_millis(50);

/// Options required to run the single-instance shared host daemon.
pub struct DaemonServeOptions {
    pub config_path: PathBuf,
    pub home_dir: PathBuf,
    pub config: crate::Config,
    pub options: HostOptions,
    pub idle_timeout: Duration,
}

pub(super) struct SubscriptionControl {
    client_id: Option<String>,
    pub(super) paired_client_id: Option<String>,
    canceler: StreamCanceler,
    state: Mutex<(bool, bool)>, // (dirty, closed)
    cv: Condvar,
}

impl SubscriptionControl {
    fn new(
        client_id: Option<String>,
        paired_client_id: Option<String>,
        canceler: StreamCanceler,
    ) -> Self {
        Self {
            client_id,
            paired_client_id,
            canceler,
            state: Mutex::new((false, false)),
            cv: Condvar::new(),
        }
    }

    fn wake(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.0 = true;
        self.cv.notify_all();
    }

    pub(super) fn close(&self) {
        let mut guard = self.state.lock().unwrap();
        guard.1 = true;
        self.cv.notify_all();
        drop(guard);
        self.canceler.cancel();
    }
}

#[derive(Clone, Copy)]
enum AuthKind {
    LocalUnix,
    Tls,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum AuthPrincipal {
    LocalAdmin,
    PairedPeer { client_id: String },
}

impl AuthPrincipal {
    pub(super) fn paired_client_id(&self) -> Option<&str> {
        match self {
            Self::LocalAdmin => None,
            Self::PairedPeer { client_id } => Some(client_id.as_str()),
        }
    }
}

struct ActiveLeaseEntry {
    client_id: String,
    paired_client_id: Option<String>,
    canceler: StreamCanceler,
}

struct ActiveRpcEntry {
    paired_client_id: Option<String>,
    canceler: StreamCanceler,
}

pub(super) struct DaemonInner {
    pub(super) accepting: bool,
    pub(super) stop_requested: bool,
    next_lease_id: u64,
    next_sub_id: u64,
    next_rpc_id: u64,
    active_leases: BTreeMap<u64, ActiveLeaseEntry>,
    active_rpc_streams: BTreeMap<u64, ActiveRpcEntry>,
    pub(super) subscriptions: BTreeMap<u64, Arc<SubscriptionControl>>,
}

impl DaemonInner {
    fn new() -> Self {
        Self {
            accepting: true,
            stop_requested: false,
            next_lease_id: 1,
            next_sub_id: 1,
            next_rpc_id: 1,
            active_leases: BTreeMap::new(),
            active_rpc_streams: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
        }
    }

    pub(super) fn release_client(&mut self, client_id: &str) {
        let lease_ids: Vec<u64> = self
            .active_leases
            .iter()
            .filter(|(_, entry)| entry.client_id == client_id)
            .map(|(id, _)| *id)
            .collect();
        for id in lease_ids {
            if let Some(entry) = self.active_leases.remove(&id) {
                entry.canceler.cancel();
            }
        }
        self.close_client_subscriptions(client_id);
    }

    fn close_client_subscriptions(&mut self, client_id: &str) {
        if self
            .active_leases
            .values()
            .any(|entry| entry.client_id == client_id)
        {
            return;
        }
        let matching: Vec<u64> = self
            .subscriptions
            .iter()
            .filter(|(_, sub)| sub.client_id.as_deref() == Some(client_id))
            .map(|(id, _)| *id)
            .collect();
        for id in matching {
            if let Some(sub) = self.subscriptions.remove(&id) {
                sub.close();
            }
        }
    }

    fn detach_paired_client(
        &mut self,
        paired_client_id: &str,
    ) -> (Vec<StreamCanceler>, Vec<Arc<SubscriptionControl>>) {
        let mut cancelers = Vec::new();
        let lease_ids: Vec<u64> = self
            .active_leases
            .iter()
            .filter(|(_, entry)| entry.paired_client_id.as_deref() == Some(paired_client_id))
            .map(|(id, _)| *id)
            .collect();
        for id in lease_ids {
            if let Some(entry) = self.active_leases.remove(&id) {
                cancelers.push(entry.canceler);
            }
        }
        let rpc_ids: Vec<u64> = self
            .active_rpc_streams
            .iter()
            .filter(|(_, entry)| entry.paired_client_id.as_deref() == Some(paired_client_id))
            .map(|(id, _)| *id)
            .collect();
        for id in rpc_ids {
            if let Some(entry) = self.active_rpc_streams.remove(&id) {
                cancelers.push(entry.canceler);
            }
        }
        let sub_ids: Vec<u64> = self
            .subscriptions
            .iter()
            .filter(|(_, sub)| sub.paired_client_id.as_deref() == Some(paired_client_id))
            .map(|(id, _)| *id)
            .collect();
        let mut subs = Vec::with_capacity(sub_ids.len());
        for id in sub_ids {
            if let Some(sub) = self.subscriptions.remove(&id) {
                subs.push(sub);
            }
        }
        (cancelers, subs)
    }
}

pub(super) struct SharedDaemon {
    pub(super) inner: Mutex<DaemonInner>,
    pub(super) cv: Condvar,
    pub(super) host: Arc<AnulusHost>,
    token: String,
    config_path: PathBuf,
    pub(super) logical_config_path: PathBuf,
    pub(super) data_dir: PathBuf,
    socket_path: PathBuf,
    host_id: String,
    tls_listen_addr: Option<String>,
    tls_cert_sha256: Option<String>,
}

impl SharedDaemon {
    fn verify_token(&self, candidate: &str) -> bool {
        bool::from(candidate.as_bytes().ct_eq(self.token.as_bytes()))
    }

    pub(super) fn is_idle(&self, inner: &DaemonInner) -> bool {
        inner.active_leases.is_empty()
            && !self.host.has_active_sessions()
            && !self.host.has_running_work()
            && !self.host.has_retained_abnormal_exits()
    }

    pub(super) fn tls_enabled(&self) -> bool {
        self.tls_listen_addr.is_some()
    }

    pub(super) fn pair_client_local(
        &self,
        label: &str,
    ) -> Result<clients::PairingBundle, HostError> {
        let listen = self.tls_listen_addr.clone().ok_or_else(|| {
            HostError::invalid(
                "host.network.listen is not configured and no TLS listener is running",
            )
        })?;
        clients::pair_client_with_identity(
            &self.data_dir,
            self.host_id.clone(),
            listen,
            self.tls_cert_sha256.clone(),
            label,
        )
        .map_err(|error| match error.kind() {
            io::ErrorKind::InvalidInput => HostError::invalid(error.to_string()),
            _ => HostError::operation(error),
        })
    }

    pub(super) fn list_paired_clients_local(
        &self,
    ) -> Result<Vec<clients::PairedClientInfo>, HostError> {
        clients::list_paired_clients(&self.data_dir).map_err(HostError::operation)
    }

    pub(super) fn revoke_paired_client_local(&self, client_id: &str) -> Result<bool, HostError> {
        let found = clients::revoke_paired_client_record(&self.data_dir, client_id)
            .map_err(HostError::operation)?;
        self.disconnect_paired_client(client_id);
        Ok(found)
    }

    pub(super) fn disconnect_paired_client(&self, paired_client_id: &str) {
        let (cancelers, subs) = {
            let mut inner = self.inner.lock().unwrap();
            let detached = inner.detach_paired_client(paired_client_id);
            self.cv.notify_all();
            detached
        };
        for sub in subs {
            sub.close();
        }
        for canceler in cancelers {
            canceler.cancel();
        }
    }

    pub(super) fn status(&self) -> DaemonStatus {
        let inner = self.inner.lock().unwrap();
        DaemonStatus {
            running: inner.accepting && !inner.stop_requested,
            pid: Some(std::process::id()),
            active_sessions: self.host.active_session_count(),
            running_work: self.host.has_running_work(),
            connected_clients: inner.active_leases.len(),
            active_streams: inner.subscriptions.len(),
            socket_path: Some(self.socket_path.clone()),
            config_path: self.config_path.clone(),
            data_dir: self.data_dir.clone(),
            host_id: Some(self.host_id.clone()),
            tls_listen_addr: self.tls_listen_addr.clone(),
            tls_cert_sha256: self.tls_cert_sha256.clone(),
        }
    }
}

struct BoundSocket {
    listener: UnixListener,
    path: PathBuf,
    temp_dir: Option<tempfile::TempDir>,
}

fn bind_daemon_socket(dir: &Path, key: &str) -> io::Result<BoundSocket> {
    let short = &key[..16];
    let direct = dir.join(format!("h-{short}.sock"));
    if direct.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        let _ = fs::remove_file(&direct);
        match UnixListener::bind(&direct) {
            Ok(listener) => {
                fs::set_permissions(&direct, fs::Permissions::from_mode(0o600))?;
                return Ok(BoundSocket {
                    listener,
                    path: direct,
                    temp_dir: None,
                });
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Unsupported
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::ReadOnlyFilesystem
                        | io::ErrorKind::InvalidInput
                ) =>
            {
                // Fall back to short_socket_root() when data_dir cannot host Unix sockets.
            }
            Err(error) => return Err(error),
        }
    }
    let root = short_socket_root();
    let temp_dir = tempfile::Builder::new()
        .prefix("anulus-d-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(root)?;
    let path = temp_dir.path().join("h.sock");
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(BoundSocket {
        listener,
        path,
        temp_dir: Some(temp_dir),
    })
}

/// Run the single-instance shared host daemon until explicitly stopped, signaled, or idle-expired.
pub fn serve_daemon(
    serve_options: DaemonServeOptions,
    should_stop: impl Fn() -> bool,
) -> Result<(), HostError> {
    let data_dir_raw = serve_options
        .options
        .data_dir
        .clone()
        .ok_or_else(|| HostError::invalid("shared daemon requires data_dir"))?;
    let logical_config_path = normalize_lexical_absolute(&serve_options.config_path)
        .map_err(|error| HostError::invalid(format!("config path: {error}")))?;
    let config_path = canonicalize_key_path(&serve_options.config_path)
        .map_err(|error| HostError::invalid(format!("config path: {error}")))?;
    let data_dir = canonicalize_key_path(&data_dir_raw)
        .map_err(|error| HostError::invalid(format!("data directory: {error}")))?;
    let dir = ensure_daemon_dir(&data_dir).map_err(HostError::operation)?;
    let key = instance_key(&config_path, &data_dir).map_err(HostError::operation)?;
    let lock_file = open_lock_file(&daemon_lock_path(&dir, &key)).map_err(HostError::operation)?;
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            return Err(HostError::operation(
                "shared daemon is already running for this configuration and data directory",
            ));
        }
        Err(fs::TryLockError::Error(error)) => return Err(HostError::operation(error)),
    }

    let host_id = serve_options
        .config
        .effective_host_id(&serve_options.options.host)
        .to_owned();
    let tls_setup = if serve_options.config.host_network.enabled {
        let listen_raw = serve_options
            .config
            .host_network
            .listen
            .as_deref()
            .ok_or_else(|| HostError::invalid("host.network.listen is required"))?;
        let listen_addr: SocketAddr = listen_raw
            .trim()
            .parse()
            .map_err(|error| HostError::invalid(format!("host.network.listen: {error}")))?;
        let identity = tls::load_or_create_server_identity(&dir, &host_id, Some(&listen_addr))
            .map_err(HostError::operation)?;
        let cert_sha256 = identity.cert_sha256.clone();
        let tls_config = tls::build_server_config(identity).map_err(HostError::operation)?;
        let tcp_listener = TcpListener::bind(listen_addr).map_err(HostError::operation)?;
        let bound_addr = tcp_listener.local_addr().map_err(HostError::operation)?;
        Some((tcp_listener, bound_addr, tls_config, cert_sha256))
    } else {
        None
    };

    let bound = bind_daemon_socket(&dir, &key).map_err(HostError::operation)?;
    let socket_path = bound.path.clone();
    let token = random_hex::<32>().map_err(HostError::operation)?;
    let ep_path = endpoint_path(&dir, &key);
    let tls_listen_addr = tls_setup.as_ref().map(|(_, addr, _, _)| addr.to_string());
    let tls_cert_sha256 = tls_setup.as_ref().map(|(_, _, _, fp)| fp.clone());
    let host = Arc::new(AnulusHost::new(
        serve_options.config,
        serve_options.options,
    )?);
    let shared = Arc::new(SharedDaemon {
        inner: Mutex::new(DaemonInner::new()),
        cv: Condvar::new(),
        host: host.clone(),
        token: token.clone(),
        config_path: config_path.clone(),
        logical_config_path,
        data_dir: data_dir.clone(),
        socket_path: socket_path.clone(),
        host_id: host_id.clone(),
        tls_listen_addr: tls_listen_addr.clone(),
        tls_cert_sha256: tls_cert_sha256.clone(),
    });

    let stopping = Arc::new(AtomicBool::new(false));
    let accept_stopping = stopping.clone();
    let accept_shared = shared.clone();
    let listener = bound.listener;
    let accept_handle = thread::Builder::new()
        .name("anulus-daemon-accept".into())
        .spawn(move || accept_loop(listener, accept_shared, accept_stopping))
        .map_err(HostError::operation)?;

    let tls_wake_addr = tls_setup.as_ref().map(|(_, addr, _, _)| *addr);
    let tls_accept_handle = if let Some((tcp_listener, _, tls_config, _)) = tls_setup {
        let tls_stopping = stopping.clone();
        let tls_shared = shared.clone();
        Some(
            thread::Builder::new()
                .name("anulus-daemon-tls".into())
                .spawn(move || tls_accept_loop(tcp_listener, tls_config, tls_shared, tls_stopping))
                .map_err(HostError::operation)?,
        )
    } else {
        None
    };

    let endpoint = EndpointInfo {
        version: PROTOCOL_VERSION,
        socket_path: socket_path.clone(),
        token,
        pid: std::process::id(),
        config_path,
        data_dir,
        host_id: Some(host_id),
        tls_listen_addr,
        tls_cert_sha256,
    };
    if let Err(error) = write_endpoint(&ep_path, &endpoint) {
        stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&socket_path);
        if let Some(addr) = tls_wake_addr {
            wake_tcp_listener(addr);
        }
        let _ = accept_handle.join();
        if let Some(handle) = tls_accept_handle {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&socket_path);
        drop(bound.temp_dir);
        drop(host);
        drop(lock_file);
        return Err(HostError::operation(error));
    }

    let mut idle_since: Option<Instant> = None;
    let idle_timeout = serve_options.idle_timeout;
    loop {
        if should_stop() {
            let mut inner = shared.inner.lock().unwrap();
            inner.accepting = false;
            inner.stop_requested = true;
            break;
        }
        shared.host.gc_remote_jobs();
        let inner = shared.inner.lock().unwrap();
        if inner.stop_requested {
            break;
        }
        if shared.is_idle(&inner) {
            let since = *idle_since.get_or_insert_with(Instant::now);
            let elapsed = since.elapsed();
            if elapsed >= idle_timeout {
                let mut inner = inner;
                inner.accepting = false;
                inner.stop_requested = true;
                break;
            }
            let wait_for = (idle_timeout - elapsed).min(IDLE_CHECK_INTERVAL);
            let _ = shared.cv.wait_timeout(inner, wait_for);
        } else {
            idle_since = None;
            let _ = shared.cv.wait_timeout(inner, IDLE_CHECK_INTERVAL);
        }
    }

    // Stop accepting and publish endpoint removal while still holding daemon-<key>.lock.
    stopping.store(true, Ordering::Release);
    let (subs, leases, rpc_streams) = {
        let mut inner = shared.inner.lock().unwrap();
        inner.accepting = false;
        inner.stop_requested = true;
        let subs: Vec<_> = std::mem::take(&mut inner.subscriptions)
            .into_values()
            .collect();
        let leases: Vec<_> = std::mem::take(&mut inner.active_leases)
            .into_values()
            .map(|entry| entry.canceler)
            .collect();
        let rpc_streams: Vec<_> = std::mem::take(&mut inner.active_rpc_streams)
            .into_values()
            .map(|entry| entry.canceler)
            .collect();
        (subs, leases, rpc_streams)
    };
    let _ = fs::remove_file(&ep_path);
    let _ = UnixStream::connect(&socket_path);
    if let Some(addr) = tls_wake_addr {
        wake_tcp_listener(addr);
    }
    host.invalidate_engine_catalog_probes();
    host.request_session_shutdown();
    for sub in subs {
        sub.close();
    }
    for lease in leases {
        lease.cancel();
    }
    for rpc_stream in rpc_streams {
        rpc_stream.cancel();
    }
    let _ = accept_handle.join();
    if let Some(handle) = tls_accept_handle {
        let _ = handle.join();
    }
    let _ = fs::remove_file(&socket_path);
    drop(bound.temp_dir);
    drop(shared);
    drop(host);
    drop(lock_file);
    Ok(())
}

fn wake_tcp_listener(addr: SocketAddr) {
    let connect_ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::from([127, 0, 0, 1]),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]),
        other => other,
    };
    let _ = TcpStream::connect_timeout(
        &SocketAddr::new(connect_ip, addr.port()),
        Duration::from_millis(200),
    );
}

fn accept_loop(listener: UnixListener, shared: Arc<SharedDaemon>, stopping: Arc<AtomicBool>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !stopping.load(Ordering::Acquire) {
        for worker in workers.extract_if(.., |worker| worker.is_finished()) {
            let _ = worker.join();
        }
        if workers.len() >= MAX_CONNECTIONS {
            thread::park_timeout(Duration::from_millis(20));
            continue;
        }
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                thread::park_timeout(Duration::from_millis(20));
                continue;
            }
        };
        if stopping.load(Ordering::Acquire) {
            let _ = stream.shutdown(Shutdown::Both);
            break;
        }
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let Ok(cancel_clone) = stream.try_clone() else {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        };
        let canceler = StreamCanceler::Unix(cancel_clone);
        let shared = shared.clone();
        if let Ok(worker) = thread::Builder::new()
            .name("anulus-daemon-conn".into())
            .spawn(move || {
                handle_connection(
                    DaemonStream::Unix(stream),
                    canceler,
                    shared,
                    AuthKind::LocalUnix,
                )
            })
        {
            workers.push(worker);
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn tls_accept_loop(
    listener: TcpListener,
    tls_config: Arc<ServerConfig>,
    shared: Arc<SharedDaemon>,
    stopping: Arc<AtomicBool>,
) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !stopping.load(Ordering::Acquire) {
        for worker in workers.extract_if(.., |worker| worker.is_finished()) {
            let _ = worker.join();
        }
        if workers.len() >= MAX_CONNECTIONS {
            thread::park_timeout(Duration::from_millis(20));
            continue;
        }
        let mut tcp = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                thread::park_timeout(Duration::from_millis(20));
                continue;
            }
        };
        if stopping.load(Ordering::Acquire) {
            let _ = tcp.shutdown(Shutdown::Both);
            break;
        }
        if tcp.set_nonblocking(false).is_err() {
            continue;
        }
        let _ = tcp.set_nodelay(true);
        let shared = shared.clone();
        let tls_config = tls_config.clone();
        if let Ok(worker) = thread::Builder::new()
            .name("anulus-daemon-tls-conn".into())
            .spawn(move || {
                let _ = tcp.set_read_timeout(Some(RPC_TIMEOUT));
                let _ = tcp.set_write_timeout(Some(RPC_TIMEOUT));
                let Ok(mut conn) = ServerConnection::new(tls_config) else {
                    let _ = tcp.shutdown(Shutdown::Both);
                    return;
                };
                if conn.complete_io(&mut tcp).is_err() {
                    let _ = tcp.shutdown(Shutdown::Both);
                    return;
                }
                let Ok(cancel_clone) = tcp.try_clone() else {
                    let _ = tcp.shutdown(Shutdown::Both);
                    return;
                };
                let canceler = StreamCanceler::Tcp(cancel_clone);
                let stream = DaemonStream::TlsServer(Box::new(StreamOwned::new(conn, tcp)));
                handle_connection(stream, canceler, shared, AuthKind::Tls);
            })
        {
            workers.push(worker);
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn authenticate_frame(
    shared: &SharedDaemon,
    auth_kind: AuthKind,
    token: &str,
) -> Option<AuthPrincipal> {
    match auth_kind {
        AuthKind::LocalUnix => shared
            .verify_token(token)
            .then_some(AuthPrincipal::LocalAdmin),
        // TLS connections only accept revocable paired client tokens, never the local Unix token.
        AuthKind::Tls => clients::verify_client_token(&shared.data_dir, token)
            .map(|client_id| AuthPrincipal::PairedPeer { client_id }),
    }
}

fn handle_connection(
    stream: DaemonStream,
    canceler: StreamCanceler,
    shared: Arc<SharedDaemon>,
    auth_kind: AuthKind,
) {
    let mut reader = BufReader::new(stream);
    let envelope = match read_frame_buffered::<AuthEnvelope>(
        &mut reader,
        MAX_RPC_FRAME_BYTES,
        Some(RPC_TIMEOUT),
    ) {
        Ok(Some(envelope)) => envelope,
        _ => {
            let _ = reader.into_inner().shutdown(Shutdown::Both);
            return;
        }
    };
    let Some(principal) = authenticate_frame(&shared, auth_kind, &envelope.token) else {
        let mut stream = reader.into_inner();
        match envelope.request {
            RpcRequest::SubscribeSessionEvents { .. } => {
                let _ = write_frame(
                    &mut stream,
                    &SubscribeFrame::Unauthorized,
                    MAX_STREAM_FRAME_BYTES,
                    RPC_TIMEOUT,
                );
            }
            _ => {
                let _ = write_frame(
                    &mut stream,
                    &RpcResponse::Error {
                        error: WireError::Unauthorized,
                    },
                    MAX_RPC_FRAME_BYTES,
                    RPC_TIMEOUT,
                );
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
        return;
    };

    match envelope.request {
        RpcRequest::Lease { client_id } => {
            handle_lease(reader, canceler, shared, principal, client_id)
        }
        RpcRequest::SubscribeSessionEvents {
            session_id,
            client_id,
        } => handle_subscription(
            reader.into_inner(),
            canceler,
            shared,
            principal,
            session_id,
            client_id,
        ),
        request => {
            handle_rpc_connection(reader, canceler, shared, auth_kind, principal, request);
        }
    }
}

fn handle_rpc_connection(
    mut reader: BufReader<DaemonStream>,
    canceler: StreamCanceler,
    shared: Arc<SharedDaemon>,
    auth_kind: AuthKind,
    principal: AuthPrincipal,
    mut current_request: RpcRequest,
) {
    let rpc_id = {
        let mut inner = shared.inner.lock().unwrap();
        if !inner.accepting || inner.stop_requested {
            drop(inner);
            let mut stream = reader.into_inner();
            let _ = write_frame(
                &mut stream,
                &RpcResponse::Error {
                    error: WireError::Operation {
                        message: "daemon shutting down".into(),
                    },
                },
                MAX_RPC_FRAME_BYTES,
                RPC_TIMEOUT,
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let id = inner.next_rpc_id;
        inner.next_rpc_id = inner.next_rpc_id.saturating_add(1);
        inner.active_rpc_streams.insert(
            id,
            ActiveRpcEntry {
                paired_client_id: principal.paired_client_id().map(str::to_owned),
                canceler,
            },
        );
        id
    };

    struct RpcStreamGuard {
        shared: Arc<SharedDaemon>,
        rpc_id: u64,
    }
    impl Drop for RpcStreamGuard {
        fn drop(&mut self) {
            self.shared
                .inner
                .lock()
                .unwrap()
                .active_rpc_streams
                .remove(&self.rpc_id);
        }
    }
    let _guard = RpcStreamGuard {
        shared: shared.clone(),
        rpc_id,
    };

    loop {
        let is_shutdown = matches!(
            current_request,
            RpcRequest::Shutdown | RpcRequest::ShutdownIfIdle { .. }
        );
        let response = dispatch_request(&shared, &principal, current_request);
        if write_frame(
            reader.get_mut(),
            &response,
            MAX_RPC_FRAME_BYTES,
            RPC_TIMEOUT,
        )
        .is_err()
        {
            break;
        }
        if is_shutdown && shared.inner.lock().unwrap().stop_requested {
            break;
        }
        let next_envelope = match read_frame_buffered::<AuthEnvelope>(
            &mut reader,
            MAX_RPC_FRAME_BYTES,
            Some(PERSISTENT_RPC_IDLE_TIMEOUT),
        ) {
            Ok(Some(envelope)) => envelope,
            Ok(None) | Err(_) => break,
        };
        if shared.inner.lock().unwrap().stop_requested {
            break;
        }
        if matches!(auth_kind, AuthKind::Tls) {
            let reauth = authenticate_frame(&shared, auth_kind, &next_envelope.token);
            if reauth.as_ref() != Some(&principal) {
                let _ = write_frame(
                    reader.get_mut(),
                    &RpcResponse::Error {
                        error: WireError::Unauthorized,
                    },
                    MAX_RPC_FRAME_BYTES,
                    RPC_TIMEOUT,
                );
                break;
            }
        }
        if matches!(
            next_envelope.request,
            RpcRequest::Lease { .. } | RpcRequest::SubscribeSessionEvents { .. }
        ) {
            let _ = write_frame(
                reader.get_mut(),
                &RpcResponse::Error {
                    error: WireError::Invalid {
                        message: "streaming request requires dedicated connection".into(),
                    },
                },
                MAX_RPC_FRAME_BYTES,
                RPC_TIMEOUT,
            );
            break;
        }
        current_request = next_envelope.request;
    }

    let _ = reader.into_inner().shutdown(Shutdown::Both);
}

fn handle_lease(
    mut reader: BufReader<DaemonStream>,
    canceler: StreamCanceler,
    shared: Arc<SharedDaemon>,
    principal: AuthPrincipal,
    client_id: String,
) {
    let paired_client_id = principal.paired_client_id().map(str::to_owned);
    let lease_id = {
        let mut inner = shared.inner.lock().unwrap();
        if !inner.accepting || inner.stop_requested {
            drop(inner);
            let mut stream = reader.into_inner();
            let _ = write_frame(
                &mut stream,
                &RpcResponse::Error {
                    error: WireError::Operation {
                        message: "daemon shutting down".into(),
                    },
                },
                MAX_RPC_FRAME_BYTES,
                RPC_TIMEOUT,
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let id = inner.next_lease_id;
        inner.next_lease_id = inner.next_lease_id.saturating_add(1);
        inner.active_leases.insert(
            id,
            ActiveLeaseEntry {
                client_id: client_id.clone(),
                paired_client_id,
                canceler,
            },
        );
        shared.cv.notify_all();
        id
    };
    if write_frame(
        reader.get_mut(),
        &RpcResponse::Unit,
        MAX_RPC_FRAME_BYTES,
        RPC_TIMEOUT,
    )
    .is_ok()
    {
        let _ = reader.get_ref().set_read_timeout(None);
        let mut buf = [0u8; 64];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    {
        let mut inner = shared.inner.lock().unwrap();
        inner.active_leases.remove(&lease_id);
        inner.close_client_subscriptions(&client_id);
        shared.cv.notify_all();
    }
    let _ = reader.into_inner().shutdown(Shutdown::Both);
}

fn handle_subscription(
    mut stream: DaemonStream,
    canceler: StreamCanceler,
    shared: Arc<SharedDaemon>,
    principal: AuthPrincipal,
    session_id: String,
    client_id: Option<String>,
) {
    let sub_id = {
        let mut inner = shared.inner.lock().unwrap();
        if !inner.accepting || inner.stop_requested {
            drop(inner);
            let _ = write_frame(
                &mut stream,
                &SubscribeFrame::Ended,
                MAX_STREAM_FRAME_BYTES,
                RPC_TIMEOUT,
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let id = inner.next_sub_id;
        inner.next_sub_id = inner.next_sub_id.saturating_add(1);
        id
    };
    let control = Arc::new(SubscriptionControl::new(
        client_id,
        principal.paired_client_id().map(str::to_owned),
        canceler,
    ));
    let wake_control = control.clone();
    let wake = Arc::new(move || wake_control.wake());
    let Some((initial, receiver)) = shared
        .host
        .subscribe_session_events_with_wake(&session_id, Some(wake))
    else {
        let _ = write_frame(
            &mut stream,
            &SubscribeFrame::NotFound,
            MAX_STREAM_FRAME_BYTES,
            RPC_TIMEOUT,
        );
        let _ = stream.shutdown(Shutdown::Both);
        return;
    };
    {
        let mut inner = shared.inner.lock().unwrap();
        if !inner.accepting || inner.stop_requested {
            drop(inner);
            let _ = write_frame(
                &mut stream,
                &SubscribeFrame::Ended,
                MAX_STREAM_FRAME_BYTES,
                RPC_TIMEOUT,
            );
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        inner.subscriptions.insert(sub_id, control.clone());
    }
    if write_frame(
        &mut stream,
        &SubscribeFrame::Initial {
            sub_id,
            events: initial,
        },
        MAX_STREAM_FRAME_BYTES,
        RPC_TIMEOUT,
    )
    .is_err()
    {
        shared.inner.lock().unwrap().subscriptions.remove(&sub_id);
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }

    let mut disconnected = false;
    loop {
        while let Ok(event) = receiver.try_recv() {
            if write_frame(
                &mut stream,
                &SubscribeFrame::Event { event },
                MAX_STREAM_FRAME_BYTES,
                RPC_TIMEOUT,
            )
            .is_err()
            {
                disconnected = true;
                break;
            }
        }
        if disconnected {
            break;
        }
        match receiver.try_recv() {
            Ok(event) => {
                if write_frame(
                    &mut stream,
                    &SubscribeFrame::Event { event },
                    MAX_STREAM_FRAME_BYTES,
                    RPC_TIMEOUT,
                )
                .is_err()
                {
                    break;
                }
                continue;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let _ = write_frame(
                    &mut stream,
                    &SubscribeFrame::Ended,
                    MAX_STREAM_FRAME_BYTES,
                    RPC_TIMEOUT,
                );
                break;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        let mut peer_closed = false;
        let closed = {
            let mut guard = control.state.lock().unwrap();
            loop {
                if guard.0 || guard.1 {
                    let closed = guard.1;
                    guard.0 = false;
                    break closed;
                }
                let (next, wait_res) = control
                    .cv
                    .wait_timeout(guard, SUBSCRIPTION_PEER_CHECK_INTERVAL)
                    .unwrap();
                guard = next;
                if guard.0 || guard.1 {
                    let closed = guard.1;
                    guard.0 = false;
                    break closed;
                }
                if wait_res.timed_out() {
                    drop(guard);
                    if stream.is_peer_closed_nonblocking() {
                        peer_closed = true;
                        break true;
                    }
                    guard = control.state.lock().unwrap();
                }
            }
        };
        if closed || peer_closed {
            break;
        }
    }
    {
        shared.inner.lock().unwrap().subscriptions.remove(&sub_id);
        shared.cv.notify_all();
    }
    let _ = stream.shutdown(Shutdown::Both);
}
