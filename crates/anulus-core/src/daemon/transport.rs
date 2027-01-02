//! Pluggable daemon transport abstraction (`UnixSocket`, `SshBridge`, `Tls`).

use super::{connect_socket, tls};
use crate::{
    Config, PeerConfig, PeerTransport,
    bus::IDENTITY_ENV,
    orchestrator::HostError,
    paths::{OPEN_NOFOLLOW_NONBLOCK, expand_home, resolve_under},
};
use rustls::{ClientConfig, ClientConnection, ServerConnection, StreamOwned};
use std::{
    env,
    fs::OpenOptions,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SOCKET_TIMEOUT: Duration = Duration::from_secs(3600);
const MAX_TOKEN_FILE_BYTES: u64 = 4096;
const BRIDGE_TOKEN_SENTINEL: &str = "ssh-bridge";

/// Transport descriptor for connecting to a local or remote Anulus daemon.
#[derive(Clone)]
pub enum DaemonTransport {
    UnixSocket {
        socket_path: PathBuf,
        token: String,
    },
    SshBridge {
        program: PathBuf,
        args: Vec<String>,
        token: String,
    },
    Tls {
        address: String,
        cert_sha256: [u8; 32],
        token: String,
        tls_config: Arc<ClientConfig>,
    },
}

impl std::fmt::Debug for DaemonTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnixSocket { socket_path, .. } => formatter
                .debug_struct("UnixSocket")
                .field("socket_path", socket_path)
                .field("token", &"[redacted]")
                .finish(),
            Self::SshBridge { program, args, .. } => formatter
                .debug_struct("SshBridge")
                .field("program", program)
                .field("args", args)
                .finish(),
            Self::Tls { address, .. } => formatter
                .debug_struct("Tls")
                .field("address", address)
                .field("token", &"[redacted]")
                .finish(),
        }
    }
}

impl DaemonTransport {
    pub fn unix(socket_path: PathBuf, token: String) -> Self {
        Self::UnixSocket { socket_path, token }
    }

    /// Construct a bridge transport executing an arbitrary local bridge command (for tests or wrappers).
    pub fn local_bridge(program: PathBuf, args: Vec<String>) -> Self {
        Self::SshBridge {
            program,
            args,
            token: BRIDGE_TOKEN_SENTINEL.to_owned(),
        }
    }

    /// Resolve a configured `[peers.<id>]` entry into a concrete transport.
    pub fn from_peer(
        peer_id: &str,
        config: &Config,
        data_dir: Option<&Path>,
    ) -> Result<Self, HostError> {
        let peer = config
            .peers
            .get(peer_id)
            .ok_or_else(|| HostError::invalid(format!("unknown peer: {peer_id}")))?;
        match peer.transport {
            PeerTransport::Ssh => {
                let target = peer.ssh_target.as_deref().ok_or_else(|| {
                    HostError::invalid(format!("peers.{peer_id} missing ssh_target"))
                })?;
                if target.is_empty() || target.starts_with('-') {
                    return Err(HostError::invalid(format!(
                        "peers.{peer_id}.ssh_target is invalid"
                    )));
                }
                let mut args = vec!["-o".to_owned(), "BatchMode=yes".to_owned()];
                args.extend(peer.ssh_args.iter().cloned());
                args.push("--".to_owned());
                args.push(target.to_owned());
                args.push(build_remote_bridge_command(peer));
                Ok(Self::SshBridge {
                    program: PathBuf::from("ssh"),
                    args,
                    token: BRIDGE_TOKEN_SENTINEL.to_owned(),
                })
            }
            PeerTransport::Tls => {
                let address = peer
                    .address
                    .as_deref()
                    .ok_or_else(|| HostError::invalid(format!("peers.{peer_id} missing address")))?
                    .trim()
                    .to_owned();
                let raw_fp = peer.cert_sha256.as_deref().ok_or_else(|| {
                    HostError::invalid(format!("peers.{peer_id} missing cert_sha256"))
                })?;
                let cert_sha256 =
                    tls::parse_hex_fingerprint(raw_fp).map_err(HostError::invalid_io)?;
                let token = resolve_peer_token(config, peer, data_dir)?;
                let tls_config =
                    tls::build_pinned_client_config(cert_sha256).map_err(HostError::operation)?;
                Ok(Self::Tls {
                    address,
                    cert_sha256,
                    token,
                    tls_config,
                })
            }
        }
    }

    pub(crate) fn token(&self) -> &str {
        match self {
            Self::UnixSocket { token, .. }
            | Self::SshBridge { token, .. }
            | Self::Tls { token, .. } => token,
        }
    }

