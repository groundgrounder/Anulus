use crate::Color;
use crate::graph::{
    Connector, Direction, Edge, EdgeLine, Graph, GraphContainer, GraphNode, GraphNodeKind, Marker,
    Shape, Style,
};
use crate::parser::{DiagramError, syntax, unsupported};
use crate::syntax::{
    GRAPH_STATEMENTS, connector_start, is_id_char, scan_shape_body, skip_space, split_style_items,
    starts_word, unquote, word_tail,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Flowchart 嵌套 `subgraph` 安全深度上限，防止极端输入栈溢出。
const MAX_SUBGRAPH_DEPTH: usize = 8;
/// 单个流程图最大节点数上限，防止超大输入耗尽内存与排版时间。
pub(crate) const MAX_GRAPH_NODES: usize = 2_000;
/// 单个流程图最大边数上限，防止 `&` 笛卡尔乘积放大导致 OOM。
pub(crate) const MAX_GRAPH_EDGES: usize = 4_000;

pub(crate) fn is_limit_error(error: &DiagramError) -> bool {
    matches!(
        error,
        DiagramError::UnsupportedConstruct { kind, .. }
            if matches!(
                kind.as_str(),
                "graph_node_limit" | "graph_edge_limit" | "subgraph_nesting_limit"
            )
    )
}

pub(crate) fn parse(source: &str) -> Result<Graph, DiagramError> {
    parse_mode(source, false)
}

pub(crate) fn tree_probe(source: &str) -> Result<Graph, DiagramError> {
    parse_mode(source, true)
}

fn parse_mode(source: &str, tree_probe: bool) -> Result<Graph, DiagramError> {
    let statements = crate::syntax::statements(source, GRAPH_STATEMENTS);
    let Some((header_at, header)) = statements.first().copied() else {
        return Err(syntax(0..0, "missing_type"));
    };
    let kind = header.split_whitespace().next().unwrap_or("");
    if !matches!(kind, "flowchart" | "graph") {
        return Err(DiagramError::Unsupported {
            diagram_type: kind.into(),
        });
    }
    let direction = match header[kind.len()..].trim() {
        "TB" | "TD" => Direction::TopToBottom,
        "BT" => Direction::BottomToTop,
        "LR" => Direction::LeftToRight,
        "RL" => Direction::RightToLeft,
        _ => {
            return Err(syntax(
                header_at..header_at + header.len(),
                "invalid_direction",
            ));
        }
    };

    let mut builder = Builder {
        direction,
        tree_probe,
        ..Builder::default()
    };
    let mut open_stack: Vec<usize> = Vec::new();
    for (at, statement) in statements.into_iter().skip(1) {
        if starts_word(statement, "subgraph") {
            if open_stack.len() >= MAX_SUBGRAPH_DEPTH {
                return Err(unsupported(
                    at..at + statement.len(),
                    "subgraph_nesting_limit",
                ));
            }
            let parent = open_stack.last().copied();
            builder.owner = parent;
            let container = parse_subgraph(statement, at, parent, &mut builder)?;
            open_stack.push(container);
        } else if statement == "end" {
            let Some(container) = open_stack.pop() else {
                return Err(unsupported(at..at + statement.len(), "subgraph"));
            };
            finish_subgraph(container, at + statement.len(), &mut builder);
        } else if starts_word(statement, "direction") {
            let Some(&container) = open_stack.last() else {
                return Err(syntax(
                    at..at + statement.len(),
                    "direction_outside_subgraph",
                ));
            };
            let value = word_tail(statement, "direction").unwrap_or("");
            builder.containers[container].direction = match value.trim() {
                "TB" | "TD" => Direction::TopToBottom,
                "BT" => Direction::BottomToTop,
                "LR" => Direction::LeftToRight,
                "RL" => Direction::RightToLeft,
                _ => return Err(syntax(at..at + statement.len(), "invalid_direction")),
            };
        } else {
            let current = open_stack.last().copied();
            builder.owner = current;
            parse_statement(statement, at, current, &mut builder)?;
        }
    }
    if let Some(container) = open_stack.pop() {
        let range = builder.containers[container].source_range.clone();
        return Err(unsupported(range, "subgraph"));
    }
    Ok(builder.finish())
}

#[derive(Default)]
struct Builder {
    direction: Direction,
    tree_probe: bool,
    warnings: Vec<(Range<usize>, String)>,
    nodes: Vec<GraphNode>,
    ids: HashMap<String, usize>,
    defined: Vec<bool>,
    edges: Vec<Edge>,
    class_defs: HashMap<String, Style>,
    inline_styles: HashMap<String, Style>,
    containers: Vec<GraphContainer>,
    container_members: Vec<HashSet<usize>>,
    owner: Option<usize>,
    uses_v11_syntax: bool,
}

#[derive(Clone)]
struct NodeRef {
    index: usize,
    range: Range<usize>,
}

#[derive(Clone)]
struct ParsedConnector {
    connector: Connector,
    label: Option<String>,
    label_range: Option<Range<usize>>,
    reverse: bool,
    visible: bool,
}

type ParsedLabel = Option<(String, Range<usize>)>;

impl Builder {
    fn node(
        &mut self,
        id: &str,
        id_range: Range<usize>,
        shape: Shape,
        label: Option<(String, Range<usize>)>,
        class: Option<String>,
        source_range: Range<usize>,
    ) -> Result<usize, DiagramError> {
        let index = if let Some(index) = self.ids.get(id).copied() {
            index
        } else {
            if self.nodes.len() >= MAX_GRAPH_NODES {
                return Err(unsupported(source_range, "graph_node_limit"));
            }
            let index = self.nodes.len();
            self.ids.insert(id.into(), index);
            self.defined.push(false);
            self.nodes.push(GraphNode {
                id: id.into(),
                label: id.into(),
                id_range: id_range.clone(),
                label_range: id_range.clone(),
                source_range: id_range.clone(),
                shape: Shape::Rectangle,
                class: None,
                kind: GraphNodeKind::Node,
                owner: self.owner,
                preferred_size: None,
            });
            index
        };
        let node = &mut self.nodes[index];
        if node.kind == GraphNodeKind::Container {
            if class.is_some() {
                node.class = class;
            }
            return Ok(index);
        }
        if node.owner.is_none() {
            node.owner = self.owner;
        }
        if let Some(owner) = node.owner
            && let Some(container) = self.containers.get_mut(owner)
            && self.container_members[owner].insert(index)
        {
            container.members.push(index);
        }
        if let Some((label, range)) = label {
            node.label = label;
            node.label_range = range;
            node.shape = shape;
            node.id_range = id_range.clone();
            node.source_range = source_range.clone();
            self.defined[index] = true;
        } else if !self.defined[index] && node.source_range.is_empty() {
            node.id_range = id_range.clone();
            node.label_range = id_range.clone();
            node.source_range = id_range.clone();
        }
        if class.is_some() {
            node.class = class;
        }
        Ok(index)
    }

    fn finish(mut self) -> Graph {
        let node_count = self.nodes.len();
        let mut parent_sets = vec![HashSet::<usize>::new(); node_count];
        let mut children = vec![Vec::<usize>::new(); node_count];
        for edge in &self.edges {
            if edge.connector.line == EdgeLine::Solid
                && edge.connector.start == Marker::None
                && edge.connector.end == Marker::Arrow
                && parent_sets[edge.to].insert(edge.from)
            {
                children[edge.from].push(edge.to);
            }
        }
        let mut roots = 0usize;
        let mut all_single_parent = true;
        let mut pending = Vec::new();
        for (i, parents) in parent_sets.iter().enumerate() {
            if parents.is_empty() {
                roots += 1;
                pending.push(i);
            } else if parents.len() > 1 {
                all_single_parent = false;
            }
        }
        let mut seen = vec![false; node_count];
        while let Some(node) = pending.pop() {
            if std::mem::replace(&mut seen[node], true) {
                continue;
            }
            for &child in &children[node] {
                if !seen[child] {
                    pending.push(child);
                }
            }
        }
        // 身份由端点、语义和同类边序号决定，插入无关边不改变已有边的身份。
        let mut occurrences = HashMap::new();
        for edge in &mut self.edges {
            let mut key = format!(
                "{}\0{}\0{:?}\0{:?}",
                self.nodes[edge.from].id, self.nodes[edge.to].id, edge.connector, edge.label
            );
            // 已有可见边维持原身份；隐藏边单独命名，避免与同端点的实线冲突。
            if !edge.visible {
                key.push_str("\0invisible");
            }
            let occurrence = occurrences.entry(key.clone()).or_insert(0usize);
            let mut hash = 0xcbf29ce484222325u64;
            for byte in key.bytes().chain(occurrence.to_le_bytes()) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
            edge.id = hash as usize;
            *occurrence += 1;
        }
        let mut graph = Graph {
            title: None,
            direction: self.direction,
            warnings: self.warnings,
            nodes: self.nodes,
            edges: self.edges,
            class_defs: self.class_defs,
            inline_styles: self.inline_styles,
            forest: roots > 1 && seen.iter().all(|seen| *seen) && all_single_parent,
            containers: self.containers,
            uses_v11_syntax: self.uses_v11_syntax,
        };
        if !graph.containers.is_empty() {
            let lcas: Vec<Option<usize>> = graph
                .edges
                .iter()
                .map(|edge| graph.lca_container(edge.from, edge.to))
                .collect();
            for (edge, lca) in graph.edges.iter_mut().zip(lcas) {
                edge.container = lca;
            }
        }
        graph
    }
}

fn auto_subgraph_id(title: &str, builder: &Builder) -> String {
    let mut slug = String::new();
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            if slug.len() >= 20 {
                break;
            }
        } else if (ch.is_whitespace() || ch == '-' || ch == '_') && !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let slug = slug.trim_matches('_');
    let base = if slug.is_empty() {
        format!("subgraph_{}", builder.containers.len() + 1)
    } else {
        format!("subgraph_{}_{}", builder.containers.len() + 1, slug)
    };
    if !builder.ids.contains_key(&base) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{base}_{suffix}");
        if !builder.ids.contains_key(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn strip_trailing_inline_class(text: &str) -> (&str, Option<String>) {
    let trimmed = text.trim_end();
    if let Some(pos) = trimmed.rfind(":::") {
        let class_part = &trimmed[pos + 3..];
        if !class_part.is_empty() && class_part.chars().all(is_id_char) {
            let before = trimmed[..pos].trim_end();
            if !before.is_empty() {
                return (before, Some(class_part.to_owned()));
            }
        }
    }
    (trimmed, None)
}

fn parse_subgraph(
    text: &str,
    at: usize,
    parent: Option<usize>,
    builder: &mut Builder,
) -> Result<usize, DiagramError> {
    let rest = word_tail(text, "subgraph")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| syntax(at..at + text.len(), "subgraph_missing_id"))?;
    let rest_at = at + text.len() - rest.len();

    let (id, id_range, title, title_range, class) = if let Some(quoted) = rest.strip_prefix('"') {
        // 无显式 ID 的引号标题：`subgraph "带空格标题"`
        let mut escaped = false;
        let mut close = None;
        for (i, ch) in quoted.char_indices() {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                close = Some(1 + i);
                break;
            }
        }
        let close = close.ok_or_else(|| {
            syntax(
                rest_at..rest_at + rest.len(),
                "node_shape_or_quote_unclosed",
            )
        })?;
        let mut cursor = close + 1;
        let title_range = rest_at..rest_at + cursor;
        let title = unquote(&rest[..cursor]);
        let class = parse_inline_class(rest, &mut cursor);
        if !rest[cursor..].trim().is_empty() {
            return Err(syntax(
                rest_at + cursor..rest_at + rest.len(),
                "subgraph_trailing_tokens",
            ));
        }
        let id = auto_subgraph_id(&title, builder);
        (id, title_range.clone(), title, title_range, class)
    } else {
        let mut cursor = 0;
        while let Some(ch) = rest[cursor..].chars().next() {
            if !is_id_char(ch) {
                break;
            }
            cursor += ch.len_utf8();
        }
        if cursor == 0 {
            return Err(syntax(at..at + text.len(), "subgraph_missing_id"));
        }
        let id_len = cursor;
        skip_space(rest, &mut cursor);
        let tail = &rest[cursor..];
        if tail.is_empty() || tail.starts_with(":::") {
            // 裸 `subgraph id`（可选 `:::class`）
            let id = rest[..id_len].to_owned();
            let id_range = rest_at..rest_at + id_len;
            let class = parse_inline_class(rest, &mut cursor);
            if !rest[cursor..].trim().is_empty() {
                return Err(syntax(
                    rest_at + cursor..rest_at + rest.len(),
                    "subgraph_trailing_tokens",
                ));
            }
            (id.clone(), id_range.clone(), id, id_range, class)
        } else if tail.starts_with('[') {
            // `subgraph id[Title]` / `subgraph id["Title"]`
            let id = rest[..id_len].to_owned();
            let id_range = rest_at..rest_at + id_len;
            let (shape, label) = parse_shape(rest, &mut cursor, rest_at)?;
            if shape != Shape::Rectangle {
                return Err(syntax(
                    rest_at + cursor..rest_at + rest.len(),
                    "subgraph_title_shape",
                ));
            }
            let (title, title_range) = label.map_or_else(
                || (id.clone(), id_range.clone()),
                |(title, range)| (title, rest_at + range.start..rest_at + range.end),
            );
            let class = parse_inline_class(rest, &mut cursor);
            if !rest[cursor..].trim().is_empty() {
                return Err(syntax(
                    rest_at + cursor..rest_at + rest.len(),
                    "subgraph_trailing_tokens",
                ));
            }
            (id, id_range, title, title_range, class)
        } else if cursor == id_len
            && tail
                .chars()
                .next()
                .is_some_and(|ch| matches!(ch, '(' | '{' | '>'))
        {
            return Err(syntax(
                rest_at + cursor..rest_at + rest.len(),
                "subgraph_title_shape",
            ));
        } else {
            // 无显式 ID 的空格标题：`subgraph 带空格标题`（支持末尾 `:::class`）
            let (title_slice, class) = strip_trailing_inline_class(rest);
            let title = unquote(title_slice);
            let title_range = rest_at..rest_at + title_slice.len();
            let id = auto_subgraph_id(&title, builder);
            (id, title_range.clone(), title, title_range, class)
        }
    };

    let existing = builder.ids.get(&id).copied();
    let index = builder.node(
        &id,
        id_range.clone(),
        Shape::Rectangle,
        Some((title.clone(), title_range.clone())),
        class,
        at..at + text.len(),
    )?;
    if builder.nodes[index].kind == GraphNodeKind::Container
        || existing
            .is_some_and(|index| builder.defined[index] || builder.nodes[index].owner.is_some())
    {
        return Err(syntax(id_range.clone(), "subgraph_duplicate_id"));
    }
    builder.nodes[index].kind = GraphNodeKind::Container;
    builder.nodes[index].owner = parent;
    builder.nodes[index].source_range = at..at + text.len();
    builder.defined[index] = true;
    if let Some(parent_idx) = parent
        && builder.container_members[parent_idx].insert(index)
    {
        builder.containers[parent_idx].members.push(index);
    }
    let inherited_direction = parent.map_or(builder.direction, |p| builder.containers[p].direction);
    let container = builder.containers.len();
    builder.containers.push(GraphContainer {
        node_index: index,
        parent,
        direction: inherited_direction,
        members: Vec::new(),
        id_range,
        title_range,
        source_range: at..at + text.len(),
    });
    builder.container_members.push(HashSet::new());
    Ok(container)
}

