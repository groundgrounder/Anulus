//! Mermaid `gitGraph` 抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::syntax::unescape;
use crate::uml_parser::{
    Line, is_acc_directive, lines, quoted, skip_space, statement, strip_keyword, subslice_offset,
};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitDirection {
    #[default]
    LeftToRight,
    TopToBottom,
    BottomToTop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitCommitType {
    #[default]
    Normal,
    Reverse,
    Highlight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitCommitKind {
    Commit,
    Merge,
    CherryPick,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GitBranch {
    pub name: String,
    pub order: Option<f64>,
    pub creation_index: usize,
    pub parent_commit: Option<usize>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GitCommit {
    pub id: String,
    pub explicit_id: bool,
    pub tag: Option<String>,
    pub commit_type: GitCommitType,
    pub kind: GitCommitKind,
    pub branch: usize,
    pub parents: Vec<usize>,
    pub merged_from: Option<usize>,
    pub cherry_pick_from: Option<usize>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GitGraphDiagram {
    pub direction: GitDirection,
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub branches: Vec<GitBranch>,
    /// 按 `order`（未指定时按创建序）排好的分支索引。
    pub branch_order: Vec<usize>,
    pub commits: Vec<GitCommit>,
    pub source_range: Range<usize>,
}

impl GitGraphDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for branch in &mut self.branches {
            branch.source_range = map(branch.source_range.clone());
        }
        for commit in &mut self.commits {
            commit.source_range = map(commit.source_range.clone());
        }
    }
}

pub(crate) fn is_git_graph_diagram(source: &str) -> bool {
    matches!(
        crate::infer_diagram_header(source),
        Some("gitGraph" | "gitGraph:")
    )
}

pub(crate) fn parse(source: &str) -> Result<GitGraphDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut direction = GitDirection::LeftToRight;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut in_acc_descr = false;

    let mut branches: Vec<GitBranch> = Vec::new();
    let mut branch_by_name: HashMap<String, usize> = HashMap::new();
    let mut branch_heads: Vec<Option<usize>> = Vec::new();
    let mut current_branch: usize = 0;

    let mut commits: Vec<GitCommit> = Vec::new();
    let mut commit_by_id: HashMap<String, usize> = HashMap::new();
    let mut auto_seq: usize = 0;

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
            let Some(rest) = strip_git_header(line.text) else {
                return Err(line.error("expected_git_graph_header"));
            };
            header_range = Some(line.range());
            let mut tail = rest.trim_start();
            if let Some(dir_after) = parse_direction_prefix(tail, &mut direction) {
                tail = dir_after.trim_start();
            }
            if !tail.is_empty() {
                if let Some(inline_title) = strip_keyword(tail, "title") {
                    let t = unquote_title(inline_title.trim());
                    if t.is_empty() {
                        return Err(line.error("empty_git_graph_title"));
                    }
                    title = Some(t);
                    let raw_t = inline_title.trim();
                    let offset = subslice_offset(source, raw_t);
                    title_range = Some(offset..offset + raw_t.len());
                } else {
                    return Err(line.error("invalid_git_graph_header"));
                }
            }
            // 默认存在 main 分支
            branches.push(GitBranch {
                name: "main".into(),
                order: None,
                creation_index: 0,
                parent_commit: None,
                source_range: line.range(),
            });
            branch_by_name.insert("main".into(), 0);
            branch_heads.push(None);
            current_branch = 0;
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            let t = unquote_title(raw_t);
            if t.is_empty() {
                return Err(line.error("empty_git_graph_title"));
            }
            title = Some(t);
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "commit") {
            let attrs = parse_commit_attrs(rest.trim(), line)?;
            if attrs.parent.is_some() {
                return Err(line.error("unexpected_parent_on_commit"));
            }
            let (id, explicit_id) = commit_id(attrs.id, "c", &mut auto_seq, &commit_by_id, line)?;
            let parent = branch_heads[current_branch];
            let parents = parent.into_iter().collect();
            let idx = commits.len();
            commit_by_id.insert(id.clone(), idx);
            commits.push(GitCommit {
                id,
                explicit_id,
                tag: attrs.tag,
                commit_type: attrs.commit_type.unwrap_or_default(),
                kind: GitCommitKind::Commit,
                branch: current_branch,
                parents,
                merged_from: None,
                cherry_pick_from: None,
                source_range: line.range(),
            });
            branch_heads[current_branch] = Some(idx);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "branch") {
            let (name, order) = parse_branch_stmt(rest.trim(), line)?;
            if branch_by_name.contains_key(&name) {
                return Err(line.error("duplicate_branch"));
            }
            let idx = branches.len();
            let parent_commit = branch_heads[current_branch];
            branches.push(GitBranch {
                name: name.clone(),
                order,
                creation_index: idx,
                parent_commit,
                source_range: line.range(),
            });
            branch_by_name.insert(name, idx);
            branch_heads.push(parent_commit);
            current_branch = idx;
            continue;
        }

        if let Some(rest) =
            strip_keyword(line.text, "checkout").or_else(|| strip_keyword(line.text, "switch"))
        {
            let name = parse_single_name(rest.trim(), line, "missing_checkout_branch")?;
            let Some(&idx) = branch_by_name.get(&name) else {
                return Err(line.error("unknown_branch"));
            };
            current_branch = idx;
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "merge") {
            let mut cursor = 0;
            let trimmed = rest.trim();
            let Some(name) = read_name_token(trimmed, &mut cursor) else {
                return Err(line.error("missing_merge_branch"));
            };
            let Some(&src_branch) = branch_by_name.get(&name) else {
                return Err(line.error("unknown_merge_branch"));
            };
            if src_branch == current_branch {
                return Err(line.error("merge_self_branch"));
            }
            let Some(src_head) = branch_heads[src_branch] else {
                return Err(line.error("merge_empty_branch"));
            };
            let attrs = parse_commit_attrs(trimmed[cursor..].trim(), line)?;
            if attrs.parent.is_some() {
                return Err(line.error("unexpected_parent_on_merge"));
            }
            let (id, explicit_id) = commit_id(attrs.id, "m", &mut auto_seq, &commit_by_id, line)?;
            let mut parents = Vec::with_capacity(2);
            if let Some(cur_head) = branch_heads[current_branch] {
                parents.push(cur_head);
            }
            if !parents.contains(&src_head) {
                parents.push(src_head);
            }
            let idx = commits.len();
            commit_by_id.insert(id.clone(), idx);
            commits.push(GitCommit {
                id,
                explicit_id,
                tag: attrs.tag,
                commit_type: attrs.commit_type.unwrap_or_default(),
                kind: GitCommitKind::Merge,
                branch: current_branch,
                parents,
                merged_from: Some(src_branch),
                cherry_pick_from: None,
                source_range: line.range(),
            });
            branch_heads[current_branch] = Some(idx);
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "cherry-pick") {
            let attrs = parse_commit_attrs(rest.trim(), line)?;
            let Some(target_id) = attrs.id else {
                return Err(line.error("missing_cherry_pick_id"));
            };
            let Some(&target_idx) = commit_by_id.get(&target_id) else {
                return Err(line.error("unknown_cherry_pick_id"));
            };
            if let Some(ref parent_id) = attrs.parent
                && !commit_by_id.contains_key(parent_id)
            {
                return Err(line.error("unknown_cherry_pick_parent"));
            }
            let (id, explicit_id) = commit_id(
                None,
                &format!("cp-{target_id}-"),
                &mut auto_seq,
                &commit_by_id,
                line,
            )?;
            let parents = branch_heads[current_branch].into_iter().collect();
            let idx = commits.len();
            commit_by_id.insert(id.clone(), idx);
            commits.push(GitCommit {
                id,
                explicit_id,
                tag: attrs.tag,
                commit_type: attrs.commit_type.unwrap_or_default(),
                kind: GitCommitKind::CherryPick,
                branch: current_branch,
                parents,
                merged_from: None,
                cherry_pick_from: Some(target_idx),
                source_range: line.range(),
            });
            branch_heads[current_branch] = Some(idx);
            continue;
        }

        return Err(line.error("invalid_git_graph_statement"));
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_git_graph_header"));
    };
    if commits.is_empty() {
        return Err(syntax(header_range, "empty_git_graph"));
    }

    let mut branch_order: Vec<usize> = (0..branches.len()).collect();
    branch_order.sort_by(|&a, &b| {
        let oa = branches[a]
            .order
            .unwrap_or(branches[a].creation_index as f64);
        let ob = branches[b]
            .order
            .unwrap_or(branches[b].creation_index as f64);
        oa.total_cmp(&ob)
            .then_with(|| branches[a].creation_index.cmp(&branches[b].creation_index))
    });

    let end = commits
        .last()
        .map_or(header_range.end, |c| c.source_range.end)
        .max(
            branches
                .last()
                .map_or(header_range.end, |b| b.source_range.end),
        );

    Ok(GitGraphDiagram {
        direction,
        title,
        title_range,
        branches,
        branch_order,
        commits,
        source_range: header_range.start..end,
    })
}

