//! Specialized key handlers for overlays, inspector tree/source editing, and Vim mode.

use super::{
    actions,
    editor_state::SaveOutcome,
    input_prompts, input_rails, input_settings,
    overlays::{OverlayState, SettingsTab},
    settings_actions,
    state::{
        AppState, CompactPane, DirtyConfirmKind, FieldDraft, Focus, InspectorTab, LeftTab,
        PreviewMode, SourceModeToggleError,
    },
    sync::HostSync,
    vim::VimMode,
};
use crate::{
    i18n::{Key, fmt1, text},
    ui::layout::HitAction,
};
use anulus_core::TuiKeymapMode;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub use input_settings::handle_overlay_key;

pub fn save_inspector_file_outcome_with_force(
    state: &mut AppState,
    force: bool,
) -> Option<SaveOutcome> {
    let outcome = state.inspector.save_editor(force)?;
    match &outcome {
        SaveOutcome::Saved => {
            state.dirty_confirm = None;
            state.set_toast(text(state.lang, Key::StatusFileSaved), false);
        }
        SaveOutcome::Conflict => {
            state.set_toast(text(state.lang, Key::StatusFileConflict), true);
        }
        SaveOutcome::Error(err) => {
            state.set_toast(fmt1(state.lang, Key::StatusActionFailed, err), false);
        }
    }
    Some(outcome)
}

pub fn save_inspector_file_outcome(state: &mut AppState) -> Option<SaveOutcome> {
    save_inspector_file_outcome_with_force(state, false)
}

pub fn save_inspector_file(state: &mut AppState) -> bool {
    save_inspector_file_outcome(state).is_some()
}

pub fn toggle_inspector_source_with_toast(state: &mut AppState) -> bool {
    if state.inspector.is_remote() {
        state.set_toast(text(state.lang, Key::StatusRemoteReadOnly), false);
        return false;
    }
    match state.inspector.try_toggle_source_mode() {
        Ok(_) => true,
        Err(reason) => {
            let key = match reason {
                SourceModeToggleError::NoFile => Key::StatusSourceNoFile,
                SourceModeToggleError::Binary => Key::StatusSourceBinary,
                SourceModeToggleError::Truncated => Key::StatusSourceTruncated,
                SourceModeToggleError::NonUtf8 => Key::StatusSourceNonUtf8,
                SourceModeToggleError::ReadOnly => Key::StatusSourceReadOnly,
                SourceModeToggleError::OutsideWorkspace => Key::StatusSourceOutsideWorkspace,
            };
            state.set_toast(text(state.lang, key), false);
            false
        }
    }
}

pub fn reload_inspector_file_guarded(state: &mut AppState) {
    if state.inspector.selected_file.is_none() {
        return;
    }
    if state.inspector.editor_dirty() && !state.consume_dirty_confirm(&DirtyConfirmKind::ReloadFile)
    {
        state.arm_dirty_confirm(DirtyConfirmKind::ReloadFile);
        state.set_toast(text(state.lang, Key::StatusUnsavedReloadConfirm), false);
        return;
    }
    state.dirty_confirm = None;
    state.inspector.reload_open_file();
    state.set_toast(text(state.lang, Key::StatusFileReloaded), false);
}

fn open_tree_cursor_guarded(state: &mut AppState) {
    let Some(row) = state
        .inspector
        .tree_rows
        .get(state.inspector.tree_cursor)
        .cloned()
    else {
        return;
    };
    if row.is_dir {
        state.inspector.toggle_dir(row.path);
    } else {
        open_tree_file_guarded(state, row.path);
    }
}

fn open_tree_file_guarded(state: &mut AppState, path: std::path::PathBuf) {
    let same_file = state.inspector.selected_file.as_deref() == Some(path.as_path());
    if state.inspector.editor_dirty()
        && !same_file
        && !state.consume_dirty_confirm(&DirtyConfirmKind::OpenFile(path.clone()))
    {
        state.arm_dirty_confirm(DirtyConfirmKind::OpenFile(path));
        state.set_toast(text(state.lang, Key::StatusUnsavedSwitchConfirm), false);
        return;
    }
    if same_file && state.inspector.editor_dirty() {
        state.inspector.tab = InspectorTab::Preview;
        return;
    }
    state.dirty_confirm = None;
    state.inspector.open_file_from_tree(path);
}

