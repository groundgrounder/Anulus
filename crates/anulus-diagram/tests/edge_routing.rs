//! 带节点连线的 8 类 Mermaid 图型的共享正交布线回归：穿卡、叠线、交叉、标签碰撞、
//! 端口方向、绕远与耗时。全部样本均为公开脱敏文案。

use anulus_diagram::{
    ArchitecturePort, DeterministicMetrics, Diagram, FontMetrics, LayoutOptions, Point, Primitive,
    Rect, Scene, SystemFonts, Theme, layout_architecture, layout_block, layout_c4, layout_class,
    layout_er, layout_graph, layout_requirement, layout_state, parse_diagram,
};
use std::time::Instant;

const ALL_WIDTHS: [f64; 9] = [
    120.0, 160.0, 240.0, 360.0, 480.0, 700.0, 760.0, 900.0, 1100.0,
];
const THEMES: [Theme; 2] = [Theme::Light, Theme::Dark];

const LR_COMPONENTS: &str = include_str!("fixtures/flowchart/lr-components-labels.mmd");
const TD_ROADMAP: &str = include_str!("fixtures/flowchart/td-lr-roadmap.mmd");
const SUBGRAPHS: &str = include_str!("fixtures/flowchart/subgraphs.mmd");
const SUBGRAPHS_TOP: &str = include_str!("fixtures/flowchart/subgraphs-top-level.mmd");
const STATE: &str = include_str!("fixtures/state/parallel-transitions.mmd");
const STATE_COMPOSITE: &str = include_str!("fixtures/state/composite.mmd");
const CLASS: &str = include_str!("fixtures/class/relations-parallel.mmd");
const CLASS_NAMESPACES: &str = include_str!("fixtures/class/namespaces-lr.mmd");
const ER: &str = include_str!("fixtures/er/parallel-relations.mmd");
const C4: &str = include_str!("fixtures/c4/container-relations.mmd");
const ARCHITECTURE: &str = include_str!("fixtures/architecture/ports-groups.mmd");
const BLOCK: &str = include_str!("fixtures/block/cross-grid.mmd");
const REQUIREMENT: &str = include_str!("fixtures/requirement/multi-layer.mmd");

fn render_with_fonts(source: &str, width: f64, theme: Theme, fonts: &mut dyn FontMetrics) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    match parse_diagram(source).unwrap_or_else(|e| panic!("parse failed: {e}")) {
        Diagram::Graph(d) => layout_graph(&d, &options, fonts).unwrap().scene,
        Diagram::State(d) => layout_state(&d, &options, fonts).unwrap(),
        Diagram::Class(d) => layout_class(&d, &options, fonts).unwrap(),
        Diagram::Er(d) => layout_er(&d, &options, fonts).unwrap(),
        Diagram::C4(d) => layout_c4(&d, &options, fonts).unwrap(),
        Diagram::Architecture(d) => layout_architecture(&d, &options, fonts).unwrap(),
        Diagram::Block(d) => layout_block(&d, &options, fonts).unwrap(),
        Diagram::Requirement(d) => layout_requirement(&d, &options, fonts).unwrap(),
        other => panic!("unexpected diagram {other:?}"),
    }
}

fn render(source: &str, width: f64, theme: Theme) -> Scene {
    let mut fonts = DeterministicMetrics;
    render_with_fonts(source, width, theme, &mut fonts)
}

struct Path {
    edge: usize,
    corner_radius: f64,
    points: Vec<Point>,
}

fn paths(scene: &Scene) -> Vec<Path> {
    scene
        .primitives
        .iter()
        .filter_map(|primitive| match primitive {
            // 首尾相接的虚线外框（如 C4 边界）不是连线。
            Primitive::GraphPath {
                edge_id,
                corner_radius,
                points,
                ..
            } if points.len() >= 2 && !same(points[0], points[points.len() - 1]) => Some(Path {
                edge: *edge_id,
                corner_radius: *corner_radius,
                points: points.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// 命中区：排除状态图连线自身的标签/点击区；只覆盖标题栏的容器命中区展开为
/// 完整容器矩形（祖先容器整体豁免，非祖先容器整体避让）。
fn obstacles(scene: &Scene) -> Vec<(Rect, Rect)> {
    let mut frames: Vec<Rect> = Vec::new();
    for primitive in &scene.primitives {
        match primitive {
            Primitive::GraphShape { rect, .. } | Primitive::RoundedRect { rect, .. } => {
                frames.push(*rect)
            }
            Primitive::GraphPath { points, .. }
                if points.len() > 2 && same(points[0], points[points.len() - 1]) =>
            {
                let x0 = points.iter().map(|p| p.x).fold(f64::MAX, f64::min);
                let x1 = points.iter().map(|p| p.x).fold(f64::MIN, f64::max);
                let y0 = points.iter().map(|p| p.y).fold(f64::MAX, f64::min);
                let y1 = points.iter().map(|p| p.y).fold(f64::MIN, f64::max);
                frames.push(Rect {
                    x: x0,
                    y: y0,
                    width: x1 - x0,
                    height: y1 - y0,
                });
            }
            _ => {}
        }
    }
    scene
        .hit_regions
        .iter()
        .filter(|hit| {
            !hit.node_id.rsplit('/').next().is_some_and(|leaf| {
                leaf.starts_with("transition-") || leaf.starts_with("relation-")
            })
        })
        .map(|hit| {
            let header = hit.rect;
            let frame = frames
                .iter()
                .filter(|frame| {
                    (frame.x - header.x).abs() < 1.5
                        && (frame.y - header.y).abs() < 2.0
                        && (frame.width - header.width).abs() < 1.5
                        && frame.height > header.height + 1.0
                })
                .fold(header, |best, frame| {
                    if frame.height > best.height {
                        *frame
                    } else {
                        best
                    }
                });
            (header, frame)
        })
        .collect()
}

fn labels(scene: &Scene) -> Vec<(usize, Rect)> {
    scene
        .primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::LabelBackground { edge_id, rect, .. } => Some((*edge_id, *rect)),
            _ => None,
        })
        .collect()
}

fn contains_point(rect: Rect, point: Point, tolerance: f64) -> bool {
    point.x >= rect.x - tolerance
        && point.x <= rect.x + rect.width + tolerance
        && point.y >= rect.y - tolerance
        && point.y <= rect.y + rect.height + tolerance
}

fn contains_rect(outer: Rect, inner: Rect) -> bool {
    outer != inner
        && inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.width <= outer.x + outer.width + 0.5
        && inner.y + inner.height <= outer.y + outer.height + 0.5
}

fn shrink(rect: Rect, by: f64) -> Rect {
    Rect {
        x: rect.x + by,
        y: rect.y + by,
        width: (rect.width - 2.0 * by).max(0.0),
        height: (rect.height - 2.0 * by).max(0.0),
    }
}

/// 任意斜率线段（含正交与样条采样段）是否穿过矩形内部（贴边与擦角不算）。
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

fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|p| (p[1].x - p[0].x).abs() + (p[1].y - p[0].y).abs())
        .sum()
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

fn segment_hits_rect_interior(a: Point, b: Point, rect: Rect) -> bool {
    let x0 = rect.x + 0.5;
    let y0 = rect.y + 0.5;
    let x1 = rect.x + rect.width - 0.5;
    let y1 = rect.y + rect.height - 0.5;
    if x1 <= x0 || y1 <= y0 {
        return false;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, a.x - x0),
        (dx, x1 - a.x),
        (-dy, a.y - y0),
        (dy, y1 - a.y),
    ] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return false;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return false;
                }
                t0 = t0.max(t);
            } else {
                if t < t0 {
                    return false;
                }
                t1 = t1.min(t);
            }
        }
    }
    t0 <= t1
}