fn finish_subgraph(container: usize, end: usize, builder: &mut Builder) {
    let value = &mut builder.containers[container];
    value.source_range.end = end;
    let node = &mut builder.nodes[value.node_index];
    node.source_range.end = end;
}

fn parse_statement(
    text: &str,
    at: usize,
    container: Option<usize>,
    builder: &mut Builder,
) -> Result<(), DiagramError> {
    if builder.tree_probe
        && ["classDef", "style", "linkStyle"]
            .iter()
            .any(|word| starts_word(text, word))
    {
        return Ok(());
    }
    if starts_word(text, "linkStyle") {
        return Err(unsupported(at..at + text.len(), "linkStyle"));
    }
    if starts_word(text, "click") || starts_word(text, "accTitle") || starts_word(text, "accDescr")
    {
        return Ok(());
    }
    if let Some(rest) = word_tail(text, "classDef") {
        let Some((names, properties)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "classdef_missing_properties"));
        };
        let style = parse_style(
            properties,
            at + text.len() - properties.len(),
            Some(&mut builder.warnings),
        )?;
        for name in names.split(',') {
            if name.is_empty() {
                return Err(syntax(at..at + text.len(), "classdef_empty_name"));
            }
            builder.class_defs.insert(name.into(), style.clone());
        }
        return Ok(());
    }
    if let Some(rest) = word_tail(text, "style") {
        let Some((id, properties)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "style_missing_properties"));
        };
        let style = parse_style(
            properties,
            at + text.len() - properties.len(),
            Some(&mut builder.warnings),
        )?;
        let id_at = at + text.len() - rest.len();
        builder.node(
            id,
            id_at..id_at + id.len(),
            Shape::Rectangle,
            None,
            None,
            id_at..id_at + id.len(),
        )?;
        builder.inline_styles.insert(id.into(), style);
        return Ok(());
    }
    if let Some(rest) = word_tail(text, "class") {
        let Some((ids, class)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "class_missing_name"));
        };
        let mut id_at = at + text.len() - rest.len();
        for id in ids.split(',') {
            if id.is_empty() || class.trim().is_empty() {
                return Err(syntax(at..at + text.len(), "class_missing_target"));
            }
            builder.node(
                id,
                id_at..id_at + id.len(),
                Shape::Rectangle,
                None,
                Some(class.trim().into()),
                id_at..id_at + id.len(),
            )?;
            id_at += id.len() + 1;
        }
        return Ok(());
    }

    let mut cursor = 0;
    let mut previous = parse_node_set(text, &mut cursor, at, builder)?;
    loop {
        skip_space(text, &mut cursor);
        if cursor == text.len() {
            return Ok(());
        }
        let connector_at = cursor;
        let parsed = parse_connector(text, &mut cursor, at)?;
        let connector_range = at + connector_at..at + cursor;
        let targets = parse_node_set(text, &mut cursor, at, builder)?;
        let added = previous
            .len()
            .checked_mul(targets.len())
            .ok_or_else(|| unsupported(connector_range.clone(), "graph_edge_limit"))?;
        if builder.edges.len().saturating_add(added) > MAX_GRAPH_EDGES {
            return Err(unsupported(connector_range, "graph_edge_limit"));
        }
        for from in &previous {
            for to in &targets {
                let (from_index, to_index, edge_connector) = if parsed.reverse {
                    (
                        to.index,
                        from.index,
                        Connector {
                            start: parsed.connector.end,
                            end: parsed.connector.start,
                            ..parsed.connector
                        },
                    )
                } else {
                    (from.index, to.index, parsed.connector)
                };
                builder.edges.push(Edge {
                    id: builder.edges.len(),
                    from: from_index,
                    to: to_index,
                    source_range: from.range.start..to.range.end.max(from.range.start),
                    connector_range: connector_range.clone(),
                    label: parsed.label.clone(),
                    label_range: parsed.label_range.clone(),
                    connector: edge_connector,
                    visible: parsed.visible,
                    container: match container {
                        Some(container)
                            if builder.nodes[from_index].owner == Some(container)
                                && builder.nodes[to_index].owner == Some(container) =>
                        {
                            Some(container)
                        }
                        _ => None,
                    },
                });
            }
        }
        previous = targets;
    }
}

