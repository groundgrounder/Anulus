//! DIAG-09 专项回归（Graphviz `dot` 风格纯 Rust 流畅样条引擎）：
//! 3 份公开样本全宽双主题双字体矩阵上的样条光滑性、零直角梳子、平行/双向对称弧分离、
//! 精确轮廓贴合、梁-巴斯基零穿卡、轻盈无边框光晕标签净空/避箭/归属、长标识符单行与
//! 反孤儿断词，以及确定性与布局性能。

use anulus_diagram::theme::DiagramTheme;
use anulus_diagram::{
    Color, DeterministicMetrics, Diagram, FontMetrics, LayoutOptions, Marker, Point, Primitive,
    Rect, Scene, Shape, SystemFonts, Theme, layout_graph, layout_state, parse_diagram,
};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

const DENSE_LABELED: &str = include_str!("fixtures/flowchart/dense-labeled-identifiers.mmd");
const ISSUE1_PIPELINE: &str = include_str!("fixtures/flowchart/issue1-complex-pipeline.mmd");
const NARROW_FANOUT: &str = include_str!("fixtures/flowchart/narrow-port-fanout.mmd");
const RESEARCH: &str = include_str!("fixtures/research.mmd");
const DENSE_DAG: &str = include_str!("fixtures/dense-dag.mmd");
const SUBGRAPHS: &str = include_str!("fixtures/flowchart/subgraphs.mmd");
const TD_LR_ROADMAP: &str = include_str!("fixtures/flowchart/td-lr-roadmap.mmd");
const STATE_PARALLEL: &str = include_str!("fixtures/state/parallel-transitions.mmd");
const STATE_LIFECYCLE: &str = include_str!("fixtures/state/lifecycle.mmd");
const STATE_COMPOSITE: &str = include_str!("fixtures/state/composite.mmd");
const STATE_ANNOTATED_LR: &str = include_str!("fixtures/state/annotated-lr.mmd");

const DIAG09_WIDTHS: [f64; 8] = [160.0, 240.0, 360.0, 480.0, 700.0, 760.0, 900.0, 1100.0];
const THEMES: [Theme; 2] = [Theme::Light, Theme::Dark];
/// 标签光晕离任意箭头三角形外接框的最小净空。
const MARKER_CLEARANCE: f64 = 9.0;
/// 任意两标签外框的最小间距。
const LABEL_GAP: f64 = 6.0;
/// 样条标签紧邻所属曲线的最大距离。
const MAX_LABEL_CURVE_DIST: f64 = 8.0;
/// 平行/双向边中点分离下限。
const PARALLEL_MIDPOINT_SEP: f64 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Rule {
    Camel,
    Snake,
    Any,
}

struct Sample {
    name: &'static str,
    source: &'static str,
    identifiers: &'static [(&'static str, &'static str, Rule)],
}

const SAMPLES: [Sample; 3] = [
    Sample {
        name: "dense-labeled",
        source: DENSE_LABELED,
        identifiers: &[
            ("S", "OfflineSampleBufferSource", Rule::Camel),
            ("D", "OfflineFeatureStreamManager", Rule::Camel),
            ("A", "StreamMetricsAggregatorService", Rule::Camel),
            ("C", "checkpoint_shard_manifest_registry", Rule::Snake),
        ],
    },
    Sample {
        name: "issue1-pipeline",
        source: ISSUE1_PIPELINE,
        identifiers: &[
            ("Ingest", "RawEventIngestionGateway", Rule::Camel),
            ("Parse", "SchemaNormalizationWorker", Rule::Camel),
            ("Sample", "stream_sampling_policy_registry", Rule::Snake),
            ("Enrich", "FeatureEnrichmentCoordinator", Rule::Camel),
            ("Score", "ModelScoringInferencePool", Rule::Camel),
            ("Store", "feature_snapshot_archive_store", Rule::Snake),
            ("Merge", "ResultAggregationServiceHub", Rule::Camel),
        ],
    },
    Sample {
        name: "narrow-fanout",
        source: NARROW_FANOUT,
        identifiers: &[
            ("Root", "pipeline/batch-scheduler:sync", Rule::Any),
            ("Retry", "unbreakablelowercasetokenvalue", Rule::Any),
        ],
    },
];

struct EdgeRoute {
    edge: usize,
    corner_radius: f64,
    points: Vec<Point>,
    start: Marker,
    end: Marker,
}

fn graph_of(source: &str) -> anulus_diagram::Graph {
    let Diagram::Graph(graph) =
        parse_diagram(source).unwrap_or_else(|e| panic!("parse failed: {e}"))
    else {
        panic!("expected flowchart Graph");
    };
    graph
}

fn render_flowchart(source: &str, width: f64, theme: Theme, fonts: &mut dyn FontMetrics) -> Scene {
    layout_graph(
        &graph_of(source),
        &LayoutOptions {
            width,
            theme,
            ..LayoutOptions::default()
        },
        fonts,
    )
    .unwrap()
    .scene
}

fn edge_routes(scene: &Scene) -> Vec<EdgeRoute> {
    scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::GraphPath {
                edge_id,
                corner_radius,
                points,
                start,
                end,
                ..
            } if points.len() >= 2 => Some(EdgeRoute {
                edge: *edge_id,
                corner_radius: *corner_radius,
                points: points.clone(),
                start: *start,
                end: *end,
            }),
            _ => None,
        })
        .collect()
}

fn label_halos(scene: &Scene) -> Vec<(usize, Rect)> {
    scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::LabelBackground { edge_id, rect, .. } => Some((*edge_id, *rect)),
            _ => None,
        })
        .collect()
}

fn node_text_lines(scene: &Scene, node_id: &str) -> Vec<String> {
    let hit = scene
        .hit_regions
        .iter()
        .find(|h| h.node_id == node_id)
        .unwrap_or_else(|| panic!("missing node {node_id}"));
    let mut spans: Vec<(f64, f64, &str)> = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(t)
                if t.baseline.x >= hit.rect.x - 1.0
                    && t.baseline.x <= hit.rect.x + hit.rect.width + 1.0
                    && t.baseline.y >= hit.rect.y - 1.0
                    && t.baseline.y <= hit.rect.y + hit.rect.height + 2.0 =>
            {
                Some((t.baseline.y, t.baseline.x, t.text.as_str()))
            }
            _ => None,
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut lines: Vec<(f64, String)> = Vec::new();
    for (y, _, text) in spans {
        if let Some((last_y, line)) = lines.last_mut()
            && (y - *last_y).abs() < 2.0
        {
            line.push_str(text);
        } else {
            lines.push((y, text.to_string()));
        }
    }
    lines.into_iter().map(|(_, s)| s).collect()
}