pub fn handle_inspector_key(state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    if state.inspector.tab == InspectorTab::Files {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.inspector.move_tree_cursor(-1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.inspector.move_tree_cursor(1);
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                open_tree_cursor_guarded(state);
            }
            KeyCode::Char('r') | KeyCode::F(5) if !ctrl && !alt => {
                state.inspector.rebuild_tree();
                state.set_toast(text(state.lang, Key::StatusTreeRefreshed), false);
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(row) = state
                    .inspector
                    .tree_rows
                    .get(state.inspector.tree_cursor)
                    .cloned()
                {
                    if row.is_dir && row.is_expanded {
                        state.inspector.toggle_dir(row.path);
                    } else if let Some(parent) = row.path.parent()
                        && let Some(parent_idx) = state
                            .inspector
                            .tree_rows
                            .iter()
                            .position(|r| r.is_dir && r.is_expanded && r.path == parent)
                    {
                        state.inspector.tree_cursor = parent_idx;
                    }
                }
            }
            KeyCode::Esc => {
                state.focus = Focus::Composer;
            }
            _ => {}
        }
        return true;
    }

    // Preview tab: Reading vs Source mode.
    if state.inspector.mode == PreviewMode::Reading {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                state.inspector.preview_scroll =
                    state.inspector.preview_scroll.saturating_add(1).min(max_s);
            }
            KeyCode::PageUp => {
                state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(12);
            }
            KeyCode::PageDown => {
                let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                state.inspector.preview_scroll =
                    state.inspector.preview_scroll.saturating_add(12).min(max_s);
            }
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') if !ctrl && !alt => {
                state.inspector.tab = InspectorTab::Files;
            }
            KeyCode::Char('r') | KeyCode::F(5) if !ctrl && !alt => {
                reload_inspector_file_guarded(state);
            }
            KeyCode::Char('e') if !ctrl && !alt && !shift => {
                toggle_inspector_source_with_toast(state);
            }
            KeyCode::Char('o') if !ctrl && !alt && !shift => {
                actions::request_open_editor(state);
            }
            KeyCode::Esc => {
                state.inspector.tab = InspectorTab::Files;
            }
            _ => {}
        }
        return true;
    }

    // Source editing mode.
    if key.code == KeyCode::F(5) && !ctrl && !alt {
        reload_inspector_file_guarded(state);
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('z') | KeyCode::Char('Z')) {
        if let Some(editor) = &mut state.inspector.editor {
            editor.undo();
        }
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
        if let Some(editor) = &mut state.inspector.editor {
            editor.redo();
        }
        return true;
    }
    if state.keymap_mode == TuiKeymapMode::Vim && state.vim.mode == VimMode::Normal {
        return true;
    }
    let Some(editor) = state.inspector.editor.as_mut() else {
        return true;
    };
    match key.code {
        KeyCode::Enter => editor.insert_newline(),
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left => editor.move_left(),
        KeyCode::Right => editor.move_right(),
        KeyCode::Up => editor.move_up(),
        KeyCode::Down => editor.move_down(),
        KeyCode::Home => editor.move_home(),
        KeyCode::End => editor.move_end(),
        KeyCode::Char(ch) if !ctrl && !alt => editor.insert_char(ch),
        _ => {}
    }
    true
}

