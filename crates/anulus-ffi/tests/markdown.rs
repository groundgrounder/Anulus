use anulus_ffi::{
    DiagramRenderingInfo, MarkdownBlockInfo, MarkdownEngineHandle, ResolvedLinkTargetInfo,
    ScenePrimitive, SyntaxTokenKind, highlight_syntax, resolve_link_target,
};

#[test]
fn renders_all_diagram_kinds_to_typed_scenes() {
    let engine = MarkdownEngineHandle::new().unwrap();
    let cases = [
        (
            "flowchart",
            "flowchart TD\n A --> B\n A --> C\n B --> D\n C --> D",
        ),
        ("sequence", "sequenceDiagram\n A->>B: message"),
        ("state", "stateDiagram-v2\n [*] --> Ready"),
        ("class", "classDiagram\n class Engine\n Engine --> Scene"),
        ("er", "erDiagram\n WORKSPACE ||--o{ SESSION : contains"),
        (
            "gantt",
            "gantt\n title Plan\n section Analysis\n Design :a1, 2026-01-01, 2d",
        ),
        (
            "pie",
            "pie title Allocation\n \"Read\" : 60\n \"Write\" : 40",
        ),
        ("tree", "mindmap\n root((Plan))\n   Build\n   Check"),
        (
            "timeline",
            "timeline\n title Milestones\n 2026 Q1 : Initial release",
        ),
        (
            "gitgraph",
            "gitGraph\n commit id: \"init\"\n branch feature\n commit id: \"change\"",
        ),
        (
            "kanban",
            "kanban\n todo[Pending]\n   task[Build the package]",
        ),
        (
            "quadrant",
            "quadrantChart\n title Priority\n Topic: [0.25, 0.85]",
        ),
        (
            "xychart",
            "xychart-beta\n x-axis [Jan, Feb]\n y-axis 0 --> 10\n bar [2, 4]",
        ),
        (
            "journey",
            "journey\n title Workflow\n section Start\n   Build: 5: Developer",
        ),
        (
            "radar",
            "radar-beta\n axis a[A], b[B], c[C]\n curve sample[Sample]{1, 2, 3}",
        ),
        ("sankey", "sankey-beta\n Source,Stage,10\n Stage,Result,10"),
        (
            "treemap",
            "treemap-beta\n \"Area\"\n   \"First\": 2\n   \"Second\": 3",
        ),
        (
            "packet",
            "packet-beta\n 0-15: \"Header\"\n 16-31: \"Payload\"",
        ),
        (
            "block",
            "block-beta\n columns 2\n a[First] b[Second]\n a --> b",
        ),
        (
            "requirement",
            "requirementDiagram\n requirement target {\n id: 1\n text: \"Read a file\"\n risk: Low\n verifymethod: Test\n }",
        ),
        (
            "architecture",
            "architecture-beta\n service app(server)[Application]\n service db(database)[Database]\n app:R -- L:db",
        ),
        (
            "c4",
            "C4Context\n Person(reader, \"Reader\")\n System(app, \"App\")\n Rel(reader, app, \"Uses\")",
        ),
    ];
    assert_eq!(cases.len(), 22);
    for (kind, source) in cases {
        let render = |dark| {
            engine
                .render_mermaid_diagram(source.into(), 640.0, dark, Vec::new())
                .unwrap_or_else(|error| panic!("{kind}: {error:?}"))
        };
        let light = render(false);
        let dark = render(true);
        assert_eq!(light.metrics.diagram_kind, kind);
        assert_eq!(dark.metrics.diagram_kind, kind);
        assert!(light.width.is_finite() && light.height.is_finite());
        assert!(
            light
                .primitives
                .iter()
                .any(|primitive| matches!(primitive, ScenePrimitive::Text { .. }))
        );
        assert_ne!(light.primitives, dark.primitives, "{kind}");
    }
}

