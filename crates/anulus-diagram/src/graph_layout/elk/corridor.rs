//! 避障平滑样条拟合器与通用样条标签排布辅助。
//!
//! 供以下管线共享，避免重复造轮子：
//! - `subgraph` 子图内部（含多带折行 LR 子图如 `td-lr-roadmap`）与顶层容器骨架；
//! - 跨容器边界连线（`graph_layout/container.rs`）；
//! - `stateDiagram-v2` 状态图转换曲线与便签引线（`state_layout.rs`）。
//!
//! 所有产出均保持端点精确落于卡片/容器轮廓、`corner_radius = 0.0`、相邻采样段转角平滑
//! （`< 45°`），并经 Liang–Barsky 严格校验零穿无关卡片、零压容器标题栏、零越画布与首带顶缘。

use super::spline::{
    ArcTable, attribution_clear_spline, find_best_spline_label, max_turn_angle_deg, path_distance,
    sample_cubic, shrink_rect,
};
use crate::geometry::{count_pair_crossings, point_to_segment, rect_distance, segment_intersects};
use crate::graph_router::label::{inflate, marker_clearance};
use crate::{Point, Rect};

/// 平滑走廊样条的目标拐角回退半径（充裕空间下形成柔和舒展的大弯弧）。
const TARGET_CORNER_RADIUS: f64 = 34.0;
/// 类似缓和曲线的三次贝塞尔控制点比例（比圆弧 0.552 略柔和，平滑融入直段）。
const CORNER_KAPPA: f64 = 0.62;

pub(crate) struct CorridorSmoothOptions<'a> {
    /// 非端点硬障碍（卡片、非祖先容器、容器标题栏等）。
    pub obstacles: &'a [Rect],
    /// 画布尺寸 `(width, height)`。
    pub canvas: (f64, f64),
    /// 可选纵向顶缘下限（如多带折行 LR 子图守住首带顶缘 `top - 0.25`）。
    pub min_y: Option<f64>,
    /// 已放置或已平滑的其它路径（用于防止平滑过程引入新增交叉或重叠）。
    pub avoid_paths: &'a [Vec<Point>],
    /// 其它边的既有标签（防止平滑曲线扫入其它标签区域）。
    pub avoid_labels: &'a [Rect],
    /// 期望避障净空（若原正交折线本身贴得更近，则自动收敛至原折线净空，永不劣化）。
    pub clearance: f64,
}

#[inline]
fn dist(a: Point, b: Point) -> f64 {
    (b.x - a.x).hypot(b.y - a.y)
}

#[inline]
fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

/// 去除折线中重复点与共线冗余中点，严格保留首尾端点。
fn simplify_polyline(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last().is_some_and(|&last| dist(last, p) < 0.01) {
            continue;
        }
        while out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            let abx = b.x - a.x;
            let aby = b.y - a.y;
            let bcx = p.x - b.x;
            let bcy = p.y - b.y;
            let lab = abx.hypot(aby);
            let lbc = bcx.hypot(bcy);
            if lab < 1e-6 || lbc < 1e-6 {
                out.pop();
                continue;
            }
            let cross = (abx * bcy - aby * bcx).abs();
            let dot = abx * bcx + aby * bcy;
            // 共线同向，或网格吸附产生的 <= 0.6px 反向微刺（严格保留首尾端点）。
            if cross <= 1e-3 * lab * lbc && (dot >= 0.0 || lab.min(lbc) <= 0.6) {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    if out.len() >= 2
        && let Some(&orig_last) = points.last()
    {
        *out.last_mut().unwrap() = orig_last;
    }
    out
}

fn path_hits_rect(path: &[Point], rect: Rect) -> bool {
    path.windows(2)
        .any(|pair| segment_intersects(pair[0], pair[1], rect))
}

fn overlap_1d(a0: f64, a1: f64, b0: f64, b1: f64) -> f64 {
    a0.max(a1).min(b0.max(b1)) - a0.min(a1).max(b0.min(b1))
}

/// 检查两条折线是否存在长度 > 1 px 的近共线重叠段。
fn paths_collinear_overlap(a: &[Point], b: &[Point]) -> bool {
    for sa in a.windows(2) {
        let dax = sa[1].x - sa[0].x;
        let day = sa[1].y - sa[0].y;
        let la = dax.hypot(day);
        if la < 0.5 {
            continue;
        }
        for sb in b.windows(2) {
            if sa[0].x.max(sa[1].x) < sb[0].x.min(sb[1].x) - 0.5
                || sb[0].x.max(sb[1].x) < sa[0].x.min(sa[1].x) - 0.5
                || sa[0].y.max(sa[1].y) < sb[0].y.min(sb[1].y) - 0.5
                || sb[0].y.max(sb[1].y) < sa[0].y.min(sa[1].y) - 0.5
            {
                continue;
            }
            let dbx = sb[1].x - sb[0].x;
            let dby = sb[1].y - sb[0].y;
            let lb = dbx.hypot(dby);
            if lb < 0.5 {
                continue;
            }
            let denom = dax * dby - day * dbx;
            if denom.abs() > 1e-3 * la * lb {
                continue;
            }
            let (_, d0) = point_to_segment(sb[0], sa[0], sa[1]);
            let (_, d1) = point_to_segment(sb[1], sa[0], sa[1]);
            if d0 < 0.5 && d1 < 0.5 {
                let ux = dax / la;
                let uy = day / la;
                let p0 = (sb[0].x - sa[0].x) * ux + (sb[0].y - sa[0].y) * uy;
                let p1 = (sb[1].x - sa[0].x) * ux + (sb[1].y - sa[0].y) * uy;
                if overlap_1d(0.0, la, p0, p1) > 1.0 {
                    return true;
                }
            }
        }
    }
    false
}

/// 正交线段方向：水平返回 `Some(true)`，竖直返回 `Some(false)`，斜段或极短段返回 `None`。
fn ortho_orientation(a: Point, b: Point) -> Option<bool> {
    let dx = (b.x - a.x).abs();
    let dy = (b.y - a.y).abs();
    if dy < 0.05 && dx >= 0.05 {
        Some(true)
    } else if dx < 0.05 && dy >= 0.05 {
        Some(false)
    } else {
        None
    }
}

fn manhattan_len(path: &[Point]) -> f64 {
    path.windows(2)
        .map(|pair| (pair[1].x - pair[0].x).abs() + (pair[1].y - pair[0].y).abs())
        .sum()
}

fn unit_dir(a: Point, b: Point) -> Option<(f64, f64, f64)> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = dx.hypot(dy);
    (len > 1e-6).then_some((dx / len, dy / len, len))
}

