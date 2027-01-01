//! Settings persistence, stats export, Quick Jump indexing, and background tool probing.

use super::{
    editor_state::atomic_write_file,
    overlays::{
        CustomThemeEditor, OverlayState, ProbeStatus, QuickJumpItem, QuickJumpKind, QuickJumpState,
        QuickJumpTarget, SettingsState, SettingsTab, StatsExportFormat, StatsState, StatsWindow,
    },
    state::{AppState, CompactPane, DirtyConfirmKind, Focus},
    sync::HostSync,
};
use crate::{
    i18n::{Key, fmt1, resolve_language, text},
    theme::{load_theme, parse_theme_toml},
};
use anulus_core::{
    AnulusHost, Config, HostDaemonConfig, HostUiClosePolicy, StatsFilter, TuiConfig,
    TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage,
    config::{discover_protocol_agents, resolve_default_data_dir},
    routing::effective_profile_descriptions,
    stats::{export_csv, export_json, export_markdown},
};
use std::{
    env, fs,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_QUICK_JUMP_FILES: usize = 1000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(12);

/// Result emitted from a background tool probe thread back into the event loop.
#[derive(Clone, Debug)]
pub struct ProbeOutcomeMessage {
    pub engine_id: String,
    pub status: ProbeStatus,
}

pub fn open_quick_jump(sync: &HostSync, state: &mut AppState) {
    let mut items = Vec::new();
    for session in &state.overview.sessions {
        let label = session
            .title
            .as_deref()
            .or(session.label.as_deref())
            .or(session.task_id.as_deref())
            .unwrap_or(&session.session_id)
            .to_owned();
        let detail = format!("{} · {}", session.workspace, session.engine);
        let search_blob = format!(
            "{} {} {} {}",
            label, session.session_id, session.workspace, session.engine
        )
        .to_ascii_lowercase();
        items.push(QuickJumpItem {
            kind: QuickJumpKind::Session,
            label,
            detail,
            search_blob,
            target: QuickJumpTarget::Session(session.session_id.clone()),
        });
    }
    if state.history_entries.is_empty() {
        sync.refresh_history(state);
    }
    for entry in &state.history_entries {
        let label = if entry.title.trim().is_empty() {
            entry.session_id.clone()
        } else {
            entry.title.clone()
        };
        let detail = format!("{} · {}", entry.workspace, entry.engine);
        let search_blob = format!(
            "{} {} {} {}",
            label, entry.session_id, entry.workspace, entry.engine
        )
        .to_ascii_lowercase();
        items.push(QuickJumpItem {
            kind: QuickJumpKind::History,
            label,
            detail,
            search_blob,
            target: QuickJumpTarget::History(Box::new(entry.clone())),
        });
    }
    let root = state.inspector.root.clone();
    for file in state.inspector.collect_file_index(MAX_QUICK_JUMP_FILES) {
        let rel = root
            .as_deref()
            .and_then(|r| file.strip_prefix(r).ok())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| file.display().to_string());
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&rel)
            .to_owned();
        let search_blob = format!("{name} {rel}").to_ascii_lowercase();
        items.push(QuickJumpItem {
            kind: QuickJumpKind::File,
            label: name,
            detail: rel,
            search_blob,
            target: QuickJumpTarget::File(file),
        });
    }
    state.picker = None;
    state.overlay = Some(OverlayState::QuickJump(QuickJumpState::new(items)));
}

