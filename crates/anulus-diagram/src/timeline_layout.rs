//! Mermaid `timeline` 响应式时间线布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    balanced_rows, bounding_rect, circle_outline, count_overlaps, max_text_width,
    primitives_overflow_x, push_centered_multiline, push_section_header, wrap_multiline,
};
use crate::text::{Style, TextLayout, translate};
use crate::theme::{Accent, CARD_RADIUS, CARD_STROKE_WIDTH, DiagramTheme};
use crate::timeline::{TimelineDiagram, TimelinePeriod, TimelineSection};
use crate::{
    Color, FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect,
    Scene, Shape,
};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const SECTION_SIZE: f64 = 13.8;
const SECTION_LINE_H: f64 = 19.0;
const PERIOD_SIZE: f64 = 13.8;
const PERIOD_LINE_H: f64 = 18.5;
const EVENT_SIZE: f64 = 13.2;
const EVENT_LINE_H: f64 = 18.0;
const COL_GAP: f64 = 16.0;
const MIN_COL_W: f64 = 148.0;
const VERTICAL_BREAKPOINT: f64 = 560.0;

pub fn layout_timeline(
    diagram: &TimelineDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.sections.iter().all(|s| s.periods.is_empty()) {
        return Err(LayoutError("Timeline diagram has no periods".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;
    let mut max_cols_used = 1usize;

    let mut y = SIDE;
    if let Some(title) = &diagram.title {
        let layout = wrap_multiline(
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
        let h = layout.height;
        push_centered_multiline(&mut primitives, layout.primitives, SIDE, y, inner_w);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 20.0;
    }

    let vertical_mode = width < VERTICAL_BREAKPOINT;

    for (sec_idx, section) in diagram.sections.iter().enumerate() {
        if section.periods.is_empty() {
            continue;
        }
        let accent = Accent::ALL[sec_idx % Accent::ALL.len()];

        if sec_idx > 0 {
            y += 22.0;
        }

        // Section 标题带（强调色竖条 + 标题 + 轻细延伸线）
        if let Some(sec_title) = &section.title {
            let sec_h = push_section_header(
                &mut primitives,
                sec_title,
                Style {
                    size: SECTION_SIZE,
                    weight: 600,
                    color: theme.accent_ink(accent),
                },
                Rect {
                    x: SIDE,
                    y,
                    width: inner_w,
                    height: SECTION_LINE_H,
                },
                14.0,
                12.0,
                theme.divider,
                fonts,
            );
            min_font_px = min_font_px.min(SECTION_SIZE);
            y += sec_h + 14.0;
        }

        if vertical_mode {
            y = render_vertical_section(
                section,
                sec_idx,
                accent,
                SIDE,
                y,
                inner_w,
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut min_font_px,
            );
        } else {
            let (next_y, cols_in_sec) = render_horizontal_section(
                section,
                sec_idx,
                accent,
                SIDE,
                y,
                inner_w,
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut min_font_px,
            );
            max_cols_used = max_cols_used.max(cols_in_sec);
            y = next_y;
        }
    }

    let height = y + SIDE;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: if vertical_mode { 1 } else { max_cols_used },
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                EVENT_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "timeline".into(),
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn render_horizontal_section(
    section: &TimelineSection,
    sec_idx: usize,
    accent: Accent,
    left_x: f64,
    mut y: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
) -> (f64, usize) {
    let n = section.periods.len();
    let max_cols = (((inner_w + COL_GAP) / (MIN_COL_W + COL_GAP)).floor() as usize).clamp(1, 5);
    let rows = balanced_rows(n, max_cols);
    let mut max_row_cols = 1usize;

    let (tint_fill, tint_stroke) = theme.semantic_tint(accent);
    let accent_ink = theme.accent_ink(accent);
    let dot_fill = theme.chart_series_color(sec_idx % Accent::ALL.len());
    let spine_color = theme.guide_for_hue(accent.hue());

    let mut period_offset = 0;
    for (row_idx, row_count) in rows.into_iter().enumerate() {
        if row_idx > 0 {
            y += 22.0;
        }
        max_row_cols = max_row_cols.max(row_count);
        let slice = &section.periods[period_offset..period_offset + row_count];
        let col_w = (inner_w - (row_count.saturating_sub(1) as f64) * COL_GAP) / row_count as f64;
        let pad_x = 12.0;
        let pad_y = 9.0;
        let text_avail = (col_w - pad_x * 2.0).max(40.0);

        // 预测量同行所有时期卡片高度以对齐顶排
        let period_layouts: Vec<TextLayout> = slice
            .iter()
            .map(|p| {
                wrap_multiline(
                    &p.label,
                    Style {
                        size: PERIOD_SIZE,
                        weight: 600,
                        color: accent_ink,
                    },
                    text_avail,
                    PERIOD_LINE_H,
                    fonts,
                )
            })
            .collect();
        let header_h = period_layouts
            .iter()
            .map(|l| l.height.max(PERIOD_LINE_H) + pad_y * 2.0)
            .fold(36.0_f64, f64::max);

        let spine_y = y + header_h + 18.0;
        let events_top = spine_y + 18.0;

        // 1. 水平时间轴主线
        let first_cx = left_x + col_w / 2.0;
        let last_cx = left_x + (row_count - 1) as f64 * (col_w + COL_GAP) + col_w / 2.0;
        let line_left = left_x + 6.0;
        let line_right = left_x + inner_w - 6.0;
        primitives.push(Primitive::Line {
            from: Point {
                x: if row_count == 1 {
                    line_left
                } else {
                    first_cx.min(line_left + 12.0)
                },
                y: spine_y,
            },
            to: Point {
                x: if row_count == 1 {
                    line_right
                } else {
                    last_cx.max(line_right - 12.0)
                },
                y: spine_y,
            },
            width: 2.0,
            color: spine_color,
        });

        let mut row_bottom = spine_y + 10.0;

        // 2. 逐列绘制时期头卡、里程碑圆点与事件卡片
        for (col_idx, (period, p_layout)) in slice.iter().zip(period_layouts).enumerate() {
            let p_idx = period_offset + col_idx;
            let col_x = left_x + col_idx as f64 * (col_w + COL_GAP);
            let cx = col_x + col_w / 2.0;

            let p_rect = Rect {
                x: col_x,
                y,
                width: col_w,
                height: header_h,
            };
            theme.push_card_shadow(primitives, p_rect, Shape::Rounded);
            primitives.push(Primitive::GraphShape {
                rect: p_rect,
                shape: Shape::Rounded,
                outline: crate::shape_outline(Shape::Rounded, p_rect),
                details: Vec::new(),
                fill: tint_fill,
                stroke: tint_stroke,
                stroke_width: CARD_STROKE_WIDTH,
            });
            let text_top = y + (header_h - p_layout.height) / 2.0;
            push_centered_multiline(
                primitives,
                p_layout.primitives,
                col_x + pad_x,
                text_top,
                text_avail,
            );
            *min_font_px = min_font_px.min(PERIOD_SIZE);

            hit_regions.push(HitRegion {
                label: period.label.replace('\n', " "),
                prefix: None,
                node_id: format!("period-{sec_idx}-{p_idx}"),
                rect: p_rect,
                can_collapse: false,
                collapsed: false,
                source_range: period.source_range.clone(),
                link_target: None,
                link_heading: None,
            });

            // 时期卡到主轴的短竖引线
            primitives.push(Primitive::Line {
                from: Point {
                    x: cx,
                    y: y + header_h,
                },
                to: Point { x: cx, y: spine_y },
                width: 1.35,
                color: spine_color,
            });

            // 预先布局本列所有事件卡片，确定竖向连接线末端
            let mut event_cards = Vec::with_capacity(period.events.len());
            let mut ev_y = events_top;
            let ev_pad_x = 11.0;
            let ev_pad_y = 8.0;
            let ev_text_avail = (col_w - ev_pad_x * 2.0).max(40.0);
            for (e_idx, event) in period.events.iter().enumerate() {
                let ev_layout = wrap_multiline(
                    &event.text,
                    Style {
                        size: EVENT_SIZE,
                        weight: 400,
                        color: theme.text,
                    },
                    ev_text_avail,
                    EVENT_LINE_H,
                    fonts,
                );
                let ev_h = ev_layout.height.max(EVENT_LINE_H) + ev_pad_y * 2.0;
                let ev_rect = Rect {
                    x: col_x,
                    y: ev_y,
                    width: col_w,
                    height: ev_h,
                };
                event_cards.push((e_idx, event, ev_rect, ev_layout));
                ev_y += ev_h + 9.0;
            }

            if let Some((_, _, last_rect, _)) = event_cards.last() {
                primitives.push(Primitive::Line {
                    from: Point { x: cx, y: spine_y },
                    to: Point {
                        x: cx,
                        y: last_rect.y + 4.0,
                    },
                    width: 1.2,
                    color: theme.divider,
                });
                row_bottom = row_bottom.max(last_rect.y + last_rect.height);
            }

            // 里程碑圆点（外环画布底色 + 内圆强调色）
            push_milestone_dot(primitives, cx, spine_y, 5.5, dot_fill, theme.canvas_bg);

            // 绘制事件浮层卡片
            for (e_idx, event, ev_rect, ev_layout) in event_cards {
                theme.push_card_shadow(primitives, ev_rect, Shape::Rounded);
                primitives.push(Primitive::GraphShape {
                    rect: ev_rect,
                    shape: Shape::Rounded,
                    outline: crate::shape_outline(Shape::Rounded, ev_rect),
                    details: Vec::new(),
                    fill: theme.card_fill,
                    stroke: theme.card_stroke,
                    stroke_width: CARD_STROKE_WIDTH,
                });
                let mut ev_prims = ev_layout.primitives;
                translate(&mut ev_prims, ev_rect.x + ev_pad_x, ev_rect.y + ev_pad_y);
                primitives.extend(ev_prims);
                *min_font_px = min_font_px.min(EVENT_SIZE);

                hit_regions.push(HitRegion {
                    label: event.text.replace('\n', " "),
                    prefix: None,
                    node_id: format!("event-{sec_idx}-{p_idx}-{e_idx}"),
                    rect: ev_rect,
                    can_collapse: false,
                    collapsed: false,
                    source_range: event.source_range.clone(),
                    link_target: None,
                    link_heading: None,
                });
            }
        }

        y = row_bottom;
        period_offset += row_count;
    }

    (y, max_row_cols)
}

#[allow(clippy::too_many_arguments)]
fn render_vertical_section(
    section: &TimelineSection,
    sec_idx: usize,
    accent: Accent,
    left_x: f64,
    mut y: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
) -> f64 {
    let rail_x = left_x + 10.0;
    let content_x = left_x + 28.0;
    let content_w = inner_w - 28.0;

    let (tint_fill, tint_stroke) = theme.semantic_tint(accent);
    let accent_ink = theme.accent_ink(accent);
    let dot_fill = theme.chart_series_color(sec_idx % Accent::ALL.len());
    let spine_color = theme.guide_for_hue(accent.hue());

    let rail_start_y = y + 16.0;
    let mut dot_ys = Vec::with_capacity(section.periods.len());

    // 先算出各时期与事件几何，以便主轴竖线画在底层
    struct PlacedVertical<'a> {
        p_idx: usize,
        period: &'a TimelinePeriod,
        p_rect: Rect,
        p_layout: TextLayout,
        dot_y: f64,
        events: Vec<(usize, &'a crate::timeline::TimelineEvent, Rect, TextLayout)>,
    }
    let mut placed = Vec::with_capacity(section.periods.len());

    for (p_idx, period) in section.periods.iter().enumerate() {
        if p_idx > 0 {
            y += 14.0;
        }
        let p_pad_x = 12.0;
        let p_pad_y = 7.0;
        let p_text_avail = content_w - p_pad_x * 2.0;
        let p_layout = wrap_multiline(
            &period.label,
            Style {
                size: PERIOD_SIZE,
                weight: 600,
                color: accent_ink,
            },
            p_text_avail,
            PERIOD_LINE_H,
            fonts,
        );
        let p_h = p_layout.height.max(PERIOD_LINE_H) + p_pad_y * 2.0;
        let p_w = (max_text_width(&p_layout.primitives) + p_pad_x * 2.0)
            .clamp(72.0_f64.min(content_w), content_w);
        let p_rect = Rect {
            x: content_x,
            y,
            width: p_w,
            height: p_h,
        };
        let dot_y = y + p_h / 2.0;
        dot_ys.push(dot_y);
        y += p_h + 8.0;

        let mut evs = Vec::with_capacity(period.events.len());
        let ev_pad_x = 12.0;
        let ev_pad_y = 8.0;
        let ev_avail = content_w - ev_pad_x * 2.0;
        for (e_idx, event) in period.events.iter().enumerate() {
            let ev_layout = wrap_multiline(
                &event.text,
                Style {
                    size: EVENT_SIZE,
                    weight: 400,
                    color: theme.text,
                },
                ev_avail,
                EVENT_LINE_H,
                fonts,
            );
            let ev_h = ev_layout.height.max(EVENT_LINE_H) + ev_pad_y * 2.0;
            let ev_rect = Rect {
                x: content_x,
                y,
                width: content_w,
                height: ev_h,
            };
            evs.push((e_idx, event, ev_rect, ev_layout));
            y += ev_h + 8.0;
        }
        placed.push(PlacedVertical {
            p_idx,
            period,
            p_rect,
            p_layout,
            dot_y,
            events: evs,
        });
    }

    // 竖向时间轴主线
    let rail_end_y = dot_ys.last().copied().unwrap_or(rail_start_y).max(y - 12.0);
    if rail_end_y > rail_start_y {
        primitives.push(Primitive::Line {
            from: Point {
                x: rail_x,
                y: rail_start_y,
            },
            to: Point {
                x: rail_x,
                y: rail_end_y,
            },
            width: 2.0,
            color: spine_color,
        });
    }

    for item in placed {
        // 轴点到时期卡的横连接线
        primitives.push(Primitive::Line {
            from: Point {
                x: rail_x,
                y: item.dot_y,
            },
            to: Point {
                x: content_x,
                y: item.dot_y,
            },
            width: 1.35,
            color: spine_color,
        });
        push_milestone_dot(
            primitives,
            rail_x,
            item.dot_y,
            5.2,
            dot_fill,
            theme.canvas_bg,
        );

        // 时期头卡
        primitives.push(Primitive::GraphShape {
            rect: item.p_rect,
            shape: Shape::Rounded,
            outline: crate::shape_outline(Shape::Rounded, item.p_rect),
            details: Vec::new(),
            fill: tint_fill,
            stroke: tint_stroke,
            stroke_width: CARD_STROKE_WIDTH,
        });
        let mut p_prims = item.p_layout.primitives;
        translate(&mut p_prims, item.p_rect.x + 12.0, item.p_rect.y + 7.0);
        primitives.extend(p_prims);
        *min_font_px = min_font_px.min(PERIOD_SIZE);

        hit_regions.push(HitRegion {
            label: item.period.label.replace('\n', " "),
            prefix: None,
            node_id: format!("period-{sec_idx}-{}", item.p_idx),
            rect: item.p_rect,
            can_collapse: false,
            collapsed: false,
            source_range: item.period.source_range.clone(),
            link_target: None,
            link_heading: None,
        });

        // 事件卡片
        for (e_idx, event, ev_rect, ev_layout) in item.events {
            theme.push_card_shadow(primitives, ev_rect, Shape::Rounded);
            primitives.push(Primitive::GraphShape {
                rect: ev_rect,
                shape: Shape::Rounded,
                outline: crate::shape_outline(Shape::Rounded, ev_rect),
                details: Vec::new(),
                fill: theme.card_fill,
                stroke: theme.card_stroke,
                stroke_width: CARD_STROKE_WIDTH,
            });
            let mut ev_prims = ev_layout.primitives;
            translate(&mut ev_prims, ev_rect.x + 12.0, ev_rect.y + 8.0);
            primitives.extend(ev_prims);
            *min_font_px = min_font_px.min(EVENT_SIZE);

            hit_regions.push(HitRegion {
                label: event.text.replace('\n', " "),
                prefix: None,
                node_id: format!("event-{sec_idx}-{}-{e_idx}", item.p_idx),
                rect: ev_rect,
                can_collapse: false,
                collapsed: false,
                source_range: event.source_range.clone(),
                link_target: None,
                link_heading: None,
            });
        }
    }

    let _ = CARD_RADIUS;
    y
}

fn push_milestone_dot(
    primitives: &mut Vec<Primitive>,
    cx: f64,
    cy: f64,
    radius: f64,
    fill: Color,
    halo: Color,
) {
    let outline = circle_outline(cx, cy, radius, 48);
    primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Circle,
        outline,
        details: Vec::new(),
        fill,
        stroke: halo,
        stroke_width: 2.2,
    });
}
