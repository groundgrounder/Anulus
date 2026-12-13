use crate::Result;
use anulus_core::Role;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const TOOL: &str = "anulus_spike_ping";
const MAX_LINE: u64 = 64 * 1024;
const BUS_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
struct Identity {
    session_id: String,
    role: String,
    workspace: String,
    token: String,
}

impl Identity {
    fn from_env() -> Self {
        Self {
            session_id: env::var("ANULUS_SESSION_ID").unwrap_or_default(),
            role: env::var("ANULUS_ROLE").unwrap_or_default(),
            workspace: env::var("ANULUS_WORKSPACE").unwrap_or_default(),
            token: env::var("ANULUS_SESSION_TOKEN").unwrap_or_default(),
        }
    }

    fn receipt(&self) -> Value {
        json!({
            "session_id": self.session_id,
            "role": self.role,
            "workspace": self.workspace,
        })
    }
}

struct SocketPath(PathBuf);

impl Drop for SocketPath {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn serve(socket: &Path, registrations: &Path, events: &Path) -> Result<()> {
    let parent = socket
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if fs::metadata(parent)?.permissions().mode() & 0o077 != 0 {
        return Err("socket parent must be private (mode 0700)".into());
    }
    let credentials = load_registrations(registrations)?;
    let listener = UnixListener::bind(socket)?;
    let _socket_path = SocketPath(socket.to_owned());
    fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
    let mut log = File::options()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(events)?;
    write_json(&mut log, &json!({"event": "bus_ready", "ts_ms": now_ms()}))?;

    for connection in listener.incoming() {
        let stream = connection?;
        if let Err(error) = handle_connection(stream, &credentials, &mut log) {
            eprintln!("bus connection: {error}");
        }
    }
    Ok(())
}

fn load_registrations(path: &Path) -> Result<HashMap<String, Identity>> {
    let file = File::open(path)?;
    if file.metadata()?.permissions().mode() & 0o077 != 0 {
        return Err("registration file must be private (mode 0600)".into());
    }
    let registrations: Vec<Identity> = serde_json::from_reader(file)?;
    let mut by_session = HashMap::new();
    for identity in registrations {
        identity.role.parse::<Role>()?;
        if identity.session_id.is_empty() || identity.workspace.is_empty() {
            return Err("registration has an empty session ID or workspace".into());
        }
        if identity.token.len() != 64
            || !identity.token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("registration token must be 64 hex characters".into());
        }
        if by_session
            .values()
            .any(|other: &Identity| other.token == identity.token)
        {
            return Err("duplicate registration token".into());
        }
        if by_session
            .insert(identity.session_id.clone(), identity)
            .is_some()
        {
            return Err("duplicate session registration".into());
        }
    }
    Ok(by_session)
}

fn handle_connection(
    mut stream: UnixStream,
    registrations: &HashMap<String, Identity>,
    log: &mut File,
) -> Result<()> {
    stream.set_read_timeout(Some(BUS_TIMEOUT))?;
    stream.set_write_timeout(Some(BUS_TIMEOUT))?;
    let mut request = Vec::new();
    let outcome =
        read_line(&mut BufReader::new(&stream), &mut request)? && request.len() as u64 <= MAX_LINE;
    let identity = outcome
        .then(|| serde_json::from_slice::<Identity>(&request).ok())
        .flatten();
    let verified = identity
        .as_ref()
        .and_then(|claim| authenticate(claim, registrations));
    let (event, reply) = match verified {
        Some(registered) => {
            let receipt = registered.receipt();
            (
                json!({"event": "tool_called", "ts_ms": now_ms(), "tool": TOOL, "identity": receipt}),
                json!({"ok": true, "identity": receipt}),
            )
        }
        None => (
            json!({"event": "auth_rejected", "ts_ms": now_ms(), "tool": TOOL}),
            json!({"ok": false, "error_code": "ERR_UNAUTHORIZED"}),
        ),
    };
    write_json(log, &event)?;
    write_json(&mut stream, &reply)?;
    Ok(())
}

fn authenticate<'a>(
    claim: &Identity,
    registrations: &'a HashMap<String, Identity>,
) -> Option<&'a Identity> {
    let registration = registrations.get(&claim.session_id)?;
    let token_matches = registration.token.as_bytes().ct_eq(claim.token.as_bytes());
    (bool::from(token_matches)
        && registration.role == claim.role
        && registration.workspace == claim.workspace)
        .then_some(registration)
}

fn call_bus() -> Result<Value> {
    let addr = env::var("ANULUS_BUS_ADDR")?;
    let path = addr
        .strip_prefix("unix://")
        .ok_or("expected a unix:// bus address")?;
    if !Path::new(path).is_absolute() {
        return Err("bus address must contain an absolute socket path".into());
    }
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(BUS_TIMEOUT))?;
    stream.set_write_timeout(Some(BUS_TIMEOUT))?;
    write_json(&mut stream, &serde_json::to_value(Identity::from_env())?)?;
    let mut response = Vec::new();
    if !read_line(&mut BufReader::new(stream), &mut response)? || response.len() as u64 > MAX_LINE {
        return Err("missing or oversized bus response".into());
    }
    Ok(serde_json::from_slice(&response)?)
}

pub fn mcp() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = Vec::new();
    while read_line(&mut input, &mut line)? {
        if line.len() as u64 > MAX_LINE {
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            write_json(
                &mut output,
                &rpc_error(Value::Null, -32600, "Request too large"),
            )?;
        } else if !line.iter().all(u8::is_ascii_whitespace)
            && let Some(reply) = rpc_response(&line)
        {
            write_json(&mut output, &reply)?;
        }
        line.clear();
    }
    Ok(())
}

fn rpc_response(line: &[u8]) -> Option<Value> {
    let message = match serde_json::from_slice::<Value>(line) {
        Ok(message) => message,
        Err(_) => return Some(rpc_error(Value::Null, -32700, "Parse error")),
    };
    let id = message.get("id").cloned();
    let method = message["method"].as_str();
    if message["jsonrpc"] != "2.0" || method.is_none() {
        return Some(rpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid request",
        ));
    }
    let id = id?;
    let result = match method.unwrap() {
        "initialize" => {
            let requested = message["params"]["protocolVersion"].as_str();
            let version = match requested {
                Some("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25") => {
                    requested.unwrap()
                }
                _ => "2025-11-25",
            };
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "anulus-spike", "version": env!("CARGO_PKG_VERSION")}
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": [{
            "name": TOOL,
            "description": "Return the bus-verified identity of this spike session.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false}
        }]}),
        "tools/call" => {
            if message["params"]["name"] != TOOL {
                return Some(rpc_error(id, -32602, "Unknown tool"));
            }
            let reply = call_bus().unwrap_or_else(|error| {
                eprintln!("bridge: {error}");
                json!({"ok": false, "error_code": "ERR_BUS_UNAVAILABLE"})
            });
            json!({
                "content": [{"type": "text", "text": reply.to_string()}],
                "isError": reply["ok"] != true
            })
        }
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    Ok(input.take(MAX_LINE + 1).read_until(b'\n', line)? > 0)
}

pub(crate) fn write_json(output: &mut impl Write, payload: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *output, payload)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
