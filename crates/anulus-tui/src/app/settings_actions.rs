//! Settings persistence, stats export, Quick Jump indexing, and background tool probing.

pub use super::actions_history::{
    activate_quick_jump, export_current_stats, open_quick_jump, open_stats, populate_stats,
    set_stats_window,
};

use super::{
    editor_state::atomic_write_file,
    overlays::{CustomThemeEditor, OverlayState, ProbeStatus, SettingsState, SettingsTab},
    state::{AppState, CompactPane, DirtyConfirmKind, Focus},
    sync::HostSync,
};
use crate::{
    i18n::{Key, fmt1, resolve_language, text},
    theme::{
        ThemeLoadResult, discover_theme_options, load_theme_with_config_path, parse_theme_toml,
        resolve_custom_theme_path,
    },
};
use anulus_core::{
    AnulusHost, Config, HostDaemonConfig, HostUiClosePolicy, TuiConfig, TuiGraphicsProtocol,
    TuiKeymapMode, TuiLanguage, config::discover_protocol_agents,
    routing::effective_profile_descriptions,
};
use std::{fs, path::PathBuf, sync::Arc, thread, time::Duration};

const PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const IDLE_TIMEOUT_STEP_SEC: i64 = 10;

/// Result emitted from a background tool probe thread back into the event loop.
#[derive(Clone, Debug)]
pub struct ProbeOutcomeMessage {
    pub engine_id: String,
    pub status: ProbeStatus,
}

pub fn open_inspector_path(state: &mut AppState, path: PathBuf, line: Option<usize>) {
    let same_file = state.inspector.selected_file.as_deref() == Some(path.as_path());
    if state.inspector.editor_dirty() && !same_file {
        if !state.consume_dirty_confirm(&DirtyConfirmKind::OpenFile(path.clone())) {
            state.arm_dirty_confirm(DirtyConfirmKind::OpenFile(path));
            state.set_toast(text(state.lang, Key::StatusUnsavedSwitchConfirm), false);
            return;
        }
    } else if state.inspector.editor_dirty() && same_file {
        if let Some(target_line) = line {
            state.inspector.highlight_line = Some(target_line);
            if let Some(ed) = &mut state.inspector.editor {
                ed.cursor_line = target_line.saturating_sub(1).min(ed.lines.len() - 1);
            }
            let max_scroll = state.inspector.preview_lines.len().saturating_sub(1);
            state.inspector.preview_scroll = target_line.saturating_sub(4).min(max_scroll);
        }
        state.right_visible = true;
        state.dual_show_right = true;
        state.compact_pane = CompactPane::Files;
        state.focus = Focus::Files;
        return;
    }
    state.inspector.open_file_at(path, line);
    state.right_visible = true;
    state.dual_show_right = true;
    state.compact_pane = CompactPane::Files;
    state.focus = Focus::Files;
}

fn effective_tui_config(state: &AppState, disk_editor: Option<Vec<String>>) -> TuiConfig {
    TuiConfig {
        language: state.lang,
        theme: state.theme_spec.clone(),
        keymap: state.keymap_mode,
        graphics_protocol: state.proto,
        mouse: state.mouse_enabled,
        editor: disk_editor,
    }
}