#[derive(Default)]
struct CommitAttrs {
    id: Option<String>,
    tag: Option<String>,
    commit_type: Option<GitCommitType>,
    parent: Option<String>,
}

fn parse_commit_attrs(text: &str, line: Line<'_>) -> Result<CommitAttrs, DiagramError> {
    let mut attrs = CommitAttrs::default();
    let mut cursor = 0;
    while cursor < text.len() {
        skip_space(text, &mut cursor);
        if cursor >= text.len() {
            break;
        }
        let key_start = cursor;
        while cursor < text.len() {
            let ch = text[cursor..].chars().next().unwrap();
            if ch == ':' || ch.is_whitespace() {
                break;
            }
            cursor += ch.len_utf8();
        }
        let key = &text[key_start..cursor];
        skip_space(text, &mut cursor);
        if !text[cursor..].starts_with(':') {
            return Err(line.error("invalid_commit_attribute"));
        }
        cursor += 1;
        skip_space(text, &mut cursor);
        let value = read_attr_value(text, &mut cursor, line)?;
        match key {
            "id" => {
                if value.trim().is_empty() {
                    return Err(line.error("empty_commit_id"));
                }
                attrs.id = Some(value);
            }
            "tag" => {
                if value.trim().is_empty() {
                    return Err(line.error("empty_commit_tag"));
                }
                attrs.tag = Some(value);
            }
            "parent" => {
                if value.trim().is_empty() {
                    return Err(line.error("empty_cherry_pick_parent"));
                }
                attrs.parent = Some(value);
            }
            "msg" => {
                // 宽容接受可选 msg 属性
            }
            "type" => {
                attrs.commit_type = Some(match value.to_ascii_uppercase().as_str() {
                    "NORMAL" => GitCommitType::Normal,
                    "REVERSE" => GitCommitType::Reverse,
                    "HIGHLIGHT" => GitCommitType::Highlight,
                    _ => return Err(line.error("invalid_commit_type")),
                });
            }
            _ => return Err(line.error("unknown_commit_attribute")),
        }
    }
    Ok(attrs)
}