pub fn activate_quick_jump(sync: &mut HostSync, state: &mut AppState) {
    let Some(OverlayState::QuickJump(qj)) = state.overlay.take() else {
        return;
    };
    let Some(item) = qj.selected_item().cloned() else {
        return;
    };
    match item.target {
        QuickJumpTarget::Session(id) => state.select_session(id),
        QuickJumpTarget::History(entry) => {
            super::actions::activate_history_entry(sync, state, &entry)
        }
        QuickJumpTarget::File(path) => {
            open_inspector_path(state, path, None);
        }
    }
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

pub fn open_stats(sync: &HostSync, state: &mut AppState) {
    state.picker = None;
    let mut stats = StatsState::default();
    populate_stats(sync, &mut stats);
    state.overlay = Some(OverlayState::Stats(Box::new(stats)));
}

pub fn set_stats_window(sync: &HostSync, state: &mut AppState, window: StatsWindow) {
    if let Some(OverlayState::Stats(stats)) = &mut state.overlay {
        stats.window = window;
        stats.scroll = 0;
        populate_stats(sync, stats);
    }
}

pub fn populate_stats(sync: &HostSync, stats: &mut StatsState) {
    let filter = StatsFilter {
        workspace: None,
        host: None,
        start: stats.window.start_timestamp(),
        end: None,
        engines: None,
    };
    match sync.host().stats_report(&filter) {
        Ok(report) => {
            stats.report = Some(report);
            stats.error = None;
        }
        Err(error) => {
            stats.error = Some(error.to_string());
        }
    }
}

pub fn export_current_stats(state: &mut AppState, format: StatsExportFormat) {
    let export_dir = resolve_export_dir(state);
    let Some(OverlayState::Stats(stats)) = &mut state.overlay else {
        return;
    };
    let Some(report) = &stats.report else {
        state.set_toast(text(state.lang, Key::StatsEmptyLabel), false);
        return;
    };
    let content = match format {
        StatsExportFormat::Markdown => export_markdown(report),
        StatsExportFormat::Csv => match export_csv(report) {
            Ok(csv) => csv,
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
                return;
            }
        },
        StatsExportFormat::Json => match export_json(report) {
            Ok(json) => json,
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
                return;
            }
        },
    };
    if let Err(error) = fs::create_dir_all(&export_dir) {
        state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        );
        return;
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let file_name = format!(
        "anulus-stats-{}-{ts}.{}",
        stats.window.slug(),
        format.extension()
    );
    let target = export_dir.join(file_name);
    match atomic_write_file(&target, content.as_bytes()) {
        Ok(()) => {
            stats.last_export = Some(target.clone());
            let label = target.display().to_string();
            state.set_toast(fmt1(state.lang, Key::StatsExportedToast, &label), false);
        }
        Err(error) => {
            state.set_toast(fmt1(state.lang, Key::StatusActionFailed, &error), false);
        }
    }
}

fn resolve_export_dir(state: &AppState) -> PathBuf {
    if let Some(home) = &state.home_dir {
        return resolve_default_data_dir(
            env::var_os("ANULUS_DATA_DIR").as_deref(),
            env::var_os("XDG_DATA_HOME").as_deref(),
            home,
        )
        .join("exports");
    }
    if let Some(dir) = &state.config_dir {
        return dir.join("exports");
    }
    env::temp_dir().join("anulus-exports")
}

pub fn open_settings(sync: &HostSync, state: &mut AppState, tab: SettingsTab) {
    let (tui_draft, host_draft) = match load_disk_config(state) {
        Ok(cfg) => (cfg.tui, cfg.host),
        Err(_) => (
            TuiConfig {
                language: state.lang,
                theme: state.theme_spec.clone(),
                keymap: state.keymap_mode,
                graphics_protocol: state.proto,
                mouse: state.mouse_enabled,
                editor: None,
            },
            HostDaemonConfig {
                shared_daemon: state.is_remote_host,
                idle_timeout_sec: 30,
                on_ui_close: HostUiClosePolicy::Detach,
            },
        ),
    };
    let configured_ids: Vec<String> = sync.host().configured_engines().into_keys().collect();
    state.configured_engines = configured_ids.clone();
    let discovered = discover_protocol_agents(None);
    let tools = SettingsState::build_tools(&configured_ids, discovered);
    let profiles = sync.host().configured_profiles();
    let custom_descs = sync.host().configured_profile_descriptions();
    let profile_descriptions = effective_profile_descriptions(&profiles, &custom_descs);
    state.picker = None;
    state.overlay = Some(OverlayState::Settings(SettingsState {
        tab,
        selected: 0,
        tui_draft,
        host_draft,
        tools,
        profiles,
        profile_descriptions,
        routing_profile_idx: 0,
        routing_candidate_idx: 0,
        custom_theme_editor: None,
        notice: None,
    }));
}

