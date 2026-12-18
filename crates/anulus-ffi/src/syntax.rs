#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum SyntaxTokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Heading,
}

pub fn spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let normalized = language.map(str::trim).unwrap_or("").to_ascii_lowercase();
    let lang = normalized
        .split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '{')
        .next()
        .unwrap_or("");
    let (comment, keywords, structured, markdown, rust_like, html_like) = match lang {
        "rs" | "rust" => (
            "//",
            "as async await const crate else enum fn for if impl let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while",
            false,
            false,
            true,
            false,
        ),
        "py" | "python" => (
            "#",
            "and as async await break class continue def elif else except False finally for from if import in is lambda None not or pass raise return True try while with yield",
            false,
            false,
            false,
            false,
        ),
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" => (
            "//",
            "async await break case class const default else export extends false function if import interface let new null private public return switch true type undefined var while",
            false,
            false,
            false,
            false,
        ),
        "sh" | "bash" | "zsh" | "shell" => (
            "#",
            "case do done elif else esac fi for function if in then until while",
            false,
            false,
            false,
            false,
        ),
        "json" | "jsonc" => ("", "true false null", true, false, false, false),
        "toml" => ("#", "true false", true, false, false, false),
        "yaml" | "yml" => ("#", "true false null", true, false, false, false),
        "md" | "markdown" => ("", "", false, true, false, false),
        "mmd" | "mermaid" => (
            "%%",
            "flowchart graph sequenceDiagram stateDiagram classDiagram erDiagram gantt pie mindmap timeline gitGraph quadrantChart journey kanban radar sankey treemap packet block requirementDiagram architecture C4Context C4Container C4Component C4Deployment subgraph end participant actor section title class style linkStyle click branch checkout merge commit",
            false,
            false,
            false,
            false,
        ),
        "sql" => (
            "--",
            "select from where join left right inner outer on group order by having limit offset insert into values update set delete create table alter drop index view as and or not null is in exists distinct union all case when then else end",
            false,
            false,
            false,
            false,
        ),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" => (
            "//",
            "auto break case char class const continue default do double else enum extern false float for goto if inline int long namespace new nullptr private protected public return short signed sizeof static struct switch template this true typedef typename union unsigned using virtual void volatile while",
            false,
            false,
            false,
            false,
        ),
        "go" | "golang" => (
            "//",
            "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var true false nil",
            false,
            false,
            false,
            false,
        ),
        "nix" => (
            "#",
            "let in with rec inherit if then else assert import builtins true false null",
            false,
            false,
            false,
            false,
        ),
        "css" | "scss" => (
            "//",
            "import media supports keyframes from to none auto inherit initial solid flex grid block inline relative absolute fixed",
            true,
            false,
            false,
            false,
        ),
        "html" | "htm" | "xml" | "svg" => ("", "", false, false, false, true),
        _ => return Vec::new(),
    };
    let is_toml = lang == "toml";
    let case_insensitive = lang == "sql";
    let mut spans = Vec::new();
    let mut offset = 0;
    let mut fenced = false;
    let mut block = false;
    for line in source.split_inclusive('\n') {
        let chars: Vec<_> = line.chars().collect();
        let trim = line.trim_start();
        if markdown && (trim.starts_with("```") || trim.starts_with("~~~")) {
            fenced = !fenced;
            spans.push((SyntaxTokenKind::Keyword, offset, offset + chars.len()));
        } else if markdown && fenced {
            spans.push((SyntaxTokenKind::String, offset, offset + chars.len()));
        } else if markdown && trim.starts_with('#') || is_toml && trim.starts_with('[') {
            spans.push((SyntaxTokenKind::Heading, offset, offset + chars.len()));
        } else if html_like {
            highlight_markup_line(&chars, offset, &mut spans);
        } else {
            let mut at = 0;
            let symbol: Vec<_> = comment.chars().collect();
            while at < chars.len() {
                let begin = at;
                let ch = chars[at];
                let remaining = &chars[at..];
                let token = if block
                    || (comment == "//" || lang == "css" || lang == "scss")
                        && remaining.starts_with(&['/', '*'])
                {
                    if !block {
                        at += 2;
                    }
                    let end = chars[at..].windows(2).position(|pair| pair == ['*', '/']);
                    block = end.is_none();
                    at = end.map_or(chars.len(), |end| at + end + 2);
                    Some(SyntaxTokenKind::Comment)
                } else if !symbol.is_empty() && remaining.starts_with(&symbol) {
                    at = chars.len();
                    Some(SyntaxTokenKind::Comment)
                } else if rust_like && ch == '\'' {
                    if let Some(end) = rust_char_literal_end(&chars, at) {
                        at = end;
                        Some(SyntaxTokenKind::String)
                    } else {
                        at += 1;
                        while chars
                            .get(at)
                            .is_some_and(|ch| ch.is_alphanumeric() || *ch == '_')
                        {
                            at += 1;
                        }
                        None
                    }
                } else if matches!(ch, '"' | '\'' | '`') && (!markdown || ch == '`') {
                    at += 1;
                    while at < chars.len() {
                        let current = chars[at];
                        at += 1;
                        if current == ch {
                            break;
                        }
                        if current == '\\' && at < chars.len() {
                            at += 1;
                        }
                    }
                    Some(SyntaxTokenKind::String)
                } else if !markdown && (ch.is_alphanumeric() || ch == '_') {
                    at += 1;
                    while chars
                        .get(at)
                        .is_some_and(|ch| ch.is_alphanumeric() || *ch == '_')
                    {
                        at += 1;
                    }
                    let word: String = chars[begin..at].iter().collect();
                    if ch.is_ascii_digit() {
                        Some(SyntaxTokenKind::Number)
                    } else if keywords.split_ascii_whitespace().any(|keyword| {
                        if case_insensitive {
                            word.eq_ignore_ascii_case(keyword)
                        } else {
                            word == keyword
                        }
                    }) {
                        Some(SyntaxTokenKind::Keyword)
                    } else if structured
                        && matches!(
                            chars[at..].iter().find(|ch| !ch.is_whitespace()),
                            Some(':' | '=')
                        )
                    {
                        Some(SyntaxTokenKind::Heading)
                    } else {
                        None
                    }
                } else {
                    at += 1;
                    None
                };
                if let Some(token) = token {
                    spans.push((token, offset + begin, offset + at));
                }
            }
        }
        offset += chars.len();
    }
    spans
}

