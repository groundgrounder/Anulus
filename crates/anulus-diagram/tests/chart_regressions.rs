use anulus_diagram::{
    DeterministicMetrics, Diagram, DiagramError, EdgeLine, LayoutOptions, Point, Primitive, Rect,
    Scene, Shape, Theme, layout_gantt, layout_git_graph, layout_journey, layout_pie,
    layout_quadrant, layout_timeline, layout_xy_chart, parse_diagram, parse_diagram_at,
    shape_outline,
};
use std::fmt::Write;
use std::time::{Duration, Instant};

const GANTT: &str = "gantt
title 中文 schedules
tickInterval 999999999999999999d
section A long section title wrapping over several lines
Alpha task: a, 2026-01-01, 2d
Beta release: milestone, after a, 0d
";
const GIT: &str = r#"gitGraph BT:
commit id: "initial"
branch a-very-long-branch-name
commit id: "first" tag: "release candidate"
branch another-long-branch
commit id: "second"
cherry-pick id: "second"
checkout main
merge another-long-branch
"#;
const XY: &str = r#"xychart-beta
title "Quarterly 季度 comparison"
x-axis "Dates" [First category, Second category, Third category]
y-axis "Value" -1e19 --> 1e19
bar "Long first series name" [0, -1e19, 1e19]
bar [1, 2, 3]
bar [0, 1, 0]
bar [3, 2, 1]
line [0, 2, 1]
"#;
const JOURNEY: &str = "journey
title Mixed 文本 journey
section Preparation and discussion
Standup 10:30: 5
Check-in: 0.5: SomeoneWithAVeryLongActorName, Bob
Finishing: 1: Bob
";
const PIE: &str = r#"pie showData
title 比例 percentages
"Long legend label 示例" : 1e20
"Another long legend label" : 2e20
"#;
const QUADRANT: &str = "quadrantChart
title Narrow 中文 quadrant
x-axis Very low --> Very high
y-axis Very slow --> Very fast
quadrant-1 First quadrant
quadrant-2 Second quadrant
quadrant-3 Third quadrant
quadrant-4 Fourth quadrant
Long point label here: [0, 1] radius: 8, color: rgb(10, 20, 30)
Other point: [1, 0]
";
const TIMELINE: &str = "timeline
title Time 时间
section A long period heading for the year
2026 release cycle : First event with long text : Second event
2027 : Follow up
";

fn render(diagram: &Diagram, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let fonts = &mut DeterministicMetrics;
    match diagram {
        Diagram::Gantt(g) => layout_gantt(g, &options, fonts),
        Diagram::GitGraph(g) => layout_git_graph(g, &options, fonts),
        Diagram::Journey(g) => layout_journey(g, &options, fonts),
        Diagram::Pie(g) => layout_pie(g, &options, fonts),
        Diagram::Quadrant(g) => layout_quadrant(g, &options, fonts),
        Diagram::Timeline(g) => layout_timeline(g, &options, fonts),
        Diagram::XyChart(g) => layout_xy_chart(g, &options, fonts),
        _ => panic!("expected a chart"),
    }
    .unwrap()
}

#[test]
fn seven_chart_types_keep_primitives_and_hits_within_canvas_at_all_widths() {
    for source in [GANTT, GIT, XY, JOURNEY, PIE, QUADRANT, TIMELINE] {
        let diagram = parse_diagram(source).unwrap();
        for theme in [Theme::Light, Theme::Dark] {
            for width in [120.0, 160.0, 240.0, 360.0, 480.0, 760.0, 1100.0] {
                let scene = render(&diagram, width, theme);
                assert_eq!(scene.width, width);
                let check = |x: f64, w: f64| {
                    assert!(
                        x >= -1e-8 && w >= 0.0 && x + w <= width + 1e-8,
                        "{} at {width}px: x={x} w={w}",
                        scene.metrics.diagram_kind
                    );
                };
                let check_rect = |rect: Rect| check(rect.x, rect.width);
                let check_points = |points: &[Point]| {
                    for point in points {
                        check(point.x, 0.0);
                        assert!(point.y.is_finite());
                    }
                };
                for primitive in &scene.primitives {
                    match primitive {
                        Primitive::RoundedRect { rect, .. }
                        | Primitive::LabelBackground { rect, .. } => check_rect(*rect),
                        Primitive::Line { from, to, .. } => check_points(&[*from, *to]),
                        Primitive::GraphPath { points, .. } => check_points(points),
                        Primitive::GraphShape {
                            rect,
                            outline,
                            details,
                            ..
                        } => {
                            check_rect(*rect);
                            check_points(outline);
                            for detail in details {
                                check_points(detail);
                            }
                        }
                        Primitive::Text(span) => check(span.baseline.x, span.width),
                    }
                }
                for hit in &scene.hit_regions {
                    check_rect(hit.rect);
                }
                assert!(!scene.metrics.horizontal_overflow);
            }
        }
    }
}