    pub(crate) fn connect(&self) -> io::Result<(DaemonStream, StreamCanceler)> {
        match self {
            Self::UnixSocket { socket_path, .. } => {
                let stream = connect_socket(socket_path)?;
                let cancel = StreamCanceler::Unix(stream.try_clone()?);
                Ok((DaemonStream::Unix(stream), cancel))
            }
            Self::SshBridge { program, args, .. } => {
                let mut command = Command::new(program);
                command
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                for key in IDENTITY_ENV {
                    command.env_remove(key);
                }
                let mut child = command.spawn()?;
                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| io::Error::other("missing bridge stdin pipe"))?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| io::Error::other("missing bridge stdout pipe"))?;
                let child = Arc::new(Mutex::new(Some(child)));
                let cancel = StreamCanceler::Child(child.clone());
                Ok((
                    DaemonStream::Stdio(StdioStream {
                        stdin: Some(stdin),
                        stdout,
                        child,
                    }),
                    cancel,
                ))
            }
            Self::Tls {
                address,
                tls_config,
                ..
            } => {
                let tcp = connect_tcp_with_timeout(address, CONNECT_TIMEOUT)?;
                let _ = tcp.set_nodelay(true);
                let _ = tcp.set_read_timeout(Some(CONNECT_TIMEOUT));
                let _ = tcp.set_write_timeout(Some(CONNECT_TIMEOUT));
                let server_name = tls::server_name_for_address(address)?;
                let mut conn = ClientConnection::new(tls_config.clone(), server_name)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                let mut tcp = tcp;
                conn.complete_io(&mut tcp)?;
                let cancel = StreamCanceler::Tcp(tcp.try_clone()?);
                let stream = StreamOwned::new(conn, tcp);
                Ok((DaemonStream::TlsClient(Box::new(stream)), cancel))
            }
        }
    }
}

trait InvalidIo {
    fn invalid_io(error: io::Error) -> Self;
}

impl InvalidIo for HostError {
    fn invalid_io(error: io::Error) -> Self {
        Self::invalid(error.to_string())
    }
}

fn connect_tcp_with_timeout(address: &str, timeout: Duration) -> io::Result<TcpStream> {
    let mut last_err = None;
    for sock in address.to_socket_addrs()? {
        match TcpStream::connect_timeout(&sock, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_err = Some(error),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "address resolved to no endpoints")
    }))
}

fn build_remote_bridge_command(peer: &PeerConfig) -> String {
    let remote_anulus = peer.remote_anulus.as_deref().unwrap_or("anulus");
    let mut parts = vec![
        shell_quote_remote_arg(remote_anulus),
        "daemon".to_owned(),
        "bridge".to_owned(),
    ];
    if let Some(remote_config) = &peer.remote_config {
        parts.push(shell_quote_remote_arg(remote_config));
    }
    if let Some(remote_data_dir) = &peer.remote_data_dir {
        parts.push("--data-dir".to_owned());
        parts.push(shell_quote_remote_arg(remote_data_dir));
    }
    parts.join(" ")
}

fn shell_quote_remote_arg(arg: &str) -> String {
    if let Some(suffix) = arg.strip_prefix("~/") {
        let escaped = suffix.replace('\'', "'\\''");
        return format!("\"$HOME\"/'{escaped}'");
    }
    let escaped = arg.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Resolve a TLS peer bearer token from `token_env` or `token_file` without ever storing secrets in config.toml.
pub(crate) fn resolve_peer_token(
    config: &Config,
    peer: &PeerConfig,
    data_dir: Option<&Path>,
) -> Result<String, HostError> {
    if let Some(env_name) = peer.token_env.as_deref()
        && let Ok(value) = env::var(env_name)
    {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_owned());
        }
    }
    let Some(raw_file) = peer.token_file.as_deref() else {
        return Err(HostError::invalid(
            "peer token environment variable is unset or empty and no token_file is configured",
        ));
    };
    let path = resolve_token_file_path(config, raw_file, data_dir)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(&path)
        .map_err(|error| HostError::invalid(format!("cannot open peer token file: {error}")))?;
    let meta = file.metadata().map_err(HostError::operation)?;
    if !meta.is_file() || meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err(HostError::invalid("invalid peer token file"));
    }
    let mut raw = String::new();
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(HostError::operation)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(HostError::invalid("peer token file is empty"));
    }
    Ok(trimmed.to_owned())
}

