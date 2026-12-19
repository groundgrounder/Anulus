//! Mermaid `xychart-beta`（兼容 `xychart`）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::ops::Range;

pub(crate) const MAX_AXIS_MAGNITUDE: f64 = 1e150;

#[derive(Clone, Debug, PartialEq)]
pub enum XyXAxisKind {
    Auto,
    Categorical(Vec<String>),
    Numeric { min: f64, max: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct XyXAxis {
    pub title: Option<String>,
    pub kind: XyXAxisKind,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XyYAxis {
    pub title: Option<String>,
    pub range: Option<(f64, f64)>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XyOrientation {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XySeriesKind {
    Bar,
    Line,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XyPoint {
    pub value: f64,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XySeries {
    pub kind: XySeriesKind,
    pub label: Option<String>,
    pub points: Vec<XyPoint>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct XyChartDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub orientation: XyOrientation,
    pub x_axis: Option<XyXAxis>,
    pub y_axis: Option<XyYAxis>,
    pub series: Vec<XySeries>,
    pub source_range: Range<usize>,
}

impl XyChartDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        if let Some(x) = &mut self.x_axis {
            x.source_range = map(x.source_range.clone());
        }
        if let Some(y) = &mut self.y_axis {
            y.source_range = map(y.source_range.clone());
        }
        for s in &mut self.series {
            s.source_range = map(s.source_range.clone());
            for pt in &mut s.points {
                pt.source_range = map(pt.source_range.clone());
            }
        }
    }
}

pub(crate) fn is_xy_chart_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("xychart-beta" | "xychart")
    )
}

pub(crate) fn parse(source: &str) -> Result<XyChartDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut orientation = XyOrientation::Vertical;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut x_axis: Option<XyXAxis> = None;
    let mut y_axis: Option<XyYAxis> = None;
    let mut series: Vec<XySeries> = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "xychart-beta")
                .or_else(|| strip_keyword(line.text, "xychart"))
            else {
                return Err(line.error("expected_xychart_header"));
            };
            header_range = Some(line.range());
            let tail = rest.trim();
            if tail.is_empty() || tail.eq_ignore_ascii_case("vertical") {
                orientation = XyOrientation::Vertical;
            } else if tail.eq_ignore_ascii_case("horizontal") {
                orientation = XyOrientation::Horizontal;
            } else {
                return Err(line.error("invalid_xychart_header"));
            }
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            let parsed = unquote_text(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_xychart_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "x-axis") {
            x_axis = Some(parse_x_axis(rest.trim(), line)?);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "y-axis") {
            y_axis = Some(parse_y_axis(rest.trim(), line)?);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "bar") {
            series.push(parse_series(XySeriesKind::Bar, rest.trim(), source, line)?);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "line") {
            series.push(parse_series(XySeriesKind::Line, rest.trim(), source, line)?);
            continue;
        }

        return Err(line.error("invalid_xychart_statement"));
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_xychart_header"));
    };
    if series.is_empty() {
        return Err(syntax(header_range, "empty_xychart_series"));
    }

    // 校验数据长度一致性
    if let Some(XyXAxis {
        kind: XyXAxisKind::Categorical(ref cats),
        ..
    }) = x_axis
    {
        for s in &series {
            if s.points.len() != cats.len() {
                return Err(syntax(s.source_range.clone(), "xy_series_length_mismatch"));
            }
        }
    } else {
        let expected_len = series[0].points.len();
        for s in &series[1..] {
            if s.points.len() != expected_len {
                return Err(syntax(s.source_range.clone(), "xy_series_length_mismatch"));
            }
        }
    }

    let end = series
        .last()
        .map_or(header_range.end, |s| s.source_range.end);

    Ok(XyChartDiagram {
        title,
        title_range,
        orientation,
        x_axis,
        y_axis,
        series,
        source_range: header_range.start..end,
    })
}

fn parse_x_axis(text: &str, line: Line<'_>) -> Result<XyXAxis, DiagramError> {
    if text.is_empty() {
        return Err(line.error("empty_x_axis"));
    }
    if let Some(bracket_idx) = outside_quotes(text, "[") {
        let title_part = text[..bracket_idx].trim();
        let title = if title_part.is_empty() {
            None
        } else {
            let t = unquote_text(title_part, line)?;
            (!t.is_empty()).then_some(t)
        };
        let list_part = text[bracket_idx..].trim();
        let Some(inner) = list_part
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        else {
            return Err(line.error("unclosed_x_axis_categories"));
        };
        let cats = parse_category_list(inner, line)?;
        if cats.is_empty() {
            return Err(line.error("empty_x_axis_categories"));
        }
        return Ok(XyXAxis {
            title,
            kind: XyXAxisKind::Categorical(cats),
            source_range: line.range(),
        });
    }

    if let Some(arrow_idx) = outside_quotes(text, "-->") {
        let (title, min, max) = parse_title_and_range(text, arrow_idx, line)?;
        return Ok(XyXAxis {
            title,
            kind: XyXAxisKind::Numeric { min, max },
            source_range: line.range(),
        });
    }

    let title = unquote_text(text, line)?;
    Ok(XyXAxis {
        title: (!title.is_empty()).then_some(title),
        kind: XyXAxisKind::Auto,
        source_range: line.range(),
    })
}

