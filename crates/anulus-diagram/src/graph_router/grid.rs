//! 正交可见网格与有界 A* 搜索核心。
//!
//! 全部 8 类带连线 Mermaid 图型共用同一套网格建模与搜索器：
//! - 卡片硬障碍与近框软净空；
//! - 容器按位图标记，仅对两端点的祖先容器开放；
//! - 标题栏等软障碍与路由期预留标签区；
//! - 精确段占用表，同时支持独占通道与流程图无标签同源/同汇共干线；
//! - 复用代次缓冲的有界 A*（转折、软障碍、交叉、叠线、过近平行、跨带越界与绕远惩罚）。

use super::engine::{GeometricRequest, Metrics, Port, PortSide};
use crate::geometry::segment_intersects;
use crate::{Point, Rect};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

pub(super) const TURN: f64 = 24.0;
pub(super) const SOFT: f64 = 300.0;
pub(super) const CROSS: f64 = 4_000.0;
pub(super) const OVERLAP: f64 = 40_000.0;
pub(super) const CLOSE: f64 = 8_000.0;
pub(super) const CLOSE_GAP: f64 = 4.0;
pub(super) const LABEL_ZONE: f64 = 650.0;
pub(super) const HARD: f64 = 400_000.0;
pub(super) const EXCURSION: f64 = 200_000.0;
/// 节点外包络越界代价（强于单次交叉，弱于硬叠线，防止前向边翻越源顶或绕出目标底缘）。
pub(super) const ENVELOPE_EXCURSION: f64 = 6_000.0;
/// 贴着卡片边框（小于走廊净空）平行走线的每像素代价，避免连线贴卡像外框。
const NEAR: f64 = 1.5;
/// 走出两端短段包围盒（外扩 `DETOUR_SLACK`）的每像素额外代价，抑制绕画布空绕。
pub(super) const DETOUR: f64 = 8.0;
pub(super) const DETOUR_SLACK: f64 = 64.0;
/// 单次 A* 的最大出堆次数；超出视为无路，交由外层回退。
const MAX_POPS: usize = 250_000;
/// 网格单元上限；超过时减少每段空隙内插入的平行泳道数。
const MAX_CELLS: usize = 60_000;

/// 一条已登记边在占用表中的身份。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Owner {
    pub edge: u32,
    pub from: usize,
    pub to: usize,
    /// 允许无标签同源扇出/同目的汇合共享干线（平行重复边仍禁止共享）。
    pub trunk: bool,
}

impl Owner {
    pub const FOREIGN_ID: u32 = u32::MAX;

    pub fn compatible(self, other: Self) -> bool {
        if self.edge == other.edge {
            return true;
        }
        if !self.trunk || !other.trunk {
            return false;
        }
        let same_from = self.from == other.from;
        let same_to = self.to == other.to;
        same_from ^ same_to
    }
}

/// 单个网格段的占用边列表；空段零堆分配，支持 O(1) 精确增删与共干线兼容判断。
#[derive(Clone, Default)]
struct Usage {
    edges: Vec<u32>,
}

impl Usage {
    fn add(&mut self, edge: u32) {
        self.edges.push(edge);
    }

    fn remove(&mut self, edge: u32) {
        if let Some(pos) = self.edges.iter().position(|&id| id == edge) {
            self.edges.swap_remove(pos);
        }
    }

    fn conflicts(&self, me: Owner, owners: &[Owner]) -> bool {
        self.edges.iter().any(|&id| {
            if id == Owner::FOREIGN_ID {
                true
            } else {
                !owners[id as usize].compatible(me)
            }
        })
    }

    /// 检查本段是否存在与 `me` 兼容的另一条边（不含自身）。
    fn has_compatible_other(&self, me: Owner, owners: &[Owner]) -> bool {
        self.edges.iter().any(|&id| {
            id != Owner::FOREIGN_ID && id != me.edge && owners[id as usize].compatible(me)
        })
    }
}