fn load_disk_config(state: &AppState) -> Result<Config, String> {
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

pub fn apply_appearance_change<F>(sync: &HostSync, state: &mut AppState, mutate: F)
where
    F: FnOnce(&mut TuiConfig, &mut AppState),
{
    let mut next_tui = match &state.overlay {
        Some(OverlayState::Settings(s)) => s.tui_draft.clone(),
        _ => TuiConfig {
            language: state.lang,
            theme: state.theme_spec.clone(),
            keymap: state.keymap_mode,
            graphics_protocol: state.proto,
            mouse: state.mouse_enabled,
            editor: None,
        },
    };
    mutate(&mut next_tui, state);
    state.lang = next_tui.language;
    state.theme_spec = next_tui.theme.clone();
    let loaded = load_theme(&next_tui.theme, state.config_dir.as_deref());
    state.theme = loaded.theme;
    state.keymap_mode = next_tui.keymap;
    state.vim.on_keymap_changed(next_tui.keymap);
    state.proto = next_tui.graphics_protocol;

    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tui_draft = next_tui.clone();
    }

    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        match Config::load(&cfg_path, &home)
            .and_then(|cfg| cfg.save_tui_settings(next_tui.clone(), &cfg_path))
        {
            Ok(_) => {
                if let Err(error) = sync.host().reload_config(&cfg_path) {
                    state.set_toast(
                        fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                        false,
                    );
                } else if let Some(warning) = loaded.warning {
                    state.set_toast(fmt1(state.lang, Key::ThemeFallbackNotice, &warning), false);
                } else {
                    state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
            }
        }
    }
}

pub fn cycle_language(sync: &HostSync, state: &mut AppState) {
    apply_appearance_change(sync, state, |tui, st| {
        tui.language = match tui.language {
            TuiLanguage::En => TuiLanguage::Zh,
            TuiLanguage::Zh => TuiLanguage::En,
        };
        st.lang_override = None;
    });
}

pub fn cycle_theme(sync: &HostSync, state: &mut AppState, forward: bool) {
    let options = SettingsState::theme_options();
    apply_appearance_change(sync, state, |tui, st| {
        let idx = options.iter().position(|n| n == &tui.theme).unwrap_or(0);
        let len = options.len();
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        tui.theme = options[next].clone();
        st.theme_override = false;
    });
}

pub fn cycle_keymap(sync: &HostSync, state: &mut AppState) {
    apply_appearance_change(sync, state, |tui, st| {
        tui.keymap = match tui.keymap {
            TuiKeymapMode::Default => TuiKeymapMode::Vim,
            TuiKeymapMode::Vim => TuiKeymapMode::Default,
        };
        st.keymap_override = None;
    });
}

pub fn cycle_graphics_protocol(sync: &HostSync, state: &mut AppState) {
    apply_appearance_change(sync, state, |tui, st| {
        tui.graphics_protocol = match tui.graphics_protocol {
            TuiGraphicsProtocol::Auto => TuiGraphicsProtocol::KittyUnicode,
            TuiGraphicsProtocol::KittyUnicode => TuiGraphicsProtocol::Ascii,
            TuiGraphicsProtocol::Ascii => TuiGraphicsProtocol::Auto,
        };
        st.proto_override = false;
    });
}

pub fn toggle_host_shared(sync: &HostSync, state: &mut AppState) {
    apply_host_change(sync, state, |host| {
        host.shared_daemon = !host.shared_daemon;
    });
}

pub fn toggle_host_close_policy(sync: &HostSync, state: &mut AppState) {
    apply_host_change(sync, state, |host| {
        host.on_ui_close = match host.on_ui_close {
            HostUiClosePolicy::Detach => HostUiClosePolicy::AutoStop,
            HostUiClosePolicy::AutoStop => HostUiClosePolicy::Detach,
        };
    });
}

