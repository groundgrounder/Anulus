//! Newline-framed local IPC for the engine MCP bridge.

pub mod schema;

use crate::{ErrorCode, GuardrailError, Role, guardrails::Tool};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

pub(crate) const LIMIT: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const DISPATCH_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_SOCKET_TIMEOUT: Duration = Duration::from_secs(3600);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_millis(5);
const MAX_CONNECTIONS: usize = 32;
pub const IDENTITY_ENV: [&str; 5] = [
    "ANULUS_BUS_ADDR",
    "ANULUS_SESSION_ID",
    "ANULUS_ROLE",
    "ANULUS_WORKSPACE",
    "ANULUS_SESSION_TOKEN",
];

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    token: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Identity {
    pub session_id: String,
    pub role: Role,
    pub workspace: String,
}

impl Credentials {
    pub fn from_env() -> Self {
        Self {
            session_id: env::var("ANULUS_SESSION_ID").unwrap_or_default(),
            role: env::var("ANULUS_ROLE").unwrap_or_default(),
            workspace: env::var("ANULUS_WORKSPACE").unwrap_or_default(),
            token: env::var("ANULUS_SESSION_TOKEN").unwrap_or_default(),
        }
    }

    pub(crate) fn issue(session_id: &str, role: Role, workspace: &str) -> io::Result<Self> {
        Ok(Self {
            session_id: session_id.into(),
            role: role.to_string(),
            workspace: workspace.into(),
            token: random_hex::<32>()?,
        })
    }

    pub(crate) fn environment(&self, address: &str) -> BTreeMap<String, String> {
        IDENTITY_ENV
            .into_iter()
            .zip([
                address.to_owned(),
                self.session_id.clone(),
                self.role.clone(),
                self.workspace.clone(),
                self.token.clone(),
            ])
            .map(|(key, value)| (key.into(), value))
            .collect()
    }

    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    fn authenticate(&self, registered: &Self) -> Option<Identity> {
        let equal = self.token.as_bytes().ct_eq(registered.token.as_bytes())
            & self.role.as_bytes().ct_eq(registered.role.as_bytes())
            & self
                .workspace
                .as_bytes()
                .ct_eq(registered.workspace.as_bytes())
            & self
                .session_id
                .as_bytes()
                .ct_eq(registered.session_id.as_bytes());
        bool::from(equal).then(|| Identity {
            session_id: registered.session_id.clone(),
            role: registered.role.parse().expect("registered role"),
            workspace: registered.workspace.clone(),
        })
    }
}

pub(crate) fn random_hex<const N: usize>() -> io::Result<String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("OS randomness unavailable"))?;
    let hex = b"0123456789abcdef";
    let mut output = String::with_capacity(N * 2);
    for byte in bytes {
        output.push(hex[usize::from(byte >> 4)] as char);
        output.push(hex[usize::from(byte & 15)] as char);
    }
    Ok(output)
}

#[derive(Serialize, Deserialize)]
struct Request {
    #[serde(flatten)]
    credentials: Credentials,
    tool: Tool,
    arguments: Value,
}

pub fn invoke(
    address: &str,
    credentials: Credentials,
    tool: Tool,
    arguments: Value,
) -> io::Result<Value> {
    let address = address.trim();
    if credentials.token.is_empty() || address.is_empty() {
        return Ok(unauthorized());
    }
    let path = address
        .strip_prefix("unix://")
        .filter(|path| path.starts_with('/'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid Anulus bus address"))?;
    let stream = connect(Path::new(path))?;
    let timeout = match tool {
        Tool::AnulusDispatch | Tool::AnulusHandoff => DISPATCH_TIMEOUT,
        _ => TIMEOUT,
    };
    let _ = stream.set_read_timeout(Some(timeout));
    write_frame(
        &stream,
        &Request {
            credentials,
            tool,
            arguments,
        },
    )?;
    read_frame(&stream, timeout)
}

fn connect(path: &Path) -> io::Result<UnixStream> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(path) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionRefused
                ) && path.exists() =>
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(error);
                }
                thread::sleep(remaining.min(RETRY_DELAY));
            }
            result => return result,
        }
    }
}

