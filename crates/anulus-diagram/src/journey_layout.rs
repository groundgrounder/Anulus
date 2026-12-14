//! Mermaid `journey`（用户旅程图）响应式布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    balanced_rows, bounding_rect, circle_outline, count_overlaps, fit_text, primitives_overflow_x,
    push_centered_multiline, push_centered_runs, push_runs, push_section_header, wrap_multiline,
};
use crate::journey::{JourneyDiagram, JourneyTask};
use crate::text::{Style, translate};
use crate::theme::push_bordered_pill;
use crate::theme::{Accent, CARD_RADIUS, CARD_STROKE_WIDTH, DiagramTheme};
use crate::{
    Color, EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Point,
    Primitive, Rect, Scene, Shape,
};
use std::collections::HashMap;
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const LEGEND_SIZE: f64 = 12.0;
const SECTION_SIZE: f64 = 13.4;
const SECTION_LINE_H: f64 = 18.0;
const TASK_SIZE: f64 = 13.0;
const TASK_LINE_H: f64 = 17.8;
const SCORE_SIZE: f64 = 11.0;
const VERTICAL_BREAKPOINT: f64 = 560.0;
const CARD_GAP: f64 = 12.0;
const SECTION_GAP: f64 = 16.0;
const EMOTION_BAND_H: f64 = 50.0;

