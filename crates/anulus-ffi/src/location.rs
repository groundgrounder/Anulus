use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub col: Option<usize>,
}

/// Character-indexed path span detected in plain text or Markdown paragraphs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedPath {
    pub start_char: usize,
    pub end_char: usize,
    pub raw: String,
}

const KNOWN_EXTENSIONS: &[&str] = &[
    "rs",
    "md",
    "mmd",
    "mermaid",
    "toml",
    "yaml",
    "yml",
    "json",
    "jsonl",
    "py",
    "ts",
    "tsx",
    "js",
    "jsx",
    "mjs",
    "cjs",
    "sh",
    "bash",
    "zsh",
    "nix",
    "css",
    "scss",
    "html",
    "htm",
    "xml",
    "svg",
    "txt",
    "log",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "go",
    "java",
    "kt",
    "swift",
    "rb",
    "php",
    "sql",
    "csv",
    "ini",
    "cfg",
    "conf",
    "lock",
    "diff",
    "patch",
    "makefile",
    "dockerfile",
];

pub fn location(value: &str, cwd: &Path, home: &Path) -> Option<Location> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let (value, anchor) = value
        .split_once('#')
        .map_or((value, None), |(file, fragment)| {
            let line = fragment
                .strip_prefix('L')
                .and_then(|line| line.parse::<usize>().ok())
                .filter(|line| *line > 0);
            (file, line)
        });
    let path = if let Some(uri) = value.strip_prefix("file://") {
        let uri = if uri.starts_with('/') {
            uri
        } else {
            uri.strip_prefix("localhost")?
                .strip_prefix('/')
                .map(|_| &uri["localhost".len()..])?
        };
        unescape_uri_path(uri)?
    } else {
        if value.contains("://") {
            return None;
        }
        value.to_owned()
    };
    let split_number = |value: &str| {
        value.rsplit_once(':').and_then(|(body, digits)| {
            digits
                .parse::<usize>()
                .ok()
                .filter(|number| *number > 0)
                .map(|number| (body.len(), number))
        })
    };
    let (path, line, col) = match (anchor, split_number(&path)) {
        (Some(line), _) => (path.as_str(), Some(line), None),
        (None, Some((end, number))) => {
            let body = &path[..end];
            if let Some((end, line)) = split_number(body) {
                (&body[..end], Some(line), Some(number))
            } else {
                (body, Some(number), None)
            }
        }
        (None, None) => (path.as_str(), None, None),
    };
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    let path = if let Some(relative) = path.strip_prefix("~/") {
        home.join(relative.trim_start_matches('/'))
    } else {
        cwd.join(path)
    };
    Some(Location { path, line, col })
}

/// Detect clickable file path tokens (including optional `:line`, `:line:col`, or `#Lline`)
/// inside arbitrary text without false positives on URLs, numbers, or version tags (`v0.2.0`).
pub fn find_paths(text: &str, base_dir: Option<&Path>) -> Vec<DetectedPath> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let len = chars.len();
    let mut found = Vec::new();
    let mut i = 0;

    while i < len {
        if is_token_delimiter(chars[i].1) {
            i += 1;
            continue;
        }
        let token_start = i;
        while i < len && !is_token_delimiter(chars[i].1) {
            i += 1;
        }
        let token_end = i;

        // Trim surrounding quotes/brackets/punctuation.
        let mut s = token_start;
        let mut e = token_end;
        while s < e && is_leading_punct(chars[s].1) {
            s += 1;
        }
        while e > s && is_trailing_punct(chars[e - 1].1) {
            e -= 1;
        }
        if s >= e {
            continue;
        }

        // Also handle key=path forms like `l3_report=/abs/path.md` or `path=src/main.rs:12`.
        if let Some(eq_rel) = chars[s..e].iter().position(|(_, ch)| *ch == '=') {
            let after_eq = s + eq_rel + 1;
            if after_eq < e {
                let mut sub_s = after_eq;
                let mut sub_e = e;
                while sub_s < sub_e && is_leading_punct(chars[sub_s].1) {
                    sub_s += 1;
                }
                while sub_e > sub_s && is_trailing_punct(chars[sub_e - 1].1) {
                    sub_e -= 1;
                }
                if sub_s < sub_e {
                    let candidate = slice_chars(text, &chars, sub_s, sub_e);
                    if looks_like_workspace_path(candidate, base_dir) {
                        found.push(DetectedPath {
                            start_char: sub_s,
                            end_char: sub_e,
                            raw: candidate.to_owned(),
                        });
                        continue;
                    }
                }
            }
        }

        let candidate = slice_chars(text, &chars, s, e);
        if looks_like_workspace_path(candidate, base_dir) {
            found.push(DetectedPath {
                start_char: s,
                end_char: e,
                raw: candidate.to_owned(),
            });
        }
    }

    found
}

fn slice_chars<'a>(text: &'a str, chars: &[(usize, char)], start: usize, end: usize) -> &'a str {
    let byte_start = chars[start].0;
    let byte_end = if end < chars.len() {
        chars[end].0
    } else {
        text.len()
    };
    &text[byte_start..byte_end]
}

