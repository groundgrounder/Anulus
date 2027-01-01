//! Frameless `❯` composer, live plan/queue strips, upward inline pickers, and flat statusline.

use super::{
    layout::{
        Breakpoint, HitAction, HitMap, display_width, fill_rect, put_rule, put_text,
        slice_from_display_col, truncate_width,
    },
    sidebar::{session_state_color, session_state_key},
};
use crate::{
    app::{
        input_rails::count_stream_turn_targets,
        state::{AppState, CompactPane, Focus, NewSessionStep, PickerState, SlashCommand, VimMode},
    },
    i18n::{Key, fmt1, role_badge, text},
};
use anulus_core::{ProtocolPermissionMode, TuiKeymapMode, agent::PlanEntryStatus};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

/// Compute required height for the bottom composer zone (divider + strips + picker + input + meta).
pub fn composer_height(state: &AppState, max_height: u16) -> u16 {
    let mut rows: u16 = 3; // divider + input line + meta line
    if let Some(transcript) = state.active_transcript()
        && state.history_preview.is_none()
    {
        if !transcript.plan.is_empty() {
            rows = rows.saturating_add(1 + transcript.plan.len().min(6) as u16);
        }
        if !transcript.queued_turns.is_empty() {
            rows = rows.saturating_add(transcript.queued_turns.len().min(3) as u16);
        }
    }
    if !state.composer.pasted_blocks.is_empty() {
        rows = rows.saturating_add(1);
    }
    if let Some(picker) = &state.picker {
        let count = picker_item_count(picker).clamp(1, 8);
        rows = rows.saturating_add(1 + count as u16);
    }
    let text_lines = state.composer.text.split('\n').count().clamp(1, 5) as u16;
    rows = rows.saturating_add(text_lines.saturating_sub(1));
    rows.min(max_height.saturating_sub(3).max(3))
}

fn picker_item_count(picker: &PickerState) -> usize {
    match picker {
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
    }
}