pub fn open_settings(sync: &HostSync, state: &mut AppState, tab: SettingsTab) {
    let (disk_editor, host_draft) = match load_disk_config(state) {
        Ok(cfg) => {
            state.configured_peers = cfg
                .peers
                .iter()
                .map(|(id, p)| {
                    let (t, tgt) = match p.transport {
                        anulus_core::PeerTransport::Ssh => ("ssh", p.ssh_target.as_deref()),
                        anulus_core::PeerTransport::Tls => ("tls", p.address.as_deref()),
                    };
                    (id.clone(), t.to_owned(), tgt.unwrap_or_default().to_owned())
                })
                .collect();
            (cfg.tui.editor, cfg.host)
        }
        Err(_) => {
            state.configured_peers.clear();
            (
                None,
                HostDaemonConfig {
                    shared_daemon: state.is_remote_host,
                    idle_timeout_sec: 30,
                    on_ui_close: HostUiClosePolicy::Detach,
                },
            )
        }
    };
    state.last_pairing = None;
    state.paired_clients = if state.is_remote_peer {
        Vec::new()
    } else {
        super::input_settings::resolve_settings_data_dir(state)
            .and_then(|dir| anulus_core::daemon::list_paired_clients(&dir).ok())
            .unwrap_or_default()
    };
    let tui_draft = effective_tui_config(state, disk_editor);
    let theme_options =
        discover_theme_options(state.config_dir.as_deref(), state.config_path.as_deref());
    let configured_ids: Vec<String> = sync.host().configured_engines().into_keys().collect();
    state.configured_engines = configured_ids.clone();
    let discovered = discover_protocol_agents(None);
    let tools = SettingsState::build_tools(&configured_ids, discovered, &state.tool_probes);
    let profiles = sync.host().configured_profiles();
    let custom_descs = sync.host().configured_profile_descriptions();
    let profile_descriptions = effective_profile_descriptions(&profiles, &custom_descs);
    state.picker = None;
    state.overlay = Some(OverlayState::Settings(SettingsState {
        tab,
        selected: 0,
        scroll: 0,
        tui_draft,
        host_draft,
        theme_options,
        tools,
        profiles,
        profile_descriptions,
        routing_profile_idx: 0,
        routing_candidate_idx: 0,
        routing_scroll: 0,
        custom_theme_editor: None,
    }));
}

pub(super) fn load_disk_config(state: &AppState) -> Result<Config, String> {
    let path = state
        .config_path
        .as_deref()
        .ok_or_else(|| "configuration path unavailable".to_owned())?;
    let home = state
        .home_dir
        .as_deref()
        .ok_or_else(|| "home directory unavailable".to_owned())?;
    Config::load(path, home).map_err(|e| e.to_string())
}

/// Persist a single `[tui]` field change without clobbering unrelated CLI overrides or disk keys.
/// On save failure, in-memory runtime state and Settings draft remain completely unchanged.
fn apply_tui_field_change<D, M>(
    sync: &HostSync,
    state: &mut AppState,
    mutate_disk: D,
    apply_mem: M,
    theme_to_load: Option<String>,
) -> bool
where
    D: FnOnce(&mut TuiConfig),
    M: FnOnce(&mut AppState, Option<ThemeLoadResult>),
{
    let preloaded_theme = theme_to_load.as_deref().map(|spec| {
        load_theme_with_config_path(
            spec,
            state.config_dir.as_deref(),
            state.config_path.as_deref(),
        )
    });

    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        let disk_cfg = match Config::load(&cfg_path, &home) {
            Ok(cfg) => cfg,
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
                return false;
            }
        };
        let mut next_disk_tui = disk_cfg.tui.clone();
        mutate_disk(&mut next_disk_tui);
        if let Err(error) = disk_cfg.save_tui_settings(next_disk_tui, &cfg_path) {
            state.set_toast(
                fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                false,
            );
            return false;
        }
        if !state.is_remote_peer
            && let Err(error) = sync.host().reload_config(&cfg_path)
        {
            state.set_toast(
                fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                false,
            );
            return false;
        }
    }

    let warning = preloaded_theme.as_ref().and_then(|res| res.warning.clone());
    apply_mem(state, preloaded_theme);
    if let Some(warning) = warning {
        state.set_toast(fmt1(state.lang, Key::ThemeFallbackNotice, &warning), false);
    } else {
        state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
    }
    true
}

