use std::path::Path;

/// Skip lexical tokenization on single lines longer than 16 KiB (e.g. minified bundles).
pub const MAX_SYNTAX_LINE_BYTES: usize = 16 * 1024;
/// Bound `\u{...}` character-literal scanning to avoid `O(N^2)` work on unclosed escapes.
const MAX_RUST_UNICODE_ESCAPE_CHARS: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxTokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Heading,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SyntaxLineState {
    pub fenced: bool,
    pub in_block_comment: bool,
}

#[derive(Clone, Copy)]
struct LanguageSpec {
    comment: &'static str,
    keywords: &'static str,
    structured: bool,
    markdown: bool,
    rust_like: bool,
    html_like: bool,
    is_toml: bool,
    case_insensitive: bool,
    block_comments: bool,
}

fn language_spec(language: Option<&str>) -> Option<LanguageSpec> {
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
        _ => return None,
    };
    Some(LanguageSpec {
        comment,
        keywords,
        structured,
        markdown,
        rust_like,
        html_like,
        is_toml: lang == "toml",
        case_insensitive: lang == "sql",
        block_comments: comment == "//" || lang == "css" || lang == "scss",
    })
}

/// Highlight a source string using the file extension of `path`, returning Unicode scalar offsets.
pub fn spans_for_path(path: &Path, source: &str) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let extension = path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    spans_for_language(Some(extension), source)
}

/// Highlight `source` for `language`, returning Unicode scalar offsets `(kind, start_char, end_char)`.
pub fn spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let mut line_spans = Vec::new();
    let mut state = SyntaxLineState::default();
    let mut char_offset = 0usize;
    for line in source.split_inclusive('\n') {
        line_spans.clear();
        scan_line_bytes(spec, line, &mut state, &mut line_spans);
        char_offset = append_line_char_spans(line, char_offset, &line_spans, &mut spans);
    }
    spans
}

/// Highlight `source` for `language`, returning UTF-8 byte offsets `(kind, start_byte, end_byte)`.
pub fn byte_spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let mut line_spans = Vec::new();
    let mut state = SyntaxLineState::default();
    let mut byte_offset = 0usize;
    for line in source.split_inclusive('\n') {
        line_spans.clear();
        scan_line_bytes(spec, line, &mut state, &mut line_spans);
        spans.extend(
            line_spans
                .iter()
                .map(|&(kind, start, end)| (kind, byte_offset + start, byte_offset + end)),
        );
        byte_offset += line.len();
    }
    spans
}

/// Highlight a single line using persistent cross-line `state`, returning line-local char offsets.
pub fn spans_for_line(
    language: Option<&str>,
    line: &str,
    state: &mut SyntaxLineState,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut line_spans = Vec::new();
    scan_line_bytes(spec, line, state, &mut line_spans);
    let mut out = Vec::with_capacity(line_spans.len());
    append_line_char_spans(line, 0, &line_spans, &mut out);
    out
}

/// Highlight a single line using persistent cross-line `state`, returning line-local byte offsets.
pub fn byte_spans_for_line(
    language: Option<&str>,
    line: &str,
    state: &mut SyntaxLineState,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    scan_line_bytes(spec, line, state, &mut out);
    out
}

/// Highlight only lines overlapping `[byte_start, byte_end)` in `source`, returning document-wide
/// Unicode scalar offsets while still maintaining fence/block-comment state from preceding lines.
pub fn spans_for_byte_window(
    language: Option<&str>,
    source: &str,
    byte_start: usize,
    byte_end: usize,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    if byte_start >= byte_end || byte_start >= source.len() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut line_spans = Vec::new();
    let mut state = SyntaxLineState::default();
    let mut byte_offset = 0usize;
    let mut char_offset = 0usize;
    for line in source.split_inclusive('\n') {
        let line_end = byte_offset + line.len();
        if byte_offset >= byte_end {
            break;
        }
        if line_end <= byte_start {
            advance_state_only(spec, line, &mut state);
            char_offset += line_char_len(line);
        } else {
            line_spans.clear();
            scan_line_bytes(spec, line, &mut state, &mut line_spans);
            char_offset = append_line_char_spans(line, char_offset, &line_spans, &mut spans);
        }
        byte_offset = line_end;
    }
    spans
}

