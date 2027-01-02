//! Host mutations and user-initiated workbench actions.

pub use super::actions_history::{activate_history_entry, decode_preview_transcript};

use super::{
    external_editor::PendingEditorLaunch,
    settings_actions,
    state::{
        AppState, CompactPane, DirtyConfirmKind, Focus, LeftTab, NewSessionStep, PickerState,
        PreviewMode, SettingsTab, SlashCommand, SubmitAttempt, TurnBlock, workspace_role_for,
    },
    sync::HostSync,
};
use crate::i18n::{Key, fmt1, text};
use anulus_core::{
    ProtocolPermissionMode, Role, StackCandidate,
    agent::{ApprovalDecision, ApprovalId, PermissionMode, UserInputId, UserInputResponse},
    orchestrator::SessionRequest,
};

fn guard_read_only_preview(state: &mut AppState) -> bool {
    if state.has_read_only_preview() {
        state.set_toast(text(state.lang, Key::StatusReadOnlyPreviewBlocked), false);
        return true;
    }
    false
}

pub fn submit_composer(sync: &mut HostSync, state: &mut AppState) {
    let raw = state.composer.text.trim().to_owned();
    if state.composer.pasted_blocks.is_empty() && raw.starts_with('/') {
        if execute_slash_line(sync, state, &raw) {
            state.composer.clear();
            state.picker = None;
        } else {
            let cmd = raw.split_whitespace().next().unwrap_or(&raw);
            state.set_toast(fmt1(state.lang, Key::StatusUnknownCommand, cmd), false);
        }
        return;
    }

    if state.is_composer_disabled() {
        if state.has_read_only_preview() {
            state.set_toast(text(state.lang, Key::StatusReadOnlyPreviewBlocked), false);
        }
        return;
    }

    let saved_composer = state.composer.clone();
    let payload = state.composer.take_payload();
    if payload.trim().is_empty() {
        state.composer = saved_composer;
        return;
    }

    let Some(session_id) = state.active_session_id.clone() else {
        state.composer = saved_composer;
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };

    if let Err(error) = sync.host().submit_turn(&session_id, payload) {
        // Restore full composer state on send failure so pasted chips stay intact.
        state.composer = saved_composer;
        state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        );
    } else if let Some(transcript) = state.transcripts.get_mut(&session_id) {
        transcript.scroll_from_bottom = 0;
    }
}

pub fn execute_slash_line(sync: &mut HostSync, state: &mut AppState, line: &str) -> bool {
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next();
    match cmd {
        "/model" => {
            if let Some(model_id) = arg {
                set_model(sync, state, model_id.to_owned());
            } else {
                open_model_picker(state);
            }
            true
        }
        "/think" => {
            if let Some(level_id) = arg {
                set_thought_level(sync, state, level_id.to_owned());
            } else {
                open_thought_picker(state);
            }
            true
        }
        "/mode" => {
            match arg {
                Some("ask" | "interactive") => {
                    set_permission_mode(sync, state, ProtocolPermissionMode::Interactive);
                }
                Some("auto" | "auto_approve") => {
                    set_permission_mode(sync, state, ProtocolPermissionMode::AutoApprove);
                }
                _ => open_permission_picker(state),
            }
            true
        }
        "/new" => {
            open_new_session_picker(sync, state);
            true
        }
        "/jump" => {
            settings_actions::open_quick_jump(sync, state);
            true
        }
        "/stats" => {
            settings_actions::open_stats(sync, state);
            true
        }
        "/settings" | "/set" => {
            settings_actions::open_settings(sync, state, SettingsTab::Appearance);
            true
        }
        "/editor" => {
            request_open_editor(state);
            true
        }
        "/history" => {
            state.left_tab = LeftTab::History;
            state.left_visible = true;
            state.compact_pane = CompactPane::Workspaces;
            sync.refresh_history(state);
            true
        }
        "/copy" => {
            copy_active_message(state);
            true
        }
        "/mouse" => {
            toggle_mouse(state);
            true
        }
        "/cancel" => {
            cancel_turn(sync, state);
            true
        }
        "/withdraw" => {
            withdraw_latest_queued_turn(sync, state);
            true
        }
        "/detach" | "/quit" | "/exit" => {
            request_quit(state);
            true
        }
        "/help" => {
            state.set_toast(text(state.lang, Key::HelpToast), false);
            true
        }
        _ => false,
    }
}

