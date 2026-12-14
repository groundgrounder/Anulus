//! Mermaid `timeline` 图的抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineEvent {
    pub text: String,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelinePeriod {
    pub label: String,
    pub events: Vec<TimelineEvent>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineSection {
    pub title: Option<String>,
    pub source_range: Option<Range<usize>>,
    pub periods: Vec<TimelinePeriod>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub sections: Vec<TimelineSection>,
    pub source_range: Range<usize>,
}

impl TimelineDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for section in &mut self.sections {
            section.source_range = section.source_range.take().map(map);
            for period in &mut section.periods {
                period.source_range = map(period.source_range.clone());
                for event in &mut period.events {
                    event.source_range = map(event.source_range.clone());
                }
            }
        }
    }
}

pub(crate) fn is_timeline_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("timeline")
}

pub(crate) fn parse(source: &str) -> Result<TimelineDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut sections: Vec<TimelineSection> = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "timeline") else {
                return Err(line.error("expected_timeline_header"));
            };
            header_range = Some(line.range());
            let tail = rest.trim();
            if !tail.is_empty() {
                if let Some(inline_title) = strip_keyword(tail, "title") {
                    let t = inline_title.trim();
                    if t.is_empty() {
                        return Err(line.error("empty_timeline_title"));
                    }
                    title = Some(t.to_owned());
                    let offset = subslice_offset(source, t);
                    title_range = Some(offset..offset + t.len());
                } else {
                    return Err(line.error("invalid_timeline_header"));
                }
            }
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let t = rest.trim();
            if t.is_empty() {
                return Err(line.error("empty_timeline_title"));
            }
            title = Some(t.to_owned());
            let offset = subslice_offset(source, t);
            title_range = Some(offset..offset + t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "section") {
            let name = rest.trim();
            if name.is_empty() {
                return Err(line.error("empty_timeline_section"));
            }
            sections.push(TimelineSection {
                title: Some(name.to_owned()),
                source_range: Some(line.range()),
                periods: Vec::new(),
            });
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(after_colon) = line.text.strip_prefix(':') {
            let Some(period) = sections.last_mut().and_then(|s| s.periods.last_mut()) else {
                return Err(line.error("orphan_timeline_event"));
            };
            let events = split_events(after_colon, line, source)?;
            if events.is_empty() {
                return Err(line.error("empty_timeline_event"));
            }
            period.events.extend(events);
            continue;
        }

        if sections.is_empty() {
            sections.push(TimelineSection {
                title: None,
                source_range: None,
                periods: Vec::new(),
            });
        }
        let period = parse_period_line(line, source)?;
        sections.last_mut().unwrap().periods.push(period);
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_timeline_header"));
    };

    // 剔除完全不含时期的空分组（仅在全图有内容时允许，否则报错）。
    sections.retain(|s| !s.periods.is_empty());
    if sections.is_empty() {
        return Err(syntax(header_range, "empty_timeline"));
    }

    let end = sections
        .last()
        .and_then(|s| s.periods.last())
        .map(|p| {
            p.events
                .last()
                .map_or(p.source_range.end, |e| e.source_range.end)
        })
        .unwrap_or(header_range.end);

    Ok(TimelineDiagram {
        title,
        title_range,
        sections,
        source_range: header_range.start..end,
    })
}

fn parse_period_line(line: Line<'_>, source: &str) -> Result<TimelinePeriod, DiagramError> {
    let parts = split_colon_parts(line.text);
    let label_raw = parts[0].trim();
    if label_raw.is_empty() {
        return Err(line.error("empty_timeline_period"));
    }
    let label_start = subslice_offset(source, label_raw);
    let mut events = Vec::new();
    for part in parts.into_iter().skip(1) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let start = subslice_offset(source, trimmed);
        events.push(TimelineEvent {
            text: normalize_breaks(trimmed),
            source_range: start..start + trimmed.len(),
        });
    }
    Ok(TimelinePeriod {
        label: normalize_breaks(label_raw),
        events,
        source_range: label_start..label_start + label_raw.len(),
    })
}

fn split_events(
    after_first_colon: &str,
    _line: Line<'_>,
    source: &str,
) -> Result<Vec<TimelineEvent>, DiagramError> {
    let mut events = Vec::new();
    for part in split_colon_parts(after_first_colon) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let start = subslice_offset(source, trimmed);
        events.push(TimelineEvent {
            text: normalize_breaks(trimmed),
            source_range: start..start + trimmed.len(),
        });
    }
    Ok(events)
}

/// 按事件分隔符 `:` 切分，保护引号内冒号、URL `://` 以及时间 `HH:mm`。
fn split_colon_parts(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let bytes = text.as_bytes();
    for (idx, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if quoted {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        if ch == '"' {
            quoted = true;
            continue;
        }
        if ch == ':' {
            let is_url = text[idx..].starts_with("://");
            let is_clock = idx > 0
                && idx + 1 < bytes.len()
                && bytes[idx - 1].is_ascii_digit()
                && bytes[idx + 1].is_ascii_digit();
            if !is_url && !is_clock {
                parts.push(&text[start..idx]);
                start = idx + 1;
            }
        }
    }
    parts.push(&text[start..]);
    parts
}

/// 将 `<br>` / `<br/>` / `<br />` 统一转换为 `\n`，方便排版按显式换行拆分。
pub(crate) fn normalize_breaks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let lower = raw.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find('<') {
        let at = cursor + rel;
        let Some(end_rel) = lower[at..].find('>') else {
            break;
        };
        let end = at + end_rel;
        let tag = lower[at + 1..end].replace([' ', '\t'], "");
        if tag == "br" || tag == "br/" {
            out.push_str(raw[cursor..at].trim_end());
            out.push('\n');
            cursor = end + 1;
            while raw[cursor..].starts_with(' ') || raw[cursor..].starts_with('\t') {
                cursor += 1;
            }
        } else {
            out.push_str(&raw[cursor..end + 1]);
            cursor = end + 1;
        }
    }
    out.push_str(&raw[cursor..]);
    out.trim().to_owned()
}