/// 归属视线检查：胶囊边缘到所属边最近点的连线是否穿越任何其它边或非容器卡片。
fn attribution_sightline_clear(
    rect: Rect,
    owner: usize,
    routes: &[Path],
    cards: &[Rect],
) -> (bool, f64) {
    let Some((p_rect, p_seg, dist)) = routes
        .iter()
        .filter(|p| p.edge == owner)
        .filter_map(|p| shortest_connector(rect, &p.points))
        .min_by(|a, b| a.2.total_cmp(&b.2))
    else {
        return (true, f64::INFINITY);
    };
    if dist <= 0.5 {
        return (true, dist);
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
            return (false, dist);
        }
    }
    if cards
        .iter()
        .any(|card| segment_hits_rect_interior(start, end, *card))
    {
        return (false, dist);
    }
    (true, dist)
}

#[derive(Default, Debug)]
struct Report {
    through_cards: usize,
    overlaps: usize,
    crossings: usize,
    label_collisions: usize,
    label_misattributed: usize,
    label_far: usize,
    detours: usize,
    out_of_canvas: usize,
    details: Vec<String>,
}

/// 统一几何核验：端点所在节点与包含端点的祖先容器豁免，其余命中区一律不得穿越；
/// 非共干线边零线段重合；标签不压节点、其它标签与其它边，且紧邻所属边。
fn inspect(scene: &Scene) -> Report {
    let mut report = Report::default();
    let routes = paths(scene);
    let pills = labels(scene);
    let regions = obstacles(scene);
    let nodes: Vec<Rect> = regions.iter().map(|(hit, _)| *hit).collect();
    let frames: Vec<Rect> = regions.iter().map(|(_, frame)| *frame).collect();
    let containers: Vec<bool> = frames
        .iter()
        .map(|rect| frames.iter().any(|other| contains_rect(*rect, *other)))
        .collect();
    for path in &routes {
        for point in &path.points {
            if !(point.x.is_finite()
                && point.y.is_finite()
                && point.x >= -0.5
                && point.y >= -0.5
                && point.x <= scene.width + 0.5
                && point.y <= scene.height + 0.5)
            {
                report.out_of_canvas += 1;
            }
        }
        let (Some(first), Some(last)) = (path.points.first(), path.points.last()) else {
            continue;
        };
        for rect in &frames {
            if contains_point(*rect, *first, 1.5) || contains_point(*rect, *last, 1.5) {
                continue;
            }
            if path
                .points
                .windows(2)
                .any(|pair| segment_hits(pair[0], pair[1], shrink(*rect, 1.0)))
            {
                report.through_cards += 1;
                report
                    .details
                    .push(format!("edge {} crosses {rect:?}", path.edge));
            }
        }
        let manhattan = (first.x - last.x).abs() + (first.y - last.y).abs();
        if length(&path.points) > manhattan * 3.0 + 200.0 {
            report.detours += 1;
            report.details.push(format!("edge {} detours", path.edge));
        }
    }
    let labelled = |edge: usize| pills.iter().any(|(id, _)| *id == edge);
    // 共干线：两条无标签边同源（起点落在同一节点）或同汇（终点落在同一节点）。
    let cards: Vec<Rect> = frames
        .iter()
        .zip(&containers)
        .filter(|(_, container)| !**container)
        .map(|(rect, _)| *rect)
        .collect();
    let same_node = |a: Point, b: Point| {
        same(a, b)
            || cards
                .iter()
                .any(|rect| contains_point(*rect, a, 1.5) && contains_point(*rect, b, 1.5))
    };
    for (i, a) in routes.iter().enumerate() {
        for b in &routes[i + 1..] {
            let trunk = !labelled(a.edge)
                && !labelled(b.edge)
                && (same_node(a.points[0], b.points[0])
                    || same_node(*a.points.last().unwrap(), *b.points.last().unwrap()));
            for (sa_idx, sa) in a.points.windows(2).enumerate() {
                for (sb_idx, sb) in b.points.windows(2).enumerate() {
                    let a_orth =
                        (sa[0].x - sa[1].x).abs() < 0.01 || (sa[0].y - sa[1].y).abs() < 0.01;
                    let b_orth =
                        (sb[0].x - sb[1].x).abs() < 0.01 || (sb[0].y - sb[1].y).abs() < 0.01;
                    if a_orth && b_orth {
                        let ah = (sa[0].y - sa[1].y).abs() < 0.01;
                        let bh = (sb[0].y - sb[1].y).abs() < 0.01;
                        if ah == bh {
                            let shared = if ah {
                                (sa[0].y - sb[0].y).abs() < 0.5
                                    && overlap(sa[0].x, sa[1].x, sb[0].x, sb[1].x) > 1.0
                            } else {
                                (sa[0].x - sb[0].x).abs() < 0.5
                                    && overlap(sa[0].y, sa[1].y, sb[0].y, sb[1].y) > 1.0
                            };
                            if shared && !trunk {
                                report.overlaps += 1;
                                report
                                    .details
                                    .push(format!("edges {} and {} overlap", a.edge, b.edge));
                            }
                            continue;
                        }
                        let (h, v) = if ah { (sa, sb) } else { (sb, sa) };
                        if v[0].x > h[0].x.min(h[1].x) + 0.01
                            && v[0].x < h[0].x.max(h[1].x) - 0.01
                            && h[0].y > v[0].y.min(v[1].y) + 0.01
                            && h[0].y < v[0].y.max(v[1].y) - 0.01
                        {
                            report.crossings += 1;
                        }
                        continue;
                    }
                    // 通用任意斜率线段（样条采样段）：检测共线重叠与真交叉。
                    if sa[0].x.max(sa[1].x) < sb[0].x.min(sb[1].x) - 0.5
                        || sb[0].x.max(sb[1].x) < sa[0].x.min(sa[1].x) - 0.5
                        || sa[0].y.max(sa[1].y) < sb[0].y.min(sb[1].y) - 0.5
                        || sb[0].y.max(sb[1].y) < sa[0].y.min(sa[1].y) - 0.5
                    {
                        continue;
                    }
                    let dax = sa[1].x - sa[0].x;
                    let day = sa[1].y - sa[0].y;
                    let dbx = sb[1].x - sb[0].x;
                    let dby = sb[1].y - sb[0].y;
                    let denom = dax * dby - day * dbx;
                    let la = dax.hypot(day);
                    let lb = dbx.hypot(dby);
                    if la < 1e-6 || lb < 1e-6 {
                        continue;
                    }
                    if denom.abs() <= 1e-3 * la * lb {
                        let (_, d0) = point_to_segment(sb[0], sa[0], sa[1]);
                        let (_, d1) = point_to_segment(sb[1], sa[0], sa[1]);
                        if d0 < 0.5 && d1 < 0.5 {
                            let ux = dax / la;
                            let uy = day / la;
                            let p0 = (sb[0].x - sa[0].x) * ux + (sb[0].y - sa[0].y) * uy;
                            let p1 = (sb[1].x - sa[0].x) * ux + (sb[1].y - sa[0].y) * uy;
                            if overlap(0.0, la, p0, p1) > 1.0 && !trunk {
                                report.overlaps += 1;
                                report
                                    .details
                                    .push(format!("edges {} and {} overlap", a.edge, b.edge));
                            }
                        }
                    } else {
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
                            && orient(sb[0], sb[1], a.points[sa_idx - 1])
                                * orient(sb[0], sb[1], sa[1])
                                < -1e-6;
                        let vertex_b_cross = sb_idx > 0
                            && u.abs() <= eps
                            && t > eps
                            && t < 1.0 - eps
                            && orient(sa[0], sa[1], b.points[sb_idx - 1])
                                * orient(sa[0], sa[1], sb[1])
                                < -1e-6;
                        if strict_interior || vertex_a_cross || vertex_b_cross {
                            report.crossings += 1;
                        }
                    }
                }
            }
        }
    }
    for (index, (edge, rect)) in pills.iter().enumerate() {
        let inner = shrink(*rect, 0.5);
        let hits_node = nodes
            .iter()
            .zip(&containers)
            .any(|(node, container)| !container && inner.intersects(*node));
        let hits_label = pills
            .iter()
            .enumerate()
            .any(|(other, (_, r))| other != index && inner.intersects(*r));
        let hits_path = routes.iter().filter(|p| p.edge != *edge).any(|p| {
            p.points
                .windows(2)
                .any(|pair| segment_hits(pair[0], pair[1], shrink(*rect, 1.0)))
        });
        if hits_node || hits_label || hits_path {
            report.label_collisions += 1;
            report.details.push(format!(
                "label of edge {edge} {rect:?} node={hits_node} label={hits_label} path={hits_path}"
            ));
        }
        let (sightline_ok, near) = attribution_sightline_clear(*rect, *edge, &routes, &cards);
        if !sightline_ok {
            report.label_misattributed += 1;
            report.details.push(format!(
                "label of edge {edge} {rect:?} misattributed (dist={near:.1}px)"
            ));
        }
        let max_dist = if scene.width >= 240.0 { 18.0 } else { 30.0 };
        if near > max_dist {
            report.label_far += 1;
            report
                .details
                .push(format!("label of edge {edge} is {near:.1}px away"));
        }
    }
    report
}

