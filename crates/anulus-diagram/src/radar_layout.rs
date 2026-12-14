//! Mermaid `radar-beta`（多维雷达图）响应式布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    Align, bounding_rect, circle_outline, count_overlaps, fit_text, format_number, max_text_width,
    primitives_overflow_x, push_aligned_text, push_centered_multiline, push_runs,
    text_box_overlaps, wrap_multiline,
};
use crate::radar::{RadarDiagram, RadarGraticule};
use crate::text::Style;
use crate::theme::DiagramTheme;
use crate::{
    Color, FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect,
    Scene, Shape,
};
use std::collections::HashSet;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const LEGEND_SIZE: f64 = 12.2;
const AXIS_LABEL_SIZE: f64 = 12.6;
const AXIS_LABEL_LINE_H: f64 = 16.8;
const TICK_LABEL_SIZE: f64 = 10.2;

pub fn layout_radar(
    diagram: &RadarDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.axes.len() < 3 {
        return Err(LayoutError("Radar diagram needs at least 3 axes".into()));
    }
    if diagram.curves.is_empty() {
        return Err(LayoutError("Radar diagram has no curves".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 12.0 } else { SIDE };
    let inner_w = (width - 2.0 * side).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut placed_text_boxes: Vec<Rect> = Vec::new();
    let mut min_font_px = f64::INFINITY;
    let mut y = side;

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
        push_centered_multiline(&mut primitives, layout.primitives, side, y, inner_w);
        placed_text_boxes.push(Rect {
            x: side,
            y,
            width: inner_w,
            height: h,
        });
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 14.0;
    }

    let series_colors: Vec<Color> = (0..diagram.curves.len())
        .map(|i| theme.chart_series_color(i))
        .collect();

    // 2. 紧凑水平图例（带曲线 HitRegion）
    if diagram.show_legend {
        y = render_legend(
            diagram,
            &series_colors,
            side,
            y,
            inner_w,
            theme,
            fonts,
            &mut primitives,
            &mut hit_regions,
            &mut used_ids,
            &mut placed_text_boxes,
        );
        min_font_px = min_font_px.min(LEGEND_SIZE);
        y += 18.0;
    }

    // 3. 数值范围与刻度计算
    let (scale_min, scale_max) = resolve_scale(diagram);
    let scale_span = (scale_max - scale_min).max(1e-12);
    let tick_count = diagram.ticks.unwrap_or(5).clamp(2, 10);

    // 4. 按外圈象限角度与可用宽度反推最佳雷达半径，确保标签永不越界
    let n_axes = diagram.axes.len();
    let angles: Vec<f64> = (0..n_axes)
        .map(|i| -FRAC_PI_2 + TAU * (i as f64 / n_axes as f64))
        .collect();

    let label_gap = if inner_w < 240.0 { 7.0 } else { 13.0 };
    let max_label_w = if inner_w < 200.0 {
        (inner_w * 0.28).max(20.0)
    } else if inner_w < 360.0 {
        (inner_w * 0.25).clamp(48.0, 96.0)
    } else {
        (inner_w * 0.24).clamp(72.0, 148.0)
    };

    let axis_style = Style {
        size: AXIS_LABEL_SIZE,
        weight: 600,
        color: theme.text,
    };

    // 预测量每个维度标签的自然尺寸
    let mut prepared_labels: Vec<(crate::text::TextLayout, f64, f64)> = Vec::with_capacity(n_axes);
    for axis in &diagram.axes {
        let laid = wrap_multiline(
            &axis.label,
            axis_style,
            max_label_w,
            AXIS_LABEL_LINE_H,
            fonts,
        );
        let w = max_text_width(&laid.primitives).min(max_label_w);
        let h = laid.height.max(AXIS_LABEL_LINE_H);
        prepared_labels.push((laid, w, h));
    }

    let half_w = inner_w / 2.0;
    let mut radius = (inner_w * 0.34).min(168.0);
    for (i, &angle) in angles.iter().enumerate() {
        let cos_a = angle.cos();
        let (_, lw, _) = &prepared_labels[i];
        let limit = if cos_a.abs() < 0.18 {
            half_w
        } else {
            ((half_w - *lw - 4.0) / cos_a.abs()) - label_gap
        };
        radius = radius.min(limit);
    }
    let min_r = (inner_w * 0.18).clamp(16.0, 44.0);
    radius = radius.max(min_r).min(half_w - 4.0);

    // 计算上下标签外接高度以精确定位雷达圆心 cy
    let mut top_extent = radius;
    let mut bottom_extent = radius;
    for (i, &angle) in angles.iter().enumerate() {
        let sin_a = angle.sin();
        let (_, _, lh) = &prepared_labels[i];
        let anchor_dy = (radius + label_gap) * sin_a;
        if sin_a < -0.55 {
            top_extent = top_extent.max(-anchor_dy + *lh + 2.0);
        } else if sin_a > 0.55 {
            bottom_extent = bottom_extent.max(anchor_dy + *lh + 2.0);
        } else {
            top_extent = top_extent.max(-anchor_dy + lh / 2.0 + 2.0);
            bottom_extent = bottom_extent.max(anchor_dy + lh / 2.0 + 2.0);
        }
    }

    let cx = width / 2.0;
    let cy = y + top_extent + 6.0;

    // 5. 同心网格（多边形或圆形）
    for t in (1..=tick_count).rev() {
        let frac = t as f64 / tick_count as f64;
        let ring_r = radius * frac;
        let is_outer = t == tick_count;
        let fill = if is_outer {
            theme.container_fill
        } else if t % 2 == 0 {
            Color::TRANSPARENT
        } else {
            theme
                .canvas_bg
                .with_alpha(if theme.dark { 0.35 } else { 0.55 })
        };
        let stroke = if is_outer {
            theme.container_stroke
        } else {
            theme.divider
        };
        let stroke_w = if is_outer { 1.15 } else { 0.9 };

        match diagram.graticule {
            RadarGraticule::Polygon => {
                let outline: Vec<Point> = angles
                    .iter()
                    .map(|&a| Point {
                        x: cx + ring_r * a.cos(),
                        y: cy + ring_r * a.sin(),
                    })
                    .collect();
                primitives.push(Primitive::GraphShape {
                    rect: bounding_rect(&outline),
                    shape: Shape::Subroutine,
                    outline,
                    details: Vec::new(),
                    fill,
                    stroke,
                    stroke_width: stroke_w,
                });
            }
            RadarGraticule::Circle => {
                let outline = circle_outline(cx, cy, ring_r, 96);
                primitives.push(Primitive::GraphShape {
                    rect: bounding_rect(&outline),
                    shape: Shape::Circle,
                    outline,
                    details: Vec::new(),
                    fill,
                    stroke,
                    stroke_width: stroke_w,
                });
            }
        }
    }

    // 6. 放射轴线
    for &angle in &angles {
        primitives.push(Primitive::Line {
            from: Point { x: cx, y: cy },
            to: Point {
                x: cx + radius * angle.cos(),
                y: cy + radius * angle.sin(),
            },
            width: 1.0,
            color: theme.divider,
        });
    }

    // 7. 曲线多边形（半透明填充 + 2.0 px 轮廓）与带外环顶点圆点
    let dot_outer_r = if radius < 45.0 { 3.0 } else { 4.4 };
    let dot_inner_r = if radius < 45.0 { 1.9 } else { 3.0 };
    let mut curve_vertices: Vec<Vec<Point>> = Vec::with_capacity(diagram.curves.len());

    for (ci, curve) in diagram.curves.iter().enumerate() {
        let color = series_colors[ci];
        let pts: Vec<Point> = curve
            .values
            .iter()
            .enumerate()
            .map(|(ai, &val)| {
                let t = ((val - scale_min) / scale_span).clamp(0.0, 1.0);
                let dist = radius * t;
                let a = angles[ai];
                Point {
                    x: cx + dist * a.cos(),
                    y: cy + dist * a.sin(),
                }
            })
            .collect();

        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&pts),
            shape: Shape::Subroutine,
            outline: pts.clone(),
            details: Vec::new(),
            fill: color.with_alpha(if theme.dark { 0.24 } else { 0.18 }),
            stroke: color,
            stroke_width: 2.0,
        });
        curve_vertices.push(pts);
    }

    // 所有曲线填充叠完后再统一画顶点圆点，保证节点清晰不被其他曲线盖住
    for (ci, pts) in curve_vertices.iter().enumerate() {
        let color = series_colors[ci];
        for &pt in pts {
            let halo = circle_outline(pt.x, pt.y, dot_outer_r, 20);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&halo),
                shape: Shape::Circle,
                outline: halo,
                details: Vec::new(),
                fill: theme.canvas_bg,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            let dot = circle_outline(pt.x, pt.y, dot_inner_r, 20);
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

    // 8. 外圈维度标签（按象限对齐、严格夹紧画布并防重叠）
    let mut lowest_y = cy + bottom_extent;
    for (i, (axis, (prep_layout, prep_w, _))) in
        diagram.axes.iter().zip(prepared_labels).enumerate()
    {
        let angle = angles[i];
        let cos_a = angle.cos();
        let sin_a = angle.sin();
        let ax = cx + (radius + label_gap) * cos_a;
        let ay = cy + (radius + label_gap) * sin_a;

        let align = if cos_a.abs() < 0.18 {
            Align::Center
        } else if cos_a > 0.0 {
            Align::Left
        } else {
            Align::Right
        };

        // 依据实际可用横向空间重测（保障极窄宽度 120..240 px 零出界）
        let avail_box_w = match align {
            Align::Center => inner_w,
            Align::Left => ((width - side) - ax).max(0.0),
            Align::Right => (ax - side).max(0.0),
        };
        if avail_box_w < 14.0 {
            continue;
        }
        let target_w = avail_box_w.min(max_label_w);
        let laid = if target_w < prep_w - 0.5 {
            if target_w < 40.0 {
                let fitted = fit_text(&axis.label, AXIS_LABEL_SIZE, 600, target_w, fonts);
                if fitted.width <= 0.0 {
                    continue;
                }
                let mut prims = Vec::new();
                push_runs(
                    &mut prims,
                    fitted.runs,
                    0.0,
                    fitted.ascent,
                    AXIS_LABEL_SIZE,
                    600,
                    theme.text,
                );
                crate::text::TextLayout {
                    primitives: prims,
                    height: AXIS_LABEL_LINE_H,
                }
            } else {
                wrap_multiline(&axis.label, axis_style, target_w, AXIS_LABEL_LINE_H, fonts)
            }
        } else {
            prep_layout
        };

        let lw = max_text_width(&laid.primitives).min(target_w);
        let lh = laid.height.max(AXIS_LABEL_LINE_H);
        let box_x = match align {
            Align::Center => (ax - lw / 2.0).clamp(side, (width - side - lw).max(side)),
            Align::Left => ax.clamp(side, (width - side - lw).max(side)),
            Align::Right => (ax - lw).clamp(side, (width - side - lw).max(side)),
        };
        let mut box_y = if sin_a < -0.55 {
            ay - lh
        } else if sin_a > 0.55 {
            ay
        } else {
            ay - lh / 2.0
        };
        box_y = box_y.max(side);

        // 若高密度轴标签发生纵向轻微碰撞，沿象限方向微调避让
        let mut candidate = Rect {
            x: box_x,
            y: box_y,
            width: lw.max(1.0),
            height: lh,
        };
        if text_box_overlaps(&placed_text_boxes, candidate, 1.5) {
            let step = if sin_a >= 0.0 { 4.0 } else { -4.0 };
            for _ in 0..10 {
                candidate.y = (candidate.y + step).max(side);
                if !text_box_overlaps(&placed_text_boxes, candidate, 1.5) {
                    break;
                }
            }
        }
        if text_box_overlaps(&placed_text_boxes, candidate, 0.5) {
            continue;
        }

        push_aligned_text(
            &mut primitives,
            laid.primitives,
            candidate.x,
            candidate.y,
            candidate.width,
            align,
        );
        placed_text_boxes.push(candidate);
        min_font_px = min_font_px.min(AXIS_LABEL_SIZE);
        lowest_y = lowest_y.max(candidate.y + candidate.height);

        let axis_node_id = unique_id(
            &mut used_ids,
            format!("axis-{}", axis.id),
            format!("axis-{i}"),
        );
        if hit_regions.iter().all(|h| !h.rect.intersects(candidate)) {
            hit_regions.push(HitRegion {
                label: axis.label.clone(),
                prefix: None,
                node_id: axis_node_id,
                rect: candidate,
                can_collapse: false,
                collapsed: false,
                source_range: axis.source_range.clone(),
                link_target: None,
                link_heading: None,
            });
        }
    }

    // 9. 同心网格刻度值（沿正上方主轴右侧清晰排布，严格防重叠与防出界）
    if radius >= 54.0 {
        for t in 1..=tick_count {
            let frac = t as f64 / tick_count as f64;
            let val = scale_min + scale_span * frac;
            let text = format_number(val);
            let m = fonts.measure(&text, TICK_LABEL_SIZE, 500);
            let tx = cx + 5.0;
            let ty_center = cy - radius * frac;
            if tx + m.width > width - side {
                continue;
            }
            let text_top = ty_center - m.ascent * 0.5;
            let tick_box = Rect {
                x: tx - 2.0,
                y: text_top - 1.0,
                width: m.width + 4.0,
                height: TICK_LABEL_SIZE + 2.5,
            };
            if tick_box.y < side
                || tick_box.x + tick_box.width > width - side
                || text_box_overlaps(&placed_text_boxes, tick_box, 1.5)
            {
                continue;
            }
            // 微弱画布底色胶囊托底，让刻度字在网格线与曲线上始终清晰易读
            let pill_r = 3.0_f64.min(tick_box.width / 2.0).min(tick_box.height / 2.0);
            primitives.push(Primitive::RoundedRect {
                rect: tick_box,
                radius: pill_r,
                color: theme.canvas_bg.with_alpha(0.84),
            });
            let baseline = tick_box.y + tick_box.height / 2.0 + (m.ascent - m.descent) / 2.0;
            push_runs(
                &mut primitives,
                m.runs,
                tx,
                baseline,
                TICK_LABEL_SIZE,
                500,
                theme.text_muted,
            );
            placed_text_boxes.push(tick_box);
            min_font_px = min_font_px.min(TICK_LABEL_SIZE);
        }
    }

    let height = lowest_y + side;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);
    let branch_hues: Vec<f64> = (0..diagram.curves.len())
        .map(|i| crate::theme::ACCENT_HUES[i % crate::theme::ACCENT_HUES.len()])
        .collect();

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: 1,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                AXIS_LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues,
            diagram_kind: "radar".into(),
        },
    })
}