fn rect_distance(a: Rect, b: Rect) -> f64 {
    let dx = (a.x - (b.x + b.width)).max(b.x - (a.x + a.width)).max(0.0);
    let dy = (a.y - (b.y + b.height))
        .max(b.y - (a.y + a.height))
        .max(0.0);
    dx.hypot(dy)
}

fn marker_clearance(point: Option<&Point>, next: Option<&Point>) -> Option<Rect> {
    let (point, next) = (point?, next?);
    let dx = point.x - next.x;
    let dy = point.y - next.y;
    let length = dx.hypot(dy);
    if length < 0.001 {
        return None;
    }
    let back = Point {
        x: point.x - 9.0 * dx / length,
        y: point.y - 9.0 * dy / length,
    };
    let side = Point {
        x: -dy / length * 4.0,
        y: dx / length * 4.0,
    };
    let vertices = [
        *point,
        Point {
            x: back.x + side.x,
            y: back.y + side.y,
        },
        Point {
            x: back.x - side.x,
            y: back.y - side.y,
        },
    ];
    let min_x = vertices.iter().map(|p| p.x).fold(f64::MAX, f64::min);
    let max_x = vertices.iter().map(|p| p.x).fold(f64::MIN, f64::max);
    let min_y = vertices.iter().map(|p| p.y).fold(f64::MAX, f64::min);
    let max_y = vertices.iter().map(|p| p.y).fold(f64::MIN, f64::max);
    Some(Rect {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    })
}

fn shrink(rect: Rect, by: f64) -> Rect {
    Rect {
        x: rect.x + by,
        y: rect.y + by,
        width: (rect.width - 2.0 * by).max(0.0),
        height: (rect.height - 2.0 * by).max(0.0),
    }
}

/// Liang–Barsky 通用任意斜率线段-矩形内部相交判定。
fn segment_hits(a: Point, b: Point, rect: Rect) -> bool {
    if rect.width <= 0.0 || rect.height <= 0.0 {
        return false;
    }
    let x0 = rect.x;
    let x1 = rect.x + rect.width;
    let y0 = rect.y;
    let y1 = rect.y + rect.height;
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

fn point_to_segment(p: Point, a: Point, b: Point) -> (Point, f64) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-12 {
        return (a, (p.x - a.x).hypot(p.y - a.y));
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0);
    let proj = Point {
        x: a.x + t * dx,
        y: a.y + t * dy,
    };
    (proj, (p.x - proj.x).hypot(p.y - proj.y))
}

fn point_to_segment_distance(p: Point, a: Point, b: Point) -> f64 {
    point_to_segment(p, a, b).1
}

fn shortest_connector(rect: Rect, points: &[Point]) -> Option<(Point, Point, f64)> {
    let (rx0, rx1) = (rect.x, rect.x + rect.width);
    let (ry0, ry1) = (rect.y, rect.y + rect.height);
    let mut best: Option<(Point, Point, f64)> = None;
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let cand = if dx.abs() < 0.001 || dy.abs() < 0.001 {
            let (sx0, sx1) = (a.x.min(b.x), a.x.max(b.x));
            let (sy0, sy1) = (a.y.min(b.y), a.y.max(b.y));
            let (px, qx) = if rx1 < sx0 {
                (rx1, sx0)
            } else if sx1 < rx0 {
                (rx0, sx1)
            } else {
                let m = (rx0.max(sx0) + rx1.min(sx1)) * 0.5;
                (m, m)
            };
            let (py, qy) = if ry1 < sy0 {
                (ry1, sy0)
            } else if sy1 < ry0 {
                (ry0, sy1)
            } else {
                let m = (ry0.max(sy0) + ry1.min(sy1)) * 0.5;
                (m, m)
            };
            (
                Point { x: px, y: py },
                Point { x: qx, y: qy },
                (px - qx).hypot(py - qy),
            )
        } else {
            let mut t_lo = 0.0_f64;
            let mut t_hi = 1.0_f64;
            let (tx0, tx1) = if dx > 0.0 {
                ((rx0 - a.x) / dx, (rx1 - a.x) / dx)
            } else {
                ((rx1 - a.x) / dx, (rx0 - a.x) / dx)
            };
            t_lo = t_lo.max(tx0);
            t_hi = t_hi.min(tx1);
            let (ty0, ty1) = if dy > 0.0 {
                ((ry0 - a.y) / dy, (ry1 - a.y) / dy)
            } else {
                ((ry1 - a.y) / dy, (ry0 - a.y) / dy)
            };
            t_lo = t_lo.max(ty0);
            t_hi = t_hi.min(ty1);
            if t_lo <= t_hi + 1e-9 {
                let tm = ((t_lo + t_hi) * 0.5).clamp(0.0, 1.0);
                let p = Point {
                    x: (a.x + dx * tm).clamp(rx0, rx1),
                    y: (a.y + dy * tm).clamp(ry0, ry1),
                };
                (p, p, 0.0)
            } else {
                let clamp_pt = |p: Point| Point {
                    x: p.x.clamp(rx0, rx1),
                    y: p.y.clamp(ry0, ry1),
                };
                let mut local = {
                    let pr = clamp_pt(a);
                    (pr, a, (pr.x - a.x).hypot(pr.y - a.y))
                };
                let pr_b = clamp_pt(b);
                let d_b = (pr_b.x - b.x).hypot(pr_b.y - b.y);
                if d_b < local.2 {
                    local = (pr_b, b, d_b);
                }
                for corner in [
                    Point { x: rx0, y: ry0 },
                    Point { x: rx1, y: ry0 },
                    Point { x: rx1, y: ry1 },
                    Point { x: rx0, y: ry1 },
                ] {
                    let (q, d) = point_to_segment(corner, a, b);
                    if d < local.2 {
                        local = (corner, q, d);
                    }
                }
                local
            }
        };
        if best.is_none_or(|(_, _, old)| cand.2 < old) {
            best = Some(cand);
        }
    }
    best
}