fn same(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5
}

fn overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    a0.max(a1).min(b0.max(b1)) - a0.min(a1).max(b0.min(b1))
}

fn assert_clean(scene: &Scene, context: &str, allow_crossings: bool) -> Report {
    let report = inspect(scene);
    println!(
        "{context}: {report:?} size={}x{}",
        scene.width, scene.height
    );
    assert_eq!(report.out_of_canvas, 0, "{context}: {report:?}");
    assert_eq!(report.through_cards, 0, "{context}: {report:?}");
    assert_eq!(report.overlaps, 0, "{context}: {report:?}");
    assert_eq!(report.label_collisions, 0, "{context}: {report:?}");
    assert_eq!(report.label_misattributed, 0, "{context}: {report:?}");
    assert_eq!(report.label_far, 0, "{context}: {report:?}");
    assert_eq!(report.detours, 0, "{context}: {report:?}");
    if !allow_crossings {
        assert_eq!(report.crossings, 0, "{context}: {report:?}");
    }
    assert!(!scene.metrics.horizontal_overflow, "{context}: overflow");
    assert_eq!(scene.metrics.node_overlaps, 0, "{context}: node overlaps");
    report
}

fn assert_narrow_pragmatic(scene: &Scene, context: &str) -> Report {
    let report = inspect(scene);
    println!(
        "{context} (narrow): {report:?} size={}x{}",
        scene.width, scene.height
    );
    assert_eq!(report.out_of_canvas, 0, "{context}: {report:?}");
    assert_eq!(report.through_cards, 0, "{context}: {report:?}");
    assert_eq!(report.overlaps, 0, "{context}: {report:?}");
    assert_eq!(report.label_misattributed, 0, "{context}: {report:?}");
    assert!(!scene.metrics.horizontal_overflow, "{context}: overflow");
    assert_eq!(scene.metrics.node_overlaps, 0, "{context}: node overlaps");
    report
}

