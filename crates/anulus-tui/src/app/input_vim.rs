//! Vim modal prompt (`:` ex-command / `/` search) and `Normal`-mode key dispatch.

use super::{
    actions,
    editor_state::SaveOutcome,
    input_modes::{
        reload_inspector_file_guarded, save_inspector_file, save_inspector_file_outcome,
        save_inspector_file_outcome_with_force, toggle_inspector_source_with_toast,
    },
    overlays::SettingsTab,
    settings_actions,
    state::{AppState, Focus, InspectorTab, PreviewMode, TurnBlock},
    sync::HostSync,
    vim::{ExCommand, VimMode, parse_ex_command},
};
use crate::i18n::{Key, fmt1, text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub fn handle_vim_prompt_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    if let Some(mut cmd) = state.vim.command_input.take() {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Backspace => {
                if !cmd.is_empty() {
                    cmd.pop();
                    state.vim.command_input = Some(cmd);
                }
            }
            KeyCode::Enter => execute_ex_command(sync, state, &cmd),
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                cmd.push(ch);
                state.vim.command_input = Some(cmd);
            }
            _ => state.vim.command_input = Some(cmd),
        }
        return true;
    }
    if let Some(mut query) = state.vim.search_input.take() {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Backspace => {
                if !query.is_empty() {
                    query.pop();
                    state.vim.search_input = Some(query);
                }
            }
            KeyCode::Enter => {
                if !query.is_empty() {
                    let reset_match = state.vim.last_search.as_deref() != Some(query.as_str());
                    state.vim.last_search = Some(query.clone());
                    if reset_match {
                        state.vim.last_stream_match_row = None;
                    }
                    run_search(state, &query, true);
                }
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                query.push(ch);
                state.vim.search_input = Some(query);
            }
            _ => state.vim.search_input = Some(query),
        }
        return true;
    }
    false
}

fn execute_ex_command(sync: &mut HostSync, state: &mut AppState, raw: &str) {
    match parse_ex_command(raw) {
        Some(ExCommand::Quit) => {
            if raw.trim() == "q!" {
                state.should_quit = true;
            } else {
                actions::request_quit(state);
            }
        }
        Some(ExCommand::Write) => {
            save_inspector_file(state);
        }
        Some(ExCommand::WriteForce) => {
            let _ = save_inspector_file_outcome_with_force(state, true);
        }
        Some(ExCommand::WriteQuit) => {
            if state.inspector.selected_file.is_some()
                && (state.inspector.mode == PreviewMode::Source || state.inspector.editor_dirty())
            {
                if matches!(save_inspector_file_outcome(state), Some(SaveOutcome::Saved)) {
                    state.inspector.mode = PreviewMode::Reading;
                }
            } else {
                actions::request_quit(state);
            }
        }
        Some(ExCommand::WriteQuitForce) => {
            if state.inspector.selected_file.is_some()
                && (state.inspector.mode == PreviewMode::Source || state.inspector.editor_dirty())
            {
                if matches!(
                    save_inspector_file_outcome_with_force(state, true),
                    Some(SaveOutcome::Saved)
                ) {
                    state.inspector.mode = PreviewMode::Reading;
                }
            } else {
                state.should_quit = true;
            }
        }
        Some(ExCommand::Editor) => actions::request_open_editor(state),
        Some(ExCommand::Settings) => {
            settings_actions::open_settings(sync, state, SettingsTab::Appearance);
        }
        Some(ExCommand::Stats) => settings_actions::open_stats(sync, state),
        Some(ExCommand::Jump) => settings_actions::open_quick_jump(sync, state),
        None => {
            if !raw.trim().is_empty() {
                state.set_toast(fmt1(state.lang, Key::StatusActionFailed, raw.trim()), false);
            }
        }
    }
}