fn resolve_token_file_path(
    config: &Config,
    raw_file: &str,
    data_dir: Option<&Path>,
) -> Result<PathBuf, HostError> {
    let raw_path = Path::new(raw_file);
    if raw_path
        .components()
        .any(|part| part == Component::ParentDir)
    {
        return Err(HostError::invalid("peer token_file must not contain '..'"));
    }
    if raw_file.starts_with('~') {
        return expand_home(raw_file, config.home_dir())
            .map_err(|error| HostError::invalid(error.to_string()));
    }
    if raw_path.is_absolute() {
        return Ok(raw_path.to_path_buf());
    }
    let base = data_dir.ok_or_else(|| {
        HostError::invalid("relative peer token_file requires data_dir to be configured")
    })?;
    resolve_under(base, raw_path).map_err(|error| HostError::invalid(error.to_string()))
}

/// Out-of-band handle used to unblock a reader thread or terminate a bridge subprocess.
pub(crate) enum StreamCanceler {
    Unix(UnixStream),
    Tcp(TcpStream),
    Child(Arc<Mutex<Option<Child>>>),
}

impl StreamCanceler {
    pub(crate) fn cancel(&self) {
        match self {
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Tcp(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Child(child) => {
                if let Some(mut proc) = child.lock().unwrap().take() {
                    let _ = proc.kill();
                    let _ = proc.wait();
                }
            }
        }
    }
}

/// Child-process stdio stream used for SSH/local bridge connections.
pub(crate) struct StdioStream {
    stdin: Option<ChildStdin>,
    stdout: ChildStdout,
    child: Arc<Mutex<Option<Child>>>,
}

impl StdioStream {
    fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    fn canceler(&self) -> StreamCanceler {
        StreamCanceler::Child(self.child.clone())
    }
}

impl Drop for StdioStream {
    fn drop(&mut self) {
        drop(self.stdin.take());
        if let Some(mut proc) = self.child.lock().unwrap().take() {
            match proc.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = proc.kill();
                    let _ = proc.wait();
                }
            }
        }
    }
}

/// Unified synchronous stream over Unix Domain Socket, TLS 1.3 TCP, or bridge stdio pipes.
pub(crate) enum DaemonStream {
    Unix(UnixStream),
    TlsClient(Box<StreamOwned<ClientConnection, TcpStream>>),
    TlsServer(Box<StreamOwned<ServerConnection, TcpStream>>),
    Stdio(StdioStream),
}

