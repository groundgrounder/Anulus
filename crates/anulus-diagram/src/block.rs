//! Mermaid `block-beta` / `block`（块状分层网格架构图）抽象语法树与解析器。

use crate::DiagramError;
use crate::graph::{EdgeLine, Marker, Shape};
use crate::parser::syntax;
use crate::syntax::{is_id_char, scan_shape_body, unquote};
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::collections::HashSet;
use std::ops::Range;

/// 块图网格列数与跨度安全上限。
pub const MAX_BLOCK_COLUMNS: usize = 16;
/// 块图最大嵌套深度，防止极端输入栈溢出。
pub const MAX_BLOCK_DEPTH: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockNode {
    pub id: String,
    pub label: String,
    pub shape: Shape,
    pub span: usize,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockGroup {
    pub id: String,
    pub title: Option<String>,
    pub span: usize,
    pub columns: Option<usize>,
    pub items: Vec<BlockItem>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockItem {
    Node(BlockNode),
    Group(BlockGroup),
    Space {
        span: usize,
        source_range: Range<usize>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockEdge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub line: EdgeLine,
    pub start: Marker,
    pub end: Marker,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub columns: Option<usize>,
    pub items: Vec<BlockItem>,
    pub edges: Vec<BlockEdge>,
    pub source_range: Range<usize>,
}

impl BlockDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        map_items(&mut self.items, map);
        for edge in &mut self.edges {
            edge.source_range = map(edge.source_range.clone());
        }
    }
}

fn map_items(items: &mut [BlockItem], map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
    let mut stack: Vec<&mut [BlockItem]> = vec![items];
    while let Some(slice) = stack.pop() {
        for item in slice {
            match item {
                BlockItem::Node(n) => n.source_range = map(n.source_range.clone()),
                BlockItem::Space { source_range, .. } => {
                    *source_range = map(source_range.clone());
                }
                BlockItem::Group(g) => {
                    g.source_range = map(g.source_range.clone());
                    stack.push(&mut g.items);
                }
            }
        }
    }
}

pub(crate) fn is_block_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("block-beta" | "block")
    )
}

struct OpenGroup {
    id: String,
    title: Option<String>,
    span: usize,
    columns: Option<usize>,
    items: Vec<BlockItem>,
    start_range: Range<usize>,
}

pub(crate) fn parse(source: &str) -> Result<BlockDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut root_columns: Option<usize> = None;
    let mut root_items: Vec<BlockItem> = Vec::new();
    let mut edges: Vec<BlockEdge> = Vec::new();
    let mut stack: Vec<OpenGroup> = Vec::new();
    let mut defined_ids: HashSet<String> = HashSet::new();
    let mut auto_group_seq: usize = 0;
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
            let rest = strip_keyword(line.text, "block-beta")
                .or_else(|| strip_keyword(line.text, "block"))
                .ok_or_else(|| line.error("expected_block_header"))?;
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_block_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if strip_keyword(line.text, "classDef").is_some()
            || strip_keyword(line.text, "class").is_some()
            || strip_keyword(line.text, "style").is_some()
        {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "columns") {
            let cols = parse_columns(rest.trim(), line)?;
            if let Some(top) = stack.last_mut() {
                top.columns = cols;
            } else {
                root_columns = cols;
            }
            continue;
        }

        if line.text == "end" {
            let Some(closed) = stack.pop() else {
                return Err(line.error("unexpected_block_end"));
            };
            let group = BlockItem::Group(BlockGroup {
                id: closed.id,
                title: closed.title,
                span: closed.span,
                columns: closed.columns,
                items: closed.items,
                source_range: closed.start_range.start..line.range().end,
            });
            if let Some(parent) = stack.last_mut() {
                parent.items.push(group);
            } else {
                root_items.push(group);
            }
            continue;
        }

        if is_nested_block_header(line.text) {
            if stack.len() >= MAX_BLOCK_DEPTH {
                return Err(line.error("block_nesting_too_deep"));
            }
            let (id, title, span) = parse_nested_block_header(line, &mut auto_group_seq)?;
            defined_ids.insert(id.clone());
            stack.push(OpenGroup {
                id,
                title,
                span,
                columns: None,
                items: Vec::new(),
                start_range: line.range(),
            });
            continue;
        }

        if let Some(edge) = try_parse_edge(line)? {
            edges.push(edge);
            continue;
        }

        let parsed_items = parse_item_line(source, line)?;
        for item in parsed_items {
            if let BlockItem::Node(ref node) = item {
                defined_ids.insert(node.id.clone());
            }
            if let Some(top) = stack.last_mut() {
                top.items.push(item);
            } else {
                root_items.push(item);
            }
        }
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_block_header"));
    };
    if let Some(unclosed) = stack.pop() {
        return Err(syntax(unclosed.start_range, "unclosed_block_group"));
    }
    if !has_any_node(&root_items) {
        return Err(syntax(header_range, "empty_block_diagram"));
    }
    for edge in &edges {
        if !defined_ids.contains(&edge.from) || !defined_ids.contains(&edge.to) {
            return Err(syntax(edge.source_range.clone(), "unknown_block_edge_node"));
        }
    }

    Ok(BlockDiagram {
        title: None,
        title_range: None,
        columns: root_columns,
        items: root_items,
        edges,
        source_range: header_range.start..source.len(),
    })
}

