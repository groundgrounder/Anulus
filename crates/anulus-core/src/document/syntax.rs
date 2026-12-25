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

const LANGUAGES: &[(&str, &str, &str)] = &[
    (
        "rs rust",
        "//",
        "as async await const crate else enum fn for if impl let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while",
    ),
    (
        "py python",
        "#",
        "and as async await break class continue def elif else except False finally for from if import in is lambda None not or pass raise return True try while with yield",
    ),
    (
        "js javascript jsx ts typescript tsx",
        "//",
        "async await break case class const default else export extends false function if import interface let new null private public return switch true type undefined var while",
    ),
    (
        "sh bash zsh shell",
        "#",
        "case do done elif else esac fi for function if in then until while",
    ),
    ("json jsonc", "", "true false null"),
    ("toml", "#", "true false"),
    ("yaml yml", "#", "true false null"),
    ("md markdown html htm xml svg", "", ""),
    (
        "mmd mermaid",
        "%%",
        "flowchart graph sequenceDiagram stateDiagram classDiagram erDiagram gantt pie mindmap timeline gitGraph quadrantChart journey kanban radar sankey treemap packet block requirementDiagram architecture C4Context C4Container C4Component C4Deployment subgraph end participant actor section title class style linkStyle click branch checkout merge commit",
    ),
    (
        "sql",
        "--",
        "select from where join left right inner outer on group order by having limit offset insert into values update set delete create table alter drop index view as and or not null is in exists distinct union all case when then else end",
    ),
    (
        "c h cc cpp cxx hpp",
        "//",
        "auto break case char class const continue default do double else enum extern false float for goto if inline int long namespace new nullptr private protected public return short signed sizeof static struct switch template this true typedef typename union unsigned using virtual void volatile while",
    ),
    (
        "go golang",
        "//",
        "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var true false nil",
    ),
    (
        "nix",
        "#",
        "let in with rec inherit if then else assert import builtins true false null",
    ),
    (
        "css scss",
        "//",
        "import media supports keyframes from to none auto inherit initial solid flex grid block inline relative absolute fixed",
    ),
];

fn language_spec(language: Option<&str>) -> Option<LanguageSpec> {
    let normalized = language.map(str::trim).unwrap_or("").to_ascii_lowercase();
    let lang = normalized
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '{'))
        .next()
        .unwrap_or("");
    let &(_, comment, keywords) = LANGUAGES
        .iter()
        .find(|(names, _, _)| names.split_ascii_whitespace().any(|n| n == lang))?;
    Some(LanguageSpec {
        comment,
        keywords,
        structured: matches!(
            lang,
            "json" | "jsonc" | "toml" | "yaml" | "yml" | "css" | "scss"
        ),
        markdown: matches!(lang, "md" | "markdown"),
        rust_like: matches!(lang, "rs" | "rust"),
        html_like: matches!(lang, "html" | "htm" | "xml" | "svg"),
        is_toml: lang == "toml",
        case_insensitive: lang == "sql",
        block_comments: comment == "//",
    })
}

pub fn spans_for_path(path: &Path, source: &str) -> Vec<(SyntaxTokenKind, usize, usize)> {
    spans_for_language(path.extension().and_then(|name| name.to_str()), source)
}

pub fn spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    scan_window(language, source, false, |_, _, _| 0)
}

pub fn byte_spans_for_language(
    language: Option<&str>,
    source: &str,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    scan_window(language, source, true, |_, _, _| 0)
}