pub fn apply_appearance_change<F>(sync: &HostSync, state: &mut AppState, mutate: F)
where
    F: FnOnce(&mut TuiConfig, &mut AppState),
{
    let prev_lang = state.lang;
    let prev_theme_spec = state.theme_spec.clone();
    let prev_theme = state.theme.clone();
    let prev_keymap = state.keymap_mode;
    let prev_proto = state.proto;
    let prev_lang_ov = state.lang_override;
    let prev_theme_ov = state.theme_override;
    let prev_keymap_ov = state.keymap_override;
    let prev_proto_ov = state.proto_override;

    let mut next_tui = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.tui_draft.clone(),
        _ => effective_tui_config(state, None),
    };
    mutate(&mut next_tui, state);
    let loaded = load_theme_with_config_path(
        &next_tui.theme,
        state.config_dir.as_deref(),
        state.config_path.as_deref(),
    );

    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        let save_res = Config::load(&cfg_path, &home)
            .map_err(|e| e.to_string())
            .and_then(|cfg| {
                cfg.save_tui_settings(next_tui.clone(), &cfg_path)
                    .map_err(|e| e.to_string())
            })
            .and_then(|_| {
                if state.is_remote_peer {
                    Ok(())
                } else {
                    sync.host()
                        .reload_config(&cfg_path)
                        .map_err(|e| e.to_string())
                }
            });
        if let Err(error) = save_res {
            state.lang = prev_lang;
            state.theme_spec = prev_theme_spec;
            state.theme = prev_theme;
            state.keymap_mode = prev_keymap;
            state.proto = prev_proto;
            state.lang_override = prev_lang_ov;
            state.theme_override = prev_theme_ov;
            state.keymap_override = prev_keymap_ov;
            state.proto_override = prev_proto_ov;
            state.set_toast(fmt1(state.lang, Key::StatusActionFailed, &error), false);
            return;
        }
    }

    state.lang = next_tui.language;
    state.theme_spec = next_tui.theme.clone();
    state.theme = loaded.theme;
    state.keymap_mode = next_tui.keymap;
    state.vim.on_keymap_changed(next_tui.keymap);
    state.proto = next_tui.graphics_protocol;
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tui_draft = next_tui;
    }
    if let Some(warning) = loaded.warning {
        state.set_toast(fmt1(state.lang, Key::ThemeFallbackNotice, &warning), false);
    } else {
        state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
    }
}

pub fn cycle_language(sync: &HostSync, state: &mut AppState) {
    let next_lang = match state.lang {
        TuiLanguage::En => TuiLanguage::Zh,
        TuiLanguage::Zh => TuiLanguage::En,
    };
    apply_tui_field_change(
        sync,
        state,
        |tui| tui.language = next_lang,
        |st, _| {
            st.lang = next_lang;
            st.lang_override = None;
            if let Some(OverlayState::Settings(s)) = &mut st.overlay {
                s.tui_draft.language = next_lang;
            }
        },
        None,
    );
}

pub fn cycle_theme(sync: &HostSync, state: &mut AppState, forward: bool) {
    let options = discover_theme_options(state.config_dir.as_deref(), state.config_path.as_deref());
    let len = options.len();
    if len == 0 {
        return;
    }
    let idx = options
        .iter()
        .position(|n| n == &state.theme_spec)
        .unwrap_or(0);
    let next_idx = if forward {
        (idx + 1) % len
    } else {
        (idx + len - 1) % len
    };
    let next_theme = options[next_idx].clone();
    let theme_for_disk = next_theme.clone();
    let theme_to_load = next_theme.clone();
    let refreshed = options;
    apply_tui_field_change(
        sync,
        state,
        |tui| tui.theme = theme_for_disk,
        |st, loaded| {
            st.theme_spec = next_theme.clone();
            if let Some(res) = loaded {
                st.theme = res.theme;
            }
            st.theme_override = false;
            if let Some(OverlayState::Settings(s)) = &mut st.overlay {
                s.tui_draft.theme = next_theme;
                s.theme_options = refreshed;
            }
        },
        Some(theme_to_load),
    );
}

pub fn cycle_keymap(sync: &HostSync, state: &mut AppState) {
    let next_keymap = match state.keymap_mode {
        TuiKeymapMode::Default => TuiKeymapMode::Vim,
        TuiKeymapMode::Vim => TuiKeymapMode::Default,
    };
    apply_tui_field_change(
        sync,
        state,
        |tui| tui.keymap = next_keymap,
        |st, _| {
            st.keymap_mode = next_keymap;
            st.vim.on_keymap_changed(next_keymap);
            st.keymap_override = None;
            if let Some(OverlayState::Settings(s)) = &mut st.overlay {
                s.tui_draft.keymap = next_keymap;
            }
        },
        None,
    );
}

pub fn cycle_graphics_protocol(sync: &HostSync, state: &mut AppState) {
    let next_proto = match state.proto {
        TuiGraphicsProtocol::Auto => TuiGraphicsProtocol::KittyUnicode,
        TuiGraphicsProtocol::KittyUnicode => TuiGraphicsProtocol::Ascii,
        TuiGraphicsProtocol::Ascii => TuiGraphicsProtocol::Auto,
    };
    apply_tui_field_change(
        sync,
        state,
        |tui| tui.graphics_protocol = next_proto,
        |st, _| {
            st.proto = next_proto;
            st.proto_override = false;
            if let Some(OverlayState::Settings(s)) = &mut st.overlay {
                s.tui_draft.graphics_protocol = next_proto;
            }
        },
        None,
    );
}

