use anulus_core::document::{
    location::{
        self, DEFAULT_MAX_STAT_PROBES, DetectedPath, Location, ResolvedLinkTarget,
        encode_plain_path_for_markdown, find_path_candidates, find_paths, find_paths_with_budget,
        markdown_location, merge_detected_paths, resolve_markdown_link_target,
        verify_path_candidates,
    },
    markdown_parser::{self, LinkSpan, MAX_MARKDOWN_INPUT_BYTES, ParsedBlock},
    syntax::{
        MAX_SYNTAX_LINE_BYTES, SyntaxLineState, SyntaxTokenKind, byte_spans_for_language,
        spans_for_byte_window, spans_for_language, spans_for_line, spans_for_line_window,
    },
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[test]
fn shared_location_supports_hashes_lowercase_anchors_percent_decoding_and_blocks_traversal_and_schemes()
 {
    let base = Path::new("/workspace");
    let home = Path::new("/var/tester");

    // Plain-text filenames with literal `#` and uppercase/lowercase `#L`/`#l` anchors.
    assert_eq!(
        location::location("notes#draft.md", base, home),
        Some(Location {
            path: PathBuf::from("/workspace/notes#draft.md"),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        location::location("file.rs#l42", base, home),
        Some(Location {
            path: PathBuf::from("/workspace/file.rs"),
            line: Some(42),
            col: None,
        })
    );
    assert_eq!(
        location::location("notes#draft.md#L12", base, home),
        Some(Location {
            path: PathBuf::from("/workspace/notes#draft.md"),
            line: Some(12),
            col: None,
        })
    );
    assert_eq!(
        location::location("~/docs/readme.md:7:2", base, home),
        Some(Location {
            path: PathBuf::from("/var/tester/docs/readme.md"),
            line: Some(7),
            col: Some(2),
        })
    );

    // Markdown `%23` decoding and round-trip encoding.
    let encoded = encode_plain_path_for_markdown("notes#draft.md#l42");
    assert_eq!(encoded, "notes%23draft.md#L42");
    assert_eq!(
        markdown_location(&encoded, base, home),
        Some(Location {
            path: PathBuf::from("/workspace/notes#draft.md"),
            line: Some(42),
            col: None,
        })
    );
    assert_eq!(
        markdown_location("file:///tmp/notes%231.md#L9", base, home),
        Some(Location {
            path: PathBuf::from("/tmp/notes#1.md"),
            line: Some(9),
            col: None,
        })
    );
    assert_eq!(
        markdown_location("guide.md#l2", base, home),
        Some(Location {
            path: PathBuf::from("/workspace/guide.md"),
            line: None,
            col: None,
        })
    );

    // Reject traversal (`..` / `%2e%2e`) and opaque non-whitelisted schemes (`javascript:`, `data:`).
    for rejected in [
        "~/../../etc/passwd",
        "~/%2e%2e/%2e%2e/etc/passwd",
        "../secret.rs",
        "src/../../etc/passwd",
        "%2e%2e/etc/passwd",
        "%2E%2E/secret.md",
        "file:///tmp/%2e%2e/etc/passwd",
        "javascript:1",
        "javascript:alert(1)",
        "JavaScript:void(0)",
        "data:text/html,<h1>x</h1>",
        "vbscript:msgbox(1)",
        "file:/etc/passwd",
        "about:blank",
    ] {
        assert!(
            location::location(rejected, base, home).is_none(),
            "location must reject {rejected}"
        );
        assert!(
            markdown_location(rejected, base, home).is_none(),
            "markdown_location must reject {rejected}"
        );
        assert!(
            resolve_markdown_link_target(rejected, Some(base), home).is_none(),
            "resolve_markdown_link_target must reject {rejected}"
        );
        assert!(
            find_paths(rejected, Some(base)).is_empty(),
            "find_paths must ignore {rejected}"
        );
    }

    // Legitimate external links remain accepted by link target resolution.
    assert_eq!(
        resolve_markdown_link_target("https://example.test/docs", Some(base), home),
        Some(ResolvedLinkTarget::ExternalUri(
            "https://example.test/docs".into()
        ))
    );
    assert_eq!(
        resolve_markdown_link_target("mailto:dev@example.test", Some(base), home),
        Some(ResolvedLinkTarget::ExternalUri(
            "mailto:dev@example.test".into()
        ))
    );
}

#[test]
fn location_splits_zero_stat_candidates_and_enforces_stat_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut text = String::new();
    for idx in 0..10 {
        let name = format!("item{idx}.customext");
        fs::write(dir.path().join(&name), "data").unwrap();
        text.push_str(&name);
        text.push(' ');
    }
    text.push_str("known.rs");

    let candidates = find_path_candidates(&text);
    assert_eq!(candidates.len(), 11);
    assert!(candidates[..10].iter().all(|c| c.probe_path.is_some()));
    assert!(candidates[10].probe_path.is_none());

    // Zero stat budget still accepts syntactically confirmed paths (`known.rs`) without I/O.
    let zero = verify_path_candidates(candidates.clone(), Some(dir.path()), 0);
    assert_eq!(zero.len(), 1);
    assert_eq!(zero[0].raw, "known.rs");

    // Budget of 3 probes accepts only the first 3 stat-requiring candidates plus `known.rs`.
    let limited = find_paths_with_budget(&text, Some(dir.path()), 3);
    assert_eq!(limited.len(), 4);
    assert_eq!(limited[0].raw, "item0.customext");
    assert_eq!(limited[2].raw, "item2.customext");
    assert_eq!(limited[3].raw, "known.rs");
    assert_eq!(DEFAULT_MAX_STAT_PROBES, 256);
}

#[test]
fn syntax_guards_overlong_lines_and_eliminates_rust_unicode_escape_quadratic_dos() {
    // 1. > 16 KiB single line is skipped quickly without hanging.
    let overlong = format!(
        "let x = \"{}\";\nfn after() {{}}\n",
        "a".repeat(MAX_SYNTAX_LINE_BYTES + 2048)
    );
    let started = Instant::now();
    let spans = spans_for_language(Some("rust"), &overlong);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(250),
        "overlong line scan took {elapsed:?}"
    );
    // Line 1 is skipped; line 2 (`fn after() {}`) is still highlighted accurately.
    let line1_chars = overlong
        .split_inclusive('\n')
        .next()
        .unwrap()
        .chars()
        .count();
    assert!(
        spans.iter().all(|&(_, start, _)| start >= line1_chars),
        "overlong line must not emit lexical spans"
    );
    assert!(spans.contains(&(SyntaxTokenKind::Keyword, line1_chars, line1_chars + 2)));

    // 2. 50 KB repeated unclosed `'\u{` (both within a 16 KiB line and across lines) runs in < 250ms.
    let chunk = "'\\u{".repeat(3_500); // 14 KB per line (< 16 KiB guardrail so scanner actually runs!)
    let adversarial = format!("{chunk}\n{chunk}\n{chunk}\n{chunk}\n");
    assert!(adversarial.len() >= 50 * 1024);
    let started = Instant::now();
    let _ = spans_for_language(Some("rust"), &adversarial);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(250),
        "50 KB repeated '\\u{{ took {elapsed:?}, expected < 250ms"
    );

    // Valid Rust unicode char literals still highlight as String.
    let valid = "let c = '\\u{1F600}'; let x = '\\x41'; let 名 = 42;\n";
    let valid_spans = spans_for_language(Some("rust"), valid);
    assert!(
        valid_spans
            .iter()
            .any(|&(kind, s, e)| kind == SyntaxTokenKind::String
                && valid.chars().skip(s).take(e - s).collect::<String>() == "'\\u{1F600}'")
    );
    assert!(
        valid_spans
            .iter()
            .any(|&(kind, s, e)| kind == SyntaxTokenKind::String
                && valid.chars().skip(s).take(e - s).collect::<String>() == "'\\x41'")
    );
    assert!(
        valid_spans
            .iter()
            .any(|&(kind, s, e)| kind == SyntaxTokenKind::Number
                && valid.chars().skip(s).take(e - s).collect::<String>() == "42")
    );
}