pub fn run_slash_command(sync: &mut HostSync, state: &mut AppState, cmd: SlashCommand) {
    state.picker = None;
    state.composer.clear();
    match cmd {
        SlashCommand::Model => open_model_picker(state),
        SlashCommand::Think => open_thought_picker(state),
        SlashCommand::Mode => open_permission_picker(state),
        SlashCommand::New => open_new_session_picker(sync, state),
        SlashCommand::Jump => settings_actions::open_quick_jump(sync, state),
        SlashCommand::Stats => settings_actions::open_stats(sync, state),
        SlashCommand::Settings => {
            settings_actions::open_settings(sync, state, SettingsTab::Appearance);
        }
        SlashCommand::Editor => request_open_editor(state),
        SlashCommand::History => {
            state.left_tab = LeftTab::History;
            state.left_visible = true;
            state.compact_pane = CompactPane::Workspaces;
            sync.refresh_history(state);
        }
        SlashCommand::Copy => copy_active_message(state),
        SlashCommand::Mouse => toggle_mouse(state),
        SlashCommand::Cancel => cancel_turn(sync, state),
        SlashCommand::Withdraw => withdraw_latest_queued_turn(sync, state),
        SlashCommand::Detach => request_quit(state),
        SlashCommand::Help => state.set_toast(text(state.lang, Key::HelpToast), false),
    }
}

pub fn copy_active_message(state: &mut AppState) {
    let Some(body) = super::input_rails::extract_copy_text(state) else {
        state.set_toast(text(state.lang, Key::StatusCopyEmpty), false);
        return;
    };
    let key = if body.len() > crate::tty::clipboard::MAX_OSC52_BYTES {
        Key::StatusCopiedTruncated
    } else {
        Key::StatusCopied
    };
    state.pending_clipboard = Some(body);
    state.set_toast(text(state.lang, key), false);
}

pub fn toggle_mouse(state: &mut AppState) {
    state.mouse_enabled = !state.mouse_enabled;
    state.mouse_override = true;
    let key = if state.mouse_enabled {
        Key::StatusMouseEnabled
    } else {
        Key::StatusMouseDisabled
    };
    state.set_toast(text(state.lang, key), false);
}

pub fn request_quit(state: &mut AppState) {
    if state.inspector.editor_dirty() {
        if state.consume_dirty_confirm(&DirtyConfirmKind::Quit) {
            state.should_quit = true;
        } else {
            state.arm_dirty_confirm(DirtyConfirmKind::Quit);
            state.set_toast(text(state.lang, Key::StatusUnsavedQuitConfirm), false);
        }
        return;
    }
    state.should_quit = true;
}

fn paths_refer_to_same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

pub fn request_open_editor(state: &mut AppState) {
    if state.inspector.is_remote() {
        state.set_toast(text(state.lang, Key::StatusRemoteReadOnly), false);
        return;
    }
    let Some(path) = state.inspector.selected_file.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoFileSelected), false);
        return;
    };
    if state.inspector.editor_dirty() && !state.consume_dirty_confirm(&DirtyConfirmKind::OpenEditor)
    {
        state.arm_dirty_confirm(DirtyConfirmKind::OpenEditor);
        state.set_toast(text(state.lang, Key::StatusUnsavedEditorConfirm), false);
        return;
    }
    let reload_config = state
        .config_path
        .as_deref()
        .is_some_and(|cfg| paths_refer_to_same_file(cfg, &path));
    let line = match state.inspector.mode {
        PreviewMode::Source => state
            .inspector
            .editor
            .as_ref()
            .map(|e| e.cursor_line + 1)
            .or(state.inspector.highlight_line),
        PreviewMode::Reading => Some(state.inspector.preview_scroll.saturating_add(1)),
    };
    state.pending_editor = Some(PendingEditorLaunch {
        path,
        line,
        reload_config,
    });
}

pub fn request_edit_config(state: &mut AppState) {
    let Some(path) = state.config_path.clone() else {
        state.set_toast(text(state.lang, Key::StatusEditorMissing), false);
        return;
    };
    state.pending_editor = Some(PendingEditorLaunch {
        path,
        line: None,
        reload_config: true,
    });
}

