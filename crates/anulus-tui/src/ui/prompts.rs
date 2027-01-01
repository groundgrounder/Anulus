//! Frameless inline approval and multi-question user input cards (`mantle` surface).

use super::layout::{
    HitAction, HitMap, display_width, fill_rect, put_text, slice_from_display_col, truncate_width,
};
use crate::{
    app::{
        input_prompts::{ApprovalTone, approval_choices},
        state::{AppState, FieldDraft, Focus, UserInputFormState},
    },
    i18n::{Key, TuiLanguage, text},
    theme::Theme,
};
use anulus_core::agent::{ApprovalRequest, UserInputField, UserInputFieldKind};
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

/// Compute rows needed to render active inline prompts for the current session.
pub fn prompt_height(state: &AppState) -> u16 {
    if state.has_read_only_preview() {
        return 0;
    }
    let Some(transcript) = state.active_transcript() else {
        return 0;
    };
    let mut rows: u16 = 0;
    if transcript.pending_approvals.values().next().is_some() {
        rows = rows.saturating_add(4);
    }
    if let Some(form) = transcript.pending_user_inputs.values().next() {
        rows = rows.saturating_add(estimate_form_rows(form));
    }
    rows
}

fn field_row_count(field: &UserInputField) -> usize {
    let mut rows = 1usize; // label
    if field
        .header
        .as_deref()
        .is_some_and(|h| !h.trim().is_empty() && h.trim() != field.label.trim())
    {
        rows += 1;
    }
    if field
        .description
        .as_deref()
        .is_some_and(|d| !d.trim().is_empty())
    {
        rows += 1;
    }
    match field.kind {
        UserInputFieldKind::SingleSelect | UserInputFieldKind::MultiSelect => {
            rows += field.options.len();
            rows += usize::from(field.allow_other);
        }
        UserInputFieldKind::Boolean
        | UserInputFieldKind::Text
        | UserInputFieldKind::Integer
        | UserInputFieldKind::Number => {
            rows += 1;
        }
    }
    rows
}

fn estimate_form_rows(form: &UserInputFormState) -> u16 {
    let mut rows: usize = 2; // title + footer
    for field in &form.request.fields {
        rows = rows.saturating_add(field_row_count(field));
    }
    rows += usize::from(form.confirm_blank_optional);
    rows += usize::from(form.error.is_some());
    (rows as u16).clamp(4, 18)
}

