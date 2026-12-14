use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramError, KanbanPriority, LayoutOptions, Point, Primitive,
    RadarGraticule, Rect, Scene, Shape, Theme, infer_diagram_header, layout_kanban, layout_radar,
    layout_sankey, layout_treemap, mermaid_block, parse, parse_diagram, parse_diagram_at,
};
use std::collections::HashSet;
use std::fmt::Write;

const ALL_WIDTHS: [f64; 7] = [120.0, 160.0, 240.0, 360.0, 480.0, 760.0, 1100.0];

fn render(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap_or_else(|e| panic!("failed to parse: {e}\n{source}")) {
        Diagram::Kanban(k) => layout_kanban(&k, &options, &mut fonts).unwrap(),
        Diagram::Radar(r) => layout_radar(&r, &options, &mut fonts).unwrap(),
        Diagram::Sankey(s) => layout_sankey(&s, &options, &mut fonts).unwrap(),
        Diagram::Treemap(t) => layout_treemap(&t, &options, &mut fonts).unwrap(),
        other => panic!("unexpected diagram variant: {other:?}"),
    }
}

/// 严格校验场景几何与跨端安全不变量：
/// - 所有宽度（120..=1100）：零负坐标、所有图元与 HitRegion 严格落在 [0..width, 0..height]、
///   所有 RoundedRect 圆角夹紧、所有 GraphShape.rect 精确包络 outline、绝不误用 Shape::Container、
///   所有 HitRegion.node_id 唯一；
/// - width >= 480：horizontal_overflow == false、node_overlaps == 0 且零成对文字重叠。
fn assert_scene_invariants(scene: &Scene, width: f64, context: &str) {
    assert_eq!(scene.width, width, "{context}: scene width mismatch");
    assert!(
        scene.height.is_finite() && scene.height > 0.0,
        "{context}: invalid height {}",
        scene.height
    );

    let eps = 0.5;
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

    let mut text_boxes: Vec<(Rect, &str)> = Vec::new();
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { rect, radius, .. } => {
                check_rect(*rect, "RoundedRect");
                let max_r = (rect.width / 2.0).min(rect.height / 2.0) + 1e-6;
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
            Primitive::GraphPath { points, .. } => {
                for pt in points {
                    check_point(*pt, "GraphPath");
                }
            }
            Primitive::GraphShape {
                rect,
                shape,
                outline,
                details,
                ..
            } => {
                assert_ne!(
                    *shape,
                    Shape::Container,
                    "{context}: must never misuse Shape::Container"
                );
                check_rect(*rect, "GraphShape");
                for pt in outline {
                    check_point(*pt, "GraphShape.outline");
                    assert!(
                        pt.x >= rect.x - 0.05
                            && pt.x <= rect.x + rect.width + 0.05
                            && pt.y >= rect.y - 0.05
                            && pt.y <= rect.y + rect.height + 0.05,
                        "{context}: outline point {pt:?} outside GraphShape.rect {rect:?}"
                    );
                }
                for detail in details {
                    for pt in detail {
                        check_point(*pt, "GraphShape.detail");
                    }
                }
            }
            Primitive::Text(span) if span.width > 0.0 => {
                let top = span.baseline.y - span.font_size * 0.80;
                let bottom = span.baseline.y + span.font_size * 0.22;
                let rect = Rect {
                    x: span.baseline.x,
                    y: top,
                    width: span.width,
                    height: (bottom - top).max(1.0),
                };
                check_rect(rect, "Text");
                text_boxes.push((rect, span.text.as_str()));
            }
            Primitive::Text(_) => {}
        }
    }

    let mut seen_ids = HashSet::new();
    for hit in &scene.hit_regions {
        check_rect(hit.rect, "HitRegion");
        assert!(
            seen_ids.insert(hit.node_id.clone()),
            "{context}: duplicate HitRegion.node_id {:?}",
            hit.node_id
        );
    }

    if width >= 480.0 {
        assert!(
            !scene.metrics.horizontal_overflow,
            "{context}: horizontal_overflow must be false"
        );
        assert_eq!(
            scene.metrics.node_overlaps, 0,
            "{context}: node_overlaps must be 0"
        );
        for i in 0..text_boxes.len() {
            for j in (i + 1)..text_boxes.len() {
                let (a, ta) = text_boxes[i];
                let (b, tb) = text_boxes[j];
                let ix = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
                let iy = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
                assert!(
                    !(ix > 0.5 && iy > 0.5),
                    "{context}: overlapping text spans {:?} ({a:?}) and {:?} ({b:?})",
                    ta,
                    tb
                );
            }
        }
    }
}

