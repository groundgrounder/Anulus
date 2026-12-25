//! Phase 5 · Graphviz `dot` 风格纯 Rust 流畅三次贝塞尔样条布线与轻盈光晕标签排布。
//!
//! 取代直角正交轨道梳子，按 Gansner–Koutsofios–North–Vo (`dot`) 视觉气质构建曲线：
//!
//! 1. **真实轮廓精确端口**：按对端坐标与平行弧序在形状安全跨度内对称分布端口，
//!    经 `shape::port` 精确落于各类矢量形状轮廓（矩形/圆角/胶囊/菱形/圆柱/圆等）；
//! 2. **流畅三次贝塞尔与单调 $C^1$ Hermite 样条**：
//!    - 单层直连对齐边自动退化为利落直线，斜向边生成柔和弧线；
//!    - 同节点对平行边与双向回边对称张开为优雅的 `()` / `(|)` 弧组，端点自动错开；
//!    - 跨多层长边与跨层回边沿中间 `LongEdge` 通道构造 Fritsch–Carlson 单调 $C^1$
//!      分段三次样条，零过冲、零折角；
//!    - 自环在空旷侧绘制圆润泪滴/拱形三次贝塞尔闭环；
//! 3. **严格避卡约束（Zero Card Penetration）**：采样后逐段以通用 Liang–Barsky 几何核验
//!    所有非端点卡片（含安全外扩），擦碰时沿背离卡片中心方向迭代外推导引点并重拟合平滑样条；
//! 4. **轻盈光晕标签排布**：沿所属样条弧长中段优先居中骑线或紧贴弧外侧，全局贪心 + 冲突重排
//!    + 按需局部层距微扩，硬保障零重叠、零压卡、零遮箭、零压他边与清晰归属。

use super::layer::{Kind, Layered};
use super::{Spacing, Transform};
use crate::geometry::{
    count_pair_crossings, point_to_segment, rect_distance, rect_to_segment, segment_intersects,
    segments_properly_cross,
};
use crate::graph::Shape;
use crate::graph_router::label::{EDGE_LABEL_HEIGHT, inflate, marker_clearance};
use crate::{Point, Rect, theme};
use std::collections::BTreeMap;

/// 单层三次贝塞尔曲线的采样分段数（产出 21–23 个平滑点，`corner_radius = 0.0`）。
const BEZIER_STEPS_SINGLE: usize = 20;
const BEZIER_STEPS_PARALLEL: usize = 22;
/// 跨层长样条每段曲线的采样分段数。
const HERMITE_STEPS_CURVED: usize = 12;
const HERMITE_STEPS_STRAIGHT: usize = 4;
/// 自环单半弧采样分段数。
const LOOP_HALF_STEPS: usize = 12;
/// 同侧多端口的期望最小间距。
const PORT_GAP: f64 = 12.0;
/// 卡片安全外扩净空（严格避卡外推目标）。
const CARD_CLEARANCE: f64 = 6.0;
/// 严格避卡最大迭代次数。
const MAX_AVOID_ITERS: usize = 12;
/// 严格标签排布：标签间最小净空（留 0.5 px 余量确保实测 ≥ 6.0 px）。
const LABEL_GAP_STRICT: f64 = 6.5;
/// 严格标签排布：标签到任意箭头外接框最小净空（留 0.5 px 余量确保实测 ≥ 9.0 px）。
const MARKER_CLEARANCE_STRICT: f64 = 9.5;
/// 严格标签排布：标签到所属样条最大距离（留 0.4 px 余量确保实测 ≤ 8.0 px）。
const MAX_OWN_CURVE_DIST: f64 = 7.6;

/// 布线所需的组件内信息。
pub(crate) struct RouteInput<'a> {
    pub graph: &'a Layered,
    pub u: &'a [f64],
    pub shapes: &'a [Shape],
    /// 每个真实节点层间两侧的安全端口半幅。
    pub half_spans: &'a [f64],
    /// 每个真实节点层内轴正向侧（自环侧）的安全端口半幅。
    pub loop_spans: &'a [f64],
    pub edges: &'a [RouteEdgeInfo],
    pub spacing: Spacing,
    pub transform: Transform,
    /// 组件可用画布宽度（已扣除外边距）。
    pub available_width: f64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RouteEdgeInfo {
    pub from: usize,
    pub to: usize,
    pub reversed: bool,
    pub visible: bool,
    pub start_marker: bool,
    pub end_marker: bool,
    /// 真实标签光晕尺寸（宽、高，画布坐标系）。
    pub label: Option<(f64, f64)>,
    /// 自环在所属节点上的序号。
    pub loop_index: usize,
}

pub(crate) struct RouteOutput {
    pub rects: Vec<Rect>,
    pub paths: Vec<Vec<Point>>,
    pub labels: Vec<Option<Rect>>,
    pub size: (f64, f64),
}

/// 自环相对节点层内轴正向边缘的伸出距离与所需外延。
pub(crate) fn loop_reach(index: usize, label: Option<(f64, f64)>, vertical: bool) -> (f64, f64) {
    let base = 24.0 + 16.0 * index as f64;
    match label {
        None => (base, base + 8.0),
        Some((width, height)) => {
            let half = if vertical { width / 2.0 } else { height / 2.0 };
            let reach = base.max(half + 20.0);
            (reach, reach + half + 8.0)
        }
    }
}

/// 端口分布（`FIXED_ORDER`）：`others` 为按对端坐标排序的 `(对端坐标, 是否弱边)`。
///
/// 正向（强）端口围绕边中点对称分布，间距跟随对端的展开程度，但不小于
/// `min_gap`、不越出安全半幅；只有一个强端口时直接对准对端以拉直。回边与反馈
/// 支路（弱边）端口按对端几何就近放在强端口组外侧；放不下时整体对称均分。
pub(crate) fn distribute(center: f64, half: f64, others: &[(f64, bool)], min_gap: f64) -> Vec<f64> {
    let count = others.len();
    if count == 0 {
        return Vec::new();
    }
    let lo = center - half;
    let hi = center + half;
    let symmetric = |values: &[f64]| -> Vec<f64> {
        let k = values.len();
        if k == 1 {
            return vec![values[0].clamp(lo, hi)];
        }
        let cap = 2.0 * half / (k - 1) as f64;
        let natural = (values[k - 1] - values[0]) / (k - 1) as f64;
        let gap = natural.max(min_gap).min(cap);
        (0..k)
            .map(|i| center + (i as f64 - (k - 1) as f64 / 2.0) * gap)
            .collect()
    };
    let strong: Vec<f64> = others.iter().filter(|o| !o.1).map(|o| o.0).collect();
    if strong.len() == count || strong.is_empty() {
        let values: Vec<f64> = others.iter().map(|o| o.0).collect();
        return symmetric(&values);
    }
    let strong_ports = symmetric(&strong);
    let mut ports = Vec::with_capacity(count);
    let mut next_strong = strong_ports.iter();
    for other in others {
        ports.push(if other.1 {
            other.0.clamp(lo, hi)
        } else {
            *next_strong.next().expect("strong port")
        });
    }
    let gap = min_gap.min(2.0 * half / (count - 1) as f64);
    for index in 1..count {
        if others[index].1 && ports[index] < ports[index - 1] + gap {
            ports[index] = ports[index - 1] + gap;
        }
    }
    for index in (0..count - 1).rev() {
        if others[index].1 && ports[index] > ports[index + 1] - gap {
            ports[index] = ports[index + 1] - gap;
        }
    }
    let valid = |ps: &[f64]| {
        ps.windows(2).all(|pair| pair[1] - pair[0] >= gap - 1e-6)
            && ps.iter().all(|p| *p >= lo - 1e-6 && *p <= hi + 1e-6)
    };
    if valid(&ports) {
        return ports;
    }
    // 仅边界处强弱端口发生轻微挤碰时，在 [lo, hi] 内做保序最小间距投影，
    // 保留强端口贴近其真实对端的位置，避免整体退回均分把边拉偏几十像素。
    let mut projected = ports;
    projected[0] = projected[0].clamp(lo, hi);
    for i in 1..count {
        projected[i] = projected[i].max(projected[i - 1] + gap);
    }
    projected[count - 1] = projected[count - 1].min(hi);
    for i in (0..count - 1).rev() {
        projected[i] = projected[i].min(projected[i + 1] - gap);
    }
    projected[0] = projected[0].max(lo);
    for i in 1..count {
        projected[i] = projected[i].max(projected[i - 1] + gap);
    }
    if valid(&projected) {
        projected
    } else {
        let values: Vec<f64> = others.iter().map(|o| o.0).collect();
        symmetric(&values)
    }
}

/// 方向基向量：`(流向单位向量 F, 跨层横向单位向量 C)`。
fn axes(transform: Transform) -> (Point, Point) {
    match transform.direction {
        crate::graph::Direction::TopToBottom => {
            (Point { x: 0.0, y: 1.0 }, Point { x: 1.0, y: 0.0 })
        }
        crate::graph::Direction::BottomToTop => {
            (Point { x: 0.0, y: -1.0 }, Point { x: 1.0, y: 0.0 })
        }
        crate::graph::Direction::LeftToRight => {
            (Point { x: 1.0, y: 0.0 }, Point { x: 0.0, y: 1.0 })
        }
        crate::graph::Direction::RightToLeft => {
            (Point { x: -1.0, y: 0.0 }, Point { x: 0.0, y: 1.0 })
        }
    }
}

#[inline]
fn add(a: Point, b: Point) -> Point {
    Point {
        x: a.x + b.x,
        y: a.y + b.y,
    }
}

