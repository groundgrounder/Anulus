//! Cross-host daemon-to-daemon dispatch (`VERIFY` and `L3`) orchestration, two-phase
//! durable delivery (`Sealed -> Imported -> Acked`), bounded long-polling, and hosting.

use super::{dispatch, git, *};
use crate::{
    PeerTransport, ProtocolKind,
    daemon::{
        DaemonClient, DaemonTransport, MAX_BUNDLE_CHUNK_BYTES, MAX_BUNDLE_TOTAL_BYTES,
        MAX_EVIDENCE_TOTAL_BYTES, PeerGitCheck, PeerSummary, REMOTE_JOB_TTL_SECS,
        RemoteBundleChunk, RemoteBundleState, RemoteJobEvent, RemoteJobPhase, RemoteJobPoll,
        RemoteJobResult, RemoteJobSpec, RemoteJobStarted,
        remote_jobs::{
            BundleChunkUpload, MAX_LONG_POLL_WAIT_MS, MAX_POLL_EVENTS, MAX_RETAINED_EVENTS,
            MAX_TEXT_ARTIFACT_BYTES, OriginRemoteStage, PersistedOriginRemoteJob,
            PersistedRemoteJob, RemoteJobStore, base64_decode, base64_encode,
            collect_evidence_files, is_lower_sha256, now_epoch_sec, sha256_file, validate_job_id,
            validate_relative_evidence_path, validate_single_filename, verify_sha256_text,
            write_file_atomic, write_private_file_atomic,
        },
        sha256_hex,
    },
    guardrails::{check_retry_limit, validate_brief_document},
    ledger::{HeaderKind, LightHeader, ensure_light_header},
    routing::{UNKNOWN_FAMILY, configured_chain, select_verify_candidate},
};
use anulus_agent::{
    ApprovalDecision, ApprovalId, PermissionMode, SessionControls, SessionState, UserInputId,
    UserInputRequest, UserInputResponse,
};
use std::{
    ffi::OsStr,
    net::{TcpStream, ToSocketAddrs},
    os::unix::fs::PermissionsExt,
    sync::{Condvar, mpsc},
};
use subtle::ConstantTimeEq;

pub(super) const PEER_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const RELAY_LONG_POLL_WAIT_MS: u64 = 5_000;
const RELAY_BACKOFF_INITIAL: Duration = Duration::from_millis(100);
const RELAY_BACKOFF_MAX: Duration = Duration::from_secs(2);
const RELAY_MAX_DISCONNECT_WAIT: Duration = Duration::from_secs(REMOTE_JOB_TTL_SECS);
const ACK_MAX_ATTEMPTS: usize = 6;
const SEAL_BUNDLE_TIMEOUT: Duration = Duration::from_secs(120);
const CAP_VERIFY: &str = "federated_dispatch_verify";
const CAP_L3: &str = "federated_dispatch_l3";

/// Target-side runtime state for a job dispatched by a remote peer daemon.
pub(super) struct HostedRemoteJob {
    pub job_id: String,
    pub repo_id: String,
    pub repo_root: PathBuf,
    pub worktree_dir: PathBuf,
    pub worktree_branch: Option<String>,
    pub incoming_ref: Option<String>,
    pub remote_session_id: String,
    pub engine: String,
    pub requested_model: Option<String>,
    pub base_commit: String,
    pub execution_cwd: String,
    pub job_dir: PathBuf,
    pub report_path: PathBuf,
    pub evidence_dir: PathBuf,
    pub phase: RemoteJobPhase,
    pub sealing: bool,
    pub seal_epoch: u64,
    pub block_epoch: u64,
    pub applied_reply_ids: BTreeSet<String>,
    pub change_signal: Arc<(Mutex<u64>, Condvar)>,
    pub event_rx: Option<mpsc::Receiver<HostSessionEvent>>,
    pub events: VecDeque<RemoteJobEvent>,
    pub next_seq: u64,
    pub result: Option<RemoteJobResult>,
    pub result_bundle_path: Option<PathBuf>,
    pub aborted_explicitly: bool,
}

impl HostedRemoteJob {
    pub(super) fn notify_change(&self) {
        let (lock, cv) = &*self.change_signal;
        let mut seq = lock.lock().unwrap();
        *seq = seq.wrapping_add(1);
        cv.notify_all();
    }

    pub(super) fn drain_events(&mut self) -> bool {
        let Some(rx) = self.event_rx.as_ref() else {
            return false;
        };
        let mut disconnected = false;
        let mut drained = false;
        loop {
            match rx.try_recv() {
                Ok(event) => {
                    let seq = self.next_seq;
                    self.next_seq = self.next_seq.saturating_add(1);
                    self.events.push_back(RemoteJobEvent { seq, event });
                    while self.events.len() > MAX_RETAINED_EVENTS {
                        self.events.pop_front();
                    }
                    drained = true;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            self.event_rx = None;
        }
        if drained || disconnected {
            self.notify_change();
        }
        drained
    }

    fn events_after(&self, after_seq: u64) -> (Vec<RemoteJobEvent>, u64, bool, u64, u64) {
        let earliest_seq = self.events.front().map_or(0, |item| item.seq);
        let latest_seq = self.next_seq.saturating_sub(1);
        let mut out = Vec::new();
        let mut last_seq = after_seq;
        for item in &self.events {
            if item.seq > after_seq {
                last_seq = item.seq;
                out.push(item.clone());
                if out.len() >= MAX_POLL_EVENTS {
                    break;
                }
            }
        }
        let next = if out.is_empty() {
            latest_seq.max(after_seq)
        } else {
            last_seq
        };
        let has_more = self.events.back().is_some_and(|last| last.seq > next);
        (out, next, has_more, earliest_seq, latest_seq)
    }

    fn persisted_snapshot(&self) -> PersistedRemoteJob {
        PersistedRemoteJob {
            job_id: self.job_id.clone(),
            repo_id: self.repo_id.clone(),
            repo_root: self.repo_root.clone(),
            worktree_dir: Some(self.worktree_dir.clone()),
            worktree_branch: self.worktree_branch.clone(),
            incoming_ref: self.incoming_ref.clone(),
            remote_session_id: Some(self.remote_session_id.clone()),
            engine: Some(self.engine.clone()),
            requested_model: self.requested_model.clone(),
            base_commit: Some(self.base_commit.clone()),
            execution_cwd: Some(self.execution_cwd.clone()),
            phase: self.phase,
            updated_at_epoch_sec: now_epoch_sec(),
            result: self.result.clone(),
            result_bundle_path: self.result_bundle_path.clone(),
        }
    }
}

/// Frozen snapshot of target-side delivery metadata handed to an off-lock sealing worker.
pub(super) struct HostedSealTask {
    pub job_id: String,
    pub role: Role,
    pub access: AccessMode,
    pub repo_root: PathBuf,
    pub worktree_dir: PathBuf,
    pub worktree_branch: Option<String>,
    pub base_commit: String,
    pub job_dir: PathBuf,
    pub report_path: PathBuf,
    pub evidence_dir: PathBuf,
    pub path_env: Option<OsString>,
    pub seal_epoch: u64,
    pub aborted: bool,
    pub reason_code: ReasonCode,
    pub status: OutcomeStatus,
    pub summary: String,
    pub details: Value,
    pub artifact_version: Option<String>,
    pub report_present_path: Option<PathBuf>,
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub engine_session_id: Option<String>,
    pub usage: Option<crate::ledger::Usage>,
    pub duration_sec: Option<u64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub missing_outcome: bool,
    pub passed: bool,
    pub remote_job_store: Arc<RemoteJobStore>,
}

/// Deferred local-L3 -> remote-VERIFY launch request executed off the `State` mutex.
pub(super) struct PendingRemoteAutoVerify {
    pub parent_job_id: String,
    pub verify_host: String,
    pub delivery: JobResult,
}

/// Deferred off-lock remote cancel + ACK task (for `L2_HANDOFF` abort or offline local kill).
pub(super) struct PendingRemoteCancel {
    pub job_id: String,
    pub transport: DaemonTransport,
    pub home_dir: PathBuf,
}

/// Origin-side metadata for a job relayed to a remote peer daemon.
#[derive(Clone)]
pub(super) struct RemoteOriginJob {
    pub peer_id: String,
    pub verify_host: Option<String>,
    pub transport: DaemonTransport,
    pub home_dir: PathBuf,
    pub repo_id: String,
    pub repo_root: PathBuf,
    pub repo_subdir: Option<String>,
    pub base_commit: String,
    pub recent_commits: Vec<String>,
    pub bundle_source_ref: String,
    pub brief_filename: String,
    pub brief_text: String,
    pub brief_sha256: String,
    pub report_filename: String,
    pub l3_report_filename: Option<String>,
    pub l3_report_text: Option<String>,
    pub l3_report_sha256: Option<String>,
    pub verify_parent_engine: Option<String>,
    pub verify_parent_family: Option<String>,
    pub stack_override: Option<Vec<StackCandidate>>,
    pub model_override: Option<String>,
    pub permission_mode: Option<ProtocolPermissionMode>,
    pub remote_session_id: Option<String>,
    pub result_head_commit: Option<String>,
    pub imported_branch: Option<String>,
    pub wake: Arc<(Mutex<bool>, Condvar)>,
    pub relay_stop: Arc<AtomicBool>,
    pub active_client: Arc<Mutex<Option<Arc<DaemonClient>>>>,
    pub mode: protocol::NotifyMode,
    pub ack_parent_after_start: Option<(Box<RemoteOriginJob>, String)>,
}

impl RemoteOriginJob {
    pub(super) fn signal_stop(&self) {
        self.relay_stop.store(true, Ordering::Release);
        wake_relay(&self.wake);
        if let Some(client) = self.active_client.lock().unwrap().take() {
            client.detach();
        }
    }

    /// Release bulky launch payloads and parent copies once a remote job reaches terminal state,
    /// retaining only the lightweight provenance index required by follow-up manual verification.
    pub(super) fn compact_after_terminal(&mut self) {
        self.recent_commits.clear();
        self.recent_commits.shrink_to_fit();
        self.brief_text.clear();
        self.brief_text.shrink_to_fit();
        self.l3_report_text = None;
        self.stack_override = None;
        self.ack_parent_after_start = None;
        if let Some(client) = self.active_client.lock().unwrap().take() {
            client.detach();
        }
    }
}

#[derive(Clone)]
pub(super) struct RemoteSessionHandle {
    pub job_id: String,
    pub transport: DaemonTransport,
    pub home_dir: PathBuf,
    pub wake: Arc<(Mutex<bool>, Condvar)>,
}

type SessionWake = Arc<dyn Fn() + Send + Sync>;
type SessionSubscriber = (mpsc::Sender<HostSessionEvent>, Option<SessionWake>);

/// Origin-side proxy mirroring a live remote L3/VERIFY session into local overviews & event streams.
pub(super) struct RemoteProxySession {
    pub job_id: String,
    pub remote_session_id: Option<String>,
    pub transport: DaemonTransport,
    pub home_dir: PathBuf,
    pub wake: Arc<(Mutex<bool>, Condvar)>,
    pub relay_stop: Arc<AtomicBool>,
    pub active_client: Arc<Mutex<Option<Arc<DaemonClient>>>>,
    pub protocol: ProtocolSessionOverview,
    pub observed: Observability,
    pub pending_user_inputs: Vec<UserInputRequest>,
    pub events: VecDeque<HostSessionEvent>,
    pub subscribers: Vec<SessionSubscriber>,
    pub finished: bool,
}

impl RemoteProxySession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        job_id: String,
        access_mode: AccessMode,
        permission_mode: PermissionMode,
        transport: DaemonTransport,
        home_dir: PathBuf,
        wake: Arc<(Mutex<bool>, Condvar)>,
        relay_stop: Arc<AtomicBool>,
        active_client: Arc<Mutex<Option<Arc<DaemonClient>>>>,
    ) -> Self {
        Self {
            job_id,
            remote_session_id: None,
            transport,
            home_dir,
            wake,
            relay_stop,
            active_client,
            protocol: ProtocolSessionOverview {
                protocol: ProtocolKind::Acp,
                state: SessionState::Starting,
                pending_approvals: Vec::new(),
                pending_inbox_count: 0,
                queued_user_turns: Vec::new(),
                permission_mode,
                access_mode,
                permission_locked: true,
                can_switch_permission_live: false,
                controls: SessionControls::default(),
                active_turn: None,
                capabilities: None,
                engine_session_id: None,
                exit: None,
            },
            observed: Observability::default(),
            pending_user_inputs: Vec::new(),
            events: VecDeque::new(),
            subscribers: Vec::new(),
            finished: false,
        }
    }

    pub(super) fn signal_stop(&self) {
        self.relay_stop.store(true, Ordering::Release);
        wake_relay(&self.wake);
        if let Some(client) = self.active_client.lock().unwrap().take() {
            client.detach();
        }
    }

    pub(super) fn push_event(&mut self, event: HostSessionEvent) {
        self.events.push_back(event.clone());
        while self.events.len() > MAX_RETAINED_EVENTS {
            self.events.pop_front();
        }
        self.subscribers.retain(|(tx, wake)| {
            let ok = tx.send(event.clone()).is_ok();
            if let Some(wake) = wake {
                wake();
            }
            ok
        });
    }

    pub(super) fn subscribe(
        &mut self,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> (Vec<HostSessionEvent>, mpsc::Receiver<HostSessionEvent>) {
        let initial = self.events.iter().cloned().collect();
        let (tx, rx) = mpsc::channel();
        if !self.finished {
            self.subscribers.push((tx, wake));
        }
        (initial, rx)
    }

    pub(super) fn close_subscribers(&mut self) {
        self.finished = true;
        let subs = std::mem::take(&mut self.subscribers);
        for (tx, wake) in subs {
            drop(tx);
            if let Some(wake) = wake {
                wake();
            }
        }
    }
}

pub(super) struct PeerProbeSpec {
    pub peer_id: String,
    pub transport_kind: PeerTransport,
    pub tls_address: Option<String>,
    pub transport: Result<DaemonTransport>,
    pub home_dir: PathBuf,
}

pub(super) fn probe_peers(specs: Vec<PeerProbeSpec>, timeout: Duration) -> Vec<PeerSummary> {
    if specs.is_empty() {
        return Vec::new();
    }
    let mut handles = Vec::with_capacity(specs.len());
    for spec in specs {
        let handle = thread::Builder::new()
            .name("anulus-peer-probe".into())
            .spawn(move || probe_single_peer(spec, timeout));
        if let Ok(handle) = handle {
            handles.push(handle);
        }
    }
    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(summary) = handle.join() {
            results.push(summary);
        }
    }
    results.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
    results
}

fn probe_single_peer(spec: PeerProbeSpec, timeout: Duration) -> PeerSummary {
    let transport_label = match spec.transport_kind {
        PeerTransport::Ssh => "ssh",
        PeerTransport::Tls => "tls",
    }
    .to_owned();
    let offline = |error: String| PeerSummary {
        peer_id: spec.peer_id.clone(),
        transport: transport_label.clone(),
        online: false,
        host_id: None,
        os: None,
        arch: None,
        capabilities: Vec::new(),
        workspaces: Vec::new(),
        repos: Vec::new(),
        error: Some(error),
    };
    let transport = match spec.transport {
        Ok(transport) => transport,
        Err(error) => return offline(error.to_string()),
    };
    if spec.transport_kind == PeerTransport::Tls
        && let Some(addr) = spec.tls_address.as_deref()
        && let Err(error) = check_tcp_reachable(addr, timeout)
    {
        return offline(error);
    }
    let (tx, rx) = mpsc::channel();
    let home_dir = spec.home_dir;
    let _ = thread::Builder::new()
        .name("anulus-peer-hello".into())
        .spawn(move || {
            let res = DaemonClient::attach_transport(transport, home_dir, false).and_then(|c| {
                let hello = c.hello();
                c.detach();
                hello
            });
            let _ = tx.send(res);
        });
    match rx.recv_timeout(timeout) {
        Ok(Ok(hello)) => PeerSummary {
            peer_id: spec.peer_id,
            transport: transport_label,
            online: true,
            host_id: Some(hello.host_id),
            os: Some(hello.os),
            arch: Some(hello.arch),
            capabilities: hello.capabilities,
            workspaces: hello.workspaces,
            repos: hello.repos,
            error: None,
        },
        Ok(Err(error)) => offline(error.to_string()),
        Err(_) => offline("peer probe timed out".into()),
    }
}

fn check_tcp_reachable(address: &str, timeout: Duration) -> std::result::Result<(), String> {
    let addrs: Vec<_> = address
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .collect();
    if addrs.is_empty() {
        return Err("address resolved to no endpoints".into());
    }
    let per_addr = (timeout / addrs.len().max(1) as u32).max(Duration::from_millis(200));
    let mut last_err = None;
    for sock in addrs {
        match TcpStream::connect_timeout(&sock, per_addr) {
            Ok(stream) => {
                drop(stream);
                return Ok(());
            }
            Err(error) => last_err = Some(error),
        }
    }
    Err(last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "connection failed".into()))
}

fn wake_relay(wake: &(Mutex<bool>, Condvar)) {
    let (lock, cv) = wake;
    *lock.lock().unwrap() = true;
    cv.notify_all();
}

fn wait_relay_or_wake(wake: &(Mutex<bool>, Condvar), duration: Duration) {
    let (lock, cv) = wake;
    let mut signaled = lock.lock().unwrap();
    if !*signaled {
        let (guard, _) = cv.wait_timeout(signaled, duration).unwrap();
        signaled = guard;
    }
    *signaled = false;
}

/// Garbage-collect expired completed/unacked remote jobs, expired staging uploads,
/// orphan job directories, and orphan `refs/anulus/incoming/*` Git refs outside the `State` lock.
pub(super) fn gc_remote_jobs_for_state(
    state: &Arc<Mutex<State>>,
    store: &Arc<RemoteJobStore>,
) -> usize {
    let (active_ids, repo_roots, path_env) = {
        let guard = state.lock().unwrap();
        // Only genuinely running / gap_blocked / sealing hosted jobs pin their target artifacts;
        // completed unacked jobs become eligible for TTL expiration.
        let active: Vec<String> = guard
            .hosted_remote_jobs
            .iter()
            .filter(|(_, hosted)| hosted.phase != RemoteJobPhase::Complete || hosted.sealing)
            .map(|(id, _)| id.clone())
            .collect();
        let repos: Vec<PathBuf> = guard
            .config
            .level3
            .iter()
            .map(|entry| {
                entry
                    .workspace
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| entry.workspace.path.clone())
            })
            .collect();
        (active, repos, guard.options.path_env.clone())
    };

    let expired = store.maybe_gc(path_env.as_deref(), &active_ids, &repo_roots);
    if expired.is_empty() {
        return 0;
    }
    let count = expired.len();
    let mut guard = state.lock().unwrap();
    for job_id in expired {
        if let Some(hosted) = guard.hosted_remote_jobs.remove(&job_id) {
            let sid = hosted.remote_session_id;
            guard.exited.remove(&sid);
            guard.exited_order.retain(|old| old != &sid);
            guard.diagnostics.remove(&sid);
            guard.diagnostics.remove(&job_id);
            guard.locks.release(&job_id);
        }
    }
    guard.prune_completed_records();
    count
}

/// Create a local detached-HEAD read-only isolated worktree pinned to `commit_sha` for `VERIFY`.
pub(super) fn create_local_verify_worktree(
    path_env: Option<&OsStr>,
    data_dir: Option<&Path>,
    repo_root: &Path,
    repo_subdir: Option<&str>,
    task_id: &str,
    verify_job_id: &str,
    commit_sha: &str,
) -> Result<git::RemoteWorktree> {
    let base_dir = match data_dir {
        Some(dir) => dir.join("verify-worktrees").join(verify_job_id),
        None => std::env::temp_dir().join(format!("anulus-verify-{verify_job_id}")),
    };
    git::create_remote_job_worktree(
        path_env,
        git::RemoteWorktreeRequest {
            repo_root,
            worktree_dir: &base_dir,
            task_id,
            start_commit: commit_sha,
            repo_subdir,
            read_only: true,
            incoming_ref: None,
        },
    )
}

