use std::path::Path;

/// Skip lexical tokenization on single lines longer than 16 KiB (e.g. minified bundles).
pub const MAX_SYNTAX_LINE_BYTES: usize = 16 * 1024;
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

pub fn spans_for_path(path: &Path, source: &str) -> Vec<(SyntaxTokenKind, usize, usize)> {
    spans_for_language(path.extension().and_then(|name| name.to_str()), source)
}

pub fn spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    scan_window(language, source, false, |_, _, _| WindowAction::Emit)
}

pub fn byte_spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    scan_window(language, source, true, |_, _, _| WindowAction::Emit)
}

pub fn spans_for_line(
    language: Option<&str>,
    line: &str,
    state: &mut SyntaxLineState,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    scan_line_bytes(spec, line, state, &mut raw);
    let mut out = Vec::with_capacity(raw.len());
    append_char_spans(line, 0, &raw, &mut out);
    out
}

pub fn spans_for_byte_window(
    language: Option<&str>,
    source: &str,
    byte_start: usize,
    byte_end: usize,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    if byte_start >= byte_end || byte_start >= source.len() {
        return Vec::new();
    }
    scan_window(language, source, false, |_, b_start, b_end| {
        if b_start >= byte_end {
            WindowAction::Stop
        } else if b_end <= byte_start {
            WindowAction::Skip
        } else {
            WindowAction::Emit
        }
    })
}

pub fn spans_for_line_window(
    language: Option<&str>,
    source: &str,
    start_line: usize,
    end_line: usize,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    if start_line >= end_line {
        return Vec::new();
    }
    scan_window(language, source, false, |line_idx, _, _| {
        if line_idx >= end_line {
            WindowAction::Stop
        } else if line_idx < start_line {
            WindowAction::Skip
        } else {
            WindowAction::Emit
        }
    })
}

enum WindowAction {
    Skip,
    Emit,
    Stop,
}

fn scan_window(
    language: Option<&str>,
    source: &str,
    byte_offsets: bool,
    mut classify: impl FnMut(usize, usize, usize) -> WindowAction,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let mut spans = Vec::new();
    let mut line_spans = Vec::new();
    let mut state = SyntaxLineState::default();
    let mut byte_offset = 0usize;
    let mut char_offset = 0usize;
    for (line_idx, line) in source.split_inclusive('\n').enumerate() {
        let line_end = byte_offset + line.len();
        match classify(line_idx, byte_offset, line_end) {
            WindowAction::Stop => break,
            WindowAction::Skip => {
                if spec.markdown || spec.block_comments {
                    line_spans.clear();
                    scan_line_bytes(spec, line, &mut state, &mut line_spans);
                }
                if !byte_offsets {
                    char_offset += if line.is_ascii() {
                        line.len()
                    } else {
                        line.chars().count()
                    };
                }
            }
            WindowAction::Emit => {
                line_spans.clear();
                scan_line_bytes(spec, line, &mut state, &mut line_spans);
                if byte_offsets {
                    spans.extend(
                        line_spans
                            .iter()
                            .map(|&(k, s, e)| (k, byte_offset + s, byte_offset + e)),
                    );
                } else {
                    char_offset = append_char_spans(line, char_offset, &line_spans, &mut spans);
                }
            }
        }
        byte_offset = line_end;
    }
    spans
}

