//! 布局与路由共用的通用线段/矩形几何相交与距离计算（正交与任意斜率线段）。

use crate::{Point, Rect};

/// 任意斜率线段是否穿过矩形内部；仅贴边、擦角或端点贴边朝外不算穿过。
pub(crate) fn segment_intersects(a: Point, b: Point, r: Rect) -> bool {
    if r.width <= 0.0 || r.height <= 0.0 {
        return false;
    }
    let x0 = r.x;
    let x1 = r.x + r.width;
    let y0 = r.y;
    let y1 = r.y + r.height;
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

#[inline]
fn orient(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn path_bounds(path: &[Point]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in path {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    (min_x, max_x, min_y, max_y)
}

/// 统计两条折线（正交或任意斜率样条）之间的真交叉数。
pub(crate) fn count_pair_crossings(pa: &[Point], pb: &[Point]) -> usize {
    if pa.len() < 2 || pb.len() < 2 {
        return 0;
    }
    let ba = path_bounds(pa);
    let bb = path_bounds(pb);
    if ba.1 < bb.0 - 1e-6 || bb.1 < ba.0 - 1e-6 || ba.3 < bb.2 - 1e-6 || bb.3 < ba.2 - 1e-6 {
        return 0;
    }
    let mut crossings = 0;
    for (sa_idx, a) in pa.windows(2).enumerate() {
        let (a0, a1) = (a[0], a[1]);
        let ax_lo = a0.x.min(a1.x);
        let ax_hi = a0.x.max(a1.x);
        let ay_lo = a0.y.min(a1.y);
        let ay_hi = a0.y.max(a1.y);
        let dax = a1.x - a0.x;
        let day = a1.y - a0.y;
        for (sb_idx, b) in pb.windows(2).enumerate() {
            let (b0, b1) = (b[0], b[1]);
            if ax_hi < b0.x.min(b1.x) - 1e-6
                || b0.x.max(b1.x) < ax_lo - 1e-6
                || ay_hi < b0.y.min(b1.y) - 1e-6
                || b0.y.max(b1.y) < ay_lo - 1e-6
            {
                continue;
            }
            let dbx = b1.x - b0.x;
            let dby = b1.y - b0.y;
            let denom = dax * dby - day * dbx;
            if denom.abs() < 1e-9 {
                continue;
            }
            let rx = b0.x - a0.x;
            let ry = b0.y - a0.y;
            let t = (rx * dby - ry * dbx) / denom;
            let u = (rx * day - ry * dax) / denom;
            let eps = 1e-4;
            let strict_interior = t > eps && t < 1.0 - eps && u > eps && u < 1.0 - eps;
            let vertex_a_cross = sa_idx > 0
                && t.abs() <= eps
                && u > eps
                && u < 1.0 - eps
                && orient(b0, b1, pa[sa_idx - 1]) * orient(b0, b1, a1) < -1e-6;
            let vertex_b_cross = sb_idx > 0
                && u.abs() <= eps
                && t > eps
                && t < 1.0 - eps
                && orient(a0, a1, pb[sb_idx - 1]) * orient(a0, a1, b1) < -1e-6;
            if strict_interior || vertex_a_cross || vertex_b_cross {
                crossings += 1;
            }
        }
    }
    crossings
}

/// 统计多条折线（正交或任意斜率样条）之间的真交叉数。
///
/// 排除共端口与正交 T 形汇合；当采样曲线的内点恰好落在另一线段内部时，
/// 仅当其前后相邻点严格位于另一线段两侧才计为 1 次交叉（不漏计、不重复）。
pub(crate) fn count_path_crossings(paths: &[Vec<Point>]) -> usize {
    let bounds: Vec<(f64, f64, f64, f64)> = paths.iter().map(|p| path_bounds(p)).collect();
    let mut crossings = 0;
    for i in 0..paths.len() {
        let pa = &paths[i];
        if pa.len() < 2 {
            continue;
        }
        let ba = bounds[i];
        for j in i + 1..paths.len() {
            let pb = &paths[j];
            if pb.len() < 2 {
                continue;
            }
            let bb = bounds[j];
            if ba.1 < bb.0 - 1e-6 || bb.1 < ba.0 - 1e-6 || ba.3 < bb.2 - 1e-6 || bb.3 < ba.2 - 1e-6
            {
                continue;
            }
            crossings += count_pair_crossings(pa, pb);
        }
    }
    crossings
}

/// 两条不同线段是否在严格内部发生真交叉（供归属视线检查等调用）。
pub(crate) fn segments_properly_cross(a0: Point, a1: Point, b0: Point, b1: Point) -> bool {
    if a0.x.max(a1.x) < b0.x.min(b1.x) - 1e-6
        || b0.x.max(b1.x) < a0.x.min(a1.x) - 1e-6
        || a0.y.max(a1.y) < b0.y.min(b1.y) - 1e-6
        || b0.y.max(b1.y) < a0.y.min(a1.y) - 1e-6
    {
        return false;
    }
    let dax = a1.x - a0.x;
    let day = a1.y - a0.y;
    let dbx = b1.x - b0.x;
    let dby = b1.y - b0.y;
    let denom = dax * dby - day * dbx;
    if denom.abs() < 1e-9 {
        return false;
    }
    let rx = b0.x - a0.x;
    let ry = b0.y - a0.y;
    let t = (rx * dby - ry * dbx) / denom;
    let u = (rx * day - ry * dax) / denom;
    t > 1e-4 && t < 1.0 - 1e-4 && u > 1e-4 && u < 1.0 - 1e-4
}

/// 点到线段的最短投影点与距离。
pub(crate) fn point_to_segment(p: Point, a: Point, b: Point) -> (Point, f64) {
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

/// 矩形与任意斜率线段之间的最短连线 `(p_rect, p_seg, dist)`。
///
/// 正交线段保留原有重叠区间中点语义，斜线段按凸几何精确取最小值。
pub(crate) fn rect_to_segment(rect: Rect, a: Point, b: Point) -> (Point, Point, f64) {
    let rx0 = rect.x;
    let rx1 = rect.x + rect.width;
    let ry0 = rect.y;
    let ry1 = rect.y + rect.height;
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if dx.abs() < 0.001 || dy.abs() < 0.001 {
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
        return (
            Point { x: px, y: py },
            Point { x: qx, y: qy },
            (px - qx).hypot(py - qy),
        );
    }

    // 闭矩形与线段相交时距离为 0。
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
        return (p, p, 0.0);
    }

    // 非相交情形：凸集间最小距离必在线段端点→矩形投影或矩形顶点→线段投影处取得。
    let clamp_to_rect = |p: Point| Point {
        x: p.x.clamp(rx0, rx1),
        y: p.y.clamp(ry0, ry1),
    };
    let mut best = {
        let pr = clamp_to_rect(a);
        (pr, a, (pr.x - a.x).hypot(pr.y - a.y))
    };
    let pr_b = clamp_to_rect(b);
    let dist_b = (pr_b.x - b.x).hypot(pr_b.y - b.y);
    if dist_b < best.2 {
        best = (pr_b, b, dist_b);
    }
    for corner in [
        Point { x: rx0, y: ry0 },
        Point { x: rx1, y: ry0 },
        Point { x: rx1, y: ry1 },
        Point { x: rx0, y: ry1 },
    ] {
        let (q, dist) = point_to_segment(corner, a, b);
        if dist < best.2 {
            best = (corner, q, dist);
        }
    }
    best
}

/// 两矩形外框之间的欧氏距离；相交或接触时为 0。
pub(crate) fn rect_distance(a: Rect, b: Rect) -> f64 {
    let dx = (a.x - (b.x + b.width)).max(b.x - (a.x + a.width)).max(0.0);
    let dy = (a.y - (b.y + b.height))
        .max(b.y - (a.y + a.height))
        .max(0.0);
    dx.hypot(dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    #[test]
    fn segment_intersects_covers_orthogonal_and_diagonal_cases() {
        let r = Rect {
            x: 10.0,
            y: 10.0,
            width: 20.0,
            height: 20.0,
        };
        // 正交穿过与贴边
        assert!(segment_intersects(pt(20.0, 0.0), pt(20.0, 40.0), r));
        assert!(segment_intersects(pt(0.0, 20.0), pt(40.0, 20.0), r));
        assert!(!segment_intersects(pt(10.0, 0.0), pt(10.0, 40.0), r));
        assert!(!segment_intersects(pt(0.0, 10.0), pt(40.0, 10.0), r));
        assert!(!segment_intersects(pt(20.0, 0.0), pt(20.0, 10.0), r));
        // 斜线段穿过内部
        assert!(segment_intersects(pt(0.0, 0.0), pt(40.0, 40.0), r));
        assert!(segment_intersects(pt(0.0, 30.0), pt(30.0, 0.0), r));
        assert!(segment_intersects(pt(15.0, 15.0), pt(40.0, 5.0), r));
        // 斜线段擦角或完全在外部
        assert!(!segment_intersects(pt(0.0, 20.0), pt(20.0, 0.0), r));
        assert!(!segment_intersects(pt(0.0, 5.0), pt(5.0, 0.0), r));
        assert!(!segment_intersects(pt(30.0, 15.0), pt(45.0, 25.0), r));
    }

    #[test]
    fn general_crossing_and_rect_to_segment_are_exact() {
        assert!(segments_properly_cross(
            pt(0.0, 0.0),
            pt(10.0, 10.0),
            pt(0.0, 10.0),
            pt(10.0, 0.0),
        ));
        // 共享起点不计交叉
        assert!(!segments_properly_cross(
            pt(0.0, 0.0),
            pt(10.0, 10.0),
            pt(0.0, 0.0),
            pt(10.0, 0.0),
        ));
        // 正交 T 形共干线不计交叉；跨点斜交叉计 1 次。
        let t_trunk = vec![
            vec![pt(0.0, 10.0), pt(20.0, 10.0), pt(20.0, 30.0)],
            vec![pt(0.0, 10.0), pt(10.0, 10.0), pt(10.0, 30.0)],
        ];
        assert_eq!(count_path_crossings(&t_trunk), 0);
        let vertex_cross = vec![
            vec![pt(0.0, 0.0), pt(10.0, 10.0), pt(20.0, 20.0)],
            vec![pt(0.0, 20.0), pt(20.0, 0.0)],
        ];
        assert_eq!(count_path_crossings(&vertex_cross), 1);
        let r = Rect {
            x: 10.0,
            y: 10.0,
            width: 10.0,
            height: 10.0,
        };
        let (_, _, d_hit) = rect_to_segment(r, pt(0.0, 0.0), pt(30.0, 30.0));
        assert_eq!(d_hit, 0.0);
        let (_, _, d_miss) = rect_to_segment(r, pt(0.0, 10.0), pt(10.0, 0.0));
        assert!((d_miss - 5.0 * 2.0_f64.sqrt()).abs() < 1e-6);
    }
}