impl DaemonStream {
    pub(crate) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let bounded = timeout.map(|duration| duration.min(MAX_SOCKET_TIMEOUT));
        let result = match self {
            Self::Unix(stream) => stream.set_read_timeout(bounded),
            Self::TlsClient(stream) => stream.sock.set_read_timeout(bounded),
            Self::TlsServer(stream) => stream.sock.set_read_timeout(bounded),
            Self::Stdio(_) => return Ok(()),
        };
        match result {
            Err(error)
                if error.kind() == io::ErrorKind::InvalidInput
                    && bounded.is_none_or(|duration| !duration.is_zero()) =>
            {
                Ok(())
            }
            other => other,
        }
    }

    pub(crate) fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let bounded = timeout.map(|duration| duration.min(MAX_SOCKET_TIMEOUT));
        let result = match self {
            Self::Unix(stream) => stream.set_write_timeout(bounded),
            Self::TlsClient(stream) => stream.sock.set_write_timeout(bounded),
            Self::TlsServer(stream) => stream.sock.set_write_timeout(bounded),
            Self::Stdio(_) => return Ok(()),
        };
        match result {
            Err(error)
                if error.kind() == io::ErrorKind::InvalidInput
                    && bounded.is_none_or(|duration| !duration.is_zero()) =>
            {
                Ok(())
            }
            other => other,
        }
    }

    pub(crate) fn shutdown(&mut self, how: Shutdown) -> io::Result<()> {
        match self {
            Self::Unix(stream) => stream.shutdown(how),
            Self::TlsClient(stream) => {
                if matches!(how, Shutdown::Write | Shutdown::Both) {
                    stream.conn.send_close_notify();
                    let _ = stream.conn.write_tls(&mut stream.sock);
                }
                stream.sock.shutdown(how)
            }
            Self::TlsServer(stream) => {
                if matches!(how, Shutdown::Write | Shutdown::Both) {
                    stream.conn.send_close_notify();
                    let _ = stream.conn.write_tls(&mut stream.sock);
                }
                stream.sock.shutdown(how)
            }
            Self::Stdio(stdio) => {
                match how {
                    Shutdown::Write => stdio.close_stdin(),
                    Shutdown::Read | Shutdown::Both => {
                        stdio.close_stdin();
                        stdio.canceler().cancel();
                    }
                }
                Ok(())
            }
        }
    }

    /// Run a blocking stdio read under a cancelable deadline watchdog (no-op for socket streams).
    pub(crate) fn arm_stdio_timeout(
        &self,
        timeout: Option<Duration>,
    ) -> Option<StdioDeadlineGuard> {
        let Self::Stdio(stdio) = self else {
            return None;
        };
        let duration = timeout?;
        let canceler = stdio.canceler();
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let timed_out = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_timed_out = timed_out.clone();
        let handle = thread::Builder::new()
            .name("anulus-stdio-timeout".into())
            .spawn(move || {
                let (lock, cv) = &*worker_state;
                let guard = lock.lock().unwrap();
                if !*guard {
                    let (guard, result) = cv.wait_timeout(guard, duration).unwrap();
                    if result.timed_out() && !*guard {
                        worker_timed_out.store(true, Ordering::Release);
                        canceler.cancel();
                    }
                }
            })
            .ok()?;
        Some(StdioDeadlineGuard {
            state,
            timed_out,
            handle: Some(handle),
        })
    }

    pub(crate) fn finish_one_shot_write(&mut self) {
        if let Self::Stdio(stdio) = self {
            stdio.close_stdin();
        }
    }

    /// Non-blockingly probe whether the remote peer has closed/reset the connection without
    /// writing any bytes to the stream. Restores blocking mode before returning.
    pub(crate) fn is_peer_closed_nonblocking(&mut self) -> bool {
        const MAX_PROBE_READS: usize = 16;
        match self {
            Self::Unix(stream) => {
                if stream.set_nonblocking(true).is_err() {
                    return true;
                }
                let mut closed = false;
                let mut buf = [0u8; 64];
                for _ in 0..MAX_PROBE_READS {
                    match stream.read(&mut buf) {
                        Ok(0) => {
                            closed = true;
                            break;
                        }
                        Ok(_) => continue,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            closed = true;
                            break;
                        }
                    }
                }
                let _ = stream.set_nonblocking(false);
                closed
            }
            Self::TlsServer(stream) => probe_tls_peer_closed(&mut stream.conn, &mut stream.sock),
            Self::TlsClient(stream) => probe_tls_peer_closed(&mut stream.conn, &mut stream.sock),
            Self::Stdio(_) => false,
        }
    }
}

fn probe_tls_peer_closed<C>(conn: &mut rustls::ConnectionCommon<C>, sock: &mut TcpStream) -> bool
where
    C: rustls::SideData,
{
    const MAX_PROBE_READS: usize = 16;
    if sock.set_nonblocking(true).is_err() {
        return true;
    }
    let mut closed = false;
    let mut discard = [0u8; 256];
    for _ in 0..MAX_PROBE_READS {
        match conn.read_tls(sock) {
            Ok(0) => {
                closed = true;
                break;
            }
            Ok(_) => match conn.process_new_packets() {
                Ok(io_state) => {
                    if io_state.peer_has_closed() {
                        closed = true;
                        break;
                    }
                    if io_state.plaintext_bytes_to_read() > 0 {
                        let _ = conn.reader().read(&mut discard);
                    }
                }
                Err(_) => {
                    closed = true;
                    break;
                }
            },
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                closed = true;
                break;
            }
        }
    }
    let _ = sock.set_nonblocking(false);
    closed
}

pub(crate) struct StdioDeadlineGuard {
    state: Arc<(Mutex<bool>, Condvar)>,
    timed_out: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl StdioDeadlineGuard {
    pub(crate) fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::Acquire)
    }
}

impl Drop for StdioDeadlineGuard {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        *lock.lock().unwrap() = true;
        cv.notify_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Read for DaemonStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buf),
            Self::TlsClient(stream) => stream.read(buf),
            Self::TlsServer(stream) => stream.read(buf),
            Self::Stdio(stdio) => stdio.stdout.read(buf),
        }
    }
}

impl Write for DaemonStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buf),
            Self::TlsClient(stream) => stream.write(buf),
            Self::TlsServer(stream) => stream.write(buf),
            Self::Stdio(stdio) => stdio
                .stdin
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "bridge stdin closed"))?
                .write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::TlsClient(stream) => stream.flush(),
            Self::TlsServer(stream) => stream.flush(),
            Self::Stdio(stdio) => match stdio.stdin.as_mut() {
                Some(stdin) => stdin.flush(),
                None => Ok(()),
            },
        }
    }
}
