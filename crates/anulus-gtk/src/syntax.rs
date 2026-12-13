use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
    Heading,
}

pub fn spans(path: &Path, source: &str) -> Vec<(Token, usize, usize)> {
    let extension = path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let (comment, keywords) = match extension {
        "rs" => (
            "//",
            "as async await const crate else enum fn for if impl let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while",
        ),
        "py" => (
            "#",
            "and as async await break class continue def elif else except False finally for from if import in is lambda None not or pass raise return True try while with yield",
        ),
        "js" | "jsx" | "ts" | "tsx" => (
            "//",
            "async await break case class const default else export extends false function if import interface let new null private public return switch true type undefined var while",
        ),
        "sh" | "bash" | "zsh" => (
            "#",
            "case do done elif else esac fi for function if in then until while",
        ),
        "json" => ("", "true false null"),
        "toml" => ("#", "true false"),
        "yaml" | "yml" => ("#", "true false null"),
        "md" | "markdown" => ("", ""),
        _ => return Vec::new(),
    };
    let markdown = matches!(extension, "md" | "markdown");
    let structured = matches!(extension, "yaml" | "yml" | "toml" | "json");
    let mut spans = Vec::new();
    let mut offset = 0;
    let mut fenced = false;
    let mut block = false;
    for line in source.split_inclusive('\n') {
        let chars: Vec<_> = line.chars().collect();
        let trim = line.trim_start();
        if markdown && (trim.starts_with("```") || trim.starts_with("~~~")) {
            fenced = !fenced;
            spans.push((Token::Keyword, offset, offset + chars.len()));
        } else if markdown && fenced {
            spans.push((Token::String, offset, offset + chars.len()));
        } else if markdown && trim.starts_with('#') || extension == "toml" && trim.starts_with('[')
        {
            spans.push((Token::Heading, offset, offset + chars.len()));
        } else {
            let mut at = 0;
            let symbol: Vec<_> = comment.chars().collect();
            while at < chars.len() {
                let begin = at;
                let ch = chars[at];
                let remaining = &chars[at..];
                let token = if block || comment == "//" && remaining.starts_with(&['/', '*']) {
                    if !block {
                        at += 2;
                    }
                    let end = chars[at..].windows(2).position(|pair| pair == ['*', '/']);
                    block = end.is_none();
                    at = end.map_or(chars.len(), |end| at + end + 2);
                    Some(Token::Comment)
                } else if !symbol.is_empty() && remaining.starts_with(&symbol) {
                    at = chars.len();
                    Some(Token::Comment)
                } else if extension == "rs" && ch == '\'' {
                    if let Some(end) = rust_char_literal_end(&chars, at) {
                        at = end;
                        Some(Token::String)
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
                    Some(Token::String)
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
                        Some(Token::Number)
                    } else if keywords
                        .split_ascii_whitespace()
                        .any(|keyword| word == keyword)
                    {
                        Some(Token::Keyword)
                    } else if structured
                        && matches!(
                            chars[at..].iter().find(|ch| !ch.is_whitespace()),
                            Some(':' | '=')
                        )
                    {
                        Some(Token::Heading)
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
