//! Mermaid `C4Context` / `C4Container` / `C4Component` / `C4Dynamic` / `C4Deployment`
//! 抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::collections::HashSet;
use std::ops::Range;

/// C4 边界最大嵌套深度，防止极端输入栈溢出。
pub const MAX_C4_DEPTH: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C4DiagramKind {
    Context,
    Container,
    Component,
    Dynamic,
    Deployment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C4ElementKind {
    Person,
    PersonExt,
    System,
    SystemExt,
    SystemDb,
    SystemDbExt,
    SystemQueue,
    SystemQueueExt,
    Container,
    ContainerExt,
    ContainerDb,
    ContainerDbExt,
    ContainerQueue,
    ContainerQueueExt,
    Component,
    ComponentExt,
    ComponentDb,
    ComponentDbExt,
    ComponentQueue,
    ComponentQueueExt,
    Node,
}

impl C4ElementKind {
    pub const fn is_external(self) -> bool {
        matches!(
            self,
            Self::PersonExt
                | Self::SystemExt
                | Self::SystemDbExt
                | Self::SystemQueueExt
                | Self::ContainerExt
                | Self::ContainerDbExt
                | Self::ContainerQueueExt
                | Self::ComponentExt
                | Self::ComponentDbExt
                | Self::ComponentQueueExt
        )
    }

    pub const fn is_person(self) -> bool {
        matches!(self, Self::Person | Self::PersonExt)
    }

    pub const fn is_database(self) -> bool {
        matches!(
            self,
            Self::SystemDb
                | Self::SystemDbExt
                | Self::ContainerDb
                | Self::ContainerDbExt
                | Self::ComponentDb
                | Self::ComponentDbExt
        )
    }

    pub const fn is_queue(self) -> bool {
        matches!(
            self,
            Self::SystemQueue
                | Self::SystemQueueExt
                | Self::ContainerQueue
                | Self::ContainerQueueExt
                | Self::ComponentQueue
                | Self::ComponentQueueExt
        )
    }

    pub const fn has_tech_positional(self) -> bool {
        matches!(
            self,
            Self::Container
                | Self::ContainerExt
                | Self::ContainerDb
                | Self::ContainerDbExt
                | Self::ContainerQueue
                | Self::ContainerQueueExt
                | Self::Component
                | Self::ComponentExt
                | Self::ComponentDb
                | Self::ComponentDbExt
                | Self::ComponentQueue
                | Self::ComponentQueueExt
                | Self::Node
        )
    }

    pub const fn stereotype(self) -> &'static str {
        match self {
            Self::Person => "Person",
            Self::PersonExt => "External Person",
            Self::System => "Software System",
            Self::SystemExt => "External System",
            Self::SystemDb => "System Database",
            Self::SystemDbExt => "External Database",
            Self::SystemQueue => "System Queue",
            Self::SystemQueueExt => "External Queue",
            Self::Container => "Container",
            Self::ContainerExt => "External Container",
            Self::ContainerDb => "Database",
            Self::ContainerDbExt => "External Database",
            Self::ContainerQueue => "Message Queue",
            Self::ContainerQueueExt => "External Queue",
            Self::Component => "Component",
            Self::ComponentExt => "External Component",
            Self::ComponentDb => "Component DB",
            Self::ComponentDbExt => "External Component DB",
            Self::ComponentQueue => "Component Queue",
            Self::ComponentQueueExt => "External Queue",
            Self::Node => "Deployment Node",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C4BoundaryKind {
    Enterprise,
    System,
    Container,
    Generic,
    DeploymentNode,
}

impl C4BoundaryKind {
    pub const fn default_type(self) -> &'static str {
        match self {
            Self::Enterprise => "Enterprise",
            Self::System => "System",
            Self::Container => "Container",
            Self::Generic => "Boundary",
            Self::DeploymentNode => "Deployment Node",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C4RelDirection {
    Auto,
    Up,
    Down,
    Left,
    Right,
    Back,
    Bi,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct C4Element {
    pub alias: String,
    pub label: String,
    pub tech: Option<String>,
    pub descr: Option<String>,
    pub kind: C4ElementKind,
    pub boundary: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct C4Boundary {
    pub alias: String,
    pub label: String,
    pub boundary_type: Option<String>,
    pub kind: C4BoundaryKind,
    pub parent: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct C4Relation {
    pub from: String,
    pub to: String,
    pub label: String,
    pub tech: Option<String>,
    pub direction: C4RelDirection,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct C4Diagram {
    pub kind: C4DiagramKind,
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub boundaries: Vec<C4Boundary>,
    pub elements: Vec<C4Element>,
    pub relations: Vec<C4Relation>,
    pub source_range: Range<usize>,
}

impl C4Diagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for b in &mut self.boundaries {
            b.source_range = map(b.source_range.clone());
        }
        for el in &mut self.elements {
            el.source_range = map(el.source_range.clone());
        }
        for rel in &mut self.relations {
            rel.source_range = map(rel.source_range.clone());
        }
    }
}

pub(crate) fn is_c4_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("C4Context" | "C4Container" | "C4Component" | "C4Dynamic" | "C4Deployment")
    )
}

struct OpenBoundary {
    index: usize,
    alias: String,
    brace_opened: bool,
}

pub(crate) fn parse(source: &str) -> Result<C4Diagram, DiagramError> {
    let mut directive = false;
    let mut header_info: Option<(C4DiagramKind, Range<usize>)> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut boundaries: Vec<C4Boundary> = Vec::new();
    let mut elements: Vec<C4Element> = Vec::new();
    let mut relations: Vec<C4Relation> = Vec::new();
    let mut all_aliases: HashSet<String> = HashSet::new();
    let mut stack: Vec<OpenBoundary> = Vec::new();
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

        if header_info.is_none() {
            let (kind, rest) =
                parse_c4_header(line.text).ok_or_else(|| line.error("expected_c4_header"))?;
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_c4_header"));
            }
            header_info = Some((kind, line.range()));
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        let mut text = line.text;
        if let Some(top) = stack.last_mut()
            && !top.brace_opened
        {
            if let Some(after_open) = text.strip_prefix('{') {
                top.brace_opened = true;
                text = after_open.trim();
                if text.is_empty() {
                    continue;
                }
            } else {
                return Err(line.error("expected_c4_boundary_open_brace"));
            }
        }

        if text == "}" {
            let Some(closed) = stack.pop() else {
                return Err(line.error("unexpected_c4_close_brace"));
            };
            boundaries[closed.index].source_range.end = line.range().end;
            continue;
        }

        if let Some(rest) = strip_keyword(text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_c4_title"));
            }
            let parsed = unquote_c4(raw_t);
            if parsed.is_empty() {
                return Err(line.error("empty_c4_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        let Some((macro_name, args_raw, trailing)) = split_macro_call(text, line)? else {
            return Err(line.error("invalid_c4_statement"));
        };

        if is_ignored_c4_directive(macro_name) {
            continue;
        }

        let args = parse_macro_args(args_raw, line)?;

        if let Some(b_kind) = match_boundary_macro(macro_name) {
            if stack.len() >= MAX_C4_DEPTH {
                return Err(line.error("c4_boundary_too_deep"));
            }
            let (alias, label, b_type) = extract_boundary_args(&args, line)?;
            if !all_aliases.insert(alias.clone()) {
                return Err(line.error("duplicate_c4_alias"));
            }
            let parent = stack.last().map(|b| b.alias.clone());
            let idx = boundaries.len();
            boundaries.push(C4Boundary {
                alias: alias.clone(),
                label,
                boundary_type: b_type,
                kind: b_kind,
                parent,
                source_range: line.range(),
            });
            let trail = trailing.trim();
            if trail == "{}" {
                // 空边界块已立即闭合
            } else if trail == "{" {
                stack.push(OpenBoundary {
                    index: idx,
                    alias,
                    brace_opened: true,
                });
            } else if trail.is_empty() {
                stack.push(OpenBoundary {
                    index: idx,
                    alias,
                    brace_opened: false,
                });
            } else {
                return Err(line.error("invalid_c4_boundary_tail"));
            }
            continue;
        }

        if !trailing.trim().is_empty() {
            return Err(line.error("unexpected_c4_trailing_tokens"));
        }

        if let Some(el_kind) = match_element_macro(macro_name) {
            let (alias, label, tech, descr) = extract_element_args(el_kind, &args, line)?;
            if !all_aliases.insert(alias.clone()) {
                return Err(line.error("duplicate_c4_alias"));
            }
            let boundary = stack.last().map(|b| b.alias.clone());
            elements.push(C4Element {
                alias,
                label,
                tech,
                descr,
                kind: el_kind,
                boundary,
                source_range: line.range(),
            });
            continue;
        }

        if let Some((rel_dir, is_indexed)) = match_relation_macro(macro_name) {
            let (from, to, label, tech) = extract_relation_args(&args, is_indexed, line)?;
            relations.push(C4Relation {
                from,
                to,
                label,
                tech,
                direction: rel_dir,
                source_range: line.range(),
            });
            continue;
        }

        return Err(line.error("unknown_c4_macro"));
    }

    let Some((kind, header_range)) = header_info else {
        return Err(syntax(0..0, "missing_c4_header"));
    };
    if let Some(unclosed) = stack.pop() {
        return Err(syntax(
            boundaries[unclosed.index].source_range.clone(),
            "unclosed_c4_boundary",
        ));
    }
    if elements.is_empty() {
        return Err(syntax(header_range, "empty_c4_diagram"));
    }

    for rel in &relations {
        if !all_aliases.contains(&rel.from) || !all_aliases.contains(&rel.to) {
            return Err(syntax(rel.source_range.clone(), "unknown_c4_relation_node"));
        }
    }

    Ok(C4Diagram {
        kind,
        title,
        title_range,
        boundaries,
        elements,
        relations,
        source_range: header_range.start..source.len(),
    })
}

fn parse_c4_header(text: &str) -> Option<(C4DiagramKind, &str)> {
    let headers = [
        ("C4Context", C4DiagramKind::Context),
        ("C4Container", C4DiagramKind::Container),
        ("C4Component", C4DiagramKind::Component),
        ("C4Dynamic", C4DiagramKind::Dynamic),
        ("C4Deployment", C4DiagramKind::Deployment),
    ];
    for (kw, kind) in headers {
        if let Some(rest) = strip_keyword(text, kw) {
            return Some((kind, rest));
        }
    }
    None
}

fn is_ignored_c4_directive(name: &str) -> bool {
    matches!(
        name,
        "UpdateLayoutConfig"
            | "UpdateElementStyle"
            | "UpdateRelStyle"
            | "UpdateBoundaryStyle"
            | "ShowLegend"
            | "SetPropertyHeader"
            | "AddProperty"
            | "AddElementTag"
            | "AddRelTag"
            | "AddBoundaryTag"
            | "WithoutPropertyHeader"
    )
}

fn match_boundary_macro(name: &str) -> Option<C4BoundaryKind> {
    match name {
        "Enterprise_Boundary" => Some(C4BoundaryKind::Enterprise),
        "System_Boundary" => Some(C4BoundaryKind::System),
        "Container_Boundary" => Some(C4BoundaryKind::Container),
        "Boundary" => Some(C4BoundaryKind::Generic),
        "Deployment_Node" | "Deployment_Node_L" | "Deployment_Node_R" => {
            Some(C4BoundaryKind::DeploymentNode)
        }
        _ => None,
    }
}

fn match_element_macro(name: &str) -> Option<C4ElementKind> {
    match name {
        "Person" => Some(C4ElementKind::Person),
        "Person_Ext" => Some(C4ElementKind::PersonExt),
        "System" => Some(C4ElementKind::System),
        "System_Ext" => Some(C4ElementKind::SystemExt),
        "SystemDb" => Some(C4ElementKind::SystemDb),
        "SystemDb_Ext" => Some(C4ElementKind::SystemDbExt),
        "SystemQueue" => Some(C4ElementKind::SystemQueue),
        "SystemQueue_Ext" => Some(C4ElementKind::SystemQueueExt),
        "Container" => Some(C4ElementKind::Container),
        "Container_Ext" => Some(C4ElementKind::ContainerExt),
        "ContainerDb" => Some(C4ElementKind::ContainerDb),
        "ContainerDb_Ext" => Some(C4ElementKind::ContainerDbExt),
        "ContainerQueue" => Some(C4ElementKind::ContainerQueue),
        "ContainerQueue_Ext" => Some(C4ElementKind::ContainerQueueExt),
        "Component" => Some(C4ElementKind::Component),
        "Component_Ext" => Some(C4ElementKind::ComponentExt),
        "ComponentDb" => Some(C4ElementKind::ComponentDb),
        "ComponentDb_Ext" => Some(C4ElementKind::ComponentDbExt),
        "ComponentQueue" => Some(C4ElementKind::ComponentQueue),
        "ComponentQueue_Ext" => Some(C4ElementKind::ComponentQueueExt),
        "Node" | "Node_L" | "Node_R" => Some(C4ElementKind::Node),
        _ => None,
    }
}

fn match_relation_macro(name: &str) -> Option<(C4RelDirection, bool)> {
    match name {
        "Rel" => Some((C4RelDirection::Auto, false)),
        "Rel_U" | "Rel_Up" => Some((C4RelDirection::Up, false)),
        "Rel_D" | "Rel_Down" => Some((C4RelDirection::Down, false)),
        "Rel_L" | "Rel_Left" => Some((C4RelDirection::Left, false)),
        "Rel_R" | "Rel_Right" => Some((C4RelDirection::Right, false)),
        "Rel_Back" => Some((C4RelDirection::Back, false)),
        "BiRel" | "BiRel_U" | "BiRel_D" | "BiRel_L" | "BiRel_R" => {
            Some((C4RelDirection::Bi, false))
        }
        "RelIndex" => Some((C4RelDirection::Auto, true)),
        _ => None,
    }
}

fn split_macro_call<'a>(
    text: &'a str,
    line: Line<'_>,
) -> Result<Option<(&'a str, &'a str, &'a str)>, DiagramError> {
    let Some(open) = text.find('(') else {
        return Ok(None);
    };
    let name = text[..open].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Ok(None);
    }
    let mut quoted = false;
    let mut quote_ch = '"';
    let mut escaped = false;
    let mut depth = 0usize;
    let mut close = None;
    for (rel, ch) in text[open + 1..].char_indices() {
        let idx = open + 1 + rel;
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote_ch {
                quoted = false;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quoted = true;
            quote_ch = ch;
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                close = Some(idx);
                break;
            }
            depth -= 1;
        }
    }
    let Some(close) = close else {
        return Err(line.error("unclosed_c4_macro_call"));
    };
    Ok(Some((name, &text[open + 1..close], &text[close + 1..])))
}

struct ParsedArgs {
    positional: Vec<String>,
    named: Vec<(String, String)>,
}

fn parse_macro_args(raw: &str, line: Line<'_>) -> Result<ParsedArgs, DiagramError> {
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut quote_ch = '"';
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote_ch {
                quoted = false;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quoted = true;
            quote_ch = ch;
        } else if ch == ',' {
            parts.push(&raw[start..idx]);
            start = idx + 1;
        }
    }
    if quoted {
        return Err(line.error("unclosed_c4_string_arg"));
    }
    if !raw[start..].trim().is_empty() || !parts.is_empty() {
        parts.push(&raw[start..]);
    }

    let mut positional = Vec::new();
    let mut named = Vec::new();
    for part in parts {
        let p = part.trim();
        if let Some(after_dollar) = p.strip_prefix('$')
            && let Some((k, v)) = after_dollar.split_once('=')
        {
            let key = k.trim().to_ascii_lowercase();
            let val = unquote_c4(v.trim());
            named.push((key, val));
            continue;
        }
        positional.push(unquote_c4(p));
    }
    Ok(ParsedArgs { positional, named })
}

fn find_named(args: &ParsedArgs, keys: &[&str]) -> Option<String> {
    args.named
        .iter()
        .find(|(k, _)| keys.iter().any(|target| k == target))
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
}

fn extract_boundary_args(
    args: &ParsedArgs,
    line: Line<'_>,
) -> Result<(String, String, Option<String>), DiagramError> {
    let alias = args
        .positional
        .first()
        .cloned()
        .or_else(|| find_named(args, &["alias"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_boundary_alias"))?;
    let label = args
        .positional
        .get(1)
        .cloned()
        .or_else(|| find_named(args, &["label"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_boundary_label"))?;
    let b_type = find_named(args, &["type", "techn", "tech"])
        .or_else(|| args.positional.get(2).cloned().filter(|s| !s.is_empty()));
    Ok((alias, label, b_type))
}

fn extract_element_args(
    kind: C4ElementKind,
    args: &ParsedArgs,
    line: Line<'_>,
) -> Result<(String, String, Option<String>, Option<String>), DiagramError> {
    let alias = args
        .positional
        .first()
        .cloned()
        .or_else(|| find_named(args, &["alias"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_element_alias"))?;
    let label = args
        .positional
        .get(1)
        .cloned()
        .or_else(|| find_named(args, &["label"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_element_label"))?;

    let (pos_tech, pos_descr) = if kind.has_tech_positional() {
        (
            args.positional.get(2).cloned().filter(|s| !s.is_empty()),
            args.positional.get(3).cloned().filter(|s| !s.is_empty()),
        )
    } else {
        (
            None,
            args.positional.get(2).cloned().filter(|s| !s.is_empty()),
        )
    };

    let tech = find_named(args, &["techn", "tech", "type"]).or(pos_tech);
    let descr = find_named(args, &["descr", "description"]).or(pos_descr);
    Ok((alias, label, tech, descr))
}

fn extract_relation_args(
    args: &ParsedArgs,
    is_indexed: bool,
    line: Line<'_>,
) -> Result<(String, String, String, Option<String>), DiagramError> {
    let offset = usize::from(is_indexed);
    let index_prefix = if is_indexed {
        args.positional.first().cloned().filter(|s| !s.is_empty())
    } else {
        None
    };
    let from = args
        .positional
        .get(offset)
        .cloned()
        .or_else(|| find_named(args, &["from"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_rel_from"))?;
    let to = args
        .positional
        .get(offset + 1)
        .cloned()
        .or_else(|| find_named(args, &["to"]))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| line.error("missing_c4_rel_to"))?;
    let raw_label = find_named(args, &["label"])
        .or_else(|| args.positional.get(offset + 2).cloned())
        .unwrap_or_default();
    let label = match index_prefix {
        Some(idx) if !raw_label.is_empty() => format!("{idx}. {raw_label}"),
        Some(idx) => idx,
        None => raw_label,
    };
    let tech = find_named(args, &["techn", "tech"]).or_else(|| {
        args.positional
            .get(offset + 3)
            .cloned()
            .filter(|s| !s.is_empty())
    });
    Ok((from, to, label, tech))
}

fn unquote_c4(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    unescape(inner).replace("<br/>", "\n").replace("<br>", "\n")
}