fn parse_node_set(
    text: &str,
    cursor: &mut usize,
    at: usize,
    builder: &mut Builder,
) -> Result<Vec<NodeRef>, DiagramError> {
    let mut nodes = vec![parse_node(text, cursor, at, builder)?];
    loop {
        skip_space(text, cursor);
        if !text[*cursor..].starts_with('&') {
            return Ok(nodes);
        }
        if nodes.len() >= MAX_GRAPH_EDGES {
            return Err(unsupported(
                at + *cursor..at + text.len(),
                "graph_edge_limit",
            ));
        }
        *cursor += 1;
        nodes.push(parse_node(text, cursor, at, builder)?);
    }
}

fn parse_node(
    text: &str,
    cursor: &mut usize,
    at: usize,
    builder: &mut Builder,
) -> Result<NodeRef, DiagramError> {
    skip_space(text, cursor);
    let start = *cursor;
    while let Some(ch) = text[*cursor..].chars().next() {
        if connector_start(&text[*cursor..]) || !is_id_char(ch) {
            break;
        }
        *cursor += ch.len_utf8();
    }
    if *cursor == start {
        return Err(syntax(at + start..at + text.len(), "missing_node_id"));
    }
    let id_end = *cursor;
    let id = &text[start..id_end];
    skip_space(text, cursor);
    let (shape, label) = if text[*cursor..].starts_with("@{") {
        builder.uses_v11_syntax = true;
        parse_v11_node(text, cursor, at, id, start..id_end)?
    } else {
        parse_shape(text, cursor, at)?
    };
    let class = parse_inline_class(text, cursor);
    let end = text[..*cursor].trim_end().len();
    let index = builder.node(
        id,
        at + start..at + id_end,
        shape,
        label.map(|(label, range)| (label, at + range.start..at + range.end)),
        class,
        at + start..at + end,
    )?;
    Ok(NodeRef {
        index,
        range: at + start..at + end,
    })
}

