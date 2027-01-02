//! History session activation, transcript decoding, Quick Jump indexing, and Statistics actions.

use super::{
    actions,
    editor_state::atomic_write_file,
    overlays::{
        OverlayState, QuickJumpCommand, QuickJumpItem, QuickJumpKind, QuickJumpState,
        QuickJumpTarget, SettingsTab, StatsExportFormat, StatsState, StatsWindow,
    },
    settings_actions,
    state::{AppState, CompactPane, HistoryPreview, LeftTab, SessionTranscript},
    sync::HostSync,
};
use crate::i18n::{Key, fmt1, text};
use anulus_core::{
    Role, SessionHistoryEntry, StackCandidate, StatsFilter, TurnOrigin,
    agent::{AgentEvent, ItemId, ModelId, ToolUpdate, TurnId, TurnStatus},
    config::resolve_default_data_dir,
    orchestrator::SessionRequest,
    stats::{export_csv, export_json, export_markdown},
};
use serde_json::Value;
use std::{
    env, fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_QUICK_JUMP_FILES: usize = 1000;

fn push_quick_jump_commands(state: &AppState, items: &mut Vec<QuickJumpItem>) {
    let entries = [
        (
            QuickJumpCommand::OpenSettings,
            Key::QuickJumpCmdSettings,
            Key::QuickJumpCmdSettingsAliases,
        ),
        (
            QuickJumpCommand::OpenStats,
            Key::QuickJumpCmdStats,
            Key::QuickJumpCmdStatsAliases,
        ),
        (
            QuickJumpCommand::CycleTheme,
            Key::QuickJumpCmdCycleTheme,
            Key::QuickJumpCmdCycleThemeAliases,
        ),
        (
            QuickJumpCommand::NewSession,
            Key::QuickJumpCmdNewSession,
            Key::QuickJumpCmdNewSessionAliases,
        ),
        (
            QuickJumpCommand::Detach,
            Key::QuickJumpCmdDetach,
            Key::QuickJumpCmdDetachAliases,
        ),
    ];
    for (cmd, key, alias_key) in entries {
        let label = text(state.lang, key).to_owned();
        let en_alias = text(anulus_core::TuiLanguage::En, alias_key);
        let zh_alias = text(anulus_core::TuiLanguage::Zh, alias_key);
        let search_blob = format!("{} {en_alias} {zh_alias}", label.to_ascii_lowercase());
        items.push(QuickJumpItem {
            kind: QuickJumpKind::Command,
            label,
            detail: String::new(),
            search_blob,
            target: QuickJumpTarget::Command(cmd),
        });
    }
}

pub fn open_quick_jump(sync: &HostSync, state: &mut AppState) {
    let mut items = Vec::new();
    push_quick_jump_commands(state, &mut items);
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
        QuickJumpTarget::Command(cmd) => match cmd {
            QuickJumpCommand::OpenSettings => {
                settings_actions::open_settings(sync, state, SettingsTab::Appearance);
            }
            QuickJumpCommand::OpenStats => open_stats(sync, state),
            QuickJumpCommand::CycleTheme => settings_actions::cycle_theme(sync, state, true),
            QuickJumpCommand::NewSession => actions::open_new_session_picker(sync, state),
            QuickJumpCommand::Detach => actions::request_quit(state),
        },
        QuickJumpTarget::Session(id) => {
            if !state.select_session_guarded(id) {
                state.overlay = Some(OverlayState::QuickJump(qj));
            }
        }
        QuickJumpTarget::History(entry) => {
            if !activate_history_entry(sync, state, &entry) {
                state.overlay = Some(OverlayState::QuickJump(qj));
            }
        }
        QuickJumpTarget::File(path) => settings_actions::open_inspector_path(state, path, None),
    }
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
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let base_stem = format!("anulus-stats-{}-{ts_ms}", stats.window.slug());
    let ext = format.extension();
    let mut target = export_dir.join(format!("{base_stem}.{ext}"));
    let mut suffix = 2u32;
    while target.exists() {
        target = export_dir.join(format!("{base_stem}-{suffix}.{ext}"));
        suffix += 1;
    }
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

/// Activate a history entry: interactive entries resume live; dispatched child jobs open read-only preview.
/// Returns `false` when intercepted by the dirty-buffer confirmation guard.
pub fn activate_history_entry(
    sync: &mut HostSync,
    state: &mut AppState,
    entry: &SessionHistoryEntry,
) -> bool {
    match entry.role {
        Role::L1 | Role::L2Interactive => {
            if !state.confirm_history_resume(entry) {
                return false;
            }
            let profile = match anulus_core::parse_peer_session_id(&entry.session_id) {
                Some((peer_id, _)) => actions::resolve_peer_profile(sync.host(), peer_id),
                None => actions::resolve_default_profile(sync.host()),
            };
            let mut req = SessionRequest::new(entry.role, entry.workspace.clone(), profile);
            req.stack_override.push(StackCandidate {
                engine: entry.engine.clone(),
                model: entry.model.clone(),
                model_family: None,
                thought_level: None,
            });
            match sync.host().resume_history_session(&entry.session_id, req) {
                Ok(id) => {
                    state.history_preview = None;
                    state.left_tab = LeftTab::Workspaces;
                    state.set_toast(text(state.lang, Key::StatusSessionResumed), false);
                    sync.poll(state);
                    state.select_confirmed_session(id);
                }
                Err(error) => state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                ),
            }
            true
        }
        Role::L3 | Role::Verify | Role::L2Handoff => {
            let fallback_title = if entry.title.trim().is_empty() {
                entry.session_id.clone()
            } else {
                entry.title.clone()
            };
            match sync.host().load_session_transcript(&entry.session_id) {
                Ok(Some(raw)) => {
                    let (transcript, truncated) = decode_preview_transcript(&raw);
                    state.history_preview = Some(HistoryPreview {
                        session_id: entry.session_id.clone(),
                        workspace: entry.workspace.clone(),
                        role: entry.role,
                        title: fallback_title,
                        engine: entry.engine.clone(),
                        model: entry.model.clone(),
                        transcript,
                        truncated,
                    });
                    state.compact_pane = CompactPane::Session;
                    state.set_toast(text(state.lang, Key::StatusPreviewLoaded), false);
                }
                Ok(None) => {
                    state.history_preview = Some(HistoryPreview {
                        session_id: entry.session_id.clone(),
                        workspace: entry.workspace.clone(),
                        role: entry.role,
                        title: fallback_title,
                        engine: entry.engine.clone(),
                        model: entry.model.clone(),
                        transcript: SessionTranscript::default(),
                        truncated: false,
                    });
                    state.compact_pane = CompactPane::Session;
                    state.set_toast(text(state.lang, Key::StatusPreviewEmpty), false);
                }
                Err(error) => state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                ),
            }
            true
        }
    }
}

