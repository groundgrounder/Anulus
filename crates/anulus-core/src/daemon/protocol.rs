//! Newline-delimited JSON RPC and streaming frames for the shared daemon.

use super::{
    clients::{PairedClientInfo, PairingBundle},
    remote_fs::{RemoteDirListing, RemoteFileContent},
    remote_jobs::{
        PeerGitCheck, RemoteBundleChunk, RemoteJobPoll, RemoteJobSpec, RemoteJobStarted,
    },
    transport::DaemonStream,
    wire_types::{
        DaemonStatus, HostHello, ProbeSnapshotData, WireError, WireSessionRequest, WireStatsReport,
    },
};
use crate::{
    EngineCatalogEntry, FederationOverview, HostOverview, HostOverviewUpdate, HostSessionEvent,
    PendingDispatch, ProtocolPermissionMode, ProtocolSessionOverview, RuntimeSettings,
    SessionHistoryEntry, SessionOpeningMeta, SessionOrigin, WorkspacesConfig,
    config::EngineConfig,
    engines::Observability,
    ledger::{EventKind, Timestamp},
    routing::{ProfileDescriptions, Profiles},
};
use anulus_agent::{
    ApprovalDecision, ApprovalId, EngineSessionId, ReplayedEntry, SessionControls, UserInputId,
    UserInputRequest, UserInputResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

pub(crate) const PROTOCOL_VERSION: u32 = 1;
pub(crate) const MAX_RPC_FRAME_BYTES: u64 = 40 * 1024 * 1024;
pub(crate) const MAX_STREAM_FRAME_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const RPC_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const PROBE_RPC_TIMEOUT: Duration = Duration::from_secs(90);
pub(crate) const RETRY_DELAY: Duration = Duration::from_millis(5);
const TIMEOUT_REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Deserialize, Serialize)]
pub(crate) struct AuthEnvelope {
    pub token: String,
    pub request: RpcRequest,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum RpcRequest {
    Hello,
    Status,
    ListSessionDir {
        session_id: String,
        #[serde(default)]
        rel_path: String,
        max_entries: usize,
    },
    ReadSessionFile {
        session_id: String,
        rel_path: String,
        max_bytes: usize,
    },
    PeerCheckCommits {
        repo_id: String,
        base_commit: String,
        #[serde(default)]
        recent_commits: Vec<String>,
    },
    PeerUploadGitBundle {
        job_id: String,
        repo_id: String,
        chunk_index: u32,
        total_chunks: u32,
        data_base64: String,
        total_sha256: String,
    },
    PeerStartRemoteJob {
        spec: RemoteJobSpec,
    },
    PeerPollRemoteJob {
        job_id: String,
        #[serde(default)]
        after_seq: u64,
        #[serde(default)]
        wait_ms: u64,
    },
    PeerRemoteJobApproval {
        job_id: String,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    },
    PeerRemoteJobUserInput {
        job_id: String,
        id: UserInputId,
        response: UserInputResponse,
    },
    PeerRemoteJobReply {
        job_id: String,
        action: String,
        #[serde(default)]
        message: String,
        #[serde(default)]
        whitelist_additions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block_epoch: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_id: Option<String>,
    },
    PeerCancelRemoteJob {
        job_id: String,
        #[serde(default = "default_cancel_abort")]
        abort: bool,
    },
    PeerDownloadResultBundle {
        job_id: String,
        chunk_index: u32,
    },
    PeerAckRemoteJob {
        job_id: String,
    },
    Lease {
        client_id: String,
    },
    Unsubscribe {
        sub_id: u64,
    },
    SubscribeSessionEvents {
        session_id: String,
        client_id: Option<String>,
    },
    Shutdown,
    ShutdownIfIdle {
        #[serde(default)]
        releasing_client_id: Option<String>,
    },
    PairClient {
        label: String,
    },
    RevokePairedClient {
        client_id: String,
    },
    ListPairedClients,
    BusAddress,
    OverviewStatus,
    OverviewIfChanged {
        since_revision: Option<u64>,
    },
    LocalOverview {
        since_revision: Option<u64>,
    },
    FederationOverview,
    OpenPeerSession {
        peer_id: String,
        request: WireSessionRequest,
    },
    InteractiveActivity,
    HasActiveSessions,
    HasRunningWork,
    OpenSession {
        request: WireSessionRequest,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opened_by: Option<SessionOrigin>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initial_draft: Option<String>,
    },
    ResumeSession {
        request: WireSessionRequest,
        external_id: EngineSessionId,
    },
    ResumeHistorySession {
        history_session_id: String,
        request: WireSessionRequest,
    },
    ListSessionHistory {
        workspace: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        local_only: bool,
    },
    SessionOpeningMeta {
        session_id: String,
    },
    SaveSessionTranscript {
        session_id: String,
        json: String,
    },
    SaveSessionTranscriptBounded {
        session_id: String,
        json: String,
    },
    LoadSessionTranscript {
        session_id: String,
    },
    UpdateSessionTitle {
        session_id: String,
        title: String,
    },
    SubmitTurn {
        session_id: String,
        text: String,
    },
    SetInheritedProxyEnv {
        env: BTreeMap<String, String>,
    },
    CancelQueuedTurn {
        session_id: String,
        queued_id: u64,
    },
    SetSessionModel {
        session_id: String,
        model_id: String,
    },
    SetSessionThoughtLevel {
        session_id: String,
        level_id: String,
    },
    SetSessionPermissionMode {
        session_id: String,
        mode: ProtocolPermissionMode,
    },
    SessionControls {
        session_id: String,
    },
    SessionReplayedEntries {
        session_id: String,
    },
    CancelTurn {
        session_id: String,
    },
    DecideApproval {
        session_id: String,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    },
    RespondUserInput {
        session_id: String,
        id: UserInputId,
        response: UserInputResponse,
    },
    PendingUserInputs {
        session_id: String,
    },
    DismissExitedSession {
        session_id: String,
    },
    DismissUndeliveredReceipt {
        receipt_id: String,
    },
    ConfirmDispatch {
        job_id: String,
        allow: bool,
    },
    SessionProtocol {
        session_id: String,
    },
    SessionObservability {
        session_id: String,
    },
    KillSession {
        session_id: String,
    },
    ConfiguredProfiles,
    PeerConfiguredProfiles {
        peer_id: String,
    },
    ConfiguredProfileDescriptions,
    ConfiguredEngines,
    CachedEngineCatalog,
    BeginEngineCatalogProbe {
        engine_id: String,
    },
    ProbeEngineCatalog {
        engine_id: String,
    },
    ProbeEngineCatalogWithEpoch {
        engine_id: String,
        probe_epoch: u64,
    },
    ProbeEngineCatalogWithTimeout {
        engine_id: String,
        timeout_ms: u64,
    },
    ProbeEngineCatalogWithEpochAndTimeout {
        engine_id: String,
        probe_epoch: u64,
        timeout_ms: u64,
    },
    InvalidateEngineCatalogProbes,
    ActiveEngineCatalogProbeEpoch {
        engine_id: String,
    },
    ProbeSnapshot,
    UpdateEngines {
        engines: BTreeMap<String, EngineConfig>,
        path: Option<PathBuf>,
    },
    RuntimeSettings,
    UpdateRuntimeSettings {
        settings: RuntimeSettings,
        path: Option<PathBuf>,
    },
    UpdateSettingsAndEngines {
        settings: RuntimeSettings,
        engines: BTreeMap<String, EngineConfig>,
        path: Option<PathBuf>,
    },
    ConfiguredWorkspaces,
    UpdateAllSettings {
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        path: PathBuf,
    },
    UpdateFullSettings {
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        path: PathBuf,
    },
    UpdateFullSettingsWithDescriptions {
        settings: RuntimeSettings,
        workspaces: WorkspacesConfig,
        engines: BTreeMap<String, EngineConfig>,
        profiles: Profiles,
        profile_descriptions: ProfileDescriptions,
        path: PathBuf,
    },
    ApplyConfig {
        toml_source: String,
        base_dir: PathBuf,
        home_dir: PathBuf,
    },
    ReloadConfig {
        path: PathBuf,
    },
    RecordHumanEvent {
        workspace: String,
        task_id: String,
        event: EventKind,
        report_path: Option<String>,
        artifact_version: Option<String>,
        summary: String,
    },
    StatsReport {
        workspace: Option<String>,
        host: Option<String>,
        start: Option<Timestamp>,
        end: Option<Timestamp>,
        engines: Option<BTreeMap<String, EngineConfig>>,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum RpcResponse {
    Unit,
    Bool {
        value: bool,
    },
    U64 {
        value: u64,
    },
    OptU64 {
        value: Option<u64>,
    },
    String {
        value: String,
    },
    OptString {
        value: Option<String>,
    },
    Json {
        value: Value,
    },
    Hello {
        value: HostHello,
    },
    Status {
        value: DaemonStatus,
    },
    PairingBundle {
        value: PairingBundle,
    },
    PairedClients {
        value: Vec<PairedClientInfo>,
    },
    RemoteDir {
        value: RemoteDirListing,
    },
    RemoteFile {
        value: RemoteFileContent,
    },
    PeerGitCheck {
        value: PeerGitCheck,
    },
    RemoteJobStarted {
        value: RemoteJobStarted,
    },
    RemoteJobPoll {
        value: RemoteJobPoll,
    },
    RemoteBundleChunk {
        value: RemoteBundleChunk,
    },
    Overview {
        value: HostOverview,
    },
    OverviewUpdate {
        value: HostOverviewUpdate,
    },
    FederationOverview {
        value: FederationOverview,
    },
    InteractiveActivity {
        sessions: Vec<String>,
        pending: Vec<PendingDispatch>,
    },
    HistoryList {
        value: Vec<SessionHistoryEntry>,
    },
    HistoryEntry {
        value: SessionHistoryEntry,
    },
    SessionOpeningMeta {
        value: Option<SessionOpeningMeta>,
    },
    Controls {
        value: Option<SessionControls>,
    },
    ReplayedEntries {
        value: Vec<ReplayedEntry>,
    },
    UserInputs {
        value: Vec<UserInputRequest>,
    },
    SessionProtocol {
        value: Option<ProtocolSessionOverview>,
    },
    Observability {
        value: Option<Observability>,
    },
    Profiles {
        value: Profiles,
    },
    ProfileDescriptions {
        value: ProfileDescriptions,
    },
    Engines {
        value: BTreeMap<String, EngineConfig>,
    },
    EngineCatalog {
        value: Vec<EngineCatalogEntry>,
    },
    EngineCatalogEntry {
        value: EngineCatalogEntry,
    },
    ProbeSnapshot {
        value: ProbeSnapshotData,
    },
    RuntimeSettings {
        value: RuntimeSettings,
    },
    Workspaces {
        value: WorkspacesConfig,
    },
    StatsReport {
        value: WireStatsReport,
    },
    Error {
        error: WireError,
    },
}

const fn default_cancel_abort() -> bool {
    true
}

const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub(crate) enum SubscribeFrame {
    Initial {
        sub_id: u64,
        events: Vec<HostSessionEvent>,
    },
    Event {
        event: HostSessionEvent,
    },
    NotFound,
    Unauthorized,
    Ended,
}

pub(crate) fn encode_frame(value: &impl Serialize, max_bytes: u64) -> io::Result<Vec<u8>> {
    let mut frame = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    frame.push(b'\n');
    if frame.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon frame exceeds size limit",
        ));
    }
    Ok(frame)
}