fn orient(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn on_segment(a: Point, b: Point, p: Point) -> bool {
    p.x >= a.x.min(b.x) - 1e-6
        && p.x <= a.x.max(b.x) + 1e-6
        && p.y >= a.y.min(b.y) - 1e-6
        && p.y <= a.y.max(b.y) + 1e-6
}

fn segments_intersect(a0: Point, a1: Point, b0: Point, b1: Point) -> bool {
    if a0.x.max(a1.x) < b0.x.min(b1.x) - 1e-6
        || b0.x.max(b1.x) < a0.x.min(a1.x) - 1e-6
        || a0.y.max(a1.y) < b0.y.min(b1.y) - 1e-6
        || b0.y.max(b1.y) < a0.y.min(a1.y) - 1e-6
    {
        return false;
    }
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);
    let eps = 1e-6;
    if (o1 > eps && o2 < -eps || o1 < -eps && o2 > eps)
        && (o3 > eps && o4 < -eps || o3 < -eps && o4 > eps)
    {
        return true;
    }
    (o1.abs() <= eps && on_segment(a0, a1, b0))
        || (o2.abs() <= eps && on_segment(a0, a1, b1))
        || (o3.abs() <= eps && on_segment(b0, b1, a0))
        || (o4.abs() <= eps && on_segment(b0, b1, a1))
}

fn attribution_clear(rect: Rect, owner: usize, routes: &[EdgeRoute], cards: &[Rect]) -> bool {
    let Some((p_rect, p_seg, dist)) = routes
        .iter()
        .filter(|r| r.edge == owner)
        .filter_map(|r| shortest_connector(rect, &r.points))
        .min_by(|a, b| a.2.total_cmp(&b.2))
    else {
        return true;
    };
    if dist <= 0.5 {
        return true;
    }
    let trim = (0.25 / dist).min(0.4);
    let end = Point {
        x: p_seg.x + (p_rect.x - p_seg.x) * trim,
        y: p_seg.y + (p_rect.y - p_seg.y) * trim,
    };
    let start = Point {
        x: p_rect.x + (p_seg.x - p_rect.x) * trim,
        y: p_rect.y + (p_seg.y - p_rect.y) * trim,
    };
    for route in routes {
        if route.edge == owner {
            continue;
        }
        if route
            .points
            .windows(2)
            .any(|pair| segments_intersect(start, end, pair[0], pair[1]))
        {
            return false;
        }
    }
    !cards
        .iter()
        .any(|card| segment_hits(start, end, shrink(*card, 0.5)))
}

fn contains_point(rect: Rect, point: Point, tol: f64) -> bool {
    point.x >= rect.x - tol
        && point.x <= rect.x + rect.width + tol
        && point.y >= rect.y - tol
        && point.y <= rect.y + rect.height + tol
}

fn path_distance(rect: Rect, points: &[Point]) -> f64 {
    shortest_connector(rect, points).map_or(f64::INFINITY, |(_, _, d)| d)
}

fn crossing_count(routes: &[EdgeRoute]) -> usize {
    let mut count = 0;
    for (i, a) in routes.iter().enumerate() {
        for b in &routes[i + 1..] {
            for (sa_idx, sa) in a.points.windows(2).enumerate() {
                for (sb_idx, sb) in b.points.windows(2).enumerate() {
                    if sa[0].x.max(sa[1].x) < sb[0].x.min(sb[1].x) - 1e-6
                        || sb[0].x.max(sb[1].x) < sa[0].x.min(sa[1].x) - 1e-6
                        || sa[0].y.max(sa[1].y) < sb[0].y.min(sb[1].y) - 1e-6
                        || sb[0].y.max(sb[1].y) < sa[0].y.min(sa[1].y) - 1e-6
                    {
                        continue;
                    }
                    let dax = sa[1].x - sa[0].x;
                    let day = sa[1].y - sa[0].y;
                    let dbx = sb[1].x - sb[0].x;
                    let dby = sb[1].y - sb[0].y;
                    let denom = dax * dby - day * dbx;
                    if denom.abs() < 1e-9 {
                        continue;
                    }
                    let rx = sb[0].x - sa[0].x;
                    let ry = sb[0].y - sa[0].y;
                    let t = (rx * dby - ry * dbx) / denom;
                    let u = (rx * day - ry * dax) / denom;
                    let eps = 1e-4;
                    let strict_interior = t > eps && t < 1.0 - eps && u > eps && u < 1.0 - eps;
                    let vertex_a_cross = sa_idx > 0
                        && t.abs() <= eps
                        && u > eps
                        && u < 1.0 - eps
                        && orient(sb[0], sb[1], a.points[sa_idx - 1]) * orient(sb[0], sb[1], sa[1])
                            < -1e-6;
                    let vertex_b_cross = sb_idx > 0
                        && u.abs() <= eps
                        && t > eps
                        && t < 1.0 - eps
                        && orient(sa[0], sa[1], b.points[sb_idx - 1]) * orient(sa[0], sa[1], sb[1])
                            < -1e-6;
                    if strict_interior || vertex_a_cross || vertex_b_cross {
                        count += 1;
                    }
                }
            }
        }
    }
    count
}

fn max_turn_angle_deg(points: &[Point]) -> f64 {
    let mut max_deg = 0.0_f64;
    for triple in points.windows(3) {
        let (ax, ay) = (triple[1].x - triple[0].x, triple[1].y - triple[0].y);
        let (bx, by) = (triple[2].x - triple[1].x, triple[2].y - triple[1].y);
        let la = ax.hypot(ay);
        let lb = bx.hypot(by);
        if la < 1e-6 || lb < 1e-6 {
            continue;
        }
        let cos = ((ax * bx + ay * by) / (la * lb)).clamp(-1.0, 1.0);
        max_deg = max_deg.max(cos.acos().to_degrees());
    }
    max_deg
}

fn polyline_midpoint(points: &[Point]) -> Point {
    let total: f64 = points
        .windows(2)
        .map(|p| (p[1].x - p[0].x).hypot(p[1].y - p[0].y))
        .sum();
    let half = total * 0.5;
    let mut acc = 0.0;
    for pair in points.windows(2) {
        let seg = (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y);
        if acc + seg >= half && seg > 1e-9 {
            let t = (half - acc) / seg;
            return Point {
                x: pair[0].x + (pair[1].x - pair[0].x) * t,
                y: pair[0].y + (pair[1].y - pair[0].y) * t,
            };
        }
        acc += seg;
    }
    *points.last().unwrap()
}

#[derive(Default, Debug)]
struct SceneReport {
    min_label_gap: f64,
    min_marker_clearance: f64,
    max_curve_distance: f64,
    max_turn_deg: f64,
    crossings: usize,
}