fn parse_shape(
    text: &str,
    cursor: &mut usize,
    at: usize,
) -> Result<(Shape, ParsedLabel), DiagramError> {
    // 平行四边形与梯形共用 `[/`、`[\` 前缀，需按最早匹配的闭合符区分。
    if text[*cursor..].starts_with("[/") {
        let body = *cursor + 2;
        let para = scan_shape_body(text, body, "/]");
        let trap = scan_shape_body(text, body, "\\]");
        let (end, close_len, shape) = match (para, trap) {
            (Some(p), Some(t)) if t < p => (t, 2, Shape::Trapezoid),
            (Some(p), _) => (p, 2, Shape::Parallelogram),
            (None, Some(t)) => (t, 2, Shape::Trapezoid),
            (None, None) => {
                return Err(syntax(
                    at + *cursor..at + text.len(),
                    "node_shape_or_quote_unclosed",
                ));
            }
        };
        let raw = &text[body..end];
        let trimmed = raw.trim();
        let left = raw.len() - raw.trim_start().len();
        let label_start = body + left;
        let label_end = label_start + trimmed.len();
        *cursor = end + close_len;
        return Ok((shape, Some((unquote(trimmed), label_start..label_end))));
    }
    if text[*cursor..].starts_with("[\\") {
        let body = *cursor + 2;
        let para = scan_shape_body(text, body, "\\]");
        let trap = scan_shape_body(text, body, "/]");
        let (end, close_len, shape) = match (para, trap) {
            (Some(p), Some(t)) if t < p => (t, 2, Shape::TrapezoidReverse),
            (Some(p), _) => (p, 2, Shape::ParallelogramReverse),
            (None, Some(t)) => (t, 2, Shape::TrapezoidReverse),
            (None, None) => {
                return Err(syntax(
                    at + *cursor..at + text.len(),
                    "node_shape_or_quote_unclosed",
                ));
            }
        };
        let raw = &text[body..end];
        let trimmed = raw.trim();
        let left = raw.len() - raw.trim_start().len();
        let label_start = body + left;
        let label_end = label_start + trimmed.len();
        *cursor = end + close_len;
        return Ok((shape, Some((unquote(trimmed), label_start..label_end))));
    }
    let forms = [
        ("(((", ")))", Shape::DoubleCircle),
        ("((", "))", Shape::Circle),
        ("([", "])", Shape::Stadium),
        ("[[", "]]", Shape::Subroutine),
        ("[(", ")]", Shape::Cylinder),
        ("{{", "}}", Shape::Hexagon),
        ("(", ")", Shape::Rounded),
        ("{", "}", Shape::Diamond),
        (">", "]", Shape::Asymmetric),
        ("[", "]", Shape::Rectangle),
    ];
    let Some((open, close, shape)) = forms
        .iter()
        .find(|(open, _, _)| text[*cursor..].starts_with(open))
    else {
        return Ok((Shape::Rectangle, None));
    };
    let body = *cursor + open.len();
    let Some(end) = scan_shape_body(text, body, close) else {
        return Err(syntax(
            at + *cursor..at + text.len(),
            "node_shape_or_quote_unclosed",
        ));
    };
    let raw = &text[body..end];
    let trimmed = raw.trim();
    let left = raw.len() - raw.trim_start().len();
    let label_start = body + left;
    let label_end = label_start + trimmed.len();
    *cursor = end + close.len();
    Ok((*shape, Some((unquote(trimmed), label_start..label_end))))
}