pub fn handle_vim_normal_key(_sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let in_reading_preview = state.focus == Focus::Files
        && state.inspector.tab == InspectorTab::Preview
        && state.inspector.mode == PreviewMode::Reading;
    let editing_source = state.focus == Focus::Files
        && state.inspector.tab == InspectorTab::Preview
        && state.inspector.mode == PreviewMode::Source
        && state.inspector.editor.is_some();

    if ctrl {
        let view_rows = state.viewport_rows.saturating_sub(6).max(1) as usize;
        match key.code {
            KeyCode::Char('d') | KeyCode::Char('D') => {
                if shift {
                    actions::request_quit(state);
                    return true;
                }
                if editing_source {
                    if let Some(ed) = &mut state.inspector.editor {
                        let target_col = super::editor_state::SourceEditorState::cursor_display_col(
                            &ed.lines[ed.cursor_line],
                            ed.cursor_col,
                        );
                        let max_line = ed.lines.len().saturating_sub(1);
                        ed.cursor_line = ed.cursor_line.saturating_add(12).min(max_line);
                        ed.cursor_col =
                            super::editor_state::SourceEditorState::grapheme_col_for_display_col(
                                &ed.lines[ed.cursor_line],
                                target_col,
                            );
                        ed.scroll_y = ed.scroll_y.saturating_add(12).min(max_line);
                        ed.ensure_cursor_visible(view_rows);
                    }
                    return true;
                }
                if state.focus == Focus::Files && state.inspector.tab == InspectorTab::Preview {
                    let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                    state.inspector.preview_scroll =
                        state.inspector.preview_scroll.saturating_add(12).min(max_s);
                    return true;
                }
                if let Some(tr) = state.active_transcript_mut()
                    && !tr.turns.is_empty()
                {
                    tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_sub(12);
                    return true;
                }
                actions::request_quit(state);
                return true;
            }
            KeyCode::Char('u') | KeyCode::Char('U') => {
                if editing_source {
                    if let Some(ed) = &mut state.inspector.editor {
                        let target_col = super::editor_state::SourceEditorState::cursor_display_col(
                            &ed.lines[ed.cursor_line],
                            ed.cursor_col,
                        );
                        ed.cursor_line = ed.cursor_line.saturating_sub(12);
                        ed.cursor_col =
                            super::editor_state::SourceEditorState::grapheme_col_for_display_col(
                                &ed.lines[ed.cursor_line],
                                target_col,
                            );
                        ed.scroll_y = ed.scroll_y.saturating_sub(12);
                        ed.ensure_cursor_visible(view_rows);
                    }
                } else if state.focus == Focus::Files
                    && state.inspector.tab == InspectorTab::Preview
                {
                    state.inspector.preview_scroll =
                        state.inspector.preview_scroll.saturating_sub(12);
                } else if let Some(tr) = state.active_transcript_mut() {
                    tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_add(12);
                }
                return true;
            }
            KeyCode::Char('r') | KeyCode::Char('R') if editing_source => {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.redo();
                }
                return true;
            }
            _ => return true,
        }
    }

    if in_reading_preview {
        return handle_vim_reading_preview_key(state, key, alt, shift);
    }

    if state.vim.pending_g {
        state.vim.pending_g = false;
        if key.code == KeyCode::Char('g') {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.cursor_line = 0;
                    ed.cursor_col = 0;
                    ed.scroll_y = 0;
                }
            } else if state.focus == Focus::Files && state.inspector.tab == InspectorTab::Preview {
                state.inspector.preview_scroll = 0;
            } else if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = usize::MAX / 2;
            }
            return true;
        }
    }

    if state.vim.pending_d {
        state.vim.pending_d = false;
        if key.code == KeyCode::Char('d') {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.delete_line();
                }
            } else if !state.is_composer_disabled() {
                state.composer.delete_line();
            }
            return true;
        }
    }

    match key.code {
        KeyCode::Char(':') => {
            state.vim.command_input = Some(String::new());
            true
        }
        KeyCode::Char('/') => {
            state.vim.search_input = Some(String::new());
            true
        }
        KeyCode::Char('n') => {
            if let Some(q) = state.vim.last_search.clone() {
                run_search(state, &q, true);
            }
            true
        }
        KeyCode::Char('N') => {
            if let Some(q) = state.vim.last_search.clone() {
                run_search(state, &q, false);
            }
            true
        }
        KeyCode::Char('g') => {
            state.vim.pending_g = true;
            true
        }
        KeyCode::Char('G') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.cursor_line = ed.lines.len().saturating_sub(1);
                    ed.cursor_col = 0;
                }
            } else if state.focus == Focus::Files && state.inspector.tab == InspectorTab::Preview {
                state.inspector.preview_scroll =
                    state.inspector.preview_lines.len().saturating_sub(1);
            } else if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = 0;
            }
            true
        }
        KeyCode::Char('d') => {
            state.vim.pending_d = true;
            true
        }
        KeyCode::Char('i') => {
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('a') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_right();
                }
            } else {
                state.composer.move_right();
            }
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('I') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_home();
                }
            } else {
                state.composer.move_home();
            }
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('A') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_end();
                }
            } else {
                state.composer.move_end();
            }
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('o') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_end();
                    ed.insert_newline();
                }
            } else if !state.is_composer_disabled() {
                state.composer.move_end();
                state.composer.insert_newline();
            }
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('O') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_home();
                    ed.insert_newline();
                    ed.move_up();
                }
            } else if !state.is_composer_disabled() {
                state.composer.move_home();
                state.composer.insert_newline();
                state.composer.move_up();
            }
            state.vim.mode = VimMode::Insert;
            true
        }
        KeyCode::Char('h') | KeyCode::Left => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_left();
                }
            } else {
                state.composer.move_left();
            }
            true
        }
        KeyCode::Char('l') | KeyCode::Right => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_right();
                }
            } else {
                state.composer.move_right();
            }
            true
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_down();
                }
            } else if state.focus == Focus::Files && state.inspector.tab == InspectorTab::Preview {
                let max_s = state.inspector.preview_lines.len().saturating_sub(1);
                state.inspector.preview_scroll =
                    state.inspector.preview_scroll.saturating_add(1).min(max_s);
            } else if state.composer.text.contains('\n') {
                state.composer.move_down();
            } else if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_sub(1);
            }
            true
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_up();
                }
            } else if state.focus == Focus::Files && state.inspector.tab == InspectorTab::Preview {
                state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(1);
            } else if state.composer.text.contains('\n') {
                state.composer.move_up();
            } else if let Some(tr) = state.active_transcript_mut() {
                tr.scroll_from_bottom = tr.scroll_from_bottom.saturating_add(1);
            }
            true
        }
        KeyCode::Char('0') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_home();
                }
            } else {
                state.composer.move_home();
            }
            true
        }
        KeyCode::Char('$') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_end();
                }
            } else {
                state.composer.move_end();
            }
            true
        }
        KeyCode::Char('w') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_word_forward();
                }
            } else {
                state.composer.move_word_forward();
            }
            true
        }
        KeyCode::Char('b') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.move_word_backward();
                }
            } else {
                state.composer.move_word_backward();
            }
            true
        }
        KeyCode::Char('x') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.delete();
                }
            } else if !state.is_composer_disabled() {
                state.composer.delete();
            }
            true
        }
        KeyCode::Char('u') => {
            if editing_source {
                if let Some(ed) = &mut state.inspector.editor {
                    ed.undo();
                }
            } else {
                state.composer.undo();
            }
            true
        }
        KeyCode::Esc => {
            if state.history_preview.is_some() {
                state.history_preview = None;
            }
            true
        }
        _ => true,
    }
}

