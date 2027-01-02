//! Non-blocking background peer federation aggregator, namespace helpers, and unified overview merge.

use super::{HostOverview, HostOverviewUpdate, RuntimeOutputFilter, State};
use crate::{
    Config, PeerConfig, PeerTransport, Role,
    daemon::{DaemonClient, DaemonTransport},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const PEER_SESSION_PREFIX: &str = "peer:";
const ONLINE_POLL_INTERVAL: Duration = Duration::from_millis(500);
const OFFLINE_BACKOFF_INITIAL: Duration = Duration::from_millis(150);
const OFFLINE_BACKOFF_MAX: Duration = Duration::from_secs(10);
const PEER_POLL_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Format a remote peer session ID into the unified tree namespace (`peer:<peer_id>:<raw_session_id>`).
pub fn format_peer_session_id(peer_id: &str, raw_session_id: &str) -> String {
    format!("{PEER_SESSION_PREFIX}{peer_id}:{raw_session_id}")
}

/// Parse a namespaced peer session ID (`peer:<peer_id>:<raw_session_id>`) into `(peer_id, raw_session_id)`.
pub fn parse_peer_session_id(session_id: &str) -> Option<(&str, &str)> {
    let rest = session_id.strip_prefix(PEER_SESSION_PREFIX)?;
    let (peer_id, raw_session_id) = rest.split_once(':')?;
    if peer_id.is_empty() || raw_session_id.is_empty() {
        return None;
    }
    Some((peer_id, raw_session_id))
}

pub(crate) const fn workspace_role_tier(role: Role) -> &'static str {
    match role {
        Role::L1 => "L1",
        Role::L2Interactive | Role::L2Handoff => "L2",
        Role::L3 | Role::Verify => "L3",
    }
}

/// Format a role-scoped workspace key (`<L1|L2|L3>:<workspace_id>`) used to disambiguate
/// workspaces that share an ID across different hierarchy layers.
pub fn format_role_workspace_key(role: Role, workspace_id: &str) -> String {
    format!("{}:{workspace_id}", workspace_role_tier(role))
}

/// Live connection status for a configured `[peers.<id>]` node.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PeerConnectionStatus {
    pub peer_id: String,
    pub transport: PeerTransport,
    pub target: String,
    pub online: bool,
    pub active_sessions: usize,
    pub last_error: Option<String>,
}

/// Read-only federation metadata accompanying the unified `HostOverview`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct FederationOverview {
    pub peers: Vec<PeerConnectionStatus>,
    pub session_peers: BTreeMap<String, String>,
    pub remote_only_workspaces: BTreeMap<String, String>,
    pub workspace_online_peers: BTreeMap<String, Vec<String>>,
}

impl FederationOverview {
    /// Resolve the owning remote peer for `(role, workspace_id)` when that role-layer workspace
    /// exists only on remote peers (not locally). Falls back to unqualified keys for legacy snapshots.
    pub fn remote_only_peer(&self, role: Role, workspace_id: &str) -> Option<&str> {
        let scoped = format_role_workspace_key(role, workspace_id);
        if let Some(peer) = self.remote_only_workspaces.get(&scoped) {
            return Some(peer.as_str());
        }
        let has_scoped = ["L1", "L2", "L3"].iter().any(|tier| {
            let key = format!("{tier}:{workspace_id}");
            self.remote_only_workspaces.contains_key(&key)
                || self.workspace_online_peers.contains_key(&key)
        });
        if has_scoped {
            None
        } else {
            self.remote_only_workspaces
                .get(workspace_id)
                .map(String::as_str)
        }
    }

    /// Return online peers exposing `(role, workspace_id)`, falling back to unqualified keys for
    /// legacy snapshots.
    pub fn online_peers_for(&self, role: Role, workspace_id: &str) -> &[String] {
        let scoped = format_role_workspace_key(role, workspace_id);
        if let Some(peers) = self.workspace_online_peers.get(&scoped) {
            return peers.as_slice();
        }
        let has_scoped = ["L1", "L2", "L3"].iter().any(|tier| {
            let key = format!("{tier}:{workspace_id}");
            self.workspace_online_peers.contains_key(&key)
        });
        if has_scoped {
            &[]
        } else {
            self.workspace_online_peers
                .get(workspace_id)
                .map(Vec::as_slice)
                .unwrap_or(&[])
        }
    }
}

