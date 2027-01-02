//! Top-level keyboard, bracketed-paste, and mouse dispatch with strict pane focus isolation.

use super::{
    actions, input_modes, input_prompts, input_rails, input_settings, input_vim, settings_actions,
    state::{
        AppState, CompactPane, Focus, InspectorTab, OverlayState, PreviewMode, SettingsTab, VimMode,
    },
    sync::HostSync,
};
use crate::{
    i18n::{Key, text},
    ui::layout::{Breakpoint, HitMap, HitPane},
};
use anulus_core::{TuiKeymapMode, agent::SessionState};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use std::time::{Duration, Instant};

const ESC_CANCEL_ARM_WINDOW: Duration = Duration::from_millis(1500);

fn is_turn_running(state: &AppState) -> bool {
    if state.has_read_only_preview() {
        return false;
    }
    state
        .active_transcript()
        .is_some_and(|t| t.active_turn.is_some())
        || state.active_session().is_some_and(|s| {
            s.protocol.active_turn.is_some() || s.protocol.state == SessionState::Running
        })
}

fn focus_order(state: &AppState) -> Vec<Focus> {
    let bp = Breakpoint::for_width(state.viewport_cols);
    let mut order = Vec::with_capacity(4);
    order.push(Focus::Composer);
    if bp == Breakpoint::Compact || state.left_visible {
        order.push(Focus::Sidebar);
    }
    order.push(Focus::Stream);
    if bp == Breakpoint::Compact || state.right_visible {
        order.push(Focus::Files);
    }
    order
}

fn apply_focus(state: &mut AppState, target: Focus) {
    let bp = Breakpoint::for_width(state.viewport_cols);
    state.focus = target;
    match target {
        Focus::Sidebar => {
            state.compact_pane = CompactPane::Workspaces;
            if bp == Breakpoint::Dual {
                state.dual_show_right = false;
            }
        }
        Focus::Composer | Focus::Stream => {
            state.compact_pane = CompactPane::Session;
        }
        Focus::Files => {
            state.compact_pane = CompactPane::Files;
            if bp == Breakpoint::Dual {
                state.dual_show_right = true;
            }
        }
    }
}

fn cycle_focus(state: &mut AppState, forward: bool) {
    let order = focus_order(state);
    if order.is_empty() {
        return;
    }
    let next = match order.iter().position(|f| *f == state.focus) {
        Some(idx) if forward => order[(idx + 1) % order.len()],
        Some(idx) => order[(idx + order.len() - 1) % order.len()],
        None => order[0],
    };
    apply_focus(state, next);
}

pub(super) fn close_overlay_layer(state: &mut AppState) {
    if matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_some()
    ) {
        input_settings::request_close_custom_theme_editor(state);
        return;
    }
    state.last_pairing = None;
    state.overlay = None;
}

fn handle_ctrl_c(sync: &mut HostSync, state: &mut AppState) -> bool {
    state.cancel_armed_until = None;
    if state.overlay.is_some() {
        close_overlay_layer(state);
    } else if state.vim.command_input.is_some() || state.vim.search_input.is_some() {
        state.vim.command_input = None;
        state.vim.search_input = None;
    } else if state.picker.is_some() {
        state.picker = None;
    } else if state.remote_peer_picker.is_some() {
        state.remote_peer_picker = None;
    } else if state.has_read_only_preview() {
        state.history_preview = None;
    } else if is_turn_running(state) {
        actions::cancel_turn(sync, state);
    } else if state.focus == Focus::Composer && !state.composer.is_empty() {
        state.composer.clear();
    } else {
        state.set_toast(text(state.lang, Key::StatusDetachHint), false);
    }
    true
}

fn handle_escape(sync: &HostSync, state: &mut AppState) -> bool {
    state.vim.clear_pending();

    // Layer 4: peel right inspector modes before returning focus to Composer.
    if state.focus == Focus::Files {
        if state.inspector.tab == InspectorTab::Preview
            && state.inspector.mode == PreviewMode::Source
        {
            if !state.inspector.toggle_source_mode() {
                state.inspector.mode = PreviewMode::Reading;
            }
            return true;
        }
        if state.inspector.tab == InspectorTab::Preview {
            state.inspector.tab = InspectorTab::Files;
            return true;
        }
        state.focus = Focus::Composer;
        state.compact_pane = CompactPane::Session;
        return true;
    }

    // Layer 5: exit rail focus back to Composer.
    if matches!(state.focus, Focus::Sidebar | Focus::Stream) {
        state.focus = Focus::Composer;
        state.compact_pane = CompactPane::Session;
        return true;
    }

    // Layer 6: close read-only history preview.
    if state.history_preview.is_some() {
        state.history_preview = None;
        return true;
    }

    // Layer 7: dismiss blank-optional confirmation warning on user input form.
    if input_prompts::clear_confirm_blank_optional(state) {
        return true;
    }

    // Layer 8: double-Esc guard before stopping a running turn from Composer.
    if is_turn_running(state) {
        let now = Instant::now();
        if state
            .cancel_armed_until
            .is_some_and(|deadline| now < deadline)
        {
            state.cancel_armed_until = None;
            actions::cancel_turn(sync, state);
        } else {
            state.cancel_armed_until = Some(now + ESC_CANCEL_ARM_WINDOW);
            state.set_toast(text(state.lang, Key::StatusCancelArmed), false);
        }
        return true;
    }

    false
}

