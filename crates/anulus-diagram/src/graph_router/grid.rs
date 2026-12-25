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
/// 单图跨全部边的全局 A* 最大累计出堆总预算；超限后剩余边优雅回退 O(1) 折线路由。
pub(super) const TOTAL_MAX_POPS: usize = 2_000_000;
/// 网格单元上限；超过时减少每段空隙内插入的平行泳道数。
/// 带端点符号净空的图型（class/er/architecture/block/C4/requirement）保持 60_000；
/// 流程图与状态图（`clearance == 0.0`）在大网格下收紧至 12_000，并优先保留 1 条泳道。
const MAX_CELLS: usize = 60_000;
const FLOWCHART_MAX_CELLS: usize = 12_000;
const FLOWCHART_SINGLE_LANE_RAW_CELLS: usize = 2_000;

/// 紧凑段占用句柄：0 为空，1..=0x7FFF_FFFE 为单条边 `id = v - 1`，
/// 0x7FFF_FFFF 为单条外部边，高位 0x8000_0000 置位时低 31 位指向 `extra_uses` 多边列表。
const USE_EMPTY: u32 = 0;
const USE_SINGLE_FOREIGN: u32 = 0x7FFF_FFFF;
const USE_MULTI_BIT: u32 = 0x8000_0000;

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

#[inline]
fn encode_single_use(edge: u32) -> u32 {
    if edge == Owner::FOREIGN_ID {
        USE_SINGLE_FOREIGN
    } else {
        edge + 1
    }
}

#[inline]
fn decode_single_use(tag: u32) -> u32 {
    if tag == USE_SINGLE_FOREIGN {
        Owner::FOREIGN_ID
    } else {
        tag - 1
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
    /// 精确分支定界上界：`f >= cutoff` 时提前终止，结果与无剪枝完全等价。
    pub cutoff: f64,
}

#[derive(Clone, Copy)]
struct HeapItem {
    f_bits: u64,
    g_bits: u64,
    state: u32,
    x: u16,
    y: u16,
}

#[inline]
fn heap_less(a: HeapItem, b: HeapItem) -> bool {
    // 全部 f 均为非负有限 f64，IEEE-754 位序与数值序一致；
    // 保持与原 BinaryHeap 完全一致的 `(f, state)` 升序平局裁决，确保既有图型路径零偏移。
    a.f_bits < b.f_bits || (a.f_bits == b.f_bits && a.state < b.state)
}

/// 缓存友好的四叉最小堆（相比标准二叉堆减半树高，提升大规模 A* 吞吐）。
#[derive(Default)]
struct MinHeap4 {
    data: Vec<HeapItem>,
}

impl MinHeap4 {
    #[inline]
    fn clear(&mut self) {
        self.data.clear();
    }

    #[inline]
    fn push(&mut self, item: HeapItem) {
        let mut idx = self.data.len();
        self.data.push(item);
        while idx > 0 {
            let parent = (idx - 1) >> 2;
            if heap_less(item, self.data[parent]) {
                self.data[idx] = self.data[parent];
                idx = parent;
            } else {
                break;
            }
        }
        self.data[idx] = item;
    }

    #[inline]
    fn pop(&mut self) -> Option<HeapItem> {
        let first = *self.data.first()?;
        let last = self.data.pop().unwrap();
        let len = self.data.len();
        if len > 0 {
            let mut idx = 0usize;
            loop {
                let c0 = (idx << 2) + 1;
                if c0 >= len {
                    break;
                }
                let mut best = c0;
                let end = (c0 + 4).min(len);
                for c in (c0 + 1)..end {
                    if heap_less(self.data[c], self.data[best]) {
                        best = c;
                    }
                }
                if heap_less(self.data[best], last) {
                    self.data[idx] = self.data[best];
                    idx = best;
                } else {
                    break;
                }
            }
            self.data[idx] = last;
        }
        Some(first)
    }
}

#[derive(Clone, Copy, Default)]
struct ScratchNode {
    dist: f64,
    base: f64,
    stamp: u32,
    prev: u32,
}

/// A* 复用缓冲：单数组紧致布局，四叉堆，按需惰性计算 0-1 BFS 最小交叉下界。
pub(super) struct Scratch {
    nodes: Vec<ScratchNode>,
    generation: u32,
    heap: MinHeap4,
    min_cross: Vec<u16>,
    q0: Vec<u32>,
    q1: Vec<u32>,
    remaining_pops: usize,
}

impl Default for Scratch {
    fn default() -> Self {
        Self::with_budget(TOTAL_MAX_POPS)
    }
}

impl Scratch {
    pub(super) fn with_budget(budget: usize) -> Self {
        Self {
            nodes: Vec::new(),
            generation: 0,
            heap: MinHeap4::default(),
            min_cross: Vec::new(),
            q0: Vec::new(),
            q1: Vec::new(),
            remaining_pops: budget,
        }
    }

    #[inline]
    pub(super) fn budget_exhausted(&self) -> bool {
        self.remaining_pops == 0
    }

    fn reset(&mut self, size: usize) {
        if self.nodes.len() != size {
            self.nodes = vec![ScratchNode::default(); size];
            self.generation = 0;
        }
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            for node in &mut self.nodes {
                node.stamp = 0;
            }
            self.generation = 1;
        }
        self.heap.clear();
    }

    #[inline]
    fn dist(&self, state: usize) -> f64 {
        let node = self.nodes[state];
        if node.stamp == self.generation {
            node.dist
        } else {
            f64::INFINITY
        }
    }

    #[inline]
    fn set(&mut self, state: usize, dist: f64, base: f64, prev: usize) {
        self.nodes[state] = ScratchNode {
            dist,
            base,
            stamp: self.generation,
            prev: prev as u32,
        };
    }
}

