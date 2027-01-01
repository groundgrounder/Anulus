//! Host mutations and user-initiated workbench actions.

use super::{
    external_editor::PendingEditorLaunch,
    settings_actions,
    state::{
        AppState, CompactPane, DirtyConfirmKind, Focus, HistoryPreview, LeftTab, NewSessionStep,
        PickerState, PreviewMode, SessionTranscript, SettingsTab, SlashCommand, SubmitAttempt,
        TurnBlock, workspace_role_for,
    },
    sync::HostSync,
};
use crate::i18n::{Key, fmt1, text};
use anulus_core::{
    ProtocolPermissionMode, Role, SessionHistoryEntry, StackCandidate, TurnOrigin,
    agent::{
        AgentEvent, ApprovalDecision, ApprovalId, ItemId, PermissionMode, TurnId, TurnStatus,
        UserInputId, UserInputResponse,
    },
    orchestrator::SessionRequest,
};
use serde_json::Value;

pub fn submit_composer(sync: &mut HostSync, state: &mut AppState) {
    let raw = state.composer.text.trim().to_owned();
    if state.composer.pasted_blocks.is_empty()
        && raw.starts_with('/')
        && execute_slash_line(sync, state, &raw)
    {
        state.composer.clear();
        state.picker = None;
        return;
    }

    if state.is_composer_disabled() {
        return;
    }

    let payload = state.composer.take_payload();
    if payload.trim().is_empty() {
        return;
    }

    let Some(session_id) = state.active_session_id.clone() else {
        state.set_toast(text(state.lang, Key::StatusNoActiveSession), false);
        return;
    };

    if let Err(error) = sync.host().submit_turn(&session_id, payload.clone()) {
        // Restore draft text on send failure so user work is not lost.
        state.composer.text = payload;
        state.composer.cursor = state.composer.text.len();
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
        SlashCommand::Detach => {
            request_quit(state);
        }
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
    state.cancel_armed_until = None;
    let Some(session_id) = state.active_session_id.as_deref() else {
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
    let Some(session_id) = state.active_session_id.clone() else {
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
    let Some(session_id) = state.active_session_id.clone() else {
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
    let Some(session_id) = state.active_session_id.clone() else {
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
    let Some(session_id) = state.active_session_id.clone() else {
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
    let Some(transcript) = state.active_transcript() else {
        return;
    };
    let levels = &transcript.controls.thought_levels;
    if levels.is_empty() {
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
    let Some(transcript) = state.active_transcript() else {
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
    let current = transcript.controls.current_model_id.as_deref();
    let selected = current
        .and_then(|id| items.iter().position(|(item_id, _)| item_id == id))
        .unwrap_or(0);
    state.picker = Some(PickerState::Model { selected, items });
}

pub fn open_thought_picker(state: &mut AppState) {
    let Some(transcript) = state.active_transcript() else {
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
    let current = transcript.controls.current_thought_level_id.as_deref();
    let selected = current
        .and_then(|id| items.iter().position(|(item_id, _)| item_id == id))
        .unwrap_or(0);
    state.picker = Some(PickerState::Thought { selected, items });
}

pub fn open_permission_picker(state: &mut AppState) {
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
    state.picker = Some(PickerState::NewSession {
        step: NewSessionStep::Workspace,
        selected: 0,
        workspace: None,
        workspaces,
        engines,
    });
}

pub fn create_session(
    sync: &mut HostSync,
    state: &mut AppState,
    workspace_id: String,
    engine: String,
) {
    let role = workspace_role_for(&state.overview, &workspace_id).unwrap_or(Role::L2Interactive);
    let mut req = SessionRequest::new(role, workspace_id, "general");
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
            state.select_session(session_id);
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
}

pub fn retry_exited_session(sync: &mut HostSync, state: &mut AppState, session_id: String) {
    let Some(session) = state
        .overview
        .sessions
        .iter()
        .find(|s| s.session_id == session_id)
        .cloned()
    else {
        return;
    };
    let mut req = SessionRequest::new(session.role, session.workspace, "general");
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
            state.select_session(resumed_id);
            state.focus = Focus::Composer;
        }
        Err(error) => state.set_toast(
            fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
            false,
        ),
    }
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
        Ok(_) => {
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

/// Activate a history entry: interactive entries resume live; dispatched child jobs open read-only preview.
pub fn activate_history_entry(
    sync: &mut HostSync,
    state: &mut AppState,
    entry: &SessionHistoryEntry,
) {
    match entry.role {
        Role::L1 | Role::L2Interactive => {
            let mut req = SessionRequest::new(entry.role, entry.workspace.clone(), "general");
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
                    state.select_session(id);
                }
                Err(error) => state.set_toast(
                    fmt1(state.lang, Key::StatusActionFailed, &error.to_string()),
                    false,
                ),
            }
        }
        Role::L3 | Role::Verify | Role::L2Handoff => {
            match sync.host().load_session_transcript(&entry.session_id) {
                Ok(Some(raw)) => {
                    let (transcript, truncated) = decode_preview_transcript(&raw);
                    state.history_preview = Some(HistoryPreview {
                        session_id: entry.session_id.clone(),
                        workspace: entry.workspace.clone(),
                        role: entry.role,
                        title: if entry.title.trim().is_empty() {
                            entry.session_id.clone()
                        } else {
                            entry.title.clone()
                        },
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
                        title: entry.title.clone(),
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
                            AgentEvent::ToolUpdated(anulus_core::agent::ToolUpdate {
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
                    .map(|m| anulus_core::agent::ModelId(m.to_owned()));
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