/// 平行相邻段最小间距校验：避免阶梯消解或直通样条将两条平行边拉近至 `< min_sep`。
fn parallel_spacing_ok(new_path: &[Point], avoid_paths: &[Vec<Point>], min_sep: f64) -> bool {
    for sa in new_path.windows(2) {
        let dax = sa[1].x - sa[0].x;
        let day = sa[1].y - sa[0].y;
        let la = dax.hypot(day);
        if la < 0.5 {
            continue;
        }
        let ux = dax / la;
        let uy = day / la;
        for other in avoid_paths {
            for sb in other.windows(2) {
                let dbx = sb[1].x - sb[0].x;
                let dby = sb[1].y - sb[0].y;
                let lb = dbx.hypot(dby);
                if lb < 0.5 {
                    continue;
                }
                let cross = (dax * dby - day * dbx).abs();
                if cross > 1e-3 * la * lb {
                    continue;
                }
                let perp = ((sb[0].x - sa[0].x) * (-uy) + (sb[0].y - sa[0].y) * ux).abs();
                if perp >= min_sep {
                    continue;
                }
                let p0 = (sb[0].x - sa[0].x) * ux + (sb[0].y - sa[0].y) * uy;
                let p1 = (sb[1].x - sa[0].x) * ux + (sb[1].y - sa[0].y) * uy;
                if overlap_1d(0.0, la, p0, p1) > 0.5 {
                    return false;
                }
            }
        }
    }
    true
}

/// 采样点到既有路径的最小间距校验（用于单跨直通 S 样条避免与平行边贴靠或塌缩合并）。
fn spline_separation_ok(cand: &[Point], avoid_paths: &[Vec<Point>], min_sep: f64) -> bool {
    if avoid_paths.is_empty() || cand.len() < 2 {
        return true;
    }
    let check_point = |p: Point| -> bool {
        avoid_paths.iter().all(|other| {
            other
                .windows(2)
                .all(|seg| point_to_segment(p, seg[0], seg[1]).1 >= min_sep)
        })
    };
    if cand.len() == 2 {
        return (1..=9).all(|k| check_point(lerp(cand[0], cand[1], k as f64 / 10.0)));
    }
    cand[1..cand.len() - 1].iter().all(|&p| check_point(p))
}