fn has_any_node(items: &[BlockItem]) -> bool {
    let mut stack: Vec<&[BlockItem]> = vec![items];
    while let Some(slice) = stack.pop() {
        for item in slice {
            match item {
                BlockItem::Node(_) => return true,
                BlockItem::Group(g) => stack.push(&g.items),
                BlockItem::Space { .. } => {}
            }
        }
    }
    false
}

fn parse_columns(val: &str, line: Line<'_>) -> Result<Option<usize>, DiagramError> {
    if val.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let n: usize = val
        .parse()
        .map_err(|_| line.error("invalid_block_columns"))?;
    if n == 0 || n > MAX_BLOCK_COLUMNS {
        return Err(line.error("invalid_block_columns"));
    }
    Ok(Some(n))
}

fn is_nested_block_header(text: &str) -> bool {
    if text == "block" {
        return true;
    }
    text.starts_with("block:")
        || text
            .strip_prefix("block")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

fn parse_nested_block_header(
    line: Line<'_>,
    auto_seq: &mut usize,
) -> Result<(String, Option<String>, usize), DiagramError> {
    let text = line.text;
    let rest = text
        .strip_prefix("block")
        .ok_or_else(|| line.error("invalid_block_group"))?;
    if rest.is_empty() {
        *auto_seq += 1;
        return Ok((format!("block-group-{auto_seq}"), None, 1));
    }

    let Some(after_colon) = rest.strip_prefix(':') else {
        // 允许 `block "标题"` 简写
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            *auto_seq += 1;
            return Ok((format!("block-group-{auto_seq}"), None, 1));
        }
        *auto_seq += 1;
        let title = unquote(trimmed);
        return Ok((format!("block-group-{auto_seq}"), Some(title), 1));
    };

    if after_colon.is_empty() {
        return Err(line.error("invalid_block_group_header"));
    }

    let mut cursor = 0;
    let id = read_id(after_colon, &mut cursor)
        .ok_or_else(|| line.error("invalid_block_group_id"))?
        .to_owned();

    let mut title = None;
    if after_colon[cursor..].starts_with('[') {
        let close = scan_shape_body(after_colon, cursor + 1, "]")
            .ok_or_else(|| line.error("unclosed_block_group_title"))?;
        let raw_title = unquote(&after_colon[cursor + 1..close]);
        if !raw_title.is_empty() {
            title = Some(raw_title);
        }
        cursor = close + 1;
    }

    let mut span = 1usize;
    let tail = after_colon[cursor..].trim();
    if let Some(span_str) = tail.strip_prefix(':') {
        span = parse_span(span_str.trim(), line)?;
    } else if !tail.is_empty() {
        return Err(line.error("invalid_block_group_tail"));
    }

    Ok((id, title, span))
}

