use anulus_diagram::*;

fn fake(source: &str, width: f64, collapsed: &[&str]) -> Scene {
    let scene = layout(
        &parse(source).unwrap(),
        &LayoutOptions {
            width,
            collapsed: collapsed.iter().map(|s| s.to_string()).collect(),
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    assert_text_within_nodes(&scene);
    scene
}

fn assert_text_within_nodes(scene: &Scene) {
    for primitive in &scene.primitives {
        if let Primitive::Text(text) = primitive {
            assert!(
                scene.hit_regions.iter().any(|hit| {
                    hit.rect.contains(text.baseline)
                        && text.baseline.x + text.width <= hit.rect.x + hit.rect.width + 0.001
                }),
                "文字超出节点：x={:.3}, y={:.3}, width={:.3}",
                text.baseline.x,
                text.baseline.y,
                text.width
            );
        }
    }
}

fn graph_hit<'a>(scene: &'a GraphScene, id: &str) -> &'a HitRegion {
    scene
        .scene
        .hit_regions
        .iter()
        .find(|hit| hit.node_id == id)
        .unwrap_or_else(|| panic!("missing hit {id}"))
}

fn graph_path(scene: &GraphScene, edge_id: usize) -> &Vec<Point> {
    scene
        .scene
        .primitives
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::GraphPath {
                edge_id: id,
                points,
                ..
            } if *id == edge_id => Some(points),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing edge path {edge_id}"))
}

#[test]
fn flow_shapes_chains_comments_and_utf8_ranges() {
    let source = "%% ignored\nflowchart TB; A[\"中文 --> ; %% 标签\"]:::key --> B(rounded) --> C((circle)); A --> D([stadium]); A --> E{{hexagon}}; A --> F[[subroutine]]; A --> G[(database)]; A --> H{decision}; A --> I>flag]; classDef key fill:#abc,stroke:#c33; %% trailing";
    let tree = parse_at(source, 17).unwrap();
    assert_eq!(tree.nodes.len(), 9);
    assert_eq!(tree.nodes[tree.root].children.len(), 7);
    assert_eq!(tree.nodes[0].label, "中文 --> ; %% 标签");
    assert_eq!(tree.root_style().unwrap().stroke.as_deref(), Some("#c33"));
    for node in &tree.nodes {
        assert!(source.is_char_boundary(node.source_range.start - 17));
        assert!(source.is_char_boundary(node.source_range.end - 17));
        assert!(
            source[node.source_range.start - 17..node.source_range.end - 17].starts_with(&node.id)
        );
    }
    let tree = parse("graph LR\nA --> B\nB[\"later definition\"]\nA --> B").unwrap();
    assert_eq!(tree.nodes.len(), 2);
    assert_eq!(tree.nodes[1].label, "later definition");
    assert_eq!(tree.nodes[0].children, vec![1]);
    assert_eq!(
        &"graph LR\nA --> B\nB[\"later definition\"]\nA --> B"[tree.nodes[1].source_range.clone()],
        "B[\"later definition\"]"
    );
}

#[test]
fn rejects_merges_cycles_forests_and_unsupported_types() {
    let error = parse("flowchart TB\nA --> B --> D\nA --> C --> D").unwrap_err();
    assert!(
        matches!(error, DiagramError::NotATree { multi_parent, .. } if multi_parent == vec!["D"])
    );
    for source in [
        "flowchart TB\nA --> A",
        "graph LR\nA --> B --> A",
        "flowchart TB\nA --> B\nC --> D --> C",
        "flowchart TB\nA\nB",
    ] {
        assert!(matches!(parse(source), Err(DiagramError::NotATree { .. })));
    }
    for kind in ["gantt", "pie"] {
        assert!(matches!(parse(kind), Err(DiagramError::Unsupported { .. })));
    }
    for source in [
        "flowchart TB\nA[unclosed",
        "flowchart TB\nA -->",
        "flowchart TB\nA junk",
        "flowchart TB\nA <--> B",
        "flowchart TB\nA --o B",
        "flowchart TB\nA --x B",
    ] {
        assert!(matches!(parse(source), Err(DiagramError::Syntax { .. })));
    }
}

#[test]
fn general_diagram_parser_preserves_graph_structure_and_source_ranges() {
    let source =
        "flowchart LR\nA[\"开始 😀\"] -->|同意| C{决定}\nB(备用) --> C\nC -.-> A\nC --> C\n";
    let diagram = parse_diagram_at(source, 23).unwrap();
    let Diagram::Graph(graph) = diagram else {
        panic!("merge, cycle, and self-loop must use the graph AST");
    };
    assert_eq!(graph.direction, Direction::LeftToRight);
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.nodes[0].label, "开始 😀");
    assert_eq!(graph.nodes[0].shape, Shape::Rectangle);
    assert_eq!(graph.nodes[1].shape, Shape::Diamond);
    assert_eq!(graph.nodes[2].shape, Shape::Rounded);
    assert_eq!(graph.edges.len(), 4);
    assert_eq!(graph.edges[0].label.as_deref(), Some("同意"));
    assert_eq!(
        graph.edges[0].label_range.as_ref().unwrap().start,
        23 + source.find("同意").unwrap()
    );
    assert_eq!(graph.edges[2].connector.line, EdgeLine::Dotted);
    assert_eq!(graph.edges[3].to, graph.edges[3].from);
    for node in &graph.nodes {
        assert!(source.is_char_boundary(node.id_range.start - 23));
        assert!(source.is_char_boundary(node.id_range.end - 23));
        assert!(source.is_char_boundary(node.label_range.start - 23));
        assert!(source.is_char_boundary(node.label_range.end - 23));
    }
}

#[test]
fn graph_markdown_crlf_ranges_and_unclosed_fences() {
    let body = "flowchart LR\r\nA[中文😀 é] -->|是| C{决定}\r\nB(备用) --> C\r\nC -.-> A\r\n";
    for prefix in ["", "> ", "  "] {
        let source = format!(
            "前言😀\r\n\r\n{prefix}```mermaid\r\n{}{prefix}```\r\n",
            body.split_inclusive('\n')
                .map(|line| format!("{prefix}{line}"))
                .collect::<String>()
        );
        let block = mermaid_block(&source, 1).unwrap();
        let Diagram::Graph(graph) = block.parse_diagram().unwrap() else {
            panic!("expected graph")
        };
        assert_eq!(&source[graph.nodes[0].source_range.clone()], "A[中文😀 é]");
        assert_eq!(
            &source[graph.edges[0].source_range.clone()],
            "A[中文😀 é] -->|是| C{决定}"
        );
        for node in &graph.nodes {
            assert!(source.is_char_boundary(node.source_range.start));
            assert!(source.is_char_boundary(node.source_range.end));
        }
    }
    let block = mermaid_block("```mermaid\nflowchart TB\nA --> B\n", 1).unwrap();
    assert!(
        matches!(block.parse_diagram(), Err(DiagramError::Syntax { kind, .. }) if kind == "fence_unclosed")
    );
}

#[test]
fn general_diagram_parser_keeps_edge_identity_and_forest_relations() {
    let graph = match parse_diagram("flowchart TB\nA --> C\nB --> C\nA --> C\n") {
        Ok(Diagram::Graph(graph)) => graph,
        other => panic!("expected graph with a merge and duplicate edge: {other:?}"),
    };
    assert_eq!(graph.edges.len(), 3);
    assert_ne!(graph.edges[0].id, graph.edges[2].id);
    let Diagram::Graph(edited) =
        parse_diagram("flowchart TB\nX --> Y\nA --> C\nB --> C\nA --> C\n").unwrap()
    else {
        panic!("expected graph")
    };
    assert_eq!(graph.edges[0].id, edited.edges[1].id);
    assert_eq!(graph.edges[2].id, edited.edges[3].id);
    assert!(!graph.forest);

    let graph = match parse_diagram("flowchart TB\nA --> B\nC -.-> B\n") {
        Ok(Diagram::Graph(graph)) => graph,
        other => panic!("expected a forest with a relation edge: {other:?}"),
    };
    assert_eq!(graph.edges.len(), 2);
    assert!(graph.forest);
}

#[test]
fn general_diagram_parser_supports_bidirectional_connectors_and_common_shapes() {
    let source =
        "flowchart TB\nA --> B\nB <--> C\nC ---o D\nD --x E\nE ==> F\nF[/slant/]\nG[\\reverse\\]";
    let graph = match parse_diagram(source) {
        Ok(Diagram::Graph(graph)) => graph,
        other => panic!("expected graph: {other:?}"),
    };
    assert_eq!(graph.edges.len(), 5);
    assert_eq!(graph.edges[1].connector.start, Marker::Arrow);
    assert_eq!(graph.edges[1].connector.end, Marker::Arrow);
    assert_eq!(graph.edges[2].connector.end, Marker::Circle);
    assert_eq!(graph.edges[3].connector.end, Marker::Cross);
    assert_eq!(graph.edges[4].connector.line, EdgeLine::Thick);
    assert_eq!(graph.nodes[5].shape, Shape::Parallelogram);
    assert_eq!(graph.nodes[6].shape, Shape::ParallelogramReverse);
}