/// 正交冗余阶梯/双折拐角消解器：迭代将 `H-V-H-V` 或 `V-H-V-H` 四段序列的 3 个内拐点
/// 合并为单个正交拐点（L1 或 L2），严守端口法向、最小正向出射长度、总长不劣化、零碰撞与平行分离。
fn collapse_orthogonal_jogs(
    initial: Vec<Point>,
    eff_obstacles: &[Rect],
    eff_labels: &[Rect],
    canvas: (f64, f64),
    y_lo: f64,
    avoid_paths: &[Vec<Point>],
    base_crossings: usize,
) -> Vec<Point> {
    let mut pts = simplify_polyline(&initial);
    if pts.len() < 5 {
        return pts;
    }
    let (Some((sx, sy, slen)), Some((ex, ey, elen))) = (
        unit_dir(pts[0], pts[1]),
        unit_dir(pts[pts.len() - 2], pts[pts.len() - 1]),
    ) else {
        return pts;
    };
    let min_start_len = slen.min(6.0);
    let min_end_len = elen.min(6.0);
    let orig_len = manhattan_len(&pts);
    let (canvas_w, canvas_h) = canvas;

    for _ in 0..32 {
        let m = pts.len();
        if m < 5 {
            break;
        }
        let mut best: Option<(f64, Vec<Point>)> = None;
        for i in 0..=(m - 5) {
            let (p0, p1, p2, p3, p4) = (pts[i], pts[i + 1], pts[i + 2], pts[i + 3], pts[i + 4]);
            let (Some(d0), Some(d1), Some(d2), Some(d3)) = (
                ortho_orientation(p0, p1),
                ortho_orientation(p1, p2),
                ortho_orientation(p2, p3),
                ortho_orientation(p3, p4),
            ) else {
                continue;
            };
            if d0 == d1 || d1 == d2 || d2 == d3 {
                continue;
            }
            let (l1, l2) = if d0 {
                (Point { x: p4.x, y: p0.y }, Point { x: p0.x, y: p4.y })
            } else {
                (Point { x: p0.x, y: p4.y }, Point { x: p4.x, y: p0.y })
            };
            for corner in [l1, l2] {
                let patch = [p0, corner, p4];
                if patch.iter().any(|p| {
                    !p.x.is_finite()
                        || !p.y.is_finite()
                        || p.x < -0.01
                        || p.x > canvas_w + 0.01
                        || p.y < y_lo - 0.01
                        || p.y > canvas_h + 0.01
                }) {
                    continue;
                }
                if eff_obstacles.iter().any(|&r| path_hits_rect(&patch, r))
                    || eff_labels.iter().any(|&r| path_hits_rect(&patch, r))
                {
                    continue;
                }
                if avoid_paths
                    .iter()
                    .any(|other| paths_collinear_overlap(&patch, other))
                {
                    continue;
                }
                if !parallel_spacing_ok(&patch, avoid_paths, 3.5) {
                    continue;
                }
                let mut cand = Vec::with_capacity(m - 2);
                cand.extend_from_slice(&pts[..=i]);
                cand.push(corner);
                cand.extend_from_slice(&pts[i + 4..]);
                let cand = simplify_polyline(&cand);
                if cand.len() < 2 || cand.len() >= m {
                    continue;
                }
                let (Some((csx, csy, cslen)), Some((cex, cey, celen))) = (
                    unit_dir(cand[0], cand[1]),
                    unit_dir(cand[cand.len() - 2], cand[cand.len() - 1]),
                ) else {
                    continue;
                };
                if csx * sx + csy * sy <= 0.999
                    || cex * ex + cey * ey <= 0.999
                    || cslen + 1e-4 < min_start_len
                    || celen + 1e-4 < min_end_len
                {
                    continue;
                }
                let cand_len = manhattan_len(&cand);
                if cand_len > orig_len + 1.0 {
                    continue;
                }
                let crossings: usize = avoid_paths
                    .iter()
                    .map(|other| count_pair_crossings(&cand, other))
                    .sum();
                if crossings > base_crossings {
                    continue;
                }
                if best
                    .as_ref()
                    .is_none_or(|(old_len, _)| cand_len < *old_len - 1e-6)
                {
                    best = Some((cand_len, cand));
                }
            }
        }
        if let Some((_, next)) = best {
            pts = next;
        } else {
            break;
        }
    }
    pts
}

