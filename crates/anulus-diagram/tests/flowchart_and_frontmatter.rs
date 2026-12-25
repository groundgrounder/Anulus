use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramError, Direction, GraphNodeKind, LayoutOptions, Point,
    Primitive, Rect, Scene, Shape, Theme, infer_diagram_header, layout, layout_architecture,
    layout_block, layout_c4, layout_class, layout_er, layout_gantt, layout_git_graph, layout_graph,
    layout_journey, layout_kanban, layout_packet, layout_pie, layout_quadrant, layout_radar,
    layout_requirement, layout_sankey, layout_sequence, layout_state, layout_timeline,
    layout_treemap, layout_xy_chart, mermaid_block, parse, parse_diagram, parse_diagram_at,
};
use std::collections::HashSet;

const ALL_WIDTHS: [f64; 7] = [120.0, 160.0, 240.0, 360.0, 480.0, 760.0, 1100.0];

fn render_any(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap_or_else(|e| panic!("failed to parse: {e}\n{source}")) {
        Diagram::Tree(d) => layout(&d, &options, &mut fonts).unwrap(),
        Diagram::Graph(d) => layout_graph(&d, &options, &mut fonts).unwrap().scene,
        Diagram::Sequence(d) => layout_sequence(&d, &options, &mut fonts).unwrap(),
        Diagram::State(d) => layout_state(&d, &options, &mut fonts).unwrap(),
        Diagram::Class(d) => layout_class(&d, &options, &mut fonts).unwrap(),
        Diagram::Er(d) => layout_er(&d, &options, &mut fonts).unwrap(),
        Diagram::Pie(d) => layout_pie(&d, &options, &mut fonts).unwrap(),
        Diagram::Timeline(d) => layout_timeline(&d, &options, &mut fonts).unwrap(),
        Diagram::Quadrant(d) => layout_quadrant(&d, &options, &mut fonts).unwrap(),
        Diagram::Gantt(d) => layout_gantt(&d, &options, &mut fonts).unwrap(),
        Diagram::GitGraph(d) => layout_git_graph(&d, &options, &mut fonts).unwrap(),
        Diagram::XyChart(d) => layout_xy_chart(&d, &options, &mut fonts).unwrap(),
        Diagram::Journey(d) => layout_journey(&d, &options, &mut fonts).unwrap(),
        Diagram::Kanban(d) => layout_kanban(&d, &options, &mut fonts).unwrap(),
        Diagram::Radar(d) => layout_radar(&d, &options, &mut fonts).unwrap(),
        Diagram::Sankey(d) => layout_sankey(&d, &options, &mut fonts).unwrap(),
        Diagram::Treemap(d) => layout_treemap(&d, &options, &mut fonts).unwrap(),
        Diagram::Packet(d) => layout_packet(&d, &options, &mut fonts).unwrap(),
        Diagram::Block(d) => layout_block(&d, &options, &mut fonts).unwrap(),
        Diagram::Requirement(d) => layout_requirement(&d, &options, &mut fonts).unwrap(),
        Diagram::Architecture(d) => layout_architecture(&d, &options, &mut fonts).unwrap(),
        Diagram::C4(d) => layout_c4(&d, &options, &mut fonts).unwrap(),
    }
}

