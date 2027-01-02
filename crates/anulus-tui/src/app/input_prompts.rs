//! Keyboard handlers for upward inline pickers, approval cards, and multi-question forms.

use super::{
    actions,
    state::{AppState, FieldDraft, NewSessionStep, PickerState, SlashCommand},
    sync::HostSync,
};
use crate::i18n::{Key, TuiLanguage, text};
use anulus_core::{
    ProtocolPermissionMode,
    agent::{ApprovalDecision, ApprovalOptionKind, ApprovalRequest, UserInputFieldKind},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalTone {
    Ok,
    Accent,
    Err,
}

#[derive(Clone, Debug)]
pub struct ApprovalChoiceButton {
    pub label: String,
    pub hotkey: String,
    pub tone: ApprovalTone,
    pub decision: ApprovalDecision,
    pub kind: Option<ApprovalOptionKind>,
}

/// Build the single-source button list for an approval request from `req.options`.
pub fn approval_choices(req: &ApprovalRequest, lang: TuiLanguage) -> Vec<ApprovalChoiceButton> {
    if req.options.is_empty() {
        return vec![
            ApprovalChoiceButton {
                label: text(lang, Key::AllowOnceBtn).to_owned(),
                hotkey: " [y]".into(),
                tone: ApprovalTone::Ok,
                decision: ApprovalDecision::AllowOnce,
                kind: Some(ApprovalOptionKind::AllowOnce),
            },
            ApprovalChoiceButton {
                label: text(lang, Key::AlwaysAllowBtn).to_owned(),
                hotkey: " [a]".into(),
                tone: ApprovalTone::Accent,
                decision: ApprovalDecision::AllowAlways,
                kind: Some(ApprovalOptionKind::AllowAlways),
            },
            ApprovalChoiceButton {
                label: text(lang, Key::DenyBtn).to_owned(),
                hotkey: " [n]".into(),
                tone: ApprovalTone::Err,
                decision: ApprovalDecision::Deny,
                kind: Some(ApprovalOptionKind::RejectOnce),
            },
        ];
    }

    let mut has_reject = false;
    let mut buttons: Vec<ApprovalChoiceButton> = req
        .options
        .iter()
        .enumerate()
        .map(|(idx, opt)| {
            let (tone, default_key) = match opt.kind {
                ApprovalOptionKind::AllowOnce => (ApprovalTone::Ok, Key::AllowOnceBtn),
                ApprovalOptionKind::AllowAlways => (ApprovalTone::Accent, Key::AlwaysAllowBtn),
                ApprovalOptionKind::RejectOnce => {
                    has_reject = true;
                    (ApprovalTone::Err, Key::DenyBtn)
                }
                ApprovalOptionKind::RejectAlways => {
                    has_reject = true;
                    (ApprovalTone::Err, Key::RejectAlwaysBtn)
                }
            };
            let label = localized_option_label(lang, opt.kind, &opt.label, default_key);
            let hotkey = if idx < 9 {
                format!(" [{}]", idx + 1)
            } else {
                String::new()
            };
            ApprovalChoiceButton {
                label,
                hotkey,
                tone,
                decision: ApprovalDecision::Select(idx),
                kind: Some(opt.kind),
            }
        })
        .collect();

    if !has_reject {
        buttons.push(ApprovalChoiceButton {
            label: text(lang, Key::CancelActionBtn).to_owned(),
            hotkey: " [n]".into(),
            tone: ApprovalTone::Err,
            decision: ApprovalDecision::Deny,
            kind: None,
        });
    }
    buttons
}

fn localized_option_label(
    lang: TuiLanguage,
    kind: ApprovalOptionKind,
    raw: &str,
    default_key: Key,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return text(lang, default_key).to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_standard_default = matches!(
        (kind, lower.as_str()),
        (ApprovalOptionKind::AllowOnce, "allow once")
            | (
                ApprovalOptionKind::AllowAlways,
                "always allow" | "allow always"
            )
            | (ApprovalOptionKind::RejectOnce, "deny" | "reject once")
            | (
                ApprovalOptionKind::RejectAlways,
                "reject always" | "always reject"
            )
    );
    if is_standard_default {
        text(lang, default_key).to_owned()
    } else {
        trimmed.to_owned()
    }
}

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
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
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
        KeyCode::Char(ch) if matches!(picker, PickerState::Slash { .. }) && !ctrl && !alt => {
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
            } else {
                state.set_toast(text(state.lang, Key::ModelEmptyLabel), false);
            }
        }
        PickerState::Thought { items, .. } => {
            if let Some((id, _)) = items.into_iter().nth(index) {
                actions::set_thought_level(sync, state, id);
            } else {
                state.set_toast(text(state.lang, Key::ThoughtEmptyLabel), false);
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
                if let Some((ws_id, ws_role)) = workspaces.get(index).cloned() {
                    if !state.is_remote_peer
                        && let Some(peer_id) = state
                            .federation
                            .remote_only_peer(ws_role, &ws_id)
                            .map(str::to_owned)
                    {
                        if !actions::create_session_on_peer(sync, state, &peer_id, ws_id) {
                            state.picker = Some(PickerState::NewSession {
                                step,
                                selected: index,
                                workspace,
                                workspaces,
                                engines,
                            });
                        }
                    } else if engines.len() == 1 {
                        if !actions::create_session(sync, state, ws_id, engines[0].clone()) {
                            state.picker = Some(PickerState::NewSession {
                                step,
                                selected: index,
                                workspace,
                                workspaces,
                                engines,
                            });
                        }
                    } else if engines.is_empty() {
                        state.set_toast(text(state.lang, Key::NewSessionNoTools), false);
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
                if engines.is_empty() {
                    state.set_toast(text(state.lang, Key::NewSessionNoTools), false);
                } else if let (Some(ws_id), Some(engine)) =
                    (workspace.clone(), engines.get(index).cloned())
                    && !actions::create_session(sync, state, ws_id, engine)
                {
                    state.picker = Some(PickerState::NewSession {
                        step,
                        selected: index,
                        workspace,
                        workspaces,
                        engines,
                    });
                }
            }
        },
    }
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
    if !state.composer.is_empty() || state.has_read_only_preview() {
        return false;
    }
    let Some((approval_id, choices)) = state.active_transcript().and_then(|t| {
        let (id, req) = t.pending_approvals.iter().next()?;
        Some((*id, approval_choices(req, state.lang)))
    }) else {
        return false;
    };
    if choices.is_empty() {
        return false;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if ctrl || alt {
        return false;
    }

    match key.code {
        KeyCode::Char(d @ '1'..='9') => {
            let idx = (d as u8 - b'1') as usize;
            if let Some(btn) = choices.get(idx) {
                actions::decide_approval(sync, state, approval_id, btn.decision);
                return true;
            }
            false
        }
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            if let Some(btn) = choices
                .iter()
                .find(|c| c.kind == Some(ApprovalOptionKind::AllowOnce))
            {
                actions::decide_approval(sync, state, approval_id, btn.decision);
                return true;
            }
            false
        }
        KeyCode::Char('a') | KeyCode::Char('A') => {
            if let Some(btn) = choices
                .iter()
                .find(|c| c.kind == Some(ApprovalOptionKind::AllowAlways))
            {
                actions::decide_approval(sync, state, approval_id, btn.decision);
                return true;
            }
            false
        }
        KeyCode::Char('n') | KeyCode::Char('N') => {
            if let Some(btn) = choices
                .iter()
                .find(|c| c.kind == Some(ApprovalOptionKind::RejectOnce))
                .or_else(|| {
                    choices
                        .iter()
                        .find(|c| c.kind == Some(ApprovalOptionKind::RejectAlways))
                })
                .or_else(|| choices.iter().find(|c| c.kind.is_none()))
            {
                actions::decide_approval(sync, state, approval_id, btn.decision);
                return true;
            }
            false
        }
        KeyCode::Left => {
            let len = choices.len();
            state.approval_selected = (state.approval_selected.min(len - 1) + len - 1) % len;
            true
        }
        KeyCode::Right => {
            let len = choices.len();
            state.approval_selected = (state.approval_selected.min(len - 1) + 1) % len;
            true
        }
        KeyCode::Enter if !shift && !has_pending_user_input(state) => {
            let idx = state.approval_selected.min(choices.len() - 1);
            actions::decide_approval(sync, state, approval_id, choices[idx].decision);
            true
        }
        _ => false,
    }
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(b, _)| b)
}

