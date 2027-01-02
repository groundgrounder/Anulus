//! Unified dirty-buffer guard and confirmed session selection for right-pane inspector transitions.

use super::state::{AppState, DirtyConfirmKind};
use crate::i18n::{Key, text};
use anulus_core::{Role, SessionHistoryEntry};
use std::path::Path;

/// Intended right-pane inspector target for a user-initiated navigation, creation, or resume action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InspectorTarget<'a> {
    /// Local filesystem root directory.
    LocalRoot(&'a Path),
    /// Remote session view (`Some(id)` for a known session, `None` for a newly created remote session).
    RemoteSession(Option<&'a str>),
    /// Cleared inspector (e.g. selecting a remote-only workspace with no active session).
    Clear,
    /// Target could not be resolved from current overview; treat conservatively as a change.
    Unknown,
}

impl AppState {
    pub(crate) fn would_change_inspector(&self, target: InspectorTarget<'_>) -> bool {
        match target {
            InspectorTarget::LocalRoot(path) => {
                self.inspector.is_remote() || self.inspector.root.as_deref() != Some(path)
            }
            InspectorTarget::RemoteSession(Some(sid)) => {
                !self.inspector.is_remote()
                    || self.inspector.remote_session_id.as_deref() != Some(sid)
            }
            InspectorTarget::RemoteSession(None) => true,
            InspectorTarget::Clear => self.inspector.is_remote() || self.inspector.root.is_some(),
            InspectorTarget::Unknown => true,
        }
    }

    fn inspector_target_for_session<'a>(&'a self, session_id: &'a str) -> InspectorTarget<'a> {
        if self.is_remote_peer || self.session_peer_id(session_id).is_some() {
            return InspectorTarget::RemoteSession(Some(session_id));
        }
        match self
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == session_id)
        {
            Some(session) => InspectorTarget::LocalRoot(session.cwd.as_path()),
            None => InspectorTarget::Unknown,
        }
    }

    fn inspector_target_for_workspace(
        &self,
        workspace_id: &str,
        role: Option<Role>,
        for_new_session: bool,
    ) -> InspectorTarget<'_> {
        if self.is_remote_peer {
            return if for_new_session {
                InspectorTarget::RemoteSession(None)
            } else {
                InspectorTarget::Clear
            };
        }
        let ws = role
            .and_then(|r| {
                self.overview
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id && w.role == r)
            })
            .or_else(|| {
                self.overview
                    .workspaces
                    .iter()
                    .find(|w| w.id == workspace_id)
            });
        let Some(ws) = ws else {
            let is_remote_only = role
                .and_then(|r| self.federation.remote_only_peer(r, workspace_id))
                .is_some()
                || self
                    .federation
                    .remote_only_workspaces
                    .contains_key(workspace_id);
            if is_remote_only {
                return if for_new_session {
                    InspectorTarget::RemoteSession(None)
                } else {
                    InspectorTarget::Clear
                };
            }
            return InspectorTarget::Unknown;
        };
        if self.federation.remote_only_peer(ws.role, &ws.id).is_some() {
            if for_new_session {
                InspectorTarget::RemoteSession(None)
            } else {
                InspectorTarget::Clear
            }
        } else {
            InspectorTarget::LocalRoot(ws.path.as_path())
        }
    }

    fn inspector_target_for_history<'a>(
        &'a self,
        entry: &'a SessionHistoryEntry,
    ) -> InspectorTarget<'a> {
        if self.is_remote_peer || self.session_peer_id(&entry.session_id).is_some() {
            return InspectorTarget::RemoteSession(Some(entry.session_id.as_str()));
        }
        if let Some(session) = self
            .overview
            .sessions
            .iter()
            .find(|s| s.session_id == entry.session_id)
        {
            return InspectorTarget::LocalRoot(session.cwd.as_path());
        }
        self.inspector_target_for_workspace(&entry.workspace, Some(entry.role), true)
    }

    fn confirm_dirty_switch(&mut self, would_change: bool, kind: DirtyConfirmKind) -> bool {
        if self.inspector.editor_dirty() && would_change && !self.consume_dirty_confirm(&kind) {
            self.arm_dirty_confirm(kind);
            self.set_toast(text(self.lang, Key::StatusUnsavedSwitchConfirm), false);
            return false;
        }
        true
    }

    /// Guard any user-initiated switch or exited-session retry targeting `session_id`.
    pub(crate) fn confirm_session_switch(&mut self, session_id: &str) -> bool {
        let would_change =
            self.would_change_inspector(self.inspector_target_for_session(session_id));
        self.confirm_dirty_switch(
            would_change,
            DirtyConfirmKind::SwitchSession(session_id.to_owned()),
        )
    }

    /// Guard resuming an interactive session from history before calling the host.
    pub(crate) fn confirm_history_resume(&mut self, entry: &SessionHistoryEntry) -> bool {
        let would_change = self.would_change_inspector(self.inspector_target_for_history(entry));
        self.confirm_dirty_switch(
            would_change,
            DirtyConfirmKind::SwitchSession(entry.session_id.clone()),
        )
    }

    /// Guard creating a local or remote session before invoking host RPCs.
    pub(crate) fn confirm_create_session(
        &mut self,
        workspace_id: &str,
        role: Option<Role>,
        peer_id: Option<&str>,
    ) -> bool {
        let target = if peer_id.is_some() {
            InspectorTarget::RemoteSession(None)
        } else {
            self.inspector_target_for_workspace(workspace_id, role, true)
        };
        let would_change = self.would_change_inspector(target);
        self.confirm_dirty_switch(
            would_change,
            DirtyConfirmKind::CreateSession {
                workspace_id: workspace_id.to_owned(),
                peer_id: peer_id.map(str::to_owned),
            },
        )
    }

    /// Guarded user-initiated session switch that confirms before discarding dirty inspector edits.
    pub fn select_session_guarded(&mut self, session_id: String) -> bool {
        if !self.confirm_session_switch(&session_id) {
            return false;
        }
        self.select_confirmed_session(session_id);
        true
    }

    /// Guarded user-initiated workspace switch that confirms before discarding dirty inspector edits.
    pub fn select_workspace_guarded(&mut self, workspace_id: String) -> bool {
        let would_change = self.would_change_inspector(self.inspector_target_for_workspace(
            &workspace_id,
            None,
            false,
        ));
        if !self.confirm_dirty_switch(
            would_change,
            DirtyConfirmKind::SwitchWorkspace(workspace_id.clone()),
        ) {
            return false;
        }
        self.pending_confirmed_session = None;
        self.selected_workspace = Some(workspace_id);
        self.refresh_inspector_root();
        true
    }

    /// Select a session through the unified dirty-buffer guard.
    pub fn select_session(&mut self, session_id: String) {
        let _ = self.select_session_guarded(session_id);
    }

    /// Activate a session whose dirty-buffer guard has already been satisfied.
    /// Switches immediately when `session_id` is present in `overview.sessions`, or records
    /// `pending_confirmed_session` so `apply_overview` completes the right-pane switch on arrival.
    pub(crate) fn select_confirmed_session(&mut self, session_id: String) {
        self.history_preview = None;
        if self
            .overview
            .sessions
            .iter()
            .any(|s| s.session_id == session_id)
        {
            self.pending_confirmed_session = None;
            self.select_session_inner(session_id, true);
        } else {
            self.pending_confirmed_session = Some(session_id);
        }
    }
}