/// 一次 A* 搜索的起止条件与约束。
#[derive(Clone, Copy)]
pub(super) struct Search {
    pub start: usize,
    pub start_axis: u8,
    pub start_back: Option<usize>,
    pub goal: usize,
    pub goal_axis: u8,
    pub goal_back: Option<usize>,
    pub exempt: u64,
    pub owner: Owner,
    pub allow_hard: bool,
    pub detour_box: Rect,
    /// `(top, bottom, penalty)`：越出 `[top, bottom]` 时施加 `penalty`。
    pub y_bounds: Option<(f64, f64, f64)>,
}

/// A* 复用缓冲：以代次标记代替逐次清零。
#[derive(Default)]
pub(super) struct Scratch {
    stamp: Vec<u32>,
    generation: u32,
    dist: Vec<f64>,
    base: Vec<f64>,
    prev: Vec<usize>,
}

impl Scratch {
    fn reset(&mut self, size: usize) {
        if self.stamp.len() != size {
            self.stamp = vec![0; size];
            self.dist = vec![0.0; size];
            self.base = vec![0.0; size];
            self.prev = vec![usize::MAX; size];
            self.generation = 0;
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.stamp.fill(0);
            self.generation = 1;
        }
    }

    fn dist(&self, state: usize) -> f64 {
        if self.stamp[state] == self.generation {
            self.dist[state]
        } else {
            f64::INFINITY
        }
    }

    fn set(&mut self, state: usize, dist: f64, base: f64, prev: usize) {
        self.stamp[state] = self.generation;
        self.dist[state] = dist;
        self.base[state] = base;
        self.prev[state] = prev;
    }
}

pub(super) struct Grid {
    xs: Vec<f64>,
    ys: Vec<f64>,
    nx: usize,
    ny: usize,
    /// 水平段 (x, y)->(x+1, y) 与竖直段 (x, y)->(x, y+1) 的硬障碍（卡片）。
    h_card: Vec<bool>,
    v_card: Vec<bool>,
    /// 容器覆盖位图（前 64 个容器）。
    h_box: Vec<u64>,
    v_box: Vec<u64>,
    h_soft: Vec<u16>,
    v_soft: Vec<u16>,
    /// 距卡片边框不足走廊净空的网格段。
    h_near: Vec<bool>,
    v_near: Vec<bool>,
    /// 已预留标签位覆盖的网格段计数。
    h_label: Vec<i32>,
    v_label: Vec<i32>,
    h_use: Vec<Usage>,
    v_use: Vec<Usage>,
    owners: Vec<Owner>,
    pub containers: Vec<usize>,
}