impl AnulusHost {
    pub(crate) fn peer_check_commits(
        &self,
        repo_id: &str,
        base_commit: &str,
        recent_commits: &[String],
    ) -> Result<PeerGitCheck> {
        let (repo_root, path_env) = self.resolve_target_repo(repo_id)?;
        let (has_base, common_ancestor) =
            git::check_commits(path_env.as_deref(), &repo_root, base_commit, recent_commits)?;
        Ok(PeerGitCheck {
            has_base,
            common_ancestor,
        })
    }

    pub(crate) fn peer_upload_git_bundle(
        &self,
        job_id: &str,
        repo_id: &str,
        chunk_index: u32,
        total_chunks: u32,
        data_base64: &str,
        total_sha256: &str,
    ) -> Result<bool> {
        let (repo_root, path_env) = self.resolve_target_repo(repo_id)?;
        self.remote_job_store.receive_bundle_chunk(
            path_env.as_deref(),
            BundleChunkUpload {
                job_id,
                repo_id,
                repo_root: &repo_root,
                chunk_index,
                total_chunks,
                data_base64,
                total_sha256,
            },
        )
    }

    pub(crate) fn peer_start_remote_job(&self, spec: RemoteJobSpec) -> Result<RemoteJobStarted> {
        validate_job_id(&spec.job_id)?;
        if !matches!(spec.role, Role::L3 | Role::Verify) {
            return Err(HostError::invalid("remote job role must be L3 or VERIFY"));
        }
        if !identifier(&spec.task_id) {
            return Err(HostError::invalid("invalid remote task_id"));
        }
        let version: BriefVersion = spec
            .brief_version
            .parse()
            .map_err(|_| HostError::invalid("invalid remote brief_version"))?;
        if !git::is_valid_git_oid(&spec.base_commit) {
            return Err(HostError::invalid("invalid remote base_commit OID"));
        }
        if spec.brief_text.len() > MAX_TEXT_ARTIFACT_BYTES {
            return Err(HostError::invalid("brief exceeds maximum size limit"));
        }
        verify_sha256_text(&spec.brief_text, &spec.brief_sha256, "brief")?;
        let brief_filename = validate_single_filename(&spec.brief_filename, "brief_filename")?;
        let report_filename = validate_single_filename(&spec.report_filename, "report_filename")?;
        let l3_report_spec = match (
            &spec.l3_report_filename,
            &spec.l3_report_text,
            &spec.l3_report_sha256,
        ) {
            (Some(name), Some(text), Some(sha)) => {
                if text.len() > MAX_TEXT_ARTIFACT_BYTES {
                    return Err(HostError::invalid("l3 report exceeds maximum size limit"));
                }
                verify_sha256_text(text, sha, "l3_report")?;
                Some((
                    validate_single_filename(name, "l3_report_filename")?,
                    text.clone(),
                ))
            }
            (None, None, None) => None,
            _ => {
                return Err(HostError::invalid(
                    "l3_report_filename, l3_report_text, and l3_report_sha256 must be supplied together",
                ));
            }
        };

        // Garbage-collect expired unacked remote jobs before allocating new resources.
        gc_remote_jobs_for_state(&self.state, &self.remote_job_store);

        // Idempotency: if this job_id was already started or finalized, return its persisted start metadata.
        if let Some(existing) = self.remote_job_store.get_persisted(&spec.job_id)
            && let (Some(remote_session_id), Some(execution_cwd), Some(engine), Some(base_commit)) = (
                existing.remote_session_id,
                existing.execution_cwd,
                existing.engine,
                existing.base_commit,
            )
        {
            return Ok(RemoteJobStarted {
                remote_session_id,
                execution_cwd,
                worktree_branch: existing.worktree_branch,
                engine,
                requested_model: existing.requested_model,
                base_commit,
            });
        }

        let (repo_root, governance_ws, path_env) = {
            let state = self.state.lock().unwrap();
            if state.hosted_remote_jobs.contains_key(&spec.job_id)
                || state.jobs.contains_key(&spec.job_id)
            {
                return Err(HostError::invalid("remote job_id already exists"));
            }
            let entry = state
                .config
                .level3
                .iter()
                .find(|entry| entry.workspace.id == spec.repo_id)
                .ok_or_else(|| {
                    HostError::invalid(format!(
                        "repository '{}' is not configured on target host",
                        spec.repo_id
                    ))
                })?;
            let root = entry
                .workspace
                .path
                .canonicalize()
                .unwrap_or_else(|_| entry.workspace.path.clone());
            (root, entry.level2.clone(), state.options.path_env.clone())
        };
        if git::worktree_toplevel(path_env.as_deref(), &repo_root)?.is_none() {
            return Err(HostError::invalid(format!(
                "configured level3 path {} is not a git repository",
                repo_root.display()
            )));
        }

        let incoming_ref = self
            .remote_job_store
            .take_incoming_ref(&spec.job_id)
            .map(|(_, ref_name)| ref_name);
        let access = if spec.role == Role::Verify {
            AccessMode::ReadOnly
        } else {
            spec.access_mode
        };
        let read_only = access == AccessMode::ReadOnly || spec.role == Role::Verify;

        let job_dir = match self.remote_job_store.ensure_job_dir(&spec.job_id) {
            Ok(dir) => dir,
            Err(error) => {
                if let Some(ref_name) = incoming_ref.as_deref() {
                    git::delete_incoming_ref(path_env.as_deref(), &repo_root, ref_name);
                }
                return Err(error);
            }
        };
        let wt_dir = job_dir.join("worktree");
        let worktree = match git::create_remote_job_worktree(
            path_env.as_deref(),
            git::RemoteWorktreeRequest {
                repo_root: &repo_root,
                worktree_dir: &wt_dir,
                task_id: &spec.task_id,
                start_commit: &spec.base_commit,
                repo_subdir: spec.repo_subdir.as_deref(),
                read_only,
                incoming_ref: incoming_ref.clone(),
            },
        ) {
            Ok(wt) => wt,
            Err(error) => {
                if let Some(ref_name) = incoming_ref.as_deref() {
                    git::delete_incoming_ref(path_env.as_deref(), &repo_root, ref_name);
                }
                let _ = fs::remove_dir_all(&job_dir);
                return Err(error);
            }
        };

        let stage_result = (|| -> Result<TaskPaths> {
            let brief_path = job_dir.join("brief").join(&brief_filename);
            write_private_file_atomic(&brief_path, spec.brief_text.as_bytes())
                .map_err(HostError::operation)?;
            let _ = fs::set_permissions(&brief_path, fs::Permissions::from_mode(0o400));
            let evidence_dir = job_dir.join("evidence");
            fs::create_dir_all(&evidence_dir).map_err(HostError::operation)?;
            fs::set_permissions(&evidence_dir, fs::Permissions::from_mode(0o700))
                .map_err(HostError::operation)?;

            let (report_path, verify_report_path) = if spec.role == Role::Verify {
                let l3_report_path = match l3_report_spec {
                    Some((name, text)) => {
                        let p = job_dir.join("l3-report").join(name);
                        write_private_file_atomic(&p, text.as_bytes())
                            .map_err(HostError::operation)?;
                        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o400));
                        p
                    }
                    None => job_dir.join("l3-report").join("unused-l3-report.md"),
                };
                let verify_dir = job_dir.join("report");
                fs::create_dir_all(&verify_dir).map_err(HostError::operation)?;
                fs::set_permissions(&verify_dir, fs::Permissions::from_mode(0o700))
                    .map_err(HostError::operation)?;
                (l3_report_path, verify_dir.join(&report_filename))
            } else {
                let report_dir = job_dir.join("report");
                fs::create_dir_all(&report_dir).map_err(HostError::operation)?;
                fs::set_permissions(&report_dir, fs::Permissions::from_mode(0o700))
                    .map_err(HostError::operation)?;
                let verify_dir = job_dir.join("verify-report");
                fs::create_dir_all(&verify_dir).map_err(HostError::operation)?;
                fs::set_permissions(&verify_dir, fs::Permissions::from_mode(0o700))
                    .map_err(HostError::operation)?;
                (
                    report_dir.join(&report_filename),
                    verify_dir.join(format!("verify-{report_filename}")),
                )
            };
            Ok(TaskPaths {
                brief: brief_path,
                report: report_path,
                verify_report: verify_report_path,
                evidence: evidence_dir,
            })
        })();
        let paths = match stage_result {
            Ok(paths) => paths,
            Err(error) => {
                git::cleanup_remote_worktree(
                    path_env.as_deref(),
                    &repo_root,
                    &worktree.worktree_dir,
                    worktree.branch.as_deref(),
                    worktree.incoming_ref.as_deref(),
                );
                let _ = fs::remove_dir_all(&job_dir);
                return Err(error);
            }
        };

        let mut state = self.state.lock().unwrap();
        let stack = (|| -> Result<SelectedStack> {
            if spec.role == Role::Verify {
                let mut overrides = spec.stack_override.clone().unwrap_or_default();
                if let Some(model) = spec.model_override.as_ref() {
                    if overrides.is_empty() {
                        overrides = configured_chain(&state.config.profiles, &spec.profile, true)
                            .cloned()
                            .unwrap_or_default();
                    }
                    if overrides.is_empty() {
                        return Err(HostError::invalid(
                            "verification model override requires a configured route",
                        ));
                    }
                    for candidate in &mut overrides {
                        if candidate.model.as_ref() != Some(model) {
                            candidate.model_family = None;
                        }
                        candidate.model = Some(model.clone());
                    }
                }
                if let Some(parent_engine) = spec.verify_parent_engine.as_deref() {
                    select_verify_candidate(
                        &state.config,
                        &spec.profile,
                        parent_engine,
                        spec.verify_parent_family
                            .as_deref()
                            .unwrap_or(UNKNOWN_FAMILY),
                        Some(&overrides),
                    )
                    .map_err(HostError::operation)
                } else {
                    crate::routing::select_ordered_candidate(
                        &state.config,
                        &spec.profile,
                        spec.stack_override.as_deref(),
                        spec.model_override.as_deref(),
                        true,
                    )
                    .map_err(HostError::operation)
                }
            } else {
                crate::routing::select_ordered_candidate(
                    &state.config,
                    &spec.profile,
                    spec.stack_override.as_deref(),
                    spec.model_override.as_deref(),
                    false,
                )
                .map_err(HostError::operation)
            }
        })();
        let stack = match stack {
            Ok(stack) => stack,
            Err(error) => {
                drop(state);
                git::cleanup_remote_worktree(
                    path_env.as_deref(),
                    &repo_root,
                    &worktree.worktree_dir,
                    worktree.branch.as_deref(),
                    worktree.incoming_ref.as_deref(),
                );
                let _ = fs::remove_dir_all(&job_dir);
                return Err(error);
            }
        };

        let remote_session_id = new_id("sess")?;
        let reserved_report = dispatch::result_path(spec.role, &paths).to_path_buf();
        let evidence_dir = paths.evidence.clone();
        let mut job = Job {
            id: spec.job_id.clone(),
            session_id: remote_session_id.clone(),
            caller_session: format!("remote_origin:{}", spec.job_id),
            workspace: governance_ws,
            target: spec.repo_id.clone(),
            role: spec.role,
            task: spec.task_id.clone(),
            version,
            tier: spec.tier,
            kind: spec.kind,
            access,
            cwd: worktree.execution_cwd.clone(),
            lock_path: worktree.worktree_dir.clone(),
            paths,
            chain: vec![spec.origin_host_id.clone(), spec.repo_id.clone()],
            stack: stack.clone(),
            profile: spec.profile.clone(),
            proxy: spec.proxy_override.clone(),
            batch: spec.batch_id.clone(),
            parent: spec.parent_job_id.clone(),
            auto_verify: false,
            verify_profile: None,
            verify_host: None,
            phase: Phase::Running,
            started: Some(Instant::now()),
            summary: spec.summary.clone(),
            result: None,
            gap_replies: 0,
            block_epoch: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            verify_worktree: None,
            worktree_branch: worktree.branch.clone(),
            delivery_meta: None,
            read_only_snapshot: None,
        };

        let change_signal = Arc::new((Mutex::new(0u64), Condvar::new()));
        let wake_signal = change_signal.clone();
        let wake_supervisor = state.supervisor_thread.clone();
        let event_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let (lock, cv) = &*wake_signal;
            let mut seq = lock.lock().unwrap();
            *seq = seq.wrapping_add(1);
            cv.notify_all();
            if let Some(sup) = wake_supervisor.lock().unwrap().as_ref() {
                sup.unpark();
            }
        });

        let start_res = (|| -> Result<mpsc::Receiver<HostSessionEvent>> {
            job.access = state
                .locks
                .acquire(&job.lock_path, &job.id, job.role, job.access)?;
            if read_only {
                let report = dispatch::result_path(job.role, &job.paths);
                job.read_only_snapshot = git::capture_read_only_snapshot(
                    state.options.path_env.as_deref(),
                    &job.cwd,
                    report,
                    &job.paths.evidence,
                )?
                .map(Arc::new);
            }
            let hosted = HostedRemoteJob {
                job_id: spec.job_id.clone(),
                repo_id: spec.repo_id.clone(),
                repo_root: repo_root.clone(),
                worktree_dir: worktree.worktree_dir.clone(),
                worktree_branch: worktree.branch.clone(),
                incoming_ref: worktree.incoming_ref.clone(),
                remote_session_id: remote_session_id.clone(),
                engine: stack.engine.clone(),
                requested_model: stack.model.clone(),
                base_commit: spec.base_commit.clone(),
                execution_cwd: path_value(&worktree.execution_cwd)?,
                job_dir: job_dir.clone(),
                report_path: reserved_report,
                evidence_dir,
                phase: RemoteJobPhase::Running,
                sealing: false,
                seal_epoch: 0,
                block_epoch: 0,
                applied_reply_ids: BTreeSet::new(),
                change_signal,
                event_rx: None,
                events: VecDeque::new(),
                next_seq: 1,
                result: None,
                result_bundle_path: None,
                aborted_explicitly: false,
            };
            state.hosted_remote_jobs.insert(spec.job_id.clone(), hosted);
            state.spawn(SessionLaunch {
                id: &job.session_id,
                role: job.role,
                workspace: &job.target,
                cwd: &job.cwd,
                stack: &job.stack,
                proxy_override: &job.proxy,
                chain: &job.chain,
                job: Some(&job),
                label: None,
                external_id: None,
                permission_mode: spec.permission_mode,
                reuse_history: false,
            })?;
            let (_, rx) = state
                .protocols
                .get(&job.session_id)
                .expect("spawned protocol session")
                .subscribe_with_wake(Some(event_wake));
            Ok(rx)
        })();

        let rx = match start_res {
            Ok(rx) => rx,
            Err(error) => {
                state.hosted_remote_jobs.remove(&spec.job_id);
                state.discard_launch(&remote_session_id);
                state.locks.release(&spec.job_id);
                drop(state);
                git::cleanup_remote_worktree(
                    path_env.as_deref(),
                    &repo_root,
                    &worktree.worktree_dir,
                    worktree.branch.as_deref(),
                    worktree.incoming_ref.as_deref(),
                );
                let _ = fs::remove_dir_all(&job_dir);
                return Err(error);
            }
        };

        let persisted = {
            let hosted = state
                .hosted_remote_jobs
                .get_mut(&spec.job_id)
                .expect("hosted job inserted");
            hosted.event_rx = Some(rx);
            hosted.persisted_snapshot()
        };
        let execution_cwd = persisted.execution_cwd.clone().unwrap_or_default();
        if let Err(error) = self.remote_job_store.put_persisted(persisted) {
            state.hosted_remote_jobs.remove(&spec.job_id);
            state.discard_launch(&remote_session_id);
            state.locks.release(&spec.job_id);
            drop(state);
            git::cleanup_remote_worktree(
                path_env.as_deref(),
                &repo_root,
                &worktree.worktree_dir,
                worktree.branch.as_deref(),
                worktree.incoming_ref.as_deref(),
            );
            let _ = fs::remove_dir_all(&job_dir);
            return Err(error);
        }

        state.jobs.insert(job.id.clone(), job);
        state.activate_protocol(&remote_session_id);
        Ok(RemoteJobStarted {
            remote_session_id,
            execution_cwd,
            worktree_branch: worktree.branch,
            engine: stack.engine,
            requested_model: stack.model,
            base_commit: spec.base_commit,
        })
    }

    pub(crate) fn peer_poll_remote_job(
        &self,
        job_id: &str,
        after_seq: u64,
        wait_ms: u64,
    ) -> Result<RemoteJobPoll> {
        validate_job_id(job_id)?;
        let clamped_wait = Duration::from_millis(wait_ms.min(MAX_LONG_POLL_WAIT_MS));
        let deadline = Instant::now() + clamped_wait;
        loop {
            let wait_target = {
                let mut state = self.state.lock().unwrap();
                if let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) {
                    hosted.drain_events();
                    let (events, next_seq, has_more_events, earliest_seq, latest_seq) =
                        hosted.events_after(after_seq);
                    let remote_session_id = hosted.remote_session_id.clone();
                    let phase = hosted.phase;
                    let block_epoch = hosted.block_epoch;
                    let result = hosted.result.clone();
                    let change_signal = hosted.change_signal.clone();
                    let _ = hosted;
                    let protocol = state.protocol_overview(&remote_session_id);
                    let observed = state.live_observability(&remote_session_id);
                    let pending_approvals = protocol
                        .as_ref()
                        .map(|p| p.pending_approvals.clone())
                        .unwrap_or_default();
                    let pending_user_inputs = state
                        .protocols
                        .get(&remote_session_id)
                        .map(ProtocolSession::pending_user_inputs)
                        .unwrap_or_default();

                    let now = Instant::now();
                    let should_return = !events.is_empty()
                        || phase != RemoteJobPhase::Running
                        || !pending_approvals.is_empty()
                        || !pending_user_inputs.is_empty()
                        || clamped_wait.is_zero()
                        || now >= deadline
                        || state.is_shutting_down();
                    if should_return {
                        return Ok(RemoteJobPoll {
                            job_id: job_id.to_owned(),
                            phase,
                            remote_session_id,
                            events,
                            next_seq,
                            has_more_events,
                            earliest_seq,
                            latest_seq,
                            block_epoch,
                            protocol,
                            observed,
                            pending_approvals,
                            pending_user_inputs,
                            result,
                        });
                    }
                    let seen_seq = *change_signal.0.lock().unwrap();
                    Some((
                        change_signal,
                        seen_seq,
                        deadline.saturating_duration_since(now),
                    ))
                } else {
                    None
                }
            };

            let Some((change_signal, seen_seq, remaining)) = wait_target else {
                if let Some(persisted) = self.remote_job_store.get_persisted(job_id) {
                    return Ok(RemoteJobPoll {
                        job_id: persisted.job_id,
                        phase: persisted.phase,
                        remote_session_id: persisted.remote_session_id.unwrap_or_default(),
                        events: Vec::new(),
                        next_seq: after_seq,
                        has_more_events: false,
                        earliest_seq: 0,
                        latest_seq: after_seq,
                        block_epoch: 0,
                        protocol: None,
                        observed: None,
                        pending_approvals: Vec::new(),
                        pending_user_inputs: Vec::new(),
                        result: persisted.result,
                    });
                }
                return Err(HostError::invalid(format!("unknown remote job: {job_id}")));
            };

            let (lock, cv) = &*change_signal;
            let guard = lock.lock().unwrap();
            if *guard == seen_seq && !self.stopping.load(Ordering::Acquire) {
                let slice = remaining.min(Duration::from_millis(500));
                let _ = cv.wait_timeout(guard, slice);
            }
        }
    }

    pub(crate) fn peer_remote_job_approval(
        &self,
        job_id: &str,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<()> {
        validate_job_id(job_id)?;
        let state = self.state.lock().unwrap();
        let hosted = state
            .hosted_remote_jobs
            .get(job_id)
            .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
        let session_id = hosted.remote_session_id.clone();
        let res = state
            .protocol_session(&session_id)?
            .decide(approval_id, decision);
        hosted.notify_change();
        res
    }

    pub(crate) fn peer_remote_job_user_input(
        &self,
        job_id: &str,
        id: UserInputId,
        response: UserInputResponse,
    ) -> Result<()> {
        validate_job_id(job_id)?;
        let (reply, filter, change_signal) = {
            let state = self.state.lock().unwrap();
            let hosted = state
                .hosted_remote_jobs
                .get(job_id)
                .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
            let session_id = hosted.remote_session_id.clone();
            let reply = state
                .protocol_session(&session_id)?
                .respond_user_input(id, response)?;
            (
                reply,
                state.output_filter.clone(),
                hosted.change_signal.clone(),
            )
        };
        let res = reply
            .recv()
            .map_err(HostError::operation)?
            .map_err(|mut error| {
                filter.redact_error(&mut error);
                if error.code == anulus_agent::ErrorCode::InvalidInput {
                    HostError::invalid(error.to_string())
                } else {
                    HostError::operation(error)
                }
            });
        let (lock, cv) = &*change_signal;
        let mut seq = lock.lock().unwrap();
        *seq = seq.wrapping_add(1);
        cv.notify_all();
        res
    }

    pub(crate) fn peer_remote_job_reply(
        &self,
        job_id: &str,
        action: &str,
        message: &str,
        whitelist_additions: &[String],
        expected_block_epoch: Option<u64>,
        reply_id: Option<&str>,
    ) -> Result<Value> {
        validate_job_id(job_id)?;
        let mut state = self.state.lock().unwrap();
        let hosted = state
            .hosted_remote_jobs
            .get(job_id)
            .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
        if hosted.phase == RemoteJobPhase::Complete || hosted.sealing {
            return Err(HostError::invalid("remote job is already complete"));
        }
        if let Some(rid) = reply_id
            && hosted.applied_reply_ids.contains(rid)
        {
            return Ok(json!({
                "ok": true,
                "job_id": job_id,
                "status": if action == "abort" { "aborted" } else { "running" },
                "idempotent": true,
            }));
        }
        if let Some(expected) = expected_block_epoch
            && hosted.block_epoch != expected
        {
            return Err(HostError::invalid(format!(
                "stale gap_blocked epoch (expected {}, current {})",
                expected, hosted.block_epoch
            )));
        }
        let job = state
            .jobs
            .get(job_id)
            .filter(|job| job.role == Role::L3 && job.phase == Phase::GapBlocked)
            .cloned()
            .ok_or_else(|| HostError::invalid("remote job is not paused in gap_blocked"))?;
        match action {
            "resume" => {
                for raw in whitelist_additions {
                    let path =
                        resolve_under(&job.cwd, Path::new(raw)).map_err(HostError::operation)?;
                    if path == job.cwd {
                        return Err(HostError::invalid(
                            "whitelist addition must name a child path",
                        ));
                    }
                }
                let envelope = format!(
                    "[ANULUS CLARIFICATION] job={} brief={} whitelist_additions={} | {}",
                    job.id,
                    job.version,
                    json!(whitelist_additions),
                    line_text(message)
                );
                state.protocol_session(&job.session_id)?.enqueue_after(
                    envelope,
                    TurnOrigin::Reply,
                    None,
                    || Ok(()),
                )?;
                let live = state.jobs.get_mut(&job.id).expect("job exists");
                live.phase = Phase::Running;
                live.result = None;
                live.gap_notified_turn = None;
                live.gap_replies += 1;
                let persisted = {
                    let hosted = state
                        .hosted_remote_jobs
                        .get_mut(job_id)
                        .expect("hosted job exists");
                    hosted.phase = RemoteJobPhase::Running;
                    hosted.result = None;
                    if let Some(rid) = reply_id {
                        hosted.applied_reply_ids.insert(rid.to_owned());
                    }
                    hosted.notify_change();
                    hosted.persisted_snapshot()
                };
                self.remote_job_store.put_persisted(persisted)?;
                Ok(json!({"ok": true, "job_id": job.id, "status": "running"}))
            }
            "abort" => {
                if let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) {
                    hosted.aborted_explicitly = true;
                    if let Some(rid) = reply_id {
                        hosted.applied_reply_ids.insert(rid.to_owned());
                    }
                    hosted.notify_change();
                }
                if state.protocols.contains_key(&job.session_id) {
                    state.kill_live_session(&job.session_id)?;
                } else {
                    state.registry.revoke(&job.session_id);
                    let mut result = JobResult::internal(ReasonCode::HumanGate, message);
                    result.aborted = true;
                    result.observed = state.observed(&job);
                    state.finish(&job.id, result);
                }
                Ok(json!({"ok": true, "job_id": job.id, "status": "aborted"}))
            }
            _ => Err(HostError::invalid(
                "remote job reply action must be 'resume' or 'abort'",
            )),
        }
    }

    pub(crate) fn peer_cancel_remote_job(&self, job_id: &str, abort: bool) -> Result<()> {
        validate_job_id(job_id)?;
        let mut state = self.state.lock().unwrap();
        let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) else {
            // Idempotent: if already finalized & persisted, cancelling an already-complete job is a no-op.
            if self.remote_job_store.get_persisted(job_id).is_some() {
                return Ok(());
            }
            return Err(HostError::invalid(format!(
                "unknown live remote job: {job_id}"
            )));
        };
        let session_id = hosted.remote_session_id.clone();
        if abort {
            hosted.aborted_explicitly = true;
            hosted.notify_change();
            if state.protocols.contains_key(&session_id) {
                state.kill_live_session(&session_id)
            } else if let Some(job) = state.jobs.get(job_id).cloned()
                && job.phase != Phase::Complete
            {
                state.registry.revoke(&session_id);
                let mut result =
                    JobResult::internal(ReasonCode::HumanGate, "cancelled by origin host");
                result.aborted = true;
                result.observed = state.observed(&job);
                state.finish(&job.id, result);
                Ok(())
            } else {
                Ok(())
            }
        } else {
            hosted.notify_change();
            state.protocol_session(&session_id)?.cancel()
        }
    }

    pub(crate) fn peer_download_result_bundle(
        &self,
        job_id: &str,
        chunk_index: u32,
    ) -> Result<RemoteBundleChunk> {
        validate_job_id(job_id)?;
        self.remote_job_store
            .read_result_bundle_chunk(job_id, chunk_index)
    }

    pub(crate) fn peer_ack_remote_job(&self, job_id: &str) -> Result<()> {
        validate_job_id(job_id)?;
        let (cleanup_info, path_env) = {
            let mut state = self.state.lock().unwrap();
            if let Some(hosted) = state.hosted_remote_jobs.get(job_id) {
                if hosted.phase != RemoteJobPhase::Complete || hosted.sealing {
                    return Err(HostError::invalid(
                        "cannot acknowledge an unfinished remote job",
                    ));
                }
                let sid = hosted.remote_session_id.clone();
                let info = (
                    hosted.repo_root.clone(),
                    hosted.worktree_dir.clone(),
                    hosted.worktree_branch.clone(),
                    hosted.incoming_ref.clone(),
                );
                hosted.notify_change();
                state.hosted_remote_jobs.remove(job_id);
                state.exited.remove(&sid);
                state.exited_order.retain(|old| old != &sid);
                state.diagnostics.remove(&sid);
                state.diagnostics.remove(job_id);
                state.locks.release(job_id);
                (Some(info), state.options.path_env.clone())
            } else {
                (None, state.options.path_env.clone())
            }
        };
        let persisted = self.remote_job_store.remove_persisted(job_id);
        if let Some((repo_root, wt_dir, branch, incoming_ref)) = cleanup_info {
            git::cleanup_remote_worktree(
                path_env.as_deref(),
                &repo_root,
                &wt_dir,
                branch.as_deref(),
                incoming_ref.as_deref(),
            );
        } else if let Some(record) = persisted {
            if let Some(wt) = record.worktree_dir.as_deref() {
                git::cleanup_remote_worktree(
                    path_env.as_deref(),
                    &record.repo_root,
                    wt,
                    record.worktree_branch.as_deref(),
                    record.incoming_ref.as_deref(),
                );
            } else if let Some(incoming) = record.incoming_ref.as_deref() {
                git::delete_incoming_ref(path_env.as_deref(), &record.repo_root, incoming);
            }
        }
        self.remote_job_store.cleanup_job_dir(job_id);
        Ok(())
    }

    pub(crate) fn has_unacked_remote_jobs(&self) -> bool {
        self.remote_job_store.has_unacked_jobs()
            || !self.state.lock().unwrap().hosted_remote_jobs.is_empty()
    }

    fn resolve_target_repo(&self, repo_id: &str) -> Result<(PathBuf, Option<OsString>)> {
        let state = self.state.lock().unwrap();
        let entry = state
            .config
            .level3
            .iter()
            .find(|entry| entry.workspace.id == repo_id)
            .ok_or_else(|| {
                HostError::invalid(format!(
                    "repository '{repo_id}' is not configured on target host"
                ))
            })?;
        let root = entry
            .workspace
            .path
            .canonicalize()
            .unwrap_or_else(|_| entry.workspace.path.clone());
        Ok((root, state.options.path_env.clone()))
    }
}

