//! Mermaid `pie` 图的抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, quoted, statement, strip_keyword, subslice_offset,
};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct PieSlice {
    pub label: String,
    pub value: f64,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PieDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub show_data: bool,
    pub slices: Vec<PieSlice>,
    pub source_range: Range<usize>,
}

impl PieDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for slice in &mut self.slices {
            slice.source_range = map(slice.source_range.clone());
        }
    }
}

pub(crate) fn is_pie_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("pie")
}

pub(crate) fn parse(source: &str) -> Result<PieDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut show_data = false;
    let mut slices = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "pie") else {
                return Err(line.error("expected_pie_header"));
            };
            header_range = Some(line.range());
            let mut tail = rest.trim_start();
            if let Some(after_show) = strip_keyword(tail, "showData") {
                show_data = true;
                tail = after_show.trim_start();
            }
            if !tail.is_empty() {
                if let Some(inline_title) = strip_keyword(tail, "title") {
                    let t = inline_title.trim();
                    if t.is_empty() {
                        return Err(line.error("empty_pie_title"));
                    }
                    title = Some(t.to_owned());
                    let offset = subslice_offset(source, t);
                    title_range = Some(offset..offset + t.len());
                } else {
                    return Err(line.error("invalid_pie_header"));
                }
            }
            continue;
        }

        if line.text == "showData" {
            show_data = true;
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "title") {
            let t = rest.trim();
            if t.is_empty() {
                return Err(line.error("empty_pie_title"));
            }
            title = Some(t.to_owned());
            let offset = subslice_offset(source, t);
            title_range = Some(offset..offset + t.len());
            continue;
        }
        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        let slice = parse_slice(line)?;
        slices.push(slice);
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_pie_header"));
    };
    if slices.is_empty() {
        return Err(syntax(header_range, "empty_pie"));
    }
    let total: f64 = slices.iter().map(|s| s.value).sum();
    if !total.is_finite() || total <= 0.0 {
        let range = slices
            .first()
            .map(|s| s.source_range.clone())
            .unwrap_or(header_range);
        return Err(syntax(range, "pie_total_non_positive"));
    }

    let end = slices
        .last()
        .map_or(header_range.end, |s| s.source_range.end);
    Ok(PieDiagram {
        title,
        title_range,
        show_data,
        slices,
        source_range: header_range.start..end,
    })
}

fn parse_slice(line: Line<'_>) -> Result<PieSlice, DiagramError> {
    let mut cursor = 0;
    let Some((label_inner, _)) = quoted(line.text, &mut cursor) else {
        return Err(line.error("invalid_pie_slice"));
    };
    let label = unescape(&line.text[label_inner]).trim().to_owned();
    if label.trim().is_empty() {
        return Err(line.error("empty_pie_label"));
    }
    let rest = line.text[cursor..].trim_start();
    let Some(after_colon) = rest.strip_prefix(':') else {
        return Err(line.error("missing_pie_colon"));
    };
    let value_str = after_colon.trim();
    if value_str.is_empty() {
        return Err(line.error("missing_pie_value"));
    }
    let value: f64 = value_str
        .parse()
        .map_err(|_| line.error("invalid_pie_value"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(line.error("negative_pie_value"));
    }
    Ok(PieSlice {
        label,
        value,
        source_range: line.range(),
    })
}
