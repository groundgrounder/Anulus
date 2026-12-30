//! Keyboard, bracketed-paste, and mouse event dispatch.

use super::{
    actions,
    state::{
        AppState, CompactPane, FieldDraft, Focus, LeftTab, NewSessionStep, PickerState,
        SlashCommand,
    },
    sync::HostSync,
};
use crate::ui::layout::{HitAction, HitMap};
use anulus_core::{
    ProtocolPermissionMode,
    agent::{ApprovalDecision, UserInputFieldKind},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};

pub fn handle_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    if key.kind == KeyEventKind::Release {
        return false;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    // Global detach shortcut (never terminates shared daemon sessions).
    if ctrl && matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) {
        state.should_quit = true;
        return true;
    }

    // Pane visibility toggles.
    if ctrl && matches!(key.code, KeyCode::Char('b') | KeyCode::Char('B')) {
        state.left_visible = !state.left_visible;
        return true;
    }
    if ctrl && matches!(key.code, KeyCode::Char('\\')) {
        state.right_visible = !state.right_visible;
        return true;
    }
    if alt {
        match key.code {
            KeyCode::Char('1') => {
                state.compact_pane = CompactPane::Workspaces;
                state.left_visible = true;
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
                state.focus = Focus::Files;
                return true;
            }
            KeyCode::Enter if !state.is_composer_disabled() && state.picker.is_none() => {
                state.composer.insert_newline();
                return true;
            }
            _ => {}
        }
    }

    // Active upward inline picker intercepts navigation keys.
    if state.picker.is_some() {
        return handle_picker_key(sync, state, key);
    }

    // Esc stops the running turn when no picker is open.
    if key.code == KeyCode::Esc {
        if state.history_preview.is_some() {
            state.history_preview = None;
            return true;
        }
        actions::cancel_turn(sync, state);
        return true;
    }

    // Global model / thought shortcuts.
    if ctrl && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
        actions::open_model_picker(state);
        return true;
    }
    if key.code == KeyCode::BackTab && !has_pending_user_input(state) {
        actions::cycle_thought_level(sync, state);
        return true;
    }

    // Pending approval quick keys when composer is empty (y / a / n or 1 / 2 / 3).
    if state.composer.is_empty()
        && state.history_preview.is_none()
        && let Some(approval_id) = active_approval_id(state)
    {
        let decision = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Char('1') => {
                Some(ApprovalDecision::AllowOnce)
            }
            KeyCode::Char('a') | KeyCode::Char('A') | KeyCode::Char('2') => {
                Some(ApprovalDecision::AllowAlways)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('3') => {
                Some(ApprovalDecision::Deny)
            }
            _ => None,
        };
        if let Some(decision) = decision {
            actions::decide_approval(sync, state, approval_id, decision);
            return true;
        }
    }

    // Active multi-question user input prompt takes precedence over the composer.
    if state.history_preview.is_none() && has_pending_user_input(state) {
        return handle_user_input_key(sync, state, key);
    }

    // `q` in empty composer detaches cleanly.
    if key.code == KeyCode::Char('q') && !ctrl && !alt && state.composer.is_empty() {
        state.should_quit = true;
        return true;
    }

    // Stream scrolling via PageUp / PageDown.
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
    match key.code {
        KeyCode::Enter if shift || alt => {
            state.composer.insert_newline();
            true
        }
        KeyCode::Enter => {
            actions::submit_composer(sync, state);
            true
        }
        KeyCode::Backspace => {
            state.composer.backspace();
            sync_slash_picker(state);
            true
        }
        KeyCode::Delete => {
            state.composer.delete();
            sync_slash_picker(state);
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
            sync_slash_picker(state);
            true
        }
        _ => false,
    }
}

pub fn handle_paste(state: &mut AppState, raw: &str) -> bool {
    if state.is_composer_disabled() {
        return false;
    }
    state.composer.handle_paste(raw);
    true
}

pub fn handle_mouse(
    sync: &mut HostSync,
    state: &mut AppState,
    mouse: MouseEvent,
    hits: &HitMap,
) -> bool {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.scroll_from_bottom = transcript.scroll_from_bottom.saturating_add(3);
                return true;
            }
            false
        }
        MouseEventKind::ScrollDown => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.scroll_from_bottom = transcript.scroll_from_bottom.saturating_sub(3);
                return true;
            }
            false
        }
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
            let Some(action) = hits.hit_test(mouse.column, mouse.row).cloned() else {
                return false;
            };
            dispatch_hit(sync, state, action);
            true
        }
        _ => false,
    }
}