impl State {
    pub(super) fn is_hosted_remote_job(&self, job_id: &str) -> bool {
        self.hosted_remote_jobs.contains_key(job_id)
    }

    pub(super) fn is_remote_job(&self, job_id: &str) -> bool {
        self.remote_jobs.contains_key(job_id)
    }

    pub(super) fn remote_session_handle(&self, session_id: &str) -> Option<RemoteSessionHandle> {
        let proxy = self.remote_sessions.get(session_id)?;
        Some(RemoteSessionHandle {
            job_id: proxy.job_id.clone(),
            transport: proxy.transport.clone(),
            home_dir: proxy.home_dir.clone(),
            wake: proxy.wake.clone(),
        })
    }

    pub(super) fn peer_probe_specs(&self) -> Vec<PeerProbeSpec> {
        let home_dir = self.config.home_dir().to_path_buf();
        self.config
            .peers
            .iter()
            .map(|(peer_id, peer)| PeerProbeSpec {
                peer_id: peer_id.clone(),
                transport_kind: peer.transport,
                tls_address: peer.address.clone(),
                transport: DaemonTransport::from_peer(
                    peer_id,
                    &self.config,
                    self.data_dir.as_deref(),
                ),
                home_dir: home_dir.clone(),
            })
            .collect()
    }

    pub(super) fn mark_hosted_remote_job_gap_blocked(&mut self, job_id: &str, result: &JobResult) {
        let Some(job) = self.jobs.get(job_id).cloned() else {
            return;
        };
        let model_family = result
            .observed
            .model
            .as_deref()
            .map(|model| self.observed_family(&job, model));
        let wire_result = RemoteJobResult {
            status: result.status,
            aborted: result.aborted,
            reason_code: result.reason,
            summary: self.output_filter.text(result.summary.clone()),
            artifact_version: result.artifact.clone(),
            details: {
                let mut d = result.details.clone();
                self.output_filter.scrub_value(&mut d);
                d
            },
            engine: job.stack.engine.clone(),
            model: result.observed.model.clone(),
            model_family,
            engine_session_id: result.observed.engine_session_id.clone(),
            usage: result.observed.usage.clone(),
            duration_sec: job.started.map(|start| start.elapsed().as_secs()),
            exit_code: None,
            signal: None,
            missing_outcome: result.missing_outcome,
            passed: result.passed,
            report_text: None,
            report_sha256: None,
            evidence: Vec::new(),
            result_head_commit: None,
            has_result_bundle: false,
            result_bundle_bytes: 0,
            result_bundle_sha256: None,
            bundle_state: RemoteBundleState::NoChanges,
            preserve_target_artifacts: false,
        };
        let store = self.remote_job_store.clone();
        if let Some(hosted) = self.hosted_remote_jobs.get_mut(job_id) {
            hosted.drain_events();
            hosted.phase = RemoteJobPhase::GapBlocked;
            hosted.block_epoch = hosted.block_epoch.saturating_add(1).max(job.block_epoch);
            hosted.result = Some(wire_result);
            let persisted = hosted.persisted_snapshot();
            hosted.notify_change();
            let _ = store.put_persisted(persisted);
        }
    }

    /// Freeze delivery metadata under the `State` lock and enqueue off-lock sealing (git status,
    /// report validation, evidence scanning, `git bundle create`, SHA-256 digests, and `state.json`
    /// persistence) so the global host mutex is never held during disk or Git I/O.
    pub(super) fn queue_hosted_remote_job_seal(&mut self, job_id: &str, result: &JobResult) {
        let Some(job) = self.jobs.get(job_id).cloned() else {
            return;
        };
        let model_family = result
            .observed
            .model
            .as_deref()
            .map(|model| self.observed_family(&job, model));
        let path_env = self.options.path_env.clone();
        let store = self.remote_job_store.clone();
        let summary = self.output_filter.text(result.summary.clone());
        let mut details = result.details.clone();
        self.output_filter.scrub_value(&mut details);
        let Some(hosted) = self.hosted_remote_jobs.get_mut(job_id) else {
            return;
        };
        hosted.drain_events();
        hosted.sealing = true;
        hosted.seal_epoch = hosted.seal_epoch.saturating_add(1);
        let aborted = result.aborted || hosted.aborted_explicitly;
        let reason_code = if hosted.aborted_explicitly && !result.aborted {
            ReasonCode::HumanGate
        } else {
            result.reason
        };
        let task = HostedSealTask {
            job_id: job_id.to_owned(),
            role: job.role,
            access: job.access,
            repo_root: hosted.repo_root.clone(),
            worktree_dir: hosted.worktree_dir.clone(),
            worktree_branch: hosted.worktree_branch.clone(),
            base_commit: hosted.base_commit.clone(),
            job_dir: hosted.job_dir.clone(),
            report_path: hosted.report_path.clone(),
            evidence_dir: hosted.evidence_dir.clone(),
            path_env,
            seal_epoch: hosted.seal_epoch,
            aborted,
            reason_code,
            status: result.status,
            summary,
            details,
            artifact_version: result.artifact.clone(),
            report_present_path: result.report.clone(),
            engine: job.stack.engine.clone(),
            model: result.observed.model.clone(),
            model_family,
            engine_session_id: result.observed.engine_session_id.clone(),
            usage: result.observed.usage.clone(),
            duration_sec: job.started.map(|start| start.elapsed().as_secs()),
            exit_code: result
                .details
                .get("exit_code")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            signal: result
                .details
                .get("signal")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok()),
            missing_outcome: result.missing_outcome,
            passed: result.passed && !aborted,
            remote_job_store: store,
        };
        self.pending_remote_seals.push(task);
        self.unpark_supervisor();
    }

    pub(super) fn queue_local_to_remote_auto_verify(
        &mut self,
        parent: &Job,
        verify_host: &str,
        delivery: JobResult,
    ) {
        self.pending_remote_auto_verifies
            .push(PendingRemoteAutoVerify {
                parent_job_id: parent.id.clone(),
                verify_host: verify_host.to_owned(),
                delivery,
            });
        self.unpark_supervisor();
    }

    pub(super) fn abort_remote_child(&mut self, child: &Job, summary: &str) {
        if let Some(proxy) = self.remote_sessions.get(&child.session_id) {
            proxy.signal_stop();
        }
        if let Some(meta) = self.remote_jobs.get(&child.id) {
            meta.signal_stop();
            let cancel = PendingRemoteCancel {
                job_id: child.id.clone(),
                transport: meta.transport.clone(),
                home_dir: meta.home_dir.clone(),
            };
            self.pending_remote_cancels.push(cancel);
            self.unpark_supervisor();
        }
        let _ = self.origin_remote_store.update(&child.id, |rec| {
            rec.stage = OriginRemoteStage::PendingCancel;
            rec.last_error = Some(summary.to_owned());
        });
        retire_remote_proxy_to_exited(self, &child.session_id, &child.id, true, None, None);
        if let Some(rm) = self.remote_jobs.get_mut(&child.id) {
            rm.compact_after_terminal();
        }
        self.locks.release(&child.id);
    }

    pub(super) fn validate_hosted_report_path(
        &self,
        job: &Job,
        candidate: &Path,
    ) -> Result<PathBuf> {
        let hosted = self
            .hosted_remote_jobs
            .get(&job.id)
            .ok_or_else(|| HostError::invalid("missing hosted remote job metadata"))?;
        let meta = fs::symlink_metadata(candidate)
            .map_err(|error| HostError::invalid(format!("report file unavailable: {error}")))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(HostError::invalid(
                "outcome report must be a regular file (not a symlink)",
            ));
        }
        let canon = candidate.canonicalize().map_err(HostError::operation)?;
        let expected_canon = hosted
            .report_path
            .canonicalize()
            .unwrap_or_else(|_| hosted.report_path.clone());
        if canon != expected_canon || !canon.starts_with(&hosted.job_dir) {
            return Err(HostError::invalid(
                "outcome report must match the reserved report path",
            ));
        }
        Ok(expected_canon)
    }
}