pub(crate) fn unauthorized() -> Value {
    serde_json::to_value(GuardrailError::new(
        ErrorCode::ErrUnauthorized,
        "invalid session credentials",
    ))
    .expect("guardrail error is serializable")
}

#[derive(Default)]
pub(crate) struct Registry {
    credentials: Mutex<BTreeMap<String, Credentials>>,
    denied: std::sync::atomic::AtomicU64,
}

impl Registry {
    pub(crate) fn register(&self, credentials: Credentials) {
        self.credentials
            .lock()
            .unwrap()
            .insert(credentials.session_id.clone(), credentials);
    }

    pub(crate) fn revoke(&self, session: &str) {
        self.credentials.lock().unwrap().remove(session);
    }

    pub(crate) fn contains(&self, session: &str) -> bool {
        self.credentials.lock().unwrap().contains_key(session)
    }

    pub(crate) fn denied(&self) -> u64 {
        self.denied.load(Ordering::Relaxed)
    }

    fn authenticate(&self, request: &mut Request) -> Option<Identity> {
        let credentials = self.credentials.lock().unwrap();
        let identity = credentials
            .get(&request.credentials.session_id)
            .and_then(|registered| request.credentials.authenticate(registered));
        if identity.is_some() {
            for credential in credentials.values() {
                redact(&mut request.arguments, credential.token());
            }
        } else {
            self.denied.fetch_add(1, Ordering::Relaxed);
        }
        identity
    }
}

fn redact(value: &mut Value, secret: &str) {
    match value {
        Value::String(text) if text.contains(secret) => *text = text.replace(secret, "[redacted]"),
        Value::Array(values) => values.iter_mut().for_each(|value| redact(value, secret)),
        Value::Object(values) => {
            if values.keys().any(|key| key.contains(secret)) {
                *values = std::mem::take(values)
                    .into_iter()
                    .map(|(key, value)| (key.replace(secret, "[redacted]"), value))
                    .collect();
            }
            values.values_mut().for_each(|value| redact(value, secret));
        }
        _ => {}
    }
}

pub(crate) struct Bus {
    path: PathBuf,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    _directory: tempfile::TempDir,
}

impl Bus {
    pub(crate) fn start(
        registry: Arc<Registry>,
        handler: impl Fn(Identity, Tool, Value) -> Value + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let suffix_len = "/anulus-bus-XXXXXX/bus.sock".len();
        let preferred = env::temp_dir();
        let root = if preferred.as_os_str().as_encoded_bytes().len() + suffix_len
            <= crate::daemon::MAX_UNIX_SOCKET_PATH_BYTES
        {
            preferred
        } else {
            let short = crate::daemon::short_socket_root();
            if short.as_os_str().as_encoded_bytes().len() + suffix_len
                <= crate::daemon::MAX_UNIX_SOCKET_PATH_BYTES
            {
                short
            } else {
                PathBuf::from("/tmp")
            }
        };
        let directory = tempfile::Builder::new()
            .prefix("anulus-bus-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root)?;
        let path = directory.path().join("bus.sock");
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_signal = stopping.clone();
        let handler = Arc::new(handler);
        let worker = thread::Builder::new()
            .name("anulus-bus".into())
            .spawn(move || {
                let listener_thread = thread::current();
                let mut connections: Vec<(Arc<UnixStream>, JoinHandle<()>)> = Vec::new();
                while !stop_signal.load(Ordering::Acquire) {
                    for (_, worker) in
                        connections.extract_if(.., |(_, worker)| worker.is_finished())
                    {
                        let _ = worker.join();
                    }
                    if connections.len() == MAX_CONNECTIONS {
                        thread::park_timeout(Duration::from_millis(50));
                        continue;
                    }
                    let stream = match listener.accept() {
                        Ok((stream, _)) => stream,
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            thread::park_timeout(Duration::from_millis(50));
                            continue;
                        }
                    };
                    if stop_signal.load(Ordering::Acquire) {
                        let _ = stream.shutdown(Shutdown::Both);
                        break;
                    }
                    if stream.set_nonblocking(false).is_err() {
                        continue;
                    }
                    let stream = Arc::new(stream);
                    let peer = stream.clone();
                    let registry = registry.clone();
                    let handler = handler.clone();
                    let listener_thread = listener_thread.clone();
                    if let Ok(worker) = thread::Builder::new()
                        .name("anulus-bus-request".into())
                        .spawn(move || {
                            let _ = serve(&peer, &registry, &*handler);
                            let _ = peer.shutdown(Shutdown::Both);
                            listener_thread.unpark();
                        })
                    {
                        connections.push((stream, worker));
                    }
                }
                for (stream, _) in &connections {
                    let _ = stream.shutdown(Shutdown::Both);
                }
                for (_, worker) in connections {
                    let _ = worker.join();
                }
            })?;
        Ok(Self {
            path,
            stopping,
            worker: Some(worker),
            _directory: directory,
        })
    }

