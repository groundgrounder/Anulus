use anulus_diagram::{DiagramEngine, DiagramError, Primitive, Theme};

fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn diagram_engine_is_send_and_sync() {
    assert_send_sync::<DiagramEngine>();
}

#[test]
fn engine_extracts_fenced_mermaid_blocks_and_renders_markdown_blocks() {
    let md = "\
# Architecture

```rust
fn ignored() {}
```

```mermaid
flowchart LR
    A[开始] --> B[处理]
    B --> C[完成]
```

```mermaid
sequenceDiagram
    participant U as 用户
    participant S as 服务
    U->>S: 请求
    S-->>U: 响应
```
";

    let blocks = DiagramEngine::mermaid_blocks(md);
    assert_eq!(blocks.len(), 2);
    assert!(blocks[0].source.contains("flowchart LR"));
    assert!(blocks[1].source.contains("sequenceDiagram"));

    let engine = DiagramEngine::new().expect("initialize diagram engine");
    let first = engine
        .render_block(md, false, 1, 560.0, Theme::Light, &[])
        .expect("render first mermaid block");
    assert_eq!(first.metrics.diagram_kind, "flowchart");
    assert!(first.width > 0.0 && first.height > 0.0);
    assert!(
        first
            .primitives
            .iter()
            .any(|p| matches!(p, Primitive::Text(span) if span.text.contains("开始")))
    );

    let second = engine
        .render_block(md, false, 2, 560.0, Theme::Light, &[])
        .expect("render second mermaid block");
    assert_eq!(second.metrics.diagram_kind, "sequence");
    assert!(second.width > 0.0 && second.height > 0.0);

    let missing = engine.render_block(md, false, 3, 560.0, Theme::Light, &[]);
    assert!(matches!(
        missing,
        Err(DiagramError::MissingBlock { requested: 3 })
    ));
}

#[test]
fn engine_renders_representative_diagram_types_and_themes() {
    let engine = DiagramEngine::new().expect("initialize diagram engine");
    let cases = [
        (
            "flowchart",
            "flowchart TD\n  A[输入] --> B{校验}\n  B -->|通过| C[输出]\n",
        ),
        (
            "sequence",
            "sequenceDiagram\n  Alice->>Bob: 发起请求\n  Bob-->>Alice: 返回结果\n",
        ),
        (
            "state",
            "stateDiagram-v2\n  [*] --> 待命\n  待命 --> 运行\n  运行 --> [*]\n",
        ),
        (
            "class",
            "classDiagram\n  class Engine {\n    +render()\n  }\n  class Scene\n  Engine --> Scene\n",
        ),
        ("er", "erDiagram\n  WORKSPACE ||--o{ SESSION : contains\n"),
        (
            "gantt",
            "gantt\n  title 计划\n  section 阶段\n  设计 :a1, 2026-01-01, 2d\n  实现 :after a1, 3d\n",
        ),
        ("pie", "pie title 分布\n  \"阅读\" : 60\n  \"编辑\" : 40\n"),
        (
            "tree",
            "mindmap\n  root((系统))\n    解析\n    排版\n    渲染\n",
        ),
        (
            "timeline",
            "timeline\n  title 里程碑\n  2026 Q1 : 基座\n  2026 Q2 : 预览\n",
        ),
        (
            "gitgraph",
            "gitGraph\n  commit id: \"init\"\n  branch feat\n  commit id: \"preview\"\n  checkout main\n  merge feat\n",
        ),
        (
            "kanban",
            "kanban\n  todo[待办]\n    task1[构建预览]\n  done[已完成]\n    task2[矢量引擎]\n",
        ),
        (
            "quadrant",
            "quadrantChart\n  title 优先级\n  x-axis 低成本 --> 高成本\n  y-axis 低收益 --> 高收益\n  核心能力: [0.25, 0.85]\n",
        ),
    ];

    for (expected_kind, source) in cases {
        let light = engine
            .render_block(source, true, 1, 640.0, Theme::Light, &[])
            .unwrap_or_else(|err| panic!("failed light render for {expected_kind}: {err}"));
        let dark = engine
            .render_block(source, true, 1, 640.0, Theme::Dark, &[])
            .unwrap_or_else(|err| panic!("failed dark render for {expected_kind}: {err}"));

        assert_eq!(light.metrics.diagram_kind, expected_kind);
        assert_eq!(dark.metrics.diagram_kind, expected_kind);
        assert!(light.width > 0.0 && light.height > 0.0);
        assert!(dark.width > 0.0 && dark.height > 0.0);
        assert!(!light.primitives.is_empty());
        assert_ne!(
            light.primitives, dark.primitives,
            "{expected_kind} light and dark scenes should use distinct theme colors"
        );

        let svg = engine
            .render_svg(source, true, 1, 640.0, Theme::Light, &[])
            .unwrap_or_else(|err| panic!("failed svg render for {expected_kind}: {err}"));
        assert!(svg.starts_with("<svg ") && svg.trim_end().ends_with("</svg>"));
    }
}

#[test]
fn engine_supports_collapsible_nodes_and_returns_errors_for_invalid_syntax() {
    let engine = DiagramEngine::new().expect("initialize diagram engine");
    let tree = "\
flowchart TD
    Root[根节点] --> Branch[分支]
    Branch --> Leaf1[节点一]
    Branch --> Leaf2[节点二]
";
    let expanded = engine
        .render_block(tree, true, 1, 600.0, Theme::Light, &[])
        .expect("expanded flowchart");
    if let Some(collapsible) = expanded.hit_regions.iter().find(|hit| hit.can_collapse) {
        let collapsed = engine
            .render_block(
                tree,
                true,
                1,
                600.0,
                Theme::Light,
                std::slice::from_ref(&collapsible.node_id),
            )
            .expect("collapsed flowchart");
        assert!(
            collapsed
                .hit_regions
                .iter()
                .any(|hit| hit.node_id == collapsible.node_id && hit.collapsed)
        );
    }

    let syntax_err =
        engine.render_block("flowchart TD\n  A -->\n", true, 1, 480.0, Theme::Light, &[]);
    assert!(matches!(syntax_err, Err(DiagramError::Syntax { .. })));

    let unsupported = engine.render_block(
        "unknownDiagram\n  a -> b\n",
        true,
        1,
        480.0,
        Theme::Light,
        &[],
    );
    assert!(matches!(unsupported, Err(DiagramError::Unsupported { .. })));
}