pub fn spans_for_line(
    language: Option<&str>,
    line: &str,
    state: &mut SyntaxLineState,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let (mut raw, mut out) = (Vec::new(), Vec::new());
    scan_line_bytes(spec, line, state, &mut raw);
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
    scan_window(language, source, false, |_, s, e| {
        i8::from(s >= byte_end) - i8::from(e <= byte_start)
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
    scan_window(language, source, false, |idx, _, _| {
        i8::from(idx >= end_line) - i8::from(idx < start_line)
    })
}

fn scan_window(
    language: Option<&str>,
    source: &str,
    byte_offsets: bool,
    mut classify: impl FnMut(usize, usize, usize) -> i8,
) -> Vec<(SyntaxTokenKind, usize, usize)> {
    let Some(spec) = language_spec(language) else {
        return Vec::new();
    };
    let (mut spans, mut line_spans, mut state) =
        (Vec::new(), Vec::new(), SyntaxLineState::default());
    let (mut byte_offset, mut char_offset) = (0usize, 0usize);
    for (idx, line) in source.split_inclusive('\n').enumerate() {
        let line_end = byte_offset + line.len();
        let action = classify(idx, byte_offset, line_end);
        if action > 0 {
            break;
        }
        if action == 0 || spec.markdown || spec.block_comments {
            line_spans.clear();
            scan_line_bytes(spec, line, &mut state, &mut line_spans);
        }
        if action < 0 {
            if !byte_offsets {
                char_offset += if line.is_ascii() {
                    line.len()
                } else {
                    line.chars().count()
                };
            }
        } else if byte_offsets {
            spans.extend(
                line_spans
                    .iter()
                    .map(|&(k, s, e)| (k, byte_offset + s, byte_offset + e)),
            );
        } else {
            char_offset = append_char_spans(line, char_offset, &line_spans, &mut spans);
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
        c_cur += line[b_cur..s_byte].chars().count();
        let s_char = c_cur;
        c_cur += line[s_byte..e_byte].chars().count();
        b_cur = e_byte;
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
        let (begin, rem) = (at, &line[at..]);
        let ch = rem.chars().next().unwrap();
        let token = if state.in_block_comment || (spec.block_comments && rem.starts_with("/*")) {
            at += usize::from(!state.in_block_comment) * 2;
            (state.in_block_comment, at) = line[at..]
                .find("*/")
                .map_or((true, line.len()), |e| (false, at + e + 2));
            Some(SyntaxTokenKind::Comment)
        } else if !spec.comment.is_empty() && rem.starts_with(spec.comment) {
            at = line.len();
            Some(SyntaxTokenKind::Comment)
        } else if spec.rust_like && ch == '\'' {
            match rust_char_literal_end(line, at) {
                Some(end) => {
                    at = end;
                    Some(SyntaxTokenKind::String)
                }
                None => {
                    at = advance_ident(line, at + 1);
                    None
                }
            }
        } else if matches!(ch, '"' | '\'' | '`') && (!spec.markdown || ch == '`') {
            at += 1;
            while let Some(cur) = line[at..].chars().next() {
                at += cur.len_utf8();
                if cur == ch {
                    break;
                }
                if cur == '\\'
                    && let Some(esc) = line[at..].chars().next()
                {
                    at += esc.len_utf8();
                }
            }
            Some(SyntaxTokenKind::String)
        } else if !spec.markdown && (ch.is_alphanumeric() || ch == '_') {
            at = advance_ident(line, at + ch.len_utf8());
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

fn advance_ident(line: &str, start: usize) -> usize {
    start
        + line[start..]
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(line.len() - start)
}

fn highlight_markup_line(line: &str, spans: &mut Vec<(SyntaxTokenKind, usize, usize)>) {
    let mut at = 0usize;
    while at < line.len() {
        let (begin, rem) = (at, &line[at..]);
        if rem.starts_with("<!--") {
            at = line[at + 4..]
                .find("-->")
                .map_or(line.len(), |e| at + e + 7);
            spans.push((SyntaxTokenKind::Comment, begin, at));
        } else if rem.starts_with('<') {
            at += 1 + usize::from(line.as_bytes().get(at + 1) == Some(&b'/'));
            at += line[at..]
                .find(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_' | ':'))
                .unwrap_or(line.len() - at);
            spans.push((SyntaxTokenKind::Keyword, begin, at));
        } else if rem.starts_with(['"', '\'']) {
            let quote = rem.as_bytes()[0] as char;
            at = line[at + 1..]
                .find(quote)
                .map_or(line.len(), |e| at + e + 2);
            spans.push((SyntaxTokenKind::String, begin, at));
        } else {
            at += rem.chars().next().unwrap().len_utf8();
        }
    }
}

fn rust_char_literal_end(line: &str, start: usize) -> Option<usize> {
    let next = line[start + 1..].chars().next()?;
    if matches!(next, '\'' | '\n') {
        return None;
    }
    if next != '\\' {
        let close = start + 1 + next.len_utf8();
        return (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1);
    }
    let after = start + 2;
    let esc = line[after..].chars().next()?;
    match esc {
        'x' => {
            let (rel, closing) = line[after + 1..].char_indices().nth(2)?;
            (closing == '\'').then_some(after + 2 + rel)
        }
        'u' if line.as_bytes().get(after + 1) == Some(&b'{') => {
            let mut it = line[after + 2..].char_indices();
            for _ in 0..=MAX_RUST_UNICODE_ESCAPE_CHARS {
                let (rel, ch) = it.next()?;
                if ch == '}' {
                    return matches!(it.next(), Some((_, '\''))).then_some(after + 4 + rel);
                }
                if ch == '\n' {
                    return None;
                }
            }
            None
        }
        _ => {
            let close = after + esc.len_utf8();
            (line.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1)
        }
    }
}
