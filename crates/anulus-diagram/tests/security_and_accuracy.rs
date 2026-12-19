use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramEngine, DiagramError, LayoutOptions, Primitive, Rect,
    Scene, Theme, XyOrientation, layout_gantt, layout_graph, layout_quadrant, layout_xy_chart,
    parse_diagram,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn assert_all_rects_finite_non_negative(scene: &Scene, context: &str) {
    assert!(
        scene.width.is_finite() && scene.width >= 0.0,
        "{context}: invalid scene width {}",
        scene.width
    );
    assert!(
        scene.height.is_finite() && scene.height >= 0.0,
        "{context}: invalid scene height {}",
        scene.height
    );
    let check_rect = |rect: Rect, kind: &str| {
        assert!(
            rect.x.is_finite()
                && rect.y.is_finite()
                && rect.width.is_finite()
                && rect.height.is_finite()
                && rect.width >= 0.0
                && rect.height >= 0.0,
            "{context}: invalid {kind} rect {rect:?}"
        );
    };
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { rect, radius, .. } => {
                check_rect(*rect, "RoundedRect");
                let max_r = (rect.width / 2.0).min(rect.height / 2.0);
                assert!(
                    radius.is_finite() && *radius >= 0.0 && *radius <= max_r + 1e-9,
                    "{context}: invalid RoundedRect radius {radius} for {rect:?}"
                );
            }
            Primitive::LabelBackground { rect, .. } => check_rect(*rect, "LabelBackground"),
            Primitive::GraphShape { rect, .. } => check_rect(*rect, "GraphShape"),
            Primitive::Line {
                from, to, width, ..
            } => {
                assert!(
                    from.x.is_finite()
                        && from.y.is_finite()
                        && to.x.is_finite()
                        && to.y.is_finite()
                        && width.is_finite()
                        && *width >= 0.0,
                    "{context}: invalid Line"
                );
            }
            Primitive::GraphPath { points, width, .. } => {
                assert!(width.is_finite() && *width >= 0.0);
                for pt in points {
                    assert!(pt.x.is_finite() && pt.y.is_finite());
                }
            }
            Primitive::Text(span) => {
                assert!(
                    span.baseline.x.is_finite()
                        && span.baseline.y.is_finite()
                        && span.width.is_finite()
                        && span.width >= 0.0,
                    "{context}: invalid TextSpan {span:?}"
                );
            }
        }
    }
    for hit in &scene.hit_regions {
        check_rect(hit.rect, "HitRegion");
    }

    let svg = scene.to_svg();
    assert!(
        !svg.contains("width=\"-")
            && !svg.contains("height=\"-")
            && !svg.contains("NaN")
            && !svg.contains("inf"),
        "{context}: SVG contains invalid rect dimensions"
    );
}

#[test]
fn quadrant_long_cjk_and_ascii_punctuation_keeps_all_rects_finite_non_negative() {
    let cases = [
        format!(
            "quadrantChart\n  y-axis Low --> a{}\n  A: [0.5, 0.5]\n",
            "。".repeat(60)
        ),
        "quadrantChart\n  y-axis a。。。。。 --> b\n  A: [0.5, 0.5]\n".to_owned(),
        format!(
            "quadrantChart\n  y-axis Low --> a{}\n  A: [0.5, 0.5]\n",
            "!".repeat(180)
        ),
        format!(
            "quadrantChart\n  y-axis {} --> {}\n  A: [0.5, 0.5]\n",
            "（".repeat(80),
            "(".repeat(80)
        ),
    ];

    let engine = DiagramEngine::new().expect("initialize system font engine");
    for (idx, source) in cases.iter().enumerate() {
        let Diagram::Quadrant(diagram) = parse_diagram(source).unwrap() else {
            panic!("expected quadrant chart");
        };
        for theme in [Theme::Light, Theme::Dark] {
            for width in [120.0, 240.0, 480.0, 700.0] {
                let options = LayoutOptions {
                    width,
                    theme,
                    ..LayoutOptions::default()
                };
                let det_scene = layout_quadrant(&diagram, &options, &mut DeterministicMetrics)
                    .expect("deterministic quadrant layout");
                assert_all_rects_finite_non_negative(
                    &det_scene,
                    &format!("quadrant case={idx} det w={width} {theme:?}"),
                );
                let sys_scene = engine
                    .render_block(source, true, 1, width, theme, &[])
                    .expect("engine quadrant render");
                assert_all_rects_finite_non_negative(
                    &sys_scene,
                    &format!("quadrant case={idx} sys w={width} {theme:?}"),
                );
            }
        }
    }
}

