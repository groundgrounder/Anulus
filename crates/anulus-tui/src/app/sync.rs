//! Shared-host event subscription and incremental overview synchronization.

use super::state::AppState;
use crate::i18n::{Key, fmt1};
use anulus_core::{AnulusHost, HostSessionEvent};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, mpsc},
};

/// Maintains per-session event subscriptions driven by host wake callbacks.
pub struct HostSync {
    host: Arc<AnulusHost>,
    streams: BTreeMap<String, mpsc::Receiver<HostSessionEvent>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl HostSync {
    pub fn new(host: Arc<AnulusHost>, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        Self {
            host,
            streams: BTreeMap::new(),
            wake,
        }
    }

    pub fn host(&self) -> &Arc<AnulusHost> {
        &self.host
    }

    /// Perform an initial sync of configured tools, overview, session streams, and history.
    pub fn bootstrap(&mut self, state: &mut AppState) -> bool {
        state.configured_engines = self.host.configured_engines().into_keys().collect();
        let changed = self.poll(state);
        self.refresh_history(state);
        changed
    }

    /// Refresh overview if its revision changed, reconcile subscriptions, and drain events.
    /// Returns `true` when any visible state changed.
    pub fn poll(&mut self, state: &mut AppState) -> bool {
        let mut changed = false;

        match self.host.overview_if_changed(state.overview_revision) {
            Ok(update) => {
                state.overview_revision = Some(update.revision);
                if let Some(overview) = update.overview {
                    state.apply_overview(overview);
                    changed = true;
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusSyncError, &error.to_string()),
                    false,
                );
                changed = true;
            }
        }

        let live_ids: BTreeSet<String> = state
            .overview
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();

        // Release subscriptions for sessions that disappeared (e.g. clean exit).
        self.streams.retain(|id, _| live_ids.contains(id));

        for id in &live_ids {
            if !self.streams.contains_key(id)
                && let Some((initial, rx)) = self
                    .host
                    .subscribe_session_events_with_wake(id, self.wake.clone())
            {
                let transcript = state.transcripts.entry(id.clone()).or_default();
                if transcript.turns.is_empty() && transcript.pending_approvals.is_empty() {
                    for event in initial {
                        transcript.apply_event(event);
                    }
                    changed = true;
                }
                if let Ok(requests) = self.host.pending_user_inputs(id) {
                    for req in requests {
                        let req_id = req.id;
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            transcript.pending_user_inputs.entry(req_id)
                        {
                            slot.insert(super::state::UserInputFormState::new(req));
                            changed = true;
                        }
                    }
                }
                self.streams.insert(id.clone(), rx);
            }
        }

        let mut drained = Vec::new();
        self.streams.retain(|id, rx| {
            for _ in 0..512 {
                match rx.try_recv() {
                    Ok(event) => drained.push((id.clone(), event)),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return false,
                }
            }
            true
        });

        if !drained.is_empty() {
            changed = true;
            for (id, event) in drained {
                state.transcripts.entry(id).or_default().apply_event(event);
            }
        }

        changed
    }

    /// Force-refresh `history_entries` for the currently selected workspace (or all).
    pub fn refresh_history(&self, state: &mut AppState) {
        let ws = state.selected_workspace.as_deref();
        match self.host.list_session_history(ws) {
            Ok(entries) => state.history_entries = entries,
            Err(error) => state.set_toast(
                fmt1(state.lang, Key::StatusSyncError, &error.to_string()),
                false,
            ),
        }
    }
}