#[test]
fn headers_directives_comments_and_legacy_tree_contract() {
    let cases = [
        (
            "%% leading comment\n%%{init:\n  {'theme': 'base'}\n}%%\nkanban\n  todo[待办]\n    t1[实现]\n",
            "kanban",
        ),
        (
            "%% note\n%%{init: {'theme': 'neutral'}}%%\nradar-beta\n  axis a, b, c\n  curve s1{1, 2, 3}\n",
            "radar-beta",
        ),
        (
            "%% compat header\nradar\n  axis a, b, c\n  curve s1{1, 2, 3}\n",
            "radar",
        ),
        (
            "%% comment\n%%{init: {'logLevel': 'error'}}%%\nsankey-beta\nA,B,10\n",
            "sankey-beta",
        ),
        ("%% compat\nsankey\nA,B,5\n", "sankey"),
        (
            "%% comment\n%%{init: {'theme': 'base'}}%%\ntreemap-beta\n  \"Root\"\n    \"Leaf\": 12\n",
            "treemap-beta",
        ),
        ("%% compat\ntreemap\n  Root\n    Leaf: 12\n", "treemap"),
    ];

    for (source, expected_header) in cases {
        assert_eq!(infer_diagram_header(source), Some(expected_header));
        assert!(parse_diagram(source).is_ok(), "failed: {source}");
        // 旧树形入口 parse() 必须继续对非树形图返回 Unsupported。
        assert!(
            matches!(parse(source), Err(DiagramError::Unsupported { .. })),
            "legacy parse() must reject {expected_header}"
        );
    }

    for unsupported in ["zenuml\n  A->B: hi\n", "unknownDiagram\n  A -> B\n"] {
        assert!(matches!(
            parse_diagram(unsupported),
            Err(DiagramError::Unsupported { .. })
        ));
    }
}

#[test]
fn kanban_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "kanban\n",
        "  title 研发冲刺看板\n",
        "  backlog[待规划]\n",
        "    k1[补充第三梯队图型语法]@{ assigned: '林然', ticket: 'H-401', priority: 'Very High' }\n",
        "    k2[窄屏自适应布局审查]@{ assigned: \"陈序\", ticket: \"H-402\", priority: 'High' }\n",
        "  doing[进行中]\n",
        "    k3[实现桑基贝塞尔流带]@{ assigned: '周晴', ticket: 'H-403', priority: 'Normal' }\n",
        "    k4[矩形树图切分调优]@{ ticket: 'H-404', priority: 'Low' }\n",
        "  done[已完成]\n",
        "    k5[公共底座几何校验]@{ assigned: '林然', priority: 'Very Low' }\n",
        "    k6\n",
    );

    let prefix = "看板😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Kanban(board) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected kanban");
    };
    assert_eq!(board.title.as_deref(), Some("研发冲刺看板"));
    assert_eq!(board.columns.len(), 3);
    assert_eq!(board.columns[0].cards.len(), 2);
    assert_eq!(
        board.columns[0].cards[0].priority,
        Some(KanbanPriority::VeryHigh)
    );
    assert_eq!(board.columns[0].cards[0].assigned.as_deref(), Some("林然"));
    assert_eq!(board.columns[0].cards[0].ticket.as_deref(), Some("H-401"));
    assert_eq!(board.columns[2].cards[1].title, "k6");
    assert_eq!(
        &full[board.columns[0].source_range.clone()],
        "backlog[待规划]"
    );
    assert_eq!(
        &full[board.columns[0].cards[0].source_range.clone()],
        "k1[补充第三梯队图型语法]@{ assigned: '林然', ticket: 'H-401', priority: 'Very High' }"
    );

    // 异常语法必须返回带准确 UTF-8 定位的 DiagramError::Syntax
    for (bad, expected_slice) in [
        ("kanban\n  title 空看板\n", "kanban"),
        (
            "kanban\n  t1[孤立任务]@{ priority: 'High' }\n",
            "t1[孤立任务]@{ priority: 'High' }",
        ),
        (
            "kanban\n    t1[深缩进孤立任务]\n  col1[正常列]\n",
            "col1[正常列]",
        ),
        ("kanban\n  col1[未闭合标题\n", "col1[未闭合标题"),
        (
            "kanban\n  col1[列]\n    t1[任务]@{ assigned: '甲'\n",
            "t1[任务]@{ assigned: '甲'",
        ),
        (
            "kanban\n  col1[列]\n    t1[任务]@{ priority: 'Urgent' }\n",
            "t1[任务]@{ priority: 'Urgent' }",
        ),
    ] {
        let Err(DiagramError::Syntax { range, .. }) = parse_diagram(bad) else {
            panic!("expected Syntax error for: {bad}");
        };
        assert_eq!(&bad[range], expected_slice);
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in ALL_WIDTHS {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "kanban");
            assert_eq!(scene.hit_regions.len(), 9);
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid kanban board\"")
            );
            assert_scene_invariants(&scene, width, &format!("kanban w={width} {theme:?}"));
        }
    }
}