/// Perform target-side sealing off the `State` mutex and commit the finalized `RemoteJobResult`
/// back into `State` under generation guard `seal_epoch`.
pub(super) fn run_hosted_seal(state: Arc<Mutex<State>>, task: HostedSealTask) {
    let path_env = task.path_env.as_deref();
    let mut seal_errors: Vec<String> = Vec::new();
    let mut preserve_target_artifacts = false;
    let mut details = if task.details.is_object() {
        task.details
    } else {
        json!({})
    };

    // 1. Validate & read report artifact (by final byte count after light-header prepending).
    let report_required = !task.aborted
        && (task.report_present_path.is_some()
            || matches!(
                task.status,
                OutcomeStatus::Delivered | OutcomeStatus::Passed | OutcomeStatus::Rework
            ));
    let (report_text, report_sha256) = if report_required {
        let expected_match = task
            .report_present_path
            .as_deref()
            .is_none_or(|p| p == task.report_path);
        if !expected_match {
            preserve_target_artifacts = true;
            seal_errors.push("outcome report path does not match reserved path".into());
            (None, None)
        } else {
            match read_bounded_utf8_report(&task.report_path) {
                Ok(text) => {
                    let sha = sha256_hex(text.as_bytes());
                    (Some(text), Some(sha))
                }
                Err(err) => {
                    preserve_target_artifacts = true;
                    seal_errors.push(format!("report artifact failed sealing check: {err}"));
                    (None, None)
                }
            }
        }
    } else {
        // Even on failure/exit, if a report file was written on disk (e.g. rejected oversize
        // report), preserve target artifacts so the unique copy is never silently wiped.
        if !task.aborted && task.report_path.is_file() {
            preserve_target_artifacts = true;
        }
        (None, None)
    };

    // 2. Scan evidence off-lock.
    let evidence = collect_evidence_files(&task.evidence_dir);

    // 3. Enforce worktree cleanliness and package result git bundle for write L3 jobs.
    let mut bundle_state = RemoteBundleState::NoChanges;
    let (result_head_commit, result_bundle_path, result_bundle_bytes, result_bundle_sha256) =
        if task.access == AccessMode::Write && task.role == Role::L3 {
            let dirty_check = git::uncommitted_status_entries(path_env, &task.worktree_dir);
            let head_check = git::head_commit(path_env, &task.worktree_dir);
            let mut dirty_blocks_delivery = false;
            if !task.aborted {
                match dirty_check {
                    Ok(entries) if !entries.is_empty() => {
                        preserve_target_artifacts = true;
                        details["uncommitted_changes"] = json!(entries);
                        if task.status == OutcomeStatus::Delivered {
                            dirty_blocks_delivery = true;
                            bundle_state = RemoteBundleState::DirtyWorktree;
                            seal_errors.push(format!(
                                "remote worktree has uncommitted staged, tracked, or untracked changes ({})",
                                entries.join(", ")
                            ));
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        preserve_target_artifacts = true;
                        if task.status == OutcomeStatus::Delivered {
                            dirty_blocks_delivery = true;
                            bundle_state = RemoteBundleState::Failed;
                            seal_errors
                                .push(format!("failed to verify worktree cleanliness: {err}"));
                        }
                    }
                }
            }

            if dirty_blocks_delivery {
                (head_check.ok(), None, 0, None)
            } else {
                match head_check {
                    Ok(head) if head != task.base_commit => {
                        if task.aborted {
                            bundle_state = RemoteBundleState::NoChanges;
                            (Some(head), None, 0, None)
                        } else {
                            let bundle_path = task.job_dir.join("result.bundle");
                            let from_common = git::is_ancestor(
                                path_env,
                                &task.repo_root,
                                &task.base_commit,
                                &head,
                            )
                            .ok()
                            .filter(|yes| *yes)
                            .map(|_| task.base_commit.as_str());
                            let target_ref = task
                                .worktree_branch
                                .as_deref()
                                .map(|branch| format!("refs/heads/{branch}"))
                                .unwrap_or_else(|| "HEAD".to_owned());
                            match git::create_bundle_with_timeout(
                                path_env,
                                &task.worktree_dir,
                                from_common,
                                &target_ref,
                                &bundle_path,
                                SEAL_BUNDLE_TIMEOUT,
                            ) {
                                Ok(()) => match fs::metadata(&bundle_path) {
                                    Ok(meta) if meta.len() <= MAX_BUNDLE_TOTAL_BYTES => {
                                        match sha256_file(&bundle_path) {
                                            Ok(sha) => {
                                                bundle_state = RemoteBundleState::Packaged;
                                                (
                                                    Some(head),
                                                    Some(bundle_path),
                                                    meta.len(),
                                                    Some(sha),
                                                )
                                            }
                                            Err(err) => {
                                                let _ = fs::remove_file(&bundle_path);
                                                preserve_target_artifacts = true;
                                                bundle_state = RemoteBundleState::Failed;
                                                seal_errors.push(format!(
                                                    "failed to hash result bundle: {err}"
                                                ));
                                                (Some(head), None, 0, None)
                                            }
                                        }
                                    }
                                    Ok(meta) => {
                                        let size = meta.len();
                                        let _ = fs::remove_file(&bundle_path);
                                        preserve_target_artifacts = true;
                                        bundle_state = RemoteBundleState::Failed;
                                        seal_errors.push(format!(
                                            "result git bundle ({size} bytes) exceeds 64 MiB limit"
                                        ));
                                        (Some(head), None, 0, None)
                                    }
                                    Err(err) => {
                                        let _ = fs::remove_file(&bundle_path);
                                        preserve_target_artifacts = true;
                                        bundle_state = RemoteBundleState::Failed;
                                        seal_errors
                                            .push(format!("failed to stat result bundle: {err}"));
                                        (Some(head), None, 0, None)
                                    }
                                },
                                Err(err) => {
                                    let _ = fs::remove_file(&bundle_path);
                                    preserve_target_artifacts = true;
                                    bundle_state = RemoteBundleState::Failed;
                                    seal_errors
                                        .push(format!("failed to create result git bundle: {err}"));
                                    (Some(head), None, 0, None)
                                }
                            }
                        }
                    }
                    Ok(head) => {
                        bundle_state = RemoteBundleState::NoChanges;
                        (Some(head), None, 0, None)
                    }
                    Err(err) => {
                        if !task.aborted {
                            preserve_target_artifacts = true;
                            bundle_state = RemoteBundleState::Failed;
                            seal_errors.push(format!("failed to inspect worktree HEAD: {err}"));
                        }
                        (None, None, 0, None)
                    }
                }
            }
        } else {
            let observed_head = git::head_commit(path_env, &task.worktree_dir)
                .ok()
                .or_else(|| Some(task.base_commit.clone()));
            (observed_head, None, 0, None)
        };

    let mut status = task.status;
    let mut reason_code = task.reason_code;
    let mut passed = task.passed;
    let mut summary = task.summary;
    if !seal_errors.is_empty() && !task.aborted {
        status = OutcomeStatus::Failed;
        passed = false;
        if reason_code == ReasonCode::Ok {
            reason_code = if bundle_state == RemoteBundleState::DirtyWorktree {
                ReasonCode::ScopeConflict
            } else {
                ReasonCode::EnvIssue
            };
        }
        details["seal_errors"] = json!(seal_errors);
        if preserve_target_artifacts {
            details["preserve_target_artifacts"] = json!(true);
        }
        let joined = seal_errors.join("; ");
        if summary.is_empty() {
            summary = joined;
        } else {
            summary = format!("{summary} | {joined}");
        }
    }

    let mut wire_result = RemoteJobResult {
        status,
        aborted: task.aborted,
        reason_code,
        summary,
        artifact_version: task.artifact_version,
        details,
        engine: task.engine,
        model: task.model,
        model_family: task.model_family,
        engine_session_id: task.engine_session_id,
        usage: task.usage,
        duration_sec: task.duration_sec,
        exit_code: task.exit_code,
        signal: task.signal,
        missing_outcome: task.missing_outcome,
        passed,
        report_text,
        report_sha256,
        evidence,
        result_head_commit,
        has_result_bundle: result_bundle_path.is_some(),
        result_bundle_bytes,
        result_bundle_sha256,
        bundle_state,
        preserve_target_artifacts,
    };

    // Persist state.json off the State mutex before publishing Complete.
    let persisted_opt = {
        let guard = state.lock().unwrap();
        guard
            .hosted_remote_jobs
            .get(&task.job_id)
            .filter(|hosted| hosted.seal_epoch == task.seal_epoch)
            .map(|hosted| {
                let mut snap = hosted.persisted_snapshot();
                snap.phase = RemoteJobPhase::Complete;
                snap.result = Some(wire_result.clone());
                snap.result_bundle_path.clone_from(&result_bundle_path);
                snap
            })
    };
    let Some(mut persisted) = persisted_opt else {
        return;
    };
    if let Err(err) = task.remote_job_store.put_persisted(persisted.clone()) {
        wire_result.status = OutcomeStatus::Failed;
        wire_result.passed = false;
        wire_result.preserve_target_artifacts = true;
        if wire_result.reason_code == ReasonCode::Ok {
            wire_result.reason_code = ReasonCode::EnvIssue;
        }
        wire_result.summary = format!(
            "{} | failed to persist sealed target job state: {err}",
            wire_result.summary
        );
        persisted.result = Some(wire_result.clone());
        let _ = task.remote_job_store.put_persisted(persisted);
    }

    let mut guard = state.lock().unwrap();
    if let Some(hosted) = guard.hosted_remote_jobs.get_mut(&task.job_id)
        && hosted.seal_epoch == task.seal_epoch
    {
        hosted.sealing = false;
        hosted.phase = RemoteJobPhase::Complete;
        hosted.result = Some(wire_result);
        hosted.result_bundle_path = result_bundle_path;
        hosted.notify_change();
    }
}

fn read_bounded_utf8_report(path: &Path) -> std::result::Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|err| err.to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("report must be a regular file".into());
    }
    if meta.len() > MAX_TEXT_ARTIFACT_BYTES as u64 {
        return Err(format!("report ({} bytes) exceeds 4 MiB limit", meta.len()));
    }
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    if bytes.len() > MAX_TEXT_ARTIFACT_BYTES {
        return Err(format!(
            "report ({} bytes) exceeds 4 MiB limit",
            bytes.len()
        ));
    }
    String::from_utf8(bytes).map_err(|_| "report is not valid UTF-8".into())
}

pub(super) fn dispatch_remote(
    state: &Arc<Mutex<State>>,
    identity: &Identity,
    request: protocol::Dispatch,
    peer_id: String,
) -> Result<Value> {
    let mode = request.notify_mode;
    let (mut job, meta, pending) = {
        let guard = state.lock().unwrap();
        let (job, meta) = prepare_remote_job(&guard, identity, request, &peer_id)?;
        (job, meta, guard.config.confirm_before_dispatch)
    };
    if pending {
        let mut guard = state.lock().unwrap();
        guard.register_batch_member(&job, mode);
        let response = json!({
            "ok": true,
            "job_id": job.id,
            "batch_id": job.batch,
            "status": job.phase.as_str(),
            "target_host": peer_id,
            "engine": "remote",
            "model": Value::Null,
            "requested_model": meta.model_override,
            "session_id": job.session_id,
            "engine_session_id": Value::Null,
            "usage": Value::Null,
            "execution_cwd": job.cwd,
            "worktree_branch": Value::Null,
        });
        guard.remote_jobs.insert(job.id.clone(), meta);
        guard.jobs.insert(job.id.clone(), job);
        return Ok(response);
    }
    start_prepared_remote_job(state, &mut job, meta, mode)
}

fn verify_remote_dispatch_no_drift(
    path_env: Option<&OsStr>,
    job: &Job,
    meta: &RemoteOriginJob,
) -> Result<()> {
    let Some(current_root) = git::worktree_toplevel(path_env, &job.cwd)? else {
        return Err(HostError::invalid(
            "execution_cwd is no longer inside a Git repository",
        ));
    };
    if current_root != meta.repo_root {
        return Err(GuardrailError::new(
            crate::ErrorCode::ErrDirtyWorktree,
            "git worktree root changed while awaiting dispatch approval",
        )
        .into());
    }
    if job.access == AccessMode::Write {
        git::ensure_clean_write_target(path_env, &job.cwd)?;
    }
    if job.role != Role::Verify && meta.bundle_source_ref == "HEAD" {
        let current_head = git::head_commit(path_env, &meta.repo_root)?;
        if current_head != meta.base_commit {
            return Err(GuardrailError::new(
                crate::ErrorCode::ErrDirtyWorktree,
                format!(
                    "repository HEAD drifted from {} to {} while awaiting dispatch approval",
                    meta.base_commit, current_head
                ),
            )
            .into());
        }
    }
    let current_brief = fs::read_to_string(&job.paths.brief).map_err(HostError::operation)?;
    let current_sha = sha256_hex(current_brief.as_bytes());
    if !bool::from(current_sha.as_bytes().ct_eq(meta.brief_sha256.as_bytes())) {
        return Err(HostError::invalid(
            "brief content changed while awaiting dispatch approval; retry dispatch",
        ));
    }
    if let Some(expected_l3_sha) = meta.l3_report_sha256.as_deref() {
        let current_l3 = fs::read_to_string(&job.paths.report).map_err(HostError::operation)?;
        let actual_l3_sha = sha256_hex(current_l3.as_bytes());
        if !bool::from(actual_l3_sha.as_bytes().ct_eq(expected_l3_sha.as_bytes())) {
            return Err(HostError::invalid(
                "l3 report content changed while awaiting dispatch approval; retry dispatch",
            ));
        }
    }
    Ok(())
}

fn invalidate_drifted_remote_confirmation(state: &mut State, job_id: &str, reason_msg: &str) {
    let Some(job) = state.jobs.get(job_id).cloned() else {
        return;
    };
    if job.phase != Phase::AwaitingApproval {
        return;
    }
    state.remote_jobs.remove(job_id);
    if let Ok(mut event) = state.job_event(&job, EventKind::Aborted, None) {
        event.reason_code = Some(ReasonCode::ScopeConflict);
        event.summary = Some(reason_msg.to_owned());
        event.brief_version = None;
        let _ = state.append(&job.workspace, &event);
    }
    let mut result = JobResult::internal(ReasonCode::ScopeConflict, reason_msg);
    result.aborted = true;
    state.finish(job_id, result);
}

pub(super) fn confirm_remote_dispatch(
    state: &Arc<Mutex<State>>,
    job_id: &str,
    allow: bool,
) -> Result<Value> {
    if !allow {
        let mut guard = state.lock().unwrap();
        let Some(job) = guard.jobs.get(job_id).cloned() else {
            return Err(HostError::invalid("job is not awaiting dispatch approval"));
        };
        if job.phase != Phase::AwaitingApproval {
            return Err(HostError::invalid("job is not awaiting dispatch approval"));
        }
        guard.remote_jobs.remove(job_id);
        let mut event = guard.job_event(&job, EventKind::Aborted, None)?;
        event.reason_code = Some(ReasonCode::HumanGate);
        event.summary = Some("dispatch declined".into());
        event.brief_version = None;
        guard.append(&job.workspace, &event)?;
        let mut result = JobResult::internal(ReasonCode::HumanGate, "dispatch declined");
        result.aborted = true;
        guard.finish(job_id, result);
        return Ok(json!({"ok": true, "job_id": job_id, "status": "rejected"}));
    }
    let (mut job, meta) = {
        let mut guard = state.lock().unwrap();
        let job = guard
            .jobs
            .get(job_id)
            .filter(|job| job.phase == Phase::AwaitingApproval)
            .cloned()
            .ok_or_else(|| HostError::invalid("job is not awaiting dispatch approval"))?;
        if !guard.registry.contains(&job.caller_session) {
            return Err(HostError::invalid("the dispatching session has ended"));
        }
        let meta = guard
            .remote_jobs
            .get(job_id)
            .cloned()
            .ok_or_else(|| HostError::invalid("missing remote dispatch metadata"))?;
        let path_env = guard.options.path_env.clone();
        if let Err(error) = verify_remote_dispatch_no_drift(path_env.as_deref(), &job, &meta) {
            invalidate_drifted_remote_confirmation(&mut guard, job_id, &error.to_string());
            return Err(error);
        }
        (job, meta)
    };
    let mode = meta.mode;
    start_prepared_remote_job(state, &mut job, meta, mode)
}

fn prepare_remote_job(
    state: &State,
    identity: &Identity,
    request: protocol::Dispatch,
    peer_id: &str,
) -> Result<(Job, RemoteOriginJob)> {
    let local_host_id = state
        .config
        .effective_host_id(&state.options.host)
        .to_owned();
    let transport = DaemonTransport::from_peer(peer_id, &state.config, state.data_dir.as_deref())?;
    let verify_host = request
        .verify_host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(vh) = verify_host.as_deref()
        && vh != local_host_id
        && !state.config.peers.contains_key(vh)
    {
        return Err(HostError::invalid(format!(
            "unknown verify_host peer: {vh}"
        )));
    }
    let mode = request.notify_mode;
    let stack_override = request.stack_override.clone();
    let model_override = request.model_override.clone();
    let (job, _target_root, verify_parent) =
        state.prepare_dispatch_common(identity, request, false)?;

    let path_env = state.options.path_env.as_deref();
    let Some(repo_root) = git::worktree_toplevel(path_env, &job.cwd)? else {
        return Err(HostError::invalid(
            "cross-host dispatch requires execution_cwd to be inside a Git repository",
        ));
    };
    if job.access == AccessMode::Write {
        git::ensure_clean_write_target(path_env, &job.cwd)?;
    }
    let repo_subdir = job
        .cwd
        .strip_prefix(&repo_root)
        .ok()
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|p| p.to_str())
        .map(str::to_owned);

    // If manually verifying a prior remote L3 job, prefer that job's delivered commit and branch.
    let (base_commit, mut recent_commits, bundle_source_ref) = if job.role == Role::Verify
        && let Some(parent_id) = job.parent.as_deref()
        && let Some(parent_meta) = state.remote_jobs.get(parent_id)
        && let Some(commit) = parent_meta.result_head_commit.clone()
    {
        let branch_ref = parent_meta
            .imported_branch
            .as_deref()
            .or_else(|| {
                state
                    .jobs
                    .get(parent_id)
                    .and_then(|j| j.worktree_branch.as_deref())
            })
            .map(|b| format!("refs/heads/{b}"))
            .unwrap_or_else(|| "HEAD".to_owned());
        let mut recents = vec![commit.clone()];
        if let Ok(local_recents) =
            git::recent_commits(path_env, &repo_root, git::MAX_RECENT_COMMITS - 1)
        {
            recents.extend(local_recents);
        }
        (commit, recents, branch_ref)
    } else {
        let base = git::head_commit(path_env, &repo_root)?;
        let recents = git::recent_commits(path_env, &repo_root, git::MAX_RECENT_COMMITS)?;
        (base, recents, "HEAD".to_owned())
    };
    recent_commits.truncate(git::MAX_RECENT_COMMITS);

    let tier_label = match job.tier {
        Tier::Strict => "strict",
        Tier::Standard => "standard",
        Tier::Light => "light",
    };
    ensure_light_header(
        &job.paths.brief,
        LightHeader {
            task_id: &job.task,
            brief_version: job.version,
            date: current_date(),
            kind: HeaderKind::Brief { tier: tier_label },
        },
    )
    .map_err(HostError::operation)?;
    let brief_text = fs::read_to_string(&job.paths.brief).map_err(HostError::operation)?;
    if brief_text.len() > MAX_TEXT_ARTIFACT_BYTES {
        return Err(HostError::invalid("brief exceeds 4 MiB cross-host limit"));
    }
    let brief_sha256 = sha256_hex(brief_text.as_bytes());
    let brief_filename = job
        .paths
        .brief
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| HostError::invalid("brief filename must be valid UTF-8"))?
        .to_owned();
    let report_filename = dispatch::result_path(job.role, &job.paths)
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| HostError::invalid("report filename must be valid UTF-8"))?
        .to_owned();
    let (l3_report_filename, l3_report_text, l3_report_sha256) =
        if job.role == Role::Verify && job.paths.report.is_file() {
            let text = fs::read_to_string(&job.paths.report).map_err(HostError::operation)?;
            if text.len() > MAX_TEXT_ARTIFACT_BYTES {
                return Err(HostError::invalid(
                    "l3 report exceeds 4 MiB cross-host limit",
                ));
            }
            let sha = sha256_hex(text.as_bytes());
            let name = job
                .paths
                .report
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(|| HostError::invalid("l3 report filename must be valid UTF-8"))?
                .to_owned();
            (Some(name), Some(text), Some(sha))
        } else {
            (None, None, None)
        };

    let permission_mode = state.inherited_permission_mode(&identity.session_id);
    let meta = RemoteOriginJob {
        peer_id: peer_id.to_owned(),
        verify_host,
        transport,
        home_dir: state.config.home_dir().to_path_buf(),
        repo_id: job.target.clone(),
        repo_root,
        repo_subdir,
        base_commit,
        recent_commits,
        bundle_source_ref,
        brief_filename,
        brief_text,
        brief_sha256,
        report_filename,
        l3_report_filename,
        l3_report_text,
        l3_report_sha256,
        verify_parent_engine: verify_parent.as_ref().and_then(|p| p.engine.clone()),
        verify_parent_family: verify_parent.as_ref().and_then(|p| p.family.clone()),
        stack_override,
        model_override,
        permission_mode,
        remote_session_id: None,
        result_head_commit: None,
        imported_branch: None,
        wake: Arc::new((Mutex::new(false), Condvar::new())),
        relay_stop: Arc::new(AtomicBool::new(false)),
        active_client: Arc::new(Mutex::new(None)),
        mode,
        ack_parent_after_start: None,
    };
    Ok((job, meta))
}