pub fn toggle_host_shared(sync: &HostSync, state: &mut AppState) {
    let next_shared = match &state.overlay {
        Some(OverlayState::Settings(s)) => !s.host_draft.shared_daemon,
        _ => return,
    };
    apply_host_change(sync, state, move |host| {
        host.shared_daemon = next_shared;
    });
}

pub fn toggle_host_close_policy(sync: &HostSync, state: &mut AppState) {
    let next_policy = match &state.overlay {
        Some(OverlayState::Settings(s)) => match s.host_draft.on_ui_close {
            HostUiClosePolicy::Detach => HostUiClosePolicy::AutoStop,
            HostUiClosePolicy::AutoStop => HostUiClosePolicy::Detach,
        },
        _ => return,
    };
    apply_host_change(sync, state, move |host| {
        host.on_ui_close = next_policy;
    });
}

pub fn step_host_idle_timeout(sync: &HostSync, state: &mut AppState, forward: bool) {
    let current = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.host_draft.idle_timeout_sec,
        _ => return,
    };
    let delta = if forward {
        IDLE_TIMEOUT_STEP_SEC
    } else {
        -IDLE_TIMEOUT_STEP_SEC
    };
    let next_timeout = (current as i64 + delta).clamp(1, 86_400) as u64;
    if next_timeout == current {
        return;
    }
    apply_host_change(sync, state, move |host| {
        host.idle_timeout_sec = next_timeout;
    });
}

fn apply_host_change<F>(sync: &HostSync, state: &mut AppState, mutate: F)
where
    F: FnOnce(&mut HostDaemonConfig),
{
    if state.is_remote_peer {
        state.set_toast(text(state.lang, Key::SettingsRemoteReadOnlyToast), false);
        return;
    }
    if !matches!(state.overlay, Some(OverlayState::Settings(_))) {
        return;
    }
    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        // Reload from disk before saving so untouched fields edited externally are preserved.
        let disk_cfg = match Config::load(&cfg_path, &home) {
            Ok(cfg) => cfg,
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
                return;
            }
        };
        let mut next_host = disk_cfg.host.clone();
        mutate(&mut next_host);
        match disk_cfg.save_host_daemon_settings(next_host.clone(), &cfg_path) {
            Ok(_) => {
                if let Err(error) = sync.host().reload_config(&cfg_path) {
                    state.set_toast(
                        fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                        false,
                    );
                } else {
                    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
                        s.host_draft = next_host;
                    }
                    state.set_toast(text(state.lang, Key::SettingsSavedRestartHint), false);
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
            }
        }
    } else if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        mutate(&mut s.host_draft);
        state.set_toast(text(state.lang, Key::SettingsSavedRestartHint), false);
    }
}

pub fn promote_selected_candidate(sync: &HostSync, state: &mut AppState) {
    if state.is_remote_peer {
        state.set_toast(text(state.lang, Key::SettingsRemoteReadOnlyToast), false);
        return;
    }
    let Some(OverlayState::Settings(s)) = &state.overlay else {
        return;
    };
    if s.routing_candidate_idx == 0 {
        return;
    }
    let keys = s.profile_keys();
    let Some(profile_name) = keys.get(s.routing_profile_idx).cloned() else {
        return;
    };
    let mut next_profiles = s.profiles.clone();
    let Some(chain) = next_profiles.get_mut(&profile_name) else {
        return;
    };
    if chain.len() < 2 {
        return;
    }
    let idx = s.routing_candidate_idx.min(chain.len() - 1);
    if idx == 0 {
        return;
    }
    let chosen = chain.remove(idx);
    chain.insert(0, chosen);

    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        match Config::load(&cfg_path, &home)
            .and_then(|cfg| cfg.save_routing_profiles(&next_profiles, &cfg_path))
        {
            Ok(_) => {
                if let Err(error) = sync.host().reload_config(&cfg_path) {
                    state.set_toast(
                        fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                        false,
                    );
                    return;
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
                return;
            }
        }
    }

    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.profiles = next_profiles;
        s.routing_candidate_idx = 0;
    }
    state.set_toast(text(state.lang, Key::SettingsSavedRestartHint), false);
}