#[test]
fn radar_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "radar-beta\n",
        "  title 原生渲染引擎五维评估\n",
        "  axis perf[\"排版性能\"], visual[\"视觉一致\"]\n",
        "  axis stable[\"稳定性\"], startup[\"冷启动\"], mem[\"内存效率\"]\n",
        "  curve v1[\"v1.1\"]{94, 92, 96, 91, 88}\n",
        "  curve v0[\"基线版本\"]{mem: 72, startup: 76, stable: 84, visual: 78, perf: 80}\n",
        "  min 0\n",
        "  max 100\n",
        "  ticks 5\n",
        "  showLegend true\n",
        "  graticule polygon\n",
    );

    let prefix = "雷达😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Radar(radar) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected radar");
    };
    assert_eq!(radar.title.as_deref(), Some("原生渲染引擎五维评估"));
    assert_eq!(radar.axes.len(), 5);
    assert_eq!(radar.curves.len(), 2);
    assert_eq!(radar.curves[1].values, vec![80.0, 78.0, 84.0, 76.0, 72.0]);
    assert_eq!(radar.graticule, RadarGraticule::Polygon);
    assert_eq!(
        &full[radar.axes[0].source_range.clone()],
        "perf[\"排版性能\"]"
    );

    // 兼容 radar 头词、圆形网格、隐藏图例与无方括号轴名
    let circle_sample = concat!(
        "radar\n",
        "  axis Alpha, Beta, Gamma, Delta\n",
        "  curve s1{12.5, 25, 18.5, 30}\n",
        "  graticule circle\n",
        "  showLegend false\n",
    );
    let Diagram::Radar(circle_radar) = parse_diagram(circle_sample).unwrap() else {
        panic!("expected radar");
    };
    assert_eq!(circle_radar.graticule, RadarGraticule::Circle);
    assert!(!circle_radar.show_legend);
    for width in ALL_WIDTHS {
        let scene = render(circle_sample, width, Theme::Dark);
        assert_scene_invariants(&scene, width, &format!("radar circle w={width}"));
    }

    // 异常语法校验（轴数 < 3、无曲线、长度/轴名不匹配、超大数、min >= max）
    for bad in [
        "radar-beta\n  axis a, b\n  curve s1{1, 2}\n",
        "radar-beta\n  axis a, b, c\n",
        "radar-beta\n  axis a, b, c\n  curve s1{1, 2}\n",
        "radar-beta\n  axis a, b, c\n  curve s1{a: 1, b: 2, unknown: 3}\n",
        "radar-beta\n  axis a, b, c\n  curve s1{1, 1e151, 3}\n",
        "radar-beta\n  axis a, b, c\n  curve s1{1, NaN, 3}\n",
        "radar-beta\n  axis a, b, c\n  curve s1{1, 2, 3}\n  min 100\n  max 50\n",
        "radar-beta\n  axis a, b, c\n  curve s1{1, 2, 3}\n  min 10\n  max 10\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in ALL_WIDTHS {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "radar");
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid radar chart\"")
            );
            assert_scene_invariants(&scene, width, &format!("radar w={width} {theme:?}"));
        }
    }
}

