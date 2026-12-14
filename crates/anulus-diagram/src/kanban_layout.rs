//! Mermaid `kanban`（多列任务看板）响应式布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    balanced_rows, count_overlaps, fit_text, primitives_overflow_x, push_centered_multiline,
    push_centered_runs, push_runs, wrap_multiline,
};
use crate::kanban::{KanbanCard, KanbanColumn, KanbanDiagram, KanbanPriority};
use crate::shape::outline as shape_outline;
use crate::text::{Style, TextLayout, translate};
use crate::theme::{
    Accent, BadgeStyle, CARD_RADIUS, CARD_STROKE_WIDTH, CONTAINER_STROKE_WIDTH, DiagramTheme,
    push_bordered_pill,
};
use crate::{
    FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Primitive, Rect, Scene, Shape,
};
use std::collections::HashSet;
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const COL_TITLE_SIZE: f64 = 13.6;
const COL_TITLE_LINE_H: f64 = 18.5;
const CARD_TITLE_SIZE: f64 = 13.0;
const CARD_TITLE_LINE_H: f64 = 18.0;
const BADGE_FONT_SIZE: f64 = 10.8;
const BADGE_H: f64 = 20.0;
const BADGE_PAD_X: f64 = 7.0;
const BADGE_GAP_X: f64 = 6.0;
const BADGE_GAP_Y: f64 = 5.0;
const MIN_COL_W: f64 = 192.0;
const COL_GAP: f64 = 14.0;
const ROW_GAP: f64 = 16.0;
const CARD_GAP: f64 = 10.0;

struct PreparedChip {
    text: String,
    style: BadgeStyle,
    dot_color: Option<crate::Color>,
}

struct PreparedChipRow {
    chips: Vec<(f64, crate::Measurement, BadgeStyle, Option<crate::Color>)>,
}

struct PreparedCard<'a> {
    card: &'a KanbanCard,
    title_layout: TextLayout,
    chip_rows: Vec<PreparedChipRow>,
    height: f64,
    pad_x: f64,
    pad_y: f64,
}

struct PreparedColumn<'a> {
    col: &'a KanbanColumn,
    col_idx: usize,
    accent: Accent,
    header_title: TextLayout,
    count_text: String,
    count_w: f64,
    show_count: bool,
    header_h: f64,
    cards: Vec<PreparedCard<'a>>,
    natural_h: f64,
    col_pad: f64,
}

pub fn layout_kanban(
    diagram: &KanbanDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.columns.is_empty() {
        return Err(LayoutError("Kanban diagram has no columns".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 12.0 } else { SIDE };
    let inner_w = (width - 2.0 * side).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut min_font_px = f64::INFINITY;
    let mut y = side;

    // 1. 顶部居中标题
    if let Some(title) = &diagram.title {
        let title_layout = wrap_multiline(
            title,
            Style {
                size: TITLE_SIZE,
                weight: 600,
                color: theme.text,
            },
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = title_layout.height;
        push_centered_multiline(&mut primitives, title_layout.primitives, side, y, inner_w);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 16.0;
    }

    // 2. 按可用宽度均衡分排各列
    let col_gap = if inner_w < 260.0 { 8.0 } else { COL_GAP };
    let max_cols = ((inner_w + col_gap) / (MIN_COL_W + col_gap))
        .floor()
        .max(1.0) as usize;
    let row_counts = balanced_rows(diagram.columns.len(), max_cols);
    let max_row_cols = row_counts.iter().copied().max().unwrap_or(1);

    let mut col_offset = 0usize;
    for (row_idx, &count) in row_counts.iter().enumerate() {
        let col_w = ((inner_w - col_gap * count.saturating_sub(1) as f64) / count as f64).max(40.0);
        let mut prepared_row = Vec::with_capacity(count);
        for local_i in 0..count {
            let idx = col_offset + local_i;
            let column = &diagram.columns[idx];
            prepared_row.push(prepare_column(
                column,
                idx,
                col_w,
                theme,
                fonts,
                &mut min_font_px,
            ));
        }

        let row_h = prepared_row
            .iter()
            .map(|c| c.natural_h)
            .fold(0.0_f64, f64::max);

        for (local_i, prep) in prepared_row.into_iter().enumerate() {
            let col_x = side + local_i as f64 * (col_w + col_gap);
            render_column(
                prep,
                Rect {
                    x: col_x,
                    y,
                    width: col_w,
                    height: row_h,
                },
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut used_ids,
            );
        }

        y += row_h;
        if row_idx + 1 < row_counts.len() {
            y += ROW_GAP;
        }
        col_offset += count;
    }

    let height = y + side;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);
    let branch_hues: Vec<f64> = diagram
        .columns
        .iter()
        .enumerate()
        .map(|(i, _)| Accent::ALL[i % Accent::ALL.len()].hue())
        .collect();

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: max_row_cols,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                CARD_TITLE_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues,
            diagram_kind: "kanban".into(),
        },
    })
}