#[test]
fn gantt_invalid_times_return_located_syntax_errors() {
    for (format, fields) in [
        ("YYYY-MM-DD", "2026-03-01, 3天"),
        ("YYYY-MM-DD", "中文"),
        ("YYYY-MM-DD", "2026-03-01, 1e30w"),
        ("YYYY-MM-DD", "2026-03-01, 1e20d"),
        ("YYYY-MM-DD", "2026-03-01, 1e20m"),
        ("YYYY-MM-DD", "0000-03-01, 1d"),
        ("MM-DD-YYYY", "01-01-9999999999999999, 1d"),
        ("DD-MM-YYYY", "01-01-9999999999999999, 1d"),
    ] {
        let source = format!("gantt\ndateFormat {format}\n  任务A : {fields}\n");
        let Err(DiagramError::Syntax { range, .. }) = parse_diagram(&source) else {
            panic!("expected syntax error for {format}: {fields}");
        };
        assert_eq!(&source[range], format!("任务A : {fields}"));
    }

    let invalid_tick = parse_diagram(GANTT).unwrap();
    let ordinary = parse_diagram(&GANTT.replace("tickInterval 999999999999999999d\n", "")).unwrap();
    assert_eq!(
        render(&invalid_tick, 480.0, Theme::Light).to_svg(),
        render(&ordinary, 480.0, Theme::Light).to_svg(),
    );
}

#[test]
fn gantt_resolves_forward_dependency_chain_and_reserves_wrapped_header_height() {
    let mut source = String::from("gantt\n");
    for index in (1..2000).rev() {
        writeln!(source, "Task {index}: t{index}, after t{}, 1d", index - 1).unwrap();
    }
    source.push_str("First: t0, 2026-01-01, 1d\n");
    let Diagram::Gantt(chart) = parse_diagram(&source).unwrap() else {
        panic!()
    };
    assert_eq!(chart.tasks.len(), 2000);
    assert_eq!(
        chart.tasks[0].end_minute - chart.tasks[1999].start_minute,
        2000 * 1440
    );
    assert!(matches!(
        parse_diagram("gantt\nA : a, after b, 1d\nB : b, after a, 1d"),
        Err(DiagramError::Syntax { kind, .. }) if kind == "cyclic_gantt_dependency"
    ));
    let scene = render(&parse_diagram(GANTT).unwrap(), 120.0, Theme::Light);
    let task = scene
        .hit_regions
        .iter()
        .find(|hit| hit.node_id == "a")
        .unwrap();
    let section_bottom = scene
        .primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(span) if span.font_size == 12.8 => {
                Some(span.baseline.y + span.font_size * 0.22)
            }
            _ => None,
        })
        .fold(0.0, f64::max);
    assert!(section_bottom > 100.0 && section_bottom < task.rect.y);
}

#[test]
fn xy_rejects_extreme_values_and_formats_large_finite_values() {
    for body in [
        "bar [-1e308, 1e308]",
        "y-axis -1e308 --> 1e308\nbar [0, 1e308]",
        "x-axis -1e308 --> 1e308\nbar [1, 2]",
    ] {
        let source = format!("xychart-beta\n{body}");
        assert!(
            matches!(parse_diagram(&source), Err(DiagramError::Syntax { range, .. }) if range.start == 13)
        );
    }
    for source in [
        XY,
        PIE,
        "xychart-beta\nx-axis -1e150 --> 1e150\nbar [-1e150, 1e150]",
    ] {
        let scene = render(&parse_diagram(source).unwrap(), 760.0, Theme::Light);
        let svg = scene.to_svg();
        assert!(
            !svg.contains("NaN") && !svg.contains("inf") && !svg.contains("9223372036854775807")
        );
        assert!(svg.contains(".00e"));
    }
}

#[test]
fn git_commit_ids_are_unique_across_commit_merge_and_cherry_pick() {
    let setup = "gitGraph\ncommit id: \"c1\"\ncommit id: \"m2\"\ncommit id: \"cp-c1-4\"\ncommit\nbranch side\ncheckout main\nmerge side\ncherry-pick id: \"c1\"\n";
    let Diagram::GitGraph(diagram) = parse_diagram(setup).unwrap() else {
        panic!()
    };
    assert_eq!(
        diagram
            .commits
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["c1", "m2", "cp-c1-4", "c2", "m3", "cp-c1-5"]
    );
    for duplicate in [
        "commit id: \"c2\"",
        "merge side id: \"c1\"",
        "commit id: \"cp-c1-5\"",
    ] {
        let source = format!("{setup}{duplicate}");
        assert!(matches!(parse_diagram(&source),
            Err(DiagramError::Syntax { range, kind }) if kind == "duplicate_commit_id" && &source[range.clone()] == duplicate
        ));
    }
    let scene = render(&Diagram::GitGraph(diagram), 360.0, Theme::Light);
    for hit in scene
        .hit_regions
        .iter()
        .filter(|hit| hit.node_id.starts_with("commit-"))
    {
        let line = &setup[hit.source_range.clone()];
        let commit = line.split_whitespace().next().unwrap();
        assert!(matches!(commit, "commit" | "merge" | "cherry-pick"));
    }
}