/// 统一样条几何核验。`strict`（≥ 360px）启用全部标签与光晕契约。
fn check_scene(scene: &Scene, theme: Theme, context: &str, strict: bool) -> SceneReport {
    assert!(!scene.metrics.horizontal_overflow, "{context}: overflow");
    assert_eq!(scene.metrics.node_overlaps, 0, "{context}: node overlaps");
    let routes = edge_routes(scene);
    let halos = label_halos(scene);
    let cards: Vec<Rect> = scene.hit_regions.iter().map(|h| h.rect).collect();
    let mut report = SceneReport {
        min_label_gap: f64::INFINITY,
        min_marker_clearance: f64::INFINITY,
        crossings: crossing_count(&routes),
        ..SceneReport::default()
    };

    for route in &routes {
        assert_eq!(
            route.corner_radius, 0.0,
            "{context}: spline edge {} must have corner_radius == 0.0",
            route.edge
        );
        for pt in &route.points {
            assert!(
                pt.x.is_finite()
                    && pt.y.is_finite()
                    && pt.x >= -0.5
                    && pt.y >= -0.5
                    && pt.x <= scene.width + 0.5
                    && pt.y <= scene.height + 0.5,
                "{context}: edge {} out of canvas: {pt:?}",
                route.edge
            );
        }
        // 光滑样条门禁：相邻采样段转角平滑，绝无 90° 直角阶梯。
        let turn = max_turn_angle_deg(&route.points);
        report.max_turn_deg = report.max_turn_deg.max(turn);
        assert!(
            turn < 45.0,
            "{context}: edge {} has sharp corner {turn:.1}deg (points={})",
            route.edge,
            route.points.len()
        );

        let first = route.points[0];
        let last = *route.points.last().unwrap();
        for card in &cards {
            if contains_point(*card, first, 1.5) || contains_point(*card, last, 1.5) {
                continue;
            }
            assert!(
                !route.points.windows(2).any(|pair| segment_hits(
                    pair[0],
                    pair[1],
                    shrink(*card, 1.0)
                )),
                "{context}: edge {} penetrates card {card:?}",
                route.edge
            );
        }
    }

    // 轻盈无外框光晕底校验。
    let dt = DiagramTheme::new(theme);
    for (edge_id, rect) in &halos {
        assert!(
            scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::LabelBackground {
                    edge_id: id,
                    rect: r,
                    color,
                } if *id == *edge_id && *r == *rect && *color == Color::TRANSPARENT
            )),
            "{context}: label {edge_id} missing transparent hit rect"
        );
        assert!(
            scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == *rect && dt.edge_label_text.contrast_ratio(*c) >= 5.5
            )),
            "{context}: label {edge_id} missing high-contrast halo"
        );
        assert!(
            !scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == *rect && *c == dt.edge_label_border
            )),
            "{context}: flowchart spline label {edge_id} must not draw bordered pill"
        );
    }

    if !strict {
        return report;
    }

    let mut markers: Vec<(usize, Rect)> = Vec::new();
    for route in &routes {
        if route.start != Marker::None
            && let Some(m) = marker_clearance(route.points.first(), route.points.get(1))
        {
            markers.push((route.edge, m));
        }
        if route.end != Marker::None
            && let Some(m) = marker_clearance(
                route.points.last(),
                route
                    .points
                    .len()
                    .checked_sub(2)
                    .and_then(|i| route.points.get(i)),
            )
        {
            markers.push((route.edge, m));
        }
    }
    for (i, (edge_a, rect_a)) in halos.iter().enumerate() {
        for (edge_b, rect_b) in &halos[i + 1..] {
            let gap = rect_distance(*rect_a, *rect_b);
            report.min_label_gap = report.min_label_gap.min(gap);
            assert!(
                gap >= LABEL_GAP - 0.01,
                "{context}: labels of edges {edge_a} ({rect_a:?}) and {edge_b} ({rect_b:?}) too close: {gap:.2}px"
            );
        }
    }
    for (edge_id, rect) in &halos {
        let inner = shrink(*rect, 0.5);
        assert!(
            cards.iter().all(|c| !inner.intersects(*c)),
            "{context}: label of edge {edge_id} {rect:?} hits a card"
        );
        for (marker_edge, marker) in &markers {
            let clearance = rect_distance(*rect, *marker);
            report.min_marker_clearance = report.min_marker_clearance.min(clearance);
            assert!(
                clearance >= MARKER_CLEARANCE - 0.01,
                "{context}: label of edge {edge_id} {rect:?} only {clearance:.2}px from marker of edge {marker_edge} {marker:?}"
            );
        }
        for other in &routes {
            if other.edge == *edge_id {
                continue;
            }
            assert!(
                !other.points.windows(2).any(|pair| segment_hits(
                    pair[0],
                    pair[1],
                    shrink(*rect, 1.0)
                )),
                "{context}: label of edge {edge_id} {rect:?} covers path of edge {}",
                other.edge
            );
        }
        assert!(
            attribution_clear(*rect, *edge_id, &routes, &cards),
            "{context}: label of edge {edge_id} {rect:?} has obstructed attribution sightline"
        );
        let own = routes
            .iter()
            .filter(|r| r.edge == *edge_id)
            .map(|r| path_distance(*rect, &r.points))
            .fold(f64::INFINITY, f64::min);
        report.max_curve_distance = report.max_curve_distance.max(own);
        assert!(
            own <= MAX_LABEL_CURVE_DIST + 0.01,
            "{context}: label of edge {edge_id} {rect:?} floats {own:.2}px away from its spline"
        );
    }
    report
}

/// 平行/双向边中点显著分离（≥ 16 px），成优雅对称弧。
fn check_parallel_arc_separation(scene: &Scene, source: &str, context: &str) {
    let graph = graph_of(source);
    let routes = edge_routes(scene);
    let route_by_id: HashMap<usize, &EdgeRoute> = routes.iter().map(|r| (r.edge, r)).collect();
    let mut pairs: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|e| e.visible && e.from != e.to) {
        let key = (edge.from.min(edge.to), edge.from.max(edge.to));
        pairs.entry(key).or_default().push(edge.id);
    }
    for (pair, edge_ids) in pairs {
        if edge_ids.len() < 2 {
            continue;
        }
        let mids: Vec<Point> = edge_ids
            .iter()
            .map(|id| polyline_midpoint(&route_by_id[id].points))
            .collect();
        for i in 0..mids.len() {
            for j in i + 1..mids.len() {
                let dist = (mids[i].x - mids[j].x).hypot(mids[i].y - mids[j].y);
                assert!(
                    dist >= PARALLEL_MIDPOINT_SEP - 0.01,
                    "{context}: parallel/bidirectional pair {pair:?} midpoints too close ({dist:.2}px)"
                );
            }
        }
    }
}

