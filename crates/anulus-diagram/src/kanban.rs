//! Mermaid `kanban`（多列任务看板）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KanbanPriority {
    VeryHigh,
    High,
    Normal,
    Low,
    VeryLow,
}

impl KanbanPriority {
    pub const fn label(self) -> &'static str {
        match self {
            Self::VeryHigh => "Very High",
            Self::High => "High",
            Self::Normal => "Normal",
            Self::Low => "Low",
            Self::VeryLow => "Very Low",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanCard {
    pub id: String,
    pub title: String,
    pub assigned: Option<String>,
    pub ticket: Option<String>,
    pub priority: Option<KanbanPriority>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanColumn {
    pub id: String,
    pub title: String,
    pub cards: Vec<KanbanCard>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KanbanDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub columns: Vec<KanbanColumn>,
    pub source_range: Range<usize>,
}

impl KanbanDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for column in &mut self.columns {
            column.source_range = map(column.source_range.clone());
            for card in &mut column.cards {
                card.source_range = map(card.source_range.clone());
            }
        }
    }
}

pub(crate) fn is_kanban_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("kanban")
}

pub(crate) fn parse(source: &str) -> Result<KanbanDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut columns: Vec<KanbanColumn> = Vec::new();
    let mut col_indent: Option<usize> = None;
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
            let Some(rest) = strip_keyword(line.text, "kanban") else {
                return Err(line.error("expected_kanban_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_kanban_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if columns.is_empty()
            && let Some(rest) = strip_keyword(line.text, "title")
        {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_kanban_title"));
            }
            let parsed = unquote_label(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_kanban_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        let indent = indent_width(source, line.at);
        let parsed = parse_entry(line)?;

        match col_indent {
            None => {
                // 首个条目若携带任务卡片元数据（@{...}），属于无所属列的孤立任务卡。
                if parsed.has_metadata {
                    return Err(line.error("orphan_kanban_task"));
                }
                col_indent = Some(indent);
                columns.push(KanbanColumn {
                    id: parsed.id,
                    title: parsed.title,
                    cards: Vec::new(),
                    source_range: line.range(),
                });
            }
            Some(base_indent) if indent < base_indent => {
                // 出现比此前“列”更浅的缩进，说明此前的深缩进行属于孤立任务卡。
                return Err(line.error("orphan_kanban_task"));
            }
            Some(base_indent) if indent == base_indent => {
                if parsed.has_metadata {
                    return Err(line.error("orphan_kanban_task"));
                }
                columns.push(KanbanColumn {
                    id: parsed.id,
                    title: parsed.title,
                    cards: Vec::new(),
                    source_range: line.range(),
                });
            }
            Some(_) => {
                let Some(column) = columns.last_mut() else {
                    return Err(line.error("orphan_kanban_task"));
                };
                column.cards.push(KanbanCard {
                    id: parsed.id,
                    title: parsed.title,
                    assigned: parsed.assigned,
                    ticket: parsed.ticket,
                    priority: parsed.priority,
                    source_range: line.range(),
                });
            }
        }
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_kanban_header"));
    };
    if columns.is_empty() {
        return Err(syntax(header_range, "empty_kanban"));
    }

    let end = columns
        .iter()
        .flat_map(|col| {
            std::iter::once(col.source_range.end)
                .chain(col.cards.iter().map(|c| c.source_range.end))
        })
        .max()
        .unwrap_or(header_range.end);

    Ok(KanbanDiagram {
        title,
        title_range,
        columns,
        source_range: header_range.start..end,
    })
}

struct ParsedEntry {
    id: String,
    title: String,
    assigned: Option<String>,
    ticket: Option<String>,
    priority: Option<KanbanPriority>,
    has_metadata: bool,
}

fn indent_width(source: &str, at: usize) -> usize {
    let line_start = source[..at].rfind('\n').map_or(0, |i| i + 1);
    source[line_start..at]
        .chars()
        .map(|ch| if ch == '\t' { 4 } else { 1 })
        .sum()
}

fn parse_entry(line: Line<'_>) -> Result<ParsedEntry, DiagramError> {
    let text = line.text;
    let mut open_bracket: Option<usize> = None;
    let mut meta_start: Option<usize> = None;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in text.char_indices() {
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
            continue;
        }
        if ch == '[' && open_bracket.is_none() {
            open_bracket = Some(idx);
            break;
        }
        if ch == '@' && text[idx..].starts_with("@{") {
            meta_start = Some(idx);
            break;
        }
    }

    let (id, title, rest) = if let Some(b_start) = open_bracket {
        let id = text[..b_start].trim();
        if id.is_empty() {
            return Err(line.error("missing_kanban_id"));
        }
        let close = find_closing_bracket(text, b_start)
            .ok_or_else(|| line.error("unclosed_kanban_bracket"))?;
        let raw_label = text[b_start + 1..close].trim();
        let label = unquote_label(raw_label, line)?;
        if label.is_empty() {
            return Err(line.error("empty_kanban_label"));
        }
        let tail = text[close + 1..].trim();
        (id.to_owned(), normalize_breaks(&label), tail)
    } else if let Some(m_start) = meta_start {
        let id = text[..m_start].trim();
        if id.is_empty() {
            return Err(line.error("missing_kanban_id"));
        }
        (id.to_owned(), id.to_owned(), text[m_start..].trim())
    } else {
        if text.contains(']') {
            return Err(line.error("unmatched_kanban_bracket"));
        }
        if text.contains("@{") {
            return Err(line.error("unclosed_kanban_metadata"));
        }
        let id = text.trim();
        (id.to_owned(), id.to_owned(), "")
    };

    if rest.is_empty() {
        return Ok(ParsedEntry {
            id,
            title,
            assigned: None,
            ticket: None,
            priority: None,
            has_metadata: false,
        });
    }

    let Some(after_at) = rest.strip_prefix("@{") else {
        return Err(line.error("invalid_kanban_trailing_tokens"));
    };
    let close_brace =
        find_closing_brace(after_at).ok_or_else(|| line.error("unclosed_kanban_metadata"))?;
    if !after_at[close_brace + 1..].trim().is_empty() {
        return Err(line.error("invalid_kanban_trailing_tokens"));
    }
    let meta_body = after_at[..close_brace].trim();
    let meta = parse_metadata(meta_body, line)?;

    Ok(ParsedEntry {
        id,
        title,
        assigned: meta.assigned,
        ticket: meta.ticket,
        priority: meta.priority,
        has_metadata: true,
    })
}

fn find_closing_bracket(text: &str, open: usize) -> Option<usize> {
    let mut index = open + 1;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    while index < text.len() {
        let ch = text[index..].chars().next()?;
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            index += ch.len_utf8();
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            index += 1;
            continue;
        }
        if text[index..].starts_with("[[") {
            let end = text[index + 2..].find("]]")?;
            index += 2 + end + 2;
            continue;
        }
        if ch == ']' {
            return Some(index);
        }
        index += ch.len_utf8();
    }
    None
}