/// 解析 Mermaid v11 `id@{ shape: ..., label: ... }` 节点元数据块。
fn parse_v11_node(
    text: &str,
    cursor: &mut usize,
    at: usize,
    id: &str,
    id_range: Range<usize>,
) -> Result<(Shape, ParsedLabel), DiagramError> {
    let open = *cursor;
    let body_start = open + 2;
    let mut double_quoted = false;
    let mut single_quoted = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut close = None;

    for (rel, ch) in text[body_start..].char_indices() {
        let idx = body_start + rel;
        if escaped {
            escaped = false;
            continue;
        }
        if double_quoted {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                double_quoted = false;
            }
            continue;
        }
        if single_quoted {
            if ch == '\\' {
                escaped = true;
            } else if ch == '\'' {
                single_quoted = false;
            }
            continue;
        }
        match ch {
            '"' => double_quoted = true,
            '\'' => single_quoted = true,
            '{' | '[' | '(' => depth += 1,
            '}' if depth == 0 => {
                close = Some(idx);
                break;
            }
            '}' | ']' | ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }

    let Some(end) = close else {
        return Err(syntax(
            at + open..at + text.len(),
            "node_shape_or_quote_unclosed",
        ));
    };

    let mut shape = Shape::Rectangle;
    let mut label: Option<(String, Range<usize>)> = None;

    // 在引号外按逗号或换行切分 `key: value` 条目，兼容末尾逗号与多行缩进。
    let mut entries: Vec<(usize, usize)> = Vec::new();
    let mut seg_start = body_start;
    let mut dq = false;
    let mut sq = false;
    let mut esc = false;
    let mut nested = 0usize;
    for (rel, ch) in text[body_start..end].char_indices() {
        let idx = body_start + rel;
        if esc {
            esc = false;
            continue;
        }
        if dq {
            if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                dq = false;
            }
            continue;
        }
        if sq {
            if ch == '\\' {
                esc = true;
            } else if ch == '\'' {
                sq = false;
            }
            continue;
        }
        match ch {
            '"' => dq = true,
            '\'' => sq = true,
            '{' | '[' | '(' => nested += 1,
            '}' | ']' | ')' => nested = nested.saturating_sub(1),
            ',' | '\n' if nested == 0 => {
                entries.push((seg_start, idx));
                seg_start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    entries.push((seg_start, end));

    for (raw_start, raw_end) in entries {
        let slice = &text[raw_start..raw_end];
        let trimmed = slice.trim();
        if trimmed.is_empty() {
            continue;
        }
        let trim_start = raw_start + (slice.len() - slice.trim_start().len());
        let trim_end = trim_start + trimmed.len();
        let Some(colon_rel) = trimmed.find(':') else {
            return Err(syntax(
                at + trim_start..at + trim_end,
                "v11_invalid_property",
            ));
        };
        let key = trimmed[..colon_rel].trim();
        if key.is_empty() || !key.chars().all(is_id_char) {
            return Err(syntax(
                at + trim_start..at + trim_end,
                "v11_invalid_property",
            ));
        }
        let raw_val = &trimmed[colon_rel + 1..];
        let val_trimmed = raw_val.trim();
        if val_trimmed.is_empty() {
            return Err(syntax(
                at + trim_start..at + trim_end,
                "v11_invalid_property",
            ));
        }
        let val_start = trim_start + colon_rel + 1 + (raw_val.len() - raw_val.trim_start().len());
        let val_end = val_start + val_trimmed.len();
        let value = parse_v11_value(val_trimmed, at + val_start..at + val_end)?;

        match key.to_ascii_lowercase().as_str() {
            "shape" => shape = resolve_v11_shape(&value),
            "label" => label = Some((value, val_start..val_end)),
            _ => {
                // 其他官方可选元数据键（form / pos / dir / constraint 等）平滑忽略。
            }
        }
    }

    *cursor = end + 1;
    let resolved_label = label.unwrap_or_else(|| (id.to_owned(), id_range));
    Ok((shape, Some(resolved_label)))
}

fn parse_v11_value(raw: &str, range: Range<usize>) -> Result<String, DiagramError> {
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        let mut closed = None;
        for (i, ch) in rest.char_indices() {
            if escaped {
                match ch {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push_str("<br/>"),
                    other => out.push(other),
                }
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                closed = Some(i);
                break;
            }
            out.push(ch);
        }
        let Some(end) = closed else {
            return Err(syntax(range, "node_shape_or_quote_unclosed"));
        };
        if !rest[end + 1..].trim().is_empty() {
            return Err(syntax(range, "v11_invalid_property"));
        }
        return Ok(crate::syntax::unescape(&out));
    }
    if let Some(rest) = raw.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.char_indices().peekable();
        let mut closed = None;
        while let Some((i, ch)) = chars.next() {
            if ch == '\\'
                && let Some((_, next)) = chars.next()
            {
                match next {
                    '\'' => out.push('\''),
                    '\\' => out.push('\\'),
                    'n' => out.push_str("<br/>"),
                    other => out.push(other),
                }
                continue;
            }
            if ch == '\'' {
                if let Some(&(_, '\'')) = chars.peek() {
                    chars.next();
                    out.push('\'');
                    continue;
                }
                closed = Some(i);
                break;
            }
            out.push(ch);
        }
        let Some(end) = closed else {
            return Err(syntax(range, "node_shape_or_quote_unclosed"));
        };
        if !rest[end + 1..].trim().is_empty() {
            return Err(syntax(range, "v11_invalid_property"));
        }
        return Ok(crate::syntax::unescape(&out));
    }
    Ok(crate::syntax::unescape(raw))
}