#[inline]
fn sub(a: Point, b: Point) -> Point {
    Point {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

#[inline]
fn scale(p: Point, s: f64) -> Point {
    Point {
        x: p.x * s,
        y: p.y * s,
    }
}

#[inline]
fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

#[inline]
fn norm(p: Point) -> f64 {
    p.x.hypot(p.y)
}

#[inline]
fn normalize(p: Point) -> Point {
    let l = norm(p);
    if l < 1e-9 {
        Point { x: 0.0, y: 0.0 }
    } else {
        Point {
            x: p.x / l,
            y: p.y / l,
        }
    }
}

pub(crate) fn eval_cubic(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> Point {
    let mt = 1.0 - t;
    let mt2 = mt * mt;
    let t2 = t * t;
    let a = mt2 * mt;
    let b = 3.0 * mt2 * t;
    let c = 3.0 * mt * t2;
    let d = t2 * t;
    Point {
        x: a * p0.x + b * p1.x + c * p2.x + d * p3.x,
        y: a * p0.y + b * p1.y + c * p2.y + d * p3.y,
    }
}

pub(crate) fn sample_cubic(p0: Point, p1: Point, p2: Point, p3: Point, steps: usize) -> Vec<Point> {
    let steps = steps.max(2);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        pts.push(eval_cubic(p0, p1, p2, p3, t));
    }
    pts
}

pub(crate) fn max_turn_angle_deg(path: &[Point]) -> f64 {
    let mut max_deg = 0.0_f64;
    for triple in path.windows(3) {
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

/// 射线法判断点是否严格位于简单多边形内部（用于检查曲线首尾不反折刺入源/目标轮廓）。
pub(crate) fn point_in_polygon(p: Point, poly: &[Point]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let pi = poly[i];
        let pj = poly[j];
        let intersects = ((pi.y > p.y) != (pj.y > p.y))
            && (p.x < (pj.x - pi.x) * (p.y - pi.y) / (pj.y - pi.y + 1e-18) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// 单调 $C^1$ 三次 Hermite 样条（Fritsch–Carlson）：在流向 `flow` 严格递增的导引点序列上
/// 构造光滑无过冲的分段三次贝塞尔曲线。
pub(crate) fn sample_monotone_hermite(
    waypoints: &[Point],
    flow: Point,
    cross: Point,
) -> Vec<Point> {
    if waypoints.len() < 2 {
        return waypoints.to_vec();
    }
    if waypoints.len() == 2 {
        return waypoints.to_vec();
    }
    let origin = waypoints[0];
    let n = waypoints.len();
    let mut us = Vec::with_capacity(n);
    let mut vs = Vec::with_capacity(n);
    for &w in waypoints {
        let d = sub(w, origin);
        us.push(dot(d, cross));
        vs.push(dot(d, flow));
    }
    // 防御性确保 v 严格递增。
    for i in 1..n {
        if vs[i] <= vs[i - 1] + 0.5 {
            return waypoints.to_vec();
        }
    }
    let k = n - 1;
    let mut delta = vec![0.0_f64; k];
    for i in 0..k {
        delta[i] = (us[i + 1] - us[i]) / (vs[i + 1] - vs[i]);
    }
    let mut slope = vec![0.0_f64; n];
    // 首尾采用与单层直连样条一致的流向零斜率切线（经典 dot 垂直进出端口），
    // 确保相邻直连边与跨层长边在拓扑零交叉时几何上严格零交叉且箭头端正切入轮廓。
    slope[0] = 0.0;
    slope[n - 1] = 0.0;
    for i in 1..k {
        if delta[i - 1] * delta[i] <= 1e-9 {
            // 拐点或局部极值点保持主轴平行切线，彻底杜绝过冲碰卡。
            slope[i] = 0.0;
        } else {
            let h1 = vs[i] - vs[i - 1];
            let h2 = vs[i + 1] - vs[i];
            let w1 = 2.0 * h2 + h1;
            let w2 = h2 + 2.0 * h1;
            let harmonic = (w1 + w2) / (w1 / delta[i - 1] + w2 / delta[i]);
            slope[i] = harmonic.clamp(-1.8, 1.8);
        }
    }
    // Fritsch–Carlson 单调半径约束。
    for i in 0..k {
        if delta[i].abs() < 1e-9 {
            slope[i] = 0.0;
            slope[i + 1] = 0.0;
        } else {
            let alpha = slope[i] / delta[i];
            let beta = slope[i + 1] / delta[i];
            let r2 = alpha * alpha + beta * beta;
            if r2 > 9.0 {
                let factor = 3.0 / r2.sqrt();
                slope[i] = factor * alpha * delta[i];
                slope[i + 1] = factor * beta * delta[i];
            }
        }
    }

    let mut out = Vec::with_capacity(k * HERMITE_STEPS_CURVED + 1);
    for i in 0..k {
        let p0 = waypoints[i];
        let p3 = waypoints[i + 1];
        let dv = vs[i + 1] - vs[i];
        let straight =
            (us[i + 1] - us[i]).abs() < 0.15 && slope[i].abs() < 1e-3 && slope[i + 1].abs() < 1e-3;
        let steps = if straight {
            HERMITE_STEPS_STRAIGHT
        } else {
            let ratio = (us[i + 1] - us[i]).abs() / dv.max(1.0);
            ((ratio * 8.0).ceil() as usize).clamp(HERMITE_STEPS_CURVED, 32)
        };
        let zero_slopes = slope[i].abs() < 1e-6 && slope[i + 1].abs() < 1e-6;
        let handle = if zero_slopes { dv * 0.48 } else { dv / 3.0 };
        let p1 = add(
            p0,
            add(scale(flow, handle), scale(cross, dv / 3.0 * slope[i])),
        );
        let p2 = sub(
            p3,
            add(scale(flow, handle), scale(cross, dv / 3.0 * slope[i + 1])),
        );
        let start_step = usize::from(i > 0);
        for s in start_step..=steps {
            let t = s as f64 / steps as f64;
            out.push(eval_cubic(p0, p1, p2, p3, t));
        }
    }
    out
}

/// 单层直连/斜向单边的 `dot` 风格平滑三次贝塞尔曲线。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_single_span_spline(
    p0: Point,
    p3: Point,
    flow: Point,
    cross: Point,
    bow_offset: f64,
    src_outline: &[Point],
    dst_outline: &[Point],
    u_bounds: (f64, f64),
    origin_u: Point,
) -> Vec<Point> {
    let chord = sub(p3, p0);
    let len = norm(chord);
    if len < 1e-6 {
        return vec![p0, p3];
    }
    let dv = dot(chord, flow);
    let du = dot(chord, cross);
    // 无弧偏且近似竖直/水平对齐时，退化为利落干净的直线。
    if bow_offset.abs() < 0.05 && du.abs() <= 1.5 {
        return vec![p0, p3];
    }

    let clamp_u = |p: Point| -> Point {
        let cur_u = dot(sub(p, origin_u), cross);
        let clamped = cur_u.clamp(u_bounds.0, u_bounds.1);
        add(p, scale(cross, clamped - cur_u))
    };

    if bow_offset.abs() >= 0.05 {
        // 平行边 / 双向互连边：沿弦法向对称弓出，B(0.5) 精确偏移 bow_offset。
        let chord_dir = scale(chord, 1.0 / len);
        let perp_raw = Point {
            x: -chord_dir.y,
            y: chord_dir.x,
        };
        let normal = if dot(perp_raw, cross) >= 0.0 {
            perp_raw
        } else {
            scale(perp_raw, -1.0)
        };
        let ctrl_offset = bow_offset * (4.0 / 3.0);
        let mut p1 = clamp_u(add(add(p0, scale(chord, 0.30)), scale(normal, ctrl_offset)));
        let mut p2 = clamp_u(add(add(p0, scale(chord, 0.70)), scale(normal, ctrl_offset)));
        // 保证控制点沿流向位于两卡片间隙内部，不反折刺入端点形状。
        let min_v = 8.0_f64.min(dv * 0.25);
        let p1_v = dot(sub(p1, p0), flow);
        if p1_v < min_v {
            p1 = add(p1, scale(flow, min_v - p1_v));
        }
        let p2_v = dot(sub(p3, p2), flow);
        if p2_v < min_v {
            p2 = sub(p2, scale(flow, min_v - p2_v));
        }
        return sample_cubic_safe(
            p0,
            p1,
            p2,
            p3,
            flow,
            BEZIER_STEPS_PARALLEL,
            src_outline,
            dst_outline,
        );
    }

    // 单边斜向连接：采用与单调 Hermite 零斜率段完全一致的流向垂直进出三次参数化（0.48·dv），
    // 兼顾超顺滑大半径 S 弧与数学严格零交叉（同一走廊内任意无交叉直连/长边永不相交）。
    let p1 = clamp_u(add(p0, scale(flow, dv * 0.48)));
    let p2 = clamp_u(sub(p3, scale(flow, dv * 0.48)));
    sample_cubic_safe(
        p0,
        p1,
        p2,
        p3,
        flow,
        BEZIER_STEPS_SINGLE,
        src_outline,
        dst_outline,
    )
}

/// 采样三次贝塞尔曲线，若首/尾相邻采样点因菱形等斜轮廓略微擦入端点内部，
/// 自动把控制柄向纯流向微调直至首尾均从轮廓外侧洁净离开/切入。
#[allow(clippy::too_many_arguments)]
fn sample_cubic_safe(
    p0: Point,
    mut p1: Point,
    mut p2: Point,
    p3: Point,
    flow: Point,
    steps: usize,
    src_outline: &[Point],
    dst_outline: &[Point],
) -> Vec<Point> {
    let dv = dot(sub(p3, p0), flow).max(8.0);
    let safe_p1 = add(p0, scale(flow, dv * 0.42));
    let safe_p2 = sub(p3, scale(flow, dv * 0.42));
    for _ in 0..4 {
        let pts = sample_cubic(p0, p1, p2, p3, steps);
        let src_bad = pts
            .get(1)
            .is_some_and(|p| point_in_polygon(*p, src_outline));
        let dst_bad = pts
            .get(pts.len().saturating_sub(2))
            .is_some_and(|p| point_in_polygon(*p, dst_outline));
        if !src_bad && !dst_bad {
            return pts;
        }
        if src_bad {
            p1 = Point {
                x: (p1.x + safe_p1.x) * 0.5,
                y: (p1.y + safe_p1.y) * 0.5,
            };
        }
        if dst_bad {
            p2 = Point {
                x: (p2.x + safe_p2.x) * 0.5,
                y: (p2.y + safe_p2.y) * 0.5,
            };
        }
    }
    sample_cubic(p0, p1, p2, p3, steps)
}

/// 严格避卡外推：当采样样条擦碰任意非端点卡片（含安全外扩 `pad`）时，
/// 沿背离卡片中心方向迭代调整/插入中间导引点并重新拟合单调 $C^1$ 样条。
#[allow(clippy::too_many_arguments)]
pub(crate) fn avoid_cards_on_spline(
    initial_points: Vec<Point>,
    initial_waypoints: &[Point],
    obstacles: &[Rect],
    flow: Point,
    cross: Point,
    u_bounds: (f64, f64),
    origin: Point,
    desired_clearance: f64,
) -> Vec<Point> {
    if obstacles.is_empty() || initial_points.len() < 2 {
        return initial_points;
    }
    let to_u = |p: Point| dot(sub(p, origin), cross);
    let to_v = |p: Point| dot(sub(p, origin), flow);
    let from_uv = |u: f64, v: f64| add(origin, add(scale(cross, u), scale(flow, v)));

    let rect_uv = |r: Rect| -> (f64, f64, f64, f64) {
        let corners = [
            Point { x: r.x, y: r.y },
            Point {
                x: r.x + r.width,
                y: r.y,
            },
            Point {
                x: r.x + r.width,
                y: r.y + r.height,
            },
            Point {
                x: r.x,
                y: r.y + r.height,
            },
        ];
        let mut u0 = f64::INFINITY;
        let mut u1 = f64::NEG_INFINITY;
        let mut v0 = f64::INFINITY;
        let mut v1 = f64::NEG_INFINITY;
        for c in corners {
            let cu = to_u(c);
            let cv = to_v(c);
            u0 = u0.min(cu);
            u1 = u1.max(cu);
            v0 = v0.min(cv);
            v1 = v1.max(cv);
        }
        (u0, u1, v0, v1)
    };

    let p_start = initial_points[0];
    let p_end = *initial_points.last().unwrap();
    let v_start = to_v(p_start);
    let v_end = to_v(p_end);
    if v_end <= v_start + 4.0 {
        return initial_points;
    }

    // 位于起点层（ov1 <= v_start）或终点层（ov0 >= v_end）的同层邻卡：
    // 不得让外扩 pad 沿流向渗入走廊内部引发误报绕行；仅对真正横亘于 (v_start, v_end) 的中间层障碍施加外扩净空。
    let padded_obs = |obs: Rect, pad: f64| -> Rect {
        let (_, _, ov0, ov1) = rect_uv(obs);
        if ov1 <= v_start + 0.5 || ov0 >= v_end - 0.5 {
            obs
        } else {
            inflate(obs, pad)
        }
    };

    let hits_any = |pts: &[Point], pad: f64| -> Option<(usize, Point)> {
        for (obs_idx, &obs) in obstacles.iter().enumerate() {
            let padded = padded_obs(obs, pad);
            for pair in pts.windows(2) {
                if segment_intersects(pair[0], pair[1], padded) {
                    let mid = Point {
                        x: (pair[0].x + pair[1].x) * 0.5,
                        y: (pair[0].y + pair[1].y) * 0.5,
                    };
                    return Some((obs_idx, mid));
                }
            }
        }
        None
    };

    let top_pad = desired_clearance.clamp(1.2, CARD_CLEARANCE);
    if hits_any(&initial_points, top_pad).is_none() {
        return initial_points;
    }

    let mut guides: Vec<(f64, f64)> = if initial_waypoints.len() >= 3 {
        initial_waypoints
            .iter()
            .map(|&p| (to_u(p), to_v(p)))
            .collect()
    } else {
        vec![(to_u(p_start), v_start), (to_u(p_end), v_end)]
    };

    let mut current = initial_points;
    for pad in [top_pad, top_pad.min(3.0), top_pad.min(1.5)] {
        for _ in 0..MAX_AVOID_ITERS {
            let Some((obs_idx, hit_pt)) = hits_any(&current, pad) else {
                return current;
            };
            let obs = obstacles[obs_idx];
            let (ou0, ou1, ov0, ov1) = rect_uv(obs);
            let obs_u_mid = (ou0 + ou1) * 0.5;
            let obs_v_mid = ((ov0 + ov1) * 0.5).clamp(v_start + 4.0, v_end - 4.0);
            let hit_u = to_u(hit_pt);
            let left_u = ou0 - pad - 2.5;
            let right_u = ou1 + pad + 2.5;
            let left_ok = left_u >= u_bounds.0;
            let right_ok = right_u <= u_bounds.1;
            let clear_of_others = |cand_u: f64| -> bool {
                let probe = from_uv(cand_u, obs_v_mid);
                obstacles
                    .iter()
                    .enumerate()
                    .all(|(idx, r)| idx == obs_idx || !inflate(*r, 1.0).contains(probe))
            };
            let target_u = match (
                left_ok && clear_of_others(left_u),
                right_ok && clear_of_others(right_u),
            ) {
                (true, true) => {
                    // 优先向背离障碍卡片中心（且离当前采样点更近）的一侧外推。
                    if (hit_u - obs_u_mid).abs() > 1.0 {
                        if hit_u < obs_u_mid { left_u } else { right_u }
                    } else if (left_u - hit_u).abs() <= (right_u - hit_u).abs() {
                        left_u
                    } else {
                        right_u
                    }
                }
                (true, false) => left_u,
                (false, true) => right_u,
                (false, false) => {
                    // 极窄画布：在画布边界内挑选离其它卡片最远的一侧。
                    if left_ok && (!right_ok || (left_u - hit_u).abs() <= (right_u - hit_u).abs()) {
                        left_u
                    } else if right_ok {
                        right_u
                    } else if hit_u < obs_u_mid {
                        u_bounds.0
                    } else {
                        u_bounds.1
                    }
                }
            }
            .clamp(u_bounds.0, u_bounds.1);

            // 更新覆盖障碍高度区间 [ov0 - pad - 2, ov1 + pad + 2] 内的全部中间导引点，
            // 避免只改上缘导引点而遗留旧下缘导引点产生折返尖刺。
            let span_indices: Vec<usize> = guides
                .iter()
                .enumerate()
                .skip(1)
                .take(guides.len().saturating_sub(2))
                .filter(|(_, g)| g.1 >= ov0 - pad - 2.5 && g.1 <= ov1 + pad + 2.5)
                .map(|(i, _)| i)
                .collect();
            if !span_indices.is_empty() {
                let existing_u = if target_u >= obs_u_mid {
                    span_indices
                        .iter()
                        .map(|&i| guides[i].0)
                        .fold(f64::NEG_INFINITY, f64::max)
                } else {
                    span_indices
                        .iter()
                        .map(|&i| guides[i].0)
                        .fold(f64::INFINITY, f64::min)
                };
                // 只向外推、绝不把本来就在更外侧车道的平行长边往障碍侧拉回（避免双长边塌缩重合）。
                let already_outer = (target_u >= obs_u_mid && existing_u >= target_u)
                    || (target_u < obs_u_mid && existing_u <= target_u);
                let eff_u =
                    if already_outer { existing_u } else { target_u }.clamp(u_bounds.0, u_bounds.1);
                let already_aligned = span_indices
                    .iter()
                    .all(|&i| (guides[i].0 - eff_u).abs() < 0.5);
                for &i in &span_indices {
                    guides[i].0 = eff_u;
                }
                if already_aligned {
                    // 导引点已在安全外侧但曲线仍擦碰障碍四角时，在障碍上下缘外侧各加导引点平滑绕行。
                    let v_top = (ov0 - pad - 2.0).clamp(v_start + 3.0, obs_v_mid - 1.0);
                    let v_bot = (ov1 + pad + 2.0).clamp(obs_v_mid + 1.0, v_end - 3.0);
                    if v_top > v_start + 2.0 && guides.iter().all(|g| (g.1 - v_top).abs() > 2.0) {
                        guides.push((eff_u, v_top));
                    }
                    if v_bot < v_end - 2.0 && guides.iter().all(|g| (g.1 - v_bot).abs() > 2.0) {
                        guides.push((eff_u, v_bot));
                    }
                }
            } else {
                guides.push((target_u, obs_v_mid));
            }
            guides.sort_by(|a, b| a.1.total_cmp(&b.1));
            // 合并过近的 v 导引点。
            let mut merged: Vec<(f64, f64)> = Vec::with_capacity(guides.len());
            for g in guides {
                if let Some(last) = merged.last_mut()
                    && (g.1 - last.1).abs() < 1.5
                {
                    if (g.1 - v_start).abs() > 0.5 && (g.1 - v_end).abs() > 0.5 {
                        last.0 = g.0;
                    }
                    continue;
                }
                merged.push(g);
            }
            guides = merged;
            let pts: Vec<Point> = guides.iter().map(|&(u, v)| from_uv(u, v)).collect();
            current = sample_monotone_hermite(&pts, flow, cross);
        }
        if hits_any(&current, 1.0).is_none() {
            return current;
        }
    }

    // 终极安全绕行：若极窄画布下仍擦碰障碍，从整排卡片最外侧边缘绕行。
    if hits_any(&current, 1.0).is_some() {
        let mut min_u = f64::INFINITY;
        let mut max_u = f64::NEG_INFINITY;
        for &obs in obstacles {
            let (ou0, ou1, ov0, ov1) = rect_uv(obs);
            if ov1 > v_start && ov0 < v_end {
                min_u = min_u.min(ou0);
                max_u = max_u.max(ou1);
            }
        }
        if min_u.is_finite() {
            let candidates = [
                (min_u - 5.0).clamp(u_bounds.0, u_bounds.1),
                (max_u + 5.0).clamp(u_bounds.0, u_bounds.1),
            ];
            for side_u in candidates {
                let v1 = v_start + (v_end - v_start) * 0.25;
                let v2 = v_start + (v_end - v_start) * 0.75;
                let pts = vec![p_start, from_uv(side_u, v1), from_uv(side_u, v2), p_end];
                let detour = sample_monotone_hermite(&pts, flow, cross);
                if hits_any(&detour, 1.0).is_none() {
                    return detour;
                }
            }
        }
    }
    current
}

/// 自环：在节点最空旷一侧绘制柔和圆润的泪滴/拱形三次贝塞尔闭环。
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_self_loop_spline(
    rect: Rect,
    shape: Shape,
    loop_index: usize,
    label: Option<(f64, f64)>,
    loop_span: f64,
    vertical: bool,
    flow: Point,
    cross: Point,
    u_bounds: (f64, f64),
    origin: Point,
) -> (Vec<Point>, Point) {
    let center = Point {
        x: rect.x + rect.width / 2.0,
        y: rect.y + rect.height / 2.0,
    };
    let (reach, _) = loop_reach(loop_index, label, vertical);
    let size_u = if vertical { rect.width } else { rect.height };
    let size_v = if vertical { rect.height } else { rect.width };
    let cur_u = dot(sub(center, origin), cross);
    let right_space = u_bounds.1 - (cur_u + size_u / 2.0);
    let left_space = (cur_u - size_u / 2.0) - u_bounds.0;
    let positive_side = right_space >= reach || right_space >= left_space;
    let side_dir = if positive_side {
        cross
    } else {
        scale(cross, -1.0)
    };
    let eff_reach = reach.min(if positive_side {
        right_space.max(16.0)
    } else {
        left_space.max(16.0)
    });
    let d = PORT_GAP.min(size_v * 0.30).min(loop_span).max(4.0);
    let port_axis_vertical = !vertical;
    let port_positive = positive_side;
    let side_port = |offset_v: f64| -> Point {
        let probe = add(center, scale(flow, offset_v));
        let fixed = if port_axis_vertical { probe.x } else { probe.y };
        crate::shape::port(shape, rect, port_axis_vertical, fixed, port_positive)
    };
    let p_out = side_port(d);
    let p_in = side_port(-d);
    let apex = add(center, scale(side_dir, size_u / 2.0 + eff_reach));
    let spread = (d * 1.45).max(14.0);
    let c1 = add(
        add(p_out, scale(side_dir, eff_reach * 0.85)),
        scale(flow, spread * 0.45),
    );
    let c2 = add(apex, scale(flow, spread));
    let c3 = sub(apex, scale(flow, spread));
    let c4 = sub(
        add(p_in, scale(side_dir, eff_reach * 0.85)),
        scale(flow, spread * 0.45),
    );
    let mut pts = sample_cubic(p_out, c1, c2, apex, LOOP_HALF_STEPS);
    let second = sample_cubic(apex, c3, c4, p_in, LOOP_HALF_STEPS);
    pts.extend_from_slice(&second[1..]);
    (pts, apex)
}

/// 跨多层长边 / 外侧回边：尝试拟合整条连续外凸的单段三次贝塞尔大弧，彻底消除中间
/// 竖直直干与上下方折肩；经 Liang–Barsky 零穿卡、画布边界、轮廓切向、同侧端口防交叉
/// 与零新增交叉严格核验，无法安全外拱时返回 `None` 交由有界通道样条回退。
#[allow(clippy::too_many_arguments)]
fn try_sweeping_long_arc(
    p_start: Point,
    p_end: Point,
    flow: Point,
    cross: Point,
    origin: Point,
    u_bounds: (f64, f64),
    vertical: bool,
    available_width: f64,
    side_sign: f64,
    is_outer: bool,
    dummy_uvs: &[(f64, f64)],
    src_rect: Rect,
    dst_rect: Rect,
    src_outline: &[Point],
    dst_outline: &[Point],
    non_endpoint_cards: &[Rect],
    clear_pad: f64,
    edge_index: usize,
    all_paths: &[Vec<Point>],
    edge_visible: &[bool],
    base_crossings: usize,
    sibling_stubs: &[(Point, Point)],
    same_side_long_paths: &[Vec<Point>],
) -> Option<Vec<Point>> {
    const STEPS: usize = 36;
    const PROFILES: [(f64, f64); 8] = [
        (0.32, 0.32),
        (0.26, 0.30),
        (0.30, 0.26),
        (0.22, 0.28),
        (0.28, 0.22),
        (0.16, 0.26),
        (0.26, 0.16),
        (0.42, 0.24),
    ];

    let to_u = |p: Point| dot(sub(p, origin), cross);
    let to_v = |p: Point| dot(sub(p, origin), flow);
    let from_uv = |uu: f64, vv: f64| add(origin, add(scale(cross, uu), scale(flow, vv)));

    let rect_uv = |r: Rect| -> (f64, f64, f64, f64) {
        let corners = [
            Point { x: r.x, y: r.y },
            Point {
                x: r.x + r.width,
                y: r.y,
            },
            Point {
                x: r.x + r.width,
                y: r.y + r.height,
            },
            Point {
                x: r.x,
                y: r.y + r.height,
            },
        ];
        let mut u0 = f64::INFINITY;
        let mut u1 = f64::NEG_INFINITY;
        let mut v0 = f64::INFINITY;
        let mut v1 = f64::NEG_INFINITY;
        for c in corners {
            let cu = to_u(c);
            let cv = to_v(c);
            u0 = u0.min(cu);
            u1 = u1.max(cu);
            v0 = v0.min(cv);
            v1 = v1.max(cv);
        }
        (u0, u1, v0, v1)
    };

    let u0 = to_u(p_start);
    let v0 = to_v(p_start);
    let u3 = to_u(p_end);
    let v3 = to_v(p_end);
    let dv = v3 - v0;
    if dv <= 12.0 || dummy_uvs.is_empty() {
        return None;
    }

    let padded_obs = |obs: Rect, pad: f64| -> Rect {
        let (_, _, ov0, ov1) = rect_uv(obs);
        if ov1 <= v0 + 0.5 || ov0 >= v3 - 0.5 {
            obs
        } else {
            inflate(obs, pad)
        }
    };

    // 在给定高度 v 处插值出原始虚拟通道的横向坐标，用于区分内侧/外侧障碍卡片。
    let dummy_u_at = |v: f64| -> f64 {
        let mut best = dummy_uvs[0];
        let mut best_dv = (best.1 - v).abs();
        for &cand in &dummy_uvs[1..] {
            let d = (cand.1 - v).abs();
            if d < best_dv {
                best = cand;
                best_dv = d;
            }
        }
        best.0
    };

    let dummy_outer = dummy_uvs
        .iter()
        .map(|&(du, _)| du * side_sign)
        .fold(f64::NEG_INFINITY, f64::max)
        * side_sign;
    let end_outer = (u0 * side_sign).max(u3 * side_sign) * side_sign;
    let extra_bulge = if is_outer {
        (dv * 0.068).clamp(12.0, 28.0)
    } else {
        (dv * 0.022).clamp(4.0, 10.0)
    };
    let src_center = Point {
        x: src_rect.x + src_rect.width / 2.0,
        y: src_rect.y + src_rect.height / 2.0,
    };
    let dst_center = Point {
        x: dst_rect.x + dst_rect.width / 2.0,
        y: dst_rect.y + dst_rect.height / 2.0,
    };

    let in_bounds = |pts: &[Point]| -> bool {
        pts.iter().all(|&p| {
            let pu = to_u(p);
            pu >= u_bounds.0 - 1e-4
                && pu <= u_bounds.1 + 1e-4
                && (!vertical || (p.x >= 0.0 && p.x <= available_width))
        })
    };

    let first_hit = |pts: &[Point], pad: f64| -> Option<(usize, usize, Point)> {
        for (obs_idx, &obs) in non_endpoint_cards.iter().enumerate() {
            let padded = padded_obs(obs, pad);
            for (seg_idx, pair) in pts.windows(2).enumerate() {
                if segment_intersects(pair[0], pair[1], padded) {
                    let mid = Point {
                        x: (pair[0].x + pair[1].x) * 0.5,
                        y: (pair[0].y + pair[1].y) * 0.5,
                    };
                    return Some((obs_idx, seg_idx, mid));
                }
            }
        }
        None
    };

    let pad_levels = [
        clear_pad.clamp(1.2, CARD_CLEARANCE),
        clear_pad.clamp(1.2, 3.5),
    ];
    let bulge_scales: &[f64] = if is_outer {
        &[1.0, 0.55, 0.15]
    } else {
        &[1.0, 0.35]
    };

    for &pad in &pad_levels {
        for &bscale in bulge_scales {
            let target_mid_u = dummy_outer + side_sign * extra_bulge * bscale;
            let solved_uc = (target_mid_u - 0.125 * (u0 + u3)) / 0.75;
            let min_arch_uc = end_outer + side_sign * (10.0 + 8.0 * bscale);
            let init_uc = (solved_uc * side_sign).max(min_arch_uc * side_sign) * side_sign;

            for &(alpha, beta) in &PROFILES {
                let mut u_c1 = init_uc;
                let mut u_c2 = init_uc;
                let mut hit_wall = false;

                for _ in 0..12 {
                    let p1 = from_uv(u_c1, v0 + alpha * dv);
                    let p2 = from_uv(u_c2, v3 - beta * dv);
                    let mut pts = sample_cubic(p_start, p1, p2, p_end, STEPS);

                    // 仅对真实采样点检查画布外缘，若采样点越界则按外缘超额量温和回拉控制点。
                    let mut worst_over = 0.0_f64;
                    for &p in &pts {
                        let pu = to_u(p);
                        if side_sign > 0.0 && pu > u_bounds.1 - 0.5 {
                            worst_over = worst_over.max(pu - (u_bounds.1 - 0.5));
                        } else if side_sign < 0.0 && pu < u_bounds.0 + 0.5 {
                            worst_over = worst_over.max((u_bounds.0 + 0.5) - pu);
                        }
                    }
                    if worst_over > 0.0 {
                        hit_wall = true;
                        let pullback = worst_over * 1.25 + 0.5;
                        u_c1 -= side_sign * pullback;
                        u_c2 -= side_sign * pullback;
                        let p1 = from_uv(u_c1, v0 + alpha * dv);
                        let p2 = from_uv(u_c2, v3 - beta * dv);
                        pts = sample_cubic(p_start, p1, p2, p_end, STEPS);
                    }
                    if !in_bounds(&pts) {
                        break;
                    }

                    if let Some((obs_idx, seg_idx, hit_pt)) = first_hit(&pts, pad) {
                        let obs = non_endpoint_cards[obs_idx];
                        let (ou0, ou1, ov0, ov1) = rect_uv(obs);
                        let obs_mid_u = (ou0 + ou1) * 0.5;
                        let obs_mid_v = (ov0 + ov1) * 0.5;
                        let ref_u = dummy_u_at(obs_mid_v);
                        let t_hit = (seg_idx as f64 + 0.5) / STEPS as f64;
                        let hit_u = to_u(hit_pt);
                        let bern = (3.0 * t_hit * (1.0 - t_hit)).max(0.22);
                        let inward_obs = (obs_mid_u - ref_u) * side_sign < 0.0;
                        if inward_obs {
                            if hit_wall {
                                break;
                            }
                            let want_u = if side_sign > 0.0 {
                                ou1 + pad + 2.5
                            } else {
                                ou0 - pad - 2.5
                            };
                            let need = ((want_u - hit_u) * side_sign).max(3.5);
                            let step = (need / bern).clamp(4.0, 120.0);
                            u_c1 += side_sign * step * (1.0 - t_hit).clamp(0.25, 1.0);
                            u_c2 += side_sign * step * t_hit.clamp(0.25, 1.0);
                        } else {
                            let want_u = if side_sign > 0.0 {
                                ou0 - pad - 2.5
                            } else {
                                ou1 + pad + 2.5
                            };
                            let need = ((hit_u - want_u) * side_sign).max(3.5);
                            let step = (need / bern).clamp(4.0, 90.0);
                            u_c1 -= side_sign * step * (1.0 - t_hit).clamp(0.25, 1.0);
                            u_c2 -= side_sign * step * t_hit.clamp(0.25, 1.0);
                        }
                        continue;
                    }

                    // 零穿卡：检查轮廓切向、光滑度、同侧端口无交叉及与他边交叉数不恶化。
                    let n = pts.len();
                    let mid_first = Point {
                        x: (pts[0].x + pts[1].x) * 0.5,
                        y: (pts[0].y + pts[1].y) * 0.5,
                    };
                    let mid_last = Point {
                        x: (pts[n - 2].x + pts[n - 1].x) * 0.5,
                        y: (pts[n - 2].y + pts[n - 1].y) * 0.5,
                    };
                    let outline_bad = point_in_polygon(pts[1], src_outline)
                        || point_in_polygon(mid_first, src_outline)
                        || point_in_polygon(pts[n - 2], dst_outline)
                        || point_in_polygon(mid_last, dst_outline);
                    if outline_bad {
                        break;
                    }
                    let start_out = dot(sub(pts[1], pts[0]), flow) > 0.0
                        && dot(sub(pts[0], pts[1]), sub(src_center, pts[1])) > 0.0;
                    let end_in = dot(sub(pts[n - 1], pts[n - 2]), flow) > 0.0
                        && dot(sub(pts[n - 1], pts[n - 2]), sub(dst_center, pts[n - 2])) > 0.0;
                    if !start_out || !end_in {
                        break;
                    }
                    if max_turn_angle_deg(&pts) >= 25.0 {
                        break;
                    }
                    let stub_cross = sibling_stubs.iter().any(|&(sa, sb)| {
                        segments_properly_cross(pts[0], pts[1], sa, sb)
                            || segments_properly_cross(pts[n - 2], pts[n - 1], sa, sb)
                    });
                    if stub_cross {
                        if is_outer && !hit_wall {
                            u_c1 += side_sign * 14.0;
                            u_c2 += side_sign * 14.0;
                            continue;
                        }
                        break;
                    }
                    let mut cand_crossings = 0usize;
                    for (other_idx, other_path) in all_paths.iter().enumerate() {
                        if other_idx == edge_index || !edge_visible[other_idx] {
                            continue;
                        }
                        cand_crossings += count_pair_crossings(&pts, other_path);
                    }
                    if cand_crossings > base_crossings {
                        if is_outer && !hit_wall {
                            u_c1 += side_sign * 16.0;
                            u_c2 += side_sign * 16.0;
                            continue;
                        } else if !is_outer {
                            u_c1 -= side_sign * 14.0;
                            u_c2 -= side_sign * 6.0;
                            continue;
                        }
                        break;
                    }
                    // 同侧已升级的相邻外弧保持清晰间距，形成同心嵌套大弧而非贴靠重叠。
                    let mid_pt = pts[n / 2];
                    let too_close_long = same_side_long_paths.iter().any(|other| {
                        other
                            .windows(2)
                            .map(|pair| point_to_segment(mid_pt, pair[0], pair[1]).1)
                            .fold(f64::INFINITY, f64::min)
                            < 12.0
                    });
                    if too_close_long {
                        if is_outer && !hit_wall {
                            u_c1 += side_sign * 14.0;
                            u_c2 += side_sign * 14.0;
                            continue;
                        }
                        break;
                    }
                    return Some(pts);
                }
            }
        }
    }
    None
}

/// 计算折线累计弧长表，支持按弧长比例 `t ∈ [0, 1]` 均匀采样 `(点, 切向, 法向)`。
pub(crate) struct ArcTable {
    cum: Vec<f64>,
    pub(crate) total: f64,
}

impl ArcTable {
    pub(crate) fn new(path: &[Point]) -> Self {
        let mut cum = Vec::with_capacity(path.len());
        let mut acc = 0.0;
        if !path.is_empty() {
            cum.push(0.0);
            for pair in path.windows(2) {
                acc += norm(sub(pair[1], pair[0]));
                cum.push(acc);
            }
        }
        Self { cum, total: acc }
    }

    pub(crate) fn sample(&self, path: &[Point], frac: f64) -> (Point, Point, Point) {
        if path.is_empty() {
            return (
                Point { x: 0.0, y: 0.0 },
                Point { x: 1.0, y: 0.0 },
                Point { x: 0.0, y: 1.0 },
            );
        }
        if path.len() == 1 || self.total < 1e-9 {
            return (path[0], Point { x: 1.0, y: 0.0 }, Point { x: 0.0, y: 1.0 });
        }
        let target = (frac.clamp(0.0, 1.0)) * self.total;
        let idx = match self.cum.binary_search_by(|v| v.total_cmp(&target)) {
            Ok(i) => i.min(path.len() - 2),
            Err(i) => i.saturating_sub(1).min(path.len() - 2),
        };
        let a = path[idx];
        let b = path[idx + 1];
        let seg_len = (self.cum[idx + 1] - self.cum[idx]).max(1e-9);
        let local = ((target - self.cum[idx]) / seg_len).clamp(0.0, 1.0);
        let pt = Point {
            x: a.x + (b.x - a.x) * local,
            y: a.y + (b.y - a.y) * local,
        };
        let tang = normalize(sub(b, a));
        let normal = Point {
            x: -tang.y,
            y: tang.x,
        };
        (pt, tang, normal)
    }
}

fn shortest_connector_path(rect: Rect, path: &[Point]) -> Option<(Point, Point, f64)> {
    let mut best: Option<(Point, Point, f64)> = None;
    for pair in path.windows(2) {
        let cand = rect_to_segment(rect, pair[0], pair[1]);
        if best.is_none_or(|(_, _, old)| cand.2 < old) {
            best = Some(cand);
        }
    }
    best
}

pub(crate) fn path_distance(rect: Rect, path: &[Point]) -> f64 {
    shortest_connector_path(rect, path).map_or(f64::INFINITY, |(_, _, d)| d)
}

pub(crate) fn attribution_clear_spline(
    rect: Rect,
    owner: usize,
    paths: &[Vec<Point>],
    path_bounds: &[Rect],
    cards: &[Rect],
) -> bool {
    let Some((p_rect, p_seg, dist)) = shortest_connector_path(rect, &paths[owner]) else {
        return true;
    };
    if dist <= 0.5 {
        return true;
    }
    let trim = (0.25 / dist).min(0.4);
    let start = Point {
        x: p_rect.x + (p_seg.x - p_rect.x) * trim,
        y: p_rect.y + (p_seg.y - p_rect.y) * trim,
    };
    let end = Point {
        x: p_seg.x + (p_rect.x - p_seg.x) * trim,
        y: p_seg.y + (p_rect.y - p_seg.y) * trim,
    };
    let ray_box = Rect {
        x: start.x.min(end.x) - 0.5,
        y: start.y.min(end.y) - 0.5,
        width: (start.x - end.x).abs() + 1.0,
        height: (start.y - end.y).abs() + 1.0,
    };
    for (other, path) in paths.iter().enumerate() {
        if other == owner || path.len() < 2 || !ray_box.intersects(path_bounds[other]) {
            continue;
        }
        for pair in path.windows(2) {
            if segments_properly_cross(start, end, pair[0], pair[1]) {
                return false;
            }
        }
    }
    !cards
        .iter()
        .any(|card| segment_intersects(start, end, shrink_rect(*card, 0.5)))
}

pub(crate) fn shrink_rect(r: Rect, by: f64) -> Rect {
    Rect {
        x: r.x + by,
        y: r.y + by,
        width: (r.width - 2.0 * by).max(0.0),
        height: (r.height - 2.0 * by).max(0.0),
    }
}

/// 估算每条层间走廊的理想 `ranksep`，使稀疏链紧凑（如 research.mmd）而密集多标签层舒展。
fn compute_corridor_gaps(input: &RouteInput<'_>, extra: &[f64], u_span: f64) -> Vec<f64> {
    let graph = input.graph;
    let layer_count = graph.layers.len();
    let corridors = layer_count.saturating_sub(1);
    let vertical = input.transform.vertical();
    let mut gaps = vec![0.0; corridors];

    for corridor in 0..corridors {
        let mut direct_edges = 0usize;
        let mut direct_labeled = 0usize;
        let mut direct_label_w_sum = 0.0_f64;
        let mut max_label_w = 0.0_f64;
        let mut has_back_direct = false;
        let mut pair_counts: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut pair_labeled: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        let mut span_edges: Vec<(f64, f64)> = Vec::new();

        for (edge_index, chain) in graph.chains.iter().enumerate() {
            let Some(chain) = chain else { continue };
            let info = input.edges[edge_index];
            for pair in chain.windows(2) {
                if graph.nodes[pair[0]].layer != corridor {
                    continue;
                }
                span_edges.push((input.u[pair[0]], input.u[pair[1]]));
                let direct = chain.len() == 2;
                if direct {
                    direct_edges += 1;
                    let key = (chain[0], chain[1]);
                    *pair_counts.entry(key).or_default() += 1;
                    if let Some((w, _)) = info.label {
                        direct_labeled += 1;
                        direct_label_w_sum += w + 10.0;
                        max_label_w = max_label_w.max(w);
                        *pair_labeled.entry(key).or_default() += 1;
                        if info.reversed {
                            has_back_direct = true;
                        }
                    }
                }
            }
        }
        // 统计该走廊内线段对交叉数（决定弧线与错层标签所需纵向呼吸量）。
        let mut local_crossings = 0usize;
        for i in 0..span_edges.len() {
            for j in i + 1..span_edges.len() {
                let (a0, a1) = span_edges[i];
                let (b0, b1) = span_edges[j];
                if (a0 < b0 - 0.5 && a1 > b1 + 0.5) || (a0 > b0 + 0.5 && a1 < b1 - 0.5) {
                    local_crossings += 1;
                }
            }
        }
        let max_parallel = pair_counts.values().copied().max().unwrap_or(0);
        let max_parallel_labeled = pair_labeled.values().copied().max().unwrap_or(0);

        let gap = if vertical {
            if direct_labeled == 0 {
                if local_crossings > 0 || max_parallel >= 2 || span_edges.len() >= 4 {
                    input.spacing.layer.max(46.0)
                } else {
                    input.spacing.layer
                }
            } else if direct_labeled == 1 && local_crossings == 0 {
                58.0_f64.max(input.spacing.layer + 24.0)
            } else if direct_labeled == 2 && max_parallel_labeled <= 1 && local_crossings == 0 {
                64.0
            } else {
                let corridor_w = u_span.max(input.available_width * 0.72).max(120.0);
                let width_tiers =
                    (direct_label_w_sum / (corridor_w * 0.78)).ceil().max(1.0) as usize;
                let density_tiers =
                    if direct_labeled >= 5 || (direct_labeled >= 3 && local_crossings > 0) {
                        2
                    } else {
                        1
                    };
                let parallel_tiers = if max_parallel_labeled >= 2 && corridor_w < 340.0 {
                    2
                } else {
                    1
                };
                let tiers = width_tiers
                    .max(density_tiers)
                    .max(parallel_tiers)
                    .clamp(1, 4);
                let end_clear = if has_back_direct { 42.0 } else { 38.0 };
                let per_tier = EDGE_LABEL_HEIGHT + 12.0;
                let cross_boost = if local_crossings > 0 { 10.0 } else { 0.0 };
                let parallel_boost = if max_parallel_labeled >= 2 { 8.0 } else { 0.0 };
                let base = end_clear + tiers as f64 * per_tier + cross_boost + parallel_boost;
                // 保持紧凑美感，避免把单层隙拉得过空。
                base.max(if direct_edges >= 4 { 82.0 } else { 66.0 })
            }
        } else {
            // LR / RL：层距直接沿水平 X 轴展开，需完整容纳水平标签 + 两端箭头净空。
            if max_label_w > 0.0 {
                let arrow_room = if has_back_direct { 44.0 } else { 38.0 };
                (max_label_w + arrow_room).max(56.0)
            } else if local_crossings > 0 || max_parallel >= 2 {
                52.0
            } else {
                44.0
            }
        };
        gaps[corridor] = gap + extra[corridor];
    }
    gaps
}

/// 对整个连通分量执行 `dot` 风格样条布线与轻盈光晕标签排布。
pub(crate) fn route(input: &RouteInput<'_>) -> RouteOutput {
    let graph = input.graph;
    let layer_count = graph.layers.len();
    let corridors = layer_count.saturating_sub(1);
    let vertical = input.transform.vertical();
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    for (index, node) in graph.nodes.iter().enumerate() {
        u_min = u_min.min(input.u[index] - node.size_u / 2.0 - node.margin_lo);
        u_max = u_max.max(input.u[index] + node.size_u / 2.0 + node.margin_hi);
    }
    if !u_min.is_finite() {
        u_min = 0.0;
        u_max = 0.0;
    }
    let u_span = (u_max - u_min).max(0.0);

    let mut extra = vec![0.0_f64; corridors];
    let strict_labels = !vertical || input.available_width >= 300.0;
    let max_attempts = if vertical {
        if strict_labels { 8 } else { 3 }
    } else {
        1
    };

    let mut last_output = None;
    for attempt in 0..max_attempts {
        let gaps = compute_corridor_gaps(input, &extra, u_span);
        let (output, blocked_corridors) = route_once(
            input,
            &gaps,
            u_min,
            u_max,
            strict_labels,
            attempt + 1 == max_attempts,
        );
        if blocked_corridors.is_empty() || attempt + 1 == max_attempts {
            return output;
        }
        for c in blocked_corridors {
            if c < extra.len() {
                extra[c] += 28.0;
            }
        }
        last_output = Some(output);
    }
    last_output.expect("at least one routing attempt")
}

fn route_once(
    input: &RouteInput<'_>,
    corridor_gaps: &[f64],
    u_min: f64,
    u_max: f64,
    strict_labels: bool,
    allow_fallback: bool,
) -> (RouteOutput, Vec<usize>) {
    let graph = input.graph;
    let u = input.u;
    let layer_count = graph.layers.len();
    let real_count = input.shapes.len();
    let transform = input.transform;
    let vertical = transform.vertical();
    let (flow, cross) = axes(transform);

    // 1. 计算层厚与层轴中心坐标 v_center。
    let thickness: Vec<f64> = graph
        .layers
        .iter()
        .map(|layer| {
            layer
                .iter()
                .map(|node| graph.nodes[*node].size_v)
                .fold(0.0, f64::max)
        })
        .collect();
    let mut v_top = vec![0.0; layer_count];
    for layer in 1..layer_count {
        v_top[layer] = v_top[layer - 1] + thickness[layer - 1] + corridor_gaps[layer - 1];
    }
    let v_total = if layer_count == 0 {
        0.0
    } else {
        v_top[layer_count - 1] + thickness[layer_count - 1]
    };
    let v_center = |node: usize| -> f64 {
        let layer = graph.nodes[node].layer;
        v_top[layer] + thickness[layer] / 2.0
    };

    // 2. 在可用宽度内居中放置节点，为外侧平行弧与光晕标签预留自然呼吸空间。
    let u_span = (u_max - u_min).max(0.0);
    let side_pad = if vertical {
        ((input.available_width - u_span) * 0.5).max(0.0)
    } else {
        28.0
    };
    let work_u_lo = 0.5_f64;
    let work_u_hi = if vertical {
        (input.available_width - 0.5).max(work_u_lo)
    } else {
        (u_span + side_pad * 2.0 - 0.5).max(work_u_lo)
    };
    let to_xy = |uu: f64, vv: f64| transform.point(uu - u_min + side_pad, vv, v_total);
    let origin = to_xy(u_min - side_pad, 0.0);

    let mut rects = Vec::with_capacity(real_count);
    let mut outlines = Vec::with_capacity(real_count);
    for node in 0..real_count {
        let layered = &graph.nodes[node];
        let center = to_xy(u[node], v_center(node));
        let (width, height) = transform.real_size(layered.size_u, layered.size_v);
        let rect = Rect {
            x: center.x - width / 2.0,
            y: center.y - height / 2.0,
            width,
            height,
        };
        outlines.push(crate::shape::outline(input.shapes[node], rect));
        rects.push(rect);
    }

    // 3. 识别单层同节点对平行边与双向边分组，分配对称弧槽。
    let mut pair_groups: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (edge_index, chain) in graph.chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        if chain.len() == 2 {
            pair_groups
                .entry((chain[0], chain[1]))
                .or_default()
                .push(edge_index);
        }
    }
    let mut arc_slot = vec![0.0_f64; input.edges.len()];
    let mut group_size = vec![1usize; input.edges.len()];
    let mut group_max_label_w = vec![0.0_f64; input.edges.len()];
    let mut pair_twin_label_w = vec![0.0_f64; input.edges.len()];
    for members in pair_groups.values_mut() {
        let m = members.len();
        if m < 2 {
            continue;
        }
        // 正向边排左侧槽、反转回边排右侧槽，确定性对称展开。
        members.sort_by_key(|&e| (input.edges[e].reversed, e));
        let max_lw = members
            .iter()
            .filter_map(|&e| input.edges[e].label.map(|(w, _)| w))
            .fold(0.0_f64, f64::max);
        for (k, &e) in members.iter().enumerate() {
            arc_slot[e] = k as f64 - (m - 1) as f64 / 2.0;
            group_size[e] = m;
            group_max_label_w[e] = max_lw;
        }
        if m == 2 {
            let compact = |e: usize| -> f64 {
                input.edges[e].label.map_or(0.0, |(full_w, _)| {
                    (full_w - 2.0 * (theme::EDGE_LABEL_PAD_X - theme::EDGE_LABEL_PAD_X_COMPACT))
                        .max(full_w * 0.65)
                })
            };
            pair_twin_label_w[members[0]] = compact(members[1]);
            pair_twin_label_w[members[1]] = compact(members[0]);
        }
    }

    // 4. 在真实节点上下（左右）轮廓面分配有序对称端口。
    let mut lower_side: Vec<Vec<usize>> = vec![Vec::new(); real_count];
    let mut upper_side: Vec<Vec<usize>> = vec![Vec::new(); real_count];
    for (edge_index, chain) in graph.chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        if let Kind::Real(first) = graph.nodes[chain[0]].kind {
            lower_side[first].push(edge_index);
        }
        if let Kind::Real(last) = graph.nodes[*chain.last().unwrap()].kind {
            upper_side[last].push(edge_index);
        }
    }
    let mut start_port_u = vec![0.0_f64; input.edges.len()];
    let mut end_port_u = vec![0.0_f64; input.edges.len()];
    for (edge_index, chain) in graph.chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        start_port_u[edge_index] = u[chain[0]];
        end_port_u[edge_index] = u[*chain.last().unwrap()];
    }

    let mut start_side_rank = vec![(0usize, 1usize); input.edges.len()];
    for node in 0..real_count {
        for (is_lower, side) in [(true, &lower_side[node]), (false, &upper_side[node])] {
            if side.is_empty() {
                continue;
            }
            if side.len() == 1 {
                let e = side[0];
                let chain = graph.chains[e].as_ref().unwrap();
                let neighbor = if is_lower {
                    chain[1]
                } else {
                    chain[chain.len() - 2]
                };
                let du = u[neighbor] - u[node];
                let half = input.half_spans[node];
                // 近似对齐时精确对准保持笔直；斜向单边温和偏向目标方向。
                let port = if du.abs() <= 2.0 {
                    u[neighbor].clamp(u[node] - half, u[node] + half)
                } else {
                    (u[node] + du * 0.45).clamp(u[node] - half * 0.72, u[node] + half * 0.72)
                };
                if is_lower {
                    start_port_u[e] = port;
                    start_side_rank[e] = (0, 1);
                } else {
                    end_port_u[e] = port;
                }
                continue;
            }
            let mut entries: Vec<(f64, f64, usize)> = side
                .iter()
                .map(|&e| {
                    let chain = graph.chains[e].as_ref().unwrap();
                    let neighbor = if is_lower {
                        chain[1]
                    } else {
                        chain[chain.len() - 2]
                    };
                    (u[neighbor], arc_slot[e], e)
                })
                .collect();
            entries.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.cmp(&b.2))
            });
            let others: Vec<(f64, bool)> = entries
                .iter()
                .map(|entry| (entry.0, graph.edge_weak[entry.2]))
                .collect();
            let ports = distribute(u[node], input.half_spans[node], &others, PORT_GAP);
            let total = entries.len();
            for (rank, ((_, _, e), port)) in entries.iter().zip(ports).enumerate() {
                if is_lower {
                    start_port_u[*e] = port;
                    start_side_rank[*e] = (rank, total);
                } else {
                    end_port_u[*e] = port;
                }
            }
        }
    }

    // 当同节点一侧并列多组边时，让靠边平行弧组朝空旷外侧微偏，避免两组平行弧彼此对拱打架，
    // 同时严格保持组内双弧的总间距不变。
    for members in pair_groups.values() {
        if members.len() != 2 {
            continue;
        }
        let (e_left, e_right) = (members[0], members[1]);
        let (r_left, total) = start_side_rank[e_left];
        let (r_right, _) = start_side_rank[e_right];
        let has_left_neighbor = r_left > 0;
        let has_right_neighbor = r_right + 1 < total;
        if has_left_neighbor && !has_right_neighbor {
            arc_slot[e_left] = -0.18;
            arc_slot[e_right] = 0.82;
        }
    }

    let port_point = |node: usize, port_u: f64, lower: bool| -> Point {
        let (side_vertical, positive) = transform.side(lower);
        let probe = to_xy(port_u, 0.0);
        let fixed = if side_vertical { probe.x } else { probe.y };
        crate::shape::port(
            input.shapes[node],
            rects[node],
            side_vertical,
            fixed,
            positive,
        )
    };

    // 5. 构建全部样条曲线并执行严格避卡外推。
    let mut paths = vec![Vec::new(); input.edges.len()];
    let mut loop_apexes: Vec<Option<Point>> = vec![None; input.edges.len()];
    let mut edge_corridors: Vec<Vec<usize>> = vec![Vec::new(); input.edges.len()];

    for (edge_index, chain) in graph.chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        let Kind::Real(first) = graph.nodes[chain[0]].kind else {
            continue;
        };
        let Kind::Real(last) = graph.nodes[*chain.last().unwrap()].kind else {
            continue;
        };
        let p_start = port_point(first, start_port_u[edge_index], true);
        let p_end = port_point(last, end_port_u[edge_index], false);
        let max_corridor = corridor_gaps.len().saturating_sub(1);
        edge_corridors[edge_index] = chain
            .windows(2)
            .map(|pair| graph.nodes[pair[0]].layer.min(max_corridor))
            .collect();

        let non_endpoint_cards: Vec<Rect> = (0..real_count)
            .filter(|&n| n != first && n != last)
            .map(|n| rects[n])
            .collect();

        let (raw_pts, waypoints) = if chain.len() == 2 {
            let chord_len = norm(sub(p_end, p_start));
            let chord_du = dot(sub(p_end, p_start), cross).abs();
            let bow = if group_size[edge_index] >= 2 {
                let m = group_size[edge_index];
                let base_step = if group_max_label_w[edge_index] > 0.0 {
                    if vertical {
                        if chord_du > 45.0 {
                            (group_max_label_w[edge_index] * 0.46 + 14.0).clamp(36.0, 56.0)
                        } else {
                            (group_max_label_w[edge_index] * 0.72 + 22.0).clamp(42.0, 92.0)
                        }
                    } else {
                        (EDGE_LABEL_HEIGHT * 1.9 + 12.0).clamp(42.0, 62.0)
                    }
                } else {
                    (34.0 + 0.14 * chord_len).clamp(32.0, 54.0)
                };
                // 极窄画布下按可用宽度自适应缩放弓幅，保证不越界且仍有清晰分离。
                let max_bow = if vertical {
                    ((input.available_width * 0.34) / (m as f64 * 0.5).max(1.0)).max(16.0)
                } else {
                    68.0
                };
                let mut raw_bow = (arc_slot[edge_index] * base_step).clamp(-max_bow, max_bow);
                // 靠画布左右边缘的带标签双平行弧：保证对侧弧让出至少容纳伴侣标签宽度的净空，
                // 避免靠边宽标签被夹在画布边界与伴侣弧之间。
                if vertical && m == 2 && pair_twin_label_w[edge_index] > 0.0 && chord_du <= 45.0 {
                    let mid_u =
                        (dot(sub(p_start, origin), cross) + dot(sub(p_end, origin), cross)) * 0.5;
                    let twin_w = pair_twin_label_w[edge_index];
                    if arc_slot[edge_index] > 0.0 {
                        let min_right_u = (work_u_lo + twin_w + 9.0).min(work_u_hi - 16.0);
                        if mid_u + raw_bow < min_right_u {
                            raw_bow = (min_right_u - mid_u).clamp(raw_bow, max_bow);
                        }
                    } else if arc_slot[edge_index] < 0.0 {
                        let max_left_u = (work_u_hi - twin_w - 9.0).max(work_u_lo + 16.0);
                        if mid_u + raw_bow > max_left_u {
                            raw_bow = (max_left_u - mid_u).clamp(-max_bow, raw_bow);
                        }
                    }
                }
                raw_bow
            } else {
                0.0
            };
            let pts = build_single_span_spline(
                p_start,
                p_end,
                flow,
                cross,
                bow,
                &outlines[first],
                &outlines[last],
                (work_u_lo, work_u_hi),
                origin,
            );
            (pts, vec![p_start, p_end])
        } else {
            // 为每个中间 LongEdge 虚拟节点在所在层上下沿放置一对竖直通道导引点，
            // 保证长边垂直平行滑过中间层卡片侧面，绝不擦碰相邻卡片四角且保持 C¹ 光滑。
            let mut waypoints = Vec::with_capacity(chain.len() * 2);
            waypoints.push(p_start);
            for &dummy in &chain[1..chain.len() - 1] {
                let layer = graph.nodes[dummy].layer;
                let v0 = v_top[layer];
                let v1 = v0 + thickness[layer];
                if v1 - v0 > 2.0 {
                    waypoints.push(to_xy(u[dummy], v0));
                    waypoints.push(to_xy(u[dummy], v1));
                } else {
                    waypoints.push(to_xy(u[dummy], v_center(dummy)));
                }
            }
            waypoints.push(p_end);
            let pts = sample_monotone_hermite(&waypoints, flow, cross);
            (pts, waypoints)
        };

        let clear_pad = CARD_CLEARANCE.min((input.spacing.node_dummy - 1.0).max(1.2));
        let mut safe_pts = avoid_cards_on_spline(
            raw_pts,
            &waypoints,
            &non_endpoint_cards,
            flow,
            cross,
            (work_u_lo, work_u_hi),
            origin,
            clear_pad,
        );
        if vertical {
            for p in &mut safe_pts {
                p.x = p.x.clamp(0.0, input.available_width);
            }
        }
        if input.edges[edge_index].reversed {
            safe_pts.reverse();
        }
        paths[edge_index] = safe_pts;
    }

    // 5b. 重塑跨多层长边 / 外侧回边为整条流畅连续三次贝塞尔大弧（内弧先于外弧，自然嵌套）。
    let edge_visible: Vec<bool> = input.edges.iter().map(|e| e.visible).collect();
    let u_center = (u_min + u_max) * 0.5;
    let mut long_candidates: Vec<(f64, usize)> = Vec::new();
    for (edge_index, chain) in graph.chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        if chain.len() < 3 || !input.edges[edge_index].visible {
            continue;
        }
        let max_dist = chain[1..chain.len() - 1]
            .iter()
            .map(|&d| (u[d] - u_center).abs())
            .fold(0.0_f64, f64::max);
        long_candidates.push((max_dist, edge_index));
    }
    long_candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut upgraded_long: Vec<(f64, Vec<Point>)> = Vec::new();
    let mut upgraded_baselines: Vec<(usize, Vec<Point>)> = Vec::new();
    for (_, edge_index) in long_candidates {
        let Some(chain) = graph.chains[edge_index].as_ref() else {
            continue;
        };
        let Kind::Real(first) = graph.nodes[chain[0]].kind else {
            continue;
        };
        let Kind::Real(last) = graph.nodes[*chain.last().unwrap()].kind else {
            continue;
        };
        let dummies = &chain[1..chain.len() - 1];
        let p_start = port_point(first, start_port_u[edge_index], true);
        let p_end = port_point(last, end_port_u[edge_index], false);
        let v0 = dot(sub(p_start, origin), flow);
        let v3 = dot(sub(p_end, origin), flow);
        let dv = v3 - v0;
        if dv <= 12.0 {
            continue;
        }

        let mut has_mid_real = false;
        let mut outer_right = true;
        let mut outer_left = true;
        let mut dummy_uvs = Vec::with_capacity(dummies.len());
        for &d in dummies {
            let l = graph.nodes[d].layer;
            for &n in &graph.layers[l] {
                if !graph.nodes[n].kind.is_dummy() {
                    has_mid_real = true;
                    if u[n] >= u[d] {
                        outer_right = false;
                    }
                    if u[n] <= u[d] {
                        outer_left = false;
                    }
                }
            }
            let dp = to_xy(u[d], v_center(d));
            let du = dot(sub(dp, origin), cross);
            let dv_pt = dot(sub(dp, origin), flow);
            dummy_uvs.push((du, dv_pt));
        }
        // 对跨至少 1 个中间层（含明确外侧跨层长边与单侧跨层回边）启用单段连续三次贝塞尔大弧，
        // 消除中间层同 x 竖直直干与尾部 S 弯；仍严格经由零穿卡、轮廓切向、零新增交叉与标签避让校验。
        if dummies.is_empty() {
            continue;
        }
        let u0 = dot(sub(p_start, origin), cross);
        let u3 = dot(sub(p_end, origin), cross);
        let mut min_chord_off = f64::INFINITY;
        let mut max_chord_off = f64::NEG_INFINITY;
        for &(du, dv_pt) in &dummy_uvs {
            let t_d = ((dv_pt - v0) / dv).clamp(0.0, 1.0);
            let chord_u = u0 + t_d * (u3 - u0);
            let off = du - chord_u;
            min_chord_off = min_chord_off.min(off);
            max_chord_off = max_chord_off.max(off);
        }
        let side_info = if has_mid_real && outer_right {
            Some((1.0_f64, true))
        } else if has_mid_real && outer_left {
            Some((-1.0_f64, true))
        } else if input.edges[edge_index].reversed && min_chord_off >= -3.0 && max_chord_off > 6.0 {
            Some((1.0_f64, false))
        } else if input.edges[edge_index].reversed && max_chord_off <= 3.0 && min_chord_off < -6.0 {
            Some((-1.0_f64, false))
        } else {
            None
        };
        let Some((side_sign, is_outer)) = side_info else {
            continue;
        };

        let non_endpoint_cards: Vec<Rect> = (0..real_count)
            .filter(|&n| n != first && n != last)
            .map(|n| rects[n])
            .collect();
        let clear_pad = CARD_CLEARANCE.min((input.spacing.node_dummy - 1.0).max(1.2));
        let mut base_crossings = 0usize;
        let mut sibling_stubs = Vec::new();
        for (other_idx, other_path) in paths.iter().enumerate() {
            if other_idx == edge_index || !edge_visible[other_idx] || other_path.len() < 2 {
                continue;
            }
            base_crossings += count_pair_crossings(&paths[edge_index], other_path);
            let other_info = input.edges[other_idx];
            if other_info.from == first || other_info.from == last {
                sibling_stubs.push((other_path[0], other_path[1]));
            }
            if other_info.to == first || other_info.to == last {
                let m = other_path.len();
                sibling_stubs.push((other_path[m - 1], other_path[m - 2]));
            }
        }
        let same_side_long: Vec<Vec<Point>> = upgraded_long
            .iter()
            .filter(|(s, _)| (*s - side_sign).abs() < 0.5)
            .map(|(_, p)| p.clone())
            .collect();

        if let Some(mut arc) = try_sweeping_long_arc(
            p_start,
            p_end,
            flow,
            cross,
            origin,
            (work_u_lo, work_u_hi),
            vertical,
            input.available_width,
            side_sign,
            is_outer,
            &dummy_uvs,
            rects[first],
            rects[last],
            &outlines[first],
            &outlines[last],
            &non_endpoint_cards,
            clear_pad,
            edge_index,
            &paths,
            &edge_visible,
            base_crossings,
            &sibling_stubs,
            &same_side_long,
        ) {
            if input.edges[edge_index].reversed {
                arc.reverse();
            }
            upgraded_baselines.push((
                edge_index,
                std::mem::replace(&mut paths[edge_index], arc.clone()),
            ));
            upgraded_long.push((side_sign, arc));
        }
    }

    // 自环曲线。
    for (edge_index, info) in input.edges.iter().enumerate() {
        if !info.visible || info.from != info.to || info.from >= real_count {
            continue;
        }
        let node = info.from;
        let (pts, apex) = build_self_loop_spline(
            rects[node],
            input.shapes[node],
            info.loop_index,
            info.label,
            input.loop_spans[node],
            vertical,
            flow,
            cross,
            (work_u_lo, work_u_hi),
            origin,
        );
        paths[edge_index] = pts;
        loop_apexes[edge_index] = Some(apex);
    }

    // 6. 轻盈光晕标签排布。
    let v_extent = v_total.max(1.0);
    let canvas_bounds = if vertical {
        Rect {
            x: 0.0,
            y: -14.0,
            width: input.available_width.max(u_span + side_pad * 2.0),
            height: v_extent + 28.0,
        }
    } else {
        Rect {
            x: -14.0,
            y: 0.0,
            width: v_extent + 28.0,
            height: u_span + side_pad * 2.0,
        }
    };

    let (mut labels, mut failed_edges) = place_spline_labels(
        input,
        &rects,
        &paths,
        &arc_slot,
        &loop_apexes,
        cross,
        canvas_bounds,
        strict_labels,
        allow_fallback,
    );
    // 严格校验外拱大弧不损害任何标签避让：若外拱引发标签受阻（如极窄宽度下挤占相邻标签），
    // 则仅将导致受阻的外拱长边回退为有界通道样条。
    if !failed_edges.is_empty() && !upgraded_baselines.is_empty() {
        for (edge_index, baseline) in upgraded_baselines {
            let saved = std::mem::replace(&mut paths[edge_index], baseline);
            let (cand_labels, cand_failed) = place_spline_labels(
                input,
                &rects,
                &paths,
                &arc_slot,
                &loop_apexes,
                cross,
                canvas_bounds,
                strict_labels,
                allow_fallback,
            );
            if cand_failed.len() < failed_edges.len() {
                labels = cand_labels;
                failed_edges = cand_failed;
                if failed_edges.is_empty() {
                    break;
                }
            } else {
                paths[edge_index] = saved;
            }
        }
    }
    let mut blocked_corridors: Vec<usize> = failed_edges
        .into_iter()
        .filter(|&e| input.edges[e].from != input.edges[e].to)
        .flat_map(|e| edge_corridors[e].iter().copied())
        .collect();
    blocked_corridors.sort_unstable();
    blocked_corridors.dedup();

    // 7. 计算真实内容包围盒并平移至 (0, 0)，确保零负坐标且完全收敛在 available_width 内。
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    {
        let mut include_rect = |r: Rect| {
            min_x = min_x.min(r.x);
            min_y = min_y.min(r.y);
            max_x = max_x.max(r.x + r.width);
            max_y = max_y.max(r.y + r.height);
        };
        for &r in &rects {
            include_rect(r);
        }
        for path in &paths {
            for &p in path {
                include_rect(Rect {
                    x: p.x,
                    y: p.y,
                    width: 0.0,
                    height: 0.0,
                });
            }
        }
        for rect in labels.iter().flatten() {
            include_rect(*rect);
        }
    }
    if !min_x.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 0.0;
        max_y = 0.0;
    }
    for r in &mut rects {
        r.x -= min_x;
        r.y -= min_y;
    }
    for path in &mut paths {
        for p in path {
            p.x -= min_x;
            p.y -= min_y;
        }
    }
    let labels = labels
        .into_iter()
        .map(|opt| {
            opt.map(|r| Rect {
                x: r.x - min_x,
                y: r.y - min_y,
                ..r
            })
        })
        .collect();

    let output = RouteOutput {
        rects,
        paths,
        labels,
        size: ((max_x - min_x).max(0.0), (max_y - min_y).max(0.0)),
    };
    (output, blocked_corridors)
}