pub fn cancel_turn(sync: &HostSync, state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    state.cancel_armed_until = None;
    let Some(session_id) = state.active_session_id.as_deref() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    match sync.host().cancel_turn(session_id) {
        Ok(()) => state.set_toast(text(state.lang, Key::StatusTurnCancelled), false),
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn toggle_latest_thought(state: &mut AppState) {
    let Some(transcript) = state.active_transcript_mut() else {
        return;
    };
    for block in transcript.turns.iter_mut().rev() {
        if let TurnBlock::Assistant { thoughts, .. } = block
            && let Some(thought) = thoughts.last_mut()
        {
            thought.expanded = !thought.expanded;
            return;
        }
    }
}

pub fn decide_approval(
    sync: &mut HostSync,
    state: &mut AppState,
    approval_id: ApprovalId,
    decision: ApprovalDecision,
) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    if let Err(error) = sync
        .host()
        .decide_approval(&session_id, approval_id, decision)
    {
        state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        );
    } else if let Some(transcript) = state.transcripts.get_mut(&session_id) {
        transcript.pending_approvals.remove(&approval_id);
        state.approval_selected = 0;
    }
}

pub fn submit_user_input(sync: &mut HostSync, state: &mut AppState, input_id: UserInputId) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    let attempt = {
        let Some(transcript) = state.transcripts.get_mut(&session_id) else {
            return;
        };
        let Some(form) = transcript.pending_user_inputs.get_mut(&input_id) else {
            return;
        };
        form.try_submit(state.lang)
    };
    match attempt {
        SubmitAttempt::Ready(answers) => {
            if let Err(error) = sync.host().respond_user_input(
                &session_id,
                input_id,
                UserInputResponse::Submit(answers),
            ) {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
            } else if let Some(transcript) = state.transcripts.get_mut(&session_id) {
                transcript.pending_user_inputs.remove(&input_id);
            }
        }
        SubmitAttempt::NeedsOptionalConfirm | SubmitAttempt::Invalid => {}
    }
}

pub fn skip_user_input(sync: &mut HostSync, state: &mut AppState, input_id: UserInputId) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    if let Err(error) =
        sync.host()
            .respond_user_input(&session_id, input_id, UserInputResponse::Decline)
    {
        state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        );
    } else if let Some(transcript) = state.transcripts.get_mut(&session_id) {
        transcript.pending_user_inputs.remove(&input_id);
    }
}

pub fn withdraw_latest_queued_turn(sync: &mut HostSync, state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(queued_id) = state
        .active_transcript()
        .and_then(|t| t.queued_turns.last().map(|q| q.id))
    else {
        state.set_toast(text(state.lang, Key::StatusNoQueuedTurn), false);
        return;
    };
    withdraw_queued_turn(sync, state, queued_id);
}

