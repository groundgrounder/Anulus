//! Keyboard handlers for upward inline pickers, approval cards, and multi-question forms.

use super::{
    actions,
    state::{AppState, FieldDraft, NewSessionStep, PickerState, SlashCommand},
    sync::HostSync,
};
use anulus_core::{
    ProtocolPermissionMode,
    agent::{ApprovalDecision, ApprovalId, UserInputFieldKind},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(crate) fn sync_slash_picker(state: &mut AppState) {
    if state.composer.pasted_blocks.is_empty()
        && state.composer.text.starts_with('/')
        && !state.composer.text.contains(' ')
        && !state.composer.text.contains('\n')
    {
        state.picker = Some(PickerState::Slash {
            selected: 0,
            filter: state.composer.text.clone(),
        });
    } else if matches!(state.picker, Some(PickerState::Slash { .. })) {
        state.picker = None;
    }
}

pub(crate) fn handle_picker_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    if key.code == KeyCode::Esc {
        state.picker = None;
        return true;
    }
    let Some(picker) = state.picker.as_mut() else {
        return false;
    };
    let count = match picker {
        PickerState::Model { items, .. } | PickerState::Thought { items, .. } => items.len(),
        PickerState::Permission { .. } => 2,
        PickerState::Slash { filter, .. } => SlashCommand::filtered(filter).len(),
        PickerState::NewSession {
            step,
            workspaces,
            engines,
            ..
        } => match step {
            NewSessionStep::Workspace => workspaces.len(),
            NewSessionStep::Tool => engines.len(),
        },
    };
    match key.code {
        KeyCode::Up => {
            let sel = picker_selected_mut(picker);
            if count > 0 {
                *sel = (*sel + count - 1) % count;
            }
            true
        }
        KeyCode::Down => {
            let sel = picker_selected_mut(picker);
            if count > 0 {
                *sel = (*sel + 1) % count;
            }
            true
        }
        KeyCode::Enter => {
            let sel = *picker_selected_mut(picker);
            apply_picker_choice(sync, state, sel);
            true
        }
        KeyCode::Backspace if matches!(picker, PickerState::Slash { .. }) => {
            state.composer.backspace();
            sync_slash_picker(state);
            true
        }
        KeyCode::Char(ch)
            if matches!(picker, PickerState::Slash { .. })
                && !key.modifiers.contains(KeyModifiers::CONTROL) =>
        {
            if ch == ' ' {
                state.composer.insert_char(ch);
                state.picker = None;
            } else {
                state.composer.insert_char(ch);
                sync_slash_picker(state);
            }
            true
        }
        _ => true,
    }
}

fn picker_selected_mut(picker: &mut PickerState) -> &mut usize {
    match picker {
        PickerState::Model { selected, .. }
        | PickerState::Thought { selected, .. }
        | PickerState::Permission { selected }
        | PickerState::Slash { selected, .. }
        | PickerState::NewSession { selected, .. } => selected,
    }
}

pub(crate) fn apply_picker_choice(sync: &mut HostSync, state: &mut AppState, index: usize) {
    let Some(picker) = state.picker.take() else {
        return;
    };
    match picker {
        PickerState::Model { items, .. } => {
            if let Some((id, _)) = items.into_iter().nth(index) {
                actions::set_model(sync, state, id);
            }
        }
        PickerState::Thought { items, .. } => {
            if let Some((id, _)) = items.into_iter().nth(index) {
                actions::set_thought_level(sync, state, id);
            }
        }
        PickerState::Permission { .. } => {
            let mode = if index == 0 {
                ProtocolPermissionMode::Interactive
            } else {
                ProtocolPermissionMode::AutoApprove
            };
            actions::set_permission_mode(sync, state, mode);
        }
        PickerState::Slash { filter, .. } => {
            let cmds = SlashCommand::filtered(&filter);
            if let Some(cmd) = cmds.get(index).copied() {
                actions::run_slash_command(sync, state, cmd);
            }
        }
        PickerState::NewSession {
            step,
            workspace,
            workspaces,
            engines,
            ..
        } => match step {
            NewSessionStep::Workspace => {
                if let Some((ws_id, _)) = workspaces.get(index).cloned() {
                    if engines.len() == 1 {
                        actions::create_session(sync, state, ws_id, engines[0].clone());
                    } else {
                        state.picker = Some(PickerState::NewSession {
                            step: NewSessionStep::Tool,
                            selected: 0,
                            workspace: Some(ws_id),
                            workspaces,
                            engines,
                        });
                    }
                }
            }
            NewSessionStep::Tool => {
                if let (Some(ws_id), Some(engine)) = (workspace, engines.get(index).cloned()) {
                    actions::create_session(sync, state, ws_id, engine);
                }
            }
        },
    }
}