    pub(crate) fn address(&self) -> String {
        format!("unix://{}", self.path.display())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let _ = UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn serve(
    stream: &UnixStream,
    registry: &Registry,
    handler: &impl Fn(Identity, Tool, Value) -> Value,
) -> io::Result<()> {
    let mut request: Request = read_frame(stream, TIMEOUT)?;
    let response = match registry.authenticate(&mut request) {
        Some(identity) => handler(identity, request.tool, request.arguments),
        None => unauthorized(),
    };
    write_frame(stream, &response)
}

fn frame_io(
    deadline: Instant,
    mut operation: impl FnMut(Duration) -> io::Result<usize>,
) -> io::Result<usize> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "bus frame timed out",
            ));
        }
        match operation(remaining) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(RETRY_DELAY),
                );
            }
            result => return result,
        }
    }
}

fn set_timeout_ignoring_closed(
    apply: impl FnOnce(Option<Duration>) -> io::Result<()>,
    timeout: Duration,
) -> io::Result<()> {
    let bounded = timeout.min(MAX_SOCKET_TIMEOUT);
    match apply(Some(bounded)) {
        Err(error) if !bounded.is_zero() && error.kind() == io::ErrorKind::InvalidInput => Ok(()),
        result => result,
    }
}

fn read_frame<T: serde::de::DeserializeOwned>(
    mut stream: &UnixStream,
    timeout: Duration,
) -> io::Result<T> {
    let mut line = Vec::new();
    let mut buffer = [0; 8192];
    let deadline = Instant::now() + timeout;
    loop {
        let count = frame_io(deadline, |remaining| {
            set_timeout_ignoring_closed(|value| stream.set_read_timeout(value), remaining)?;
            stream.read(&mut buffer)
        })?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "bus closed connection before completing frame",
            ));
        }
        let delimiter = buffer[..count].iter().position(|byte| *byte == b'\n');
        let length = delimiter.map_or(count, |index| index + 1);
        if (line.len() + length) as u64 > LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bus frame too large",
            ));
        }
        line.extend_from_slice(&buffer[..length]);
        if delimiter.is_some() {
            return serde_json::from_slice(&line)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid bus frame"));
        }
    }
}