pub(crate) fn write_encoded_frame(
    stream: &mut DaemonStream,
    frame: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    let mut pending = frame;
    while !pending.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "daemon frame write timed out",
            ));
        }
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(pending) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "incomplete daemon frame write",
                ));
            }
            Ok(count) => pending = &pending[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(RETRY_DELAY),
                );
            }
            Err(error) => return Err(error),
        }
    }
    stream.flush()
}

pub(crate) fn write_frame(
    stream: &mut DaemonStream,
    value: &impl Serialize,
    max_bytes: u64,
    timeout: Duration,
) -> io::Result<()> {
    let frame = encode_frame(value, max_bytes)?;
    write_encoded_frame(stream, &frame, timeout)
}

pub(crate) fn read_frame_buffered<T: serde::de::DeserializeOwned>(
    reader: &mut BufReader<DaemonStream>,
    max_bytes: u64,
    timeout: Option<Duration>,
) -> io::Result<Option<T>> {
    let deadline = timeout.map(|d| Instant::now() + d);
    if timeout.is_none() {
        reader.get_ref().set_read_timeout(None)?;
    }
    let stdio_guard = reader.get_ref().arm_stdio_timeout(timeout);
    let mut last_timeout_set: Option<Instant> = None;
    let mut refresh_timeout = true;
    let mut line = Vec::new();
    loop {
        if let Some(deadline) = deadline
            && reader.buffer().is_empty()
        {
            let now = Instant::now();
            let remaining = deadline.saturating_duration_since(now);
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "daemon frame read timed out",
                ));
            }
            if refresh_timeout
                || last_timeout_set.is_none_or(|last| {
                    now.saturating_duration_since(last) >= TIMEOUT_REFRESH_INTERVAL
                })
            {
                reader.get_ref().set_read_timeout(Some(remaining))?;
                last_timeout_set = Some(now);
                refresh_timeout = false;
            }
        }
        let chunk = match reader.fill_buf() {
            Ok(chunk) => chunk,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if let Some(deadline) = deadline {
                    refresh_timeout = true;
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(RETRY_DELAY),
                    );
                    continue;
                }
                return Err(error);
            }
            Err(error) => {
                if stdio_guard.as_ref().is_some_and(|guard| guard.timed_out()) {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "daemon frame read timed out",
                    ));
                }
                return Err(error);
            }
        };
        if chunk.is_empty() {
            if stdio_guard.as_ref().is_some_and(|guard| guard.timed_out()) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "daemon frame read timed out",
                ));
            }
            if line.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated daemon frame",
            ));
        }
        let newline = chunk.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(chunk.len(), |idx| idx + 1);
        if (line.len() + take) as u64 > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "daemon frame exceeds size limit",
            ));
        }
        line.extend_from_slice(&chunk[..take]);
        reader.consume(take);
        if newline.is_some() {
            let parsed = serde_json::from_slice(&line)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid daemon frame"))?;
            return Ok(Some(parsed));
        }
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 raw digest (zero external dependencies).
pub(crate) fn sha256_digest(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (slot, word) in w[..16].iter_mut().zip(block.chunks_exact(4)) {
            *slot = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h = [
            h[0].wrapping_add(a),
            h[1].wrapping_add(b),
            h[2].wrapping_add(c),
            h[3].wrapping_add(d),
            h[4].wrapping_add(e),
            h[5].wrapping_add(f),
            h[6].wrapping_add(g),
            h[7].wrapping_add(hh),
        ];
    }
    let mut digest = [0u8; 32];
    for (chunk, word) in digest.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Pure-Rust FIPS 180-4 SHA-256 hex digest (zero external dependencies).
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let hex = b"0123456789abcdef";
    let digest = sha256_digest(data);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(hex[usize::from(byte >> 4)] as char);
        out.push(hex[usize::from(byte & 15)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{net::Shutdown, os::unix::net::UnixStream, thread};

    #[test]
    fn read_frame_buffered_drains_small_frame_after_peer_shutdown() {
        let (mut server, client) = UnixStream::pair().unwrap();
        let payload = json!({ "type": "string", "value": "ok" });
        let mut line = serde_json::to_vec(&payload).unwrap();
        line.push(b'\n');
        server.write_all(&line).unwrap();
        server.shutdown(Shutdown::Both).unwrap();
        drop(server);

        let mut reader = BufReader::new(DaemonStream::Unix(client));
        let decoded =
            read_frame_buffered::<Value>(&mut reader, MAX_RPC_FRAME_BYTES, Some(RPC_TIMEOUT))
                .unwrap()
                .unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn read_frame_buffered_drains_large_multichunk_frame_after_peer_shutdown() {
        let (mut server, client) = UnixStream::pair().unwrap();
        let large_text = "x".repeat(160 * 1024);
        let payload = json!({ "type": "string", "value": large_text });
        let mut line = serde_json::to_vec(&payload).unwrap();
        assert!(line.len() > 128 * 1024);
        line.push(b'\n');

        let writer = thread::spawn(move || {
            server.write_all(&line).unwrap();
            server.shutdown(Shutdown::Both).unwrap();
            drop(server);
        });

        let mut reader = BufReader::with_capacity(8192, DaemonStream::Unix(client));
        let decoded =
            read_frame_buffered::<Value>(&mut reader, MAX_RPC_FRAME_BYTES, Some(RPC_TIMEOUT))
                .unwrap()
                .unwrap();
        writer.join().unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn read_frame_buffered_times_out_when_peer_stalls() {
        let (_server, client) = UnixStream::pair().unwrap();
        let mut reader = BufReader::new(DaemonStream::Unix(client));
        let err = read_frame_buffered::<Value>(
            &mut reader,
            MAX_RPC_FRAME_BYTES,
            Some(Duration::from_millis(80)),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }
}