fn resolve_v11_shape(name: &str) -> Shape {
    let normalized = name.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        // 既有 12 类形状别名
        "rect" | "proc" | "process" | "rectangle" => Shape::Rectangle,
        "rounded" | "event" | "round" => Shape::Rounded,
        "stadium" | "terminal" | "pill" => Shape::Stadium,
        "subproc" | "subprocess" | "fr-rect" | "subroutine" | "framed-rectangle" => {
            Shape::Subroutine
        }
        "cyl" | "cylinder" | "db" | "database" => Shape::Cylinder,
        "diam" | "diamond" | "decision" | "question" => Shape::Diamond,
        "hex" | "hexagon" | "prepare" => Shape::Hexagon,
        "circ" | "circle" | "sm-circ" | "start" | "small-circle" => Shape::Circle,
        "dbl-circ" | "double-circle" | "fr-circ" | "stop" | "framed-circle" => Shape::DoubleCircle,
        "lean-r" | "in-out" | "lean-right" | "parallelogram" => Shape::Parallelogram,
        "lean-l" | "out-in" | "lean-left" | "inv-parallelogram" => Shape::ParallelogramReverse,
        "odd" | "flag" | "asymmetric" => Shape::Asymmetric,
        // 新增 9 类纯矢量 v11 形状
        "trap-b" | "priority" | "trapezoid" | "trapezoid-bottom" => Shape::Trapezoid,
        "trap-t" | "manual" | "inv-trapezoid" | "trapezoid-top" => Shape::TrapezoidReverse,
        "doc" | "document" | "docs" | "documents" | "lined-doc" | "lined-document" | "tag-doc"
        | "tagged-document" => Shape::Document,
        "cloud" => Shape::Cloud,
        "delay" | "half-rounded-rectangle" => Shape::Delay,
        "notch-rect" | "card" | "notched-rectangle" => Shape::NotchedRectangle,
        "sl-rect" | "manual-input" | "sloped-rectangle" => Shape::ManualInput,
        "brace" | "comment" | "brace-l" | "brace-r" | "braces" | "curly-brace" => Shape::Comment,
        "text" => Shape::Text,
        // 其余 v11 罕见别名平滑映射至视觉最接近的已支持形状
        "tri" | "extract" | "flip-tri" | "merge" | "hourglass" | "collate" => Shape::Diamond,
        "h-cyl" | "das" | "disk" | "lin-cyl" | "bow-rect" | "stored-data" => Shape::Cylinder,
        "bolt" | "com-link" | "lightning-bolt" => Shape::Hexagon,
        "fork" | "join" | "junction" | "f-circ" | "cross-circ" | "summary" => Shape::Circle,
        "lin-rect" | "div-rect" | "win-pane" | "internal-storage" | "tag-rect"
        | "tagged-rectangle" => Shape::Subroutine,
        "notch-pent" | "loop-limit" => Shape::NotchedRectangle,
        "curv-trap" | "display" => Shape::Delay,
        _ => Shape::Rectangle,
    }
}