#[derive(Clone)]
pub(super) struct ResolvedPeerSpec {
    peer_id: String,
    config: PeerConfig,
    target: String,
    transport: Result<DaemonTransport, String>,
    fallback_toml: Option<String>,
    base_dir: PathBuf,
    home_dir: PathBuf,
    data_dir: Option<PathBuf>,
}

pub(super) fn collect_peer_specs(
    config: &Config,
    data_dir: Option<&Path>,
) -> BTreeMap<String, ResolvedPeerSpec> {
    config
        .peers
        .iter()
        .map(|(peer_id, peer)| {
            (
                peer_id.clone(),
                ResolvedPeerSpec::from_config(peer_id, peer, config, data_dir),
            )
        })
        .collect()
}

impl ResolvedPeerSpec {
    fn from_config(
        peer_id: &str,
        peer: &PeerConfig,
        config: &Config,
        data_dir: Option<&Path>,
    ) -> Self {
        let target = peer_target(peer);
        let transport =
            DaemonTransport::from_peer(peer_id, config, data_dir).map_err(|err| err.to_string());
        let fallback_toml = if transport.is_err() {
            config.to_raw_toml().ok()
        } else {
            None
        };
        Self {
            peer_id: peer_id.to_owned(),
            config: peer.clone(),
            target,
            transport,
            fallback_toml,
            base_dir: config.base_dir().to_path_buf(),
            home_dir: config.home_dir().to_path_buf(),
            data_dir: data_dir.map(Path::to_path_buf),
        }
    }

    fn resolve_transport(&self) -> Result<DaemonTransport, String> {
        if let Ok(transport) = &self.transport {
            return Ok(transport.clone());
        }
        if let Some(raw_toml) = &self.fallback_toml
            && let Ok(parsed) = Config::parse(raw_toml, &self.base_dir, &self.home_dir)
            && let Ok(transport) =
                DaemonTransport::from_peer(&self.peer_id, &parsed, self.data_dir.as_deref())
        {
            return Ok(transport);
        }
        self.transport.clone()
    }

    fn secret_token(&self) -> Option<&str> {
        match &self.transport {
            Ok(DaemonTransport::Tls { token, .. }) if !token.is_empty() => Some(token.as_str()),
            _ => None,
        }
    }

    fn matches_reconcile(&self, other: &Self) -> bool {
        self.config == other.config
            && self.data_dir == other.data_dir
            && self.home_dir == other.home_dir
            && self.secret_token() == other.secret_token()
            && self.transport.is_ok() == other.transport.is_ok()
    }
}

fn peer_target(peer: &PeerConfig) -> String {
    match peer.transport {
        PeerTransport::Ssh => peer.ssh_target.clone().unwrap_or_default(),
        PeerTransport::Tls => peer.address.clone().unwrap_or_default(),
    }
}

fn scrub_peer_error(raw: String, filter: &RuntimeOutputFilter, peer_token: Option<&str>) -> String {
    let mut cleaned = filter.text(raw);
    if let Some(token) = peer_token
        && !token.is_empty()
    {
        cleaned = cleaned.replace(token, "[redacted]");
    }
    cleaned
}

struct PeerState {
    status: PeerConnectionStatus,
    snapshot: Option<HostOverview>,
    last_revision: Option<u64>,
    client: Option<Arc<DaemonClient>>,
}

struct WakeState {
    stop: bool,
    refresh_requested: bool,
}

struct PeerWorker {
    spec: ResolvedPeerSpec,
    shared: Arc<Mutex<PeerState>>,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl PeerWorker {
    fn spawn(
        spec: ResolvedPeerSpec,
        output_filter: Arc<RuntimeOutputFilter>,
        global_version: Arc<AtomicU64>,
    ) -> Self {
        let initial_status = PeerConnectionStatus {
            peer_id: spec.peer_id.clone(),
            transport: spec.config.transport,
            target: spec.target.clone(),
            online: false,
            active_sessions: 0,
            last_error: None,
        };
        let shared = Arc::new(Mutex::new(PeerState {
            status: initial_status,
            snapshot: None,
            last_revision: None,
            client: None,
        }));
        let wake = Arc::new((
            Mutex::new(WakeState {
                stop: false,
                refresh_requested: false,
            }),
            Condvar::new(),
        ));
        let worker_spec = spec.clone();
        let worker_shared = shared.clone();
        let worker_wake = wake.clone();
        let thread_name = format!("anulus-peer-{}", spec.peer_id);
        let thread = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                run_peer_poller(
                    worker_spec,
                    worker_shared,
                    worker_wake,
                    output_filter,
                    global_version,
                );
            })
            .ok();
        Self {
            spec,
            shared,
            wake,
            thread,
        }
    }

    fn wake(&self) {
        let (lock, cv) = &*self.wake;
        let mut guard = lock.lock().unwrap();
        guard.refresh_requested = true;
        cv.notify_all();
    }

    fn stop_and_join(&mut self) {
        {
            let (lock, cv) = &*self.wake;
            let mut guard = lock.lock().unwrap();
            guard.stop = true;
            guard.refresh_requested = true;
            cv.notify_all();
        }
        let client = self.shared.lock().unwrap().client.take();
        if let Some(client) = client {
            client.detach();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        // Detach any client installed while the worker was exiting.
        let leftover = self.shared.lock().unwrap().client.take();
        if let Some(client) = leftover {
            client.detach();
        }
    }
}

