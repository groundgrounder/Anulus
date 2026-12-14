//! 统一碰撞感知边标签放置：按路由后的真实折线为标签寻找无碰撞胶囊。
//!
//! 候选只取所属边的线段中点与邻近偏移，避免标签漂到相邻无关连线旁。严格模式
//! 用于网格路由的候选筛选；宽松模式逐级放宽，供几何路由在极窄宽度下兜底。

use crate::geometry::segment_intersects;
use crate::{Point, Rect, theme};

/// 流程图标签胶囊的单行高度。
pub(crate) const EDGE_LABEL_HEIGHT: f64 = 22.0;
/// 竖直段标签与线之间的额外净空。
const EDGE_LABEL_SIDE_CLEARANCE: f64 = 7.0;
/// 常规宽度（≥240px）标签边缘到所属边的最大允许距离。
pub(crate) const REGULAR_MAX_DISTANCE: f64 = 17.5;
/// 极窄宽（<240px）放宽模式下标签边缘到所属边的最大允许距离。
const NARROW_MAX_DISTANCE: f64 = 28.0;
/// 宽松模式下水平段标签中心的最大纵向偏移。
const RELAXED_MAX_OFFSET: f64 = 32.0;

/// 一次标签放置的全部输入。`size` 为文字宽度与胶囊高度；`pads` 为按优先级
/// 尝试的水平内边距；`nodes` 中的矩形绝不可压盖；`cards` 为非容器卡片，用于
/// 校验归属视线不穿卡；`center_vertical` 为真时允许无冲突竖直线段优先居中在线上。
pub(crate) struct LabelQuery<'a> {
    pub index: usize,
    pub size: (f64, f64),
    pub pads: &'a [f64],
    pub paths: &'a [Vec<Point>],
    pub nodes: &'a [Rect],
    pub cards: &'a [Rect],
    pub labels: &'a [Rect],
    pub canvas: (f64, f64),
    pub center_vertical: bool,
}

/// 流程图默认的两档内边距：优先 6px 呼吸感，放不下时回退 2px 紧凑胶囊。
pub(crate) const FLOWCHART_PADS: [f64; 2] =
    [theme::EDGE_LABEL_PAD_X, theme::EDGE_LABEL_PAD_X_COMPACT];

/// 严格模式：不压节点、不压其它标签、不跨其它边、避开所属边箭头。
pub(crate) fn place_label(query: &LabelQuery<'_>) -> Option<Rect> {
    let mut fallback = None;
    for &pad in query.pads {
        match best_candidate(query, pad, &STRICT) {
            Some((_, true, rect)) => return Some(rect),
            Some(candidate) if fallback.is_none() => fallback = Some(candidate),
            _ => {}
        }
    }
    fallback.map(|(_, _, rect)| rect)
}

/// 无碰撞模式：先走严格规则，再放宽偏移（仍要求不压节点、不压其它标签、不跨其它边）。
pub(crate) fn place_label_clean(query: &LabelQuery<'_>) -> Option<Rect> {
    if let Some(rect) = place_label(query) {
        return Some(rect);
    }
    let pad = query.pads.last().copied().unwrap_or(0.0);
    best_candidate(query, pad, &WIDE).map(|(_, _, rect)| rect)
}

/// 宽松模式永不失败：先走严格与宽偏移规则，再允许贴近其它边，最后
/// 在所属折线各段中点附近夹紧到画布内。
pub(crate) fn place_label_relaxed(query: &LabelQuery<'_>) -> Rect {
    if let Some(rect) = place_label_clean(query) {
        return rect;
    }
    let pad = query.pads.last().copied().unwrap_or(0.0);
    if let Some((_, _, rect)) = best_candidate(query, pad, &LOOSE) {
        return rect;
    }
    clamped_midpoint(query, pad)
}

/// 路由阶段的标签可行性预判：只看所属折线、节点与软障碍，不看其它边。
pub(crate) fn label_fits(
    path: &[Point],
    size: (f64, f64),
    pads: &[f64],
    nodes: &[Rect],
    cards: &[Rect],
    canvas: (f64, f64),
    center_vertical: bool,
) -> bool {
    let paths = [path.to_vec()];
    let query = LabelQuery {
        index: 0,
        size,
        pads,
        paths: &paths,
        nodes,
        cards,
        labels: &[],
        canvas,
        center_vertical,
    };
    let pad = pads.last().copied().unwrap_or(0.0);
    best_candidate(&query, pad, &WIDE).is_some()
}

