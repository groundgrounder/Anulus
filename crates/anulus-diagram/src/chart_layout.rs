//! Common scene geometry and text placement for charts.

use crate::font::Measurement;
use crate::text::{Style, TextLayout, plain_wrap, translate};
use crate::theme::DiagramTheme;
use crate::{Color, FontMetrics, HitRegion, Point, Primitive, Rect, Shape, TextSpan};
use std::collections::HashSet;
use std::f64::consts::TAU;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) fn circle_outline(cx: f64, cy: f64, r: f64, steps: usize) -> Vec<Point> {
    let steps = steps.max(16);
    (0..steps)
        .map(|i| {
            let a = TAU * (i as f64 / steps as f64);
            Point {
                x: cx + r * a.cos(),
                y: cy + r * a.sin(),
            }
        })
        .collect()
}

pub(crate) fn bounding_rect(points: &[Point]) -> Rect {
    let Some(first) = points.first() else {
        return Rect::default();
    };
    let mut min_x = first.x;
    let mut max_x = first.x;
    let mut min_y = first.y;
    let mut max_y = first.y;
    for p in points.iter().skip(1) {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    Rect {
        x: min_x,
        y: min_y,
        width: (max_x - min_x).max(0.0),
        height: (max_y - min_y).max(0.0),
    }
}

pub(crate) fn primitives_overflow_x(primitives: &[Primitive], width: f64) -> bool {
    let eps = 0.5;
    primitives.iter().any(|p| match p {
        Primitive::RoundedRect { rect, .. } | Primitive::LabelBackground { rect, .. } => {
            rect.x < -eps || rect.x + rect.width > width + eps
        }
        Primitive::Line { from, to, .. } => {
            from.x < -eps || from.x > width + eps || to.x < -eps || to.x > width + eps
        }
        Primitive::GraphPath { points, .. } => {
            points.iter().any(|pt| pt.x < -eps || pt.x > width + eps)
        }
        Primitive::GraphShape { rect, outline, .. } => {
            rect.x < -eps
                || rect.x + rect.width > width + eps
                || outline.iter().any(|pt| pt.x < -eps || pt.x > width + eps)
        }
        Primitive::Text(span) => {
            span.baseline.x < -eps || span.baseline.x + span.width > width + eps
        }
    })
}

pub(crate) fn push_aligned_text(
    target: &mut Vec<Primitive>,
    primitives: Vec<Primitive>,
    box_x: f64,
    box_y: f64,
    box_w: f64,
    align: Align,
) {
    let mut lines: Vec<(f64, Vec<TextSpan>)> = Vec::new();
    for p in primitives {
        if let Primitive::Text(span) = p {
            if let Some((_, group)) = lines
                .last_mut()
                .filter(|(y, _)| (*y - span.baseline.y).abs() < 0.01)
            {
                group.push(span);
            } else {
                lines.push((span.baseline.y, vec![span]));
            }
        }
    }
    for (_, group) in lines {
        let min_x = group
            .iter()
            .map(|s| s.baseline.x)
            .fold(f64::INFINITY, f64::min);
        let max_x = group
            .iter()
            .map(|s| s.baseline.x + s.width)
            .fold(f64::NEG_INFINITY, f64::max);
        let line_w = (max_x - min_x).max(0.0);
        let dx = match align {
            Align::Left => box_x - min_x,
            Align::Center => box_x + ((box_w - line_w) / 2.0).max(0.0) - min_x,
            Align::Right => box_x + (box_w - line_w).max(0.0) - min_x,
        };
        for mut span in group {
            span.baseline.x += dx;
            span.baseline.y += box_y;
            target.push(Primitive::Text(span));
        }
    }
}

pub(crate) fn push_runs(
    primitives: &mut Vec<Primitive>,
    runs: Vec<crate::MeasuredRun>,
    mut x: f64,
    baseline_y: f64,
    size: f64,
    weight: u16,
    color: Color,
) {
    for run in runs {
        primitives.push(Primitive::Text(TextSpan {
            text: run.text,
            baseline: Point { x, y: baseline_y },
            width: run.width,
            font_size: size,
            font_weight: weight,
            font_family: run.font_family,
            color,
        }));
        x += run.width;
    }
}

pub(crate) fn balanced_rows(total: usize, max_cols: usize) -> Vec<usize> {
    if total == 0 {
        return Vec::new();
    }
    let num_rows = total.div_ceil(max_cols.max(1));
    let base = total / num_rows;
    let extra = total % num_rows;
    (0..num_rows)
        .map(|i| base + usize::from(i < extra))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

pub(crate) fn wrap_multiline(
    text: &str,
    style: Style,
    available: f64,
    line_height: f64,
    fonts: &mut dyn FontMetrics,
) -> TextLayout {
    let mut primitives = Vec::new();
    let mut y = 0.0;
    for part in text.split('\n') {
        let mut laid = plain_wrap(&[(part, style)], available, line_height, fonts);
        translate(&mut laid.primitives, 0.0, y);
        primitives.extend(laid.primitives);
        y += laid.height;
    }
    TextLayout {
        primitives,
        height: y,
    }
}

pub(crate) fn max_text_width(primitives: &[Primitive]) -> f64 {
    // Wrapped plain text starts at x = 0 on each line.
    primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(span) => Some(span.baseline.x + span.width),
            _ => None,
        })
        .fold(0.0, f64::max)
}