fn resolve_scale(diagram: &RadarDiagram) -> (f64, f64) {
    let mut data_min = f64::INFINITY;
    let mut data_max = f64::NEG_INFINITY;
    for curve in &diagram.curves {
        for &v in &curve.values {
            data_min = data_min.min(v);
            data_max = data_max.max(v);
        }
    }

    let mut min_v = diagram.min.unwrap_or_else(|| {
        if data_min >= 0.0 {
            0.0
        } else {
            nice_bound(data_min, false)
        }
    });
    let mut max_v = diagram.max.unwrap_or_else(|| {
        if data_max <= min_v {
            min_v + 1.0
        } else {
            nice_bound(data_max, true)
        }
    });

    if min_v >= max_v {
        if diagram.max.is_some() {
            min_v = max_v - max_v.abs().max(1.0) * 0.5;
        } else {
            max_v = min_v + min_v.abs().max(1.0) * 0.5;
        }
    }
    (min_v, max_v)
}

fn nice_bound(value: f64, upper: bool) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return 0.0;
    }
    let abs = value.abs();
    let exp = abs.log10().floor();
    let mag = 10_f64.powf(exp);
    let norm = abs / mag;
    let nice_norm = if (value > 0.0) == upper {
        if norm <= 1.0 {
            1.0
        } else if norm <= 2.0 {
            2.0
        } else if norm <= 5.0 {
            5.0
        } else {
            10.0
        }
    } else if norm >= 5.0 {
        5.0
    } else if norm >= 2.0 {
        2.0
    } else {
        1.0
    };
    let result = nice_norm * mag;
    if value < 0.0 { -result } else { result }
}

