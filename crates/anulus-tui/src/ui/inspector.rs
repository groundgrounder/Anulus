//! Right-side read-only inspector rail slot (`mantle` surface, zero box borders).

use super::layout::{HitAction, HitMap, fill_rect, put_text, truncate_width};
use crate::{
    app::state::AppState,
    i18n::{Key, text},
};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub fn render_inspector(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    fill_rect(buf, area, theme.mantle, theme.fg_secondary);
    if area.height == 0 || area.width < 12 {
        return;
    }

    let mut y = area.top();
    let bottom = area.bottom();
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;

    // Header
    put_text(
        buf,
        area.left() + 1,
        y,
        max_x,
        text(state.lang, Key::InspectorTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    if state.inspector.selected_file.is_some() {
        let back = text(state.lang, Key::InspectorBackBtn);
        let bw = super::layout::display_width(back) as u16;
        if max_x > area.left() + bw + 8 {
            let bx = max_x.saturating_sub(bw);
            let end = put_text(
                buf,
                bx,
                y,
                max_x,
                back,
                Style::default().fg(theme.link).bg(theme.mantle),
            );
            hits.push(
                Rect::new(bx, y, end.saturating_sub(bx), 1),
                HitAction::InspectorBack,
            );
        }
    }
    y += 2;

    if let Some(session) = state.active_session()
        && y < bottom
    {
        let ws_line = format!(
            "{}: {}",
            text(state.lang, Key::InspectorWorkspaceLabel),
            session.workspace
        );
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(&ws_line, inner_w),
            Style::default().fg(theme.fg).bg(theme.mantle),
        );
        y += 1;
        if y < bottom {
            let tool_line = format!(
                "{}: {}",
                text(state.lang, Key::InspectorToolLabel),
                session.engine
            );
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(&tool_line, inner_w),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            y += 1;
        }
    }

    if let Some(root) = &state.inspector.root
        && y < bottom
    {
        let dir_line = format!(
            "{}: {}",
            text(state.lang, Key::InspectorDirectoryLabel),
            root.display()
        );
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(&dir_line, inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        y += 2;
    }

    if y >= bottom {
        return;
    }

    // Selected file read-only preview
    if let Some(file_path) = &state.inspector.selected_file {
        let name = file_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(name, inner_w),
            Style::default()
                .fg(theme.heading)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
        if state.inspector.preview_binary {
            if y < bottom {
                put_text(
                    buf,
                    area.left() + 1,
                    y,
                    max_x,
                    &truncate_width(text(state.lang, Key::InspectorBinaryFile), inner_w),
                    Style::default().fg(theme.muted).bg(theme.mantle),
                );
            }
            return;
        }
        for (idx, line) in state.inspector.preview_lines.iter().enumerate() {
            if y >= bottom {
                return;
            }
            let prefix = format!("{:>3} ", idx + 1);
            let pe = put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &prefix,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            let rem = max_x.saturating_sub(pe) as usize;
            put_text(
                buf,
                pe,
                y,
                max_x,
                &truncate_width(line, rem),
                Style::default().fg(theme.fg_secondary).bg(theme.mantle),
            );
            y += 1;
        }
        if state.inspector.preview_truncated && y < bottom {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(text(state.lang, Key::InspectorPreviewTruncated), inner_w),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        return;
    }

    // Directory entries summary
    put_text(
        buf,
        area.left() + 1,
        y,
        max_x,
        text(state.lang, Key::InspectorFilesSection),
        Style::default().fg(theme.muted).bg(theme.mantle),
    );
    y += 1;
    if state.inspector.dir_error {
        if y < bottom {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(text(state.lang, Key::InspectorUnreadable), inner_w),
                Style::default().fg(theme.err).bg(theme.mantle),
            );
        }
        return;
    }
    if state.inspector.entries.is_empty() {
        if y < bottom {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(text(state.lang, Key::InspectorEmptyDir), inner_w),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        return;
    }

    for entry in &state.inspector.entries {
        if y >= bottom.saturating_sub(1) {
            break;
        }
        let marker = if entry.is_dir { "▸ " } else { "  " };
        let label = format!("{marker}{}", entry.name);
        let style = if entry.is_dir {
            Style::default().fg(theme.link).bg(theme.mantle)
        } else {
            Style::default().fg(theme.fg_secondary).bg(theme.mantle)
        };
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(&label, inner_w),
            style,
        );
        if !entry.is_dir {
            hits.push(
                Rect::new(area.left(), y, area.width, 1),
                HitAction::OpenInspectorFile(entry.path.clone()),
            );
        }
        y += 1;
    }
    if y < bottom {
        put_text(
            buf,
            area.left() + 1,
            bottom.saturating_sub(1),
            max_x,
            &truncate_width(text(state.lang, Key::InspectorSelectHint), inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    }
}
