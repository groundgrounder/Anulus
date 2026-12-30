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

    // Header + window filters + close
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
    cx = cx.saturating_add(3);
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

    let close_hint = text(state.lang, Key::CloseHintLabel);
    let cw = display_width(close_hint) as u16;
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

    // Dimension tabs
    if y < bottom {
        let mut tx = inner_x;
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
            tx = tx.saturating_add(3);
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

    if let Some(err) = &st.error {
        if y < bottom {
            put_text(
                buf,
                inner_x,
                y,
                max_x,
                &truncate_width(err, inner_w),
                Style::default().fg(theme.err).bg(theme.mantle),
            );
        }
        return;
    }

    let Some(report) = &st.report else {
        if y < bottom {
            put_text(
                buf,
                inner_x,
                y,
                max_x,
                text(state.lang, Key::StatsEmptyLabel),
                Style::default().fg(theme.muted).bg(theme.mantle),
            );
        }
        return;
    };

    // KPI summary strip (`surface` tier)
    if y < bottom {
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
        let summary = format!(
            "{}: {}   {}: {rework}   {}: {duration}   {}: {cost}",
            text(state.lang, Key::StatsSummaryRuns),
            report.overall.total_runs,
            text(state.lang, Key::StatsSummaryRework),
            text(state.lang, Key::StatsSummaryDuration),
            text(state.lang, Key::StatsSummaryCost),
        );
        put_text(
            buf,
            inner_x + 1,
            y,
            max_x,
            &truncate_width(&summary, inner_w.saturating_sub(2)),
            Style::default().fg(theme.fg).bg(theme.surface),
        );
        y += 2;
    }

    let footer_y = bottom.saturating_sub(1);
    // Column headers
    if y < footer_y {
        let header = format_table_row(
            text(state.lang, Key::StatsColName),
            text(state.lang, Key::StatsColRuns),
            text(state.lang, Key::StatsColDelivered),
            text(state.lang, Key::StatsColPassed),
            text(state.lang, Key::StatsColRework),
            text(state.lang, Key::StatsColTokens),
            text(state.lang, Key::StatsColCost),
            inner_w,
        );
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
    if y < footer_y {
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

    if rows.is_empty() && y < footer_y {
        put_text(
            buf,
            inner_x,
            y,
            max_x,
            text(state.lang, Key::StatsEmptyLabel),
            Style::default().fg(theme.muted).bg(theme.mantle),
        );
    } else {
        let max_rows = footer_y.saturating_sub(y) as usize;
        for (offset, (name, metrics)) in rows.iter().skip(st.scroll).take(max_rows).enumerate() {
            let ry = y + offset as u16;
            let tokens = metrics.tokens.input + metrics.tokens.output;
            let cost = format!(
                "${:.3}",
                metrics.cost.actual_usd + metrics.cost.estimated_usd
            );
            let line = format_table_row(
                name,
                &metrics.total_runs.to_string(),
                &metrics.deliveries.to_string(),
                &metrics.verify_passed.to_string(),
                &metrics.verify_rework.to_string(),
                &tokens.to_string(),
                &cost,
                inner_w,
            );
            put_text(
                buf,
                inner_x,
                ry,
                max_x,
                &line,
                Style::default().fg(theme.fg_secondary).bg(theme.mantle),
            );
        }
    }

    // Export bar
    if footer_y < bottom {
        let mut ex = inner_x;
        for (fmt, key) in [
            (StatsExportFormat::Markdown, Key::StatsExportMdBtn),
            (StatsExportFormat::Csv, Key::StatsExportCsvBtn),
            (StatsExportFormat::Json, Key::StatsExportJsonBtn),
        ] {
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
            ex = ex.saturating_add(3);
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
    let fixed = 7 + 7 + 7 + 7 + 10 + 9 + 6;
    let name_w = total_w.saturating_sub(fixed).clamp(8, 36);
    let n = truncate_width(name, name_w);
    let pad = name_w.saturating_sub(display_width(&n));
    format!(
        "{n}{} {runs:>6} {done:>6} {passed:>6} {rework:>6} {tokens:>9} {cost:>8}",
        " ".repeat(pad)
    )
}
