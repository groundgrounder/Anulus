//! Mermaid `radar-beta`（兼容 `radar`，多维雷达图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub(crate) const MAX_RADAR_MAGNITUDE: f64 = 1e150;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RadarGraticule {
    #[default]
    Polygon,
    Circle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadarAxis {
    pub id: String,
    pub label: String,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RadarCurve {
    pub id: String,
    pub label: String,
    pub values: Vec<f64>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RadarDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub axes: Vec<RadarAxis>,
    pub curves: Vec<RadarCurve>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub ticks: Option<usize>,
    pub show_legend: bool,
    pub graticule: RadarGraticule,
    pub source_range: Range<usize>,
}

impl RadarDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for axis in &mut self.axes {
            axis.source_range = map(axis.source_range.clone());
        }
        for curve in &mut self.curves {
            curve.source_range = map(curve.source_range.clone());
        }
    }
}

pub(crate) fn is_radar_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("radar-beta" | "radar")
    )
}

enum RawCurveValues {
    Positional(Vec<f64>),
    Keyed(Vec<(String, f64)>),
}

struct RawCurve {
    id: String,
    label: String,
    values: RawCurveValues,
    source_range: Range<usize>,
}

pub(crate) fn parse(source: &str) -> Result<RadarDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut axes: Vec<RadarAxis> = Vec::new();
    let mut axis_ids: HashSet<String> = HashSet::new();
    let mut raw_curves: Vec<RawCurve> = Vec::new();
    let mut min_val: Option<(f64, Range<usize>)> = None;
    let mut max_val: Option<(f64, Range<usize>)> = None;
    let mut ticks: Option<usize> = None;
    let mut show_legend = true;
    let mut graticule = RadarGraticule::Polygon;
    let mut in_acc_descr = false;
    let mut last_end = 0usize;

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
            let Some(rest) = strip_keyword(line.text, "radar-beta")
                .or_else(|| strip_keyword(line.text, "radar"))
            else {
                return Err(line.error("expected_radar_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_radar_header"));
            }
            header_range = Some(line.range());
            last_end = line.range().end;
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        last_end = last_end.max(line.range().end);

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_radar_title"));
            }
            let parsed = unquote_text(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_radar_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "axis") {
            let parsed_axes = parse_axes(rest.trim(), source, line)?;
            for axis in parsed_axes {
                if !axis_ids.insert(axis.id.clone()) {
                    return Err(syntax(axis.source_range, "duplicate_radar_axis"));
                }
                axes.push(axis);
            }
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "curve") {
            let parsed = parse_curves(rest.trim(), source, line)?;
            raw_curves.extend(parsed);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "min") {
            let v = parse_finite_number(rest.trim(), line, "invalid_radar_min")?;
            min_val = Some((v, line.range()));
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "max") {
            let v = parse_finite_number(rest.trim(), line, "invalid_radar_max")?;
            max_val = Some((v, line.range()));
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "ticks") {
            let n: usize = rest
                .trim()
                .parse()
                .map_err(|_| line.error("invalid_radar_ticks"))?;
            if n == 0 || n > 20 {
                return Err(line.error("invalid_radar_ticks"));
            }
            ticks = Some(n);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "showLegend") {
            match rest.trim().to_ascii_lowercase().as_str() {
                "true" => show_legend = true,
                "false" => show_legend = false,
                _ => return Err(line.error("invalid_radar_show_legend")),
            }
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "graticule") {
            match rest.trim().to_ascii_lowercase().as_str() {
                "polygon" => graticule = RadarGraticule::Polygon,
                "circle" => graticule = RadarGraticule::Circle,
                _ => return Err(line.error("invalid_radar_graticule")),
            }
            continue;
        }

        return Err(line.error("invalid_radar_statement"));
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_radar_header"));
    };
    if axes.len() < 3 {
        return Err(syntax(header_range, "too_few_radar_axes"));
    }
    if raw_curves.is_empty() {
        return Err(syntax(header_range, "empty_radar_curves"));
    }

    if let (Some((min_v, _)), Some((max_v, max_range))) = (&min_val, &max_val)
        && min_v >= max_v
    {
        return Err(syntax(max_range.clone(), "invalid_radar_range"));
    }

    let axis_index: HashMap<&str, usize> = axes
        .iter()
        .enumerate()
        .map(|(i, axis)| (axis.id.as_str(), i))
        .collect();

    let mut curves = Vec::with_capacity(raw_curves.len());
    for raw_curve in raw_curves {
        let values = match raw_curve.values {
            RawCurveValues::Positional(vals) => {
                if vals.len() != axes.len() {
                    return Err(syntax(
                        raw_curve.source_range,
                        "radar_curve_length_mismatch",
                    ));
                }
                vals
            }
            RawCurveValues::Keyed(entries) => {
                let mut mapped = vec![None; axes.len()];
                for (key, val) in entries {
                    let Some(&idx) = axis_index.get(key.as_str()) else {
                        return Err(syntax(raw_curve.source_range, "unknown_radar_axis"));
                    };
                    if mapped[idx].is_some() {
                        return Err(syntax(raw_curve.source_range, "duplicate_radar_curve_axis"));
                    }
                    mapped[idx] = Some(val);
                }
                let mut resolved = Vec::with_capacity(axes.len());
                for item in mapped {
                    let Some(v) = item else {
                        return Err(syntax(raw_curve.source_range, "radar_curve_axis_mismatch"));
                    };
                    resolved.push(v);
                }
                resolved
            }
        };
        curves.push(RadarCurve {
            id: raw_curve.id,
            label: raw_curve.label,
            values,
            source_range: raw_curve.source_range,
        });
    }

    Ok(RadarDiagram {
        title,
        title_range,
        axes,
        curves,
        min: min_val.map(|(v, _)| v),
        max: max_val.map(|(v, _)| v),
        ticks,
        show_legend,
        graticule,
        source_range: header_range.start..last_end.max(header_range.end),
    })
}