fn parse_connector(
    text: &str,
    cursor: &mut usize,
    at: usize,
) -> Result<ParsedConnector, DiagramError> {
    let start = *cursor;
    let mut label = None;
    let mut label_range = None;
    // 中缀标签先于普通连线读取，不能把标签中的 > 或 <br> 当作箭头。
    if text[start..].starts_with("--") && text[start + 2..].starts_with(char::is_whitespace) {
        let body = start + 2;
        let mut quoted = false;
        let mut escaped = false;
        let mut terminator = None;
        for (relative, ch) in text[body..].char_indices() {
            let index = body + relative;
            if quoted {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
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
            if text[index..].starts_with("-->") {
                terminator = Some(index);
                break;
            }
        }
        let end = terminator
            .ok_or_else(|| syntax(at + start..at + text.len(), "edge_label_missing_arrow"))?;
        let raw = &text[body..end];
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(syntax(at + body..at + end, "edge_label_empty"));
        }
        let first = body + raw.len() - raw.trim_start().len();
        label = Some(unquote(trimmed));
        label_range = Some(at + first..at + first + trimmed.len());
        *cursor = end + 3;
        return Ok(ParsedConnector {
            connector: Connector {
                line: EdgeLine::Solid,
                start: Marker::None,
                end: Marker::Arrow,
            },
            label,
            label_range,
            reverse: false,
            visible: true,
        });
    }
    if text[start..].starts_with("~~~") {
        *cursor += 3;
        return Ok(ParsedConnector {
            connector: Connector {
                line: EdgeLine::Solid,
                start: Marker::None,
                end: Marker::None,
            },
            label: None,
            label_range: None,
            reverse: false,
            visible: false,
        });
    }
    let mut start_marker = Marker::None;
    if text[*cursor..].starts_with('<') {
        start_marker = Marker::Arrow;
        *cursor += 1;
    }
    let body = *cursor;
    let line;
    let count;
    if text[body..].starts_with("-.") {
        let dots = text[body + 1..]
            .bytes()
            .take_while(|byte| *byte == b'.')
            .count();
        let end = body + 1 + dots;
        if !text[end..].starts_with('-') {
            return Err(syntax(
                at + start..at + text.len(),
                "dotted_edge_missing_end",
            ));
        }
        *cursor = end + 1;
        line = EdgeLine::Dotted;
        count = 3;
    } else {
        let byte = text.as_bytes().get(body).copied().unwrap_or(0);
        if !matches!(byte, b'-' | b'=') {
            return Err(syntax(at + start..at + text.len(), "unrecognized_edge"));
        }
        count = text[body..]
            .bytes()
            .take_while(|candidate| *candidate == byte)
            .count();
        if count < 2 {
            return Err(syntax(at + start..at + text.len(), "unrecognized_edge"));
        }
        *cursor += count;
        line = if byte == b'=' {
            EdgeLine::Thick
        } else {
            EdgeLine::Solid
        };
    }
    let end_marker = match text.as_bytes().get(*cursor) {
        Some(b'>') => Marker::Arrow,
        Some(b'o') => Marker::Circle,
        Some(b'x') => Marker::Cross,
        _ => Marker::None,
    };
    if end_marker != Marker::None {
        *cursor += 1;
    } else if start_marker == Marker::None && count < 3 {
        return Err(syntax(at + start..at + *cursor, "edge_missing_end"));
    }
    skip_space(text, cursor);
    if text[*cursor..].starts_with('|') {
        let body = *cursor + 1;
        let mut quoted = false;
        let mut escaped = false;
        let mut end = None;
        for (relative, ch) in text[body..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                quoted = !quoted;
            }
            if ch == '|' && !quoted {
                end = Some(body + relative);
                break;
            }
        }
        let end =
            end.ok_or_else(|| syntax(at + *cursor..at + text.len(), "edge_label_unclosed"))?;
        let raw = &text[body..end];
        let trimmed = raw.trim();
        let first = body + raw.len() - raw.trim_start().len();
        label = (!trimmed.is_empty()).then(|| unquote(trimmed));
        label_range = label
            .as_ref()
            .map(|_| at + first..at + first + trimmed.len());
        *cursor = end + 1;
    }
    Ok(ParsedConnector {
        connector: Connector {
            line,
            start: start_marker,
            end: end_marker,
        },
        label,
        label_range,
        reverse: start_marker == Marker::Arrow && end_marker == Marker::None,
        visible: true,
    })
}