fn handle_vim_window_prefix(state: &mut AppState, key: KeyEvent) -> bool {
    state.vim.pending_w = false;
    match key.code {
        KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Left => {
            state.left_visible = true;
            state.dual_show_right = false;
            state.compact_pane = CompactPane::Workspaces;
            state.focus = Focus::Sidebar;
        }
        KeyCode::Char('j') | KeyCode::Char('J') | KeyCode::Down => {
            state.compact_pane = CompactPane::Session;
            state.focus = Focus::Composer;
        }
        KeyCode::Char('k') | KeyCode::Char('K') | KeyCode::Up => {
            state.compact_pane = CompactPane::Session;
            state.focus = Focus::Stream;
        }
        KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Right => {
            state.right_visible = true;
            state.dual_show_right = true;
            state.compact_pane = CompactPane::Files;
            state.focus = Focus::Files;
        }
        KeyCode::Char('w') | KeyCode::Char('W') => {
            cycle_focus(state, true);
        }
        _ => {}
    }
    true
}

pub fn handle_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    if key.kind == KeyEventKind::Release {
        return false;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let pure_ctrl = ctrl && !alt && !shift;

    // Any non-Esc key disarms double-Esc turn cancellation.
    if key.code != KeyCode::Esc && state.cancel_armed_until.take().is_some() {
        let armed_msg = text(state.lang, Key::StatusCancelArmed);
        if state
            .toast
            .as_ref()
            .is_some_and(|(msg, _)| msg == armed_msg)
        {
            state.toast = None;
        }
    }

    // Ctrl+C single-key layered close / immediate turn stop / clear draft / detach hint (CapsLock safe).
    if ctrl && !alt && matches!(key.code, KeyCode::Char('c' | 'C')) {
        return handle_ctrl_c(sync, state);
    }

    // Layer 1: top-level overlay intercepts all keys when open.
    if state.overlay.is_some() {
        return input_modes::handle_overlay_key(sync, state, key);
    }

    // Layer 2a: active Vim command (`:`) or search (`/`) prompt line.
    if state.vim.command_input.is_some() || state.vim.search_input.is_some() {
        return input_vim::handle_vim_prompt_key(sync, state, key);
    }

    // Global overlay shortcuts.
    if ctrl && matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P')) {
        state.remote_peer_picker = None;
        settings_actions::open_quick_jump(sync, state);
        return true;
    }
    if (ctrl && key.code == KeyCode::Char(',')) || key.code == KeyCode::F(3) {
        state.remote_peer_picker = None;
        settings_actions::open_settings(sync, state, SettingsTab::Appearance);
        return true;
    }
    if key.code == KeyCode::F(2) {
        state.remote_peer_picker = None;
        settings_actions::open_stats(sync, state);
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('o' | 'O' | 'm' | 'M')) {
        state.remote_peer_picker = None;
        actions::open_model_picker(state);
        return true;
    }

    // Global detach shortcut in Default mode (Vim handles Ctrl+D scrolling in Normal mode).
    if ctrl
        && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D'))
        && (state.keymap_mode == TuiKeymapMode::Default || state.vim.mode == VimMode::Insert)
    {
        actions::request_quit(state);
        return true;
    }

    // Inspector source editor / external editor shortcuts.
    if ctrl && matches!(key.code, KeyCode::Char('g') | KeyCode::Char('G')) {
        actions::request_open_editor(state);
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('e') | KeyCode::Char('E')) {
        if input_modes::toggle_inspector_source_with_toast(state) {
            state.right_visible = true;
            state.dual_show_right = true;
            state.compact_pane = CompactPane::Files;
            state.focus = Focus::Files;
        }
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
        if state.inspector.is_remote() && state.focus == Focus::Files {
            state.set_toast(text(state.lang, Key::StatusRemoteReadOnly), false);
            return true;
        }
        if state.inspector.mode == PreviewMode::Source || state.inspector.editor_dirty() {
            return input_modes::save_inspector_file(state);
        }
    }

    // Pane visibility toggles and direct focus jumps.
    if (ctrl && matches!(key.code, KeyCode::Char('b' | 'B'))) || key.code == KeyCode::F(4) {
        match Breakpoint::for_width(state.viewport_cols) {
            Breakpoint::Wide => {
                state.left_visible = !state.left_visible;
                if !state.left_visible && state.focus == Focus::Sidebar {
                    state.focus = Focus::Composer;
                }
            }
            Breakpoint::Dual => {
                if state.dual_show_right {
                    state.dual_show_right = false;
                    state.left_visible = true;
                } else {
                    state.left_visible = !state.left_visible;
                    if !state.left_visible && state.focus == Focus::Sidebar {
                        state.focus = Focus::Composer;
                    }
                }
            }
            Breakpoint::Compact => {
                if state.compact_pane == CompactPane::Workspaces {
                    state.compact_pane = CompactPane::Session;
                    state.focus = Focus::Composer;
                } else {
                    state.left_visible = true;
                    state.compact_pane = CompactPane::Workspaces;
                    state.focus = Focus::Sidebar;
                }
            }
        }
        return true;
    }
    if ctrl && key.code == KeyCode::Char('\\') {
        match Breakpoint::for_width(state.viewport_cols) {
            Breakpoint::Wide => {
                state.right_visible = !state.right_visible;
                if !state.right_visible && state.focus == Focus::Files {
                    state.focus = Focus::Composer;
                }
            }
            Breakpoint::Dual => {
                let next = !state.dual_show_right;
                state.dual_show_right = next;
                if next {
                    state.right_visible = true;
                } else if state.focus == Focus::Files {
                    state.focus = Focus::Composer;
                }
            }
            Breakpoint::Compact => {
                if state.compact_pane == CompactPane::Files {
                    state.compact_pane = CompactPane::Session;
                    state.focus = Focus::Composer;
                } else {
                    state.right_visible = true;
                    state.compact_pane = CompactPane::Files;
                    state.focus = Focus::Files;
                }
            }
        }
        return true;
    }
    if alt {
        match key.code {
            KeyCode::Char('1') => {
                state.compact_pane = CompactPane::Workspaces;
                state.left_visible = true;
                state.dual_show_right = false;
                state.focus = Focus::Sidebar;
                return true;
            }
            KeyCode::Char('2') => {
                state.compact_pane = CompactPane::Session;
                state.focus = Focus::Composer;
                return true;
            }
            KeyCode::Char('3') => {
                state.compact_pane = CompactPane::Files;
                state.right_visible = true;
                state.dual_show_right = true;
                state.focus = Focus::Files;
                return true;
            }
            KeyCode::Char('4') => {
                state.compact_pane = CompactPane::Session;
                state.focus = Focus::Stream;
                return true;
            }
            KeyCode::Enter
                if state.focus == Focus::Composer
                    && !state.is_composer_disabled()
                    && state.picker.is_none() =>
            {
                state.composer.insert_newline();
                return true;
            }
            _ => {}
        }
    }

    // Layer 2b: active upward inline picker intercepts navigation keys.
    if state.picker.is_some() {
        return input_prompts::handle_picker_key(sync, state, key);
    }
    if state.remote_peer_picker.is_some() {
        return super::federation_state::handle_remote_peer_picker_key(sync, state, key);
    }

    // Global F6 pane cycle when no overlay/picker/prompt is open.
    if key.code == KeyCode::F(6) && !ctrl && !alt && !shift {
        cycle_focus(state, true);
        return true;
    }

    // Layer 3: exit Vim Insert mode back to Normal before lower Esc layers.
    if state.keymap_mode == TuiKeymapMode::Vim
        && state.vim.mode == VimMode::Insert
        && key.code == KeyCode::Esc
    {
        state.vim.mode = VimMode::Normal;
        state.vim.clear_pending();
        return true;
    }

    // Layers 4-8: unified Esc peeling shared by Default and Vim Normal modes.
    if key.code == KeyCode::Esc {
        return handle_escape(sync, state);
    }

    // Vim Normal `Ctrl+W` window prefix works across all panes.
    if state.keymap_mode == TuiKeymapMode::Vim && state.vim.mode == VimMode::Normal {
        if state.vim.pending_w {
            return handle_vim_window_prefix(state, key);
        }
        if ctrl && !alt && matches!(key.code, KeyCode::Char('w') | KeyCode::Char('W')) {
            state.vim.pending_w = true;
            return true;
        }
    }

    let in_source_edit = state.focus == Focus::Files
        && state.inspector.tab == InspectorTab::Preview
        && state.inspector.mode == PreviewMode::Source;

    // Vim Normal `:` ex-command entry works across all four panes (including Sidebar/Stream/Files tree).
    if state.keymap_mode == TuiKeymapMode::Vim
        && state.vim.mode == VimMode::Normal
        && !ctrl
        && !alt
        && key.code == KeyCode::Char(':')
    {
        state.vim.command_input = Some(String::new());
        return true;
    }

    // Compact pane switching via plain `1`/`2`/`3` outside text-input focus (safe when WM steals Alt).
    if Breakpoint::for_width(state.viewport_cols) == Breakpoint::Compact
        && state.focus != Focus::Composer
        && !in_source_edit
        && !ctrl
        && !alt
        && !shift
    {
        match key.code {
            KeyCode::Char('1') => {
                state.left_visible = true;
                apply_focus(state, Focus::Sidebar);
                return true;
            }
            KeyCode::Char('2') => {
                apply_focus(state, Focus::Composer);
                return true;
            }
            KeyCode::Char('3') => {
                state.right_visible = true;
                apply_focus(state, Focus::Files);
                return true;
            }
            _ => {}
        }
    }
    let is_plain_tab = key.code == KeyCode::Tab && !shift && !ctrl && !alt;
    let is_backtab = key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && shift);

    // Tab / Shift+Tab cross-pane switching.
    if state.focus != Focus::Composer && !in_source_edit {
        if is_plain_tab {
            cycle_focus(state, true);
            return true;
        }
        if is_backtab {
            cycle_focus(state, false);
            return true;
        }
    } else if state.focus == Focus::Composer
        && !input_prompts::has_pending_user_input(state)
        && state.composer.is_empty()
        && is_plain_tab
    {
        cycle_focus(state, true);
        return true;
    }

    // Unmodified `i` in non-Source non-Composer panes jumps straight into Composer input.
    if state.focus != Focus::Composer
        && !in_source_edit
        && key.code == KeyCode::Char('i')
        && !ctrl
        && !alt
        && !shift
    {
        state.focus = Focus::Composer;
        state.compact_pane = CompactPane::Session;
        if state.keymap_mode == TuiKeymapMode::Vim {
            state.vim.mode = VimMode::Insert;
            state.vim.clear_pending();
        }
        return true;
    }

    // Toggle latest thought block with Ctrl+T in Composer or Stream.
    if pure_ctrl
        && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
        && matches!(state.focus, Focus::Composer | Focus::Stream)
    {
        actions::toggle_latest_thought(state);
        return true;
    }

    // Pending approval quick keys work across panes (except Source editor and Sidebar dispatch row).
    let on_pending_dispatch = state.focus == Focus::Sidebar
        && matches!(
            input_rails::selected_sidebar_item(state),
            Some(input_rails::SidebarItem::PendingDispatch { .. })
        );
    let allow_global_approval = !(in_source_edit || on_pending_dispatch);
    if allow_global_approval
        && state.focus != Focus::Composer
        && !matches!(key.code, KeyCode::Left | KeyCode::Right | KeyCode::Enter)
        && input_prompts::handle_approval_key(sync, state, key)
    {
        return true;
    }

    // Strict focus dispatch: non-Composer panes always consume every key (zero leak).
    match state.focus {
        Focus::Sidebar => return input_rails::handle_sidebar_key(sync, state, key),
        Focus::Stream => return input_rails::handle_stream_key(sync, state, key),
        Focus::Files => {
            if state.keymap_mode == TuiKeymapMode::Vim
                && state.vim.mode == VimMode::Normal
                && state.inspector.tab == InspectorTab::Preview
            {
                return input_vim::handle_vim_normal_key(sync, state, key);
            }
            return input_modes::handle_inspector_key(state, key);
        }
        Focus::Composer => {}
    }

    // Composer Shift+Tab cycles thought level when no multi-question form is active.
    if is_backtab && !input_prompts::has_pending_user_input(state) {
        actions::cycle_thought_level(sync, state);
        return true;
    }

    // Pending approval quick keys & arrows take precedence over Vim Normal when composer is empty.
    if input_prompts::handle_approval_key(sync, state, key) {
        return true;
    }

    // Active multi-question user input prompt takes precedence over Vim Normal and composer.
    if state.history_preview.is_none() && input_prompts::has_pending_user_input(state) {
        return input_prompts::handle_user_input_key(sync, state, key);
    }

    // Vim modal handling inside Composer.
    if state.keymap_mode == TuiKeymapMode::Vim && state.vim.mode == VimMode::Normal {
        return input_vim::handle_vim_normal_key(sync, state, key);
    }

    // `q` in empty composer detaches cleanly.
    if key.code == KeyCode::Char('q') && !ctrl && !alt && state.composer.is_empty() {
        actions::request_quit(state);
        return true;
    }

    // Stream scrolling via PageUp / PageDown while focused on Composer.
    match key.code {
        KeyCode::PageUp => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.scroll_from_bottom = transcript.scroll_from_bottom.saturating_add(10);
            }
            return true;
        }
        KeyCode::PageDown => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.scroll_from_bottom = transcript.scroll_from_bottom.saturating_sub(10);
            }
            return true;
        }
        _ => {}
    }

    if state.is_composer_disabled() {
        return false;
    }

    // Composer editing & submission.
    if pure_ctrl && matches!(key.code, KeyCode::Char('z' | 'Z')) {
        state.composer.undo();
        input_prompts::sync_slash_picker(state);
        return true;
    }
    if ctrl && !alt && matches!(key.code, KeyCode::Char('j' | 'J')) {
        state.composer.insert_newline();
        return true;
    }
    match key.code {
        KeyCode::Enter if shift || alt => {
            state.composer.insert_newline();
            true
        }
        KeyCode::Enter => {
            actions::submit_composer(sync, state);
            true
        }
        KeyCode::Up if state.composer.text.contains('\n') => {
            state.composer.move_up();
            true
        }
        KeyCode::Down if state.composer.text.contains('\n') => {
            state.composer.move_down();
            true
        }
        KeyCode::Backspace => {
            state.composer.backspace();
            input_prompts::sync_slash_picker(state);
            true
        }
        KeyCode::Delete => {
            state.composer.delete();
            input_prompts::sync_slash_picker(state);
            true
        }
        KeyCode::Left => {
            state.composer.move_left();
            true
        }
        KeyCode::Right => {
            state.composer.move_right();
            true
        }
        KeyCode::Home => {
            state.composer.move_home();
            true
        }
        KeyCode::End => {
            state.composer.move_end();
            true
        }
        KeyCode::Char(ch) if !ctrl && !alt => {
            state.composer.insert_char(ch);
            input_prompts::sync_slash_picker(state);
            true
        }
        _ => false,
    }
}