fn parse_span(val: &str, line: Line<'_>) -> Result<usize, DiagramError> {
    let n: usize = val.parse().map_err(|_| line.error("invalid_block_span"))?;
    if n == 0 || n > MAX_BLOCK_COLUMNS {
        return Err(line.error("invalid_block_span"));
    }
    Ok(n)
}

fn read_id<'a>(text: &'a str, cursor: &mut usize) -> Option<&'a str> {
    let start = *cursor;
    let mut end = start;
    while end < text.len() {
        let rest = &text[end..];
        let ch = rest.chars().next()?;
        if (ch == '-' && (rest.starts_with("--") || rest.starts_with("-."))) || !is_id_char(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    if end == start {
        None
    } else {
        *cursor = end;
        Some(&text[start..end])
    }
}

fn try_parse_edge(line: Line<'_>) -> Result<Option<BlockEdge>, DiagramError> {
    let text = line.text;
    // 顺序重要：先匹配带中间标签或更长箭头，避免被短连线误截。
    // 支持：
    //   a -- "label" --> b
    //   a -- "label" --- b
    //   a -. "label" .-> b
    //   a <--> b / a --> b / a <-- b / a --- b / a -.-> b
    let mut cursor = 0;
    let Some(from) = read_id(text, &mut cursor) else {
        return Ok(None);
    };
    let after_from = text[cursor..].trim_start();
    if after_from.is_empty() {
        return Ok(None);
    }

    // 1. 中缀标签形式：`a -- "标签" --> b` / `a -- 标签 --> b` / `a -- "标签" --- b` / `a -. "标签" .-> b`
    if let Some(after_dash) = after_from.strip_prefix("-- ") {
        if let Some(idx) = outside_quotes(after_dash, "-->") {
            let label = unquote(after_dash[..idx].trim());
            let to = after_dash[idx + 3..].trim();
            if is_valid_edge_target(to) {
                return Ok(Some(BlockEdge {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    label: (!label.is_empty()).then_some(label),
                    line: EdgeLine::Solid,
                    start: Marker::None,
                    end: Marker::Arrow,
                    source_range: line.range(),
                }));
            }
            return Err(line.error("invalid_block_edge_target"));
        }
        if let Some(idx) = outside_quotes(after_dash, "---") {
            let label = unquote(after_dash[..idx].trim());
            let to = after_dash[idx + 3..].trim();
            if is_valid_edge_target(to) {
                return Ok(Some(BlockEdge {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    label: (!label.is_empty()).then_some(label),
                    line: EdgeLine::Solid,
                    start: Marker::None,
                    end: Marker::None,
                    source_range: line.range(),
                }));
            }
            return Err(line.error("invalid_block_edge_target"));
        }
    }
    if let Some(after_dot) = after_from.strip_prefix("-. ")
        && let Some(idx) = outside_quotes(after_dot, ".->")
    {
        let label = unquote(after_dot[..idx].trim());
        let to = after_dot[idx + 3..].trim();
        if is_valid_edge_target(to) {
            return Ok(Some(BlockEdge {
                from: from.to_owned(),
                to: to.to_owned(),
                label: (!label.is_empty()).then_some(label),
                line: EdgeLine::Dotted,
                start: Marker::None,
                end: Marker::Arrow,
                source_range: line.range(),
            }));
        }
        return Err(line.error("invalid_block_edge_target"));
    }

    // 2. 直接连线形式（可带 `|label|`）
    let connectors = [
        ("<-->", EdgeLine::Solid, Marker::Arrow, Marker::Arrow),
        ("-.->", EdgeLine::Dotted, Marker::None, Marker::Arrow),
        ("-->", EdgeLine::Solid, Marker::None, Marker::Arrow),
        ("<--", EdgeLine::Solid, Marker::Arrow, Marker::None),
        ("---", EdgeLine::Solid, Marker::None, Marker::None),
    ];
    for (tok, edge_line, start_m, end_m) in connectors {
        if let Some(rest) = after_from.strip_prefix(tok) {
            let mut rest = rest.trim_start();
            let mut label = None;
            if let Some(after_pipe) = rest.strip_prefix('|') {
                let Some(close) = after_pipe.find('|') else {
                    return Err(line.error("unclosed_block_edge_label"));
                };
                let parsed = unquote(after_pipe[..close].trim());
                if !parsed.is_empty() {
                    label = Some(parsed);
                }
                rest = after_pipe[close + 1..].trim_start();
            }
            let to = rest.trim();
            if !is_valid_edge_target(to) {
                return Err(line.error("invalid_block_edge_target"));
            }
            return Ok(Some(BlockEdge {
                from: from.to_owned(),
                to: to.to_owned(),
                label,
                line: edge_line,
                start: start_m,
                end: end_m,
                source_range: line.range(),
            }));
        }
    }

    Ok(None)
}

fn is_valid_edge_target(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_id_char)
}