#[test]
fn syntax_line_and_window_helpers_match_full_scan() {
    let source = "/* multi\nline */\nlet 名 = 12;\n// tail\n";
    let full = spans_for_language(Some("rust"), source);

    // Line-by-line state continuity matches full scan.
    let mut state = SyntaxLineState::default();
    let mut combined = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        for (kind, s, e) in spans_for_line(Some("rust"), line, &mut state) {
            combined.push((kind, offset + s, offset + e));
        }
        offset += line.chars().count();
    }
    assert_eq!(combined, full);

    // Line window and byte window for line 2 (`let 名 = 12;\n`) match full scan slice.
    let line2_byte_start = source.find("let").unwrap();
    let line2_byte_end = source.find("// tail").unwrap();
    let line2_char_start = source[..line2_byte_start].chars().count();
    let line2_char_end = source[..line2_byte_end].chars().count();
    let expected_line2: Vec<_> = full
        .iter()
        .copied()
        .filter(|&(_, s, e)| s >= line2_char_start && e <= line2_char_end)
        .collect();
    assert_eq!(
        spans_for_line_window(Some("rust"), source, 2, 3),
        expected_line2
    );
    assert_eq!(
        spans_for_byte_window(Some("rust"), source, line2_byte_start, line2_byte_end),
        expected_line2
    );

    // Byte spans match exact UTF-8 byte slices.
    let byte_spans = byte_spans_for_language(Some("rust"), source);
    assert!(
        byte_spans
            .iter()
            .any(|&(kind, s, e)| kind == SyntaxTokenKind::Number && &source[s..e] == "12")
    );
}