#[test]
fn markdown_retains_rich_blocks_and_a_late_diagram_failure() {
    let engine = MarkdownEngineHandle::new().unwrap();
    let document = engine.prepare_markdown(
        "---\ntitle: Example\n---\n\n**Hello** src/main.rs:3 and $literal$.\n\n> [!NOTE]\n> Note.\n\n| Key | Value |\n| --- | --- |\n| a | b |\n\n```rust\nlet x = 12;\n```\n\n```mermaid\nflowchart TD\n A --> B\n```\n\n```mermaid\nflowchart TD\n A -->\n```".into(),
        false, false, 700.0, false, Some("/sample".into()),
    );
    assert_eq!(document.frontmatter[0].key, "title");
    assert!(document.blocks.iter().any(|block| matches!(block, MarkdownBlockInfo::RichText { block } if block.text.contains("$literal$") && block.links.iter().any(|link| matches!(&link.target, Some(ResolvedLinkTargetInfo::LocalPath { path, line: Some(3), .. }) if path == "/sample/src/main.rs")))));
    assert!(
        document
            .blocks
            .iter()
            .any(|block| matches!(block, MarkdownBlockInfo::Callout { .. }))
    );
    assert!(
        document
            .blocks
            .iter()
            .any(|block| matches!(block, MarkdownBlockInfo::Table { .. }))
    );
    assert!(document.blocks.iter().any(|block| matches!(block, MarkdownBlockInfo::Code { syntax_tokens, .. } if syntax_tokens.iter().any(|token| token.kind == SyntaxTokenKind::Keyword))));
    assert!(document.blocks.iter().any(|block| matches!(
        block,
        MarkdownBlockInfo::Diagram {
            ordinal: 1,
            rendering: DiagramRenderingInfo::Scene { .. },
            ..
        }
    )));
    assert!(document.blocks.iter().any(|block| matches!(
        block,
        MarkdownBlockInfo::Diagram {
            ordinal: 2,
            rendering: DiagramRenderingInfo::Failure { .. },
            ..
        }
    )));
}

#[test]
fn resolves_file_urls_and_character_indexed_syntax() {
    assert_eq!(
        resolve_link_target(
            "file://localhost/sample/with%20space.rs#L4".into(),
            None,
            "/sample".into()
        ),
        Some(ResolvedLinkTargetInfo::LocalPath {
            path: "/sample/with space.rs".into(),
            line: Some(4),
            col: None
        })
    );
    assert!(
        resolve_link_target("file://not-local/sample.rs".into(), None, "/sample".into()).is_none()
    );
    let tokens = highlight_syntax(Some("rust".into()), "let 名 = 12".into());
    assert_eq!(tokens[1].kind, SyntaxTokenKind::Number);
    assert_eq!((tokens[1].start, tokens[1].end), (8, 10));
}

#[test]
fn local_markdown_anchors_resolve_to_the_underlying_file() {
    assert_eq!(
        resolve_link_target(
            "guide.md#intro".into(),
            Some("/sample".into()),
            "/sample".into()
        ),
        Some(ResolvedLinkTargetInfo::LocalPath {
            path: "/sample/guide.md".into(),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        resolve_link_target(
            "notes%23draft.md#L12".into(),
            Some("/sample".into()),
            "/sample".into()
        ),
        Some(ResolvedLinkTargetInfo::LocalPath {
            path: "/sample/notes#draft.md".into(),
            line: Some(12),
            col: None,
        })
    );
    for rejected in ["~/../../etc/passwd", "%2e%2e/secret.md", "javascript:1"] {
        assert!(
            resolve_link_target(rejected.into(), Some("/sample".into()), "/sample".into())
                .is_none(),
            "FFI resolve_link_target must reject {rejected}"
        );
    }

    let engine = MarkdownEngineHandle::new().unwrap();
    let doc = engine.prepare_markdown(
        "Check notes#draft.md and file.rs#l42 today.".into(),
        false,
        false,
        700.0,
        false,
        Some("/sample".into()),
    );
    let MarkdownBlockInfo::RichText { block } = &doc.blocks[0] else {
        panic!("expected rich text block");
    };
    assert_eq!(block.links.len(), 2);
    assert_eq!(
        block.links[0].target,
        Some(ResolvedLinkTargetInfo::LocalPath {
            path: "/sample/notes#draft.md".into(),
            line: None,
            col: None,
        })
    );
    assert_eq!(
        block.links[1].target,
        Some(ResolvedLinkTargetInfo::LocalPath {
            path: "/sample/file.rs".into(),
            line: Some(42),
            col: None,
        })
    );
}

#[test]
fn deeply_nested_yaml_frontmatter_lists_are_bounded_and_fast() {
    use std::time::{Duration, Instant};

    let nested = format!("{}leaf{}", "[".repeat(10_000), "]".repeat(10_000));
    let source = format!("---\ntags: {nested}\nplain: [a, \"b\", 'c']\n---\n\nBody text.\n");
    let handle = std::thread::Builder::new()
        .name("yaml-depth-check".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let engine = MarkdownEngineHandle::new().unwrap();
            let started = Instant::now();
            let document = engine.prepare_markdown(source, false, false, 700.0, false, None);
            (document, started.elapsed())
        })
        .unwrap();
    let (document, elapsed) = handle.join().unwrap();
    assert!(
        elapsed < Duration::from_millis(50),
        "deeply nested YAML frontmatter took {elapsed:?}, expected < 50ms"
    );
    assert_eq!(document.frontmatter.len(), 2);
    assert_eq!(document.frontmatter[0].key, "tags");
    assert!(document.frontmatter[0].value.contains("leaf"));
    assert_eq!(document.frontmatter[1].key, "plain");
    assert_eq!(document.frontmatter[1].value, "a, b, c");
}
