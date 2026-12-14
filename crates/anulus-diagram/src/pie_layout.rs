//! Mermaid `pie` 现代环形图布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    bounding_rect, circle_outline, count_overlaps, primitives_overflow_x, push_centered_multiline,
    push_centered_runs, push_runs,
};
use crate::pie::PieDiagram;
use crate::text::{Style, TextLayout, plain_wrap, translate};
use crate::theme::DiagramTheme;
use crate::{
    Color, FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect,
    Scene, Shape,
};
use std::f64::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const LEGEND_LABEL_SIZE: f64 = 13.6;
const LEGEND_VALUE_SIZE: f64 = 12.8;
const LEGEND_LINE_H: f64 = 18.5;
const SLICE_PCT_SIZE: f64 = 12.2;
const WIDE_BREAKPOINT: f64 = 580.0;

pub fn layout_pie(
    diagram: &PieDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.slices.is_empty() {
        return Err(LayoutError("Pie diagram has no slices".into()));
    }
    let total: f64 = diagram.slices.iter().map(|s| s.value).sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(LayoutError("Pie diagram total must be positive".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;

    // 1. 标题排版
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
        let title_h = layout.height;
        push_centered_multiline(&mut primitives, layout.primitives, SIDE, cursor_y, inner_w);
        min_font_px = min_font_px.min(TITLE_SIZE);
        cursor_y += title_h + 18.0;
    }

    // 2. 颜色与图例值文本准备
    let slice_colors: Vec<Color> = (0..diagram.slices.len())
        .map(|i| theme.chart_series_color(i))
        .collect();
    let value_strings: Vec<String> = diagram
        .slices
        .iter()
        .map(|slice| {
            let pct = (slice.value / total) * 100.0;
            if diagram.show_data {
                format!("{} · {}", format_number(slice.value), format_percent(pct))
            } else {
                format_percent(pct)
            }
        })
        .collect();
    let max_val_w = value_strings
        .iter()
        .map(|s| fonts.measure(s, LEGEND_VALUE_SIZE, 500).width)
        .fold(0.0_f64, f64::max);

    let wide = width >= WIDE_BREAKPOINT;
    let body_top = cursor_y;

    let (cx, cy, outer_r, inner_r, legend_x, legend_w, legend_top, body_h) = if wide {
        let gap = 30.0;
        let outer_r = ((inner_w * 0.40) / 2.0).clamp(72.0, 114.0);
        let inner_r = outer_r * 0.50;
        let donut_d = outer_r * 2.0;
        let legend_w = (inner_w - donut_d - gap).max(160.0);
        let legend_rows_h =
            measure_legend_height(diagram, &value_strings, max_val_w, legend_w, theme, fonts);
        let total_content_w = donut_d + gap + legend_w;
        let left_x = SIDE + ((inner_w - total_content_w) / 2.0).max(0.0);
        let body_h = donut_d.max(legend_rows_h) + 12.0;
        let cx = left_x + outer_r;
        let cy = body_top + body_h / 2.0;
        let legend_x = left_x + donut_d + gap;
        let legend_top = body_top + (body_h - legend_rows_h) / 2.0;
        (
            cx, cy, outer_r, inner_r, legend_x, legend_w, legend_top, body_h,
        )
    } else {
        let outer_r = ((inner_w * 0.56) / 2.0)
            .clamp(58.0, 96.0)
            .min(inner_w / 2.0);
        let inner_r = outer_r * 0.50;
        let donut_d = outer_r * 2.0;
        let cx = width / 2.0;
        let cy = body_top + outer_r + 4.0;
        let legend_w = inner_w;
        let legend_x = SIDE;
        let legend_top = body_top + donut_d + 24.0;
        let legend_rows_h =
            measure_legend_height(diagram, &value_strings, max_val_w, legend_w, theme, fonts);
        let body_h = donut_d + 24.0 + legend_rows_h + 6.0;
        (
            cx, cy, outer_r, inner_r, legend_x, legend_w, legend_top, body_h,
        )
    };

    let height = body_top + body_h + SIDE;
    theme.push_canvas(&mut primitives, width, height);
    // 将已生成的标题移到画布底板之后
    let canvas_len = 2.min(primitives.len());
    if primitives.len() > canvas_len {
        let canvas = primitives.split_off(primitives.len() - canvas_len);
        primitives.splice(0..0, canvas);
    }

    // 3. 绘制现代环形图（≤ 2°/步 高精度平滑弧线，2 px 画布色分割缝，精确包络 rect）
    let positive_slices: Vec<usize> = diagram
        .slices
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (s.value > 0.0).then_some(i))
        .collect();

    let mut angle = -FRAC_PI_2;
    let mut slice_labels: Vec<(Point, String, Color)> = Vec::new();
    let mid_r = (outer_r + inner_r) / 2.0;
    let ring_thickness = outer_r - inner_r;

    if positive_slices.len() == 1 {
        let idx = positive_slices[0];
        let color = slice_colors[idx];
        let outer_outline = circle_outline(cx, cy, outer_r, 180);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&outer_outline),
            shape: Shape::Circle,
            outline: outer_outline,
            details: Vec::new(),
            fill: color,
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
        let inner_outline = circle_outline(cx, cy, inner_r, 120);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&inner_outline),
            shape: Shape::Circle,
            outline: inner_outline,
            details: Vec::new(),
            fill: theme.canvas_bg,
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
        slice_labels.push((
            Point {
                x: cx,
                y: cy - mid_r,
            },
            "100%".into(),
            theme.contrast_text(color),
        ));
    } else {
        for (idx, slice) in diagram.slices.iter().enumerate() {
            if slice.value <= 0.0 {
                continue;
            }
            let frac = slice.value / total;
            let sweep = frac * TAU;
            let start_a = angle;
            let end_a = angle + sweep;
            angle = end_a;

            let color = slice_colors[idx];
            let outline = annular_sector_outline(cx, cy, outer_r, inner_r, start_a, end_a);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                // 使用非标准形状确保跨 FFI 完整保留自定义扇区轮廓，且绝不误用 Shape::Container。
                shape: Shape::Subroutine,
                outline,
                details: Vec::new(),
                fill: color,
                stroke: theme.canvas_bg,
                stroke_width: 2.0,
            });

            // 仅在扇区角度与弦宽充裕时标注百分比，小扇区保持干净留白。
            let pct_text = format!("{}%", (frac * 100.0).round() as i64);
            let m = fonts.measure(&pct_text, SLICE_PCT_SIZE, 600);
            let chord_w = 2.0 * mid_r * (sweep * 0.5).min(FRAC_PI_2).sin();
            if sweep >= 26.0_f64.to_radians()
                && chord_w >= m.width + 12.0
                && ring_thickness >= SLICE_PCT_SIZE + 12.0
            {
                let mid_a = (start_a + end_a) * 0.5;
                slice_labels.push((
                    Point {
                        x: cx + mid_r * mid_a.cos(),
                        y: cy + mid_r * mid_a.sin(),
                    },
                    pct_text,
                    theme.contrast_text(color),
                ));
            }
        }
    }

    // 环形中心统计（仅 showData 时优雅展示总计数值）
    if diagram.show_data && inner_r >= 34.0 {
        let total_str = format_number(total);
        let total_size = 15.0;
        let m_tot = fonts.measure(&total_str, total_size, 650);
        if m_tot.width <= inner_r * 1.65 {
            let baseline = cy + (m_tot.ascent - m_tot.descent) / 2.0;
            push_centered_runs(
                &mut primitives,
                m_tot,
                cx,
                baseline,
                Style {
                    size: total_size,
                    weight: 650,
                    color: theme.text,
                },
            );
            min_font_px = min_font_px.min(total_size);
        }
    }

    // 绘制扇区百分比文字
    for (center, text, color) in slice_labels {
        let m = fonts.measure(&text, SLICE_PCT_SIZE, 600);
        let baseline = center.y + (m.ascent - m.descent) / 2.0;
        push_centered_runs(
            &mut primitives,
            m,
            center.x,
            baseline,
            Style {
                size: SLICE_PCT_SIZE,
                weight: 600,
                color,
            },
        );
        min_font_px = min_font_px.min(SLICE_PCT_SIZE);
    }

    // 4. 绘制结构化图例并记录每项 HitRegion
    let swatch_size = 11.0;
    let swatch_gap = 10.0;
    let row_pad_x = 10.0;
    let row_pad_y = 6.0;
    let row_gap = 6.0;
    let (label_avail, stacked) = legend_label_width(legend_w, max_val_w);

    let mut row_y = legend_top;
    for (idx, slice) in diagram.slices.iter().enumerate() {
        let label_layout = legend_text(
            &slice.label,
            label_avail,
            LEGEND_LABEL_SIZE,
            theme.text,
            fonts,
        );
        let value_layout = stacked.then(|| {
            legend_text(
                &value_strings[idx],
                label_avail,
                LEGEND_VALUE_SIZE,
                theme.text_secondary,
                fonts,
            )
        });
        let label_height = label_layout.height.max(LEGEND_LINE_H);
        let row_h =
            label_height + value_layout.as_ref().map_or(0.0, |v| v.height) + row_pad_y * 2.0;
        let row_rect = Rect {
            x: legend_x,
            y: row_y,
            width: legend_w,
            height: row_h,
        };

        // 细微行分隔线（除首行外）保持现代列表秩序
        if idx > 0 {
            primitives.push(Primitive::Line {
                from: Point {
                    x: legend_x + row_pad_x,
                    y: row_y - row_gap / 2.0,
                },
                to: Point {
                    x: legend_x + legend_w - row_pad_x,
                    y: row_y - row_gap / 2.0,
                },
                width: 0.75,
                color: theme.divider.with_alpha(0.55),
            });
        }

        // 圆角色块
        let swatch_y = row_y + row_pad_y + (LEGEND_LINE_H - swatch_size) / 2.0;
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: legend_x + row_pad_x,
                y: swatch_y,
                width: swatch_size,
                height: swatch_size,
            },
            radius: 3.5,
            color: slice_colors[idx],
        });

        // 图例标签
        let mut label_prims = label_layout.primitives;
        translate(
            &mut label_prims,
            legend_x + row_pad_x + swatch_size + swatch_gap,
            row_y + row_pad_y,
        );
        primitives.extend(label_prims);
        min_font_px = min_font_px.min(LEGEND_LABEL_SIZE);

        // 右对齐数值与百分比
        if let Some(mut value) = value_layout {
            translate(
                &mut value.primitives,
                legend_x + row_pad_x + swatch_size + swatch_gap,
                row_y + row_pad_y + label_height,
            );
            primitives.extend(value.primitives);
        } else {
            let val_m = fonts.measure(&value_strings[idx], LEGEND_VALUE_SIZE, 500);
            let val_x = legend_x + legend_w - row_pad_x - val_m.width;
            let baseline = row_y + row_pad_y + (LEGEND_LINE_H + val_m.ascent - val_m.descent) / 2.0;
            push_runs(
                &mut primitives,
                val_m.runs,
                val_x,
                baseline,
                LEGEND_VALUE_SIZE,
                500,
                theme.text_secondary,
            );
        }
        min_font_px = min_font_px.min(LEGEND_VALUE_SIZE);

        hit_regions.push(HitRegion {
            label: slice.label.clone(),
            prefix: None,
            node_id: format!("slice-{idx}"),
            rect: row_rect,
            can_collapse: false,
            collapsed: false,
            source_range: slice.source_range.clone(),
            link_target: None,
            link_heading: None,
        });

        row_y += row_h + row_gap;
    }

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: if wide { 2 } else { 1 },
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                LEGEND_LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "pie".into(),
        },
    })
}