/// Render the bottom composer zone and return the terminal cursor coordinates when editable.
pub fn render_composer(
    state: &AppState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    fill_rect(buf, area, theme.base, theme.fg);
    if area.height == 0 || area.width < 12 {
        return None;
    }

    let mut y = area.top();
    let bottom = area.bottom();
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;

    // Single thin horizontal rule separating stream and composer
    put_rule(buf, area.left(), y, area.width, theme.rule, theme.base);
    y += 1;

    // Live execution plan checklist strip
    if state.history_preview.is_none()
        && let Some(transcript) = state.active_transcript()
        && !transcript.plan.is_empty()
        && y < bottom
    {
        put_text(
            buf,
            area.left() + 2,
            y,
            max_x,
            text(state.lang, Key::PlanTitle),
            Style::default().fg(theme.muted).bg(theme.base),
        );
        y += 1;
        for entry in transcript.plan.iter().take(6) {
            if y >= bottom.saturating_sub(2) {
                break;
            }
            let (glyph, color) = match entry.status {
                PlanEntryStatus::Pending => ("○", theme.muted),
                PlanEntryStatus::InProgress => ("◐", theme.accent),
                PlanEntryStatus::Completed => ("●", theme.ok),
                PlanEntryStatus::Skipped => ("⊘", theme.muted),
                PlanEntryStatus::Failed => ("×", theme.err),
            };
            put_text(
                buf,
                area.left() + 2,
                y,
                max_x,
                glyph,
                Style::default().fg(color).bg(theme.base),
            );
            put_text(
                buf,
                area.left() + 4,
                y,
                max_x,
                &truncate_width(&entry.content, inner_w.saturating_sub(2)),
                Style::default().fg(theme.fg_secondary).bg(theme.base),
            );
            y += 1;
        }
    }

    // Queued user turns strip with withdraw action
    if state.history_preview.is_none()
        && let Some(transcript) = state.active_transcript()
        && !transcript.queued_turns.is_empty()
    {
        let q_base = if state.focus == Focus::Stream && state.stream_target_idx.is_some() {
            count_stream_turn_targets(state)
        } else {
            0
        };
        for (q_idx, queued) in transcript.queued_turns.iter().take(3).enumerate() {
            if y >= bottom.saturating_sub(2) {
                break;
            }
            let is_focused =
                state.focus == Focus::Stream && state.stream_target_idx == Some(q_base + q_idx);
            let bg = if is_focused {
                theme.surface
            } else {
                theme.base
            };
            if is_focused {
                fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, theme.fg);
            }
            let withdraw = text(state.lang, Key::WithdrawBtn);
            let ww = display_width(withdraw) as u16;
            let marker = if is_focused { "› " } else { "" };
            let prefix = format!("{marker}{}: ", text(state.lang, Key::QueuedLabel));
            let line = format!("{prefix}{}", queued.text.replace('\n', " "));
            let text_budget = inner_w.saturating_sub(ww as usize + 2);
            put_text(
                buf,
                area.left() + 2,
                y,
                max_x,
                &truncate_width(&line, text_budget),
                Style::default()
                    .fg(if is_focused { theme.fg } else { theme.muted })
                    .bg(bg),
            );
            let wx = max_x.saturating_sub(ww);
            let w_style = if is_focused {
                Style::default()
                    .fg(theme.accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(theme.warn).bg(bg)
            };
            let end = put_text(buf, wx, y, max_x, withdraw, w_style);
            hits.push(
                Rect::new(wx, y, end.saturating_sub(wx), 1),
                HitAction::WithdrawQueued(queued.id),
            );
            y += 1;
        }
    }

    // Upward inline frameless picker
    if let Some(picker) = &state.picker
        && y < bottom.saturating_sub(2)
    {
        y = render_picker(state, picker, area, y, bottom.saturating_sub(2), buf, hits);
    }

    // Folded pasted chips row
    if !state.composer.pasted_blocks.is_empty() && y < bottom.saturating_sub(1) {
        let mut cx = area.left() + 4;
        for block in &state.composer.pasted_blocks {
            let chip = fmt1(
                state.lang,
                Key::PastedChipLabel,
                &block.line_count.to_string(),
            );
            let start = cx;
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                &chip,
                Style::default().fg(theme.link).bg(theme.chip_bg),
            );
            hits.push(
                Rect::new(start, y, cx.saturating_sub(start), 1),
                HitAction::RemovePaste(block.id),
            );
            cx = cx.saturating_add(1);
        }
        y += 1;
    }

    // Prompt input row(s)
    let meta_y = bottom.saturating_sub(1);
    let disabled = state.is_composer_disabled();
    let glyph_color = if disabled || state.focus != Focus::Composer {
        theme.muted
    } else {
        theme.accent
    };
    let mut cursor_pos = None;
    hits.push(
        Rect::new(area.left(), y, area.width, meta_y.saturating_sub(y)),
        HitAction::FocusComposer,
    );

    if y < meta_y {
        if let Some(vim_prompt) = state.vim.prompt_text() {
            let end = put_text(
                buf,
                area.left() + 2,
                y,
                max_x,
                &truncate_width(&vim_prompt, inner_w),
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.base)
                    .add_modifier(Modifier::BOLD),
            );
            cursor_pos = Some((end.min(max_x), y));
        } else {
            put_text(
                buf,
                area.left() + 2,
                y,
                max_x,
                "❯",
                Style::default()
                    .fg(glyph_color)
                    .bg(theme.base)
                    .add_modifier(Modifier::BOLD),
            );
            if disabled {
                let msg = if state.history_preview.is_some() {
                    text(state.lang, Key::ComposerDisabledPreview)
                } else {
                    text(state.lang, Key::ComposerDisabledExited)
                };
                put_text(
                    buf,
                    area.left() + 4,
                    y,
                    max_x,
                    &truncate_width(msg, inner_w),
                    Style::default().fg(theme.muted).bg(theme.base),
                );
            } else if state.composer.text.is_empty() {
                put_text(
                    buf,
                    area.left() + 4,
                    y,
                    max_x,
                    &truncate_width(text(state.lang, Key::ComposerPlaceholder), inner_w),
                    Style::default().fg(theme.muted).bg(theme.base),
                );
                if state.focus == Focus::Composer
                    && state.picker.is_none()
                    && state.overlay.is_none()
                    && state
                        .active_transcript()
                        .is_none_or(|t| t.pending_user_inputs.is_empty())
                {
                    cursor_pos = Some((area.left() + 4, y));
                }
            } else {
                let lines: Vec<&str> = state.composer.text.split('\n').collect();
                let input_rows = meta_y.saturating_sub(y).max(1) as usize;
                let before =
                    &state.composer.text[..state.composer.cursor.min(state.composer.text.len())];
                let line_idx = before.matches('\n').count();
                let col_str = before.rsplit('\n').next().unwrap_or("");
                let cursor_col_w = display_width(col_str);
                let mut start_idx = lines.len().saturating_sub(input_rows);
                if line_idx < start_idx {
                    start_idx = line_idx;
                } else if line_idx >= start_idx + input_rows {
                    start_idx = line_idx + 1 - input_rows;
                }
                let scroll_x = if inner_w > 0 && cursor_col_w >= inner_w {
                    cursor_col_w + 1 - inner_w
                } else {
                    0
                };
                for (offset, line) in lines[start_idx..].iter().take(input_rows).enumerate() {
                    let ry = y + offset as u16;
                    let line_scroll_x = if start_idx + offset == line_idx {
                        scroll_x
                    } else {
                        0
                    };
                    let visible = slice_from_display_col(line, line_scroll_x, inner_w);
                    put_text(
                        buf,
                        area.left() + 4,
                        ry,
                        max_x,
                        &visible,
                        Style::default().fg(theme.fg).bg(theme.base),
                    );
                }
                if state.focus == Focus::Composer
                    && state.picker.is_none()
                    && state.overlay.is_none()
                    && state
                        .active_transcript()
                        .is_none_or(|t| t.pending_user_inputs.is_empty())
                {
                    let cy = y + line_idx.saturating_sub(start_idx) as u16;
                    let cx = (area.left() + 4)
                        .saturating_add(cursor_col_w.saturating_sub(scroll_x) as u16)
                        .min(max_x);
                    cursor_pos = Some((cx, cy));
                }
            }
        }
    }

    // Meta row (model · thought · mode · hints)
    if meta_y < bottom {
        let mut cx = area.left() + 2;
        let model_name = state
            .active_transcript()
            .and_then(|t| t.controls.current_model_id.as_deref())
            .or_else(|| state.active_session().and_then(|s| s.model.as_deref()))
            .unwrap_or_else(|| text(state.lang, Key::ModelDefaultLabel));
        let model_txt = format!("{}: {model_name}", text(state.lang, Key::ModelLabel));
        let ms = cx;
        cx = put_text(
            buf,
            cx,
            meta_y,
            max_x,
            &truncate_width(&model_txt, 28),
            Style::default().fg(theme.fg_secondary).bg(theme.base),
        );
        hits.push(
            Rect::new(ms, meta_y, cx.saturating_sub(ms), 1),
            HitAction::OpenModelPicker,
        );

        if let Some(thought) = state
            .active_transcript()
            .and_then(|t| t.controls.current_thought_level_id.as_deref())
        {
            cx = put_text(
                buf,
                cx,
                meta_y,
                max_x,
                " · ",
                Style::default().fg(theme.muted).bg(theme.base),
            );
            let ts = cx;
            cx = put_text(
                buf,
                cx,
                meta_y,
                max_x,
                thought,
                Style::default().fg(theme.fg_secondary).bg(theme.base),
            );
            hits.push(
                Rect::new(ts, meta_y, cx.saturating_sub(ts), 1),
                HitAction::OpenThoughtPicker,
            );
        }

        cx = put_text(
            buf,
            cx,
            meta_y,
            max_x,
            " · ",
            Style::default().fg(theme.muted).bg(theme.base),
        );
        let perm_label = match state.current_permission_mode() {
            ProtocolPermissionMode::Interactive => text(state.lang, Key::PermissionAskLabel),
            ProtocolPermissionMode::AutoApprove => text(state.lang, Key::PermissionAutoLabel),
        };
        let ps = cx;
        cx = put_text(
            buf,
            cx,
            meta_y,
            max_x,
            perm_label,
            Style::default().fg(theme.accent).bg(theme.base),
        );
        hits.push(
            Rect::new(ps, meta_y, cx.saturating_sub(ps), 1),
            HitAction::OpenPermissionPicker,
        );

        let hint = text(state.lang, Key::ComposerHint);
        let hw = display_width(hint) as u16;
        if max_x > cx.saturating_add(hw + 2) {
            put_text(
                buf,
                max_x.saturating_sub(hw),
                meta_y,
                max_x,
                hint,
                Style::default().fg(theme.muted).bg(theme.base),
            );
        }
    }

    cursor_pos
}