pub(crate) fn dispatch_hit(sync: &mut HostSync, state: &mut AppState, action: HitAction) {
    match action {
        HitAction::SelectLeftTab(tab) => {
            state.left_tab = tab;
            state.focus = Focus::Sidebar;
            state.sidebar_selected = 0;
            state.sidebar_scroll = 0;
            if tab == LeftTab::History {
                sync.refresh_history(state);
            }
            input_rails::clamp_sidebar_selection(state);
        }
        HitAction::SelectCompactPane(pane) => {
            state.compact_pane = pane;
            state.focus = match pane {
                CompactPane::Workspaces => Focus::Sidebar,
                CompactPane::Session => Focus::Composer,
                CompactPane::Files => Focus::Files,
            };
        }
        HitAction::OpenNewSession => actions::open_new_session_picker(sync, state),
        HitAction::SelectSession(id) => {
            if state.select_session_guarded(id) {
                state.focus = Focus::Composer;
            }
        }
        HitAction::RetryExited(id) => {
            let _ = actions::retry_exited_session(sync, state, id);
        }
        HitAction::DismissExited(id) => actions::dismiss_exited_session(sync, state, id),
        HitAction::ConfirmDispatch { job_id, allow } => {
            actions::confirm_dispatch(sync, state, job_id, allow);
        }
        HitAction::DismissReceipt(id) => actions::dismiss_receipt(sync, state, id),
        HitAction::ActivateHistory(entry) => {
            let _ = actions::activate_history_entry(sync, state, &entry);
        }
        HitAction::CloseHistoryPreview => state.history_preview = None,
        HitAction::ToggleThought { turn, thought } => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.toggle_thought(turn, thought);
            }
        }
        HitAction::DecideApproval { id, decision } => {
            actions::decide_approval(sync, state, id, decision);
        }
        HitAction::SelectInputOption {
            input_id,
            field,
            option,
            multi,
        } => {
            if let Some(transcript) = state.active_transcript_mut()
                && let Some(form) = transcript.pending_user_inputs.get_mut(&input_id)
            {
                form.clear_confirm();
                form.field_cursor = field;
                match form.drafts.get_mut(field) {
                    Some(FieldDraft::SingleSelect {
                        selected,
                        using_other,
                        ..
                    }) => {
                        *selected = Some(option);
                        *using_other = false;
                    }
                    Some(FieldDraft::MultiSelect { selected }) if multi => {
                        if selected.contains(&option) {
                            selected.remove(&option);
                        } else {
                            selected.insert(option);
                        }
                    }
                    Some(FieldDraft::Boolean { value }) => {
                        *value = Some(option == 0);
                    }
                    _ => {}
                }
            }
        }
        HitAction::SelectInputOther { input_id, field } => {
            if let Some(transcript) = state.active_transcript_mut()
                && let Some(form) = transcript.pending_user_inputs.get_mut(&input_id)
            {
                form.clear_confirm();
                form.focus_field(field);
                if let Some(FieldDraft::SingleSelect {
                    selected,
                    using_other,
                    ..
                }) = form.drafts.get_mut(field)
                {
                    *selected = None;
                    *using_other = true;
                }
            }
        }
        HitAction::FocusInputField { input_id, field } => {
            if let Some(transcript) = state.active_transcript_mut()
                && let Some(form) = transcript.pending_user_inputs.get_mut(&input_id)
            {
                form.clear_confirm();
                form.focus_field(field);
            }
        }
        HitAction::SubmitUserInput(id) => actions::submit_user_input(sync, state, id),
        HitAction::SkipUserInput(id) => actions::skip_user_input(sync, state, id),
        HitAction::WithdrawQueued(id) => actions::withdraw_queued_turn(sync, state, id),
        HitAction::RemovePaste(id) => state.composer.remove_paste(id),
        HitAction::OpenModelPicker => actions::open_model_picker(state),
        HitAction::OpenThoughtPicker => actions::open_thought_picker(state),
        HitAction::OpenPermissionPicker => actions::open_permission_picker(state),
        HitAction::PickItem(index) => input_prompts::apply_picker_choice(sync, state, index),
        HitAction::PickRemotePeer(index) => {
            super::federation_state::apply_remote_peer_choice(sync, state, index);
        }
        HitAction::SelectInspectorTab(tab) => {
            state.inspector.tab = tab;
            state.focus = Focus::Files;
        }
        HitAction::ToggleInspectorDir(path) => {
            state.inspector.toggle_dir(path);
            state.focus = Focus::Files;
        }
        HitAction::OpenInspectorFile(path) => {
            open_tree_file_guarded(state, path);
            state.focus = Focus::Files;
        }
        HitAction::OpenPath { path, line } => {
            settings_actions::open_inspector_path(state, path, line);
        }
        HitAction::ToggleInspectorSource => {
            toggle_inspector_source_with_toast(state);
            state.focus = Focus::Files;
        }
        HitAction::OpenExternalEditor => actions::request_open_editor(state),
        HitAction::InspectorBack => {
            state.inspector.tab = InspectorTab::Files;
            state.focus = Focus::Files;
        }
        HitAction::OpenQuickJump => settings_actions::open_quick_jump(sync, state),
        HitAction::OpenStats => settings_actions::open_stats(sync, state),
        HitAction::OpenSettings => {
            settings_actions::open_settings(sync, state, SettingsTab::Appearance);
        }
        HitAction::CloseOverlay => {
            super::input::close_overlay_layer(state);
        }
        HitAction::QuickJumpPick(idx) => {
            if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                qj.selected = idx;
            }
            settings_actions::activate_quick_jump(sync, state);
        }
        HitAction::SelectStatsTab(tab) => {
            if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                st.tab = tab;
                st.scroll = 0;
            }
        }
        HitAction::SelectStatsWindow(window) => {
            settings_actions::set_stats_window(sync, state, window);
        }
        HitAction::ExportStats(format) => settings_actions::export_current_stats(state, format),
        HitAction::SelectSettingsTab(tab) => {
            if tab != SettingsTab::HostSync {
                state.last_pairing = None;
            }
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = tab;
                s.selected = 0;
                s.custom_theme_editor = None;
            }
        }
        HitAction::SettingsToggleLanguage => settings_actions::cycle_language(sync, state),
        HitAction::SettingsCycleTheme => settings_actions::cycle_theme(sync, state, true),
        HitAction::SettingsToggleKeymap => settings_actions::cycle_keymap(sync, state),
        HitAction::SettingsCycleProtocol => settings_actions::cycle_graphics_protocol(sync, state),
        HitAction::SettingsOpenCustomTheme => settings_actions::open_custom_theme_editor(state),
        HitAction::SettingsSaveCustomTheme => settings_actions::save_custom_theme(sync, state),
        HitAction::SettingsCancelCustomTheme => {
            input_settings::request_close_custom_theme_editor(state);
        }
        HitAction::SettingsSelectCustomField(row) => {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay
                && let Some(editor) = s.custom_theme_editor.as_mut()
            {
                editor.select_row(row);
            }
        }
        HitAction::SettingsToggleSharedDaemon => settings_actions::toggle_host_shared(sync, state),
        HitAction::SettingsToggleClosePolicy => {
            settings_actions::toggle_host_close_policy(sync, state);
        }
        HitAction::SettingsStepIdleTimeout(forward) => {
            settings_actions::step_host_idle_timeout(sync, state, forward);
        }
        HitAction::SettingsPairClient => {
            input_settings::pair_new_client(state);
        }
        HitAction::SettingsRevokeClient(client_id) => {
            input_settings::request_revoke_client(state, client_id);
        }
        HitAction::SettingsProbeTool(engine_id) => {
            settings_actions::trigger_tool_probe(sync, state, engine_id);
        }
        HitAction::SettingsSelectCandidate {
            profile_idx,
            candidate_idx,
        } => {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.routing_profile_idx = profile_idx;
                s.routing_candidate_idx = candidate_idx;
            }
        }
        HitAction::SettingsPromoteProfile {
            profile_idx,
            candidate_idx,
        } => {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.routing_profile_idx = profile_idx;
                s.routing_candidate_idx = candidate_idx;
            }
            settings_actions::promote_selected_candidate(sync, state);
        }
        HitAction::SettingsEditConfig => actions::request_edit_config(state),
        HitAction::FocusSidebar => state.focus = Focus::Sidebar,
        HitAction::FocusComposer => state.focus = Focus::Composer,
        HitAction::FocusFiles => state.focus = Focus::Files,
        HitAction::Noop => {}
        HitAction::SelectWorkspace(ws_id) => {
            if state.select_workspace_guarded(ws_id) && state.left_tab == LeftTab::History {
                sync.refresh_history(state);
            }
        }
    }
}
