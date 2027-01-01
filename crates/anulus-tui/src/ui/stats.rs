//! Frameless multi-dimensional statistics overlay using horizontal-rule booktabs tables.

use super::layout::{
    HitAction, HitMap, centered_overlay_rect, display_width, fill_rect, put_rule, put_text,
    truncate_width,
};
use crate::{
    app::state::{AppState, StatsExportFormat, StatsState, StatsTab, StatsWindow},
    i18n::{Key, text},
};
use anulus_core::stats::Metrics;
use ratatui_core::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

/// Compute visible table row count for Statistics at `(cols, rows)`.
pub fn stats_visible_rows(cols: u16, rows: u16) -> usize {
    let rect = centered_overlay_rect(Rect::new(0, 0, cols.max(20), rows.max(8)), 98, 28);
    let inner_w = rect.width.saturating_sub(4) as usize;
    let wrapped_header = usize::from(inner_w < 54);
    // header + optional window line + tabs + rule + KPI + gap + col header + rule + footer = 8 (+1)
    let overhead = 8 + wrapped_header;
    (rect.height as usize).saturating_sub(overhead).max(1)
}

pub fn render_stats_overlay(
    state: &AppState,
    st: &StatsState,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let rect = centered_overlay_rect(buf.area, 98, 28);
    fill_rect(buf, rect, theme.mantle, theme.fg);
    hits.push(rect, HitAction::Noop);
    let inner_x = rect.left().saturating_add(2);
    let max_x = rect.right().saturating_sub(2);
    let inner_w = rect.width.saturating_sub(4) as usize;
    let mut y = rect.top();
    let bottom = rect.bottom();
    let wrap_windows = inner_w < 54;

    // Header + close
    let mut cx = put_text(
        buf,
        inner_x,
        y,
        max_x,
        text(state.lang, Key::StatsTitle),
        Style::default()
            .fg(theme.accent)
            .bg(theme.mantle)
            .add_modifier(Modifier::BOLD),
    );
    let close_hint = text(state.lang, Key::CloseHintLabel);
    let cw = display_width(close_hint) as u16;
    if !wrap_windows {
        cx = cx.saturating_add(3);
        render_window_pills(state, st, cx, y, max_x, buf, hits);
        if max_x > cx.saturating_add(cw + 28) {
            let rx = max_x.saturating_sub(cw);
            let end = put_text(
                buf,
                rx,
                y,
                max_x,
                close_hint,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            hits.push(
                Rect::new(rx, y, end.saturating_sub(rx), 1),
                HitAction::CloseOverlay,
            );
        }
        y += 1;
    } else {
        if max_x > cx.saturating_add(cw + 2) {
            let rx = max_x.saturating_sub(cw);
            let end = put_text(
                buf,
                rx,
                y,
                max_x,
                close_hint,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
            hits.push(
                Rect::new(rx, y, end.saturating_sub(rx), 1),
                HitAction::CloseOverlay,
            );
        }
        y += 1;
        if y < bottom {
            render_window_pills(state, st, inner_x, y, max_x, buf, hits);
            y += 1;
        }
    }

    // Dimension tabs (compact spacing at narrow widths so all 4 remain visible).
    if y < bottom {
        let mut tx = inner_x;
        let gap = if inner_w < 44 { 1u16 } else { 3u16 };
        for (tab, key) in [
            (StatsTab::Families, Key::StatsTabFamilies),
            (StatsTab::Models, Key::StatsTabModels),
            (StatsTab::Tools, Key::StatsTabTools),
            (StatsTab::Workspaces, Key::StatsTabWorkspaces),
        ] {
            let active = st.tab == tab;
            let style = if active {
                Style::default()
                    .fg(theme.fg)
                    .bg(theme.mantle)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted).bg(theme.mantle)
            };
            let start = tx;
            tx = put_text(buf, tx, y, max_x, text(state.lang, key), style);
            hits.push(
                Rect::new(start, y, tx.saturating_sub(start), 1),
                HitAction::SelectStatsTab(tab),
            );
            tx = tx.saturating_add(gap);
        }
        y += 1;
    }

    if y < bottom {
        put_rule(
            buf,
            rect.left() + 1,
            y,
            rect.width.saturating_sub(2),
            theme.rule,
            theme.mantle,
        );
        y += 1;
    }

    let footer_y = bottom.saturating_sub(1);

    if let Some(err) = &st.error {
        if y < footer_y {
            put_text(
                buf,
                inner_x,
                y,
                max_x,
                &truncate_width(err, inner_w),
                Style::default().fg(theme.err).bg(theme.mantle),
            );
        }
        render_export_bar(
            state, st, inner_x, footer_y, max_x, inner_w, false, buf, hits,
        );
        return;
    }

    let Some(report) = &st.report else {
        if y < footer_y {
            put_text(
                buf,
                inner_x,
                y,
                max_x,
                text(state.lang, Key::StatsEmptyLabel),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        render_export_bar(
            state, st, inner_x, footer_y, max_x, inner_w, false, buf, hits,
        );
        return;
    };

    // KPI summary strip (`surface` tier)
    if y < footer_y {
        fill_rect(
            buf,
            Rect::new(inner_x, y, rect.width.saturating_sub(4), 1),
            theme.surface,
            theme.fg,
        );
        let rework = report
            .overall
            .rework_rate
            .map_or_else(|| "—".into(), |r| format!("{:.1}%", r * 100.0));
        let duration = report
            .overall
            .mean_duration_sec
            .map_or_else(|| "—".into(), |s| format!("{s:.1}s"));
        let cost = format!(
            "${:.3}",
            report.overall.cost.actual_usd + report.overall.cost.estimated_usd
        );
        let summary = if inner_w < 54 {
            format!(
                "{}: {}  {}: {cost}",
                text(state.lang, Key::StatsSummaryRuns),
                report.overall.total_runs,
                text(state.lang, Key::StatsSummaryCost),
            )
        } else {
            format!(
                "{}: {}   {}: {rework}   {}: {duration}   {}: {cost}",
                text(state.lang, Key::StatsSummaryRuns),
                report.overall.total_runs,
                text(state.lang, Key::StatsSummaryRework),
                text(state.lang, Key::StatsSummaryDuration),
                text(state.lang, Key::StatsSummaryCost),
            )
        };
        put_text(
            buf,
            inner_x + 1,
            y,
            max_x,
            &truncate_width(&summary, inner_w.saturating_sub(2)),
            Style::default().fg(theme.fg).bg(theme.surface),
        );
        y += 1;
        if footer_y.saturating_sub(y) >= 4 {
            y += 1;
        }
    }

    let compact_cols = inner_w < 60;
    let export_status_reserve =
        u16::from(st.last_export.is_some() && footer_y.saturating_sub(y) >= 4);
    let table_bottom = footer_y.saturating_sub(export_status_reserve);

    // Column headers
    if y < table_bottom {
        let header = if compact_cols {
            format_compact_row(
                text(state.lang, Key::StatsColName),
                text(state.lang, Key::StatsColRuns),
                text(state.lang, Key::StatsColDelivered),
                text(state.lang, Key::StatsColCost),
                inner_w,
            )
        } else {
            format_table_row(
                text(state.lang, Key::StatsColName),
                text(state.lang, Key::StatsColRuns),
                text(state.lang, Key::StatsColDelivered),
                text(state.lang, Key::StatsColPassed),
                text(state.lang, Key::StatsColRework),
                text(state.lang, Key::StatsColTokens),
                text(state.lang, Key::StatsColCost),
                inner_w,
            )
        };
        put_text(
            buf,
            inner_x,
            y,
            max_x,
            &header,
            Style::default()
                .fg(theme.muted)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        y += 1;
    }
    if y < table_bottom {
        put_rule(
            buf,
            inner_x,
            y,
            rect.width.saturating_sub(4),
            theme.rule_strong,
            theme.mantle,
        );
        y += 1;
    }

    let rows: Vec<(String, &Metrics)> = match st.tab {
        StatsTab::Families => report
            .by_model_family
            .iter()
            .map(|f| (f.name.clone(), &f.metrics))
            .collect(),
        StatsTab::Models => report
            .by_model
            .iter()
            .map(|m| (m.name.clone().unwrap_or_else(|| "—".into()), &m.metrics))
            .collect(),
        StatsTab::Tools => report
            .by_engine
            .iter()
            .map(|g| (g.name.clone().unwrap_or_else(|| "—".into()), &g.metrics))
            .collect(),
        StatsTab::Workspaces => report
            .by_workspace
            .iter()
            .map(|g| (g.name.clone().unwrap_or_else(|| "—".into()), &g.metrics))
            .collect(),
    };

    if rows.is_empty() && y < table_bottom {
        put_text(
            buf,
            inner_x,
            y,
            max_x,
            text(state.lang, Key::StatsEmptyLabel),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    } else if y < table_bottom {
        let max_rows = table_bottom.saturating_sub(y) as usize;
        let max_scroll = rows.len().saturating_sub(max_rows);
        let scroll = st.scroll.min(max_scroll);
        for (offset, (name, metrics)) in rows.iter().skip(scroll).take(max_rows).enumerate() {
            let ry = y + offset as u16;
            let tokens = metrics.tokens.input + metrics.tokens.output;
            let cost = format!(
                "${:.3}",
                metrics.cost.actual_usd + metrics.cost.estimated_usd
            );
            let line = if compact_cols {
                format_compact_row(
                    name,
                    &metrics.total_runs.to_string(),
                    &metrics.deliveries.to_string(),
                    &cost,
                    inner_w,
                )
            } else {
                format_table_row(
                    name,
                    &metrics.total_runs.to_string(),
                    &metrics.deliveries.to_string(),
                    &metrics.verify_passed.to_string(),
                    &metrics.verify_rework.to_string(),
                    &tokens.to_string(),
                    &cost,
                    inner_w,
                )
            };
            put_text(
                buf,
                inner_x,
                ry,
                max_x,
                &line,
                Style::default().fg(theme.fg_secondary).bg(theme.mantle),
            );
        }
        if rows.len() > max_rows {
            let indicator = format!(
                "{}-{}/{}",
                scroll + 1,
                (scroll + max_rows).min(rows.len()),
                rows.len()
            );
            let iw = display_width(&indicator) as u16;
            if max_x > inner_x + iw + 12 {
                put_text(
                    buf,
                    max_x.saturating_sub(iw),
                    table_bottom.saturating_sub(1),
                    max_x,
                    &indicator,
                    Style::default().fg(theme.muted).bg(theme.mantle),
                );
            }
        }
    }

    if export_status_reserve == 1
        && let Some(path) = &st.last_export
    {
        let note = format!(
            "{}: {}",
            text(state.lang, Key::StatsLastExportLabel),
            path.display()
        );
        put_text(
            buf,
            inner_x,
            table_bottom,
            max_x,
            &truncate_width(&note, inner_w),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    }

    render_export_bar(
        state,
        st,
        inner_x,
        footer_y,
        max_x,
        inner_w,
        export_status_reserve == 0,
        buf,
        hits,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_window_pills(
    state: &AppState,
    st: &StatsState,
    mut cx: u16,
    y: u16,
    max_x: u16,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    for (win, key) in [
        (StatsWindow::Days7, Key::StatsWindow7d),
        (StatsWindow::Days15, Key::StatsWindow15d),
        (StatsWindow::Days30, Key::StatsWindow30d),
        (StatsWindow::All, Key::StatsWindowAll),
    ] {
        let active = st.window == win;
        let style = if active {
            Style::default()
                .fg(theme.accent_on_fill)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted).bg(theme.mantle)
        };
        let label = format!(" {} ", text(state.lang, key));
        let start = cx;
        cx = put_text(buf, cx, y, max_x, &label, style);
        hits.push(
            Rect::new(start, y, cx.saturating_sub(start), 1),
            HitAction::SelectStatsWindow(win),
        );
        cx = cx.saturating_add(1);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_export_bar(
    state: &AppState,
    st: &StatsState,
    inner_x: u16,
    footer_y: u16,
    max_x: u16,
    inner_w: usize,
    show_inline_export: bool,
    buf: &mut Buffer,
    hits: &mut HitMap,
) {
    let theme = &state.theme;
    let use_short = inner_w < 48;
    let gap = if use_short { 2u16 } else { 3u16 };
    let mut ex = inner_x;
    let entries = if use_short {
        [
            (StatsExportFormat::Markdown, Key::StatsExportMdShort),
            (StatsExportFormat::Csv, Key::StatsExportCsvShort),
            (StatsExportFormat::Json, Key::StatsExportJsonShort),
        ]
    } else {
        [
            (StatsExportFormat::Markdown, Key::StatsExportMdBtn),
            (StatsExportFormat::Csv, Key::StatsExportCsvBtn),
            (StatsExportFormat::Json, Key::StatsExportJsonBtn),
        ]
    };
    for (fmt, key) in entries {
        let start = ex;
        ex = put_text(
            buf,
            ex,
            footer_y,
            max_x,
            text(state.lang, key),
            Style::default()
                .fg(theme.link)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        );
        hits.push(
            Rect::new(start, footer_y, ex.saturating_sub(start), 1),
            HitAction::ExportStats(fmt),
        );
        ex = ex.saturating_add(gap);
    }
    if !use_short
        && show_inline_export
        && let Some(path) = &st.last_export
        && ex < max_x
    {
        let short = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("exported");
        let label = format!("{}: {short}", text(state.lang, Key::StatsLastExportLabel));
        let lw = display_width(&label) as u16;
        if max_x > ex.saturating_add(lw) {
            put_text(
                buf,
                max_x.saturating_sub(lw),
                footer_y,
                max_x,
                &label,
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn format_table_row(
    name: &str,
    runs: &str,
    done: &str,
    passed: &str,
    rework: &str,
    tokens: &str,
    cost: &str,
    total_w: usize,
) -> String {
    // 1+6 + 1+6 + 1+6 + 1+6 + 1+9 + 1+8 = 47
    let fixed = 47;
    let name_w = total_w.saturating_sub(fixed).clamp(8, 36);
    let n = truncate_width(name, name_w);
    let pad = name_w.saturating_sub(display_width(&n));
    format!(
        "{n}{} {runs:>6} {done:>6} {passed:>6} {rework:>6} {tokens:>9} {cost:>8}",
        " ".repeat(pad)
    )
}

fn format_compact_row(name: &str, runs: &str, done: &str, cost: &str, total_w: usize) -> String {
    // 1+4 + 1+4 + 1+7 = 18
    let fixed = 18;
    let name_w = total_w.saturating_sub(fixed).clamp(6, 24);
    let n = truncate_width(name, name_w);
    let pad = name_w.saturating_sub(display_width(&n));
    format!("{n}{} {runs:>4} {done:>4} {cost:>7}", " ".repeat(pad))
}
