//! 场景几何、标签排布与可见性统计。

use super::*;

pub(super) fn scene_content_bounds(scene: &Scene) -> Option<Rect> {
    let mut bounds = None::<Rect>;
    let mut include = |rect: Rect| {
        bounds = Some(match bounds {
            None => rect,
            Some(current) => {
                let x = current.x.min(rect.x);
                let y = current.y.min(rect.y);
                let right = (current.x + current.width).max(rect.x + rect.width);
                let bottom = (current.y + current.height).max(rect.y + rect.height);
                Rect {
                    x,
                    y,
                    width: right - x,
                    height: bottom - y,
                }
            }
        });
    };
    for hit in &scene.hit_regions {
        include(hit.rect);
    }
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { .. } => {}
            Primitive::GraphShape { rect, .. } | Primitive::LabelBackground { rect, .. } => {
                include(*rect)
            }
            Primitive::GraphPath { points, .. } => {
                for point in points {
                    include(Rect {
                        x: point.x,
                        y: point.y,
                        width: 0.0,
                        height: 0.0,
                    });
                }
            }
            Primitive::Text(span) => include(Rect {
                x: span.baseline.x,
                y: span.baseline.y - span.font_size,
                width: span.width,
                height: span.font_size,
            }),
            Primitive::Line { from, to, .. } => include(Rect {
                x: from.x.min(to.x),
                y: from.y.min(to.y),
                width: (from.x - to.x).abs(),
                height: (from.y - to.y).abs(),
            }),
        }
    }
    bounds
}

pub(super) fn container_title_lines(
    title: &str,
    width: f64,
    fonts: &mut dyn FontMetrics,
) -> Vec<(String, crate::Measurement)> {
    wrap_label(title, width, EDGE_LABEL_SIZE, 600, fonts)
        .into_iter()
        .filter_map(|line| {
            let line = line.trim_end();
            (!line.is_empty())
                .then(|| (line.to_string(), fonts.measure(line, EDGE_LABEL_SIZE, 600)))
        })
        .collect()
}

pub(super) fn container_title_height(lines: &[(String, crate::Measurement)]) -> f64 {
    (lines.len().max(1) as f64 * 18.0 + 6.0).max(CONTAINER_TITLE_GAP)
}

pub(crate) const MAX_DASHARRAY_LEN: usize = 16;
const MIN_DASH_PERIOD: f64 = 2.0;
const MAX_DASH_SEGMENTS: usize = 2048;
const DASH_EPS: f64 = 0.001;

/// 规范化虚线样式：限制数组长度与最小有效周期，过滤退化全零或无间隔样式。
pub(crate) fn normalize_dasharray(pattern: &[f64]) -> Option<Vec<f64>> {
    if pattern.is_empty() || pattern.len() > MAX_DASHARRAY_LEN {
        return None;
    }
    if pattern
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
    {
        return None;
    }
    let mut normalized = pattern.to_vec();
    if normalized.len() % 2 == 1 {
        normalized.extend_from_within(..);
    }
    let period: f64 = normalized.iter().sum();
    if !period.is_finite() || period < MIN_DASH_PERIOD {
        return None;
    }
    let has_dash = normalized.iter().step_by(2).any(|&value| value > DASH_EPS);
    let has_gap = normalized
        .iter()
        .skip(1)
        .step_by(2)
        .any(|&value| value > DASH_EPS);
    if !has_dash || !has_gap {
        return None;
    }
    Some(normalized)
}

pub(super) fn push_dashed_outline(
    primitives: &mut Vec<Primitive>,
    shape: Shape,
    rect: Rect,
    color: Color,
    width: f64,
    pattern: &[f64],
) {
    let Some(mut pattern) = normalize_dasharray(pattern) else {
        return;
    };
    let points = crate::shape::outline(shape, rect);
    if points.len() < 2 {
        return;
    }
    let total_perimeter: f64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| (b.x - a.x).hypot(b.y - a.y))
        .filter(|len| len.is_finite() && *len >= DASH_EPS)
        .sum();
    if !total_perimeter.is_finite() || total_perimeter < DASH_EPS {
        return;
    }
    let period: f64 = pattern.iter().sum();
    let visible_per_period = pattern
        .iter()
        .step_by(2)
        .filter(|&&value| value > DASH_EPS)
        .count()
        .max(1);
    let estimated_segments = (total_perimeter / period) * visible_per_period as f64;
    if estimated_segments > (MAX_DASH_SEGMENTS as f64) * 0.9 {
        let scale = (estimated_segments / ((MAX_DASH_SEGMENTS as f64) * 0.85)).max(1.0);
        for value in &mut pattern {
            *value *= scale;
        }
    }

    let advance_non_zero =
        |pattern: &[f64], index: &mut usize, visible: &mut bool| -> Option<f64> {
            for _ in 0..pattern.len() {
                let value = pattern[*index];
                if value > DASH_EPS {
                    return Some(value);
                }
                *index = (*index + 1) % pattern.len();
                *visible = !*visible;
            }
            None
        };

    let mut pattern_index = 0usize;
    let mut visible = true;
    let Some(mut remaining) = advance_non_zero(&pattern, &mut pattern_index, &mut visible) else {
        return;
    };
    let mut emitted = 0usize;
    let mut iterations = 0usize;
    let max_iterations = MAX_DASH_SEGMENTS * 8;

    for (a, b) in points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
    {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let length = dx.hypot(dy);
        if !length.is_finite() || length < DASH_EPS {
            continue;
        }
        let mut offset = 0.0;
        while offset < length - DASH_EPS {
            if emitted >= MAX_DASH_SEGMENTS || iterations >= max_iterations {
                return;
            }
            iterations += 1;
            let step = remaining.min(length - offset);
            if visible && step > DASH_EPS {
                let start = offset / length;
                let end = (offset + step) / length;
                primitives.push(Primitive::Line {
                    from: Point {
                        x: a.x + dx * start,
                        y: a.y + dy * start,
                    },
                    to: Point {
                        x: a.x + dx * end,
                        y: a.y + dy * end,
                    },
                    width,
                    color,
                });
                emitted += 1;
            }
            offset += step;
            remaining -= step;
            if remaining <= DASH_EPS {
                pattern_index = (pattern_index + 1) % pattern.len();
                visible = !visible;
                let Some(next) = advance_non_zero(&pattern, &mut pattern_index, &mut visible)
                else {
                    return;
                };
                remaining = next;
            }
        }
    }
}

