//! Mermaid `xychart-beta` 柱状图与折线图布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    bounding_rect, circle_outline, count_overlaps, fit_text, max_text_width, primitives_overflow_x,
    push_centered_multiline, push_runs, wrap_multiline,
};
use crate::text::{Style, translate};
use crate::theme::{DiagramTheme, bottom_rounded_rect_outline, top_rounded_rect_outline};
use crate::xy_chart::{MAX_AXIS_MAGNITUDE, XyChartDiagram, XySeriesKind, XyXAxisKind};
use crate::{
    Color, EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Point,
    Primitive, Rect, Scene, Shape,
};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const LEGEND_SIZE: f64 = 12.2;
const AXIS_TITLE_SIZE: f64 = 12.0;
const TICK_SIZE: f64 = 11.4;
const X_LABEL_SIZE: f64 = 11.6;
const X_LABEL_LINE_H: f64 = 14.8;
const VALUE_LABEL_SIZE: f64 = 10.8;
const LINE_STROKE_WIDTH: f64 = 2.2;

pub fn layout_xy_chart(
    diagram: &XyChartDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.series.is_empty() || diagram.series[0].points.is_empty() {
        return Err(LayoutError("XY chart has no data points".into()));
    }

    let supported = |value: f64| value.is_finite() && value.abs() <= MAX_AXIS_MAGNITUDE;
    let valid_range = |min, max| supported(min) && supported(max) && min < max;
    let n_points = diagram.series[0].points.len();
    if diagram.series.iter().any(|series| {
        series.points.len() != n_points || series.points.iter().any(|point| !supported(point.value))
    }) || diagram
        .y_axis
        .as_ref()
        .and_then(|axis| axis.range)
        .is_some_and(|(min, max)| !valid_range(min, max))
        || diagram
            .x_axis
            .as_ref()
            .is_some_and(|axis| match &axis.kind {
                XyXAxisKind::Numeric { min, max } => !valid_range(*min, *max),
                XyXAxisKind::Categorical(labels) => labels.len() != n_points,
                _ => false,
            })
    {
        return Err(LayoutError(
            "XY chart data or axis range is out of bounds".into(),
        ));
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

    // 2. 多系列或含显式系列名时展示紧凑居中图例
    let show_legend = diagram.series.len() > 1 || diagram.series.iter().any(|s| s.label.is_some());
    let series_names: Vec<String> = build_series_names(diagram);
    if show_legend {
        y = render_legend(
            diagram,
            &series_names,
            SIDE,
            y,
            inner_w,
            theme,
            fonts,
            &mut primitives,
        );
        min_font_px = min_font_px.min(LEGEND_SIZE);
        y += 12.0;
    }

    // 3. Y 轴刻度与左上水平 Y 轴标题
    let has_bars = diagram.series.iter().any(|s| s.kind == XySeriesKind::Bar);
    let (data_min, data_max) = data_bounds(diagram);
    let explicit_y = diagram.y_axis.as_ref().and_then(|a| a.range);
    let y_ticks = compute_y_ticks(data_min, data_max, explicit_y, has_bars);
    let y_min = *y_ticks.first().unwrap_or(&0.0);
    let y_max = *y_ticks.last().unwrap_or(&1.0);
    let y_span = y_max - y_min;
    if !y_span.is_finite() || y_span <= 0.0 || y_ticks.iter().any(|v| !v.is_finite()) {
        return Err(LayoutError("XY chart has no usable Y axis range".into()));
    }

    let y_tick_labels: Vec<String> = y_ticks.iter().map(|&v| format_tick(v)).collect();
    let max_y_tick_w = y_tick_labels
        .iter()
        .map(|s| fonts.measure(s, TICK_SIZE, 500).width)
        .fold(24.0_f64, f64::max)
        .min((inner_w * 0.22).max(36.0));
    min_font_px = min_font_px.min(TICK_SIZE);

    if let Some(y_title) = diagram.y_axis.as_ref().and_then(|a| a.title.as_deref()) {
        let wrapped = wrap_multiline(
            y_title,
            Style {
                size: AXIS_TITLE_SIZE,
                weight: 500,
                color: theme.text_secondary,
            },
            inner_w,
            16.0,
            fonts,
        );
        let h = wrapped.height;
        let mut prims = wrapped.primitives;
        translate(&mut prims, SIDE, y);
        primitives.extend(prims);
        min_font_px = min_font_px.min(AXIS_TITLE_SIZE);
        y += h + 10.0;
    } else {
        y += 6.0;
    }

    let plot_left = SIDE + max_y_tick_w + 10.0;
    let plot_right = width - SIDE - 6.0;
    let plot_w = plot_right - plot_left;
    let plot_top = y + 12.0; // 给最高柱顶数值留出干净净空
    let plot_h = (plot_w * 0.43).clamp(185.0, 265.0);
    let plot_bottom = plot_top + plot_h;

    let map_y = |val: f64| -> f64 {
        let t = ((val - y_min) / y_span).clamp(0.0, 1.0);
        plot_bottom - t * plot_h
    };

    // 4. 水平网格线与 Y 轴刻度文字
    for (&val, label) in y_ticks.iter().zip(&y_tick_labels) {
        let ty = map_y(val);
        let is_zero = val.abs() < 1e-9;
        let is_bottom = (val - y_min).abs() < 1e-9;
        let grid_color = if is_zero || is_bottom {
            theme.card_stroke
        } else {
            theme
                .divider
                .with_alpha(if theme.dark { 0.55 } else { 0.78 })
        };
        primitives.push(Primitive::Line {
            from: Point {
                x: plot_left,
                y: ty,
            },
            to: Point {
                x: plot_right,
                y: ty,
            },
            width: if is_zero || is_bottom { 1.2 } else { 1.0 },
            color: grid_color,
        });

        let m = fit_text(label, TICK_SIZE, 500, plot_left - SIDE - 8.0, fonts);
        let tx = (plot_left - 8.0 - m.width).max(SIDE);
        push_runs(
            &mut primitives,
            m.runs,
            tx,
            ty + TICK_SIZE * 0.34,
            TICK_SIZE,
            500,
            theme.text_muted,
        );
    }

    // 5. 计算 X 槽位与数据点位置
    let slot_w = plot_w / n_points as f64;
    let slot_centers: Vec<f64> = (0..n_points)
        .map(|i| plot_left + (i as f64 + 0.5) * slot_w)
        .collect();

    let baseline_val = 0.0_f64.clamp(y_min, y_max);
    let baseline_y = map_y(baseline_val);

    // 6. 绘制柱状系列（支持单系列与多系列分组、支持负值）
    let bar_indices: Vec<usize> = diagram
        .series
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.kind == XySeriesKind::Bar).then_some(i))
        .collect();
    let line_indices: Vec<usize> = diagram
        .series
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.kind == XySeriesKind::Line).then_some(i))
        .collect();

    let mut bar_hits: Vec<HitRegion> = Vec::new();
    let mut line_hits: Vec<HitRegion> = Vec::new();
    let mut placed_val_boxes: Vec<Rect> = Vec::new();

    // 预先记录所有折线点坐标，供单柱系列数值标注避让折线点
    let line_coords: Vec<Vec<Point>> = line_indices
        .iter()
        .map(|&s_idx| {
            diagram.series[s_idx]
                .points
                .iter()
                .enumerate()
                .map(|(p_idx, pt)| Point {
                    x: slot_centers[p_idx],
                    y: map_y(pt.value),
                })
                .collect()
        })
        .collect();

    if !bar_indices.is_empty() {
        let n_bars = bar_indices.len();
        let group_w = (slot_w * 0.66).min(if n_bars == 1 { 46.0 } else { 78.0 });
        let gaps = (n_bars - 1) as f64;
        let bar_gap = if n_bars > 1 {
            3.5_f64.min(group_w * 0.33 / gaps)
        } else {
            0.0
        };
        let bar_w = (group_w - bar_gap * gaps) / n_bars as f64;
        let total_bar_width = bar_w * n_bars as f64 + bar_gap * gaps;
        let single_bar_series = n_bars == 1;

        for (bar_ord, &s_idx) in bar_indices.iter().enumerate() {
            let series = &diagram.series[s_idx];
            let fill = theme.chart_series_color(s_idx);
            let group_offset = -total_bar_width / 2.0 + bar_ord as f64 * (bar_w + bar_gap);

            for (p_idx, pt) in series.points.iter().enumerate() {
                let x = slot_centers[p_idx] + group_offset;
                let py = map_y(pt.value);
                let (rect_y, rect_h, positive) = if pt.value >= baseline_val {
                    (py, (baseline_y - py).max(1.5), true)
                } else {
                    (baseline_y, (py - baseline_y).max(1.5), false)
                };
                let bar_rect = Rect {
                    x,
                    y: rect_y,
                    width: bar_w,
                    height: rect_h,
                };
                let radius = 4.5_f64.min(bar_w / 2.0).min(rect_h);
                let outline = if positive {
                    top_rounded_rect_outline(bar_rect, radius)
                } else {
                    bottom_rounded_rect_outline(bar_rect, radius)
                };
                primitives.push(Primitive::GraphShape {
                    rect: bounding_rect(&outline),
                    shape: Shape::Subroutine,
                    outline,
                    details: Vec::new(),
                    fill,
                    stroke: Color::TRANSPARENT,
                    stroke_width: 0.0,
                });

                bar_hits.push(HitRegion {
                    node_id: format!("xy-bar-{s_idx}-{p_idx}"),
                    label: format!("{}: {}", series_names[s_idx], format_tick(pt.value)),
                    prefix: None,
                    source_range: pt.source_range.clone(),
                    rect: bar_rect,
                    can_collapse: false,
                    collapsed: false,
                    link_target: None,
                    link_heading: None,
                });

                // 单柱系列在柱顶/柱底标注简洁数值（防碰撞 + 避让折线数据点）
                if single_bar_series {
                    let val_str = format_tick(pt.value);
                    let m = fonts.measure(&val_str, VALUE_LABEL_SIZE, 500);
                    let vx = (bar_rect.x + bar_rect.width / 2.0 - m.width / 2.0)
                        .max(plot_left)
                        .min((plot_right - m.width).max(plot_left));
                    let mut baseline = if positive {
                        bar_rect.y - 5.0
                    } else {
                        bar_rect.y + bar_rect.height + VALUE_LABEL_SIZE + 2.0
                    };
                    // 若附近存在折线数据点，略微抬升数值避免紧贴圆点
                    let nearest_line_y = line_coords
                        .iter()
                        .filter_map(|pts| pts.get(p_idx))
                        .filter(|lp| (lp.x - (vx + m.width / 2.0)).abs() < m.width / 2.0 + 7.0)
                        .map(|lp| lp.y)
                        .fold(f64::INFINITY, f64::min);
                    if positive && nearest_line_y.is_finite() && baseline > nearest_line_y - 10.0 {
                        baseline = baseline.min(nearest_line_y - 10.0);
                    }
                    let vbox = Rect {
                        x: vx,
                        y: baseline - VALUE_LABEL_SIZE * 0.85,
                        width: m.width,
                        height: VALUE_LABEL_SIZE * 1.15,
                    };
                    let inside_y =
                        vbox.y >= plot_top - 12.0 && vbox.y + vbox.height <= plot_bottom - 2.0;
                    let overlaps = placed_val_boxes
                        .iter()
                        .any(|b| rects_collide_with_pad(*b, vbox, 3.0, 2.0));
                    if inside_y && !overlaps && vx + m.width <= plot_right {
                        push_runs(
                            &mut primitives,
                            m.runs,
                            vx,
                            baseline,
                            VALUE_LABEL_SIZE,
                            500,
                            theme.text_secondary,
                        );
                        placed_val_boxes.push(vbox);
                        min_font_px = min_font_px.min(VALUE_LABEL_SIZE);
                    }
                }
            }
        }
    }

    // 7. 绘制折线系列（叠在柱体上方，带顺滑圆角与外环数据点圆）
    for (line_ord, &s_idx) in line_indices.iter().enumerate() {
        let series = &diagram.series[s_idx];
        let color = theme.chart_series_color(s_idx);
        let pts = &line_coords[line_ord];

        if pts.len() >= 2 {
            primitives.push(Primitive::GraphPath {
                edge_id: s_idx,
                corner_radius: 4.5,
                points: pts.clone(),
                source_range: series.source_range.clone(),
                label_range: None,
                line: EdgeLine::Solid,
                start: Marker::None,
                end: Marker::None,
                color,
                width: LINE_STROKE_WIDTH,
            });
        }

        for (p_idx, (pt, &coord)) in series.points.iter().zip(pts.iter()).enumerate() {
            let halo = circle_outline(coord.x, coord.y, 5.4, 20);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&halo),
                shape: Shape::Circle,
                outline: halo,
                details: Vec::new(),
                fill: theme.canvas_bg,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            let dot = circle_outline(coord.x, coord.y, 3.7, 20);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&dot),
                shape: Shape::Circle,
                outline: dot,
                details: Vec::new(),
                fill: color,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });

            let hit_r = 7.0_f64;
            let hit_radius_x = hit_r.min(slot_w / 2.0);
            line_hits.push(HitRegion {
                node_id: format!("xy-line-{s_idx}-{p_idx}"),
                label: format!("{}: {}", series_names[s_idx], format_tick(pt.value)),
                prefix: None,
                source_range: pt.source_range.clone(),
                rect: Rect {
                    x: coord.x - hit_radius_x,
                    y: coord.y - hit_r,
                    width: hit_radius_x * 2.0,
                    height: hit_r * 2.0,
                },
                can_collapse: false,
                collapsed: false,
                link_target: None,
                link_heading: None,
            });
        }
    }

    // 解析柱体与折线点 HitRegion 空间重叠，确保全部可命中且 node_overlaps == 0
    resolve_hit_overlaps(&mut bar_hits, &mut line_hits);
    hit_regions.extend(bar_hits);
    hit_regions.extend(line_hits);

    // 8. X 轴标签（自动单行 / 双行错落 / 步长防叠字，零重叠零出界）
    let x_labels = build_x_labels(diagram, n_points);
    let mut bottom_y = render_x_labels(
        &x_labels,
        &slot_centers,
        slot_w,
        plot_left,
        plot_right,
        plot_bottom,
        width,
        theme,
        fonts,
        &mut primitives,
        &mut min_font_px,
    );

    // 9. 可选 X 轴标题
    if let Some(x_title) = diagram.x_axis.as_ref().and_then(|a| a.title.as_deref()) {
        bottom_y += 8.0;
        let wrapped = wrap_multiline(
            x_title,
            Style {
                size: AXIS_TITLE_SIZE,
                weight: 500,
                color: theme.text_secondary,
            },
            plot_w,
            16.0,
            fonts,
        );
        let h = wrapped.height;
        push_centered_multiline(
            &mut primitives,
            wrapped.primitives,
            plot_left,
            bottom_y,
            plot_w,
        );
        min_font_px = min_font_px.min(AXIS_TITLE_SIZE);
        bottom_y += h;
    }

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
            columns: 1,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                TICK_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "xychart".into(),
        },
    })
}