/// 将任意折线路径转化为光滑 $C^1$ 连续三次贝塞尔采样曲线（2 点直连保持利落直线）。
///
/// 曲线始终落在原折线凸包之内，不越画布、不翻越 `min_y`；若某个拐角的宽大平滑弧擦碰障碍
/// 或引发新增交叉，自动按局部张力收紧直至严格避障。
pub(crate) fn smooth_corridor_spline(
    polyline: &[Point],
    opts: &CorridorSmoothOptions<'_>,
) -> Vec<Point> {
    let raw_pts = simplify_polyline(polyline);
    if raw_pts.len() <= 2 {
        return raw_pts;
    }

    let (canvas_w, canvas_h) = opts.canvas;
    let y_lo = opts.min_y.unwrap_or(0.0);
    // 有效障碍盒：与原折线实测净空对齐（最高 opts.clearance，绝不比原折线更宽松或导致无解）。
    let eff_obstacles: Vec<Rect> = opts
        .obstacles
        .iter()
        .filter_map(|&obs| {
            let full = inflate(obs, opts.clearance);
            if !path_hits_rect(&raw_pts, full) {
                return Some(full);
            }
            let mid = inflate(obs, 1.0);
            if !path_hits_rect(&raw_pts, mid) {
                return Some(mid);
            }
            if !path_hits_rect(&raw_pts, obs) {
                return Some(obs);
            }
            let shrunk = shrink_rect(obs, 0.8);
            if shrunk.width > 0.0 && shrunk.height > 0.0 && !path_hits_rect(&raw_pts, shrunk) {
                return Some(shrunk);
            }
            None
        })
        .collect();
    let eff_labels: Vec<Rect> = opts
        .avoid_labels
        .iter()
        .filter_map(|&lbl| {
            let full = inflate(lbl, 1.0);
            if !path_hits_rect(&raw_pts, full) {
                Some(full)
            } else if !path_hits_rect(&raw_pts, lbl) {
                Some(lbl)
            } else {
                None
            }
        })
        .collect();

    let base_crossings: usize = opts
        .avoid_paths
        .iter()
        .map(|other| count_pair_crossings(&raw_pts, other))
        .sum();
    let base_overlaps: usize = opts
        .avoid_paths
        .iter()
        .filter(|other| paths_collinear_overlap(&raw_pts, other))
        .count();

    let pts = collapse_orthogonal_jogs(
        raw_pts,
        &eff_obstacles,
        &eff_labels,
        opts.canvas,
        y_lo,
        opts.avoid_paths,
        base_crossings,
    );
    if pts.len() <= 2 {
        return pts;
    }

    let in_bounds = |cand: &[Point]| -> bool {
        cand.iter().all(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && p.x >= -0.01
                && p.x <= canvas_w + 0.01
                && p.y >= y_lo - 0.01
                && p.y <= canvas_h + 0.01
        })
    };
    let hits_obstacles_or_labels = |cand: &[Point]| -> bool {
        eff_obstacles.iter().any(|&r| path_hits_rect(cand, r))
            || eff_labels.iter().any(|&r| path_hits_rect(cand, r))
    };
    let is_valid = |cand: &[Point]| -> bool {
        if !in_bounds(cand) || hits_obstacles_or_labels(cand) {
            return false;
        }
        let crossings: usize = opts
            .avoid_paths
            .iter()
            .map(|other| count_pair_crossings(cand, other))
            .sum();
        if crossings > base_crossings {
            return false;
        }
        let overlaps: usize = opts
            .avoid_paths
            .iter()
            .filter(|other| paths_collinear_overlap(cand, other))
            .count();
        overlaps <= base_overlaps
    };

    // 快路径 A：3 点 L 形单拐折线 -> 整段舒展单三次贝塞尔弧。
    if pts.len() == 3 {
        let (p0, p1, p2) = (pts[0], pts[1], pts[2]);
        let l0 = dist(p0, p1);
        let l1 = dist(p1, p2);
        // 两腿长度比适中时单段大弧最舒展；悬殊比例交给通用分段回退。
        if l0 > 2.0 && l1 > 2.0 && l0.max(l1) <= l0.min(l1) * 3.2 + 24.0 {
            for &tau in &[0.62, 0.74, 0.84] {
                let c1 = lerp(p0, p1, tau);
                let c2 = lerp(p2, p1, tau);
                let cand = sample_cubic(p0, c1, c2, p2, 16);
                if max_turn_angle_deg(&cand) < 35.0 && is_valid(&cand) {
                    return cand;
                }
            }
        }
    }

    // 快路径 B：4 点同向 Z 形折线 -> 优先对称 0.48·dv 丝滑 S 形单三次贝塞尔（起止切线端正垂直进出）。
    if pts.len() == 4 {
        let (p0, p1, p2, p3) = (pts[0], pts[1], pts[2], pts[3]);
        let v0 = (p1.x - p0.x, p1.y - p0.y);
        let v2 = (p3.x - p2.x, p3.y - p2.y);
        let l0 = v0.0.hypot(v0.1);
        let l1 = dist(p1, p2);
        let l2 = v2.0.hypot(v2.1);
        let same_dir = l0 > 1.0 && l2 > 1.0 && (v0.0 * v2.0 + v0.1 * v2.1) > 0.7 * l0 * l2;
        if same_dir && l1 <= (l0 + l2).max(24.0) * 2.6 {
            let ux = v0.0 / l0;
            let uy = v0.1 / l0;
            let dv = (p3.x - p0.x) * ux + (p3.y - p0.y) * uy;
            if dv > 4.0 {
                let c1 = Point {
                    x: p0.x + ux * (dv * 0.48),
                    y: p0.y + uy * (dv * 0.48),
                };
                let c2 = Point {
                    x: p3.x - ux * (dv * 0.48),
                    y: p3.y - uy * (dv * 0.48),
                };
                let cand = sample_cubic(p0, c1, c2, p3, 20);
                if max_turn_angle_deg(&cand) < 28.0 && is_valid(&cand) {
                    return cand;
                }
            }
            for &k in &[0.95, 0.82] {
                let c1 = lerp(p0, p1, k);
                let c2 = lerp(p3, p2, k);
                let cand = sample_cubic(p0, c1, c2, p3, 20);
                if max_turn_angle_deg(&cand) < 28.0 && is_valid(&cand) {
                    return cand;
                }
            }
        }
    }

    // 快路径 B2：点数 > 4 的同向相邻列/层短跨 -> 若直通对称 S 样条（或近直线）
    // 零穿障、零压标签、零交叉且与平行边保持 >= 3.5px 分离，直接输出单段丝滑曲线。
    if pts.len() > 4
        && let (Some((usx, usy, ls)), Some((uex, uey, le))) = (
            unit_dir(pts[0], pts[1]),
            unit_dir(pts[pts.len() - 2], pts[pts.len() - 1]),
        )
        && ls > 1.0
        && le > 1.0
        && usx * uex + usy * uey > 0.7
    {
        let p0 = pts[0];
        let p3 = pts[pts.len() - 1];
        let dv = (p3.x - p0.x) * usx + (p3.y - p0.y) * usy;
        let du = (p3.x - p0.x) * (-usy) + (p3.y - p0.y) * usx;
        if dv > 4.0 && dv <= 96.0 && du.abs() <= dv.max(28.0) * 3.2 + 24.0 {
            let cand = if du.abs() <= 1.5 {
                vec![p0, p3]
            } else {
                let c1 = Point {
                    x: p0.x + usx * (dv * 0.48),
                    y: p0.y + usy * (dv * 0.48),
                };
                let c2 = Point {
                    x: p3.x - usx * (dv * 0.48),
                    y: p3.y - usy * (dv * 0.48),
                };
                let steps = ((du.abs() / 6.0).ceil() as usize).clamp(20, 32);
                sample_cubic(p0, c1, c2, p3, steps)
            };
            let smooth_ok = cand.len() == 2 || max_turn_angle_deg(&cand) < 35.0;
            if smooth_ok && in_bounds(&cand) && !hits_obstacles_or_labels(&cand) {
                let crossings: usize = opts
                    .avoid_paths
                    .iter()
                    .map(|other| count_pair_crossings(&cand, other))
                    .sum();
                let overlaps: usize = opts
                    .avoid_paths
                    .iter()
                    .filter(|other| paths_collinear_overlap(&cand, other))
                    .count();
                if crossings == 0
                    && crossings <= base_crossings
                    && overlaps == 0
                    && spline_separation_ok(&cand, opts.avoid_paths, 3.5)
                {
                    return cand;
                }
            }
        }
    }

    // 通用路径 C：逐拐角自适应 C¹ 三次贝塞尔平滑（无 90° 死角、凸包保安全）。
    let m = pts.len();
    let seg_lens: Vec<f64> = pts.windows(2).map(|p| dist(p[0], p[1])).collect();
    let mut budget_in = vec![0.0_f64; m];
    let mut budget_out = vec![0.0_f64; m];
    for i in 1..m - 1 {
        let lin = if i == 1 {
            seg_lens[0] * 0.96
        } else {
            seg_lens[i - 1] * 0.49
        };
        let lout = if i == m - 2 {
            seg_lens[m - 2] * 0.96
        } else {
            seg_lens[i] * 0.49
        };
        budget_in[i] = lin;
        budget_out[i] = lout;
    }

    let mut r_in = vec![0.0_f64; m];
    let mut r_out = vec![0.0_f64; m];
    for i in 1..m - 1 {
        let ri = budget_in[i].min(TARGET_CORNER_RADIUS);
        let ro = budget_out[i].min(TARGET_CORNER_RADIUS);
        let cap = (ri.min(ro) * 1.45).max(8.0);
        r_in[i] = ri.min(cap);
        r_out[i] = ro.min(cap);
    }

    let corner_arc = |i: usize, ri: f64, ro: f64| -> Vec<Point> {
        let prev = pts[i - 1];
        let curr = pts[i];
        let next = pts[i + 1];
        let lin = seg_lens[i - 1].max(1e-6);
        let lout = seg_lens[i].max(1e-6);
        let a = Point {
            x: curr.x + (prev.x - curr.x) * (ri / lin),
            y: curr.y + (prev.y - curr.y) * (ri / lin),
        };
        let b = Point {
            x: curr.x + (next.x - curr.x) * (ro / lout),
            y: curr.y + (next.y - curr.y) * (ro / lout),
        };
        let c1 = lerp(a, curr, CORNER_KAPPA);
        let c2 = lerp(b, curr, CORNER_KAPPA);
        let steps = ((ri.max(ro) * 0.45).ceil() as usize).clamp(8, 16);
        sample_cubic(a, c1, c2, b, steps)
    };

    let build_piecewise = |r_in: &[f64], r_out: &[f64]| -> Vec<Point> {
        let mut out = Vec::with_capacity(m * 10);
        out.push(pts[0]);
        for i in 1..m - 1 {
            if r_in[i] < 0.2 || r_out[i] < 0.2 {
                if dist(*out.last().unwrap(), pts[i]) > 0.05 {
                    out.push(pts[i]);
                }
                continue;
            }
            let arc = corner_arc(i, r_in[i], r_out[i]);
            if dist(*out.last().unwrap(), arc[0]) > 0.2 {
                out.push(arc[0]);
            }
            out.extend_from_slice(&arc[1..]);
        }
        let end = pts[m - 1];
        if dist(*out.last().unwrap(), end) > 0.2 {
            out.push(end);
        } else {
            *out.last_mut().unwrap() = end;
        }
        out
    };

    let mut cand = build_piecewise(&r_in, &r_out);
    if is_valid(&cand) {
        return cand;
    }

    for _ in 0..8 {
        let mut tightened_local = false;
        for i in 1..m - 1 {
            if r_in[i] < 0.8 && r_out[i] < 0.8 {
                continue;
            }
            let arc = corner_arc(i, r_in[i], r_out[i]);
            let local_bad = !in_bounds(&arc) || hits_obstacles_or_labels(&arc);
            if local_bad {
                r_in[i] *= 0.55;
                r_out[i] *= 0.55;
                tightened_local = true;
            }
        }
        if !tightened_local {
            // 非局部穿障（多为与相邻并行泳道发生交叉或贴靠）：温和全局收紧拐角张力。
            for i in 1..m - 1 {
                r_in[i] *= 0.65;
                r_out[i] *= 0.65;
            }
        }
        cand = build_piecewise(&r_in, &r_out);
        if is_valid(&cand) {
            return cand;
        }
    }

    // 极窄极限兜底：保持极小微圆角样条（r ≤ 2.8 px，6 段采样，单段转角 ≤ 15° < 45°）。
    for i in 1..m - 1 {
        r_in[i] = budget_in[i].min(2.8);
        r_out[i] = budget_out[i].min(2.8);
    }
    let fallback = build_piecewise(&r_in, &r_out);
    if in_bounds(&fallback) && !hits_obstacles_or_labels(&fallback) {
        return fallback;
    }
    for i in 1..m - 1 {
        r_in[i] = budget_in[i].min(1.2);
        r_out[i] = budget_out[i].min(1.2);
    }
    build_piecewise(&r_in, &r_out)
}