#[test]
fn flowchart_degenerate_and_dense_dasharray_is_fast_and_bounded() {
    let tiny_48b = "flowchart LR\n  A[Node]\n  style A stroke-dasharray:0.00101 0\n";
    let five_hundred_zeros = format!(
        "flowchart LR\n  A[Node]\n  style A stroke-dasharray:0.00101{}\n",
        " 0".repeat(500)
    );
    let subgraph_tiny = concat!(
        "flowchart LR\n",
        "  classDef d stroke-dasharray:0.00101 0\n",
        "  subgraph G[Big Group]\n",
        "    A[One]:::d --> B[Two]:::d --> C[Three]:::d\n",
        "  end\n",
        "  style G stroke-dasharray:0.00101 0\n",
    );
    let dense_valid = concat!(
        "flowchart LR\n",
        "  subgraph G[Wide Container With Many Nodes]\n",
        "    N1 --> N2 --> N3 --> N4 --> N5 --> N6 --> N7 --> N8\n",
        "  end\n",
        "  style G stroke-dasharray:1 1\n",
    );

    for (name, source, max_primitives) in [
        ("tiny_48b", tiny_48b, 200usize),
        ("five_hundred_zeros", five_hundred_zeros.as_str(), 200usize),
        ("subgraph_tiny", subgraph_tiny, 400usize),
        ("dense_valid", dense_valid, 2500usize),
    ] {
        let started = Instant::now();
        let Diagram::Graph(graph) = parse_diagram(source).expect("parse flowchart") else {
            panic!("expected flowchart");
        };
        let result = layout_graph(
            &graph,
            &LayoutOptions {
                width: 760.0,
                theme: Theme::Light,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .expect("layout flowchart");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "{name} took too long: {elapsed:?}"
        );
        assert!(
            result.scene.primitives.len() <= max_primitives,
            "{name} emitted {} primitives (limit {max_primitives})",
            result.scene.primitives.len()
        );
        assert_all_rects_finite_non_negative(&result.scene, name);
    }

    // 即使绕过解析器直接构造畸形 stroke_dasharray，布局阶段也必须安全回退且有界。
    let Diagram::Graph(mut graph) = parse_diagram("flowchart LR\n  A[Node]\n").unwrap() else {
        panic!("expected flowchart");
    };
    let bad_style = anulus_diagram::Style {
        stroke_dasharray: Some(vec![0.00101, 0.0]),
        ..Default::default()
    };
    graph.inline_styles.insert("A".into(), bad_style);
    let started = Instant::now();
    let result =
        layout_graph(&graph, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
    assert!(started.elapsed() < Duration::from_millis(200));
    assert!(result.scene.primitives.len() < 100);
}

#[test]
fn diagram_engine_survives_deleted_font_file_and_pua_without_poisoning_lock() {
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    let Some(source_font) = candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
    else {
        return;
    };

    struct TempFileGuard(PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    let ext = source_font
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("ttf");
    let temp_path = std::env::temp_dir().join(format!(
        "diagram-font-fallback-{}.{ext}",
        std::process::id()
    ));
    let _guard = TempFileGuard(temp_path.clone());
    std::fs::copy(&source_font, &temp_path).expect("copy test font");

    let engine = DiagramEngine::with_font_paths(std::slice::from_ref(&temp_path))
        .expect("init engine with copied font");
    // 初始化后立即删除原磁盘字体，验证引擎后续渲染生僻/PUA字符时既不 Panic 也不毒化内部锁。
    std::fs::remove_file(&temp_path).expect("remove copied font");

    let first = engine
        .render_block(
            "flowchart LR\n  A[Hello \u{E000} \u{F8FF}] --> B[Next]\n",
            true,
            1,
            480.0,
            Theme::Light,
            &[],
        )
        .expect("first render after font deletion should succeed");
    assert_all_rects_finite_non_negative(&first, "deleted font first render");

    let second = engine
        .render_block(
            "quadrantChart\n  A: [0.5, 0.5]\n",
            true,
            1,
            480.0,
            Theme::Dark,
            &[],
        )
        .expect("second render proves DiagramEngine lock is not poisoned");
    assert_all_rects_finite_non_negative(&second, "deleted font second render");
}

#[test]
fn retain_horizontal_bands_critical_width_sweeps_do_not_panic() {
    let Diagram::Graph(graph) =
        parse_diagram("flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]\n").unwrap()
    else {
        panic!("expected flowchart");
    };
    let initial = layout_graph(
        &graph,
        &LayoutOptions {
            width: 760.0,
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    let row_total: f64 = initial
        .previous
        .nodes
        .iter()
        .map(|anchor| anchor.rect.width)
        .sum::<f64>()
        + 32.0 * (initial.previous.nodes.len() - 1) as f64;
    let critical = row_total + 48.0;

    for delta in [-1e-6, -1e-12, -1e-14, 0.0, 1e-14, 1e-12, 1e-6, 1.0] {
        let width = (critical + delta).max(120.0);
        let relaid = layout_graph(
            &graph,
            &LayoutOptions {
                width,
                previous: Some(initial.previous.clone()),
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .expect("critical width relayout should not panic");
        assert_all_rects_finite_non_negative(&relaid.scene, &format!("retain width={width}"));
    }
}

#[test]
fn xychart_horizontal_lays_out_categories_along_y_and_values_along_x() {
    let basic = "xychart-beta horizontal\n  x-axis [A, B]\n  bar [1, 2]\n";
    let Diagram::XyChart(xy) = parse_diagram(basic).unwrap() else {
        panic!("expected xy chart");
    };
    assert_eq!(xy.orientation, XyOrientation::Horizontal);

    let scene = layout_xy_chart(
        &xy,
        &LayoutOptions {
            width: 640.0,
            theme: Theme::Light,
            ..LayoutOptions::default()
        },
        &mut DeterministicMetrics,
    )
    .unwrap();
    assert_all_rects_finite_non_negative(&scene, "xychart horizontal basic");
    assert!(!scene.metrics.horizontal_overflow);
    assert_eq!(scene.metrics.node_overlaps, 0);

    let bar_a = scene
        .hit_regions
        .iter()
        .find(|hit| hit.node_id == "xy-bar-0-0")
        .expect("bar A");
    let bar_b = scene
        .hit_regions
        .iter()
        .find(|hit| hit.node_id == "xy-bar-0-1")
        .expect("bar B");
    // 类别沿纵轴自上而下排布，柱高（厚度）一致，柱宽随数值沿横轴递增。
    assert!(
        bar_a.rect.y < bar_b.rect.y,
        "expected A above B: A={:?}, B={:?}",
        bar_a.rect,
        bar_b.rect
    );
    assert!(
        (bar_a.rect.height - bar_b.rect.height).abs() < 1e-6,
        "expected equal bar heights: A={:?}, B={:?}",
        bar_a.rect,
        bar_b.rect
    );
    assert!(
        (bar_a.rect.x - bar_b.rect.x).abs() < 1e-6,
        "expected aligned baseline X: A={:?}, B={:?}",
        bar_a.rect,
        bar_b.rect
    );
    assert!(
        bar_b.rect.width > bar_a.rect.width * 1.5,
        "expected B bar wider than A bar: A={:?}, B={:?}",
        bar_a.rect,
        bar_b.rect
    );

    // 复杂横向图（标题 + 负值柱 + 分组柱 + 折线叠加 + 全宽度/双主题）
    let complex = concat!(
        "xychart-beta horizontal\n",
        "  title \"横向指标对比\"\n",
        "  x-axis \"维度\" [延迟, 吞吐, 内存, 成本]\n",
        "  y-axis \"分值\" -20 --> 60\n",
        "  bar \"基线\" [-10, 15, 35, 50]\n",
        "  bar \"优化\" [5, 25, 45, 55]\n",
        "  line \"目标\" [0, 20, 40, 50]\n",
    );
    let Diagram::XyChart(complex_xy) = parse_diagram(complex).unwrap() else {
        panic!("expected xy chart");
    };
    for theme in [Theme::Light, Theme::Dark] {
        for width in [120.0, 480.0, 760.0, 1100.0] {
            let scene = layout_xy_chart(
                &complex_xy,
                &LayoutOptions {
                    width,
                    theme,
                    ..LayoutOptions::default()
                },
                &mut DeterministicMetrics,
            )
            .unwrap();
            assert_eq!(scene.hit_regions.len(), 12);
            assert!(!scene.metrics.horizontal_overflow);
            assert_eq!(scene.metrics.node_overlaps, 0);
            assert_all_rects_finite_non_negative(
                &scene,
                &format!("xychart horizontal complex w={width} {theme:?}"),
            );
            // 校验折线沿纵轴递增且数值严格沿横轴递增（0 < 20 < 40 < 50）
            let line_pts = scene
                .primitives
                .iter()
                .find_map(|p| match p {
                    Primitive::GraphPath { points, .. } => Some(points),
                    _ => None,
                })
                .expect("horizontal line path");
            assert_eq!(line_pts.len(), 4);
            assert!(line_pts.windows(2).all(|pair| pair[0].y < pair[1].y));
            assert!(line_pts.windows(2).all(|pair| pair[0].x < pair[1].x));
            // 校验所有文字图元零互相重叠
            let text_boxes: Vec<(Rect, &str)> = scene
                .primitives
                .iter()
                .filter_map(|p| match p {
                    Primitive::Text(span) if span.width > 0.0 => {
                        let top = span.baseline.y - span.font_size * 0.80;
                        let bottom = span.baseline.y + span.font_size * 0.22;
                        Some((
                            Rect {
                                x: span.baseline.x,
                                y: top,
                                width: span.width,
                                height: (bottom - top).max(1.0),
                            },
                            span.text.as_str(),
                        ))
                    }
                    _ => None,
                })
                .collect();
            for i in 0..text_boxes.len() {
                for j in (i + 1)..text_boxes.len() {
                    let (a, ta) = text_boxes[i];
                    let (b, tb) = text_boxes[j];
                    let ix = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
                    let iy = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
                    assert!(
                        !(ix > 0.5 && iy > 0.5),
                        "horizontal xychart w={width} {theme:?}: overlapping text {ta:?} ({a:?}) and {tb:?} ({b:?})"
                    );
                }
            }
        }
    }
}

#[test]
fn xychart_small_decimal_ticks_and_labels_are_distinct_and_nonzero() {
    for header in ["xychart-beta", "xychart-beta horizontal"] {
        let source = format!("{header}\n  y-axis 0 --> 0.004\n  line [0.001, 0.003]\n");
        let Diagram::XyChart(xy) = parse_diagram(&source).unwrap() else {
            panic!("expected xy chart");
        };
        let scene = layout_xy_chart(
            &xy,
            &LayoutOptions {
                width: 640.0,
                theme: Theme::Light,
                ..LayoutOptions::default()
            },
            &mut DeterministicMetrics,
        )
        .unwrap();
        assert_all_rects_finite_non_negative(&scene, header);

        let tick_texts: HashSet<&str> = scene
            .primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::Text(span) if (span.font_size - 11.4).abs() < 0.01 => {
                    Some(span.text.as_str())
                }
                _ => None,
            })
            .collect();
        for expected in ["0", "0.001", "0.002", "0.003", "0.004"] {
            assert!(
                tick_texts.contains(expected),
                "{header}: missing tick {expected:?} in {tick_texts:?}"
            );
        }

        let line0 = scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == "xy-line-0-0")
            .expect("line point 0");
        let line1 = scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == "xy-line-0-1")
            .expect("line point 1");
        assert_ne!(line0.label, line1.label);
        assert_eq!(line0.label, "Line: 0.001");
        assert_eq!(line1.label, "Line: 0.003");
        assert!(!line0.label.ends_with(": 0"));
        assert!(!line1.label.ends_with(": 0"));
    }

    // 极小科学计数法量级与高基准微步长量级同样清晰区分。
    let tiny = "xychart-beta\n  y-axis 0 --> 0.00004\n  line [0.00001, 0.00003]\n";
    let Diagram::XyChart(tiny_xy) = parse_diagram(tiny).unwrap() else {
        panic!("expected xy chart");
    };
    let tiny_scene = layout_xy_chart(
        &tiny_xy,
        &LayoutOptions::default(),
        &mut DeterministicMetrics,
    )
    .unwrap();
    let tiny_labels: Vec<&str> = tiny_scene
        .hit_regions
        .iter()
        .map(|hit| hit.label.as_str())
        .collect();
    assert_eq!(tiny_labels, vec!["Line: 1e-5", "Line: 3e-5"]);

    let offset = "xychart-beta\n  y-axis 100 --> 100.0004\n  bar [100.0001, 100.0003]\n";
    let Diagram::XyChart(offset_xy) = parse_diagram(offset).unwrap() else {
        panic!("expected xy chart");
    };
    let offset_scene = layout_xy_chart(
        &offset_xy,
        &LayoutOptions::default(),
        &mut DeterministicMetrics,
    )
    .unwrap();
    let offset_labels: Vec<&str> = offset_scene
        .hit_regions
        .iter()
        .map(|hit| hit.label.as_str())
        .collect();
    assert_eq!(offset_labels, vec!["Bar: 100.0001", "Bar: 100.0003"]);
}

#[test]
fn gantt_weekend_friday_and_saturday_apply_to_working_days_and_chains() {
    let day = |start_min: i64| start_min.div_euclid(24 * 60);

    // 2026-12-18 为周五；weekend friday + excludes weekends 排除周五(18)与周六(19)，
    // 首个工作日为周日(20)，1d 不含结束日算法结束于周一(21)，后续任务 b 在周一(21)开始、周二(22)结束。
    let friday_first = concat!(
        "gantt\n",
        "  weekend friday\n",
        "  excludes weekends\n",
        "  Task :a, 2026-12-18, 1d\n",
        "  Next :b, after a, 1d\n",
    );
    let excludes_first = concat!(
        "gantt\n",
        "  excludes weekends\n",
        "  weekend friday\n",
        "  Task :a, 2026-12-18, 1d\n",
        "  Next :b, after a, 1d\n",
    );

    let Diagram::Gantt(g1) = parse_diagram(friday_first).unwrap() else {
        panic!("expected gantt");
    };
    let Diagram::Gantt(g2) = parse_diagram(excludes_first).unwrap() else {
        panic!("expected gantt");
    };
    assert_eq!(g1.tasks[0].start_minute, g2.tasks[0].start_minute);
    assert_eq!(g1.tasks[0].end_minute, g2.tasks[0].end_minute);
    assert_eq!(g1.tasks[1].start_minute, g2.tasks[1].start_minute);
    assert_eq!(g1.tasks[1].end_minute, g2.tasks[1].end_minute);

    // 18 -> 21 跨度 3 天（跳过周五 18、周六 19，计周日 20 为 1 个工作日）
    assert_eq!(
        day(g1.tasks[0].end_minute) - day(g1.tasks[0].start_minute),
        3
    );
    // 依赖任务从周一 21 开始，计周一 21 为 1 个工作日，结束于周二 22
    assert_eq!(g1.tasks[1].start_minute, g1.tasks[0].end_minute);
    assert_eq!(
        day(g1.tasks[1].end_minute) - day(g1.tasks[1].start_minute),
        1
    );

    // 显式 weekend saturday（排除周六 19 与周日 20）：周五 18 计为工作日，结束于周六 19；
    // 后续任务 b 跳过周六 19 与周日 20，计周一 21，结束于周二 22（跨度 3 天）。
    let saturday = concat!(
        "gantt\n",
        "  weekend saturday\n",
        "  excludes weekends\n",
        "  Task :a, 2026-12-18, 1d\n",
        "  Next :b, after a, 1d\n",
    );
    let Diagram::Gantt(g_sat) = parse_diagram(saturday).unwrap() else {
        panic!("expected gantt");
    };
    assert_eq!(
        day(g_sat.tasks[0].end_minute) - day(g_sat.tasks[0].start_minute),
        1
    );
    assert_eq!(g_sat.tasks[1].start_minute, g_sat.tasks[0].end_minute);
    assert_eq!(
        day(g_sat.tasks[1].end_minute) - day(g_sat.tasks[1].start_minute),
        3
    );

    // 渲染同样保持场景几何有效。
    let scene = layout_gantt(&g1, &LayoutOptions::default(), &mut DeterministicMetrics).unwrap();
    assert_all_rects_finite_non_negative(&scene, "gantt weekend friday");

    // 非法 weekend 值返回带定位的语法错误。
    assert!(matches!(
        parse_diagram("gantt\n  weekend wednesday\n  Task :a, 2026-12-18, 1d\n"),
        Err(DiagramError::Syntax { kind, .. }) if kind == "invalid_gantt_weekend"
    ));
}