fn register_remote_proxy_history(state: &State, job: &Job, peer_id: &str) -> Result<()> {
    let Some(history) = &state.history else {
        return Ok(());
    };
    let version = job.version.to_string();
    let title = format!("{} · {} · {version}", job.task, job.role);
    history.start(
        SessionHistoryEntry {
            format: 1,
            session_id: job.session_id.clone(),
            workspace: job.target.clone(),
            role: job.role,
            engine: format!("remote:{peer_id}"),
            adapter: ProtocolKind::Acp,
            external_session_id: None,
            label: None,
            title: state.output_filter.text(title),
            model: None,
            job_id: Some(state.output_filter.text(job.id.clone())),
            task_id: Some(state.output_filter.text(job.task.clone())),
            brief_version: Some(state.output_filter.text(version)),
            created_at_ms: 0,
            updated_at_ms: 0,
            status: HistorySessionStatus::Running,
            has_transcript: false,
        },
        false,
    )
}

fn retire_remote_proxy_to_exited(
    state: &mut State,
    session_id: &str,
    job_id: &str,
    clean_exit: bool,
    exit_code: Option<i32>,
    signal: Option<i32>,
) {
    let Some(mut proxy) = state.remote_sessions.remove(session_id) else {
        return;
    };
    proxy.close_subscribers();
    let mut events: Vec<HostSessionEvent> = proxy.events.into_iter().collect();
    let mut protocol = proxy.protocol;
    protocol.state = SessionState::Exited;
    protocol.exit = Some(SessionExit { exit_code, signal });
    let job = state.jobs.get(job_id);
    let title = state
        .history
        .as_ref()
        .and_then(|history| history.get(session_id).ok())
        .and_then(|entry| overview::history_title(&entry, &state.output_filter));
    let session_overview = SessionOverview {
        session_id: session_id.to_owned(),
        label: None,
        title,
        brief_version: job.map(|j| j.version.to_string()),
        role: job.map_or(Role::L3, |j| j.role),
        workspace: job.map_or_else(String::new, |j| j.target.clone()),
        cwd: job.map_or_else(PathBuf::new, |j| j.cwd.clone()),
        engine: job.map_or_else(|| "remote".into(), |j| j.stack.engine.clone()),
        model: proxy.observed.model.clone(),
        requested_model: job.and_then(|j| j.stack.model.clone()),
        job_id: Some(job_id.to_owned()),
        task_id: job.map(|j| j.task.clone()),
        governance_workspace: job.map(|j| j.workspace.clone()),
        parent_session_id: job.map(|j| j.caller_session.clone()),
        parent_job_id: job.and_then(|j| j.parent.clone()),
        handoff_origin: None,
        batch_id: job.and_then(|j| j.batch.clone()),
        waiting_reply: false,
        protocol,
    };
    state.persist_exit_history(session_id, clean_exit, &events, &[], false);
    if clean_exit && state.history.is_some() {
        events = Vec::new();
    }
    state.record_exited(
        session_id.to_owned(),
        ExitedSessionEntry {
            overview: session_overview,
            events,
            clean_exit,
        },
    );
}

fn persisted_origin_record(
    job: &Job,
    meta: &RemoteOriginJob,
    stage: OriginRemoteStage,
) -> PersistedOriginRemoteJob {
    let now = now_epoch_sec();
    PersistedOriginRemoteJob {
        job_id: job.id.clone(),
        session_id: job.session_id.clone(),
        caller_session: job.caller_session.clone(),
        workspace: job.workspace.clone(),
        target: job.target.clone(),
        role: job.role,
        task_id: job.task.clone(),
        brief_version: job.version.to_string(),
        tier: job.tier,
        kind: job.kind,
        access_mode: job.access,
        cwd: job.cwd.clone(),
        repo_root: meta.repo_root.clone(),
        repo_subdir: meta.repo_subdir.clone(),
        brief_path: job.paths.brief.clone(),
        report_path: job.paths.report.clone(),
        verify_report_path: job.paths.verify_report.clone(),
        evidence_dir: job.paths.evidence.clone(),
        profile: job.profile.clone(),
        batch_id: job.batch.clone(),
        parent_job_id: job.parent.clone(),
        auto_verify: job.auto_verify,
        verify_profile: job.verify_profile.clone(),
        verify_host: meta.verify_host.clone(),
        summary: job.summary.clone(),
        peer_id: meta.peer_id.clone(),
        base_commit: meta.base_commit.clone(),
        remote_session_id: meta.remote_session_id.clone(),
        after_seq: 0,
        block_epoch: job.block_epoch,
        stage,
        created_at_epoch_sec: now,
        updated_at_epoch_sec: now,
        imported_branch: meta.imported_branch.clone(),
        imported_commit: meta.result_head_commit.clone(),
        last_error: None,
    }
}

fn start_prepared_remote_job(
    state: &Arc<Mutex<State>>,
    job: &mut Job,
    mut meta: RemoteOriginJob,
    mode: protocol::NotifyMode,
) -> Result<Value> {
    let required_cap = if job.role == Role::Verify {
        CAP_VERIFY
    } else {
        CAP_L3
    };
    let client =
        DaemonClient::attach_transport(meta.transport.clone(), meta.home_dir.clone(), false)?;
    let check_result = (|| -> Result<PeerGitCheck> {
        let hello = client.hello()?;
        if !hello.capabilities.iter().any(|c| c == required_cap) {
            return Err(HostError::invalid(format!(
                "peer '{}' does not advertise capability '{required_cap}'",
                meta.peer_id
            )));
        }
        client.peer_check_commits(
            &meta.repo_id,
            &meta.base_commit,
            meta.recent_commits.clone(),
        )
    })();
    client.detach();
    let git_check = check_result?;

    let (origin_host_id, path_env) = {
        let mut guard = state.lock().unwrap();
        if let Some(existing) = guard.jobs.get(&job.id)
            && existing.phase != Phase::AwaitingApproval
        {
            return Err(HostError::invalid("remote job is already started"));
        }
        let lock_target = meta.repo_root.clone();
        job.lock_path = lock_target;
        job.access = guard
            .locks
            .acquire(&job.lock_path, &job.id, job.role, job.access)?;
        let path_env = guard.options.path_env.clone();
        let mut pinned_ref: Option<String> = None;
        let start_res = (|| -> Result<()> {
            verify_remote_dispatch_no_drift(path_env.as_deref(), job, &meta)?;
            validate_brief_document(&job.paths.brief, job.role, job.kind)
                .map_err(HostError::invalid)?;
            // Anchor the confirmed base_commit to a dedicated outbound ref under the lock so
            // subsequent HEAD movement cannot change what gets bundled.
            let outbound_ref = git::create_outbound_ref(
                path_env.as_deref(),
                &meta.repo_root,
                &job.id,
                &meta.base_commit,
            )?;
            pinned_ref = Some(outbound_ref.clone());
            meta.bundle_source_ref = outbound_ref;
            register_remote_proxy_history(&guard, job, &meta.peer_id)?;
            let kind = if job.role == Role::Verify {
                EventKind::VerifyStarted
            } else {
                EventKind::Dispatched
            };
            let mut event = guard.job_event(job, kind, None)?;
            event.engine = Some(format!("remote:{}", meta.peer_id));
            event.summary.clone_from(&job.summary);
            event.report_path =
                Some(guard.ledger_report_path(
                    &job.workspace,
                    dispatch::result_path(job.role, &job.paths),
                )?);
            guard.append(&job.workspace, &event)?;
            job.started = Some(Instant::now());
            job.phase = Phase::Running;
            let persisted = persisted_origin_record(job, &meta, OriginRemoteStage::Starting);
            guard.origin_remote_store.put(persisted)?;
            Ok(())
        })();
        if let Err(error) = start_res {
            if let Some(ref_name) = pinned_ref.as_deref() {
                git::delete_outbound_ref(path_env.as_deref(), &meta.repo_root, ref_name);
            }
            if let Some(history) = &guard.history {
                let _ = history.discard_start(&job.session_id);
            }
            guard.origin_remote_store.remove(&job.id);
            guard.locks.release(&job.id);
            return Err(error);
        }
        guard.register_batch_member(job, mode);
        let permission_mode = meta.permission_mode.unwrap_or_default().into();
        guard.remote_sessions.insert(
            job.session_id.clone(),
            RemoteProxySession::new(
                job.id.clone(),
                job.access,
                permission_mode,
                meta.transport.clone(),
                meta.home_dir.clone(),
                meta.wake.clone(),
                meta.relay_stop.clone(),
                meta.active_client.clone(),
            ),
        );
        guard.remote_jobs.insert(job.id.clone(), meta.clone());
        guard.jobs.insert(job.id.clone(), job.clone());
        let host_id = guard
            .config
            .effective_host_id(&guard.options.host)
            .to_owned();
        (host_id, path_env)
    };

    let spec = RemoteJobSpec {
        job_id: job.id.clone(),
        origin_host_id,
        role: job.role,
        task_id: job.task.clone(),
        brief_version: job.version.to_string(),
        tier: job.tier,
        kind: job.kind,
        access_mode: job.access,
        repo_id: meta.repo_id.clone(),
        repo_subdir: meta.repo_subdir.clone(),
        base_commit: meta.base_commit.clone(),
        profile: job.profile.clone(),
        stack_override: meta.stack_override.clone(),
        model_override: meta.model_override.clone(),
        proxy_override: job.proxy.clone(),
        permission_mode: meta.permission_mode,
        verify_parent_engine: meta.verify_parent_engine.clone(),
        verify_parent_family: meta.verify_parent_family.clone(),
        brief_filename: meta.brief_filename.clone(),
        brief_text: meta.brief_text.clone(),
        brief_sha256: meta.brief_sha256.clone(),
        report_filename: meta.report_filename.clone(),
        l3_report_filename: meta.l3_report_filename.clone(),
        l3_report_text: meta.l3_report_text.clone(),
        l3_report_sha256: meta.l3_report_sha256.clone(),
        summary: job.summary.clone(),
        batch_id: job.batch.clone(),
        parent_job_id: job.parent.clone(),
    };

    let response = json!({
        "ok": true,
        "job_id": job.id,
        "batch_id": job.batch,
        "status": "running",
        "target_host": meta.peer_id,
        "engine": "remote",
        "model": Value::Null,
        "requested_model": meta.model_override,
        "session_id": job.session_id,
        "engine_session_id": Value::Null,
        "usage": Value::Null,
        "execution_cwd": job.cwd,
        "worktree_branch": Value::Null,
    });

    let relay_state = state.clone();
    let job_id = job.id.clone();
    let session_id = job.session_id.clone();
    let outbound_ref_cleanup = meta.bundle_source_ref.clone();
    let repo_root_cleanup = meta.repo_root.clone();
    let path_env_cleanup = path_env.clone();
    let spawn_res = thread::Builder::new()
        .name(format!("anulus-relay-{}", &job_id[..job_id.len().min(12)]))
        .spawn(move || {
            run_origin_relay(
                relay_state,
                job_id,
                session_id,
                meta,
                spec,
                git_check,
                path_env,
            );
        });
    match spawn_res {
        Ok(handle) => {
            state.lock().unwrap().background_threads.push(handle);
            Ok(response)
        }
        Err(error) => {
            git::delete_outbound_ref(
                path_env_cleanup.as_deref(),
                &repo_root_cleanup,
                &outbound_ref_cleanup,
            );
            let mut guard = state.lock().unwrap();
            retire_remote_proxy_to_exited(&mut guard, &job.session_id, &job.id, false, None, None);
            guard.remote_jobs.remove(&job.id);
            guard.origin_remote_store.remove(&job.id);
            guard.locks.release(&job.id);
            let result = JobResult::internal(ReasonCode::EnvIssue, &error.to_string());
            guard.finish(&job.id, result);
            Err(HostError::operation(error))
        }
    }
}

fn ensure_relay_client<'a>(
    slot: &'a mut Option<Arc<DaemonClient>>,
    meta: &RemoteOriginJob,
) -> Result<&'a Arc<DaemonClient>> {
    if slot.is_none() {
        let client =
            DaemonClient::attach_transport(meta.transport.clone(), meta.home_dir.clone(), false)?;
        *meta.active_client.lock().unwrap() = Some(client.clone());
        *slot = Some(client);
    }
    Ok(slot.as_ref().expect("relay client initialized"))
}

fn reset_relay_client(slot: &mut Option<Arc<DaemonClient>>, meta: Option<&RemoteOriginJob>) {
    if let Some(meta) = meta {
        meta.active_client.lock().unwrap().take();
    }
    if let Some(client) = slot.take() {
        client.detach();
    }
}

fn upload_bundle_if_needed(
    meta: &RemoteOriginJob,
    job_id: &str,
    git_check: &PeerGitCheck,
    path_env: Option<&OsStr>,
    relay_client: &mut Option<Arc<DaemonClient>>,
) -> Result<()> {
    let result = (|| -> Result<()> {
        if git_check.has_base {
            return Ok(());
        }
        let tmp_dir = tempfile::Builder::new()
            .prefix("anulus-bundle-")
            .tempdir()
            .map_err(HostError::operation)?;
        let bundle_path = tmp_dir.path().join("upload.bundle");
        git::create_bundle(
            path_env,
            &meta.repo_root,
            git_check.common_ancestor.as_deref(),
            &meta.bundle_source_ref,
            &bundle_path,
        )?;
        let bytes = fs::read(&bundle_path).map_err(HostError::operation)?;
        if bytes.len() as u64 > MAX_BUNDLE_TOTAL_BYTES {
            return Err(HostError::invalid(
                "incremental git bundle exceeds 64 MiB limit",
            ));
        }
        let total_sha256 = sha256_hex(&bytes);
        let total_chunks = bytes.len().div_ceil(MAX_BUNDLE_CHUNK_BYTES).max(1) as u32;
        let client = ensure_relay_client(relay_client, meta)?;
        for idx in 0..total_chunks {
            let start = idx as usize * MAX_BUNDLE_CHUNK_BYTES;
            let end = (start + MAX_BUNDLE_CHUNK_BYTES).min(bytes.len());
            let encoded = base64_encode(&bytes[start..end]);
            let complete = client.peer_upload_git_bundle(
                job_id,
                &meta.repo_id,
                idx,
                total_chunks,
                encoded,
                &total_sha256,
            )?;
            if idx + 1 == total_chunks && !complete {
                return Err(HostError::operation(
                    "peer did not finalize uploaded git bundle",
                ));
            }
        }
        Ok(())
    })();
    git::delete_outbound_ref(path_env, &meta.repo_root, &meta.bundle_source_ref);
    result
}

fn download_result_bundle(
    meta: &RemoteOriginJob,
    job_id: &str,
    expected_bytes: u64,
    expected_sha256: Option<&str>,
    relay_client: &mut Option<Arc<DaemonClient>>,
) -> Result<tempfile::TempPath> {
    if expected_bytes > MAX_BUNDLE_TOTAL_BYTES {
        return Err(HostError::invalid("result git bundle exceeds 64 MiB limit"));
    }
    if let Some(sha) = expected_sha256
        && !is_lower_sha256(sha)
    {
        return Err(HostError::invalid("invalid result bundle SHA-256"));
    }
    let mut tmp = tempfile::Builder::new()
        .prefix("anulus-result-bundle-")
        .tempfile()
        .map_err(HostError::operation)?;
    let mut chunk_index = 0u32;
    let mut total_chunks = 1u32;
    let mut total_sha = expected_sha256.map(str::to_owned);
    let mut backoff = RELAY_BACKOFF_INITIAL;
    let mut disconnect_since: Option<Instant> = None;
    loop {
        if meta.relay_stop.load(Ordering::Acquire) {
            return Err(HostError::operation("relay stopped during bundle download"));
        }
        let chunk_res = ensure_relay_client(relay_client, meta)
            .and_then(|client| client.peer_download_result_bundle(job_id, chunk_index));
        match chunk_res {
            Ok(chunk) => {
                backoff = RELAY_BACKOFF_INITIAL;
                disconnect_since = None;
                if chunk.total_bytes > MAX_BUNDLE_TOTAL_BYTES {
                    return Err(HostError::invalid("result git bundle exceeds 64 MiB limit"));
                }
                if chunk_index == 0 {
                    total_chunks = chunk.total_chunks.max(1);
                    if let Some(ref existing_sha) = total_sha
                        && existing_sha != &chunk.total_sha256
                    {
                        return Err(HostError::invalid("result bundle SHA-256 mismatch"));
                    }
                    total_sha = Some(chunk.total_sha256);
                } else if chunk.total_chunks != total_chunks
                    || total_sha.as_deref() != Some(chunk.total_sha256.as_str())
                {
                    return Err(HostError::invalid("result bundle chunk metadata mismatch"));
                }
                let raw = base64_decode(&chunk.data_base64)
                    .map_err(|msg| HostError::invalid(format!("result bundle base64: {msg}")))?;
                use std::io::Write;
                tmp.write_all(&raw).map_err(HostError::operation)?;
                chunk_index += 1;
                if chunk_index >= total_chunks {
                    break;
                }
            }
            Err(HostError::Operation(msg)) => {
                reset_relay_client(relay_client, Some(meta));
                let since = *disconnect_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                    return Err(HostError::operation(format!(
                        "timed out downloading result bundle: {msg}"
                    )));
                }
                wait_relay_or_wake(&meta.wake, backoff);
                backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
            }
            Err(error) => return Err(error),
        }
    }
    tmp.as_file().sync_all().map_err(HostError::operation)?;
    let path = tmp.into_temp_path();
    let actual_sha = sha256_file(&path)?;
    if let Some(expected) = total_sha.as_deref()
        && !bool::from(actual_sha.as_bytes().ct_eq(expected.as_bytes()))
    {
        return Err(HostError::invalid(
            "downloaded result bundle SHA-256 mismatch",
        ));
    }
    Ok(path)
}

fn ack_remote_best_effort(
    meta: &RemoteOriginJob,
    job_id: &str,
    relay_client: Option<&mut Option<Arc<DaemonClient>>>,
) -> bool {
    let mut owned_slot: Option<Arc<DaemonClient>> = None;
    let mut owned = false;
    let slot = match relay_client {
        Some(existing) => existing,
        None => {
            owned = true;
            &mut owned_slot
        }
    };
    let mut backoff = RELAY_BACKOFF_INITIAL;
    for attempt in 0..ACK_MAX_ATTEMPTS {
        let res =
            ensure_relay_client(slot, meta).and_then(|client| client.peer_ack_remote_job(job_id));
        if res.is_ok() {
            if owned {
                reset_relay_client(slot, None);
            }
            return true;
        }
        reset_relay_client(slot, None);
        if attempt + 1 < ACK_MAX_ATTEMPTS {
            thread::sleep(backoff);
            backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
        }
    }
    if owned {
        reset_relay_client(slot, None);
    }
    false
}