pub fn open_custom_theme_editor(state: &mut AppState) {
    let editor = CustomThemeEditor::load_or_default_with_path(
        state.config_dir.as_deref(),
        state.config_path.as_deref(),
    );
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor = Some(Box::new(editor));
    }
}

pub fn save_custom_theme(sync: &HostSync, state: &mut AppState) {
    let source = {
        let Some(OverlayState::Settings(s)) = &mut state.overlay else {
            return;
        };
        let Some(editor) = s.custom_theme_editor.as_mut() else {
            return;
        };
        let src = editor.to_toml();
        let parsed = parse_theme_toml("custom", &src);
        if let Some(warning) = parsed.warning {
            editor.error = Some(warning);
            return;
        }
        src
    };

    let Some(target) =
        resolve_custom_theme_path(state.config_dir.as_deref(), state.config_path.as_deref())
    else {
        if let Some(OverlayState::Settings(s)) = &mut state.overlay
            && let Some(editor) = s.custom_theme_editor.as_mut()
        {
            editor.error = Some("configuration directory unavailable".into());
        }
        return;
    };

    let loaded = parse_theme_toml("custom", &source);
    let config_backup =
        if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
            let disk_cfg = match Config::load(&cfg_path, &home) {
                Ok(cfg) => cfg,
                Err(error) => {
                    set_editor_error(state, error.to_string());
                    return;
                }
            };
            let prev_tui = disk_cfg.tui.clone();
            let mut next_disk_tui = prev_tui.clone();
            next_disk_tui.theme = "custom".into();
            if let Err(error) = disk_cfg.save_tui_settings(next_disk_tui, &cfg_path) {
                set_editor_error(state, error.to_string());
                return;
            }
            Some((cfg_path, home, prev_tui))
        } else {
            None
        };

    if let Some(parent) = target.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        rollback_config_theme(&config_backup);
        set_editor_error(state, error.to_string());
        return;
    }
    if let Err(error) = atomic_write_file(&target, source.as_bytes()) {
        rollback_config_theme(&config_backup);
        set_editor_error(state, error);
        return;
    }
    if !state.is_remote_peer
        && let Some((cfg_path, _, _)) = &config_backup
        && let Err(error) = sync.host().reload_config(cfg_path)
    {
        set_editor_error(state, error.to_string());
        return;
    }

    state.theme_spec = "custom".into();
    state.theme = loaded.theme;
    state.theme_override = false;
    let refreshed =
        discover_theme_options(state.config_dir.as_deref(), state.config_path.as_deref());
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tui_draft.theme = "custom".into();
        s.theme_options = refreshed;
        s.custom_theme_editor = None;
    }
    state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
}

fn rollback_config_theme(backup: &Option<(PathBuf, PathBuf, TuiConfig)>) {
    if let Some((cfg_path, home, prev_tui)) = backup
        && let Ok(cfg) = Config::load(cfg_path, home)
    {
        let _ = cfg.save_tui_settings(prev_tui.clone(), cfg_path);
    }
}

fn set_editor_error(state: &mut AppState, message: String) {
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(editor) = s.custom_theme_editor.as_mut()
    {
        editor.error = Some(message);
    }
}

/// Spawn a non-blocking background thread to probe the selected configured tool.
/// Probe state is persisted on `AppState` so closing/reopening Settings deduplicates in-flight work.
pub fn trigger_tool_probe(sync: &HostSync, state: &mut AppState, engine_id: String) {
    if state.is_remote_peer {
        state.set_toast(text(state.lang, Key::SettingsRemoteReadOnlyToast), false);
        return;
    }
    if matches!(
        state.tool_probes.get(&engine_id),
        Some(ProbeStatus::Probing)
    ) {
        return;
    }
    state
        .tool_probes
        .insert(engine_id.clone(), ProbeStatus::Probing);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(row) = s.tools.iter_mut().find(|r| r.id == engine_id)
    {
        row.probe = ProbeStatus::Probing;
    }
    let host = sync.host().clone();
    let Some(tx) = state.probe_tx.clone() else {
        // Fallback for headless unit tests without a background loop channel.
        let outcome = run_single_probe(&host, &engine_id);
        apply_probe_result(state, outcome);
        return;
    };
    let _ = thread::Builder::new()
        .name(format!("anulus-tui-probe-{engine_id}"))
        .spawn(move || {
            let outcome = run_single_probe(&host, &engine_id);
            let _ = tx.send(outcome);
        });
}