pub(crate) fn active_approval_id(state: &AppState) -> Option<ApprovalId> {
    state
        .active_transcript()?
        .pending_approvals
        .keys()
        .next()
        .copied()
}

pub(crate) fn has_pending_user_input(state: &AppState) -> bool {
    state
        .active_transcript()
        .is_some_and(|t| !t.pending_user_inputs.is_empty())
}

pub(crate) fn clear_confirm_blank_optional(state: &mut AppState) -> bool {
    let Some(transcript) = state.active_transcript_mut() else {
        return false;
    };
    let Some(form) = transcript.pending_user_inputs.values_mut().next() else {
        return false;
    };
    if form.confirm_blank_optional {
        form.clear_confirm();
        return true;
    }
    false
}

pub(crate) fn handle_approval_key(
    sync: &mut HostSync,
    state: &mut AppState,
    key: KeyEvent,
) -> bool {
    if !state.composer.is_empty() || state.history_preview.is_some() {
        return false;
    }
    let Some(approval_id) = active_approval_id(state) else {
        return false;
    };
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if ctrl || alt {
        return false;
    }

    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Char('1') => {
            actions::decide_approval(sync, state, approval_id, ApprovalDecision::AllowOnce);
            true
        }
        KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('2') => {
            actions::decide_approval(sync, state, approval_id, ApprovalDecision::AllowAlways);
            true
        }
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('3') => {
            actions::decide_approval(sync, state, approval_id, ApprovalDecision::Deny);
            true
        }
        KeyCode::Left => {
            state.approval_selected = (state.approval_selected + 2) % 3;
            true
        }
        KeyCode::Right => {
            state.approval_selected = (state.approval_selected + 1) % 3;
            true
        }
        KeyCode::Enter if !shift && !has_pending_user_input(state) => {
            let decision = match state.approval_selected {
                0 => ApprovalDecision::AllowOnce,
                1 => ApprovalDecision::AllowAlways,
                _ => ApprovalDecision::Deny,
            };
            actions::decide_approval(sync, state, approval_id, decision);
            true
        }
        _ => false,
    }
}