impl Grid {
    pub fn new(
        request: &GeometricRequest<'_>,
        ports: &[Vec<(Port, Port)>],
        metrics: Metrics,
    ) -> Self {
        let (width, height) = request.canvas;
        let lo_x = metrics.margin.min(width / 2.0);
        let hi_x = (width - metrics.margin).max(width / 2.0);
        let lo_y = metrics.margin.min(height / 2.0);
        let hi_y = (height - metrics.margin).max(height / 2.0);
        let mut xs = vec![lo_x, hi_x];
        let mut ys = vec![lo_y, hi_y];
        let push = |values: &mut Vec<f64>, value: f64, lo: f64, hi: f64| {
            if value.is_finite() {
                values.push(value.clamp(lo, hi));
            }
        };
        for &y in request.extra_ys {
            push(&mut ys, y, lo_y, hi_y);
        }
        for node in request.nodes {
            let r = node.rect;
            push(&mut xs, r.x - metrics.gap, lo_x, hi_x);
            push(&mut xs, r.x + r.width + metrics.gap, lo_x, hi_x);
            push(&mut ys, r.y - metrics.gap, lo_y, hi_y);
            push(&mut ys, r.y + r.height + metrics.gap, lo_y, hi_y);
            if !node.container {
                push(&mut xs, r.x + r.width / 2.0, lo_x, hi_x);
                push(&mut ys, r.y + r.height / 2.0, lo_y, hi_y);
            }
        }
        // 卡片内部的文字已被卡片硬障碍覆盖，只有卡片外的标题等文字才需要独立网格线。
        let cards: Vec<Rect> = request
            .nodes
            .iter()
            .filter(|node| !node.container)
            .map(|node| node.rect)
            .collect();
        let soft: Vec<Rect> = request
            .soft
            .iter()
            .copied()
            .filter(|rect| !cards.iter().any(|card| contains(*card, *rect)))
            .collect();
        let soft_pad = if width < 220.0 { 3.0 } else { 5.0 };
        for r in &soft {
            push(&mut xs, r.x - soft_pad, lo_x, hi_x);
            push(&mut xs, r.x + r.width + soft_pad, lo_x, hi_x);
            push(&mut ys, r.y - soft_pad, lo_y, hi_y);
            push(&mut ys, r.y + r.height + soft_pad, lo_y, hi_y);
        }
        for list in ports {
            for (a, b) in list {
                for port in [a, b] {
                    push(&mut xs, port.stub.x, lo_x, hi_x);
                    push(&mut ys, port.stub.y, lo_y, hi_y);
                    // 端口点也落在网格线上，端点短段才能登记占用、参与叠线判定。
                    push(&mut xs, port.point.x, lo_x, hi_x);
                    push(&mut ys, port.point.y, lo_y, hi_y);
                }
            }
        }
        for path in request.existing_paths {
            for point in path {
                push(&mut xs, point.x, lo_x, hi_x);
                push(&mut ys, point.y, lo_y, hi_y);
            }
        }
        for edge in request.edges {
            if let Some(seed) = &edge.seed {
                for point in seed {
                    push(&mut xs, point.x, lo_x, hi_x);
                    push(&mut ys, point.y, lo_y, hi_y);
                }
            }
        }
        sort_dedup(&mut xs);
        sort_dedup(&mut ys);
        // 走廊泳道：按边数在走廊内均分平行通道，让并行/多汇边各走独立线。
        let mut lanes = request.edges.len().clamp(1, 3);
        let (xs, ys) = loop {
            let gx = with_lanes(&xs, lanes, metrics.lane);
            let gy = with_lanes(&ys, lanes, metrics.lane);
            if gx.len() * gy.len() <= MAX_CELLS || lanes == 0 {
                break (gx, gy);
            }
            lanes -= 1;
        };
        let nx = xs.len();
        let ny = ys.len();
        let count = nx * ny;
        let owners = request
            .edges
            .iter()
            .enumerate()
            .map(|(index, edge)| Owner {
                edge: index as u32,
                from: edge.from,
                to: edge.to,
                trunk: edge.allow_trunk && edge.label.is_none(),
            })
            .collect();
        let mut grid = Self {
            h_card: vec![false; count],
            v_card: vec![false; count],
            h_box: vec![0; count],
            v_box: vec![0; count],
            h_soft: vec![0; count],
            v_soft: vec![0; count],
            h_near: vec![false; count],
            v_near: vec![false; count],
            h_label: vec![0; count],
            v_label: vec![0; count],
            h_use: vec![Usage::default(); count],
            v_use: vec![Usage::default(); count],
            owners,
            containers: Vec::new(),
            xs,
            ys,
            nx,
            ny,
        };
        for (index, node) in request.nodes.iter().enumerate() {
            if node.container {
                let bit = grid.containers.len();
                grid.containers.push(index);
                if bit < 64 {
                    grid.mark(node.rect, 0.0, |grid, i, horizontal| {
                        if horizontal {
                            grid.h_box[i] |= 1 << bit;
                        } else {
                            grid.v_box[i] |= 1 << bit;
                        }
                    });
                }
            } else {
                grid.mark(node.rect, 2.0, |grid, i, horizontal| {
                    if horizontal {
                        grid.h_card[i] = true;
                    } else {
                        grid.v_card[i] = true;
                    }
                });
                grid.mark(node.rect, metrics.gap - 0.5, |grid, i, horizontal| {
                    if horizontal {
                        grid.h_near[i] = true;
                    } else {
                        grid.v_near[i] = true;
                    }
                });
            }
        }
        for rect in &soft {
            grid.mark(*rect, 0.0, |grid, i, horizontal| {
                if horizontal {
                    grid.h_soft[i] = grid.h_soft[i].saturating_add(1);
                } else {
                    grid.v_soft[i] = grid.v_soft[i].saturating_add(1);
                }
            });
        }
        grid
    }

