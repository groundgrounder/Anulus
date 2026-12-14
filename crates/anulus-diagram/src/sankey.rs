//! Mermaid `sankey-beta`（兼容 `sankey`，桑基流向图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, outside_quotes, statement, strip_keyword, subslice_offset,
};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

pub(crate) const MAX_SANKEY_MAGNITUDE: f64 = 1e150;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SankeyNode {
    pub name: String,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SankeyLink {
    pub source: usize,
    pub target: usize,
    pub value: f64,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SankeyDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub nodes: Vec<SankeyNode>,
    pub links: Vec<SankeyLink>,
    pub source_range: Range<usize>,
}

impl SankeyDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for node in &mut self.nodes {
            node.source_range = map(node.source_range.clone());
        }
        for link in &mut self.links {
            link.source_range = map(link.source_range.clone());
        }
    }
}

pub(crate) fn is_sankey_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("sankey-beta" | "sankey")
    )
}

pub(crate) fn parse(source: &str) -> Result<SankeyDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut nodes: Vec<SankeyNode> = Vec::new();
    let mut node_index: HashMap<String, usize> = HashMap::new();
    let mut links: Vec<SankeyLink> = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "sankey-beta")
                .or_else(|| strip_keyword(line.text, "sankey"))
            else {
                return Err(line.error("expected_sankey_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_sankey_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if links.is_empty()
            && outside_quotes(line.text, ",").is_none()
            && let Some(rest) = strip_keyword(line.text, "title")
        {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_sankey_title"));
            }
            let parsed = unquote_title(raw_t, line)?;
            if parsed.is_empty() {
                return Err(line.error("empty_sankey_title"));
            }
            title = Some(parsed);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        let fields = parse_csv_row(line)?;
        if fields.len() < 3 {
            return Err(line.error("missing_sankey_columns"));
        }
        if fields.len() > 3 {
            return Err(line.error("extra_sankey_columns"));
        }

        let src_name = fields[0].clone();
        let dst_name = fields[1].clone();
        let val_str = fields[2].trim();

        if src_name.is_empty() || dst_name.is_empty() {
            return Err(line.error("empty_sankey_node"));
        }
        if src_name == dst_name {
            return Err(line.error("sankey_self_loop"));
        }

        let value: f64 = val_str
            .parse()
            .map_err(|_| line.error("invalid_sankey_value"))?;
        if !value.is_finite() || value <= 0.0 || value > MAX_SANKEY_MAGNITUDE {
            return Err(line.error("invalid_sankey_value"));
        }

        let src_idx = intern_node(&mut nodes, &mut node_index, src_name, line.range());
        let dst_idx = intern_node(&mut nodes, &mut node_index, dst_name, line.range());

        links.push(SankeyLink {
            source: src_idx,
            target: dst_idx,
            value,
            source_range: line.range(),
        });
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_sankey_header"));
    };
    if links.is_empty() {
        return Err(syntax(header_range, "empty_sankey"));
    }

    let total_flow: f64 = links.iter().map(|l| l.value).sum();
    if !total_flow.is_finite() || total_flow <= 0.0 {
        return Err(syntax(
            links[0].source_range.clone(),
            "invalid_sankey_value",
        ));
    }

    // 显式迭代 Kahn 拓扑排序检测有向环路（防深图递归栈溢出）。
    detect_cycle(&nodes, &links)?;

    let end = links
        .last()
        .map_or(header_range.end, |l| l.source_range.end);

    Ok(SankeyDiagram {
        title,
        title_range,
        nodes,
        links,
        source_range: header_range.start..end,
    })
}

fn intern_node(
    nodes: &mut Vec<SankeyNode>,
    index: &mut HashMap<String, usize>,
    name: String,
    source_range: Range<usize>,
) -> usize {
    if let Some(&existing) = index.get(&name) {
        return existing;
    }
    let idx = nodes.len();
    index.insert(name.clone(), idx);
    nodes.push(SankeyNode { name, source_range });
    idx
}

fn detect_cycle(nodes: &[SankeyNode], links: &[SankeyLink]) -> Result<(), DiagramError> {
    let n = nodes.len();
    let mut in_deg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for link in links {
        adj[link.source].push(link.target);
        in_deg[link.target] += 1;
    }
    let mut queue: VecDeque<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for &v in &adj[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    if visited < n {
        let cycle_range = links
            .iter()
            .find(|link| in_deg[link.source] > 0 && in_deg[link.target] > 0)
            .or_else(|| links.iter().find(|link| in_deg[link.target] > 0))
            .map_or_else(|| links[0].source_range.clone(), |l| l.source_range.clone());
        return Err(syntax(cycle_range, "cyclic_sankey_flow"));
    }
    Ok(())
}

/// 标准 RFC-4180 CSV 行解析：支持双引号含逗号与 `""` 转义双引号。
fn parse_csv_row(line: Line<'_>) -> Result<Vec<String>, DiagramError> {
    let text = line.text;
    let mut fields = Vec::new();
    let mut chars = text.char_indices().peekable();

    loop {
        while let Some(&(_, ch)) = chars.peek() {
            if ch == ' ' || ch == '\t' {
                chars.next();
            } else {
                break;
            }
        }

        if let Some(&(_, '"')) = chars.peek() {
            chars.next(); // consume opening quote
            let mut value = String::new();
            let mut closed = false;
            while let Some((_, ch)) = chars.next() {
                if ch == '"' {
                    if let Some(&(_, '"')) = chars.peek() {
                        chars.next();
                        value.push('"');
                    } else {
                        closed = true;
                        break;
                    }
                } else {
                    value.push(ch);
                }
            }
            if !closed {
                return Err(line.error("unclosed_sankey_quote"));
            }
            while let Some(&(_, ch)) = chars.peek() {
                if ch == ' ' || ch == '\t' {
                    chars.next();
                } else {
                    break;
                }
            }
            fields.push(value.trim().to_owned());
            match chars.next() {
                Some((_, ',')) => continue,
                None => break,
                Some(_) => return Err(line.error("invalid_sankey_csv_quote")),
            }
        } else {
            let start = chars.peek().map_or(text.len(), |&(i, _)| i);
            let mut end = text.len();
            let mut saw_comma = false;
            for (idx, ch) in chars.by_ref() {
                if ch == ',' {
                    end = idx;
                    saw_comma = true;
                    break;
                }
                if ch == '"' {
                    return Err(line.error("invalid_sankey_csv_quote"));
                }
            }
            fields.push(text[start..end].trim().to_owned());
            if !saw_comma {
                break;
            }
        }
    }

    Ok(fields)
}

fn unquote_title(raw: &str, line: Line<'_>) -> Result<String, DiagramError> {
    let trimmed = raw.trim();
    if let Some(after) = trimmed.strip_prefix('"') {
        let Some(inner) = after.strip_suffix('"') else {
            return Err(line.error("unclosed_sankey_quote"));
        };
        return Ok(unescape(inner).trim().to_owned());
    }
    if let Some(after) = trimmed.strip_prefix('\'') {
        let Some(inner) = after.strip_suffix('\'') else {
            return Err(line.error("unclosed_sankey_quote"));
        };
        return Ok(inner.replace("\\'", "'").trim().to_owned());
    }
    Ok(unescape(trimmed))
}