pub fn layout_journey(
    diagram: &JourneyDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    let total_tasks: usize = diagram.sections.iter().map(|s| s.tasks.len()).sum();
    if total_tasks == 0 {
        return Err(LayoutError("Journey diagram has no tasks".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;
    let mut y = SIDE;

    // 1. 顶部居中标题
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
        y += h + 14.0;
    }

    // 2. 紧凑参与者彩色圆点图例
    let actor_colors: HashMap<&str, Color> = diagram
        .actors
        .iter()
        .enumerate()
        .map(|(idx, name)| (name.as_str(), theme.chart_series_color(idx)))
        .collect();
    if !diagram.actors.is_empty() {
        y = render_actor_legend(
            &diagram.actors,
            &actor_colors,
            SIDE,
            y,
            inner_w,
            theme,
            fonts,
            &mut primitives,
        );
        min_font_px = min_font_px.min(LEGEND_SIZE);
        y += 18.0;
    }

    // 3. 响应式主体：窄宽纵向卡片列表 / 宽屏全景单排或分节多列横排
    let vertical_mode = width < VERTICAL_BREAKPOINT;
    let mut task_counter = 0usize;
    let (body_bottom, columns) = if vertical_mode {
        let end_y = render_vertical(
            diagram,
            &actor_colors,
            SIDE,
            y,
            inner_w,
            theme,
            fonts,
            &mut primitives,
            &mut hit_regions,
            &mut min_font_px,
            &mut task_counter,
        );
        (end_y, 1)
    } else {
        // 判断全部阶段能否在单条全景横带中舒适排下（每卡 >= 122 px）
        let n_secs = diagram.sections.len();
        let panoramic_gaps = n_secs.saturating_sub(1) as f64 * SECTION_GAP
            + total_tasks.saturating_sub(n_secs) as f64 * CARD_GAP;
        let panoramic_card_w = (inner_w - panoramic_gaps) / total_tasks as f64;
        if panoramic_card_w >= 122.0 {
            let end_y = render_panoramic(
                diagram,
                &actor_colors,
                SIDE,
                y,
                panoramic_card_w,
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut min_font_px,
                &mut task_counter,
            );
            (end_y, total_tasks)
        } else {
            render_section_rows(
                diagram,
                &actor_colors,
                SIDE,
                y,
                inner_w,
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut min_font_px,
                &mut task_counter,
            )
        }
    };

    let height = body_bottom + SIDE;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                TASK_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "journey".into(),
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn render_actor_legend(
    actors: &[String],
    actor_colors: &HashMap<&str, Color>,
    left_x: f64,
    top_y: f64,
    avail_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
) -> f64 {
    let gap_x = 16.0;
    let row_h = 20.0;
    let dot_r = 4.2;

    let mut rows: Vec<Vec<(usize, f64)>> = vec![Vec::new()];
    let mut row_w = 0.0_f64;
    for (idx, actor) in actors.iter().enumerate() {
        let tw = fonts
            .measure(actor, LEGEND_SIZE, 500)
            .width
            .min(avail_w - dot_r * 2.0 - 6.0);
        let item_w = dot_r * 2.0 + 6.0 + tw;
        if !rows.last().unwrap().is_empty() && row_w + gap_x + item_w > avail_w {
            rows.push(Vec::new());
            row_w = 0.0;
        }
        if !rows.last().unwrap().is_empty() {
            row_w += gap_x;
        }
        rows.last_mut().unwrap().push((idx, item_w));
        row_w += item_w;
    }

    let mut y = top_y;
    for row in rows {
        let total_w: f64 =
            row.iter().map(|(_, w)| *w).sum::<f64>() + gap_x * row.len().saturating_sub(1) as f64;
        let mut x = left_x + ((avail_w - total_w) / 2.0).max(0.0);
        let cy = y + row_h / 2.0;
        for (idx, item_w) in row {
            let name = &actors[idx];
            let color = actor_colors[name.as_str()];
            let dot = circle_outline(x + dot_r, cy, dot_r, 18);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&dot),
                shape: Shape::Circle,
                outline: dot,
                details: Vec::new(),
                fill: color,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            let m = fit_text(name, LEGEND_SIZE, 500, avail_w - dot_r * 2.0 - 6.0, fonts);
            push_runs(
                primitives,
                m.runs,
                x + dot_r * 2.0 + 6.0,
                cy + LEGEND_SIZE * 0.34,
                LEGEND_SIZE,
                500,
                theme.text_secondary,
            );
            x += item_w + gap_x;
        }
        y += row_h + 4.0;
    }
    y - 4.0
}

#[allow(clippy::too_many_arguments)]
fn render_panoramic(
    diagram: &JourneyDiagram,
    actor_colors: &HashMap<&str, Color>,
    left_x: f64,
    top_y: f64,
    card_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
    task_counter: &mut usize,
) -> f64 {
    // 1. 预排全部阶段标头，统一标头高度
    let has_any_section_title = diagram.sections.iter().any(|s| s.title.is_some());
    let mut sec_headers = Vec::with_capacity(diagram.sections.len());
    let mut max_header_h = 0.0_f64;
    let mut x = left_x;

    for (sec_idx, section) in diagram.sections.iter().enumerate() {
        let sec_w = section.tasks.len() as f64 * card_w
            + section.tasks.len().saturating_sub(1) as f64 * CARD_GAP;
        let accent = Accent::ALL[sec_idx % Accent::ALL.len()];
        let header_wrapped = section.title.as_deref().map(|t| {
            *min_font_px = min_font_px.min(SECTION_SIZE);
            wrap_multiline(
                t,
                Style {
                    size: SECTION_SIZE,
                    weight: 600,
                    color: theme.accent_ink(accent),
                },
                (sec_w - 20.0).max(40.0),
                SECTION_LINE_H,
                fonts,
            )
        });
        let h = header_wrapped
            .as_ref()
            .map_or(0.0, |w| (w.height + 12.0).max(30.0));
        max_header_h = max_header_h.max(h);
        sec_headers.push((x, sec_w, accent, header_wrapped));
        x += sec_w + SECTION_GAP;
    }

    let mut y = top_y;
    if has_any_section_title {
        for (sx, sw, accent, wrapped) in sec_headers {
            let (fill, stroke) = theme.semantic_tint(accent);
            let rect = Rect {
                x: sx,
                y,
                width: sw,
                height: max_header_h,
            };
            push_bordered_pill(primitives, rect, 8.0, fill, stroke, 1.0);
            if let Some(w) = wrapped {
                let ty = y + (max_header_h - w.height) / 2.0;
                push_centered_multiline(
                    primitives,
                    w.primitives,
                    sx + 10.0,
                    ty,
                    (sw - 20.0).max(20.0),
                );
            }
        }
        y += max_header_h + 12.0;
    }

    // 2. 预排全部任务卡片，统一卡高
    struct PreparedCard<'a> {
        task: &'a JourneyTask,
        accent: Accent,
        x: f64,
        text_prims: Vec<Primitive>,
        text_h: f64,
        actor_rows_h: f64,
        natural_h: f64,
    }
    let mut prepared = Vec::new();
    let mut cx = left_x;
    for (sec_idx, section) in diagram.sections.iter().enumerate() {
        let accent = Accent::ALL[sec_idx % Accent::ALL.len()];
        for (t_idx, task) in section.tasks.iter().enumerate() {
            if t_idx > 0 {
                cx += CARD_GAP;
            }
            let text_w = (card_w - 22.0).max(40.0);
            let wrapped = wrap_multiline(
                &task.name,
                Style {
                    size: TASK_SIZE,
                    weight: 500,
                    color: theme.text,
                },
                text_w,
                TASK_LINE_H,
                fonts,
            );
            *min_font_px = min_font_px.min(TASK_SIZE).min(SCORE_SIZE);
            let actor_rows_h = if task.actors.is_empty() { 0.0 } else { 16.0 };
            let natural_h = 12.0
                + wrapped.height
                + 10.0
                + 20.0
                + if actor_rows_h > 0.0 {
                    10.0 + actor_rows_h
                } else {
                    0.0
                }
                + 10.0;
            prepared.push(PreparedCard {
                task,
                accent,
                x: cx,
                text_prims: wrapped.primitives,
                text_h: wrapped.height,
                actor_rows_h,
                natural_h,
            });
            cx += card_w;
        }
        cx += SECTION_GAP;
    }

    let card_h = prepared
        .iter()
        .map(|c| c.natural_h)
        .fold(88.0_f64, f64::max);
    let mut mood_points: Vec<(f64, f64)> = Vec::with_capacity(prepared.len());

    for item in prepared {
        let card_rect = Rect {
            x: item.x,
            y,
            width: card_w,
            height: card_h,
        };
        render_wide_task_card(
            item.task,
            item.accent,
            card_rect,
            item.text_prims,
            item.text_h,
            item.actor_rows_h,
            actor_colors,
            theme,
            fonts,
            primitives,
            hit_regions,
            task_counter,
        );
        mood_points.push((item.x + card_w / 2.0, item.task.score));
    }

    // 3. 底部柔和情绪曲线条
    let band_top = y + card_h + 14.0;
    let total_right = cx - SECTION_GAP;
    render_emotion_band(
        &mood_points,
        &diagram.source_range,
        left_x,
        total_right,
        y + card_h,
        band_top,
        theme,
        primitives,
    );
    band_top + EMOTION_BAND_H
}

#[allow(clippy::too_many_arguments)]
fn render_section_rows(
    diagram: &JourneyDiagram,
    actor_colors: &HashMap<&str, Color>,
    left_x: f64,
    top_y: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
    task_counter: &mut usize,
) -> (f64, usize) {
    let mut y = top_y;
    let mut max_cols = 1usize;

    for (sec_idx, section) in diagram.sections.iter().enumerate() {
        if sec_idx > 0 {
            y += 20.0;
        }
        let accent = Accent::ALL[sec_idx % Accent::ALL.len()];

        // Section 着色标头（强调色竖条 + 标题 + 细延伸线，与 timeline 统一语言）
        if let Some(sec_title) = &section.title {
            let sec_h = push_section_header(
                primitives,
                sec_title,
                Style {
                    size: SECTION_SIZE,
                    weight: 600,
                    color: theme.accent_ink(accent),
                },
                Rect {
                    x: left_x,
                    y,
                    width: inner_w,
                    height: SECTION_LINE_H,
                },
                16.0,
                12.0,
                theme.divider,
                fonts,
            );
            *min_font_px = min_font_px.min(SECTION_SIZE);
            y += sec_h + 12.0;
        }

        // 将本阶段任务均衡分成每行 1..=4 列
        let max_per_row = ((inner_w + CARD_GAP) / (155.0 + CARD_GAP))
            .floor()
            .clamp(2.0, 4.0) as usize;
        let mut tasks = section.tasks.as_slice();
        let row_slices = balanced_rows(tasks.len(), max_per_row)
            .into_iter()
            .map(|count| {
                let (row, rest) = tasks.split_at(count);
                tasks = rest;
                row
            });

        for (r_idx, chunk) in row_slices.enumerate() {
            if r_idx > 0 {
                y += 14.0;
            }
            let cols = chunk.len();
            max_cols = max_cols.max(cols);
            let card_w = (inner_w - CARD_GAP * cols.saturating_sub(1) as f64) / cols as f64;

            struct RowCard<'a> {
                task: &'a JourneyTask,
                x: f64,
                text_prims: Vec<Primitive>,
                text_h: f64,
                actor_rows_h: f64,
                natural_h: f64,
            }
            let mut prepared = Vec::with_capacity(cols);
            for (c_idx, task) in chunk.iter().enumerate() {
                let cx = left_x + c_idx as f64 * (card_w + CARD_GAP);
                let text_w = (card_w - 22.0).max(40.0);
                let wrapped = wrap_multiline(
                    &task.name,
                    Style {
                        size: TASK_SIZE,
                        weight: 500,
                        color: theme.text,
                    },
                    text_w,
                    TASK_LINE_H,
                    fonts,
                );
                *min_font_px = min_font_px.min(TASK_SIZE).min(SCORE_SIZE);
                let actor_rows_h = if task.actors.is_empty() { 0.0 } else { 16.0 };
                let natural_h = 12.0
                    + wrapped.height
                    + 10.0
                    + 20.0
                    + if actor_rows_h > 0.0 {
                        10.0 + actor_rows_h
                    } else {
                        0.0
                    }
                    + 10.0;
                prepared.push(RowCard {
                    task,
                    x: cx,
                    text_prims: wrapped.primitives,
                    text_h: wrapped.height,
                    actor_rows_h,
                    natural_h,
                });
            }

            let card_h = prepared
                .iter()
                .map(|c| c.natural_h)
                .fold(84.0_f64, f64::max);
            let mut mood_points = Vec::with_capacity(cols);

            for item in prepared {
                let card_rect = Rect {
                    x: item.x,
                    y,
                    width: card_w,
                    height: card_h,
                };
                render_wide_task_card(
                    item.task,
                    accent,
                    card_rect,
                    item.text_prims,
                    item.text_h,
                    item.actor_rows_h,
                    actor_colors,
                    theme,
                    fonts,
                    primitives,
                    hit_regions,
                    task_counter,
                );
                mood_points.push((item.x + card_w / 2.0, item.task.score));
            }

            let band_top = y + card_h + 12.0;
            render_emotion_band(
                &mood_points,
                &diagram.source_range,
                left_x,
                left_x + inner_w,
                y + card_h,
                band_top,
                theme,
                primitives,
            );
            y = band_top + EMOTION_BAND_H;
        }
    }

    (y, max_cols)
}

