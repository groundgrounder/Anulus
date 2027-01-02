//! Shared-host event subscription and incremental overview synchronization.
//!
//! When constructed with a `wake` callback (interactive TUI mode), all host RPCs and event
//! stream subscriptions run on a dedicated background worker thread (`anulus-tui-sync`) so the
//! UI event loop never blocks on network latency. Without a wake callback (offscreen `dump_frame`
//! and synchronous unit tests), polling runs synchronously using the same snapshot reconciliation.

use super::state::{AppState, SessionTranscript, UserInputFormState};
use crate::i18n::{Key, fmt1, text};
use anulus_core::{
    AnulusHost, FederationOverview, HostOverview, HostSessionEvent, SessionHistoryEntry,
    agent::UserInputRequest,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const BASE_BACKOFF_MS: u64 = 500;
const MAX_BACKOFF_MS: u64 = 10_000;
const STREAM_DRAIN_CAP: usize = 512;

enum SyncCommand {
    Poll {
        since_revision: Option<u64>,
        is_remote_peer: bool,
        live_subscribed: BTreeSet<String>,
        need_engines: bool,
    },
    RefreshHistory {
        workspace: Option<String>,
    },
    Shutdown,
}

enum SyncEvent {
    Overview {
        revision: u64,
        overview: Option<Box<HostOverview>>,
        federation: Option<Box<FederationOverview>>,
        configured_engines: Option<Vec<String>>,
    },
    PollError(String),
    Subscribed {
        session_id: String,
        initial: Vec<HostSessionEvent>,
        rx: mpsc::Receiver<HostSessionEvent>,
        pending_user_inputs: Vec<UserInputRequest>,
        initial_draft: Option<String>,
    },
    History(Result<Vec<SessionHistoryEntry>, String>),
}

struct SyncWorker {
    shutdown: Arc<AtomicBool>,
    cmd_tx: mpsc::Sender<SyncCommand>,
    event_rx: Option<mpsc::Receiver<SyncEvent>>,
    handle: Option<JoinHandle<()>>,
}

impl SyncWorker {
    fn spawn(host: Arc<AnulusHost>, wake: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SyncCommand>();
        let (event_tx, event_rx) = mpsc::channel::<SyncEvent>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shutdown = shutdown.clone();
        let handle = thread::Builder::new()
            .name("anulus-tui-sync".into())
            .spawn(move || run_sync_worker(host, wake, worker_shutdown, cmd_rx, event_tx))
            .ok()?;
        Some(Self {
            shutdown,
            cmd_tx,
            event_rx: Some(event_rx),
            handle: Some(handle),
        })
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn request_shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.event_rx.take();
        let _ = self.cmd_tx.send(SyncCommand::Shutdown);
    }

    fn shutdown(&mut self) {
        self.request_shutdown();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SyncWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_sync_worker(
    host: Arc<AnulusHost>,
    wake: Arc<dyn Fn() + Send + Sync>,
    shutdown: Arc<AtomicBool>,
    cmd_rx: mpsc::Receiver<SyncCommand>,
    event_tx: mpsc::Sender<SyncEvent>,
) {
    let mut known_live_ids: BTreeSet<String> = BTreeSet::new();
    let mut fetched_drafts: BTreeSet<String> = BTreeSet::new();

    while let Ok(cmd) = cmd_rx.recv() {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        match cmd {
            SyncCommand::Shutdown => break,
            SyncCommand::RefreshHistory { workspace } => {
                let res = host
                    .list_session_history(workspace.as_deref())
                    .map_err(|e| e.to_string());
                if shutdown.load(Ordering::Acquire)
                    || event_tx.send(SyncEvent::History(res)).is_err()
                {
                    break;
                }
                wake();
            }
            SyncCommand::Poll {
                since_revision,
                is_remote_peer,
                live_subscribed,
                need_engines,
            } => match host.overview_if_changed(since_revision) {
                Ok(update) => {
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let federation = if update.overview.is_some() && !is_remote_peer {
                        host.federation_overview().ok().map(Box::new)
                    } else {
                        None
                    };
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let configured_engines = if need_engines {
                        Some(host.configured_engines().into_keys().collect())
                    } else {
                        None
                    };
                    if let Some(ref overview) = update.overview {
                        known_live_ids = overview
                            .sessions
                            .iter()
                            .map(|s| s.session_id.clone())
                            .collect();
                        fetched_drafts.retain(|id| known_live_ids.contains(id));
                    }
                    let revision = update.revision;
                    let overview = update.overview.map(Box::new);
                    if shutdown.load(Ordering::Acquire)
                        || event_tx
                            .send(SyncEvent::Overview {
                                revision,
                                overview,
                                federation,
                                configured_engines,
                            })
                            .is_err()
                    {
                        break;
                    }
                    wake();

                    for id in &known_live_ids {
                        if shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        if live_subscribed.contains(id) {
                            continue;
                        }
                        if let Some((initial, rx)) =
                            host.subscribe_session_events_with_wake(id, Some(wake.clone()))
                        {
                            if shutdown.load(Ordering::Acquire) {
                                return;
                            }
                            let pending_user_inputs =
                                host.pending_user_inputs(id).unwrap_or_default();
                            let initial_draft = if fetched_drafts.insert(id.clone()) {
                                host.session_initial_draft(id)
                            } else {
                                None
                            };
                            if shutdown.load(Ordering::Acquire)
                                || event_tx
                                    .send(SyncEvent::Subscribed {
                                        session_id: id.clone(),
                                        initial,
                                        rx,
                                        pending_user_inputs,
                                        initial_draft,
                                    })
                                    .is_err()
                            {
                                return;
                            }
                            wake();
                        }
                    }
                }
                Err(error) => {
                    if shutdown.load(Ordering::Acquire)
                        || event_tx
                            .send(SyncEvent::PollError(error.to_string()))
                            .is_err()
                    {
                        break;
                    }
                    wake();
                }
            },
        }
    }
}

/// Maintains per-session event subscriptions driven by host wake callbacks.
pub struct HostSync {
    host: Arc<AnulusHost>,
    streams: BTreeMap<String, mpsc::Receiver<HostSessionEvent>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    worker: Option<SyncWorker>,
    poll_in_flight: bool,
    poll_pending: bool,
    need_engines: bool,
    fetched_drafts: BTreeSet<String>,
    disconnected: bool,
    consecutive_failures: u32,
    next_retry_at: Option<Instant>,
    last_error: Option<String>,
}

impl HostSync {
    pub fn new(host: Arc<AnulusHost>, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        let worker = wake
            .as_ref()
            .and_then(|cb| SyncWorker::spawn(host.clone(), cb.clone()));
        Self {
            host,
            streams: BTreeMap::new(),
            wake,
            worker,
            poll_in_flight: false,
            poll_pending: false,
            need_engines: true,
            fetched_drafts: BTreeSet::new(),
            disconnected: false,
            consecutive_failures: 0,
            next_retry_at: None,
            last_error: None,
        }
    }

    pub fn host(&self) -> &Arc<AnulusHost> {
        &self.host
    }

    pub fn is_async(&self) -> bool {
        self.worker.is_some()
    }

    pub fn is_disconnected(&self) -> bool {
        self.disconnected
    }

    pub fn next_retry_at(&self) -> Option<Instant> {
        self.next_retry_at
    }

    /// Cooperatively signal the background sync worker to stop without blocking.
    pub fn request_shutdown(&mut self) {
        self.streams.clear();
        if let Some(worker) = self.worker.as_mut() {
            worker.request_shutdown();
        }
    }

    /// Stop the background sync worker, clear active stream receivers, and join its thread.
    /// Idempotent.
    pub fn shutdown(&mut self) {
        self.streams.clear();
        if let Some(worker) = self.worker.as_mut() {
            worker.shutdown();
        }
    }

    /// Perform an initial sync of configured tools, overview, session streams, and history.
    /// In async worker mode this schedules background work immediately without blocking the UI.
    pub fn bootstrap(&mut self, state: &mut AppState) -> bool {
        if self.host.is_remote_peer() || state.is_remote_peer {
            state.inspector.configure_remote_host(self.host.clone());
        } else {
            state.inspector.configure_federated_host(self.host.clone());
        }
        if self.worker.is_some() {
            self.need_engines = true;
            let changed = self.poll(state);
            self.refresh_history(state);
            return changed;
        }
        state.configured_engines = self.host.configured_engines().into_keys().collect();
        self.need_engines = false;
        let changed = self.poll(state);
        self.refresh_history(state);
        changed
    }

    /// Refresh overview if its revision changed, reconcile subscriptions, and drain events.
    /// Returns `true` when any visible state changed.
    /// In async worker mode this is strictly non-blocking.
    pub fn poll(&mut self, state: &mut AppState) -> bool {
        if self.worker.is_some() {
            return self.poll_async(state);
        }
        self.poll_sync(state)
    }

    fn poll_async(&mut self, state: &mut AppState) -> bool {
        if self
            .worker
            .as_ref()
            .is_some_and(SyncWorker::is_shutting_down)
        {
            return false;
        }
        let mut changed = false;
        let mut events = Vec::new();
        if let Some(event_rx) = self.worker.as_ref().and_then(|w| w.event_rx.as_ref()) {
            while let Ok(ev) = event_rx.try_recv() {
                events.push(ev);
            }
        }

        let mut request_history = false;
        for ev in events {
            match ev {
                SyncEvent::Overview {
                    revision,
                    overview,
                    federation,
                    configured_engines,
                } => {
                    self.poll_in_flight = false;
                    if self.disconnected {
                        self.disconnected = false;
                        self.consecutive_failures = 0;
                        self.next_retry_at = None;
                        self.last_error = None;
                        self.need_engines = true;
                        request_history = true;
                        state.set_toast(text(state.lang, Key::StatusSyncReconnected), false);
                        changed = true;
                    }
                    if let Some(engines) = configured_engines {
                        state.configured_engines = engines;
                        self.need_engines = false;
                        changed = true;
                    }
                    state.overview_revision = Some(revision);
                    if let Some(fed) = federation {
                        state.federation = *fed;
                    }
                    if let Some(overview) = overview {
                        state.apply_overview(*overview);
                        changed = true;
                    }
                    let live_ids: BTreeSet<String> = state
                        .overview
                        .sessions
                        .iter()
                        .map(|s| s.session_id.clone())
                        .collect();
                    self.streams.retain(|id, _| live_ids.contains(id));
                }
                SyncEvent::PollError(err_msg) => {
                    self.poll_in_flight = false;
                    self.record_poll_error(state, err_msg);
                    changed = true;
                }
                SyncEvent::Subscribed {
                    session_id,
                    initial,
                    rx,
                    pending_user_inputs,
                    initial_draft,
                } => {
                    if apply_subscription_snapshot(
                        state,
                        &session_id,
                        initial,
                        pending_user_inputs,
                        initial_draft,
                    ) {
                        changed = true;
                    }
                    self.streams.insert(session_id, rx);
                }
                SyncEvent::History(res) => match res {
                    Ok(entries) => {
                        state.history_entries = entries;
                        changed = true;
                    }
                    Err(err_msg) => {
                        state.set_toast(fmt1(state.lang, Key::StatusSyncError, &err_msg), false);
                        changed = true;
                    }
                },
            }
        }

        if request_history {
            self.refresh_history(state);
        }

        let (drained_any, dropped_stream) = self.drain_streams(state);
        if drained_any {
            changed = true;
        }
        if dropped_stream {
            self.poll_pending = true;
        }

        let backoff_active = self
            .next_retry_at
            .is_some_and(|retry_at| Instant::now() < retry_at);
        if !backoff_active {
            if !self.poll_in_flight {
                self.poll_pending = false;
                if let Some(worker) = &self.worker {
                    let live_subscribed: BTreeSet<String> = self.streams.keys().cloned().collect();
                    if worker
                        .cmd_tx
                        .send(SyncCommand::Poll {
                            since_revision: state.overview_revision,
                            is_remote_peer: state.is_remote_peer,
                            live_subscribed,
                            need_engines: self.need_engines,
                        })
                        .is_ok()
                    {
                        self.poll_in_flight = true;
                    }
                }
            } else {
                self.poll_pending = true;
            }
        }

        changed
    }

    fn poll_sync(&mut self, state: &mut AppState) -> bool {
        if let Some(retry_at) = self.next_retry_at
            && Instant::now() < retry_at
        {
            return false;
        }
        let mut changed = false;
        let mut reconnected = false;

        match self.host.overview_if_changed(state.overview_revision) {
            Ok(update) => {
                if self.disconnected {
                    self.disconnected = false;
                    self.consecutive_failures = 0;
                    self.next_retry_at = None;
                    self.last_error = None;
                    reconnected = true;
                    state.set_toast(text(state.lang, Key::StatusSyncReconnected), false);
                    changed = true;
                }
                state.overview_revision = Some(update.revision);
                if let Some(overview) = update.overview {
                    if !state.is_remote_peer
                        && let Ok(federation) = self.host.federation_overview()
                    {
                        state.federation = federation;
                    }
                    state.apply_overview(overview);
                    changed = true;
                }
            }
            Err(error) => {
                self.record_poll_error(state, error.to_string());
                return true;
            }
        }

        if reconnected {
            state.configured_engines = self.host.configured_engines().into_keys().collect();
            self.refresh_history(state);
        }

        let live_ids: BTreeSet<String> = state
            .overview
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();

        self.streams.retain(|id, _| live_ids.contains(id));
        self.fetched_drafts.retain(|id| live_ids.contains(id));

        for id in &live_ids {
            if !self.streams.contains_key(id)
                && let Some((initial, rx)) = self
                    .host
                    .subscribe_session_events_with_wake(id, self.wake.clone())
            {
                let pending_inputs = self.host.pending_user_inputs(id).unwrap_or_default();
                let initial_draft = if self.fetched_drafts.insert(id.clone()) {
                    self.host.session_initial_draft(id)
                } else {
                    None
                };
                if apply_subscription_snapshot(state, id, initial, pending_inputs, initial_draft) {
                    changed = true;
                }
                self.streams.insert(id.clone(), rx);
            }
        }

        let (drained_any, _) = self.drain_streams(state);
        if drained_any {
            changed = true;
        }

        changed
    }

    fn record_poll_error(&mut self, state: &mut AppState, err_msg: String) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let shift = self.consecutive_failures.saturating_sub(1).min(5);
        let delay_ms = BASE_BACKOFF_MS
            .saturating_mul(1u64 << shift)
            .min(MAX_BACKOFF_MS);
        self.next_retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
        if !self.disconnected || self.last_error.as_deref() != Some(err_msg.as_str()) {
            state.set_toast(fmt1(state.lang, Key::StatusSyncError, &err_msg), false);
            self.last_error = Some(err_msg);
        }
        self.disconnected = true;
    }

    fn drain_streams(&mut self, state: &mut AppState) -> (bool, bool) {
        let mut drained = Vec::new();
        let mut hit_cap = false;
        let mut dropped_any = false;
        self.streams.retain(|id, rx| {
            let mut count = 0usize;
            while count < STREAM_DRAIN_CAP {
                match rx.try_recv() {
                    Ok(event) => {
                        drained.push((id.clone(), event));
                        count += 1;
                    }
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        dropped_any = true;
                        return false;
                    }
                }
            }
            hit_cap = true;
            true
        });

        let changed = !drained.is_empty();
        if changed {
            for (id, event) in drained {
                state.transcripts.entry(id).or_default().apply_event(event);
            }
        }
        if (hit_cap || dropped_any)
            && let Some(wake) = &self.wake
        {
            wake();
        }
        (changed, dropped_any)
    }

    /// Force-refresh `history_entries` for the currently selected workspace (or all).
    pub fn refresh_history(&self, state: &mut AppState) {
        if self.disconnected {
            return;
        }
        let ws = state.selected_workspace.clone();
        if let Some(worker) = &self.worker {
            if !worker.is_shutting_down() {
                let _ = worker
                    .cmd_tx
                    .send(SyncCommand::RefreshHistory { workspace: ws });
            }
            return;
        }
        match self.host.list_session_history(ws.as_deref()) {
            Ok(entries) => state.history_entries = entries,
            Err(error) => state.set_toast(
                fmt1(state.lang, Key::StatusSyncError, &error.to_string()),
                false,
            ),
        }
    }

    /// Test helper allowing tests to inspect or inject an active stream receiver.
    pub fn insert_stream_for_test(
        &mut self,
        session_id: String,
        rx: mpsc::Receiver<HostSessionEvent>,
    ) {
        self.streams.insert(session_id, rx);
    }

    /// Drain currently queued stream events without invoking remote overview RPCs.
    pub fn drain_streams_only(&mut self, state: &mut AppState) -> bool {
        self.drain_streams(state).0
    }
}

/// Reconcile an authoritative subscription snapshot (`initial` + `pending_user_inputs`) into
/// `AppState` while preserving scroll position and any unsent composer draft.
fn apply_subscription_snapshot(
    state: &mut AppState,
    session_id: &str,
    initial: Vec<HostSessionEvent>,
    pending_inputs: Vec<UserInputRequest>,
    initial_draft: Option<String>,
) -> bool {
    let mut changed = false;
    {
        let prev = state.transcripts.entry(session_id.to_owned()).or_default();
        if !initial.is_empty() {
            let mut rebuilt = SessionTranscript::default();
            rebuilt.scroll_from_bottom = prev.scroll_from_bottom;
            rebuilt.controls = prev.controls.clone();
            rebuilt.queued_turns = prev.queued_turns.clone();
            rebuilt.permission_mode = prev.permission_mode;
            rebuilt.permission_locked = prev.permission_locked;
            rebuilt.can_switch_permission_live = prev.can_switch_permission_live;
            rebuilt.exit = prev.exit.clone();
            for event in initial {
                rebuilt.apply_event(event);
            }
            let live_input_ids: BTreeSet<_> = pending_inputs.iter().map(|req| req.id).collect();
            rebuilt
                .pending_user_inputs
                .retain(|id, _| live_input_ids.contains(id));
            for req in pending_inputs {
                rebuilt
                    .pending_user_inputs
                    .entry(req.id)
                    .or_insert_with(|| UserInputFormState::new(req));
            }
            *prev = rebuilt;
            changed = true;
        } else {
            let live_input_ids: BTreeSet<_> = pending_inputs.iter().map(|req| req.id).collect();
            let before_len = prev.pending_user_inputs.len();
            prev.pending_user_inputs
                .retain(|id, _| live_input_ids.contains(id));
            if prev.pending_user_inputs.len() != before_len {
                changed = true;
            }
            for req in pending_inputs {
                let req_id = req.id;
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    prev.pending_user_inputs.entry(req_id)
                {
                    slot.insert(UserInputFormState::new(req));
                    changed = true;
                }
            }
        }
    }

    if let Some(draft) = initial_draft
        && !draft.trim().is_empty()
    {
        state
            .pending_initial_drafts
            .insert(session_id.to_owned(), draft);
        if state.apply_active_initial_draft() {
            changed = true;
        }
    }
    changed
}
