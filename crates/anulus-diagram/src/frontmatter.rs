//! Mermaid 统一 YAML Frontmatter（`--- ... ---`）剥离器。
//!
//! 在 22 类图型解析前统一运行一次：识别文件开头的 `---` 块、提取顶层 `title`、
//! 宽容跳过 `config` / `displayMode` / `theme` 与 `#` 注释，并返回精确的 UTF-8
//! 字节偏移 `body_offset`，确保所有下游节点/边/错误范围在原源码中零漂移。

use crate::parser::{DiagramError, syntax};
use std::ops::Range;

/// 从 Mermaid 源码开头剥离出的 YAML Frontmatter 结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frontmatter<'a> {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub body: &'a str,
    pub body_offset: usize,
}

/// 剥离源码开头的 YAML Frontmatter。
///
/// 允许前导 UTF-8 BOM（`\u{feff}`）与空行；仅当首个非空行是独立的 `---` 时按
/// Frontmatter 解析，否则原样返回 `body = source, body_offset = 0`。
/// 若出现开头的 `---` 但在 EOF 前未闭合，返回带精确 UTF-8 字节范围的
/// `DiagramError::Syntax { kind: "unclosed_frontmatter", .. }`。
pub(crate) fn strip_frontmatter(source: &str) -> Result<Frontmatter<'_>, DiagramError> {
    let mut offset = 0usize;
    if let Some(rest) = source.strip_prefix('\u{feff}') {
        offset = source.len() - rest.len();
    }

    // 跳过前导空行，寻找第一条非空行。
    let mut first_line_start = None;
    let mut first_line_end = 0usize;
    let mut after_first_line = offset;
    let mut cursor = offset;
    while cursor < source.len() {
        let line_start = cursor;
        let next_start = match source[cursor..].find('\n') {
            Some(rel) => cursor + rel + 1,
            None => source.len(),
        };
        let raw_line = &source[line_start..next_start];
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty() {
            cursor = next_start;
            continue;
        }
        first_line_start = Some(line_start);
        first_line_end = line_start + trimmed.len();
        after_first_line = next_start;
        break;
    }

    let Some(open_line_start) = first_line_start else {
        return Ok(Frontmatter {
            title: None,
            title_range: None,
            body: source,
            body_offset: 0,
        });
    };

    let open_line = &source[open_line_start..first_line_end];
    let open_trimmed_start = open_line.trim_start_matches([' ', '\t']);
    let open_start = open_line_start + (open_line.len() - open_trimmed_start.len());
    if open_trimmed_start.trim_end_matches([' ', '\t']) != "---" {
        return Ok(Frontmatter {
            title: None,
            title_range: None,
            body: source,
            body_offset: 0,
        });
    }

    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut scan = after_first_line;
    while scan < source.len() {
        let line_start = scan;
        let next_start = match source[scan..].find('\n') {
            Some(rel) => scan + rel + 1,
            None => source.len(),
        };
        let line = source[line_start..next_start].trim_end_matches(['\r', '\n']);
        let unindented = !line.starts_with([' ', '\t']);
        if unindented && line.trim_end_matches([' ', '\t']) == "---" {
            return Ok(Frontmatter {
                title,
                title_range,
                body: &source[next_start..],
                body_offset: next_start,
            });
        }
        // 只解析顶层 `title:`，严格忽略缩进在 `config:` 等块下的子键和 `#` 注释。
        if unindented
            && !line.is_empty()
            && !line.starts_with('#')
            && let Some(rest) = line.strip_prefix("title")
        {
            let after_key = rest.trim_start_matches([' ', '\t']);
            if let Some(after_colon) = after_key.strip_prefix(':') {
                let val_trimmed = after_colon.trim_start_matches([' ', '\t']);
                let val_offset = line_start + (line.len() - val_trimmed.len());
                if let Some((parsed, range)) = parse_yaml_scalar(val_trimmed, val_offset)
                    && !parsed.is_empty()
                {
                    title = Some(parsed);
                    title_range = Some(range);
                }
            }
        }
        scan = next_start;
    }

    Err(syntax(open_start..source.len(), "unclosed_frontmatter"))
}

