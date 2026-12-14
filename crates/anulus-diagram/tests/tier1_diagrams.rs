use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramError, LayoutOptions, Primitive, Rect, Scene, Shape,
    Theme, infer_diagram_header, layout_gantt, layout_pie, layout_quadrant, layout_timeline,
    mermaid_block, parse, parse_diagram, parse_diagram_at,
};

fn render(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap_or_else(|e| panic!("failed to parse: {e}\n{source}")) {
        Diagram::Pie(pie) => layout_pie(&pie, &options, &mut fonts).unwrap(),
        Diagram::Timeline(tl) => layout_timeline(&tl, &options, &mut fonts).unwrap(),
        Diagram::Quadrant(q) => layout_quadrant(&q, &options, &mut fonts).unwrap(),
        Diagram::Gantt(g) => layout_gantt(&g, &options, &mut fonts).unwrap(),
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

    // 检查所有不同行/不同标签之间的文字零互相重叠（同一行紧邻多 run 允许首尾相接）。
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
            "%% leading comment\n%%{init:\n  {'theme': 'base'}\n}%%\npie showData\n  \"A\" : 10\n",
            "pie",
        ),
        (
            "%% note\n%%{init: {'logLevel': 'error'}}%%\ntimeline\n  2025 : Launch\n",
            "timeline",
        ),
        (
            "%% comment\nquadrantChart\n  Item: [0.5, 0.5]\n",
            "quadrantChart",
        ),
        (
            "%%{init: {'theme': 'neutral'}}%%\ngantt\n  dateFormat YYYY-MM-DD\n  Task : 2026-03-01, 2d\n",
            "gantt",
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

    assert!(matches!(
        parse_diagram("zenuml\n  A->B: hi\n"),
        Err(DiagramError::Unsupported { ref diagram_type }) if diagram_type == "zenuml"
    ));
}

#[test]
fn pie_syntax_errors_offsets_and_multi_width_dual_theme() {
    let sample = concat!(
        "pie showData\n",
        "  title 研发投入分布 Q4\n",
        "  accTitle: 研发占比\n",
        "  accDescr: 展示各模块时间占比\n",
        "  \"核心引擎 Core\" : 42.5\n",
        "  \"客户端体验\" : 28\n",
        "  \"自动化测试\" : 15.5\n",
        "  \"文档与工具\" : 8\n",
        "  \"性能调优\" : 4\n",
        "  \"安全审计\" : 2\n",
        "  \"社区支持\" : 3.5\n",
        "  \"其他杂项\" : 1.5\n",
    );

    // UTF-8 偏移平移（含多字节中文与 Emoji 前缀）
    let prefix = "说明😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Pie(pie) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected pie");
    };
    assert!(pie.show_data);
    assert_eq!(pie.title.as_deref(), Some("研发投入分布 Q4"));
    assert_eq!(pie.slices.len(), 8);
    assert_eq!(
        &full[pie.slices[0].source_range.clone()],
        "\"核心引擎 Core\" : 42.5"
    );

    // 同行 title 语法
    let Diagram::Pie(inline) = parse_diagram(
        "pie showData title Inline Title\n  \"HTTP: 200\" : 95\n  \"HTTP: 500\" : 5\n",
    )
    .unwrap() else {
        panic!("expected pie");
    };
    assert!(inline.show_data);
    assert_eq!(inline.title.as_deref(), Some("Inline Title"));
    assert_eq!(inline.slices[0].label, "HTTP: 200");

    // 异常语法必须返回带准确范围的 DiagramError::Syntax
    for bad in [
        "pie\n  title Empty\n",
        "pie\n  \"Neg\" : -5\n",
        "pie\n  \"NaN\" : abc\n",
        "pie\n  \"\" : 10\n",
        "pie\n  \"Zero\" : 0\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "pie");
            assert_eq!(scene.hit_regions.len(), 8);
            assert!(scene.to_svg().contains("aria-label=\"Mermaid pie chart\""));
            assert_scene_invariants(&scene, &format!("pie w={width} {theme:?}"));
        }
    }

    // 单项 100% 饼图边界
    let single = render("pie\n  \"Only\" : 100\n", 760.0, Theme::Light);
    assert_scene_invariants(&single, "pie single 100%");
}

