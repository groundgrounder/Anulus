//! Cross-host daemon-to-daemon dispatch (`VERIFY` and `L3`) orchestration and hosting.

use super::{dispatch, git, *};
use crate::{
    PeerTransport,
    daemon::{
        DaemonClient, DaemonTransport, MAX_BUNDLE_CHUNK_BYTES, MAX_BUNDLE_TOTAL_BYTES,
        MAX_EVIDENCE_TOTAL_BYTES, PeerGitCheck, PeerSummary, RemoteBundleChunk, RemoteJobEvent,
        RemoteJobPhase, RemoteJobPoll, RemoteJobResult, RemoteJobSpec, RemoteJobStarted,
        remote_jobs::{
            BundleChunkUpload, MAX_POLL_EVENTS, MAX_RETAINED_EVENTS, MAX_TEXT_ARTIFACT_BYTES,
            PersistedRemoteJob, base64_decode, base64_encode, collect_evidence_files,
            is_lower_sha256, now_epoch_sec, sha256_file, validate_job_id,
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
const RELAY_POLL_INTERVAL: Duration = Duration::from_millis(50);
const RELAY_BACKOFF_INITIAL: Duration = Duration::from_millis(100);
const RELAY_BACKOFF_MAX: Duration = Duration::from_secs(2);
const RELAY_MAX_DISCONNECT_WAIT: Duration = Duration::from_secs(300);
const ACK_MAX_ATTEMPTS: usize = 6;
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
    pub event_rx: Option<mpsc::Receiver<HostSessionEvent>>,
    pub events: VecDeque<RemoteJobEvent>,
    pub next_seq: u64,
    pub result: Option<RemoteJobResult>,
    pub result_bundle_path: Option<PathBuf>,
    pub aborted_explicitly: bool,
}

impl HostedRemoteJob {
    fn drain_events(&mut self) {
        let Some(rx) = self.event_rx.as_ref() else {
            return;
        };
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(event) => {
                    let seq = self.next_seq;
                    self.next_seq = self.next_seq.saturating_add(1);
                    self.events.push_back(RemoteJobEvent { seq, event });
                    while self.events.len() > MAX_RETAINED_EVENTS {
                        self.events.pop_front();
                    }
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
    }

    fn events_after(&self, after_seq: u64) -> (Vec<RemoteJobEvent>, u64) {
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
            self.next_seq.saturating_sub(1).max(after_seq)
        } else {
            last_seq
        };
        (out, next)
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
    pub wake: Arc<(Mutex<bool>, Condvar)>,
    pub relay_stop: Arc<AtomicBool>,
    pub mode: protocol::NotifyMode,
    pub ack_parent_after_start: Option<(Box<RemoteOriginJob>, String)>,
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
    pub protocol: ProtocolSessionOverview,
    pub observed: Observability,
    pub pending_user_inputs: Vec<UserInputRequest>,
    pub events: VecDeque<HostSessionEvent>,
    pub subscribers: Vec<SessionSubscriber>,
    pub finished: bool,
}

impl RemoteProxySession {
    fn new(
        job_id: String,
        access_mode: AccessMode,
        permission_mode: PermissionMode,
        transport: DaemonTransport,
        home_dir: PathBuf,
        wake: Arc<(Mutex<bool>, Condvar)>,
        relay_stop: Arc<AtomicBool>,
    ) -> Self {
        Self {
            job_id,
            remote_session_id: None,
            transport,
            home_dir,
            wake,
            relay_stop,
            protocol: ProtocolSessionOverview {
                protocol: crate::ProtocolKind::Acp,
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
    // Bounded TCP pre-check avoids waiting on the default 5s connect timeout for offline TLS peers.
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
        let (live_ids, path_env) = {
            let state = self.state.lock().unwrap();
            (
                state.hosted_remote_jobs.keys().cloned().collect::<Vec<_>>(),
                state.options.path_env.clone(),
            )
        };
        self.remote_job_store
            .maybe_gc(path_env.as_deref(), &live_ids);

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

        let job_dir = self.remote_job_store.ensure_job_dir(&spec.job_id)?;
        let wt_dir = job_dir.join("worktree");
        let worktree = git::create_remote_job_worktree(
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
        )?;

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
            phase: Phase::Running,
            started: Some(Instant::now()),
            summary: spec.summary.clone(),
            result: None,
            gap_replies: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            worktree_branch: worktree.branch.clone(),
            read_only_snapshot: None,
        };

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
                .subscribe_with_wake(None);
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
    ) -> Result<RemoteJobPoll> {
        validate_job_id(job_id)?;
        let mut state = self.state.lock().unwrap();
        if let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) {
            hosted.drain_events();
            let (events, next_seq) = hosted.events_after(after_seq);
            let remote_session_id = hosted.remote_session_id.clone();
            let phase = hosted.phase;
            let result = hosted.result.clone();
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
            return Ok(RemoteJobPoll {
                job_id: job_id.to_owned(),
                phase,
                remote_session_id,
                events,
                next_seq,
                protocol,
                observed,
                pending_approvals,
                pending_user_inputs,
                result,
            });
        }
        drop(state);
        if let Some(persisted) = self.remote_job_store.get_persisted(job_id) {
            return Ok(RemoteJobPoll {
                job_id: persisted.job_id,
                phase: persisted.phase,
                remote_session_id: persisted.remote_session_id.unwrap_or_default(),
                events: Vec::new(),
                next_seq: after_seq,
                protocol: None,
                observed: None,
                pending_approvals: Vec::new(),
                pending_user_inputs: Vec::new(),
                result: persisted.result,
            });
        }
        Err(HostError::invalid(format!("unknown remote job: {job_id}")))
    }

    pub(crate) fn peer_remote_job_approval(
        &self,
        job_id: &str,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> Result<()> {
        validate_job_id(job_id)?;
        let state = self.state.lock().unwrap();
        let session_id = state
            .hosted_remote_jobs
            .get(job_id)
            .map(|hosted| hosted.remote_session_id.clone())
            .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
        state
            .protocol_session(&session_id)?
            .decide(approval_id, decision)
    }

    pub(crate) fn peer_remote_job_user_input(
        &self,
        job_id: &str,
        id: UserInputId,
        response: UserInputResponse,
    ) -> Result<()> {
        validate_job_id(job_id)?;
        let (reply, filter) = {
            let state = self.state.lock().unwrap();
            let session_id = state
                .hosted_remote_jobs
                .get(job_id)
                .map(|hosted| hosted.remote_session_id.clone())
                .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
            let reply = state
                .protocol_session(&session_id)?
                .respond_user_input(id, response)?;
            (reply, state.output_filter.clone())
        };
        reply
            .recv()
            .map_err(HostError::operation)?
            .map_err(|mut error| {
                filter.redact_error(&mut error);
                if error.code == anulus_agent::ErrorCode::InvalidInput {
                    HostError::invalid(error.to_string())
                } else {
                    HostError::operation(error)
                }
            })
    }

    pub(crate) fn peer_remote_job_reply(
        &self,
        job_id: &str,
        action: &str,
        message: &str,
        whitelist_additions: &[String],
    ) -> Result<Value> {
        validate_job_id(job_id)?;
        let mut state = self.state.lock().unwrap();
        if !state.hosted_remote_jobs.contains_key(job_id) {
            return Err(HostError::invalid(format!(
                "unknown live remote job: {job_id}"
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
                    hosted.persisted_snapshot()
                };
                self.remote_job_store.put_persisted(persisted)?;
                Ok(json!({"ok": true, "job_id": job.id, "status": "running"}))
            }
            "abort" => {
                if let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) {
                    hosted.aborted_explicitly = true;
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
        let session_id = state
            .hosted_remote_jobs
            .get(job_id)
            .map(|hosted| hosted.remote_session_id.clone())
            .ok_or_else(|| HostError::invalid(format!("unknown live remote job: {job_id}")))?;
        if abort {
            if let Some(hosted) = state.hosted_remote_jobs.get_mut(job_id) {
                hosted.aborted_explicitly = true;
            }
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
                if hosted.phase != RemoteJobPhase::Complete {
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
        };
        let store = self.remote_job_store.clone();
        if let Some(hosted) = self.hosted_remote_jobs.get_mut(job_id) {
            hosted.drain_events();
            hosted.phase = RemoteJobPhase::GapBlocked;
            hosted.result = Some(wire_result);
            let persisted = hosted.persisted_snapshot();
            let _ = store.put_persisted(persisted);
        }
    }

    pub(super) fn finalize_hosted_remote_job(&mut self, job_id: &str, result: &JobResult) {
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
        let Some(hosted) = self.hosted_remote_jobs.get_mut(job_id) else {
            return;
        };
        hosted.drain_events();

        let (report_text, report_sha256) = if let Some(report_path) = result.report.as_deref()
            && report_path == hosted.report_path
        {
            match fs::read_to_string(report_path) {
                Ok(text) if text.len() <= MAX_TEXT_ARTIFACT_BYTES => {
                    let sha = sha256_hex(text.as_bytes());
                    (Some(text), Some(sha))
                }
                _ => (None, None),
            }
        } else {
            (None, None)
        };
        let evidence = collect_evidence_files(&hosted.evidence_dir);

        let (result_head_commit, result_bundle_path, result_bundle_bytes, result_bundle_sha256) =
            if job.access == AccessMode::Write && job.role == Role::L3 {
                match git::head_commit(path_env.as_deref(), &hosted.worktree_dir) {
                    Ok(head) if head != hosted.base_commit => {
                        let bundle_path = hosted.job_dir.join("result.bundle");
                        let from_common = git::is_ancestor(
                            path_env.as_deref(),
                            &hosted.repo_root,
                            &hosted.base_commit,
                            &head,
                        )
                        .ok()
                        .filter(|yes| *yes)
                        .map(|_| hosted.base_commit.as_str());
                        let target_ref = hosted
                            .worktree_branch
                            .as_deref()
                            .map(|branch| format!("refs/heads/{branch}"))
                            .unwrap_or_else(|| "HEAD".to_owned());
                        let created = git::create_bundle(
                            path_env.as_deref(),
                            &hosted.worktree_dir,
                            from_common,
                            &target_ref,
                            &bundle_path,
                        );
                        match created {
                            Ok(()) => {
                                if let Ok(meta) = fs::metadata(&bundle_path)
                                    && meta.len() <= MAX_BUNDLE_TOTAL_BYTES
                                    && let Ok(sha) = sha256_file(&bundle_path)
                                {
                                    (Some(head), Some(bundle_path), meta.len(), Some(sha))
                                } else {
                                    let _ = fs::remove_file(&bundle_path);
                                    (Some(head), None, 0, None)
                                }
                            }
                            Err(_) => (Some(head), None, 0, None),
                        }
                    }
                    Ok(head) => (Some(head), None, 0, None),
                    Err(_) => (None, None, 0, None),
                }
            } else {
                (Some(hosted.base_commit.clone()), None, 0, None)
            };

        let aborted = result.aborted || hosted.aborted_explicitly;
        let reason_code = if hosted.aborted_explicitly && !result.aborted {
            ReasonCode::HumanGate
        } else {
            result.reason
        };
        let wire_result = RemoteJobResult {
            status: result.status,
            aborted,
            reason_code,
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
            report_text,
            report_sha256,
            evidence,
            result_head_commit,
            has_result_bundle: result_bundle_path.is_some(),
            result_bundle_bytes,
            result_bundle_sha256,
        };
        hosted.phase = RemoteJobPhase::Complete;
        hosted.result = Some(wire_result);
        hosted.result_bundle_path = result_bundle_path;
        let persisted = hosted.persisted_snapshot();
        let _ = store.put_persisted(persisted);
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
        if let Some(batch) = &job.batch {
            let key = (job.caller_session.clone(), batch.clone());
            guard
                .batches
                .entry(key)
                .or_insert_with(|| Batch {
                    task: job.task.clone(),
                    workspace: job.workspace.clone(),
                    version: job.version,
                    mode,
                    members: Vec::new(),
                    sealed: false,
                    notified: false,
                })
                .members
                .push(job.id.clone());
        }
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
        let guard = state.lock().unwrap();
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
        let branch_ref = state
            .jobs
            .get(parent_id)
            .and_then(|j| j.worktree_branch.as_deref())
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
        wake: Arc::new((Mutex::new(false), Condvar::new())),
        relay_stop: Arc::new(AtomicBool::new(false)),
        mode,
        ack_parent_after_start: None,
    };
    Ok((job, meta))
}

fn start_prepared_remote_job(
    state: &Arc<Mutex<State>>,
    job: &mut Job,
    meta: RemoteOriginJob,
    mode: protocol::NotifyMode,
) -> Result<Value> {
    let required_cap = if job.role == Role::Verify {
        CAP_VERIFY
    } else {
        CAP_L3
    };
    // Perform capability handshake and PeerCheckCommits outside State lock so unknown peer
    // or missing repo_id fails cleanly right away with zero leftover locks.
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
        let start_res = (|| -> Result<()> {
            validate_brief_document(&job.paths.brief, job.role, job.kind)
                .map_err(HostError::invalid)?;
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
            Ok(())
        })();
        if let Err(error) = start_res {
            guard.locks.release(&job.id);
            return Err(error);
        }
        if let Some(batch) = &job.batch {
            let key = (job.caller_session.clone(), batch.clone());
            guard
                .batches
                .entry(key)
                .or_insert_with(|| Batch {
                    task: job.task.clone(),
                    workspace: job.workspace.clone(),
                    version: job.version,
                    mode,
                    members: Vec::new(),
                    sealed: false,
                    notified: false,
                })
                .members
                .push(job.id.clone());
        }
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
            ),
        );
        guard.remote_jobs.insert(job.id.clone(), meta.clone());
        guard.jobs.insert(job.id.clone(), job.clone());
        let host_id = guard
            .config
            .effective_host_id(&guard.options.host)
            .to_owned();
        (host_id, guard.options.path_env.clone())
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
    if let Err(error) = spawn_res {
        let mut guard = state.lock().unwrap();
        guard.remote_sessions.remove(&job.session_id);
        guard.remote_jobs.remove(&job.id);
        guard.locks.release(&job.id);
        let result = JobResult::internal(ReasonCode::EnvIssue, &error.to_string());
        guard.finish(&job.id, result);
        return Err(HostError::operation(error));
    }
    Ok(response)
}

fn ensure_relay_client<'a>(
    slot: &'a mut Option<Arc<DaemonClient>>,
    meta: &RemoteOriginJob,
) -> Result<&'a Arc<DaemonClient>> {
    if slot.is_none() {
        *slot = Some(DaemonClient::attach_transport(
            meta.transport.clone(),
            meta.home_dir.clone(),
            false,
        )?);
    }
    Ok(slot.as_ref().expect("relay client initialized"))
}

fn reset_relay_client(slot: &mut Option<Arc<DaemonClient>>) {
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
                reset_relay_client(relay_client);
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
) {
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
                reset_relay_client(slot);
            }
            return;
        }
        reset_relay_client(slot);
        if attempt + 1 < ACK_MAX_ATTEMPTS {
            thread::sleep(backoff);
            backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
        }
    }
    if owned {
        reset_relay_client(slot);
    }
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
        reset_relay_client(&mut relay_client);
        if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref() {
            ack_remote_best_effort(parent_meta, parent_job_id, None);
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
                reset_relay_client(&mut relay_client);
                if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref() {
                    ack_remote_best_effort(parent_meta, parent_job_id, None);
                }
                return;
            }
            let res = ensure_relay_client(&mut relay_client, &meta)
                .and_then(|client| client.peer_start_remote_job(spec.clone()));
            match res {
                Ok(started) => break started,
                Err(HostError::Operation(msg)) => {
                    reset_relay_client(&mut relay_client);
                    let since = *disconnect_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                        if let Some((parent_meta, parent_job_id)) =
                            meta.ack_parent_after_start.as_ref()
                        {
                            ack_remote_best_effort(parent_meta, parent_job_id, None);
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
                    reset_relay_client(&mut relay_client);
                    if let Some((parent_meta, parent_job_id)) = meta.ack_parent_after_start.as_ref()
                    {
                        ack_remote_best_effort(parent_meta, parent_job_id, None);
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
        ack_remote_best_effort(
            parent_meta,
            parent_job_id,
            same_peer.then_some(&mut relay_client),
        );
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
    }

    let mut after_seq = 0u64;
    let mut last_gap_seq: Option<u64> = None;
    let mut backoff = RELAY_BACKOFF_INITIAL;
    let mut disconnect_since: Option<Instant> = None;
    let final_result: RemoteJobResult = loop {
        if meta.relay_stop.load(Ordering::Acquire) {
            let _ = ensure_relay_client(&mut relay_client, &meta)
                .and_then(|client| client.peer_cancel_remote_job(&job_id, true));
            reset_relay_client(&mut relay_client);
            return;
        }
        let poll_res = ensure_relay_client(&mut relay_client, &meta)
            .and_then(|client| client.peer_poll_remote_job(&job_id, after_seq));
        let poll = match poll_res {
            Ok(poll) => {
                backoff = RELAY_BACKOFF_INITIAL;
                disconnect_since = None;
                poll
            }
            Err(HostError::Operation(msg)) => {
                reset_relay_client(&mut relay_client);
                let since = *disconnect_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= RELAY_MAX_DISCONNECT_WAIT {
                    fail_origin_remote_job(
                        &state,
                        &job_id,
                        &session_id,
                        ReasonCode::EnvIssue,
                        &format!("lost connection to peer '{}': {msg}", meta.peer_id),
                    );
                    return;
                }
                wait_relay_or_wake(&meta.wake, backoff);
                backoff = (backoff * 2).min(RELAY_BACKOFF_MAX);
                continue;
            }
            Err(error) => {
                reset_relay_client(&mut relay_client);
                fail_origin_remote_job(
                    &state,
                    &job_id,
                    &session_id,
                    ReasonCode::EnvIssue,
                    &error.to_string(),
                );
                return;
            }
        };

        let mut gap_to_notify = None;
        {
            let mut guard = state.lock().unwrap();
            if let Some(proxy) = guard.remote_sessions.get_mut(&session_id) {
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
            if poll.phase == RemoteJobPhase::Running {
                last_gap_seq = None;
            } else if poll.phase == RemoteJobPhase::GapBlocked
                && let Some(gap_res) = poll.result.clone()
                && last_gap_seq != Some(after_seq)
            {
                let job_phase = guard.jobs.get(&job_id).map(|j| j.phase);
                if job_phase == Some(Phase::Running) {
                    last_gap_seq = Some(after_seq);
                    gap_to_notify = Some(gap_res);
                }
            }
            if let Some(gap_res) = gap_to_notify {
                apply_origin_gap_blocked(&mut guard, &job_id, &meta.peer_id, gap_res);
            }
        }

        if poll.phase == RemoteJobPhase::Complete
            && let Some(result) = poll.result
        {
            break result;
        }
        wait_relay_or_wake(&meta.wake, RELAY_POLL_INTERVAL);
    };

    finalize_origin_remote_job(
        &state,
        &job_id,
        &session_id,
        &meta,
        final_result,
        path_env.as_deref(),
        &mut relay_client,
    );
    reset_relay_client(&mut relay_client);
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
    if let Some(mut proxy) = guard.remote_sessions.remove(session_id) {
        proxy.close_subscribers();
    }
    guard.locks.release(job_id);
    let Some(job) = guard.jobs.get(job_id).cloned() else {
        return;
    };
    if job.phase == Phase::Complete {
        return;
    }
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
        let guard = state.lock().unwrap();
        let Some(job) = guard.jobs.get(job_id).cloned() else {
            drop(guard);
            ack_remote_best_effort(meta, job_id, Some(relay_client));
            return;
        };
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

    if let Some(report_text) = remote.report_text.as_deref() {
        let expected_sha = remote.report_sha256.as_deref().unwrap_or_default();
        match verify_sha256_text(report_text, expected_sha, "report") {
            Ok(()) => {
                let target = dispatch::result_path(job_snapshot.role, &job_snapshot.paths);
                if let Err(error) = write_file_atomic(target, report_text.as_bytes()) {
                    extra_error = Some(format!("failed to write remote report: {error}"));
                } else {
                    local_report_path = Some(target.to_path_buf());
                }
            }
            Err(error) => {
                extra_error = Some(error.to_string());
            }
        }
    }

    let mut total_evidence_bytes = 0u64;
    for ev in &remote.evidence {
        let rel = match validate_relative_evidence_path(&ev.rel_path) {
            Ok(rel) => rel,
            Err(error) => {
                extra_error.get_or_insert_with(|| error.to_string());
                continue;
            }
        };
        let bytes = match base64_decode(&ev.data_base64) {
            Ok(bytes) => bytes,
            Err(msg) => {
                extra_error.get_or_insert_with(|| format!("invalid evidence base64: {msg}"));
                continue;
            }
        };
        if total_evidence_bytes + bytes.len() as u64 > MAX_EVIDENCE_TOTAL_BYTES {
            extra_error.get_or_insert_with(|| "remote evidence exceeded 16 MiB limit".into());
            break;
        }
        if !is_lower_sha256(&ev.sha256)
            || !bool::from(sha256_hex(&bytes).as_bytes().ct_eq(ev.sha256.as_bytes()))
        {
            extra_error
                .get_or_insert_with(|| format!("evidence SHA-256 mismatch for {}", ev.rel_path));
            continue;
        }
        total_evidence_bytes += bytes.len() as u64;
        let dest = job_snapshot.paths.evidence.join(rel);
        if let Err(error) = write_file_atomic(&dest, &bytes) {
            extra_error.get_or_insert_with(|| format!("failed to write evidence: {error}"));
        }
    }

    let mut imported_branch: Option<String> = None;
    let mut imported_commit: Option<String> = remote.result_head_commit.clone();
    if remote.has_result_bundle {
        match download_result_bundle(
            meta,
            job_id,
            remote.result_bundle_bytes,
            remote.result_bundle_sha256.as_deref(),
            relay_client,
        )
        .and_then(|tmp_bundle| {
            git::import_result_bundle_to_branch(
                path_env,
                &meta.repo_root,
                tmp_bundle.as_ref(),
                &job_snapshot.task,
                &job_snapshot.version.to_string(),
                remote.result_head_commit.as_deref(),
            )
        }) {
            Ok((branch, oid)) => {
                imported_branch = Some(branch);
                imported_commit = Some(oid);
            }
            Err(error) => {
                extra_error = Some(format!("failed to import result git bundle: {error}"));
            }
        }
    }

    let mut details = if remote.details.is_object() {
        remote.details
    } else {
        json!({})
    };
    details["target_host"] = json!(meta.peer_id);
    if let Some(branch) = &imported_branch {
        details["remote_branch"] = json!(branch);
    }
    if let Some(commit) = &imported_commit {
        details["remote_commit"] = json!(commit);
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
        ReasonCode::EnvIssue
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

    let should_auto_verify = job_snapshot.role == Role::L3
        && status == OutcomeStatus::Delivered
        && job_snapshot.auto_verify
        && !skip_auto_verify
        && !shutting_down
        && extra_error.is_none();
    let verify_target = meta
        .verify_host
        .clone()
        .unwrap_or_else(|| meta.peer_id.clone());
    let same_host_verify = should_auto_verify && verify_target == meta.peer_id;

    // For non-same-host verify (or terminal jobs), ack target right away after local durability.
    if !same_host_verify {
        ack_remote_best_effort(meta, job_id, Some(relay_client));
    }

    let verify_launch = {
        let mut guard = state.lock().unwrap();
        if let Some(mut proxy) = guard.remote_sessions.remove(session_id) {
            proxy.close_subscribers();
        }
        guard.locks.release(job_id);
        if let Some(rm) = guard.remote_jobs.get_mut(job_id) {
            rm.result_head_commit = imported_commit.clone();
        }
        if let Some(live) = guard.jobs.get_mut(job_id) {
            live.stack.engine = remote.engine.clone();
            if imported_branch.is_some() {
                live.worktree_branch.clone_from(&imported_branch);
            }
        }
        if let Ok(mut event) = guard.job_event(
            &job_snapshot,
            outcome_event_for_remote(job_snapshot.role, status, remote.aborted),
            Some(result.observed.clone()),
        ) {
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
            let _ = guard.append(&job_snapshot.workspace, &event);
        }

        if should_auto_verify {
            if let Some(live) = guard.jobs.get_mut(job_id) {
                live.phase = Phase::Verifying;
                live.result = Some(result.clone());
            }
            Some((
                verify_target,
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
        }
    };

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
            if same_host_verify {
                ack_remote_best_effort(meta, job_id, Some(relay_client));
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
        // Local auto-verify fallback when verify_host explicitly points back to origin.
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
            lock_path: parent.cwd.clone(),
            paths: parent.paths.clone(),
            chain: parent.chain.clone(),
            stack,
            profile,
            proxy: ProxyOverride::FollowRules,
            batch: parent.batch.clone(),
            parent: Some(parent.id.clone()),
            auto_verify: false,
            verify_profile: None,
            phase: Phase::AwaitingApproval,
            started: None,
            summary: Some("Independent verification of the delivered artifact".into()),
            result: None,
            gap_replies: 0,
            gap_notified_turn: None,
            startup_retries: 0,
            handoff: None,
            created_worktree: None,
            worktree_branch: parent.worktree_branch.clone(),
            read_only_snapshot: None,
        };
        guard.start_job(&mut verify_job)?;
        guard.jobs.insert(verify_job.id.clone(), verify_job);
        return Ok(());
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
        phase: Phase::AwaitingApproval,
        started: None,
        summary: Some("Independent verification of the delivered artifact".into()),
        result: None,
        gap_replies: 0,
        gap_notified_turn: None,
        startup_retries: 0,
        handoff: None,
        created_worktree: None,
        worktree_branch: parent.worktree_branch.clone(),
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
        wake: Arc::new((Mutex::new(false), Condvar::new())),
        relay_stop: Arc::new(AtomicBool::new(false)),
        mode: parent_meta.mode,
        ack_parent_after_start: ack_parent_after_start
            .then(|| (Box::new(parent_meta.clone()), parent.id.clone())),
    };
    start_prepared_remote_job(state, &mut verify_job, verify_meta, parent_meta.mode)?;
    Ok(())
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
    let (job, meta, action_str) = {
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
        (job, meta, action_str)
    };
    let additions: Vec<String> = request
        .whitelist_additions
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let client =
        DaemonClient::attach_transport(meta.transport.clone(), meta.home_dir.clone(), false)?;
    let rpc_res = client.peer_remote_job_reply(&job.id, action_str, &request.message, additions);
    client.detach();
    rpc_res?;

    let mut guard = state.lock().unwrap();
    match request.action {
        protocol::ReplyAction::Resume => {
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