fn run_origin_relay(
    state: Arc<Mutex<State>>,
    job_id: String,
    session_id: String,
    meta: RemoteOriginJob,
    spec: RemoteJobSpec,
    git_check: PeerGitCheck,
    path_env: Option<OsString>,
) {
    let mut relay_client: Option<Arc<DaemonClient>> = None;
    if let Err(error) = upload_bundle_if_needed(
        &meta,
        &job_id,
        &git_check,
        path_env.as_deref(),
        &mut relay_client,
    ) {
        reset_relay_client(&mut relay_client, Some(&meta));
        if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref()
            && ack_remote_best_effort(parent_meta, parent_job_id, None)
        {
            state
                .lock()
                .unwrap()
                .origin_remote_store
                .remove(parent_job_id);
        }
        fail_origin_remote_job(
            &state,
            &job_id,
            &session_id,
            ReasonCode::EnvIssue,
            &error.to_string(),
        );
        return;
    }

    // Retry PeerStartRemoteJob on transient disconnect (target RPC is idempotent by job_id).
    let started = {
        let mut backoff = RELAY_BACKOFF_INITIAL;
        let mut disconnect_since: Option<Instant> = None;
        loop {
            if meta.relay_stop.load(Ordering::Acquire) {
                reset_relay_client(&mut relay_client, Some(&meta));
                if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref()
                    && ack_remote_best_effort(parent_meta, parent_job_id, None)
                {
                    state
                        .lock()
                        .unwrap()
                        .origin_remote_store
                        .remove(parent_job_id);
                }
                return;
            }
            let res = ensure_relay_client(&mut relay_client, &meta)
                .and_then(|client| client.peer_start_remote_job(spec.clone()));
            match res {
                Ok(started) => break started,
                Err(HostError::Operation(msg)) => {
                    reset_relay_client(&mut relay_client, Some(&meta));
                    let since = *disconnect_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                        if let Some((parent_meta, parent_job_id)) =
                            meta.ack_parent_after_start.as_ref()
                            && ack_remote_best_effort(parent_meta, parent_job_id, None)
                        {
                            state
                                .lock()
                                .unwrap()
                                .origin_remote_store
                                .remove(parent_job_id);
                        }
                        fail_origin_remote_job(
                            &state,
                            &job_id,
                            &session_id,
                            ReasonCode::EnvIssue,
                            &format!("failed to start remote job on '{}': {msg}", meta.peer_id),
                        );
                        return;
                    }
                    wait_relay_or_wake(&meta.wake, backoff);
                    backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
                }
                Err(error) => {
                    reset_relay_client(&mut relay_client, Some(&meta));
                    if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref()
                        && ack_remote_best_effort(parent_meta, parent_job_id, None)
                    {
                        state
                            .lock()
                            .unwrap()
                            .origin_remote_store
                            .remove(parent_job_id);
                    }
                    fail_origin_remote_job(
                        &state,
                        &job_id,
                        &session_id,
                        ReasonCode::EnvIssue,
                        &error.to_string(),
                    );
                    return;
                }
            }
        }
    };
    if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref() {
        let same_peer = parent_meta.peer_id == meta.peer_id;
        if ack_remote_best_effort(
            parent_meta,
            parent_job_id,
            same_peer.then_some(&mut relay_client),
        ) {
            state
                .lock()
                .unwrap()
                .origin_remote_store
                .remove(parent_job_id);
        }
    }

    {
        let mut guard = state.lock().unwrap();
        if let Some(rm) = guard.remote_jobs.get_mut(&job_id) {
            rm.remote_session_id = Some(started.remote_session_id.clone());
        }
        if let Some(job) = guard.jobs.get_mut(&job_id) {
            job.stack.engine.clone_from(&started.engine);
            job.stack.model.clone_from(&started.requested_model);
            job.worktree_branch.clone_from(&started.worktree_branch);
        }
        if let Some(proxy) = guard.remote_sessions.get_mut(&session_id) {
            proxy.remote_session_id = Some(started.remote_session_id.clone());
            proxy.protocol.state = SessionState::Starting;
        }
        let _ = guard.origin_remote_store.update(&job_id, |rec| {
            rec.stage = OriginRemoteStage::Running;
            rec.remote_session_id = Some(started.remote_session_id.clone());
        });
    }

    run_poll_and_finalize_loop(
        &state,
        &job_id,
        &session_id,
        &meta,
        0,
        path_env.as_deref(),
        &mut relay_client,
    );
    reset_relay_client(&mut relay_client, Some(&meta));
}

fn run_poll_and_finalize_loop(
    state: &Arc<Mutex<State>>,
    job_id: &str,
    session_id: &str,
    meta: &RemoteOriginJob,
    initial_after_seq: u64,
    path_env: Option<&OsStr>,
    relay_client: &mut Option<Arc<DaemonClient>>,
) {
    let mut after_seq = initial_after_seq;
    let mut drain_immediately = false;
    let mut backoff = RELAY_BACKOFF_INITIAL;
    let mut disconnect_since: Option<Instant> = None;
    let final_result: RemoteJobResult = loop {
        if meta.relay_stop.load(Ordering::Acquire) {
            return;
        }
        let wait_ms = if drain_immediately {
            0
        } else {
            RELAY_LONG_POLL_WAIT_MS
        };
        let poll_res = ensure_relay_client(relay_client, meta)
            .and_then(|client| client.peer_poll_remote_job_wait(job_id, after_seq, wait_ms));
        let poll = match poll_res {
            Ok(poll) => {
                backoff = RELAY_BACKOFF_INITIAL;
                if disconnect_since.take().is_some() {
                    let _ = state
                        .lock()
                        .unwrap()
                        .origin_remote_store
                        .update(job_id, |rec| {
                            if rec.stage == OriginRemoteStage::Disconnected {
                                rec.stage = OriginRemoteStage::Running;
                                rec.last_error = None;
                            }
                        });
                }
                poll
            }
            Err(HostError::Operation(msg)) => {
                if meta.relay_stop.load(Ordering::Acquire) {
                    return;
                }
                reset_relay_client(relay_client, Some(meta));
                let since = *disconnect_since.get_or_insert_with(Instant::now);
                let _ = state
                    .lock()
                    .unwrap()
                    .origin_remote_store
                    .update(job_id, |rec| {
                        rec.stage = OriginRemoteStage::Disconnected;
                        rec.last_error = Some(msg.clone());
                    });
                if since.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                    fail_origin_remote_job(
                        state,
                        job_id,
                        session_id,
                        ReasonCode::EnvIssue,
                        &format!("lost connection to peer '{}': {msg}", meta.peer_id),
                    );
                    return;
                }
                wait_relay_or_wake(&meta.wake, backoff);
                backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
                drain_immediately = false;
                continue;
            }
            Err(error) => {
                if meta.relay_stop.load(Ordering::Acquire) {
                    return;
                }
                reset_relay_client(relay_client, Some(meta));
                fail_origin_remote_job(
                    state,
                    job_id,
                    session_id,
                    ReasonCode::EnvIssue,
                    &error.to_string(),
                );
                return;
            }
        };

        let has_more = poll.has_more_events || poll.latest_seq > poll.next_seq;
        let mut gap_to_notify = None;
        {
            let mut guard = state.lock().unwrap();
            let prev_after_seq = after_seq;
            if let Some(proxy) = guard.remote_sessions.get_mut(session_id) {
                for ev in poll.events {
                    after_seq = after_seq.max(ev.seq);
                    proxy.push_event(ev.event);
                }
                after_seq = after_seq.max(poll.next_seq);
                if let Some(proto) = poll.protocol {
                    proxy.protocol = proto;
                }
                if let Some(obs) = poll.observed {
                    proxy.observed = obs;
                }
                proxy.pending_user_inputs = poll.pending_user_inputs;
            } else {
                after_seq = after_seq.max(poll.next_seq);
            }
            if after_seq != prev_after_seq {
                let _ = guard.origin_remote_store.update(job_id, |rec| {
                    rec.after_seq = after_seq;
                    rec.block_epoch = rec.block_epoch.max(poll.block_epoch);
                });
            }
            if let Some(live) = guard.jobs.get_mut(job_id) {
                if poll.phase == RemoteJobPhase::Running
                    && live.phase == Phase::GapBlocked
                    && poll.block_epoch >= live.block_epoch
                {
                    // Reconcile if target resumed after a lost reply response.
                    live.phase = Phase::Running;
                    live.result = None;
                } else if poll.phase == RemoteJobPhase::GapBlocked
                    && let Some(gap_res) = poll.result.clone()
                    && live.phase == Phase::Running
                {
                    let target_epoch = poll.block_epoch.max(live.block_epoch.saturating_add(1));
                    if target_epoch > live.block_epoch {
                        live.block_epoch = target_epoch;
                        gap_to_notify = Some(gap_res);
                    }
                }
            }
            if let Some(gap_res) = gap_to_notify {
                apply_origin_gap_blocked(&mut guard, job_id, &meta.peer_id, gap_res);
            }
        }

        // Never stop draining on the first page of a Complete response: drain every remaining
        // event page before finalizing and sending ACK.
        if poll.phase == RemoteJobPhase::Complete
            && !has_more
            && let Some(result) = poll.result
        {
            break result;
        }
        drain_immediately = has_more;
    };

    finalize_origin_remote_job(
        state,
        job_id,
        session_id,
        meta,
        final_result,
        path_env,
        relay_client,
    );
}

fn apply_origin_gap_blocked(
    state: &mut State,
    job_id: &str,
    peer_id: &str,
    remote: RemoteJobResult,
) {
    let Some(job) = state.jobs.get(job_id).cloned() else {
        return;
    };
    let mut details = if remote.details.is_object() {
        remote.details
    } else {
        json!({})
    };
    details["target_host"] = json!(peer_id);
    details["block_epoch"] = json!(job.block_epoch);
    let result = JobResult {
        status: OutcomeStatus::GapBlocked,
        aborted: false,
        reason: remote.reason_code,
        report: None,
        artifact: remote.artifact_version,
        summary: format!("{} [host={peer_id}]", remote.summary),
        observed: Observability {
            engine_session_id: remote.engine_session_id,
            model: remote.model,
            usage: remote.usage,
        },
        details,
        l3_report: None,
        verify_report: None,
        passed: false,
        missing_outcome: remote.missing_outcome,
    };
    if let Ok(mut event) =
        state.job_event(&job, EventKind::GapBlocked, Some(result.observed.clone()))
    {
        event.engine = Some(remote.engine);
        event.model_family = remote.model_family;
        event.reason_code = Some(result.reason);
        event.summary = Some(result.summary.clone());
        let _ = state.append(&job.workspace, &event);
    }
    if let Some(live) = state.jobs.get_mut(job_id) {
        live.phase = Phase::GapBlocked;
        live.result = Some(result.clone());
    }
    let _ = state.origin_remote_store.update(job_id, |rec| {
        rec.block_epoch = job.block_epoch;
    });
    state.notify_outcome(&job, &result);
}

fn fail_origin_remote_job(
    state: &Arc<Mutex<State>>,
    job_id: &str,
    session_id: &str,
    reason: ReasonCode,
    message: &str,
) {
    let mut guard = state.lock().unwrap();
    let Some(job) = guard.jobs.get(job_id).cloned() else {
        retire_remote_proxy_to_exited(&mut guard, session_id, job_id, false, None, None);
        guard.locks.release(job_id);
        return;
    };
    if job.phase == Phase::Complete {
        retire_remote_proxy_to_exited(&mut guard, session_id, job_id, true, None, None);
        guard.locks.release(job_id);
        return;
    }
    retire_remote_proxy_to_exited(&mut guard, session_id, job_id, false, None, None);
    guard.locks.release(job_id);
    if let Some(rm) = guard.remote_jobs.get_mut(job_id) {
        rm.compact_after_terminal();
    }
    guard.origin_remote_store.remove(job_id);
    let mut result = JobResult::internal(reason, message);
    result.missing_outcome = true;
    result.details =
        json!({"target_host": guard.remote_jobs.get(job_id).map(|m| m.peer_id.as_str())});
    if let Ok(mut event) = guard.job_event(&job, EventKind::Failed, None) {
        event.reason_code = Some(reason);
        event.summary = Some(message.to_owned());
        let _ = guard.append(&job.workspace, &event);
    }
    guard.finish(job_id, result);
}

