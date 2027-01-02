//! Right-side frameless inspector rail: directory tree, syntax reader, and lightweight editor.

use super::layout::{
    HitAction, HitMap, display_width, fill_rect, put_rule, put_text, slice_from_display_col,
    truncate_width,
};
use crate::{
    app::state::{AppState, Focus, InspectorTab, PreviewMode},
    i18n::{Key, text},
    theme::Theme,
};
use anulus_core::document::syntax::SyntaxTokenKind;
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

pub fn render_inspector(
    state: &AppState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    fill_rect(buf, area, theme.mantle, theme.fg_secondary);
    hits.push(area, HitAction::FocusFiles);
    if area.height == 0 || area.width < 12 {
        return None;
    }

    let mut y = area.top();
    let bottom = area.bottom();
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;

    // Header row: optional `▍ ` focus marker + `Inspector` + `Preview` / `Files` tabs
    if state.focus == Focus::Files {
        put_text(
            buf,
            area.left(),
            y,
            max_x,
            "▍ ",
            Style::default().fg(theme.accent).bg(theme.mantle),
        );
    }
    let mut cx = area.left() + 2;
    cx = put_text(
        buf,
        cx,
        y,
        max_x,
        text(state.lang, Key::InspectorTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    cx = cx.saturating_add(2);
    for (tab, label_key) in [
        (InspectorTab::Preview, Key::InspectorPreviewTab),
        (InspectorTab::Files, Key::InspectorFilesTab),
    ] {
        let active = state.inspector.tab == tab;
        let style = if active {
            Style::default()
                .fg(theme.fg)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted).bg(theme.mantle)
        };
        let start = cx;
        cx = put_text(buf, cx, y, max_x, text(state.lang, label_key), style);
        hits.push(
            Rect::new(start, y, cx.saturating_sub(start), 1),
            HitAction::SelectInspectorTab(tab),
        );
        cx = cx.saturating_add(2);
    }
    y += 1;

    if y < bottom {
        put_rule(buf, area.left(), y, area.width, theme.rule, theme.mantle);
        y += 1;
    }

    // Sub-header metadata + Preview mode actions
    if y < bottom {
        let ws_meta = if let Some(session) = state.active_session() {
            let base = format!(
                "{}: {} · {}: {}",
                text(state.lang, Key::InspectorWorkspaceLabel),
                session.workspace,
                text(state.lang, Key::InspectorToolLabel),
                session.engine
            );
            if let Some(peer_id) = state.session_peer_id(&session.session_id) {
                format!("@{peer_id} · {base}")
            } else {
                base
            }
        } else if let Some(peer_id) = &state.remote_peer_id {
            format!("@{peer_id}")
        } else if let Some(peer_id) = state
            .selected_workspace
            .as_deref()
            .and_then(|ws| state.federation.remote_only_workspaces.get(ws))
        {
            format!("@{peer_id}")
        } else if let Some(root) = &state.inspector.root {
            format!(
                "{}: {}",
                text(state.lang, Key::InspectorDirectoryLabel),
                root.display()
            )
        } else {
            String::new()
        };
        if !ws_meta.is_empty() {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(&ws_meta, inner_w),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            y += 1;
        }
    }

    if state.inspector.tab == InspectorTab::Preview && y < bottom {
        let cursor = render_preview(
            state,
            Rect::new(area.left(), y, area.width, bottom - y),
            buf,
            hits,
        );
        return cursor;
    }

    if y < bottom {
        render_file_tree(
            state,
            Rect::new(area.left(), y, area.width, bottom - y),
            buf,
            hits,
        );
    }
    None
}

fn render_file_tree(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut y = area.top();
    let bottom = area.bottom();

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
        y += 1;
    }

    if y < bottom {
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            text(state.lang, Key::InspectorFilesSection),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
        y += 1;
    }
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
    if state.inspector.tree_rows.is_empty() {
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

    let footer_h = 1u16;
    let avail = bottom.saturating_sub(y + footer_h) as usize;
    let cursor = state
        .inspector
        .tree_cursor
        .min(state.inspector.tree_rows.len().saturating_sub(1));
    let mut scroll = state.inspector.tree_scroll;
    if cursor < scroll {
        scroll = cursor;
    } else if avail > 0 && cursor >= scroll + avail {
        scroll = cursor + 1 - avail;
    }

    for (offset, row) in state
        .inspector
        .tree_rows
        .iter()
        .skip(scroll)
        .take(avail)
        .enumerate()
    {
        let ry = y + offset as u16;
        let idx = scroll + offset;
        let is_selected = state.focus == Focus::Files && idx == cursor;
        let is_open = state.inspector.selected_file.as_deref() == Some(row.path.as_path());
        let bg = if is_selected || is_open {
            theme.row_active
        } else {
            theme.mantle
        };
        if bg != theme.mantle {
            fill_rect(buf, Rect::new(area.left(), ry, area.width, 1), bg, theme.fg);
        }
        let indent = "  ".repeat(row.depth.min(6));
        let marker = if row.is_dir {
            if row.is_expanded { "▾ " } else { "▸ " }
        } else {
            "  "
        };
        let label = format!("{indent}{marker}{}", row.name);
        let fg = if row.is_dir {
            theme.link
        } else if is_selected || is_open {
            theme.fg
        } else {
            theme.fg_secondary
        };
        put_text(
            buf,
            area.left() + 1,
            ry,
            max_x,
            &truncate_width(&label, inner_w),
            Style::default().fg(fg).bg(bg),
        );
        let action = if row.is_dir {
            HitAction::ToggleInspectorDir(row.path.clone())
        } else {
            HitAction::OpenInspectorFile(row.path.clone())
        };
        hits.push(Rect::new(area.left(), ry, area.width, 1), action);
    }

    if bottom > y {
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

fn render_preview(
    state: &AppState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(2) as usize;
    let mut y = area.top();
    let bottom = area.bottom();

    let Some(file_path) = &state.inspector.selected_file else {
        if y < bottom {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(text(state.lang, Key::InspectorSelectHint), inner_w),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        return None;
    };

    // Action row: Back | Reading/Source | Open Externally
    if y < bottom {
        let mut cx = area.left() + 1;
        let back = text(state.lang, Key::InspectorBackBtn);
        let bs = cx;
        cx = put_text(
            buf,
            cx,
            y,
            max_x,
            back,
            Style::default().fg(theme.link).bg(theme.mantle),
        );
        hits.push(
            Rect::new(bs, y, cx.saturating_sub(bs), 1),
            HitAction::InspectorBack,
        );
        cx = cx.saturating_add(2);

        if state.inspector.can_edit_source() {
            let toggle_key = if state.inspector.mode == PreviewMode::Source {
                Key::InspectorReadingBtn
            } else {
                Key::InspectorSourceBtn
            };
            let ts = cx;
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, toggle_key),
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.mantle)
                    .add_modifier(Modifier::BOLD),
            );
            hits.push(
                Rect::new(ts, y, cx.saturating_sub(ts), 1),
                HitAction::ToggleInspectorSource,
            );
            cx = cx.saturating_add(2);
        }

        if !state.inspector.is_remote() {
            let ext = text(state.lang, Key::InspectorOpenExtBtn);
            let ew = display_width(ext) as u16;
            if max_x > cx.saturating_add(ew) {
                let ex = max_x.saturating_sub(ew);
                let end = put_text(
                    buf,
                    ex,
                    y,
                    max_x,
                    ext,
                    Style::default().fg(theme.link).bg(theme.mantle),
                );
                hits.push(
                    Rect::new(ex, y, end.saturating_sub(ex), 1),
                    HitAction::OpenExternalEditor,
                );
            }
        }
        y += 1;
    }

    // Filename & status badge
    if y < bottom {
        let name = file_path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let mut cx = put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(name, inner_w.saturating_sub(12)),
            Style::default()
                .fg(theme.heading)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        if state.inspector.editor_dirty() {
            cx = cx.saturating_add(1);
            put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorModifiedTag),
                Style::default().fg(theme.warn).bg(theme.mantle),
            );
        } else if state.inspector.preview_outside_workspace {
            cx = cx.saturating_add(1);
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorExternalTag),
                Style::default().fg(theme.warn).bg(theme.mantle),
            );
            cx = cx.saturating_add(1);
            put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorReadOnlyTag),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        } else if state.inspector.preview_non_utf8 {
            cx = cx.saturating_add(1);
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorNonUtf8Tag),
                Style::default().fg(theme.warn).bg(theme.mantle),
            );
            cx = cx.saturating_add(1);
            put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorReadOnlyTag),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        } else if state.inspector.is_remote() {
            cx = cx.saturating_add(1);
            cx = put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorRemoteReadOnlyTag),
                Style::default().fg(theme.accent).bg(theme.mantle),
            );
            cx = cx.saturating_add(1);
            put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorReadOnlyTag),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        } else if state.inspector.preview_truncated || state.inspector.preview_read_only {
            cx = cx.saturating_add(1);
            put_text(
                buf,
                cx,
                y,
                max_x,
                text(state.lang, Key::InspectorReadOnlyTag),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        y += 1;
    }

    if let Some(err) = &state.inspector.preview_error {
        if y < bottom {
            put_text(
                buf,
                area.left() + 1,
                y,
                max_x,
                &truncate_width(err, inner_w),
                Style::default().fg(theme.err).bg(theme.mantle),
            );
        }
        return None;
    }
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
        return None;
    }

    if state.inspector.mode == PreviewMode::Source
        && let Some(editor) = &state.inspector.editor
    {
        return render_source_editor(
            state,
            editor,
            Rect::new(area.left(), y, area.width, bottom.saturating_sub(y)),
            buf,
        );
    }

    let body_rows = bottom
        .saturating_sub(y)
        .saturating_sub(u16::from(state.inspector.preview_truncated)) as usize;
    let scroll = state
        .inspector
        .preview_scroll
        .min(state.inspector.preview_lines.len().saturating_sub(1));

    for (offset, line) in state
        .inspector
        .preview_lines
        .iter()
        .skip(scroll)
        .take(body_rows)
        .enumerate()
    {
        let ry = y + offset as u16;
        let line_no = scroll + offset + 1;
        let is_highlighted = state.inspector.highlight_line == Some(line_no);
        let bg = if is_highlighted {
            theme.row_active
        } else {
            theme.mantle
        };
        if is_highlighted {
            fill_rect(buf, Rect::new(area.left(), ry, area.width, 1), bg, theme.fg);
        }
        let prefix = format!("{line_no:>4} ");
        let pe = put_text(
            buf,
            area.left() + 1,
            ry,
            max_x,
            &prefix,
            Style::default()
                .fg(if is_highlighted {
                    theme.accent
                } else {
                    theme.muted
                })
                .bg(bg),
        );
        let spans = state
            .inspector
            .preview_line_spans
            .get(scroll + offset)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        draw_syntax_line(buf, pe, ry, max_x, line, spans, theme, bg);
    }

    if state.inspector.preview_truncated && bottom > y {
        put_text(
            buf,
            area.left() + 1,
            bottom.saturating_sub(1),
            max_x,
            &truncate_width(text(state.lang, Key::InspectorSizeTruncated), inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    }
    None
}

fn render_source_editor(
    state: &AppState,
    editor: &crate::app::editor_state::SourceEditorState,
    area: Rect,
    buf: &mut Buffer,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    let max_x = area.right().saturating_sub(1);
    let mut y = area.top();
    let bottom = area.bottom();

    if editor.conflict_pending && y < bottom {
        fill_rect(
            buf,
            Rect::new(area.left(), y, area.width, 1),
            theme.warn_wash,
            theme.warn,
        );
        put_text(
            buf,
            area.left() + 1,
            y,
            max_x,
            &truncate_width(
                text(state.lang, Key::StatusFileConflict),
                area.width.saturating_sub(2) as usize,
            ),
            Style::default().fg(theme.warn).bg(theme.warn_wash),
        );
        y += 1;
    }

    let body_rows = bottom.saturating_sub(y) as usize;
    let prefix_w = 6u16; // leading margin (1) + "{:>4} " (5)
    let rem = max_x.saturating_sub(area.left().saturating_add(prefix_w)) as usize;
    let mut view_editor = editor.clone();
    view_editor.ensure_cursor_visible_with_cols(body_rows, rem);
    let scroll_y = view_editor.scroll_y;
    let scroll_x = view_editor.scroll_x;

    let mut cursor_pos = None;
    for (offset, line) in editor
        .lines
        .iter()
        .skip(scroll_y)
        .take(body_rows)
        .enumerate()
    {
        let ry = y + offset as u16;
        let idx = scroll_y + offset;
        let is_cur = idx == editor.cursor_line;
        let bg = if is_cur { theme.surface } else { theme.mantle };
        fill_rect(buf, Rect::new(area.left(), ry, area.width, 1), bg, theme.fg);
        let prefix = format!("{:>4} ", idx + 1);
        let pe = put_text(
            buf,
            area.left() + 1,
            ry,
            max_x,
            &prefix,
            Style::default()
                .fg(if is_cur { theme.accent } else { theme.muted })
                .bg(bg),
        );
        let row_rem = max_x.saturating_sub(pe) as usize;
        let visible = slice_from_display_col(line, scroll_x, row_rem);
        put_text(
            buf,
            pe,
            ry,
            max_x,
            &visible,
            Style::default().fg(theme.fg).bg(bg),
        );
        if is_cur && state.focus == Focus::Files {
            let col_w = crate::app::editor_state::SourceEditorState::cursor_display_col(
                line,
                editor.cursor_col,
            );
            let cx = pe
                .saturating_add(col_w.saturating_sub(scroll_x) as u16)
                .min(max_x);
            cursor_pos = Some((cx, ry));
        }
    }
    cursor_pos
}

#[allow(clippy::too_many_arguments)]
fn draw_syntax_line(
    buf: &mut Buffer,
    mut cx: u16,
    y: u16,
    max_x: u16,
    line: &str,
    spans: &[(SyntaxTokenKind, usize, usize)],
    theme: &Theme,
    bg: ratatui_core::style::Color,
) {
    let chars: Vec<char> = line.chars().collect();
    let mut colors = vec![theme.fg_secondary; chars.len()];
    for &(kind, s, e) in spans {
        let color = match kind {
            SyntaxTokenKind::Keyword => theme.syn_kw,
            SyntaxTokenKind::String => theme.syn_str,
            SyntaxTokenKind::Comment => theme.syn_comment,
            SyntaxTokenKind::Number => theme.syn_num,
            SyntaxTokenKind::Heading => theme.heading,
        };
        for c in &mut colors[s.min(chars.len())..e.min(chars.len())] {
            *c = color;
        }
    }
    let mut idx = 0usize;
    while idx < chars.len() && cx < max_x {
        let col = colors[idx];
        let mut seg = String::new();
        while idx < chars.len() && colors[idx] == col {
            seg.push(chars[idx]);
            idx += 1;
        }
        cx = put_text(buf, cx, y, max_x, &seg, Style::default().fg(col).bg(bg));
    }
}
