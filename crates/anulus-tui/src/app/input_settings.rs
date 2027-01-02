//! Key and mouse-wheel handlers for `Quick Jump`, `Statistics`, `Settings`, and the custom theme editor.

use super::{
    actions,
    overlays::{OverlayState, SettingsTab, StatsExportFormat, StatsWindow},
    settings_actions,
    state::AppState,
    sync::HostSync,
};
use crate::{
    i18n::{Key, fmt1, text},
    ui::stats::stats_visible_rows,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub fn handle_overlay_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let plain = !ctrl && !alt;

    match state.overlay.as_ref() {
        Some(OverlayState::QuickJump(_)) => {
            if key.code == KeyCode::Esc {
                state.overlay = None;
                return true;
            }
            if ctrl && !alt && matches!(key.code, KeyCode::Char('n' | 'N')) {
                if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                    qj.move_selection(1);
                }
                return true;
            }
            if ctrl && !alt && matches!(key.code, KeyCode::Char('p' | 'P')) {
                if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                    qj.move_selection(-1);
                }
                return true;
            }
            match key.code {
                KeyCode::Up => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.move_selection(-1);
                    }
                }
                KeyCode::Down => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.move_selection(1);
                    }
                }
                KeyCode::PageUp => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.page_move(-8);
                    }
                }
                KeyCode::PageDown => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.page_move(8);
                    }
                }
                KeyCode::Home => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.select_first();
                    }
                }
                KeyCode::End => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.select_last();
                    }
                }
                KeyCode::Enter => {
                    settings_actions::activate_quick_jump(sync, state);
                }
                KeyCode::Backspace => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.backspace();
                    }
                }
                KeyCode::Char(ch) if plain => {
                    if let Some(OverlayState::QuickJump(qj)) = &mut state.overlay {
                        qj.push_char(ch);
                    }
                }
                _ => {}
            }
            true
        }
        Some(OverlayState::Stats(_)) => {
            let vis_rows = stats_visible_rows(state.viewport_cols, state.viewport_rows);
            match key.code {
                KeyCode::Esc => {
                    state.overlay = None;
                }
                KeyCode::Char('q') if plain && !shift => {
                    state.overlay = None;
                }
                KeyCode::Tab | KeyCode::Right => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.next();
                        st.scroll = 0;
                    }
                }
                KeyCode::Char('l') | KeyCode::Char('t') if plain => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.next();
                        st.scroll = 0;
                    }
                }
                KeyCode::BackTab | KeyCode::Left => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.prev();
                        st.scroll = 0;
                    }
                }
                KeyCode::Char('h') if plain => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.tab = st.tab.prev();
                        st.scroll = 0;
                    }
                }
                KeyCode::Down => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_add(1);
                        st.clamp_scroll(vis_rows);
                    }
                }
                KeyCode::Char('j') if plain => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_add(1);
                        st.clamp_scroll(vis_rows);
                    }
                }
                KeyCode::Up => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_sub(1);
                    }
                }
                KeyCode::Char('k') if plain => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_sub(1);
                    }
                }
                KeyCode::PageDown => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_add(vis_rows.max(1));
                        st.clamp_scroll(vis_rows);
                    }
                }
                KeyCode::PageUp => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.scroll.saturating_sub(vis_rows.max(1));
                    }
                }
                KeyCode::Home => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = 0;
                    }
                }
                KeyCode::End => {
                    if let Some(OverlayState::Stats(st)) = &mut state.overlay {
                        st.scroll = st.max_scroll(vis_rows);
                    }
                }
                KeyCode::Char('1') if plain => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days7);
                }
                KeyCode::Char('2') if plain => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days15);
                }
                KeyCode::Char('3') if plain => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::Days30);
                }
                KeyCode::Char('4') if plain => {
                    settings_actions::set_stats_window(sync, state, StatsWindow::All);
                }
                KeyCode::Char('m') | KeyCode::Char('M') if plain => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Markdown);
                }
                KeyCode::Char('c') | KeyCode::Char('C') if plain => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Csv);
                }
                KeyCode::Char('x') | KeyCode::Char('X') if plain => {
                    settings_actions::export_current_stats(state, StatsExportFormat::Json);
                }
                _ => {}
            }
            true
        }
        Some(OverlayState::Settings(_)) => handle_settings_key(sync, state, key),
        None => false,
    }
}