fn legend_label_width(legend_width: f64, max_value_width: f64) -> (f64, bool) {
    let content_width = legend_width - 20.0 - 11.0 - 10.0;
    let inline = content_width - max_value_width - 12.0;
    if inline >= 56.0 {
        (inline, false)
    } else {
        (content_width, true)
    }
}

fn legend_text(
    label: &str,
    width: f64,
    size: f64,
    color: Color,
    fonts: &mut dyn FontMetrics,
) -> TextLayout {
    plain_wrap(
        &[(
            label,
            Style {
                size,
                weight: 500,
                color,
            },
        )],
        width,
        LEGEND_LINE_H,
        fonts,
    )
}

fn measure_legend_height(
    diagram: &PieDiagram,
    value_strings: &[String],
    max_val_w: f64,
    legend_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> f64 {
    let (label_width, stacked) = legend_label_width(legend_w, max_val_w);
    let mut height = 6.0 * diagram.slices.len().saturating_sub(1) as f64;
    for (slice, value) in diagram.slices.iter().zip(value_strings) {
        height += legend_text(
            &slice.label,
            label_width,
            LEGEND_LABEL_SIZE,
            theme.text,
            fonts,
        )
        .height
        .max(LEGEND_LINE_H)
            + 12.0;
        if stacked {
            height += legend_text(
                value,
                label_width,
                LEGEND_VALUE_SIZE,
                theme.text_secondary,
                fonts,
            )
            .height;
        }
    }
    height
}

/// 生成环形扇区闭合多边形（外弧正向 + 内弧反向，步长 ≤ 2° 确保圆弧顺滑）。
fn annular_sector_outline(
    cx: f64,
    cy: f64,
    outer_r: f64,
    inner_r: f64,
    start_angle: f64,
    end_angle: f64,
) -> Vec<Point> {
    let sweep = (end_angle - start_angle).abs();
    let max_step = 2.0_f64.to_radians();
    let steps = ((sweep / max_step).ceil() as usize).max(4);
    let mut pts = Vec::with_capacity((steps + 1) * 2);
    for i in 0..=steps {
        let a = start_angle + (end_angle - start_angle) * (i as f64 / steps as f64);
        pts.push(Point {
            x: cx + outer_r * a.cos(),
            y: cy + outer_r * a.sin(),
        });
    }
    for i in (0..=steps).rev() {
        let a = start_angle + (end_angle - start_angle) * (i as f64 / steps as f64);
        pts.push(Point {
            x: cx + inner_r * a.cos(),
            y: cy + inner_r * a.sin(),
        });
    }
    pts
}

fn format_number(value: f64) -> String {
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

fn format_percent(pct: f64) -> String {
    if (pct - pct.round()).abs() < 0.05 {
        format!("{}%", pct.round() as i64)
    } else {
        format!("{pct:.1}%")
    }
}