/// Render the top pending approval or user input card within `area`.
pub fn render_prompts(state: &AppState, area: Rect, buf: &mut Buffer, hits: &mut HitMap) {
    if state.has_read_only_preview() || area.height == 0 || area.width < 12 {
        return;
    }
    let Some(transcript) = state.active_transcript() else {
        return;
    };
    let mut y = area.top();
    let bottom = area.bottom();

    if let Some(req) = transcript.pending_approvals.values().next() {
        let card_h = 4u16.min(bottom.saturating_sub(y));
        if card_h > 0 {
            let card = Rect::new(area.left(), y, area.width, card_h);
            let focused_btn = (state.focus == Focus::Composer && state.composer.is_empty())
                .then_some(state.approval_selected);
            let queue_count = transcript.pending_approvals.len();
            render_approval_card(
                req,
                queue_count,
                focused_btn,
                card,
                &state.theme,
                state.lang,
                buf,
                hits,
            );
            y = y.saturating_add(card_h);
        }
    }

    if let Some(form) = transcript.pending_user_inputs.values().next()
        && y < bottom
    {
        let card_h = bottom.saturating_sub(y);
        let card = Rect::new(area.left(), y, area.width, card_h);
        render_user_input_card(form, card, &state.theme, state.lang, buf, hits);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_approval_card(
    req: &ApprovalRequest,
    queue_count: usize,
    focused_btn: Option<usize>,
    area: Rect,
    theme: &Theme,
    lang: TuiLanguage,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    fill_rect(buf, area, theme.mantle, theme.fg);
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;
    let id = req.id;

    for row in area.top()..area.bottom() {
        put_text(
            buf,
            area.left(),
            row,
            area.right(),
            "▍",
            Style::default().fg(theme.warn).bg(theme.mantle),
        );
    }

    let y0 = area.top();
    let heading = if queue_count > 1 {
        format!("{} 1/{queue_count}", text(lang, Key::ApprovalTitle))
    } else {
        text(lang, Key::ApprovalTitle).to_owned()
    };
    put_text(
        buf,
        area.left() + 2,
        y0,
        max_x,
        &heading,
        Style::default()
            .fg(theme.warn)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    if y0 + 1 < area.bottom() {
        let title = req
            .title
            .as_deref()
            .unwrap_or_else(|| text(lang, Key::ApprovalTitle));
        put_text(
            buf,
            area.left() + 2,
            y0 + 1,
            max_x,
            &truncate_width(title, inner_w),
            Style::default().fg(theme.fg).bg(theme.mantle),
        );
    }
    if y0 + 2 < area.bottom() {
        let ay = y0 + 2;
        let mut cx = area.left() + 2;
        let choices = approval_choices(req, lang);
        let sel_idx = focused_btn.map(|i| i.min(choices.len().saturating_sub(1)));
        for (idx, choice) in choices.into_iter().enumerate() {
            let color = match choice.tone {
                ApprovalTone::Ok => theme.ok,
                ApprovalTone::Accent => theme.accent,
                ApprovalTone::Err => theme.err,
            };
            let is_sel = sel_idx == Some(idx);
            let bg = if is_sel { theme.surface } else { theme.mantle };
            let start = cx;
            if is_sel {
                cx = put_text(
                    buf,
                    cx,
                    ay,
                    max_x,
                    "› ",
                    Style::default()
                        .fg(color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                );
            }
            let mut label_style = Style::default()
                .fg(color)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            if is_sel {
                label_style = label_style.add_modifier(Modifier::UNDERLINED);
            }
            cx = put_text(buf, cx, ay, max_x, &choice.label, label_style);
            if !choice.hotkey.is_empty() {
                cx = put_text(
                    buf,
                    cx,
                    ay,
                    max_x,
                    &choice.hotkey,
                    Style::default().fg(theme.muted).bg(bg),
                );
            }
            hits.push(
                Rect::new(start, ay, cx.saturating_sub(start), 1),
                HitAction::DecideApproval {
                    id,
                    decision: choice.decision,
                },
            );
            cx = cx.saturating_add(2);
            if cx >= max_x {
                break;
            }
        }
    }
}

struct FormLine {
    text: String,
    style: Style,
    hit: Option<HitAction>,
    indent: u16,
    fill_bg: Option<ratatui_core::style::Color>,
    /// Multi-segment boolean row override (`Yes` / `No`).
    bool_row: Option<(usize, bool, Option<bool>)>,
    /// Optional focus anchor for scrolling this line into view.
    is_focus_anchor: bool,
}

fn horizontal_text_window(value: &str, cursor_char: usize, budget: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    let cur = cursor_char.min(chars.len());
    let mut with_cursor = String::with_capacity(value.len() + 4);
    for ch in &chars[..cur] {
        with_cursor.push(*ch);
    }
    with_cursor.push('▏');
    for ch in &chars[cur..] {
        with_cursor.push(*ch);
    }
    let before_cursor: String = chars[..cur].iter().collect();
    let cur_col = display_width(&before_cursor);
    let scroll_x = if budget > 1 && cur_col + 1 >= budget {
        cur_col + 2 - budget
    } else {
        0
    };
    slice_from_display_col(&with_cursor, scroll_x, budget.max(1))
}

fn build_form_lines(
    form: &UserInputFormState,
    inner_w: usize,
    theme: &Theme,
    lang: TuiLanguage,
) -> (Vec<FormLine>, Option<usize>) {
    let input_id = form.request.id;
    let mut lines = Vec::new();
    let mut focus_line: Option<usize> = None;

    for (f_idx, field) in form.request.fields.iter().enumerate() {
        let active_field = f_idx == form.field_cursor;
        if let Some(header) = field
            .header
            .as_deref()
            .filter(|h| !h.trim().is_empty() && h.trim() != field.label.trim())
        {
            if active_field && focus_line.is_none() {
                focus_line = Some(lines.len());
            }
            lines.push(FormLine {
                text: truncate_width(header, inner_w),
                style: Style::default()
                    .fg(theme.accent)
                    .bg(theme.mantle)
                    .add_modifier(Modifier::BOLD),
                hit: Some(HitAction::FocusInputField {
                    input_id,
                    field: f_idx,
                }),
                indent: 2,
                fill_bg: None,
                bool_row: None,
                is_focus_anchor: active_field,
            });
        }

        let tag = if field.required {
            text(lang, Key::RequiredTag)
        } else {
            text(lang, Key::OptionalTag)
        };
        let prefix = if active_field { "› " } else { "  " };
        let header_line = format!("{prefix}{} ({tag})", field.label);
        let head_style = if active_field {
            Style::default()
                .fg(theme.fg)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.fg_secondary).bg(theme.mantle)
        };
        if active_field && focus_line.is_none() {
            focus_line = Some(lines.len());
        }
        lines.push(FormLine {
            text: truncate_width(&header_line, inner_w),
            style: head_style,
            hit: Some(HitAction::FocusInputField {
                input_id,
                field: f_idx,
            }),
            indent: 2,
            fill_bg: None,
            bool_row: None,
            is_focus_anchor: active_field,
        });

        if let Some(desc) = field
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        {
            lines.push(FormLine {
                text: truncate_width(desc, inner_w.saturating_sub(2)),
                style: Style::default().fg(theme.muted).bg(theme.mantle),
                hit: None,
                indent: 4,
                fill_bg: None,
                bool_row: None,
                is_focus_anchor: false,
            });
        }

        let Some(draft) = form.drafts.get(f_idx) else {
            continue;
        };
        let opt_budget = inner_w.saturating_sub(2);
        let push_opt = |lines: &mut Vec<FormLine>,
                        focus_line: &mut Option<usize>,
                        mark: &str,
                        text_str: String,
                        checked: bool,
                        focused: bool,
                        hit: HitAction| {
            if focused {
                *focus_line = Some(lines.len());
            }
            let bg = if focused {
                theme.row_active
            } else {
                theme.mantle
            };
            let fg = if checked {
                theme.accent
            } else if focused {
                theme.fg
            } else {
                theme.fg_secondary
            };
            lines.push(FormLine {
                text: truncate_width(&format!("  {mark} {text_str}"), opt_budget),
                style: Style::default().fg(fg).bg(bg),
                hit: Some(hit),
                indent: 3,
                fill_bg: focused.then_some(theme.row_active),
                bool_row: None,
                is_focus_anchor: focused,
            });
        };
        match (field.kind, draft) {
            (
                UserInputFieldKind::SingleSelect,
                FieldDraft::SingleSelect {
                    selected,
                    using_other,
                    other_text,
                },
            ) => {
                for (o_idx, opt) in field.options.iter().enumerate() {
                    let checked = *selected == Some(o_idx) && !*using_other;
                    let focused = active_field && form.option_cursor == o_idx;
                    let desc_suffix = opt
                        .description
                        .as_deref()
                        .filter(|d| !d.trim().is_empty())
                        .map(|d| format!(" — {d}"))
                        .unwrap_or_default();
                    let label = format!("{}. {}{desc_suffix}", o_idx + 1, opt.label);
                    push_opt(
                        &mut lines,
                        &mut focus_line,
                        if checked { "●" } else { "○" },
                        label,
                        checked,
                        focused,
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: o_idx,
                            multi: false,
                        },
                    );
                }
                if field.allow_other {
                    let focused = active_field && form.option_cursor == field.options.len();
                    let prefix_lbl = format!("{}: ", text(lang, Key::OtherOptionLabel));
                    let val_budget = opt_budget.saturating_sub(display_width(&prefix_lbl) + 4);
                    let shown_other = if field.is_secret && !other_text.is_empty() {
                        text(lang, Key::UserInputSecretMask).to_owned()
                    } else if *using_other {
                        horizontal_text_window(other_text, form.other_cursor(f_idx), val_budget)
                    } else {
                        truncate_width(other_text, val_budget)
                    };
                    let mut st_focused = focused;
                    if active_field && *using_other {
                        st_focused = true;
                    }
                    push_opt(
                        &mut lines,
                        &mut focus_line,
                        if *using_other { "●" } else { "○" },
                        format!("{prefix_lbl}{shown_other}"),
                        *using_other,
                        st_focused,
                        HitAction::SelectInputOther {
                            input_id,
                            field: f_idx,
                        },
                    );
                }
            }
            (UserInputFieldKind::MultiSelect, FieldDraft::MultiSelect { selected }) => {
                for (o_idx, opt) in field.options.iter().enumerate() {
                    let checked = selected.contains(&o_idx);
                    let focused = active_field && form.option_cursor == o_idx;
                    let desc_suffix = opt
                        .description
                        .as_deref()
                        .filter(|d| !d.trim().is_empty())
                        .map(|d| format!(" — {d}"))
                        .unwrap_or_default();
                    let label = format!("{}. {}{desc_suffix}", o_idx + 1, opt.label);
                    push_opt(
                        &mut lines,
                        &mut focus_line,
                        if checked { "☑" } else { "☐" },
                        label,
                        checked,
                        focused,
                        HitAction::SelectInputOption {
                            input_id,
                            field: f_idx,
                            option: o_idx,
                            multi: true,
                        },
                    );
                }
            }
            (UserInputFieldKind::Boolean, FieldDraft::Boolean { value }) => {
                if active_field {
                    focus_line = Some(lines.len());
                }
                lines.push(FormLine {
                    text: String::new(),
                    style: Style::default().fg(theme.fg_secondary).bg(theme.mantle),
                    hit: None,
                    indent: 4,
                    fill_bg: None,
                    bool_row: Some((f_idx, active_field, *value)),
                    is_focus_anchor: active_field,
                });
            }
            (UserInputFieldKind::Text, FieldDraft::Text { value })
            | (
                UserInputFieldKind::Integer | UserInputFieldKind::Number,
                FieldDraft::Number { value },
            ) => {
                let display = if field.kind == UserInputFieldKind::Text
                    && field.is_secret
                    && !value.is_empty()
                {
                    text(lang, Key::UserInputSecretMask).to_owned()
                } else {
                    horizontal_text_window(value, form.text_cursor(f_idx), opt_budget)
                };
                if active_field {
                    focus_line = Some(lines.len());
                }
                lines.push(FormLine {
                    text: display,
                    style: Style::default().fg(theme.fg).bg(theme.surface),
                    hit: Some(HitAction::FocusInputField {
                        input_id,
                        field: f_idx,
                    }),
                    indent: 4,
                    fill_bg: Some(theme.surface),
                    bool_row: None,
                    is_focus_anchor: active_field,
                });
            }
            _ => {}
        }
    }

    (lines, focus_line)
}

fn render_user_input_card(
    form: &UserInputFormState,
    area: Rect,
    theme: &Theme,
    lang: TuiLanguage,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    fill_rect(buf, area, theme.mantle, theme.fg);
    let max_x = area.right().saturating_sub(1);
    let inner_w = area.width.saturating_sub(4) as usize;
    let input_id = form.request.id;

    for row in area.top()..area.bottom() {
        put_text(
            buf,
            area.left(),
            row,
            area.right(),
            "▍",
            Style::default().fg(theme.accent).bg(theme.mantle),
        );
    }

    let mut y = area.top();
    let bottom = area.bottom();
    let footer_h = 1u16 + u16::from(form.confirm_blank_optional) + u16::from(form.error.is_some());
    let fields_bottom = bottom.saturating_sub(footer_h);
    let avail_h = fields_bottom.saturating_sub(y.saturating_add(1)) as usize;

    let (lines, focus_line) = build_form_lines(form, inner_w, theme, lang);
    let total_lines = lines.len();
    let scroll = if avail_h > 0 && total_lines > avail_h {
        let target = focus_line.unwrap_or(0);
        if target >= avail_h {
            (target + 1 - avail_h).min(total_lines.saturating_sub(avail_h))
        } else {
            form.field_scroll.min(total_lines.saturating_sub(avail_h))
        }
    } else {
        0
    };

    let title = form
        .request
        .title
        .as_deref()
        .unwrap_or_else(|| text(lang, Key::UserInputTitle));
    let title_end = put_text(
        buf,
        area.left() + 2,
        y,
        max_x,
        &truncate_width(title, inner_w),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    if avail_h > 0 && total_lines > avail_h {
        let up_mark = if scroll > 0 { "↑" } else { "" };
        let down_mark = if scroll + avail_h < total_lines {
            "↓"
        } else {
            ""
        };
        let ind = format!("{up_mark}{down_mark} {}/{total_lines}", scroll + 1);
        let iw = display_width(&ind) as u16;
        if max_x > title_end.saturating_add(iw + 1) {
            put_text(
                buf,
                max_x.saturating_sub(iw),
                y,
                max_x,
                &ind,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
    y += 1;

    for (offset, line) in lines.iter().skip(scroll).take(avail_h).enumerate() {
        let ry = y + offset as u16;
        if ry >= fields_bottom {
            break;
        }
        if let Some(bg) = line.fill_bg {
            fill_rect(
                buf,
                Rect::new(
                    area.left() + line.indent,
                    ry,
                    area.width.saturating_sub(line.indent + 1),
                    1,
                ),
                bg,
                theme.fg,
            );
        }
        if let Some((f_idx, active_field, val)) = line.bool_row {
            let yes_focused = active_field && form.option_cursor.is_multiple_of(2);
            let no_focused = active_field && form.option_cursor % 2 == 1;
            let yes_mark = if val == Some(true) { "●" } else { "○" };
            let no_mark = if val == Some(false) { "●" } else { "○" };
            let mut cx = area.left() + line.indent;
            let y_bg = if yes_focused {
                theme.row_active
            } else {
                theme.mantle
            };
            let y_start = cx;
            let y_txt = format!(
                "{}{yes_mark} {}",
                if yes_focused { "› " } else { "" },
                text(lang, Key::YesOptionLabel)
            );
            cx = put_text(
                buf,
                cx,
                ry,
                max_x,
                &y_txt,
                Style::default()
                    .fg(if val == Some(true) {
                        theme.accent
                    } else if yes_focused {
                        theme.fg
                    } else {
                        theme.fg_secondary
                    })
                    .bg(y_bg),
            );
            hits.push(
                Rect::new(y_start, ry, cx.saturating_sub(y_start), 1),
                HitAction::SelectInputOption {
                    input_id,
                    field: f_idx,
                    option: 0,
                    multi: false,
                },
            );
            cx = cx.saturating_add(3);
            let n_bg = if no_focused {
                theme.row_active
            } else {
                theme.mantle
            };
            let n_start = cx;
            let n_txt = format!(
                "{}{no_mark} {}",
                if no_focused { "› " } else { "" },
                text(lang, Key::NoOptionLabel)
            );
            cx = put_text(
                buf,
                cx,
                ry,
                max_x,
                &n_txt,
                Style::default()
                    .fg(if val == Some(false) {
                        theme.accent
                    } else if no_focused {
                        theme.fg
                    } else {
                        theme.fg_secondary
                    })
                    .bg(n_bg),
            );
            hits.push(
                Rect::new(n_start, ry, cx.saturating_sub(n_start), 1),
                HitAction::SelectInputOption {
                    input_id,
                    field: f_idx,
                    option: 1,
                    multi: false,
                },
            );
            continue;
        }
        let _ = line.is_focus_anchor;
        let x = area.left() + line.indent;
        let end = put_text(buf, x, ry, max_x, &line.text, line.style);
        if let Some(hit) = &line.hit {
            let hit_w = if line.fill_bg.is_some() {
                max_x.saturating_sub(x)
            } else {
                end.saturating_sub(x)
            };
            hits.push(Rect::new(x, ry, hit_w, 1), hit.clone());
        }
    }

    let mut fy = fields_bottom;
    if form.confirm_blank_optional && fy < bottom {
        fill_rect(
            buf,
            Rect::new(area.left() + 1, fy, area.width.saturating_sub(2), 1),
            theme.warn_wash,
            theme.warn,
        );
        put_text(
            buf,
            area.left() + 2,
            fy,
            max_x,
            &truncate_width(text(lang, Key::UserInputBlankOptionalNotice), inner_w),
            Style::default().fg(theme.warn).bg(theme.warn_wash),
        );
        fy += 1;
    }
    if let Some(err) = &form.error
        && fy < bottom
    {
        put_text(
            buf,
            area.left() + 2,
            fy,
            max_x,
            &truncate_width(err, inner_w),
            Style::default().fg(theme.err).bg(theme.mantle),
        );
        fy += 1;
    }
    if fy < bottom {
        let mut cx = area.left() + 2;
        let sub_focused = form.is_submit_focused();
        let sub_bg = if sub_focused {
            theme.surface
        } else {
            theme.mantle
        };
        let sub_start = cx;
        if sub_focused {
            cx = put_text(
                buf,
                cx,
                fy,
                max_x,
                "› ",
                Style::default()
                    .fg(theme.accent)
                    .bg(sub_bg)
                    .add_modifier(Modifier::BOLD),
            );
        }
        let mut sub_style = Style::default()
            .fg(theme.accent)
            .bg(sub_bg)
            .add_modifier(Modifier::BOLD);
        if sub_focused {
            sub_style = sub_style.add_modifier(Modifier::UNDERLINED);
        }
        let sub_label = text(lang, Key::SubmitBtn);
        let s_end = put_text(buf, cx, fy, max_x, sub_label, sub_style);
        hits.push(
            Rect::new(sub_start, fy, s_end.saturating_sub(sub_start), 1),
            HitAction::SubmitUserInput(input_id),
        );
        cx = s_end.saturating_add(3);
        let skip_focused = form.is_skip_focused();
        let skip_bg = if skip_focused {
            theme.surface
        } else {
            theme.mantle
        };
        let skip_start = cx;
        if skip_focused {
            cx = put_text(
                buf,
                cx,
                fy,
                max_x,
                "› ",
                Style::default()
                    .fg(theme.warn)
                    .bg(skip_bg)
                    .add_modifier(Modifier::BOLD),
            );
        }
        let skip_style = if skip_focused {
            Style::default()
                .fg(theme.warn)
                .bg(skip_bg)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(theme.muted).bg(skip_bg)
        };
        let skip_label = text(lang, Key::SkipBtn);
        let k_end = put_text(buf, cx, fy, max_x, skip_label, skip_style);
        hits.push(
            Rect::new(skip_start, fy, k_end.saturating_sub(skip_start), 1),
            HitAction::SkipUserInput(input_id),
        );
        let hint = text(lang, Key::UserInputHintKeys);
        let hw = display_width(hint) as u16;
        if max_x > k_end.saturating_add(hw + 2) {
            put_text(
                buf,
                max_x.saturating_sub(hw),
                fy,
                max_x,
                hint,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
}