#[allow(clippy::too_many_arguments)]
fn render_legend(
    diagram: &RadarDiagram,
    colors: &[Color],
    left_x: f64,
    start_y: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    used_ids: &mut HashSet<String>,
    placed_text_boxes: &mut Vec<Rect>,
) -> f64 {
    let swatch_w = 12.0;
    let swatch_h = 8.0;
    let swatch_gap = 6.0;
    let item_gap = 18.0;
    let row_h = 20.0;
    let row_gap = 6.0;

    let max_text_w = (inner_w - swatch_w - swatch_gap - 4.0).max(0.0);
    if max_text_w < 12.0 {
        return start_y;
    }

    let mut rows: Vec<Vec<(usize, f64, crate::Measurement)>> = Vec::new();
    let mut cur_row: Vec<(usize, f64, crate::Measurement)> = Vec::new();
    let mut cur_w = 0.0;

    for (ci, curve) in diagram.curves.iter().enumerate() {
        let m = fit_text(&curve.label, LEGEND_SIZE, 550, max_text_w, fonts);
        if m.width <= 0.0 {
            continue;
        }
        let item_w = swatch_w + swatch_gap + m.width;
        if !cur_row.is_empty() && cur_w + item_gap + item_w > inner_w + 0.01 {
            rows.push(cur_row);
            cur_row = Vec::new();
            cur_w = 0.0;
        }
        if !cur_row.is_empty() {
            cur_w += item_gap;
        }
        cur_row.push((ci, item_w, m));
        cur_w += item_w;
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }

    let mut y = start_y;
    for (ri, row) in rows.iter().enumerate() {
        let total_w: f64 = row.iter().map(|(_, w, _)| *w).sum::<f64>()
            + row.len().saturating_sub(1) as f64 * item_gap;
        let mut x = left_x + ((inner_w - total_w) / 2.0).max(0.0);
        for (ci, item_w, m) in row {
            let color = colors[*ci];
            let swatch_rect = Rect {
                x,
                y: y + (row_h - swatch_h) / 2.0,
                width: swatch_w,
                height: swatch_h,
            };
            primitives.push(Primitive::RoundedRect {
                rect: swatch_rect,
                radius: 3.0_f64
                    .min(swatch_rect.width / 2.0)
                    .min(swatch_rect.height / 2.0),
                color,
            });
            let text_x = x + swatch_w + swatch_gap;
            let baseline = y + row_h / 2.0 + (m.ascent - m.descent) / 2.0;
            push_runs(
                primitives,
                m.runs.clone(),
                text_x,
                baseline,
                LEGEND_SIZE,
                550,
                theme.text_secondary,
            );
            let item_rect = Rect {
                x,
                y,
                width: *item_w,
                height: row_h,
            };
            placed_text_boxes.push(item_rect);

            let curve = &diagram.curves[*ci];
            let node_id = unique_id(
                used_ids,
                format!("curve-{}", curve.id),
                format!("curve-{ci}"),
            );
            hit_regions.push(HitRegion {
                label: curve.label.clone(),
                prefix: None,
                node_id,
                rect: item_rect,
                can_collapse: false,
                collapsed: false,
                source_range: curve.source_range.clone(),
                link_target: None,
                link_heading: None,
            });

            x += item_w + item_gap;
        }
        y += row_h;
        if ri + 1 < rows.len() {
            y += row_gap;
        }
    }
    y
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