fn parse_item_line(source: &str, line: Line<'_>) -> Result<Vec<BlockItem>, DiagramError> {
    let text = line.text;
    let base_at = subslice_offset(source, text);
    let mut cursor = 0;
    let mut items = Vec::new();

    while cursor < text.len() {
        while let Some(ch) = text[cursor..].chars().next() {
            if !ch.is_whitespace() {
                break;
            }
            cursor += ch.len_utf8();
        }
        if cursor >= text.len() {
            break;
        }
        let item_start = cursor;
        let id = read_id(text, &mut cursor).ok_or_else(|| line.error("invalid_block_item"))?;

        if id == "space" && !starts_shape(&text[cursor..]) {
            let span = parse_optional_span(text, &mut cursor, line)?;
            let range = base_at + item_start..base_at + cursor;
            items.push(BlockItem::Space {
                span,
                source_range: range,
            });
            continue;
        }

        let (shape, label) = if let Some((s, l)) = parse_node_shape(text, &mut cursor, line)? {
            (s, l)
        } else {
            (Shape::Rectangle, id.to_owned())
        };
        let span = parse_optional_span(text, &mut cursor, line)?;
        let range = base_at + item_start..base_at + cursor;
        items.push(BlockItem::Node(BlockNode {
            id: id.to_owned(),
            label,
            shape,
            span,
            source_range: range,
        }));
    }

    if items.is_empty() {
        return Err(line.error("empty_block_line"));
    }
    Ok(items)
}

fn starts_shape(rest: &str) -> bool {
    rest.starts_with('[') || rest.starts_with('(') || rest.starts_with('{')
}

fn parse_node_shape(
    text: &str,
    cursor: &mut usize,
    line: Line<'_>,
) -> Result<Option<(Shape, String)>, DiagramError> {
    let rest = &text[*cursor..];
    // 顺序必须先匹配双字符起始符，再匹配单字符。
    let delims = [
        ("[(", ")]", Shape::Cylinder),
        ("([", "])", Shape::Stadium),
        ("((", "))", Shape::Circle),
        ("{{", "}}", Shape::Hexagon),
        ("[", "]", Shape::Rectangle),
        ("(", ")", Shape::Rounded),
        ("{", "}", Shape::Diamond),
    ];
    for (open, close, shape) in delims {
        if rest.starts_with(open) {
            let body_start = *cursor + open.len();
            let Some(end) = scan_shape_body(text, body_start, close) else {
                return Err(line.error("unclosed_block_shape"));
            };
            let raw = &text[body_start..end];
            let label = unquote(raw);
            *cursor = end + close.len();
            return Ok(Some((shape, label)));
        }
    }
    Ok(None)
}

fn parse_optional_span(
    text: &str,
    cursor: &mut usize,
    line: Line<'_>,
) -> Result<usize, DiagramError> {
    if !text[*cursor..].starts_with(':') {
        return Ok(1);
    }
    *cursor += 1;
    let start = *cursor;
    while *cursor < text.len() {
        let Some(ch) = text[*cursor..].chars().next() else {
            break;
        };
        if ch.is_whitespace() {
            break;
        }
        *cursor += ch.len_utf8();
    }
    let raw = &text[start..*cursor];
    parse_span(raw, line)
}
