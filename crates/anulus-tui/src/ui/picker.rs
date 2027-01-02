//! Upward inline frameless picker with scrolling window, position indicator, and empty states.

use super::layout::{HitAction, HitMap, display_width, fill_rect, put_text, truncate_width};
use crate::{
    app::state::{AppState, NewSessionStep, PickerState, RemotePeerPicker, SlashCommand},
    i18n::{Key, role_badge, text},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

const MAX_PICKER_ROWS: usize = 8;

/// Return the number of selectable items currently backing `picker`.
pub fn picker_item_count(picker: &PickerState) -> usize {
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

/// Render an upward inline picker keeping the selected item inside the visible window.
pub fn render_picker(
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

    let (rows, is_empty_placeholder): (Vec<(String, String)>, bool) = match picker {
        PickerState::Model { items, .. } => {
            if items.is_empty() {
                (
                    vec![(text(state.lang, Key::ModelEmptyLabel).into(), String::new())],
                    true,
                )
            } else {
                (
                    items
                        .iter()
                        .map(|(id, name)| (name.clone(), id.clone()))
                        .collect(),
                    false,
                )
            }
        }
        PickerState::Thought { items, .. } => {
            if items.is_empty() {
                (
                    vec![(
                        text(state.lang, Key::ThoughtEmptyLabel).into(),
                        String::new(),
                    )],
                    true,
                )
            } else {
                (
                    items
                        .iter()
                        .map(|(id, name)| (name.clone(), id.clone()))
                        .collect(),
                    false,
                )
            }
        }
        PickerState::Permission { .. } => (
            vec![
                (
                    text(state.lang, Key::PermissionAskLabel).into(),
                    String::new(),
                ),
                (
                    text(state.lang, Key::PermissionAutoLabel).into(),
                    String::new(),
                ),
            ],
            false,
        ),
        PickerState::Slash { filter, .. } => {
            let cmds = SlashCommand::filtered(filter);
            if cmds.is_empty() {
                (
                    vec![(text(state.lang, Key::PickerNoMatches).into(), String::new())],
                    true,
                )
            } else {
                (
                    cmds.into_iter()
                        .map(|cmd| (cmd.name().into(), text(state.lang, cmd.desc_key()).into()))
                        .collect(),
                    false,
                )
            }
        }
        PickerState::NewSession {
            step,
            workspaces,
            engines,
            ..
        } => match step {
            NewSessionStep::Workspace => {
                if workspaces.is_empty() {
                    (
                        vec![(text(state.lang, Key::PickerNoMatches).into(), String::new())],
                        true,
                    )
                } else {
                    (
                        workspaces
                            .iter()
                            .map(|(id, role)| (id.clone(), role_badge(*role).into()))
                            .collect(),
                        false,
                    )
                }
            }
            NewSessionStep::Tool => {
                if engines.is_empty() {
                    (
                        vec![(
                            text(state.lang, Key::NewSessionNoTools).into(),
                            String::new(),
                        )],
                        true,
                    )
                } else {
                    (
                        engines.iter().map(|e| (e.clone(), String::new())).collect(),
                        false,
                    )
                }
            }
        },
    };

    let selected = match picker {
        PickerState::Model { selected, .. }
        | PickerState::Thought { selected, .. }
        | PickerState::Permission { selected }
        | PickerState::Slash { selected, .. }
        | PickerState::NewSession { selected, .. } => {
            if rows.is_empty() {
                0
            } else {
                (*selected).min(rows.len() - 1)
            }
        }
    };

    let avail_rows = limit_y.saturating_sub(y.saturating_add(1)) as usize;
    let window = MAX_PICKER_ROWS.min(avail_rows).max(1);
    let total = rows.len();
    let start = if !is_empty_placeholder && selected >= window {
        (selected + 1 - window).min(total.saturating_sub(window))
    } else {
        0
    };

    fill_rect(
        buf,
        Rect::new(area.left(), y, area.width, 1),
        theme.mantle,
        theme.muted,
    );
    let head_end = put_text(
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
    if !is_empty_placeholder && total > window {
        let up_mark = if start > 0 { "↑" } else { "" };
        let down_mark = if start + window < total { "↓" } else { "" };
        let counter = format!("{up_mark}{down_mark} {}/{total}", selected + 1);
        let cw = display_width(&counter) as u16;
        if max_x > head_end.saturating_add(cw + 1) {
            put_text(
                buf,
                max_x.saturating_sub(cw),
                y,
                max_x,
                &counter,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
    y += 1;

    for (offset, (label, meta)) in rows.into_iter().skip(start).take(window).enumerate() {
        if y >= limit_y {
            break;
        }
        let actual_idx = start + offset;
        let is_sel = !is_empty_placeholder && actual_idx == selected;
        let bg = if is_sel {
            theme.row_active
        } else {
            theme.mantle
        };
        let fg = if is_empty_placeholder {
            theme.muted
        } else if is_sel {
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
        if !is_empty_placeholder {
            hits.push(
                Rect::new(area.left(), y, area.width, 1),
                HitAction::PickItem(actual_idx),
            );
        }
        y += 1;
    }

    y
}

/// Render the upward inline frameless picker for selecting an online remote peer.
pub fn render_remote_peer_picker(
    state: &AppState,
    picker: &RemotePeerPicker,
    area: Rect,
    mut y: u16,
    limit_y: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> u16 {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;
    let heading = format!(
        "{} · {}",
        text(state.lang, Key::RemotePeerPickerTitle),
        picker.workspace_id
    );
    let total = picker.peers.len();
    let selected = if total == 0 {
        0
    } else {
        picker.selected.min(total - 1)
    };
    let avail_rows = limit_y.saturating_sub(y.saturating_add(1)) as usize;
    let window = MAX_PICKER_ROWS.min(avail_rows).max(1);
    let start = if total > 0 && selected >= window {
        (selected + 1 - window).min(total.saturating_sub(window))
    } else {
        0
    };

    fill_rect(
        buf,
        Rect::new(area.left(), y, area.width, 1),
        theme.mantle,
        theme.muted,
    );
    let head_end = put_text(
        buf,
        area.left() + 2,
        y,
        max_x,
        &truncate_width(&heading, inner_w),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    if total > window {
        let up_mark = if start > 0 { "↑" } else { "" };
        let down_mark = if start + window < total { "↓" } else { "" };
        let counter = format!("{up_mark}{down_mark} {}/{total}", selected + 1);
        let cw = display_width(&counter) as u16;
        if max_x > head_end.saturating_add(cw + 1) {
            put_text(
                buf,
                max_x.saturating_sub(cw),
                y,
                max_x,
                &counter,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
    y += 1;

    for (offset, peer_id) in picker.peers.iter().skip(start).take(window).enumerate() {
        if y >= limit_y {
            break;
        }
        let actual_idx = start + offset;
        let is_sel = actual_idx == selected;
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
        let line = format!("{mark}@{peer_id}");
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
            HitAction::PickRemotePeer(actual_idx),
        );
        y += 1;
    }

    y
}
