//! 多带折行 LR 子图与流程图冗余弯折消除专项回归测试。

use anulus_diagram::{
    DeterministicMetrics, Diagram, FontMetrics, LayoutOptions, Point, Primitive, Rect, Scene,
    SystemFonts, Theme, layout_graph, parse_diagram,
};
use std::collections::HashMap;
use std::time::Instant;

const MULTI_ROW_ROADMAP: &str =
    include_str!("fixtures/flowchart/subgraph-lr-multi-row-roadmap.mmd");
const TD_LR_ROADMAP: &str = include_str!("fixtures/flowchart/td-lr-roadmap.mmd");
const ISSUE1_PIPELINE: &str = include_str!("fixtures/flowchart/issue1-complex-pipeline.mmd");

fn parse_flowchart(source: &str) -> anulus_diagram::Graph {
    match parse_diagram(source).unwrap() {
        Diagram::Graph(graph) => graph,
        other => panic!("expected flowchart graph, got {other:?}"),
    }
}

fn segment_intersects_rect(a: Point, b: Point, r: Rect) -> bool {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, a.x - r.x),
        (dx, r.x + r.width - a.x),
        (-dy, a.y - r.y),
        (dy, r.y + r.height - a.y),
    ] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return false;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    t0 <= t1
}

fn rect_distance(a: Rect, b: Rect) -> f64 {
    let dx = (a.x - (b.x + b.width)).max(b.x - (a.x + a.width)).max(0.0);
    let dy = (a.y - (b.y + b.height))
        .max(b.y - (a.y + a.height))
        .max(0.0);
    dx.hypot(dy)
}

fn orient(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn segments_properly_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    if a.x.max(b.x) < c.x.min(d.x)
        || c.x.max(d.x) < a.x.min(b.x)
        || a.y.max(b.y) < c.y.min(d.y)
        || c.y.max(d.y) < a.y.min(b.y)
    {
        return false;
    }
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    o1 * o2 < -1e-6 && o3 * o4 < -1e-6
}