pub(crate) fn push_centered_multiline(
    target: &mut Vec<Primitive>,
    primitives: Vec<Primitive>,
    x: f64,
    y: f64,
    width: f64,
) {
    push_aligned_text(target, primitives, x, y, width, Align::Center);
}

pub(crate) fn push_centered_runs(
    primitives: &mut Vec<Primitive>,
    measurement: Measurement,
    center_x: f64,
    baseline_y: f64,
    style: Style,
) {
    push_runs(
        primitives,
        measurement.runs,
        center_x - measurement.width / 2.0,
        baseline_y,
        style.size,
        style.weight,
        style.color,
    );
}

/// Ellipsize at a grapheme boundary when a single-line badge has a fixed width.
pub(crate) fn fit_text(
    text: &str,
    size: f64,
    weight: u16,
    width: f64,
    fonts: &mut dyn FontMetrics,
) -> Measurement {
    let full = fonts.measure(text, size, weight);
    if full.width <= width {
        return full;
    }
    let mut fitted = fonts.measure("…", size, weight);
    if fitted.width > width {
        return Measurement::default();
    }
    let boundaries: Vec<_> = text
        .grapheme_indices(true)
        .map(|(offset, _)| offset)
        .collect();
    let mut lo = 1;
    let mut hi = boundaries.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let measured = fonts.measure(&format!("{}…", &text[..boundaries[mid]]), size, weight);
        if measured.width <= width {
            fitted = measured;
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    fitted
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn push_section_header(
    primitives: &mut Vec<Primitive>,
    label: &str,
    style: Style,
    bounds: Rect,
    text_inset: f64,
    rule_gap: f64,
    divider: Color,
    fonts: &mut dyn FontMetrics,
) -> f64 {
    let mut text = wrap_multiline(
        label,
        style,
        bounds.width - text_inset,
        bounds.height,
        fonts,
    );
    let height = text.height.max(bounds.height);
    let text_width = max_text_width(&text.primitives);
    primitives.push(Primitive::RoundedRect {
        rect: Rect {
            x: bounds.x,
            y: bounds.y + 2.0,
            width: 3.5,
            height: (height - 4.0).max(10.0),
        },
        radius: 1.75,
        color: style.color,
    });
    translate(&mut text.primitives, bounds.x + 11.0, bounds.y);
    primitives.extend(text.primitives);

    let rule_start = bounds.x + 11.0 + text_width + rule_gap;
    let right = bounds.x + bounds.width;
    if rule_start + 16.0 < right {
        let y = bounds.y + height / 2.0;
        primitives.push(Primitive::Line {
            from: Point { x: rule_start, y },
            to: Point { x: right, y },
            width: 1.0,
            color: divider,
        });
    }
    height
}

/// 统一格式化图表数值：极大/极小值使用紧凑科学计数法，整数不带多余小数点。
pub(crate) fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    let abs = value.abs();
    if abs >= 1e12 || (abs > 0.0 && abs < 1e-4) {
        return format!("{value:.2e}");
    }
    if (value - value.round()).abs() < 1e-6 {
        format!("{}", value.round() as i64)
    } else {
        let s = format!("{value:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// 统一格式化百分比（保留整数或 1 位小数）。
pub(crate) fn format_percent(pct: f64) -> String {
    if !pct.is_finite() {
        return "0%".into();
    }
    if (pct - pct.round()).abs() < 0.05 {
        format!("{}%", pct.round() as i64)
    } else {
        format!("{pct:.1}%")
    }
}

/// 统一收集已放置文字的外接框并判断候选文字框是否与既有文字重叠。
pub(crate) fn text_box_overlaps(existing: &[Rect], candidate: Rect, pad: f64) -> bool {
    let expanded = Rect {
        x: candidate.x - pad,
        y: candidate.y - pad,
        width: candidate.width + pad * 2.0,
        height: candidate.height + pad * 2.0,
    };
    existing.iter().any(|r| r.intersects(expanded))
}

/// 生成同图唯一的 `HitRegion.node_id`。
pub(crate) fn unique_hit_id(used: &mut HashSet<String>, base: &str) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let mut seq = 2usize;
    loop {
        let candidate = format!("{base}#{seq}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        seq += 1;
    }
}

/// 构造支持 `[[wikilink]]` 剥离的统一 `HitRegion`。
pub(crate) fn make_hit_region(
    node_id: String,
    raw_label: &str,
    rect: Rect,
    source_range: Range<usize>,
) -> HitRegion {
    let (label, link_target, link_heading) = match crate::wikilink::extract(raw_label) {
        Some(link) => (link.display, Some(link.target), link.heading),
        None => (raw_label.to_owned(), None, None),
    };
    HitRegion {
        label,
        prefix: None,
        node_id,
        rect,
        can_collapse: false,
        collapsed: false,
        source_range,
        link_target,
        link_heading,
    }
}

/// 记录新加入图元中全部文字的外接框，供后续边标签与刻度避让。
pub(crate) fn record_text_boxes(primitives: &[Primitive], start_idx: usize, boxes: &mut Vec<Rect>) {
    for p in &primitives[start_idx..] {
        if let Primitive::Text(span) = p
            && span.width > 0.0
        {
            let top = span.baseline.y - span.font_size * 0.80;
            let bottom = span.baseline.y + span.font_size * 0.22;
            boxes.push(Rect {
                x: span.baseline.x,
                y: top,
                width: span.width,
                height: (bottom - top).max(1.0),
            });
        }
    }
}

/// 卡片类图型（C4 / architecture / block / requirement）边标签胶囊的字号与高度。
const EDGE_PILL_FONT: f64 = 10.6;
const EDGE_PILL_H: f64 = 19.0;
const EDGE_LINE: f64 = 14.0;

/// 行距和最终胶囊使用同一套换行度量，单列极窄屏下居中在线上使用可读宽度，避免 0.28*width 压出单字残行。
pub(crate) fn edge_text(
    text: &str,
    width: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> TextLayout {
    let limit = if width < 220.0 {
        (width - 42.0).clamp(72.0, 118.0)
    } else {
        (width * 0.36).clamp(88.0, 168.0)
    };
    wrap_multiline(
        text.trim(),
        Style {
            size: EDGE_PILL_FONT,
            weight: 500,
            color: theme.edge_label_text,
        },
        limit,
        EDGE_LINE,
        fonts,
    )
}

pub(crate) fn pill_height(text: &TextLayout) -> f64 {
    text.height + EDGE_PILL_H - EDGE_LINE
}
/// 胶囊文字左右内边距（常规 6px，窄宽放不下时回退 3px）。
pub(crate) const EDGE_PILL_PAD: [f64; 2] = [6.0, 3.0];

/// 一条卡片类连线的统一描述：端点矩形索引、端口约束、线型与可选标签。
pub(crate) struct CardEdge {
    pub id: usize,
    pub from: usize,
    pub to: usize,
    pub from_port: crate::graph_router::engine::PortRule,
    pub to_port: crate::graph_router::engine::PortRule,
    pub label: Option<String>,
    pub source_range: std::ops::Range<usize>,
    pub label_range: Option<std::ops::Range<usize>>,
    pub line: crate::EdgeLine,
    pub start: crate::Marker,
    pub end: crate::Marker,
}

/// 卡片类图型共用：经共享正交布线引擎统一路由全部连线，先绘全部折线，再按真实
/// 折线放置避让卡片、文字与其它连线的标签胶囊。
#[allow(clippy::too_many_arguments)]
pub(crate) fn route_card_edges(
    primitives: &mut Vec<Primitive>,
    placed_texts: &mut Vec<Rect>,
    nodes: &[crate::graph_router::engine::RouteNode],
    edges: &[CardEdge],
    canvas: (f64, f64),
    port_gap: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) {
    use crate::graph_router::engine::{GeometricRequest, RouteEdge, route_with_clearance};
    if edges.is_empty() {
        return;
    }
    let measured: Vec<Option<TextLayout>> = edges
        .iter()
        .map(|edge| {
            edge.label
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| edge_text(text, canvas.0, theme, fonts))
        })
        .collect();
    let route_edges: Vec<RouteEdge> = edges
        .iter()
        .zip(&measured)
        .map(|(edge, measured)| {
            RouteEdge::simple(
                edge.from,
                edge.to,
                edge.from_port,
                edge.to_port,
                measured
                    .as_ref()
                    .map(|m| (max_text_width(&m.primitives), pill_height(m))),
            )
        })
        .collect();
    let soft = placed_texts.clone();
    let routed = route_with_clearance(
        &GeometricRequest {
            canvas,
            nodes,
            soft: &soft,
            existing_paths: &[],
            existing_labels: &[],
            edges: &route_edges,
            port_gap,
            label_pads: &EDGE_PILL_PAD,
            extra_ys: &[],
            center_vertical: true,
        },
        0.0,
        9.0,
    );
    for (edge, points) in edges.iter().zip(&routed.paths) {
        primitives.push(Primitive::GraphPath {
            edge_id: edge.id,
            corner_radius: crate::theme::EDGE_CORNER_RADIUS,
            points: points.clone(),
            source_range: edge.source_range.clone(),
            label_range: edge.label_range.clone(),
            line: edge.line,
            start: edge.start,
            end: edge.end,
            color: theme.edge,
            width: crate::theme::EDGE_WIDTH,
        });
    }
    // 胶囊统一在全部连线之后绘制，防止后画连线压盖前画胶囊。
    for ((edge, measured), pill) in edges.iter().zip(measured).zip(routed.labels) {
        let (Some(measured), Some(pill)) = (measured, pill) else {
            continue;
        };
        theme.push_edge_label_pill(primitives, edge.id, pill);
        let start_idx = primitives.len();
        push_centered_multiline(
            primitives,
            measured.primitives,
            pill.x,
            pill.y + (pill.height - measured.height) * 0.5,
            pill.width,
        );
        record_text_boxes(primitives, start_idx, placed_texts);
        placed_texts.push(pill);
        *min_font_px = (*min_font_px).min(EDGE_PILL_FONT);
    }
}

/// 纯基础几何图元绘制统一极简矢量小图标（严格落在 `rect` 内，零外部图标资源）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VectorIcon {
    Cloud,
    Server,
    Database,
    Disk,
    Internet,
    Person,
    Queue,
    Cube,
}

pub(crate) fn push_vector_icon(
    primitives: &mut Vec<Primitive>,
    icon: VectorIcon,
    rect: Rect,
    stroke: Color,
    fill: Color,
) {
    if rect.width < 8.0 || rect.height < 8.0 {
        return;
    }
    let (x, y, w, h) = (rect.x, rect.y, rect.width, rect.height);
    let sw = 1.25;
    match icon {
        VectorIcon::Cloud => {
            let outline = vec![
                Point {
                    x: x + w * 0.22,
                    y: y + h * 0.80,
                },
                Point {
                    x: x + w * 0.10,
                    y: y + h * 0.72,
                },
                Point {
                    x: x + w * 0.08,
                    y: y + h * 0.56,
                },
                Point {
                    x: x + w * 0.18,
                    y: y + h * 0.44,
                },
                Point {
                    x: x + w * 0.28,
                    y: y + h * 0.26,
                },
                Point {
                    x: x + w * 0.48,
                    y: y + h * 0.20,
                },
                Point {
                    x: x + w * 0.66,
                    y: y + h * 0.28,
                },
                Point {
                    x: x + w * 0.74,
                    y: y + h * 0.42,
                },
                Point {
                    x: x + w * 0.88,
                    y: y + h * 0.48,
                },
                Point {
                    x: x + w * 0.92,
                    y: y + h * 0.64,
                },
                Point {
                    x: x + w * 0.82,
                    y: y + h * 0.80,
                },
            ];
            let bounds = bounding_rect(&outline);
            primitives.push(Primitive::GraphShape {
                rect: bounds,
                shape: Shape::Subroutine,
                outline,
                details: Vec::new(),
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Server => {
            let bar_h = (h * 0.36).max(3.0);
            let r = (bar_h / 2.0).min(2.5);
            for top_y in [y + h * 0.10, y + h * 0.54] {
                let bar = Rect {
                    x: x + w * 0.08,
                    y: top_y,
                    width: w * 0.84,
                    height: bar_h,
                };
                primitives.push(Primitive::GraphShape {
                    rect: bar,
                    shape: Shape::Rounded,
                    outline: crate::shape::outline(Shape::Rounded, bar),
                    details: Vec::new(),
                    fill,
                    stroke,
                    stroke_width: sw,
                });
                let dot_r = (bar_h * 0.18).clamp(0.8, 1.6);
                let dot = Rect {
                    x: bar.x + bar.width - dot_r * 2.0 - 3.0,
                    y: bar.y + (bar.height - dot_r * 2.0) / 2.0,
                    width: dot_r * 2.0,
                    height: dot_r * 2.0,
                };
                primitives.push(Primitive::RoundedRect {
                    rect: dot,
                    radius: dot_r.min(dot.width / 2.0).min(dot.height / 2.0),
                    color: stroke,
                });
                let _ = r;
            }
        }
        VectorIcon::Database => {
            let db = Rect {
                x: x + w * 0.14,
                y: y + h * 0.08,
                width: w * 0.72,
                height: h * 0.84,
            };
            let outline = crate::shape::outline(Shape::Cylinder, db);
            let details = crate::shape::details(Shape::Cylinder, db);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                shape: Shape::Cylinder,
                outline,
                details,
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Disk => {
            let box_r = Rect {
                x: x + w * 0.12,
                y: y + h * 0.10,
                width: w * 0.76,
                height: h * 0.80,
            };
            let outline = crate::shape::outline(Shape::Rounded, box_r);
            let inner = circle_outline(
                box_r.x + box_r.width / 2.0,
                box_r.y + box_r.height * 0.44,
                (box_r.width.min(box_r.height) * 0.24).max(2.0),
                20,
            );
            let mut ring = inner;
            if let Some(&first) = ring.first() {
                ring.push(first);
            }
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                shape: Shape::Rounded,
                outline,
                details: vec![ring],
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Internet => {
            let r = (w.min(h) * 0.42).max(3.0);
            let cx = x + w / 2.0;
            let cy = y + h / 2.0;
            let outline = circle_outline(cx, cy, r, 24);
            let equator = vec![Point { x: cx - r, y: cy }, Point { x: cx + r, y: cy }];
            let meridian: Vec<Point> = (0..=24)
                .map(|i| {
                    let a = TAU * (i as f64 / 24.0);
                    Point {
                        x: cx + r * 0.48 * a.cos(),
                        y: cy + r * a.sin(),
                    }
                })
                .collect();
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                shape: Shape::Subroutine,
                outline,
                details: vec![equator, meridian],
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Person => {
            let cx = x + w / 2.0;
            let head_r = (w.min(h) * 0.22).max(2.0);
            let head_cy = y + h * 0.30;
            let head = circle_outline(cx, head_cy, head_r, 20);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&head),
                shape: Shape::Subroutine,
                outline: head,
                details: Vec::new(),
                fill,
                stroke,
                stroke_width: sw,
            });
            let body_w = w * 0.72;
            let body_h = h * 0.34;
            let body = Rect {
                x: cx - body_w / 2.0,
                y: y + h * 0.56,
                width: body_w,
                height: body_h,
            };
            let body_outline =
                crate::theme::top_rounded_rect_outline(body, (body_w / 2.0).min(body_h));
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&body_outline),
                shape: Shape::Subroutine,
                outline: body_outline,
                details: Vec::new(),
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Queue => {
            let q = Rect {
                x: x + w * 0.08,
                y: y + h * 0.24,
                width: w * 0.84,
                height: h * 0.52,
            };
            let outline = crate::shape::outline(Shape::Stadium, q);
            let d1 = vec![
                Point {
                    x: q.x + q.width * 0.38,
                    y: q.y + 1.5,
                },
                Point {
                    x: q.x + q.width * 0.38,
                    y: q.y + q.height - 1.5,
                },
            ];
            let d2 = vec![
                Point {
                    x: q.x + q.width * 0.64,
                    y: q.y + 1.5,
                },
                Point {
                    x: q.x + q.width * 0.64,
                    y: q.y + q.height - 1.5,
                },
            ];
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                shape: Shape::Subroutine,
                outline,
                details: vec![d1, d2],
                fill,
                stroke,
                stroke_width: sw,
            });
        }
        VectorIcon::Cube => {
            let box_r = Rect {
                x: x + w * 0.12,
                y: y + h * 0.12,
                width: w * 0.76,
                height: h * 0.76,
            };
            let outline = crate::shape::outline(Shape::Hexagon, box_r);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outline),
                shape: Shape::Hexagon,
                outline,
                details: Vec::new(),
                fill,
                stroke,
                stroke_width: sw,
            });
        }
    }
}

/// Count intersections in O(n log n), including when every region overlaps.
/// Sweep x and use two prefix-count trees for the active vertical intervals.
pub(crate) fn count_overlaps(hits: &[HitRegion]) -> usize {
    const EPSILON: f64 = 0.001;
    let rects: Vec<_> = hits
        .iter()
        .map(|hit| hit.rect)
        .filter(|rect| {
            rect.x < rect.x + rect.width - EPSILON && rect.y < rect.y + rect.height - EPSILON
        })
        .collect();
    let right = |i: usize| rects[i].x + rects[i].width - EPSILON;
    let bottom = |r: Rect| r.y + r.height - EPSILON;
    let mut starts: Vec<_> = (0..rects.len()).collect();
    let mut ends = starts.clone();
    starts.sort_unstable_by(|&a, &b| rects[a].x.total_cmp(&rects[b].x));
    ends.sort_unstable_by(|&a, &b| right(a).total_cmp(&right(b)));

    let mut ys: Vec<_> = rects.iter().flat_map(|r| [r.y, bottom(*r)]).collect();
    ys.sort_unstable_by(f64::total_cmp);
    ys.dedup();
    let mut tops = PrefixCounts(vec![0; ys.len() + 1]);
    let mut bottoms = PrefixCounts(vec![0; ys.len() + 1]);
    let mut end = 0;
    let mut count = 0;
    for i in starts {
        let rect = rects[i];
        while end < ends.len() && right(ends[end]) <= rect.x {
            let expired = rects[ends[end]];
            tops.update(ys.partition_point(|&y| y < expired.y), -1);
            bottoms.update(ys.partition_point(|&y| y < bottom(expired)), -1);
            end += 1;
        }
        let before_bottom = ys.partition_point(|&y| y < bottom(rect));
        let after_top = ys.partition_point(|&y| y <= rect.y);
        count += tops.sum(before_bottom) - bottoms.sum(after_top);
        tops.update(ys.partition_point(|&y| y < rect.y), 1);
        bottoms.update(before_bottom, 1);
    }
    count
}

struct PrefixCounts(Vec<usize>);

impl PrefixCounts {
    fn update(&mut self, index: usize, delta: isize) {
        let mut i = index + 1;
        while i < self.0.len() {
            self.0[i] = self.0[i]
                .checked_add_signed(delta)
                .expect("active interval count");
            i += 1usize << i.trailing_zeros();
        }
    }

    fn sum(&self, mut i: usize) -> usize {
        let mut count = 0;
        while i > 0 {
            count += self.0[i];
            i &= i - 1;
        }
        count
    }
}

/// 在已有场景顶部统一渲染 16px 加粗居中标题，下移原内容图元、命中区与 `PreviousGraph` 锚点并重建画布底板。
///
/// 当 `title` 为 `None` 或仅含空白时零改动返回，确保无标题场景坐标与图元逐字节不变。
pub(crate) fn apply_scene_title(
    scene: &mut crate::Scene,
    previous: Option<&mut crate::PreviousGraph>,
    title: Option<&str>,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) {
    let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) else {
        return;
    };
    let width = scene.width;
    let old_height = scene.height;
    let side = if width < 220.0 { 10.0 } else { 24.0 };
    let inner_w = (width - side * 2.0).max(40.0);
    let title_size = 16.0;
    let title_line_h = 22.0;
    let title_top = if width < 220.0 { 14.0 } else { 20.0 };
    let title_layout = wrap_multiline(
        title,
        Style {
            size: title_size,
            weight: 600,
            color: theme.text,
        },
        inner_w,
        title_line_h,
        fonts,
    );
    if title_layout.primitives.is_empty() {
        return;
    }
    // 移除旧画布底板，计算原内容顶部最小 y，确保标题下方始终保有清晰留白（兼容 Mindmap 顶置色带）。
    let canvas_count = scene
        .primitives
        .iter()
        .take_while(|p| DiagramTheme::is_canvas_primitive(p, width, old_height))
        .count();
    scene.primitives.drain(..canvas_count);
    let content_min_y = scene
        .primitives
        .iter()
        .map(primitive_min_y)
        .fold(f64::INFINITY, f64::min);
    let gap = if width < 220.0 { 10.0 } else { 14.0 };
    let min_content_top = title_top + title_layout.height + gap;
    let base_shift = title_layout.height + gap;
    let shift_y = if content_min_y.is_finite() {
        (min_content_top - content_min_y).max(base_shift)
    } else {
        base_shift
    };
    for primitive in &mut scene.primitives {
        translate_primitive_y(primitive, shift_y);
    }
    for hit in &mut scene.hit_regions {
        hit.rect.y += shift_y;
    }
    if let Some(prev) = previous {
        for node in &mut prev.nodes {
            node.rect.y += shift_y;
        }
        for edge in &mut prev.edges {
            for pt in &mut edge.points {
                pt.y += shift_y;
            }
        }
    }

    let new_height = old_height + shift_y;
    let mut header_prims = Vec::with_capacity(title_layout.primitives.len() + 2);
    theme.push_canvas(&mut header_prims, width, new_height);
    push_centered_multiline(
        &mut header_prims,
        title_layout.primitives,
        side,
        title_top,
        inner_w,
    );
    scene.primitives.splice(0..0, header_prims);
    scene.height = new_height;
    scene.metrics.diagram_height = new_height;
    scene.metrics.min_font_px = scene.metrics.min_font_px.min(title_size);
    scene.metrics.horizontal_overflow |= primitives_overflow_x(&scene.primitives, width);
}