fn parse_yaml_scalar(raw: &str, base: usize) -> Option<(String, Range<usize>)> {
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        for (i, ch) in rest.char_indices() {
            if escaped {
                match ch {
                    'n' => out.push(' '),
                    't' => out.push(' '),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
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
                let end = base + 1 + i + 1;
                return Some((out.trim().to_owned(), base..end));
            }
            out.push(ch);
        }
        // 未闭合引号按纯文本降级，避免无害标题打断图表解析。
        let fallback = raw.trim_end();
        return Some((fallback.to_owned(), base..base + fallback.len()));
    }
    if let Some(rest) = raw.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.char_indices().peekable();
        while let Some((i, ch)) = chars.next() {
            if ch == '\'' {
                if let Some(&(_, '\'')) = chars.peek() {
                    chars.next();
                    out.push('\'');
                    continue;
                }
                let end = base + 1 + i + 1;
                return Some((out.trim().to_owned(), base..end));
            }
            out.push(ch);
        }
        let fallback = raw.trim_end();
        return Some((fallback.to_owned(), base..base + fallback.len()));
    }
    // 非引号值允许尾部 ` # 注释`（仅在空白后识别 `#`，保留值内部的 `#` 如颜色或编号）。
    let mut end = raw.len();
    let bytes = raw.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'#' && i > 0 && bytes[i - 1].is_ascii_whitespace() {
            end = i;
            break;
        }
    }
    let text = raw[..end].trim_end_matches([' ', '\t']);
    if text.is_empty() {
        return None;
    }
    Some((text.to_owned(), base..base + text.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_frontmatter_and_ignores_nested_config_title() {
        let source = "\u{feff}\n---\n# 注释\ntitle: \"系统 \\\"核心\\\" 架构\"\nconfig:\n  theme: neutral\n  title: 不应覆盖\ndisplayMode: compact\n---\nflowchart TB\n  A --> B\n";
        let fm = strip_frontmatter(source).unwrap();
        assert_eq!(fm.title.as_deref(), Some("系统 \"核心\" 架构"));
        assert_eq!(
            &source[fm.title_range.clone().unwrap()],
            "\"系统 \\\"核心\\\" 架构\""
        );
        assert!(fm.body.starts_with("flowchart TB"));
        assert_eq!(&source[fm.body_offset..], fm.body);
        assert!(source.is_char_boundary(fm.body_offset));
    }

    #[test]
    fn parses_single_quoted_and_unquoted_titles_with_inline_comments() {
        let single = "---\ntitle: 'Alice''s Flow'\n---\nflowchart LR\nA-->B";
        let fm = strip_frontmatter(single).unwrap();
        assert_eq!(fm.title.as_deref(), Some("Alice's Flow"));

        let unquoted =
            "---\ntitle: Release#12 Pipeline # trailing comment\n---\nflowchart LR\nA-->B";
        let fm = strip_frontmatter(unquoted).unwrap();
        assert_eq!(fm.title.as_deref(), Some("Release#12 Pipeline"));
    }

    #[test]
    fn leaves_plain_diagrams_untouched_and_reports_unclosed_frontmatter() {
        let plain = "flowchart TB\nA --> B\n";
        let fm = strip_frontmatter(plain).unwrap();
        assert_eq!(fm.title, None);
        assert_eq!(fm.body, plain);
        assert_eq!(fm.body_offset, 0);

        let unclosed = "\n---\ntitle: 未闭合\nflowchart TB\nA --> B";
        let err = strip_frontmatter(unclosed).unwrap_err();
        let DiagramError::Syntax { range, kind } = err else {
            panic!("expected syntax error");
        };
        assert_eq!(kind, "unclosed_frontmatter");
        assert!(unclosed.is_char_boundary(range.start));
        assert!(unclosed.is_char_boundary(range.end));
        assert!(unclosed[range].starts_with("---"));
    }
}