fn insert_at_cursor(s: &mut String, cursor: &mut usize, ch: char) {
    let pos = (*cursor).min(s.chars().count());
    let byte_pos = char_to_byte(s, pos);
    s.insert(byte_pos, ch);
    *cursor = pos + 1;
}

fn backspace_at_cursor(s: &mut String, cursor: &mut usize) {
    let pos = (*cursor).min(s.chars().count());
    if pos == 0 {
        return;
    }
    let start = char_to_byte(s, pos - 1);
    let end = char_to_byte(s, pos);
    s.drain(start..end);
    *cursor = pos - 1;
}

fn delete_at_cursor(s: &mut String, cursor: &mut usize) {
    let len = s.chars().count();
    let pos = (*cursor).min(len);
    if pos >= len {
        return;
    }
    let start = char_to_byte(s, pos);
    let end = char_to_byte(s, pos + 1);
    s.drain(start..end);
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

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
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
    if key.code == KeyCode::Char(' ') && !ctrl && !alt && (is_submit_btn || is_skip_btn) {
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
    let max_opts = match field.kind {
        UserInputFieldKind::Boolean => 2,
        _ => field.options.len() + usize::from(field.allow_other),
    };
    let is_text_like = matches!(
        field.kind,
        UserInputFieldKind::Text | UserInputFieldKind::Integer | UserInputFieldKind::Number
    );
    let in_other = matches!(
        form.drafts.get(field_idx),
        Some(FieldDraft::SingleSelect {
            using_other: true,
            ..
        })
    );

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
        KeyCode::Left if field.kind == UserInputFieldKind::Boolean => {
            form.option_cursor = (form.option_cursor + 1) % 2;
            true
        }
        KeyCode::Right if field.kind == UserInputFieldKind::Boolean => {
            form.option_cursor = (form.option_cursor + 1) % 2;
            true
        }
        KeyCode::Left if is_text_like => {
            if let Some(c) = form.text_cursors.get_mut(field_idx) {
                *c = c.saturating_sub(1);
            }
            true
        }
        KeyCode::Right if is_text_like => {
            let max_len = match form.drafts.get(field_idx) {
                Some(FieldDraft::Text { value }) | Some(FieldDraft::Number { value }) => {
                    value.chars().count()
                }
                _ => 0,
            };
            if let Some(c) = form.text_cursors.get_mut(field_idx) {
                *c = (*c + 1).min(max_len);
            }
            true
        }
        KeyCode::Home if is_text_like => {
            if let Some(c) = form.text_cursors.get_mut(field_idx) {
                *c = 0;
            }
            true
        }
        KeyCode::End if is_text_like => {
            form.sync_cursor_to_end(field_idx);
            true
        }
        KeyCode::Left if in_other => {
            if let Some(c) = form.other_cursors.get_mut(field_idx) {
                *c = c.saturating_sub(1);
            }
            true
        }
        KeyCode::Right if in_other => {
            let max_len = match form.drafts.get(field_idx) {
                Some(FieldDraft::SingleSelect { other_text, .. }) => other_text.chars().count(),
                _ => 0,
            };
            if let Some(c) = form.other_cursors.get_mut(field_idx) {
                *c = (*c + 1).min(max_len);
            }
            true
        }
        KeyCode::Home if in_other => {
            if let Some(c) = form.other_cursors.get_mut(field_idx) {
                *c = 0;
            }
            true
        }
        KeyCode::End if in_other => {
            form.sync_cursor_to_end(field_idx);
            true
        }
        KeyCode::Char(' ') if !ctrl && !alt => {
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
                        if let Some(c) = form.other_cursors.get_mut(field_idx) {
                            insert_at_cursor(other_text, c, ' ');
                        }
                    } else if form.option_cursor < field.options.len() {
                        *selected = Some(form.option_cursor);
                        *using_other = false;
                    } else if field.allow_other {
                        *selected = None;
                        *using_other = true;
                        form.sync_cursor_to_end(field_idx);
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
                    *value = Some(form.option_cursor == 0);
                }
                (UserInputFieldKind::Text, Some(FieldDraft::Text { value })) => {
                    if let Some(c) = form.text_cursors.get_mut(field_idx) {
                        insert_at_cursor(value, c, ' ');
                    }
                }
                _ => {}
            }
            true
        }
        KeyCode::Backspace => {
            form.clear_confirm();
            match form.drafts.get_mut(field_idx) {
                Some(FieldDraft::Text { value }) | Some(FieldDraft::Number { value }) => {
                    if let Some(c) = form.text_cursors.get_mut(field_idx) {
                        backspace_at_cursor(value, c);
                    }
                }
                Some(FieldDraft::SingleSelect {
                    using_other: true,
                    other_text,
                    ..
                }) => {
                    if let Some(c) = form.other_cursors.get_mut(field_idx) {
                        backspace_at_cursor(other_text, c);
                    }
                }
                _ => {}
            }
            true
        }
        KeyCode::Delete => {
            form.clear_confirm();
            match form.drafts.get_mut(field_idx) {
                Some(FieldDraft::Text { value }) | Some(FieldDraft::Number { value }) => {
                    if let Some(c) = form.text_cursors.get_mut(field_idx) {
                        delete_at_cursor(value, c);
                    }
                }
                Some(FieldDraft::SingleSelect {
                    using_other: true,
                    other_text,
                    ..
                }) => {
                    if let Some(c) = form.other_cursors.get_mut(field_idx) {
                        delete_at_cursor(other_text, c);
                    }
                }
                _ => {}
            }
            true
        }
        KeyCode::Char(ch) if !ctrl && !alt => {
            form.clear_confirm();
            match (field.kind, form.drafts.get_mut(field_idx)) {
                (UserInputFieldKind::Boolean, Some(FieldDraft::Boolean { value })) => {
                    match ch.to_ascii_lowercase() {
                        'y' | '1' => {
                            *value = Some(true);
                            form.option_cursor = 0;
                        }
                        'n' | '0' => {
                            *value = Some(false);
                            form.option_cursor = 1;
                        }
                        _ => {}
                    }
                }
                (UserInputFieldKind::Text, Some(FieldDraft::Text { value })) => {
                    if let Some(c) = form.text_cursors.get_mut(field_idx) {
                        insert_at_cursor(value, c, ch);
                    }
                }
                (
                    UserInputFieldKind::Integer | UserInputFieldKind::Number,
                    Some(FieldDraft::Number { value }),
                ) if ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.') => {
                    if let Some(c) = form.text_cursors.get_mut(field_idx) {
                        insert_at_cursor(value, c, ch);
                    }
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
                        if let Some(c) = form.other_cursors.get_mut(field_idx) {
                            insert_at_cursor(other_text, c, ch);
                        }
                    } else if let Some(digit) = ch.to_digit(10)
                        && digit >= 1
                        && (digit as usize) <= field.options.len()
                    {
                        *selected = Some((digit - 1) as usize);
                        *using_other = false;
                    } else if field.allow_other {
                        *selected = None;
                        *using_other = true;
                        if let Some(c) = form.other_cursors.get_mut(field_idx) {
                            insert_at_cursor(other_text, c, ch);
                        }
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