fn write_frame(mut stream: &UnixStream, value: &impl Serialize) -> io::Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    frame.push(b'\n');
    if frame.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bus frame too large",
        ));
    }
    let deadline = Instant::now() + TIMEOUT;
    let mut pending = frame.as_slice();
    while !pending.is_empty() {
        let count = frame_io(deadline, |remaining| {
            set_timeout_ignoring_closed(|value| stream.set_write_timeout(value), remaining)?;
            stream.write(pending)
        })?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "incomplete bus frame",
            ));
        }
        pending = &pending[count..];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Barrier, mpsc};

    #[test]
    fn concurrent_clients_finish_while_one_handler_is_waiting() {
        const CLIENTS: usize = 16;
        let registry = Arc::new(Registry::default());
        let credentials = Credentials::issue("session", Role::L1, "workspace").unwrap();
        registry.register(credentials.clone());
        let (entered, entry) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let resume = Mutex::new(resume);
        let bus = Bus::start(registry, move |_, _, arguments| {
            if arguments == json!("slow") {
                entered.send(()).unwrap();
                resume.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
            }
            arguments
        })
        .unwrap();
        let path = bus.path.clone();
        let address = bus.address();
        thread::scope(|scope| {
            let slow = scope.spawn(|| {
                invoke(
                    &address,
                    credentials.clone(),
                    Tool::AnulusStatus,
                    json!("slow"),
                )
            });
            entry.recv_timeout(TIMEOUT).unwrap();

            let start = Barrier::new(CLIENTS);
            thread::scope(|scope| {
                let clients: Vec<_> = (1..CLIENTS)
                    .map(|index| {
                        let start = &start;
                        let address = &address;
                        let credentials = &credentials;
                        scope.spawn(move || {
                            start.wait();
                            invoke(
                                address,
                                credentials.clone(),
                                Tool::AnulusStatus,
                                json!(index),
                            )
                        })
                    })
                    .collect();
                start.wait();
                for (index, client) in (1..CLIENTS).zip(clients) {
                    assert_eq!(client.join().unwrap().unwrap(), json!(index));
                }
            });
            release.send(()).unwrap();
            assert_eq!(slow.join().unwrap().unwrap(), json!("slow"));
        });
        drop(bus);
        assert!(!path.parent().unwrap().exists());
        assert_eq!(connect(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn idle_bus_blocks_accept_and_drops_promptly() {
        let registry = Arc::new(Registry::default());
        let credentials = Credentials::issue("session", Role::L1, "workspace").unwrap();
        registry.register(credentials.clone());
        let bus = Bus::start(registry, |_, _, arguments| arguments).unwrap();
        let path = bus.path.clone();
        assert_eq!(
            invoke(
                &bus.address(),
                credentials,
                Tool::AnulusStatus,
                json!("ping")
            )
            .unwrap(),
            json!("ping")
        );
        let started = Instant::now();
        drop(bus);
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "drop took {:?}",
            started.elapsed()
        );
        assert!(!path.parent().unwrap().exists());
    }

    #[test]
    fn shutdown_releases_a_connection_waiting_for_a_frame() {
        let registry = Arc::new(Registry::default());
        let credentials = Credentials::issue("session", Role::L1, "workspace").unwrap();
        registry.register(credentials.clone());
        let bus = Bus::start(registry, |_, _, arguments| arguments).unwrap();
        let mut idle = UnixStream::connect(&bus.path).unwrap();
        idle.write_all(b"{").unwrap();
        assert_eq!(
            invoke(&bus.address(), credentials, Tool::AnulusStatus, json!(true)).unwrap(),
            json!(true)
        );
        let started = Instant::now();
        drop(bus);
        assert!(started.elapsed() < CONNECT_TIMEOUT);
        assert!(matches!(idle.read(&mut [0]), Ok(0)));
    }

    #[test]
    fn read_frame_drains_large_frame_after_peer_shutdown() {
        let (mut server, client) = UnixStream::pair().unwrap();
        let payload = json!({ "payload": "a".repeat(80 * 1024) });
        let mut line = serde_json::to_vec(&payload).unwrap();
        assert!(line.len() > 64 * 1024);
        line.push(b'\n');

        let writer = thread::spawn(move || {
            server.write_all(&line).unwrap();
            server.shutdown(Shutdown::Both).unwrap();
            drop(server);
        });

        let decoded: Value = read_frame(&client, TIMEOUT).unwrap();
        writer.join().unwrap();
        assert_eq!(decoded, payload);
    }
}
