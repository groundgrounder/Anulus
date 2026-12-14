use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramError, GitCommitKind, GitCommitType, GitDirection,
    LayoutOptions, Primitive, Rect, Scene, Shape, Theme, XySeriesKind, XyXAxisKind,
    infer_diagram_header, layout_git_graph, layout_journey, layout_xy_chart, mermaid_block, parse,
    parse_diagram, parse_diagram_at,
};

fn render(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap_or_else(|e| panic!("failed to parse: {e}\n{source}")) {
        Diagram::GitGraph(git) => layout_git_graph(&git, &options, &mut fonts).unwrap(),
        Diagram::XyChart(xy) => layout_xy_chart(&xy, &options, &mut fonts).unwrap(),
        Diagram::Journey(j) => layout_journey(&j, &options, &mut fonts).unwrap(),
        other => panic!("unexpected diagram variant: {other:?}"),
    }
}

/// 严格校验场景几何不变量：画布零溢出、零节点重叠、零文字出界、零文字互相重叠、
/// 所有 `GraphShape.rect` 精确包络 `outline` 顶点，且绝不误用 `Shape::Container`。
fn assert_scene_invariants(scene: &Scene, context: &str) {
    assert!(
        !scene.metrics.horizontal_overflow,
        "{context}: horizontal_overflow must be false"
    );
    assert_eq!(
        scene.metrics.node_overlaps, 0,
        "{context}: node_overlaps must be 0"
    );

    let mut text_boxes: Vec<(Rect, &str)> = Vec::new();
    for primitive in &scene.primitives {
        match primitive {
            Primitive::GraphShape {
                rect,
                shape,
                outline,
                ..
            } => {
                assert_ne!(
                    *shape,
                    Shape::Container,
                    "{context}: non-container primitive must never use Shape::Container"
                );
                for pt in outline {
                    assert!(
                        pt.x >= rect.x - 0.01
                            && pt.x <= rect.x + rect.width + 0.01
                            && pt.y >= rect.y - 0.01
                            && pt.y <= rect.y + rect.height + 0.01,
                        "{context}: outline point {pt:?} outside GraphShape.rect {rect:?}"
                    );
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
                assert!(
                    rect.x >= -0.5 && rect.x + rect.width <= scene.width + 0.5,
                    "{context}: text {:?} X out of canvas [0..{}]: {rect:?}",
                    span.text,
                    scene.width
                );
                assert!(
                    rect.y >= -0.5 && rect.y + rect.height <= scene.height + 0.5,
                    "{context}: text {:?} Y out of canvas [0..{}]: {rect:?}",
                    span.text,
                    scene.height
                );
                text_boxes.push((rect, span.text.as_str()));
            }
            _ => {}
        }
    }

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

#[test]
fn headers_directives_comments_and_legacy_tree_contract() {
    let cases = [
        (
            "%% leading comment\n%%{init:\n  {'theme': 'base'}\n}%%\ngitGraph LR:\n  commit id: \"init\"\n",
            "gitGraph",
        ),
        (
            "%% note\n%%{init: {'theme': 'neutral'}}%%\nxychart-beta\n  x-axis [A, B]\n  bar [10, 20]\n",
            "xychart-beta",
        ),
        (
            "%% compat header\nxychart\n  x-axis [Q1, Q2]\n  line [1.5, 2.8]\n",
            "xychart",
        ),
        (
            "%% comment\n%%{init: {'logLevel': 'error'}}%%\njourney\n  title Demo\n  section S1\n    Step: 5: User\n",
            "journey",
        ),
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
fn git_graph_syntax_errors_offsets_and_multi_width_dual_theme() {
    let sample = concat!(
        "gitGraph LR:\n",
        "  title 发布分支演进图\n",
        "  commit id: \"init\" tag: \"v0.1\"\n",
        "  branch develop order: 1\n",
        "  checkout develop\n",
        "  commit id: \"core-api\"\n",
        "  branch feature/auth order: 2\n",
        "  commit id: \"oauth\" type: HIGHLIGHT\n",
        "  commit id: \"rollback-tmp\" type: REVERSE\n",
        "  switch develop\n",
        "  merge feature/auth id: \"merge-auth\"\n",
        "  checkout main\n",
        "  cherry-pick id: \"oauth\" tag: \"hotfix\"\n",
        "  merge develop tag: \"v1.0\"\n",
    );

    let prefix = "日志😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::GitGraph(git) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected gitGraph");
    };
    assert_eq!(git.direction, GitDirection::LeftToRight);
    assert_eq!(git.title.as_deref(), Some("发布分支演进图"));
    assert_eq!(git.branches.len(), 3);
    assert_eq!(git.commits.len(), 7);
    assert_eq!(git.commits[2].commit_type, GitCommitType::Highlight);
    assert_eq!(git.commits[3].commit_type, GitCommitType::Reverse);
    assert_eq!(git.commits[4].kind, GitCommitKind::Merge);
    assert_eq!(git.commits[5].kind, GitCommitKind::CherryPick);
    assert_eq!(git.commits[6].tag.as_deref(), Some("v1.0"));
    assert_eq!(
        &full[git.commits[0].source_range.clone()],
        "commit id: \"init\" tag: \"v0.1\""
    );
    assert_eq!(
        &full[git.branches[1].source_range.clone()],
        "branch develop order: 1"
    );

    // TB / BT 方向与紧凑头词兼容
    for dir_src in [
        "gitGraph TB:\n  commit id: \"a\"\n  branch dev\n  commit id: \"b\"\n  checkout main\n  merge dev\n",
        "gitGraph BT:\n  commit id: \"a\"\n  commit id: \"b\"\n",
        "gitGraph:\n  commit\n",
    ] {
        let scene = render(dir_src, 760.0, Theme::Light);
        assert_scene_invariants(&scene, dir_src);
    }

    // 异常语法必须返回带准确范围的 DiagramError::Syntax
    for bad in [
        "gitGraph\n  title Empty\n",
        "gitGraph\n  commit\n  checkout unknown\n",
        "gitGraph\n  commit\n  branch dev\n  branch dev\n",
        "gitGraph\n  commit\n  branch main\n",
        "gitGraph\n  commit\n  merge unknown\n",
        "gitGraph\n  commit\n  merge main\n",
        "gitGraph\n  commit id: \"a\"\n  cherry-pick id: \"missing\"\n",
        "gitGraph\n  commit type: INVALID\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "gitgraph");
            // 3 分支 + 7 提交 = 10 HitRegions
            assert_eq!(scene.hit_regions.len(), 10);
            assert!(scene.to_svg().contains("aria-label=\"Mermaid git graph\""));
            assert_scene_invariants(&scene, &format!("gitGraph w={width} {theme:?}"));
        }
    }
}

#[test]
fn xychart_syntax_errors_offsets_and_multi_width_dual_theme() {
    let sample = concat!(
        "xychart-beta\n",
        "  title \"月度活跃与转化趋势\"\n",
        "  x-axis \"月份\" [一月, 二月, 三月, 四月, \"May 五月\", 六月, 七月, 八月]\n",
        "  y-axis \"人数 / 指数\" 0 --> 120\n",
        "  bar \"新增用户\" [42, 56, 68, 61, 79, 92, 85, 108]\n",
        "  line \"留存基准\" [35, 48, 55, 62, 70, 78, 82, 95]\n",
    );

    let prefix = "报表😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::XyChart(xy) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected xychart");
    };
    assert_eq!(xy.title.as_deref(), Some("月度活跃与转化趋势"));
    assert_eq!(xy.series.len(), 2);
    assert_eq!(xy.series[0].kind, XySeriesKind::Bar);
    assert_eq!(xy.series[0].label.as_deref(), Some("新增用户"));
    assert_eq!(xy.series[1].kind, XySeriesKind::Line);
    assert_eq!(xy.series[1].points.len(), 8);
    assert!(matches!(
        xy.x_axis.as_ref().unwrap().kind,
        XyXAxisKind::Categorical(ref c) if c.len() == 8 && c[4] == "May 五月"
    ));
    assert_eq!(&full[xy.series[0].points[0].source_range.clone()], "42");
    assert_eq!(&full[xy.series[1].points[7].source_range.clone()], "95");

    // 额外覆盖：xychart 头词、数值 X 轴、省略 Y 范围、负数基线、多组柱状对比
    let extra_cases = [
        concat!(
            "xychart\n",
            "  title 净利润变化\n",
            "  x-axis [Q1, Q2, Q3, Q4]\n",
            "  y-axis 万元\n",
            "  bar [-18.5, 12, 0, 34.5]\n",
        ),
        concat!(
            "xychart-beta\n",
            "  x-axis \"延迟 ms\" 0 --> 100\n",
            "  bar \"A\" [20, 40, 60, 80]\n",
            "  bar \"B\" [25, 35, 55, 75]\n",
            "  line \"P95\" [30, 50, 70, 90]\n",
        ),
    ];
    for extra in extra_cases {
        for width in [480.0, 760.0] {
            let scene = render(extra, width, Theme::Light);
            assert_scene_invariants(&scene, &format!("extra w={width}: {extra}"));
        }
    }

    // 异常语法
    for bad in [
        "xychart-beta\n  title No Data\n  x-axis [A, B]\n",
        "xychart-beta\n  x-axis [A, B]\n  bar []\n",
        "xychart-beta\n  x-axis [A, B]\n  bar [1, abc]\n",
        "xychart-beta\n  x-axis [A, B, C]\n  bar [1, 2]\n",
        "xychart-beta\n  x-axis 10 --> 5\n  bar [1, 2]\n",
        "xychart-beta\n  y-axis 100 --> 100\n  bar [1, 2]\n",
        "xychart-beta\n  bar [1, 2]\n  line [1, 2, 3]\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 520.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "xychart");
            // 8 柱体 + 8 折线点 = 16 HitRegions
            assert_eq!(scene.hit_regions.len(), 16);
            assert!(scene.to_svg().contains("aria-label=\"Mermaid XY chart\""));
            assert_scene_invariants(&scene, &format!("xychart w={width} {theme:?}"));
        }
    }
}