fn prepare_column<'a>(
    col: &'a KanbanColumn,
    col_idx: usize,
    col_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> PreparedColumn<'a> {
    let accent = Accent::ALL[col_idx % Accent::ALL.len()];
    let col_pad = if col_w < 130.0 { 6.0 } else { 10.0 };
    let header_pad_x = if col_w < 130.0 { 8.0 } else { 12.0 };
    let header_pad_y = 9.0;

    let count_text = col.cards.len().to_string();
    let count_m = fonts.measure(&count_text, BADGE_FONT_SIZE, 600);
    let count_w = (count_m.width + 12.0).max(20.0);

    // 窄列宽下自动判断是否保留右侧计数徽章，防止挤压列标题
    let accent_bar_space = 9.0;
    let show_count = col_w >= header_pad_x * 2.0 + accent_bar_space + count_w + 40.0;
    let title_avail_w = (col_w
        - header_pad_x * 2.0
        - accent_bar_space
        - if show_count { count_w + 8.0 } else { 0.0 })
    .max(24.0);

    let header_title = wrap_multiline(
        &col.title,
        Style {
            size: COL_TITLE_SIZE,
            weight: 600,
            color: theme.text,
        },
        title_avail_w,
        COL_TITLE_LINE_H,
        fonts,
    );
    *min_font_px = min_font_px.min(COL_TITLE_SIZE);
    if show_count {
        *min_font_px = min_font_px.min(BADGE_FONT_SIZE);
    }
    let header_h = (header_title.height + header_pad_y * 2.0).max(36.0);

    let card_w = (col_w - col_pad * 2.0).max(24.0);
    let mut cards = Vec::with_capacity(col.cards.len());
    let mut cards_h = 0.0;
    for (ci, card) in col.cards.iter().enumerate() {
        let prepared = prepare_card(card, card_w, theme, fonts, min_font_px);
        cards_h += prepared.height;
        if ci + 1 < col.cards.len() {
            cards_h += CARD_GAP;
        }
        cards.push(prepared);
    }

    let body_h = if cards.is_empty() {
        44.0
    } else {
        col_pad + cards_h + col_pad
    };

    PreparedColumn {
        col,
        col_idx,
        accent,
        header_title,
        count_text,
        count_w,
        show_count,
        header_h,
        cards,
        natural_h: header_h + body_h,
        col_pad,
    }
}