#[test]
fn sankey_syntax_errors_cycles_and_full_width_dual_theme() {
    let sample = concat!(
        "sankey-beta\n",
        "  title 清洁能源流向分配\n\n",
        "\"风电,光伏\",区域电网,48\n",
        "水电,区域电网,32\n",
        "\"储能\"\"调峰\"\"\",区域电网,20\n\n",
        "区域电网,工业制造,52\n",
        "区域电网,居民生活,30\n",
        "区域电网,数据中心,18\n",
    );

    let prefix = "桑基😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Sankey(sankey) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected sankey");
    };
    assert_eq!(sankey.title.as_deref(), Some("清洁能源流向分配"));
    assert_eq!(sankey.nodes.len(), 7);
    assert_eq!(sankey.nodes[0].name, "风电,光伏");
    assert_eq!(sankey.nodes[3].name, "储能\"调峰\"");
    assert_eq!(sankey.links.len(), 6);
    assert_eq!(
        &full[sankey.links[0].source_range.clone()],
        "\"风电,光伏\",区域电网,48"
    );

    // 显式迭代拓扑：2000 节点长链无栈溢出，且含环路必须稳定报错
    let mut long_chain = String::from("sankey-beta\n");
    for i in 0..1000 {
        writeln!(long_chain, "N{i},N{},1", i + 1).unwrap();
    }
    assert!(parse_diagram(&long_chain).is_ok());

    let mut cyclic_chain = long_chain;
    cyclic_chain.push_str("N1000,N0,1\n");
    assert!(matches!(
        parse_diagram(&cyclic_chain),
        Err(DiagramError::Syntax { kind, .. }) if kind == "cyclic_sankey_flow"
    ));

    // 其余畸形输入：空边、缺列、空节点、自环、非正/超大/NaN、环路
    for bad in [
        "sankey-beta\n  title Empty\n",
        "sankey-beta\nA,B\n",
        "sankey-beta\n,B,10\n",
        "sankey-beta\nA,A,10\n",
        "sankey-beta\nA,B,0\n",
        "sankey-beta\nA,B,-5\n",
        "sankey-beta\nA,B,1e151\n",
        "sankey-beta\nA,B,inf\n",
        "sankey-beta\nA,B,10\nB,C,5\nC,A,3\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in ALL_WIDTHS {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "sankey");
            assert_eq!(scene.hit_regions.len(), 7);
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid sankey diagram\"")
            );
            assert_scene_invariants(&scene, width, &format!("sankey w={width} {theme:?}"));
        }
    }
}

