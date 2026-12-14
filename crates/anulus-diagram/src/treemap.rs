//! Mermaid `treemap-beta`（兼容 `treemap`，矩形树图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::ops::Range;

pub(crate) const MAX_TREEMAP_MAGNITUDE: f64 = 1e150;

#[derive(Clone, Debug, PartialEq)]
pub enum TreemapNodeKind {
    Group { children: Vec<usize> },
    Leaf { value: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapNode {
    pub label: String,
    pub kind: TreemapNodeKind,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TreemapDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub nodes: Vec<TreemapNode>,
    pub roots: Vec<usize>,
    pub source_range: Range<usize>,
}

impl TreemapDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for node in &mut self.nodes {
            node.source_range = map(node.source_range.clone());
        }
    }

    /// 迭代计算每个节点的子树总权重（防深层级递归栈溢出）。
    pub(crate) fn subtree_values(&self) -> Vec<f64> {
        let mut values = vec![0.0_f64; self.nodes.len()];
        let mut order: Vec<usize> = Vec::with_capacity(self.nodes.len());
        let mut stack: Vec<usize> = self.roots.iter().copied().rev().collect();
        while let Some(idx) = stack.pop() {
            order.push(idx);
            if let TreemapNodeKind::Group { children } = &self.nodes[idx].kind {
                for &child in children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        for &idx in order.iter().rev() {
            values[idx] = match &self.nodes[idx].kind {
                TreemapNodeKind::Leaf { value } => *value,
                TreemapNodeKind::Group { children } => children.iter().map(|&c| values[c]).sum(),
            };
        }
        values
    }
}

pub(crate) fn is_treemap_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("treemap-beta" | "treemap")
    )
}

struct StackFrame {
    indent: usize,
    node_idx: usize,
    child_indent: Option<usize>,
}

pub(crate) fn parse(source: &str) -> Result<TreemapDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut nodes: Vec<TreemapNode> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut root_indent: Option<usize> = None;
    let mut stack: Vec<StackFrame> = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "treemap-beta")
                .or_else(|| strip_keyword(line.text, "treemap"))
            else {
                return Err(line.error("expected_treemap_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_treemap_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if nodes.is_empty()
            && find_colon_outside_quotes(line.text).is_none()
            && let Some(rest) = strip_keyword(line.text, "title")
        {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_treemap_title"));
            }
            let parsed = unquote_label(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_treemap_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        let indent = indent_width(source, line.at);
        let (label, kind) = parse_node_line(line)?;

        while let Some(top) = stack.last() {
            if top.indent >= indent {
                stack.pop();
            } else {
                break;
            }
        }

        let node_idx = nodes.len();
        if let Some(parent_frame) = stack.last_mut() {
            if let Some(expected_child_indent) = parent_frame.child_indent {
                if indent != expected_child_indent {
                    return Err(line.error("invalid_treemap_indent"));
                }
            } else {
                parent_frame.child_indent = Some(indent);
            }
            let parent_idx = parent_frame.node_idx;
            match &mut nodes[parent_idx].kind {
                TreemapNodeKind::Group { children } => children.push(node_idx),
                TreemapNodeKind::Leaf { .. } => {
                    return Err(line.error("treemap_leaf_cannot_have_children"));
                }
            }
        } else {
            if let Some(expected_root) = root_indent {
                if indent != expected_root {
                    return Err(line.error("invalid_treemap_indent"));
                }
            } else {
                root_indent = Some(indent);
            }
            roots.push(node_idx);
        }

        nodes.push(TreemapNode {
            label,
            kind,
            source_range: line.range(),
        });
        stack.push(StackFrame {
            indent,
            node_idx,
            child_indent: None,
        });
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_treemap_header"));
    };
    if nodes.is_empty() {
        return Err(syntax(header_range, "empty_treemap"));
    }

    let leaf_count = nodes
        .iter()
        .filter(|n| matches!(n.kind, TreemapNodeKind::Leaf { .. }))
        .count();
    if leaf_count == 0 {
        return Err(syntax(header_range, "treemap_no_leaves"));
    }

    // 校验不允许存在空分组（无任何子节点的分组）。
    for node in &nodes {
        if let TreemapNodeKind::Group { children } = &node.kind
            && children.is_empty()
        {
            return Err(syntax(node.source_range.clone(), "empty_treemap_group"));
        }
    }

    let end = nodes
        .last()
        .map_or(header_range.end, |n| n.source_range.end);

    let diagram = TreemapDiagram {
        title,
        title_range,
        nodes,
        roots,
        source_range: header_range.start..end,
    };

    // 校验总和有限且正数。
    let values = diagram.subtree_values();
    let total: f64 = diagram.roots.iter().map(|&r| values[r]).sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(syntax(
            diagram.source_range.clone(),
            "invalid_treemap_value",
        ));
    }

    Ok(diagram)
}

fn indent_width(source: &str, at: usize) -> usize {
    let line_start = source[..at].rfind('\n').map_or(0, |i| i + 1);
    source[line_start..at]
        .chars()
        .map(|ch| if ch == '\t' { 4 } else { 1 })
        .sum()
}

fn parse_node_line(line: Line<'_>) -> Result<(String, TreemapNodeKind), DiagramError> {
    let text = line.text;
    if let Some(colon) = find_colon_outside_quotes(text) {
        let left = text[..colon].trim();
        let right = text[colon + 1..].trim();
        let label = unquote_label(left, line)?;
        if label.is_empty() {
            return Err(line.error("empty_treemap_label"));
        }
        // 支持可选的尾部 `:::class` 语法而不误判为非法数值。
        let value_str = right.split(":::").next().unwrap_or(right).trim();
        if value_str.is_empty() {
            return Err(line.error("missing_treemap_value"));
        }
        let value: f64 = value_str
            .parse()
            .map_err(|_| line.error("invalid_treemap_value"))?;
        if !value.is_finite() || value <= 0.0 || value > MAX_TREEMAP_MAGNITUDE {
            return Err(line.error("invalid_treemap_value"));
        }
        Ok((label, TreemapNodeKind::Leaf { value }))
    } else {
        // 去掉可选的 `:::class` 后缀（若存在于引号外）。
        let raw_label = strip_class_suffix(text);
        let label = unquote_label(raw_label, line)?;
        if label.is_empty() {
            return Err(line.error("empty_treemap_label"));
        }
        Ok((
            label,
            TreemapNodeKind::Group {
                children: Vec::new(),
            },
        ))
    }
}

fn strip_class_suffix(text: &str) -> &str {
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
        } else if text[idx..].starts_with(":::") {
            return text[..idx].trim_end();
        }
    }
    text
}

fn find_colon_outside_quotes(text: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut idx = 0usize;
    while idx < text.len() {
        let ch = text[idx..].chars().next()?;
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            idx += ch.len_utf8();
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            idx += 1;
            continue;
        }
        if text[idx..].starts_with(":::") {
            idx += 3;
            continue;
        }
        if ch == ':' {
            return Some(idx);
        }
        idx += ch.len_utf8();
    }
    None
}

fn unquote_label(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_treemap_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_treemap_quote"));
        };
        return Ok(inner.replace("\\'", "'").trim().to_owned());
    }
    Ok(unescape(trimmed))
}