fn check_identifier_wrapping(scene: &Scene, width: f64, sample: &Sample, context: &str) {
    for &(id, full, rule) in sample.identifiers {
        let lines = node_text_lines(scene, id);
        assert!(!lines.is_empty(), "{context}: node {id} missing text");
        assert_eq!(
            lines.concat(),
            full,
            "{context}: node {id} text corrupted: {lines:?}"
        );
        if width >= 480.0 {
            assert_eq!(
                lines.len(),
                1,
                "{context}: node {id} ({full}) must stay single-line at width={width}: {lines:?}"
            );
            continue;
        }
        if lines.len() < 2 {
            continue;
        }
        let tail = lines.last().unwrap();
        let tail_alnum = tail.chars().filter(|c| c.is_ascii_alphanumeric()).count();
        assert!(
            tail_alnum >= 3,
            "{context}: node {id} ({full}) produced orphan tail `{tail}`: {lines:?}"
        );
        for pair in lines.windows(2) {
            let prev_last = pair[0].chars().last().unwrap();
            let next_first = pair[1].chars().next().unwrap();
            match rule {
                Rule::Camel => assert!(
                    !(prev_last.is_ascii_lowercase() && next_first.is_ascii_lowercase()),
                    "{context}: CamelCase {id} split mid-word `{}` | `{}`",
                    pair[0],
                    pair[1]
                ),
                Rule::Snake => assert!(
                    prev_last == '_',
                    "{context}: snake_case {id} did not break after `_`: `{}` | `{}`",
                    pair[0],
                    pair[1]
                ),
                Rule::Any => {}
            }
        }
    }
}

/// 同侧多端口：精确落于真实矢量轮廓（≤ 1.5 px）、互不重合、首/末段不交叉。
fn check_same_side_ports(scene: &Scene, source: &str, context: &str) {
    let graph = graph_of(source);
    let routes = edge_routes(scene);
    let route_by_id: HashMap<usize, &EdgeRoute> = routes.iter().map(|r| (r.edge, r)).collect();
    let hit_by_id: HashMap<&str, Rect> = scene
        .hit_regions
        .iter()
        .map(|h| (h.node_id.as_str(), h.rect))
        .collect();
    let outline_by_id: HashMap<&str, Vec<Point>> = scene
        .hit_regions
        .iter()
        .filter_map(|hit| {
            scene.primitives.iter().find_map(|p| match p {
                Primitive::GraphShape { rect, outline, .. }
                    if *rect == hit.rect && !outline.is_empty() =>
                {
                    Some((hit.node_id.as_str(), outline.clone()))
                }
                _ => None,
            })
        })
        .collect();
    type PortEntry = (Point, Point, usize);
    let mut side_ports: BTreeMap<(&str, u8), Vec<PortEntry>> = BTreeMap::new();
    for edge in graph.edges.iter().filter(|e| e.visible && e.from != e.to) {
        let route = route_by_id[&edge.id];
        let n = route.points.len();
        for (node, port, adjacent) in [
            (
                graph.nodes[edge.from].id.as_str(),
                route.points[0],
                route.points[1],
            ),
            (
                graph.nodes[edge.to].id.as_str(),
                route.points[n - 1],
                route.points[n - 2],
            ),
        ] {
            let rect = hit_by_id[node];
            assert!(
                contains_point(rect, port, 1.0),
                "{context}: port {port:?} of edge {} outside node {node} {rect:?}",
                edge.id
            );
            if let Some(outline) = outline_by_id.get(node) {
                let distance = outline
                    .iter()
                    .zip(outline.iter().cycle().skip(1))
                    .take(outline.len())
                    .map(|(a, b)| point_to_segment_distance(port, *a, *b))
                    .fold(f64::INFINITY, f64::min);
                assert!(
                    distance <= 1.5,
                    "{context}: port {port:?} of edge {} detached from {node} outline ({distance:.2})",
                    edge.id
                );
            }
            let (dx, dy) = (adjacent.x - port.x, adjacent.y - port.y);
            let side = if dy.abs() >= dx.abs() {
                u8::from(dy > 0.0)
            } else if dx < 0.0 {
                2
            } else {
                3
            };
            side_ports
                .entry((node, side))
                .or_default()
                .push((port, adjacent, edge.id));
        }
    }
    for ((node, side), list) in side_ports {
        for i in 0..list.len() {
            for j in i + 1..list.len() {
                let (a0, a1, e1) = list[i];
                let (b0, b1, e2) = list[j];
                let distance = (a0.x - b0.x).hypot(a0.y - b0.y);
                assert!(
                    distance >= 6.0 - 0.01,
                    "{context}: ports of edges {e1} and {e2} on {node} side={side} overlap ({distance:.2}px)"
                );
                assert!(
                    !segments_intersect(a0, a1, b0, b1),
                    "{context}: crossing stubs on {node} side={side}: edges {e1} / {e2}"
                );
            }
        }
    }
}

/// 窄宽扇出：5 路菱形入边在顶边有序对称落于斜边轮廓，零异常尖折。
fn check_fanout_symmetry(scene: &Scene, context: &str) {
    let graph = graph_of(NARROW_FANOUT);
    let routes = edge_routes(scene);
    let rect_of = |id: &str| {
        scene
            .hit_regions
            .iter()
            .find(|h| h.node_id == id)
            .unwrap()
            .rect
    };
    let merge = rect_of("Merge");
    let mut incoming: Vec<(f64, f64)> = graph
        .edges
        .iter()
        .filter(|e| graph.nodes[e.to].id == "Merge")
        .map(|e| {
            let route = routes.iter().find(|r| r.edge == e.id).unwrap();
            let port = *route.points.last().unwrap();
            let from = rect_of(&graph.nodes[e.from].id);
            assert!(
                port.y <= merge.y + merge.height / 2.0 + 0.5,
                "{context}: merge input {port:?} not on the upper half"
            );
            (from.x + from.width / 2.0, port.x)
        })
        .collect();
    assert_eq!(incoming.len(), 5);
    incoming.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(
        incoming.windows(2).all(|pair| pair[0].1 < pair[1].1),
        "{context}: merge inputs not ordered by source: {incoming:?}"
    );
    let mean = incoming.iter().map(|p| p.1).sum::<f64>() / 5.0;
    assert!(
        (mean - (merge.x + merge.width / 2.0)).abs() <= 1.0,
        "{context}: merge inputs asymmetric (mean {mean:.2}, center {:.2})",
        merge.x + merge.width / 2.0
    );
}