#[test]
fn treemap_syntax_errors_deep_tree_and_full_width_dual_theme() {
    let sample = concat!(
        "treemap-beta\n",
        "  title 产品研发资源分布\n",
        "  \"核心引擎\"\n",
        "    \"语法解析\": 22\n",
        "    \"排版算法\": 34\n",
        "    \"矢量导出\": 14\n",
        "  \"多端原生\"\n",
        "    \"macOS\": 28\n",
        "    \"Linux\": 24\n",
        "    \"移动端\"\n",
        "      \"iOS\": 12\n",
        "      \"Android\": 10\n",
        "  \"质量体系\"\n",
        "    \"回归门禁\": 16\n",
        "    \"基准测试\": 10\n",
    );

    let prefix = "树图😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Treemap(tm) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected treemap");
    };
    assert_eq!(tm.title.as_deref(), Some("产品研发资源分布"));
    assert_eq!(tm.roots.len(), 3);
    assert_eq!(tm.nodes.len(), 13);
    assert_eq!(&full[tm.nodes[0].source_range.clone()], "\"核心引擎\"");
    assert_eq!(&full[tm.nodes[1].source_range.clone()], "\"语法解析\": 22");

    // 深层级迭代解析与布局：50 层嵌套不发生递归栈溢出
    let mut deep = String::from("treemap-beta\n");
    for d in 0..50 {
        writeln!(deep, "{}\"L{d}\"", "  ".repeat(d + 1)).unwrap();
    }
    writeln!(deep, "{}\"Leaf\": 42", "  ".repeat(51)).unwrap();
    let deep_scene = render(&deep, 760.0, Theme::Light);
    assert_scene_invariants(&deep_scene, 760.0, "deep treemap");

    // 异常语法：空图、无叶子、空分组、非正/超大数、非法缩进、叶子下挂子节点
    for bad in [
        "treemap-beta\n  title Empty\n",
        "treemap-beta\n  \"仅分组\"\n",
        "treemap-beta\n  \"有效\"\n    \"叶\": 10\n  \"空组\"\n",
        "treemap-beta\n  \"A\": 0\n",
        "treemap-beta\n  \"A\": -3\n",
        "treemap-beta\n  \"A\": 1e151\n",
        "treemap-beta\n  \"A\": NaN\n",
        "treemap-beta\n  \"A\": 10\n    \"非法子项\": 5\n",
        "treemap-beta\n  \"G\"\n      \"Child1\": 10\n    \"BadIndent\": 5\n",
        "treemap-beta\n    \"Root1\"\n      \"Leaf\": 10\n  \"Root2\": 5\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in ALL_WIDTHS {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "treemap");
            assert!(scene.to_svg().contains("aria-label=\"Mermaid treemap\""));
            assert_scene_invariants(&scene, width, &format!("treemap w={width} {theme:?}"));
        }
    }
}

#[test]
fn container_fenced_blocks_project_exact_ranges_for_tier3_diagrams() {
    let md = concat!(
        "> ```mermaid\n",
        "> kanban\n",
        ">   todo[待办]\n",
        ">     t1[实现看板]@{ priority: 'High' }\n",
        "> ```\n\n",
        "- ```mermaid\n",
        "  radar-beta\n",
        "    axis a[\"甲\"], b[\"乙\"], c[\"丙\"]\n",
        "    curve s1[\"系列\"]{10, 20, 30}\n",
        "  ```\n\n",
        "> ```mermaid\n",
        "> sankey-beta\n",
        ">   源头,终点,25\n",
        "> ```\n\n",
        "- ```mermaid\n",
        "  treemap-beta\n",
        "    \"分组\"\n",
        "      \"叶子\": 18\n",
        "  ```\n",
    );

    let b1 = mermaid_block(md, 1).unwrap();
    let Diagram::Kanban(k) = b1.parse_diagram().unwrap() else {
        panic!("expected kanban");
    };
    assert_eq!(
        &md[k.columns[0].cards[0].source_range.clone()],
        "t1[实现看板]@{ priority: 'High' }"
    );

    let b2 = mermaid_block(md, 2).unwrap();
    let Diagram::Radar(r) = b2.parse_diagram().unwrap() else {
        panic!("expected radar");
    };
    assert_eq!(&md[r.axes[0].source_range.clone()], "a[\"甲\"]");
    assert_eq!(
        &md[r.curves[0].source_range.clone()],
        "s1[\"系列\"]{10, 20, 30}"
    );

    let b3 = mermaid_block(md, 3).unwrap();
    let Diagram::Sankey(s) = b3.parse_diagram().unwrap() else {
        panic!("expected sankey");
    };
    assert_eq!(&md[s.links[0].source_range.clone()], "源头,终点,25");

    let b4 = mermaid_block(md, 4).unwrap();
    let Diagram::Treemap(t) = b4.parse_diagram().unwrap() else {
        panic!("expected treemap");
    };
    assert_eq!(&md[t.nodes[1].source_range.clone()], "\"叶子\": 18");
}