/// Decode a persisted v1 transcript JSON payload into a read-only `SessionTranscript`.
pub fn decode_preview_transcript(raw: &str) -> (SessionTranscript, bool) {
    let mut transcript = SessionTranscript::default();
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return (transcript, false);
    };
    let truncated = value
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let Some(entries) = value.get("entries").and_then(Value::as_array) else {
        return (transcript, truncated);
    };
    let mut turn_serial: u64 = 0;
    let mut item_serial: u64 = 0;
    for entry in entries {
        match entry.get("kind").and_then(Value::as_str) {
            Some("user") => {
                if let Some(body) = entry.get("text").and_then(Value::as_str) {
                    turn_serial += 1;
                    transcript.apply_event(anulus_core::HostSessionEvent::TurnSubmitted {
                        turn: TurnId(turn_serial),
                        text: body.to_owned(),
                        origin: TurnOrigin::User,
                    });
                }
            }
            Some("governance") => {
                if let Some(body) = entry.get("text").and_then(Value::as_str) {
                    turn_serial += 1;
                    let origin = match entry.get("origin").and_then(Value::as_str) {
                        Some("dispatch") => TurnOrigin::Dispatch,
                        Some("receipt") => TurnOrigin::Receipt,
                        Some("reply") => TurnOrigin::Reply,
                        _ => TurnOrigin::User,
                    };
                    transcript.apply_event(anulus_core::HostSessionEvent::TurnSubmitted {
                        turn: TurnId(turn_serial),
                        text: body.to_owned(),
                        origin,
                    });
                }
            }
            Some("assistant") => {
                if turn_serial == 0 {
                    turn_serial = 1;
                }
                let turn = TurnId(turn_serial);
                transcript.apply_event(anulus_core::HostSessionEvent::Agent(
                    AgentEvent::TurnStarted { turn },
                ));
                if let Some(thoughts) = entry.get("thoughts").and_then(Value::as_array) {
                    for thought in thoughts.iter().filter_map(Value::as_str) {
                        item_serial += 1;
                        transcript.apply_event(anulus_core::HostSessionEvent::Agent(
                            AgentEvent::ThoughtDelta {
                                turn,
                                item: ItemId(item_serial),
                                text: thought.to_owned(),
                            },
                        ));
                    }
                }
                if let Some(tools) = entry.get("tools").and_then(Value::as_array) {
                    for tool in tools {
                        item_serial += 1;
                        let content = tool
                            .get("output")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(|s| vec![s.to_owned()])
                            .unwrap_or_default();
                        transcript.apply_event(anulus_core::HostSessionEvent::Agent(
                            AgentEvent::ToolUpdated(ToolUpdate {
                                turn,
                                item: ItemId(item_serial),
                                kind: tool.get("kind").and_then(Value::as_str).map(str::to_owned),
                                title: tool.get("title").and_then(Value::as_str).map(str::to_owned),
                                status: tool
                                    .get("status")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                structured_content: Vec::new(),
                                content,
                                subagent: None,
                            }),
                        ));
                    }
                }
                if let Some(body) = entry.get("text").and_then(Value::as_str)
                    && !body.is_empty()
                {
                    item_serial += 1;
                    transcript.apply_event(anulus_core::HostSessionEvent::Agent(
                        AgentEvent::TextDelta {
                            turn,
                            item: ItemId(item_serial),
                            text: body.to_owned(),
                        },
                    ));
                }
                let status = match entry.get("status").and_then(Value::as_str) {
                    Some("cancelled") => TurnStatus::Cancelled,
                    Some("failed") => TurnStatus::Failed,
                    _ => TurnStatus::Completed,
                };
                let resolved_model = entry
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|m| ModelId(m.to_owned()));
                transcript.apply_event(anulus_core::HostSessionEvent::Agent(
                    AgentEvent::TurnFinished {
                        turn,
                        status,
                        usage: None,
                        resolved_model,
                    },
                ));
            }
            _ => {}
        }
    }
    (transcript, truncated)
}