fn render_picker(
    state: &AppState,
    picker: &PickerState,
    area: Rect,
    mut y: u16,
    limit_y: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;

    let heading = match picker {
        PickerState::Model { .. } => text(state.lang, Key::ModelPickerTitle),
        PickerState::Thought { .. } => text(state.lang, Key::ThoughtLevelTitle),
        PickerState::Permission { .. } => text(state.lang, Key::PermissionTitle),
        PickerState::Slash { .. } => text(state.lang, Key::SlashPickerTitle),
        PickerState::NewSession { step, .. } => match step {
            NewSessionStep::Workspace => text(state.lang, Key::NewSessionSelectWorkspace),
            NewSessionStep::Tool => text(state.lang, Key::NewSessionSelectTool),
        },
    };

    fill_rect(
        buf,
        Rect::new(area.left(), y, area.width, 1),
        theme.mantle,
        theme.muted,
    );
    put_text(
        buf,
        area.left() + 2,
        y,
        max_x,
        heading,
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    y += 1;

    let rows: Vec<(String, String)> = match picker {
        PickerState::Model { items, .. } => {
            if items.is_empty() {
                vec![(text(state.lang, Key::ModelEmptyLabel).into(), String::new())]
            } else {
                items
                    .iter()
                    .map(|(id, name)| (name.clone(), id.clone()))
                    .collect()
            }
        }
        PickerState::Thought { items, .. } => {
            if items.is_empty() {
                vec![(
                    text(state.lang, Key::ThoughtEmptyLabel).into(),
                    String::new(),
                )]
            } else {
                items
                    .iter()
                    .map(|(id, name)| (name.clone(), id.clone()))
                    .collect()
            }
        }
        PickerState::Permission { .. } => vec![
            (
                text(state.lang, Key::PermissionAskLabel).into(),
                String::new(),
            ),
            (
                text(state.lang, Key::PermissionAutoLabel).into(),
                String::new(),
            ),
        ],
        PickerState::Slash { filter, .. } => SlashCommand::filtered(filter)
            .into_iter()
            .map(|cmd| (cmd.name().into(), text(state.lang, cmd.desc_key()).into()))
            .collect(),
        PickerState::NewSession {
            step,
            workspaces,
            engines,
            ..
        } => match step {
            NewSessionStep::Workspace => workspaces
                .iter()
                .map(|(id, role)| (id.clone(), role_badge(*role).into()))
                .collect(),
            NewSessionStep::Tool => {
                if engines.is_empty() {
                    vec![(
                        text(state.lang, Key::NewSessionNoTools).into(),
                        String::new(),
                    )]
                } else {
                    engines.iter().map(|e| (e.clone(), String::new())).collect()
                }
            }
        },
    };

    let selected = match picker {
        PickerState::Model { selected, .. }
        | PickerState::Thought { selected, .. }
        | PickerState::Permission { selected }
        | PickerState::Slash { selected, .. }
        | PickerState::NewSession { selected, .. } => *selected,
    };

    for (idx, (label, meta)) in rows.into_iter().take(8).enumerate() {
        if y >= limit_y {
            break;
        }
        let is_sel = idx == selected;
        let bg = if is_sel {
            theme.row_active
        } else {
            theme.mantle
        };
        let fg = if is_sel {
            theme.accent
        } else {
            theme.fg_secondary
        };
        fill_rect(buf, Rect::new(area.left(), y, area.width, 1), bg, fg);
        let mark = if is_sel { "› " } else { "  " };
        let line = if meta.is_empty() || meta == label {
            format!("{mark}{label}")
        } else {
            format!("{mark}{label}  {meta}")
        };
        put_text(
            buf,
            area.left() + 2,
            y,
            max_x,
            &truncate_width(&line, inner_w),
            Style::default().fg(fg).bg(bg),
        );
        hits.push(
            Rect::new(area.left(), y, area.width, 1),
            HitAction::PickItem(idx),
        );
        y += 1;
    }

    y
}

/// Render the flat single-row `crust` statusline with interactive overlay shortcuts.
/// Returns a cursor position when showing an active Vim prompt line in Compact non-session panes.
pub fn render_statusline(
    state: &AppState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    if area.height == 0 {
        return None;
    }
    fill_rect(buf, area, theme.crust, theme.muted);
    let y = area.top();
    let max_x = area.right().saturating_sub(1);
    let mut cx = area.left().saturating_add(1);

    // Compact mode without center pane renders active Vim `:`/`/` prompt directly on statusline.
    if Breakpoint::for_width(buf.area.width) == Breakpoint::Compact
        && state.compact_pane != CompactPane::Session
        && let Some(vim_prompt) = state.vim.prompt_text()
    {
        let budget = max_x.saturating_sub(cx) as usize;
        let prompt_w = display_width(&vim_prompt);
        let scroll_x = if budget > 0 && prompt_w >= budget {
            prompt_w + 1 - budget
        } else {
            0
        };
        let visible = slice_from_display_col(&vim_prompt, scroll_x, budget);
        let end = put_text(
            buf,
            cx,
            y,
            max_x,
            &visible,
            Style::default()
                .fg(theme.accent)
                .bg(theme.crust)
                .add_modifier(Modifier::BOLD),
        );
        return Some((end.min(max_x), y));
    }

    // Vim modal indicator when Vim keymap is enabled (never mislabels non-editable panes as INSERT).
    if state.keymap_mode == TuiKeymapMode::Vim {
        let show_insert = state.vim.mode == VimMode::Insert && state.is_editable_focus();
        let (mode_key, mode_fg, mode_bg) = if show_insert {
            (Key::VimInsertLabel, theme.accent_on_fill, theme.ok)
        } else {
            (Key::VimNormalLabel, theme.accent_on_fill, theme.accent)
        };
        let badge = format!(" {} ", text(state.lang, mode_key));
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            &badge,
            Style::default()
                .fg(mode_fg)
                .bg(mode_bg)
                .add_modifier(Modifier::BOLD),
        );
        cx = cx.saturating_add(1);
    }

    // App badge
    cx = put_text(
        buf,
        cx,
        y,
        max_x,
        text(state.lang, Key::AppTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.crust)
            .add_modifier(Modifier::BOLD),
    );
    cx = put_text(
        buf,
        cx,
        y,
        max_x,
        " · ",
        Style::default().fg(theme.rule_strong).bg(theme.crust),
    );

    if let Some(session) = state.active_session() {
        let dot_color = session_state_color(session, theme);
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            "● ",
            Style::default().fg(dot_color).bg(theme.crust),
        );
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            text(state.lang, session_state_key(session)),
            Style::default().fg(theme.fg_secondary).bg(theme.crust),
        );
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            " · ",
            Style::default().fg(theme.rule_strong).bg(theme.crust),
        );
        let ws = format!("{} [{}]", session.workspace, role_badge(session.role));
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            &truncate_width(&ws, 24),
            Style::default().fg(theme.muted).bg(theme.crust),
        );
    } else if let Some(preview) = &state.history_preview {
        let label = format!(
            "{} · {}",
            text(state.lang, Key::HistoryReadOnlyBanner),
            preview.workspace
        );
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            &truncate_width(&label, 30),
            Style::default().fg(theme.link).bg(theme.crust),
        );
    } else {
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            text(state.lang, Key::StateReady),
            Style::default().fg(theme.muted).bg(theme.crust),
        );
    }

    // Right side buttons: Quick Jump · Statistics · Settings · shared · theme
    let host_mode = if state.is_remote_host {
        text(state.lang, Key::HostModeShared)
    } else {
        text(state.lang, Key::HostModeLocal)
    };
    let tail_meta = format!("{host_mode} · {}", theme.name);
    let mut rx = max_x;
    let tw = display_width(&tail_meta) as u16;
    if rx > cx.saturating_add(tw + 2) {
        rx = rx.saturating_sub(tw);
        put_text(
            buf,
            rx,
            y,
            max_x,
            &tail_meta,
            Style::default().fg(theme.muted).bg(theme.crust),
        );
    }
    for (label_key, action) in [
        (Key::SettingsBtn, HitAction::OpenSettings),
        (Key::StatsBtn, HitAction::OpenStats),
        (Key::QuickJumpBtn, HitAction::OpenQuickJump),
    ] {
        let lbl = text(state.lang, label_key);
        let lw = display_width(lbl) as u16;
        if rx > cx.saturating_add(lw + 4) {
            rx = rx.saturating_sub(3);
            put_text(
                buf,
                rx,
                y,
                max_x,
                " · ",
                Style::default().fg(theme.rule_strong).bg(theme.crust),
            );
            rx = rx.saturating_sub(lw);
            let end = put_text(
                buf,
                rx,
                y,
                max_x,
                lbl,
                Style::default().fg(theme.fg_secondary).bg(theme.crust),
            );
            hits.push(Rect::new(rx, y, end.saturating_sub(rx), 1), action);
        }
    }

    // Active toast fills remaining middle space
    if let Some((msg, _)) = &state.toast {
        let remaining = rx.saturating_sub(cx).saturating_sub(4) as usize;
        if remaining >= 8 {
            cx = put_text(
                buf,
                cx,
                y,
                rx,
                " · ",
                Style::default().fg(theme.rule_strong).bg(theme.crust),
            );
            put_text(
                buf,
                cx,
                y,
                rx,
                &truncate_width(msg, remaining),
                Style::default().fg(theme.warn).bg(theme.crust),
            );
        }
    }
    None
}