fn dispatch_hit(sync: &mut HostSync, state: &mut AppState, action: HitAction) {
    match action {
        HitAction::SelectLeftTab(tab) => {
            state.left_tab = tab;
            if tab == LeftTab::History {
                sync.refresh_history(state);
            }
        }
        HitAction::SelectCompactPane(pane) => {
            state.compact_pane = pane;
            state.focus = match pane {
                CompactPane::Workspaces => Focus::Sidebar,
                CompactPane::Session => Focus::Composer,
                CompactPane::Files => Focus::Files,
            };
        }
        HitAction::OpenNewSession => actions::open_new_session_picker(sync, state),
        HitAction::SelectSession(id) => state.select_session(id),
        HitAction::RetryExited(id) => actions::retry_exited_session(sync, state, id),
        HitAction::DismissExited(id) => actions::dismiss_exited_session(sync, state, id),
        HitAction::ConfirmDispatch { job_id, allow } => {
            actions::confirm_dispatch(sync, state, job_id, allow);
        }
        HitAction::DismissReceipt(id) => actions::dismiss_receipt(sync, state, id),
        HitAction::ActivateHistory(entry) => actions::activate_history_entry(sync, state, &entry),
        HitAction::CloseHistoryPreview => state.history_preview = None,
        HitAction::ToggleThought { turn, thought } => {
            if let Some(transcript) = state.active_transcript_mut() {
                transcript.toggle_thought(turn, thought);
            }
        }
        HitAction::DecideApproval { id, decision } => {
            actions::decide_approval(sync, state, id, decision);
        }
        HitAction::SelectInputOption {
            input_id,
            field,
            option,
            multi,
        } => {
            if let Some(transcript) = state.active_transcript_mut()
                && let Some(form) = transcript.pending_user_inputs.get_mut(&input_id)
            {
                form.clear_confirm();
                form.field_cursor = field;
                match form.drafts.get_mut(field) {
                    Some(FieldDraft::SingleSelect {
                        selected,
                        using_other,
                        ..
                    }) => {
                        *selected = Some(option);
                        *using_other = false;
                    }
                    Some(FieldDraft::MultiSelect { selected }) if multi => {
                        if !selected.insert(option) {
                            selected.remove(&option);
                        }
                    }
                    Some(FieldDraft::Boolean { value }) => {
                        *value = Some(option == 0);
                    }
                    _ => {}
                }
            }
        }
        HitAction::SelectInputOther { input_id, field } => {
            if let Some(transcript) = state.active_transcript_mut()
                && let Some(form) = transcript.pending_user_inputs.get_mut(&input_id)
            {
                form.clear_confirm();
                form.field_cursor = field;
                if let Some(FieldDraft::SingleSelect {
                    selected,
                    using_other,
                    ..
                }) = form.drafts.get_mut(field)
                {
                    *selected = None;
                    *using_other = true;
                }
            }
        }
        HitAction::SubmitUserInput(id) => actions::submit_user_input(sync, state, id),
        HitAction::SkipUserInput(id) => actions::skip_user_input(sync, state, id),
        HitAction::WithdrawQueued(id) => actions::withdraw_queued_turn(sync, state, id),
        HitAction::RemovePaste(id) => state.composer.remove_paste(id),
        HitAction::OpenModelPicker => actions::open_model_picker(state),
        HitAction::OpenThoughtPicker => actions::open_thought_picker(state),
        HitAction::OpenPermissionPicker => actions::open_permission_picker(state),
        HitAction::PickItem(index) => apply_picker_choice(sync, state, index),
        HitAction::OpenInspectorFile(path) => state.inspector.open_file(path),
        HitAction::InspectorBack => state.inspector.clear_preview(),
        HitAction::SelectWorkspace(ws_id) => {
            state.selected_workspace = Some(ws_id);
            if state.left_tab == LeftTab::History {
                sync.refresh_history(state);
            }
            state.refresh_inspector_root();
        }
    }
}

fn sync_slash_picker(state: &mut AppState) {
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

fn handle_picker_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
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

fn apply_picker_choice(sync: &mut HostSync, state: &mut AppState, index: usize) {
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

fn active_approval_id(state: &AppState) -> Option<anulus_core::agent::ApprovalId> {
    state
        .active_transcript()?
        .pending_approvals
        .keys()
        .next()
        .copied()
}

fn has_pending_user_input(state: &AppState) -> bool {
    state
        .active_transcript()
        .is_some_and(|t| !t.pending_user_inputs.is_empty())
}

fn handle_user_input_key(sync: &mut HostSync, state: &mut AppState, key: KeyEvent) -> bool {
    let Some(input_id) = state
        .active_transcript()
        .and_then(|t| t.pending_user_inputs.keys().next().copied())
    else {
        return false;
    };

    if key.code == KeyCode::Enter {
        actions::submit_user_input(sync, state, input_id);
        return true;
    }

    let Some(transcript) = state.active_transcript_mut() else {
        return false;
    };
    let Some(form) = transcript.pending_user_inputs.get_mut(&input_id) else {
        return false;
    };

    match key.code {
        KeyCode::Tab => {
            form.next_field();
            return true;
        }
        KeyCode::BackTab => {
            form.prev_field();
            return true;
        }
        _ => {}
    }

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
                (UserInputFieldKind::MultiSelect, Some(FieldDraft::MultiSelect { selected })) => {
                    if form.option_cursor < field.options.len()
                        && !selected.insert(form.option_cursor)
                    {
                        selected.remove(&form.option_cursor);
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
                ) => {
                    if ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.') {
                        value.push(ch);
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
