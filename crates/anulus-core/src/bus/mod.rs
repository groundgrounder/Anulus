//! Newline-framed local IPC for the engine MCP bridge.

pub mod schema;

use crate::{ErrorCode, GuardrailError, Role, guardrails::Tool};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const LIMIT: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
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
    let mut stream = UnixStream::connect(path)?;
    configure(&stream)?;
    write_frame(
        &mut stream,
        &Request {
            credentials,
            tool,
            arguments,
        },
    )?;
    read_frame(&stream)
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
        handler: impl Fn(Identity, Tool, Value) -> Value + Send + 'static,
    ) -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("anulus-bus-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let path = directory.path().join("bus.sock");
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let stop_signal = stopping.clone();
        let worker = thread::Builder::new()
            .name("anulus-bus".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if stop_signal.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = stream else { break };
                    let _ = serve(&mut stream, &registry, &handler);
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
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    stream: &mut UnixStream,
    registry: &Registry,
    handler: &impl Fn(Identity, Tool, Value) -> Value,
) -> io::Result<()> {
    configure(stream)?;
    let mut request: Request = read_frame(stream)?;
    let response = match registry.authenticate(&mut request) {
        Some(identity) => handler(identity, request.tool, request.arguments),
        None => unauthorized(),
    };
    write_frame(stream, &response)
}

fn configure(stream: &UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))
}

fn read_frame<T: serde::de::DeserializeOwned>(mut stream: &UnixStream) -> io::Result<T> {
    let mut line = Vec::new();
    let mut buffer = [0; 8192];
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "bus frame timed out",
            ));
        }
        stream.set_read_timeout(Some(remaining))?;
        let count = stream.read(&mut buffer)?;
        let delimiter = buffer[..count].iter().position(|byte| *byte == b'\n');
        let length = delimiter.map_or(count, |index| index + 1);
        if count == 0 || (line.len() + length) as u64 > LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid bus frame length",
            ));
        }
        line.extend_from_slice(&buffer[..length]);
        if delimiter.is_some() {
            return serde_json::from_slice(&line)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid bus frame"));
        }
    }
}

fn write_frame(stream: &mut UnixStream, value: &impl Serialize) -> io::Result<()> {
    let mut frame = serde_json::to_vec(value)?;
    frame.push(b'\n');
    if frame.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bus frame too large",
        ));
    }
    stream.write_all(&frame)
}