#[test]
fn three_samples_meet_spline_label_and_identifier_contracts_across_matrix() {
    let mut summary = Vec::new();
    let mut run_suite = |font_tag: &str, fonts: &mut dyn FontMetrics| {
        for sample in &SAMPLES {
            for &width in &DIAG09_WIDTHS {
                for theme in THEMES {
                    let context = format!("{} ({font_tag}) w={width} {theme:?}", sample.name);
                    let scene = render_flowchart(sample.source, width, theme, fonts);
                    check_identifier_wrapping(&scene, width, sample, &context);
                    let report = check_scene(&scene, theme, &context, width >= 360.0);
                    if width >= 360.0 {
                        check_parallel_arc_separation(&scene, sample.source, &context);
                    }
                    if matches!(width as i32, 240 | 360 | 480 | 700) {
                        check_same_side_ports(&scene, sample.source, &context);
                    }
                    if sample.name == "narrow-fanout" && matches!(width as i32, 240 | 360 | 700) {
                        check_fanout_symmetry(&scene, &context);
                    }
                    if sample.name == "dense-labeled" && width == 700.0 {
                        assert!(
                            report.crossings <= 3,
                            "{context}: {} crossings",
                            report.crossings
                        );
                    }
                    if sample.name == "issue1-pipeline" && width == 700.0 {
                        assert!(
                            report.crossings <= 2,
                            "{context}: {} crossings",
                            report.crossings
                        );
                    }
                    if theme == Theme::Light {
                        summary.push(format!(
                            "{context}: {}x{} crossings={} max_turn={:.1}deg min_label_gap={:.2} min_marker_clearance={:.2} max_curve_dist={:.2}",
                            scene.width,
                            scene.height,
                            report.crossings,
                            report.max_turn_deg,
                            report.min_label_gap,
                            report.min_marker_clearance,
                            report.max_curve_distance
                        ));
                    }
                }
            }
        }
    };
    let mut det = DeterministicMetrics;
    run_suite("deterministic", &mut det);
    if let Ok(mut sys) = SystemFonts::new() {
        run_suite("system-fonts", &mut sys);
    }
    for line in summary {
        println!("{line}");
    }
}

#[test]
fn back_edges_and_labels_keep_direction_and_ownership() {
    let mut det = DeterministicMetrics;
    for sample in &SAMPLES {
        let graph = graph_of(sample.source);
        let scene = render_flowchart(sample.source, 700.0, Theme::Light, &mut det);
        let routes = edge_routes(&scene);
        let rect_of = |index: usize| {
            scene
                .hit_regions
                .iter()
                .find(|h| h.node_id == graph.nodes[index].id)
                .unwrap()
                .rect
        };
        for edge in graph.edges.iter().filter(|e| e.visible) {
            let route = routes.iter().find(|r| r.edge == edge.id).unwrap();
            assert!(
                contains_point(rect_of(edge.from), route.points[0], 1.0),
                "{}: edge {} does not start at its source",
                sample.name,
                edge.id
            );
            assert!(
                contains_point(rect_of(edge.to), *route.points.last().unwrap(), 1.0),
                "{}: edge {} does not end at its target",
                sample.name,
                edge.id
            );
        }
    }
}

#[test]
fn research_flow_keeps_compact_vertical_axis_and_right_side_feedback() {
    let mut det = DeterministicMetrics;
    let scene = render_flowchart(RESEARCH, 700.0, Theme::Light, &mut det);
    assert!(scene.height <= 720.0, "research height {}", scene.height);
    let by_id: HashMap<&str, Rect> = scene
        .hit_regions
        .iter()
        .map(|h| (h.node_id.as_str(), h.rect))
        .collect();
    let center = |id: &str| by_id[id].x + by_id[id].width / 2.0;
    for id in ["B", "C", "D", "E", "F", "G", "H", "J"] {
        assert!(
            (center(id) - center("A")).abs() < 0.5,
            "research main axis broken at {id}"
        );
    }
    assert!(by_id["I"].x > by_id["G"].x + by_id["G"].width / 2.0);
    let report = check_scene(&scene, Theme::Light, "research 700", true);
    assert_eq!(report.crossings, 0);
    assert_eq!(label_halos(&scene).len(), 3);
}

