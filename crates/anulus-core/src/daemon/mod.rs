//! Single-instance local shared host daemon discovery, locking, and lifecycle.

mod bridge;
mod client;
mod client_settings;
mod clients;
mod protocol;
pub(crate) mod remote_fs;
pub(crate) mod remote_jobs;
mod server;
mod server_dispatch;
mod tls;
mod transport;
pub(crate) mod wire_types;

pub use crate::orchestrator::{
    FederationOverview, PeerConnectionStatus, format_peer_session_id, parse_peer_session_id,
};
pub use bridge::{BridgeOptions, bridge_stdio};
pub use client::{DaemonClient, SessionEventSubscription};
pub use clients::{
    PairedClientInfo, PairingBundle, list_paired_clients, pair_client, revoke_paired_client,
};
pub use remote_fs::{
    MAX_REMOTE_DIR_ENTRIES, MAX_REMOTE_FILE_BYTES, RemoteDirEntry, RemoteDirListing,
    RemoteEntryKind, RemoteFileContent,
};
pub use remote_jobs::{
    MAX_BUNDLE_CHUNK_BYTES, MAX_BUNDLE_TOTAL_BYTES, MAX_EVIDENCE_TOTAL_BYTES, PeerGitCheck,
    PeerSummary, REMOTE_JOB_TTL_SECS, RemoteBundleChunk, RemoteBundleState, RemoteEvidenceFile,
    RemoteJobEvent, RemoteJobPhase, RemoteJobPoll, RemoteJobResult, RemoteJobSpec,
    RemoteJobStarted,
};
pub use server::{DaemonServeOptions, serve_daemon};
pub use transport::DaemonTransport;
pub use wire_types::{DaemonStatus, EndpointInfo, HostHello};

use crate::{
    orchestrator::HostError,
    paths::{OPEN_NOFOLLOW_NONBLOCK, current_uid, resolve_absolute},
};
pub(crate) use protocol::sha256_hex;
use protocol::{
    AuthEnvelope, MAX_RPC_FRAME_BYTES, PROTOCOL_VERSION, RPC_TIMEOUT, RpcRequest, RpcResponse,
    read_frame_buffered, write_frame,
};
use std::{
    ffi::OsStr,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;
pub const CAPABILITY_FEDERATION_OVERVIEW: &str = "federation_overview";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(5);
const STOP_POLL_DELAY: Duration = Duration::from_millis(15);

/// Compute the deterministic instance key for a `(config_path, data_dir)` pair.
pub fn instance_key(config_path: &Path, data_dir: &Path) -> io::Result<String> {
    let config = canonicalize_key_path(config_path)?;
    let data = canonicalize_key_path(data_dir)?;
    let mut input = Vec::with_capacity(
        config.as_os_str().as_encoded_bytes().len() + 1 + data.as_os_str().as_encoded_bytes().len(),
    );
    input.extend_from_slice(config.as_os_str().as_encoded_bytes());
    input.push(0);
    input.extend_from_slice(data.as_os_str().as_encoded_bytes());
    Ok(sha256_hex(&input)[..32].to_owned())
}

pub(crate) fn canonicalize_key_path(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    resolve_absolute(&absolute)
}

pub(crate) fn daemon_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon")
}

pub(crate) fn ensure_daemon_dir(data_dir: &Path) -> io::Result<PathBuf> {
    ensure_private_dir(data_dir)?;
    let dir = daemon_dir(data_dir);
    ensure_private_dir(&dir)?;
    Ok(dir)
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "daemon directory must be a real directory",
                ));
            }
            if (meta.mode() & 0o777) != 0o700 {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "daemon directory must be a real directory",
                ));
            }
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn daemon_lock_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("daemon-{key}.lock"))
}

pub(crate) fn autostart_lock_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("autostart-{key}.lock"))
}

pub(crate) fn endpoint_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("endpoint-{key}.json"))
}

pub(crate) fn open_lock_file(path: &Path) -> io::Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "daemon lock path must be a regular file",
        ));
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