#[test]
fn timeline_syntax_errors_offsets_and_multi_width_dual_theme() {
    let sample = concat!(
        "timeline\n",
        "  title 产品演进路线\n",
        "  section 奠基阶段\n",
        "    2025 Q1 : 内核架构定型 : Markdown 解析器\n",
        "            : 本地离线全文搜索\n",
        "    2025 Q2 : Mermaid 原生排版<br/>支持思维导图与流程图\n",
        "            : RaTeX 数学公式接入\n",
        "  section 多端对齐\n",
        "    2025 Q3 : macOS Liquid Glass 桌面端\n",
        "            : Linux GTK4 原生端\n",
        "    2025 Q4 : Android 与 iOS 移动端\n",
        "            : 1.0.0 四端对齐发布\n",
        "    2026 Q1 : 统一视觉设计系统<br>第一梯队新图型补齐\n",
    );

    let prefix = "记录😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Timeline(tl) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected timeline");
    };
    assert_eq!(tl.sections.len(), 2);
    assert_eq!(tl.sections[0].periods.len(), 2);
    assert_eq!(tl.sections[0].periods[0].events.len(), 3);
    assert!(tl.sections[0].periods[1].events[0].text.contains('\n'));
    assert_eq!(
        &full[tl.sections[0].periods[0].source_range.clone()],
        "2025 Q1"
    );
    assert_eq!(
        &full[tl.sections[0].periods[0].events[2].source_range.clone()],
        "本地离线全文搜索"
    );

    for bad in ["timeline\n  title Empty\n", "timeline\n  : Orphan event\n"] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "timeline");
            // 5 个时期 + 10 个事件 = 15 HitRegions
            assert_eq!(scene.hit_regions.len(), 15);
            assert!(scene.to_svg().contains("aria-label=\"Mermaid timeline\""));
            assert_scene_invariants(&scene, &format!("timeline w={width} {theme:?}"));
        }
    }
}

#[test]
fn quadrant_syntax_dense_points_zero_overlap_and_dual_theme() {
    let sample = concat!(
        "quadrantChart\n",
        "  title 工程效能与收益矩阵\n",
        "  x-axis 实现成本低 --> 实现成本高\n",
        "  y-axis 用户价值低 --> 用户价值高\n",
        "  quadrant-1 战略攻坚\n",
        "  quadrant-2 优先速赢\n",
        "  quadrant-3 暂缓观察\n",
        "  quadrant-4 评估取舍\n",
        "  原生公式: [0.22, 0.85] radius: 7\n",
        "  \"快速打开\": [0.26, 0.80]\n",
        "  增量高亮: [0.30, 0.76]\n",
        "  多端对齐: [0.78, 0.88] color: #3b82f6\n",
        "  离线索引: [0.72, 0.82]\n",
        "  主题微调: [0.18, 0.34]\n",
        "  插件生态: [0.82, 0.28]\n",
    );

    let prefix = "矩阵😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Quadrant(q) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected quadrant");
    };
    assert_eq!(q.quadrants[0].as_deref(), Some("战略攻坚"));
    assert_eq!(q.quadrants[1].as_deref(), Some("优先速赢"));
    assert_eq!(q.quadrants[2].as_deref(), Some("暂缓观察"));
    assert_eq!(q.quadrants[3].as_deref(), Some("评估取舍"));
    assert_eq!(q.points.len(), 7);
    assert_eq!(q.points[0].radius, Some(7.0));
    assert_eq!(q.points[3].color.as_deref(), Some("#3b82f6"));
    assert_eq!(
        &full[q.points[1].source_range.clone()],
        "\"快速打开\": [0.26, 0.80]"
    );

    // 单侧轴标签兼容
    assert!(
        parse_diagram("quadrantChart\n  x-axis Reach\n  y-axis Impact\n  A: [0.5, 0.5]\n").is_ok()
    );

    for bad in [
        "quadrantChart\n  title No Points\n",
        "quadrantChart\n  A: [1.2, 0.5]\n",
        "quadrantChart\n  A: [-0.1, 0.5]\n",
        "quadrantChart\n  A: [0.5]\n",
        "quadrantChart\n  A\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "quadrant");
            assert_eq!(scene.hit_regions.len(), 7);
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid quadrant chart\"")
            );
            assert_scene_invariants(&scene, &format!("quadrant w={width} {theme:?}"));
        }
    }
}