/// Route mouse wheel scrolling exclusively to the active overlay without touching the transcript.
pub fn handle_overlay_wheel(state: &mut AppState, up: bool) -> bool {
    let vis_rows = stats_visible_rows(state.viewport_cols, state.viewport_rows);
    let Some(overlay) = &mut state.overlay else {
        return false;
    };
    let delta: isize = if up { -1 } else { 1 };
    match overlay {
        OverlayState::QuickJump(qj) => {
            qj.move_selection(delta);
        }
        OverlayState::Stats(st) => {
            if up {
                st.scroll = st.scroll.saturating_sub(3);
            } else {
                st.scroll = st.scroll.saturating_add(3);
                st.clamp_scroll(vis_rows);
            }
        }
        OverlayState::Settings(s) => {
            if let Some(editor) = &mut s.custom_theme_editor {
                let max_idx = editor.fields.len();
                let next = if up {
                    editor.selected.saturating_sub(1)
                } else {
                    (editor.selected + 1).min(max_idx)
                };
                editor.select_row(next);
            } else {
                match s.tab {
                    SettingsTab::Appearance => {
                        s.selected = if up {
                            s.selected.saturating_sub(1)
                        } else {
                            (s.selected + 1).min(4)
                        };
                    }
                    SettingsTab::HostSync => {
                        s.selected = if up {
                            s.selected.saturating_sub(1)
                        } else {
                            (s.selected + 1).min(2)
                        };
                    }
                    SettingsTab::Tools if !s.tools.is_empty() => {
                        let max = s.tools.len() - 1;
                        s.selected = if up {
                            s.selected.saturating_sub(1)
                        } else {
                            (s.selected + 1).min(max)
                        };
                    }
                    SettingsTab::Routing if !s.profiles.is_empty() => {
                        let max = s.profiles.len() - 1;
                        s.routing_profile_idx = if up {
                            s.routing_profile_idx.saturating_sub(1)
                        } else {
                            (s.routing_profile_idx + 1).min(max)
                        };
                        s.routing_candidate_idx = 0;
                    }
                    _ => {}
                }
            }
        }
    }
    true
}