/// 路由阶段为带标签边预留标签位：优先按严格模式寻找清晰直线段，失败时再放宽。
#[allow(clippy::too_many_arguments)]
pub(crate) fn reserve_label(
    path: &[Point],
    size: (f64, f64),
    pads: &[f64],
    nodes: &[Rect],
    cards: &[Rect],
    labels: &[Rect],
    canvas: (f64, f64),
    center_vertical: bool,
) -> Option<Rect> {
    let paths = [path.to_vec()];
    let query = LabelQuery {
        index: 0,
        size,
        pads,
        paths: &paths,
        nodes,
        cards,
        labels,
        canvas,
        center_vertical,
    };
    if let Some(rect) = place_label(&query) {
        return Some(rect);
    }
    for &pad in pads {
        if let Some((_, _, rect)) = best_candidate(&query, pad, &WIDE) {
            return Some(rect);
        }
    }
    None
}

/// 预留标签位在全部连线落定后是否仍然有效：不压节点、其它标签，不被其它边穿过，
/// 归属视线不穿越其它边或非容器卡片，且距离所属边在允许上限内。
pub(crate) fn label_still_clear(
    rect: Rect,
    index: usize,
    paths: &[Vec<Point>],
    nodes: &[Rect],
    cards: &[Rect],
    labels: &[Rect],
    canvas_width: f64,
) -> bool {
    let margin = Rect {
        x: rect.x - 2.0,
        y: rect.y - 2.0,
        width: rect.width + 4.0,
        height: rect.height + 4.0,
    };
    let max_dist = max_distance_for(canvas_width);
    !nodes.iter().any(|node| rect.intersects(*node))
        && !labels.iter().any(|label| margin.intersects(*label))
        && !paths.iter().enumerate().any(|(other, path)| {
            other != index
                && path
                    .windows(2)
                    .any(|pair| segment_intersects(pair[0], pair[1], margin))
        })
        && distance_to_path(rect, &paths[index]) <= max_dist + 0.01
        && attribution_clear(rect, index, paths, cards)
}

pub(crate) fn max_distance_for(canvas_width: f64) -> f64 {
    if canvas_width >= 240.0 {
        REGULAR_MAX_DISTANCE
    } else {
        NARROW_MAX_DISTANCE
    }
}

/// 计算胶囊边缘到正交折线最近点的连线 `(p_rect, p_path, dist)`。
pub(crate) fn shortest_connector(rect: Rect, path: &[Point]) -> Option<(Point, Point, f64)> {
    let mut best: Option<(Point, Point, f64)> = None;
    for pair in path.windows(2) {
        let (sx0, sx1) = (pair[0].x.min(pair[1].x), pair[0].x.max(pair[1].x));
        let (sy0, sy1) = (pair[0].y.min(pair[1].y), pair[0].y.max(pair[1].y));
        let (rx0, rx1) = (rect.x, rect.x + rect.width);
        let (ry0, ry1) = (rect.y, rect.y + rect.height);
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
        let p = Point { x: px, y: py };
        let q = Point { x: qx, y: qy };
        let dist = (px - qx).hypot(py - qy);
        if best.is_none_or(|(_, _, old)| dist < old) {
            best = Some((p, q, dist));
        }
    }
    best
}