fn finalize_origin_remote_job(
    state: &Arc<Mutex<State>>,
    job_id: &str,
    session_id: &str,
    meta: &RemoteOriginJob,
    remote: RemoteJobResult,
    path_env: Option<&OsStr>,
    relay_client: &mut Option<Arc<DaemonClient>>,
) {
    let (job_snapshot, skip_auto_verify, shutting_down, local_host_id) = {
        let mut guard = state.lock().unwrap();
        let Some(job) = guard.jobs.get(job_id).cloned() else {
            drop(guard);
            if !remote.preserve_target_artifacts {
                ack_remote_best_effort(meta, job_id, Some(relay_client));
            }
            return;
        };
        // Strict single-terminal-state guard: never double-write ledger or spawn ghost auto_verify
        // if L2_HANDOFF or local kill already aborted/completed this job.
        if job.phase == Phase::Complete || meta.relay_stop.load(Ordering::Acquire) {
            retire_remote_proxy_to_exited(&mut guard, session_id, job_id, true, None, None);
            guard.locks.release(job_id);
            drop(guard);
            if !remote.preserve_target_artifacts
                && ack_remote_best_effort(meta, job_id, Some(relay_client))
            {
                state.lock().unwrap().origin_remote_store.remove(job_id);
            }
            return;
        }
        (
            job,
            guard.config.skip_auto_verify,
            guard.is_shutting_down(),
            guard
                .config
                .effective_host_id(&guard.options.host)
                .to_owned(),
        )
    };

    let mut local_report_path = None;
    let mut extra_error: Option<String> = None;
    let mut preserve_target = remote.preserve_target_artifacts;

    let report_required = !remote.aborted
        && matches!(
            remote.status,
            OutcomeStatus::Delivered | OutcomeStatus::Passed | OutcomeStatus::Rework
        );
    if let Some(report_text) = remote.report_text.as_deref() {
        let expected_sha = remote.report_sha256.as_deref().unwrap_or_default();
        if report_text.len() > MAX_TEXT_ARTIFACT_BYTES {
            extra_error = Some("remote report exceeds 4 MiB limit".into());
            preserve_target = true;
        } else {
            match verify_sha256_text(report_text, expected_sha, "report") {
                Ok(()) => {
                    let target = dispatch::result_path(job_snapshot.role, &job_snapshot.paths);
                    if let Err(error) = write_file_atomic(target, report_text.as_bytes()) {
                        extra_error = Some(format!("failed to write remote report: {error}"));
                        preserve_target = true;
                    } else {
                        local_report_path = Some(target.to_path_buf());
                    }
                }
                Err(error) => {
                    extra_error = Some(error.to_string());
                    preserve_target = true;
                }
            }
        }
    } else if report_required {
        extra_error = Some("remote job omitted required report artifact".into());
        preserve_target = true;
    }

    let mut total_evidence_bytes = 0u64;
    for ev in &remote.evidence {
        let rel = match validate_relative_evidence_path(&ev.rel_path) {
            Ok(rel) => rel,
            Err(error) => {
                extra_error.get_or_insert_with(|| error.to_string());
                preserve_target = true;
                continue;
            }
        };
        let bytes = match base64_decode(&ev.data_base64) {
            Ok(bytes) => bytes,
            Err(msg) => {
                extra_error.get_or_insert_with(|| format!("invalid evidence base64: {msg}"));
                preserve_target = true;
                continue;
            }
        };
        if total_evidence_bytes + bytes.len() as u64 > MAX_EVIDENCE_TOTAL_BYTES {
            extra_error.get_or_insert_with(|| "remote evidence exceeded 16 MiB limit".into());
            preserve_target = true;
            break;
        }
        if !is_lower_sha256(&ev.sha256)
            || !bool::from(sha256_hex(&bytes).as_bytes().ct_eq(ev.sha256.as_bytes()))
        {
            extra_error
                .get_or_insert_with(|| format!("evidence SHA-256 mismatch for {}", ev.rel_path));
            preserve_target = true;
            continue;
        }
        total_evidence_bytes += bytes.len() as u64;
        let dest = job_snapshot.paths.evidence.join(rel);
        if let Err(error) = write_file_atomic(&dest, &bytes) {
            extra_error.get_or_insert_with(|| format!("failed to write evidence: {error}"));
            preserve_target = true;
        }
    }

    let mut imported_branch: Option<String> = None;
    let mut imported_commit: Option<String> = remote.result_head_commit.clone();

    if job_snapshot.role == Role::L3 && job_snapshot.access == AccessMode::Write && !remote.aborted
    {
        match remote.bundle_state {
            RemoteBundleState::DirtyWorktree => {
                extra_error.get_or_insert_with(|| {
                    "remote worktree has uncommitted changes; worktree preserved on target".into()
                });
                preserve_target = true;
            }
            RemoteBundleState::Failed => {
                extra_error.get_or_insert_with(|| {
                    "remote result bundle packaging failed; worktree preserved on target".into()
                });
                preserve_target = true;
            }
            RemoteBundleState::NoChanges | RemoteBundleState::Packaged => {
                let head_changed = remote
                    .result_head_commit
                    .as_deref()
                    .is_some_and(|head| head != meta.base_commit);
                if head_changed && !remote.has_result_bundle {
                    extra_error.get_or_insert_with(|| {
                        "remote job produced new commit without a result git bundle".into()
                    });
                    preserve_target = true;
                }
            }
        }
    }

    if remote.has_result_bundle {
        match download_result_bundle(
            meta,
            job_id,
            remote.result_bundle_bytes,
            remote.result_bundle_sha256.as_deref(),
            relay_client,
        )
        .and_then(|tmp_bundle| {
            let (branch, oid) = git::import_result_bundle_to_branch(
                path_env,
                &meta.repo_root,
                tmp_bundle.as_ref(),
                &job_snapshot.task,
                &job_snapshot.version.to_string(),
                remote.result_head_commit.as_deref(),
            )?;
            if !git::verify_branch_resolves_to(path_env, &meta.repo_root, &branch, &oid)? {
                return Err(HostError::operation(format!(
                    "imported branch {branch} is not persistently reachable at {oid}"
                )));
            }
            Ok((branch, oid))
        }) {
            Ok((branch, oid)) => {
                imported_branch = Some(branch);
                imported_commit = Some(oid);
            }
            Err(error) => {
                extra_error = Some(format!("failed to import result git bundle: {error}"));
                preserve_target = true;
            }
        }
    }

    let mut details = if remote.details.is_object() {
        remote.details
    } else {
        json!({})
    };
    details["target_host"] = json!(meta.peer_id);
    if job_snapshot.role == Role::Verify {
        details["verify_host"] = json!(meta.peer_id);
        if let Some(commit) = &imported_commit {
            details["verified_commit"] = json!(commit);
            details["remote_commit"] = json!(commit);
        }
    } else {
        details["delivery_host"] = json!(meta.peer_id);
        if let Some(branch) = &imported_branch {
            details["remote_branch"] = json!(branch);
        }
        if let Some(commit) = &imported_commit {
            details["delivery_commit"] = json!(commit);
            details["remote_commit"] = json!(commit);
        }
    }
    if preserve_target {
        details["target_artifacts_preserved"] = json!(true);
    }

    let mut summary = remote.summary;
    if let Some(err) = &extra_error {
        summary = format!("{summary} | {err}");
    }
    summary = if let Some(branch) = &imported_branch {
        format!("{summary} [host={} branch={branch}]", meta.peer_id)
    } else {
        format!("{summary} [host={}]", meta.peer_id)
    };

    let status = if extra_error.is_some()
        && matches!(
            remote.status,
            OutcomeStatus::Delivered | OutcomeStatus::Passed
        ) {
        OutcomeStatus::Failed
    } else {
        remote.status
    };
    let reason = if extra_error.is_some() && remote.reason_code == ReasonCode::Ok {
        if remote.bundle_state == RemoteBundleState::DirtyWorktree {
            ReasonCode::ScopeConflict
        } else {
            ReasonCode::EnvIssue
        }
    } else {
        remote.reason_code
    };
    let passed = extra_error.is_none() && remote.passed && !remote.aborted;

    let mut result = JobResult {
        status,
        aborted: remote.aborted,
        reason,
        report: local_report_path.clone(),
        artifact: remote.artifact_version,
        summary,
        observed: Observability {
            engine_session_id: remote.engine_session_id,
            model: remote.model,
            usage: remote.usage,
        },
        details,
        l3_report: None,
        verify_report: None,
        passed,
        missing_outcome: remote.missing_outcome,
    };

    let verify_target = meta
        .verify_host
        .clone()
        .unwrap_or_else(|| meta.peer_id.clone());

    // Commit Phase 2 (Imported) under State lock: write single terminal ledger event FIRST,
    // check its Result, retire proxy to exited + HistoryStore, and compact remote_jobs cache.
    let (verify_launch, allow_ack, same_host_verify) = {
        let mut guard = state.lock().unwrap();
        if guard
            .jobs
            .get(job_id)
            .is_none_or(|live| live.phase == Phase::Complete)
            || meta.relay_stop.load(Ordering::Acquire)
        {
            retire_remote_proxy_to_exited(&mut guard, session_id, job_id, true, None, None);
            guard.locks.release(job_id);
            return;
        }

        let ledger_res = guard
            .job_event(
                &job_snapshot,
                outcome_event_for_remote(job_snapshot.role, result.status, remote.aborted),
                Some(result.observed.clone()),
            )
            .and_then(|mut event| {
                event.engine = Some(remote.engine.clone());
                event.model_family = remote.model_family.clone();
                event.duration_sec = remote.duration_sec;
                event.exit_code = remote.exit_code;
                event.signal = remote.signal;
                event.report_path = local_report_path
                    .as_deref()
                    .and_then(|p| guard.ledger_report_path(&job_snapshot.workspace, p).ok());
                event.artifact_version.clone_from(&result.artifact);
                event.reason_code = Some(result.reason);
                event.summary = Some(result.summary.clone());
                guard.append(&job_snapshot.workspace, &event)
            });
        if let Err(ledger_err) = ledger_res {
            preserve_target = true;
            result.status = OutcomeStatus::Failed;
            result.passed = false;
            if result.reason == ReasonCode::Ok {
                result.reason = ReasonCode::EnvIssue;
            }
            result.summary = format!("{} | ledger write failed: {ledger_err}", result.summary);
            result.details["target_artifacts_preserved"] = json!(true);
        }

        let clean_exit = (remote.aborted || !remote.missing_outcome)
            && !preserve_target
            && extra_error.is_none();
        retire_remote_proxy_to_exited(
            &mut guard,
            session_id,
            job_id,
            clean_exit,
            remote.exit_code,
            remote.signal,
        );
        guard.locks.release(job_id);

        if let Some(rm) = guard.remote_jobs.get_mut(job_id) {
            rm.result_head_commit = imported_commit.clone();
            rm.imported_branch = imported_branch.clone();
            rm.compact_after_terminal();
        }
        if let Some(live) = guard.jobs.get_mut(job_id) {
            live.stack.engine = remote.engine.clone();
            if imported_branch.is_some() {
                live.worktree_branch.clone_from(&imported_branch);
            }
            if live.role == Role::L3 {
                live.delivery_meta = Some(DeliveryMetadata {
                    delivery_host: meta.peer_id.clone(),
                    remote_branch: imported_branch.clone(),
                    delivery_commit: imported_commit.clone(),
                });
            }
        }

        let should_auto_verify = job_snapshot.role == Role::L3
            && result.status == OutcomeStatus::Delivered
            && job_snapshot.auto_verify
            && !skip_auto_verify
            && !shutting_down
            && !preserve_target
            && extra_error.is_none();
        let same_host_verify = should_auto_verify && verify_target == meta.peer_id;

        if preserve_target {
            let _ = guard.origin_remote_store.update(job_id, |rec| {
                rec.stage = OriginRemoteStage::PreservedError;
                rec.imported_branch.clone_from(&imported_branch);
                rec.imported_commit.clone_from(&imported_commit);
                rec.last_error = Some(result.summary.clone());
            });
        } else {
            let _ = guard.origin_remote_store.update(job_id, |rec| {
                rec.stage = OriginRemoteStage::Imported;
                rec.imported_branch.clone_from(&imported_branch);
                rec.imported_commit.clone_from(&imported_commit);
            });
        }

        let launch = if should_auto_verify {
            if let Some(live) = guard.jobs.get_mut(job_id) {
                live.phase = Phase::Verifying;
                live.result = Some(result.clone());
            }
            Some((
                verify_target.clone(),
                imported_branch.clone(),
                imported_commit.clone(),
                remote.engine,
                remote.model_family,
                local_report_path.clone(),
                meta.clone(),
            ))
        } else {
            guard.finish(job_id, result.clone());
            None
        };
        (launch, !preserve_target, same_host_verify)
    };

    // Phase 3 (Acked): ONLY send PeerAckRemoteJob after ALL local durability + ledger succeeded!
    if allow_ack && !same_host_verify && ack_remote_best_effort(meta, job_id, Some(relay_client)) {
        state.lock().unwrap().origin_remote_store.remove(job_id);
    }

    if let Some((
        verify_target,
        imported_branch,
        imported_commit,
        parent_engine,
        parent_family,
        l3_report_path,
        parent_meta,
    )) = verify_launch
    {
        let launch_res = launch_remote_auto_verify(
            state,
            &job_snapshot,
            &parent_meta,
            &verify_target,
            &local_host_id,
            imported_branch.as_deref(),
            imported_commit.as_deref(),
            &parent_engine,
            parent_family.as_deref(),
            l3_report_path.as_deref(),
            same_host_verify,
        );
        if let Err(error) = launch_res {
            if same_host_verify
                && allow_ack
                && ack_remote_best_effort(meta, job_id, Some(relay_client))
            {
                state.lock().unwrap().origin_remote_store.remove(job_id);
            }
            let mut guard = state.lock().unwrap();
            guard
                .diagnostics
                .insert(job_id.to_owned(), error.to_string());
            result.passed = false;
            result.summary = format!("{} | Verification launch failed: {error}", result.summary);
            guard.finish(job_id, result);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn launch_remote_auto_verify(
    state: &Arc<Mutex<State>>,
    parent: &Job,
    parent_meta: &RemoteOriginJob,
    verify_target: &str,
    local_host_id: &str,
    imported_branch: Option<&str>,
    imported_commit: Option<&str>,
    parent_engine: &str,
    parent_family: Option<&str>,
    l3_report_path: Option<&Path>,
    ack_parent_after_start: bool,
) -> Result<()> {
    let profile = parent.verify_profile.clone().unwrap_or_else(|| {
        let guard = state.lock().unwrap();
        dispatch::verify_profile(&guard.config, parent.tier).to_owned()
    });
    if verify_target == local_host_id {
        // Remote L3 -> Local VERIFY: bind VERIFY to an immutable detached-HEAD read-only isolated
        // worktree at `imported_commit` (restoring `repo_subdir`), never reusing stale `parent.cwd`.
        let verify_job_id = new_id("job")?;
        let verify_session_id = new_id("sess")?;
        let commit_sha = imported_commit
            .map(str::to_owned)
            .unwrap_or_else(|| parent_meta.base_commit.clone());
        let (path_env, data_dir) = {
            let guard = state.lock().unwrap();
            (guard.options.path_env.clone(), guard.data_dir.clone())
        };
        let verify_wt = create_local_verify_worktree(
            path_env.as_deref(),
            data_dir.as_deref(),
            &parent_meta.repo_root,
            parent_meta.repo_subdir.as_deref(),
            &parent.task,
            &verify_job_id,
            &commit_sha,
        )?;
        let start_res = {
            let mut guard = state.lock().unwrap();
            let stack = select_verify_candidate(
                &guard.config,
                &profile,
                parent_engine,
                parent_family.unwrap_or(UNKNOWN_FAMILY),
                None,
            )
            .map_err(HostError::operation)?;
            let mut verify_job = Job {
                id: verify_job_id,
                session_id: verify_session_id,
                caller_session: parent.caller_session.clone(),
                workspace: parent.workspace.clone(),
                target: parent.target.clone(),
                role: Role::Verify,
                task: parent.task.clone(),
                version: parent.version,
                tier: parent.tier,
                kind: DispatchKind::Verify,
                access: AccessMode::ReadOnly,
                cwd: verify_wt.execution_cwd.clone(),
                lock_path: verify_wt.worktree_dir.clone(),
                paths: parent.paths.clone(),
                chain: parent.chain.clone(),
                stack,
                profile,
                proxy: ProxyOverride::FollowRules,
                batch: parent.batch.clone(),
                parent: Some(parent.id.clone()),
                auto_verify: false,
                verify_profile: None,
                verify_host: None,
                phase: Phase::AwaitingApproval,
                started: None,
                summary: Some("Independent verification of the delivered artifact".into()),
                result: None,
                gap_replies: 0,
                block_epoch: 0,
                gap_notified_turn: None,
                startup_retries: 0,
                handoff: None,
                created_worktree: None,
                verify_worktree: Some(verify_wt.clone()),
                worktree_branch: imported_branch
                    .map(str::to_owned)
                    .or_else(|| parent.worktree_branch.clone()),
                delivery_meta: None,
                read_only_snapshot: None,
            };
            guard.start_job(&mut verify_job)?;
            guard.jobs.insert(verify_job.id.clone(), verify_job);
            Ok(())
        };
        if start_res.is_err() {
            git::cleanup_remote_worktree(
                path_env.as_deref(),
                &verify_wt.repo_root,
                &verify_wt.worktree_dir,
                verify_wt.branch.as_deref(),
                verify_wt.incoming_ref.as_deref(),
            );
        }
        return start_res;
    }

    let (transport, home_dir, path_env) = {
        let guard = state.lock().unwrap();
        let transport =
            DaemonTransport::from_peer(verify_target, &guard.config, guard.data_dir.as_deref())?;
        (
            transport,
            guard.config.home_dir().to_path_buf(),
            guard.options.path_env.clone(),
        )
    };
    let base_commit = imported_commit
        .map(str::to_owned)
        .unwrap_or_else(|| parent_meta.base_commit.clone());
    let mut recent_commits = vec![base_commit.clone()];
    if let Ok(extra) = git::recent_commits(
        path_env.as_deref(),
        &parent_meta.repo_root,
        git::MAX_RECENT_COMMITS - 1,
    ) {
        recent_commits.extend(extra);
    }
    let bundle_source_ref = imported_branch
        .map(|b| format!("refs/heads/{b}"))
        .unwrap_or_else(|| "HEAD".to_owned());

    let (l3_report_filename, l3_report_text, l3_report_sha256) = if let Some(path) = l3_report_path
        && path.is_file()
    {
        let text = fs::read_to_string(path).map_err(HostError::operation)?;
        let sha = sha256_hex(text.as_bytes());
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| HostError::invalid("l3 report filename must be valid UTF-8"))?
            .to_owned();
        (Some(name), Some(text), Some(sha))
    } else {
        (None, None, None)
    };
    let verify_report_filename = parent
        .paths
        .verify_report
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| HostError::invalid("verify report filename must be valid UTF-8"))?
        .to_owned();

    let mut verify_job = Job {
        id: new_id("job")?,
        session_id: new_id("sess")?,
        caller_session: parent.caller_session.clone(),
        workspace: parent.workspace.clone(),
        target: parent.target.clone(),
        role: Role::Verify,
        task: parent.task.clone(),
        version: parent.version,
        tier: parent.tier,
        kind: DispatchKind::Verify,
        access: AccessMode::ReadOnly,
        cwd: parent.cwd.clone(),
        lock_path: parent_meta.repo_root.clone(),
        paths: parent.paths.clone(),
        chain: parent.chain.clone(),
        stack: SelectedStack {
            engine: "remote".into(),
            model: None,
            model_family: UNKNOWN_FAMILY.into(),
            thought_level: None,
        },
        profile,
        proxy: ProxyOverride::FollowRules,
        batch: parent.batch.clone(),
        parent: Some(parent.id.clone()),
        auto_verify: false,
        verify_profile: None,
        verify_host: None,
        phase: Phase::AwaitingApproval,
        started: None,
        summary: Some("Independent verification of the delivered artifact".into()),
        result: None,
        gap_replies: 0,
        block_epoch: 0,
        gap_notified_turn: None,
        startup_retries: 0,
        handoff: None,
        created_worktree: None,
        verify_worktree: None,
        worktree_branch: imported_branch
            .map(str::to_owned)
            .or_else(|| parent.worktree_branch.clone()),
        delivery_meta: None,
        read_only_snapshot: None,
    };
    let verify_meta = RemoteOriginJob {
        peer_id: verify_target.to_owned(),
        verify_host: None,
        transport,
        home_dir,
        repo_id: parent_meta.repo_id.clone(),
        repo_root: parent_meta.repo_root.clone(),
        repo_subdir: parent_meta.repo_subdir.clone(),
        base_commit,
        recent_commits,
        bundle_source_ref,
        brief_filename: parent_meta.brief_filename.clone(),
        brief_text: parent_meta.brief_text.clone(),
        brief_sha256: parent_meta.brief_sha256.clone(),
        report_filename: verify_report_filename,
        l3_report_filename,
        l3_report_text,
        l3_report_sha256,
        verify_parent_engine: Some(parent_engine.to_owned()),
        verify_parent_family: parent_family.map(str::to_owned),
        stack_override: None,
        model_override: None,
        permission_mode: parent_meta.permission_mode,
        remote_session_id: None,
        result_head_commit: None,
        imported_branch: None,
        wake: Arc::new((Mutex::new(false), Condvar::new())),
        relay_stop: Arc::new(AtomicBool::new(false)),
        active_client: Arc::new(Mutex::new(None)),
        mode: parent_meta.mode,
        ack_parent_after_start: ack_parent_after_start
            .then(|| (Box::new(parent_meta.clone()), parent.id.clone())),
    };
    start_prepared_remote_job(state, &mut verify_job, verify_meta, parent_meta.mode)?;
    Ok(())
}

/// Off-lock launcher for Local L3 -> Remote `verify_host` auto-verification.
pub(super) fn run_local_to_remote_auto_verify(
    state: Arc<Mutex<State>>,
    pending: PendingRemoteAutoVerify,
) {
    let PendingRemoteAutoVerify {
        parent_job_id,
        verify_host,
        mut delivery,
    } = pending;
    let launch_res = (|| -> Result<()> {
        let (parent, transport, home_dir, path_env, permission_mode, notify_mode, parent_family) = {
            let guard = state.lock().unwrap();
            let parent =
                guard.jobs.get(&parent_job_id).cloned().ok_or_else(|| {
                    HostError::invalid("parent job missing for remote auto_verify")
                })?;
            if guard.is_shutting_down() || parent.phase != Phase::Verifying {
                return Ok(());
            }
            let transport =
                DaemonTransport::from_peer(&verify_host, &guard.config, guard.data_dir.as_deref())?;
            let permission_mode = guard.inherited_permission_mode(&parent.caller_session);
            let notify_mode = parent
                .batch
                .as_deref()
                .and_then(|b| {
                    guard
                        .batches
                        .get(&(parent.caller_session.clone(), b.to_owned()))
                })
                .map_or(protocol::NotifyMode::Each, |b| b.mode);
            let parent_family = delivery
                .observed
                .model
                .as_deref()
                .map(|m| guard.observed_family(&parent, m));
            (
                parent,
                transport,
                guard.config.home_dir().to_path_buf(),
                guard.options.path_env.clone(),
                permission_mode,
                notify_mode,
                parent_family,
            )
        };

        let Some(repo_root) = git::worktree_toplevel(path_env.as_deref(), &parent.cwd)? else {
            return Err(HostError::invalid(
                "local-to-remote verify_host requires parent execution_cwd inside a Git repository",
            ));
        };
        let repo_subdir = parent
            .cwd
            .strip_prefix(&repo_root)
            .ok()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| p.to_str())
            .map(str::to_owned);
        let base_commit = parent
            .delivery_meta
            .as_ref()
            .and_then(|m| m.delivery_commit.clone())
            .unwrap_or(git::head_commit(path_env.as_deref(), &repo_root)?);
        let mut recent_commits = vec![base_commit.clone()];
        if let Ok(extra) =
            git::recent_commits(path_env.as_deref(), &repo_root, git::MAX_RECENT_COMMITS - 1)
        {
            recent_commits.extend(extra);
        }
        recent_commits.truncate(git::MAX_RECENT_COMMITS);

        let brief_text = fs::read_to_string(&parent.paths.brief).map_err(HostError::operation)?;
        if brief_text.len() > MAX_TEXT_ARTIFACT_BYTES {
            return Err(HostError::invalid("brief exceeds 4 MiB cross-host limit"));
        }
        let brief_sha256 = sha256_hex(brief_text.as_bytes());
        let brief_filename = parent
            .paths
            .brief
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| HostError::invalid("brief filename must be valid UTF-8"))?
            .to_owned();
        let verify_report_filename = parent
            .paths
            .verify_report
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| HostError::invalid("verify report filename must be valid UTF-8"))?
            .to_owned();
        let l3_report_src = delivery.report.as_deref().unwrap_or(&parent.paths.report);
        let (l3_report_filename, l3_report_text, l3_report_sha256) = if l3_report_src.is_file() {
            let text = fs::read_to_string(l3_report_src).map_err(HostError::operation)?;
            if text.len() > MAX_TEXT_ARTIFACT_BYTES {
                return Err(HostError::invalid(
                    "l3 report exceeds 4 MiB cross-host limit",
                ));
            }
            let sha = sha256_hex(text.as_bytes());
            let name = l3_report_src
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(|| HostError::invalid("l3 report filename must be valid UTF-8"))?
                .to_owned();
            (Some(name), Some(text), Some(sha))
        } else {
            (None, None, None)
        };

        let profile = parent.verify_profile.clone().unwrap_or_else(|| {
            let guard = state.lock().unwrap();
            dispatch::verify_profile(&guard.config, parent.tier).to_owned()
        });
        let mut verify_job = Job {
            id: new_id("job")?,
            session_id: new_id("sess")?,
            caller_session: parent.caller_session.clone(),
            workspace: parent.workspace.clone(),
            target: parent.target.clone(),
            role: Role::Verify,
            task: parent.task.clone(),
            version: parent.version,
            tier: parent.tier,
            kind: DispatchKind::Verify,
            access: AccessMode::ReadOnly,
            cwd: parent.cwd.clone(),
            lock_path: repo_root.clone(),
            paths: parent.paths.clone(),
            chain: parent.chain.clone(),
            stack: SelectedStack {
                engine: "remote".into(),
                model: None,
                model_family: UNKNOWN_FAMILY.into(),
                thought_level: None,
            },
            profile,
            proxy: ProxyOverride::FollowRules,
            batch: parent.batch.clone(),
            parent: Some(parent.id.clone()),
            auto_verify: false,
            verify_profile: None,
            verify_host: None,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: Some("Independent verification of the delivered artifact".into()),
            result: None,
            gap_replies: 0,
            block_epoch: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            verify_worktree: None,
            worktree_branch: parent.worktree_branch.clone(),
            delivery_meta: None,
            read_only_snapshot: None,
        };
        let verify_meta = RemoteOriginJob {
            peer_id: verify_host.clone(),
            verify_host: None,
            transport,
            home_dir,
            repo_id: parent.target.clone(),
            repo_root,
            repo_subdir,
            base_commit,
            recent_commits,
            bundle_source_ref: "HEAD".into(),
            brief_filename,
            brief_text,
            brief_sha256,
            report_filename: verify_report_filename,
            l3_report_filename,
            l3_report_text,
            l3_report_sha256,
            verify_parent_engine: Some(parent.stack.engine.clone()),
            verify_parent_family: parent_family,
            stack_override: None,
            model_override: None,
            permission_mode,
            remote_session_id: None,
            result_head_commit: None,
            imported_branch: None,
            wake: Arc::new((Mutex::new(false), Condvar::new())),
            relay_stop: Arc::new(AtomicBool::new(false)),
            active_client: Arc::new(Mutex::new(None)),
            mode: notify_mode,
            ack_parent_after_start: None,
        };
        start_prepared_remote_job(&state, &mut verify_job, verify_meta, notify_mode)?;
        Ok(())
    })();

    if let Err(error) = launch_res {
        let mut guard = state.lock().unwrap();
        if guard
            .jobs
            .get(&parent_job_id)
            .is_some_and(|job| job.phase == Phase::Verifying)
        {
            guard
                .diagnostics
                .insert(parent_job_id.clone(), error.to_string());
            delivery.passed = false;
            delivery.summary =
                format!("{} | Verification launch failed: {error}", delivery.summary);
            guard.finish(&parent_job_id, delivery);
        }
    }
}