fn handle_settings_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let custom_open = matches!(
        &state.overlay,
        Some(OverlayState::Settings(s)) if s.custom_theme_editor.is_some()
    );
    if custom_open {
        return handle_custom_theme_key(sync, state, key);
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let plain = !ctrl && !alt;

    let tab = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.tab,
        _ => return false,
    };

    match key.code {
        KeyCode::Esc => {
            state.last_pairing = None;
            state.overlay = None;
            return true;
        }
        KeyCode::Char('q') if plain => {
            state.last_pairing = None;
            state.overlay = None;
            return true;
        }
        KeyCode::Tab => {
            state.last_pairing = None;
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.next();
                s.selected = 0;
                s.scroll = 0;
            }
            return true;
        }
        KeyCode::Char(']') if plain => {
            state.last_pairing = None;
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.next();
                s.selected = 0;
                s.scroll = 0;
            }
            return true;
        }
        KeyCode::BackTab => {
            state.last_pairing = None;
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.prev();
                s.selected = 0;
                s.scroll = 0;
            }
            return true;
        }
        KeyCode::Char('[') if plain => {
            state.last_pairing = None;
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                s.tab = s.tab.prev();
                s.selected = 0;
                s.scroll = 0;
            }
            return true;
        }
        KeyCode::Char('e' | 'E') if ctrl && !alt => {
            actions::request_edit_config(state);
            return true;
        }
        KeyCode::Char('E') if plain => {
            actions::request_edit_config(state);
            return true;
        }
        _ => {}
    }

    match tab {
        SettingsTab::Appearance => match key.code {
            KeyCode::Up => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = s.selected.saturating_sub(1);
                }
            }
            KeyCode::Char('k') if plain => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = s.selected.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = (s.selected + 1).min(4);
                }
            }
            KeyCode::Char('j') if plain => {
                if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                    s.selected = (s.selected + 1).min(4);
                }
            }
            KeyCode::Left => cycle_appearance_row(sync, state, false),
            KeyCode::Char('h') if plain => cycle_appearance_row(sync, state, false),
            KeyCode::Right | KeyCode::Enter => cycle_appearance_row(sync, state, true),
            KeyCode::Char('l') | KeyCode::Char(' ') if plain => {
                cycle_appearance_row(sync, state, true);
            }
            _ => {}
        },
        SettingsTab::HostSync => {
            let max_idx = if state.is_remote_peer {
                2
            } else {
                2 + state.paired_clients.len()
            };
            match key.code {
                KeyCode::Up => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = s.selected.saturating_sub(1);
                    }
                }
                KeyCode::Char('k') if plain => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = s.selected.saturating_sub(1);
                    }
                }
                KeyCode::Down => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = (s.selected + 1).min(max_idx);
                    }
                }
                KeyCode::Char('j') if plain => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = (s.selected + 1).min(max_idx);
                    }
                }
                KeyCode::Left => adjust_host_row(sync, state, false),
                KeyCode::Char('h') if plain => adjust_host_row(sync, state, false),
                KeyCode::Right | KeyCode::Enter => {
                    let sel = settings_selected(state);
                    if sel >= 3 && !state.is_remote_peer {
                        if key.code == KeyCode::Enter
                            && let Some(client) = state.paired_clients.get(sel - 3)
                            && !client.revoked
                        {
                            request_revoke_client(state, client.client_id.clone());
                        }
                    } else {
                        adjust_host_row(sync, state, true);
                    }
                }
                KeyCode::Char('l') | KeyCode::Char(' ') if plain => {
                    adjust_host_row(sync, state, true);
                }
                KeyCode::Char('p' | 'P') if plain && !state.is_remote_peer => {
                    pair_new_client(state);
                }
                KeyCode::Char('x' | 'd') if plain && !state.is_remote_peer => {
                    let sel = settings_selected(state);
                    let target = if let Some(client_idx) = sel.checked_sub(3) {
                        state
                            .paired_clients
                            .get(client_idx)
                            .filter(|c| !c.revoked)
                            .map(|c| (client_idx, c.client_id.clone()))
                    } else {
                        state
                            .paired_clients
                            .iter()
                            .enumerate()
                            .find(|(_, c)| !c.revoked)
                            .map(|(idx, c)| (idx, c.client_id.clone()))
                    };
                    if let Some((client_idx, client_id)) = target {
                        if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                            s.selected = 3 + client_idx;
                        }
                        request_revoke_client(state, client_id);
                    }
                }
                _ => {}
            }
        }
        SettingsTab::Tools => {
            let count = match &state.overlay {
                Some(OverlayState::Settings(s)) => s.tools.len(),
                _ => 0,
            };
            match key.code {
                KeyCode::Up => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = s.selected.saturating_sub(1);
                    }
                }
                KeyCode::Char('k') if plain => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = s.selected.saturating_sub(1);
                    }
                }
                KeyCode::Down if count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = (s.selected + 1).min(count - 1);
                    }
                }
                KeyCode::Char('j') if plain && count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.selected = (s.selected + 1).min(count - 1);
                    }
                }
                KeyCode::Enter => trigger_selected_tool_probe(sync, state),
                KeyCode::Char('p' | 'P') if plain => trigger_selected_tool_probe(sync, state),
                _ => {}
            }
        }
        SettingsTab::Routing => {
            let profile_count = match &state.overlay {
                Some(OverlayState::Settings(s)) => s.profiles.len(),
                _ => 0,
            };
            match key.code {
                KeyCode::Up if profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = s.routing_profile_idx.saturating_sub(1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Char('k') if plain && profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = s.routing_profile_idx.saturating_sub(1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Down if profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = (s.routing_profile_idx + 1).min(profile_count - 1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Char('j') if plain && profile_count > 0 => {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.routing_profile_idx = (s.routing_profile_idx + 1).min(profile_count - 1);
                        s.routing_candidate_idx = 0;
                    }
                }
                KeyCode::Right => step_routing_candidate(state, true),
                KeyCode::Char('l') if plain => step_routing_candidate(state, true),
                KeyCode::Left => step_routing_candidate(state, false),
                KeyCode::Char('h') if plain => step_routing_candidate(state, false),
                KeyCode::Enter => {
                    settings_actions::promote_selected_candidate(sync, state);
                }
                KeyCode::Char(' ') if plain => {
                    settings_actions::promote_selected_candidate(sync, state);
                }
                _ => {}
            }
        }
    }
    true
}