fn primitive_min_y(primitive: &Primitive) -> f64 {
    match primitive {
        Primitive::RoundedRect { rect, .. }
        | Primitive::LabelBackground { rect, .. }
        | Primitive::GraphShape { rect, .. } => rect.y,
        Primitive::Line { from, to, .. } => from.y.min(to.y),
        Primitive::GraphPath { points, .. } => {
            points.iter().map(|pt| pt.y).fold(f64::INFINITY, f64::min)
        }
        Primitive::Text(span) => span.baseline.y - span.font_size,
    }
}

fn translate_primitive_y(primitive: &mut Primitive, dy: f64) {
    match primitive {
        Primitive::RoundedRect { rect, .. } | Primitive::LabelBackground { rect, .. } => {
            rect.y += dy;
        }
        Primitive::Line { from, to, .. } => {
            from.y += dy;
            to.y += dy;
        }
        Primitive::GraphPath { points, .. } => {
            for pt in points {
                pt.y += dy;
            }
        }
        Primitive::GraphShape {
            rect,
            outline,
            details,
            ..
        } => {
            rect.y += dy;
            for pt in outline {
                pt.y += dy;
            }
            for seg in details {
                for pt in seg {
                    pt.y += dy;
                }
            }
        }
        Primitive::Text(span) => {
            span.baseline.y += dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_matches_pairwise_intersections_for_touching_and_dense_rectangles() {
        let hits: Vec<_> = (0..600)
            .map(|i| HitRegion {
                label: String::new(),
                prefix: None,
                node_id: String::new(),
                rect: Rect {
                    x: (i % 20) as f64 * 3.0,
                    y: (i % 31) as f64 * 2.0,
                    width: 3.0 * (i % 4 + 1) as f64,
                    height: 2.0 * (i % 7 + 1) as f64,
                },
                can_collapse: false,
                collapsed: false,
                source_range: 0..0,
                link_target: None,
                link_heading: None,
            })
            .collect();
        let expected: usize = hits
            .iter()
            .enumerate()
            .map(|(i, hit)| {
                hits[i + 1..]
                    .iter()
                    .filter(|other| hit.rect.intersects(other.rect))
                    .count()
            })
            .sum();
        assert_eq!(count_overlaps(&hits), expected);
        let coincident = vec![hits[0].clone(); 10_000];
        assert_eq!(count_overlaps(&coincident), 10_000 * 9_999 / 2);
    }
}