pub fn withdraw_queued_turn(sync: &mut HostSync, state: &mut AppState, queued_id: u64) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    match sync.host().cancel_queued_turn(&session_id, queued_id) {
        Ok(Some(_)) => {
            if let Some(transcript) = state.transcripts.get_mut(&session_id) {
                transcript.queued_turns.retain(|q| q.id != queued_id);
            }
            state.set_toast(text(state.lang, Key::StatusTurnWithdrawn), false);
        }
        Ok(None) => {}
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn set_model(sync: &HostSync, state: &mut AppState, model_id: String) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.as_deref() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    match sync.host().set_session_model(session_id, model_id) {
        Ok(()) => state.set_toast(text(state.lang, Key::ModelSwitchedToast), false),
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn set_thought_level(sync: &HostSync, state: &mut AppState, level_id: String) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session_id) = state.active_session_id.as_deref() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    match sync.host().set_session_thought_level(session_id, level_id) {
        Ok(()) => state.set_toast(text(state.lang, Key::ThoughtSwitchedToast), false),
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn cycle_thought_level(sync: &HostSync, state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    let levels = &transcript.controls.thought_levels;
    if levels.is_empty() {
        state.set_toast(text(state.lang, Key::ThoughtEmptyLabel), false);
        return;
    }
    let current = transcript.controls.current_thought_level_id.as_deref();
    let next_idx = current
        .and_then(|cur| levels.iter().position(|l| l.id == cur))
        .map_or(0, |idx| (idx + 1) % levels.len());
    let next_id = levels[next_idx].id.clone();
    set_thought_level(sync, state, next_id);
}

pub fn set_permission_mode(sync: &HostSync, state: &mut AppState, mode: ProtocolPermissionMode) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(session) = state.active_session() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    if session.protocol.permission_locked || !session.protocol.can_switch_permission_live {
        state.set_toast(text(state.lang, Key::PermissionLockedToast), false);
        return;
    }
    let session_id = session.session_id.clone();
    match sync.host().set_session_permission_mode(&session_id, mode) {
        Ok(()) => {
            if let Some(transcript) = state.transcripts.get_mut(&session_id) {
                transcript.permission_mode = match mode {
                    ProtocolPermissionMode::Interactive => PermissionMode::Interactive,
                    ProtocolPermissionMode::AutoApprove => PermissionMode::AutoApprove,
                };
            }
            state.set_toast(text(state.lang, Key::PermissionSwitchedToast), false);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn open_model_picker(state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    let items: Vec<(String, String)> = transcript
        .controls
        .models
        .iter()
        .map(|m| {
            let label = if m.name.is_empty() {
                m.id.clone()
            } else {
                m.name.clone()
            };
            (m.id.clone(), label)
        })
        .collect();
    if items.is_empty() {
        state.set_toast(text(state.lang, Key::ModelEmptyLabel), false);
        return;
    }
    let current = transcript.controls.current_model_id.as_deref();
    let selected = current
        .and_then(|id| items.iter().position(|(item_id, _)| item_id == id))
        .unwrap_or(0);
    state.picker = Some(PickerState::Model { selected, items });
}

pub fn open_thought_picker(state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };
    let items: Vec<(String, String)> = transcript
        .controls
        .thought_levels
        .iter()
        .map(|l| {
            let label = if l.name.is_empty() {
                l.id.clone()
            } else {
                l.name.clone()
            };
            (l.id.clone(), label)
        })
        .collect();
    if items.is_empty() {
        state.set_toast(text(state.lang, Key::ThoughtEmptyLabel), false);
        return;
    }
    let current = transcript.controls.current_thought_level_id.as_deref();
    let selected = current
        .and_then(|id| items.iter().position(|(item_id, _)| item_id == id))
        .unwrap_or(0);
    state.picker = Some(PickerState::Thought { selected, items });
}

pub fn open_permission_picker(state: &mut AppState) {
    if guard_read_only_preview(state) {
        return;
    }
    if state.active_session().is_none() {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    }
    let selected = match state.current_permission_mode() {
        ProtocolPermissionMode::Interactive => 0,
        ProtocolPermissionMode::AutoApprove => 1,
    };
    state.picker = Some(PickerState::Permission { selected });
}

pub fn open_new_session_picker(sync: &HostSync, state: &mut AppState) {
    let workspaces: Vec<(String, Role)> = state
        .overview
        .workspaces
        .iter()
        .filter(|w| matches!(w.role, Role::L1 | Role::L2Interactive))
        .map(|w| (w.id.clone(), w.role))
        .collect();
    let engines: Vec<String> = sync.host().configured_engines().into_keys().collect();
    state.configured_engines = engines.clone();
    state.remote_peer_picker = None;
    state.picker = Some(PickerState::NewSession {
        step: NewSessionStep::Workspace,
        selected: 0,
        workspace: None,
        workspaces,
        engines,
    });
}

pub(super) fn resolve_default_profile(host: &anulus_core::AnulusHost) -> String {
    let profiles = host.configured_profiles();
    if profiles.contains_key("general") {
        "general".to_owned()
    } else {
        profiles
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| "general".to_owned())
    }
}

pub(super) fn resolve_peer_profile(host: &anulus_core::AnulusHost, peer_id: &str) -> String {
    if let Ok(profiles) = host.peer_configured_profiles(peer_id)
        && !profiles.is_empty()
    {
        if profiles.contains_key("general") {
            return "general".to_owned();
        }
        if let Some(first) = profiles.keys().next() {
            return first.clone();
        }
    }
    resolve_default_profile(host)
}

/// Create a new local session (or delegate remote-only workspaces to the owning peer).
/// Returns `false` when intercepted by the dirty-buffer confirmation guard.
pub fn create_session(
    sync: &mut HostSync,
    state: &mut AppState,
    workspace_id: String,
    engine: String,
) -> bool {
    let role = workspace_role_for(&state.overview, &workspace_id).unwrap_or(Role::L2Interactive);
    if !state.is_remote_peer
        && let Some(peer_id) = state
            .federation
            .remote_only_peer(role, &workspace_id)
            .map(str::to_owned)
    {
        return create_session_on_peer(sync, state, &peer_id, workspace_id);
    }
    if !state.confirm_create_session(&workspace_id, Some(role), None) {
        return false;
    }
    let profile = resolve_default_profile(sync.host());
    let mut req = SessionRequest::new(role, workspace_id, profile);
    req.stack_override.push(StackCandidate {
        engine,
        model: None,
        model_family: None,
        thought_level: None,
    });
    match sync.host().open_session(req) {
        Ok(session_id) => {
            state.set_toast(text(state.lang, Key::StatusSessionStarted), false);
            sync.poll(state);
            state.select_confirmed_session(session_id);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
    true
}

/// Create a new session on a remote federated peer.
/// Returns `false` when intercepted by the dirty-buffer confirmation guard.
pub fn create_session_on_peer(
    sync: &mut HostSync,
    state: &mut AppState,
    peer_id: &str,
    workspace_id: String,
) -> bool {
    let role = workspace_role_for(&state.overview, &workspace_id).unwrap_or(Role::L2Interactive);
    if !state.confirm_create_session(&workspace_id, Some(role), Some(peer_id)) {
        return false;
    }
    let profile = resolve_peer_profile(sync.host(), peer_id);
    let req = SessionRequest::new(role, workspace_id, profile);
    match sync.host().open_session_on_peer(peer_id, req) {
        Ok(session_id) => {
            state.set_toast(text(state.lang, Key::StatusSessionStarted), false);
            sync.poll(state);
            state.select_confirmed_session(session_id);
            state.focus = Focus::Composer;
            state.compact_pane = CompactPane::Session;
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
    true
}

/// Retry an exited session from the sidebar.
/// Returns `false` when intercepted by the dirty-buffer confirmation guard.
pub fn retry_exited_session(sync: &mut HostSync, state: &mut AppState, session_id: String) -> bool {
    let Some(session) = state
        .overview
        .sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .cloned()
    else {
        return true;
    };
    if !state.confirm_session_switch(&session_id) {
        return false;
    }
    let profile = match anulus_core::parse_peer_session_id(&session_id) {
        Some((peer_id, _)) => resolve_peer_profile(sync.host(), peer_id),
        None => resolve_default_profile(sync.host()),
    };
    let mut req = SessionRequest::new(session.role, session.workspace, profile);
    req.stack_override.push(StackCandidate {
        engine: session.engine,
        model: session.requested_model,
        model_family: None,
        thought_level: None,
    });
    match sync.host().resume_history_session(&session_id, req) {
        Ok(resumed_id) => {
            state.set_toast(text(state.lang, Key::StatusSessionResumed), false);
            sync.poll(state);
            state.select_confirmed_session(resumed_id);
            state.focus = Focus::Composer;
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
    true
}

pub fn dismiss_exited_session(sync: &mut HostSync, state: &mut AppState, session_id: String) {
    match sync.host().dismiss_exited_session(&session_id) {
        Ok(()) => {
            state.transcripts.remove(&session_id);
            if state.active_session_id.as_deref() == Some(session_id.as_str()) {
                state.active_session_id = None;
            }
            state.set_toast(text(state.lang, Key::StatusSessionRemoved), false);
            sync.poll(state);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn confirm_dispatch(sync: &mut HostSync, state: &mut AppState, job_id: String, allow: bool) {
    match sync.host().confirm_dispatch(&job_id, allow) {
        Ok(value) => {
            if allow
                && let Some(session_id) = value
                    .get("session_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
            {
                state.initial_session_hint = Some(session_id.to_owned());
            }
            sync.poll(state);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn dismiss_receipt(sync: &mut HostSync, state: &mut AppState, receipt_id: String) {
    match sync.host().dismiss_undelivered_receipt(&receipt_id) {
        Ok(()) => {
            state.set_toast(text(state.lang, Key::StatusReceiptHandled), false);
            sync.poll(state);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}
