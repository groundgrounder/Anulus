//! Mermaid `architecture-beta` / `architecture`（云与服务架构图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::{is_id_char, scan_shape_body, unquote};
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// 分组最大嵌套深度，防止极端循环或过深嵌套。
pub const MAX_ARCH_GROUP_DEPTH: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchitectureIcon {
    Cloud,
    Server,
    Database,
    Disk,
    Internet,
    Custom(String),
}

impl ArchitectureIcon {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cloud" => Self::Cloud,
            "server" => Self::Server,
            "database" => Self::Database,
            "disk" => Self::Disk,
            "internet" => Self::Internet,
            other => Self::Custom(other.to_owned()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchitecturePort {
    Left,
    Right,
    Top,
    Bottom,
}

impl ArchitecturePort {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "L" => Some(Self::Left),
            "R" => Some(Self::Right),
            "T" => Some(Self::Top),
            "B" => Some(Self::Bottom),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchitectureArrow {
    None,
    Forward,
    Backward,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureGroup {
    pub id: String,
    pub icon: Option<ArchitectureIcon>,
    pub label: String,
    pub parent: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureService {
    pub id: String,
    pub icon: Option<ArchitectureIcon>,
    pub label: String,
    pub group: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureJunction {
    pub id: String,
    pub group: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureEdge {
    pub from: String,
    pub from_port: ArchitecturePort,
    pub from_group: bool,
    pub to: String,
    pub to_port: ArchitecturePort,
    pub to_group: bool,
    pub arrow: ArchitectureArrow,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchitectureDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub groups: Vec<ArchitectureGroup>,
    pub services: Vec<ArchitectureService>,
    pub junctions: Vec<ArchitectureJunction>,
    pub edges: Vec<ArchitectureEdge>,
    pub source_range: Range<usize>,
}

impl ArchitectureDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for g in &mut self.groups {
            g.source_range = map(g.source_range.clone());
        }
        for s in &mut self.services {
            s.source_range = map(s.source_range.clone());
        }
        for j in &mut self.junctions {
            j.source_range = map(j.source_range.clone());
        }
        for e in &mut self.edges {
            e.source_range = map(e.source_range.clone());
        }
    }
}

pub(crate) fn is_architecture_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("architecture-beta" | "architecture")
    )
}

pub(crate) fn parse(source: &str) -> Result<ArchitectureDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut groups: Vec<ArchitectureGroup> = Vec::new();
    let mut services: Vec<ArchitectureService> = Vec::new();
    let mut junctions: Vec<ArchitectureJunction> = Vec::new();
    let mut edges: Vec<ArchitectureEdge> = Vec::new();
    let mut all_ids: HashSet<String> = HashSet::new();
    let mut group_ids: HashMap<String, Option<String>> = HashMap::new();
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
            let rest = strip_keyword(line.text, "architecture-beta")
                .or_else(|| strip_keyword(line.text, "architecture"))
                .ok_or_else(|| line.error("expected_architecture_header"))?;
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_architecture_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_architecture_title"));
            }
            let parsed = unquote(raw_t);
            if parsed.is_empty() {
                return Err(line.error("empty_architecture_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "group") {
            let (id, icon, label, parent) = parse_node_decl(rest.trim(), line)?;
            if !all_ids.insert(id.clone()) {
                return Err(line.error("duplicate_architecture_id"));
            }
            group_ids.insert(id.clone(), parent.clone());
            groups.push(ArchitectureGroup {
                id,
                icon,
                label,
                parent,
                source_range: line.range(),
            });
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "service") {
            let (id, icon, label, group) = parse_node_decl(rest.trim(), line)?;
            if !all_ids.insert(id.clone()) {
                return Err(line.error("duplicate_architecture_id"));
            }
            services.push(ArchitectureService {
                id,
                icon,
                label,
                group,
                source_range: line.range(),
            });
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "junction") {
            let (id, group) = parse_junction_decl(rest.trim(), line)?;
            if !all_ids.insert(id.clone()) {
                return Err(line.error("duplicate_architecture_id"));
            }
            junctions.push(ArchitectureJunction {
                id,
                group,
                source_range: line.range(),
            });
            continue;
        }

        if let Some(edge) = try_parse_edge(line)? {
            edges.push(edge);
            continue;
        }

        return Err(line.error("invalid_architecture_statement"));
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_architecture_header"));
    };
    if groups.is_empty() && services.is_empty() && junctions.is_empty() {
        return Err(syntax(header_range, "empty_architecture_diagram"));
    }

    // 校验所有 `in parent` 引用存在且分组无环、深度有界。
    for group in &groups {
        if let Some(parent) = &group.parent
            && !group_ids.contains_key(parent)
        {
            return Err(syntax(
                group.source_range.clone(),
                "unknown_architecture_group",
            ));
        }
        let mut cursor = group.parent.as_deref();
        let mut depth = 0usize;
        let mut visited: HashSet<&str> = HashSet::new();
        visited.insert(group.id.as_str());
        while let Some(p) = cursor {
            if !visited.insert(p) {
                return Err(syntax(
                    group.source_range.clone(),
                    "cyclic_architecture_group",
                ));
            }
            depth += 1;
            if depth > MAX_ARCH_GROUP_DEPTH {
                return Err(syntax(
                    group.source_range.clone(),
                    "architecture_group_too_deep",
                ));
            }
            cursor = group_ids.get(p).and_then(|opt| opt.as_deref());
        }
    }

    for svc in &services {
        if let Some(group) = &svc.group
            && !group_ids.contains_key(group)
        {
            return Err(syntax(
                svc.source_range.clone(),
                "unknown_architecture_group",
            ));
        }
    }
    for j in &junctions {
        if let Some(group) = &j.group
            && !group_ids.contains_key(group)
        {
            return Err(syntax(j.source_range.clone(), "unknown_architecture_group"));
        }
    }
    for edge in &edges {
        if !all_ids.contains(&edge.from) || !all_ids.contains(&edge.to) {
            return Err(syntax(
                edge.source_range.clone(),
                "unknown_architecture_edge_node",
            ));
        }
    }

    Ok(ArchitectureDiagram {
        title,
        title_range,
        groups,
        services,
        junctions,
        edges,
        source_range: header_range.start..source.len(),
    })
}

type NodeDecl = (String, Option<ArchitectureIcon>, String, Option<String>);

fn parse_node_decl(text: &str, line: Line<'_>) -> Result<NodeDecl, DiagramError> {
    let mut cursor = 0;
    let id = read_arch_id(text, &mut cursor)
        .ok_or_else(|| line.error("invalid_architecture_id"))?
        .to_owned();

    let mut icon = None;
    if text[cursor..].starts_with('(') {
        let Some(close) = scan_shape_body(text, cursor + 1, ")") else {
            return Err(line.error("unclosed_architecture_icon"));
        };
        let raw_icon = text[cursor + 1..close].trim();
        if !raw_icon.is_empty() {
            icon = Some(ArchitectureIcon::parse(raw_icon));
        }
        cursor = close + 1;
    }

    let mut label = id.clone();
    if text[cursor..].starts_with('[') {
        let Some(close) = scan_shape_body(text, cursor + 1, "]") else {
            return Err(line.error("unclosed_architecture_label"));
        };
        let parsed = unquote(&text[cursor + 1..close]);
        if !parsed.is_empty() {
            label = parsed;
        }
        cursor = close + 1;
    }

    let rest = text[cursor..].trim();
    let parent = if rest.is_empty() {
        None
    } else if let Some(after_in) = strip_keyword(rest, "in") {
        let p = after_in.trim();
        if p.is_empty() || !p.chars().all(is_id_char) {
            return Err(line.error("invalid_architecture_parent"));
        }
        Some(p.to_owned())
    } else {
        return Err(line.error("invalid_architecture_decl_tail"));
    };

    Ok((id, icon, label, parent))
}

fn parse_junction_decl(
    text: &str,
    line: Line<'_>,
) -> Result<(String, Option<String>), DiagramError> {
    let mut cursor = 0;
    let id = read_arch_id(text, &mut cursor)
        .ok_or_else(|| line.error("invalid_architecture_junction_id"))?
        .to_owned();
    let rest = text[cursor..].trim();
    let group = if rest.is_empty() {
        None
    } else if let Some(after_in) = strip_keyword(rest, "in") {
        let p = after_in.trim();
        if p.is_empty() || !p.chars().all(is_id_char) {
            return Err(line.error("invalid_architecture_parent"));
        }
        Some(p.to_owned())
    } else {
        return Err(line.error("invalid_architecture_junction_tail"));
    };
    Ok((id, group))
}

fn try_parse_edge(line: Line<'_>) -> Result<Option<ArchitectureEdge>, DiagramError> {
    let text = line.text;
    // 查找最长的箭头标记，顺序：`<-->` -> `-->` -> `<--` -> `--`
    let arrows = [
        ("<-->", ArchitectureArrow::Both),
        ("-->", ArchitectureArrow::Forward),
        ("<--", ArchitectureArrow::Backward),
        ("--", ArchitectureArrow::None),
    ];
    let mut found: Option<(usize, usize, ArchitectureArrow)> = None;
    for (tok, kind) in arrows {
        if let Some(pos) = outside_quotes(text, tok) {
            // 避免把单 `-` 或节点名中的连字符误当 `--`，要求两侧均有 `:` 端口声明。
            if text[..pos].contains(':') && text[pos + tok.len()..].contains(':') {
                found = Some((pos, tok.len(), kind));
                break;
            }
        }
    }
    let Some((pos, len, arrow)) = found else {
        return Ok(None);
    };

    let left = text[..pos].trim();
    let right = text[pos + len..].trim();
    let (from, from_port, from_group) = parse_left_endpoint(left, line)?;
    let (to, to_port, to_group) = parse_right_endpoint(right, line)?;

    Ok(Some(ArchitectureEdge {
        from,
        from_port,
        from_group,
        to,
        to_port,
        to_group,
        arrow,
        source_range: line.range(),
    }))
}

/// 左侧端点：`id:dir`、`id{group}:dir`、`id:dir{group}`
fn parse_left_endpoint(
    raw: &str,
    line: Line<'_>,
) -> Result<(String, ArchitecturePort, bool), DiagramError> {
    let (id_part, dir_part) = raw
        .split_once(':')
        .ok_or_else(|| line.error("invalid_architecture_edge_left"))?;
    let (id, g1) = strip_group_modifier(id_part.trim(), line)?;
    let (dir_str, g2) = strip_group_modifier(dir_part.trim(), line)?;
    if id.is_empty() || !id.chars().all(is_id_char) {
        return Err(line.error("invalid_architecture_edge_left"));
    }
    let port =
        ArchitecturePort::parse(dir_str).ok_or_else(|| line.error("invalid_architecture_port"))?;
    Ok((id.to_owned(), port, g1 || g2))
}

/// 右侧端点：`dir:id`、`dir:id{group}`、`dir{group}:id`
fn parse_right_endpoint(
    raw: &str,
    line: Line<'_>,
) -> Result<(String, ArchitecturePort, bool), DiagramError> {
    let (dir_part, id_part) = raw
        .split_once(':')
        .ok_or_else(|| line.error("invalid_architecture_edge_right"))?;
    let (dir_str, g1) = strip_group_modifier(dir_part.trim(), line)?;
    let (id, g2) = strip_group_modifier(id_part.trim(), line)?;
    if id.is_empty() || !id.chars().all(is_id_char) {
        return Err(line.error("invalid_architecture_edge_right"));
    }
    let port =
        ArchitecturePort::parse(dir_str).ok_or_else(|| line.error("invalid_architecture_port"))?;
    Ok((id.to_owned(), port, g1 || g2))
}

fn strip_group_modifier<'a>(raw: &'a str, line: Line<'_>) -> Result<(&'a str, bool), DiagramError> {
    if let Some(brace) = raw.find('{') {
        let Some(rest) = raw[brace..].strip_prefix('{') else {
            return Err(line.error("invalid_architecture_modifier"));
        };
        let Some(inner) = rest.strip_suffix('}') else {
            return Err(line.error("unclosed_architecture_modifier"));
        };
        if !inner.trim().eq_ignore_ascii_case("group") {
            return Err(line.error("invalid_architecture_modifier"));
        }
        return Ok((raw[..brace].trim(), true));
    }
    Ok((raw, false))
}

fn read_arch_id<'a>(text: &'a str, cursor: &mut usize) -> Option<&'a str> {
    let start = *cursor;
    let mut end = start;
    while end < text.len() {
        let ch = text[end..].chars().next()?;
        if !is_id_char(ch) {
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