fn is_token_delimiter(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '，' | '。'
                | '；'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '「'
                | '」'
                | '、'
                | '|'
        )
}

fn is_leading_punct(ch: char) -> bool {
    matches!(ch, '(' | '[' | '{' | '<' | '\'' | '"' | '`' | '*' | '_')
}

fn is_trailing_punct(ch: char) -> bool {
    matches!(
        ch,
        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '>' | '\'' | '"' | '`' | '*' | '_'
    )
}

fn looks_like_workspace_path(token: &str, base_dir: Option<&Path>) -> bool {
    if token.len() < 2 || token.chars().any(char::is_control) {
        return false;
    }
    if let Some(rest) = token.strip_prefix("file://") {
        return rest.starts_with('/') || rest.starts_with("localhost/");
    }
    if token.contains("://") || token.starts_with("mailto:") || token.contains('@') {
        return false;
    }
    let (without_anchor, has_anchor) =
        token.split_once("#L").map_or((token, false), |(p, line)| {
            (
                p,
                !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()),
            )
        });
    let (raw_path, has_line) = strip_line_col_suffix(without_anchor);
    if raw_path.is_empty() || raw_path.ends_with('/') {
        return false;
    }
    // Reject pure numbers, decimals, and semantic versions like `v0.2.0`, `1.2.3`.
    if is_version_or_number(raw_path) {
        return false;
    }
    let has_slash = raw_path.contains('/');
    if has_slash {
        // Require at least one alphanumeric path segment and valid characters.
        let segments: Vec<&str> = raw_path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return false;
        }
        let last = *segments.last().unwrap();
        if last == "." || last == ".." {
            return false;
        }
        if !last.chars().any(|c| c.is_alphanumeric()) {
            return false;
        }
        // Reject ratios like `1/2` or dates like `2026/12/15`.
        if segments
            .iter()
            .all(|seg| seg.chars().all(|c| c.is_ascii_digit()))
        {
            return false;
        }
        if raw_path.starts_with('/')
            || raw_path.starts_with("~/")
            || raw_path.starts_with("./")
            || raw_path.starts_with("../")
        {
            return true;
        }
        if has_known_extension(last) || has_line || has_anchor {
            return true;
        }
        return base_dir.is_some_and(|dir| dir.join(raw_path).exists());
    }

    // Bare filename without slash: require a known extension or an existing file under base_dir.
    if !raw_path.contains('.') {
        return false;
    }
    if has_known_extension(raw_path) {
        return true;
    }
    if (has_line || has_anchor) && base_dir.is_some_and(|dir| dir.join(raw_path).is_file()) {
        return true;
    }
    base_dir.is_some_and(|dir| dir.join(raw_path).is_file())
}

fn strip_line_col_suffix(value: &str) -> (&str, bool) {
    fn split_one(s: &str) -> Option<&str> {
        s.rsplit_once(':').and_then(|(head, tail)| {
            (!head.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()))
                .then_some(head)
        })
    }
    if let Some(once) = split_one(value) {
        if let Some(twice) = split_one(once) {
            return (twice, true);
        }
        return (once, true);
    }
    (value, false)
}

fn is_version_or_number(value: &str) -> bool {
    let trimmed = value
        .strip_prefix('v')
        .or_else(|| value.strip_prefix('V'))
        .unwrap_or(value);
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
        && trimmed.chars().any(|c| c.is_ascii_digit())
        && !trimmed.contains('/')
}

fn has_known_extension(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() || ext.len() > 10 {
        return false;
    }
    let lower = ext.to_ascii_lowercase();
    KNOWN_EXTENSIONS.contains(&lower.as_str())
}

fn unescape_uri_path(value: &str) -> Option<String> {
    let mut source = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = source.next() {
        if byte == b'%' {
            let high = char::from(source.next()?).to_digit(16)?;
            let low = char::from(source.next()?).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ResolvedLinkTargetInfo {
    ExternalUri {
        uri: String,
    },
    LocalPath {
        path: String,
        line: Option<u64>,
        col: Option<u64>,
    },
}

#[uniffi::export]
pub fn resolve_link_target(
    destination: String,
    base_dir: Option<String>,
    home_dir: String,
) -> Option<ResolvedLinkTargetInfo> {
    resolve(
        &destination,
        base_dir.as_deref().map(Path::new),
        Path::new(&home_dir),
    )
}

pub(crate) fn resolve(
    destination: &str,
    base_dir: Option<&Path>,
    home_dir: &Path,
) -> Option<ResolvedLinkTargetInfo> {
    let destination = destination.trim();
    if destination.is_empty()
        || destination.starts_with('#')
        || destination.chars().any(char::is_control)
    {
        return None;
    }
    let lower = destination.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return Some(ResolvedLinkTargetInfo::ExternalUri {
            uri: destination.into(),
        });
    }
    let base = base_dir.unwrap_or_else(|| Path::new("."));
    let location = location(destination, base, home_dir)?;
    Some(ResolvedLinkTargetInfo::LocalPath {
        path: location.path.to_string_lossy().into_owned(),
        line: location.line.map(|n| n as u64),
        col: location.col.map(|n| n as u64),
    })
}
