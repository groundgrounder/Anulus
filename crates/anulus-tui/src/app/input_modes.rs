//! Specialized key handlers for overlays, inspector tree/source editing, and Vim mode.

use super::{
    actions,
    editor_state::SaveOutcome,
    input_prompts, input_rails,
    overlays::{OverlayState, SettingsTab, StatsExportFormat, StatsTab, StatsWindow},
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

pub fn handle_overlay_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match state.overlay.as_ref() {
        Some(OverlayState::QuickJump(_)) => {
            if key.code == KeyCode::Esc {
                state.overlay = None;
                return true;
            }
            match key.code {
                KeyCode::Up => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.move_selection(-1);
                    }
                    true
                }
                KeyCode::Down => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.move_selection(1);
                    }
                    true
                }
                KeyCode::Enter => {
                    settings_actions::activate_quick_jump(sync, state);
                    true
                }
                KeyCode::Backspace => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.backspace();
                    }
                    true
                }
                KeyCode::Char(ch) if !ctrl => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.push_char(ch);
                    }
                    true
                }
                _ => true,
            }
        }
        Some(OverlayState::Stats(_)) => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    state.overlay = None;
                }
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.next();
                        st.scroll = 0;
                    }
                }
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.prev();
                        st.scroll = 0;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_add(1);
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_sub(1);
                    }
                }
                KeyCode::Char('1') => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days7);
                }
                KeyCode::Char('2') => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days15);
                }
                KeyCode::Char('3') => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days30);
                }
                KeyCode::Char('4') => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::All);
                }
                KeyCode::Char('m') | KeyCode::Char('M') => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Markdown);
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Csv);
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Json);
                }
                KeyCode::Char('t') => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = match st.tab {
                            StatsTab::Families => StatsTab::Models,
                            StatsTab::Models => StatsTab::Tools,
                            StatsTab::Tools => StatsTab::Workspaces,
                            StatsTab::Workspaces => StatsTab::Families,
                        };
                    }
                }
                _ => {}
            }
            true
        }
        Some(OverlayState::Settings(_)) => handle_settings_key(sync, state, key),
        None => false,
    }
}

fn handle_settings_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let custom_open = matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_some()
    );
    if custom_open {
        return handle_custom_theme_key(sync, state, key);
    }

    let tab = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.tab,
        _ => return false,
    };

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.overlay = None;
            return true;
        }
        KeyCode::Tab | KeyCode::Char(']') => {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.next();
                s.selected = 0;
            }
            return true;
        }
        KeyCode::BackTab | KeyCode::Char('[') => {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.prev();
                s.selected = 0;
            }
            return true;
        }
        KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            actions::request_edit_config(state);
            return true;
        }
        KeyCode::Char('E') => {
            actions::request_edit_config(state);
            return true;
        }
        _ => {}
    }

    match tab {
        SettingsTab::Appearance => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = s.selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = (s.selected + 1).min(4);
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                let sel = settings_selected(state);
                match sel {
                    0 => settings_actions::cycle_language(sync, state),
                    1 => settings_actions::cycle_theme(sync, state, false),
                    2 => settings_actions::cycle_keymap(sync, state),
                    3 => settings_actions::cycle_graphics_protocol(sync, state),
                    _ => {}
                }
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter | KeyCode::Char(' ') => {
                let sel = settings_selected(state);
                match sel {
                    0 => settings_actions::cycle_language(sync, state),
                    1 => settings_actions::cycle_theme(sync, state, true),
                    2 => settings_actions::cycle_keymap(sync, state),
                    3 => settings_actions::cycle_graphics_protocol(sync, state),
                    4 => settings_actions::open_custom_theme_editor(state),
                    _ => {}
                }
            }
            _ => {}
        },
        SettingsTab::HostSync => match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = s.selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = (s.selected + 1).min(1);
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                match settings_selected(state) {
                    0 => settings_actions::toggle_host_shared(sync, state),
                    1 => settings_actions::toggle_host_close_policy(sync, state),
                    _ => {}
                }
            }
            _ => {}
        },
        SettingsTab::Tools => {
            let count = match &state.overlay {
                Some(OverlayState::Settings(s)) => s.tools.len(),
                _ => 0,
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = s.selected.saturating_sub(1);
                    }
                }
                KeyCode::Down | KeyCode::Char('j') if count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = (s.selected + 1).min(count - 1);
                    }
                }
                KeyCode::Enter | KeyCode::Char('p') | KeyCode::Char('P') => {
                    let target = match &state.overlay {
                        Some(OverlayState::Settings(s)) => s
                            .tools
                            .get(s.selected)
                            .filter(|r| r.configured)
                            .map(|r| r.id.clone()),
                        _ => None,
                    };
                    if let Some(engine_id) = target {
                        settings_actions::trigger_tool_probe(sync, state, engine_id);
                    }
                }
                _ => {}
            }
        }
        SettingsTab::Routing => {
            let profile_count = match &state.overlay {
                Some(OverlayState::Settings(s)) => s.profiles.len(),
                _ => 0,
            };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') if profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = s.routing_profile_idx.saturating_sub(1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') if profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = (s.routing_profile_idx + 1).min(profile_count - 1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        let keys = s.profile_keys();
                        if let Some(key_name) = keys.get(s.routing_profile_idx)
                            && let Some(chain) = s.profiles.get(key_name)
                            && !chain.is_empty()
                        {
                            s.routing_candidate_idx = (s.routing_candidate_idx + 1) % chain.len();
                        }
                    }
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        let keys = s.profile_keys();
                        if let Some(key_name) = keys.get(s.routing_profile_idx)
                            && let Some(chain) = s.profiles.get(key_name)
                            && !chain.is_empty()
                        {
                            s.routing_candidate_idx =
                                (s.routing_candidate_idx + chain.len() - 1) % chain.len();
                        }
                    }
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    settings_actions::promote_selected_candidate(sync, state);
                }
                _ => {}
            }
        }
    }
    true
}