pub(crate) fn write_endpoint(path: &Path, info: &EndpointInfo) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "endpoint needs a parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(&mut staged, info)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn read_endpoint(path: &Path) -> io::Result<Option<EndpointInfo>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 64 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid daemon endpoint file",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    let mut raw = String::new();
    file.take(64 * 1024 + 1).read_to_string(&mut raw)?;
    if raw.len() > 64 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon endpoint file too large",
        ));
    }
    let info: EndpointInfo = serde_json::from_str(&raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid daemon endpoint JSON"))?;
    if info.version != PROTOCOL_VERSION || info.token.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported daemon endpoint version",
        ));
    }
    Ok(Some(info))
}

pub(crate) fn short_socket_root() -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(runtime_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let path = PathBuf::from(runtime_dir);
        if path.is_absolute()
            && let Ok(meta) = fs::symlink_metadata(&path)
            && !meta.file_type().is_symlink()
            && meta.is_dir()
            && (meta.mode() & 0o777) == 0o700
            && current_uid().is_some_and(|uid| meta.uid() == uid)
            && path.as_os_str().as_encoded_bytes().len() + "/anulus-d-XXXXXX/h.sock".len()
                <= MAX_UNIX_SOCKET_PATH_BYTES
        {
            return path;
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = current_uid;
    PathBuf::from("/tmp")
}

pub(crate) fn remove_socket_and_temp_dir(socket_path: &Path) {
    let _ = fs::remove_file(socket_path);
    if socket_path.file_name() == Some(OsStr::new("h.sock"))
        && let Some(parent) = socket_path.parent()
        && parent
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("anulus-d-"))
        && fs::symlink_metadata(parent)
            .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
    {
        let _ = fs::remove_dir(parent);
    }
}

pub(crate) fn is_daemon_lock_free(lock_path: &Path) -> bool {
    match fs::symlink_metadata(lock_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Ok(_) => open_lock_file(lock_path)
            .and_then(|file| match file.try_lock() {
                Ok(()) => Ok(true),
                Err(fs::TryLockError::WouldBlock) => Ok(false),
                Err(fs::TryLockError::Error(error)) => Err(error),
            })
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// Remove a stale endpoint file and its socket/temp directory only while holding the daemon lock.
pub(crate) fn cleanup_stale_endpoint_if_unlocked(
    ep_path: &Path,
    lock_path: &Path,
    fallback_socket: Option<&Path>,
) -> bool {
    let Ok(lock) = open_lock_file(lock_path) else {
        return false;
    };
    if !matches!(lock.try_lock(), Ok(())) {
        return false;
    }
    let current_socket = read_endpoint(ep_path)
        .ok()
        .flatten()
        .map(|ep| ep.socket_path);
    let _ = fs::remove_file(ep_path);
    if let Some(socket) = current_socket.as_deref() {
        remove_socket_and_temp_dir(socket);
    }
    if let Some(fallback) = fallback_socket
        && current_socket.as_deref() != Some(fallback)
    {
        remove_socket_and_temp_dir(fallback);
    }
    drop(lock);
    true
}

pub(crate) fn connect_socket(path: &Path) -> io::Result<UnixStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(path) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) && path.exists() =>
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(remaining.min(CONNECT_RETRY_DELAY));
            }
            result => return result,
        }
    }
}

pub(crate) fn rpc_call(
    endpoint: &EndpointInfo,
    request: RpcRequest,
    timeout: Duration,
) -> Result<RpcResponse, HostError> {
    let transport = DaemonTransport::unix(endpoint.socket_path.clone(), endpoint.token.clone());
    rpc_call_transport(&transport, request, timeout)
}

pub(crate) fn rpc_call_transport(
    transport: &DaemonTransport,
    request: RpcRequest,
    timeout: Duration,
) -> Result<RpcResponse, HostError> {
    let (mut stream, _canceler) = transport.connect().map_err(HostError::operation)?;
    let _ = stream.set_read_timeout(Some(timeout));
    let envelope = AuthEnvelope {
        token: transport.token().to_owned(),
        request,
    };
    write_frame(&mut stream, &envelope, MAX_RPC_FRAME_BYTES, timeout)
        .map_err(HostError::operation)?;
    stream.finish_one_shot_write();
    let mut reader = BufReader::new(stream);
    let response =
        read_frame_buffered::<RpcResponse>(&mut reader, MAX_RPC_FRAME_BYTES, Some(timeout))
            .map_err(HostError::operation)?
            .ok_or_else(|| HostError::operation("daemon closed connection before replying"))?;
    Ok(response)
}