fn handle_vim_reading_preview_key(
    state: &mut AppState,
    key: KeyEvent,
    alt: bool,
    shift: bool,
) -> bool {
    if state.vim.pending_g {
        state.vim.pending_g = false;
        if key.code == KeyCode::Char('g') {
            state.inspector.preview_scroll = 0;
            return true;
        }
    }
    state.vim.pending_d = false;
    let max_s = state.inspector.preview_lines.len().saturating_sub(1);
    match key.code {
        KeyCode::Char(':') => {
            state.vim.command_input = Some(String::new());
        }
        KeyCode::Char('/') => {
            state.vim.search_input = Some(String::new());
        }
        KeyCode::Char('n') => {
            if let Some(q) = state.vim.last_search.clone() {
                run_search(state, &q, true);
            }
        }
        KeyCode::Char('N') => {
            if let Some(q) = state.vim.last_search.clone() {
                run_search(state, &q, false);
            }
        }
        KeyCode::Char('g') => {
            state.vim.pending_g = true;
        }
        KeyCode::Char('G') => {
            state.inspector.preview_scroll = max_s;
        }
        KeyCode::Char('j') | KeyCode::Down => {
            state.inspector.preview_scroll =
                state.inspector.preview_scroll.saturating_add(1).min(max_s);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(1);
        }
        KeyCode::PageDown => {
            state.inspector.preview_scroll =
                state.inspector.preview_scroll.saturating_add(12).min(max_s);
        }
        KeyCode::PageUp => {
            state.inspector.preview_scroll = state.inspector.preview_scroll.saturating_sub(12);
        }
        KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') if !alt => {
            state.inspector.tab = InspectorTab::Files;
        }
        KeyCode::Char('r') | KeyCode::F(5) if !alt => {
            reload_inspector_file_guarded(state);
        }
        KeyCode::Char('e') if !alt && !shift => {
            toggle_inspector_source_with_toast(state);
        }
        KeyCode::Char('o') if !alt && !shift => {
            actions::request_open_editor(state);
        }
        _ => {}
    }
    true
}

fn run_search(state: &mut AppState, query: &str, forward: bool) {
    if state.focus == Focus::Files
        && state.inspector.tab == InspectorTab::Preview
        && state.inspector.selected_file.is_some()
    {
        if state.inspector.search_preview(query, forward).is_none() {
            state.set_toast(text(state.lang, Key::StatusSearchNotFound), false);
        }
        return;
    }
    let needle = query.to_lowercase();
    if let Some(tr) = state.active_transcript_mut() {
        for turn in &mut tr.turns {
            if let TurnBlock::Assistant { thoughts, .. } = turn {
                for thought in thoughts {
                    if !thought.expanded && thought.text.to_lowercase().contains(&needle) {
                        thought.expanded = true;
                    }
                }
            }
        }
    }
    let (matches, total, view_h) = crate::ui::stream::stream_match_rows(state, query);
    if matches.is_empty() {
        state.vim.last_stream_match_row = None;
        state.set_toast(text(state.lang, Key::StatusSearchNotFound), false);
        return;
    }
    let chosen_row = match state.vim.last_stream_match_row {
        Some(prev) if forward => matches
            .iter()
            .copied()
            .find(|&row| row > prev)
            .unwrap_or(matches[0]),
        Some(prev) => matches
            .iter()
            .rev()
            .copied()
            .find(|&row| row < prev)
            .unwrap_or(matches[matches.len() - 1]),
        None if forward => matches[0],
        None => matches[matches.len() - 1],
    };
    state.vim.last_stream_match_row = Some(chosen_row);
    let max_scroll = total.saturating_sub(view_h);
    let target_end = chosen_row
        .saturating_add(view_h / 2)
        .saturating_add(1)
        .min(total);
    let scroll = total.saturating_sub(target_end).min(max_scroll);
    if let Some(tr) = state.active_transcript_mut() {
        tr.scroll_from_bottom = scroll;
    }
}
