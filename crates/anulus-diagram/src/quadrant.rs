//! Mermaid `quadrantChart` 图的抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unquote;
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, quoted, statement, strip_keyword,
    subslice_offset,
};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct QuadrantPoint {
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub radius: Option<f64>,
    pub color: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuadrantDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub x_axis_left: Option<String>,
    pub x_axis_right: Option<String>,
    pub y_axis_bottom: Option<String>,
    pub y_axis_top: Option<String>,
    /// 按 Mermaid 规范编号：`quadrants[0]` = quadrant-1（右上），`[1]` = quadrant-2（左上），
    /// `[2]` = quadrant-3（左下），`[3]` = quadrant-4（右下）。
    pub quadrants: [Option<String>; 4],
    pub points: Vec<QuadrantPoint>,
    pub source_range: Range<usize>,
}

impl QuadrantDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for point in &mut self.points {
            point.source_range = map(point.source_range.clone());
        }
    }
}

pub(crate) fn is_quadrant_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("quadrantChart")
}

pub(crate) fn parse(source: &str) -> Result<QuadrantDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut x_axis_left: Option<String> = None;
    let mut x_axis_right: Option<String> = None;
    let mut y_axis_bottom: Option<String> = None;
    let mut y_axis_top: Option<String> = None;
    let mut quadrants: [Option<String>; 4] = [None, None, None, None];
    let mut points: Vec<QuadrantPoint> = Vec::new();
    let mut in_acc_descr = false;

    for raw in lines(source) {
        let line = statement(raw, &mut directive);
        if line.text.is_empty() {
            continue;
        }
        if in_acc_descr {
            if line.text.contains('}') {
                in_acc_descr = false;
            }
            continue;
        }

        if header_range.is_none() {
            let Some(rest) = strip_keyword(line.text, "quadrantChart") else {
                return Err(line.error("expected_quadrant_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_quadrant_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let t = rest.trim();
            if t.is_empty() {
                return Err(line.error("empty_quadrant_title"));
            }
            title = Some(unquote(t));
            let offset = subslice_offset(source, t);
            title_range = Some(offset..offset + t.len());
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "x-axis") {
            let (left, right) = parse_axis(rest, line)?;
            x_axis_left = left;
            x_axis_right = right;
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "y-axis") {
            let (bottom, top) = parse_axis(rest, line)?;
            y_axis_bottom = bottom;
            y_axis_top = top;
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "quadrant-1") {
            quadrants[0] = non_empty_unquote(rest);
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "quadrant-2") {
            quadrants[1] = non_empty_unquote(rest);
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "quadrant-3") {
            quadrants[2] = non_empty_unquote(rest);
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "quadrant-4") {
            quadrants[3] = non_empty_unquote(rest);
            continue;
        }
        if strip_keyword(line.text, "classDef").is_some()
            || is_acc_directive(line.text, &mut in_acc_descr)
        {
            continue;
        }

        points.push(parse_point(line)?);
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_quadrant_header"));
    };
    if points.is_empty() {
        return Err(syntax(header_range, "empty_quadrant"));
    }
    let end = points
        .last()
        .map_or(header_range.end, |p| p.source_range.end);
    Ok(QuadrantDiagram {
        title,
        title_range,
        x_axis_left,
        x_axis_right,
        y_axis_bottom,
        y_axis_top,
        quadrants,
        points,
        source_range: header_range.start..end,
    })
}

fn parse_axis(
    rest: &str,
    line: Line<'_>,
) -> Result<(Option<String>, Option<String>), DiagramError> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(line.error("empty_axis_label"));
    }
    if let Some(arrow) = outside_quotes(trimmed, "-->") {
        let left = non_empty_unquote(&trimmed[..arrow]);
        let right = non_empty_unquote(&trimmed[arrow + 3..]);
        if left.is_none() && right.is_none() {
            return Err(line.error("empty_axis_label"));
        }
        Ok((left, right))
    } else {
        Ok((Some(unquote(trimmed)), None))
    }
}

fn parse_point(line: Line<'_>) -> Result<QuadrantPoint, DiagramError> {
    let text = line.text;
    let (label, after_label) = if text.starts_with('"') {
        let mut cursor = 0;
        let Some((inner, next)) = quoted(text, &mut cursor) else {
            return Err(line.error("unclosed_quadrant_point_label"));
        };
        let name = unquote(&text[inner]);
        (name, &text[next..])
    } else {
        let Some(colon) = find_point_colon(text) else {
            return Err(line.error("missing_quadrant_colon"));
        };
        let head = strip_class_suffix(text[..colon].trim());
        (head.to_owned(), &text[colon..])
    };

    if label.trim().is_empty() {
        return Err(line.error("empty_quadrant_point_label"));
    }

    let after_class = strip_leading_class_suffix(after_label.trim_start()).trim_start();
    let Some(after_colon) = after_class.strip_prefix(':') else {
        return Err(line.error("missing_quadrant_colon"));
    };
    let coords_and_tail = after_colon.trim_start();
    let Some(after_open) = coords_and_tail.strip_prefix('[') else {
        return Err(line.error("missing_quadrant_coords"));
    };
    let Some(close) = after_open.find(']') else {
        return Err(line.error("unclosed_quadrant_coords"));
    };
    let coords_str = &after_open[..close];
    let parts: Vec<&str> = coords_str.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        return Err(line.error("invalid_quadrant_coords"));
    }
    let x: f64 = parts[0]
        .parse()
        .map_err(|_| line.error("invalid_quadrant_x"))?;
    let y: f64 = parts[1]
        .parse()
        .map_err(|_| line.error("invalid_quadrant_y"))?;
    if !x.is_finite() || !y.is_finite() || !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
        return Err(line.error("quadrant_coord_out_of_range"));
    }

    let tail = after_open[close + 1..].trim();
    let (radius, color) = parse_point_modifiers(tail);

    Ok(QuadrantPoint {
        label,
        x,
        y,
        radius,
        color,
        source_range: line.range(),
    })
}

fn find_point_colon(text: &str) -> Option<usize> {
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(':') {
        let at = cursor + rel;
        if text[at..].starts_with(":::") {
            cursor = at + 3;
            continue;
        }
        return Some(at);
    }
    None
}

fn strip_class_suffix(head: &str) -> &str {
    match head.find(":::") {
        Some(idx) => head[..idx].trim_end(),
        None => head,
    }
}

fn strip_leading_class_suffix(tail: &str) -> &str {
    if let Some(after) = tail.strip_prefix(":::") {
        let end = after
            .find(|c: char| c.is_whitespace() || c == ':')
            .unwrap_or(after.len());
        &after[end..]
    } else {
        tail
    }
}

/// 宽容解析点尾部修饰符，例如 `radius: 10, color: #ff0000, stroke-color: #333, stroke-width: 2px`。
fn parse_point_modifiers(tail: &str) -> (Option<f64>, Option<String>) {
    let mut radius = None;
    let mut color = None;
    if tail.is_empty() {
        return (radius, color);
    }
    for item in crate::syntax::split_style_items(tail) {
        let item = item.trim();
        let Some((key, value)) = item.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "radius" => {
                if let Ok(r) = value.trim_end_matches("px").trim().parse::<f64>()
                    && r.is_finite()
                    && r > 0.0
                {
                    radius = Some(r);
                }
            }
            "color" if !value.is_empty() => {
                color = Some(value.to_owned());
            }
            _ => {}
        }
    }
    (radius, color)
}

fn non_empty_unquote(raw: &str) -> Option<String> {
    let text = unquote(raw);
    (!text.trim().is_empty()).then_some(text)
}
