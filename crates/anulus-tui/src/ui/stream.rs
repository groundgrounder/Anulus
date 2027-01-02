//! Center conversation stream view (`base` surface, frameless OMP guide glyphs).

use super::{
    composer::{composer_height, render_composer},
    layout::{HitAction, HitMap, display_width, fill_rect, put_text, truncate_width, wrap_text},
    markdown::{MarkdownContext, RenderedLine, StyledSegment, render_markdown_with_ctx},
    prompts::{prompt_height, render_prompts},
    sidebar::{session_state_color, session_state_key},
};
use crate::{
    app::state::{AppState, Focus, TurnBlock},
    diagram::kitty::{image_id_color, placeholder_cell},
    i18n::{Key, TuiLanguage, role_badge, text},
    theme::Theme,
};
use anulus_core::{
    TurnOrigin,
    agent::{ApprovalDisposition, SessionState, TurnStatus},
    document::location::{find_paths, location},
};
use ratatui_core::{
    buffer::{Buffer, CellDiffOption},
    layout::Rect,
    style::{Modifier, Style},
};
use std::path::{Path, PathBuf};

struct StreamRow {
    rendered: RenderedLine,
    hit: Option<HitAction>,
}

impl StreamRow {
    fn plain(text: impl Into<String>, style: Style) -> Self {
        Self {
            rendered: RenderedLine::plain(text, style),
            hit: None,
        }
    }

    fn from_rendered(rendered: RenderedLine) -> Self {
        Self {
            rendered,
            hit: None,
        }
    }

    fn with_hit(mut self, hit: HitAction) -> Self {
        self.hit = Some(hit);
        self
    }
}

/// Render the center pane (header + optional banner + stream + prompts + composer).
pub fn render_center(
    state: &AppState,
    area: Rect,
    buf: &mut Buffer,
    hits: &mut HitMap,
) -> Option<(u16, u16)> {
    let theme = &state.theme;
    fill_rect(buf, area, theme.base, theme.fg);
    hits.push(area, HitAction::FocusComposer);
    if area.height == 0 || area.width < 12 {
        return None;
    }

    let mut y = area.top();
    let bottom = area.bottom();

    // Header bar (`mantle` surface)
    let header_rect = Rect::new(area.left(), y, area.width, 1);
    render_header(state, header_rect, buf, hits);
    y += 1;

    // Transient read-only history preview banner
    if let Some(preview) = &state.history_preview
        && y < bottom
    {
        let banner_rect = Rect::new(area.left(), y, area.width, 1);
        fill_rect(buf, banner_rect, theme.accent_wash, theme.fg);
        let max_x = banner_rect.right().saturating_sub(1);
        let trunc_suffix = if preview.truncated {
            format!(" · {}", text(state.lang, Key::HistoryTruncatedTag))
        } else {
            String::new()
        };
        let label = format!(
            "{} · {} ({}){trunc_suffix}",
            text(state.lang, Key::HistoryReadOnlyBanner),
            preview.title,
            role_badge(preview.role)
        );
        let ret = text(state.lang, Key::HistoryReturnBtn);
        let rw = display_width(ret) as u16;
        put_text(
            buf,
            banner_rect.left() + 2,
            y,
            max_x.saturating_sub(rw + 2),
            &truncate_width(&label, banner_rect.width.saturating_sub(rw + 6) as usize),
            Style::default()
                .fg(theme.accent)
                .bg(theme.accent_wash)
                .add_modifier(Modifier::BOLD),
        );
        let rx = max_x.saturating_sub(rw);
        let end = put_text(
            buf,
            rx,
            y,
            max_x,
            ret,
            Style::default()
                .fg(theme.fg)
                .bg(theme.accent_wash)
                .add_modifier(Modifier::BOLD),
        );
        hits.push(
            Rect::new(rx, y, end.saturating_sub(rx), 1),
            HitAction::CloseHistoryPreview,
        );
        y += 1;
    }

    let avail = bottom.saturating_sub(y);
    let comp_h = composer_height(state, avail);
    let max_prompt_h = avail.saturating_sub(comp_h).saturating_sub(2);
    let prom_h = prompt_height(state).min(max_prompt_h);
    let stream_h = avail.saturating_sub(comp_h + prom_h);

    let stream_rect = Rect::new(area.left(), y, area.width, stream_h);
    let prompt_rect = Rect::new(area.left(), y + stream_h, area.width, prom_h);
    let comp_rect = Rect::new(area.left(), y + stream_h + prom_h, area.width, comp_h);

    render_stream_body(state, stream_rect, buf, hits);
    if prom_h > 0 {
        render_prompts(state, prompt_rect, buf, hits);
    }
    render_composer(state, comp_rect, buf, hits)
}