fn stopped_status(config_path: &Path, data_dir: &Path) -> DaemonStatus {
    DaemonStatus {
        running: false,
        pid: None,
        active_sessions: 0,
        running_work: false,
        connected_clients: 0,
        active_streams: 0,
        socket_path: None,
        config_path: canonicalize_key_path(config_path)
            .unwrap_or_else(|_| config_path.to_path_buf()),
        data_dir: canonicalize_key_path(data_dir).unwrap_or_else(|_| data_dir.to_path_buf()),
        host_id: None,
        tls_listen_addr: None,
        tls_cert_sha256: None,
    }
}

/// Query the live status of the shared host daemon for `(config_path, data_dir)`.
pub fn query_status(config_path: &Path, data_dir: &Path) -> io::Result<DaemonStatus> {
    let key = instance_key(config_path, data_dir)?;
    let dir = daemon_dir(data_dir);
    let ep_path = endpoint_path(&dir, &key);
    let lock_path = daemon_lock_path(&dir, &key);
    let Ok(Some(endpoint)) = read_endpoint(&ep_path) else {
        if ep_path.exists() {
            cleanup_stale_endpoint_if_unlocked(&ep_path, &lock_path, None);
        }
        return Ok(stopped_status(config_path, data_dir));
    };
    if cleanup_stale_endpoint_if_unlocked(&ep_path, &lock_path, Some(&endpoint.socket_path)) {
        return Ok(stopped_status(config_path, data_dir));
    }
    match rpc_call(&endpoint, RpcRequest::Status, RPC_TIMEOUT) {
        Ok(RpcResponse::Status { value }) => Ok(value),
        _ => {
            cleanup_stale_endpoint_if_unlocked(&ep_path, &lock_path, Some(&endpoint.socket_path));
            Ok(stopped_status(config_path, data_dir))
        }
    }
}

/// Gracefully stop the shared host daemon for `(config_path, data_dir)` if running.
/// Returns `Ok(true)` if a running daemon was stopped, or `Ok(false)` if already stopped.
pub fn stop_daemon(config_path: &Path, data_dir: &Path, timeout: Duration) -> io::Result<bool> {
    let key = instance_key(config_path, data_dir)?;
    let dir = daemon_dir(data_dir);
    let ep_path = endpoint_path(&dir, &key);
    let lock_path = daemon_lock_path(&dir, &key);
    let Some(endpoint) = read_endpoint(&ep_path)? else {
        return Ok(false);
    };
    if cleanup_stale_endpoint_if_unlocked(&ep_path, &lock_path, Some(&endpoint.socket_path)) {
        return Ok(false);
    }
    let sent_stop = match rpc_call(&endpoint, RpcRequest::Shutdown, RPC_TIMEOUT) {
        Ok(RpcResponse::Unit) => true,
        Ok(RpcResponse::Error { error }) => {
            return Err(io::Error::other(HostError::from(error).to_string()));
        }
        Ok(_) => return Err(io::Error::other("unexpected daemon shutdown response")),
        Err(_) => false,
    };
    if !sent_stop
        && cleanup_stale_endpoint_if_unlocked(&ep_path, &lock_path, Some(&endpoint.socket_path))
    {
        return Ok(false);
    }
    let deadline = Instant::now() + timeout;
    loop {
        let ep_gone = !ep_path.exists();
        let lock_free = is_daemon_lock_free(&lock_path);
        if ep_gone && lock_free {
            remove_socket_and_temp_dir(&endpoint.socket_path);
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for daemon to exit",
            ));
        }
        std::thread::sleep(STOP_POLL_DELAY);
    }
}
