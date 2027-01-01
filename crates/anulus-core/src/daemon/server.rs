//! Shared host daemon server loop, RPC dispatcher, and 0Hz event streamer.

use super::{
    MAX_UNIX_SOCKET_PATH_BYTES, canonicalize_key_path, daemon_lock_path, endpoint_path,
    ensure_daemon_dir, instance_key, open_lock_file,
    protocol::{
        AuthEnvelope, MAX_RPC_FRAME_BYTES, MAX_STREAM_FRAME_BYTES, PROTOCOL_VERSION, RPC_TIMEOUT,
        RpcRequest, RpcResponse, SubscribeFrame, read_frame_buffered, write_frame,
    },
    server_dispatch::dispatch_request,
    short_socket_root,
    wire_types::{DaemonStatus, EndpointInfo, WireError},
    write_endpoint,
};
use crate::{
    AnulusHost,
    bus::random_hex,
    orchestrator::{HostError, HostOptions},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufReader, Read},
    net::Shutdown,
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
    state: Mutex<(bool, bool)>, // (dirty, closed)
    cv: Condvar,
}

impl SubscriptionControl {
    fn new(client_id: Option<String>) -> Self {
        Self {
            client_id,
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
    }
}

pub(super) struct DaemonInner {
    pub(super) accepting: bool,
    pub(super) stop_requested: bool,
    next_lease_id: u64,
    next_sub_id: u64,
    active_leases: BTreeMap<u64, String>,
    lease_streams: BTreeMap<u64, Arc<UnixStream>>,
    pub(super) subscriptions: BTreeMap<u64, Arc<SubscriptionControl>>,
}

impl DaemonInner {
    fn new() -> Self {
        Self {
            accepting: true,
            stop_requested: false,
            next_lease_id: 1,
            next_sub_id: 1,
            active_leases: BTreeMap::new(),
            lease_streams: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
        }
    }