pub(super) fn translated_primitive(primitive: &Primitive, dx: f64, dy: f64) -> Primitive {
    match primitive {
        Primitive::RoundedRect {
            rect,
            radius,
            color,
        } => Primitive::RoundedRect {
            rect: translated_rect(*rect, dx, dy),
            radius: *radius,
            color: *color,
        },
        Primitive::Line {
            from,
            to,
            width,
            color,
        } => Primitive::Line {
            from: Point {
                x: from.x + dx,
                y: from.y + dy,
            },
            to: Point {
                x: to.x + dx,
                y: to.y + dy,
            },
            width: *width,
            color: *color,
        },
        Primitive::GraphPath {
            edge_id,
            corner_radius,
            points,
            source_range,
            label_range,
            line,
            start,
            end,
            color,
            width,
        } => Primitive::GraphPath {
            edge_id: *edge_id,
            corner_radius: *corner_radius,
            points: points
                .iter()
                .map(|point| Point {
                    x: point.x + dx,
                    y: point.y + dy,
                })
                .collect(),
            source_range: source_range.clone(),
            label_range: label_range.clone(),
            line: *line,
            start: *start,
            end: *end,
            color: *color,
            width: *width,
        },
        Primitive::GraphShape {
            rect,
            shape,
            outline,
            details,
            fill,
            stroke,
            stroke_width,
        } => Primitive::GraphShape {
            rect: translated_rect(*rect, dx, dy),
            shape: *shape,
            outline: outline
                .iter()
                .map(|point| Point {
                    x: point.x + dx,
                    y: point.y + dy,
                })
                .collect(),
            details: details
                .iter()
                .map(|detail| {
                    detail
                        .iter()
                        .map(|point| Point {
                            x: point.x + dx,
                            y: point.y + dy,
                        })
                        .collect()
                })
                .collect(),
            fill: *fill,
            stroke: *stroke,
            stroke_width: *stroke_width,
        },
        Primitive::LabelBackground {
            edge_id,
            rect,
            color,
        } => Primitive::LabelBackground {
            edge_id: *edge_id,
            rect: translated_rect(*rect, dx, dy),
            color: *color,
        },
        Primitive::Text(span) => Primitive::Text(TextSpan {
            text: span.text.clone(),
            baseline: Point {
                x: span.baseline.x + dx,
                y: span.baseline.y + dy,
            },
            width: span.width,
            font_size: span.font_size,
            font_weight: span.font_weight,
            font_family: span.font_family.clone(),
            color: span.color,
        }),
    }
}

pub(super) fn translated_rect(rect: Rect, dx: f64, dy: f64) -> Rect {
    Rect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    }
}

pub(super) fn wrap_label(
    text: &str,
    limit: f64,
    size: f64,
    weight: u16,
    fonts: &mut dyn FontMetrics,
) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut lines = Vec::new();
    let mut current = String::new();
    for grapheme in text.graphemes(true) {
        let candidate = format!("{current}{grapheme}");
        if !current.is_empty() && fonts.measure(&candidate, size, weight).width > limit {
            lines.push(std::mem::take(&mut current));
        }
        current.push_str(grapheme);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

pub(super) fn count_node_overlaps(nodes: &[BoxedNode]) -> usize {
    let mut overlaps = 0;
    for i in 0..nodes.len() {
        for j in i + 1..nodes.len() {
            if nodes[i].rect.intersects(nodes[j].rect) {
                overlaps += 1;
            }
        }
    }
    overlaps
}

pub(super) fn count_edge_crossings(paths: &[Vec<Point>]) -> usize {
    let mut crossings = 0;
    for i in 0..paths.len() {
        for j in i + 1..paths.len() {
            for a in paths[i].windows(2) {
                for b in paths[j].windows(2) {
                    let ah = (a[0].y - a[1].y).abs() < 0.001;
                    let bh = (b[0].y - b[1].y).abs() < 0.001;
                    if ah == bh {
                        continue;
                    }
                    let (h, v) = if ah { (a, b) } else { (b, a) };
                    let x = v[0].x;
                    let y = h[0].y;
                    if x > h[0].x.min(h[1].x) + 0.001
                        && x < h[0].x.max(h[1].x) - 0.001
                        && y > v[0].y.min(v[1].y) + 0.001
                        && y < v[0].y.max(v[1].y) - 0.001
                    {
                        crossings += 1;
                    }
                }
            }
        }
    }
    crossings
}