fn sanitize_local_overview(mut overview: HostOverview) -> HostOverview {
    overview
        .sessions
        .retain(|session| parse_peer_session_id(&session.session_id).is_none());
    overview.pending_dispatches.retain(|pending| {
        parse_peer_session_id(&pending.job_id).is_none()
            && parse_peer_session_id(&pending.parent_session_id).is_none()
    });
    overview
        .batches
        .retain(|batch| parse_peer_session_id(&batch.parent_session_id).is_none());
    overview
}

fn apply_peer_update(
    shared: &Mutex<PeerState>,
    global_version: &AtomicU64,
    update: HostOverviewUpdate,
    client: Option<Arc<DaemonClient>>,
) {
    let mut state = shared.lock().unwrap();
    let mut changed = false;
    if !state.status.online {
        state.status.online = true;
        changed = true;
    }
    if state.status.last_error.take().is_some() {
        changed = true;
    }
    state.last_revision = Some(update.revision);
    if let Some(overview) = update.overview {
        let cleaned = sanitize_local_overview(overview);
        let active_sessions = cleaned.sessions.len();
        if state.status.active_sessions != active_sessions {
            state.status.active_sessions = active_sessions;
            changed = true;
        }
        if state.snapshot.as_ref() != Some(&cleaned) {
            state.snapshot = Some(cleaned);
            changed = true;
        }
    }
    if let Some(client) = client
        && state.client.is_none()
    {
        state.client = Some(client);
    }
    if changed {
        global_version.fetch_add(1, Ordering::Release);
    }
}

fn mark_peer_offline(
    shared: &Mutex<PeerState>,
    global_version: &AtomicU64,
    error_message: String,
    filter: &RuntimeOutputFilter,
    peer_token: Option<&str>,
) {
    let scrubbed = scrub_peer_error(error_message, filter, peer_token);
    let old_client = {
        let mut state = shared.lock().unwrap();
        let mut changed = false;
        if state.status.online {
            state.status.online = false;
            changed = true;
        }
        if state.status.active_sessions != 0 {
            state.status.active_sessions = 0;
            changed = true;
        }
        if state.status.last_error.as_deref() != Some(scrubbed.as_str()) {
            state.status.last_error = Some(scrubbed);
            changed = true;
        }
        if state.snapshot.take().is_some() {
            changed = true;
        }
        state.last_revision = None;
        if changed {
            global_version.fetch_add(1, Ordering::Release);
        }
        state.client.take()
    };
    if let Some(client) = old_client {
        client.detach();
    }
}

fn wait_for_next_poll(wake: &(Mutex<WakeState>, Condvar), duration: Duration) -> bool {
    let (lock, cv) = wake;
    let mut guard = lock.lock().unwrap();
    if guard.stop {
        return false;
    }
    if guard.refresh_requested {
        guard.refresh_requested = false;
        return true;
    }
    let (mut guard, _) = cv.wait_timeout(guard, duration).unwrap();
    if guard.stop {
        return false;
    }
    guard.refresh_requested = false;
    true
}

