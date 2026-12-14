//! Mermaid `requirementDiagram`（需求追踪图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::collections::HashSet;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequirementKind {
    Requirement,
    FunctionalRequirement,
    InterfaceRequirement,
    PerformanceRequirement,
    PhysicalRequirement,
    DesignConstraint,
}

impl RequirementKind {
    pub const fn stereotype(self) -> &'static str {
        match self {
            Self::Requirement => "«Requirement»",
            Self::FunctionalRequirement => "«Functional Requirement»",
            Self::InterfaceRequirement => "«Interface Requirement»",
            Self::PerformanceRequirement => "«Performance Requirement»",
            Self::PhysicalRequirement => "«Physical Requirement»",
            Self::DesignConstraint => "«Design Constraint»",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequirementRisk {
    Low,
    Medium,
    High,
}

impl RequirementRisk {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequirementVerifyMethod {
    Analysis,
    Inspection,
    Test,
    Demonstration,
}

impl RequirementVerifyMethod {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Analysis => "Analysis",
            Self::Inspection => "Inspection",
            Self::Test => "Test",
            Self::Demonstration => "Demonstration",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequirementItem {
    pub name: String,
    pub kind: RequirementKind,
    pub id: Option<String>,
    pub text: Option<String>,
    pub risk: Option<RequirementRisk>,
    pub verify_method: Option<RequirementVerifyMethod>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequirementElement {
    pub name: String,
    pub element_type: Option<String>,
    pub doc_ref: Option<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequirementRelKind {
    Satisfies,
    Verifies,
    Derives,
    Traces,
    Refines,
    Contains,
    Copies,
}

impl RequirementRelKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Satisfies => "«satisfies»",
            Self::Verifies => "«verifies»",
            Self::Derives => "«derives»",
            Self::Traces => "«traces»",
            Self::Refines => "«refines»",
            Self::Contains => "«contains»",
            Self::Copies => "«copies»",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequirementRelation {
    pub from: String,
    pub to: String,
    pub kind: RequirementRelKind,
    /// `true` 表示源码写作 `from <- rel - to`（箭头指向 `from`）。
    pub reversed: bool,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequirementDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub requirements: Vec<RequirementItem>,
    pub elements: Vec<RequirementElement>,
    pub relations: Vec<RequirementRelation>,
    pub source_range: Range<usize>,
}

impl RequirementDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for req in &mut self.requirements {
            req.source_range = map(req.source_range.clone());
        }
        for el in &mut self.elements {
            el.source_range = map(el.source_range.clone());
        }
        for rel in &mut self.relations {
            rel.source_range = map(rel.source_range.clone());
        }
    }
}

pub(crate) fn is_requirement_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("requirementDiagram")
}

enum OpenBlock {
    Requirement(RequirementItem),
    Element(RequirementElement),
}

pub(crate) fn parse(source: &str) -> Result<RequirementDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut requirements: Vec<RequirementItem> = Vec::new();
    let mut elements: Vec<RequirementElement> = Vec::new();
    let mut relations: Vec<RequirementRelation> = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut open: Option<(OpenBlock, bool)> = None; // (block, brace_opened)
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
            let Some(rest) = strip_keyword(line.text, "requirementDiagram") else {
                return Err(line.error("expected_requirement_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_requirement_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some((ref mut block, ref mut brace_opened)) = open {
            let mut text = line.text;
            if !*brace_opened {
                if let Some(after_open) = text.strip_prefix('{') {
                    *brace_opened = true;
                    text = after_open.trim();
                    if text.is_empty() {
                        continue;
                    }
                } else {
                    return Err(line.error("expected_requirement_open_brace"));
                }
            }

            if text == "}" {
                let (finished, _) = open.take().unwrap();
                push_finished_block(finished, line.range().end, &mut requirements, &mut elements);
                continue;
            }

            let closes_inline = text.ends_with('}');
            let body = if closes_inline {
                text[..text.len() - 1].trim()
            } else {
                text
            };
            if !body.is_empty() {
                apply_block_property(block, body, line)?;
            }
            if closes_inline {
                let (finished, _) = open.take().unwrap();
                push_finished_block(finished, line.range().end, &mut requirements, &mut elements);
            }
            continue;
        }

        if line.text == "}" {
            return Err(line.error("unexpected_requirement_close_brace"));
        }

        if strip_keyword(line.text, "style").is_some()
            || strip_keyword(line.text, "classDef").is_some()
            || strip_keyword(line.text, "class").is_some()
            || strip_keyword(line.text, "direction").is_some()
        {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_requirement_title"));
            }
            let parsed = unquote_req(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_requirement_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some((kind, rest)) = match_requirement_keyword(line.text) {
            let (name, opened, inline_closed) = parse_block_header(rest, line)?;
            if !seen_names.insert(name.clone()) {
                return Err(line.error("duplicate_requirement_name"));
            }
            let item = RequirementItem {
                name,
                kind,
                id: None,
                text: None,
                risk: None,
                verify_method: None,
                source_range: line.range(),
            };
            if inline_closed {
                requirements.push(item);
            } else {
                open = Some((OpenBlock::Requirement(item), opened));
            }
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "element") {
            let (name, opened, inline_closed) = parse_block_header(rest, line)?;
            if !seen_names.insert(name.clone()) {
                return Err(line.error("duplicate_requirement_name"));
            }
            let el = RequirementElement {
                name,
                element_type: None,
                doc_ref: None,
                source_range: line.range(),
            };
            if inline_closed {
                elements.push(el);
            } else {
                open = Some((OpenBlock::Element(el), opened));
            }
            continue;
        }

        if let Some(rel) = try_parse_relation(line)? {
            relations.push(rel);
            continue;
        }

        return Err(line.error("invalid_requirement_statement"));
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_requirement_header"));
    };
    if let Some((unclosed, _)) = open {
        let range = match unclosed {
            OpenBlock::Requirement(r) => r.source_range,
            OpenBlock::Element(e) => e.source_range,
        };
        return Err(syntax(range, "unclosed_requirement_block"));
    }
    if requirements.is_empty() && elements.is_empty() {
        return Err(syntax(header_range, "empty_requirement_diagram"));
    }

    for rel in &relations {
        if !seen_names.contains(&rel.from) || !seen_names.contains(&rel.to) {
            return Err(syntax(
                rel.source_range.clone(),
                "unknown_requirement_relation_node",
            ));
        }
    }

    Ok(RequirementDiagram {
        title,
        title_range,
        requirements,
        elements,
        relations,
        source_range: header_range.start..source.len(),
    })
}

fn push_finished_block(
    block: OpenBlock,
    end: usize,
    requirements: &mut Vec<RequirementItem>,
    elements: &mut Vec<RequirementElement>,
) {
    match block {
        OpenBlock::Requirement(mut req) => {
            req.source_range.end = end;
            requirements.push(req);
        }
        OpenBlock::Element(mut el) => {
            el.source_range.end = end;
            elements.push(el);
        }
    }
}

fn match_requirement_keyword(text: &str) -> Option<(RequirementKind, &str)> {
    let keywords = [
        (
            "functionalRequirement",
            RequirementKind::FunctionalRequirement,
        ),
        (
            "interfaceRequirement",
            RequirementKind::InterfaceRequirement,
        ),
        (
            "performanceRequirement",
            RequirementKind::PerformanceRequirement,
        ),
        ("physicalRequirement", RequirementKind::PhysicalRequirement),
        ("designConstraint", RequirementKind::DesignConstraint),
        ("requirement", RequirementKind::Requirement),
    ];
    for (kw, kind) in keywords {
        if let Some(rest) = strip_keyword(text, kw) {
            return Some((kind, rest));
        }
    }
    None
}

fn parse_block_header(rest: &str, line: Line<'_>) -> Result<(String, bool, bool), DiagramError> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(line.error("missing_requirement_name"));
    }
    if let Some(open_idx) = outside_quotes(trimmed, "{") {
        let raw_name = trimmed[..open_idx].trim();
        if raw_name.is_empty() {
            return Err(line.error("missing_requirement_name"));
        }
        let name = unquote_req(raw_name, line)?;
        if name.is_empty() {
            return Err(line.error("missing_requirement_name"));
        }
        let tail = trimmed[open_idx + 1..].trim();
        if tail.is_empty() {
            return Ok((name, true, false));
        }
        if tail == "}" {
            return Ok((name, true, true));
        }
        return Err(line.error("invalid_requirement_block_header"));
    }
    let name = unquote_req(trimmed, line)?;
    if name.is_empty() {
        return Err(line.error("missing_requirement_name"));
    }
    Ok((name, false, false))
}

fn apply_block_property(
    block: &mut OpenBlock,
    body: &str,
    line: Line<'_>,
) -> Result<(), DiagramError> {
    let Some(colon) = outside_quotes(body, ":") else {
        return Err(line.error("expected_requirement_property_colon"));
    };
    let key = body[..colon].trim().to_ascii_lowercase();
    let raw_val = body[colon + 1..].trim();
    if raw_val.is_empty() {
        return Err(line.error("empty_requirement_property_value"));
    }
    let val = unquote_req(raw_val, line)?;

    match block {
        OpenBlock::Requirement(req) => match key.as_str() {
            "id" => req.id = Some(val),
            "text" => req.text = Some(val),
            "risk" => {
                req.risk = Some(match val.to_ascii_lowercase().as_str() {
                    "low" => RequirementRisk::Low,
                    "medium" => RequirementRisk::Medium,
                    "high" => RequirementRisk::High,
                    _ => return Err(line.error("invalid_requirement_risk")),
                });
            }
            "verifymethod" => {
                req.verify_method = Some(match val.to_ascii_lowercase().as_str() {
                    "analysis" => RequirementVerifyMethod::Analysis,
                    "inspection" => RequirementVerifyMethod::Inspection,
                    "test" => RequirementVerifyMethod::Test,
                    "demonstration" => RequirementVerifyMethod::Demonstration,
                    _ => return Err(line.error("invalid_requirement_verify_method")),
                });
            }
            _ => return Err(line.error("unknown_requirement_property")),
        },
        OpenBlock::Element(el) => match key.as_str() {
            "type" => el.element_type = Some(val),
            "docref" => el.doc_ref = Some(val),
            _ => return Err(line.error("unknown_element_property")),
        },
    }
    Ok(())
}

fn try_parse_relation(line: Line<'_>) -> Result<Option<RequirementRelation>, DiagramError> {
    let text = line.text;
    // 形式 1：`src - rel -> dst`
    if let Some(arrow_pos) = outside_quotes(text, "->") {
        let left = text[..arrow_pos].trim_end();
        let right = text[arrow_pos + 2..].trim();
        let Some(dash_pos) = rfind_outside_quotes(left, '-') else {
            return Err(line.error("invalid_requirement_relation"));
        };
        let raw_from = left[..dash_pos].trim();
        let raw_rel = left[dash_pos + 1..].trim();
        if raw_from.is_empty() || raw_rel.is_empty() || right.is_empty() {
            return Err(line.error("invalid_requirement_relation"));
        }
        let from = unquote_req(raw_from, line)?;
        let to = unquote_req(right, line)?;
        let kind = parse_rel_kind(raw_rel, line)?;
        return Ok(Some(RequirementRelation {
            from,
            to,
            kind,
            reversed: false,
            source_range: line.range(),
        }));
    }

    // 形式 2：`src <- rel - dst`
    if let Some(arrow_pos) = outside_quotes(text, "<-") {
        let raw_from = text[..arrow_pos].trim();
        let right = text[arrow_pos + 2..].trim_start();
        let Some(dash_pos) = outside_quotes(right, "-") else {
            return Err(line.error("invalid_requirement_relation"));
        };
        let raw_rel = right[..dash_pos].trim();
        let raw_to = right[dash_pos + 1..].trim();
        if raw_from.is_empty() || raw_rel.is_empty() || raw_to.is_empty() {
            return Err(line.error("invalid_requirement_relation"));
        }
        let from = unquote_req(raw_from, line)?;
        let to = unquote_req(raw_to, line)?;
        let kind = parse_rel_kind(raw_rel, line)?;
        return Ok(Some(RequirementRelation {
            from,
            to,
            kind,
            reversed: true,
            source_range: line.range(),
        }));
    }

    Ok(None)
}

fn rfind_outside_quotes(text: &str, needle: char) -> Option<usize> {
    let mut quoted = false;
    let mut escaped = false;
    let mut last = None;
    for (i, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        } else if !quoted && ch == needle {
            last = Some(i);
        }
    }
    last
}

fn parse_rel_kind(raw: &str, line: Line<'_>) -> Result<RequirementRelKind, DiagramError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "satisfies" => Ok(RequirementRelKind::Satisfies),
        "verifies" => Ok(RequirementRelKind::Verifies),
        "derives" => Ok(RequirementRelKind::Derives),
        "traces" => Ok(RequirementRelKind::Traces),
        "refines" => Ok(RequirementRelKind::Refines),
        "contains" => Ok(RequirementRelKind::Contains),
        "copies" => Ok(RequirementRelKind::Copies),
        _ => Err(line.error("invalid_requirement_relation_kind")),
    }
}

fn unquote_req(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_requirement_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_requirement_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    Ok(unescape(trimmed).trim().to_owned())
}