fn read_attr_value(text: &str, cursor: &mut usize, line: Line<'_>) -> Result<String, DiagramError> {
    if *cursor >= text.len() {
        return Err(line.error("missing_attribute_value"));
    }
    if text[*cursor..].starts_with('"') {
        let Some((inner, _)) = quoted(text, cursor) else {
            return Err(line.error("unclosed_quoted_attribute"));
        };
        return Ok(unescape(&text[inner]));
    }
    if text[*cursor..].starts_with('\'') {
        let start = *cursor + 1;
        let Some(rel_end) = text[start..].find('\'') else {
            return Err(line.error("unclosed_quoted_attribute"));
        };
        let end = start + rel_end;
        *cursor = end + 1;
        return Ok(text[start..end].to_owned());
    }
    let start = *cursor;
    while *cursor < text.len() {
        let ch = text[*cursor..].chars().next().unwrap();
        if ch.is_whitespace() {
            break;
        }
        *cursor += ch.len_utf8();
    }
    if *cursor == start {
        return Err(line.error("missing_attribute_value"));
    }
    Ok(text[start..*cursor].to_owned())
}

fn parse_branch_stmt(text: &str, line: Line<'_>) -> Result<(String, Option<f64>), DiagramError> {
    let mut cursor = 0;
    let Some(name) = read_name_token(text, &mut cursor) else {
        return Err(line.error("missing_branch_name"));
    };
    let mut order = None;
    skip_space(text, &mut cursor);
    if cursor < text.len() {
        let rest = &text[cursor..];
        let Some(after_key) = rest.strip_prefix("order") else {
            return Err(line.error("invalid_branch_option"));
        };
        let after_key = after_key.trim_start();
        let Some(after_colon) = after_key.strip_prefix(':') else {
            return Err(line.error("invalid_branch_order"));
        };
        let val_str = after_colon.trim();
        let parsed: f64 = val_str
            .parse()
            .map_err(|_| line.error("invalid_branch_order"))?;
        if !parsed.is_finite() {
            return Err(line.error("invalid_branch_order"));
        }
        order = Some(parsed);
    }
    Ok((name, order))
}