/// Highlight only lines in `[start_line, end_line)` (0-based), returning document-wide Unicode
/// scalar offsets while maintaining fence/block-comment state across earlier lines.
pub fn spans_for_line_window(
    language: Option<&str>,
    source: &str,
    start_line: usize,
    end_line: usize,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    if start_line >= end_line {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut line_spans = Vec::new();
    let mut state = SyntaxLineState::default();
    let mut char_offset = 0usize;
    for (line_idx, line) in source.split_inclusive('\n').enumerate() {
        if line_idx >= end_line {
            break;
        }
        if line_idx < start_line {
            advance_state_only(spec, line, &mut state);
            char_offset += line_char_len(line);
        } else {
            line_spans.clear();
            scan_line_bytes(spec, line, &mut state, &mut line_spans);
            char_offset = append_line_char_spans(line, char_offset, &line_spans, &mut spans);
        }
    }
    spans
}

fn line_char_len(line: &str) -> usize {
    if line.is_ascii() {
        line.len()
    } else {
        line.chars().count()
    }
}

fn append_line_char_spans(
    line: &str,
    char_offset: usize,
    byte_spans: &[(SyntaxTokenKind, usize, usize)],
    out: &mut Vec<(SyntaxTokenKind, usize, usize)>,
) -> usize {
    if line.is_ascii() {
        out.extend(
            byte_spans
                .iter()
                .map(|&(kind, start, end)| (kind, char_offset + start, char_offset + end)),
        );
        return char_offset + line.len();
    }
    let mut byte_cursor = 0usize;
    let mut char_cursor = char_offset;
    for &(kind, start_byte, end_byte) in byte_spans {
        if start_byte > byte_cursor {
            char_cursor += line[byte_cursor..start_byte].chars().count();
            byte_cursor = start_byte;
        }
        let start_char = char_cursor;
        if end_byte > byte_cursor {
            char_cursor += line[byte_cursor..end_byte].chars().count();
            byte_cursor = end_byte;
        }
        out.push((kind, start_char, char_cursor));
    }
    if byte_cursor < line.len() {
        char_cursor += line[byte_cursor..].chars().count();
    }
    char_cursor
}

fn advance_state_only(spec: LanguageSpec, line: &str, state: &mut SyntaxLineState) {
    if line.len() > MAX_SYNTAX_LINE_BYTES {
        if state.in_block_comment && line.contains("*/") {
            state.in_block_comment = false;
        }
        return;
    }
    if spec.markdown {
        let trim = line.trim_start();
        if trim.starts_with("```") || trim.starts_with("~~~") {
            state.fenced = !state.fenced;
        }
        return;
    }
    if !spec.block_comments {
        return;
    }
    let mut ignored = Vec::new();
    scan_line_bytes(spec, line, state, &mut ignored);
}

fn scan_line_bytes(
    spec: LanguageSpec,
    line: &str,
    state: &mut SyntaxLineState,
    spans: &mut Vec<(SyntaxTokenKind, usize, usize)>,
) {
    if line.len() > MAX_SYNTAX_LINE_BYTES {
        if state.in_block_comment && line.contains("*/") {
            state.in_block_comment = false;
        }
        return;
    }
    let trim = line.trim_start();
    if spec.markdown && (trim.starts_with("```") || trim.starts_with("~~~")) {
        state.fenced = !state.fenced;
        spans.push((SyntaxTokenKind::Keyword, 0, line.len()));
        return;
    }
    if spec.markdown && state.fenced {
        spans.push((SyntaxTokenKind::String, 0, line.len()));
        return;
    }
    if (spec.markdown && trim.starts_with('#')) || (spec.is_toml && trim.starts_with('[')) {
        spans.push((SyntaxTokenKind::Heading, 0, line.len()));
        return;
    }
    if spec.html_like {
        highlight_markup_line(line, spans);
        return;
    }

    let mut at = 0usize;
    while at < line.len() {
        let begin = at;
        let remaining = &line[at..];
        let ch = remaining.chars().next().unwrap();
        let token =
            if state.in_block_comment || (spec.block_comments && remaining.starts_with("/*")) {
                if !state.in_block_comment {
                    at += 2;
                }
                if let Some(end) = line[at..].find("*/") {
                    state.in_block_comment = false;
                    at += end + 2;
                } else {
                    state.in_block_comment = true;
                    at = line.len();
                }
                Some(SyntaxTokenKind::Comment)
            } else if !spec.comment.is_empty() && remaining.starts_with(spec.comment) {
                at = line.len();
                Some(SyntaxTokenKind::Comment)
            } else if spec.rust_like && ch == '\'' {
                if let Some(end) = rust_char_literal_end(line, at) {
                    at = end;
                    Some(SyntaxTokenKind::String)
                } else {
                    at += 1;
                    while let Some(next) = line[at..].chars().next() {
                        if next.is_alphanumeric() || next == '_' {
                            at += next.len_utf8();
                        } else {
                            break;
                        }
                    }
                    None
                }
            } else if matches!(ch, '"' | '\'' | '`') && (!spec.markdown || ch == '`') {
                at += 1;
                while at < line.len() {
                    let current = line[at..].chars().next().unwrap();
                    at += current.len_utf8();
                    if current == ch {
                        break;
                    }
                    if current == '\\'
                        && let Some(escaped) = line[at..].chars().next()
                    {
                        at += escaped.len_utf8();
                    }
                }
                Some(SyntaxTokenKind::String)
            } else if !spec.markdown && (ch.is_alphanumeric() || ch == '_') {
                at += ch.len_utf8();
                while let Some(next) = line[at..].chars().next() {
                    if next.is_alphanumeric() || next == '_' {
                        at += next.len_utf8();
                    } else {
                        break;
                    }
                }
                let word = &line[begin..at];
                if ch.is_ascii_digit() {
                    Some(SyntaxTokenKind::Number)
                } else if spec.keywords.split_ascii_whitespace().any(|keyword| {
                    if spec.case_insensitive {
                        word.eq_ignore_ascii_case(keyword)
                    } else {
                        word == keyword
                    }
                }) {
                    Some(SyntaxTokenKind::Keyword)
                } else if spec.structured && line[at..].trim_start().starts_with([':', '=']) {
                    Some(SyntaxTokenKind::Heading)
                } else {
                    None
                }
            } else {
                at += ch.len_utf8();
                None
            };
        if let Some(token) = token {
            spans.push((token, begin, at));
        }
    }
}

fn highlight_markup_line(line: &str, spans: &mut Vec<(SyntaxTokenKind, usize, usize)>) {
    let mut at = 0usize;
    while at < line.len() {
        let remaining = &line[at..];
        if remaining.starts_with("<!--") {
            let begin = at;
            at += 4;
            if let Some(end) = line[at..].find("-->") {
                at += end + 3;
            } else {
                at = line.len();
            }
            spans.push((SyntaxTokenKind::Comment, begin, at));
        } else if remaining.starts_with('<') {
            let begin = at;
            at += 1;
            if line.as_bytes().get(at) == Some(&b'/') {
                at += 1;
            }
            while let Some(ch) = line[at..].chars().next() {
                if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ':') {
                    at += ch.len_utf8();
                } else {
                    break;
                }
            }
            spans.push((SyntaxTokenKind::Keyword, begin, at));
        } else if remaining.starts_with(['"', '\'']) {
            let quote = remaining.as_bytes()[0] as char;
            let begin = at;
            at += 1;
            while at < line.len() {
                let current = line[at..].chars().next().unwrap();
                at += current.len_utf8();
                if current == quote {
                    break;
                }
            }
            spans.push((SyntaxTokenKind::String, begin, at));
        } else {
            let ch = remaining.chars().next().unwrap();
            at += ch.len_utf8();
        }
    }
}

