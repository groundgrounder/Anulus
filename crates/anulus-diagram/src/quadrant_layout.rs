//! Mermaid `quadrantChart` 四象限图布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    Align, bounding_rect, circle_outline, count_overlaps, max_text_width, primitives_overflow_x,
    push_aligned_text,
};
use crate::quadrant::QuadrantDiagram;
use crate::text::{Style, plain_wrap, translate};
use crate::theme::{CARD_RADIUS, DiagramTheme};
use crate::{
    Color, EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Point,
    Primitive, Rect, Scene, Shape,
};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const AXIS_SIZE: f64 = 12.6;
const AXIS_LINE_H: f64 = 17.0;
const QUAD_LABEL_SIZE: f64 = 12.4;
const QUAD_LABEL_LINE_H: f64 = 16.5;
const POINT_LABEL_SIZE: f64 = 12.4;
const POINT_LABEL_LINE_H: f64 = 16.2;

pub fn layout_quadrant(
    diagram: &QuadrantDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.points.is_empty() {
        return Err(LayoutError("Quadrant diagram has no points".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;

    let mut cursor_y = SIDE;
    if let Some(title) = &diagram.title {
        let layout = plain_wrap(
            &[(
                title.as_str(),
                Style {
                    size: TITLE_SIZE,
                    weight: 600,
                    color: theme.text,
                },
            )],
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = layout.height;
        push_aligned_text(
            &mut primitives,
            layout.primitives,
            SIDE,
            cursor_y,
            inner_w,
            Align::Center,
        );
        min_font_px = min_font_px.min(TITLE_SIZE);
        cursor_y += h + 16.0;
    }

    // 计算左侧 Y 轴标注区宽度
    let has_y_axis = diagram.y_axis_top.is_some() || diagram.y_axis_bottom.is_some();
    let max_y_label_w = (inner_w * 0.20).clamp(56.0, 96.0).min(inner_w * 0.30);
    let y_top_layout = diagram.y_axis_top.as_deref().map(|t| {
        plain_wrap(
            &[(
                t,
                Style {
                    size: AXIS_SIZE,
                    weight: 500,
                    color: theme.text_secondary,
                },
            )],
            max_y_label_w,
            AXIS_LINE_H,
            fonts,
        )
    });
    let y_bot_layout = diagram.y_axis_bottom.as_deref().map(|t| {
        plain_wrap(
            &[(
                t,
                Style {
                    size: AXIS_SIZE,
                    weight: 500,
                    color: theme.text_secondary,
                },
            )],
            max_y_label_w,
            AXIS_LINE_H,
            fonts,
        )
    });
    let y_text_w = y_top_layout
        .as_ref()
        .map_or(0.0, |l| max_text_width(&l.primitives))
        .max(
            y_bot_layout
                .as_ref()
                .map_or(0.0, |l| max_text_width(&l.primitives)),
        )
        .min(max_y_label_w);
    let y_gap = (inner_w * 0.12).clamp(12.0, 22.0);
    let y_gutter = if has_y_axis { y_text_w + y_gap } else { 0.0 };

    let plot_max_w = (inner_w - y_gutter).clamp(48.0, 640.0);
    let total_block_w = y_gutter + plot_max_w;
    let block_x = SIDE + ((inner_w - total_block_w) / 2.0).max(0.0);
    let plot_x = block_x + y_gutter;
    let plot_w = plot_max_w;
    let plot_h = (plot_w * 0.72).clamp(260.0, 410.0);
    let plot = Rect {
        x: plot_x,
        y: cursor_y,
        width: plot_w,
        height: plot_h,
    };

    // 1. 2×2 四象限底板（外框柔和圆角 + 四象限低饱和微底色 + 中心十字分割线）
    let border_w = 1.15;
    let outer_r = CARD_RADIUS.min(plot.width / 2.0).min(plot.height / 2.0);
    primitives.push(Primitive::RoundedRect {
        rect: plot,
        radius: outer_r,
        color: theme.card_stroke,
    });

    let inner_plot = Rect {
        x: plot.x + border_w,
        y: plot.y + border_w,
        width: (plot.width - 2.0 * border_w).max(4.0),
        height: (plot.height - 2.0 * border_w).max(4.0),
    };
    let mid_x = inner_plot.x + inner_plot.width / 2.0;
    let mid_y = inner_plot.y + inner_plot.height / 2.0;
    let half_w = inner_plot.width / 2.0;
    let half_h = inner_plot.height / 2.0;
    let inner_r = (outer_r - border_w).max(0.0);

    // 严格按 Mermaid 规范：Q1=右上(0)、Q2=左上(1)、Q3=左下(2)、Q4=右下(3)
    let quad_rects = [
        (
            0usize,
            Rect {
                x: mid_x,
                y: inner_plot.y,
                width: half_w,
                height: half_h,
            },
            Corner::TopRight,
        ),
        (
            1usize,
            Rect {
                x: inner_plot.x,
                y: inner_plot.y,
                width: half_w,
                height: half_h,
            },
            Corner::TopLeft,
        ),
        (
            2usize,
            Rect {
                x: inner_plot.x,
                y: mid_y,
                width: half_w,
                height: half_h,
            },
            Corner::BottomLeft,
        ),
        (
            3usize,
            Rect {
                x: mid_x,
                y: mid_y,
                width: half_w,
                height: half_h,
            },
            Corner::BottomRight,
        ),
    ];

    for (q_idx, q_rect, corner) in quad_rects {
        let outline = single_corner_rounded_rect(q_rect, inner_r, corner);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&outline),
            shape: Shape::Subroutine,
            outline,
            details: Vec::new(),
            fill: theme.quadrant_fill(q_idx),
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
    }

    // 中心十字分割线
    primitives.push(Primitive::Line {
        from: Point {
            x: mid_x,
            y: inner_plot.y,
        },
        to: Point {
            x: mid_x,
            y: inner_plot.y + inner_plot.height,
        },
        width: 1.15,
        color: theme.card_stroke,
    });
    primitives.push(Primitive::Line {
        from: Point {
            x: inner_plot.x,
            y: mid_y,
        },
        to: Point {
            x: inner_plot.x + inner_plot.width,
            y: mid_y,
        },
        width: 1.15,
        color: theme.card_stroke,
    });

    // 2. 四角柔和象限名（并登记为标签避让障碍）
    let mut obstacles: Vec<Rect> = Vec::new();
    let q_pad = 10.0_f64.min(half_w * 0.12);
    let q_avail_w = (half_w - q_pad * 2.0).max(1.0);
    for (q_idx, q_rect, corner) in quad_rects {
        if let Some(q_label) = &diagram.quadrants[q_idx] {
            let layout = plain_wrap(
                &[(
                    q_label.as_str(),
                    Style {
                        size: QUAD_LABEL_SIZE,
                        weight: 600,
                        color: theme.text_muted,
                    },
                )],
                q_avail_w,
                QUAD_LABEL_LINE_H,
                fonts,
            );
            let lw = max_text_width(&layout.primitives);
            let lh = layout.height;
            let (tx, ty, align) = match corner {
                Corner::TopLeft => (q_rect.x + q_pad, q_rect.y + q_pad, Align::Left),
                Corner::TopRight => (
                    q_rect.x + q_rect.width - q_pad - lw,
                    q_rect.y + q_pad,
                    Align::Right,
                ),
                Corner::BottomLeft => (
                    q_rect.x + q_pad,
                    q_rect.y + q_rect.height - q_pad - lh,
                    Align::Left,
                ),
                Corner::BottomRight => (
                    q_rect.x + q_rect.width - q_pad - lw,
                    q_rect.y + q_rect.height - q_pad - lh,
                    Align::Right,
                ),
            };
            push_aligned_text(
                &mut primitives,
                layout.primitives,
                if align == Align::Right {
                    q_rect.x + q_pad
                } else {
                    tx
                },
                ty,
                if align == Align::Right { q_avail_w } else { lw },
                align,
            );
            obstacles.push(Rect {
                x: tx - 4.0,
                y: ty - 3.0,
                width: lw + 8.0,
                height: lh + 6.0,
            });
            min_font_px = min_font_px.min(QUAD_LABEL_SIZE);
        }
    }

    // 3. Y 轴方向箭头与两端标签
    if has_y_axis {
        let axis_x = plot.x - 10.0;
        primitives.push(Primitive::GraphPath {
            edge_id: 1,
            corner_radius: 0.0,
            points: vec![
                Point {
                    x: axis_x,
                    y: plot.y + plot.height - 6.0,
                },
                Point {
                    x: axis_x,
                    y: plot.y + 6.0,
                },
            ],
            source_range: diagram.source_range.clone(),
            label_range: None,
            line: EdgeLine::Solid,
            start: Marker::None,
            end: Marker::Arrow,
            color: theme.text_muted,
            width: 1.25,
        });
        if let Some(layout) = y_top_layout {
            let ty = plot.y + 4.0;
            push_aligned_text(
                &mut primitives,
                layout.primitives,
                block_x,
                ty,
                y_text_w,
                Align::Right,
            );
            min_font_px = min_font_px.min(AXIS_SIZE);
        }
        if let Some(layout) = y_bot_layout {
            let lh = layout.height;
            let ty = (plot.y + plot.height - lh - 4.0).max(plot.y + plot.height * 0.55);
            push_aligned_text(
                &mut primitives,
                layout.primitives,
                block_x,
                ty,
                y_text_w,
                Align::Right,
            );
            min_font_px = min_font_px.min(AXIS_SIZE);
        }
    }

    // 4. X 轴方向箭头与两端标签
    let mut bottom_y = plot.y + plot.height;
    let has_x_axis = diagram.x_axis_left.is_some() || diagram.x_axis_right.is_some();
    if has_x_axis {
        let axis_y = plot.y + plot.height + 12.0;
        primitives.push(Primitive::GraphPath {
            edge_id: 2,
            corner_radius: 0.0,
            points: vec![
                Point {
                    x: plot.x + 6.0,
                    y: axis_y,
                },
                Point {
                    x: plot.x + plot.width - 6.0,
                    y: axis_y,
                },
            ],
            source_range: diagram.source_range.clone(),
            label_range: None,
            line: EdgeLine::Solid,
            start: Marker::None,
            end: Marker::Arrow,
            color: theme.text_muted,
            width: 1.25,
        });
        let label_y = axis_y + 8.0;
        let mut x_label_h = 0.0_f64;
        match (&diagram.x_axis_left, &diagram.x_axis_right) {
            (Some(left), Some(right)) => {
                let half_avail = plot.width * 0.46;
                let l_layout = plain_wrap(
                    &[(
                        left.as_str(),
                        Style {
                            size: AXIS_SIZE,
                            weight: 500,
                            color: theme.text_secondary,
                        },
                    )],
                    half_avail,
                    AXIS_LINE_H,
                    fonts,
                );
                let r_layout = plain_wrap(
                    &[(
                        right.as_str(),
                        Style {
                            size: AXIS_SIZE,
                            weight: 500,
                            color: theme.text_secondary,
                        },
                    )],
                    half_avail,
                    AXIS_LINE_H,
                    fonts,
                );
                x_label_h = l_layout.height.max(r_layout.height);
                push_aligned_text(
                    &mut primitives,
                    l_layout.primitives,
                    plot.x,
                    label_y,
                    half_avail,
                    Align::Left,
                );
                push_aligned_text(
                    &mut primitives,
                    r_layout.primitives,
                    plot.x + plot.width - half_avail,
                    label_y,
                    half_avail,
                    Align::Right,
                );
                min_font_px = min_font_px.min(AXIS_SIZE);
            }
            (Some(only), None) | (None, Some(only)) => {
                let layout = plain_wrap(
                    &[(
                        only.as_str(),
                        Style {
                            size: AXIS_SIZE,
                            weight: 500,
                            color: theme.text_secondary,
                        },
                    )],
                    plot.width,
                    AXIS_LINE_H,
                    fonts,
                );
                x_label_h = layout.height;
                push_aligned_text(
                    &mut primitives,
                    layout.primitives,
                    plot.x,
                    label_y,
                    plot.width,
                    Align::Center,
                );
                min_font_px = min_font_px.min(AXIS_SIZE);
            }
            (None, None) => {}
        }
        bottom_y = label_y + x_label_h;
    }

    // 5. 计算全部数据点坐标，先将所有圆点登记为标签避让障碍
    let inset = 18.0_f64.min(inner_plot.width * 0.35);
    let usable_w = inner_plot.width - 2.0 * inset;
    let usable_h = inner_plot.height - 2.0 * inset;

    let default_radius = (plot.width / 72.0).clamp(4.8, 6.2);
    struct PlacedPoint {
        idx: usize,
        center: Point,
        radius: f64,
        color: Color,
    }
    let mut placed_points = Vec::with_capacity(diagram.points.len());
    for (idx, pt) in diagram.points.iter().enumerate() {
        let px = inner_plot.x + inset + pt.x * usable_w;
        let py = inner_plot.y + inner_plot.height - inset - pt.y * usable_h;
        let radius = pt.radius.unwrap_or(default_radius).clamp(4.5, 8.5);
        let color = pt
            .color
            .as_deref()
            .and_then(Color::parse_css)
            .map(|c| {
                Color::oklch(
                    if theme.dark { 0.68 } else { 0.58 },
                    if theme.dark { 0.12 } else { 0.13 },
                    c.hue(),
                )
            })
            .unwrap_or_else(|| theme.chart_series_color(idx));
        obstacles.push(Rect {
            x: px - radius - 3.5,
            y: py - radius - 3.5,
            width: (radius + 3.5) * 2.0,
            height: (radius + 3.5) * 2.0,
        });
        placed_points.push(PlacedPoint {
            idx,
            center: Point { x: px, y: py },
            radius,
            color,
        });
    }

    // 6. 防重叠避让放置点标签（多点相邻如 7 点效率矩阵时自动上下左右及径向避让，零重叠、零出界）
    let label_bounds = Rect {
        x: inner_plot.x + 5.0,
        y: inner_plot.y + 5.0,
        width: (inner_plot.width - 10.0).max(20.0),
        height: (inner_plot.height - 10.0).max(20.0),
    };

    let label_max_w = (plot.width * 0.34)
        .clamp(76.0, 140.0)
        .min(label_bounds.width - 10.0);

    let mut label_prims: Vec<Primitive> = Vec::new();
    let mut leader_prims: Vec<Primitive> = Vec::new();
    let mut label_rects: Vec<Rect> = Vec::with_capacity(placed_points.len());

    for pp in &placed_points {
        let pt = &diagram.points[pp.idx];
        let laid = plain_wrap(
            &[(
                pt.label.as_str(),
                Style {
                    size: POINT_LABEL_SIZE,
                    weight: 500,
                    color: theme.text,
                },
            )],
            label_max_w,
            POINT_LABEL_LINE_H,
            fonts,
        );
        let tw = max_text_width(&laid.primitives);
        let th = laid.height;
        let pill_pad_x = 5.0;
        let pill_pad_y = 2.0;
        let box_w = tw + pill_pad_x * 2.0;
        let box_h = th + pill_pad_y * 2.0;

        let chosen = place_point_label(
            pp.center,
            pp.radius,
            box_w,
            box_h,
            label_bounds,
            Point { x: mid_x, y: mid_y },
            &obstacles,
        );
        label_rects.push(chosen);

        // 若标签为了避让移动到较远处，绘制细微引导线连接点与标签
        let dist = rect_distance_to_point(chosen, pp.center);
        if dist > pp.radius + 11.0 {
            let target_pt = closest_point_on_rect(chosen, pp.center);
            leader_prims.push(Primitive::Line {
                from: pp.center,
                to: target_pt,
                width: 0.9,
                color: theme.text_muted.with_alpha(0.55),
            });
        }

        // 柔和微透明胶囊背景，保证文字即便靠近中轴线也清晰锐利
        label_prims.push(Primitive::RoundedRect {
            rect: chosen,
            radius: 4.5_f64.min(chosen.width / 2.0).min(chosen.height / 2.0),
            color: theme
                .card_fill
                .with_alpha(if theme.dark { 0.84 } else { 0.86 }),
        });
        let mut text_ps = laid.primitives;
        translate(&mut text_ps, chosen.x + pill_pad_x, chosen.y + pill_pad_y);
        label_prims.extend(text_ps);
        min_font_px = min_font_px.min(POINT_LABEL_SIZE);

        obstacles.push(Rect {
            x: chosen.x - 3.0,
            y: chosen.y - 3.0,
            width: chosen.width + 6.0,
            height: chosen.height + 6.0,
        });
    }

    // 绘制顺序：引导线 -> 圆点 -> 标签（标签永远清晰可读且不与圆点相交）
    primitives.extend(leader_prims);
    for (pp, hit_rect) in placed_points.iter().zip(label_rects) {
        let pt = &diagram.points[pp.idx];
        let outline = circle_outline(pp.center.x, pp.center.y, pp.radius, 48);
        let rect = bounding_rect(&outline);
        primitives.push(Primitive::GraphShape {
            rect,
            shape: Shape::Circle,
            outline,
            details: Vec::new(),
            fill: pp.color,
            stroke: theme.card_fill,
            stroke_width: 2.0,
        });
        hit_regions.push(HitRegion {
            label: pt.label.clone(),
            prefix: None,
            node_id: format!("point-{}", pp.idx),
            rect: hit_rect,
            can_collapse: false,
            collapsed: false,
            source_range: pt.source_range.clone(),
            link_target: None,
            link_heading: None,
        });
    }
    primitives.extend(label_prims);

    let height = bottom_y + SIDE;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: 2,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                POINT_LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "quadrant".into(),
        },
    })
}