fn count_path_crossings(paths: &[Vec<Point>]) -> usize {
    let mut total = 0usize;
    for i in 0..paths.len() {
        for j in (i + 1)..paths.len() {
            let mut hit = false;
            for sa in paths[i].windows(2) {
                for sb in paths[j].windows(2) {
                    if segments_properly_cross(sa[0], sa[1], sb[0], sb[1]) {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    break;
                }
            }
            if hit {
                total += 1;
            }
        }
    }
    total
}

fn arc_len(pts: &[Point]) -> f64 {
    pts.windows(2)
        .map(|p| (p[1].x - p[0].x).hypot(p[1].y - p[0].y))
        .sum()
}

fn max_turn_deg(pts: &[Point]) -> f64 {
    pts.windows(3)
        .filter_map(|t| {
            let (ax, ay) = (t[1].x - t[0].x, t[1].y - t[0].y);
            let (bx, by) = (t[2].x - t[1].x, t[2].y - t[1].y);
            let la = ax.hypot(ay);
            let lb = bx.hypot(by);
            if la < 1e-6 || lb < 1e-6 {
                return None;
            }
            Some(
                ((ax * bx + ay * by) / (la * lb))
                    .clamp(-1.0, 1.0)
                    .acos()
                    .to_degrees(),
            )
        })
        .fold(0.0_f64, f64::max)
}

fn find_edge_path(scene: &Scene, from: Rect, to: Rect) -> (&[Point], f64) {
    let on_border = |pt: Point, r: Rect| -> f64 {
        let dx = if pt.x < r.x {
            r.x - pt.x
        } else if pt.x > r.x + r.width {
            pt.x - (r.x + r.width)
        } else {
            0.0
        };
        let dy = if pt.y < r.y {
            r.y - pt.y
        } else if pt.y > r.y + r.height {
            pt.y - (r.y + r.height)
        } else {
            0.0
        };
        if dx == 0.0 && dy == 0.0 {
            (pt.x - r.x)
                .min((r.x + r.width) - pt.x)
                .min(pt.y - r.y)
                .min((r.y + r.height) - pt.y)
        } else {
            dx.hypot(dy)
        }
    };
    let mut best: Option<(f64, &[Point], f64)> = None;
    for prim in &scene.primitives {
        if let Primitive::GraphPath {
            points,
            corner_radius,
            ..
        } = prim
            && points.len() >= 2
        {
            let d = on_border(points[0], from) + on_border(*points.last().unwrap(), to);
            if best.is_none_or(|(old_d, _, _)| d < old_d) {
                best = Some((d, points.as_slice(), *corner_radius));
            }
        }
    }
    let (d, pts, radius) = best.expect("edge path not found");
    assert!(
        d <= 2.5,
        "matched edge endpoints too far from rects: {d:.2}"
    );
    (pts, radius)
}

fn font_backends() -> Vec<(&'static str, Box<dyn FontMetrics>)> {
    let mut backends: Vec<(&'static str, Box<dyn FontMetrics>)> =
        vec![("deterministic", Box::new(DeterministicMetrics))];
    if let Ok(system) = SystemFonts::new() {
        backends.push(("system", Box::new(system)));
    }
    backends
}

#[test]
fn multi_row_roadmap_eliminates_fanout_detours_jogs_and_misaligned_head() {
    let graph = parse_flowchart(MULTI_ROW_ROADMAP);
    let widths = [700.0, 820.0, 960.0];
    let themes = [Theme::Light, Theme::Dark];
    let mut fonts = font_backends();

    for (font_name, font) in &mut fonts {
        for width in widths {
            for theme in themes {
                let opts = LayoutOptions {
                    width,
                    theme,
                    ..LayoutOptions::default()
                };
                let result = layout_graph(&graph, &opts, font.as_mut()).unwrap();
                let scene = &result.scene;
                assert_eq!(result.metrics.node_overlaps, 0);
                assert!(!result.metrics.horizontal_overflow);

                let mut by_prefix = HashMap::<&str, Rect>::new();
                for hit in &scene.hit_regions {
                    for prefix in [
                        "Phase 1: Core",
                        "Phase 2: Foundation",
                        "Phase 3A: Query API",
                        "Phase 3B: Streaming",
                        "Phase 3C: Audit Log",
                        "Phase 4A: Gateway",
                        "Phase 4B: Workers",
                        "Phase 5A: Routing",
                        "Phase 5B: Telemetry",
                        "Phase 6: Staging",
                        "Phase 7A: Rollout",
                        "Phase 7B: Migration",
                        "Phase 7C: Docs",
                        "Phase 8A: Verify",
                        "Phase 8B: Archive",
                        "Phase 9: Release",
                        "Platform Delivery Roadmap",
                    ] {
                        if hit.label.starts_with(prefix) {
                            by_prefix.insert(prefix, hit.rect);
                        }
                    }
                }
                let card = |k: &str| *by_prefix.get(k).unwrap_or_else(|| panic!("missing {k}"));
                let ctx = format!("{font_name}/{width}/{theme:?}");

                // 1) 首列 4 行卡 -> 次列 5 行单卡：垂直中心差 <= 0.5 px，退化为 2 点水平直线。
                let a0 = card("Phase 1: Core");
                let a1 = card("Phase 2: Foundation");
                let cy0 = a0.y + a0.height / 2.0;
                let cy1 = a1.y + a1.height / 2.0;
                assert!(
                    (cy0 - cy1).abs() <= 0.5,
                    "{ctx}: head single-successor misaligned: cy0={cy0:.2}, cy1={cy1:.2} (h0={}, h1={})",
                    a0.height,
                    a1.height
                );
                let (head_pts, head_r) = find_edge_path(scene, a0, a1);
                assert_eq!(head_r, 0.0, "{ctx}: head edge corner_radius != 0");
                assert_eq!(
                    head_pts.len(),
                    2,
                    "{ctx}: head edge should be 2-point horizontal line, got {} points",
                    head_pts.len()
                );
                assert!(
                    (head_pts[0].y - head_pts[1].y).abs() <= 0.5,
                    "{ctx}: head edge not horizontal: y0={}, y1={}",
                    head_pts[0].y,
                    head_pts[1].y
                );

                // 2) 同带 1→3 扇出：全部 3 条边严格在局部包络内，无绕卡大回环、无邻卡钩形反折。
                let src_right = a1.x + a1.width;
                for (dst_key, check_top) in [
                    ("Phase 3A: Query API", true),
                    ("Phase 3B: Streaming", false),
                    ("Phase 3C: Audit Log", false),
                ] {
                    let dst = card(dst_key);
                    let (pts, radius) = find_edge_path(scene, a1, dst);
                    assert_eq!(radius, 0.0, "{ctx}: fanout {dst_key} corner_radius != 0");
                    let min_y = a1.y.min(dst.y) - 6.0;
                    let max_y = (a1.y + a1.height).max(dst.y + dst.height) + 6.0;
                    for p in pts {
                        assert!(
                            p.x >= src_right - 0.5 && p.x <= dst.x + 0.5,
                            "{ctx}: fanout {dst_key} left local x envelope [{src_right:.1}, {:.1}]: ({:.1}, {:.1})",
                            dst.x,
                            p.x,
                            p.y
                        );
                        assert!(
                            p.y >= min_y && p.y <= max_y,
                            "{ctx}: fanout {dst_key} left local y envelope [{min_y:.1}, {max_y:.1}]: ({:.1}, {:.1})",
                            p.x,
                            p.y
                        );
                    }
                    if check_top {
                        for pair in pts.windows(2) {
                            assert!(
                                pair[1].x + 0.01 >= pair[0].x,
                                "{ctx}: top fanout edge hooks backward: {pair:?}"
                            );
                        }
                        let chord = (pts.last().unwrap().x - pts[0].x)
                            .hypot(pts.last().unwrap().y - pts[0].y);
                        let arc = arc_len(pts);
                        assert!(
                            arc <= chord * 1.35 + 0.5,
                            "{ctx}: top fanout arc too long: arc={arc:.2}, chord={chord:.2}"
                        );
                    }
                }

                // 3) 全部可见连线零直角折角、光滑转角 < 35°、零压容器标题栏、零越画布。
                let container = card("Platform Delivery Roadmap");
                let title_band = Rect {
                    x: container.x,
                    y: container.y,
                    width: container.width,
                    height: 28.0,
                };
                for (p_idx, prim) in scene.primitives.iter().enumerate() {
                    if let Primitive::GraphPath {
                        points,
                        corner_radius,
                        ..
                    } = prim
                        && points.len() >= 2
                    {
                        assert_eq!(
                            *corner_radius, 0.0,
                            "{ctx}: path {p_idx} has non-zero corner_radius"
                        );
                        assert!(
                            max_turn_deg(points) < 35.0,
                            "{ctx}: path {p_idx} max turn {:.1}deg >= 35",
                            max_turn_deg(points)
                        );
                        for p in points {
                            assert!(
                                p.x >= -0.5
                                    && p.x <= scene.width + 0.5
                                    && p.y >= -0.5
                                    && p.y <= scene.height + 0.5,
                                "{ctx}: path {p_idx} out of canvas: {p:?}"
                            );
                        }
                        assert!(
                            points
                                .windows(2)
                                .all(|pair| !segment_intersects_rect(pair[0], pair[1], title_band)),
                            "{ctx}: path {p_idx} crosses container title band"
                        );
                    }
                }
                // 逐条跨带边检查零穿非端点卡片。
                for (from_k, to_k) in [
                    ("Phase 3A: Query API", "Phase 4A: Gateway"),
                    ("Phase 3B: Streaming", "Phase 4B: Workers"),
                    ("Phase 3C: Audit Log", "Phase 4B: Workers"),
                    ("Phase 6: Staging", "Phase 7A: Rollout"),
                    ("Phase 5B: Telemetry", "Phase 7B: Migration"),
                    ("Phase 3C: Audit Log", "Phase 7C: Docs"),
                    ("Phase 3A: Query API", "Phase 7A: Rollout"),
                ] {
                    let from_r = card(from_k);
                    let to_r = card(to_k);
                    let (pts, _) = find_edge_path(scene, from_r, to_r);
                    for (k, &obs) in &by_prefix {
                        if *k == "Platform Delivery Roadmap" || *k == from_k || *k == to_k {
                            continue;
                        }
                        let shrunk = Rect {
                            x: obs.x + 1.0,
                            y: obs.y + 1.0,
                            width: (obs.width - 2.0).max(0.0),
                            height: (obs.height - 2.0).max(0.0),
                        };
                        assert!(
                            pts.windows(2)
                                .all(|pair| !segment_intersects_rect(pair[0], pair[1], shrunk)),
                            "{ctx}: cross-band edge {from_k}->{to_k} penetrated {k}"
                        );
                    }
                }
            }
        }
    }
}

/// 规模触发 `MAX_CELLS` 网格降档时，同带 1→3 扇出依然严守局部包络，不产生绕双卡大回环。
#[test]
fn large_lr_subgraph_fanout_stays_local_under_lane_downgrade() {
    let mut src = String::from("flowchart TD\n  subgraph sg[Large Pipeline]\n    direction LR\n");
    src.push_str(
        "    H0[Stage 0<br/>Line two info] --> H1[Stage 1<br/>Longer subtitle words here for extra card height]\n",
    );
    src.push_str(
        "    H1 --> T0[Top Branch]\n    H1 --> M0[Mid Branch]\n    H1 --> B0[Bot Branch]\n",
    );
    for i in 0..8 {
        src.push_str(&format!(
            "    N{i}_A[Step {i}A] --> N{i}_B[Step {i}B]\n    N{i}_B --> N{i}_C[Step {i}C]\n"
        ));
    }
    src.push_str("    T0 --> N0_A\n    M0 --> N1_A\n    B0 --> N2_A\n");
    src.push_str("    N0_C --> N3_A\n    N1_C --> N4_A\n    N2_C --> N5_A\n");
    src.push_str("    N3_C --> N6_A\n    N4_C --> N7_A\n    N5_C --> N7_A\n");
    src.push_str("  end\n");

    let graph = parse_flowchart(&src);
    let mut fonts = DeterministicMetrics;
    for width in [700.0, 820.0, 960.0] {
        let opts = LayoutOptions {
            width,
            theme: Theme::Light,
            ..LayoutOptions::default()
        };
        let result = layout_graph(&graph, &opts, &mut fonts).unwrap();
        let scene = &result.scene;
        let find_card = |prefix: &str| {
            scene
                .hit_regions
                .iter()
                .find(|h| h.label.starts_with(prefix))
                .unwrap()
                .rect
        };
        let h1 = find_card("Stage 1");
        let h1_right = h1.x + h1.width;
        for target in ["Top Branch", "Mid Branch", "Bot Branch"] {
            let dst = find_card(target);
            if (dst.x - h1_right) >= 10.0 && dst.x - h1_right <= 64.0 {
                let (pts, _) = find_edge_path(scene, h1, dst);
                let min_y = h1.y.min(dst.y) - 6.0;
                let max_y = (h1.y + h1.height).max(dst.y + dst.height) + 6.0;
                for p in pts {
                    assert!(
                        p.x >= h1_right - 0.5 && p.x <= dst.x + 0.5 && p.y >= min_y && p.y <= max_y,
                        "width {width}: {target} fanout escaped local envelope: {p:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn issue1_pipeline_keeps_zero_crossings_and_label_clearance() {
    let graph = parse_flowchart(ISSUE1_PIPELINE);
    let mut fonts = DeterministicMetrics;
    let opts = LayoutOptions {
        width: 700.0,
        theme: Theme::Light,
        ..LayoutOptions::default()
    };
    let result = layout_graph(&graph, &opts, &mut fonts).unwrap();
    let scene = &result.scene;
    let paths: Vec<Vec<Point>> = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::GraphPath { points, .. } if points.len() >= 2 => Some(points.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(count_path_crossings(&paths), 0);
    let labels: Vec<Rect> = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::LabelBackground { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    for i in 0..labels.len() {
        for j in (i + 1)..labels.len() {
            assert!(
                rect_distance(labels[i], labels[j]) >= 6.0 - 0.05,
                "labels {i}/{j} closer than 6px: {:.2}",
                rect_distance(labels[i], labels[j])
            );
        }
    }
}

#[test]
fn roadmap_layouts_are_byte_deterministic_and_fast() {
    for (font_name, mut fonts) in font_backends() {
        for (name, src, width) in [
            ("multi-row-roadmap", MULTI_ROW_ROADMAP, 700.0),
            ("multi-row-roadmap", MULTI_ROW_ROADMAP, 820.0),
            ("multi-row-roadmap", MULTI_ROW_ROADMAP, 960.0),
            ("td-lr-roadmap", TD_LR_ROADMAP, 700.0),
        ] {
            let graph = parse_flowchart(src);
            let opts = LayoutOptions {
                width,
                theme: Theme::Light,
                ..LayoutOptions::default()
            };
            let mut svgs = Vec::new();
            for _ in 0..3 {
                let scene = layout_graph(&graph, &opts, fonts.as_mut()).unwrap().scene;
                svgs.push(scene.to_svg());
            }
            assert_eq!(svgs[0], svgs[1], "{font_name}/{name}/{width} render 1 != 2");
            assert_eq!(svgs[1], svgs[2], "{font_name}/{name}/{width} render 2 != 3");

            let mut times_ms = Vec::new();
            let mut reported_ms = Vec::new();
            for _ in 0..5 {
                let t0 = Instant::now();
                let res = layout_graph(&graph, &opts, fonts.as_mut()).unwrap();
                let wall = t0.elapsed().as_secs_f64() * 1000.0;
                times_ms.push(wall);
                reported_ms.push(res.scene.metrics.layout_ms);
            }
            times_ms.sort_by(f64::total_cmp);
            reported_ms.sort_by(f64::total_cmp);
            let median = times_ms[2];
            let reported = reported_ms[2];
            let mode = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            println!(
                "{name} ({width}px, {font_name}) {mode} median={median:.2}ms reported={reported:.2}ms"
            );
            assert!(
                reported >= median * 0.5,
                "{name} ({width}px, {font_name}): container Metrics::layout_ms ({reported:.3}ms) under-reported wall clock ({median:.3}ms)"
            );
            #[cfg(not(debug_assertions))]
            assert!(
                median < 15.0,
                "{name} ({width}px, {font_name}): release layout_graph median {median:.2}ms >= 15.0ms"
            );
        }
    }
}