fn parse_inline_class(text: &str, cursor: &mut usize) -> Option<String> {
    skip_space(text, cursor);
    if !text[*cursor..].starts_with(":::") {
        return None;
    }
    *cursor += 3;
    let start = *cursor;
    while let Some(ch) = text[*cursor..].chars().next() {
        if !is_id_char(ch) {
            break;
        }
        *cursor += ch.len_utf8();
    }
    (start < *cursor).then(|| text[start..*cursor].into())
}

pub(crate) fn parse_style(
    text: &str,
    at: usize,
    mut warnings: Option<&mut Vec<(Range<usize>, String)>>,
) -> Result<Style, DiagramError> {
    let mut style = Style::default();
    // CSS 函数的逗号属于同一属性；即使不支持该颜色也保留完整诊断范围。
    for item in split_style_items(text) {
        let Some((key, value)) = item.split_once(':') else {
            return Err(syntax(at..at + text.len(), "style_invalid_property"));
        };
        let value = value.trim();
        let key = key.trim();
        let parsed = match key {
            "fill" | "stroke" | "color" => Color::parse_css(value).is_some(),
            "stroke-width" => parse_px(value).is_some_and(|width| width >= 0.0),
            "stroke-dasharray" => parse_dasharray(value).is_some(),
            _ => false,
        };
        if !parsed {
            let offset = item.as_ptr() as usize - text.as_ptr() as usize;
            let range = at + offset..at + offset + item.len();
            // 范围外属性只作可诊断降级，保留已支持属性和原图结构。
            if let Some(warnings) = warnings.as_deref_mut() {
                warnings.push((range, format!("ignored_style_property:{key}")));
            }
            continue;
        }
        match key {
            "fill" => style.fill = Some(value.into()),
            "stroke" => style.stroke = Some(value.into()),
            "color" => style.color = Some(value.into()),
            "stroke-width" => style.stroke_width = parse_px(value),
            "stroke-dasharray" => style.stroke_dasharray = parse_dasharray(value),
            _ => unreachable!(),
        }
    }
    Ok(style)
}

fn parse_px(value: &str) -> Option<f64> {
    value
        .trim()
        .strip_suffix("px")
        .unwrap_or(value.trim())
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn parse_dasharray(value: &str) -> Option<Vec<f64>> {
    let mut values = Vec::new();
    for part in value
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
    {
        if values.len() >= crate::graph_layout::MAX_DASHARRAY_LEN {
            return None;
        }
        let parsed = parse_px(part)?;
        if parsed < 0.0 {
            return None;
        }
        values.push(parsed);
    }
    crate::graph_layout::normalize_dasharray(&values)
}