fn render_header(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    fill_rect(buf, area, theme.mantle, theme.fg);
    let y = area.top();
    let max_x = area.right().saturating_sub(1);
    if state.focus == Focus::Stream {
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

    if let Some(preview) = &state.history_preview {
        let head = format!(
            "{}  {} · {}",
            preview.title,
            preview.workspace,
            preview.model.as_deref().unwrap_or(&preview.engine)
        );
        put_text(
            buf,
            cx,
            y,
            max_x,
            &truncate_width(&head, area.width.saturating_sub(4) as usize),
            Style::default()
                .fg(theme.fg)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        return;
    }

    let Some(session) = state.active_session() else {
        put_text(
            buf,
            cx,
            y,
            max_x,
            text(state.lang, Key::WelcomeTitle),
            Style::default()
                .fg(theme.fg)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        return;
    };

    let dot = session_state_color(session, theme);
    cx = put_text(
        buf,
        cx,
        y,
        max_x,
        "● ",
        Style::default().fg(dot).bg(theme.mantle),
    );

    let title = session
        .title
        .as_deref()
        .or(session.label.as_deref())
        .or(session.task_id.as_deref())
        .unwrap_or(&session.session_id);
    let right_parent = session.parent_session_id.as_deref();
    let right_exited =
        session.protocol.state == SessionState::Exited || session.protocol.exit.is_some();

    let mut right_reserve = 0u16;
    if right_parent.is_some() {
        right_reserve += display_width(text(state.lang, Key::ReturnParentBtn)) as u16 + 3;
    }
    if right_exited {
        right_reserve += display_width(text(state.lang, Key::RetryConnectBtn)) as u16 + 3;
    }

    let meta_budget = max_x.saturating_sub(cx).saturating_sub(right_reserve) as usize;
    let model = session.model.as_deref().unwrap_or(&session.engine);
    let peer_seg = state
        .session_peer_id(&session.session_id)
        .map(|peer| format!(" · @{peer}"))
        .unwrap_or_default();
    let headline = format!(
        "{title}  {}{peer_seg} · {} · {model}",
        role_badge(session.role),
        text(state.lang, session_state_key(session)),
    );
    put_text(
        buf,
        cx,
        y,
        max_x.saturating_sub(right_reserve),
        &truncate_width(&headline, meta_budget),
        Style::default()
            .fg(theme.fg)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );

    let mut rx = max_x;
    for (label_opt, color, action) in [
        (
            right_exited.then(|| text(state.lang, Key::RetryConnectBtn)),
            theme.accent,
            HitAction::RetryExited(session.session_id.clone()),
        ),
        (
            right_parent.map(|_| text(state.lang, Key::ReturnParentBtn)),
            theme.link,
            HitAction::SelectSession(right_parent.unwrap_or_default().to_owned()),
        ),
    ] {
        if let Some(lbl) = label_opt {
            let w = display_width(lbl) as u16;
            rx = rx.saturating_sub(w);
            let end = put_text(
                buf,
                rx,
                y,
                max_x,
                lbl,
                Style::default().fg(color).bg(theme.mantle),
            );
            hits.push(Rect::new(rx, y, end.saturating_sub(rx), 1), action);
            rx = rx.saturating_sub(2);
        }
    }
}

fn render_stream_body(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    let theme = &state.theme;
    if area.height == 0 {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        render_welcome(state, area, buf);
        return;
    };
    if transcript.turns.is_empty() {
        render_welcome(state, area, buf);
        return;
    }

    let pad_x = if area.width >= 68 { 3u16 } else { 1u16 };
    let content_x = area.left().saturating_add(pad_x);
    let content_w = area
        .width
        .saturating_sub(pad_x.saturating_mul(2))
        .clamp(12, 92) as usize;
    let max_x = content_x.saturating_add(content_w as u16).min(area.right());

    let cwd_owned = state.active_session_cwd();
    let md_ctx = MarkdownContext {
        cwd: cwd_owned.as_deref(),
        home_dir: state.home_dir.as_deref(),
        protocol: state.effective_protocol,
        cell_px: state.cell_px,
        diagram_cache: Some(&state.diagram_cache),
        image_registry: Some(&state.image_registry),
    };

    let focused_target = (state.focus == Focus::Stream)
        .then_some(state.stream_target_idx)
        .flatten();
    let frame_images = md_ctx.protocol == crate::diagram::EffectiveProtocol::KittyUnicode;
    if frame_images && let Ok(mut reg) = state.image_registry.lock() {
        reg.begin_frame();
    }
    let mut rows: Vec<StreamRow> = Vec::new();
    build_all_rows(
        transcript,
        content_w,
        theme,
        state.lang,
        &md_ctx,
        focused_target,
        &mut rows,
    );

    let view_h = area.height as usize;
    let total = rows.len();
    let max_scroll = total.saturating_sub(view_h);
    let scroll = transcript.scroll_from_bottom.min(max_scroll);
    let end = total.saturating_sub(scroll);
    let start = end.saturating_sub(view_h);

    if frame_images {
        let visible_ids: std::collections::HashSet<u32> = rows[start..end]
            .iter()
            .filter_map(|r| r.rendered.kitty_row.as_ref().map(|k| k.image_id))
            .collect();
        if let Ok(mut reg) = state.image_registry.lock() {
            reg.end_frame(&visible_ids);
        }
    }

    for (offset, row) in rows[start..end].iter().enumerate() {
        let ry = area.top() + offset as u16;
        if let Some(bg) = row.rendered.fill_bg {
            fill_rect(
                buf,
                Rect::new(content_x, ry, content_w as u16, 1),
                bg,
                theme.fg,
            );
        }
        if let Some(kitty) = &row.rendered.kitty_row {
            let fg = image_id_color(kitty.image_id);
            let style = Style::default().fg(fg).bg(theme.base);
            let cols = kitty.cols.min(content_w as u16);
            for col in 0..cols {
                let x = content_x.saturating_add(col);
                if x >= max_x {
                    break;
                }
                let cell = &mut buf[(x, ry)];
                cell.set_symbol(&placeholder_cell(kitty.row_index, col));
                cell.set_style(style);
                cell.set_diff_option(CellDiffOption::None);
            }
            continue;
        }
        let mut cx = content_x;
        for seg in &row.rendered.segments {
            let start_x = cx;
            cx = put_text(buf, cx, ry, max_x, &seg.text, seg.style);
            if let Some(hit) = &seg.hit {
                hits.push(
                    Rect::new(start_x, ry, cx.saturating_sub(start_x), 1),
                    hit.clone(),
                );
            }
        }
        if let Some(hit) = &row.hit {
            hits.push(Rect::new(content_x, ry, content_w as u16, 1), hit.clone());
        }
    }
}

fn build_all_rows(
    transcript: &crate::app::state::SessionTranscript,
    content_w: usize,
    theme: &Theme,
    lang: TuiLanguage,
    md_ctx: &MarkdownContext<'_>,
    focused_target: Option<usize>,
    rows: &mut Vec<StreamRow>,
) {
    let mut target_cursor = 0usize;
    for (turn_idx, block) in transcript.turns.iter().enumerate() {
        if turn_idx > 0 {
            rows.push(StreamRow::from_rendered(RenderedLine::empty()));
        }
        build_turn_rows(
            turn_idx,
            block,
            content_w,
            theme,
            lang,
            md_ctx,
            &mut target_cursor,
            focused_target,
            rows,
        );
    }
}

fn stream_layout_rows(state: &AppState, focused_target: Option<usize>) -> (Vec<StreamRow>, usize) {
    let Some(transcript) = state.active_transcript() else {
        return (Vec::new(), 1);
    };
    let areas = super::layout::WorkbenchAreas::compute_responsive(
        Rect::new(
            0,
            0,
            state.viewport_cols.max(20),
            state.viewport_rows.max(8),
        ),
        state.left_visible,
        state.right_visible,
        state.dual_show_right,
        state.compact_pane,
    );
    let width = areas
        .center
        .map_or(state.viewport_cols.max(20), |r| r.width);
    let pad_x = if width >= 68 { 3u16 } else { 1u16 };
    let content_w = width.saturating_sub(pad_x.saturating_mul(2)).clamp(12, 92) as usize;
    let cwd_owned = state.active_session_cwd();
    let md_ctx = MarkdownContext {
        cwd: cwd_owned.as_deref(),
        home_dir: state.home_dir.as_deref(),
        protocol: crate::diagram::EffectiveProtocol::Ascii,
        cell_px: state.cell_px,
        diagram_cache: None,
        image_registry: None,
    };
    let mut rows = Vec::new();
    build_all_rows(
        transcript,
        content_w,
        &state.theme,
        state.lang,
        &md_ctx,
        focused_target,
        &mut rows,
    );
    let banner_h = u16::from(state.history_preview.is_some());
    let view_h = areas
        .center
        .map_or(state.viewport_rows.saturating_sub(6), |r| {
            r.height
                .saturating_sub(composer_height(state, r.height) + 1 + banner_h)
        })
        .max(1) as usize;
    (rows, view_h)
}

/// Scroll the active transcript so keyboard-focused stream target `target_idx` enters view.
pub(crate) fn ensure_stream_target_visible(state: &mut AppState, target_idx: usize) {
    let (rows, view_h) = stream_layout_rows(state, Some(target_idx));
    let surf = Some(state.theme.surface);
    let Some(target_row) = rows.iter().position(|r| {
        r.rendered.fill_bg == surf || r.rendered.segments.iter().any(|s| s.style.bg == surf)
    }) else {
        return;
    };
    let total = rows.len();
    let max_scroll = total.saturating_sub(view_h);
    let Some(tr) = state.active_transcript_mut() else {
        return;
    };
    let cur = tr.scroll_from_bottom.min(max_scroll);
    let end = total.saturating_sub(cur);
    let start = end.saturating_sub(view_h);
    if target_row < start {
        tr.scroll_from_bottom = total.saturating_sub(target_row + view_h).min(max_scroll);
    } else if target_row >= end {
        tr.scroll_from_bottom = total.saturating_sub(target_row + 1).min(max_scroll);
    }
}

/// Find rendered row indices matching `query` across messages, thoughts, and tool traces.
pub(crate) fn stream_match_rows(state: &AppState, query: &str) -> (Vec<usize>, usize, usize) {
    let (rows, view_h) = stream_layout_rows(state, None);
    let needle = query.to_lowercase();
    let matches = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, r)| {
            let s: String = r
                .rendered
                .segments
                .iter()
                .map(|seg| seg.text.as_str())
                .collect();
            s.to_lowercase().contains(&needle).then_some(idx)
        })
        .collect();
    (matches, rows.len(), view_h)
}

#[allow(clippy::too_many_arguments)]
fn build_turn_rows(
    turn_idx: usize,
    block: &TurnBlock,
    width: usize,
    theme: &Theme,
    lang: TuiLanguage,
    md_ctx: &MarkdownContext<'_>,
    target_cursor: &mut usize,
    focused_target: Option<usize>,
    rows: &mut Vec<StreamRow>,
) {
    let push_bar =
        |rows: &mut Vec<StreamRow>, bar: &'static str, bar_c, text_s: String, text_st| {
            rows.push(StreamRow::from_rendered(RenderedLine {
                segments: vec![
                    StyledSegment::plain(bar, Style::default().fg(bar_c).bg(theme.base)),
                    StyledSegment::plain(text_s, text_st),
                ],
                fill_bg: None,
                kitty_row: None,
            }));
        };
    match block {
        TurnBlock::User { origin, text: body } => {
            let label = match origin {
                TurnOrigin::User => text(lang, Key::RoleUserLabel),
                TurnOrigin::Dispatch => text(lang, Key::RoleDispatchLabel),
                TurnOrigin::Receipt => text(lang, Key::RoleReceiptLabel),
                TurnOrigin::Reply => text(lang, Key::RoleReplyLabel),
            };
            rows.push(StreamRow::plain(
                label,
                Style::default()
                    .fg(theme.muted)
                    .bg(theme.base)
                    .add_modifier(Modifier::BOLD),
            ));
            for line in wrap_text(body, width) {
                rows.push(StreamRow::plain(
                    line,
                    Style::default().fg(theme.fg).bg(theme.base),
                ));
            }
        }
        TurnBlock::Assistant {
            thoughts,
            tools,
            text: body,
            approvals,
            status,
            model,
            ..
        } => {
            let mut head_segs = vec![StyledSegment::plain(
                text(lang, Key::RoleAssistantLabel),
                Style::default()
                    .fg(theme.accent)
                    .bg(theme.base)
                    .add_modifier(Modifier::BOLD),
            )];
            if let Some(m) = model {
                head_segs.push(StyledSegment::plain(
                    format!(" · {m}"),
                    Style::default().fg(theme.muted).bg(theme.base),
                ));
            }
            rows.push(StreamRow::from_rendered(RenderedLine {
                segments: head_segs,
                fill_bg: None,
                kitty_row: None,
            }));

            // Collapsible frameless thoughts (`▏` guide)
            for (t_idx, thought) in thoughts.iter().enumerate() {
                let is_focused = focused_target == Some(*target_cursor);
                *target_cursor += 1;
                let arrow = if thought.expanded { "▾" } else { "▸" };
                let marker = if is_focused { "› " } else { "" };
                let label = format!("{marker}{arrow} {}", text(lang, Key::ThoughtLabel));
                let row_style = if is_focused {
                    Style::default()
                        .fg(theme.accent)
                        .bg(theme.surface)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.muted).bg(theme.base)
                };
                let mut rendered = RenderedLine::plain(label, row_style);
                if is_focused {
                    rendered = rendered.with_bg(theme.surface);
                }
                rows.push(
                    StreamRow::from_rendered(rendered).with_hit(HitAction::ToggleThought {
                        turn: turn_idx,
                        thought: t_idx,
                    }),
                );
                if thought.expanded {
                    let st = Style::default()
                        .fg(theme.muted)
                        .bg(theme.base)
                        .add_modifier(Modifier::ITALIC);
                    for line in wrap_text(&thought.text, width.saturating_sub(2)) {
                        push_bar(rows, "▏ ", theme.rule_strong, line, st);
                    }
                }
            }

            // Frameless tool & subagent traces (`▍` bar)
            for tool in tools {
                let st_raw = tool.status.as_deref().unwrap_or("");
                let bar_color = match st_raw {
                    "completed" | "done" | "ok" => theme.ok,
                    "failed" | "error" => theme.err,
                    "pending" | "waiting" => theme.warn,
                    _ => theme.accent,
                };
                let kind_label = if tool.subagent.is_some() {
                    text(lang, Key::SubagentLabel)
                } else {
                    text(lang, Key::ToolLabel)
                };
                let name = tool
                    .title
                    .as_deref()
                    .or(tool.kind.as_deref())
                    .unwrap_or(kind_label);
                let summary = if st_raw.is_empty() {
                    format!("{kind_label}: {name}")
                } else {
                    format!("{kind_label}: {name} · {st_raw}")
                };
                push_bar(
                    rows,
                    "▍ ",
                    bar_color,
                    truncate_width(&summary, width.saturating_sub(2)),
                    Style::default().fg(theme.fg_secondary).bg(theme.base),
                );
                if let Some(output) = &tool.output {
                    let home = md_ctx.home_dir.unwrap_or_else(|| Path::new("."));
                    let cwd = md_ctx.cwd.unwrap_or_else(|| Path::new("."));
                    for line in output.lines().take(3) {
                        let clipped = truncate_width(line, width.saturating_sub(4));
                        let mut segs = vec![StyledSegment::plain(
                            "▍   ",
                            Style::default().fg(theme.rule).bg(theme.base),
                        )];
                        let chars: Vec<char> = clipped.chars().collect();
                        let detected = find_paths(&clipped, md_ctx.cwd);
                        if detected.is_empty() {
                            segs.push(StyledSegment::plain(
                                clipped,
                                Style::default().fg(theme.muted).bg(theme.base),
                            ));
                        } else {
                            let mut cursor = 0usize;
                            for cand in detected {
                                let s = cand.start_char.min(chars.len());
                                let e = cand.end_char.min(chars.len());
                                if s > cursor {
                                    let before: String = chars[cursor..s].iter().collect();
                                    segs.push(StyledSegment::plain(
                                        before,
                                        Style::default().fg(theme.muted).bg(theme.base),
                                    ));
                                }
                                let token: String = chars[s..e].iter().collect();
                                let hit =
                                    location(&cand.raw, cwd, home).map(|loc| HitAction::OpenPath {
                                        path: loc.path,
                                        line: loc.line,
                                    });
                                let st = if hit.is_some() {
                                    let is_focused = focused_target == Some(*target_cursor);
                                    *target_cursor += 1;
                                    if is_focused {
                                        Style::default()
                                            .fg(theme.accent)
                                            .bg(theme.surface)
                                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                                    } else {
                                        Style::default()
                                            .fg(theme.link)
                                            .bg(theme.base)
                                            .add_modifier(Modifier::UNDERLINED)
                                    }
                                } else {
                                    Style::default().fg(theme.muted).bg(theme.base)
                                };
                                segs.push(StyledSegment {
                                    text: token,
                                    style: st,
                                    hit,
                                });
                                cursor = e;
                            }
                            if cursor < chars.len() {
                                let after: String = chars[cursor..].iter().collect();
                                segs.push(StyledSegment::plain(
                                    after,
                                    Style::default().fg(theme.muted).bg(theme.base),
                                ));
                            }
                        }
                        rows.push(StreamRow::from_rendered(RenderedLine {
                            segments: segs,
                            fill_bg: None,
                            kitty_row: None,
                        }));
                    }
                }
            }

            if !body.is_empty() {
                let mut prev_open: Option<(PathBuf, Option<usize>)> = None;
                let mut cur_tid: Option<usize> = None;
                for mut line in render_markdown_with_ctx(body, width, theme, lang, md_ctx) {
                    for seg in &mut line.segments {
                        if seg.hit.is_none() && seg.text == "▍ " {
                            continue;
                        }
                        if let Some(HitAction::OpenPath { path, line: ln }) = &seg.hit {
                            let key = (path.clone(), *ln);
                            if prev_open.as_ref() != Some(&key) {
                                cur_tid = Some(*target_cursor);
                                *target_cursor += 1;
                                prev_open = Some(key);
                            }
                            if focused_target == cur_tid {
                                seg.style = seg
                                    .style
                                    .fg(theme.accent)
                                    .bg(theme.surface)
                                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
                            }
                        } else {
                            prev_open = None;
                            cur_tid = None;
                        }
                    }
                    rows.push(StreamRow::from_rendered(line));
                }
            }

            for record in approvals {
                let (key, color) = match record.disposition {
                    ApprovalDisposition::Allowed => (Key::ApprovalAllowedLabel, theme.ok),
                    ApprovalDisposition::Denied => (Key::ApprovalDeniedLabel, theme.err),
                    ApprovalDisposition::Cancelled => (Key::ApprovalCancelledLabel, theme.muted),
                    ApprovalDisposition::Expired => (Key::ApprovalExpiredLabel, theme.warn),
                };
                let label = if record.title.is_empty() {
                    text(lang, key).into()
                } else {
                    format!("{} · {}", text(lang, key), record.title)
                };
                push_bar(
                    rows,
                    "▍ ",
                    color,
                    truncate_width(&label, width.saturating_sub(2)),
                    Style::default().fg(color).bg(theme.base),
                );
            }

            if let Some(st) = status {
                let (k, color) = match st {
                    TurnStatus::Completed => (Key::TurnCompletedLabel, theme.muted),
                    TurnStatus::Cancelled => (Key::TurnCancelledLabel, theme.warn),
                    TurnStatus::Failed => (Key::TurnFailedLabel, theme.err),
                };
                rows.push(StreamRow::plain(
                    text(lang, k),
                    Style::default().fg(color).bg(theme.base),
                ));
            }
        }
        TurnBlock::Notice {
            text: body,
            is_error,
        } => {
            let color = if *is_error { theme.err } else { theme.warn };
            let st = Style::default().fg(color).bg(theme.base);
            for line in wrap_text(body, width.saturating_sub(2)) {
                push_bar(rows, "▍ ", color, line, st);
            }
        }
    }
}

fn render_welcome(state: &AppState, area: Rect, buf: &mut Buffer) {
    let theme = &state.theme;
    let center_y = area.top().saturating_add(area.height / 3);
    let max_x = area.right().saturating_sub(2);
    let inner_w = area.width.saturating_sub(4) as usize;
    let x = area.left().saturating_add(2);

    if center_y < area.bottom() {
        put_text(
            buf,
            x,
            center_y,
            max_x,
            &truncate_width(text(state.lang, Key::WelcomeTitle), inner_w),
            Style::default()
                .fg(theme.heading)
                .bg(theme.base)
                .add_modifier(Modifier::BOLD),
        );
    }
    if center_y + 2 < area.bottom() {
        put_text(
            buf,
            x,
            center_y + 2,
            max_x,
            &truncate_width(text(state.lang, Key::WelcomeBody), inner_w),
            Style::default().fg(theme.fg_secondary).bg(theme.base),
        );
    }
    if center_y + 4 < area.bottom() {
        put_text(
            buf,
            x,
            center_y + 4,
            max_x,
            &truncate_width(text(state.lang, Key::WelcomeShortcuts), inner_w),
            Style::default().fg(theme.muted).bg(theme.base),
        );
    }
}