fn run_peer_poller(
    spec: ResolvedPeerSpec,
    shared: Arc<Mutex<PeerState>>,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    output_filter: Arc<RuntimeOutputFilter>,
    global_version: Arc<AtomicU64>,
) {
    let mut backoff = OFFLINE_BACKOFF_INITIAL;
    loop {
        if wake.0.lock().unwrap().stop {
            break;
        }
        let existing_client = shared.lock().unwrap().client.clone();
        let (client, resolved_token) = if let Some(client) = existing_client {
            (Ok(client), spec.secret_token().map(str::to_owned))
        } else {
            match spec.resolve_transport() {
                Ok(transport) => {
                    let token = match &transport {
                        DaemonTransport::Tls { token, .. } if !token.is_empty() => {
                            Some(token.clone())
                        }
                        _ => None,
                    };
                    let connected =
                        DaemonClient::attach_transport(transport, spec.home_dir.clone(), false)
                            .map_err(|err| err.to_string());
                    (connected, token)
                }
                Err(error) => (Err(error), spec.secret_token().map(str::to_owned)),
            }
        };

        if wake.0.lock().unwrap().stop {
            if let Ok(client) = client {
                client.detach();
            }
            break;
        }

        match client {
            Ok(client) => {
                let since_revision = shared.lock().unwrap().last_revision;
                match client
                    .local_overview_if_changed_with_timeout(since_revision, PEER_POLL_RPC_TIMEOUT)
                {
                    Ok(update) => {
                        apply_peer_update(&shared, &global_version, update, Some(client));
                        backoff = OFFLINE_BACKOFF_INITIAL;
                        if !wait_for_next_poll(&wake, ONLINE_POLL_INTERVAL) {
                            break;
                        }
                    }
                    Err(error) => {
                        client.detach();
                        mark_peer_offline(
                            &shared,
                            &global_version,
                            error.to_string(),
                            &output_filter,
                            resolved_token.as_deref(),
                        );
                        if !wait_for_next_poll(&wake, backoff) {
                            break;
                        }
                        backoff = (backoff * 2).min(OFFLINE_BACKOFF_MAX);
                    }
                }
            }
            Err(error) => {
                mark_peer_offline(
                    &shared,
                    &global_version,
                    error,
                    &output_filter,
                    resolved_token.as_deref(),
                );
                if !wait_for_next_poll(&wake, backoff) {
                    break;
                }
                backoff = (backoff * 2).min(OFFLINE_BACKOFF_MAX);
            }
        }
    }
}

pub(super) struct PeerSnapshotBundle {
    pub version: u64,
    pub peers: Vec<(PeerConnectionStatus, Option<HostOverview>)>,
}

/// Manages non-blocking background pollers and cached clients for all configured `[peers.*]`.
pub(super) struct PeerFederation {
    workers: Mutex<BTreeMap<String, PeerWorker>>,
    output_filter: Arc<RuntimeOutputFilter>,
    global_version: Arc<AtomicU64>,
}

impl PeerFederation {
    pub(super) fn new(
        config: &Config,
        data_dir: Option<&Path>,
        output_filter: Arc<RuntimeOutputFilter>,
    ) -> Arc<Self> {
        let federation = Arc::new(Self {
            workers: Mutex::new(BTreeMap::new()),
            output_filter,
            global_version: Arc::new(AtomicU64::new(0)),
        });
        federation.reconcile_peers(config, data_dir);
        federation
    }

    pub(super) fn reconcile_peers(&self, config: &Config, data_dir: Option<&Path>) {
        self.reconcile_specs(collect_peer_specs(config, data_dir));
    }

    pub(super) fn reconcile_specs(&self, desired: BTreeMap<String, ResolvedPeerSpec>) {
        let mut removed = Vec::new();
        {
            let mut workers = self.workers.lock().unwrap();
            let existing_ids: Vec<String> = workers.keys().cloned().collect();
            for peer_id in existing_ids {
                let keep = desired.get(&peer_id).is_some_and(|next_spec| {
                    workers
                        .get(&peer_id)
                        .is_some_and(|worker| worker.spec.matches_reconcile(next_spec))
                });
                if !keep && let Some(worker) = workers.remove(&peer_id) {
                    removed.push(worker);
                }
            }
            let mut changed = !removed.is_empty();
            for (peer_id, spec) in desired {
                if let Some(worker) = workers.get(&peer_id) {
                    worker.wake();
                } else {
                    workers.insert(
                        peer_id,
                        PeerWorker::spawn(
                            spec,
                            self.output_filter.clone(),
                            self.global_version.clone(),
                        ),
                    );
                    changed = true;
                }
            }
            if changed {
                self.global_version.fetch_add(1, Ordering::Release);
            }
        }
        for mut worker in removed {
            worker.stop_and_join();
        }
    }

    pub(super) fn shutdown(&self) {
        let workers: Vec<PeerWorker> = {
            let mut guard = self.workers.lock().unwrap();
            std::mem::take(&mut *guard).into_values().collect()
        };
        for mut worker in workers {
            worker.stop_and_join();
        }
    }