fn assert_scene_invariants(scene: &Scene, width: f64, source: &str, context: &str) {
    assert_eq!(scene.width, width, "{context}: scene width mismatch");
    assert!(
        scene.height.is_finite() && scene.height > 0.0,
        "{context}: invalid height {}",
        scene.height
    );

    let eps = 0.75;
    let check_rect = |rect: Rect, label: &str| {
        assert!(
            rect.x.is_finite()
                && rect.y.is_finite()
                && rect.width.is_finite()
                && rect.height.is_finite(),
            "{context}: non-finite {label}: {rect:?}"
        );
        assert!(
            rect.x >= -eps
                && rect.y >= -eps
                && rect.width >= 0.0
                && rect.height >= 0.0
                && rect.x + rect.width <= scene.width + eps
                && rect.y + rect.height <= scene.height + eps,
            "{context}: {label} {rect:?} out of canvas [0..{}, 0..{}]",
            scene.width,
            scene.height
        );
    };
    let check_point = |pt: Point, label: &str| {
        assert!(
            pt.x.is_finite()
                && pt.y.is_finite()
                && pt.x >= -eps
                && pt.x <= scene.width + eps
                && pt.y >= -eps
                && pt.y <= scene.height + eps,
            "{context}: {label} {pt:?} out of canvas [0..{}, 0..{}]",
            scene.width,
            scene.height
        );
    };

    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { rect, radius, .. } => {
                check_rect(*rect, "RoundedRect");
                let max_r = (rect.width / 2.0).min(rect.height / 2.0) + 1e-5;
                assert!(
                    *radius >= 0.0 && *radius <= max_r,
                    "{context}: RoundedRect radius {radius} exceeds clamp {max_r} for {rect:?}"
                );
            }
            Primitive::LabelBackground { rect, .. } => {
                check_rect(*rect, "LabelBackground");
            }
            Primitive::Line { from, to, .. } => {
                check_point(*from, "Line.from");
                check_point(*to, "Line.to");
            }
            Primitive::GraphPath {
                points,
                source_range,
                ..
            } => {
                assert!(
                    source_range.start < source_range.end
                        && source_range.end <= source.len()
                        && source.is_char_boundary(source_range.start)
                        && source.is_char_boundary(source_range.end),
                    "{context}: invalid GraphPath source_range {source_range:?}"
                );
                for pt in points {
                    check_point(*pt, "GraphPath");
                }
            }
            Primitive::GraphShape {
                rect,
                outline,
                details,
                ..
            } => {
                check_rect(*rect, "GraphShape");
                for pt in outline {
                    check_point(*pt, "GraphShape.outline");
                    assert!(
                        pt.x >= rect.x - 0.1
                            && pt.x <= rect.x + rect.width + 0.1
                            && pt.y >= rect.y - 0.1
                            && pt.y <= rect.y + rect.height + 0.1,
                        "{context}: outline point {pt:?} outside GraphShape.rect {rect:?}"
                    );
                }
                for seg in details {
                    for pt in seg {
                        check_point(*pt, "GraphShape.detail");
                    }
                }
            }
            Primitive::Text(span) if span.width > 0.0 => {
                assert!(
                    span.baseline.x >= -eps
                        && span.baseline.x + span.width <= scene.width + eps
                        && span.baseline.y - span.font_size >= -2.0
                        && span.baseline.y <= scene.height + 2.0,
                    "{context}: text {:?} ({:?}, w={}) out of canvas [0..{}, 0..{}]",
                    span.text,
                    span.baseline,
                    span.width,
                    scene.width,
                    scene.height
                );
            }
            Primitive::Text(_) => {}
        }
    }

    let mut seen_ids = HashSet::new();
    for hit in &scene.hit_regions {
        check_rect(hit.rect, &format!("HitRegion({})", hit.node_id));
        assert!(
            seen_ids.insert(hit.node_id.clone()),
            "{context}: duplicate HitRegion.node_id {:?}",
            hit.node_id
        );
        assert!(
            hit.source_range.start <= hit.source_range.end
                && hit.source_range.end <= source.len()
                && source.is_char_boundary(hit.source_range.start)
                && source.is_char_boundary(hit.source_range.end),
            "{context}: invalid HitRegion source_range {:?} for {}",
            hit.source_range,
            hit.node_id
        );
    }

    if width >= 480.0 {
        assert!(
            !scene.metrics.horizontal_overflow,
            "{context}: unexpected horizontal_overflow at width={width}"
        );
        assert_eq!(
            scene.metrics.node_overlaps, 0,
            "{context}: unexpected node_overlaps at width={width}"
        );
    }
}