#[test]
fn journey_syntax_errors_offsets_and_multi_width_dual_theme() {
    let sample = concat!(
        "journey\n",
        "  title 知识库阅读与协作体验旅程\n",
        "  section 首次打开\n",
        "    发现并下载应用: 5: 读者\n",
        "    直接打开本地笔记目录: 4.5: 读者, 引擎\n",
        "  section 深度阅读与检索\n",
        "    浏览图表与数学公式: 5: 读者, 渲染器\n",
        "    全文检索定位双链: 4: 读者, 引擎\n",
        "    排查异常 Mermaid 语法: 2: 读者, Agent\n",
        "  section 协作回滚\n",
        "    审阅 Agent 修改记录: 3: 读者, Agent\n",
        "    遇到冲突手动恢复: 1: 读者\n",
    );

    let prefix = "体验😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Journey(j) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected journey");
    };
    assert_eq!(j.title.as_deref(), Some("知识库阅读与协作体验旅程"));
    assert_eq!(j.sections.len(), 3);
    assert_eq!(j.actors, vec!["读者", "引擎", "渲染器", "Agent"]);
    assert_eq!(
        &full[j.sections[0].tasks[0].source_range.clone()],
        "发现并下载应用: 5: 读者"
    );

    // 宽容支持无 section、省略参与者与 0 分值
    let minimal = "journey\n  任务甲: 0\n  任务乙: 3.5: 用户\n";
    let min_scene = render(minimal, 760.0, Theme::Light);
    assert_eq!(min_scene.hit_regions.len(), 2);
    assert_scene_invariants(&min_scene, "journey minimal");

    // 异常语法
    for bad in [
        "journey\n  title Empty\n",
        "journey\n  缺少评分行\n",
        "journey\n  越界任务: 6: 用户\n",
        "journey\n  负分任务: -0.5: 用户\n",
        "journey\n  非法分值: high: 用户\n",
        "journey\n  : 4: 用户\n",
    ] {
        let err = parse_diagram(bad);
        assert!(
            matches!(err, Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}, got {err:?}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 520.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "journey");
            assert_eq!(scene.hit_regions.len(), 7);
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid user journey\"")
            );
            assert_scene_invariants(&scene, &format!("journey w={width} {theme:?}"));
        }
    }
}