fn parse_axes(text: &str, source: &str, line: Line<'_>) -> Result<Vec<RadarAxis>, DiagramError> {
    if text.is_empty() {
        return Err(line.error("empty_radar_axis"));
    }
    let parts = split_top_level(text, ',', line)?;
    let mut axes = Vec::with_capacity(parts.len());
    for raw_part in parts {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(line.error("empty_radar_axis"));
        }
        let offset = subslice_offset(source, part);
        let range = offset..offset + part.len();
        let (id, label) = parse_id_and_optional_label(part, line)?;
        axes.push(RadarAxis {
            id,
            label,
            source_range: range,
        });
    }
    Ok(axes)
}

fn parse_curves(text: &str, source: &str, line: Line<'_>) -> Result<Vec<RawCurve>, DiagramError> {
    if text.is_empty() {
        return Err(line.error("empty_radar_curve"));
    }
    let parts = split_top_level(text, ',', line)?;
    let mut curves = Vec::with_capacity(parts.len());
    for raw_part in parts {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(line.error("empty_radar_curve"));
        }
        let offset = subslice_offset(source, part);
        let range = offset..offset + part.len();
        let Some(open_brace) = find_top_level(part, '{') else {
            return Err(line.error("missing_radar_curve_values"));
        };
        let Some(after_open) = part[open_brace..].strip_prefix('{') else {
            return Err(line.error("missing_radar_curve_values"));
        };
        let Some(inner) = after_open.strip_suffix('}') else {
            return Err(line.error("unclosed_radar_curve"));
        };
        let head = part[..open_brace].trim();
        if head.is_empty() {
            return Err(line.error("missing_radar_curve_id"));
        }
        let (id, label) = parse_id_and_optional_label(head, line)?;
        let values = parse_curve_values(inner.trim(), line)?;
        curves.push(RawCurve {
            id,
            label,
            values,
            source_range: range,
        });
    }
    Ok(curves)
}