fn cycle_appearance_row(sync: &HostSync, state: &mut AppState, forward: bool) {
    let sel = settings_selected(state);
    match sel {
        0 => settings_actions::cycle_language(sync, state),
        1 => settings_actions::cycle_theme(sync, state, forward),
        2 => settings_actions::cycle_keymap(sync, state),
        3 => settings_actions::cycle_graphics_protocol(sync, state),
        4 if forward => settings_actions::open_custom_theme_editor(state),
        _ => {}
    }
}

fn adjust_host_row(sync: &HostSync, state: &mut AppState, forward: bool) {
    match settings_selected(state) {
        0 => settings_actions::toggle_host_shared(sync, state),
        1 => settings_actions::toggle_host_close_policy(sync, state),
        2 => settings_actions::step_host_idle_timeout(sync, state, forward),
        _ => {}
    }
}

fn trigger_selected_tool_probe(sync: &HostSync, state: &mut AppState) {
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

fn step_routing_candidate(state: &mut AppState, forward: bool) {
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        let keys = s.profile_keys();
        if let Some(key_name) = keys.get(s.routing_profile_idx)
            && let Some(chain) = s.profiles.get(key_name)
            && !chain.is_empty()
        {
            s.routing_candidate_idx = if forward {
                (s.routing_candidate_idx + 1) % chain.len()
            } else {
                (s.routing_candidate_idx + chain.len() - 1) % chain.len()
            };
        }
    }
}

pub fn request_close_custom_theme_editor(state: &mut AppState) {
    let dirty_unarmed = match &state.overlay {
        Some(OverlayState::Settings(s)) => s
            .custom_theme_editor
            .as_ref()
            .is_some_and(|ed| ed.is_dirty() && !ed.discard_armed),
        _ => false,
    };
    if dirty_unarmed {
        if let Some(OverlayState::Settings(s)) = &mut state.overlay
            && let Some(editor) = s.custom_theme_editor.as_mut()
        {
            editor.editing = false;
            editor.discard_armed = true;
        }
        state.set_toast(text(state.lang, Key::SettingsCustomDiscardConfirm), false);
        return;
    }
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor = None;
    }
}