#[test]
fn graph_layout_returns_native_paths_nodes_and_stable_svg() {
    let graph =
        match parse_diagram("flowchart TB\nA -->|yes| C{Decision}\nB --> C\nC -.-> A\nC --> C") {
            Ok(Diagram::Graph(graph)) => graph,
            other => panic!("expected graph: {other:?}"),
        };
    let render =
        || layout_graph(&graph, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
    let first = render();
    let second = render();
    assert_eq!(first.scene.to_svg(), second.scene.to_svg());
    assert_eq!(first.metrics.edge_count, 4);
    assert_eq!(first.metrics.ranks, 2);
    assert_eq!(first.scene.hit_regions.len(), 3);
    assert!(
        first
            .scene
            .primitives
            .iter()
            .any(|primitive| matches!(primitive, Primitive::GraphPath { .. }))
    );
    assert!(first.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::GraphShape {
            shape: Shape::Diamond,
            ..
        }
    )));
    assert!(
        first
            .scene
            .primitives
            .iter()
            .any(|primitive| matches!(primitive, Primitive::LabelBackground { .. }))
    );
    assert!(
        first
            .scene
            .to_svg()
            .contains(&format!("data-edge-id=\"{}\"", graph.edges[0].id))
    );
    assert!(!first.metrics.horizontal_overflow);
    assert_eq!(first.metrics.node_overlaps, 0);
}

#[test]
fn flowchart_connection_variants_and_ampersand_expansion() {
    assert!(matches!(parse("flowchart TB\nB & C --> D"),
        Err(DiagramError::NotATree { multi_parent, .. }) if multi_parent == vec!["D"]));
    for connector in ["-->", "---", "-.->", "-.-", "==>", "===", "--->", "====>"] {
        let tree = parse(&format!("flowchart TB\nA {connector} B")).unwrap();
        assert_eq!(tree.nodes.len(), 2, "{connector}");
        assert_eq!(tree.nodes[0].children, vec![1], "{connector}");
    }

    let tree = parse("flowchart TB\nA --> B & C\nB --> D & E").unwrap();
    assert_eq!(tree.nodes[0].children, vec![1, 2]);
    assert_eq!(tree.nodes[1].children, vec![3, 4]);
    assert_eq!(tree.nodes.len(), 5);

    assert!(matches!(
        parse("flowchart TB\nA --> B & C\nC --> B"),
        Err(DiagramError::NotATree { multi_parent, .. }) if multi_parent == vec!["B"]
    ));
}

#[test]
fn narrow_section_titles_allow_three_balanced_columns() {
    let scene = fake("mindmap\n  Root\n    One\n    Two\n    Three", 700.0, &[]);
    assert_eq!(scene.metrics.columns, 3);
    let ys: Vec<_> = scene
        .hit_regions
        .iter()
        .skip(1)
        .map(|hit| hit.rect.y)
        .collect();
    assert!(ys.iter().all(|y| *y == ys[0]));
    assert_eq!(
        fake("mindmap\n  Root\n    One\n    Two\n    Three", 380.0, &[])
            .metrics
            .columns,
        1
    );
}

#[test]
fn edge_labels_are_muted_prefixes_separate_from_node_labels() {
    for source in [
        "flowchart TB\nA -->|是| B[结论]",
        "flowchart TB\nA -- 是 --> B[结论]",
    ] {
        let tree = parse(source).unwrap();
        assert_eq!(tree.nodes[1].label, "结论");
        assert_eq!(tree.nodes[1].prefix.as_deref(), Some("是"));
        let scene = fake(source, 380.0, &[]);
        let prefix = scene
            .primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Text(text) if text.text == "是：" => Some(text),
                _ => None,
            })
            .unwrap();
        let label = scene
            .primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Text(text) if text.text == "结论" => Some(text),
                _ => None,
            })
            .unwrap();
        assert_ne!(prefix.color, label.color);
    }
}

#[test]
fn flowchart_style_directive_sets_root_accent_without_adding_a_node() {
    for source in [
        "flowchart TB\nA[Root] --> B[Leaf]\nstyle A fill:#fde9d9,stroke:#f00",
        "flowchart TB\nA[Root] --> B[Leaf]\nstyle A fill:rgba(255,0,0,.5),stroke:hsl(0,100%,50%)",
    ] {
        let tree = parse(source).unwrap();
        assert_eq!(tree.nodes.len(), 2);
        let style = tree.root_style().unwrap();
        assert!(style.stroke.is_some());
        assert!(style.fill.is_some());
        let scene = layout(&tree, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
        assert_eq!(
            scene.metrics.root_hue,
            Some(Color::parse_css("red").unwrap().hue())
        );
    }
}

#[test]
fn visual_and_accessibility_directives_do_not_change_the_scene() {
    let base = "flowchart TB\nA[Root] --> B[Branch]\nB --> C[Leaf]";
    let decorated = format!(
        "{base}\nlinkStyle 0 stroke:#f00\nclick B \"https://example.test\"\naccTitle: Diagram\naccDescr: A description"
    );
    let before = fake(base, 700.0, &[]);
    let after = fake(&decorated, 700.0, &[]);
    assert_eq!(before.width, after.width);
    assert_eq!(before.height, after.height);
    assert_eq!(before.primitives, after.primitives);
    assert_eq!(before.hit_regions, after.hit_regions);
    assert_eq!(before.metrics.columns, after.metrics.columns);
    assert_eq!(before.metrics.min_font_px, after.metrics.min_font_px);
    assert_eq!(
        before.metrics.horizontal_overflow,
        after.metrics.horizontal_overflow
    );
    assert_eq!(before.metrics.node_overlaps, after.metrics.node_overlaps);
    assert_eq!(before.metrics.root_hue, after.metrics.root_hue);
    assert_eq!(before.metrics.branch_hues, after.metrics.branch_hues);
}

#[test]
fn nested_subgraphs_layout_and_unsupported_constructs_keep_byte_ranges() {
    let source = include_str!("fixtures/flowchart/subgraphs.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("subgraphs.mmd must parse as Graph")
    };
    assert_eq!(graph.containers.len(), 3);
    assert_eq!(graph.ordinary_node_count(), 6);
    assert_eq!(graph.visible_edge_count(), 6);
    let rendered = layout_graph(
        &graph,
        &LayoutOptions {
            width: 700.0,
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    assert!(!rendered.metrics.horizontal_overflow);
    assert_eq!(rendered.metrics.node_overlaps, 0);
    assert_eq!(rendered.scene.hit_regions.len(), 9);

    let unsupported_source = "flowchart LR\nA[起点] --> B[终点]\nlinkStyle 0 stroke:#f00";
    let error = parse_diagram(unsupported_source).unwrap_err();
    let DiagramError::UnsupportedConstruct { range, kind } = error else {
        panic!("linkStyle must remain unsupported in general graph")
    };
    assert_eq!(kind, "linkStyle");
    assert_eq!(
        &unsupported_source[range.clone()],
        "linkStyle 0 stroke:#f00"
    );
    assert!(unsupported_source.is_char_boundary(range.start));
    assert!(unsupported_source.is_char_boundary(range.end));

    let source = "flowchart TB\nA --> B\n未知 语法 extra";
    let error = parse(source).unwrap_err();
    let DiagramError::Syntax { range, .. } = error else {
        panic!("应返回带源码范围的 Syntax")
    };
    assert_eq!(&source[range.clone()], "语法 extra");
    assert!(source.is_char_boundary(range.start));
    assert!(source.is_char_boundary(range.end));
}

#[test]
fn top_level_subgraphs_and_invisible_links_keep_layout_semantics() {
    let source = include_str!("fixtures/flowchart/subgraphs-top-level.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("expected graph")
    };
    assert_eq!(graph.ordinary_node_count(), 6);
    assert_eq!(graph.containers.len(), 2);
    assert_eq!(graph.visible_edge_count(), 3);
    assert_eq!(graph.invisible_edge_count(), 4);
    assert_eq!(
        graph
            .edges
            .iter()
            .filter(|edge| edge.container == Some(0))
            .count(),
        1
    );
    assert_eq!(
        graph
            .edges
            .iter()
            .filter(|edge| edge.container == Some(1))
            .count(),
        1
    );
    assert_eq!(graph.containers[0].direction, Direction::LeftToRight);
    assert_eq!(graph.containers[1].direction, Direction::LeftToRight);
    assert_eq!(
        graph.nodes[graph.containers[0].node_index].kind,
        GraphNodeKind::Container
    );
    for edge in graph.edges.iter().filter(|edge| !edge.visible) {
        assert!(source[edge.source_range.clone()].contains("~~~"));
        assert!(source.is_char_boundary(edge.source_range.start));
        assert!(source.is_char_boundary(edge.source_range.end));
    }

    let result = layout_graph(
        &graph,
        &LayoutOptions {
            width: 700.0,
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    assert_eq!(
        (result.metrics.edge_count, result.metrics.invisible_edges),
        (3, 4)
    );
    assert_eq!(result.metrics.containers, 2);
    assert_eq!(result.metrics.node_overlaps, 0);
    assert!(!result.metrics.horizontal_overflow);
    assert_eq!(result.scene.hit_regions.len(), 8);
    let paths = result
        .scene
        .primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::GraphPath { source_range, .. } => Some(source_range),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 3);
    assert!(
        paths
            .iter()
            .all(|range| !source[(*range).clone()].contains("~~~"))
    );
    assert!(
        !result
            .scene
            .primitives
            .iter()
            .any(|primitive| matches!(primitive, Primitive::LabelBackground { .. }))
    );
    let hit = |id: &str| {
        result
            .scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == id)
            .unwrap_or_else(|| panic!("missing hit {id}"))
    };
    assert!(hit("alpha").rect.y < hit("beta").rect.y);
    assert!(hit("A1").rect.x < hit("A2").rect.x);
    assert!(hit("B1").rect.x < hit("B2").rect.x);
    assert!(hit("A1").rect.y > hit("alpha").rect.y);
    assert!(hit("B2").rect.y < hit("beta").rect.y + hit("beta").rect.height);
    let alpha_source = &source[hit("alpha").source_range.clone()];
    assert!(alpha_source.starts_with("subgraph alpha"));
    assert!(alpha_source.trim_end().ends_with("end"));
    let alpha_container = &graph.containers[0];
    assert_eq!(&source[alpha_container.id_range.clone()], "alpha");
    assert_eq!(&source[alpha_container.title_range.clone()], "\"Alpha 😀\"");
    let alpha = hit("alpha").rect;
    let dashed = hit("A2").rect;
    assert!(result.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::GraphShape { rect, shape: Shape::Container, .. } if *rect == alpha
    )));
    assert!(result.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::GraphShape { rect, stroke_width, .. }
            if *rect == dashed && (*stroke_width - 2.0).abs() < 0.001
    )));
    assert!(result.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::Line { width, color, .. }
            if (*width - 2.0).abs() < 0.001
                && *color == Color::parse_css("#c33").unwrap()
    )));
    assert!(result.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::GraphShape { rect, fill, stroke_width, .. }
            if *rect == alpha && fill.a > 0.0 && (*stroke_width - 2.0).abs() < 0.001
    )));
    assert!(result.scene.primitives.iter().any(|primitive| matches!(
        primitive,
        Primitive::Text(span) if span.text.starts_with("Two")
            && span.color == Color::parse_css("#112233").unwrap()
    )));
    assert_eq!(
        result.scene.to_svg(),
        layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics
        )
        .unwrap()
        .scene
        .to_svg()
    );
}