#[test]
fn link_deduplication_handles_50k_detected_paths_under_100ms() {
    let mut existing = Vec::with_capacity(5_000);
    for idx in 0..5_000 {
        let start = idx * 20;
        existing.push(LinkSpan {
            start,
            end: start + 5,
            destination: format!("existing-{idx}.md"),
        });
    }
    let mut detected = Vec::with_capacity(50_000);
    for idx in 0..50_000 {
        let start = idx * 10;
        detected.push(DetectedPath {
            start_char: start,
            end_char: start + 6,
            raw: format!("p{idx}.rs"),
        });
    }
    let started = Instant::now();
    merge_detected_paths(&mut existing, detected, encode_plain_path_for_markdown);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "50k path deduplication took {elapsed:?}, expected < 100ms"
    );
    // Half of the first 10,000 detected spans overlap existing links; the remaining 45,000 merge in.
    assert_eq!(existing.len(), 50_000);
    assert!(
        existing
            .windows(2)
            .all(|pair| pair[0].start <= pair[1].start)
    );
}

#[test]
fn markdown_parser_bounds_oversized_input_and_frontmatter() {
    let huge = "a".repeat(MAX_MARKDOWN_INPUT_BYTES + 4096);
    let doc = markdown_parser::parse_document(&huge, false);
    match doc.blocks.as_slice() {
        [ParsedBlock::RichText(rich)] => {
            assert_eq!(rich.text.len(), MAX_MARKDOWN_INPUT_BYTES);
        }
        other => panic!("expected single bounded rich text block, got {other:?}"),
    }

    // Frontmatter closed on EOF without trailing newline still parses after dead-branch removal.
    let (fm, body) = markdown_parser::parse_frontmatter("---\ntitle: EOF\n---");
    assert_eq!(fm, vec![("title".into(), "EOF".into())]);
    assert_eq!(body, "");
}