fn prepare_card<'a>(
    card: &'a KanbanCard,
    card_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> PreparedCard<'a> {
    let pad_x = if card_w < 110.0 { 6.0 } else { 11.0 };
    let pad_y = 9.0;
    let inner_w = (card_w - pad_x * 2.0).max(16.0);

    let title_layout = wrap_multiline(
        &card.title,
        Style {
            size: CARD_TITLE_SIZE,
            weight: 500,
            color: theme.text,
        },
        inner_w,
        CARD_TITLE_LINE_H,
        fonts,
    );
    *min_font_px = min_font_px.min(CARD_TITLE_SIZE);

    let mut chips = Vec::new();
    if let Some(priority) = card.priority {
        let style = match priority {
            KanbanPriority::VeryHigh | KanbanPriority::High => theme.badge(Accent::Rose),
            KanbanPriority::Normal => theme.badge(Accent::Blue),
            KanbanPriority::Low | KanbanPriority::VeryLow => theme.neutral_badge(),
        };
        chips.push(PreparedChip {
            text: priority.label().to_owned(),
            style,
            dot_color: None,
        });
    }
    if let Some(ticket) = &card.ticket {
        chips.push(PreparedChip {
            text: ticket.clone(),
            style: BadgeStyle {
                fill: theme.container_fill,
                border: theme.divider,
                text: theme.text_secondary,
            },
            dot_color: None,
        });
    }
    if let Some(assigned) = &card.assigned {
        chips.push(PreparedChip {
            text: assigned.clone(),
            style: theme.badge(Accent::Teal),
            dot_color: Some(theme.accent_ink(Accent::Teal)),
        });
    }

    let mut chip_rows: Vec<PreparedChipRow> = Vec::new();
    if !chips.is_empty() && inner_w >= 26.0 {
        *min_font_px = min_font_px.min(BADGE_FONT_SIZE);
        let mut current_row: Vec<(f64, crate::Measurement, BadgeStyle, Option<crate::Color>)> =
            Vec::new();
        let mut row_x = 0.0_f64;

        for chip in chips {
            let dot_extra = if chip.dot_color.is_some() { 9.0 } else { 0.0 };
            let max_text_w = (inner_w - BADGE_PAD_X * 2.0 - dot_extra).max(0.0);
            if max_text_w < 8.0 {
                continue;
            }
            let measured = fit_text(&chip.text, BADGE_FONT_SIZE, 550, max_text_w, fonts);
            if measured.width <= 0.0 {
                continue;
            }
            let pill_w = (measured.width + BADGE_PAD_X * 2.0 + dot_extra).min(inner_w);
            if !current_row.is_empty() && row_x + BADGE_GAP_X + pill_w > inner_w + 0.01 {
                chip_rows.push(PreparedChipRow { chips: current_row });
                current_row = Vec::new();
                row_x = 0.0;
            }
            if !current_row.is_empty() {
                row_x += BADGE_GAP_X;
            }
            current_row.push((pill_w, measured, chip.style, chip.dot_color));
            row_x += pill_w;
        }
        if !current_row.is_empty() {
            chip_rows.push(PreparedChipRow { chips: current_row });
        }
    }

    let chips_h = if chip_rows.is_empty() {
        0.0
    } else {
        8.0 + chip_rows.len() as f64 * BADGE_H
            + chip_rows.len().saturating_sub(1) as f64 * BADGE_GAP_Y
    };

    let height = pad_y * 2.0 + title_layout.height + chips_h;

    PreparedCard {
        card,
        title_layout,
        chip_rows,
        height,
        pad_x,
        pad_y,
    }
}

