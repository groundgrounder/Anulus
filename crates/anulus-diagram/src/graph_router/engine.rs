//! 统一几何级共享正交布线引擎。
//!
//! 全部 8 类带节点连线的 Mermaid 图型（`flowchart` 含跨容器边、`stateDiagram`、
//! `classDiagram`、`erDiagram`、`C4`、`architecture`、`block`、`requirementDiagram`）
//! 均通过本模块的 `route_geometric` 入口完成正交路由与边标签放置。

use super::grid::{
    DETOUR_SLACK, ENVELOPE_EXCURSION, EXCURSION, Grid, HARD, Owner, SOFT, Scratch, Search,
    TOTAL_MAX_POPS, contains,
};
use super::label::{
    LabelQuery, edge_marker_rects, inflate, label_fits, label_still_clear, min_label_gap,
    place_label_clean, place_label_relaxed, reserve_label,
};
use super::simplify;
use crate::{Point, Rect, Shape};
use std::collections::BTreeMap;

/// 带标签边的候选路由找不到可放标签的直线段时的代价。
const LABEL_MISS: f64 = 60_000.0;
/// 拆线重布的轮数与每轮最多处理的冲突边数上限。
const REROUTE_ROUNDS: usize = 2;
const REROUTE_EDGES: usize = 8;

/// 非首选端口组合的分层代价：避免局部软障诱发随意换侧，强抑制同侧 U 形外绕。
fn side_penalty(primary: (PortSide, PortSide), actual: (PortSide, PortSide)) -> f64 {
    if primary == actual {
        return 0.0;
    }
    if actual.0 == actual.1 && primary.0 != primary.1 {
        return 1_600.0;
    }
    if actual.0 == primary.0.opposite() || actual.1 == primary.1.opposite() {
        return 1_800.0;
    }
    let changed = usize::from(actual.0 != primary.0) + usize::from(actual.1 != primary.1);
    if changed == 1 { 320.0 } else { 900.0 }
}

/// 节点外包络纵向安全范围：显式跨带约束优先；否则对自动端口及非硬锁定的带标签边
/// 禁止翻越源顶或目标底缘。
fn effective_y_bounds(
    nodes: &[RouteNode],
    edge: &RouteEdge,
    from_side: PortSide,
    to_side: PortSide,
) -> Option<(f64, f64, f64)> {
    if let Some((top, bottom)) = edge.y_bounds {
        return Some((top, bottom, EXCURSION));
    }
    let auto_ports =
        matches!(edge.from_port, PortRule::Auto) && matches!(edge.to_port, PortRule::Auto);
    let flexible_labeled = edge.label.is_some()
        && edge.from_port.fixed_side().is_none()
        && edge.to_port.fixed_side().is_none();
    let from = nodes[edge.from].rect;
    let to = nodes[edge.to].rect;
    if contains(from, to) || contains(to, from) {
        return None;
    }
    // 同带相邻列正向 Right -> Left 固定端口边限制在起止卡片纵向包络内，防止窄列隙反绕整列外围。
    if from_side == PortSide::Right
        && to_side == PortSide::Left
        && matches!(edge.from_port, PortRule::FixedAt { .. })
        && matches!(edge.to_port, PortRule::FixedAt { .. })
        && to.x >= from.x + from.width - 1.0
    {
        let has_between = nodes.iter().enumerate().any(|(i, n)| {
            i != edge.from
                && i != edge.to
                && !n.container
                && n.rect.x >= from.x + from.width - 1.0
                && n.rect.x + n.rect.width <= to.x + 1.0
        });
        if !has_between {
            return Some((
                from.y.min(to.y) - 0.5,
                (from.y + from.height).max(to.y + to.height) + 0.5,
                ENVELOPE_EXCURSION,
            ));
        }
    }
    if edge.from == edge.to || (!auto_ports && !flexible_labeled) {
        return None;
    }
    if to.y >= from.y + from.height + 4.0 {
        let top = if from_side == PortSide::Top {
            f64::NEG_INFINITY
        } else {
            from.y - 0.5
        };
        let bottom = if to_side == PortSide::Bottom {
            f64::INFINITY
        } else {
            to.y + to.height + 0.5
        };
        Some((top, bottom, ENVELOPE_EXCURSION))
    } else if from.y >= to.y + to.height + 4.0 {
        let top = if to_side == PortSide::Top {
            f64::NEG_INFINITY
        } else {
            to.y - 0.5
        };
        let bottom = if from_side == PortSide::Bottom {
            f64::INFINITY
        } else {
            from.y + from.height + 0.5
        };
        Some((top, bottom, ENVELOPE_EXCURSION))
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PortSide {
    Top,
    Bottom,
    Left,
    Right,
}

impl PortSide {
    pub fn from_axis(vertical: bool, positive: bool) -> Self {
        match (vertical, positive) {
            (true, false) => Self::Top,
            (true, true) => Self::Bottom,
            (false, false) => Self::Left,
            (false, true) => Self::Right,
        }
    }

    pub fn vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    pub fn positive(self) -> bool {
        matches!(self, Self::Bottom | Self::Right)
    }

    fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Top => 0,
            Self::Bottom => 1,
            Self::Left => 2,
            Self::Right => 3,
        }
    }
}

/// 端口约束分层：
/// - `Fixed` / `FixedAt`：硬端口约束（`architecture` 源码 `L/R/T/B` 与 LR 容器 band 方向）；
/// - `Preferred` / `PreferredAt`：软端口偏好，被阻塞时优先尝试面向对端的相邻侧；
/// - `Auto`：按两端几何相对位置自动推荐出入口，不做 180° 反向绕行。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum PortRule {
    Fixed(PortSide),
    FixedAt {
        side: PortSide,
        point: Point,
        stub: Point,
    },
    Preferred(PortSide),
    PreferredAt {
        side: PortSide,
        point: Point,
        stub: Point,
    },
    Auto,
}

impl PortRule {
    fn fixed_side(self) -> Option<PortSide> {
        match self {
            Self::Fixed(side) | Self::FixedAt { side, .. } => Some(side),
            _ => None,
        }
    }

    fn preferred_side(self) -> Option<PortSide> {
        match self {
            Self::Fixed(side)
            | Self::FixedAt { side, .. }
            | Self::Preferred(side)
            | Self::PreferredAt { side, .. } => Some(side),
            Self::Auto => None,
        }
    }

