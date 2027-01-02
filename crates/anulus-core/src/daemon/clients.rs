//! Revocable paired client tokens stored as SHA-256 digests under `<data_dir>/daemon/clients.json`.

use super::{
    daemon_dir, daemon_lock_path, ensure_daemon_dir, is_daemon_lock_free, open_lock_file,
    protocol::{RpcRequest, sha256_hex},
    query_status, read_endpoint, rpc_call, tls,
};
use crate::{Config, bus::random_hex, paths::OPEN_NOFOLLOW_NONBLOCK};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::SocketAddr,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use subtle::ConstantTimeEq;

const CLIENTS_FILE: &str = "clients.json";
const CLIENTS_LOCK_FILE: &str = "clients.lock";
const MAX_CLIENTS_BYTES: u64 = 1024 * 1024;
const REVOKE_NOTIFY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct PairedClientRecord {
    client_id: String,
    label: String,
    token_sha256: String,
    created_at: String,
    revoked: bool,
}

/// Public client registration record without secret material or token digest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PairedClientInfo {
    pub client_id: String,
    pub label: String,
    pub created_at: String,
    pub revoked: bool,
}

impl From<&PairedClientRecord> for PairedClientInfo {
    fn from(record: &PairedClientRecord) -> Self {
        Self {
            client_id: record.client_id.clone(),
            label: record.label.clone(),
            created_at: record.created_at.clone(),
            revoked: record.revoked,
        }
    }
}

/// One-time pairing payload returned to the caller; the plaintext token is never persisted.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct PairingBundle {
    pub host_id: String,
    pub listen: String,
    pub cert_sha256: String,
    pub client_id: String,
    pub label: String,
    pub token: String,
}

impl fmt::Debug for PairingBundle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PairingBundle")
            .field("host_id", &self.host_id)
            .field("listen", &self.listen)
            .field("cert_sha256", &self.cert_sha256)
            .field("client_id", &self.client_id)
            .field("label", &self.label)
            .field("token", &"[redacted]")
            .finish()
    }
}

fn clients_path(dir: &Path) -> PathBuf {
    dir.join(CLIENTS_FILE)
}

fn clients_lock_path(dir: &Path) -> PathBuf {
    dir.join(CLIENTS_LOCK_FILE)
}

fn read_records(dir: &Path) -> io::Result<Vec<PairedClientRecord>> {
    let path = clients_path(dir);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_CLIENTS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid paired clients registry",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(&path)?;
    let mut raw = String::new();
    file.take(MAX_CLIENTS_BYTES + 1).read_to_string(&mut raw)?;
    if raw.len() as u64 > MAX_CLIENTS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "paired clients registry too large",
        ));
    }
    serde_json::from_str(&raw)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid paired clients JSON"))
}

fn write_records(dir: &Path, records: &[PairedClientRecord]) -> io::Result<()> {
    let path = clients_path(dir);
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(&mut staged, records)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Verify a candidate bearer token against unrevoked SHA-256 digests in `clients.json`.
/// Always scans the entire registry in constant time per record.
pub(crate) fn verify_client_token(data_dir: &Path, candidate: &str) -> Option<String> {
    if candidate.is_empty() {
        return None;
    }
    let dir = daemon_dir(data_dir);
    let records = read_records(&dir).ok()?;
    let candidate_hash = sha256_hex(candidate.as_bytes());
    let candidate_bytes = candidate_hash.as_bytes();
    let mut matched_id: Option<String> = None;
    for record in records {
        let eq = candidate_bytes.ct_eq(record.token_sha256.as_bytes());
        if !record.revoked && bool::from(eq) {
            matched_id = Some(record.client_id);
        }
    }
    matched_id
}

/// Register a new paired TLS client and return a one-time pairing bundle containing its token.
/// Only the SHA-256 digest of the token is persisted to `<data_dir>/daemon/clients.json`.
pub fn pair_client(
    config_path: &Path,
    config: &Config,
    data_dir: &Path,
    fallback_host_id: &str,
    label: &str,
) -> io::Result<PairingBundle> {
    let live_status = query_status(config_path, data_dir).ok();
    let host_id = config
        .host_id
        .clone()
        .or_else(|| {
            live_status
                .as_ref()
                .and_then(|status| status.host_id.clone())
        })
        .unwrap_or_else(|| config.effective_host_id(fallback_host_id).to_owned());
    let listen = live_status
        .as_ref()
        .and_then(|status| status.tls_listen_addr.clone())
        .or_else(|| config.host_network.listen.clone())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "host.network.listen is not configured and no TLS listener is running",
            )
        })?;
    let cert_sha256 = live_status
        .as_ref()
        .and_then(|status| status.tls_cert_sha256.clone());
    pair_client_with_identity(data_dir, host_id, listen, cert_sha256, label)
}