fn find_closing_brace(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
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
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '}' {
            return Some(idx);
        }
    }
    None
}

#[derive(Default)]
struct ParsedMetadata {
    assigned: Option<String>,
    ticket: Option<String>,
    priority: Option<KanbanPriority>,
}

fn parse_metadata(body: &str, line: Line<'_>) -> Result<ParsedMetadata, DiagramError> {
    let mut meta = ParsedMetadata::default();
    if body.is_empty() {
        return Ok(meta);
    }

    for part in split_metadata_items(body, line)? {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(colon) = find_colon_outside_quotes(trimmed) else {
            return Err(line.error("invalid_kanban_metadata"));
        };
        let key = trimmed[..colon].trim();
        let raw_val = trimmed[colon + 1..].trim();
        if raw_val.is_empty() {
            return Err(line.error("empty_kanban_metadata_value"));
        }
        let val = unquote_label(raw_val, line)?;
        if val.is_empty() {
            return Err(line.error("empty_kanban_metadata_value"));
        }
        match key {
            "assigned" => meta.assigned = Some(val),
            "ticket" => meta.ticket = Some(val),
            "priority" => {
                meta.priority = Some(parse_priority(&val, line)?);
            }
            _ => return Err(line.error("unknown_kanban_metadata_key")),
        }
    }
    Ok(meta)
}

fn split_metadata_items<'a>(body: &'a str, line: Line<'_>) -> Result<Vec<&'a str>, DiagramError> {
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in body.char_indices() {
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
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ',' {
            items.push(&body[start..idx]);
            start = idx + 1;
        }
    }
    if quote.is_some() {
        return Err(line.error("unclosed_kanban_quote"));
    }
    items.push(&body[start..]);
    Ok(items)
}

fn find_colon_outside_quotes(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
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
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == ':' {
            return Some(idx);
        }
    }
    None
}

fn parse_priority(val: &str, line: Line<'_>) -> Result<KanbanPriority, DiagramError> {
    match val.trim().to_ascii_lowercase().as_str() {
        "very high" => Ok(KanbanPriority::VeryHigh),
        "high" => Ok(KanbanPriority::High),
        "normal" => Ok(KanbanPriority::Normal),
        "low" => Ok(KanbanPriority::Low),
        "very low" => Ok(KanbanPriority::VeryLow),
        _ => Err(line.error("invalid_kanban_priority")),
    }
}

fn unquote_label(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_kanban_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_kanban_quote"));
        };
        return Ok(inner.replace("\\'", "'").trim().to_owned());
    }
    Ok(unescape(trimmed))
}

fn normalize_breaks(text: &str) -> String {
    text.replace("<br/>", "\n")
        .replace("<br />", "\n")
        .replace("<br>", "\n")
}