    pub(super) fn snapshot(&self) -> PeerSnapshotBundle {
        let workers = self.workers.lock().unwrap();
        let peers = workers
            .values()
            .map(|worker| {
                let state = worker.shared.lock().unwrap();
                (state.status.clone(), state.snapshot.clone())
            })
            .collect();
        let version = self.global_version.load(Ordering::Acquire);
        PeerSnapshotBundle { version, peers }
    }

    pub(super) fn cached_client(&self, peer_id: &str) -> Option<Arc<DaemonClient>> {
        let workers = self.workers.lock().unwrap();
        let worker = workers.get(peer_id)?;
        worker.shared.lock().unwrap().client.clone()
    }

    pub(super) fn online_peer_clients(&self) -> Vec<(String, Arc<DaemonClient>)> {
        let workers = self.workers.lock().unwrap();
        workers
            .iter()
            .filter_map(|(peer_id, worker)| {
                let state = worker.shared.lock().unwrap();
                if !state.status.online {
                    return None;
                }
                state.client.clone().map(|client| (peer_id.clone(), client))
            })
            .collect()
    }

    pub(super) fn first_online_peer_for_workspace(
        &self,
        role: Role,
        workspace_id: &str,
    ) -> Option<String> {
        let wanted_tier = workspace_role_tier(role);
        let workers = self.workers.lock().unwrap();
        for (peer_id, worker) in workers.iter() {
            let state = worker.shared.lock().unwrap();
            if !state.status.online {
                continue;
            }
            if let Some(snapshot) = &state.snapshot
                && snapshot
                    .workspaces
                    .iter()
                    .any(|ws| ws.id == workspace_id && workspace_role_tier(ws.role) == wanted_tier)
            {
                return Some(peer_id.clone());
            }
        }
        None
    }

    pub(super) fn install_or_get_client(
        &self,
        peer_id: &str,
        client: Arc<DaemonClient>,
    ) -> Arc<DaemonClient> {
        let workers = self.workers.lock().unwrap();
        if let Some(worker) = workers.get(peer_id) {
            let mut state = worker.shared.lock().unwrap();
            if let Some(existing) = &state.client {
                let canonical = existing.clone();
                drop(state);
                drop(workers);
                client.detach();
                return canonical;
            }
            state.client = Some(client.clone());
        }
        client
    }

    /// Synchronously pull a fresh local overview from `peer_id` using `client` and publish it
    /// into the cached snapshot immediately so the next `overview_status()` sees the change.
    pub(super) fn refresh_peer_with_client(&self, peer_id: &str, client: &Arc<DaemonClient>) {
        let update = client
            .local_overview_if_changed_with_timeout(None, PEER_POLL_RPC_TIMEOUT)
            .ok();
        let workers = self.workers.lock().unwrap();
        if let Some(worker) = workers.get(peer_id) {
            if let Some(update) = update {
                apply_peer_update(&worker.shared, &self.global_version, update, None);
            }
            worker.wake();
        }
    }
}