pub(crate) fn pair_client_with_identity(
    data_dir: &Path,
    host_id: String,
    listen: String,
    live_cert_sha256: Option<String>,
    label: &str,
) -> io::Result<PairingBundle> {
    let label = label.trim();
    if label.is_empty() || label.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "pairing label must be non-empty and contain no control characters",
        ));
    }
    let dir = ensure_daemon_dir(data_dir)?;
    let lock = open_lock_file(&clients_lock_path(&dir))?;
    lock.lock()?;

    let parsed_listen = listen.parse::<SocketAddr>().ok();
    let identity = tls::load_or_create_server_identity(&dir, &host_id, parsed_listen.as_ref())?;
    let cert_sha256 = live_cert_sha256.unwrap_or(identity.cert_sha256);

    let client_id = format!("cli_{}", random_hex::<8>()?);
    let token = random_hex::<32>()?;
    let token_sha256 = sha256_hex(token.as_bytes());
    let created_at = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();

    let mut records = read_records(&dir)?;
    records.push(PairedClientRecord {
        client_id: client_id.clone(),
        label: label.to_owned(),
        token_sha256,
        created_at,
        revoked: false,
    });
    write_records(&dir, &records)?;
    drop(lock);

    Ok(PairingBundle {
        host_id,
        listen,
        cert_sha256,
        client_id,
        label: label.to_owned(),
        token,
    })
}

/// List all registered paired clients (excluding token digests).
pub fn list_paired_clients(data_dir: &Path) -> io::Result<Vec<PairedClientInfo>> {
    let dir = daemon_dir(data_dir);
    let records = read_records(&dir)?;
    Ok(records.iter().map(PairedClientInfo::from).collect())
}

/// Persist revocation for `client_id` in `clients.json` without sending daemon notifications.
pub(crate) fn revoke_paired_client_record(data_dir: &Path, client_id: &str) -> io::Result<bool> {
    let dir = ensure_daemon_dir(data_dir)?;
    let lock = open_lock_file(&clients_lock_path(&dir))?;
    lock.lock()?;
    let mut records = read_records(&dir)?;
    let mut found = false;
    for record in &mut records {
        if record.client_id == client_id {
            record.revoked = true;
            found = true;
        }
    }
    if found {
        write_records(&dir, &records)?;
    }
    drop(lock);
    Ok(found)
}

/// Best-effort online notification to all live daemons sharing `data_dir` so active streams and
/// leases belonging to `client_id` are severed immediately.
fn notify_live_daemons_revoked(data_dir: &Path, client_id: &str) {
    let dir = daemon_dir(data_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
            continue;
        };
        let Some(key) = name
            .strip_prefix("endpoint-")
            .and_then(|rest| rest.strip_suffix(".json"))
        else {
            continue;
        };
        if is_daemon_lock_free(&daemon_lock_path(&dir, key)) {
            continue;
        }
        let Ok(Some(endpoint)) = read_endpoint(&path) else {
            continue;
        };
        let _ = rpc_call(
            &endpoint,
            RpcRequest::RevokePairedClient {
                client_id: client_id.to_owned(),
            },
            REVOKE_NOTIFY_TIMEOUT,
        );
    }
}

/// Revoke a paired client by ID and notify any live daemon sharing `data_dir` to disconnect its
/// active leases and event streams immediately.
/// Returns `Ok(true)` if the client was found, `Ok(false)` otherwise.
pub fn revoke_paired_client(data_dir: &Path, client_id: &str) -> io::Result<bool> {
    let found = revoke_paired_client_record(data_dir, client_id)?;
    if found {
        notify_live_daemons_revoked(data_dir, client_id);
    }
    Ok(found)
}