/// Immediately clean up an origin-side remote proxy session (even when the target peer is offline)
/// and queue a background remote cancel + ACK so the target cleans up once reachable again.
pub(super) fn kill_remote_proxy_session(state: &Arc<Mutex<State>>, session_id: &str) -> Result<()> {
    let cancel_task = {
        let mut guard = state.lock().unwrap();
        let Some(proxy) = guard.remote_sessions.get(session_id) else {
            return Err(HostError::invalid("unknown remote proxy session"));
        };
        let job_id = proxy.job_id.clone();
        proxy.signal_stop();
        let cancel_info = guard.remote_jobs.get(&job_id).map(|meta| {
            meta.signal_stop();
            PendingRemoteCancel {
                job_id: job_id.clone(),
                transport: meta.transport.clone(),
                home_dir: meta.home_dir.clone(),
            }
        });
        retire_remote_proxy_to_exited(&mut guard, session_id, &job_id, true, None, None);
        guard.locks.release(&job_id);
        if let Some(job) = guard.jobs.get(&job_id).cloned()
            && job.phase != Phase::Complete
        {
            if let Ok(mut event) = guard.job_event(&job, EventKind::Aborted, None) {
                event.reason_code = Some(ReasonCode::HumanGate);
                event.summary = Some("session killed locally".into());
                let _ = guard.append(&job.workspace, &event);
            }
            let mut result = JobResult::internal(ReasonCode::HumanGate, "session killed locally");
            result.aborted = true;
            guard.finish(&job_id, result);
        }
        if let Some(rm) = guard.remote_jobs.get_mut(&job_id) {
            rm.compact_after_terminal();
        }
        let _ = guard.origin_remote_store.update(&job_id, |rec| {
            rec.stage = OriginRemoteStage::PendingCancel;
            rec.last_error = Some("session killed locally".into());
        });
        if let Some(cancel) = cancel_info {
            guard.pending_remote_cancels.push(cancel);
            guard.unpark_supervisor();
            true
        } else {
            false
        }
    };
    let _ = cancel_task;
    Ok(())
}

/// Best-effort off-lock remote cancel + ACK reconciler that retries across transient disconnects
/// until the target confirms cancellation and cleans up (or the host stops).
pub(super) fn run_remote_cancel_and_ack(state: Arc<Mutex<State>>, task: PendingRemoteCancel) {
    let mut backoff = RELAY_BACKOFF_INITIAL;
    let started = Instant::now();
    loop {
        if state.lock().unwrap().is_shutting_down() {
            return;
        }
        let done = match DaemonClient::attach_transport(
            task.transport.clone(),
            task.home_dir.clone(),
            false,
        ) {
            Ok(client) => {
                let cancel_res = client.peer_cancel_remote_job(&task.job_id, true);
                let finished = match cancel_res {
                    Ok(()) => {
                        // Wait briefly for target to complete sealing after abort, then ACK.
                        let _ = client.peer_poll_remote_job_wait(&task.job_id, 0, 2_000);
                        match client.peer_ack_remote_job(&task.job_id) {
                            Ok(()) => true,
                            Err(HostError::Invalid(_)) => false, // Still sealing; retry shortly.
                            Err(_) => false,
                        }
                    }
                    Err(HostError::Invalid(msg)) if msg.contains("unknown") => true,
                    Err(_) => false,
                };
                client.detach();
                finished
            }
            Err(_) => false,
        };
        if done {
            state
                .lock()
                .unwrap()
                .origin_remote_store
                .remove(&task.job_id);
            return;
        }
        if started.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
            return;
        }
        thread::sleep(backoff);
        backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
    }
}

/// Reconcile any persisted outbound cross-host jobs left from before an origin restart.
pub(super) fn recover_origin_remote_jobs(state: &Arc<Mutex<State>>) {
    let records = state.lock().unwrap().origin_remote_store.list();
    for rec in records {
        match rec.stage {
            OriginRemoteStage::PreservedError => {
                // Intentionally preserved on target for manual recovery; do not auto-ACK.
            }
            OriginRemoteStage::PendingCancel => {
                let transport = {
                    let guard = state.lock().unwrap();
                    DaemonTransport::from_peer(
                        &rec.peer_id,
                        &guard.config,
                        guard.data_dir.as_deref(),
                    )
                    .ok()
                    .map(|t| (t, guard.config.home_dir().to_path_buf()))
                };
                if let Some((transport, home_dir)) = transport {
                    let rc = PendingRemoteCancel {
                        job_id: rec.job_id.clone(),
                        transport,
                        home_dir,
                    };
                    let rc_state = state.clone();
                    let name =
                        format!("anulus-rcancel-{}", &rec.job_id[..rec.job_id.len().min(10)]);
                    if let Ok(handle) = thread::Builder::new()
                        .name(name)
                        .spawn(move || run_remote_cancel_and_ack(rc_state, rc))
                    {
                        state.lock().unwrap().background_threads.push(handle);
                    }
                }
            }
            OriginRemoteStage::Imported => {
                let transport = {
                    let guard = state.lock().unwrap();
                    DaemonTransport::from_peer(
                        &rec.peer_id,
                        &guard.config,
                        guard.data_dir.as_deref(),
                    )
                    .ok()
                    .map(|t| (t, guard.config.home_dir().to_path_buf()))
                };
                if let Some((transport, home_dir)) = transport {
                    let ack_state = state.clone();
                    let job_id = rec.job_id.clone();
                    let name = format!("anulus-rack-{}", &job_id[..job_id.len().min(10)]);
                    if let Ok(handle) = thread::Builder::new().name(name).spawn(move || {
                        let mut backoff = RELAY_BACKOFF_INITIAL;
                        let started = Instant::now();
                        loop {
                            if ack_state.lock().unwrap().is_shutting_down() {
                                return;
                            }
                            let ok = match DaemonClient::attach_transport(
                                transport.clone(),
                                home_dir.clone(),
                                false,
                            ) {
                                Ok(client) => {
                                    let res = client.peer_ack_remote_job(&job_id);
                                    client.detach();
                                    res.is_ok()
                                        || matches!(res, Err(HostError::Invalid(ref m)) if m.contains("unknown"))
                                }
                                Err(_) => false,
                            };
                            if ok {
                                ack_state.lock().unwrap().origin_remote_store.remove(&job_id);
                                return;
                            }
                            if started.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                                return;
                            }
                            thread::sleep(backoff);
                            backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
                        }
                    }) {
                        state.lock().unwrap().background_threads.push(handle);
                    }
                }
            }
            OriginRemoteStage::Starting
            | OriginRemoteStage::Running
            | OriginRemoteStage::Disconnected => {
                recover_in_flight_origin_job(state, rec);
            }
        }
    }
}

fn recover_in_flight_origin_job(state: &Arc<Mutex<State>>, rec: PersistedOriginRemoteJob) {
    let Ok(version) = rec.brief_version.parse::<BriefVersion>() else {
        return;
    };
    let setup = {
        let mut guard = state.lock().unwrap();
        let Ok(transport) =
            DaemonTransport::from_peer(&rec.peer_id, &guard.config, guard.data_dir.as_deref())
        else {
            return;
        };
        let home_dir = guard.config.home_dir().to_path_buf();
        let path_env = guard.options.path_env.clone();
        let wake = Arc::new((Mutex::new(false), Condvar::new()));
        let relay_stop = Arc::new(AtomicBool::new(false));
        let active_client = Arc::new(Mutex::new(None));
        let job = Job {
            id: rec.job_id.clone(),
            session_id: rec.session_id.clone(),
            caller_session: rec.caller_session.clone(),
            workspace: rec.workspace.clone(),
            target: rec.target.clone(),
            role: rec.role,
            task: rec.task_id.clone(),
            version,
            tier: rec.tier,
            kind: rec.kind,
            access: rec.access_mode,
            cwd: rec.cwd.clone(),
            lock_path: rec.repo_root.clone(),
            paths: TaskPaths {
                brief: rec.brief_path.clone(),
                report: rec.report_path.clone(),
                verify_report: rec.verify_report_path.clone(),
                evidence: rec.evidence_dir.clone(),
            },
            chain: vec![rec.workspace.clone(), rec.target.clone()],
            stack: SelectedStack {
                engine: format!("remote:{}", rec.peer_id),
                model: None,
                model_family: UNKNOWN_FAMILY.into(),
                thought_level: None,
            },
            profile: rec.profile.clone(),
            proxy: ProxyOverride::FollowRules,
            batch: rec.batch_id.clone(),
            parent: rec.parent_job_id.clone(),
            auto_verify: rec.auto_verify,
            verify_profile: rec.verify_profile.clone(),
            verify_host: rec.verify_host.clone(),
            phase: Phase::Running,
            started: Some(Instant::now()),
            summary: rec.summary.clone(),
            result: None,
            gap_replies: 0,
            block_epoch: rec.block_epoch,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            verify_worktree: None,
            worktree_branch: rec.imported_branch.clone(),
            delivery_meta: None,
            read_only_snapshot: None,
        };
        let brief_text = fs::read_to_string(&rec.brief_path).unwrap_or_default();
        let brief_sha256 = sha256_hex(brief_text.as_bytes());
        let meta = RemoteOriginJob {
            peer_id: rec.peer_id.clone(),
            verify_host: rec.verify_host.clone(),
            transport: transport.clone(),
            home_dir: home_dir.clone(),
            repo_id: rec.target.clone(),
            repo_root: rec.repo_root.clone(),
            repo_subdir: rec.repo_subdir.clone(),
            base_commit: rec.base_commit.clone(),
            recent_commits: Vec::new(),
            bundle_source_ref: "HEAD".into(),
            brief_filename: rec
                .brief_path
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("brief.md")
                .to_owned(),
            brief_text,
            brief_sha256,
            report_filename: dispatch::result_path(rec.role, &job.paths)
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("report.md")
                .to_owned(),
            l3_report_filename: None,
            l3_report_text: None,
            l3_report_sha256: None,
            verify_parent_engine: None,
            verify_parent_family: None,
            stack_override: None,
            model_override: None,
            permission_mode: None,
            remote_session_id: rec.remote_session_id.clone(),
            result_head_commit: rec.imported_commit.clone(),
            imported_branch: rec.imported_branch.clone(),
            wake: wake.clone(),
            relay_stop: relay_stop.clone(),
            active_client: active_client.clone(),
            mode: protocol::NotifyMode::Each,
            ack_parent_after_start: None,
        };
        let _ = guard
            .locks
            .acquire(&job.lock_path, &job.id, job.role, job.access);
        guard
            .receipt_callers
            .entry(rec.caller_session.clone())
            .or_insert_with(|| ReceiptCaller {
                role: Role::L2Interactive,
                workspace: rec.workspace.clone(),
                introduced: true,
            });
        let mut proxy = RemoteProxySession::new(
            job.id.clone(),
            job.access,
            PermissionMode::default(),
            transport,
            home_dir,
            wake,
            relay_stop,
            active_client,
        );
        proxy.remote_session_id = rec.remote_session_id.clone();
        guard.remote_sessions.insert(job.session_id.clone(), proxy);
        guard.remote_jobs.insert(job.id.clone(), meta.clone());
        guard.jobs.insert(job.id.clone(), job);
        (meta, path_env)
    };
    let (meta, path_env) = setup;
    let relay_state = state.clone();
    let job_id = rec.job_id.clone();
    let session_id = rec.session_id.clone();
    let after_seq = rec.after_seq;
    let name = format!("anulus-reconcile-{}", &job_id[..job_id.len().min(10)]);
    if let Ok(handle) = thread::Builder::new().name(name).spawn(move || {
        let mut relay_client: Option<Arc<DaemonClient>> = None;
        run_poll_and_finalize_loop(
            &relay_state,
            &job_id,
            &session_id,
            &meta,
            after_seq,
            path_env.as_deref(),
            &mut relay_client,
        );
        reset_relay_client(&mut relay_client, Some(&meta));
    }) {
        state.lock().unwrap().background_threads.push(handle);
    }
}

fn outcome_event_for_remote(role: Role, status: OutcomeStatus, aborted: bool) -> EventKind {
    if aborted {
        return EventKind::Aborted;
    }
    use OutcomeStatus::*;
    match status {
        Delivered if role == Role::L2Handoff => EventKind::HandoffDelivered,
        Delivered => EventKind::Delivered,
        GapBlocked => EventKind::GapBlocked,
        ExternalBlocked => EventKind::ExternalBlocked,
        Passed => EventKind::VerifyPassed,
        Rework => EventKind::VerifyRework,
        NeedsHuman => EventKind::NeedsHuman,
        Escalated => EventKind::HandoffEscalated,
        Failed => EventKind::Failed,
    }
}

pub(super) fn reply_remote(
    state: &Arc<Mutex<State>>,
    identity: &Identity,
    request: protocol::Reply,
) -> Result<Value> {
    let (job, meta, action_str, expected_block_epoch) = {
        let guard = state.lock().unwrap();
        let workspace = guard.governance(identity)?.to_owned();
        let job = guard
            .jobs
            .get(&request.job_id)
            .filter(|job| {
                job.workspace == workspace
                    && job.role == Role::L3
                    && job.phase == Phase::GapBlocked
                    && (job.caller_session == identity.session_id
                        || (identity.role == Role::L2Interactive
                            && guard.caller_closed(&job.caller_session)))
            })
            .cloned()
            .ok_or_else(|| denied("only the dispatching session can answer a blocked L3 job"))?;
        let action_str = match request.action {
            protocol::ReplyAction::Resume => {
                check_retry_limit(
                    identity.role,
                    job.gap_replies,
                    guard.config.interactive_retry_limit,
                    guard.config.handoff_retry_limit,
                )?;
                for path in &request.whitelist_additions {
                    if path.is_absolute()
                        || path
                            .components()
                            .any(|c| c == std::path::Component::ParentDir)
                        || path.as_os_str().is_empty()
                        || path == Path::new(".")
                    {
                        return Err(HostError::invalid(
                            "whitelist addition must name a relative child path",
                        ));
                    }
                }
                "resume"
            }
            protocol::ReplyAction::Abort => "abort",
        };
        let meta = guard
            .remote_jobs
            .get(&job.id)
            .cloned()
            .ok_or_else(|| HostError::invalid("missing remote job metadata"))?;
        let expected_epoch = job.block_epoch;
        (job, meta, action_str, expected_epoch)
    };
    let additions: Vec<String> = request
        .whitelist_additions
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let reply_id = new_id("reply")?;
    let client =
        DaemonClient::attach_transport(meta.transport.clone(), meta.home_dir.clone(), false)?;
    let rpc_res = client.peer_remote_job_reply_with_epoch(
        &job.id,
        action_str,
        &request.message,
        additions,
        Some(expected_block_epoch),
        Some(reply_id),
    );
    client.detach();
    rpc_res?;

    let mut guard = state.lock().unwrap();
    match request.action {
        protocol::ReplyAction::Resume => {
            // Monotonic terminal-state guard: if the relay already finalized the job while the
            // reply RPC response was in flight, NEVER revert `Phase::Complete` back to `Running`!
            let Some(current) = guard.jobs.get(&job.id) else {
                return Ok(json!({
                    "ok": true,
                    "job_id": job.id,
                    "status": "complete",
                }));
            };
            if current.phase == Phase::Complete {
                return Ok(json!({
                    "ok": true,
                    "job_id": job.id,
                    "session_id": job.session_id,
                    "status": "complete",
                }));
            }
            if current.phase != Phase::GapBlocked || current.block_epoch != expected_block_epoch {
                wake_relay(&meta.wake);
                return Ok(json!({
                    "ok": true,
                    "job_id": job.id,
                    "session_id": job.session_id,
                    "status": current.phase.as_str(),
                }));
            }
            let mut event = guard.job_event(&job, EventKind::Replied, None)?;
            event.summary = Some(request.message);
            guard.append(&job.workspace, &event)?;
            if let Some(live) = guard.jobs.get_mut(&job.id) {
                live.caller_session = identity.session_id.clone();
                live.phase = Phase::Running;
                live.result = None;
                live.gap_notified_turn = None;
                live.gap_replies += 1;
            }
            wake_relay(&meta.wake);
            Ok(json!({
                "ok": true,
                "job_id": job.id,
                "session_id": job.session_id,
                "status": "running",
            }))
        }
        protocol::ReplyAction::Abort => {
            wake_relay(&meta.wake);
            Ok(json!({
                "ok": true,
                "job_id": job.id,
                "status": "aborted",
            }))
        }
    }
}

pub(super) fn remote_decide_approval(
    handle: &RemoteSessionHandle,
    approval_id: ApprovalId,
    decision: ApprovalDecision,
) -> Result<()> {
    let client =
        DaemonClient::attach_transport(handle.transport.clone(), handle.home_dir.clone(), false)?;
    let res = client.peer_remote_job_approval(&handle.job_id, approval_id, decision);
    client.detach();
    wake_relay(&handle.wake);
    res
}

pub(super) fn remote_respond_user_input(
    handle: &RemoteSessionHandle,
    id: UserInputId,
    response: UserInputResponse,
) -> Result<()> {
    let client =
        DaemonClient::attach_transport(handle.transport.clone(), handle.home_dir.clone(), false)?;
    let res = client.peer_remote_job_user_input(&handle.job_id, id, response);
    client.detach();
    wake_relay(&handle.wake);
    res
}

pub(super) fn remote_cancel(handle: &RemoteSessionHandle, abort: bool) -> Result<()> {
    let client =
        DaemonClient::attach_transport(handle.transport.clone(), handle.home_dir.clone(), false)?;
    let res = client.peer_cancel_remote_job(&handle.job_id, abort);
    client.detach();
    wake_relay(&handle.wake);
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_after_terminal_releases_heavy_payloads_and_keeps_index() {
        let mut meta = RemoteOriginJob {
            peer_id: "peer-a".into(),
            verify_host: None,
            transport: DaemonTransport::unix(PathBuf::from("/tmp/unused.sock"), "tok".into()),
            home_dir: PathBuf::from("/tmp"),
            repo_id: "repo".into(),
            repo_root: PathBuf::from("/tmp/repo"),
            repo_subdir: Some("sub".into()),
            base_commit: "a".repeat(40),
            recent_commits: vec!["b".repeat(40); 32],
            bundle_source_ref: "HEAD".into(),
            brief_filename: "T-v1.md".into(),
            brief_text: "x".repeat(1024 * 64),
            brief_sha256: "c".repeat(64),
            report_filename: "T-v1.md".into(),
            l3_report_filename: Some("L3.md".into()),
            l3_report_text: Some("y".repeat(1024 * 64)),
            l3_report_sha256: Some("d".repeat(64)),
            verify_parent_engine: None,
            verify_parent_family: None,
            stack_override: Some(vec![]),
            model_override: None,
            permission_mode: None,
            remote_session_id: Some("sess_remote".into()),
            result_head_commit: Some("e".repeat(40)),
            imported_branch: Some("remote/T-v1-abc123".into()),
            wake: Arc::new((Mutex::new(false), Condvar::new())),
            relay_stop: Arc::new(AtomicBool::new(false)),
            active_client: Arc::new(Mutex::new(None)),
            mode: protocol::NotifyMode::Each,
            ack_parent_after_start: None,
        };
        meta.compact_after_terminal();
        assert!(meta.brief_text.is_empty());
        assert!(meta.l3_report_text.is_none());
        assert!(meta.recent_commits.is_empty());
        assert!(meta.stack_override.is_none());
        assert!(meta.ack_parent_after_start.is_none());
        assert_eq!(
            meta.result_head_commit.as_deref(),
            Some("e".repeat(40).as_str())
        );
        assert_eq!(meta.imported_branch.as_deref(), Some("remote/T-v1-abc123"));
    }
}