fn run_single_probe(host: &Arc<AnulusHost>, engine_id: &str) -> ProbeOutcomeMessage {
    let engines = host.configured_engines();
    let Some(engine_cfg) = engines.get(engine_id).cloned() else {
        return ProbeOutcomeMessage {
            engine_id: engine_id.to_owned(),
            status: ProbeStatus::Failed("tool not configured".into()),
        };
    };
    match host.probe_protocol_engine(engine_id, engine_cfg, None, None, PROBE_TIMEOUT, None) {
        Ok(outcome) => {
            let server = outcome
                .server
                .title
                .or(outcome.server.name)
                .unwrap_or_else(|| engine_id.to_owned());
            let version = outcome.server.version.unwrap_or_default();
            let display = if version.is_empty() {
                server
            } else {
                format!("{server} {version}")
            };
            let model_count = host
                .probe_engine_catalog_with_timeout(engine_id, PROBE_TIMEOUT)
                .map(|entry| entry.models.len())
                .unwrap_or(0);
            ProbeOutcomeMessage {
                engine_id: engine_id.to_owned(),
                status: ProbeStatus::Ok {
                    server: display,
                    model_count,
                },
            }
        }
        Err(error) => ProbeOutcomeMessage {
            engine_id: engine_id.to_owned(),
            status: ProbeStatus::Failed(error.to_string()),
        },
    }
}

pub fn apply_probe_result(state: &mut AppState, msg: ProbeOutcomeMessage) {
    state
        .tool_probes
        .insert(msg.engine_id.clone(), msg.status.clone());
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(row) = s.tools.iter_mut().find(|r| r.id == msg.engine_id)
    {
        row.probe = msg.status;
    }
}

/// Reload config from disk after editing `config.toml`, honoring any remaining CLI override flags.
pub fn reload_after_config_edit(sync: &HostSync, state: &mut AppState) {
    let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) else {
        return;
    };
    let loaded = match Config::load(&cfg_path, &home) {
        Ok(cfg) => cfg,
        Err(error) => {
            state.set_toast(
                fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                false,
            );
            return;
        }
    };
    if !state.is_remote_peer
        && let Err(error) = sync.host().reload_config(&cfg_path)
    {
        state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        );
        return;
    }
    state.lang = resolve_language(state.lang_override, loaded.tui.language);
    let mut theme_warning = None;
    if !state.theme_override {
        state.theme_spec = loaded.tui.theme.clone();
        let theme_res = load_theme_with_config_path(
            &state.theme_spec,
            state.config_dir.as_deref(),
            state.config_path.as_deref(),
        );
        state.theme = theme_res.theme;
        theme_warning = theme_res.warning;
    }
    if !state.proto_override {
        state.proto = loaded.tui.graphics_protocol;
    }
    if !state.mouse_override {
        state.mouse_enabled = loaded.tui.mouse;
    }
    state.keymap_mode = state.keymap_override.unwrap_or(loaded.tui.keymap);
    state.vim.on_keymap_changed(state.keymap_mode);
    state.configured_engines = sync.host().configured_engines().into_keys().collect();
    let refreshed_themes =
        discover_theme_options(state.config_dir.as_deref(), state.config_path.as_deref());
    let eff_tui = effective_tui_config(state, loaded.tui.editor);
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tui_draft = eff_tui;
        s.host_draft = loaded.host;
        s.theme_options = refreshed_themes;
        s.profiles = sync.host().configured_profiles();
        let custom_descs = sync.host().configured_profile_descriptions();
        s.profile_descriptions = effective_profile_descriptions(&s.profiles, &custom_descs);
        let discovered = discover_protocol_agents(None);
        s.tools =
            SettingsState::build_tools(&state.configured_engines, discovered, &state.tool_probes);
    }
    if let Some(warning) = theme_warning {
        state.set_toast(fmt1(state.lang, Key::ThemeFallbackNotice, &warning), false);
    } else {
        state.set_toast(text(state.lang, Key::SettingsReloadedToast), false);
    }
}