fn place_point_label(
    center: Point,
    radius: f64,
    box_w: f64,
    box_h: f64,
    bounds: Rect,
    plot_mid: Point,
    obstacles: &[Rect],
) -> Rect {
    let mut candidates: Vec<(f64, Rect)> = Vec::new();
    let base_gap = radius + 6.0;

    // 3 圈径向候选位（优先贴近点的 8 方向，必要时自动向外围扩展避让）
    let rings: [(f64, usize); 4] = [
        (base_gap, 8),
        (base_gap + 12.0, 12),
        (base_gap + 26.0, 16),
        (base_gap + 44.0, 20),
    ];

    for (ring_idx, (dist, dirs)) in rings.into_iter().enumerate() {
        for d in 0..dirs {
            let angle =
                (d as f64) * std::f64::consts::TAU / (dirs as f64) - std::f64::consts::FRAC_PI_2;
            let cos_a = angle.cos();
            let sin_a = angle.sin();
            // 根据方向将标签锚点对齐到对应边，使 8 个标准方位视觉自然
            let cx = center.x + cos_a * (dist + box_w * 0.5 * cos_a.abs());
            let cy = center.y + sin_a * (dist + box_h * 0.5 * sin_a.abs());
            let mut rect = Rect {
                x: cx - box_w / 2.0,
                y: cy - box_h / 2.0,
                width: box_w,
                height: box_h,
            };
            clamp_rect_inside(&mut rect, bounds);
            let penalty = score_candidate(rect, center, plot_mid, obstacles, ring_idx as f64);
            candidates.push((penalty, rect));
        }
    }

    // 寻找无碰撞最优解
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((score, rect)) = candidates.first()
        && *score < 1_000_000.0
    {
        return *rect;
    }

    // 极端密集兜底：在绘图区内网格扫描寻找最近零碰撞空位
    let density = (obstacles.len() as f64 / 24.0).sqrt().max(1.0);
    let step_x = (box_w * 0.35).clamp(10.0, 24.0) * density;
    let step_y = (box_h * 0.5).clamp(8.0, 18.0) * density;
    let mut best = candidates.first().map(|(_, r)| *r).unwrap_or(Rect {
        x: bounds.x,
        y: bounds.y,
        width: box_w,
        height: box_h,
    });
    let mut best_score = f64::INFINITY;
    let mut y = bounds.y;
    while y + box_h <= bounds.y + bounds.height + 0.01 {
        let mut x = bounds.x;
        while x + box_w <= bounds.x + bounds.width + 0.01 {
            let rect = Rect {
                x,
                y,
                width: box_w,
                height: box_h,
            };
            let s = score_candidate(rect, center, plot_mid, obstacles, 5.0);
            if obstacles.len() > 24 && s < 1_000_000.0 {
                return rect;
            }
            if s < best_score {
                best_score = s;
                best = rect;
            }
            x += step_x;
        }
        y += step_y;
    }
    best
}