pub(crate) fn handle_user_input_key(
    sync: &mut HostSync,
    state: &mut AppState,
    key: KeyEvent,
) -> bool {
    let Some(input_id) = state
        .active_transcript()
        .and_then(|t| t.pending_user_inputs.keys().next().copied())
    else {
        return false;
    };

    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && shift) {
        if let Some(form) = state
            .active_transcript_mut()
            .and_then(|t| t.pending_user_inputs.get_mut(&input_id))
        {
            form.prev_field();
        }
        return true;
    }
    if key.code == KeyCode::Tab {
        if let Some(form) = state
            .active_transcript_mut()
            .and_then(|t| t.pending_user_inputs.get_mut(&input_id))
        {
            form.next_field();
        }
        return true;
    }

    let (is_submit_btn, is_skip_btn) = state
        .active_transcript()
        .and_then(|t| t.pending_user_inputs.get(&input_id))
        .map_or((false, false), |f| {
            (f.is_submit_focused(), f.is_skip_focused())
        });

    if key.code == KeyCode::Enter {
        if is_skip_btn {
            actions::skip_user_input(sync, state, input_id);
        } else {
            actions::submit_user_input(sync, state, input_id);
        }
        return true;
    }
    if key.code == KeyCode::Char(' ') && (is_submit_btn || is_skip_btn) {
        if is_skip_btn {
            actions::skip_user_input(sync, state, input_id);
        } else {
            actions::submit_user_input(sync, state, input_id);
        }
        return true;
    }

    let Some(transcript) = state.active_transcript_mut() else {
        return false;
    };
    let Some(form) = transcript.pending_user_inputs.get_mut(&input_id) else {
        return false;
    };
    let field_idx = form.field_cursor;
    let Some(field) = form.request.fields.get(field_idx).cloned() else {
        return false;
    };
    let max_opts = field.options.len() + usize::from(field.allow_other);

    match key.code {
        KeyCode::Up => {
            if max_opts > 0 {
                form.option_cursor = (form.option_cursor + max_opts - 1) % max_opts;
            }
            true
        }
        KeyCode::Down => {
            if max_opts > 0 {
                form.option_cursor = (form.option_cursor + 1) % max_opts;
            }
            true
        }
        KeyCode::Char(' ') => {
            form.clear_confirm();
            match (field.kind, form.drafts.get_mut(field_idx)) {
                (
                    UserInputFieldKind::SingleSelect,
                    Some(FieldDraft::SingleSelect {
                        selected,
                        using_other,
                        other_text,
                    }),
                ) => {
                    if *using_other {
                        other_text.push(' ');
                    } else if form.option_cursor < field.options.len() {
                        *selected = Some(form.option_cursor);
                        *using_other = false;
                    } else if field.allow_other {
                        *selected = None;
                        *using_other = true;
                    }
                }
                (UserInputFieldKind::MultiSelect, Some(FieldDraft::MultiSelect { selected }))
                    if form.option_cursor < field.options.len() =>
                {
                    if selected.contains(&form.option_cursor) {
                        selected.remove(&form.option_cursor);
                    } else {
                        selected.insert(form.option_cursor);
                    }
                }
                (UserInputFieldKind::Boolean, Some(FieldDraft::Boolean { value })) => {
                    *value = Some(!value.unwrap_or(false));
                }
                (UserInputFieldKind::Text, Some(FieldDraft::Text { value })) => {
                    value.push(' ');
                }
                _ => {}
            }
            true
        }
        KeyCode::Backspace => {
            form.clear_confirm();
            match form.drafts.get_mut(field_idx) {
                Some(FieldDraft::Text { value }) | Some(FieldDraft::Number { value }) => {
                    value.pop();
                }
                Some(FieldDraft::SingleSelect {
                    using_other: true,
                    other_text,
                    ..
                }) => {
                    other_text.pop();
                }
                _ => {}
            }
            true
        }
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            form.clear_confirm();
            match (field.kind, form.drafts.get_mut(field_idx)) {
                (UserInputFieldKind::Boolean, Some(FieldDraft::Boolean { value })) => {
                    match ch.to_ascii_lowercase() {
                        'y' | '1' => *value = Some(true),
                        'n' | '0' => *value = Some(false),
                        _ => {}
                    }
                }
                (UserInputFieldKind::Text, Some(FieldDraft::Text { value })) => value.push(ch),
                (
                    UserInputFieldKind::Integer | UserInputFieldKind::Number,
                    Some(FieldDraft::Number { value }),
                ) if ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.') => {
                    value.push(ch);
                }
                (
                    UserInputFieldKind::SingleSelect,
                    Some(FieldDraft::SingleSelect {
                        selected,
                        using_other,
                        other_text,
                    }),
                ) => {
                    if *using_other && field.allow_other {
                        other_text.push(ch);
                    } else if let Some(digit) = ch.to_digit(10)
                        && digit >= 1
                        && (digit as usize) <= field.options.len()
                    {
                        *selected = Some((digit - 1) as usize);
                        *using_other = false;
                    } else if field.allow_other {
                        *selected = None;
                        *using_other = true;
                        other_text.push(ch);
                    }
                }
                (UserInputFieldKind::MultiSelect, Some(FieldDraft::MultiSelect { selected })) => {
                    if let Some(digit) = ch.to_digit(10)
                        && digit >= 1
                        && (digit as usize) <= field.options.len()
                    {
                        let idx = (digit - 1) as usize;
                        if !selected.insert(idx) {
                            selected.remove(&idx);
                        }
                    }
                }
                _ => {}
            }
            true
        }
        _ => false,
    }
}