fn parse_single_name(text: &str, line: Line<'_>, err_kind: &str) -> Result<String, DiagramError> {
    let mut cursor = 0;
    let Some(name) = read_name_token(text, &mut cursor) else {
        return Err(line.error(err_kind));
    };
    skip_space(text, &mut cursor);
    if cursor < text.len() {
        return Err(line.error("unexpected_trailing_tokens"));
    }
    Ok(name)
}

fn read_name_token(text: &str, cursor: &mut usize) -> Option<String> {
    skip_space(text, cursor);
    if *cursor >= text.len() {
        return None;
    }
    if text[*cursor..].starts_with('"') {
        let (inner, _) = quoted(text, cursor)?;
        let s = unescape(&text[inner]);
        return (!s.trim().is_empty()).then_some(s);
    }
    if text[*cursor..].starts_with('\'') {
        let start = *cursor + 1;
        let rel_end = text[start..].find('\'')?;
        let end = start + rel_end;
        *cursor = end + 1;
        let s = text[start..end].trim();
        return (!s.is_empty()).then(|| s.to_owned());
    }
    let start = *cursor;
    while *cursor < text.len() {
        let ch = text[*cursor..].chars().next().unwrap();
        if ch.is_whitespace() {
            break;
        }
        *cursor += ch.len_utf8();
    }
    if *cursor == start {
        return None;
    }
    Some(text[start..*cursor].to_owned())
}

fn commit_id(
    explicit: Option<String>,
    prefix: &str,
    auto_seq: &mut usize,
    existing: &HashMap<String, usize>,
    line: Line<'_>,
) -> Result<(String, bool), DiagramError> {
    if let Some(id) = explicit {
        if existing.contains_key(&id) {
            return Err(line.error("duplicate_commit_id"));
        }
        return Ok((id, true));
    }
    loop {
        *auto_seq += 1;
        let id = format!("{prefix}{auto_seq}");
        if !existing.contains_key(&id) {
            return Ok((id, false));
        }
    }
}

fn strip_git_header(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix("gitGraph:") {
        return Some(rest);
    }
    strip_keyword(text, "gitGraph")
}

fn parse_direction_prefix<'a>(text: &'a str, dir: &mut GitDirection) -> Option<&'a str> {
    for (prefix, d) in [
        ("LR:", GitDirection::LeftToRight),
        ("TB:", GitDirection::TopToBottom),
        ("BT:", GitDirection::BottomToTop),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            *dir = d;
            return Some(rest);
        }
    }
    for (kw, d) in [
        ("LR", GitDirection::LeftToRight),
        ("TB", GitDirection::TopToBottom),
        ("BT", GitDirection::BottomToTop),
    ] {
        if let Some(rest) = strip_keyword(text, kw) {
            *dir = d;
            return Some(rest);
        }
    }
    None
}

fn unquote_title(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        unescape(&raw[1..raw.len() - 1])
    } else {
        raw.trim().to_owned()
    }
}