#[test]
fn container_fenced_blocks_project_exact_ranges_for_tier2_diagrams() {
    let md = concat!(
        "> ```mermaid\n",
        "> gitGraph\n",
        ">   commit id: \"首版\"\n",
        ">   branch 特性\n",
        ">   commit id: \"实现\"\n",
        "> ```\n\n",
        "- ```mermaid\n",
        "  xychart-beta\n",
        "    x-axis [甲, 乙]\n",
        "    bar [12, 34]\n",
        "  ```\n\n",
        "> ```mermaid\n",
        "> journey\n",
        ">   section 阶段\n",
        ">     体验评分: 5: 访客\n",
        "> ```\n",
    );

    let b1 = mermaid_block(md, 1).unwrap();
    let Diagram::GitGraph(git) = b1.parse_diagram().unwrap() else {
        panic!("expected gitGraph");
    };
    assert_eq!(
        &md[git.commits[0].source_range.clone()],
        "commit id: \"首版\""
    );
    assert_eq!(&md[git.branches[1].source_range.clone()], "branch 特性");

    let b2 = mermaid_block(md, 2).unwrap();
    let Diagram::XyChart(xy) = b2.parse_diagram().unwrap() else {
        panic!("expected xychart");
    };
    assert_eq!(&md[xy.series[0].points[0].source_range.clone()], "12");
    assert_eq!(&md[xy.series[0].points[1].source_range.clone()], "34");

    let b3 = mermaid_block(md, 3).unwrap();
    let Diagram::Journey(j) = b3.parse_diagram().unwrap() else {
        panic!("expected journey");
    };
    assert_eq!(
        &md[j.sections[0].tasks[0].source_range.clone()],
        "体验评分: 5: 访客"
    );
}