fn append_char_spans(
    line: &str,
    char_offset: usize,
    byte_spans: &[(SyntaxTokenKind, usize, usize)],
    out: &mut Vec<(SyntaxTokenKind, usize, usize)>,
) -> usize {
    if line.is_ascii() {
        out.extend(
            byte_spans
                .iter()
                .map(|&(k, s, e)| (k, char_offset + s, char_offset + e)),
        );
        return char_offset + line.len();
    }
    let (mut b_cur, mut c_cur) = (0usize, char_offset);
    for &(kind, s_byte, e_byte) in byte_spans {
        if s_byte > b_cur {
            c_cur += line[b_cur..s_byte].chars().count();
            b_cur = s_byte;
        }
        let s_char = c_cur;
        if e_byte > b_cur {
            c_cur += line[b_cur..e_byte].chars().count();
            b_cur = e_byte;
        }
        out.push((kind, s_char, c_cur));
    }
    c_cur + line[b_cur..].chars().count()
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
        let rem = &line[at..];
        let ch = rem.chars().next().unwrap();
        let token = if state.in_block_comment || (spec.block_comments && rem.starts_with("/*")) {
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
        } else if !spec.comment.is_empty() && rem.starts_with(spec.comment) {
            at = line.len();
            Some(SyntaxTokenKind::Comment)
        } else if spec.rust_like && ch == '\'' {
            if let Some(end) = rust_char_literal_end(line, at) {
                at = end;
                Some(SyntaxTokenKind::String)
            } else {
                at += 1;
                at += line[at..]
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(line.len() - at);
                None
            }
        } else if matches!(ch, '"' | '\'' | '`') && (!spec.markdown || ch == '`') {
            at += 1;
            while let Some(current) = line[at..].chars().next() {
                at += current.len_utf8();
                if current == ch {
                    break;
                }
                if current == '\\'
                    && let Some(esc) = line[at..].chars().next()
                {
                    at += esc.len_utf8();
                }
            }
            Some(SyntaxTokenKind::String)
        } else if !spec.markdown && (ch.is_alphanumeric() || ch == '_') {
            at += ch.len_utf8();
            at += line[at..]
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(line.len() - at);
            let word = &line[begin..at];
            if ch.is_ascii_digit() {
                Some(SyntaxTokenKind::Number)
            } else if spec.keywords.split_ascii_whitespace().any(|kw| {
                if spec.case_insensitive {
                    word.eq_ignore_ascii_case(kw)
                } else {
                    word == kw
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
        let rem = &line[at..];
        let begin = at;
        if rem.starts_with("<!--") {
            at += 4;
            at = line[at..]
                .find("-->")
                .map_or(line.len(), |end| at + end + 3);
            spans.push((SyntaxTokenKind::Comment, begin, at));
        } else if rem.starts_with('<') {
            at += 1 + usize::from(line.as_bytes().get(at + 1) == Some(&b'/'));
            at += line[at..]
                .find(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | ':'))
                .unwrap_or(line.len() - at);
            spans.push((SyntaxTokenKind::Keyword, begin, at));
        } else if rem.starts_with(['"', '\'']) {
            let quote = rem.as_bytes()[0] as char;
            at += 1;
            at = line[at..]
                .find(quote)
                .map_or(line.len(), |end| at + end + 1);
            spans.push((SyntaxTokenKind::String, begin, at));
        } else {
            at += rem.chars().next().unwrap().len_utf8();
        }
    }
}

fn rust_char_literal_end(line: &str, start: usize) -> Option<usize> {
    let next = line[start + 1..].chars().next()?;
    if next == '\'' || next == '\n' {
        return None;
    }
    if next != '\\' {
        let close = start + 1 + next.len_utf8();
        return (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1);
    }
    let after_slash = start + 2;
    let escaped = line[after_slash..].chars().next()?;
    match escaped {
        'x' => {
            let mut iter = line[after_slash + 1..].char_indices();
            iter.next()?;
            iter.next()?;
            let (rel, closing) = iter.next()?;
            (closing == '\'').then_some(after_slash + 1 + rel + 1)
        }
        'u' if line.as_bytes().get(after_slash + 1) == Some(&b'{') => {
            let body_start = after_slash + 2;
            let mut iter = line[body_start..].char_indices();
            for _ in 0..=MAX_RUST_UNICODE_ESCAPE_CHARS {
                let (rel, ch) = iter.next()?;
                if ch == '}' {
                    return matches!(iter.next(), Some((_, '\''))).then_some(body_start + rel + 2);
                }
                if ch == '\n' {
                    return None;
                }
            }
            None
        }
        _ => {
            let close = after_slash + escaped.len_utf8();
            (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1)
        }
    }
}