fn build_series_names(diagram: &XyChartDiagram) -> Vec<String> {
    let mut bar_count = 0usize;
    let mut line_count = 0usize;
    let total_bars = diagram
        .series
        .iter()
        .filter(|s| s.kind == XySeriesKind::Bar)
        .count();
    let total_lines = diagram
        .series
        .iter()
        .filter(|s| s.kind == XySeriesKind::Line)
        .count();

    diagram
        .series
        .iter()
        .map(|s| {
            if let Some(label) = &s.label {
                return label.clone();
            }
            match s.kind {
                XySeriesKind::Bar => {
                    bar_count += 1;
                    if total_bars > 1 {
                        format!("Bar {bar_count}")
                    } else {
                        "Bar".into()
                    }
                }
                XySeriesKind::Line => {
                    line_count += 1;
                    if total_lines > 1 {
                        format!("Line {line_count}")
                    } else {
                        "Line".into()
                    }
                }
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn render_legend(
    diagram: &XyChartDiagram,
    names: &[String],
    left_x: f64,
    top_y: f64,
    avail_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
) -> f64 {
    let gap_x = 18.0;
    let row_h = 20.0;
    let swatch_w = 14.0;

    // 先分组折行，再每行居中绘制
    let mut rows: Vec<Vec<(usize, f64)>> = vec![Vec::new()];
    let mut row_w = 0.0_f64;
    for (idx, name) in names.iter().enumerate() {
        let tw = fonts
            .measure(name, LEGEND_SIZE, 500)
            .width
            .min(avail_w - swatch_w - 6.0);
        let item_w = swatch_w + 6.0 + tw;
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
            let color = theme.chart_series_color(idx);
            match diagram.series[idx].kind {
                XySeriesKind::Bar => {
                    primitives.push(Primitive::RoundedRect {
                        rect: Rect {
                            x,
                            y: cy - 5.0,
                            width: 11.0,
                            height: 10.0,
                        },
                        radius: 2.5,
                        color,
                    });
                }
                XySeriesKind::Line => {
                    primitives.push(Primitive::Line {
                        from: Point { x, y: cy },
                        to: Point {
                            x: x + swatch_w,
                            y: cy,
                        },
                        width: 2.2,
                        color,
                    });
                    let dot = circle_outline(x + swatch_w / 2.0, cy, 3.2, 16);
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
            let m = fit_text(
                &names[idx],
                LEGEND_SIZE,
                500,
                avail_w - swatch_w - 6.0,
                fonts,
            );
            push_runs(
                primitives,
                m.runs,
                x + swatch_w + 6.0,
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

fn data_bounds(diagram: &XyChartDiagram) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for s in &diagram.series {
        for pt in &s.points {
            lo = lo.min(pt.value);
            hi = hi.max(pt.value);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        (0.0, 1.0)
    } else {
        (lo, hi)
    }
}

fn compute_y_ticks(
    data_min: f64,
    data_max: f64,
    explicit: Option<(f64, f64)>,
    has_bars: bool,
) -> Vec<f64> {
    if let Some((min, max)) = explicit {
        let span = max - min;
        // 若可按 4..=6 个干净步长整分则用整分刻度，否则 4 等分
        let step = nice_step(span / 4.5);
        let steps = (span / step).round();
        if (steps - span / step).abs() < 1e-6 && (3.0..=7.0).contains(&steps) {
            let n = steps as usize;
            return (0..n).map(|i| min + i as f64 * step).chain([max]).collect();
        }
        let n = 4usize;
        return (0..n)
            .map(|i| min + span * (i as f64 / n as f64))
            .chain([max])
            .collect();
    }

    let mut lo = data_min;
    let mut hi = data_max;
    if has_bars {
        if lo > 0.0 {
            lo = 0.0;
        }
        if hi < 0.0 {
            hi = 0.0;
        }
    }
    if (hi - lo).abs() < 1e-9 {
        let pad = lo.abs().max(1.0) * 0.25;
        lo -= pad;
        hi += pad;
    }
    let step = nice_step((hi - lo) / 4.5);
    let mut nice_lo = (lo / step).floor() * step;
    let mut nice_hi = (hi / step).ceil() * step;
    if has_bars && data_min >= 0.0 {
        nice_lo = 0.0;
    }
    if has_bars && data_max <= 0.0 {
        nice_hi = 0.0;
    }
    if nice_hi - data_max < step * 0.12 && data_max > 0.0 {
        nice_hi += step;
    }
    if data_min < 0.0 && data_min - nice_lo < step * 0.12 {
        nice_lo -= step;
    }

    let count = ((nice_hi - nice_lo) / step).round().clamp(2.0, 8.0) as usize;
    (0..=count)
        .map(|i| {
            let v = nice_lo + i as f64 * step;
            if v.abs() < step * 1e-9 { 0.0 } else { v }
        })
        .collect()
}

fn nice_step(raw: f64) -> f64 {
    let raw = raw.abs().max(1e-9);
    let exp = raw.log10().floor();
    let mag = 10.0_f64.powf(exp);
    let norm = raw / mag;
    let nice = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 2.5 {
        2.5
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

fn build_x_labels(diagram: &XyChartDiagram, n_points: usize) -> Vec<String> {
    match diagram.x_axis.as_ref().map(|a| &a.kind) {
        Some(XyXAxisKind::Categorical(cats)) => cats.clone(),
        Some(XyXAxisKind::Numeric { min, max }) => {
            if n_points <= 1 {
                vec![format_tick(*min)]
            } else {
                (0..n_points)
                    .map(|i| {
                        let v = min + (max - min) * (i as f64 / (n_points - 1) as f64);
                        format_tick(v)
                    })
                    .collect()
            }
        }
        _ => (1..=n_points).map(|i| i.to_string()).collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_x_labels(
    labels: &[String],
    slot_centers: &[f64],
    slot_w: f64,
    plot_left: f64,
    plot_right: f64,
    plot_bottom: f64,
    canvas_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    min_font_px: &mut f64,
) -> f64 {
    let n = labels.len();
    if n == 0 {
        return plot_bottom + 12.0;
    }
    *min_font_px = min_font_px.min(X_LABEL_SIZE);

    let min_x_bound = SIDE;
    let max_x_bound = canvas_w - SIDE;
    let style = Style {
        size: X_LABEL_SIZE,
        weight: 500,
        color: theme.text_secondary,
    };

    // 尝试策略 1：单行排布（全部标签单行且相邻间距充裕，避免零散折行）
    let single_max_w = (slot_w - 8.0).max(24.0);
    let mut single_items = Vec::with_capacity(n);
    let mut single_ok = true;
    for (i, label) in labels.iter().enumerate() {
        let wrapped = wrap_multiline(label, style, single_max_w, X_LABEL_LINE_H, fonts);
        let w = max_text_width(&wrapped.primitives);
        let lines_count = (wrapped.height / X_LABEL_LINE_H).round() as usize;
        let x = (slot_centers[i] - w / 2.0)
            .max(min_x_bound)
            .min((max_x_bound - w).max(min_x_bound));
        if lines_count > 1 || w > slot_w - 8.0 {
            single_ok = false;
        }
        single_items.push((x, w, wrapped.height, wrapped.primitives));
    }
    if single_ok {
        for i in 1..single_items.len() {
            let prev = &single_items[i - 1];
            let curr = &single_items[i];
            if prev.0 + prev.1 + 7.0 > curr.0 {
                single_ok = false;
                break;
            }
        }
    }

    if single_ok {
        let mut max_h = X_LABEL_LINE_H;
        let label_top = plot_bottom + 9.0;
        for (i, (x, w, h, prims)) in single_items.into_iter().enumerate() {
            primitives.push(Primitive::Line {
                from: Point {
                    x: slot_centers[i],
                    y: plot_bottom,
                },
                to: Point {
                    x: slot_centers[i],
                    y: plot_bottom + 4.0,
                },
                width: 1.0,
                color: theme.card_stroke,
            });
            push_centered_multiline(primitives, prims, x, label_top, w);
            max_h = max_h.max(h);
        }
        return label_top + max_h + 4.0;
    }

    // 尝试策略 2：双行错落排布（偶数行 0，奇数行 1），适合 8 类目在 760/520 px 场景
    let stag_max_w = (slot_w * 1.82)
        .clamp(48.0, 118.0)
        .min(max_x_bound - min_x_bound);
    let mut row0 = Vec::new();
    let mut row1 = Vec::new();
    let mut row0_h = X_LABEL_LINE_H;
    let mut row1_h = X_LABEL_LINE_H;
    let mut stag_ok = true;

    for (i, label) in labels.iter().enumerate() {
        let wrapped = wrap_multiline(label, style, stag_max_w, X_LABEL_LINE_H, fonts);
        let w = max_text_width(&wrapped.primitives);
        let x = (slot_centers[i] - w / 2.0)
            .max(min_x_bound)
            .min((max_x_bound - w).max(min_x_bound));
        if i % 2 == 0 {
            if let Some(prev) = row0.last() {
                let &(_, px, pw, _, _): &(usize, f64, f64, f64, Vec<Primitive>) = prev;
                if px + pw + 5.0 > x {
                    stag_ok = false;
                }
            }
            row0_h = row0_h.max(wrapped.height);
            row0.push((i, x, w, wrapped.height, wrapped.primitives));
        } else {
            if let Some(prev) = row1.last() {
                let &(_, px, pw, _, _): &(usize, f64, f64, f64, Vec<Primitive>) = prev;
                if px + pw + 5.0 > x {
                    stag_ok = false;
                }
            }
            row1_h = row1_h.max(wrapped.height);
            row1.push((i, x, w, wrapped.height, wrapped.primitives));
        }
    }

    if stag_ok {
        let y0 = plot_bottom + 9.0;
        let y1 = y0 + row0_h + 6.0;
        for (i, x, w, _, prims) in row0 {
            primitives.push(Primitive::Line {
                from: Point {
                    x: slot_centers[i],
                    y: plot_bottom,
                },
                to: Point {
                    x: slot_centers[i],
                    y: plot_bottom + 4.5,
                },
                width: 1.0,
                color: theme.card_stroke,
            });
            push_centered_multiline(primitives, prims, x, y0, w);
        }
        for (i, x, w, _, prims) in row1 {
            primitives.push(Primitive::Line {
                from: Point {
                    x: slot_centers[i],
                    y: plot_bottom,
                },
                to: Point {
                    x: slot_centers[i],
                    y: y1 - 3.0,
                },
                width: 0.85,
                color: theme.divider,
            });
            push_centered_multiline(primitives, prims, x, y1, w);
        }
        return y1 + row1_h + 4.0;
    }

    // 策略 3：极端高密度兜底（按步长稀疏标注，数学保证零文字重叠）
    let mut stride = 2usize;
    while stride < n {
        if slot_w * stride as f64 >= 54.0 {
            break;
        }
        stride += 1;
    }
    let label_top = plot_bottom + 9.0;
    let mut max_h = X_LABEL_LINE_H;
    let mut last_right = f64::NEG_INFINITY;
    let stride_max_w = (slot_w * stride as f64 - 6.0)
        .max(40.0)
        .min(max_x_bound - min_x_bound);
    for (i, label) in labels.iter().enumerate() {
        if i % stride != 0 && i + 1 != n {
            continue;
        }
        let wrapped = wrap_multiline(label, style, stride_max_w, X_LABEL_LINE_H, fonts);
        let w = max_text_width(&wrapped.primitives);
        let x = (slot_centers[i] - w / 2.0)
            .max(min_x_bound)
            .min((max_x_bound - w).max(min_x_bound));
        if x < last_right + 5.0 {
            continue;
        }
        primitives.push(Primitive::Line {
            from: Point {
                x: slot_centers[i],
                y: plot_bottom,
            },
            to: Point {
                x: slot_centers[i],
                y: plot_bottom + 4.5,
            },
            width: 1.0,
            color: theme.card_stroke,
        });
        push_centered_multiline(primitives, wrapped.primitives, x, label_top, w);
        last_right = x + w;
        max_h = max_h.max(wrapped.height);
    }
    let _ = (plot_left, plot_right);
    label_top + max_h + 4.0
}

/// 解决柱体与叠加折线点（或重合折线点）之间的 `HitRegion` 空间重叠，
/// 保持全部数据点可命中且满足 `node_overlaps == 0`。
fn resolve_hit_overlaps(bar_hits: &mut [HitRegion], line_hits: &mut [HitRegion]) {
    // 1. 先解开重合的折线数据点
    for i in 0..line_hits.len() {
        for j in (i + 1)..line_hits.len() {
            if line_hits[i].rect.intersects(line_hits[j].rect) {
                let mid_y = (line_hits[i].rect.y
                    + line_hits[i].rect.height / 2.0
                    + line_hits[j].rect.y
                    + line_hits[j].rect.height / 2.0)
                    / 2.0;
                let (left, right) = line_hits.split_at_mut(j);
                let a = &mut left[i].rect;
                let b = &mut right[0].rect;
                if a.y <= b.y {
                    a.height = (mid_y - 0.5 - a.y).max(2.0);
                    let new_by = mid_y + 0.5;
                    b.height = (b.y + b.height - new_by).max(2.0);
                    b.y = new_by;
                } else {
                    b.height = (mid_y - 0.5 - b.y).max(2.0);
                    let new_ay = mid_y + 0.5;
                    a.height = (a.y + a.height - new_ay).max(2.0);
                    a.y = new_ay;
                }
            }
        }
    }

    // 2. 再裁剪与折线点相交的柱体 HitRegion 到较大无重叠侧
    for bar in bar_hits.iter_mut() {
        for line in line_hits.iter() {
            if !bar.rect.intersects(line.rect) {
                continue;
            }
            let top_space = (line.rect.y - 0.5) - bar.rect.y;
            let bot_start = line.rect.y + line.rect.height + 0.5;
            let bot_space = (bar.rect.y + bar.rect.height) - bot_start;
            if bot_space >= top_space && bot_space >= 2.0 {
                bar.rect.y = bot_start;
                bar.rect.height = bot_space;
            } else if top_space >= 2.0 {
                bar.rect.height = top_space;
            } else {
                // 极短柱体完全被点覆盖时，贴近柱体底部留出 2 px 命中条
                bar.rect.y = bot_start;
                bar.rect.height = 2.0;
            }
        }
    }

    // 3. 兜底：避免极端窄图下相邻分组柱体产生微像素相交
    for i in 0..bar_hits.len() {
        for j in (i + 1)..bar_hits.len() {
            if bar_hits[i].rect.intersects(bar_hits[j].rect) {
                let (before, after) = bar_hits.split_at_mut(j);
                let a = &mut before[i].rect;
                let b = &mut after[0].rect;
                let (left, right) = if a.x <= b.x { (a, b) } else { (b, a) };
                let right_end = right.x + right.width;
                let middle = ((left.x + left.width + right.x) / 2.0).min(right_end);
                left.width = middle - left.x;
                right.x = middle;
                right.width = right_end - middle;
            }
        }
    }
}

fn rects_collide_with_pad(a: Rect, b: Rect, pad_x: f64, pad_y: f64) -> bool {
    a.x - pad_x < b.x + b.width
        && b.x - pad_x < a.x + a.width
        && a.y - pad_y < b.y + b.height
        && b.y - pad_y < a.y + a.height
}

fn format_tick(value: f64) -> String {
    if value.abs() < 1e-9 {
        return "0".into();
    }
    if value.abs() >= 1e15 {
        return format!("{value:.2e}");
    }
    if (value - value.round()).abs() < 1e-6 {
        format!("{}", value.round() as i64)
    } else {
        let s = format!("{value:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}