fn parse_y_axis(text: &str, line: Line<'_>) -> Result<XyYAxis, DiagramError> {
    if text.is_empty() {
        return Err(line.error("empty_y_axis"));
    }
    if let Some(arrow_idx) = outside_quotes(text, "-->") {
        let (title, min, max) = parse_title_and_range(text, arrow_idx, line)?;
        return Ok(XyYAxis {
            title,
            range: Some((min, max)),
            source_range: line.range(),
        });
    }
    let title = unquote_text(text, line)?;
    Ok(XyYAxis {
        title: (!title.is_empty()).then_some(title),
        range: None,
        source_range: line.range(),
    })
}

fn parse_title_and_range(
    text: &str,
    arrow_idx: usize,
    line: Line<'_>,
) -> Result<(Option<String>, f64, f64), DiagramError> {
    let left = text[..arrow_idx].trim();
    let right = text[arrow_idx + 3..].trim();
    let max: f64 = right
        .parse()
        .map_err(|_| line.error("invalid_axis_range_max"))?;
    if max.abs() > MAX_AXIS_MAGNITUDE || !max.is_finite() {
        return Err(line.error("invalid_axis_range_max"));
    }

    // 左侧最后一个空白分隔词为 min，其余前置文本为可选轴标题
    let (title_part, min_str) = match left.rfind(char::is_whitespace) {
        Some(idx) => (left[..idx].trim(), left[idx..].trim()),
        None => ("", left),
    };
    let min: f64 = min_str
        .parse()
        .map_err(|_| line.error("invalid_axis_range_min"))?;
    if min.abs() > MAX_AXIS_MAGNITUDE || !min.is_finite() || min >= max {
        return Err(line.error("invalid_axis_range_order"));
    }
    let title = if title_part.is_empty() {
        None
    } else {
        let t = unquote_text(title_part, line)?;
        (!t.is_empty()).then_some(t)
    };
    Ok((title, min, max))
}

fn parse_category_list(inner: &str, line: Line<'_>) -> Result<Vec<String>, DiagramError> {
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in inner.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ',' {
            let item = unquote_text(inner[start..idx].trim(), line)?;
            if item.is_empty() {
                return Err(line.error("empty_x_axis_category"));
            }
            items.push(item);
            start = idx + 1;
        }
    }
    if quote.is_some() {
        return Err(line.error("unclosed_category_quote"));
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() || !items.is_empty() {
        let item = unquote_text(tail, line)?;
        if item.is_empty() {
            return Err(line.error("empty_x_axis_category"));
        }
        items.push(item);
    }
    Ok(items)
}

fn parse_series(
    kind: XySeriesKind,
    text: &str,
    source: &str,
    line: Line<'_>,
) -> Result<XySeries, DiagramError> {
    let Some(bracket_idx) = outside_quotes(text, "[") else {
        return Err(line.error("missing_series_array"));
    };
    let label_part = text[..bracket_idx].trim();
    let label = if label_part.is_empty() {
        None
    } else {
        let l = unquote_text(label_part, line)?;
        (!l.is_empty()).then_some(l)
    };
    let arr_part = text[bracket_idx..].trim();
    let Some(inner) = arr_part.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return Err(line.error("unclosed_series_array"));
    };
    let mut points = Vec::new();
    for raw_item in inner.split(',') {
        let trimmed = raw_item.trim();
        if trimmed.is_empty() {
            return Err(line.error("empty_series_value"));
        }
        let value: f64 = trimmed
            .parse()
            .map_err(|_| line.error("invalid_series_value"))?;
        if !value.is_finite() {
            return Err(line.error("non_finite_series_value"));
        }
        if value.abs() > MAX_AXIS_MAGNITUDE {
            return Err(line.error("series_value_out_of_range"));
        }
        let offset = subslice_offset(source, trimmed);
        points.push(XyPoint {
            value,
            source_range: offset..offset + trimmed.len(),
        });
    }
    if points.is_empty() {
        return Err(line.error("empty_series_array"));
    }
    Ok(XySeries {
        kind,
        label,
        points,
        source_range: line.range(),
    })
}

fn unquote_text(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_quote"));
        };
        return Ok(inner.trim().to_owned());
    }
    Ok(trimmed.to_owned())
}