/// Merge online peer snapshots into the local `HostOverview` and compute the accompanying
/// `FederationOverview` while deduplicating locally-dispatched remote jobs and preventing
/// two-hop peer mirroring loops.
pub(super) fn merge_with_peers(
    state: &State,
    mut local: HostOverview,
    bundle: &PeerSnapshotBundle,
) -> (HostOverview, FederationOverview) {
    let mut federation = FederationOverview {
        peers: Vec::with_capacity(bundle.peers.len()),
        session_peers: BTreeMap::new(),
        remote_only_workspaces: BTreeMap::new(),
        workspace_online_peers: BTreeMap::new(),
    };

    // Tag locally-owned cross-host dispatch proxy sessions in `session_peers`.
    for session in &local.sessions {
        if let Some(job_id) = session.job_id.as_deref()
            && let Some(remote_job) = state.remote_jobs.get(job_id)
        {
            federation
                .session_peers
                .insert(session.session_id.clone(), remote_job.peer_id.clone());
        }
    }

    let local_workspace_ids: BTreeSet<String> = local
        .workspaces
        .iter()
        .map(|workspace| workspace.id.clone())
        .collect();
    let local_role_workspaces: BTreeSet<(&'static str, String)> = local
        .workspaces
        .iter()
        .map(|workspace| (workspace_role_tier(workspace.role), workspace.id.clone()))
        .collect();
    let mut seen_role_workspaces = local_role_workspaces.clone();

    for (status, snapshot) in &bundle.peers {
        let mut scrubbed_status = status.clone();
        if let Some(error) = scrubbed_status.last_error.take() {
            scrubbed_status.last_error = Some(state.output_filter.text(error));
        }
        federation.peers.push(scrubbed_status);

        if !status.online {
            continue;
        }
        let Some(remote_overview) = snapshot else {
            continue;
        };

        for ws in &remote_overview.workspaces {
            let tier = workspace_role_tier(ws.role);
            let role_key = format_role_workspace_key(ws.role, &ws.id);
            let scoped_online = federation
                .workspace_online_peers
                .entry(role_key.clone())
                .or_default();
            if !scoped_online.iter().any(|peer| peer == &status.peer_id) {
                scoped_online.push(status.peer_id.clone());
            }
            let online_list = federation
                .workspace_online_peers
                .entry(ws.id.clone())
                .or_default();
            if !online_list.iter().any(|peer| peer == &status.peer_id) {
                online_list.push(status.peer_id.clone());
            }
            if seen_role_workspaces.insert((tier, ws.id.clone())) {
                local.workspaces.push(ws.clone());
                if !local_role_workspaces.contains(&(tier, ws.id.clone())) {
                    federation
                        .remote_only_workspaces
                        .entry(role_key)
                        .or_insert_with(|| status.peer_id.clone());
                    if !local_workspace_ids.contains(&ws.id) {
                        federation
                            .remote_only_workspaces
                            .entry(ws.id.clone())
                            .or_insert_with(|| status.peer_id.clone());
                    }
                }
            }
        }

        for remote_session in &remote_overview.sessions {
            // Never import a second-hop peer session.
            if parse_peer_session_id(&remote_session.session_id).is_some() {
                continue;
            }
            // Deduplicate only against active origin-side remote proxy sessions so completed
            // or failed local records never hide a live remote session.
            if remote_session.job_id.as_deref().is_some_and(|job_id| {
                state
                    .remote_sessions
                    .values()
                    .any(|proxy| proxy.job_id == job_id)
            }) {
                continue;
            }
            let mut merged = remote_session.clone();
            merged.session_id = format_peer_session_id(&status.peer_id, &remote_session.session_id);
            if let Some(parent_id) = merged.parent_session_id.as_deref()
                && parse_peer_session_id(parent_id).is_none()
            {
                merged.parent_session_id = Some(format_peer_session_id(&status.peer_id, parent_id));
            }
            federation
                .session_peers
                .insert(merged.session_id.clone(), status.peer_id.clone());
            local.sessions.push(merged);
        }

        for remote_pending in &remote_overview.pending_dispatches {
            // Never import a second-hop pending dispatch.
            if parse_peer_session_id(&remote_pending.job_id).is_some()
                || parse_peer_session_id(&remote_pending.parent_session_id).is_some()
            {
                continue;
            }
            if state.remote_jobs.contains_key(&remote_pending.job_id) {
                continue;
            }
            let mut merged = remote_pending.clone();
            merged.job_id = format_peer_session_id(&status.peer_id, &remote_pending.job_id);
            merged.parent_session_id =
                format_peer_session_id(&status.peer_id, &remote_pending.parent_session_id);
            local.pending_dispatches.push(merged);
        }

        for remote_batch in &remote_overview.batches {
            // Never import a second-hop batch.
            if parse_peer_session_id(&remote_batch.parent_session_id).is_some() {
                continue;
            }
            let mut merged = remote_batch.clone();
            merged.parent_session_id =
                format_peer_session_id(&status.peer_id, &remote_batch.parent_session_id);
            local.batches.push(merged);
        }
    }

    (local, federation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_session_id_round_trips_and_rejects_invalid_forms() {
        let formatted = format_peer_session_id("nixos", "sess_abc123");
        assert_eq!(formatted, "peer:nixos:sess_abc123");
        assert_eq!(
            parse_peer_session_id(&formatted),
            Some(("nixos", "sess_abc123"))
        );
        assert_eq!(
            parse_peer_session_id("peer:host_b:peer:host_a:sess_1"),
            Some(("host_b", "peer:host_a:sess_1"))
        );
        assert_eq!(parse_peer_session_id("sess_abc123"), None);
        assert_eq!(parse_peer_session_id("peer:"), None);
        assert_eq!(parse_peer_session_id("peer::sess_1"), None);
        assert_eq!(parse_peer_session_id("peer:nixos:"), None);
        assert_eq!(parse_peer_session_id("peer:nixos"), None);
    }
}