#[test]
fn lr_subgraph_dag_keeps_forward_ranks_bands_and_sink_ports() {
    let source = include_str!("fixtures/flowchart/subgraph-lr-dag.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("expected graph")
    };
    let scene = |width| {
        layout_graph(
            &graph,
            &LayoutOptions {
                width,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .unwrap()
    };
    let narrow = scene(700.0);
    let wide = scene(1100.0);
    let edge = |from: &str, to: &str| {
        graph
            .edges
            .iter()
            .find(|edge| graph.nodes[edge.from].id == from && graph.nodes[edge.to].id == to)
            .unwrap_or_else(|| panic!("missing edge {from} -> {to}"))
    };
    let center = |scene: &GraphScene, id: &str| {
        let rect = graph_hit(scene, id).rect;
        (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
    };
    let distinct_bands = |ids: &[&str]| {
        let mut tops = ids
            .iter()
            .map(|id| graph_hit(&narrow, id).rect.y)
            .collect::<Vec<_>>();
        tops.sort_by(f64::total_cmp);
        tops.dedup_by(|a, b| (*a - *b).abs() < 0.5);
        tops
    };

    for id in ["C1", "C2", "C3", "C4", "C5"] {
        assert!(
            (graph_hit(&narrow, id).rect.y - graph_hit(&narrow, "C1").rect.y).abs() <= 0.5,
            "{id}: {:?}",
            ["C1", "C2", "C3", "C4", "C5"].map(|id| graph_hit(&narrow, id).rect)
        );
    }
    for (from, to) in [("C1", "C2"), ("C2", "C3"), ("C3", "C4"), ("C4", "C5")] {
        assert!(center(&narrow, from).0 < center(&narrow, to).0);
        let points = graph_path(&narrow, edge(from, to).id);
        assert!(
            (points[0].x - (graph_hit(&narrow, from).rect.x + graph_hit(&narrow, from).rect.width))
                .abs()
                < 0.01
        );
        assert!((points.last().unwrap().x - graph_hit(&narrow, to).rect.x).abs() < 0.01);
    }

    for (sink, predecessors) in [("M", vec!["L", "R"]), ("S", vec!["T1", "T2", "T3"])] {
        let centers = predecessors
            .iter()
            .map(|id| center(&narrow, id).1)
            .collect::<Vec<_>>();
        let expected = centers.iter().sum::<f64>() / centers.len() as f64;
        assert!((center(&narrow, sink).1 - expected).abs() <= 0.5);
        let mut ports = predecessors
            .iter()
            .map(|from| graph_path(&narrow, edge(from, sink).id).last().unwrap().y)
            .collect::<Vec<_>>();
        ports.sort_by(f64::total_cmp);
        assert!(ports.windows(2).all(|pair| pair[1] - pair[0] >= 6.0));
    }

    let wrapped = ["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"];
    assert_eq!(distinct_bands(&wrapped).len(), 2);
    let mut wide_tops = wrapped
        .iter()
        .map(|id| graph_hit(&wide, id).rect.y)
        .collect::<Vec<_>>();
    wide_tops.sort_by(f64::total_cmp);
    wide_tops.dedup_by(|a, b| (*a - *b).abs() < 0.5);
    assert_eq!(wide_tops.len(), 1);
    let widths = wrapped
        .iter()
        .map(|id| graph_hit(&narrow, id).rect.width)
        .sum::<f64>()
        + 28.0 * (wrapped.len() - 1) as f64;
    assert!(widths > 616.0);
    let wide_widths = wrapped
        .iter()
        .map(|id| graph_hit(&wide, id).rect.width)
        .sum::<f64>()
        + 28.0 * (wrapped.len() - 1) as f64;
    assert!(wide_widths <= 1016.0);
    for (result, expected_down_entries) in [(&narrow, 1), (&wide, 0)] {
        assert_eq!(result.metrics.node_overlaps, 0);
        assert!(!result.metrics.horizontal_overflow);
        let mut down_entries = 0;
        for edge in &graph.edges {
            let points = graph_path(result, edge.id);
            let source = graph_hit(result, &graph.nodes[edge.from].id).rect;
            let target = graph_hit(result, &graph.nodes[edge.to].id).rect;
            let last = points.last().unwrap();
            let before = points[points.len() - 2];
            let vertical_end = (last.y - before.y).abs() > (last.x - before.x).abs();
            if vertical_end {
                down_entries += 1;
                assert!((last.y - target.y).abs() < 0.01);
                assert!(target.y > source.y + source.height);
                assert!((points[0].y - (source.y + source.height)).abs() < 0.01);
            } else {
                assert!(
                    center(result, &graph.nodes[edge.to].id).0
                        > center(result, &graph.nodes[edge.from].id).0
                );
                assert!((points[0].x - (source.x + source.width)).abs() < 0.01);
                assert!((last.x - target.x).abs() < 0.01);
            }
            assert_smooth_spline(result, edge.id, points);
            for (segment, pair) in points.windows(2).enumerate() {
                for node in &graph.nodes {
                    if node.id == graph.nodes[edge.from].id || node.id == graph.nodes[edge.to].id {
                        continue;
                    }
                    if node.kind == GraphNodeKind::Container {
                        continue;
                    }
                    let rect = graph_hit(result, &node.id).rect;
                    assert!(
                        !segment_crosses_rect(pair[0], pair[1], rect),
                        "edge {} segment {segment} crosses {}",
                        edge.id,
                        node.id
                    );
                }
            }
        }
        assert_eq!(down_entries, expected_down_entries);
    }
}

fn assert_smooth_spline(scene: &GraphScene, edge_id: usize, points: &[Point]) {
    let corner_radius = scene
        .scene
        .primitives
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::GraphPath {
                edge_id: id,
                corner_radius,
                ..
            } if *id == edge_id => Some(*corner_radius),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing edge path {edge_id}"));
    assert_eq!(
        corner_radius, 0.0,
        "edge {edge_id} spline must have corner_radius == 0.0"
    );
    assert!(
        points.len() >= 2,
        "edge {edge_id} path must have at least 2 points"
    );
    let mut prev: Option<(f64, f64, f64)> = None;
    for pair in points.windows(2) {
        let dx = pair[1].x - pair[0].x;
        let dy = pair[1].y - pair[0].y;
        let len = dx.hypot(dy);
        if len < 1e-6 {
            continue;
        }
        if let Some((px, py, plen)) = prev {
            let cos = ((px * dx + py * dy) / (plen * len)).clamp(-1.0, 1.0);
            let turn = cos.acos().to_degrees();
            assert!(
                turn < 45.0,
                "edge {edge_id} has sharp turn {turn:.1}deg (points={})",
                points.len()
            );
        }
        prev = Some((dx, dy, len));
    }
}

fn segment_crosses_rect(a: Point, b: Point, rect: Rect) -> bool {
    let x0 = rect.x + 0.01;
    let x1 = rect.x + rect.width - 0.01;
    let y0 = rect.y + 0.01;
    let y1 = rect.y + rect.height - 0.01;
    if x1 <= x0 || y1 <= y0 {
        return false;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if dx.hypot(dy) < 1e-9 {
        return a.x > x0 && a.x < x1 && a.y > y0 && a.y < y1;
    }
    let mut t_lo = 0.0_f64;
    let mut t_hi = 1.0_f64;
    if dx.abs() < 1e-12 {
        if a.x <= x0 || a.x >= x1 {
            return false;
        }
    } else {
        let (tx0, tx1) = if dx > 0.0 {
            ((x0 - a.x) / dx, (x1 - a.x) / dx)
        } else {
            ((x1 - a.x) / dx, (x0 - a.x) / dx)
        };
        t_lo = t_lo.max(tx0);
        t_hi = t_hi.min(tx1);
    }
    if dy.abs() < 1e-12 {
        if a.y <= y0 || a.y >= y1 {
            return false;
        }
    } else {
        let (ty0, ty1) = if dy > 0.0 {
            ((y0 - a.y) / dy, (y1 - a.y) / dy)
        } else {
            ((y1 - a.y) / dy, (y0 - a.y) / dy)
        };
        t_lo = t_lo.max(ty0);
        t_hi = t_hi.min(ty1);
    }
    t_lo < t_hi - 1e-9
}

fn segments_collinear_overlap(a0: Point, a1: Point, b0: Point, b1: Point) -> bool {
    let la = (a1.x - a0.x).hypot(a1.y - a0.y);
    let lb = (b1.x - b0.x).hypot(b1.y - b0.y);
    if la < 1e-6 || lb < 1e-6 {
        return false;
    }
    let (a0, a1, b0, b1, la, lb) = if lb > la {
        (b0, b1, a0, a1, lb, la)
    } else {
        (a0, a1, b0, b1, la, lb)
    };
    let dax = a1.x - a0.x;
    let day = a1.y - a0.y;
    let dbx = b1.x - b0.x;
    let dby = b1.y - b0.y;
    if (dax * dby - day * dbx).abs() > 1e-3 * la * lb {
        return false;
    }
    let dist_to_line = |p: Point| ((p.x - a0.x) * day - (p.y - a0.y) * dax).abs() / la;
    if dist_to_line(b0) > 0.01 || dist_to_line(b1) > 0.01 {
        return false;
    }
    let ux = dax / la;
    let uy = day / la;
    let p0 = (b0.x - a0.x) * ux + (b0.y - a0.y) * uy;
    let p1 = (b1.x - a0.x) * ux + (b1.y - a0.y) * uy;
    la.min(p0.max(p1)) - 0.0_f64.max(p0.min(p1)) > 0.001
}

fn orient(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn shared_vertex_crosses(
    vertex: Point,
    prev_a: Point,
    next_a: Point,
    prev_b: Point,
    next_b: Point,
) -> bool {
    let base = (prev_a.y - vertex.y).atan2(prev_a.x - vertex.x);
    let rel = |p: Point| {
        let angle = (p.y - vertex.y).atan2(p.x - vertex.x) - base;
        angle.rem_euclid(std::f64::consts::TAU)
    };
    let a_end = rel(next_a);
    let b0 = rel(prev_b);
    let b1 = rel(next_b);
    let eps = 1e-4;
    if a_end <= eps || a_end >= std::f64::consts::TAU - eps {
        return false;
    }
    let in_first = |angle: f64| angle > eps && angle < a_end - eps;
    let in_second = |angle: f64| angle > a_end + eps && angle < std::f64::consts::TAU - eps;
    (in_first(b0) && in_second(b1)) || (in_second(b0) && in_first(b1))
}

fn dedup_points(points: &[Point]) -> Vec<Point> {
    let mut out = Vec::with_capacity(points.len());
    for &p in points {
        if out
            .last()
            .is_none_or(|prev: &Point| (p.x - prev.x).hypot(p.y - prev.y) >= 1e-9)
        {
            out.push(p);
        }
    }
    out
}

fn find_path_crossing(first: &[Point], second: &[Point]) -> Option<(Point, Point, Point, Point)> {
    let first = dedup_points(first);
    let second = dedup_points(second);
    let eps = 1e-4;
    for (sa_idx, a) in first.windows(2).enumerate() {
        let (a0, a1) = (a[0], a[1]);
        let dax = a1.x - a0.x;
        let day = a1.y - a0.y;
        for (sb_idx, b) in second.windows(2).enumerate() {
            let (b0, b1) = (b[0], b[1]);
            if a0.x.max(a1.x) < b0.x.min(b1.x) - 1e-6
                || b0.x.max(b1.x) < a0.x.min(a1.x) - 1e-6
                || a0.y.max(a1.y) < b0.y.min(b1.y) - 1e-6
                || b0.y.max(b1.y) < a0.y.min(a1.y) - 1e-6
            {
                continue;
            }
            let dbx = b1.x - b0.x;
            let dby = b1.y - b0.y;
            let denom = dax * dby - day * dbx;
            if denom.abs() < 1e-9 {
                continue;
            }
            let rx = b0.x - a0.x;
            let ry = b0.y - a0.y;
            let t = (rx * dby - ry * dbx) / denom;
            let u = (rx * day - ry * dax) / denom;
            let strict_interior = t > eps && t < 1.0 - eps && u > eps && u < 1.0 - eps;
            let vertex_a_cross = sa_idx > 0
                && t.abs() <= eps
                && u > eps
                && u < 1.0 - eps
                && orient(b0, b1, first[sa_idx - 1]) * orient(b0, b1, a1) < -1e-6;
            let vertex_b_cross = sb_idx > 0
                && u.abs() <= eps
                && t > eps
                && t < 1.0 - eps
                && orient(a0, a1, second[sb_idx - 1]) * orient(a0, a1, b1) < -1e-6;
            let shared_vertex_cross = sa_idx > 0
                && sb_idx > 0
                && t.abs() <= eps
                && u.abs() <= eps
                && shared_vertex_crosses(a0, first[sa_idx - 1], a1, second[sb_idx - 1], b1);
            if strict_interior || vertex_a_cross || vertex_b_cross || shared_vertex_cross {
                return Some((a0, a1, b0, b1));
            }
        }
    }
    None
}

#[test]
fn lr_subgraph_edge_cases_separate_sink_ports_and_duplicate_channels() {
    let source = include_str!("fixtures/flowchart/subgraph-lr-edge-cases.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("expected graph")
    };
    let scene = |width| {
        layout_graph(
            &graph,
            &LayoutOptions {
                width,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .unwrap()
    };
    let narrow = scene(700.0);
    let wide = scene(1100.0);
    let paths_between = |result: &GraphScene, from: &str, to: &str| {
        graph
            .edges
            .iter()
            .filter(|edge| graph.nodes[edge.from].id == from && graph.nodes[edge.to].id == to)
            .map(|edge| graph_path(result, edge.id).clone())
            .collect::<Vec<_>>()
    };
    let sink_ports = |result: &GraphScene, sink: &str| {
        let rect = graph_hit(result, sink).rect;
        let mut ports = graph
            .edges
            .iter()
            .filter(|edge| graph.nodes[edge.to].id == sink)
            .map(|edge| *graph_path(result, edge.id).last().unwrap())
            .collect::<Vec<_>>();
        ports.sort_by(|a, b| a.y.total_cmp(&b.y));
        for port in &ports {
            assert!(
                (port.x - rect.x).abs() < 0.01 && port.y > rect.y && port.y < rect.y + rect.height,
                "{sink} 入口未落在左侧端口区：{port:?} / {rect:?}"
            );
        }
        assert!(
            ports.windows(2).all(|pair| pair[1].y - pair[0].y >= 6.0),
            "{sink} 相邻入口中心间距不足：{ports:?}"
        );
        ports
    };
    let shared_segment = |a: &[Point], b: &[Point]| {
        a.windows(2).any(|first| {
            b.windows(2)
                .any(|second| segments_collinear_overlap(first[0], first[1], second[0], second[1]))
        })
    };
    for (result, cross_band) in [(&narrow, true), (&wide, false)] {
        assert_eq!(result.metrics.node_overlaps, 0);
        assert!(!result.metrics.horizontal_overflow);
        assert_eq!(sink_ports(result, "S5").len(), 5);
        assert_eq!(sink_ports(result, "T6").len(), 6);
        for (preds, sink) in [
            (["A1", "B1", "C1", "D1", "E1"].as_slice(), "S5"),
            (["A2", "B2", "C2", "D2", "E2", "F2"].as_slice(), "T6"),
        ] {
            let target = graph_hit(result, sink).rect;
            for from in preds {
                let path = &paths_between(result, from, sink)[0];
                let source = graph_hit(result, from).rect;
                assert!((path[0].x - (source.x + source.width)).abs() < 0.01);
                assert!((path.last().unwrap().x - target.x).abs() < 0.01);
            }
        }
        for (from, to, count) in [("Q1", "Q2", 2), ("R1", "R2", 3)] {
            let paths = paths_between(result, from, to);
            assert_eq!(paths.len(), count, "{from}->{to}");
            let source = graph_hit(result, from).rect;
            let target = graph_hit(result, to).rect;
            for (index, path) in paths.iter().enumerate() {
                assert!((path[0].x - (source.x + source.width)).abs() < 0.01);
                assert!((path.last().unwrap().x - target.x).abs() < 0.01);
                for other in &paths[index + 1..] {
                    assert_ne!(path, other);
                    assert!(!shared_segment(path, other));
                }
            }
            let mut ports = paths.iter().map(|path| path[0].y).collect::<Vec<_>>();
            ports.sort_by(f64::total_cmp);
            ports.dedup_by(|a, b| (*a - *b).abs() < 0.01);
            assert_eq!(ports.len(), count, "{from}->{to} 端口未分离");
        }
        let wrapped = paths_between(result, "W3", "W4");
        assert_eq!(wrapped.len(), 6);
        for (index, path) in wrapped.iter().enumerate() {
            for other in &wrapped[index + 1..] {
                assert_ne!(path, other);
                assert!(!shared_segment(path, other));
            }
        }
        let mut sources = wrapped.iter().map(|path| path[0]).collect::<Vec<_>>();
        let mut targets = wrapped
            .iter()
            .map(|path| *path.last().unwrap())
            .collect::<Vec<_>>();
        let distinct = |points: &mut Vec<Point>| {
            points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
            points.dedup_by(|a, b| (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01);
        };
        distinct(&mut sources);
        distinct(&mut targets);
        assert_eq!(sources.len(), 6, "W3->W4 源端口未分离");
        assert_eq!(targets.len(), 6, "W3->W4 目标端口未分离");
        let source = graph_hit(result, "W3").rect;
        let target = graph_hit(result, "W4").rect;
        if cross_band {
            // 六条入口全部跨 band，顶部汇点端口仍须满足 6px 间距。
            assert!(target.width > 64.0, "W4 宽度未按入口数量补偿：{target:?}");
            assert!(
                targets.windows(2).all(|pair| pair[1].x - pair[0].x >= 6.0),
                "W4 顶部相邻入口中心间距不足：{targets:?}"
            );
        }
        for path in &wrapped {
            if cross_band {
                assert!((path[0].y - (source.y + source.height)).abs() < 0.01);
                assert!((path.last().unwrap().y - target.y).abs() < 0.01);
            } else {
                assert!((path[0].x - (source.x + source.width)).abs() < 0.01);
                assert!((path.last().unwrap().x - target.x).abs() < 0.01);
            }
        }
        for edge in &graph.edges {
            let path = graph_path(result, edge.id);
            assert_smooth_spline(result, edge.id, path);
            for (segment, pair) in path.windows(2).enumerate() {
                for node in &graph.nodes {
                    if node.id == graph.nodes[edge.from].id || node.id == graph.nodes[edge.to].id {
                        continue;
                    }
                    if node.kind == GraphNodeKind::Container {
                        continue;
                    }
                    let rect = graph_hit(result, &node.id).rect;
                    assert!(
                        !segment_crosses_rect(pair[0], pair[1], rect),
                        "edge {} segment {segment} crosses {}",
                        edge.id,
                        node.id
                    );
                }
            }
        }
        let paths = graph
            .edges
            .iter()
            .map(|edge| (edge.id, graph_path(result, edge.id)))
            .collect::<Vec<_>>();
        for (index, (first_id, first)) in paths.iter().enumerate() {
            for (second_id, second) in &paths[index + 1..] {
                if let Some((a0, a1, b0, b1)) = find_path_crossing(first, second) {
                    panic!(
                        "edge {first_id} crosses edge {second_id}: \
                         {a0:?}-{a1:?} / {b0:?}-{b1:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn bare_subgraph_uses_its_id_as_the_title() {
    let source = "flowchart TB\nsubgraph plain\nA --> B\nend";
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("graph")
    };
    assert_eq!(graph.containers.len(), 1);
    let node = &graph.nodes[graph.containers[0].node_index];
    assert_eq!(node.id, "plain");
    assert_eq!(node.label, "plain");
    assert_eq!(node.kind, GraphNodeKind::Container);
    assert_eq!(&source[graph.containers[0].id_range.clone()], "plain");
    assert_eq!(&source[graph.containers[0].title_range.clone()], "plain");
    assert_eq!(graph.ordinary_node_count(), 2);
    let error = parse_diagram("flowchart TB\nA[Ordinary]\nsubgraph A\nB --> C\nend").unwrap_err();
    assert!(matches!(
        error,
        DiagramError::Syntax { kind, .. } if kind == "subgraph_duplicate_id"
    ));
}

#[test]
fn ordinary_invisible_links_order_without_routing_cycles() {
    let source = include_str!("fixtures/flowchart/invisible-links.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("expected graph")
    };
    let result =
        layout_graph(&graph, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
    assert_eq!(result.metrics.edge_count, 1);
    assert_eq!(result.metrics.invisible_edges, 3);
    assert_eq!(
        result
            .scene
            .primitives
            .iter()
            .filter(|primitive| matches!(primitive, Primitive::GraphPath { .. }))
            .count(),
        1
    );
    let y = |id: &str| {
        result
            .scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == id)
            .unwrap()
            .rect
            .y
    };
    assert!(y("A") < y("B") && y("B") < y("C"));

    let graph = match parse_diagram("flowchart TB\nA ~~~ B\nB ~~~ A").unwrap() {
        Diagram::Graph(graph) => graph,
        _ => panic!("graph"),
    };
    let result =
        layout_graph(&graph, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
    assert_eq!(result.metrics.edge_count, 0);
    assert_eq!(result.metrics.invisible_edges, 2);
    assert!(
        !result
            .scene
            .primitives
            .iter()
            .any(|primitive| matches!(primitive, Primitive::GraphPath { .. }))
    );
}

#[test]
fn markdown_fences_and_absolute_source_mapping() {
    let markdown = "# Note\r\n````text\r\n```mermaid\r\nignored\r\n````\r\n  ~~~mermaid\r\nflowchart TB\r\nA[Root] --> B[Leaf]\r\n  ~~~~\r\n```mermaid\nmindmap\n  Root\n    Child\n";
    let first = mermaid_block(markdown, 1).unwrap();
    let tree = first.parse().unwrap();
    assert_eq!(&markdown[tree.nodes[0].source_range.clone()], "A[Root] ");
    assert_eq!(
        mermaid_block(markdown, 2)
            .unwrap()
            .parse()
            .unwrap()
            .nodes
            .len(),
        2
    );
    assert!(matches!(
        mermaid_block(markdown, 3),
        Err(DiagramError::MissingBlock { .. })
    ));
    assert!(mermaid_block(markdown, 0).is_err());
}

#[test]
fn container_fences_keep_absolute_utf8_ranges_and_stripped_bodies() {
    let markdown = concat!(
        "# Note\n\n",
        "> quoted\n",
        "> ```mermaid\n",
        "> flowchart TB\n",
        "> A[Quote root] --> B\n",
        "> ```\n\n",
        "> > nested\n",
        "> > ~~~mermaid\n",
        "> > mindmap\n",
        "> >   Root\n",
        "> >     Child\n",
        "> > ~~~\n\n",
        "> [!note]\n",
        "> callout\n",
        "> ```mermaid\n",
        "> graph LR\n",
        "> C --> D\n",
        "> ```\n\n",
        "```mermaid\n",
        "flowchart TB\n",
        "Top --> Level\n",
        "```\n\n",
        "- item\n\n",
        "    ```mermaid\n",
        "    flowchart TB\n",
        "    E --> F\n",
        "    ```\n\n",
        "    ```text\n",
        "    not a diagram\n",
        "    ```\n\n",
        "    ```mermaid\n",
        "    flowchart TB\n",
        "    G --> H\n",
        "    ```\n",
    );
    let blocks = mermaid_blocks(markdown);
    let expected = [
        ("flowchart TB\nA[Quote root] --> B\n", true),
        ("mindmap\n  Root\n    Child\n", true),
        ("graph LR\nC --> D\n", true),
        ("flowchart TB\nTop --> Level\n", false),
        ("flowchart TB\nE --> F\n", true),
        ("flowchart TB\nG --> H\n", true),
    ];
    assert_eq!(blocks.len(), expected.len());
    for (block, (source, container)) in blocks.iter().zip(expected) {
        assert_eq!(block.source, source);
        assert_eq!(block.container, container);
        assert!(markdown.is_char_boundary(block.fence_range.start));
        assert!(markdown.is_char_boundary(block.fence_range.end));
        assert!(block.fence_range.start <= block.source_range.start);
        assert!(block.source_range.end <= block.fence_range.end);
        let tree = block.parse().unwrap();
        assert!(!tree.nodes.is_empty());
        for node in &tree.nodes {
            assert!(block.fence_range.contains(&node.source_range.start));
            assert!(node.source_range.end <= block.fence_range.end);
            let raw = &markdown[node.source_range.clone()];
            if node.id.starts_with("mindmap-") {
                assert!(
                    raw.contains(&node.label),
                    "节点 {:?} 的范围没有指向原文",
                    node.id
                );
            } else {
                assert!(
                    raw.starts_with(&node.id),
                    "节点 {:?} 的范围没有指向原文",
                    node.id
                );
            }
        }
    }
    let quote = &blocks[0];
    assert!(markdown[quote.fence_range.clone()].starts_with("> ```mermaid"));
    assert!(markdown[quote.fence_range.clone()].ends_with("> ```\n"));
    let nested = &blocks[1];
    assert!(markdown[nested.fence_range.clone()].starts_with("> > ~~~mermaid"));
    assert_eq!(blocks[4].parse().unwrap().nodes[1].label, "F");

    let indented = "    ```mermaid\n    flowchart TB\n    A --> B\n    ```\n";
    assert!(mermaid_blocks(indented).is_empty());
    let quoted_after_paragraph = "正文\n\n    ```mermaid\n    flowchart TB\n    A --> B\n    ```\n";
    assert!(mermaid_blocks(quoted_after_paragraph).is_empty());

    let invalid = "> ```mermaid\n> flowchart TB\n> A ??? B\n> ```\n";
    let block = &mermaid_blocks(invalid)[0];
    let DiagramError::Syntax { range, .. } = block.parse().unwrap_err() else {
        panic!("应返回带源码范围的 Syntax")
    };
    assert!(invalid.is_char_boundary(range.start));
    assert!(invalid.is_char_boundary(range.end));
    assert_eq!(&invalid[range], "??? B");
}

#[test]
fn mindmap_auto_ids_avoid_all_explicit_ids_including_later_ones() {
    let report = "mindmap\n  Root\n    mindmap-2[Explicit]\n      Child";
    let tree = parse(report).unwrap();
    assert_eq!(tree.nodes.len(), 3);
    assert_eq!(tree.nodes[1].id, "mindmap-2");
    assert_eq!(tree.nodes[2].id, "mindmap-3");

    let later = "mindmap\n  Root\n    Child\n      mindmap-1[Later]\n        Grandchild";
    let tree = parse(later).unwrap();
    let ids = tree
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), tree.nodes.len());
    assert!(ids.contains("mindmap-1"));
    assert_eq!(tree.nodes[1].id, "mindmap-2");
    assert_eq!(tree.nodes[3].id, "mindmap-3");

    let duplicate = "mindmap\n  Root\n    A[One]\n    A[Two]";
    assert!(matches!(
        parse(duplicate),
        Err(DiagramError::Syntax { kind, .. }) if kind == "duplicate_mindmap_id"
    ));
}

fn layout_chain(depth: usize) -> String {
    let mut source = "flowchart TB\nA0".to_string();
    for i in 1..=depth {
        source.push_str(&format!(" --> A{i}"));
    }
    source.push('\n');
    source
}

fn layout_mindmap_chain(depth: usize) -> String {
    let mut source = "mindmap\n".to_string();
    for level in 0..depth {
        source.push_str(&format!("{}Level {level}\n", " ".repeat(level)));
    }
    source
}

fn digest(source: &str, width: f64, collapsed: &[&str]) -> u64 {
    let mut scene = layout(
        &parse(source).unwrap(),
        &LayoutOptions {
            width,
            collapsed: collapsed.iter().map(|s| s.to_string()).collect(),
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    // 排版耗时不参与比较，其余字段与旧实现逐字节一致。
    scene.metrics.layout_ms = 0.0;
    let mut hash = 0xcbf29ce484222325u64;
    for byte in format!("{scene:?}").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[test]
fn iterative_layout_matches_the_previous_recursive_output() {
    for (source, expected) in [
        (layout_chain(64), 0xcda9db00ac56ac3du64),
        (layout_chain(200), 0x8685c768bdd082fc),
        (layout_chain(512), 0xb836dc0f4ff91fc4),
        (layout_mindmap_chain(200), 0xef1a85f0ecffcdb5),
    ] {
        let width = if source.starts_with("mindmap") {
            380.0
        } else {
            700.0
        };
        assert_eq!(digest(&source, width, &[]), expected);
    }
    let branching = "flowchart TB\nR[Root] --> A[Alpha section] --> A1[Leaf one]\nA --> A2[Second leaf]\nR --> B[Beta section]:::hot --> B1[Leaf three]\nB --> B2[Leaf four]\nR --> C[Gamma]\nclassDef hot fill:#fde9d9,stroke:#c33";
    for (width, expected) in [
        (380.0, 0x84268c4808eb091eu64),
        (700.0, 0xea20041284e83572),
        (1100.0, 0x78309de677fe4fc9),
    ] {
        assert_eq!(digest(branching, width, &[]), expected);
    }
    assert_eq!(digest(branching, 700.0, &["A", "B"]), 0x5794fe284df1572f);
    let labelled =
        "flowchart LR\nA[开始] -->|是| B{判断}\nB -- 否 --> C[结束]\nA --> D((圆)) --> E[[子程序]]";
    assert_eq!(digest(labelled, 380.0, &[]), 0xf1fce82a21304479);
}

#[test]
fn deep_chain_layout_does_not_overflow_the_stack() {
    const CHILD: &str = "ANULUS_DIAGRAM_DEEP_CHAIN_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let tree = parse(&layout_chain(50_000)).unwrap();
        // 递归实现会在几百 KB 的线程栈上中止；显式栈应正常返回。
        let scene = std::thread::Builder::new()
            .name("deep-layout".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                layout(
                    &tree,
                    &LayoutOptions {
                        width: 700.0,
                        ..LayoutOptions::default()
                    },
                    &mut DeterministicMetrics,
                )
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap();
        assert_eq!(scene.hit_regions.len(), 50_001);
        assert_eq!(scene.metrics.node_overlaps, 0);
        assert!(!scene.metrics.horizontal_overflow);
        assert!(scene.to_svg().starts_with("<svg"));
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "deep_chain_layout_does_not_overflow_the_stack",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "深链子进程失败：{:?}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn mindmaps_cover_shallow_deep_shapes_icons_and_classes() {
    for (source, count) in [
        (include_str!("fixtures/mindmap/shallow.mmd"), 7),
        (include_str!("fixtures/mindmap/deep.mmd"), 8),
        (include_str!("fixtures/mindmap/shapes-classes.mmd"), 10),
    ] {
        let tree = parse(source).unwrap();
        assert_eq!(tree.nodes.len(), count);
        for width in [380.0, 700.0, 1100.0] {
            let scene = fake(source, width, &[]);
            assert_eq!(scene.hit_regions.len(), count);
            assert_eq!(scene.metrics.node_overlaps, 0);
            assert!(!scene.metrics.horizontal_overflow);
            assert!(scene.metrics.min_font_px >= 13.6);
        }
    }
    let tree = parse(include_str!("fixtures/mindmap/shapes-classes.mmd")).unwrap();
    assert_eq!(tree.nodes[0].class.as_deref(), Some("central"));
    assert_eq!(tree.nodes.iter().filter(|n| n.class.is_some()).count(), 3);
    assert_eq!(tree.nodes[5].label, "Cloud");
    assert_eq!(tree.nodes[6].label, "Bang");
    let tree = parse("mindmap\n  r[\"Root %% ::icon()\"]\n    a[Child]::icon(fa fa-book):::blue %% comment\n    Plain child:::green::icon(fa fa-star)\n      ::icon(fa fa-code):::nested\n").unwrap();
    assert_eq!(tree.nodes.len(), 3);
    assert_eq!(tree.nodes[0].label, "Root %% ::icon()");
    assert_eq!(tree.nodes[1].class.as_deref(), Some("blue"));
    assert_eq!(tree.nodes[2].class.as_deref(), Some("nested"));
}

#[test]
fn contiguous_partition_is_optimal_and_ordered() {
    let heights = [70.0, 110.0, 40.0, 190.0, 50.0, 60.0];
    let groups = partition(&heights, 3);
    assert_eq!(
        groups.iter().cloned().flatten().collect::<Vec<_>>(),
        (0..heights.len()).collect::<Vec<_>>()
    );
    let cost = groups
        .iter()
        .map(|g| heights[g.clone()].iter().sum::<f64>())
        .fold(0.0, f64::max);
    let mut optimum = f64::INFINITY;
    for a in 1..heights.len() - 1 {
        for b in a + 1..heights.len() {
            optimum = optimum.min(
                [
                    heights[..a].iter().sum::<f64>(),
                    heights[a..b].iter().sum(),
                    heights[b..].iter().sum(),
                ]
                .into_iter()
                .fold(0.0, f64::max),
            );
        }
    }
    assert_eq!(cost, optimum);
    assert!(partition(&[], 3).is_empty());
}

#[test]
fn tied_partition_fills_earlier_columns_first() {
    // 8 个等高分支分 3 栏：3/3/2，短栏在最右
    let heights = [309.37; 8];
    let groups = partition(&heights, 3);
    assert_eq!(groups, vec![0..3, 3..6, 6..8]);
    let heights = [1.0; 7];
    assert_eq!(partition(&heights, 3), vec![0..3, 3..6, 6..7]);
}

#[test]
fn collapse_hit_regions_themes_and_badges() {
    let source = "flowchart TB\nA[Root] --> B[Branch]\nB --> C[First leaf]\nB --> D[Second leaf]\nA --> E[Another section]";
    let open = fake(source, 700.0, &[]);
    let closed = fake(source, 700.0, &["B"]);
    assert_eq!(closed.hit_regions.len(), 3);
    assert!(closed.height < open.height);
    let hit = closed
        .hit_regions
        .iter()
        .find(|h| h.node_id == "B")
        .unwrap();
    assert!(hit.can_collapse && hit.collapsed);
    assert_eq!(
        closed
            .hit_test(Point {
                x: hit.rect.x + 1.0,
                y: hit.rect.y + 1.0
            })
            .unwrap()
            .node_id,
        "B"
    );
    assert!(closed.to_svg().contains("+2"));
    assert_eq!(fake(source, 380.0, &["A"]).hit_regions.len(), 1);
    let dark = layout(
        &parse(source).unwrap(),
        &LayoutOptions {
            theme: Theme::Dark,
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    assert_ne!(open.primitives[0], dark.primitives[0]);
    assert_eq!(open.height, dark.height);
}

#[test]
fn changing_leaf_without_rewrapping_leaves_other_primitives_exactly_in_place() {
    let source = "graph TB\nR[Root] --> A[First section] --> L[Short leaf]\nA --> M[Other leaf]\nR --> B[Second section] --> N[Stable leaf]";
    let before = fake(source, 700.0, &[]);
    let after = fake(&source.replace("Short leaf", "A longer leaf"), 700.0, &[]);
    let hit = before
        .hit_regions
        .iter()
        .find(|h| h.node_id == "L")
        .unwrap();
    let keep = |p: &Primitive| !matches!(p, Primitive::Text(t) if hit.rect.contains(t.baseline));
    assert_eq!(
        before
            .primitives
            .iter()
            .filter(|p| keep(p))
            .collect::<Vec<_>>(),
        after
            .primitives
            .iter()
            .filter(|p| keep(p))
            .collect::<Vec<_>>()
    );
    for (a, b) in before.hit_regions.iter().zip(&after.hit_regions) {
        assert_eq!(a.rect, b.rect);
    }
}

#[test]
fn wrapping_keeps_punctuation_parentheses_and_graphemes_readable() {
    let source = "flowchart TB\nR[Typography] --> A[中文术语 中文说明，后续说明（内部 不要拆开）以及更多内容。]\nA --> B[English words remain the same color]\nA --> C[ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz]\nA --> D[组合字符 ééé 与家庭 👩‍👩‍👧‍👦]\nA --> E[Title<br/>Smaller subtitle]";
    let scene = fake(source, 260.0, &[]);
    assert!(!scene.metrics.horizontal_overflow);
    assert_eq!(scene.metrics.node_overlaps, 0);
    let mut lines: Vec<(f64, String)> = Vec::new();
    for p in &scene.primitives {
        if let Primitive::Text(t) = p {
            if let Some((_, value)) = lines.iter_mut().find(|(y, _)| *y == t.baseline.y) {
                value.push_str(&t.text);
            } else {
                lines.push((t.baseline.y, t.text.clone()));
            }
        }
    }
    assert!(
        lines
            .iter()
            .all(|(_, s)| !s.starts_with(['，', '。', '）']))
    );
    assert!(lines.iter().any(|(_, s)| s.contains("（内部 不要拆开）")));
    assert!(lines.iter().any(|(_, s)| s.contains("👩‍👩‍👧‍👦")));
    assert!(scene.metrics.min_font_px >= 13.6);
    assert!(scene.to_svg().contains("textLength="));
    let escaped = fake("flowchart TB\nA[\"<&quot;&amp;\"]", 380.0, &[]).to_svg();
    assert!(escaped.contains("&lt;&quot;&amp;"));
}

#[test]
fn invalid_widths_and_very_deep_trees() {
    let tree = parse("mindmap\n  Root\n    Child").unwrap();
    for width in [f64::NAN, f64::INFINITY, -1.0, 0.0, 119.0] {
        assert!(
            layout(
                &tree,
                &LayoutOptions {
                    width,
                    ..LayoutOptions::default()
                },
                &mut DeterministicMetrics
            )
            .is_err()
        );
    }
    let mut source = "mindmap\n".to_string();
    for level in 0..64 {
        source.push_str(&format!("{}Level {level}\n", " ".repeat(level)));
    }
    let scene = fake(&source, 380.0, &[]);
    assert_eq!(scene.hit_regions.len(), 64);
    assert!(!scene.metrics.horizontal_overflow);
}

#[test]
fn graph_chain_keeps_balanced_rows_after_window_resize() {
    let source = include_str!("fixtures/release-flow.mmd");
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("LR chain must preserve graph direction");
    };
    let mut previous = None;
    for width in [1100.0, 700.0, 1100.0] {
        let result = layout_graph(
            &graph,
            &LayoutOptions {
                width,
                previous,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .unwrap();
        let hits = &result.scene.hit_regions;
        assert_eq!(hits.len(), 8);
        for row in hits.chunks(4) {
            assert!(
                row.iter().all(|hit| hit.rect.y == row[0].rect.y),
                "width={width} rows={hits:?}"
            );
            assert!(row.windows(2).all(|pair| pair[0].rect.x < pair[1].rect.x));
        }
        assert!(hits[0].rect.y < hits[4].rect.y);
        assert_eq!(result.metrics.node_overlaps, 0);
        assert!(!result.metrics.horizontal_overflow);
        previous = Some(result.previous);
    }
}

#[test]
fn root_accent_prefers_stroke_and_falls_back_to_fill() {
    for style in ["fill:#f00,stroke:#00f", "fill:#00f"] {
        let scene = fake(
            &format!("flowchart TB\nR[Root]:::key --> A[One]\nR --> B[Two]\nclassDef key {style}"),
            700.0,
            &[],
        );
        assert_eq!(
            scene.metrics.root_hue,
            Some(Color::parse_css("#00f").unwrap().hue())
        );
    }
}

#[test]
fn css_alpha_hsl_and_named_colors_produce_expected_hues() {
    let red = Color::parse_css("#ff0000").unwrap();
    for value in [
        "#f008",
        "#ff000080",
        "rgba(255, 0, 0, 0.5)",
        "hsla(0, 100%, 50%, 0.5)",
    ] {
        let color = Color::parse_css(value).unwrap_or_else(|| panic!("未解析 {value}"));
        assert_eq!(color.hue(), red.hue(), "{value}");
        assert!(color.a > 0.0 && color.a < 1.0, "{value}");
    }

    let green = Color::parse_css("#00ff00").unwrap();
    for value in ["hsl(120, 100%, 50%)", "hsla(120, 100%, 50%, 0.25)"] {
        assert_eq!(
            Color::parse_css(value).unwrap().hue(),
            green.hue(),
            "{value}"
        );
    }
    assert_eq!(
        Color::parse_css("rebeccapurple").unwrap().hue(),
        Color::parse_css("#663399").unwrap().hue()
    );
    assert!(Color::parse_css("not-a-color").is_none());
}

#[test]
fn long_dotted_edges_and_multiple_sources() {
    for connector in ["-..->", "-..-", "-...->", "-....-"] {
        let tree = parse(&format!("flowchart TB\nA {connector} B")).unwrap();
        assert_eq!(tree.nodes.len(), 2);
    }
    assert!(matches!(
        parse("flowchart TB\nB & C --> D"),
        Err(DiagramError::NotATree { .. })
    ));
}

#[test]
fn tree_dispatch_preserves_legacy_styles_before_graph_validation() {
    for style in [
        "linkStyle 0 stroke:#f00",
        "style A fill:rgba(255,0,0,0.5),stroke:hsl(120,50%,50%)",
        "classDef vivid fill:#f008,stroke:#1234,stroke-width:2px\nclass A vivid",
    ] {
        let source = format!("flowchart TB\nA[Root] --> B[Leaf]\n{style}\n");
        let legacy = parse(&source).unwrap();
        let Diagram::Tree(tree) = parse_diagram(&source).unwrap() else {
            panic!("ordinary tree")
        };
        assert_eq!(tree.nodes, legacy.nodes);
        assert_eq!(tree.class_defs, legacy.class_defs);
        assert_eq!(tree.inline_styles, legacy.inline_styles);
        let mut fonts = DeterministicMetrics;
        let mut actual = layout(&tree, &LayoutOptions::default(), &mut fonts).unwrap();
        let mut expected = layout(&legacy, &LayoutOptions::default(), &mut fonts).unwrap();
        actual.metrics.layout_ms = 0.0;
        expected.metrics.layout_ms = 0.0;
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }
}

#[test]
fn diagram_dispatch_keeps_error_ranges_and_ordinary_tree_fallback() {
    let source = "flowchart TB\nA[甲] --> B\nB --> C\nA --> C\nlinkStyle 0 stroke:red\n";
    let DiagramError::UnsupportedConstruct { range, .. } =
        parse_diagram_at(source, 31).unwrap_err()
    else {
        panic!("merge with linkStyle must keep the graph error")
    };
    assert_eq!(
        &source[range.start - 31..range.end - 31],
        "linkStyle 0 stroke:red"
    );

    // 普通树仍走旧入口：样式校验只在一般图路径执行。
    let source = "flowchart TB\nA --> B\nclassDef x fill:not-a-color\n";
    assert!(matches!(parse_diagram(source), Ok(Diagram::Tree(_))));

    // 树入口失败但图入口成功时仍返回 Graph。
    let source = "flowchart TB\nA --> B\nC --> B\n";
    assert!(matches!(parse_diagram(source), Ok(Diagram::Graph(_))));
}

#[test]
fn unsupported_graph_constructs_keep_utf8_ranges_and_class_fallback_is_diagnostic() {
    let source = "flowchart TB\nA[甲] --> C\nB --> C\nlinkStyle 0 stroke:#f00\n";
    let DiagramError::UnsupportedConstruct { range, .. } =
        parse_diagram_at(source, 17).unwrap_err()
    else {
        panic!("unsupported, not syntax")
    };
    assert_eq!(
        &source[range.start - 17..range.end - 17],
        "linkStyle 0 stroke:#f00"
    );
    let source = "flowchart TB\nA[甲]:::state --> C\nB --> C\nclassDef state fill:#ff0000,stroke-width:2px,stroke:#112233,font-size:18px";
    let Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
        panic!("graph")
    };
    assert_eq!(graph.edges.len(), 2);
    assert_eq!(graph.class_defs["state"].fill.as_deref(), Some("#ff0000"));
    assert_eq!(graph.class_defs["state"].stroke.as_deref(), Some("#112233"));
    assert_eq!(graph.class_defs["state"].stroke_width, Some(2.0));
    assert_eq!(graph.warnings.len(), 1);
    assert_eq!(&source[graph.warnings[0].0.clone()], "font-size:18px");
    assert_eq!(graph.warnings[0].1, "ignored_style_property:font-size");
}

#[test]
fn sequence_diagram_parses_with_utf8_ranges_and_projection() {
    let source = concat!(
        "前言😀\n\n",
        "> ```mermaid\n",
        "> sequenceDiagram\n",
        "> participant U as 你\n",
        "> U->>M: 发送当前笔记\n",
        "> Note over U,M: 本地渲染\n",
        "> ```\n",
    );
    let block = mermaid_block(source, 1).unwrap();
    let Diagram::Sequence(sequence) = block.parse_diagram().unwrap() else {
        panic!("sequence AST expected");
    };
    assert_eq!(sequence.participants.len(), 2);
    assert_eq!(sequence.participants[0].display, "你");
    assert_eq!(sequence.participants[1].id, "M");
    // 投影后的范围必须落在原文合法字符边界，并指向原始语句。
    for participant in &sequence.participants {
        assert!(source.is_char_boundary(participant.source_range.start));
        assert!(source.is_char_boundary(participant.source_range.end));
        let slice = &source[participant.source_range.clone()];
        assert!(slice.contains(participant.id.as_str()), "{slice}");
    }
    for row in &sequence.rows {
        let range = match row {
            SequenceRow::Message(message) => &message.source_range,
            SequenceRow::Note(note) => &note.source_range,
            _ => continue,
        };
        assert!(source.is_char_boundary(range.start));
        assert!(source.is_char_boundary(range.end));
        assert!(range.start < range.end);
    }
    // CRLF 笔记中范围同样必须落在原文边界。
    let crlf = "序\r\n\r\n```mermaid\r\nsequenceDiagram\r\nU->>M: 请求\r\n```\r\n";
    let block = mermaid_block(crlf, 1).unwrap();
    let Diagram::Sequence(sequence) = block.parse_diagram().unwrap() else {
        panic!("sequence AST expected");
    };
    let SequenceRow::Message(message) = &sequence.rows[0] else {
        panic!("message row expected");
    };
    let range = message.source_range.clone();
    assert!(crlf.is_char_boundary(range.start) && crlf.is_char_boundary(range.end));
    assert_eq!(&crlf[range], "U->>M: 请求");
}

#[test]
fn sequence_syntax_and_unsupported_errors_carry_accurate_ranges() {
    let unclosed = "sequenceDiagram\nA->>B: x\nalt 条件\nA->>B: y\n";
    let DiagramError::Syntax { range, kind } = parse_diagram_at(unclosed, 7).unwrap_err() else {
        panic!("unclosed alt must be a syntax error");
    };
    assert_eq!(kind, "unclosed_alt");
    assert_eq!(&unclosed[range.start - 7..range.end - 7], "alt 条件");
    for (source, expected) in [
        ("sequenceDiagram\nend\n", "unexpected_end"),
        ("sequenceDiagram", "empty_sequence"),
        ("sequenceDiagram\nA =>> B: x\n", "unknown_statement"),
        (
            "sequenceDiagram\nA->>B: x\ndeactivate A\n",
            "inactive_deactivate",
        ),
        (
            "sequenceDiagram\nloop 循环\nelse 分支\nend\n",
            "else_without_alt",
        ),
    ] {
        let DiagramError::Syntax { kind, range } = parse_diagram(source).unwrap_err() else {
            panic!("{source} must be a syntax error");
        };
        assert_eq!(kind, expected);
        assert!(source.is_char_boundary(range.start));
    }
    for (source, kind, statement) in [
        ("sequenceDiagram\nbox 分组\nend\n", "box", "box 分组"),
        (
            "sequenceDiagram\ncreate participant B\n",
            "create",
            "create participant B",
        ),
        (
            "sequenceDiagram\nA->>B: x\ndestroy B\n",
            "destroy",
            "destroy B",
        ),
        (
            "sequenceDiagram\nlinks A: {\"x\": \"y\"}\n",
            "links",
            "links A: {\"x\": \"y\"}",
        ),
    ] {
        let DiagramError::UnsupportedConstruct {
            range,
            kind: actual,
        } = parse_diagram(source).unwrap_err()
        else {
            panic!("{source} must be unsupported");
        };
        assert_eq!(actual, kind);
        assert_eq!(&source[range], statement);
    }
}

#[test]
fn sequence_layout_fits_public_samples_at_both_widths() {
    for name in [
        include_str!("fixtures/sequence/agent-workflow.mmd"),
        include_str!("fixtures/sequence/control-flow.mmd"),
        include_str!("fixtures/sequence/narrow-wrap.mmd"),
    ] {
        for width in [700.0, 1100.0] {
            for theme in [Theme::Light, Theme::Dark] {
                let Diagram::Sequence(sequence) = parse_diagram(name).unwrap() else {
                    panic!("sequence AST expected");
                };
                let scene = layout_sequence(
                    &sequence,
                    &LayoutOptions {
                        width,
                        theme,
                        ..LayoutOptions::default()
                    },
                    &mut DeterministicMetrics,
                )
                .unwrap();
                assert!(!scene.metrics.horizontal_overflow, "{name} {width}");
                assert_eq!(scene.metrics.node_overlaps, 0, "{name} {width}");
                assert!(scene.metrics.min_font_px >= 12.5, "{name} {width}");
                assert_eq!(scene.metrics.columns, 1);
                assert_eq!(scene.width, width);
                // 生命线：每个参与者一条竖直虚线，与主题无关。
                let lifelines = scene
                    .primitives
                    .iter()
                    .filter(|primitive| {
                        matches!(
                            primitive,
                            Primitive::GraphPath { points, line, .. }
                                if points.len() == 2
                                    && points[0].x == points[1].x
                                    && *line == EdgeLine::Dotted
                        )
                    })
                    .count();
                assert_eq!(lifelines, sequence.participants.len(), "{name} {width}");
                for hit in &scene.hit_regions {
                    assert!(!hit.can_collapse);
                    assert!(hit.rect.x >= -0.001 && hit.rect.x + hit.rect.width <= width + 0.001);
                }
                let mut ids = std::collections::BTreeSet::new();
                for hit in &scene.hit_regions {
                    assert!(
                        ids.insert(hit.node_id.as_str()),
                        "{name} {width}: duplicate node_id {}",
                        hit.node_id
                    );
                }
            }
        }
    }
}

#[test]
fn sequence_scene_export_and_source_hits_match_the_core_contract() {
    let source = "sequenceDiagram\nparticipant U as 你\nparticipant M as Anulus\nU->>M: 发送当前笔记\nM-->>U: 刷新阅读视图\nNote over U,M: 本地渲染\n";
    let Diagram::Sequence(sequence) = parse_diagram_at(source, 3).unwrap() else {
        panic!("sequence AST expected");
    };
    let options = LayoutOptions::default();
    let scene = layout_sequence(&sequence, &options, &mut DeterministicMetrics).unwrap();
    assert!(
        scene
            .to_svg()
            .contains("aria-label=\"Mermaid sequence diagram\"")
    );
    // 命中区域覆盖参与者、消息与便签，范围回指原文。
    let ids: Vec<&str> = scene
        .hit_regions
        .iter()
        .map(|hit| hit.node_id.as_str())
        .collect();
    assert_eq!(ids, vec!["U", "M", "msg-1", "msg-2", "note-1"]);
    let you = scene.hit_regions[0].rect;
    let hit = scene
        .hit_test(Point {
            x: you.x + you.width / 2.0,
            y: you.y + you.height / 2.0,
        })
        .unwrap();
    assert_eq!(
        &source[hit.source_range.start - 3..hit.source_range.end - 3],
        "participant U as 你"
    );
    // 语义场景跨两次排版完全一致（耗时字段清零后）。
    let again = layout_sequence(&sequence, &options, &mut DeterministicMetrics).unwrap();
    assert_eq!(scene.semantic_scene(), again.semantic_scene());
}