pub fn handle_paste(state: &mut AppState, raw: &str) -> bool {
    super::paste::handle_paste(state, raw)
}

pub fn handle_mouse(
    sync: &mut HostSync,
    state: &mut AppState,
    mouse: MouseEvent,
    hits: &HitMap,
) -> bool {
    match mouse.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let up = mouse.kind == MouseEventKind::ScrollUp;
            if state.overlay.is_some() {
                return input_settings::handle_overlay_wheel(state, up);
            }
            match hits.pane_at(mouse.column, mouse.row) {
                Some(HitPane::Sidebar) => {
                    input_rails::scroll_sidebar(state, if up { -1 } else { 1 });
                    true
                }
                Some(HitPane::Files) => scroll_inspector_wheel(state, up),
                Some(HitPane::Center) | None => {
                    if let Some(transcript) = state.active_transcript_mut() {
                        transcript.scroll_from_bottom = if up {
                            transcript.scroll_from_bottom.saturating_add(3)
                        } else {
                            transcript.scroll_from_bottom.saturating_sub(3)
                        };
                        return true;
                    }
                    false
                }
            }
        }
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
            let Some(action) = hits.hit_test(mouse.column, mouse.row).cloned() else {
                if state.overlay.is_some() {
                    close_overlay_layer(state);
                    return true;
                }
                return false;
            };
            input_modes::dispatch_hit(sync, state, action);
            true
        }
        _ => false,
    }
}

fn scroll_inspector_wheel(state: &mut AppState, up: bool) -> bool {
    if state.inspector.tab == InspectorTab::Files {
        state.inspector.move_tree_cursor(if up { -3 } else { 3 });
        return true;
    }
    if state.inspector.mode == PreviewMode::Source {
        if let Some(ed) = &mut state.inspector.editor {
            for _ in 0..3 {
                if up {
                    ed.move_up();
                } else {
                    ed.move_down();
                }
            }
            return true;
        }
        return false;
    }
    let max_s = state.inspector.preview_lines.len().saturating_sub(1);
    state.inspector.preview_scroll = if up {
        state.inspector.preview_scroll.saturating_sub(3)
    } else {
        state.inspector.preview_scroll.saturating_add(3).min(max_s)
    };
    true
}