#[allow(clippy::too_many_arguments)]
fn render_wide_task_card(
    task: &JourneyTask,
    _section_accent: Accent,
    rect: Rect,
    mut text_prims: Vec<Primitive>,
    text_h: f64,
    actor_rows_h: f64,
    actor_colors: &HashMap<&str, Color>,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    task_counter: &mut usize,
) {
    let score_accent = DiagramTheme::journey_score_accent(task.score);
    let score_badge = theme.badge(score_accent);
    let score_color = theme.journey_score_color(task.score);

    // 卡片底影 + 柔和白/暗卡片边框
    theme.push_card_shadow(primitives, rect, Shape::Rounded);
    push_bordered_pill(
        primitives,
        rect,
        CARD_RADIUS,
        theme.card_fill,
        theme.card_stroke,
        CARD_STROKE_WIDTH,
    );

    // 顶部细语义强调色饰条
    let stripe_inset = 10.0;
    if rect.width > stripe_inset * 2.0 + 8.0 {
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: rect.x + stripe_inset,
                y: rect.y + 1.0,
                width: rect.width - stripe_inset * 2.0,
                height: 2.6,
            },
            radius: 1.3,
            color: score_color.with_alpha(if theme.dark { 0.85 } else { 0.78 }),
        });
    }

    // 任务名称
    translate(&mut text_prims, rect.x + 11.0, rect.y + 12.0);
    primitives.extend(text_prims);

    // 分值微徽章 + 右侧迷你分值进度条
    let score_text = format!("{}/5", format_score(task.score));
    let badge_w = (fonts.measure(&score_text, SCORE_SIZE, 600).width + 12.0).max(36.0);
    let badge_h = 19.0;
    let footer_h = if actor_rows_h > 0.0 {
        badge_h + 10.0 + actor_rows_h
    } else {
        badge_h
    };
    let score_y = (rect.y + 12.0 + text_h + 10.0).max(rect.y + rect.height - 10.0 - footer_h);
    let badge_rect = Rect {
        x: rect.x + 11.0,
        y: score_y,
        width: badge_w.min(rect.width - 22.0),
        height: badge_h,
    };
    DiagramTheme::push_badge(primitives, badge_rect, 6.0, score_badge);
    push_centered_runs(
        primitives,
        fonts.measure(&score_text, SCORE_SIZE, 600),
        badge_rect.x + badge_rect.width / 2.0,
        badge_rect.y + badge_rect.height * 0.72,
        Style {
            size: SCORE_SIZE,
            weight: 600,
            color: score_badge.text,
        },
    );

    // 迷你分值条（若右侧空间充裕）
    let bar_x = badge_rect.x + badge_rect.width + 8.0;
    let bar_w = rect.x + rect.width - 11.0 - bar_x;
    if bar_w >= 26.0 {
        let bar_h = 5.5;
        let bar_y = badge_rect.y + (badge_h - bar_h) / 2.0;
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: bar_x,
                y: bar_y,
                width: bar_w,
                height: bar_h,
            },
            radius: bar_h / 2.0,
            color: theme.divider,
        });
        let fill_w = (bar_w * (task.score / 5.0).clamp(0.0, 1.0)).max(if task.score > 0.0 {
            5.0
        } else {
            0.0
        });
        if fill_w > 0.5 {
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: bar_x,
                    y: bar_y,
                    width: fill_w,
                    height: bar_h,
                },
                radius: (bar_h / 2.0).min(fill_w / 2.0),
                color: score_color,
            });
        }
    }

    // 底部参与者彩色圆点
    if !task.actors.is_empty() {
        let dot_y = badge_rect.y + badge_h + 15.0;
        let mut dot_x = rect.x + 15.0;
        let max_dot_x = rect.x + rect.width - 13.0;
        for actor in &task.actors {
            if dot_x > max_dot_x {
                break;
            }
            let color = actor_colors
                .get(actor.as_str())
                .copied()
                .unwrap_or(theme.edge);
            let ring = circle_outline(dot_x, dot_y, 5.2, 16);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&ring),
                shape: Shape::Circle,
                outline: ring,
                details: Vec::new(),
                fill: theme.card_fill,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            let dot = circle_outline(dot_x, dot_y, 4.0, 16);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&dot),
                shape: Shape::Circle,
                outline: dot,
                details: Vec::new(),
                fill: color,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            dot_x += 12.5;
        }
    }

    let id = *task_counter;
    *task_counter += 1;
    hit_regions.push(HitRegion {
        node_id: format!("journey-task-{id}"),
        label: task.name.clone(),
        prefix: None,
        source_range: task.source_range.clone(),
        rect,
        can_collapse: false,
        collapsed: false,
        link_target: None,
        link_heading: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn render_emotion_band(
    points: &[(f64, f64)],
    source_range: &std::ops::Range<usize>,
    left_x: f64,
    right_x: f64,
    cards_bottom: f64,
    band_top: f64,
    theme: DiagramTheme,
    primitives: &mut Vec<Primitive>,
) {
    if points.is_empty() {
        return;
    }
    let track_top = band_top + 7.0;
    let track_h = EMOTION_BAND_H - 14.0;
    let map_score_y = |score: f64| -> f64 {
        let t = (score / 5.0).clamp(0.0, 1.0);
        track_top + (1.0 - t) * track_h
    };

    // 三条极轻水平参考线（高 5 / 中 3 / 低 1）
    for ref_score in [5.0, 3.0, 1.0] {
        let ry = map_score_y(ref_score);
        primitives.push(Primitive::Line {
            from: Point { x: left_x, y: ry },
            to: Point { x: right_x, y: ry },
            width: 0.85,
            color: theme
                .divider
                .with_alpha(if theme.dark { 0.45 } else { 0.65 }),
        });
    }

    let curve_pts: Vec<Point> = points
        .iter()
        .map(|&(cx, score)| Point {
            x: cx,
            y: map_score_y(score),
        })
        .collect();

    // 每张卡片底中心向情绪点的轻柔垂线
    for &pt in &curve_pts {
        primitives.push(Primitive::Line {
            from: Point {
                x: pt.x,
                y: cards_bottom + 2.0,
            },
            to: Point {
                x: pt.x,
                y: pt.y - 6.0,
            },
            width: 0.9,
            color: theme.divider.with_alpha(if theme.dark { 0.6 } else { 0.8 }),
        });
    }

    // 顺滑情绪连线
    if curve_pts.len() >= 2 {
        primitives.push(Primitive::GraphPath {
            edge_id: 0,
            corner_radius: 10.0,
            points: curve_pts.clone(),
            source_range: source_range.clone(),
            label_range: None,
            line: EdgeLine::Solid,
            start: Marker::None,
            end: Marker::None,
            color: theme.edge,
            width: 1.85,
        });
    }

    // 语义着色的心情圆点
    for (pt, &(_, score)) in curve_pts.iter().zip(points.iter()) {
        let color = theme.journey_score_color(score);
        let halo = circle_outline(pt.x, pt.y, 6.4, 20);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&halo),
            shape: Shape::Circle,
            outline: halo,
            details: Vec::new(),
            fill: theme.canvas_bg,
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
        let dot = circle_outline(pt.x, pt.y, 4.4, 20);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&dot),
            shape: Shape::Circle,
            outline: dot,
            details: Vec::new(),
            fill: color,
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_vertical(
    diagram: &JourneyDiagram,
    actor_colors: &HashMap<&str, Color>,
    left_x: f64,
    top_y: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
    task_counter: &mut usize,
) -> f64 {
    let mut y = top_y;
    let stacked = inner_w < 228.0;
    let right_col_w = (inner_w * 0.28).clamp(84.0, 118.0).min(inner_w - 26.0);
    let left_col_w = if stacked {
        inner_w - 28.0
    } else {
        inner_w - right_col_w - 34.0
    };

    for (sec_idx, section) in diagram.sections.iter().enumerate() {
        if sec_idx > 0 {
            y += 18.0;
        }
        let accent = Accent::ALL[sec_idx % Accent::ALL.len()];

        if let Some(sec_title) = &section.title {
            let sec_h = push_section_header(
                primitives,
                sec_title,
                Style {
                    size: SECTION_SIZE,
                    weight: 600,
                    color: theme.accent_ink(accent),
                },
                Rect {
                    x: left_x,
                    y,
                    width: inner_w,
                    height: SECTION_LINE_H,
                },
                16.0,
                10.0,
                theme.divider,
                fonts,
            );
            *min_font_px = min_font_px.min(SECTION_SIZE);
            y += sec_h + 10.0;
        }

        for (t_idx, task) in section.tasks.iter().enumerate() {
            if t_idx > 0 {
                y += 10.0;
            }
            let score_accent = DiagramTheme::journey_score_accent(task.score);
            let score_badge = theme.badge(score_accent);
            let score_color = theme.journey_score_color(task.score);

            let wrapped = wrap_multiline(
                &task.name,
                Style {
                    size: TASK_SIZE,
                    weight: 500,
                    color: theme.text,
                },
                left_col_w,
                TASK_LINE_H,
                fonts,
            );
            *min_font_px = min_font_px.min(TASK_SIZE).min(SCORE_SIZE);
            let actor_h = if task.actors.is_empty() { 0.0 } else { 18.0 };
            let left_h = wrapped.height + if actor_h > 0.0 { 8.0 + actor_h } else { 0.0 };
            let right_h = 19.0 + 8.0 + 6.0;
            let content_h = if stacked {
                left_h + 8.0 + right_h
            } else {
                left_h.max(right_h)
            };
            let card_h = (content_h + 20.0).max(56.0);

            let card_rect = Rect {
                x: left_x,
                y,
                width: inner_w,
                height: card_h,
            };
            theme.push_card_shadow(primitives, card_rect, Shape::Rounded);
            push_bordered_pill(
                primitives,
                card_rect,
                CARD_RADIUS,
                theme.card_fill,
                theme.card_stroke,
                CARD_STROKE_WIDTH,
            );

            // 左侧语义分值竖条
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: card_rect.x + 1.5,
                    y: card_rect.y + 8.0,
                    width: 3.2,
                    height: (card_rect.height - 16.0).max(12.0),
                },
                radius: 1.6,
                color: score_color,
            });

            // 左侧任务名与参与者圆点
            let text_top = card_rect.y
                + if stacked {
                    10.0
                } else {
                    (card_rect.height - left_h) / 2.0
                };
            let mut text_prims = wrapped.primitives;
            translate(&mut text_prims, card_rect.x + 14.0, text_top);
            primitives.extend(text_prims);

            if !task.actors.is_empty() {
                let dot_y = text_top + wrapped.height + 14.0;
                let mut dot_x = card_rect.x + 18.0;
                let max_dot_x = card_rect.x + 14.0 + left_col_w;
                for actor in &task.actors {
                    if dot_x > max_dot_x {
                        break;
                    }
                    let color = actor_colors
                        .get(actor.as_str())
                        .copied()
                        .unwrap_or(theme.edge);
                    let dot = circle_outline(dot_x, dot_y, 4.0, 16);
                    primitives.push(Primitive::GraphShape {
                        rect: bounding_rect(&dot),
                        shape: Shape::Circle,
                        outline: dot,
                        details: Vec::new(),
                        fill: color,
                        stroke: Color::TRANSPARENT,
                        stroke_width: 0.0,
                    });
                    dot_x += 12.5;
                }
            }

            // 右侧分值微徽章 + 直观迷你分值条
            let right_x = card_rect.x + card_rect.width - 12.0 - right_col_w;
            let right_top = if stacked {
                text_top + left_h + 8.0
            } else {
                card_rect.y + (card_rect.height - right_h) / 2.0
            };

            let score_text = format!("{}/5", format_score(task.score));
            let badge_w =
                (fonts.measure(&score_text, SCORE_SIZE, 600).width + 12.0).clamp(38.0, right_col_w);
            let badge_rect = Rect {
                x: card_rect.x + card_rect.width - 12.0 - badge_w,
                y: right_top,
                width: badge_w,
                height: 19.0,
            };
            DiagramTheme::push_badge(primitives, badge_rect, 6.0, score_badge);
            push_centered_runs(
                primitives,
                fonts.measure(&score_text, SCORE_SIZE, 600),
                badge_rect.x + badge_rect.width / 2.0,
                badge_rect.y + badge_rect.height * 0.72,
                Style {
                    size: SCORE_SIZE,
                    weight: 600,
                    color: score_badge.text,
                },
            );

            let bar_y = right_top + 19.0 + 8.0;
            let bar_h = 6.0;
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: right_x,
                    y: bar_y,
                    width: right_col_w,
                    height: bar_h,
                },
                radius: bar_h / 2.0,
                color: theme.divider,
            });
            let fill_w = (right_col_w * (task.score / 5.0).clamp(0.0, 1.0))
                .max(if task.score > 0.0 { 6.0 } else { 0.0 });
            if fill_w > 0.5 {
                primitives.push(Primitive::RoundedRect {
                    rect: Rect {
                        x: right_x,
                        y: bar_y,
                        width: fill_w,
                        height: bar_h,
                    },
                    radius: (bar_h / 2.0).min(fill_w / 2.0),
                    color: score_color,
                });
            }

            let id = *task_counter;
            *task_counter += 1;
            hit_regions.push(HitRegion {
                node_id: format!("journey-task-{id}"),
                label: task.name.clone(),
                prefix: None,
                source_range: task.source_range.clone(),
                rect: card_rect,
                can_collapse: false,
                collapsed: false,
                link_target: None,
                link_heading: None,
            });

            y += card_h;
        }
    }

    y
}

fn format_score(score: f64) -> String {
    if (score - score.round()).abs() < 1e-6 {
        format!("{}", score.round() as i64)
    } else {
        let s = format!("{score:.1}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}