    pub fn owner(&self, index: usize) -> Owner {
        self.owners[index]
    }

    /// 标记与矩形（外扩 `inflate`）内部相交的网格段。
    fn mark(&mut self, rect: Rect, inflate: f64, mut apply: impl FnMut(&mut Self, usize, bool)) {
        let r = Rect {
            x: rect.x - inflate,
            y: rect.y - inflate,
            width: rect.width + inflate * 2.0,
            height: rect.height + inflate * 2.0,
        };
        let x0 = self.xs.partition_point(|x| *x < r.x).saturating_sub(1);
        let x1 = self
            .xs
            .partition_point(|x| *x <= r.x + r.width)
            .min(self.nx - 1);
        let y0 = self.ys.partition_point(|y| *y < r.y).saturating_sub(1);
        let y1 = self
            .ys
            .partition_point(|y| *y <= r.y + r.height)
            .min(self.ny - 1);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let i = y * self.nx + x;
                if x + 1 < self.nx {
                    let (a, b) = (
                        Point {
                            x: self.xs[x],
                            y: self.ys[y],
                        },
                        Point {
                            x: self.xs[x + 1],
                            y: self.ys[y],
                        },
                    );
                    if segment_intersects(a, b, r) {
                        apply(self, i, true);
                    }
                }
                if y + 1 < self.ny {
                    let (a, b) = (
                        Point {
                            x: self.xs[x],
                            y: self.ys[y],
                        },
                        Point {
                            x: self.xs[x],
                            y: self.ys[y + 1],
                        },
                    );
                    if segment_intersects(a, b, r) {
                        apply(self, i, false);
                    }
                }
            }
        }
    }

    pub fn locate(&self, point: Point) -> usize {
        let find = |values: &[f64], value: f64| {
            let pos = values.partition_point(|v| *v < value);
            if pos == 0 {
                0
            } else if pos >= values.len() {
                values.len() - 1
            } else if (values[pos] - value).abs() < (value - values[pos - 1]).abs() {
                pos
            } else {
                pos - 1
            }
        };
        find(&self.ys, point.y) * self.nx + find(&self.xs, point.x)
    }

    pub fn point(&self, index: usize) -> Point {
        Point {
            x: self.xs[index % self.nx],
            y: self.ys[index / self.nx],
        }
    }

    /// 折线顶点序列（可不相邻，须同轴）展开为逐格步进。
    fn steps(&self, cells: &[usize]) -> Vec<(usize, usize)> {
        let mut steps = Vec::new();
        for pair in cells.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a == b {
                continue;
            }
            let step = if a / self.nx == b / self.nx {
                1
            } else if a % self.nx == b % self.nx {
                self.nx
            } else {
                continue;
            };
            let mut u = a;
            while u != b {
                let v = if b > a { u + step } else { u - step };
                steps.push((u, v));
                u = v;
            }
        }
        steps
    }

    pub fn cells_of(&self, path: &[Point]) -> Vec<usize> {
        path.iter().map(|point| self.locate(*point)).collect()
    }

    /// 登记（`add = true`）或撤销（`add = false`）一条折线经过的网格段。
    pub fn occupy(&mut self, cells: &[usize], edge: u32, add: bool) {
        for (u, v) in self.steps(cells) {
            let segment = u.min(v);
            let usage = if v.abs_diff(u) == 1 {
                &mut self.h_use[segment]
            } else {
                &mut self.v_use[segment]
            };
            if add {
                usage.add(edge);
            } else {
                usage.remove(edge);
            }
        }
    }

    /// 已登记占用下，一条折线承受的交叉/叠线/软障碍/标签区代价（与 A* 计价一致）。
    pub fn path_penalty(
        &self,
        cells: &[usize],
        owner: Owner,
        y_bounds: Option<(f64, f64, f64)>,
    ) -> f64 {
        let start = cells.first().copied();
        let goal = cells.last().copied();
        let mut penalty = 0.0;
        let steps = self.steps(cells);
        for (idx, &(u, v)) in steps.iter().enumerate() {
            let segment = u.min(v);
            let horizontal = v.abs_diff(u) == 1;
            let (usage, soft) = if horizontal {
                (&self.h_use[segment], self.h_soft[segment])
            } else {
                (&self.v_use[segment], self.v_soft[segment])
            };
            penalty += f64::from(soft) * SOFT
                + self.near_cost(segment, horizontal)
                + self.label_cost(segment, horizontal)
                + excursion(self.point(u), self.point(v), y_bounds);
            if usage.conflicts(owner, &self.owners) {
                penalty += OVERLAP;
            } else if self.crowded(segment, horizontal, owner) {
                penalty += CLOSE;
            }
            let straight = steps
                .get(idx + 1)
                .is_some_and(|&(nu, nv)| (nv.abs_diff(nu) == 1) == horizontal);
            if Some(v) != start && Some(v) != goal && self.crossed(v, horizontal, owner, straight) {
                penalty += CROSS;
            }
        }
        penalty
    }

    /// 端点短段所在网格顶点朝向节点一侧的相邻顶点。
    pub fn toward(&self, cell: usize, side: PortSide) -> Option<usize> {
        let (x, y) = (cell % self.nx, cell / self.nx);
        match side {
            PortSide::Bottom => (y > 0).then(|| cell - self.nx),
            PortSide::Top => (y + 1 < self.ny).then(|| cell + self.nx),
            PortSide::Right => (x > 0).then(|| cell - 1),
            PortSide::Left => (x + 1 < self.nx).then(|| cell + 1),
        }
    }

    pub fn mark_label(&mut self, rect: Rect, delta: i32) {
        self.mark(rect, 2.0, |grid, i, horizontal| {
            if horizontal {
                grid.h_label[i] += delta;
            } else {
                grid.v_label[i] += delta;
            }
        });
    }

    fn label_cost(&self, segment: usize, horizontal: bool) -> f64 {
        let count = if horizontal {
            self.h_label[segment]
        } else {
            self.v_label[segment]
        };
        f64::from(count.max(0)) * LABEL_ZONE
    }

    fn near_cost(&self, segment: usize, horizontal: bool) -> f64 {
        let near = if horizontal {
            self.h_near[segment]
        } else {
            self.v_near[segment]
        };
        if !near {
            return 0.0;
        }
        let length = if horizontal {
            self.xs[segment % self.nx + 1] - self.xs[segment % self.nx]
        } else {
            self.ys[segment / self.nx + 1] - self.ys[segment / self.nx]
        };
        length * NEAR
    }

    /// 相邻平行网格线距离过近且被不兼容边占用。
    fn crowded(&self, segment: usize, horizontal: bool, owner: Owner) -> bool {
        let (x, y) = (segment % self.nx, segment / self.nx);
        let threshold = CLOSE_GAP - 0.05;
        if horizontal {
            let near = |other: usize| (self.ys[other] - self.ys[y]).abs() < threshold;
            (y > 0 && near(y - 1) && self.h_use[segment - self.nx].conflicts(owner, &self.owners))
                || (y + 1 < self.ny
                    && near(y + 1)
                    && self.h_use[segment + self.nx].conflicts(owner, &self.owners))
        } else {
            let near = |other: usize| (self.xs[other] - self.xs[x]).abs() < threshold;
            (x > 0 && near(x - 1) && self.v_use[segment - 1].conflicts(owner, &self.owners))
                || (x + 1 < self.nx
                    && near(x + 1)
                    && self.v_use[segment + 1].conflicts(owner, &self.owners))
        }
    }

    /// 顶点处是否与垂直方向的已有连线交叉：
    /// - 不兼容边在垂直方向任一侧存在即视为交叉；
    /// - 可共干线的同源/同汇边仅在垂直方向贯穿两侧且本边直穿时视为 X 交叉，允许 T 形分叉。
    fn crossed(&self, vertex: usize, horizontal: bool, owner: Owner, straight: bool) -> bool {
        if horizontal {
            let up = vertex >= self.nx;
            let down = vertex / self.nx + 1 < self.ny;
            let conflict = (up && self.v_use[vertex - self.nx].conflicts(owner, &self.owners))
                || (down && self.v_use[vertex].conflicts(owner, &self.owners));
            if conflict {
                return true;
            }
            straight
                && up
                && down
                && self.v_use[vertex - self.nx].has_compatible_other(owner, &self.owners)
                && self.v_use[vertex].has_compatible_other(owner, &self.owners)
        } else {
            let left = !vertex.is_multiple_of(self.nx);
            let right = vertex % self.nx + 1 < self.nx;
            let conflict = (left && self.h_use[vertex - 1].conflicts(owner, &self.owners))
                || (right && self.h_use[vertex].conflicts(owner, &self.owners));
            if conflict {
                return true;
            }
            straight
                && left
                && right
                && self.h_use[vertex - 1].has_compatible_other(owner, &self.owners)
                && self.h_use[vertex].has_compatible_other(owner, &self.owners)
        }
    }

    fn blocked(&self, segment: usize, horizontal: bool, exempt: u64) -> bool {
        let (card, boxes) = if horizontal {
            (self.h_card[segment], self.h_box[segment])
        } else {
            (self.v_card[segment], self.v_box[segment])
        };
        card || boxes & !exempt != 0
    }

    pub fn astar(&self, search: &Search, scratch: &mut Scratch) -> Option<(f64, f64, Vec<usize>)> {
        let Search {
            start,
            start_axis,
            start_back,
            goal,
            goal_axis,
            goal_back,
            exempt,
            owner,
            allow_hard,
            detour_box,
            y_bounds,
        } = *search;
        #[derive(Clone, Copy)]
        struct Item {
            f: f64,
            g: f64,
            state: usize,
        }
        impl PartialEq for Item {
            fn eq(&self, other: &Self) -> bool {
                self.f.to_bits() == other.f.to_bits() && self.state == other.state
            }
        }
        impl Eq for Item {}
        impl PartialOrd for Item {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for Item {
            fn cmp(&self, other: &Self) -> Ordering {
                other
                    .f
                    .total_cmp(&self.f)
                    .then_with(|| other.state.cmp(&self.state))
            }
        }
        let count = self.nx * self.ny;
        let goal_point = self.point(goal);
        let heuristic = |index: usize| {
            let p = self.point(index);
            (p.x - goal_point.x).abs() + (p.y - goal_point.y).abs()
        };
        scratch.reset(count * 2);
        let mut heap = BinaryHeap::new();
        let first = start * 2 + usize::from(start_axis);
        scratch.set(first, 0.0, 0.0, usize::MAX);
        heap.push(Item {
            f: heuristic(start),
            g: 0.0,
            state: first,
        });
        let mut pops = 0usize;
        let mut found = None;
        while let Some(item) = heap.pop() {
            if item.g > scratch.dist(item.state) + 1e-9 {
                continue;
            }
            pops += 1;
            if pops > MAX_POPS {
                break;
            }
            let index = item.state / 2;
            let axis = (item.state % 2) as u8;
            if index == goal {
                found = Some(item.state);
                break;
            }
            let x = index % self.nx;
            let y = index / self.nx;
            let neighbours = [
                (x > 0, index.wrapping_sub(1), 0u8, index.wrapping_sub(1)),
                (x + 1 < self.nx, index + 1, 0u8, index),
                (
                    y > 0,
                    index.wrapping_sub(self.nx),
                    1u8,
                    index.wrapping_sub(self.nx),
                ),
                (y + 1 < self.ny, index + self.nx, 1u8, index),
            ];
            for (valid, next, next_axis, segment) in neighbours {
                // 非回退模式下，不得从起点退回源节点方向，也不得从目标节点一侧抵达终点短段。
                if !valid
                    || (!allow_hard
                        && ((index == start && Some(next) == start_back)
                            || (next == goal && Some(index) == goal_back)))
                {
                    continue;
                }
                let horizontal = next_axis == 0;
                let hard = self.blocked(segment, horizontal, exempt);
                if hard && !allow_hard {
                    continue;
                }
                let p = self.point(index);
                let q = self.point(next);
                let length = (p.x - q.x).abs() + (p.y - q.y).abs();
                let mut turn = if axis != next_axis { TURN } else { 0.0 };
                if next == goal && next_axis != goal_axis {
                    turn += TURN;
                }
                let (usage, soft) = if horizontal {
                    (&self.h_use[segment], self.h_soft[segment])
                } else {
                    (&self.v_use[segment], self.v_soft[segment])
                };
                let mut penalty = f64::from(soft) * SOFT
                    + self.near_cost(segment, horizontal)
                    + self.label_cost(segment, horizontal)
                    + excursion(p, q, y_bounds);
                if usage.conflicts(owner, &self.owners) {
                    penalty += OVERLAP;
                } else if self.crowded(segment, horizontal, owner) {
                    penalty += CLOSE;
                }
                let straight = axis == next_axis;
                if next != goal && self.crossed(next, horizontal, owner, straight) {
                    penalty += CROSS;
                }
                if hard {
                    penalty += HARD;
                }
                penalty += outside(p, q, detour_box) * DETOUR;
                let g = item.g + length + turn + penalty;
                let state = next * 2 + usize::from(next_axis);
                if g + 1e-9 < scratch.dist(state) {
                    let base = scratch.base[item.state] + length + turn;
                    scratch.set(state, g, base, item.state);
                    heap.push(Item {
                        f: g + heuristic(next),
                        g,
                        state,
                    });
                }
            }
        }
        let last = found?;
        let mut cells = Vec::new();
        let mut state = last;
        loop {
            cells.push(state / 2);
            if state == first || scratch.prev[state] == usize::MAX {
                break;
            }
            state = scratch.prev[state];
        }
        cells.reverse();
        Some((scratch.dist(last), scratch.base[last], cells))
    }
}