#[test]
fn gantt_syntax_dates_dependencies_cycles_and_dual_theme() {
    let sample = concat!(
        "gantt\n",
        "  title Q1 版本发布排期\n",
        "  dateFormat YYYY-MM-DD\n",
        "  axisFormat %m-%d\n",
        "  excludes weekends\n",
        "  todayMarker off\n",
        "  section 设计与评审\n",
        "  需求与视觉规范 : done, spec, 2026-03-02, 4d\n",
        "  接口契约冻结 : milestone, m1, after spec, 0d\n",
        "  section 核心开发\n",
        "  解析器与布局引擎 : active, core, after m1, 6d\n",
        "  关键路径性能优化 : crit, perf, after core, 4d\n",
        "  跨端集成验证 : after perf, 3d\n",
        "  section 交付\n",
        "  正式发布 v1.1 : crit, milestone, after perf, 0d\n",
    );

    let prefix = "计划😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Gantt(g) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected gantt");
    };
    assert_eq!(g.tasks.len(), 6);
    assert!(g.tasks[0].status.done);
    assert!(g.tasks[1].status.milestone);
    assert!(g.tasks[2].status.active);
    assert!(g.tasks[3].status.crit);
    assert!(g.tasks[4].start_minute == g.tasks[3].end_minute);
    assert_eq!(
        &full[g.tasks[0].source_range.clone()],
        "需求与视觉规范 : done, spec, 2026-03-02, 4d"
    );

    // 其他日期/时间格式：YYYY/MM/DD、YYYY-MM-DD HH:mm、HH:mm、多依赖 after a b、顺接前一条任务
    for ok_src in [
        "gantt\n  dateFormat YYYY/MM/DD\n  A : a1, 2026/04/01, 2026/04/05\n  B : 3d\n",
        "gantt\n  dateFormat YYYY-MM-DD HH:mm\n  Build : b1, 2026-04-01 09:00, 4h\n  Test : after b1, 90m\n",
        "gantt\n  dateFormat HH:mm\n  晨会 : m, 09:00, 30m\n  编码 : a, after m, 2h\n  复盘 : b, 10:00, 1h\n  总结 : after a b, 30m\n",
        "gantt\n  dateFormat YYYY-MM-DD\n  tickInterval 1week\n  Sprint 1 : s1, 2026-01-05, 2w\n  Sprint 2 : after s1, 1w\n",
    ] {
        let scene = render(ok_src, 760.0, Theme::Light);
        assert_scene_invariants(&scene, ok_src);
    }

    // 异常语法：空图、循环依赖、未知依赖、非法日期、缺少起点
    for bad in [
        "gantt\n  title Empty\n",
        "gantt\n  A : a, after b, 2d\n  B : b, after a, 2d\n",
        "gantt\n  A : a, after missing, 2d\n",
        "gantt\n  A : 2026-02-30, 2d\n",
        "gantt\n  A : 3d\n",
        "gantt\n  A : 2026-03-10, 2026-03-05\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }

    for theme in [Theme::Light, Theme::Dark] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "gantt");
            assert_eq!(scene.hit_regions.len(), 6);
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid gantt chart\"")
            );
            assert_scene_invariants(&scene, &format!("gantt w={width} {theme:?}"));
        }
    }
}

#[test]
fn container_fenced_blocks_project_exact_ranges_for_new_diagrams() {
    let md = concat!(
        "> ```mermaid\n",
        "> pie\n",
        ">   \"甲\" : 60\n",
        ">   \"乙\" : 40\n",
        "> ```\n",
    );
    let block = mermaid_block(md, 1).unwrap();
    let Diagram::Pie(pie) = block.parse_diagram().unwrap() else {
        panic!("expected pie");
    };
    assert_eq!(&md[pie.slices[0].source_range.clone()], "\"甲\" : 60");
    assert_eq!(&md[pie.slices[1].source_range.clone()], "\"乙\" : 40");
}