    pub(super) fn release_client(&mut self, client_id: &str) {
        let lease_ids: Vec<u64> = self
            .active_leases
            .iter()
            .filter(|(_, active)| active.as_str() == client_id)
            .map(|(id, _)| *id)
            .collect();
        for id in lease_ids {
            self.active_leases.remove(&id);
            if let Some(stream) = self.lease_streams.remove(&id) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
        self.close_client_subscriptions(client_id);
    }

    fn close_client_subscriptions(&mut self, client_id: &str) {
        if self
            .active_leases
            .values()
            .any(|active| active == client_id)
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
}

pub(super) struct SharedDaemon {
    pub(super) inner: Mutex<DaemonInner>,
    pub(super) cv: Condvar,
    pub(super) host: Arc<AnulusHost>,
    token: String,
    config_path: PathBuf,
    data_dir: PathBuf,
    socket_path: PathBuf,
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

    pub(super) fn status(&self) -> DaemonStatus {
        let inner = self.inner.lock().unwrap();
        DaemonStatus {
            running: inner.accepting && !inner.stop_requested,
            pid: Some(std::process::id()),
            active_sessions: self.host.active_session_count(),
            running_work: self.host.has_running_work(),
            connected_clients: inner.active_leases.len(),
            socket_path: Some(self.socket_path.clone()),
            config_path: self.config_path.clone(),
            data_dir: self.data_dir.clone(),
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

    let bound = bind_daemon_socket(&dir, &key).map_err(HostError::operation)?;
    let socket_path = bound.path.clone();
    let token = random_hex::<32>().map_err(HostError::operation)?;
    let ep_path = endpoint_path(&dir, &key);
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
        data_dir: data_dir.clone(),
        socket_path: socket_path.clone(),
    });

    let stopping = Arc::new(AtomicBool::new(false));
    let accept_stopping = stopping.clone();
    let accept_shared = shared.clone();
    let listener = bound.listener;
    let accept_handle = thread::Builder::new()
        .name("anulus-daemon-accept".into())
        .spawn(move || accept_loop(listener, accept_shared, accept_stopping))
        .map_err(HostError::operation)?;

    let endpoint = EndpointInfo {
        version: PROTOCOL_VERSION,
        socket_path: socket_path.clone(),
        token,
        pid: std::process::id(),
        config_path,
        data_dir,
    };
    if let Err(error) = write_endpoint(&ep_path, &endpoint) {
        stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&socket_path);
        let _ = accept_handle.join();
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
    let (subs, leases) = {
        let mut inner = shared.inner.lock().unwrap();
        inner.accepting = false;
        inner.stop_requested = true;
        let subs: Vec<_> = std::mem::take(&mut inner.subscriptions)
            .into_values()
            .collect();
        let leases: Vec<_> = std::mem::take(&mut inner.lease_streams)
            .into_values()
            .collect();
        (subs, leases)
    };
    let _ = fs::remove_file(&ep_path);
    let _ = UnixStream::connect(&socket_path);
    host.invalidate_engine_catalog_probes();
    host.request_session_shutdown();
    for sub in subs {
        sub.close();
    }
    for lease in leases {
        let _ = lease.shutdown(Shutdown::Both);
    }
    let _ = accept_handle.join();
    let _ = fs::remove_file(&socket_path);
    drop(bound.temp_dir);
    drop(shared);
    drop(host);
    drop(lock_file);
    Ok(())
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
        let shared = shared.clone();
        if let Ok(worker) = thread::Builder::new()
            .name("anulus-daemon-conn".into())
            .spawn(move || handle_connection(stream, shared))
        {
            workers.push(worker);
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

fn handle_connection(mut stream: UnixStream, shared: Arc<SharedDaemon>) {
    let peer = match stream.try_clone() {
        Ok(peer) => peer,
        Err(_) => return,
    };
    let mut reader = BufReader::new(peer);
    let envelope = match read_frame_buffered::<AuthEnvelope>(
        &mut reader,
        MAX_RPC_FRAME_BYTES,
        Some(RPC_TIMEOUT),
    ) {
        Ok(Some(envelope)) => envelope,
        _ => {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    if !shared.verify_token(&envelope.token) {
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
    }

    match envelope.request {
        RpcRequest::Lease { client_id } => handle_lease(stream, reader, shared, client_id),
        RpcRequest::SubscribeSessionEvents {
            session_id,
            client_id,
        } => handle_subscription(stream, shared, session_id, client_id),
        request => {
            let response = dispatch_request(&shared, request);
            let _ = write_frame(&mut stream, &response, MAX_RPC_FRAME_BYTES, RPC_TIMEOUT);
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn handle_lease(
    mut stream: UnixStream,
    mut reader: BufReader<UnixStream>,
    shared: Arc<SharedDaemon>,
    client_id: String,
) {
    let lease_stream = match stream.try_clone() {
        Ok(clone) => Arc::new(clone),
        Err(_) => return,
    };
    let lease_id = {
        let mut inner = shared.inner.lock().unwrap();
        if !inner.accepting || inner.stop_requested {
            drop(inner);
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
        inner.active_leases.insert(id, client_id.clone());
        inner.lease_streams.insert(id, lease_stream);
        shared.cv.notify_all();
        id
    };
    if write_frame(
        &mut stream,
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
        inner.lease_streams.remove(&lease_id);
        inner.close_client_subscriptions(&client_id);
        shared.cv.notify_all();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn handle_subscription(
    mut stream: UnixStream,
    shared: Arc<SharedDaemon>,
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
    let control = Arc::new(SubscriptionControl::new(client_id));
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
        let mut guard = control.state.lock().unwrap();
        while !guard.0 && !guard.1 {
            guard = control.cv.wait(guard).unwrap();
        }
        let closed = guard.1;
        guard.0 = false;
        drop(guard);
        if closed {
            break;
        }
    }
    shared.inner.lock().unwrap().subscriptions.remove(&sub_id);
    let _ = stream.shutdown(Shutdown::Both);
}