pub(super) fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x - 0.5
        && inner.y >= outer.y - 0.5
        && inner.x + inner.width <= outer.x + outer.width + 0.5
        && inner.y + inner.height <= outer.y + outer.height + 0.5
}

fn excursion(p: Point, q: Point, bound: Option<(f64, f64, f64)>) -> f64 {
    let Some((top, bottom, penalty)) = bound else {
        return 0.0;
    };
    if p.y.min(q.y) < top || p.y.max(q.y) > bottom {
        penalty
    } else {
        0.0
    }
}

/// 正交线段落在包围盒外的长度。
pub(super) fn outside(p: Point, q: Point, area: Rect) -> f64 {
    let length = (p.x - q.x).abs() + (p.y - q.y).abs();
    let horizontal = (p.y - q.y).abs() < 0.001;
    let (fixed, lo, hi, a, b) = if horizontal {
        (
            p.y,
            area.y,
            area.y + area.height,
            area.x,
            area.x + area.width,
        )
    } else {
        (
            p.x,
            area.x,
            area.x + area.width,
            area.y,
            area.y + area.height,
        )
    };
    if fixed < lo || fixed > hi {
        return length;
    }
    let (s0, s1) = if horizontal {
        (p.x.min(q.x), p.x.max(q.x))
    } else {
        (p.y.min(q.y), p.y.max(q.y))
    };
    let inside = (s1.min(b) - s0.max(a)).max(0.0);
    (length - inside).max(0.0)
}

fn sort_dedup(values: &mut Vec<f64>) {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| (*a - *b).abs() < 0.5);
}

fn with_lanes(values: &[f64], lanes: usize, spacing: f64) -> Vec<f64> {
    if lanes == 0 {
        return values.to_vec();
    }
    let mut result = values.to_vec();
    for pair in values.windows(2) {
        let gap = pair[1] - pair[0];
        let count = if gap >= spacing * 2.0 {
            let fit = ((gap / spacing).floor() as usize).saturating_sub(1).max(1);
            lanes.min(fit)
        } else if lanes >= 2 && gap >= CLOSE_GAP * 2.0 - 0.1 {
            // 中等窄缝（如 8..14px）插入一条中线，供多汇入边无交叉并行通过。
            1
        } else {
            0
        };
        for k in 1..=count {
            result.push(pair[0] + gap * k as f64 / (count + 1) as f64);
        }
    }
    sort_dedup(&mut result);
    result
}