pub(crate) fn distance_to_path(rect: Rect, path: &[Point]) -> f64 {
    shortest_connector(rect, path).map_or(f64::INFINITY, |(_, _, d)| d)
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

/// 归属视线检查：候选胶囊边缘到所属边最近点的最短连线不得穿越任何其它边或非容器卡片。
pub(crate) fn attribution_clear(
    rect: Rect,
    owner: usize,
    paths: &[Vec<Point>],
    cards: &[Rect],
) -> bool {
    let Some((p_rect, p_seg, dist)) = shortest_connector(rect, &paths[owner]) else {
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
    let crosses_other = paths.iter().enumerate().any(|(other, path)| {
        other != owner
            && path
                .windows(2)
                .any(|pair| segments_intersect(p_rect, end, pair[0], pair[1]))
    });
    if crosses_other {
        return false;
    }
    !cards
        .iter()
        .any(|card| segment_hits_rect_interior(p_rect, end, *card))
}

struct Rules {
    offsets_h: &'static [f64],
    side_extra: &'static [f64],
    avoid_paths: bool,
    avoid_marker: bool,
    /// 严格模式沿用流程图既有评分：线段越长越优先，竖段侧距计入偏移。
    strict_score: bool,
}

const STRICT: Rules = Rules {
    offsets_h: &[0.0, 12.0, -12.0, 22.0, -22.0],
    side_extra: &[0.0],
    avoid_paths: true,
    avoid_marker: true,
    strict_score: true,
};

const WIDE: Rules = Rules {
    offsets_h: &[
        0.0,
        10.0,
        -10.0,
        18.0,
        -18.0,
        24.0,
        -24.0,
        RELAXED_MAX_OFFSET,
        -RELAXED_MAX_OFFSET,
    ],
    side_extra: &[0.0, 5.0, 10.0, 18.0],
    avoid_paths: true,
    avoid_marker: true,
    strict_score: false,
};

const LOOSE: Rules = Rules {
    offsets_h: &[
        0.0,
        10.0,
        -10.0,
        18.0,
        -18.0,
        24.0,
        -24.0,
        RELAXED_MAX_OFFSET,
        -RELAXED_MAX_OFFSET,
    ],
    side_extra: &[0.0, 5.0, 10.0, 18.0],
    avoid_paths: false,
    avoid_marker: false,
    strict_score: false,
};

fn best_candidate(query: &LabelQuery<'_>, pad_x: f64, rules: &Rules) -> Option<(f64, bool, Rect)> {
    let (width, height) = query.size;
    let (canvas_width, canvas_height) = query.canvas;
    let path = &query.paths[query.index];
    let marker = marker_clearance(
        path.last(),
        path.len().checked_sub(2).and_then(|i| path.get(i)),
    );
    let start_marker = marker_clearance(path.first(), path.get(1));
    let mut best: Option<(f64, bool, Rect)> = None;
    for (segment, pair) in path.windows(2).enumerate() {
        let length = (pair[1].x - pair[0].x).abs() + (pair[1].y - pair[0].y).abs();
        let horizontal = (pair[0].y - pair[1].y).abs() < 0.001;
        for fraction in [0.5, 0.35, 0.65, 0.3, 0.7, 0.22, 0.78, 0.15, 0.85] {
            let center = Point {
                x: pair[0].x + (pair[1].x - pair[0].x) * fraction,
                y: pair[0].y + (pair[1].y - pair[0].y) * fraction,
            };
            let mut offsets = Vec::new();
            if horizontal {
                offsets.extend(rules.offsets_h.iter().map(|offset| (0.0, *offset, true)));
            } else {
                if !rules.strict_score || query.center_vertical {
                    offsets.push((0.0, 0.0, true));
                    if query.center_vertical {
                        let half_w = width / 2.0 + pad_x;
                        let s1 = (half_w * 0.40).max(8.0);
                        let s2 = (half_w * 0.66).max(s1 + 2.0);
                        let s3 = (half_w - 4.0).max(s2 + 2.0);
                        for shift in [s1, -s1, s2, -s2, s3, -s3] {
                            offsets.push((shift, 0.0, true));
                        }
                    }
                }
                for extra in rules.side_extra {
                    let side = width / 2.0 + pad_x + EDGE_LABEL_SIDE_CLEARANCE + extra;
                    offsets.push((side, 0.0, false));
                    offsets.push((-side, 0.0, false));
                }
            }
            let max_dist = max_distance_for(canvas_width);
            for (dx, dy, on_line) in offsets {
                let rect = Rect {
                    x: center.x + dx - width / 2.0 - pad_x,
                    y: center.y + dy - height / 2.0,
                    width: width + pad_x * 2.0,
                    height,
                };
                if rect.x < 4.0
                    || rect.x + rect.width > canvas_width - 4.0
                    || rect.y < 4.0
                    || rect.y + rect.height > canvas_height - 4.0
                {
                    continue;
                }
                let dist = distance_to_path(rect, path);
                if dist > max_dist + 0.01 {
                    continue;
                }
                let margin = Rect {
                    x: rect.x - 2.0,
                    y: rect.y - 2.0,
                    width: rect.width + 4.0,
                    height: rect.height + 4.0,
                };
                if query.nodes.iter().any(|node| rect.intersects(*node))
                    || query.labels.iter().any(|label| margin.intersects(*label))
                {
                    continue;
                }
                if !horizontal && !on_line && segment_intersects(pair[0], pair[1], margin) {
                    continue;
                }
                if rules.avoid_marker
                    && (marker.is_some_and(|marker| rect.intersects(marker))
                        || ((!rules.strict_score || query.center_vertical)
                            && start_marker.is_some_and(|marker| rect.intersects(marker))))
                {
                    continue;
                }
                if rules.avoid_paths
                    && query.paths.iter().enumerate().any(|(other, path)| {
                        other != query.index
                            && path
                                .windows(2)
                                .any(|pair| segment_intersects(pair[0], pair[1], margin))
                    })
                {
                    continue;
                }
                if !attribution_clear(rect, query.index, query.paths, query.cards) {
                    continue;
                }
                let offset = dx.abs().max(dy.abs());
                let on_axis = if !horizontal && query.center_vertical {
                    dx.abs() < 0.001
                } else {
                    !horizontal || dy.abs() < 0.001
                };
                let score = if rules.strict_score && !query.center_vertical {
                    -length + (fraction - 0.5).abs() * 30.0 + offset * 1.5 + segment as f64 * 0.01
                } else if rules.strict_score {
                    // 卡片/UML/状态图竖直无冲突段优先居中在线上（dist=0），否则紧贴无阻隔一侧。
                    -length.min(180.0) * 0.6
                        + (fraction - 0.5).abs() * 30.0
                        + dist * 3.5
                        + if !horizontal && dx != 0.0 { 14.0 } else { 0.0 }
                        + segment as f64 * 0.01
                } else {
                    // 放宽模式更看重贴近所属边：偏移代价高于线段长度收益。
                    -length.min(160.0) * 0.5
                        + (fraction - 0.5).abs() * 30.0
                        + dist * 3.5
                        + if !horizontal && dx != 0.0 { 10.0 } else { 0.0 }
                        + segment as f64 * 0.01
                };
                if best.as_ref().is_none_or(|(old, _, _)| score < *old) {
                    best = Some((score, on_axis, rect));
                }
            }
        }
    }
    best
}

fn clamped_midpoint(query: &LabelQuery<'_>, pad_x: f64) -> Rect {
    let (width, height) = query.size;
    let (canvas_width, canvas_height) = query.canvas;
    let path = &query.paths[query.index];
    let mut segments: Vec<(f64, Point)> = path
        .windows(2)
        .flat_map(|pair| {
            let len = (pair[1].x - pair[0].x).abs() + (pair[1].y - pair[0].y).abs();
            [0.5, 0.25, 0.75].into_iter().map(move |t| {
                (
                    len,
                    Point {
                        x: pair[0].x + (pair[1].x - pair[0].x) * t,
                        y: pair[0].y + (pair[1].y - pair[0].y) * t,
                    },
                )
            })
        })
        .collect();
    segments.sort_by(|a, b| b.0.total_cmp(&a.0));
    let longest = segments
        .first()
        .map(|(_, point)| *point)
        .unwrap_or_else(|| path.first().copied().unwrap_or(Point { x: 0.0, y: 0.0 }));
    let w = (width + pad_x * 2.0).min((canvas_width - 8.0).max(8.0));
    let h = height.min((canvas_height - 8.0).max(8.0));
    let clamp = |center: Point| Rect {
        x: (center.x - w / 2.0).clamp(4.0, (canvas_width - 4.0 - w).max(4.0)),
        y: (center.y - h / 2.0).clamp(4.0, (canvas_height - 4.0 - h).max(4.0)),
        width: w,
        height: h,
    };
    let hits_other_path = |rect: Rect| {
        query.paths.iter().enumerate().any(|(other, path)| {
            other != query.index
                && path
                    .windows(2)
                    .any(|pair| segment_intersects(pair[0], pair[1], rect))
        })
    };
    // 先沿折线各段由近及远搜索：优先保持归属视线无阻隔且不压节点、其它标签与其它边。
    for (avoid_paths, check_attr) in [(true, true), (false, true), (false, false)] {
        for ring in 0..=4 {
            let step = f64::from(ring) * 6.0;
            let mut offsets = if ring == 0 {
                vec![(0.0, 0.0)]
            } else {
                vec![
                    (0.0, -step),
                    (0.0, step),
                    (step, 0.0),
                    (-step, 0.0),
                    (step, -step),
                    (-step, -step),
                    (step, step),
                    (-step, step),
                ]
            };
            for &(_, anchor) in &segments {
                for &(dx, dy) in &offsets {
                    let rect = clamp(Point {
                        x: anchor.x + dx,
                        y: anchor.y + dy,
                    });
                    if !query.nodes.iter().any(|node| rect.intersects(*node))
                        && !query.labels.iter().any(|label| rect.intersects(*label))
                        && (!avoid_paths || !hits_other_path(rect))
                        && (!check_attr
                            || attribution_clear(rect, query.index, query.paths, query.cards))
                    {
                        return rect;
                    }
                }
            }
            offsets.clear();
        }
    }
    clamp(longest)
}

/// 箭头三角形的外接矩形；标签不得压盖。
pub(crate) fn marker_clearance(point: Option<&Point>, next: Option<&Point>) -> Option<Rect> {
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