    fn explicit_port(self) -> Option<Port> {
        match self {
            Self::FixedAt { side, point, stub } | Self::PreferredAt { side, point, stub } => {
                Some(Port { side, point, stub })
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RouteNode {
    pub rect: Rect,
    pub shape: Shape,
    /// 容器只对两端点的祖先开放，对其余边为硬障碍。
    pub container: bool,
    /// 容器顶部标题栏高度；标题栏作为软障碍，标签不得压盖。
    pub header: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct RouteEdge {
    pub from: usize,
    pub to: usize,
    pub from_port: PortRule,
    pub to_port: PortRule,
    /// 允许无标签同源/同汇边共享干线（流程图非独立端口模式使用）。
    pub allow_trunk: bool,
    /// 标签文字宽度与胶囊高度。
    pub label: Option<(f64, f64)>,
    /// 跨行带边的纵向安全范围；越出范围时施加高额越界代价，杜绝翻越首带顶缘。
    pub y_bounds: Option<(f64, f64)>,
    /// 预路由种子（如 `previous` 保位、分支平面嵌入、平行边通道或侧边自环）。
    pub seed: Option<Vec<Point>>,
    /// 预路由种子已绑定的标签矩形（如侧边自环标签）。
    pub seed_label: Option<Rect>,
    /// 起点是否带有箭头/端点符号（用于标签避让箭头三角形）。
    pub start_marker: bool,
    /// 终点是否带有箭头/端点符号（用于标签避让箭头三角形）。
    pub end_marker: bool,
}

impl RouteEdge {
    pub fn simple(
        from: usize,
        to: usize,
        from_port: PortRule,
        to_port: PortRule,
        label: Option<(f64, f64)>,
    ) -> Self {
        Self {
            from,
            to,
            from_port,
            to_port,
            allow_trunk: false,
            label,
            y_bounds: None,
            seed: None,
            seed_label: None,
            start_marker: false,
            end_marker: true,
        }
    }
}

pub(crate) struct GeometricRequest<'a> {
    pub canvas: (f64, f64),
    pub nodes: &'a [RouteNode],
    /// 标题栏、便签等软障碍：可穿越但计入代价，标签不可压盖。
    pub soft: &'a [Rect],
    /// 已绘制的连线，视为不可共用的外部通道。
    pub existing_paths: &'a [Vec<Point>],
    pub existing_labels: &'a [Rect],
    pub edges: &'a [RouteEdge],
    /// 同侧相邻端口的最大中心间距。
    pub port_gap: f64,
    /// 标签胶囊按优先级尝试的水平内边距。
    pub label_pads: &'a [f64],
    /// 额外水平走廊泳道 Y 坐标（如横向流程多带折行的带间走廊）。
    pub extra_ys: &'a [f64],
    /// 是否允许竖直无冲突线段优先将边标签居中在线上（卡片/UML/状态图为真，流程图为假）。
    pub center_vertical: bool,
}

pub(crate) struct GeometricRoutes {
    pub paths: Vec<Vec<Point>>,
    pub labels: Vec<Option<Rect>>,
}

#[derive(Clone, Copy)]
pub(super) struct Metrics {
    pub margin: f64,
    pub stub: f64,
    pub gap: f64,
    pub lane: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Port {
    pub side: PortSide,
    pub point: Point,
    pub stub: Point,
}

#[derive(Clone, Default)]
struct Routed {
    points: Vec<Point>,
    cells: Vec<usize>,
    penalty: f64,
    seeded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Score {
    invalid: bool,
    bends: usize,
    label_miss: bool,
    conflict: f64,
    total: f64,
}

impl Score {
    fn improves(self, old: Self) -> bool {
        if self.invalid || old.invalid {
            return !self.invalid;
        }
        // 前一条边重布后，队列中后续边的冲突可能已消失。
        // 只有确实缓解冲突且仍有标签空间时才值得增加折点。
        old.conflict >= SOFT
            && self.total + 0.5 < old.total
            && (self.bends <= old.bends || (self.conflict < old.conflict && !self.label_miss))
    }
}

/// 构造绕远惩罚包围盒：流程图（`include_endpoint_rects`）下至少包含起止非容器卡片外廓，
/// 消除宽卡片合法绕行自身侧边时的伪绕远重罚。
fn detour_area(
    nodes: &[RouteNode],
    edge: &RouteEdge,
    a: Point,
    b: Point,
    slack: f64,
    include_endpoint_rects: bool,
) -> Rect {
    let mut x0 = a.x.min(b.x);
    let mut y0 = a.y.min(b.y);
    let mut x1 = a.x.max(b.x);
    let mut y1 = a.y.max(b.y);
    if include_endpoint_rects {
        for index in [edge.from, edge.to] {
            let node = nodes[index];
            if !node.container {
                x0 = x0.min(node.rect.x);
                y0 = y0.min(node.rect.y);
                x1 = x1.max(node.rect.x + node.rect.width);
                y1 = y1.max(node.rect.y + node.rect.height);
            }
        }
    }
    Rect {
        x: x0 - slack,
        y: y0 - slack,
        width: (x1 - x0) + slack * 2.0,
        height: (y1 - y0) + slack * 2.0,
    }
}

struct Context<'a> {
    request: &'a GeometricRequest<'a>,
    ports: &'a [Vec<(Port, Port)>],
    label_obstacles: &'a [Rect],
    cards: &'a [Rect],
    include_endpoint_rects: bool,
}

// 在撤下自身占用和标签后，从实际折线重算。搜索代价不参与拆线决策。
impl Context<'_> {
    fn endpoint_sides(points: &[Point]) -> (PortSide, PortSide) {
        let last = points.len() - 1;
        let side = |a: Point, b: Point| {
            let vertical = (a.x - b.x).abs() < 0.001;
            PortSide::from_axis(vertical, if vertical { b.y > a.y } else { b.x > a.x })
        };
        (
            side(points[0], points[1]),
            side(points[last], points[last - 1]),
        )
    }

    fn is_invalid(&self, index: usize, points: &[Point], from: PortSide, to: PortSide) -> bool {
        let edge = &self.request.edges[index];
        let last = points.len() - 1;
        let fixed_wrong = |rule: PortRule, point: Point, side| {
            rule.fixed_side().is_some_and(|s| {
                s != side || rule.explicit_port().is_some_and(|p| p.point != point)
            })
        };
        let nodes = self.request.nodes;
        fixed_wrong(edge.from_port, points[0], from)
            || fixed_wrong(edge.to_port, points[last], to)
            || nodes.iter().enumerate().any(|(i, node)| {
                if i == edge.from
                    || i == edge.to
                    || (node.container
                        && (contains(node.rect, nodes[edge.from].rect)
                            || contains(node.rect, nodes[edge.to].rect)))
                {
                    return false;
                }
                points
                    .windows(2)
                    .any(|p| crate::geometry::segment_intersects(p[0], p[1], node.rect))
            })
    }

    fn label_miss(&self, index: usize, points: &[Point]) -> bool {
        self.request.edges[index].label.is_some_and(|size| {
            !label_fits(
                points,
                size,
                self.request.label_pads,
                self.label_obstacles,
                self.cards,
                self.request.canvas,
                self.request.center_vertical,
            )
        })
    }

    fn score(&self, grid: &Grid, index: usize, path: &Routed) -> Score {
        let edge = &self.request.edges[index];
        let points = &path.points;
        if points.len() < 2 {
            return Score {
                invalid: true,
                bends: 0,
                label_miss: false,
                conflict: f64::INFINITY,
                total: f64::INFINITY,
            };
        }
        let last = points.len() - 1;
        let (from, to) = Self::endpoint_sides(points);
        let nodes = self.request.nodes;
        let invalid = self.is_invalid(index, points, from, to);
        let (a, b) = self.ports[index][0];
        let alternate = side_penalty((a.side, b.side), (from, to));
        let slack = if self.request.canvas.0 < 220.0 {
            DETOUR_SLACK / 2.0
        } else {
            DETOUR_SLACK
        };
        let area = detour_area(
            nodes,
            edge,
            points[0],
            points[last],
            slack,
            self.include_endpoint_rects,
        );
        let y_bounds = effective_y_bounds(nodes, edge, from, to);
        let mut conflict = grid.path_penalty(&path.cells, grid.owner(index), y_bounds);
        let label_miss = self.label_miss(index, points);
        if label_miss {
            conflict += LABEL_MISS;
        }
        let mut total = alternate + (points.len() - 2) as f64 * super::grid::TURN;
        for pair in points.windows(2) {
            let (p, q) = (pair[0], pair[1]);
            total += (p.x - q.x).abs() + (p.y - q.y).abs();
            total += super::grid::outside(p, q, area) * super::grid::DETOUR;
        }
        Score {
            invalid,
            bends: points.len() - 2,
            label_miss,
            conflict,
            total: total + conflict,
        }
    }
}

pub(crate) fn route_geometric(request: &GeometricRequest<'_>) -> GeometricRoutes {
    route_with_clearance(request, 0.0, 0.0)
}

/// 共享网格入口。端点符号可以同时要求最短直线段和标签禁入的标记长度。
pub(crate) fn route_with_clearance(
    request: &GeometricRequest<'_>,
    clearance: f64,
    marker_length: f64,
) -> GeometricRoutes {
    route_with_clearance_and_budget(request, clearance, marker_length, TOTAL_MAX_POPS)
}

fn route_with_clearance_and_budget(
    request: &GeometricRequest<'_>,
    clearance: f64,
    marker_length: f64,
    total_pop_budget: usize,
) -> GeometricRoutes {
    // 拆分连线软障与标签障碍：容器全宽标头带仅作为标签禁区，连线只避让
    // request.soft 中登记的实际标题文字框，避免跨容器顶边被整条标头带当成墙。
    let (width, height) = request.canvas;
    let narrow = width < 220.0;
    let metrics = Metrics {
        margin: if narrow { 3.0 } else { 6.0 },
        stub: clearance.max(if narrow { 4.0 } else { 10.0 }),
        gap: if narrow { 4.0 } else { 10.0 },
        lane: if narrow { 4.0 } else { 7.0 },
    };
    let edges = request.edges;
    let candidates: Vec<Vec<(PortSide, PortSide)>> = edges
        .iter()
        .map(|edge| side_candidates(request.nodes, edge))
        .collect();
    let mut ports = plan_ports(request, &candidates, metrics, clearance);
    if clearance > 0.0 {
        for choices in &mut ports {
            // 外侧泳道至少容纳一个符号和一条过路线。空间不足时优先走行间，
            // 若没有更好的方向则保留原端口组合供网格避障。
            let enough = |p: &Port| {
                let room = match p.side {
                    PortSide::Left => p.point.x,
                    PortSide::Right => width - p.point.x,
                    PortSide::Top => p.point.y,
                    PortSide::Bottom => height - p.point.y,
                };
                (p.point.x - p.stub.x).hypot(p.point.y - p.stub.y) >= clearance - 0.01
                    && room >= clearance + metrics.margin + metrics.lane
            };
            if choices.iter().any(|(a, b)| enough(a) && enough(b)) {
                choices.retain(|(a, b)| enough(a) && enough(b));
            }
        }
    }
    let flowchart_mode = clearance == 0.0 && marker_length == 0.0 && !request.center_vertical;
    let Some(mut grid) = Grid::new(request, &ports, metrics, flowchart_mode) else {
        return route_fallback_without_grid(request, &ports, width, height);
    };
    for path in request.existing_paths {
        let cells = grid.cells_of(path);
        grid.occupy(&cells, Owner::FOREIGN_ID, true);
    }
    let cards: Vec<Rect> = request
        .nodes
        .iter()
        .filter(|node| !node.container)
        .map(|node| node.rect)
        .collect();
    let mut label_obstacles: Vec<Rect> = cards.clone();
    label_obstacles.extend(request.soft.iter().copied());
    label_obstacles.extend(
        request
            .nodes
            .iter()
            .filter(|node| node.container && node.header > 0.0)
            .map(|node| Rect {
                height: node.header.min(node.rect.height),
                ..node.rect
            }),
    );
    let context = Context {
        request,
        ports: &ports,
        label_obstacles: &label_obstacles,
        cards: &cards,
        include_endpoint_rects: clearance == 0.0,
    };
    let mut scratch = Scratch::with_budget(total_pop_budget);
    let mut routes: Vec<Routed> = vec![Routed::default(); edges.len()];
    let mut reserved: Vec<Option<Rect>> = vec![None; edges.len()];

    // 先登记全部预路由种子（previous 保位、分支嵌入、平行边通道、侧边自环）及其标签。
    for (index, edge) in edges.iter().enumerate() {
        let Some(seed) = &edge.seed else {
            continue;
        };
        let points = simplify(seed.clone());
        let cells = grid.cells_of(&points);
        grid.occupy(&cells, index as u32, true);
        if let Some(rect) = edge.seed_label {
            grid.mark_label(rect, 1);
            reserved[index] = Some(rect);
        }
        routes[index] = Routed {
            points,
            cells,
            penalty: 0.0,

            seeded: true,
        };
    }

    let reserve = |grid: &mut Grid, reserved: &mut [Option<Rect>], index: usize, path: &[Point]| {
        let Some(size) = edges[index].label else {
            return;
        };
        let others: Vec<Rect> = reserved
            .iter()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .filter_map(|(_, rect)| *rect)
            .chain(request.existing_labels.iter().copied())
            .collect();
        let rect = reserve_label(
            path,
            size,
            request.label_pads,
            &label_obstacles,
            &cards,
            &others,
            request.canvas,
            request.center_vertical,
        );
        if let Some(rect) = rect {
            grid.mark_label(rect, 1);
        }
        reserved[index] = rect;
    };
    let release = |grid: &mut Grid, reserved: &mut [Option<Rect>], index: usize| {
        let rect = reserved[index].take()?;
        grid.mark_label(rect, -1);
        Some(rect)
    };

    let mut order: Vec<usize> = (0..edges.len())
        .filter(|index| !routes[*index].seeded)
        .collect();
    let mut side_loads = BTreeMap::<(usize, usize), usize>::new();
    for &index in &order {
        let (from_side, to_side) = candidates[index][0];
        *side_loads
            .entry((edges[index].from, from_side.index()))
            .or_default() += 1;
        *side_loads
            .entry((edges[index].to, to_side.index()))
            .or_default() += 1;
    }
    let port_load = |i: usize| {
        let (from_side, to_side) = candidates[i][0];
        side_loads[&(edges[i].from, from_side.index())]
            .max(side_loads[&(edges[i].to, to_side.index())])
    };
    order.sort_by(|a, b| {
        let fixed = |i: usize| {
            edges[i].from_port.fixed_side().is_some() || edges[i].to_port.fixed_side().is_some()
        };
        let labelled = |i: usize| edges[i].label.is_some();
        let fan = |i: usize| port_load(i) >= 3;
        let distance = |i: usize| {
            let (from, to) = (
                request.nodes[edges[i].from].rect,
                request.nodes[edges[i].to].rect,
            );
            let (a, b) = (center(from), center(to));
            (a.x - b.x).abs() + (a.y - b.y).abs()
        };
        let key_distance = |i: usize| {
            if fan(i) {
                // 多扇入/扇出组由外向内嵌套路由，外侧长边先占外泳道，避免截断内部通道。
                -distance(i)
            } else {
                distance(i)
            }
        };
        fixed(*b)
            .cmp(&fixed(*a))
            .then_with(|| labelled(*b).cmp(&labelled(*a)))
            .then_with(|| fan(*a).cmp(&fan(*b)))
            .then_with(|| key_distance(*a).total_cmp(&key_distance(*b)))
            .then(a.cmp(b))
    });

    // 预先登记全部待路由边的首选端点短段，避免先布的边垂直穿过后布边的出入口。
    let mut initial_stubs: Vec<Option<([usize; 2], [usize; 2])>> = vec![None; edges.len()];
    for &index in &order {
        if let Some(&(source, target)) = ports[index].first() {
            let src = [grid.locate(source.point), grid.locate(source.stub)];
            let dst = [grid.locate(target.stub), grid.locate(target.point)];
            grid.occupy(&src, index as u32, true);
            grid.occupy(&dst, index as u32, true);
            initial_stubs[index] = Some((src, dst));
        }
    }

    for &index in &order {
        if let Some((src, dst)) = initial_stubs[index].take() {
            grid.occupy(&src, index as u32, false);
            grid.occupy(&dst, index as u32, false);
        }
        let (routed, _) = route_edge(&context, &grid, index, false, f64::INFINITY, &mut scratch);
        grid.occupy(&routed.cells, index as u32, true);
        reserve(&mut grid, &mut reserved, index, &routed.points);
        routes[index] = routed;
    }

    // 未绑定标签的种子没有独占位置。等所有端口落定后再预留，避免堵住其它边的短段。
    for (index, edge) in edges.iter().enumerate() {
        if routes[index].seeded && edge.label.is_some() && reserved[index].is_none() {
            reserve(&mut grid, &mut reserved, index, &routes[index].points);
        }
    }

    // 迭代重布：所有路径确定后重新计算冲突分数，仅对存在重叠的连线（含预布路线）逐一重寻路。
    let refresh_penalties = |grid: &mut Grid, routes: &mut [Routed], reserved: &[Option<Rect>]| {
        for index in 0..edges.len() {
            grid.occupy(&routes[index].cells, index as u32, false);
            let own = reserved[index];
            if let Some(rect) = own {
                grid.mark_label(rect, -1);
            }
            let score = context.score(grid, index, &routes[index]);
            routes[index].penalty = if score.invalid {
                f64::INFINITY
            } else {
                score.conflict
            };
            if let Some(rect) = own {
                grid.mark_label(rect, 1);
            }
            grid.occupy(&routes[index].cells, index as u32, true);
        }
    };
    refresh_penalties(&mut grid, &mut routes, &reserved);
    // 仅对初排或线段邻域确实受前序重布影响的边执行重搜，避免无变动时重复触发全图 A* 泛洪。
    let mut dirty = vec![true; edges.len()];
    let seg_near = |a: &[Point], b: &[Point], pad: f64| -> bool {
        a.windows(2).any(|sa| {
            let ra = Rect {
                x: sa[0].x.min(sa[1].x) - pad,
                y: sa[0].y.min(sa[1].y) - pad,
                width: (sa[0].x - sa[1].x).abs() + pad * 2.0,
                height: (sa[0].y - sa[1].y).abs() + pad * 2.0,
            };
            b.windows(2)
                .any(|sb| crate::geometry::segment_intersects(sb[0], sb[1], ra))
        })
    };
    let path_near_rect = |a: &[Point], r: Rect| -> bool {
        a.windows(2)
            .any(|sa| crate::geometry::segment_intersects(sa[0], sa[1], r))
    };
    for round in 0..REROUTE_ROUNDS {
        if scratch.budget_exhausted() {
            break;
        }
        // 第 0 轮覆盖全部 >= SOFT 冲突边；仅流程图后续轮次聚焦叠线/缺标签/硬冲突（>= OVERLAP），
        // 避免把 2..3 次纯拓扑必交（8_000..12_000）误判为 CLOSE 反复触发全图 exhaustive 泛洪。
        let min_penalty = if round == 0 || !flowchart_mode {
            SOFT
        } else {
            super::grid::OVERLAP
        };
        let mut conflicted: Vec<usize> = (0..edges.len())
            .filter(|i| dirty[*i] && routes[*i].penalty >= min_penalty)
            .collect();
        if conflicted.is_empty() {
            break;
        }
        conflicted.sort_by(|a, b| {
            routes[*b]
                .penalty
                .total_cmp(&routes[*a].penalty)
                .then(a.cmp(b))
        });
        let mut improved = false;
        for &index in conflicted.iter().take(REROUTE_EDGES) {
            if scratch.budget_exhausted() {
                break;
            }
            let old_points = routes[index].points.clone();
            let old_label_box = reserved[index];
            grid.occupy(&routes[index].cells, index as u32, false);
            let old_label = release(&mut grid, &mut reserved, index);
            let current = context.score(&grid, index, &routes[index]);
            let cutoff = if current.invalid {
                f64::INFINITY
            } else {
                current.total
            };
            let (candidate, cand_score) =
                route_edge(&context, &grid, index, true, cutoff, &mut scratch);
            let score = cand_score.unwrap_or_else(|| context.score(&grid, index, &candidate));
            if flowchart_mode {
                dirty[index] = false;
            }
            if score.improves(current) {
                routes[index] = candidate;
                improved = true;
                reserve(&mut grid, &mut reserved, index, &routes[index].points);
                let pad = super::grid::CLOSE_GAP + 2.0;
                let touch_old_lbl = old_label_box.map(|r| inflate(r, 2.0));
                let touch_new_lbl = reserved[index].map(|r| inflate(r, 2.0));
                for other in 0..edges.len() {
                    if other == index {
                        continue;
                    }
                    let op = &routes[other].points;
                    if seg_near(op, &old_points, pad)
                        || seg_near(op, &routes[index].points, pad)
                        || touch_old_lbl.is_some_and(|r| path_near_rect(op, r))
                        || touch_new_lbl.is_some_and(|r| path_near_rect(op, r))
                    {
                        dirty[other] = true;
                    }
                }
            } else if let Some(rect) = old_label {
                grid.mark_label(rect, 1);
                reserved[index] = old_label;
            }
            grid.occupy(&routes[index].cells, index as u32, true);
        }
        if !improved {
            break;
        }
        refresh_penalties(&mut grid, &mut routes, &reserved);
    }

    let mut paths: Vec<Vec<Point>> = routes
        .iter()
        .map(|routed| clamp_points(simplify(routed.points.clone()), width, height))
        .collect();
    let solve_labels = |paths: &[Vec<Point>],
                        reserved: &[Option<Rect>],
                        label_obstacles: &[Rect],
                        cards: &[Rect]|
     -> Vec<Option<Rect>> {
        let mut all_paths = paths.to_vec();
        all_paths.extend(request.existing_paths.iter().cloned());
        let marker_ends: Vec<(bool, bool)> = edges
            .iter()
            .map(|edge| (edge.start_marker, edge.end_marker))
            .chain(request.existing_paths.iter().map(|_| (false, true)))
            .collect();
        let marker_rects: Vec<Rect> = if marker_length > 0.0 {
            super::packing::markers(&all_paths, marker_length)
        } else {
            edge_marker_rects(&all_paths, &marker_ends)
        };
        let mut labels = place_labels(
            request,
            paths,
            reserved,
            label_obstacles,
            cards,
            &marker_rects,
        );
        let label_gap = min_label_gap(request.canvas.0);
        let has_labels = edges
            .iter()
            .enumerate()
            .any(|(i, e)| e.label.is_some() && paths[i].len() >= 2);
        if has_labels {
            use super::packing::{Corridor, Pill};
            let mut blocked = label_obstacles.to_vec();
            blocked.extend(marker_rects.iter().copied());
            for &existing in request.existing_labels {
                blocked.push(inflate(existing, label_gap));
            }
            let pills: Vec<_> = edges
                .iter()
                .enumerate()
                .filter_map(|(i, e)| {
                    let (w, h) = e.label?;
                    if paths[i].len() < 2 {
                        return None;
                    }
                    Some(Pill {
                        edge: i,
                        size: (w + 2. * request.label_pads.last()?, h),
                        endpoint: None,
                        preferred: labels[i],
                    })
                })
                .collect();
            let needs_pack = pills.iter().any(|p| {
                p.preferred.is_none_or(|r| {
                    !label_still_clear(
                        r,
                        p.edge,
                        &all_paths,
                        &blocked,
                        cards,
                        request.existing_labels,
                        &marker_rects,
                        request.canvas.0,
                    ) || pills.iter().any(|q| {
                        q.edge != p.edge
                            && q.preferred
                                .is_some_and(|other| inflate(r, label_gap).intersects(other))
                    })
                })
            });
            if needs_pack {
                let corridor = Corridor {
                    canvas: request.canvas,
                    paths: &all_paths,
                    obstacles: &blocked,
                    cards,
                };
                for (p, r) in pills
                    .iter()
                    .zip(corridor.pack_with(&pills, request.center_vertical))
                {
                    labels[p.edge] = Some(r);
                }
            }
        }
        labels
    };
    let mut labels = solve_labels(&paths, &reserved, &label_obstacles, &cards);
    // 路由-标签协同退让：若常规宽度下仍有标签被迫压盖另一条可重布连线，
    // 按背离阻挡边的最小避让框临时加权，对阻挡边做单次有界避让重布后重排标签。
    if request.canvas.0 >= 240.0 {
        let mut tried: Vec<(usize, usize)> = Vec::new();
        let mut nudged = 0usize;
        while nudged < 4 {
            let mut hit_pair = None;
            for (edge_idx, rect) in labels.iter().enumerate() {
                let Some(rect) = *rect else {
                    continue;
                };
                let inner = Rect {
                    x: rect.x + 1.0,
                    y: rect.y + 1.0,
                    width: (rect.width - 2.0).max(0.0),
                    height: (rect.height - 2.0).max(0.0),
                };
                if let Some(blocker) = paths.iter().enumerate().find_map(|(other, path)| {
                    (other != edge_idx
                        && !routes[other].seeded
                        && !tried.contains(&(edge_idx, other))
                        && path.windows(2).any(|pair| {
                            crate::geometry::segment_intersects(pair[0], pair[1], inner)
                        }))
                    .then_some(other)
                }) {
                    hit_pair = Some((edge_idx, rect, blocker));
                    break;
                }
            }
            let Some((edge_idx, rect, blocker)) = hit_pair else {
                break;
            };
            tried.push((edge_idx, blocker));
            nudged += 1;
            let avoid = shifted_avoid_rect(
                rect,
                &paths[edge_idx],
                &paths[blocker],
                request.canvas,
                metrics.margin,
            );
            let old_cells = routes[blocker].cells.clone();
            let old_points = routes[blocker].points.clone();
            let old_label = release(&mut grid, &mut reserved, blocker);
            grid.occupy(&old_cells, blocker as u32, false);
            let old_score = context.score(
                &grid,
                blocker,
                &Routed {
                    points: old_points,
                    cells: old_cells.clone(),
                    penalty: routes[blocker].penalty,
                    seeded: false,
                },
            );
            // 权重略低于 CROSS（6 × 650 = 3900 < 4000）：促使阻挡边换道绕开避让框，同时不诱发新交叉或叠线。
            grid.mark_label(avoid, 6);
            let (candidate, _) =
                route_edge(&context, &grid, blocker, false, f64::INFINITY, &mut scratch);
            grid.mark_label(avoid, -6);
            let cand_points = clamp_points(simplify(candidate.points.clone()), width, height);
            let avoid_inner = Rect {
                x: avoid.x + 1.0,
                y: avoid.y + 1.0,
                width: (avoid.width - 2.0).max(0.0),
                height: (avoid.height - 2.0).max(0.0),
            };
            let cleared = !cand_points
                .windows(2)
                .any(|pair| crate::geometry::segment_intersects(pair[0], pair[1], avoid_inner));
            let score = context.score(&grid, blocker, &candidate);
            if cleared && !score.invalid && score.conflict < old_score.conflict + super::grid::CROSS
            {
                routes[blocker] = candidate;
                grid.occupy(&routes[blocker].cells, blocker as u32, true);
                reserve(&mut grid, &mut reserved, blocker, &routes[blocker].points);
                paths[blocker] = cand_points;
                labels = solve_labels(&paths, &reserved, &label_obstacles, &cards);
            } else {
                grid.occupy(&old_cells, blocker as u32, true);
                if let Some(r) = old_label {
                    grid.mark_label(r, 1);
                    reserved[blocker] = Some(r);
                }
            }
        }
    }
    GeometricRoutes { paths, labels }
}

/// 计算背离阻挡边、仍贴合所属边的最小标签避让框，为阻挡边留出相邻平行通道。
fn shifted_avoid_rect(
    rect: Rect,
    own_path: &[Point],
    blocker_path: &[Point],
    canvas: (f64, f64),
    margin: f64,
) -> Rect {
    let inner = Rect {
        x: rect.x + 1.0,
        y: rect.y + 1.0,
        width: (rect.width - 2.0).max(0.0),
        height: (rect.height - 2.0).max(0.0),
    };
    let Some(blocker_seg) = blocker_path
        .windows(2)
        .find(|pair| crate::geometry::segment_intersects(pair[0], pair[1], inner))
    else {
        return rect;
    };
    let candidate = if (blocker_seg[0].x - blocker_seg[1].x).abs() < 0.01 {
        let bx = blocker_seg[0].x;
        let own_x = own_path
            .windows(2)
            .filter(|pair| {
                (pair[0].x - pair[1].x).abs() < 0.01
                    && pair[0].y.max(pair[1].y) >= rect.y
                    && pair[0].y.min(pair[1].y) <= rect.y + rect.height
            })
            .map(|pair| pair[0].x)
            .min_by(|a, b| {
                (*a - (rect.x + rect.width * 0.5))
                    .abs()
                    .total_cmp(&(*b - (rect.x + rect.width * 0.5)).abs())
            });
        if let Some(ox) = own_x {
            let max_x = (canvas.0 - margin - rect.width).max(margin);
            let shifted_x = if bx > ox + 0.5 {
                let lo = margin.min(rect.x);
                (ox - rect.width + 6.0).clamp(lo, rect.x)
            } else if bx < ox - 0.5 {
                let hi = max_x.max(rect.x);
                (ox - 6.0).clamp(rect.x, hi)
            } else {
                rect.x
            };
            Rect {
                x: shifted_x,
                ..rect
            }
        } else {
            rect
        }
    } else if (blocker_seg[0].y - blocker_seg[1].y).abs() < 0.01 {
        let by = blocker_seg[0].y;
        let own_y = own_path
            .windows(2)
            .filter(|pair| {
                (pair[0].y - pair[1].y).abs() < 0.01
                    && pair[0].x.max(pair[1].x) >= rect.x
                    && pair[0].x.min(pair[1].x) <= rect.x + rect.width
            })
            .map(|pair| pair[0].y)
            .min_by(|a, b| {
                (*a - (rect.y + rect.height * 0.5))
                    .abs()
                    .total_cmp(&(*b - (rect.y + rect.height * 0.5)).abs())
            });
        if let Some(oy) = own_y {
            let max_y = (canvas.1 - margin - rect.height).max(margin);
            let shifted_y = if by > oy + 0.5 {
                let lo = margin.min(rect.y);
                (oy - rect.height + 4.0).clamp(lo, rect.y)
            } else if by < oy - 0.5 {
                let hi = max_y.max(rect.y);
                (oy - 4.0).clamp(rect.y, hi)
            } else {
                rect.y
            };
            Rect {
                y: shifted_y,
                ..rect
            }
        } else {
            rect
        }
    } else {
        rect
    };
    let cand_inner = Rect {
        x: candidate.x + 1.0,
        y: candidate.y + 1.0,
        width: (candidate.width - 2.0).max(0.0),
        height: (candidate.height - 2.0).max(0.0),
    };
    if blocker_path
        .windows(2)
        .any(|pair| crate::geometry::segment_intersects(pair[0], pair[1], cand_inner))
    {
        candidate
    } else {
        rect
    }
}

fn center(rect: Rect) -> Point {
    Point {
        x: rect.x + rect.width / 2.0,
        y: rect.y + rect.height / 2.0,
    }
}

/// 按两端相对位置给出自动端口候选组合；禁止 180° 反向绕行。
fn auto_side_pairs(nodes: &[RouteNode], edge: &RouteEdge) -> Vec<(PortSide, PortSide)> {
    use PortSide::*;
    let from = nodes[edge.from].rect;
    let to = nodes[edge.to].rect;
    let (a, b) = (center(from), center(to));
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let below = to.y >= from.y + from.height + 4.0;
    let above = to.y + to.height + 4.0 <= from.y;
    let right = to.x >= from.x + from.width + 4.0;
    let left = to.x + to.width + 4.0 <= from.x;
    if edge.from == edge.to {
        vec![(Right, Top), (Right, Bottom), (Left, Top), (Bottom, Right)]
    } else if below || above {
        let (out, inn) = if below { (Bottom, Top) } else { (Top, Bottom) };
        let toward = if dx >= 0.0 { Right } else { Left };
        let away_in = if dx >= 0.0 { Left } else { Right };
        let mut list = vec![(out, inn), (toward, inn), (out, away_in)];
        if right || left {
            list.push((toward, away_in));
        }
        // 同侧 U 形外绕作为最后备选。
        list.push((toward, toward));
        list
    } else if right || left {
        let (out, inn) = if right { (Right, Left) } else { (Left, Right) };
        let vertical = if dy >= 0.0 { Bottom } else { Top };
        let vertical_in = if dy >= 0.0 { Top } else { Bottom };
        vec![
            (out, inn),
            (vertical, vertical),
            (out, vertical_in),
            (vertical, inn),
        ]
    } else if dy.abs() >= dx.abs() {
        // 嵌套或贴合：沿较远轴的外侧通道连接。
        if dy >= 0.0 {
            vec![
                (Bottom, Bottom),
                (Right, Right),
                (Left, Left),
                (Bottom, Top),
            ]
        } else {
            vec![(Top, Top), (Right, Right), (Left, Left), (Top, Bottom)]
        }
    } else if dx >= 0.0 {
        vec![(Right, Right), (Bottom, Bottom), (Top, Top), (Right, Left)]
    } else {
        vec![(Left, Left), (Bottom, Bottom), (Top, Top), (Left, Right)]
    }
}

/// 综合端口约束分层与几何位置生成候选端口组合（首项为首选，最多 4 组）。
fn side_candidates(nodes: &[RouteNode], edge: &RouteEdge) -> Vec<(PortSide, PortSide)> {
    let pairs = auto_side_pairs(nodes, edge);
    let mut result: Vec<(PortSide, PortSide)> = Vec::new();
    let mut push = |pair: (PortSide, PortSide)| {
        if !result.contains(&pair) {
            result.push(pair);
        }
    };
    let fixed_from = edge.from_port.fixed_side();
    let fixed_to = edge.to_port.fixed_side();
    match (fixed_from, fixed_to) {
        (Some(f), Some(t)) => {
            push((f, t));
        }
        (Some(f), None) => {
            if let Some(t) = edge.to_port.preferred_side() {
                push((f, t));
            }
            for &(_, t) in &pairs {
                push((f, t));
            }
        }
        (None, Some(t)) => {
            if let Some(f) = edge.from_port.preferred_side() {
                push((f, t));
            }
            for &(f, _) in &pairs {
                push((f, t));
            }
        }
        (None, None) => {
            if let (Some(f), Some(t)) = (
                edge.from_port.preferred_side(),
                edge.to_port.preferred_side(),
            ) {
                push((f, t));
                // 仅补充不构成 180° 反向的合理备选组合。
                for &(af, at) in &pairs {
                    if af != f.opposite() && at != t.opposite() {
                        push((af, at));
                    }
                }
            } else if let Some(f) = edge.from_port.preferred_side() {
                for &(_, t) in &pairs {
                    push((f, t));
                }
                for &pair in &pairs {
                    if pair.0 != f.opposite() {
                        push(pair);
                    }
                }
            } else if let Some(t) = edge.to_port.preferred_side() {
                for &(f, _) in &pairs {
                    push((f, t));
                }
                for &pair in &pairs {
                    if pair.1 != t.opposite() {
                        push(pair);
                    }
                }
            } else {
                for pair in pairs {
                    push(pair);
                }
            }
        }
    }
    result.truncate(4);
    result
}

/// 端口规划：
/// - `FixedAt` / `PreferredAt` 在对应侧直接采用调用方精确坐标；
/// - 其余首选侧按对端坐标排序后均分偏移；
/// - 备选侧为每个使用者分配不与首选端口重合的独立槽位。
fn plan_ports(
    request: &GeometricRequest<'_>,
    candidates: &[Vec<(PortSide, PortSide)>],
    metrics: Metrics,
    clearance: f64,
) -> Vec<Vec<(Port, Port)>> {
    let nodes = request.nodes;
    let edges = request.edges;
    let (width, height) = request.canvas;
    let clamp_stub = |p: Point| Point {
        x: p.x.clamp(
            metrics.margin.min(width / 2.0),
            (width - metrics.margin).max(width / 2.0),
        ),
        y: p.y.clamp(
            metrics.margin.min(height / 2.0),
            (height - metrics.margin).max(height / 2.0),
        ),
    };
    let offset_of_point = |rect: Rect, side: PortSide, point: Point| {
        if side.vertical() {
            point.x - (rect.x + rect.width / 2.0)
        } else {
            point.y - (rect.y + rect.height / 2.0)
        }
    };

    // (node, side) -> [(edge, outgoing)]（仅收集需要自动排布的首选端口）
    let mut primary = BTreeMap::<(usize, usize), Vec<(usize, bool)>>::new();
    let mut explicit_taken = BTreeMap::<(usize, usize), Vec<f64>>::new();
    for (index, edge) in edges.iter().enumerate() {
        let (from_side, to_side) = candidates[index][0];
        if let Some(port) = edge.from_port.explicit_port() {
            explicit_taken
                .entry((edge.from, port.side.index()))
                .or_default()
                .push(offset_of_point(
                    nodes[edge.from].rect,
                    port.side,
                    port.point,
                ));
        } else {
            primary
                .entry((edge.from, from_side.index()))
                .or_default()
                .push((index, true));
        }
        if let Some(port) = edge.to_port.explicit_port() {
            explicit_taken
                .entry((edge.to, port.side.index()))
                .or_default()
                .push(offset_of_point(nodes[edge.to].rect, port.side, port.point));
        } else {
            primary
                .entry((edge.to, to_side.index()))
                .or_default()
                .push((index, false));
        }
    }
    let side_of = |index: usize| -> PortSide {
        [
            PortSide::Top,
            PortSide::Bottom,
            PortSide::Left,
            PortSide::Right,
        ][index]
    };
    let other_center = |edge: usize, outgoing: bool| -> Point {
        let node = if outgoing {
            edges[edge].to
        } else {
            edges[edge].from
        };
        center(nodes[node].rect)
    };
    let spacing_for = |node: RouteNode, side: PortSide, count: usize| -> (f64, f64) {
        let rect = node.rect;
        let length = if side.vertical() {
            rect.width
        } else {
            rect.height
        };
        let span = if clearance > 0.0 {
            length * 0.32
        } else {
            super::safe_port_half_span(node.shape, rect, side.vertical())
        };
        let spacing = if count > 1 {
            (2.0 * span / (count - 1) as f64).min(request.port_gap)
        } else {
            request.port_gap
        };
        (spacing, span)
    };
    let mut offsets = BTreeMap::<(usize, bool, usize), f64>::new();
    for (&(node, side_index), users) in &mut primary {
        let side = side_of(side_index);
        let own = center(nodes[node].rect);
        users.sort_by(|a, b| {
            let (pa, pb) = (other_center(a.0, a.1), other_center(b.0, b.1));
            let (ka, kb) = if side.vertical() {
                (pa.x, pb.x)
            } else {
                (pa.y, pb.y)
            };
            if (ka - kb).abs() > 1.0 {
                return ka.total_cmp(&kb);
            }
            // 同侧对端主轴对齐时，按嵌套顺序排槽：跨距更远的边占外侧、更近的边占内侧，
            // 避免共享通道内同源/同汇的远近两条边相互交叉。
            let (da, db, dir) = if side.vertical() {
                ((pa.y - own.y).abs(), (pb.y - own.y).abs(), ka - own.x)
            } else {
                ((pa.x - own.x).abs(), (pb.x - own.x).abs(), ka - own.y)
            };
            if dir < -1.0 {
                da.total_cmp(&db).then(a.cmp(b))
            } else if dir > 1.0 {
                db.total_cmp(&da).then(a.cmp(b))
            } else {
                ka.total_cmp(&kb).then(a.cmp(b))
            }
        });
        let (spacing, span) = spacing_for(nodes[node], side, users.len());
        let count = users.len();
        for (position, &(edge, outgoing)) in users.iter().enumerate() {
            let offset =
                ((position as f64 - (count - 1) as f64 / 2.0) * spacing).clamp(-span, span);
            offsets.insert((edge, outgoing, side_index), offset);
        }
    }

    // 备选侧端口：同一 (节点, 侧) 的全部备选使用者依次占用不与首选端口重合的槽位。
    let mut alternates = BTreeMap::<(usize, usize), Vec<(usize, bool)>>::new();
    for (index, edge) in edges.iter().enumerate() {
        let (primary_from, primary_to) = candidates[index][0];
        for &(from_side, to_side) in &candidates[index][1..] {
            if from_side != primary_from {
                let users = alternates
                    .entry((edge.from, from_side.index()))
                    .or_default();
                if !users.contains(&(index, true)) {
                    users.push((index, true));
                }
            }
            if to_side != primary_to {
                let users = alternates.entry((edge.to, to_side.index())).or_default();
                if !users.contains(&(index, false)) {
                    users.push((index, false));
                }
            }
        }
    }
    let mut alternate_offsets = BTreeMap::<(usize, bool, usize), f64>::new();
    for (&(node, side_index), users) in &mut alternates {
        let side = side_of(side_index);
        let own = center(nodes[node].rect);
        users.sort_by(|a, b| {
            let (pa, pb) = (other_center(a.0, a.1), other_center(b.0, b.1));
            let (ka, kb) = if side.vertical() {
                (pa.x, pb.x)
            } else {
                (pa.y, pb.y)
            };
            if (ka - kb).abs() > 1.0 {
                return ka.total_cmp(&kb);
            }
            // 同侧对端主轴对齐时，按嵌套顺序排槽：跨距更远的边占外侧、更近的边占内侧，
            // 避免共享通道内同源/同汇的远近两条边相互交叉。
            let (da, db, dir) = if side.vertical() {
                ((pa.y - own.y).abs(), (pb.y - own.y).abs(), ka - own.x)
            } else {
                ((pa.x - own.x).abs(), (pb.x - own.x).abs(), ka - own.y)
            };
            if dir < -1.0 {
                da.total_cmp(&db).then(a.cmp(b))
            } else if dir > 1.0 {
                db.total_cmp(&da).then(a.cmp(b))
            } else {
                ka.total_cmp(&kb).then(a.cmp(b))
            }
        });
        let mut taken: Vec<f64> = primary
            .get(&(node, side_index))
            .into_iter()
            .flatten()
            .map(|(e, o)| offsets[&(*e, *o, side_index)])
            .collect();
        if let Some(extra) = explicit_taken.get(&(node, side_index)) {
            taken.extend_from_slice(extra);
        }
        let total = taken.len() + users.len();
        let (spacing, span) = spacing_for(nodes[node], side, total);
        let spacing = if clearance > 0. && span >= request.port_gap {
            request.port_gap
        } else {
            spacing.max(4.0)
        };
        let min_spacing = if clearance > 0. {
            spacing - 0.01
        } else {
            spacing * 0.6
        };
        let mut slots = (0..).map(|k: i32| {
            let step = f64::from(k.div_euclid(2) + k.rem_euclid(2));
            if k % 2 == 1 {
                step * spacing
            } else {
                -step * spacing
            }
        });
        let mut assigned: Vec<f64> = Vec::with_capacity(users.len());
        for _ in 0..users.len() {
            let slot = slots
                .by_ref()
                .take(64)
                .find(|offset| {
                    offset.abs() <= span + 0.01
                        && taken.iter().all(|t| (t - offset).abs() >= min_spacing)
                })
                .unwrap_or_else(|| {
                    let fallback = (assigned.len() as f64 + 1.0) * spacing.min(2.0);
                    fallback.clamp(-span, span)
                });
            assigned.push(slot);
        }
        // 将可用槽位按单调升序分配给已按对端坐标排序的边，避免备选侧端口次序交叉反转。
        assigned.sort_by(f64::total_cmp);
        for (&(edge, outgoing), slot) in users.iter().zip(assigned) {
            alternate_offsets.insert((edge, outgoing, side_index), slot);
        }
    }

    let mut result = Vec::with_capacity(edges.len());
    for (index, edge) in edges.iter().enumerate() {
        let mut list = Vec::with_capacity(candidates[index].len());
        for (choice, &(from_side, to_side)) in candidates[index].iter().enumerate() {
            let from_port = if let Some(mut explicit) = edge
                .from_port
                .explicit_port()
                .filter(|port| port.side == from_side)
            {
                explicit.stub = clamp_stub(explicit.stub);
                explicit
            } else {
                let offset = offsets
                    .get(&(index, true, from_side.index()))
                    .copied()
                    .filter(|_| choice == 0 || candidates[index][0].0 == from_side)
                    .unwrap_or_else(|| {
                        alternate_offsets
                            .get(&(index, true, from_side.index()))
                            .copied()
                            .unwrap_or(0.0)
                    });
                make_port(request, edge.from, from_side, offset, metrics)
            };
            let to_port = if let Some(mut explicit) = edge
                .to_port
                .explicit_port()
                .filter(|port| port.side == to_side)
            {
                explicit.stub = clamp_stub(explicit.stub);
                explicit
            } else {
                let offset = offsets
                    .get(&(index, false, to_side.index()))
                    .copied()
                    .filter(|_| choice == 0 || candidates[index][0].1 == to_side)
                    .unwrap_or_else(|| {
                        alternate_offsets
                            .get(&(index, false, to_side.index()))
                            .copied()
                            .unwrap_or(0.0)
                    });
                make_port(request, edge.to, to_side, offset, metrics)
            };
            list.push((from_port, to_port));
        }
        result.push(list);
    }
    result
}

fn make_port(
    request: &GeometricRequest<'_>,
    node_index: usize,
    side: PortSide,
    offset: f64,
    metrics: Metrics,
) -> Port {
    let (width, height) = request.canvas;
    let node = request.nodes[node_index];
    let rect = node.rect;
    let vertical = side.vertical();
    let positive = side.positive();
    let fixed = if vertical {
        rect.x + rect.width / 2.0 + offset
    } else {
        rect.y + rect.height / 2.0 + offset
    };
    let point = crate::shape::port(node.shape, rect, vertical, fixed, positive);
    let edge_axis = if vertical {
        rect.y + if positive { rect.height } else { 0.0 }
    } else {
        rect.x + if positive { rect.width } else { 0.0 }
    };
    // 短段不能伸进相邻卡片；容器端口则可在容器外侧延伸。
    let reach = request
        .nodes
        .iter()
        .enumerate()
        .filter(|(index, other)| *index != node_index && !other.container)
        .filter_map(|(_, other)| {
            let other = other.rect;
            let (lo, hi, near) = if vertical {
                (
                    other.x - 2.0,
                    other.x + other.width + 2.0,
                    if positive {
                        other.y
                    } else {
                        other.y + other.height
                    },
                )
            } else {
                (
                    other.y - 2.0,
                    other.y + other.height + 2.0,
                    if positive {
                        other.x
                    } else {
                        other.x + other.width
                    },
                )
            };
            let distance = if positive {
                near - edge_axis
            } else {
                edge_axis - near
            };
            (fixed > lo && fixed < hi && distance > 0.0).then_some((distance / 2.0).max(1.0))
        })
        .fold(metrics.stub, f64::min);
    let raw = if vertical {
        Point {
            x: point.x,
            y: if positive {
                edge_axis + reach
            } else {
                edge_axis - reach
            },
        }
    } else {
        Point {
            x: if positive {
                edge_axis + reach
            } else {
                edge_axis - reach
            },
            y: point.y,
        }
    };
    let stub = Point {
        x: raw.x.clamp(
            metrics.margin.min(width / 2.0),
            (width - metrics.margin).max(width / 2.0),
        ),
        y: raw.y.clamp(
            metrics.margin.min(height / 2.0),
            (height - metrics.margin).max(height / 2.0),
        ),
    };
    Port { side, point, stub }
}

/// 一条边在全部候选端口组合中的最优路由：返回折线、网格顶点序列与冲突代价。
/// `exhaustive` 为拆线重布时关闭“首选无冲突即收口”。
fn route_edge(
    context: &Context<'_>,
    grid: &Grid,
    index: usize,
    exhaustive: bool,
    initial_cutoff: f64,
    scratch: &mut Scratch,
) -> (Routed, Option<Score>) {
    let request = context.request;
    let ports = context.ports;
    let edge = &request.edges[index];
    let nodes = request.nodes;
    let mut exempt = 0u64;
    for (bit, &node) in grid.containers.iter().enumerate().take(64) {
        let rect = nodes[node].rect;
        // 只开放端点的祖先容器；作为端点的容器自身仍须从外侧绕行，除非另一端在其内部。
        if (node != edge.from && contains(rect, nodes[edge.from].rect))
            || (node != edge.to && contains(rect, nodes[edge.to].rect))
        {
            exempt |= 1 << bit;
        }
    }
    let owner = grid.owner(index);
    let primary = (ports[index][0].0.side, ports[index][0].1.side);
    let mut best: Option<(f64, Routed, Option<Score>)> = None;
    if !scratch.budget_exhausted() {
        for allow_hard in [false, true] {
            for (choice, (source, target)) in ports[index].iter().enumerate() {
                if scratch.budget_exhausted() {
                    break;
                }
                let side_pen = side_penalty(primary, (source.side, target.side));
                let stub_len = (source.point.x - source.stub.x).abs()
                    + (source.point.y - source.stub.y).abs()
                    + (target.point.x - target.stub.x).abs()
                    + (target.point.y - target.stub.y).abs();
                let manhattan =
                    (source.stub.x - target.stub.x).abs() + (source.stub.y - target.stub.y).abs();
                // 精确分支定界：若该端口组合的理论下界已不优于当前已知最优解，直接跳过搜索。
                let best_rank = best.as_ref().map_or(initial_cutoff, |(old, _, _)| *old);
                let min_extra = if exhaustive { stub_len } else { 0.0 };
                if side_pen + min_extra + manhattan >= best_rank {
                    continue;
                }
                let astar_cutoff = if best_rank.is_finite() {
                    // `exhaustive` 模式下 `score.total` 可能少计短段或转弯微小差，留 64px 安全余量保持严格最优。
                    (best_rank - side_pen + if exhaustive { 64.0 } else { 0.01 }).max(0.0)
                } else {
                    f64::INFINITY
                };
                let start = grid.locate(source.stub);
                let goal = grid.locate(target.stub);
                let slack = if request.canvas.0 < 220.0 {
                    DETOUR_SLACK / 2.0
                } else {
                    DETOUR_SLACK
                };
                let y_bounds = effective_y_bounds(nodes, edge, source.side, target.side);
                let search = Search {
                    start,
                    start_axis: u8::from(source.side.vertical()),
                    start_back: grid.toward(start, source.side),
                    goal,
                    goal_axis: u8::from(target.side.vertical()),
                    goal_back: grid.toward(goal, target.side),
                    exempt,
                    owner,
                    allow_hard,
                    detour_box: detour_area(
                        nodes,
                        edge,
                        source.stub,
                        target.stub,
                        slack,
                        context.include_endpoint_rects,
                    ),
                    y_bounds,
                    cutoff: astar_cutoff,
                };
                let Some((cost, base, cells)) = grid.astar(&search, scratch) else {
                    continue;
                };
                let mut points = vec![source.point, source.stub];
                points.extend(cells.iter().map(|cell| grid.point(*cell)));
                points.push(target.stub);
                points.push(target.point);
                let points = simplify(points);
                if points.len() < 2 {
                    continue;
                }
                let (from, to) = Context::endpoint_sides(&points);
                if context.is_invalid(index, &points, from, to) {
                    continue;
                }
                if exhaustive {
                    let routed = Routed {
                        cells: grid.cells_of(&points),
                        points,
                        ..Default::default()
                    };
                    let score = context.score(grid, index, &routed);
                    let rank = score.total;
                    if best.as_ref().is_none_or(|(old, _, _)| rank < *old) {
                        best = Some((rank, routed, Some(score)));
                    }
                } else {
                    let label_miss = context.label_miss(index, &points);
                    let rank = cost + side_pen + if label_miss { LABEL_MISS } else { 0.0 };
                    if best.as_ref().is_none_or(|(old, _, _)| rank < *old) {
                        let routed = Routed {
                            cells: grid.cells_of(&points),
                            points,
                            ..Default::default()
                        };
                        best = Some((rank, routed, None));
                    }
                    // 首选组合无实际冲突（仅贴近/微绕）即收口，避免无谓的换侧搜索。
                    if choice == 0 && cost - base < SOFT && !label_miss {
                        break;
                    }
                }
            }
            if best.is_some() || scratch.budget_exhausted() {
                break;
            }
        }
    }
    if let Some((_, routed, score)) = best {
        return (routed, score);
    }
    // 网格完全不可达（极窄画布或总预算耗尽）：直角折线回退，坐标随后夹紧到画布内。
    let (source, target) = ports[index][0];
    let points = fallback_polyline(source, target);
    (
        Routed {
            cells: grid.cells_of(&points),
            points,
            penalty: HARD,

            seeded: false,
        },
        None,
    )
}

fn fallback_polyline(source: Port, target: Port) -> Vec<Point> {
    let elbow = if source.side.vertical() {
        Point {
            x: source.stub.x,
            y: target.stub.y,
        }
    } else {
        Point {
            x: target.stub.x,
            y: source.stub.y,
        }
    };
    simplify(vec![
        source.point,
        source.stub,
        elbow,
        target.stub,
        target.point,
    ])
}

/// 当原始网格规模在 `lanes == 0` 下仍超出 `MAX_CELLS` 时，跳过网格分配并直接退回 O(1) 直角折线。
fn route_fallback_without_grid(
    request: &GeometricRequest<'_>,
    ports: &[Vec<(Port, Port)>],
    width: f64,
    height: f64,
) -> GeometricRoutes {
    let pad = request.label_pads.first().copied().unwrap_or(6.0);
    let mut paths = Vec::with_capacity(request.edges.len());
    let mut labels = Vec::with_capacity(request.edges.len());
    for (index, edge) in request.edges.iter().enumerate() {
        let raw = if let Some(seed) = &edge.seed {
            simplify(seed.clone())
        } else if let Some(&(source, target)) = ports[index].first() {
            fallback_polyline(source, target)
        } else {
            let from = center(request.nodes[edge.from].rect);
            let to = center(request.nodes[edge.to].rect);
            simplify(vec![from, Point { x: from.x, y: to.y }, to])
        };
        let path = clamp_points(raw, width, height);
        let label = edge.label.and_then(|(w, h)| {
            edge.seed_label.or_else(|| {
                let best_seg = path.windows(2).max_by(|a, b| {
                    let la = (a[0].x - a[1].x).hypot(a[0].y - a[1].y);
                    let lb = (b[0].x - b[1].x).hypot(b[0].y - b[1].y);
                    la.total_cmp(&lb)
                })?;
                let rect_w = (w + pad * 2.0).max(1.0).min((width - 2.0).max(1.0));
                let rect_h = h.max(1.0).min((height - 2.0).max(1.0));
                let mid_x = (best_seg[0].x + best_seg[1].x) * 0.5;
                let mid_y = (best_seg[0].y + best_seg[1].y) * 0.5;
                Some(Rect {
                    x: (mid_x - rect_w * 0.5).clamp(1.0, (width - rect_w - 1.0).max(1.0)),
                    y: (mid_y - rect_h * 0.5).clamp(1.0, (height - rect_h - 1.0).max(1.0)),
                    width: rect_w,
                    height: rect_h,
                })
            })
        });
        paths.push(path);
        labels.push(label);
    }
    GeometricRoutes { paths, labels }
}

fn clamp_points(mut points: Vec<Point>, width: f64, height: f64) -> Vec<Point> {
    for point in &mut points {
        point.x = point.x.clamp(1.0, (width - 1.0).max(1.0));
        point.y = point.y.clamp(1.0, (height - 1.0).max(1.0));
    }
    points
}

fn place_labels(
    request: &GeometricRequest<'_>,
    paths: &[Vec<Point>],
    reserved: &[Option<Rect>],
    obstacles: &[Rect],
    cards: &[Rect],
    markers: &[Rect],
) -> Vec<Option<Rect>> {
    let mut all_paths = paths.to_vec();
    all_paths.extend(request.existing_paths.iter().cloned());
    let mut placed_entries: Vec<(Option<usize>, Rect)> = request
        .existing_labels
        .iter()
        .copied()
        .map(|rect| (None, rect))
        .collect();
    let mut labels = vec![None; paths.len()];
    let mut order: Vec<usize> = (0..paths.len())
        .filter(|i| request.edges[*i].label.is_some() && paths[*i].len() >= 2)
        .collect();
    // 短边先放：其可用直线段最少。
    order.sort_by(|a, b| {
        let length = |i: usize| {
            paths[i]
                .windows(2)
                .map(|p| (p[1].x - p[0].x).abs() + (p[1].y - p[0].y).abs())
                .sum::<f64>()
        };
        length(*a).total_cmp(&length(*b)).then(a.cmp(b))
    });
    // 两遍放置：先锁定全部仍清晰的预绑/预留标签位，避免失效的短边抢占另一条边的预留通道。
    let mut remaining = Vec::new();
    for index in order {
        let placed: Vec<Rect> = placed_entries.iter().map(|(_, rect)| *rect).collect();
        let kept = reserved[index].filter(|rect| {
            label_still_clear(
                *rect,
                index,
                &all_paths,
                obstacles,
                cards,
                &placed,
                markers,
                request.canvas.0,
            )
        });
        if let Some(rect) = kept {
            placed_entries.push((Some(index), rect));
            labels[index] = Some(rect);
        } else {
            remaining.push(index);
        }
    }
    for index in remaining {
        let Some(size) = request.edges[index].label else {
            continue;
        };
        let placed: Vec<Rect> = placed_entries.iter().map(|(_, rect)| *rect).collect();
        let query = LabelQuery {
            index,
            size,
            pads: request.label_pads,
            paths: &all_paths,
            nodes: obstacles,
            cards,
            labels: &placed,
            markers,
            canvas: request.canvas,
            center_vertical: request.center_vertical,
        };
        if let Some(rect) = place_label_clean(&query) {
            placed_entries.push((Some(index), rect));
            labels[index] = Some(rect);
            continue;
        }
        // 单步挪让：若仅因某条已放置标签挡住本边唯一清晰位置，且该标签有另一处无碰撞位，则交换安放。
        let mut swapped = false;
        for pos in 0..placed_entries.len() {
            let Some(other) = placed_entries[pos].0 else {
                continue;
            };
            if request.edges[other].seed_label.is_some()
                && request.edges[other].seed_label == reserved[other]
            {
                continue;
            }
            let Some(other_size) = request.edges[other].label else {
                continue;
            };
            let without: Vec<Rect> = placed_entries
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != pos)
                .map(|(_, (_, rect))| *rect)
                .collect();
            let Some(mine) = place_label_clean(&LabelQuery {
                index,
                size,
                pads: request.label_pads,
                paths: &all_paths,
                nodes: obstacles,
                cards,
                labels: &without,
                markers,
                canvas: request.canvas,
                center_vertical: request.center_vertical,
            }) else {
                continue;
            };
            let mut with_mine = without;
            with_mine.push(mine);
            if let Some(moved) = place_label_clean(&LabelQuery {
                index: other,
                size: other_size,
                pads: request.label_pads,
                paths: &all_paths,
                nodes: obstacles,
                cards,
                labels: &with_mine,
                markers,
                canvas: request.canvas,
                center_vertical: request.center_vertical,
            }) {
                placed_entries[pos].1 = moved;
                labels[other] = Some(moved);
                placed_entries.push((Some(index), mine));
                labels[index] = Some(mine);
                swapped = true;
                break;
            }
        }
        if !swapped {
            let rect = place_label_relaxed(&query);
            placed_entries.push((Some(index), rect));
            labels[index] = Some(rect);
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    #[test]
    fn complete_score_counts_stubs_detours_and_hard_constraints() {
        let node = |x, y| RouteNode {
            rect: Rect {
                x,
                y,
                width: 20.,
                height: 20.,
            },
            shape: Shape::Rectangle,
            container: false,
            header: 0.,
        };
        let nodes = [node(10., 90.), node(210., 90.), node(110., 130.)];
        let edges = [RouteEdge::simple(
            0,
            1,
            PortRule::Fixed(PortSide::Right),
            PortRule::Fixed(PortSide::Left),
            None,
        )];
        let foreign = [vec![point(35., 80.), point(35., 105.)]];
        let request = GeometricRequest {
            canvas: (250., 230.),
            nodes: &nodes,
            soft: &[],
            existing_paths: &foreign,
            existing_labels: &[],
            edges: &edges,
            port_gap: 12.,
            label_pads: &[],
            extra_ys: &[60., 70., 140., 190.],
            center_vertical: false,
        };
        let metrics = Metrics {
            margin: 6.,
            stub: 10.,
            gap: 10.,
            lane: 7.,
        };
        let ports = plan_ports(
            &request,
            &[side_candidates(&nodes, &edges[0])],
            metrics,
            0.0,
        );
        let ctx = Context {
            request: &request,
            ports: &ports,
            label_obstacles: &[],
            cards: &[],
            include_endpoint_rects: true,
        };
        let mut grid = Grid::new(&request, &ports, metrics, true).expect("small test grid");
        let path = |grid: &Grid, points: Vec<Point>| Routed {
            cells: grid.cells_of(&points),
            points,
            ..Default::default()
        };
        let a = point(30., 100.);
        let b = point(210., 100.);
        let old = path(&grid, vec![a, b]);
        let clear = ctx.score(&grid, 0, &old);
        let occupied = grid.cells_of(&foreign[0]);
        grid.occupy(&occupied, Owner::FOREIGN_ID, true);
        let crossing = ctx.score(&grid, 0, &old);
        assert_eq!(crossing.total - clear.total, super::super::grid::CROSS);
        assert!(!crossing.improves(clear));
        let candidate = Routed {
            seeded: true,
            penalty: 123.,
            ..old.clone()
        };
        assert_eq!(ctx.score(&grid, 0, &candidate), crossing);
        assert!(!ctx.score(&grid, 0, &candidate).improves(crossing));

        let bypass = |y| {
            ctx.score(
                &grid,
                0,
                &path(
                    &grid,
                    vec![
                        a,
                        point(50., 100.),
                        point(50., y),
                        point(190., y),
                        point(190., 100.),
                        b,
                    ],
                ),
            )
        };
        let short = bypass(70.);
        let long = bypass(190.);
        assert!(!short.invalid && !long.invalid);
        assert!(long.total > short.total && !long.improves(short));
        let through = bypass(140.);
        assert!(through.invalid && through.total < long.total && !through.improves(long));
        let wrong = ctx.score(
            &grid,
            0,
            &path(
                &grid,
                vec![a, point(30., 70.), point(190., 70.), point(190., 100.), b],
            ),
        );
        assert!(wrong.invalid && wrong.total < long.total && !wrong.improves(long));
    }

    #[test]
    fn blocked_seed_is_rerouted_but_clear_seed_is_stable() {
        let nodes = [10., 110., 210.].map(|x| RouteNode {
            rect: Rect {
                x,
                y: 90.,
                width: 20.,
                height: 20.,
            },
            shape: Shape::Rectangle,
            container: false,
            header: 0.,
        });
        let route = |seed| {
            let mut edge = RouteEdge::simple(
                0,
                2,
                PortRule::Fixed(PortSide::Right),
                PortRule::Fixed(PortSide::Left),
                None,
            );
            edge.seed = Some(seed);
            route_geometric(&GeometricRequest {
                canvas: (250., 200.),
                nodes: &nodes,
                soft: &[],
                existing_paths: &[],
                existing_labels: &[],
                edges: &[edge],
                port_gap: 12.,
                label_pads: &[],
                extra_ys: &[],
                center_vertical: false,
            })
            .paths
            .remove(0)
        };
        let a = point(30., 100.);
        let b = point(210., 100.);
        let clear = vec![
            a,
            point(50., 100.),
            point(50., 50.),
            point(190., 50.),
            point(190., 100.),
            b,
        ];
        assert_eq!(route(clear.clone()), clear);
        let changed = route(vec![a, b]);
        assert!(changed.len() > 2);
        assert!(
            changed
                .windows(2)
                .all(|p| !crate::geometry::segment_intersects(p[0], p[1], nodes[1].rect))
        );
    }

    #[test]
    fn oversized_grid_and_exhausted_pop_budget_fall_back_to_polylines() {
        // 构造 260 个对角错位节点，使原始网格坐标线超过 MAX_CELLS（lanes == 0 仍超限）。
        let n = 260usize;
        let nodes: Vec<RouteNode> = (0..n)
            .map(|i| RouteNode {
                rect: Rect {
                    x: 20.0 + i as f64 * 17.0,
                    y: 20.0 + i as f64 * 13.0,
                    width: 12.0,
                    height: 10.0,
                },
                shape: Shape::Rectangle,
                container: false,
                header: 0.0,
            })
            .collect();
        let edges: Vec<RouteEdge> = (0..n - 1)
            .map(|i| {
                RouteEdge::simple(
                    i,
                    i + 1,
                    PortRule::Auto,
                    PortRule::Auto,
                    (i % 10 == 0).then_some((24.0, 14.0)),
                )
            })
            .collect();
        let request = GeometricRequest {
            canvas: (5_000.0, 4_000.0),
            nodes: &nodes,
            soft: &[],
            existing_paths: &[],
            existing_labels: &[],
            edges: &edges,
            port_gap: 8.0,
            label_pads: &[6.0],
            extra_ys: &[],
            center_vertical: false,
        };
        let metrics = Metrics {
            margin: 6.0,
            stub: 10.0,
            gap: 10.0,
            lane: 7.0,
        };
        let candidates: Vec<_> = edges
            .iter()
            .map(|edge| side_candidates(&nodes, edge))
            .collect();
        let ports = plan_ports(&request, &candidates, metrics, 0.0);
        assert!(
            Grid::new(&request, &ports, metrics, true).is_none(),
            "oversized raw grid must refuse allocation and return None"
        );
        let fallback = route_geometric(&request);
        assert_eq!(fallback.paths.len(), edges.len());
        assert!(fallback.paths.iter().all(|p| p.len() >= 2));

        // 零预算下跨边总 A* 弹出上限立即触发并安全回退直角折线。
        let small_nodes = [10.0, 110.0, 210.0].map(|x| RouteNode {
            rect: Rect {
                x,
                y: 90.0,
                width: 20.0,
                height: 20.0,
            },
            shape: Shape::Rectangle,
            container: false,
            header: 0.0,
        });
        let small_edges = [RouteEdge::simple(
            0,
            2,
            PortRule::Fixed(PortSide::Right),
            PortRule::Fixed(PortSide::Left),
            None,
        )];
        let budgeted = route_with_clearance_and_budget(
            &GeometricRequest {
                canvas: (250.0, 200.0),
                nodes: &small_nodes,
                soft: &[],
                existing_paths: &[],
                existing_labels: &[],
                edges: &small_edges,
                port_gap: 12.0,
                label_pads: &[],
                extra_ys: &[],
                center_vertical: false,
            },
            0.0,
            0.0,
            0,
        );
        assert_eq!(budgeted.paths.len(), 1);
        assert!(budgeted.paths[0].len() >= 2);
    }
}