fn rust_char_literal_end(line: &str, start: usize) -> Option<usize> {
    let after_quote = start + 1;
    let next = line[after_quote..].chars().next()?;
    if next == '\'' || next == '\n' {
        return None;
    }
    if next != '\\' {
        let close = after_quote + next.len_utf8();
        return (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1);
    }
    let after_slash = after_quote + 1;
    let escaped = line[after_slash..].chars().next()?;
    match escaped {
        'x' => {
            let mut iter = line[after_slash + 1..].char_indices();
            let _ = iter.next()?;
            let _ = iter.next()?;
            let (rel, closing) = iter.next()?;
            (closing == '\'').then_some(after_slash + 1 + rel + 1)
        }
        'u' if line.as_bytes().get(after_slash + 1) == Some(&b'{') => {
            let body_start = after_slash + 2;
            let mut scanned = 0usize;
            let mut iter = line[body_start..].char_indices();
            while let Some((rel, ch)) = iter.next() {
                if ch == '}' {
                    return matches!(iter.next(), Some((_, '\''))).then_some(body_start + rel + 2);
                }
                if ch == '\n' || scanned >= MAX_RUST_UNICODE_ESCAPE_CHARS {
                    return None;
                }
                scanned += 1;
            }
            None
        }
        _ => {
            let close = after_slash + escaped.len_utf8();
            (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1)
        }
    }
}