#[test]
fn nested_subgraphs_cross_boundary_edges_and_hit_priority_across_all_widths() {
    let two_level = include_str!("fixtures/flowchart/subgraphs.mmd");
    let three_level = concat!(
        "flowchart LR\n",
        "  subgraph \"顶层 区域\"\n",
        "    direction TB\n",
        "    S[入口] --> M[中继]\n",
        "    subgraph 服务 编排\n",
        "      direction LR\n",
        "      subgraph leaf[底层执行]\n",
        "        direction TB\n",
        "        X[任务一] --> Y[任务二]\n",
        "      end\n",
        "      P[调度] --> X\n",
        "    end\n",
        "    M -->|触发| P\n",
        "  end\n",
        "  subgraph sink[汇总输出]\n",
        "    Z[完成]\n",
        "  end\n",
        "  Y -.->|上报| Z\n",
    );

    // 校验 2 层与 3 层嵌套解析结构、无 ID 标题、方向继承与 LCA 边归属。
    let Diagram::Graph(g2) = parse_diagram(two_level).unwrap() else {
        panic!("expected Graph for subgraphs.mmd");
    };
    assert_eq!(g2.containers.len(), 3);
    assert_eq!(g2.containers[0].parent, None);
    assert_eq!(g2.containers[1].parent, Some(0));
    assert_eq!(g2.containers[2].parent, None);
    assert_eq!(g2.containers[0].direction, Direction::TopToBottom);
    assert_eq!(g2.containers[1].direction, Direction::TopToBottom);
    assert_eq!(g2.containers[2].direction, Direction::LeftToRight);

    let Diagram::Graph(g3) = parse_diagram(three_level).unwrap() else {
        panic!("expected Graph for 3-level nested subgraphs");
    };
    assert_eq!(g3.containers.len(), 4);
    assert_eq!(g3.container_depth(0), 0);
    assert_eq!(g3.container_depth(1), 1);
    assert_eq!(g3.container_depth(2), 2);
    assert_eq!(g3.container_depth(3), 0);
    assert_eq!(g3.nodes[g3.containers[0].node_index].label, "顶层 区域");
    assert_eq!(g3.nodes[g3.containers[1].node_index].label, "服务 编排");
    assert_eq!(g3.nodes[g3.containers[2].node_index].label, "底层执行");
    assert_eq!(
        g3.nodes[g3.containers[1].node_index].kind,
        GraphNodeKind::Container
    );

    for (name, source) in [
        ("subgraphs_2lvl", two_level),
        ("subgraphs_3lvl", three_level),
    ] {
        for width in ALL_WIDTHS {
            for theme in [Theme::Light, Theme::Dark] {
                let scene = render_any(source, width, theme);
                assert_scene_invariants(
                    &scene,
                    width,
                    source,
                    &format!("{name} w={width} {theme:?}"),
                );
                if width >= 480.0 {
                    // 校验跨边界边存在且内层容器命中区严格排在外层容器之前。
                    if name == "subgraphs_2lvl" {
                        let inner_pos = scene
                            .hit_regions
                            .iter()
                            .position(|h| h.node_id == "validation")
                            .unwrap();
                        let outer_pos = scene
                            .hit_regions
                            .iter()
                            .position(|h| h.node_id == "input")
                            .unwrap();
                        assert!(
                            inner_pos < outer_pos,
                            "inner container must precede outer container in hit_regions"
                        );
                        let inner_rect = scene.hit_regions[inner_pos].rect;
                        let hit = scene
                            .hit_test(Point {
                                x: inner_rect.x + 6.0,
                                y: inner_rect.y + 6.0,
                            })
                            .unwrap();
                        assert_eq!(hit.node_id, "validation");
                    } else {
                        let leaf_pos = scene
                            .hit_regions
                            .iter()
                            .position(|h| h.node_id == "leaf")
                            .unwrap();
                        let mid_id = &g3.nodes[g3.containers[1].node_index].id;
                        let top_id = &g3.nodes[g3.containers[0].node_index].id;
                        let mid_pos = scene
                            .hit_regions
                            .iter()
                            .position(|h| h.node_id == *mid_id)
                            .unwrap();
                        let top_pos = scene
                            .hit_regions
                            .iter()
                            .position(|h| h.node_id == *top_id)
                            .unwrap();
                        assert!(leaf_pos < mid_pos && mid_pos < top_pos);
                    }
                }
            }
        }
    }
}