fn render_column(
    prep: PreparedColumn<'_>,
    rect: Rect,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    used_ids: &mut HashSet<String>,
) {
    let (_, header_fill, col_stroke) = theme.accent_container(prep.accent);

    // 1. 列外框（使用 Shape::Rounded 与 shape_outline，绝不误用 Shape::Container）
    primitives.push(Primitive::GraphShape {
        rect,
        shape: Shape::Rounded,
        outline: shape_outline(Shape::Rounded, rect),
        details: Vec::new(),
        fill: theme.container_fill,
        stroke: col_stroke,
        stroke_width: CONTAINER_STROKE_WIDTH,
    });

    // 2. 顶部协调色表头带与底部分隔线
    DiagramTheme::push_card_header_band(
        primitives,
        rect,
        prep.header_h,
        header_fill,
        theme.divider,
    );

    let header_pad_x = if rect.width < 130.0 { 8.0 } else { 12.0 };
    // 左侧 3 px 强调色竖条
    let bar_h = (prep.header_h - 18.0).clamp(10.0, 18.0);
    let bar_rect = Rect {
        x: rect.x + header_pad_x,
        y: rect.y + (prep.header_h - bar_h) / 2.0,
        width: 3.0,
        height: bar_h,
    };
    primitives.push(Primitive::RoundedRect {
        rect: bar_rect,
        radius: 1.5_f64.min(bar_rect.width / 2.0).min(bar_rect.height / 2.0),
        color: theme.accent_ink(prep.accent),
    });

    // 列标题
    let mut header_prims = prep.header_title.primitives;
    let title_y = rect.y + (prep.header_h - prep.header_title.height) / 2.0;
    translate(&mut header_prims, rect.x + header_pad_x + 9.0, title_y);
    primitives.extend(header_prims);

    // 右侧任务数微胶囊
    if prep.show_count {
        let badge_rect = Rect {
            x: rect.x + rect.width - header_pad_x - prep.count_w,
            y: rect.y + (prep.header_h - BADGE_H) / 2.0,
            width: prep.count_w,
            height: BADGE_H,
        };
        let badge_style = theme.badge(prep.accent);
        DiagramTheme::push_badge(primitives, badge_rect, BADGE_H / 2.0, badge_style);
        let m = fonts.measure(&prep.count_text, BADGE_FONT_SIZE, 600);
        let baseline = badge_rect.y + badge_rect.height / 2.0 + (m.ascent - m.descent) / 2.0;
        push_centered_runs(
            primitives,
            m,
            badge_rect.x + badge_rect.width / 2.0,
            baseline,
            Style {
                size: BADGE_FONT_SIZE,
                weight: 600,
                color: badge_style.text,
            },
        );
    }

    // 列 HitRegion 仅覆盖表头区域，避免与列内卡片 HitRegion 重叠
    let col_node_id = unique_id(
        used_ids,
        format!("col-{}", prep.col.id),
        format!("col-{}-{}", prep.col_idx, prep.col.id),
    );
    hit_regions.push(HitRegion {
        label: prep.col.title.clone(),
        prefix: None,
        node_id: col_node_id,
        rect: Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: prep.header_h,
        },
        can_collapse: false,
        collapsed: false,
        source_range: prep.col.source_range.clone(),
        link_target: None,
        link_heading: None,
    });

    // 3. 列内任务卡片
    let mut card_y = rect.y + prep.header_h + prep.col_pad;
    let card_x = rect.x + prep.col_pad;
    let card_w = (rect.width - prep.col_pad * 2.0).max(24.0);

    for card_prep in prep.cards {
        let card_rect = Rect {
            x: card_x,
            y: card_y,
            width: card_w,
            height: card_prep.height,
        };

        // 微浮底影 + 白/深灰圆角卡片
        theme.push_card_shadow(primitives, card_rect, Shape::Rounded);
        let card_r = (CARD_RADIUS - 2.0)
            .min(card_rect.width / 2.0)
            .min(card_rect.height / 2.0);
        push_bordered_pill(
            primitives,
            card_rect,
            card_r,
            theme.card_fill,
            theme.card_stroke,
            CARD_STROKE_WIDTH,
        );

        // 卡片标题
        let mut title_prims = card_prep.title_layout.primitives;
        translate(
            &mut title_prims,
            card_rect.x + card_prep.pad_x,
            card_rect.y + card_prep.pad_y,
        );
        primitives.extend(title_prims);

        // 元数据徽章行
        let mut chip_y = card_rect.y + card_prep.pad_y + card_prep.title_layout.height + 8.0;
        for row in card_prep.chip_rows {
            let mut chip_x = card_rect.x + card_prep.pad_x;
            for (pill_w, measured, style, dot_color) in row.chips {
                let pill_rect = Rect {
                    x: chip_x,
                    y: chip_y,
                    width: pill_w,
                    height: BADGE_H,
                };
                DiagramTheme::push_badge(primitives, pill_rect, BADGE_H / 2.0, style);

                let text_x = if let Some(dot) = dot_color {
                    let dot_d = 5.5_f64.min(pill_rect.height / 2.0);
                    let dot_rect = Rect {
                        x: pill_rect.x + BADGE_PAD_X,
                        y: pill_rect.y + (pill_rect.height - dot_d) / 2.0,
                        width: dot_d,
                        height: dot_d,
                    };
                    primitives.push(Primitive::RoundedRect {
                        rect: dot_rect,
                        radius: dot_d / 2.0,
                        color: dot,
                    });
                    pill_rect.x + BADGE_PAD_X + dot_d + 4.0
                } else {
                    pill_rect.x + BADGE_PAD_X
                };
                let baseline = pill_rect.y
                    + pill_rect.height / 2.0
                    + (measured.ascent - measured.descent) / 2.0;
                push_runs(
                    primitives,
                    measured.runs,
                    text_x,
                    baseline,
                    BADGE_FONT_SIZE,
                    550,
                    style.text,
                );
                chip_x += pill_w + BADGE_GAP_X;
            }
            chip_y += BADGE_H + BADGE_GAP_Y;
        }

        let card_node_id = unique_id(
            used_ids,
            format!("task-{}", card_prep.card.id),
            format!("task-{}-{}", prep.col_idx, card_prep.card.id),
        );
        hit_regions.push(HitRegion {
            label: card_prep.card.title.clone(),
            prefix: card_prep.card.ticket.clone(),
            node_id: card_node_id,
            rect: card_rect,
            can_collapse: false,
            collapsed: false,
            source_range: card_prep.card.source_range.clone(),
            link_target: None,
            link_heading: None,
        });

        card_y += card_prep.height + CARD_GAP;
    }
}

fn unique_id(used: &mut HashSet<String>, primary: String, fallback: String) -> String {
    if used.insert(primary.clone()) {
        return primary;
    }
    if used.insert(fallback.clone()) {
        return fallback;
    }
    let mut seq = 2usize;
    loop {
        let candidate = format!("{fallback}-{seq}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        seq += 1;
    }
}