fn handle_custom_theme_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
        settings_actions::save_custom_theme(sync, state);
        return true;
    }
    let Some(OverlayState::Settings(s)) = &mut state.overlay else {
        return false;
    };
    let Some(editor) = s.custom_theme_editor.as_mut() else {
        return false;
    };
    let max_idx = editor.fields.len(); // 0 = inherits, 1..=len = fields
    match key.code {
        KeyCode::Esc => {
            if editor.editing {
                editor.editing = false;
            } else {
                s.custom_theme_editor = None;
            }
        }
        KeyCode::Up => {
            editor.editing = false;
            editor.selected = editor.selected.saturating_sub(1);
        }
        KeyCode::Down => {
            editor.editing = false;
            editor.selected = (editor.selected + 1).min(max_idx);
        }
        KeyCode::Left if editor.selected == 0 => {
            editor.cycle_inherits(false);
        }
        KeyCode::Right if editor.selected == 0 => {
            editor.cycle_inherits(true);
        }
        KeyCode::Enter if editor.selected == 0 => {
            editor.cycle_inherits(true);
        }
        KeyCode::Enter => {
            settings_actions::save_custom_theme(sync, state);
        }
        KeyCode::Backspace if editor.selected > 0 => {
            if let Some((_, val)) = editor.fields.get_mut(editor.selected - 1) {
                val.pop();
            }
        }
        KeyCode::Char(ch)
            if editor.selected > 0 && !ctrl && (ch == '#' || ch.is_ascii_hexdigit()) =>
        {
            editor.editing = true;
            if let Some((_, val)) = editor.fields.get_mut(editor.selected - 1)
                && val.len() < 7
            {
                val.push(ch);
            }
        }
        _ => {}
    }
    true
}

fn settings_selected(state: &AppState) -> usize {
    match &state.overlay {
        Some(OverlayState::Settings(s)) => s.selected,
        _ => 0,
    }
}

pub fn save_inspector_file_outcome(state: &mut AppState) -> Option<SaveOutcome> {
    let outcome = state.inspector.save_editor(false)?;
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

pub fn save_inspector_file(state: &mut AppState) -> bool {
    save_inspector_file_outcome(state).is_some()
}

pub fn toggle_inspector_source_with_toast(state: &mut AppState) -> bool {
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
            state.select_session(id);
            state.focus = Focus::Composer;
        }
        HitAction::RetryExited(id) => actions::retry_exited_session(sync, state, id),
        HitAction::DismissExited(id) => actions::dismiss_exited_session(sync, state, id),
        HitAction::ConfirmDispatch { job_id, allow } => {
            actions::confirm_dispatch(sync, state, job_id, allow);
        }
        HitAction::DismissReceipt(id) => actions::dismiss_receipt(sync, state, id),
        HitAction::ActivateHistory(entry) => actions::activate_history_entry(sync, state, &entry),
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
                form.field_cursor = field;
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
        HitAction::SubmitUserInput(id) => actions::submit_user_input(sync, state, id),
        HitAction::SkipUserInput(id) => actions::skip_user_input(sync, state, id),
        HitAction::WithdrawQueued(id) => actions::withdraw_queued_turn(sync, state, id),
        HitAction::RemovePaste(id) => state.composer.remove_paste(id),
        HitAction::OpenModelPicker => actions::open_model_picker(state),
        HitAction::OpenThoughtPicker => actions::open_thought_picker(state),
        HitAction::OpenPermissionPicker => actions::open_permission_picker(state),
        HitAction::PickItem(index) => input_prompts::apply_picker_choice(sync, state, index),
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
        HitAction::CloseOverlay => state.overlay = None,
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
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.custom_theme_editor = None;
            }
        }
        HitAction::SettingsToggleSharedDaemon => settings_actions::toggle_host_shared(sync, state),
        HitAction::SettingsToggleClosePolicy => {
            settings_actions::toggle_host_close_policy(sync, state);
        }
        HitAction::SettingsProbeTool(engine_id) => {
            settings_actions::trigger_tool_probe(sync, state, engine_id);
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
            state.selected_workspace = Some(ws_id);
            if state.left_tab == LeftTab::History {
                sync.refresh_history(state);
            }
            state.refresh_inspector_root();
        }
    }
}