#[test]
fn layered_samples_are_deterministic_and_fast_at_700() {
    enum Case {
        Flow(&'static str, &'static str),
        State(&'static str, &'static str),
    }
    let cases = [
        Case::Flow("dense-labeled", DENSE_LABELED),
        Case::Flow("issue1-pipeline", ISSUE1_PIPELINE),
        Case::Flow("td-lr-roadmap", TD_LR_ROADMAP),
        Case::State("state-parallel-transitions", STATE_PARALLEL),
    ];
    for case in cases {
        let options = LayoutOptions {
            width: 700.0,
            theme: Theme::Light,
            ..LayoutOptions::default()
        };
        type RenderCase = Box<dyn Fn(&mut dyn FontMetrics) -> Scene>;
        let (name, render): (&str, RenderCase) = match case {
            Case::Flow(name, source) => {
                let graph = graph_of(source);
                (
                    name,
                    Box::new(move |fonts| layout_graph(&graph, &options, fonts).unwrap().scene),
                )
            }
            Case::State(name, source) => {
                let Diagram::State(diagram) = parse_diagram(source).unwrap() else {
                    panic!("expected state diagram");
                };
                (
                    name,
                    Box::new(move |fonts| layout_state(&diagram, &options, fonts).unwrap()),
                )
            }
        };
        let mut det = DeterministicMetrics;
        let first = render(&mut det);
        let first_svg = first.to_svg();
        let first_paths: Vec<_> = edge_routes(&first)
            .into_iter()
            .map(|r| (r.edge, r.points))
            .collect();
        let first_labels = label_halos(&first);
        for run in 1..3 {
            let next = render(&mut det);
            let next_paths: Vec<_> = edge_routes(&next)
                .into_iter()
                .map(|r| (r.edge, r.points))
                .collect();
            assert_eq!(next_paths, first_paths, "{name}: run {run} path drift");
            assert_eq!(
                label_halos(&next),
                first_labels,
                "{name}: run {run} label drift"
            );
            assert_eq!(next.to_svg(), first_svg, "{name}: run {run} SVG drift");
        }
        let budget_ms = if cfg!(debug_assertions) { 250.0 } else { 100.0 };
        let measure = |fonts: &mut dyn FontMetrics, tag: &str| {
            let _ = render(fonts);
            let mut times = Vec::with_capacity(5);
            for _ in 0..5 {
                let started = Instant::now();
                let _ = render(fonts);
                times.push(started.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            let median = times[2];
            println!("{name} 700px {tag} 5 runs (ms): {times:?}, median={median:.2}ms");
            assert!(
                median < budget_ms,
                "{name} {tag} median {median:.2}ms >= {budget_ms}ms"
            );
        };
        measure(&mut det, "deterministic");
        if let Ok(mut sys) = SystemFonts::new() {
            measure(&mut sys, "system-fonts");
        }
    }
}

fn max_straight_vertical_run(points: &[Point]) -> f64 {
    let mut best = 0.0_f64;
    let mut cur = 0.0_f64;
    for pair in points.windows(2) {
        if (pair[1].x - pair[0].x).abs() < 0.5 && (pair[1].y - pair[0].y).abs() > 0.5 {
            cur += (pair[1].y - pair[0].y).abs();
            best = best.max(cur);
        } else {
            cur = 0.0;
        }
    }
    best
}

fn leaf_cards(scene: &Scene) -> Vec<Rect> {
    let mut cards = Vec::new();
    for primitive in &scene.primitives {
        if let Primitive::GraphShape { rect, shape, .. } = primitive
            && !matches!(shape, Shape::Container)
            && scene.hit_regions.iter().any(|h| h.rect == *rect)
        {
            cards.push(*rect);
        }
    }
    cards
}

fn check_style3_unified_scene(
    scene: &Scene,
    theme: Theme,
    context: &str,
    strict_labels: bool,
    min_marker_clear: f64,
    max_curve_dist: f64,
) -> SceneReport {
    assert!(!scene.metrics.horizontal_overflow, "{context}: overflow");
    assert_eq!(scene.metrics.node_overlaps, 0, "{context}: node overlaps");
    let routes = edge_routes(scene);
    let halos = label_halos(scene);
    let cards = leaf_cards(scene);
    let mut report = SceneReport {
        min_label_gap: f64::INFINITY,
        min_marker_clearance: f64::INFINITY,
        crossings: crossing_count(&routes),
        ..SceneReport::default()
    };

    for route in &routes {
        assert_eq!(
            route.corner_radius, 0.0,
            "{context}: style 3 edge {} must have corner_radius == 0.0",
            route.edge
        );
        for pt in &route.points {
            assert!(
                pt.x.is_finite()
                    && pt.y.is_finite()
                    && pt.x >= -0.5
                    && pt.y >= -0.5
                    && pt.x <= scene.width + 0.5
                    && pt.y <= scene.height + 0.5,
                "{context}: edge {} out of canvas: {pt:?}",
                route.edge
            );
        }
        let turn = max_turn_angle_deg(&route.points);
        report.max_turn_deg = report.max_turn_deg.max(turn);
        assert!(
            turn < 45.0,
            "{context}: edge {} has sharp corner {turn:.1}deg (points={})",
            route.edge,
            route.points.len()
        );
        let first = route.points[0];
        let last = *route.points.last().unwrap();
        for card in &cards {
            if contains_point(*card, first, 1.5) || contains_point(*card, last, 1.5) {
                continue;
            }
            assert!(
                !route.points.windows(2).any(|pair| segment_hits(
                    pair[0],
                    pair[1],
                    shrink(*card, 1.0)
                )),
                "{context}: edge {} penetrates card {card:?}",
                route.edge
            );
        }
    }

    let dt = DiagramTheme::new(theme);
    for (edge_id, rect) in &halos {
        assert!(
            scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::LabelBackground {
                    edge_id: id,
                    rect: r,
                    color,
                } if *id == *edge_id && *r == *rect && *color == Color::TRANSPARENT
            )),
            "{context}: label {edge_id} missing transparent hit rect"
        );
        assert!(
            scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == *rect && dt.edge_label_text.contrast_ratio(*c) >= 5.5
            )),
            "{context}: label {edge_id} missing high-contrast halo"
        );
        assert!(
            !scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == *rect && *c == dt.edge_label_border
            )),
            "{context}: style 3 label {edge_id} must not draw bordered pill"
        );
    }

    if !strict_labels {
        return report;
    }

    let mut markers: Vec<(usize, Rect)> = Vec::new();
    for route in &routes {
        if route.start != Marker::None
            && let Some(m) = marker_clearance(route.points.first(), route.points.get(1))
        {
            markers.push((route.edge, m));
        }
        if route.end != Marker::None
            && let Some(m) = marker_clearance(
                route.points.last(),
                route
                    .points
                    .len()
                    .checked_sub(2)
                    .and_then(|i| route.points.get(i)),
            )
        {
            markers.push((route.edge, m));
        }
    }
    for (i, (edge_a, rect_a)) in halos.iter().enumerate() {
        for (edge_b, rect_b) in &halos[i + 1..] {
            let gap = rect_distance(*rect_a, *rect_b);
            report.min_label_gap = report.min_label_gap.min(gap);
            assert!(
                gap >= LABEL_GAP - 0.01,
                "{context}: labels {edge_a} and {edge_b} too close: {gap:.2}px"
            );
        }
    }
    for (edge_id, rect) in &halos {
        let inner = shrink(*rect, 0.5);
        assert!(
            cards.iter().all(|c| !inner.intersects(*c)),
            "{context}: label {edge_id} {rect:?} hits a card"
        );
        for (marker_edge, marker) in &markers {
            let clearance = rect_distance(*rect, *marker);
            report.min_marker_clearance = report.min_marker_clearance.min(clearance);
            assert!(
                clearance >= min_marker_clear - 0.01,
                "{context}: label {edge_id} only {clearance:.2}px from marker of edge {marker_edge}"
            );
        }
        for other in &routes {
            if other.edge == *edge_id {
                continue;
            }
            assert!(
                !other.points.windows(2).any(|pair| segment_hits(
                    pair[0],
                    pair[1],
                    shrink(*rect, 1.0)
                )),
                "{context}: label {edge_id} covers path of edge {}",
                other.edge
            );
        }
        assert!(
            attribution_clear(*rect, *edge_id, &routes, &cards),
            "{context}: label {edge_id} has obstructed attribution sightline"
        );
        let own = routes
            .iter()
            .filter(|r| r.edge == *edge_id)
            .map(|r| path_distance(*rect, &r.points))
            .fold(f64::INFINITY, f64::min);
        report.max_curve_distance = report.max_curve_distance.max(own);
        assert!(
            own <= max_curve_dist + 0.01,
            "{context}: label {edge_id} floats {own:.2}px away from its spline"
        );
    }
    report
}