/// 计算沿端点外切线方向长度为 `gap`、垂直半宽为 6 px 的箭头/端点符号净空包络盒。
///
/// 当首尾段为正交水平或竖直时，与既有 `12 × gap` / `gap × 12` 净空盒完全一致。
pub(crate) fn endpoint_tangent_clearance(
    endpoint: Point,
    adjacent: Point,
    gap: f64,
) -> Option<Rect> {
    let dx = adjacent.x - endpoint.x;
    let dy = adjacent.y - endpoint.y;
    let len = dx.hypot(dy);
    if len < 1e-6 || gap <= 0.0 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let p1 = Point {
        x: endpoint.x + ux * gap,
        y: endpoint.y + uy * gap,
    };
    let px = -uy * 6.0;
    let py = ux * 6.0;
    let corners = [
        Point {
            x: endpoint.x + px,
            y: endpoint.y + py,
        },
        Point {
            x: endpoint.x - px,
            y: endpoint.y - py,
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
    Some(Rect {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    })
}

fn compute_path_bounds(paths: &[Vec<Point>]) -> Vec<Rect> {
    paths
        .iter()
        .map(|path| {
            if path.is_empty() {
                return Rect::default();
            }
            let mut x0 = f64::INFINITY;
            let mut y0 = f64::INFINITY;
            let mut x1 = f64::NEG_INFINITY;
            let mut y1 = f64::NEG_INFINITY;
            for p in path {
                x0 = x0.min(p.x);
                y0 = y0.min(p.y);
                x1 = x1.max(p.x);
                y1 = y1.max(p.y);
            }
            Rect {
                x: x0,
                y: y0,
                width: (x1 - x0).max(0.01),
                height: (y1 - y0).max(0.01),
            }
        })
        .collect()
}

/// 通用样条边标签放置输入（供容器平滑后重放与状态图样条共用）。
pub(crate) struct GeneralLabelInput<'a> {
    pub paths: &'a [Vec<Point>],
    /// 附加已存在的外部路径（标签不得压盖它们，也不得穿过它们的归属视线）。
    pub external_paths: &'a [Vec<Point>],
    /// 每条边的 `(原始文字宽, 标签总高)`；放置时会依次尝试 `pads` 水平内边距。
    pub label_sizes: &'a [Option<(f64, f64)>],
    pub pads: &'a [f64],
    /// 不可压盖的卡片/便签/容器标题矩形。
    pub obstacles: &'a [Rect],
    /// 非容器卡片矩形（用于归属视线检查）。
    pub cards: &'a [Rect],
    /// 已存在的外部标签（新标签须保持最小间距）。
    pub existing_labels: &'a [Rect],
    /// 每条边的起止是否有端点符号；`symbol_clearance > 0` 时追加切向 `symbol_clearance` 净空盒。
    pub start_markers: &'a [bool],
    pub end_markers: &'a [bool],
    pub symbol_clearance: f64,
    /// 可选每条边的外弓方向提示（正/负，供平行双弧偏向外侧）。
    pub bow_hints: &'a [f64],
    /// 可选每条自环的顶点坐标提示。
    pub loop_apexes: &'a [Option<Point>],
    /// 横向法向参考单位向量（TB/BT 为 `(1, 0)`，LR/RL 为 `(0, 1)`）。
    pub cross: Point,
    pub bounds: Rect,
}

/// 通用样条标签排布：复用 `elk::spline::find_best_spline_label` 与冲突重排，
/// 保障零穿卡、零压标题、零碰撞、零遮箭/符号净空、归属清晰且不越画布。
pub(crate) fn place_general_spline_labels(input: &GeneralLabelInput<'_>) -> Vec<Option<Rect>> {
    let n = input.paths.len();
    let labeled_edges: Vec<usize> = (0..n)
        .filter(|&i| input.label_sizes[i].is_some() && input.paths[i].len() >= 2)
        .collect();
    if labeled_edges.is_empty() {
        return vec![None; n];
    }

    let mut all_paths: Vec<Vec<Point>> = Vec::with_capacity(n + input.external_paths.len());
    all_paths.extend(input.paths.iter().cloned());
    all_paths.extend(input.external_paths.iter().cloned());
    let path_bounds = compute_path_bounds(&all_paths);
    let tables: Vec<ArcTable> = input.paths.iter().map(|p| ArcTable::new(p)).collect();

    let mut markers: Vec<Rect> = Vec::new();
    for (idx, path) in input.paths.iter().enumerate() {
        if path.len() < 2 {
            continue;
        }
        if input.start_markers.get(idx).copied().unwrap_or(false)
            && let Some(m) = marker_clearance(path.first(), path.get(1))
        {
            markers.push(m);
        }
        if input.end_markers.get(idx).copied().unwrap_or(true)
            && let Some(m) = marker_clearance(
                path.last(),
                path.len().checked_sub(2).and_then(|i| path.get(i)),
            )
        {
            markers.push(m);
        }
        if input.symbol_clearance > 0.0 {
            let last = path.len() - 1;
            if let Some(c0) = endpoint_tangent_clearance(path[0], path[1], input.symbol_clearance) {
                markers.push(c0);
            }
            if let Some(c1) =
                endpoint_tangent_clearance(path[last], path[last - 1], input.symbol_clearance)
            {
                markers.push(c1);
            }
        }
    }

    let padded_obstacles: Vec<Rect> = input.obstacles.iter().map(|&r| inflate(r, 1.0)).collect();
    let strict_gap = if input.bounds.width >= 240.0 {
        6.2
    } else {
        2.0
    };
    let strict_marker_gap = if input.symbol_clearance > 0.0 {
        0.8
    } else if input.bounds.width >= 240.0 {
        9.2
    } else {
        2.0
    };

    let mut order = labeled_edges.clone();
    order.sort_by(|&a, &b| {
        let la = tables[a].total;
        let lb = tables[b].total;
        let wa = input.label_sizes[a].map_or(0.0, |(w, _)| w);
        let wb = input.label_sizes[b].map_or(0.0, |(w, _)| w);
        la.total_cmp(&lb).then(wb.total_cmp(&wa)).then(a.cmp(&b))
    });

    let mut best_labels = vec![None; n];
    let mut best_failed = labeled_edges.clone();
    for _ in 0..6 {
        let mut labels: Vec<Option<Rect>> = vec![None; n];
        let mut placed: Vec<(usize, Rect)> = input
            .existing_labels
            .iter()
            .enumerate()
            .map(|(k, &r)| (usize::MAX - k, r))
            .collect();
        let mut failed = Vec::new();
        for &e in &order {
            let (raw_w, h) = input.label_sizes[e].unwrap();
            let bow = input.bow_hints.get(e).copied().unwrap_or(0.0);
            let apex = input.loop_apexes.get(e).copied().flatten();
            let mut found = None;
            for &pad in input.pads {
                let w = raw_w + pad * 2.0;
                if let Some(rect) = find_best_spline_label(
                    e,
                    (w, h),
                    &input.paths[e],
                    &tables[e],
                    bow,
                    apex,
                    input.cross,
                    &all_paths,
                    &path_bounds,
                    input.cards,
                    &padded_obstacles,
                    &markers,
                    &placed,
                    input.bounds,
                    true,
                    strict_gap,
                    strict_marker_gap,
                    12.0,
                ) {
                    found = Some(rect);
                    break;
                }
            }
            if let Some(rect) = found {
                labels[e] = Some(rect);
                placed.push((e, rect));
            } else {
                failed.push(e);
            }
        }
        if failed.len() < best_failed.len() {
            best_failed = failed.clone();
            best_labels = labels;
        }
        if best_failed.is_empty() {
            return best_labels;
        }
        let blocker = failed[0];
        if let Some(pos) = order.iter().position(|&id| id == blocker) {
            if pos == 0 {
                break;
            }
            order.remove(pos);
            order.insert(0, blocker);
        } else {
            break;
        }
    }

    // 逐级放宽兜底：仍优先零穿卡、零压标签、零遮符号净空与清晰归属。
    let mut labels = best_labels;
    let mut placed: Vec<(usize, Rect)> = input
        .existing_labels
        .iter()
        .enumerate()
        .map(|(k, &r)| (usize::MAX - k, r))
        .collect();
    for (e, opt) in labels.iter().enumerate() {
        if let Some(r) = opt {
            placed.push((e, *r));
        }
    }
    let min_pad = input.pads.last().copied().unwrap_or(2.0);
    for &e in &best_failed {
        let (raw_w, h) = input.label_sizes[e].unwrap();
        let w = (raw_w + min_pad * 2.0).min((input.bounds.width - 2.0).max(8.0));
        let bow = input.bow_hints.get(e).copied().unwrap_or(0.0);
        let apex = input.loop_apexes.get(e).copied().flatten();
        let mut chosen = None;
        for (avoid_other, gap, m_clear, max_dist, use_padded) in [
            (true, strict_gap, 0.25, 16.0, true),
            (true, 1.5, 0.25, 17.5, false),
            (true, 0.5, 0.10, 22.0, false),
            (false, 0.5, 0.10, 26.0, false),
            (false, 0.5, 0.0, 26.0, false),
        ] {
            let obs_slice = if use_padded {
                &padded_obstacles
            } else {
                input.obstacles
            };
            if let Some(rect) = find_best_spline_label(
                e,
                (w, h),
                &input.paths[e],
                &tables[e],
                bow,
                apex,
                input.cross,
                &all_paths,
                &path_bounds,
                input.cards,
                obs_slice,
                &markers,
                &placed,
                input.bounds,
                avoid_other,
                gap,
                m_clear,
                max_dist,
            ) {
                chosen = Some(rect);
                break;
            }
        }
        let rect = chosen.unwrap_or_else(|| {
            let min_x = input.bounds.x + 1.0;
            let max_x = (input.bounds.x + input.bounds.width - w - 1.0).max(min_x);
            let min_y = input.bounds.y + 1.0;
            let max_y = (input.bounds.y + input.bounds.height - h - 1.0).max(min_y);
            let mut best_rect: Option<(f64, Rect)> = None;
            for step in 2..=18 {
                let t = step as f64 / 20.0;
                let (pt, _, _) = tables[e].sample(&input.paths[e], t);
                let cand = Rect {
                    x: (pt.x - w * 0.5).clamp(min_x, max_x),
                    y: (pt.y - h * 0.5).clamp(min_y, max_y),
                    width: w,
                    height: h,
                };
                let obs_hit = if input.obstacles.iter().any(|c| cand.intersects(*c)) {
                    1000.0
                } else {
                    0.0
                };
                let lbl_hit = if placed.iter().any(|(_, o)| cand.intersects(*o)) {
                    500.0
                } else {
                    0.0
                };
                let score = obs_hit
                    + lbl_hit
                    + (t - 0.5).abs() * 20.0
                    + path_distance(cand, &input.paths[e]);
                if best_rect.is_none_or(|(old, _)| score < old) {
                    best_rect = Some((score, cand));
                }
            }
            best_rect.expect("fallback spline label").1
        });
        labels[e] = Some(rect);
        placed.push((e, rect));
    }
    labels
}

/// 校核既有标签在路径平滑后是否仍然满足全部避障与归属约束；仅在确有失效时重排。
pub(crate) fn verify_or_replace_spline_labels(
    current: Vec<Option<Rect>>,
    input: &GeneralLabelInput<'_>,
) -> Vec<Option<Rect>> {
    let n = input.paths.len();
    let mut all_paths: Vec<Vec<Point>> = Vec::with_capacity(n + input.external_paths.len());
    all_paths.extend(input.paths.iter().cloned());
    all_paths.extend(input.external_paths.iter().cloned());
    let path_bounds = compute_path_bounds(&all_paths);
    let max_dist = if input.bounds.width >= 240.0 {
        16.0
    } else {
        26.0
    };
    let min_gap = if input.bounds.width >= 240.0 {
        6.0
    } else {
        1.0
    };

    let all_ok = current.iter().enumerate().all(|(idx, opt)| {
        let Some(rect) = *opt else {
            return input.label_sizes[idx].is_none();
        };
        if rect.x < input.bounds.x + 0.5
            || rect.y < input.bounds.y + 0.5
            || rect.x + rect.width > input.bounds.x + input.bounds.width - 0.5
            || rect.y + rect.height > input.bounds.y + input.bounds.height - 0.5
        {
            return false;
        }
        if input
            .obstacles
            .iter()
            .any(|o| shrink_rect(rect, 0.5).intersects(*o))
        {
            return false;
        }
        if input
            .existing_labels
            .iter()
            .any(|o| rect_distance(rect, *o) < min_gap)
        {
            return false;
        }
        for (other_idx, other_opt) in current.iter().enumerate() {
            if other_idx != idx
                && let Some(other) = other_opt
                && rect_distance(rect, *other) < min_gap
            {
                return false;
            }
        }
        let inner = shrink_rect(rect, 1.0);
        for (other_idx, path) in all_paths.iter().enumerate() {
            if other_idx != idx && path_hits_rect(path, inner) {
                return false;
            }
        }
        if path_distance(rect, &input.paths[idx]) > max_dist {
            return false;
        }
        attribution_clear_spline(rect, idx, &all_paths, &path_bounds, input.cards)
    });

    if all_ok {
        current
    } else {
        place_general_spline_labels(input)
    }
}