/// 全宽安全不变量：坐标有限、非负且落在画布内。
fn assert_safe(scene: &Scene, width: f64, context: &str) {
    assert_eq!(scene.width, width, "{context}");
    assert!(scene.height.is_finite() && scene.height > 0.0, "{context}");
    let inside = |p: Point| {
        p.x.is_finite()
            && p.y.is_finite()
            && p.x >= -0.5
            && p.y >= -0.5
            && p.x <= scene.width + 0.5
            && p.y <= scene.height + 0.5
    };
    for primitive in &scene.primitives {
        match primitive {
            Primitive::GraphPath { points, .. } => {
                assert!(points.len() >= 2, "{context}: degenerate path");
                for point in points {
                    assert!(inside(*point), "{context}: path point {point:?}");
                }
            }
            Primitive::LabelBackground { rect, .. } => {
                assert!(
                    rect.width > 0. && rect.height > 0.,
                    "{context}: empty label"
                );
                assert!(
                    inside(Point {
                        x: rect.x,
                        y: rect.y
                    }) && inside(Point {
                        x: rect.x + rect.width,
                        y: rect.y + rect.height
                    }),
                    "{context}: label {rect:?}"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn lr_components_with_long_labels_route_without_detours() {
    let Diagram::Graph(graph) = parse_diagram(LR_COMPONENTS).unwrap() else {
        panic!("expected graph");
    };
    assert_eq!(graph.nodes.len(), 13);
    assert_eq!(graph.edges.len(), 10);
    assert!(graph.edges.iter().all(|edge| edge.label.is_some()));
    for theme in THEMES {
        for width in [700.0, 900.0] {
            let mut fonts = DeterministicMetrics;
            let options = LayoutOptions {
                width,
                theme,
                ..LayoutOptions::default()
            };
            let started = Instant::now();
            let result = layout_graph(&graph, &options, &mut fonts).unwrap();
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            let context = format!("lr-components w={width} {theme:?}");
            println!("{context}: layout {elapsed:.1}ms");
            assert!(elapsed < 250.0, "{context}: layout took {elapsed:.1}ms");
            assert_eq!(result.metrics.edge_crossings, 0, "{context}");
            assert_clean(&result.scene, &context, false);
            // 互不相连的分量纵向分块：任意两个分量的节点纵向区间互不交错。
            let rect = |id: &str| {
                result
                    .scene
                    .hit_regions
                    .iter()
                    .find(|hit| hit.node_id == id)
                    .unwrap()
                    .rect
            };
            let span = |ids: &[&str]| {
                let top = ids.iter().map(|id| rect(id).y).fold(f64::MAX, f64::min);
                let bottom = ids
                    .iter()
                    .map(|id| rect(id).y + rect(id).height)
                    .fold(f64::MIN, f64::max);
                (top, bottom)
            };
            let blocks = [
                span(&["A", "B", "C", "D"]),
                span(&["E", "F", "G"]),
                span(&["H", "I", "J"]),
                span(&["K", "L", "M"]),
            ];
            for pair in blocks.windows(2) {
                assert!(
                    pair[0].1 < pair[1].0,
                    "{context}: blocks interleave {blocks:?}"
                );
            }
            // 汇点居中于两条上游支路之间。
            let center = |id: &str| rect(id).y + rect(id).height / 2.0;
            assert!((center("D") - (center("B") + center("C")) / 2.0).abs() < 1.0);
        }
    }
}

#[test]
fn td_roadmap_lr_subgraphs_keep_cross_band_edges_in_corridors() {
    let Diagram::Graph(graph) = parse_diagram(TD_ROADMAP).unwrap() else {
        panic!("expected graph");
    };
    for theme in THEMES {
        for width in [700.0, 900.0] {
            let mut fonts = DeterministicMetrics;
            let options = LayoutOptions {
                width,
                theme,
                ..LayoutOptions::default()
            };
            let started = Instant::now();
            let result = layout_graph(&graph, &options, &mut fonts).unwrap();
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            let context = format!("td-roadmap w={width} {theme:?}");
            println!("{context}: layout {elapsed:.1}ms");
            assert!(elapsed < 250.0, "{context}: layout took {elapsed:.1}ms");
            assert_clean(&result.scene, &context, true);
            let rect = |id: &str| {
                result
                    .scene
                    .hit_regions
                    .iter()
                    .find(|hit| hit.node_id == id)
                    .unwrap()
                    .rect
            };
            // 卡片按折行后的列数分配宽度：不再压成细长竖条。
            for hit in &result.scene.hit_regions {
                if hit.node_id.starts_with('S') {
                    continue;
                }
                assert!(
                    hit.rect.width >= 80.0 && hit.rect.width >= hit.rect.height,
                    "{context}: squeezed card {} {:?}",
                    hit.node_id,
                    hit.rect
                );
            }
            // 子图内的连线不得越过所在子图首带顶缘。
            for (prefix, members) in [("P", 1..=14), ("Q", 1..=7)] {
                let ids: Vec<String> = members.map(|i| format!("{prefix}{i}")).collect();
                let top = ids.iter().map(|id| rect(id).y).fold(f64::MAX, f64::min);
                for edge in &graph.edges {
                    let (from, to) = (&graph.nodes[edge.from].id, &graph.nodes[edge.to].id);
                    if !(from.starts_with(prefix) && to.starts_with(prefix)) {
                        continue;
                    }
                    let path = paths(&result.scene)
                        .into_iter()
                        .find(|path| path.edge == edge.id)
                        .unwrap();
                    let highest = path.points.iter().map(|p| p.y).fold(f64::MAX, f64::min);
                    assert!(
                        highest >= top - 0.5,
                        "{context}: {from}->{to} climbs over the first band ({highest} < {top})"
                    );
                }
            }
        }
    }
}

#[test]
fn subgraph_cross_boundary_edges_avoid_unrelated_cards() {
    let parallel = concat!(
        "flowchart LR\n",
        "  subgraph In [输入区]\n",
        "    a1[采集甲] --> a2[整理甲]\n",
        "    b1[采集乙] --> b2[整理乙]\n",
        "  end\n",
        "  subgraph Out [输出区]\n",
        "    c1[发布甲]\n",
        "    c2[发布乙]\n",
        "    c3[归档]\n",
        "  end\n",
        "  a2 --> c1\n",
        "  b2 --> c2\n",
        "  a2 -->|同步| c3\n",
        "  b2 -->|备份| c3\n",
    );
    for source in [SUBGRAPHS, SUBGRAPHS_TOP, parallel] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(source, width, Theme::Light);
            assert_clean(&scene, &format!("subgraphs w={width}"), true);
        }
        for width in ALL_WIDTHS {
            for theme in THEMES {
                let scene = render(source, width, theme);
                assert_safe(&scene, width, &format!("subgraphs w={width} {theme:?}"));
            }
        }
    }
}

#[test]
fn state_class_er_parallel_relations_stay_separated() {
    for (name, source) in [
        ("state", STATE),
        ("state-composite", STATE_COMPOSITE),
        ("class", CLASS),
        ("class-namespaces", CLASS_NAMESPACES),
        ("er", ER),
    ] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(source, width, Theme::Light);
            assert_clean(&scene, &format!("{name} w={width}"), true);
        }
        for width in ALL_WIDTHS {
            for theme in THEMES {
                let scene = render(source, width, theme);
                assert_safe(&scene, width, &format!("{name} w={width} {theme:?}"));
            }
        }
    }
}

#[test]
fn card_diagrams_route_through_shared_corridors() {
    for (name, source) in [
        ("c4", C4),
        ("architecture", ARCHITECTURE),
        ("block", BLOCK),
        ("requirement", REQUIREMENT),
    ] {
        for width in [480.0, 760.0, 1100.0] {
            let scene = render(source, width, Theme::Light);
            assert_clean(&scene, &format!("{name} w={width}"), true);
        }
        for width in ALL_WIDTHS {
            for theme in THEMES {
                let scene = render(source, width, theme);
                assert_safe(&scene, width, &format!("{name} w={width} {theme:?}"));
            }
        }
    }
}

#[test]
fn architecture_paths_follow_declared_ports() {
    let Diagram::Architecture(diagram) = parse_diagram(ARCHITECTURE).unwrap() else {
        panic!("expected architecture");
    };
    for width in ALL_WIDTHS {
        for theme in THEMES {
            let scene = render(ARCHITECTURE, width, theme);
            let routes = paths(&scene);
            assert_eq!(routes.len(), diagram.edges.len());
            for path in routes {
                let edge = &diagram.edges[path.edge];
                let n = path.points.len();
                let (start, next) = (path.points[0], path.points[1]);
                let (end, before) = (path.points[n - 1], path.points[n - 2]);
                let leaves = |port: ArchitecturePort, from: Point, to: Point| match port {
                    ArchitecturePort::Left => to.x < from.x && (to.y - from.y).abs() < 0.01,
                    ArchitecturePort::Right => to.x > from.x && (to.y - from.y).abs() < 0.01,
                    ArchitecturePort::Top => to.y < from.y && (to.x - from.x).abs() < 0.01,
                    ArchitecturePort::Bottom => to.y > from.y && (to.x - from.x).abs() < 0.01,
                };
                assert!(
                    leaves(edge.from_port, start, next),
                    "w={width} {theme:?} edge {} leaves {:?} wrongly: {:?}",
                    path.edge,
                    edge.from_port,
                    path.points
                );
                assert!(
                    leaves(edge.to_port, end, before),
                    "w={width} {theme:?} edge {} enters {:?} wrongly: {:?}",
                    path.edge,
                    edge.to_port,
                    path.points
                );
            }
        }
    }
}

#[test]
fn repeated_layout_keeps_paths_ports_and_labels() {
    for source in [
        LR_COMPONENTS,
        TD_ROADMAP,
        STATE,
        STATE_COMPOSITE,
        CLASS,
        CLASS_NAMESPACES,
        ER,
        C4,
        ARCHITECTURE,
        BLOCK,
        REQUIREMENT,
        include_str!("fixtures/flowchart/subgraph-lr-edge-cases.mmd"),
    ] {
        let geometry = || {
            let scene = render(source, 700., Theme::Light);
            let routes = paths(&scene)
                .into_iter()
                .map(|p| (p.edge, p.points))
                .collect::<Vec<_>>();
            assert!(!routes.is_empty());
            (routes, labels(&scene))
        };
        let initial = geometry();
        for _ in 1..3 {
            assert_eq!(geometry(), initial);
        }
    }
}

fn check_symbols(
    scene: &Scene,
    gap: f64,
    loop_edge: Option<usize>,
    context: &str,
) -> Result<(), String> {
    let routes = paths(scene);
    let mut ports: Vec<(&str, (bool, bool), Point)> = Vec::new();
    let mut stub = f64::INFINITY;
    let mut spacing = f64::INFINITY;
    for path in &routes {
        let p = &path.points;
        let last = p.len() - 1;
        let orthogonal = path.corner_radius > 0.0;
        if !orthogonal {
            let arc_len: f64 = p
                .windows(2)
                .map(|pair| (pair[1].x - pair[0].x).hypot(pair[1].y - pair[0].y))
                .sum();
            if arc_len < gap - 0.01 {
                return Err(format!("{context}: spline arc length {arc_len} < {gap}"));
            }
        }
        let mut cards = Vec::new();
        for (a, b) in [(p[0], p[1]), (p[last], p[last - 1])] {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let seg_len = dx.hypot(dy);
            if orthogonal {
                stub = stub.min(seg_len);
                if !(dx.abs() < 0.01 || dy.abs() < 0.01) {
                    return Err(format!("{context}: diagonal stub"));
                }
            } else if seg_len < 1e-6 {
                return Err(format!("{context}: degenerate spline endpoint"));
            }
            let vertical = dy.abs() > dx.abs();
            let Some(hit) = scene
                .hit_regions
                .iter()
                .filter(|hit| {
                    !hit.node_id.contains("transition-")
                        && !hit.node_id.contains("relation-")
                        && contains_point(hit.rect, a, 0.5)
                })
                .min_by(|a, b| {
                    (a.rect.width * a.rect.height).total_cmp(&(b.rect.width * b.rect.height))
                })
            else {
                return Err(format!("{context}: detached {a:?}"));
            };
            let side = (vertical, if vertical { dy > 0. } else { dx > 0. });
            for &(id, s, q) in &ports {
                if id == hit.node_id && s == side {
                    spacing = spacing.min((a.x - q.x).hypot(a.y - q.y));
                }
            }
            cards.push(&hit.node_id);
            ports.push((hit.node_id.as_str(), side, a));
            let clearance = if orthogonal {
                if vertical {
                    Rect {
                        x: a.x - 6.,
                        y: if dy > 0. { a.y } else { a.y - gap },
                        width: 12.,
                        height: gap,
                    }
                } else {
                    Rect {
                        x: if dx > 0. { a.x } else { a.x - gap },
                        y: a.y - 6.,
                        width: gap,
                        height: 12.,
                    }
                }
            } else {
                let ux = dx / seg_len;
                let uy = dy / seg_len;
                let p1 = Point {
                    x: a.x + ux * gap,
                    y: a.y + uy * gap,
                };
                let px = -uy * 6.0;
                let py = ux * 6.0;
                let corners = [
                    Point {
                        x: a.x + px,
                        y: a.y + py,
                    },
                    Point {
                        x: a.x - px,
                        y: a.y - py,
                    },
                    Point {
                        x: p1.x + px,
                        y: p1.y + py,
                    },
                    Point {
                        x: p1.x - px,
                        y: p1.y - py,
                    },
                ];
                let min_x = corners.iter().map(|c| c.x).fold(f64::INFINITY, f64::min);
                let max_x = corners
                    .iter()
                    .map(|c| c.x)
                    .fold(f64::NEG_INFINITY, f64::max);
                let min_y = corners.iter().map(|c| c.y).fold(f64::INFINITY, f64::min);
                let max_y = corners
                    .iter()
                    .map(|c| c.y)
                    .fold(f64::NEG_INFINITY, f64::max);
                Rect {
                    x: min_x,
                    y: min_y,
                    width: max_x - min_x,
                    height: max_y - min_y,
                }
            };
            if let Some((edge, r)) = labels(scene)
                .into_iter()
                .find(|(_, r)| r.intersects(clearance))
            {
                return Err(format!(
                    "{context}: symbol {a:?} (clearance {clearance:?}) covered by edge {edge} label {r:?}"
                ));
            }
        }
        if Some(path.edge) == loop_edge {
            if cards[0] != cards[1] {
                return Err(format!("{context}: open loop"));
            }
            if p.len() < 4 || same(p[0], p[last]) {
                return Err(format!("{context}: degenerate loop"));
            }
        }
    }
    if !(stub >= gap - 0.01 && spacing >= gap - 0.01) {
        return Err(format!("{context}: stub {stub}, spacing {spacing}"));
    }
    Ok(())
}

#[test]
fn all_widths_preserve_every_path_label_and_symbol() {
    let mut failures = Vec::new();
    // 公开输入中按边编号列出每个胶囊的归属，基数各算一个，便签虚线也计入路径。
    for (name, source, count, expected, gap, self_loop) in [
        (
            "lr",
            LR_COMPONENTS,
            10,
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9][..],
            0.,
            None,
        ),
        ("roadmap", TD_ROADMAP, 27, &[], 0., None),
        ("subgraph", SUBGRAPHS, 6, &[], 0., None),
        ("state", STATE, 8, &[1, 2, 3, 4, 5, 6], 12., Some(4)),
        ("composite", STATE_COMPOSITE, 16, &[1, 2, 14], 12., None),
        (
            "class",
            CLASS,
            7,
            &[0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 5, 6],
            20.,
            Some(6),
        ),
        (
            "namespace",
            CLASS_NAMESPACES,
            5,
            &[1, 2, 3, 4],
            20.,
            Some(4),
        ),
        ("er", ER, 6, &[0, 1, 2, 3, 4, 5], 20., Some(5)),
        ("c4", C4, 9, &[0, 1, 2, 3, 4, 5, 6, 7, 8], 0., None),
        ("architecture", ARCHITECTURE, 10, &[], 0., None),
        ("block", BLOCK, 10, &[1, 3, 6, 8], 0., None),
        (
            "requirement",
            REQUIREMENT,
            9,
            &[0, 1, 2, 3, 4, 5, 6, 7, 8],
            0.,
            None,
        ),
    ] {
        // 流程图使用稳定 ID，其余公开样本按绘制序号编号。
        let mut expected_ids: Vec<_> = match parse_diagram(source).unwrap() {
            Diagram::Graph(g) => g.edges.iter().filter(|e| e.visible).map(|e| e.id).collect(),
            _ => (0..count).collect(),
        };
        assert_eq!(expected_ids.len(), count);
        let mut expected_owners: Vec<_> = expected.iter().map(|&i| expected_ids[i]).collect();
        expected_ids.sort_unstable();
        expected_owners.sort_unstable();
        for width in ALL_WIDTHS {
            for theme in THEMES {
                let started = Instant::now();
                let scene = render(source, width, theme);
                let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
                let context = format!("matrix {name} {width} {theme:?}");
                assert_safe(&scene, width, &context);
                let report = inspect(&scene);
                if std::env::var_os("ANULUS_DUMP_MATRIX").is_some() {
                    println!(
                        "CSV,{name},{width},{theme:?},{elapsed_ms:.2},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                        report.through_cards,
                        report.overlaps,
                        report.label_collisions,
                        report.label_misattributed,
                        report.label_far,
                        report.detours,
                        report.out_of_canvas,
                        scene.metrics.node_overlaps,
                        scene.metrics.horizontal_overflow,
                        report.crossings,
                        paths(&scene).len(),
                        labels(&scene).len(),
                        scene.height
                    );
                }
                let base_bad = report.out_of_canvas > 0
                    || report.through_cards > 0
                    || report.overlaps > 0
                    || report.label_misattributed > 0
                    || scene.metrics.horizontal_overflow
                    || scene.metrics.node_overlaps > 0;
                let strict_bad = width >= 240.0
                    && (report.label_collisions > 0 || report.label_far > 0 || report.detours > 0);
                if base_bad || strict_bad {
                    failures.push(format!(
                        "{context} ({}x{}): {report:?}",
                        scene.width, scene.height
                    ));
                }
                let mut ids: Vec<_> = paths(&scene).iter().map(|p| p.edge).collect();
                ids.sort_unstable();
                if ids != expected_ids {
                    failures.push(format!("{context}: edge ids mismatch"));
                }
                let mut owners: Vec<_> = labels(&scene).iter().map(|(e, _)| *e).collect();
                owners.sort_unstable();
                if owners != expected_owners {
                    failures.push(format!("{context}: label owners mismatch"));
                }
                if width >= 240.0 {
                    for (header, frame) in obstacles(&scene) {
                        if header != frame
                            && labels(&scene).iter().any(|(_, r)| header.intersects(*r))
                        {
                            failures.push(format!("{context}: container title covered"));
                        }
                    }
                    if gap > 0.
                        && let Err(err) = check_symbols(&scene, gap, self_loop, &context)
                    {
                        failures.push(err);
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "matrix failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn narrow_relation_keeps_all_wrapped_text() {
    let source =
        "block-beta\ncolumns 1\na[\"输入\"]\nb[\"输出\"]\na -- \"处理完成后再提交\" --> b\n";
    let scene = render(source, 136., Theme::Light);
    assert_clean(&scene, "wrapped block", true);
    assert_safe(&scene, 136., "wrapped block");
    let pills = labels(&scene);
    assert_eq!(pills.len(), 1);
    let rect = pills[0].1;
    let content: String = scene
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(t) if rect.contains(t.baseline) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(content, "处理完成后再提交");
}

fn hit_rect(scene: &Scene, id: &str) -> Rect {
    scene
        .hit_regions
        .iter()
        .find(|hit| {
            hit.node_id == id
                || hit.node_id.ends_with(&format!("/{id}"))
                || hit.node_id == format!("class-{id}")
                || hit.node_id == format!("state-{id}")
        })
        .unwrap_or_else(|| panic!("missing hit region {id}"))
        .rect
}

fn path_by_edge(scene: &Scene, edge: usize) -> Vec<Point> {
    paths(scene)
        .into_iter()
        .find(|p| p.edge == edge)
        .unwrap_or_else(|| panic!("missing path for edge {edge}"))
        .points
}

#[test]
fn container_top_child_routes_straight_down_without_outer_detour() {
    // 合成用例：容器正上方节点连入容器内正下方子卡片时直走 (Bottom, Top)。
    let synthetic = concat!(
        "C4Container\n",
        "  Person(user, \"用户\", \"发起请求\")\n",
        "  System_Boundary(sys, \"系统边界\") {\n",
        "    Container(app, \"主服务\", \"Rust\", \"处理请求\")\n",
        "  }\n",
        "  Rel(user, app, \"请求\", \"HTTPS\")\n",
    );
    let scene = render(synthetic, 700.0, Theme::Light);
    assert_clean(&scene, "synthetic c4 straight down", false);
    let pts = path_by_edge(&scene, 0);
    assert!(
        pts[1].y > pts[0].y && (pts[1].x - pts[0].x).abs() < 0.01,
        "synthetic user->app must exit Bottom: {pts:?}"
    );
    let last = pts.len() - 1;
    assert!(
        pts[last - 1].y < pts[last].y && (pts[last - 1].x - pts[last].x).abs() < 0.01,
        "synthetic user->app must enter Top: {pts:?}"
    );
    let user = hit_rect(&scene, "user");
    let app = hit_rect(&scene, "app");
    let min_x = pts.iter().map(|p| p.x).fold(f64::MAX, f64::min);
    let max_x = pts.iter().map(|p| p.x).fold(f64::MIN, f64::max);
    assert!(
        min_x >= user.x.min(app.x) - 24.0
            && max_x <= (user.x + user.width).max(app.x + app.width) + 24.0,
        "synthetic user->app detoured outside envelope: {pts:?}"
    );

    // c4/container-relations.mmd 760px：reader -> web (0) 与 staff <-> api (8) 均为源底出、目标顶入。
    let c4_760 = render(C4, 760.0, Theme::Light);
    assert_clean(&c4_760, "c4 760", true);
    let reader = hit_rect(&c4_760, "reader");
    let staff = hit_rect(&c4_760, "staff");
    let web = hit_rect(&c4_760, "web");
    let api = hit_rect(&c4_760, "api");
    for (edge_idx, name, src, dst) in [
        (0usize, "reader->web", reader, web),
        (8usize, "staff->api", staff, api),
    ] {
        let p = path_by_edge(&c4_760, edge_idx);
        let n = p.len();
        assert!(
            p[1].y > p[0].y && (p[1].x - p[0].x).abs() < 0.01,
            "c4 760 {name} must exit Bottom: {p:?}"
        );
        assert!(
            p[n - 2].y < p[n - 1].y && (p[n - 2].x - p[n - 1].x).abs() < 0.01,
            "c4 760 {name} must enter Top: {p:?}"
        );
        let lo_x = p.iter().map(|pt| pt.x).fold(f64::MAX, f64::min);
        let hi_x = p.iter().map(|pt| pt.x).fold(f64::MIN, f64::max);
        assert!(
            lo_x >= src.x.min(dst.x) - 36.0
                && hi_x <= (src.x + src.width).max(dst.x + dst.width) + 36.0,
            "c4 760 {name} made outer detour: {p:?}"
        );
    }

    // c4/container-relations.mmd 240px：staff -> web (1) 最高点不高于 reader 顶缘。
    let c4_240 = render(C4, 240.0, Theme::Light);
    assert_clean(&c4_240, "c4 240", true);
    let reader_240 = hit_rect(&c4_240, "reader");
    let staff_web = path_by_edge(&c4_240, 1);
    let highest_sw = staff_web.iter().map(|p| p.y).fold(f64::MAX, f64::min);
    assert!(
        highest_sw >= reader_240.y - 0.5,
        "c4 240 staff->web climbs above reader top ({highest_sw} < {})",
        reader_240.y
    );

    // block/cross-grid.mmd 160px：src -> clean (2) 最高点不高于 src 顶缘。
    let block_160 = render(BLOCK, 160.0, Theme::Light);
    assert_narrow_pragmatic(&block_160, "block 160");
    let src_160 = hit_rect(&block_160, "src");
    let src_clean = path_by_edge(&block_160, 2);
    let highest_sc = src_clean.iter().map(|p| p.y).fold(f64::MAX, f64::min);
    assert!(
        highest_sc >= src_160.y - 0.5,
        "block 160 src->clean climbs above src top ({highest_sc} < {})",
        src_160.y
    );
}

#[test]
fn labels_preserve_unobstructed_attribution_sightlines() {
    for width in [160.0, 240.0, 480.0, 760.0] {
        let scene = render(STATE, width, Theme::Light);
        let report = inspect(&scene);
        assert_eq!(report.label_misattributed, 0, "state w={width}: {report:?}");
        // 边 1（提交审核材料）与边 2（退回修改意见）胶囊均清晰归属所属边。
        let pills = labels(&scene);
        assert!(pills.iter().any(|(e, _)| *e == 1));
        assert!(pills.iter().any(|(e, _)| *e == 2));
    }
    for width in [160.0, 480.0, 760.0] {
        let scene = render(BLOCK, width, Theme::Light);
        let report = inspect(&scene);
        assert_eq!(report.label_misattributed, 0, "block w={width}: {report:?}");
    }
}

#[test]
fn architecture_respects_2d_port_topology_and_short_routes() {
    // 08c 基线 10 条边总长（700/760/900）：4823.4 / 4317.0 / 4460.1。
    for (width, baseline_len) in [(700.0, 4823.4), (760.0, 4317.0), (900.0, 4460.1)] {
        let scene = render(ARCHITECTURE, width, Theme::Light);
        assert_clean(&scene, &format!("arch 2d w={width}"), true);
        let gateway = hit_rect(&scene, "gateway");
        let auth = hit_rect(&scene, "auth");
        let queue = hit_rect(&scene, "queue");
        let worker = hit_rect(&scene, "worker");
        let edge = hit_rect(&scene, "edge");
        let core = hit_rect(&scene, "core");
        assert!(
            gateway.x < auth.x,
            "arch w={width}: gateway {gateway:?} should be left of auth {auth:?}"
        );
        assert!(
            queue.x < worker.x,
            "arch w={width}: queue {queue:?} should be left of worker {worker:?}"
        );
        assert!(
            edge.y < core.y,
            "arch w={width}: edge {edge:?} should be above core {core:?}"
        );
        let routes = paths(&scene);
        let total_len: f64 = routes.iter().map(|p| length(&p.points)).sum();
        let reduction = 1.0 - total_len / baseline_len;
        println!(
            "arch w={width}: total_len={total_len:.1} vs 08c={baseline_len:.1} (reduction={:.1}%)",
            reduction * 100.0
        );
        assert!(
            total_len <= baseline_len * 0.70,
            "arch w={width}: total_len {total_len:.1} did not drop >=30% vs {baseline_len:.1}"
        );
        // 零 270° 倒车绕行（单条边折点数不超过 5 个拐点，即 6 个顶点）。
        for route in &routes {
            assert!(
                route.points.len() <= 6,
                "arch w={width}: edge {} has excessive bends ({}): {:?}",
                route.edge,
                route.points.len(),
                route.points
            );
        }
    }
}

#[test]
fn td_roadmap_900_keeps_phase_two_in_one_band_and_700_in_two_bands() {
    let scene_900 = render(TD_ROADMAP, 900.0, Theme::Light);
    assert_clean(&scene_900, "roadmap 900 one band", true);
    let q: Vec<Rect> = (1..=7)
        .map(|i| hit_rect(&scene_900, &format!("Q{i}")))
        .collect();
    let r: Vec<Rect> = (1..=4)
        .map(|i| hit_rect(&scene_900, &format!("R{i}")))
        .collect();
    // 900px 阶段二 8 列单带水平并行汇合：Q1..Q7 x 严格递增，R1..R4 x 严格递增且与 Q1..Q7 同处一条横向带。
    for pair in q.windows(2) {
        assert!(
            pair[0].x + pair[0].width < pair[1].x,
            "roadmap 900 Q not single horizontal band: {q:?}"
        );
    }
    for pair in r.windows(2) {
        assert!(
            pair[0].x + pair[0].width < pair[1].x,
            "roadmap 900 R not single horizontal band: {r:?}"
        );
    }
    assert!(
        r[3].x + r[3].width < q[3].x,
        "roadmap 900 R4 should sit left of merge Q4: r4={:?} q4={:?}",
        r[3],
        q[3]
    );
    // 单行可读检查：每张普通卡片内仅 1 行文字且宽 >= 80 && 宽 >= 高。
    for hit in &scene_900.hit_regions {
        if hit.node_id.starts_with('S') {
            continue;
        }
        assert!(
            hit.rect.width >= 80.0 && hit.rect.width >= hit.rect.height,
            "roadmap 900 card {} squeezed: {:?}",
            hit.node_id,
            hit.rect
        );
        let lines = scene_900
            .primitives
            .iter()
            .filter(|p| matches!(p, Primitive::Text(t) if hit.rect.contains(t.baseline)))
            .count();
        assert_eq!(
            lines, 1,
            "roadmap 900 card {} wrapped into {lines} lines",
            hit.node_id
        );
    }

    // 700px 阶段二自然折成 2 带：Q5 落在 Q1 下方新带。
    let scene_700 = render(TD_ROADMAP, 700.0, Theme::Light);
    assert_clean(&scene_700, "roadmap 700 two bands", true);
    let q1_700 = hit_rect(&scene_700, "Q1");
    let q5_700 = hit_rect(&scene_700, "Q5");
    assert!(
        q5_700.y > q1_700.y + q1_700.height,
        "roadmap 700 should wrap phase 2 into 2 bands: Q1={q1_700:?} Q5={q5_700:?}"
    );
}

#[test]
fn class_self_loop_yields_neighbor_channel_for_direct_relation() {
    for width in [760.0, 900.0] {
        let scene = render(CLASS, width, Theme::Light);
        assert_clean(&scene, &format!("class loop w={width}"), true);
        let member = hit_rect(&scene, "Member");
        let loan = hit_rect(&scene, "Loan");
        let self_loop = path_by_edge(&scene, 6);
        let member_loan = path_by_edge(&scene, 2);
        // 若 Member 与 Loan 同行左右相邻，则 Loan 自环应避开面向 Member 的通道。
        let same_row = (member.y - loan.y).abs() < member.height.max(loan.height);
        if same_row && member.x < loan.x {
            assert!(
                self_loop[1].x >= loan.x + loan.width - 0.5,
                "class w={width}: Loan self-loop occupies Member<->Loan left channel: {self_loop:?}"
            );
            let highest_ml = member_loan.iter().map(|p| p.y).fold(f64::MAX, f64::min);
            assert!(
                highest_ml >= member.y.min(loan.y) - 0.5,
                "class w={width}: Member->Loan climbs over cards ({highest_ml} < {})",
                member.y.min(loan.y)
            );
        }
    }
}

#[test]
fn requirement_layers_reduce_crossings_and_detours() {
    for (width, baseline_len) in [(700.0, 4379.8), (760.0, 4067.5)] {
        let scene = render(REQUIREMENT, width, Theme::Light);
        let report = assert_clean(&scene, &format!("req w={width}"), true);
        let total_len: f64 = paths(&scene).iter().map(|p| length(&p.points)).sum();
        println!(
            "requirement w={width}: crossings={} (08c=2), total_len={total_len:.1} (08c={baseline_len:.1})",
            report.crossings
        );
        assert!(
            report.crossings < 2,
            "requirement w={width}: crossings {} did not drop below 08c (2)",
            report.crossings
        );
        assert!(
            total_len < baseline_len,
            "requirement w={width}: total_len {total_len:.1} did not drop vs 08c {baseline_len:.1}"
        );
        let engine = hit_rect(&scene, "engine");
        let bench = hit_rect(&scene, "bench");
        let edge_el = path_by_edge(&scene, 2); // engine - satisfies -> latency
        let highest_el = edge_el.iter().map(|p| p.y).fold(f64::MAX, f64::min);
        assert!(
            highest_el >= engine.y.min(bench.y) - 0.5,
            "requirement w={width}: engine->latency climbs over row 0 ({highest_el} < {})",
            engine.y.min(bench.y)
        );
    }
}

#[test]
fn narrow_widths_avoid_height_blowup_and_broken_words() {
    let check_with = |label: &str, fonts: &mut dyn FontMetrics| {
        let c4_120 = render_with_fonts(C4, 120.0, Theme::Light, fonts);
        let block_120 = render_with_fonts(BLOCK, 120.0, Theme::Light, fonts);
        let state_120 = render_with_fonts(STATE, 120.0, Theme::Light, fonts);
        let ns_160 = render_with_fonts(CLASS_NAMESPACES, 160.0, Theme::Light, fonts);
        let req_120 = render_with_fonts(REQUIREMENT, 120.0, Theme::Light, fonts);
        println!(
            "narrow heights ({label}): c4_120={:.1} block_120={:.1} state_120={:.1} ns_160={:.1} req_120={:.1}",
            c4_120.height, block_120.height, state_120.height, ns_160.height, req_120.height
        );
        assert!(
            c4_120.height <= 1550.0,
            "{label}: c4 120 height {} > 1550",
            c4_120.height
        );
        assert!(
            block_120.height <= 780.0,
            "{label}: block 120 height {} > 780",
            block_120.height
        );
        assert!(
            state_120.height <= 880.0,
            "{label}: state 120 height {} > 880",
            state_120.height
        );
        assert!(
            ns_160.height <= 1020.0,
            "{label}: class/namespaces 160 height {} > 1020",
            ns_160.height
        );
        let ns_texts: Vec<&str> = ns_160
            .primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect();
        for token in ["Gateway", "forwards", "implements"] {
            assert!(
                ns_texts.iter().any(|t| t.contains(token)),
                "{label}: class/namespaces 160 broke word `{token}`: {ns_texts:?}"
            );
        }
        // 单列窄宽边标签不得被压出单字母残行（如 `[HTTP` / `S]` 或 `«satisfi` / `es»`）。
        for (tag, scene) in [("c4_120", &c4_120), ("req_120", &req_120)] {
            for (_, pill) in labels(scene) {
                for prim in &scene.primitives {
                    if let Primitive::Text(t) = prim
                        && pill.contains(t.baseline)
                    {
                        let trimmed = t.text.trim();
                        assert!(
                            !trimmed.contains("[HTTP") || trimmed.contains("[HTTPS]"),
                            "{label} {tag}: broken HTTPS fragment `{trimmed}`"
                        );
                        assert!(
                            trimmed != "S]" && trimmed != "es»" && trimmed != "s»",
                            "{label} {tag}: single-fragment orphan `{trimmed}`"
                        );
                    }
                }
            }
        }
    };

    let mut det = DeterministicMetrics;
    check_with("deterministic", &mut det);
    if let Ok(mut sys) = SystemFonts::new() {
        check_with("system-fonts", &mut sys);
    }
}
