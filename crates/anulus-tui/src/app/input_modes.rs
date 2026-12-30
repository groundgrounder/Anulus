//! Specialized key handlers for overlays, inspector tree/source editing, and Vim mode.

use super::{
    actions,
    editor_state::SaveOutcome,
    overlays::{OverlayState, SettingsTab, StatsExportFormat, StatsTab, StatsWindow},
    settings_actions,
    state::{AppState, Focus, InspectorTab, PreviewMode},
    sync::HostSync,
    vim::VimMode,
};
use crate::i18n::{Key, fmt1, text};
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

pub fn save_inspector_file(state: &mut AppState) -> bool {
    match state.inspector.save_editor(false) {
        Some(SaveOutcome::Saved) => {
            state.set_toast(text(state.lang, Key::StatusFileSaved), false);
            true
        }
        Some(SaveOutcome::Conflict) => {
            state.set_toast(text(state.lang, Key::StatusFileConflict), true);
            true
        }
        Some(SaveOutcome::Error(err)) => {
            state.set_toast(fmt1(state.lang, Key::StatusActionFailed, &err), false);
            true
        }
        None => false,
    }
}

pub fn handle_inspector_key(state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    if state.inspector.tab == InspectorTab::Files {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.inspector.move_tree_cursor(-1);
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                state.inspector.move_tree_cursor(1);
                return true;
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                return state.inspector.activate_tree_cursor();
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(row) = state
                    .inspector
                    .tree_rows
                    .get(state.inspector.tree_cursor)
                    .cloned()
                    && row.is_dir
                    && row.is_expanded
                {
                    state.inspector.toggle_dir(row.path);
                    return true;
                }
                return false;
            }
            KeyCode::Esc => {
                state.focus = Focus::Composer;
                return true;
            }
            _ => return false,
        }
    }

    // Preview tab: Reading vs Source mode.
    if state.inspector.mode == PreviewMode::Reading {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(1);
                return true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                state.inspector.preview_scroll =
                    state.inspector.preview_scroll.saturating_add(1).min(max_s);
                return true;
            }
            KeyCode::PageUp => {
                state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(12);
                return true;
            }
            KeyCode::PageDown => {
                let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                state.inspector.preview_scroll =
                    state.inspector.preview_scroll.saturating_add(12).min(max_s);
                return true;
            }
            KeyCode::Esc => {
                state.focus = Focus::Composer;
                return true;
            }
            _ => return false,
        }
    }

    // Source editing mode.
    if ctrl && matches!(key.code, KeyCode::Char('z') | KeyCode::Char('Z')) {
        if let Some(editor) = &mut state.inspector.editor {
            return editor.undo();
        }
        return false;
    }
    if ctrl && matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
        if let Some(editor) = &mut state.inspector.editor {
            return editor.redo();
        }
        return false;
    }
    if state.keymap_mode == TuiKeymapMode::Vim && state.vim.mode == VimMode::Normal {
        return false;
    }
    let Some(editor) = state.inspector.editor.as_mut() else {
        return false;
    };
    match key.code {
        KeyCode::Enter => {
            editor.insert_newline();
            true
        }
        KeyCode::Backspace => {
            editor.backspace();
            true
        }
        KeyCode::Delete => {
            editor.delete();
            true
        }
        KeyCode::Left => {
            editor.move_left();
            true
        }
        KeyCode::Right => {
            editor.move_right();
            true
        }
        KeyCode::Up => {
            editor.move_up();
            true
        }
        KeyCode::Down => {
            editor.move_down();
            true
        }
        KeyCode::Home => {
            editor.move_home();
            true
        }
        KeyCode::End => {
            editor.move_end();
            true
        }
        KeyCode::Char(ch) if !ctrl && !alt => {
            editor.insert_char(ch);
            true
        }
        _ => false,
    }
}