fn score_candidate(
    rect: Rect,
    center: Point,
    plot_mid: Point,
    obstacles: &[Rect],
    ring_penalty: f64,
) -> f64 {
    let mut overlap_area = 0.0;
    for obs in obstacles {
        let ix = (rect.x + rect.width).min(obs.x + obs.width) - rect.x.max(obs.x);
        let iy = (rect.y + rect.height).min(obs.y + obs.height) - rect.y.max(obs.y);
        if ix > 0.0 && iy > 0.0 {
            overlap_area += ix * iy;
        }
    }
    let rx = rect.x + rect.width / 2.0;
    let ry = rect.y + rect.height / 2.0;
    let dist = (rx - center.x).hypot(ry - center.y);
    if overlap_area > 0.0 {
        return 1_000_000.0 + overlap_area * 100.0 + dist;
    }
    // 轻微偏好保持在与圆点同一象限、不横跨中轴线
    let cross_x = (rect.x < plot_mid.x && rect.x + rect.width > plot_mid.x) as u8 as f64 * 12.0;
    let cross_y = (rect.y < plot_mid.y && rect.y + rect.height > plot_mid.y) as u8 as f64 * 12.0;
    let same_quad_penalty = if (rx >= plot_mid.x) != (center.x >= plot_mid.x)
        || (ry >= plot_mid.y) != (center.y >= plot_mid.y)
    {
        18.0
    } else {
        0.0
    };
    // 若引导线会穿过其他障碍物（如相邻点或已放标签），显著加罚以避免交叉引线
    let mut leader_cross = 0.0;
    let anchor = closest_point_on_rect(rect, center);
    for obs in obstacles {
        if obs.contains(center) {
            continue;
        }
        if segment_intersects_rect(center, anchor, *obs) {
            leader_cross += 140.0;
        }
    }
    dist + ring_penalty * 8.0 + cross_x + cross_y + same_quad_penalty + leader_cross
}