#[test]
fn subgraph_nesting_depth_limit_and_error_contracts() {
    // 8 层合法嵌套必须通过。
    let mut eight = String::from("flowchart TB\n");
    for i in 0..8 {
        eight.push_str(&format!("subgraph s{i}[层{i}]\n"));
    }
    eight.push_str("A[节点] --> B[末端]\n");
    for _ in 0..8 {
        eight.push_str("end\n");
    }
    let Diagram::Graph(g8) = parse_diagram(&eight).unwrap() else {
        panic!("8 levels must parse as Graph");
    };
    assert_eq!(g8.containers.len(), 8);
    assert_eq!(g8.container_depth(7), 7);

    // 第 9 层安全返回 UnsupportedConstruct { kind: "subgraph_nesting_limit" } 且字节范围精准。
    let mut nine = String::from("flowchart TB\n");
    for i in 0..9 {
        nine.push_str(&format!("subgraph s{i}[层{i}]\n"));
    }
    nine.push_str("A --> B\n");
    for _ in 0..9 {
        nine.push_str("end\n");
    }
    let err = parse_diagram(&nine).unwrap_err();
    let DiagramError::UnsupportedConstruct { range, kind } = err else {
        panic!("expected UnsupportedConstruct for depth 9, got {err:?}");
    };
    assert_eq!(kind, "subgraph_nesting_limit");
    assert_eq!(&nine[range.clone()], "subgraph s8[层8]");
    assert!(nine.is_char_boundary(range.start) && nine.is_char_boundary(range.end));

    // 空 subgraph 保持 subgraph_missing_id 契约。
    let err = parse_diagram("flowchart TB\nsubgraph\nA --> B\nend").unwrap_err();
    assert!(matches!(
        err,
        DiagramError::Syntax { ref kind, .. } if kind == "subgraph_missing_id"
    ));

    // 重复 ID 保持 subgraph_duplicate_id 契约。
    let err = parse_diagram("flowchart TB\nsubgraph dup\nA --> B\nend\nsubgraph dup\nC --> D\nend")
        .unwrap_err();
    assert!(matches!(
        err,
        DiagramError::Syntax { ref kind, .. } if kind == "subgraph_duplicate_id"
    ));
}