#[test]
fn git_bottom_to_top_cherry_pick_does_not_double_back() {
    let scene = render(&parse_diagram(GIT).unwrap(), 120.0, Theme::Light);
    let points = scene
        .primitives
        .iter()
        .find_map(|primitive| match primitive {
            Primitive::GraphPath {
                points,
                line: EdgeLine::Dotted,
                ..
            } => Some(points),
            _ => None,
        })
        .unwrap();
    assert!(points.windows(2).all(|p| p[0].y >= p[1].y));
}

#[test]
fn journey_clamps_score_bar_corners_and_uses_the_document_range_for_curves() {
    let diagram = parse_diagram_at(JOURNEY, "前言\n\n".len()).unwrap();
    let Diagram::Journey(ref journey) = diagram else {
        panic!()
    };
    assert_eq!(journey.sections[0].tasks[0].name, "Standup 10:30");
    assert_eq!(journey.sections[0].tasks[0].score, 5.0);
    for width in [120.0, 760.0, 1100.0] {
        let scene = render(&diagram, width, Theme::Light);
        for primitive in &scene.primitives {
            if let Primitive::RoundedRect { rect, radius, .. } = primitive
                && (rect.height == 5.5 || rect.height == 6.0)
            {
                assert!(*radius <= rect.width.min(rect.height) / 2.0);
            }
        }
        if width == 1100.0 {
            assert!(scene.primitives.iter().any(|primitive| matches!(primitive,
                Primitive::GraphPath { source_range, .. } if source_range == &journey.source_range && source_range.start > 0
            )));
        }
    }
    for shape in [Shape::Rectangle, Shape::Rounded] {
        let rect = Rect {
            x: 20.0,
            y: 2.0,
            width: 3.0,
            height: 30.0,
        };
        assert!(shape_outline(shape, rect).iter().all(|&p| rect.contains(p)));
    }
}

#[test]
fn quadrant_parses_rgb_and_places_one_hundred_coincident_points() {
    let Diagram::Quadrant(chart) = parse_diagram(QUADRANT).unwrap() else {
        panic!()
    };
    assert_eq!(chart.points[0].color.as_deref(), Some("rgb(10, 20, 30)"));
    let mut source = String::from("quadrantChart\n");
    for i in 0..100 {
        writeln!(source, "Point {i}: [0.5, 0.5]").unwrap();
    }
    let diagram = parse_diagram(&source).unwrap();
    let started = Instant::now();
    let scene = render(&diagram, 760.0, Theme::Light);
    let elapsed = started.elapsed();
    assert_eq!(scene.hit_regions.len(), 100);
    assert!(!scene.metrics.horizontal_overflow);
    assert!(
        elapsed < Duration::from_millis(500),
        "dense quadrant took {elapsed:?}"
    );
    eprintln!("100 coincident points: {elapsed:?}");
}

#[test]
fn gantt_working_days_skip_holidays_and_whole_excluded_weeks_fail_cleanly() {
    let Diagram::Gantt(chart) = parse_diagram(
        "gantt\nexcludes weekends, 2026-01-05\nStart: a, 2026-01-02, 2d\nFollow-up: after a, 0d",
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        chart.tasks[0].end_minute - chart.tasks[0].start_minute,
        5 * 1440
    );
    assert_eq!(chart.tasks[1].start_minute, chart.tasks[0].end_minute);
    let all_excluded =
        "gantt\nexcludes monday tuesday wednesday thursday friday weekends\nItem: 2026-01-02, 1d";
    assert!(
        matches!(parse_diagram(all_excluded), Err(DiagramError::Syntax { range, .. }) if &all_excluded[range.clone()] == "Item: 2026-01-02, 1d")
    );
}

#[test]
fn xy_many_narrow_bars_share_the_center_of_their_slot() {
    let source = format!("xychart-beta\n{}", "bar [1, 2]\n".repeat(20));
    let scene = render(&parse_diagram(&source).unwrap(), 120.0, Theme::Light);
    let (left, right) = scene
        .primitives
        .iter()
        .find_map(|p| match p {
            Primitive::Line { from, to, .. } if from.y == to.y && to.x - from.x > 10.0 => {
                Some((from.x, to.x))
            }
            _ => None,
        })
        .unwrap();
    let mut bars: Vec<_> = scene
        .hit_regions
        .iter()
        .filter(|hit| hit.node_id.ends_with("-0"))
        .map(|hit| hit.rect)
        .collect();
    bars.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(bars.len(), 20);
    let group_start = bars[0].x;
    let last = bars.last().unwrap();
    let group_center = (group_start + last.x + last.width) / 2.0;
    assert!((group_center - (left + (right - left) / 4.0)).abs() < 1e-8);
    assert!(bars.windows(2).all(|pair| !pair[0].intersects(pair[1])));
}