/// 跨层长回边与无标签流程图统一走风格 3 舒展大弧，消除直线竖干与正交回退。
#[test]
fn unlabeled_flowcharts_and_sweeping_back_edges_stay_smooth() {
    let mut det = DeterministicMetrics;
    for width in [360.0, 480.0, 700.0, 900.0] {
        for theme in THEMES {
            let ctx = format!("dense-dag w={width} {theme:?}");
            let scene = render_flowchart(DENSE_DAG, width, theme, &mut det);
            let report = check_scene(&scene, theme, &ctx, true);
            if width == 700.0 {
                assert!(
                    report.crossings <= 2,
                    "{ctx}: dense-dag crossings {}",
                    report.crossings
                );
            }
        }
    }
    // research 与 narrow-port-fanout 的跨层外拱回边不得退化为长竖直直干。
    for (name, source) in [
        ("research", RESEARCH),
        ("narrow-fanout", NARROW_FANOUT),
        ("issue1-pipeline", ISSUE1_PIPELINE),
    ] {
        let scene = render_flowchart(source, 700.0, Theme::Light, &mut det);
        let routes = edge_routes(&scene);
        let mut checked_long = 0usize;
        for route in &routes {
            let min_y = route
                .points
                .iter()
                .map(|p| p.y)
                .fold(f64::INFINITY, f64::min);
            let max_y = route
                .points
                .iter()
                .map(|p| p.y)
                .fold(f64::NEG_INFINITY, f64::max);
            let span_y = max_y - min_y;
            let is_back = route.points.last().unwrap().y < route.points[0].y - 120.0;
            if is_back && span_y >= 150.0 {
                checked_long += 1;
                let turn = max_turn_angle_deg(&route.points);
                assert!(
                    turn < 30.0,
                    "{name}: long back edge {} turn {turn:.1}deg",
                    route.edge
                );
                let v_ratio = max_straight_vertical_run(&route.points) / span_y;
                assert!(
                    v_ratio < 0.30,
                    "{name}: long back edge {} has straight vertical trunk ratio {v_ratio:.2}",
                    route.edge
                );
            }
        }
        assert!(
            checked_long >= 1,
            "{name}: expected at least one long back edge"
        );
    }
}

/// 含 subgraph 流程图与 stateDiagram-v2 全面统一至风格 3 样条 + 无外框光晕标签。
#[test]
fn subgraphs_and_state_diagrams_unify_on_style3_splines_and_halo_labels() {
    let mut det = DeterministicMetrics;
    for (name, source, widths) in [
        ("subgraphs", SUBGRAPHS, &[480.0, 700.0, 900.0][..]),
        ("td-lr-roadmap", TD_LR_ROADMAP, &[480.0, 700.0, 900.0][..]),
    ] {
        for &width in widths {
            for theme in THEMES {
                let ctx = format!("{name} w={width} {theme:?}");
                let scene = render_flowchart(source, width, theme, &mut det);
                let report =
                    check_style3_unified_scene(&scene, theme, &ctx, width >= 700.0, 8.0, 10.0);
                println!(
                    "{ctx}: {}x{} crossings={} max_turn={:.1}deg",
                    scene.width, scene.height, report.crossings, report.max_turn_deg
                );
            }
        }
    }

    for (name, source, widths) in [
        (
            "state/parallel-transitions",
            STATE_PARALLEL,
            &[240.0, 360.0, 480.0, 700.0, 900.0][..],
        ),
        ("state/lifecycle", STATE_LIFECYCLE, &[360.0, 700.0][..]),
        ("state/composite", STATE_COMPOSITE, &[480.0, 700.0][..]),
        ("state/annotated-lr", STATE_ANNOTATED_LR, &[700.0][..]),
    ] {
        let Diagram::State(diagram) = parse_diagram(source).unwrap() else {
            panic!("expected state diagram for {name}");
        };
        for &width in widths {
            for theme in THEMES {
                let ctx = format!("{name} w={width} {theme:?}");
                let scene = layout_state(
                    &diagram,
                    &LayoutOptions {
                        width,
                        theme,
                        ..LayoutOptions::default()
                    },
                    &mut det,
                )
                .unwrap();
                let report =
                    check_style3_unified_scene(&scene, theme, &ctx, width >= 360.0, 0.5, 12.0);
                if name == "state/parallel-transitions" && width == 700.0 {
                    assert_eq!(report.crossings, 0, "{ctx}: parallel-transitions crossings");
                }
                if theme == Theme::Light && width == 700.0 {
                    println!(
                        "{ctx}: {}x{} crossings={} max_turn={:.1}deg",
                        scene.width, scene.height, report.crossings, report.max_turn_deg
                    );
                }
            }
        }
    }
}

#[test]
fn emergency_grapheme_rebalance_and_cjk_kinsoku_prevent_orphan_tails() {
    let source = concat!(
        "flowchart TB\n",
        "  A[abcdefghijklmnopqrstuvwx] --> B[abcdefghijklmnopqrstuvw]\n",
        "  B --> C[配置校验（示例）与状态检查？]\n",
        "  A --> C\n",
    );
    let mut det = DeterministicMetrics;
    for width in [160.0, 240.0] {
        let scene = render_flowchart(source, width, Theme::Light, &mut det);
        assert!(!scene.metrics.horizontal_overflow, "w={width}: overflow");
        for id in ["A", "B"] {
            let lines = node_text_lines(&scene, id);
            if lines.len() > 1 {
                let tail = lines.last().unwrap();
                let count = tail.chars().filter(|c| c.is_ascii_alphanumeric()).count();
                assert!(
                    count >= 3,
                    "w={width}: {id} emergency wrap produced orphan `{tail}`: {lines:?}"
                );
            }
        }
        let c_lines = node_text_lines(&scene, "C");
        for line in &c_lines {
            assert!(
                !line.starts_with(['？', '）', '，', '。']),
                "w={width}: CJK forbidden start in {c_lines:?}"
            );
            assert!(
                !line.ends_with(['（', '「']),
                "w={width}: CJK forbidden end in {c_lines:?}"
            );
        }
    }
}