#[test]
fn v11_extended_shapes_and_trapezoid_shorthands_across_all_widths() {
    let source = concat!(
        "flowchart TB\n",
        "  A@{ shape: doc, label: \"需求规范<br/>v2\" }:::primary --> B@{ shape: cloud, label: \"云端集群\", form: rounded }\n",
        "  B --> C@{ shape: delay,\n",
        "    label: '限流缓冲',\n",
        "    pos: top,\n",
        "  } & D@{ shape: notch-rect, label: \"配置卡片\" }\n",
        "  C --> E@{ shape: sl-rect, label: \"人工录入\" }\n",
        "  D --> F[/优先级梯形\\] --> G[\\人工处理/]\n",
        "  E --> H@{ shape: brace, label: \"批注说明\" }\n",
        "  G --> I@{ shape: text, label: \"纯文本标注\" }\n",
        "  I --> J@{ shape: hourglass, label: \"罕见别名回退\" }\n",
        "  K@{ shape: db }\n",
        "  classDef primary stroke:#2563eb\n",
    );

    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("v11 flowchart must parse as Graph (never ordinary_tree)");
    };
    let shape_of = |id: &str| graph.nodes.iter().find(|n| n.id == id).unwrap().shape;
    let label_of = |id: &str| {
        graph
            .nodes
            .iter()
            .find(|n| n.id == id)
            .unwrap()
            .label
            .as_str()
    };
    assert_eq!(shape_of("A"), Shape::Document);
    assert_eq!(shape_of("B"), Shape::Cloud);
    assert_eq!(shape_of("C"), Shape::Delay);
    assert_eq!(shape_of("D"), Shape::NotchedRectangle);
    assert_eq!(shape_of("E"), Shape::ManualInput);
    assert_eq!(shape_of("F"), Shape::Trapezoid);
    assert_eq!(shape_of("G"), Shape::TrapezoidReverse);
    assert_eq!(shape_of("H"), Shape::Comment);
    assert_eq!(shape_of("I"), Shape::Text);
    assert_eq!(shape_of("J"), Shape::Diamond);
    assert_eq!(shape_of("K"), Shape::Cylinder);
    assert_eq!(label_of("K"), "K");
    assert_eq!(label_of("A"), "需求规范<br/>v2");

    // 即使全部节点都是 rect，只要用了 `@{ ... }` 也不得降级为 Diagram::Tree。
    let rect_only =
        "flowchart TB\nA@{ shape: rect, label: \"起点\" } --> B@{ shape: proc, label: \"终点\" }";
    assert!(matches!(
        parse_diagram(rect_only).unwrap(),
        Diagram::Graph(_)
    ));

    // 经典平行四边形与梯形混排互不干扰。
    let mixed_para_trap =
        "flowchart LR\nP1[/平行右/] --> T1[/正梯形\\] --> P2[\\平行左\\] --> T2[\\倒梯形/]";
    let Diagram::Graph(mixed) = parse_diagram(mixed_para_trap).unwrap() else {
        panic!("expected Graph");
    };
    assert_eq!(mixed.nodes[0].shape, Shape::Parallelogram);
    assert_eq!(mixed.nodes[1].shape, Shape::Trapezoid);
    assert_eq!(mixed.nodes[2].shape, Shape::ParallelogramReverse);
    assert_eq!(mixed.nodes[3].shape, Shape::TrapezoidReverse);

    // 未闭合 `@{` 与非法键值分隔返回精准 UTF-8 字节范围。
    let unclosed = "flowchart TB\nA@{ shape: doc, label: \"未闭合\"";
    let DiagramError::Syntax { range, kind } = parse_diagram(unclosed).unwrap_err() else {
        panic!("expected Syntax");
    };
    assert_eq!(kind, "node_shape_or_quote_unclosed");
    assert!(unclosed[range].starts_with("@{"));

    let bad_prop = "flowchart TB\nA@{ shape doc } --> B";
    let DiagramError::Syntax { range, kind } = parse_diagram(bad_prop).unwrap_err() else {
        panic!("expected Syntax");
    };
    assert_eq!(kind, "v11_invalid_property");
    assert_eq!(&bad_prop[range], "shape doc");

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render_any(source, width, theme);
            assert_scene_invariants(
                &scene,
                width,
                source,
                &format!("v11_shapes w={width} {theme:?}"),
            );
        }
    }
}