fn segment_intersects_rect(a: Point, b: Point, r: Rect) -> bool {
    let steps = 8;
    for i in 1..steps {
        let t = i as f64 / steps as f64;
        let p = Point {
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
        };
        if r.contains(p) {
            return true;
        }
    }
    false
}

fn clamp_rect_inside(rect: &mut Rect, bounds: Rect) {
    if rect.width >= bounds.width {
        rect.x = bounds.x;
    } else {
        rect.x = rect.x.clamp(
            bounds.x,
            (bounds.x + bounds.width - rect.width).max(bounds.x),
        );
    }
    if rect.height >= bounds.height {
        rect.y = bounds.y;
    } else {
        rect.y = rect.y.clamp(
            bounds.y,
            (bounds.y + bounds.height - rect.height).max(bounds.y),
        );
    }
}

fn closest_point_on_rect(rect: Rect, p: Point) -> Point {
    Point {
        x: p.x.clamp(rect.x, (rect.x + rect.width).max(rect.x)),
        y: p.y.clamp(rect.y, (rect.y + rect.height).max(rect.y)),
    }
}

fn rect_distance_to_point(rect: Rect, p: Point) -> f64 {
    let q = closest_point_on_rect(rect, p);
    (p.x - q.x).hypot(p.y - q.y)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// 生成仅指定外角带圆角、其余三角为直角的四象限底板轮廓。
fn single_corner_rounded_rect(r: Rect, radius: f64, corner: Corner) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let rad = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    let mut pts = Vec::with_capacity(18);
    let push_arc = |pts: &mut Vec<Point>, cx: f64, cy: f64, start_deg: f64| {
        for step in 0..=12 {
            let theta = (start_deg + step as f64 * 7.5).to_radians();
            pts.push(Point {
                x: cx + rad * theta.cos(),
                y: cy + rad * theta.sin(),
            });
        }
    };
    match corner {
        Corner::TopLeft => {
            push_arc(&mut pts, x + rad, y + rad, 180.0);
            pts.push(Point { x: x + w, y });
            pts.push(Point { x: x + w, y: y + h });
            pts.push(Point { x, y: y + h });
        }
        Corner::TopRight => {
            pts.push(Point { x, y });
            push_arc(&mut pts, x + w - rad, y + rad, -90.0);
            pts.push(Point { x: x + w, y: y + h });
            pts.push(Point { x, y: y + h });
        }
        Corner::BottomRight => {
            pts.push(Point { x, y });
            pts.push(Point { x: x + w, y });
            push_arc(&mut pts, x + w - rad, y + h - rad, 0.0);
            pts.push(Point { x, y: y + h });
        }
        Corner::BottomLeft => {
            pts.push(Point { x, y });
            pts.push(Point { x: x + w, y });
            pts.push(Point { x: x + w, y: y + h });
            push_arc(&mut pts, x + rad, y + h - rad, 90.0);
        }
    }
    pts
}