fn handle_custom_theme_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if ctrl && !alt && matches!(key.code, KeyCode::Char('s' | 'S')) {
        settings_actions::save_custom_theme(sync, state);
        return true;
    }
    if key.code == KeyCode::Esc {
        request_close_custom_theme_editor(state);
        return true;
    }
    if key.code == KeyCode::Enter {
        let on_inherits = matches!(
            &state.overlay,
            Some(OverlayState::Settings(s))
                if s.custom_theme_editor.as_ref().is_some_and(|ed| ed.selected == 0)
        );
        if on_inherits {
            if let Some(OverlayState::Settings(s)) = &mut state.overlay
                && let Some(editor) = s.custom_theme_editor.as_mut()
            {
                editor.cycle_inherits(true);
            }
        } else {
            settings_actions::save_custom_theme(sync, state);
        }
        return true;
    }

    let Some(OverlayState::Settings(s)) = &mut state.overlay else {
        return false;
    };
    let Some(editor) = s.custom_theme_editor.as_mut() else {
        return false;
    };
    let total_rows = editor.fields.len() + 1;
    match key.code {
        KeyCode::Up => {
            let next = editor.selected.saturating_sub(1);
            editor.select_row(next);
        }
        KeyCode::Down => {
            let next = (editor.selected + 1).min(total_rows - 1);
            editor.select_row(next);
        }
        KeyCode::BackTab => {
            let next = (editor.selected + total_rows - 1) % total_rows;
            editor.select_row(next);
        }
        KeyCode::Tab if shift => {
            let next = (editor.selected + total_rows - 1) % total_rows;
            editor.select_row(next);
        }
        KeyCode::Tab => {
            let next = (editor.selected + 1) % total_rows;
            editor.select_row(next);
        }
        KeyCode::Left if editor.selected == 0 => {
            editor.cycle_inherits(false);
        }
        KeyCode::Right if editor.selected == 0 => {
            editor.cycle_inherits(true);
        }
        KeyCode::Left => {
            editor.move_cursor_left();
        }
        KeyCode::Right => {
            editor.move_cursor_right();
        }
        KeyCode::Home => {
            editor.move_cursor_home();
        }
        KeyCode::End => {
            editor.move_cursor_end();
        }
        KeyCode::Backspace => {
            editor.backspace_char();
        }
        KeyCode::Delete => {
            editor.delete_char();
        }
        KeyCode::Char(ch)
            if editor.selected > 0 && !ctrl && !alt && (ch == '#' || ch.is_ascii_hexdigit()) =>
        {
            editor.insert_hex_char(ch);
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

pub(super) fn resolve_settings_data_dir(state: &AppState) -> Option<std::path::PathBuf> {
    state.data_dir.clone().or_else(|| {
        let home = state.home_dir.as_deref()?;
        Some(anulus_core::resolve_default_data_dir(
            std::env::var_os("ANULUS_DATA_DIR").as_deref(),
            std::env::var_os("XDG_DATA_HOME").as_deref(),
            home,
        ))
    })
}

fn fallback_host_id() -> String {
    if let Ok(output) = std::process::Command::new("hostname").output()
        && output.status.success()
    {
        let raw = String::from_utf8_lossy(&output.stdout);
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "local".to_owned()
}

pub fn pair_new_client(state: &mut AppState) {
    if state.is_remote_peer {
        state.set_toast(text(state.lang, Key::SettingsRemoteReadOnlyToast), false);
        return;
    }
    let (Some(cfg_path), Some(data_dir)) =
        (state.config_path.clone(), resolve_settings_data_dir(state))
    else {
        state.set_toast(text(state.lang, Key::SettingsConfigMissingToast), false);
        return;
    };
    let cfg = match settings_actions::load_disk_config(state) {
        Ok(cfg) => cfg,
        Err(error) => {
            state.set_toast(fmt1(state.lang, Key::StatusActionFailed, &error), false);
            return;
        }
    };
    let fallback = fallback_host_id();
    let host_id = cfg.effective_host_id(&fallback);
    match anulus_core::daemon::pair_client(&cfg_path, &cfg, &data_dir, host_id, "tui-client") {
        Ok(bundle) => {
            state.last_pairing = Some(bundle);
            state.paired_clients =
                anulus_core::daemon::list_paired_clients(&data_dir).unwrap_or_default();
            state.set_toast(text(state.lang, Key::SettingsClientPairedToast), false);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn request_revoke_client(state: &mut AppState, client_id: String) {
    if state.is_remote_peer {
        state.set_toast(text(state.lang, Key::SettingsRemoteReadOnlyToast), false);
        return;
    }
    let kind = super::state::DirtyConfirmKind::RevokeClient(client_id.clone());
    if !state.consume_dirty_confirm(&kind) {
        state.arm_dirty_confirm(kind);
        state.set_toast(text(state.lang, Key::SettingsRevokeConfirmToast), false);
        return;
    }
    revoke_client(state, client_id);
}

pub fn revoke_client(state: &mut AppState, client_id: String) {
    if state.is_remote_peer {
        return;
    }
    let Some(data_dir) = resolve_settings_data_dir(state) else {
        return;
    };
    match anulus_core::daemon::revoke_paired_client(&data_dir, &client_id) {
        Ok(true) => {
            if state
                .last_pairing
                .as_ref()
                .is_some_and(|b| b.client_id == client_id)
            {
                state.last_pairing = None;
            }
            state.paired_clients =
                anulus_core::daemon::list_paired_clients(&data_dir).unwrap_or_default();
            if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                let max_idx = 2 + state.paired_clients.len();
                s.selected = s.selected.min(max_idx);
            }
            state.set_toast(text(state.lang, Key::SettingsClientRevokedToast), false);
        }
        Ok(false) => {}
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}