/// 单个网格段的紧致属性（24 字节，单次缓存行读取覆盖硬障/容器/静态代价/标签/占用）。
#[derive(Clone, Copy, Default)]
struct Seg {
    box_mask: u64,
    static_cost: f64,
    use_tag: u32,
    label: i16,
    card: bool,
}

pub(super) struct Grid {
    xs: Vec<f64>,
    ys: Vec<f64>,
    nx: usize,
    ny: usize,
    h_seg: Vec<Seg>,
    v_seg: Vec<Seg>,
    /// 预计算相邻网格线是否小于 `CLOSE_GAP - 0.05`，跳过绝大多数无拥挤检测。
    x_close_prev: Vec<bool>,
    x_close_next: Vec<bool>,
    y_close_prev: Vec<bool>,
    y_close_next: Vec<bool>,
    extra_uses: Vec<Vec<u32>>,
    owners: Vec<Owner>,
    pub containers: Vec<usize>,
}

impl Grid {
    pub fn new(
        request: &GeometricRequest<'_>,
        ports: &[Vec<(Port, Port)>],
        metrics: Metrics,
        compact_lanes: bool,
    ) -> Option<Self> {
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
        // 走廊泳道：按边数在走廊内均分平行通道，让并行/多汇边各走独立线；
        // 流程图与状态图在原始网格已较大时直接收敛为 1 条中线（保底窄缝 8..14px 中线），
        // 避免多带大图在宽大跨度插满 3 条泳道，同时保证带符号图型（compact_lanes == false）零退化。
        let max_cells = if compact_lanes {
            FLOWCHART_MAX_CELLS
        } else {
            MAX_CELLS
        };
        let raw_cells = xs.len().saturating_mul(ys.len());
        if raw_cells > MAX_CELLS {
            return None;
        }
        let compact_large = compact_lanes && raw_cells > FLOWCHART_SINGLE_LANE_RAW_CELLS;
        let mut lanes = if compact_large {
            1
        } else {
            request.edges.len().clamp(1, 3)
        };
        let (xs, ys) = loop {
            let max_gap = if compact_large { 18.0 } else { f64::INFINITY };
            let gx = with_lanes(&xs, lanes, metrics.lane, max_gap);
            let gy = with_lanes(&ys, lanes, metrics.lane, max_gap);
            let cells = gx.len().saturating_mul(gy.len());
            if cells <= max_cells
                || lanes == 0
                || (compact_lanes && lanes == 1 && cells <= MAX_CELLS)
            {
                break (gx, gy);
            }
            lanes -= 1;
        };
        let nx = xs.len();
        let ny = ys.len();
        let count = nx.saturating_mul(ny);
        if count > MAX_CELLS {
            return None;
        }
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
        let threshold = CLOSE_GAP - 0.05;
        let x_close_prev = (0..nx)
            .map(|x| x > 0 && (xs[x] - xs[x - 1]).abs() < threshold)
            .collect();
        let x_close_next = (0..nx)
            .map(|x| x + 1 < nx && (xs[x + 1] - xs[x]).abs() < threshold)
            .collect();
        let y_close_prev = (0..ny)
            .map(|y| y > 0 && (ys[y] - ys[y - 1]).abs() < threshold)
            .collect();
        let y_close_next = (0..ny)
            .map(|y| y + 1 < ny && (ys[y + 1] - ys[y]).abs() < threshold)
            .collect();
        let mut h_soft = vec![0u16; count];
        let mut v_soft = vec![0u16; count];
        let mut h_near = vec![false; count];
        let mut v_near = vec![false; count];
        let mut grid = Self {
            h_seg: vec![Seg::default(); count],
            v_seg: vec![Seg::default(); count],
            x_close_prev,
            x_close_next,
            y_close_prev,
            y_close_next,
            extra_uses: Vec::new(),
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
                            grid.h_seg[i].box_mask |= 1 << bit;
                        } else {
                            grid.v_seg[i].box_mask |= 1 << bit;
                        }
                    });
                }
            } else {
                grid.mark(node.rect, 2.0, |grid, i, horizontal| {
                    if horizontal {
                        grid.h_seg[i].card = true;
                    } else {
                        grid.v_seg[i].card = true;
                    }
                });
                grid.mark(node.rect, metrics.gap - 0.5, |_grid, i, horizontal| {
                    if horizontal {
                        h_near[i] = true;
                    } else {
                        v_near[i] = true;
                    }
                });
            }
        }
        for rect in &soft {
            grid.mark(*rect, 0.0, |_grid, i, horizontal| {
                if horizontal {
                    h_soft[i] = h_soft[i].saturating_add(1);
                } else {
                    v_soft[i] = v_soft[i].saturating_add(1);
                }
            });
        }
        for y in 0..grid.ny {
            let row = y * grid.nx;
            for x in 0..grid.nx {
                let seg = row + x;
                if x + 1 < grid.nx {
                    let near = if h_near[seg] {
                        (grid.xs[x + 1] - grid.xs[x]) * NEAR
                    } else {
                        0.0
                    };
                    grid.h_seg[seg].static_cost = f64::from(h_soft[seg]) * SOFT + near;
                }
                if y + 1 < grid.ny {
                    let near = if v_near[seg] {
                        (grid.ys[y + 1] - grid.ys[y]) * NEAR
                    } else {
                        0.0
                    };
                    grid.v_seg[seg].static_cost = f64::from(v_soft[seg]) * SOFT + near;
                }
            }
        }
        Some(grid)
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

    #[inline]
    fn use_conflicts(&self, tag: u32, me: Owner) -> bool {
        if tag == USE_EMPTY {
            return false;
        }
        if tag & USE_MULTI_BIT == 0 {
            let id = decode_single_use(tag);
            return id == Owner::FOREIGN_ID || !self.owners[id as usize].compatible(me);
        }
        let idx = (tag & !USE_MULTI_BIT) as usize;
        self.extra_uses[idx]
            .iter()
            .any(|&id| id == Owner::FOREIGN_ID || !self.owners[id as usize].compatible(me))
    }

    #[inline]
    fn use_has_compatible_other(&self, tag: u32, me: Owner) -> bool {
        if tag == USE_EMPTY {
            return false;
        }
        if tag & USE_MULTI_BIT == 0 {
            let id = decode_single_use(tag);
            return id != Owner::FOREIGN_ID
                && id != me.edge
                && self.owners[id as usize].compatible(me);
        }
        let idx = (tag & !USE_MULTI_BIT) as usize;
        self.extra_uses[idx].iter().any(|&id| {
            id != Owner::FOREIGN_ID && id != me.edge && self.owners[id as usize].compatible(me)
        })
    }

    /// 登记（`add = true`）或撤销（`add = false`）一条折线经过的网格段。
    pub fn occupy(&mut self, cells: &[usize], edge: u32, add: bool) {
        for (u, v) in self.steps(cells) {
            let segment = u.min(v);
            let slot = if v.abs_diff(u) == 1 {
                &mut self.h_seg[segment].use_tag
            } else {
                &mut self.v_seg[segment].use_tag
            };
            let tag = *slot;
            if add {
                if tag == USE_EMPTY {
                    *slot = encode_single_use(edge);
                } else if tag & USE_MULTI_BIT == 0 {
                    let prev = decode_single_use(tag);
                    let idx = self.extra_uses.len() as u32;
                    self.extra_uses.push(vec![prev, edge]);
                    *slot = USE_MULTI_BIT | idx;
                } else {
                    let idx = (tag & !USE_MULTI_BIT) as usize;
                    self.extra_uses[idx].push(edge);
                }
            } else if tag == USE_EMPTY {
                continue;
            } else if tag & USE_MULTI_BIT == 0 {
                if decode_single_use(tag) == edge {
                    *slot = USE_EMPTY;
                }
            } else {
                let idx = (tag & !USE_MULTI_BIT) as usize;
                let list = &mut self.extra_uses[idx];
                if let Some(pos) = list.iter().position(|&id| id == edge) {
                    list.swap_remove(pos);
                    if list.len() == 1 {
                        *slot = encode_single_use(list.pop().unwrap());
                    } else if list.is_empty() {
                        *slot = USE_EMPTY;
                    }
                }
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
            let seg = if horizontal {
                self.h_seg[segment]
            } else {
                self.v_seg[segment]
            };
            penalty += seg.static_cost
                + f64::from(seg.label.max(0)) * LABEL_ZONE
                + excursion(self.point(u), self.point(v), y_bounds);
            if self.use_conflicts(seg.use_tag, owner) {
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
            let label = if horizontal {
                &mut grid.h_seg[i].label
            } else {
                &mut grid.v_seg[i].label
            };
            *label = label.saturating_add(delta as i16);
        });
    }

    /// 相邻平行网格线距离过近且被不兼容边占用。
    fn crowded(&self, segment: usize, horizontal: bool, owner: Owner) -> bool {
        let (x, y) = (segment % self.nx, segment / self.nx);
        self.crowded_at(segment, x, y, horizontal, owner)
    }

    #[inline]
    fn crowded_at(
        &self,
        segment: usize,
        x: usize,
        y: usize,
        horizontal: bool,
        owner: Owner,
    ) -> bool {
        if horizontal {
            (self.y_close_prev[y]
                && self.use_conflicts(self.h_seg[segment - self.nx].use_tag, owner))
                || (self.y_close_next[y]
                    && self.use_conflicts(self.h_seg[segment + self.nx].use_tag, owner))
        } else {
            (self.x_close_prev[x] && self.use_conflicts(self.v_seg[segment - 1].use_tag, owner))
                || (self.x_close_next[x]
                    && self.use_conflicts(self.v_seg[segment + 1].use_tag, owner))
        }
    }

    /// 顶点处是否与垂直方向的已有连线交叉：
    /// - 不兼容边在垂直方向任一侧存在即视为交叉；
    /// - 可共干线的同源/同汇边仅在垂直方向贯穿两侧且本边直穿时视为 X 交叉，允许 T 形分叉。
    fn crossed(&self, vertex: usize, horizontal: bool, owner: Owner, straight: bool) -> bool {
        self.crossed_at(
            vertex,
            vertex % self.nx,
            vertex / self.nx,
            horizontal,
            owner,
            straight,
        )
    }

    #[inline]
    fn crossed_at(
        &self,
        vertex: usize,
        vx: usize,
        vy: usize,
        horizontal: bool,
        owner: Owner,
        straight: bool,
    ) -> bool {
        if horizontal {
            let up = vy > 0;
            let down = vy + 1 < self.ny;
            let u_tag = if up {
                self.v_seg[vertex - self.nx].use_tag
            } else {
                USE_EMPTY
            };
            let d_tag = if down {
                self.v_seg[vertex].use_tag
            } else {
                USE_EMPTY
            };
            if self.use_conflicts(u_tag, owner) || self.use_conflicts(d_tag, owner) {
                return true;
            }
            straight
                && self.use_has_compatible_other(u_tag, owner)
                && self.use_has_compatible_other(d_tag, owner)
        } else {
            let left = vx > 0;
            let right = vx + 1 < self.nx;
            let l_tag = if left {
                self.h_seg[vertex - 1].use_tag
            } else {
                USE_EMPTY
            };
            let r_tag = if right {
                self.h_seg[vertex].use_tag
            } else {
                USE_EMPTY
            };
            if self.use_conflicts(l_tag, owner) || self.use_conflicts(r_tag, owner) {
                return true;
            }
            straight
                && self.use_has_compatible_other(l_tag, owner)
                && self.use_has_compatible_other(r_tag, owner)
        }
    }

    /// 从 `goal` 反向执行无堆 0-1 BFS，计算每个网格顶点到终点的最小冲突数下界。
    /// 权重 1 仅在 `astar` 必然付出 `>= CROSS`（叠线/垂直交叉/越界）时置位，
    /// 因此 `min_cross[v] * CROSS` 与曼哈顿距离及 `h_detour` 之和严格可采纳且一致。
    #[allow(clippy::too_many_arguments)]
    fn compute_min_cross(
        &self,
        goal: usize,
        exempt: u64,
        owner: Owner,
        y_bounds: Option<(f64, f64, f64)>,
        min_cross: &mut Vec<u16>,
        q0: &mut Vec<u32>,
        q1: &mut Vec<u32>,
    ) {
        let nx = self.nx;
        let ny = self.ny;
        let count = nx * ny;
        min_cross.resize(count, u16::MAX);
        min_cross.fill(u16::MAX);
        q0.clear();
        q1.clear();
        min_cross[goal] = 0;
        q0.push(goal as u32);
        let mut level = 0u16;
        while !q0.is_empty() {
            while let Some(v_u32) = q0.pop() {
                let v = v_u32 as usize;
                if min_cross[v] != level {
                    continue;
                }
                let vx = v % nx;
                let vy = v / nx;
                let pv = Point {
                    x: self.xs[vx],
                    y: self.ys[vy],
                };
                let check_perp = v != goal;
                let perp_for_h = check_perp
                    && ((vy > 0 && self.use_conflicts(self.v_seg[v - nx].use_tag, owner))
                        || (vy + 1 < ny && self.use_conflicts(self.v_seg[v].use_tag, owner)));
                let perp_for_v = check_perp
                    && ((vx > 0 && self.use_conflicts(self.h_seg[v - 1].use_tag, owner))
                        || (vx + 1 < nx && self.use_conflicts(self.h_seg[v].use_tag, owner)));
                let next_level = level.saturating_add(1);
                let dirs = [
                    (
                        vx > 0,
                        v.wrapping_sub(1),
                        vx.wrapping_sub(1),
                        vy,
                        true,
                        v.wrapping_sub(1),
                    ),
                    (vx + 1 < nx, v + 1, vx + 1, vy, true, v),
                    (
                        vy > 0,
                        v.wrapping_sub(nx),
                        vx,
                        vy.wrapping_sub(1),
                        false,
                        v.wrapping_sub(nx),
                    ),
                    (vy + 1 < ny, v + nx, vx, vy + 1, false, v),
                ];
                for (valid, u, ux, uy, horizontal, segment) in dirs {
                    if !valid {
                        continue;
                    }
                    let seg = if horizontal {
                        self.h_seg[segment]
                    } else {
                        self.v_seg[segment]
                    };
                    if seg.card || seg.box_mask & !exempt != 0 {
                        continue;
                    }
                    let pu = Point {
                        x: self.xs[ux],
                        y: self.ys[uy],
                    };
                    let conflict = self.use_conflicts(seg.use_tag, owner)
                        || (if horizontal { perp_for_h } else { perp_for_v })
                        || excursion(pu, pv, y_bounds) > 0.0;
                    let w = u16::from(conflict);
                    let nd = if w == 0 { level } else { next_level };
                    if nd < min_cross[u] {
                        min_cross[u] = nd;
                        if w == 0 {
                            q0.push(u as u32);
                        } else {
                            q1.push(u as u32);
                        }
                    }
                }
            }
            std::mem::swap(q0, q1);
            level = level.saturating_add(1);
        }
    }

    pub fn astar(&self, search: &Search, scratch: &mut Scratch) -> Option<(f64, f64, Vec<usize>)> {
        self.astar_inner(search, scratch, false)
    }

    fn astar_inner(
        &self,
        search: &Search,
        scratch: &mut Scratch,
        use_min_cross: bool,
    ) -> Option<(f64, f64, Vec<usize>)> {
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
            cutoff,
        } = *search;
        let nx = self.nx;
        let ny = self.ny;
        let count = nx * ny;
        if scratch.remaining_pops == 0 {
            return None;
        }
        if use_min_cross {
            self.compute_min_cross(
                goal,
                exempt,
                owner,
                y_bounds,
                &mut scratch.min_cross,
                &mut scratch.q0,
                &mut scratch.q1,
            );
            if scratch.min_cross[start] == u16::MAX {
                return None;
            }
        }
        let goal_point = self.point(goal);
        scratch.reset(count * 2);
        let first = start * 2 + usize::from(start_axis);
        let start_x = start % nx;
        let start_y = start / nx;
        let start_point = Point {
            x: self.xs[start_x],
            y: self.ys[start_y],
        };
        scratch.set(first, 0.0, 0.0, usize::MAX);
        let cross_h0 = if use_min_cross {
            f64::from(scratch.min_cross[start]) * CROSS
        } else {
            0.0
        };
        let h0 =
            (start_point.x - goal_point.x).abs() + (start_point.y - goal_point.y).abs() + cross_h0;
        scratch.heap.push(HeapItem {
            f_bits: h0.to_bits(),
            g_bits: 0.0_f64.to_bits(),
            state: first as u32,
            x: start_x as u16,
            y: start_y as u16,
        });
        let detour_x0 = detour_box.x;
        let detour_y0 = detour_box.y;
        let detour_x1 = detour_box.x + detour_box.width;
        let detour_y1 = detour_box.y + detour_box.height;
        let goal_inside_detour = goal_point.x >= detour_x0
            && goal_point.x <= detour_x1
            && goal_point.y >= detour_y0
            && goal_point.y <= detour_y1;
        let cutoff_bits = cutoff.to_bits();
        let mut pops = 0usize;
        let mut found = None;
        while let Some(item) = scratch.heap.pop() {
            if item.f_bits >= cutoff_bits {
                break;
            }
            let cur_state = item.state as usize;
            let cur_g = f64::from_bits(item.g_bits);
            let cur_node = scratch.nodes[cur_state];
            if cur_node.stamp != scratch.generation || cur_g > cur_node.dist + 1e-9 {
                continue;
            }
            if scratch.remaining_pops == 0 {
                break;
            }
            scratch.remaining_pops -= 1;
            pops += 1;
            // 仅对复杂阻塞长边（> 256 次出堆）按需切换至 0-1 BFS 最小交叉下界重搜，
            // 短边与无冲突边保持零额外开销。
            if !use_min_cross && !allow_hard && count >= 4_000 && pops == 256 {
                return self.astar_inner(search, scratch, true);
            }
            if pops > MAX_POPS {
                break;
            }
            let index = cur_state / 2;
            let axis = (cur_state & 1) as u8;
            if index == goal {
                found = Some(cur_state);
                break;
            }
            let x = item.x as usize;
            let y = item.y as usize;
            let prev_cell = if cur_node.prev == u32::MAX {
                usize::MAX
            } else {
                (cur_node.prev as usize) / 2
            };
            let p = Point {
                x: self.xs[x],
                y: self.ys[y],
            };
            let p_inside =
                p.x >= detour_x0 && p.x <= detour_x1 && p.y >= detour_y0 && p.y <= detour_y1;
            let neighbours = [
                (
                    x > 0,
                    index.wrapping_sub(1),
                    x.wrapping_sub(1),
                    y,
                    0u8,
                    index.wrapping_sub(1),
                    x.wrapping_sub(1),
                    y,
                ),
                (x + 1 < nx, index + 1, x + 1, y, 0u8, index, x, y),
                (
                    y > 0,
                    index.wrapping_sub(nx),
                    x,
                    y.wrapping_sub(1),
                    1u8,
                    index.wrapping_sub(nx),
                    x,
                    y.wrapping_sub(1),
                ),
                (y + 1 < ny, index + nx, x, y + 1, 1u8, index, x, y),
            ];
            for (valid, next, nx_x, nx_y, next_axis, segment, seg_x, seg_y) in neighbours {
                if !valid
                    || next == prev_cell
                    || (!allow_hard
                        && ((index == start && Some(next) == start_back)
                            || (next == goal && Some(index) == goal_back)))
                {
                    continue;
                }
                let horizontal = next_axis == 0;
                let seg = if horizontal {
                    self.h_seg[segment]
                } else {
                    self.v_seg[segment]
                };
                let hard = seg.card || seg.box_mask & !exempt != 0;
                if hard && !allow_hard {
                    continue;
                }
                let q = Point {
                    x: self.xs[nx_x],
                    y: self.ys[nx_y],
                };
                let length = (p.x - q.x).abs() + (p.y - q.y).abs();
                let mut turn = if axis != next_axis { TURN } else { 0.0 };
                if next == goal && next_axis != goal_axis {
                    turn += TURN;
                }
                let dx = (q.x - goal_point.x).abs();
                let dy = (q.y - goal_point.y).abs();
                let q_inside =
                    q.x >= detour_x0 && q.x <= detour_x1 && q.y >= detour_y0 && q.y <= detour_y1;
                let h_detour = if goal_inside_detour && !q_inside {
                    ((detour_x0 - q.x).max(0.0)
                        + (q.x - detour_x1).max(0.0)
                        + (detour_y0 - q.y).max(0.0)
                        + (q.y - detour_y1).max(0.0))
                        * DETOUR
                } else {
                    0.0
                };
                let h_cross = if use_min_cross {
                    let mc = scratch.min_cross[next];
                    if mc == u16::MAX {
                        continue;
                    }
                    f64::from(mc) * CROSS
                } else {
                    0.0
                };
                let h = dx + dy + h_detour + h_cross;
                let base_g = cur_g + length + turn;
                if base_g + h >= cutoff {
                    continue;
                }
                let state = next * 2 + usize::from(next_axis);
                let old_dist = scratch.dist(state);
                if base_g + 1e-9 >= old_dist {
                    continue;
                }
                let mut penalty = seg.static_cost
                    + f64::from(seg.label.max(0)) * LABEL_ZONE
                    + excursion(p, q, y_bounds);
                if self.use_conflicts(seg.use_tag, owner) {
                    penalty += OVERLAP;
                } else if self.crowded_at(segment, seg_x, seg_y, horizontal, owner) {
                    penalty += CLOSE;
                }
                let straight = axis == next_axis;
                if next != goal && self.crossed_at(next, nx_x, nx_y, horizontal, owner, straight) {
                    penalty += CROSS;
                }
                if hard {
                    penalty += HARD;
                }
                if !(p_inside && q_inside) {
                    penalty += outside(p, q, detour_box) * DETOUR;
                }
                let g = base_g + penalty;
                let f = g + h;
                if f >= cutoff || g + 1e-9 >= old_dist {
                    continue;
                }
                let base = cur_node.base + length + turn;
                scratch.set(state, g, base, cur_state);
                scratch.heap.push(HeapItem {
                    f_bits: f.to_bits(),
                    g_bits: g.to_bits(),
                    state: state as u32,
                    x: nx_x as u16,
                    y: nx_y as u16,
                });
            }
        }
        let last = found?;
        let mut cells = Vec::new();
        let mut state = last;
        loop {
            cells.push(state / 2);
            let prev = scratch.nodes[state].prev as usize;
            if state == first || prev == usize::MAX || prev == u32::MAX as usize {
                break;
            }
            state = prev;
        }
        cells.reverse();
        Some((scratch.nodes[last].dist, scratch.nodes[last].base, cells))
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

fn with_lanes(values: &[f64], lanes: usize, spacing: f64, max_gap: f64) -> Vec<f64> {
    if lanes == 0 {
        return values.to_vec();
    }
    let mut result = values.to_vec();
    for pair in values.windows(2) {
        let gap = pair[1] - pair[0];
        if gap > max_gap {
            continue;
        }
        let count = if gap >= spacing * 2.0 {
            let fit = ((gap / spacing).floor() as usize).saturating_sub(1).max(1);
            lanes.min(fit)
        } else if lanes >= 1 && gap >= CLOSE_GAP * 2.0 - 0.1 {
            // 中等窄缝（如 8..14px）保底插入一条中线，避免降档后多扇出/多汇入边退化为双轨死锁。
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