fn apply_host_change<F>(sync: &HostSync, state: &mut AppState, mutate: F)
where
    F: FnOnce(&mut HostDaemonConfig),
{
    let Some(OverlayState::Settings(s)) = &mut state.overlay else {
        return;
    };
    mutate(&mut s.host_draft);
    let next_host = s.host_draft.clone();
    if let (Some(cfg_path), Some(home)) = (state.config_path.clone(), state.home_dir.clone()) {
        match Config::load(&cfg_path, &home)
            .and_then(|cfg| cfg.save_host_daemon_settings(next_host, &cfg_path))
        {
            Ok(_) => {
                if let Err(error) = sync.host().reload_config(&cfg_path) {
                    state.set_toast(
                        fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                        false,
                    );
                } else {
                    state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
            }
        }
    }
}

pub fn promote_selected_candidate(sync: &HostSync, state: &mut AppState) {
    let Some(OverlayState::Settings(s)) = &mut state.overlay else {
        return;
    };
    let keys = s.profile_keys();
    let Some(profile_name) = keys.get(s.routing_profile_idx).cloned() else {
        return;
    };
    let Some(chain) = s.profiles.get_mut(&profile_name) else {
        return;
    };
    if chain.len() < 2 {
        return;
    }
    let idx = if s.routing_candidate_idx == 0 {
        1
    } else {
        s.routing_candidate_idx.min(chain.len() - 1)
    };
    let chosen = chain.remove(idx);
    chain.insert(0, chosen);
    s.routing_candidate_idx = 0;
    let next_profiles = s.profiles.clone();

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
                } else {
                    state.set_toast(text(state.lang, Key::SettingsSavedToast), false);
                }
            }
            Err(error) => {
                state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                );
            }
        }
    }
}

pub fn open_custom_theme_editor(state: &mut AppState) {
    let editor = CustomThemeEditor::load_or_default(state.config_dir.as_deref());
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.custom_theme_editor = Some(editor);
    }
}

pub fn save_custom_theme(sync: &HostSync, state: &mut AppState) {
    let Some(OverlayState::Settings(s)) = &mut state.overlay else {
        return;
    };
    let Some(editor) = s.custom_theme_editor.as_mut() else {
        return;
    };
    let source = editor.to_toml();
    let parsed = parse_theme_toml("custom", &source);
    if let Some(warning) = parsed.warning {
        editor.error = Some(warning);
        return;
    }
    let Some(config_dir) = state.config_dir.clone() else {
        editor.error = Some("configuration directory unavailable".into());
        return;
    };
    let themes_dir = config_dir.join("themes");
    if let Err(error) = fs::create_dir_all(&themes_dir) {
        editor.error = Some(error.to_string());
        return;
    }
    let target = themes_dir.join("custom.toml");
    if let Err(error) = atomic_write_file(&target, source.as_bytes()) {
        editor.error = Some(error);
        return;
    }
    editor.error = None;
    s.custom_theme_editor = None;
    apply_appearance_change(sync, state, |tui, st| {
        tui.theme = "custom".into();
        st.theme_override = false;
    });
}

/// Spawn a non-blocking background thread to probe the selected configured tool.
pub fn trigger_tool_probe(sync: &HostSync, state: &mut AppState, engine_id: String) {
    if let Some(OverlayState::Settings(s)) = &mut state.overlay
        && let Some(row) = s.tools.iter_mut().find(|r| r.id == engine_id)
    {
        if matches!(row.probe, ProbeStatus::Probing) {
            return;
        }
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
    if let Err(error) = sync.host().reload_config(&cfg_path) {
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
        let theme_res = load_theme(&state.theme_spec, state.config_dir.as_deref());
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
    if let Some(OverlayState::Settings(s)) = &mut state.overlay {
        s.tui_draft = loaded.tui;
        s.host_draft = loaded.host;
        s.profiles = sync.host().configured_profiles();
        let custom_descs = sync.host().configured_profile_descriptions();
        s.profile_descriptions = effective_profile_descriptions(&s.profiles, &custom_descs);
        let discovered = discover_protocol_agents(None);
        s.tools = SettingsState::build_tools(&state.configured_engines, discovered);
    }
    if let Some(warning) = theme_warning {
        state.set_toast(fmt1(state.lang, Key::ThemeFallbackNotice, &warning), false);
    } else {
        state.set_toast(text(state.lang, Key::SettingsReloadedToast), false);
    }
}