fn parse_curve_values(inner: &str, line: Line<'_>) -> Result<RawCurveValues, DiagramError> {
    if inner.is_empty() {
        return Err(line.error("empty_radar_curve_values"));
    }
    let items = split_top_level(inner, ',', line)?;
    let mut saw_keyed = false;
    let mut saw_positional = false;
    let mut positional = Vec::new();
    let mut keyed = Vec::new();

    for raw_item in items {
        let item = raw_item.trim();
        if item.is_empty() {
            return Err(line.error("empty_radar_curve_value"));
        }
        if let Some(colon) = find_top_level(item, ':') {
            saw_keyed = true;
            let key = item[..colon].trim();
            if key.is_empty() {
                return Err(line.error("empty_radar_curve_key"));
            }
            let val_str = item[colon + 1..].trim();
            let val = parse_finite_number(val_str, line, "invalid_radar_curve_value")?;
            keyed.push((key.to_owned(), val));
        } else {
            saw_positional = true;
            let val = parse_finite_number(item, line, "invalid_radar_curve_value")?;
            positional.push(val);
        }
    }

    if saw_keyed && saw_positional {
        return Err(line.error("mixed_radar_curve_entries"));
    }
    if saw_keyed {
        Ok(RawCurveValues::Keyed(keyed))
    } else {
        Ok(RawCurveValues::Positional(positional))
    }
}

fn parse_id_and_optional_label(
    text: &str,
    line: Line<'_>,
) -> Result<(String, String), DiagramError> {
    if let Some(open) = find_top_level(text, '[') {
        let id = text[..open].trim();
        if id.is_empty() {
            return Err(line.error("missing_radar_id"));
        }
        let rest = &text[open..];
        let Some(inner) = rest.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
            return Err(line.error("unclosed_radar_bracket"));
        };
        let label = unquote_text(inner.trim(), line)?;
        if label.is_empty() {
            return Err(line.error("empty_radar_label"));
        }
        Ok((id.to_owned(), label))
    } else {
        if text.contains(']') || text.contains('[') {
            return Err(line.error("unclosed_radar_bracket"));
        }
        let id = unquote_text(text.trim(), line)?;
        if id.is_empty() {
            return Err(line.error("missing_radar_id"));
        }
        Ok((id.clone(), id))
    }
}

fn split_top_level<'a>(
    text: &'a str,
    sep: char,
    line: Line<'_>,
) -> Result<Vec<&'a str>, DiagramError> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;

    for (idx, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => bracket_depth += 1,
            ']' => {
                if bracket_depth == 0 {
                    return Err(line.error("unmatched_radar_bracket"));
                }
                bracket_depth -= 1;
            }
            '{' => brace_depth += 1,
            '}' => {
                if brace_depth == 0 {
                    return Err(line.error("unmatched_radar_brace"));
                }
                brace_depth -= 1;
            }
            c if c == sep && bracket_depth == 0 && brace_depth == 0 => {
                parts.push(&text[start..idx]);
                start = idx + c.len_utf8();
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err(line.error("unclosed_radar_quote"));
    }
    if bracket_depth > 0 {
        return Err(line.error("unclosed_radar_bracket"));
    }
    if brace_depth > 0 {
        return Err(line.error("unclosed_radar_curve"));
    }
    parts.push(&text[start..]);
    Ok(parts)
}

fn find_top_level(text: &str, needle: char) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    for (idx, ch) in text.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == needle && bracket_depth == 0 && brace_depth == 0 {
            return Some(idx);
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

fn parse_finite_number(raw: &str, line: Line<'_>, err_kind: &str) -> Result<f64, DiagramError> {
    let v: f64 = raw.parse().map_err(|_| line.error(err_kind))?;
    if !v.is_finite() || v.abs() > MAX_RADAR_MAGNITUDE {
        return Err(line.error(err_kind));
    }
    Ok(v)
}

fn unquote_text(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_radar_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_radar_quote"));
        };
        return Ok(inner.replace("\\'", "'").trim().to_owned());
    }
    Ok(unescape(trimmed))
}