#[allow(clippy::too_many_arguments)]
fn place_spline_labels(
    input: &RouteInput<'_>,
    cards: &[Rect],
    paths: &[Vec<Point>],
    arc_slot: &[f64],
    loop_apexes: &[Option<Point>],
    cross: Point,
    bounds: Rect,
    strict: bool,
    allow_fallback: bool,
) -> (Vec<Option<Rect>>, Vec<usize>) {
    let edge_count = input.edges.len();
    let labeled_edges: Vec<usize> = (0..edge_count)
        .filter(|&e| {
            input.edges[e].visible && input.edges[e].label.is_some() && !paths[e].is_empty()
        })
        .collect();
    if labeled_edges.is_empty() {
        return (vec![None; edge_count], Vec::new());
    }

    let tables: Vec<ArcTable> = paths.iter().map(|p| ArcTable::new(p)).collect();
    let path_bounds: Vec<Rect> = paths
        .iter()
        .map(|path| {
            if path.is_empty() {
                return Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                };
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
        .collect();
    let mut markers: Vec<Rect> = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let info = input.edges[index];
        if !info.visible || path.len() < 2 {
            continue;
        }
        if info.start_marker
            && let Some(m) = marker_clearance(path.first(), path.get(1))
        {
            markers.push(m);
        }
        if info.end_marker
            && let Some(m) = marker_clearance(
                path.last(),
                path.len().checked_sub(2).and_then(|i| path.get(i)),
            )
        {
            markers.push(m);
        }
    }
    let padded_cards: Vec<Rect> = cards.iter().map(|&c| inflate(c, 1.5)).collect();

    // 按约束最紧优先：弧长越短、局部相邻边越密、标签越宽越先占位。
    let mut base_order = labeled_edges.clone();
    base_order.sort_by(|&a, &b| {
        let la = tables[a].total;
        let lb = tables[b].total;
        let wa = input.edges[a].label.map_or(0.0, |(w, _)| w);
        let wb = input.edges[b].label.map_or(0.0, |(w, _)| w);
        la.total_cmp(&lb).then(wb.total_cmp(&wa)).then(a.cmp(&b))
    });

    let mut order = base_order;
    let mut best_labels = vec![None; edge_count];
    let mut best_failed = labeled_edges.clone();

    let reorder_limit = if strict { 6 } else { 1 };
    for _ in 0..reorder_limit {
        let mut labels: Vec<Option<Rect>> = vec![None; edge_count];
        let mut placed: Vec<(usize, Rect)> = Vec::with_capacity(order.len());
        let mut failed: Vec<usize> = Vec::new();
        for &e in &order {
            let (full_w, h) = input.edges[e].label.unwrap();
            let compact_w = (full_w
                - 2.0 * (theme::EDGE_LABEL_PAD_X - theme::EDGE_LABEL_PAD_X_COMPACT))
                .max(full_w * 0.65);
            let mut found = None;
            for w in [full_w, compact_w] {
                if let Some(rect) = find_best_spline_label(
                    e,
                    (w, h),
                    &paths[e],
                    &tables[e],
                    arc_slot[e],
                    loop_apexes[e],
                    cross,
                    paths,
                    &path_bounds,
                    cards,
                    &padded_cards,
                    &markers,
                    &placed,
                    bounds,
                    true,
                    LABEL_GAP_STRICT,
                    MARKER_CLEARANCE_STRICT,
                    MAX_OWN_CURVE_DIST,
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
            return (best_labels, Vec::new());
        }
        // 冲突驱动重排：将首个阻塞边提前到队列最前再试一次。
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

    if !allow_fallback && strict {
        return (best_labels, best_failed);
    }

    // 窄宽或最终兜底：仅对未能满足严格约束的少数边逐级放宽，仍保底在画布内且优先避卡避箭。
    let mut labels = best_labels;
    let mut placed: Vec<(usize, Rect)> = labels
        .iter()
        .enumerate()
        .filter_map(|(e, opt)| opt.map(|r| (e, r)))
        .collect();
    for &e in &best_failed {
        let (full_w, h) = input.edges[e].label.unwrap();
        let compact_w = (full_w
            - 2.0 * (theme::EDGE_LABEL_PAD_X - theme::EDGE_LABEL_PAD_X_COMPACT))
            .max(full_w * 0.65)
            .min((bounds.width - 6.0).max(8.0));
        let mut chosen = None;
        for (avoid_other, gap, m_clear, max_dist) in [
            (true, 6.05, 9.05, 7.95),
            (true, 2.0, 4.0, 12.0),
            (false, 2.0, 4.0, 14.0),
            (false, 0.5, 0.0, 22.0),
        ] {
            if let Some(rect) = find_best_spline_label(
                e,
                (compact_w, h),
                &paths[e],
                &tables[e],
                arc_slot[e],
                loop_apexes[e],
                cross,
                paths,
                &path_bounds,
                cards,
                &padded_cards,
                &markers,
                &placed,
                bounds,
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
            let w = compact_w.min((bounds.width - 2.0).max(8.0));
            let min_x = bounds.x + 1.0;
            let max_x = (bounds.x + bounds.width - w - 1.0).max(min_x);
            let min_y = bounds.y + 1.0;
            let max_y = (bounds.y + bounds.height - h - 1.0).max(min_y);
            let mut best_rect: Option<(f64, Rect)> = None;
            for &t in &[
                0.50, 0.40, 0.60, 0.30, 0.70, 0.22, 0.78, 0.15, 0.85, 0.08, 0.92,
            ] {
                let (pt, _, _) = tables[e].sample(&paths[e], t);
                let cand = Rect {
                    x: (pt.x - w * 0.5).clamp(min_x, max_x),
                    y: (pt.y - h * 0.5).clamp(min_y, max_y),
                    width: w,
                    height: h,
                };
                let card_hit = if cards.iter().any(|c| cand.intersects(*c)) {
                    1000.0
                } else {
                    0.0
                };
                let score = card_hit + (t - 0.5).abs() * 20.0 + path_distance(cand, &paths[e]);
                if best_rect.is_none_or(|(old, _)| score < old) {
                    best_rect = Some((score, cand));
                }
            }
            best_rect.expect("fallback label").1
        });
        labels[e] = Some(rect);
        placed.push((e, rect));
    }
    let card_blocked: Vec<usize> = if strict {
        best_failed
    } else {
        best_failed
            .into_iter()
            .filter(|&e| labels[e].is_some_and(|r| cards.iter().any(|c| r.intersects(*c))))
            .collect()
    };
    (labels, card_blocked)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn find_best_spline_label(
    edge_index: usize,
    size: (f64, f64),
    own_path: &[Point],
    table: &ArcTable,
    bow: f64,
    loop_apex: Option<Point>,
    cross: Point,
    all_paths: &[Vec<Point>],
    path_bounds: &[Rect],
    cards: &[Rect],
    padded_cards: &[Rect],
    markers: &[Rect],
    placed: &[(usize, Rect)],
    bounds: Rect,
    avoid_other_edges: bool,
    min_gap: f64,
    min_marker_clear: f64,
    max_own_dist: f64,
) -> Option<Rect> {
    let (w, h) = size;
    let mut best: Option<(f64, Rect)> = None;

    let evaluate = |center: Point,
                    t: f64,
                    center_offset: f64,
                    side_bonus: f64,
                    best: &mut Option<(f64, Rect)>| {
        let t_pen = (t - 0.5).abs() * 44.0
            + if !(0.35..=0.65).contains(&t) {
                18.0
            } else {
                0.0
            };
        let lower_bound = t_pen + center_offset * 0.22 + side_bonus;
        if best.is_some_and(|(old, _)| lower_bound >= old) {
            return;
        }
        let rect = Rect {
            x: center.x - w * 0.5,
            y: center.y - h * 0.5,
            width: w,
            height: h,
        };
        if rect.x < bounds.x + 1.0 - 1e-3
            || rect.x + rect.width > bounds.x + bounds.width - 1.0 + 1e-3
            || rect.y < bounds.y + 1.0 - 1e-3
            || rect.y + rect.height > bounds.y + bounds.height - 1.0 + 1e-3
        {
            return;
        }
        if padded_cards.iter().any(|c| rect.intersects(*c)) {
            return;
        }
        if min_marker_clear > 0.0
            && markers
                .iter()
                .any(|m| rect_distance(rect, *m) < min_marker_clear)
        {
            return;
        }
        if placed
            .iter()
            .any(|(_, other)| rect_distance(rect, *other) < min_gap)
        {
            return;
        }
        let own_dist = path_distance(rect, own_path);
        if own_dist > max_own_dist {
            return;
        }
        let base_score = lower_bound + own_dist * 5.0;
        if best.is_some_and(|(old, _)| base_score >= old) {
            return;
        }
        if avoid_other_edges {
            let check_rect = inflate(rect, 1.5);
            for (other, path) in all_paths.iter().enumerate() {
                if other == edge_index
                    || path.len() < 2
                    || !check_rect.intersects(path_bounds[other])
                {
                    continue;
                }
                if path
                    .windows(2)
                    .any(|pair| segment_intersects(pair[0], pair[1], check_rect))
                {
                    return;
                }
            }
        }
        if !attribution_clear_spline(rect, edge_index, all_paths, path_bounds, cards) {
            return;
        }

        // 计算对其它边的柔和呼吸余量：仅扫描 12 px 邻域内路径。
        let breath_rect = inflate(rect, 12.0);
        let mut nearest_other = 12.0_f64;
        for (other, path) in all_paths.iter().enumerate() {
            if other == edge_index || path.len() < 2 || !breath_rect.intersects(path_bounds[other])
            {
                continue;
            }
            let d = path_distance(rect, path);
            if d < nearest_other {
                nearest_other = d;
            }
        }
        let breathing_pen = (12.0 - nearest_other).max(0.0) * 1.6;
        let score = base_score + breathing_pen;
        if best.is_none_or(|(old, _)| score < old) {
            *best = Some((score, rect));
        }
    };

    let outward = if bow.abs() > 1e-6 { bow.signum() } else { 1.0 };
    if let Some(apex) = loop_apex {
        let loop_out = if let Some(&p0) = own_path.first() {
            let d = dot(sub(apex, p0), cross);
            if d.abs() > 1e-3 { d.signum() } else { outward }
        } else {
            outward
        };
        let half_c = (cross.x.abs() * w + cross.y.abs() * h) * 0.5;
        let perp = Point {
            x: -cross.y,
            y: cross.x,
        };
        // 优先将自环标签贴在泪滴顶点外侧，完整展现圆润闭环弧线而不被光晕遮断顶点。
        for &(along_out, along_perp, bonus) in &[
            (half_c + 4.5, 0.0, -32.0),
            (half_c + 2.5, 0.0, -24.0),
            (half_c + 4.5, -8.0, -20.0),
            (half_c + 4.5, 8.0, -20.0),
        ] {
            let c = add(
                apex,
                add(scale(cross, loop_out * along_out), scale(perp, along_perp)),
            );
            evaluate(c, 0.5, along_perp.abs(), bonus, &mut best);
        }
        // 窄画布外侧余量不足时再回退到顶点周边微偏与骑线候选。
        for dx in [0.0, w * 0.35, -w * 0.35, w * 0.5 + 3.0, -(w * 0.5 + 3.0)] {
            for dy in [0.0, -8.0, 8.0] {
                evaluate(
                    Point {
                        x: apex.x + dx,
                        y: apex.y + dy,
                    },
                    0.5,
                    dx.hypot(dy),
                    0.0,
                    &mut best,
                );
            }
        }
    }

    const FRACTIONS: [f64; 17] = [
        0.50, 0.45, 0.55, 0.40, 0.60, 0.35, 0.65, 0.30, 0.70, 0.25, 0.75, 0.20, 0.80, 0.16, 0.84,
        0.12, 0.88,
    ];
    let min_cx = bounds.x + 1.0 + w * 0.5;
    let max_cx = (bounds.x + bounds.width - 1.0 - w * 0.5).max(min_cx);
    let min_cy = bounds.y + 1.0 + h * 0.5;
    let max_cy = (bounds.y + bounds.height - 1.0 - h * 0.5).max(min_cy);
    for &t in &FRACTIONS {
        let (pt, _, raw_normal) = table.sample(own_path, t);
        // 统一法向与跨层正向轴 cross 同侧，确保正向/反转边的“外侧”方向始终一致、绝不反推入弧内。
        let normal = if dot(raw_normal, cross) >= 0.0 {
            raw_normal
        } else {
            scale(raw_normal, -1.0)
        };
        let half_n = (normal.x.abs() * w + normal.y.abs() * h) * 0.5;
        // 1) 居中骑线（光晕柔和断开曲线，dist == 0）；极窄画布下同时尝试收进画布边界内
        evaluate(pt, t, 0.0, 0.0, &mut best);
        let clamped_pt = Point {
            x: pt.x.clamp(min_cx, max_cx),
            y: pt.y.clamp(min_cy, max_cy),
        };
        if (clamped_pt.x - pt.x).abs() > 0.5 || (clamped_pt.y - pt.y).abs() > 0.5 {
            evaluate(
                clamped_pt,
                t,
                (clamped_pt.x - pt.x).hypot(clamped_pt.y - pt.y) * 0.3,
                0.0,
                &mut best,
            );
        }
        // 2) 法向左右微偏（先贴近弧外侧再试内侧，兼顾骑线微移与紧贴曲线）
        for &mag in &[half_n * 0.38, half_n * 0.72, half_n + 2.5, half_n + 5.5] {
            for &sign in &[outward, -outward] {
                let raw_c = add(pt, scale(normal, sign * mag));
                let c = Point {
                    x: raw_c.x.clamp(min_cx, max_cx),
                    y: raw_c.y.clamp(min_cy, max_cy),
                };
                let bonus = if bow.abs() > 1e-6 && sign * bow > 0.0 {
                    -3.5
                } else {
                    0.0
                };
                evaluate(c, t, (c.x - pt.x).hypot(c.y - pt.y), bonus, &mut best);
            }
        }
        // 3) 水平/竖直轴向微移（含靠边收紧候选，对窄宽密集曲线与临边避让极有效）
        for &dx in &[
            w * 0.16,
            -w * 0.16,
            w * 0.32,
            -w * 0.32,
            w * 0.46,
            -w * 0.46,
            w * 0.5 + 3.0,
            -(w * 0.5 + 3.0),
        ] {
            let bonus = if bow.abs() > 1e-6 && dx * bow > 0.0 {
                -2.5
            } else {
                0.0
            };
            let cx = (pt.x + dx).clamp(min_cx, max_cx);
            evaluate(
                Point { x: cx, y: pt.y },
                t,
                (cx - pt.x).abs(),
                bonus,
                &mut best,
            );
        }
        let clamped_x = pt.x.clamp(min_cx, max_cx);
        for &dy in &[
            h * 0.25,
            -h * 0.25,
            h * 0.45,
            -h * 0.45,
            h * 0.5 + 3.0,
            -(h * 0.5 + 3.0),
        ] {
            let cy = (pt.y + dy).clamp(min_cy, max_cy);
            evaluate(
                Point {
                    x: clamped_x,
                    y: cy,
                },
                t,
                (clamped_x - pt.x).hypot(cy - pt.y),
                0.0,
                &mut best,
            );
        }
    }

    // 额外确认：对平行/双向边或长边，若上述点未命中，沿更密弧长网格与靠边水平偏移补扫一次。
    if best.is_none() {
        for step in 3..=37 {
            let t = step as f64 / 40.0;
            let (pt, _, raw_normal) = table.sample(own_path, t);
            let normal = if dot(raw_normal, cross) >= 0.0 {
                raw_normal
            } else {
                scale(raw_normal, -1.0)
            };
            let half_n = (normal.x.abs() * w + normal.y.abs() * h) * 0.5;
            for &mag in &[
                0.0,
                half_n * 0.4,
                -half_n * 0.4,
                half_n + 3.0,
                -(half_n + 3.0),
            ] {
                let raw_c = add(pt, scale(normal, mag));
                let c = Point {
                    x: raw_c.x.clamp(min_cx, max_cx),
                    y: raw_c.y.clamp(min_cy, max_cy),
                };
                evaluate(c, t, (c.x - pt.x).hypot(c.y - pt.y), 0.0, &mut best);
            }
            for &dx in &[
                w * 0.25,
                -w * 0.25,
                w * 0.48,
                -w * 0.48,
                w * 0.5 + 3.0,
                -(w * 0.5 + 3.0),
            ] {
                let cx = (pt.x + dx).clamp(min_cx, max_cx);
                let cy = pt.y.clamp(min_cy, max_cy);
                evaluate(
                    Point { x: cx, y: cy },
                    t,
                    (cx - pt.x).hypot(cy - pt.y),
                    0.0,
                    &mut best,
                );
            }
        }
    }

    let _ = point_to_segment; // 保留导入以供后续扩展/单测使用。
    best.map(|(_, rect)| rect)
}
