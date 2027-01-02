//! Federated peer ownership resolution, remote-session creation routing, and peer picker state.

use super::{
    actions,
    input_rails::{SidebarItem, selected_sidebar_item},
    state::{AppState, CompactPane, LeftTab},
    sync::HostSync,
};
use crate::i18n::{Key, text};
use anulus_core::{FederationOverview, parse_peer_session_id};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Lightweight frameless picker for selecting an online remote peer for a workspace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemotePeerPicker {
    pub workspace_id: String,
    pub peers: Vec<String>,
    pub selected: usize,
}

/// Resolve the owning peer ID for `session_id` (returns `None` for local sessions).
pub fn resolve_session_peer_id<'a>(
    is_remote_peer: bool,
    remote_peer_id: Option<&'a str>,
    federation: &'a FederationOverview,
    session_id: &'a str,
) -> Option<&'a str> {
    if is_remote_peer {
        return remote_peer_id;
    }
    if let Some(peer_id) = federation.session_peers.get(session_id) {
        return Some(peer_id.as_str());
    }
    parse_peer_session_id(session_id).map(|(peer, _)| peer)
}

/// Return online peer IDs supporting `workspace_id`, filtering out any currently offline peers.
pub fn online_peers_for_workspace(state: &AppState, workspace_id: &str) -> Vec<String> {
    if state.is_remote_peer {
        return Vec::new();
    }
    let role = super::state::workspace_role_for(&state.overview, workspace_id);
    let peers = match role {
        Some(role) => state.federation.online_peers_for(role, workspace_id),
        None => state
            .federation
            .workspace_online_peers
            .get(workspace_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
    };
    if peers.is_empty() {
        return Vec::new();
    }
    peers
        .iter()
        .filter(|peer_id| {
            state.federation.peers.is_empty()
                || state
                    .federation
                    .peers
                    .iter()
                    .any(|status| status.peer_id == **peer_id && status.online)
        })
        .cloned()
        .collect()
}

/// Return the workspace ID currently targeted by the sidebar cursor (or active session fallback).
pub fn sidebar_target_workspace(state: &AppState) -> Option<String> {
    if state.left_tab == LeftTab::Workspaces
        && let Some(item) = selected_sidebar_item(state)
    {
        match item {
            SidebarItem::Workspace { id } => return Some(id),
            SidebarItem::Session { session_id, .. } => {
                if let Some(session) = state
                    .overview
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session_id)
                {
                    return Some(session.workspace.clone());
                }
            }
            _ => {}
        }
    }
    state
        .active_session()
        .map(|s| s.workspace.clone())
        .or_else(|| state.selected_workspace.clone())
}

/// Return `(workspace_id, peer_id)` when the sidebar cursor targets a remote-only workspace.
pub fn sidebar_remote_only_target(state: &AppState) -> Option<(String, String)> {
    if state.is_remote_peer {
        return None;
    }
    let ws_id = sidebar_target_workspace(state)?;
    let peer_id = match super::state::workspace_role_for(&state.overview, &ws_id) {
        Some(role) => state.federation.remote_only_peer(role, &ws_id)?.to_owned(),
        None => state.federation.remote_only_workspaces.get(&ws_id)?.clone(),
    };
    Some((ws_id, peer_id))
}

/// Handle `N` (`Shift+N`) in the sidebar: open a session on an online remote peer for the workspace.
pub fn open_remote_new_session(sync: &mut HostSync, state: &mut AppState) {
    let Some(ws_id) = sidebar_target_workspace(state) else {
        state.set_toast(
            text(state.lang, Key::StatusNoOnlinePeersForWorkspace),
            false,
        );
        return;
    };
    let peers = online_peers_for_workspace(state, &ws_id);
    if peers.is_empty() {
        state.set_toast(
            text(state.lang, Key::StatusNoOnlinePeersForWorkspace),
            false,
        );
        return;
    }
    if peers.len() == 1 {
        actions::create_session_on_peer(sync, state, &peers[0], ws_id);
        return;
    }
    state.picker = None;
    state.remote_peer_picker = Some(RemotePeerPicker {
        workspace_id: ws_id,
        peers,
        selected: 0,
    });
    state.compact_pane = CompactPane::Session;
}

/// Handle keyboard navigation while the frameless remote-peer picker is open.
pub fn handle_remote_peer_picker_key(
    sync: &mut HostSync,
    state: &mut AppState,
    key: KeyEvent,
) -> bool {
    if key.code == KeyCode::Esc {
        state.remote_peer_picker = None;
        return true;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl || alt {
        return true;
    }
    let Some(picker) = state.remote_peer_picker.as_mut() else {
        return false;
    };
    let count = picker.peers.len();
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if count > 0 {
                picker.selected = (picker.selected + count - 1) % count;
            }
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if count > 0 {
                picker.selected = (picker.selected + 1) % count;
            }
            true
        }
        KeyCode::Enter => {
            let idx = picker.selected;
            apply_remote_peer_choice(sync, state, idx);
            true
        }
        _ => true,
    }
}

/// Confirm the selected peer in `state.remote_peer_picker` and open the remote session.
pub fn apply_remote_peer_choice(sync: &mut HostSync, state: &mut AppState, index: usize) {
    let Some(mut picker) = state.remote_peer_picker.take() else {
        return;
    };
    if let Some(peer_id) = picker.peers.get(index).cloned()
        && !actions::create_session_on_peer(sync, state, &peer_id, picker.workspace_id.clone())
    {
        picker.selected = index;
        state.remote_peer_picker = Some(picker);
    }
}