fn highlight_markup_line(
    chars: &[char],
    offset: usize,
    spans: &mut Vec<(SyntaxTokenKind, usize, usize)>,
) {
    let mut at = 0;
    while at < chars.len() {
        if chars[at..].starts_with(&['<', '!', '-', '-']) {
            let begin = at;
            at += 4;
            if let Some(end) = chars[at..]
                .windows(3)
                .position(|window| window == ['-', '-', '>'])
            {
                at += end + 3;
            } else {
                at = chars.len();
            }
            spans.push((SyntaxTokenKind::Comment, offset + begin, offset + at));
        } else if chars[at] == '<' {
            let begin = at;
            at += 1;
            if chars.get(at) == Some(&'/') {
                at += 1;
            }
            while chars
                .get(at)
                .is_some_and(|ch| ch.is_alphanumeric() || matches!(*ch, '-' | '_' | ':'))
            {
                at += 1;
            }
            spans.push((SyntaxTokenKind::Keyword, offset + begin, offset + at));
        } else if matches!(chars[at], '"' | '\'') {
            let quote = chars[at];
            let begin = at;
            at += 1;
            while at < chars.len() {
                let current = chars[at];
                at += 1;
                if current == quote {
                    break;
                }
            }
            spans.push((SyntaxTokenKind::String, offset + begin, offset + at));
        } else {
            at += 1;
        }
    }
}

fn rust_char_literal_end(chars: &[char], start: usize) -> Option<usize> {
    let next = *chars.get(start + 1)?;
    if next == '\'' || next == '\n' {
        return None;
    }
    if next != '\\' {
        return (chars.get(start + 2) == Some(&'\'')).then_some(start + 3);
    }
    let escaped = *chars.get(start + 2)?;
    match escaped {
        'x' => (chars.get(start + 5) == Some(&'\'')).then_some(start + 6),
        'u' if chars.get(start + 3) == Some(&'{') => {
            let mut cursor = start + 4;
            while cursor < chars.len() && chars[cursor] != '}' && chars[cursor] != '\n' {
                cursor += 1;
            }
            (chars.get(cursor) == Some(&'}') && chars.get(cursor + 1) == Some(&'\''))
                .then_some(cursor + 2)
        }
        _ => (chars.get(start + 3) == Some(&'\'')).then_some(start + 4),
    }
}

/// Offsets count Unicode scalar values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SyntaxTokenInfo {
    pub kind: SyntaxTokenKind,
    pub start: u64,
    pub end: u64,
}

#[uniffi::export]
pub fn highlight_syntax(language: Option<String>, source: String) -> Vec<SyntaxTokenInfo> {
    highlight(language.as_deref(), &source)
}

pub(crate) fn highlight(language: Option<&str>, source: &str) -> Vec<SyntaxTokenInfo> {
    spans_for_language(language, source)
        .into_iter()
        .map(|(kind, start, end)| SyntaxTokenInfo {
            kind,
            start: start as u64,
            end: end as u64,
        })
        .collect()
}