#[test]
fn yaml_frontmatter_works_across_all_22_diagram_types_with_exact_offsets_and_titles() {
    let frontmatter = "\u{feff}---\ntitle: 统一架构总览\nconfig:\n  theme: neutral\n  title: 忽略嵌套标题\ndisplayMode: compact\n---\n";
    let samples: [(&str, &str, &str); 22] = [
        (
            "mindmap",
            "mindmap",
            "mindmap\n  根节点\n    分支一\n    分支二\n",
        ),
        (
            "flowchart",
            "flowchart",
            "flowchart LR\n  A[入口] --> B[处理] --> C[出口]\n",
        ),
        (
            "sequenceDiagram",
            "sequenceDiagram",
            "sequenceDiagram\n  Alice->>Bob: 你好\n  Bob-->>Alice: 收到\n",
        ),
        (
            "stateDiagram-v2",
            "stateDiagram-v2",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running : start\n",
        ),
        (
            "classDiagram",
            "classDiagram",
            "classDiagram\n  class Service {\n    +run()\n  }\n",
        ),
        (
            "erDiagram",
            "erDiagram",
            "erDiagram\n  USER ||--o{ NOTE : writes\n",
        ),
        ("pie", "pie", "pie\n  \"阅读\" : 60\n  \"写作\" : 40\n"),
        (
            "timeline",
            "timeline",
            "timeline\n  2025 : 立项\n  2026 : 发布\n",
        ),
        (
            "quadrantChart",
            "quadrantChart",
            "quadrantChart\n  x-axis 低 --> 高\n  y-axis 慢 --> 快\n  方案A: [0.3, 0.7]\n",
        ),
        (
            "gantt",
            "gantt",
            "gantt\n  dateFormat YYYY-MM-DD\n  section 研发\n  设计 :a1, 2026-01-01, 5d\n",
        ),
        (
            "gitGraph",
            "gitGraph",
            "gitGraph\n  commit id: \"init\"\n  branch dev\n  commit id: \"feat\"\n",
        ),
        (
            "xychart-beta",
            "xychart-beta",
            "xychart-beta\n  x-axis [Q1, Q2, Q3]\n  y-axis 0 --> 100\n  bar [30, 65, 90]\n",
        ),
        (
            "journey",
            "journey",
            "journey\n  section 启动\n  打开笔记: 5: 用户\n",
        ),
        ("kanban", "kanban", "kanban\n  todo[待办]\n    t1[任务一]\n"),
        (
            "radar-beta",
            "radar-beta",
            "radar-beta\n  axis a[速度], b[稳定], c[美观]\n  curve s1[版本1]{8, 9, 8}\n",
        ),
        (
            "sankey-beta",
            "sankey-beta",
            "sankey-beta\n  输入,处理,10\n  处理,输出,10\n",
        ),
        (
            "treemap-beta",
            "treemap-beta",
            "treemap-beta\n  \"根\"\n    \"甲\": 30\n    \"乙\": 70\n",
        ),
        (
            "packet-beta",
            "packet-beta",
            "packet-beta\n  0-15: \"源端口\"\n  16-31: \"目标端口\"\n",
        ),
        (
            "block-beta",
            "block-beta",
            "block-beta\n  columns 2\n  a[\"前端\"] b[\"内核\"]\n",
        ),
        (
            "requirementDiagram",
            "requirementDiagram",
            "requirementDiagram\n  requirement r1 {\n    id: 1\n    text: 支持离线\n    risk: low\n    verifymethod: test\n  }\n",
        ),
        (
            "architecture-beta",
            "architecture-beta",
            "architecture-beta\n  service api(server)[网关]\n  service db(database)[存储]\n  api:R --> L:db\n",
        ),
        (
            "C4Context",
            "C4Context",
            "C4Context\n  Person(u, \"用户\", \"写笔记\")\n  System(s, \"Anulus\", \"原生工具\")\n  Rel(u, s, \"使用\")\n",
        ),
    ];

    for (name, expected_header, body) in samples {
        let full = format!("{frontmatter}{body}");
        assert_eq!(
            infer_diagram_header(&full),
            Some(expected_header),
            "{name}: infer_diagram_header must skip frontmatter"
        );
        let parsed = parse_diagram(&full).unwrap_or_else(|e| panic!("{name}: parse failed: {e}"));
        let title_present = match &parsed {
            Diagram::Tree(d) => d.title.as_deref(),
            Diagram::Graph(d) => d.title.as_deref(),
            Diagram::Sequence(d) => d.title.as_ref().map(|t| t.text.as_str()),
            Diagram::State(d) => d.title.as_deref(),
            Diagram::Class(d) => d.title.as_deref(),
            Diagram::Er(d) => d.title.as_deref(),
            Diagram::Pie(d) => d.title.as_deref(),
            Diagram::Timeline(d) => d.title.as_deref(),
            Diagram::Quadrant(d) => d.title.as_deref(),
            Diagram::Gantt(d) => d.title.as_deref(),
            Diagram::GitGraph(d) => d.title.as_deref(),
            Diagram::XyChart(d) => d.title.as_deref(),
            Diagram::Journey(d) => d.title.as_deref(),
            Diagram::Kanban(d) => d.title.as_deref(),
            Diagram::Radar(d) => d.title.as_deref(),
            Diagram::Sankey(d) => d.title.as_deref(),
            Diagram::Treemap(d) => d.title.as_deref(),
            Diagram::Packet(d) => d.title.as_deref(),
            Diagram::Block(d) => d.title.as_deref(),
            Diagram::Requirement(d) => d.title.as_deref(),
            Diagram::Architecture(d) => d.title.as_deref(),
            Diagram::C4(d) => d.title.as_deref(),
        };
        assert_eq!(
            title_present,
            Some("统一架构总览"),
            "{name}: frontmatter title must populate when body title is absent"
        );

        // 校验 Markdown 围栏 + parse_diagram_at 偏移守恒。
        let markdown = format!("前言😀\n\n```mermaid\n{full}```\n");
        let block = mermaid_block(&markdown, 1).unwrap();
        let _ = block.parse_diagram().unwrap();
        let _ = parse_diagram_at(&full, 12).unwrap();

        // 校验渲染包含标题并满足核心几何不变量。
        let scene = render_any(&full, 760.0, Theme::Light);
        assert_scene_invariants(&scene, 760.0, &full, &format!("fm_{name}_760"));
        assert!(
            scene.to_svg().contains("统一架构总览"),
            "{name}: rendered SVG must display frontmatter title"
        );
    }

    // 正文显式 title 优先于 frontmatter title。
    let body_wins = "---\ntitle: 前置标题\n---\npie\n  title 正文标题\n  \"A\" : 1\n";
    let Diagram::Pie(pie) = parse_diagram(body_wins).unwrap() else {
        panic!("expected Pie");
    };
    assert_eq!(pie.title.as_deref(), Some("正文标题"));

    // 校验新增/共用标题渲染图型在全宽度矩阵 120..=1100 × Light/Dark 的不变量；
    // 同时验证无标题时零坐标变化。
    let titled_targets: [(&str, &str, f64); 8] = [
        (
            "tree_mindmap",
            "mindmap\n  核心\n    子项一\n    子项二\n",
            120.0,
        ),
        (
            "graph",
            "flowchart LR\n  A[入口] --> B[处理] --> C[出口]\n",
            120.0,
        ),
        (
            "sequence",
            "sequenceDiagram\n  Alice->>Bob: 请求\n  Bob-->>Alice: 响应\n",
            240.0,
        ),
        (
            "state",
            "stateDiagram-v2\n  [*] --> Ready\n  Ready --> Done\n",
            120.0,
        ),
        (
            "class",
            "classDiagram\n  class Node {\n    +id: String\n  }\n",
            160.0,
        ),
        ("er", "erDiagram\n  USER ||--o{ ORDER : places\n", 240.0),
        (
            "requirement",
            "requirementDiagram\n  requirement r1 {\n    id: 1\n    text: 安全校验\n    risk: medium\n    verifymethod: inspection\n  }\n",
            120.0,
        ),
        (
            "block",
            "block-beta\n  columns 2\n  a[\"前端\"] b[\"后端\"]\n",
            120.0,
        ),
    ];
    for (name, body, strict_from_width) in titled_targets {
        let full = format!("{frontmatter}{body}");
        // 无标题时渲染与带空 config frontmatter（无 title）坐标完全一致，且源码范围精确平移。
        let plain_scene = render_any(body, 760.0, Theme::Light);
        let prefix = "---\nconfig:\n  theme: neutral\n---\n";
        let config_only = format!("{prefix}{body}");
        let config_scene = render_any(&config_only, 760.0, Theme::Light);
        assert_eq!(
            plain_scene.height, config_scene.height,
            "{name}: height unchanged without title"
        );
        assert_eq!(
            plain_scene
                .hit_regions
                .iter()
                .map(|h| h.rect)
                .collect::<Vec<_>>(),
            config_scene
                .hit_regions
                .iter()
                .map(|h| h.rect)
                .collect::<Vec<_>>(),
            "{name}: hit region coordinates unchanged without title"
        );
        for (plain_hit, cfg_hit) in plain_scene
            .hit_regions
            .iter()
            .zip(&config_scene.hit_regions)
        {
            assert_eq!(
                cfg_hit.source_range,
                plain_hit.source_range.start + prefix.len()
                    ..plain_hit.source_range.end + prefix.len(),
                "{name}: frontmatter offset shift mismatch"
            );
        }

        for width in ALL_WIDTHS {
            for theme in [Theme::Light, Theme::Dark] {
                let scene = render_any(&full, width, theme);
                if width >= strict_from_width {
                    assert_scene_invariants(
                        &scene,
                        width,
                        &full,
                        &format!("titled_{name} w={width} {theme:?}"),
                    );
                } else {
                    // 即使极窄宽度下旧有 UML/时序主体超出水平宽，标题与画布本身仍不得产生负坐标或 NaN。
                    assert!(scene.height.is_finite() && scene.height > 0.0);
                    for p in &scene.primitives {
                        if let Primitive::Text(span) = p
                            && span.text.contains("统一")
                        {
                            assert!(
                                span.baseline.x >= -0.5
                                    && span.baseline.x + span.width <= width + 0.5,
                                "titled_{name} w={width}: title span out of canvas"
                            );
                        }
                    }
                }
            }
        }
    }

    // `parse()` 旧树形入口也支持 frontmatter 且保持精准字节范围。
    let fm_tree = "---\ntitle: 导图标题\n---\nmindmap\n  根节点\n    叶子\n";
    let tree = parse(fm_tree).unwrap();
    assert_eq!(tree.title.as_deref(), Some("导图标题"));
    assert_eq!(
        &fm_tree[tree.nodes[tree.root].source_range.clone()],
        "根节点"
    );

    // 源码范围精确切片回溯（含中文前置 frontmatter 偏移，覆盖 Tree 与 Graph 两条链路）。
    let fm_flow_tree = "---\ntitle: 偏移测试\n---\nflowchart TB\n  A[甲节点] --> B[乙节点]\n";
    let Diagram::Tree(t) = parse_diagram(fm_flow_tree).unwrap() else {
        panic!("expected Tree for ordinary TB flowchart");
    };
    assert_eq!(
        fm_flow_tree[t.nodes[t.root].source_range.clone()].trim(),
        "A[甲节点]"
    );

    let fm_flow = "---\ntitle: 偏移测试\n---\nflowchart LR\n  A[甲节点] --> B[乙节点]\n";
    let Diagram::Graph(g) = parse_diagram(fm_flow).unwrap() else {
        panic!("expected Graph for LR flowchart");
    };
    let a = g.nodes.iter().find(|n| n.id == "A").unwrap();
    assert_eq!(&fm_flow[a.source_range.clone()], "A[甲节点]");
    assert_eq!(
        &fm_flow[g.edges[0].source_range.clone()],
        "A[甲节点] --> B[乙节点]"
    );

    // 未闭合 frontmatter 报错带精确 UTF-8 字节范围。
    let unclosed = "---\ntitle: 未闭合标题\nflowchart TB\n  A --> B\n";
    let DiagramError::Syntax { range, kind } = parse_diagram(unclosed).unwrap_err() else {
        panic!("expected Syntax for unclosed frontmatter");
    };
    assert_eq!(kind, "unclosed_frontmatter");
    assert!(unclosed.is_char_boundary(range.start) && unclosed.is_char_boundary(range.end));
    assert!(unclosed[range].starts_with("---"));
}
