//! 纯 Rust 原生 **Graphviz `dot` 风格** 分层布局与流畅样条曲线管线。
//!
//! 结合经典 Sugiyama / Gansner–Koutsofios–North–Vo (`dot`) 五阶段架构，作为
//! 无容器 TB/BT/LR/RL 流程图的主力引擎；全部为确定性自研实现，零外部依赖：
//!
//! 1. [`cycle`]：贪心破环，回边逻辑反转（保留，不丢弃）；
//! 2. [`layer`]：最长路径紧凑分层 + 边长收紧，仅对跨多层长边插入 `LongEdge` 虚拟通道；
//! 3. [`crossing`]：含长边虚拟节点的逐层交叉最小化（多起点 + 小层精确优化）；
//! 4. [`coords`]：Brandes–Köpf 四向对齐、块拉直与扇出/汇合对称居中；
//! 5. [`spline`]：精确形状轮廓端口、流畅三次贝塞尔/单调 $C^1$ Hermite 样条、
//!    严格避卡外推与轻盈无外框光晕标签排布。
//!
//! 各连通分量独立布局后打包：TB/BT 自左向右成行，LR/RL 自上而下堆叠。
//! 任何阶段无法在给定宽度内收敛时返回 `None`，由调用方回退到既有布局。

// 分层图算法以节点/层序号互相索引，区间循环比迭代器链更贴近论文伪代码。
#![allow(clippy::needless_range_loop)]

use crate::graph::{Direction, Shape};
use crate::{Point, Rect};

pub(crate) mod coords;
pub(crate) mod corridor;
pub(crate) mod crossing;
pub(crate) mod cycle;
pub(crate) mod layer;
pub(crate) mod spline;
#[cfg(test)]
mod tests;

use coords::Separation;
use layer::{Expansion, Kind, LayerEdge, Layered};
use spline::{RouteEdgeInfo, RouteInput};

/// 输入节点：真实宽高与形状。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ElkNode {
    pub width: f64,
    pub height: f64,
    pub shape: Shape,
}

/// 输入边：`label` 为标签光晕真实宽高。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ElkEdge {
    pub from: usize,
    pub to: usize,
    pub label: Option<(f64, f64)>,
    pub visible: bool,
    pub start_marker: bool,
    pub end_marker: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ElkOptions {
    pub direction: Direction,
    /// 画布内可用宽度（已扣除外边距）。
    pub available: f64,
    /// 内容左上角原点（外边距）。
    pub left: f64,
    pub top: f64,
}

/// 布局结果；坐标均为画布绝对坐标。
#[derive(Clone, Debug)]
pub(crate) struct ElkLayout {
    pub rects: Vec<Rect>,
    pub paths: Vec<Vec<Point>>,
    pub labels: Vec<Option<Rect>>,
    /// 每个真实节点所在的真实层序号（分量内，按出现顺序压实）。
    pub layers: Vec<usize>,
    pub layer_count: usize,
    /// 每个真实节点所属连通分量（按首个节点的源码序编号）。
    pub components: Vec<usize>,
    /// 内容底边（不含下外边距）。
    pub bottom: f64,
    pub reversed: Vec<bool>,
    /// 管线统计（单测与调试使用）。
    #[allow(dead_code)]
    pub stats: ElkStats,
}

/// 管线统计，供单测与证据输出。
#[derive(Clone, Debug, Default)]
pub(crate) struct ElkStats {
    pub initial_crossings: usize,
    pub final_crossings: usize,
    pub long_edge_dummies: usize,
}

/// 间距档位：常规（`dot` 风格 `nodesep ~ 36 px`）、中等、紧凑、极窄。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spacing {
    pub node: f64,
    pub node_dummy: f64,
    pub node_dummy_labeled: f64,
    pub dummy: f64,
    pub dummy_labeled: f64,
    pub layer: f64,
}

impl Spacing {
    pub(crate) fn tier(tier: usize) -> Self {
        match tier {
            0 => Self {
                node: 34.0,
                node_dummy: 18.0,
                node_dummy_labeled: 26.0,
                dummy: 18.0,
                dummy_labeled: 28.0,
                layer: 30.0,
            },
            1 => Self {
                node: 22.0,
                node_dummy: 12.0,
                node_dummy_labeled: 18.0,
                dummy: 12.0,
                dummy_labeled: 22.0,
                layer: 28.0,
            },
            2 => Self {
                node: 14.0,
                node_dummy: 8.0,
                node_dummy_labeled: 12.0,
                dummy: 8.0,
                dummy_labeled: 20.0,
                layer: 26.0,
            },
            3 => Self {
                node: 8.0,
                node_dummy: 4.0,
                node_dummy_labeled: 10.0,
                dummy: 4.0,
                dummy_labeled: 19.0,
                layer: 24.0,
            },
            4 => Self {
                node: 4.0,
                node_dummy: 1.5,
                node_dummy_labeled: 1.5,
                dummy: 1.0,
                dummy_labeled: 1.0,
                layer: 24.0,
            },
            _ => Self {
                node: 2.0,
                node_dummy: 0.4,
                node_dummy_labeled: 0.4,
                dummy: 0.2,
                dummy_labeled: 0.2,
                layer: 24.0,
            },
        }
    }

    fn gap(&self, graph: &Layered, a: Kind, b: Kind) -> f64 {
        match (a, b) {
            (Kind::Real(_), Kind::Real(_)) => self.node,
            (Kind::LongEdge(ea), Kind::LongEdge(eb)) => {
                let mut g = if graph.edge_labeled[ea] || graph.edge_labeled[eb] {
                    self.dummy_labeled
                } else {
                    self.dummy
                };
                // 同一节点对的平行/双向跨层长边在斜向过渡段会按正弦投影缩距，
                // 在常规/中等档位保留 ≥ 24 px 车道间距，保证平行双弧清晰分离。
                if self.dummy_labeled >= 15.0
                    && let (Some(ca), Some(cb)) = (&graph.chains[ea], &graph.chains[eb])
                    && ca.first() == cb.first()
                    && ca.last() == cb.last()
                {
                    g = g.max(26.0);
                }
                g
            }
            (Kind::Real(_), Kind::LongEdge(e)) | (Kind::LongEdge(e), Kind::Real(_)) => {
                if graph.edge_labeled[e] {
                    self.node_dummy_labeled
                } else {
                    self.node_dummy
                }
            }
        }
    }
}

const MAX_TIER: usize = 5;

/// 分层坐标 `(u, v)` 到画布坐标的方向变换。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Transform {
    pub direction: Direction,
}

impl Transform {
    pub(crate) fn vertical(&self) -> bool {
        matches!(
            self.direction,
            Direction::TopToBottom | Direction::BottomToTop
        )
    }

    pub(crate) fn point(&self, u: f64, v: f64, v_total: f64) -> Point {
        match self.direction {
            Direction::TopToBottom => Point { x: u, y: v },
            Direction::BottomToTop => Point {
                x: u,
                y: v_total - v,
            },
            Direction::LeftToRight => Point { x: v, y: u },
            Direction::RightToLeft => Point {
                x: v_total - v,
                y: u,
            },
        }
    }

    pub(crate) fn real_size(&self, size_u: f64, size_v: f64) -> (f64, f64) {
        if self.vertical() {
            (size_u, size_v)
        } else {
            (size_v, size_u)
        }
    }

    /// 分层下侧（`lower = true`）或上侧在画布上的边：`(竖直轴边, 正向)`。
    pub(crate) fn side(&self, lower: bool) -> (bool, bool) {
        match self.direction {
            Direction::TopToBottom => (true, lower),
            Direction::BottomToTop => (true, !lower),
            Direction::LeftToRight => (false, lower),
            Direction::RightToLeft => (false, !lower),
        }
    }
}

struct Sep<'a> {
    graph: &'a Layered,
    spacing: Spacing,
}

impl Separation for Sep<'_> {
    fn separation(&self, left: usize, right: usize) -> f64 {
        let a = &self.graph.nodes[left];
        let b = &self.graph.nodes[right];
        a.size_u / 2.0
            + a.margin_hi
            + self.spacing.gap(self.graph, a.kind, b.kind)
            + b.size_u / 2.0
            + b.margin_lo
    }

    fn extent(&self, node: usize) -> (f64, f64) {
        let n = &self.graph.nodes[node];
        (n.size_u / 2.0 + n.margin_lo, n.size_u / 2.0 + n.margin_hi)
    }
}

fn layer_min_width(graph: &Layered, sep: &Sep<'_>, layer: usize) -> f64 {
    let nodes = &graph.layers[layer];
    let Some(&first) = nodes.first() else {
        return 0.0;
    };
    let mut width = sep.extent(first).0;
    for pair in nodes.windows(2) {
        width += sep.separation(pair[0], pair[1]);
    }
    width + sep.extent(*nodes.last().unwrap()).1
}

/// 节点数上限：超大图交由既有布局，避免二次方阶段拖慢交互。
const MAX_NODES: usize = 400;

pub(crate) fn layout(
    nodes: &[ElkNode],
    edges: &[ElkEdge],
    options: &ElkOptions,
) -> Option<ElkLayout> {
    if nodes.is_empty() || nodes.len() > MAX_NODES || !options.available.is_finite() {
        return None;
    }
    let count = nodes.len();
    // 连通分量（含隐形排序边）。
    let mut parent: Vec<usize> = (0..count).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for edge in edges {
        let (a, b) = (find(&mut parent, edge.from), find(&mut parent, edge.to));
        if a != b {
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut component_of = vec![usize::MAX; count];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for node in 0..count {
        let root = find(&mut parent, node);
        if component_of[root] == usize::MAX {
            component_of[root] = components.len();
            components.push(Vec::new());
        }
        let id = component_of[root];
        component_of[node] = id;
        components[id].push(node);
    }
    let transform = Transform {
        direction: options.direction,
    };
    let mut results = Vec::with_capacity(components.len());
    let mut reversed = vec![false; edges.len()];
    let mut stats = ElkStats::default();
    for members in &components {
        let mut local = vec![usize::MAX; count];
        for (index, node) in members.iter().enumerate() {
            local[*node] = index;
        }
        let edge_ids: Vec<usize> = (0..edges.len())
            .filter(|index| component_of[edges[*index].from] == component_of[members[0]])
            .collect();
        let local_nodes: Vec<ElkNode> = members.iter().map(|node| nodes[*node]).collect();
        let local_edges: Vec<ElkEdge> = edge_ids
            .iter()
            .map(|index| {
                let edge = edges[*index];
                ElkEdge {
                    from: local[edge.from],
                    to: local[edge.to],
                    ..edge
                }
            })
            .collect();
        let component = layout_component(&local_nodes, &local_edges, options, transform)?;
        for (local_index, global) in edge_ids.iter().enumerate() {
            reversed[*global] = component.reversed[local_index];
        }
        stats.initial_crossings += component.stats.initial_crossings;
        stats.final_crossings += component.stats.final_crossings;
        stats.long_edge_dummies += component.stats.long_edge_dummies;
        results.push((members.clone(), edge_ids, component));
    }

    // 分量打包。
    const COMPONENT_GAP: f64 = 40.0;
    let mut offsets = vec![(0.0, 0.0); results.len()];
    let mut bottom = 0.0_f64;
    if transform.vertical() {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut used = 0.0;
        for (index, (_, _, component)) in results.iter().enumerate() {
            let width = component.size.0;
            if width > options.available + 0.01 {
                return None;
            }
            match rows.last_mut() {
                Some(row) if used + COMPONENT_GAP + width <= options.available + 0.01 => {
                    row.push(index);
                    used += COMPONENT_GAP + width;
                }
                _ => {
                    rows.push(vec![index]);
                    used = width;
                }
            }
        }
        let mut y = 0.0;
        for row in rows {
            let total = row.iter().map(|i| results[*i].2.size.0).sum::<f64>()
                + COMPONENT_GAP * row.len().saturating_sub(1) as f64;
            let mut x = (options.available - total).max(0.0) / 2.0;
            let height = row.iter().map(|i| results[*i].2.size.1).fold(0.0, f64::max);
            for index in row {
                let size = results[index].2.size;
                // BT 分量底对齐，其余顶对齐。
                let dy = if options.direction == Direction::BottomToTop {
                    height - size.1
                } else {
                    0.0
                };
                offsets[index] = (x, y + dy);
                x += size.0 + COMPONENT_GAP;
            }
            y += height + COMPONENT_GAP;
            bottom = y - COMPONENT_GAP;
        }
    } else {
        let mut y = 0.0;
        for (index, (_, _, component)) in results.iter().enumerate() {
            let (width, height) = component.size;
            if width > options.available + 0.01 {
                return None;
            }
            offsets[index] = ((options.available - width) / 2.0, y);
            y += height + COMPONENT_GAP;
            bottom = y - COMPONENT_GAP;
        }
    }
    let mut rects = vec![
        Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0
        };
        count
    ];
    let mut paths = vec![Vec::new(); edges.len()];
    let mut labels = vec![None; edges.len()];
    let mut layers = vec![0usize; count];
    let mut layer_count = 0usize;
    for ((members, edge_ids, component), (dx, dy)) in results.iter().zip(&offsets) {
        let shift = |p: Point| Point {
            x: p.x + dx + options.left,
            y: p.y + dy + options.top,
        };
        layer_count = layer_count.max(component.real_layer_count);
        for (local_index, node) in members.iter().enumerate() {
            let rect = component.rects[local_index];
            rects[*node] = Rect {
                x: rect.x + dx + options.left,
                y: rect.y + dy + options.top,
                ..rect
            };
            layers[*node] = component.real_layers[local_index];
        }
        for (local_index, global) in edge_ids.iter().enumerate() {
            paths[*global] = component.paths[local_index]
                .iter()
                .map(|p| shift(*p))
                .collect();
            labels[*global] = component.labels[local_index].map(|rect| Rect {
                x: rect.x + dx + options.left,
                y: rect.y + dy + options.top,
                ..rect
            });
        }
    }
    Some(ElkLayout {
        rects,
        paths,
        labels,
        layers,
        layer_count,
        components: component_of,
        bottom: bottom + options.top,
        reversed,
        stats,
    })
}

struct ComponentLayout {
    rects: Vec<Rect>,
    paths: Vec<Vec<Point>>,
    labels: Vec<Option<Rect>>,
    size: (f64, f64),
    real_layers: Vec<usize>,
    real_layer_count: usize,
    reversed: Vec<bool>,
    stats: ElkStats,
}

fn layout_component(
    nodes: &[ElkNode],
    edges: &[ElkEdge],
    options: &ElkOptions,
    transform: Transform,
) -> Option<ComponentLayout> {
    let count = nodes.len();
    let vertical = transform.vertical();
    // Phase 1：破环。
    let pairs: Vec<(usize, usize)> = edges.iter().map(|edge| (edge.from, edge.to)).collect();
    let reversed = cycle::reversed_edges(count, &pairs);
    // Phase 2：分层。
    let dag: Vec<(usize, usize)> = edges
        .iter()
        .zip(&reversed)
        .filter(|(edge, _)| edge.from != edge.to)
        .map(|(edge, rev)| {
            if *rev {
                (edge.to, edge.from)
            } else {
                (edge.from, edge.to)
            }
        })
        .collect();
    let base = layer::assign_layers(count, &dag);
    let sizes: Vec<(f64, f64)> = nodes
        .iter()
        .map(|node| {
            if vertical {
                (node.width, node.height)
            } else {
                (node.height, node.width)
            }
        })
        .collect();
    let mut loop_index = vec![0usize; edges.len()];
    let mut loops_seen = vec![0usize; count];
    let mut margins = vec![(0.0_f64, 0.0_f64); count];
    for (index, edge) in edges.iter().enumerate() {
        if edge.visible && edge.from == edge.to {
            loop_index[index] = loops_seen[edge.from];
            loops_seen[edge.from] += 1;
            let (_, margin) = spline::loop_reach(loop_index[index], edge.label, vertical);
            margins[edge.from].1 = margins[edge.from].1.max(margin);
        }
    }
    let layer_edges: Vec<LayerEdge> = edges
        .iter()
        .zip(&reversed)
        .map(|(edge, rev)| {
            let (upper, lower) = if *rev {
                (edge.to, edge.from)
            } else {
                (edge.from, edge.to)
            };
            LayerEdge {
                upper,
                lower,
                has_label: edge.label.is_some(),
                routed: edge.visible && edge.from != edge.to,
                reversed: *rev,
            }
        })
        .collect();
    let mut tier = if !vertical || options.available >= 420.0 {
        0
    } else if options.available >= 260.0 {
        1
    } else if options.available >= 180.0 {
        2
    } else {
        3
    };
    let mut expansion = Expansion::initial(&base);
    let mut graph;
    let mut crossings;
    let mut attempts = 0;
    loop {
        attempts += 1;
        let plan = layer::plan(&base, &expansion);
        graph = layer::build(&sizes, &margins, &layer_edges, &plan);
        if graph.nodes.len() > MAX_NODES * 6 {
            return None;
        }
        // Phase 3：交叉最小化（自适应迭代中用快速排序，定稿后再全量重启）。
        crossings = crossing::minimize_quick(&mut graph);
        if !vertical {
            break;
        }
        let spacing = Spacing::tier(tier);
        let sep = Sep {
            graph: &graph,
            spacing,
        };
        let overflow = (0..graph.layers.len())
            .map(|layer| (layer, layer_min_width(&graph, &sep, layer)))
            .filter(|(_, width)| *width > options.available + 0.01)
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
        let Some((layer, width)) = overflow else {
            break;
        };
        if attempts > 32 {
            return None;
        }
        // 常规宽度优先维持带标签长边通道净空（至多先收紧到 tier 3，保留 node=8/dummy_labeled=14），
        // 再拆分过宽层；仅在无法继续拆层时才进一步压缩至 tier 4（极窄画布兜底）。
        let pre_split_max_tier = if options.available >= 300.0 {
            3
        } else {
            MAX_TIER
        };
        if tier < pre_split_max_tier {
            let tighter = Sep {
                graph: &graph,
                spacing: Spacing::tier(tier + 1),
            };
            if layer_min_width(&graph, &tighter, layer) <= options.available + 0.01
                || width <= options.available * 1.15
            {
                tier += 1;
                continue;
            }
        }
        if !split_layer(&graph, &base, &mut expansion, layer) {
            if tier < MAX_TIER {
                tier += 1;
                continue;
            }
            // 极窄画布（如 160 px）：若单张真实卡片本身不越界，允许长边紧贴卡片外缘收敛，
            // 避免因极窄画布退回正交。
            let real_fits = graph.layers.iter().all(|nodes| {
                let real_width: f64 = nodes
                    .iter()
                    .filter(|&&n| !graph.nodes[n].kind.is_dummy())
                    .map(|&n| {
                        let nd = &graph.nodes[n];
                        nd.size_u + nd.margin_lo + nd.margin_hi
                    })
                    .sum();
                real_width <= options.available + 0.01
            });
            if options.available < 200.0 && real_fits {
                break;
            }
            return None;
        }
    }
    let quick_layers = graph.layers.clone();
    let refined = crossing::minimize(&mut graph);
    crossings.1 = refined.1;
    if vertical {
        // 全量重排优先保留低交叉序：若换序后当前间距档位略超宽，先在合理档位内收紧，
        // 避免在常规宽度把带标签长边压缩到极窄通道。
        let refine_max_tier = if options.available >= 300.0 {
            3.max(tier)
        } else {
            MAX_TIER
        };
        let fits_tier = |t: usize| {
            let check = Sep {
                graph: &graph,
                spacing: Spacing::tier(t),
            };
            (0..graph.layers.len())
                .all(|layer| layer_min_width(&graph, &check, layer) <= options.available + 0.01)
        };
        if !fits_tier(tier) {
            if let Some(tighter) = (tier + 1..=refine_max_tier).find(|&t| fits_tier(t)) {
                tier = tighter;
            } else {
                graph.layers = quick_layers;
                crossings.1 = crossing::total_crossings(&graph);
            }
        }
    }
    let spacing = Spacing::tier(tier);
    let sep = Sep {
        graph: &graph,
        spacing,
    };
    // Phase 4：Brandes–Köpf 坐标。
    let assignment = coords::assign(&graph, &sep);
    let extent_width = |xs: &[f64]| {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for (node, x) in xs.iter().enumerate() {
            let (lo, hi) = sep.extent(node);
            min = min.min(x - lo);
            max = max.max(x + hi);
        }
        (min, max)
    };
    let mut u = assignment.balanced;
    coords::refine(&graph, &sep, &mut u);
    if vertical {
        let (min, max) = extent_width(&u);
        if max - min > options.available + 0.01 {
            let (nmin, nmax) = extent_width(&assignment.narrowest);
            if nmax - nmin <= options.available + 0.01 {
                u = assignment.narrowest;
            } else {
                project_into(&graph, &sep, &mut u, options.available);
            }
        }
    }
    // Phase 5：布线。
    let shapes: Vec<Shape> = nodes.iter().map(|node| node.shape).collect();
    let half_spans: Vec<f64> = nodes
        .iter()
        .map(|node| {
            crate::graph_router::safe_port_half_span(
                node.shape,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: node.width,
                    height: node.height,
                },
                vertical,
            )
        })
        .collect();
    let loop_spans: Vec<f64> = nodes
        .iter()
        .map(|node| {
            crate::graph_router::safe_port_half_span(
                node.shape,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: node.width,
                    height: node.height,
                },
                !vertical,
            )
        })
        .collect();
    let infos: Vec<RouteEdgeInfo> = edges
        .iter()
        .enumerate()
        .map(|(index, edge)| RouteEdgeInfo {
            from: edge.from,
            to: edge.to,
            reversed: reversed[index],
            visible: edge.visible,
            start_marker: edge.start_marker,
            end_marker: edge.end_marker,
            label: edge.label,
            loop_index: loop_index[index],
        })
        .collect();
    let output = spline::route(&RouteInput {
        graph: &graph,
        u: &u,
        shapes: &shapes,
        half_spans: &half_spans,
        loop_spans: &loop_spans,
        edges: &infos,
        spacing,
        transform,
        available_width: options.available,
    });
    if output.size.0 > options.available + 0.01 {
        return None;
    }
    if output
        .paths
        .iter()
        .flatten()
        .any(|p| !p.x.is_finite() || !p.y.is_finite())
    {
        return None;
    }
    // 真实层压实编号。
    let mut real_layer_ids: Vec<usize> = (0..count).map(|n| graph.nodes[n].layer).collect();
    let mut distinct = real_layer_ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    for value in &mut real_layer_ids {
        *value = distinct.binary_search(value).unwrap_or(0);
    }
    let stats = ElkStats {
        initial_crossings: crossings.0,
        final_crossings: crossings.1,
        long_edge_dummies: graph
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, Kind::LongEdge(_)))
            .count(),
    };
    Some(ComponentLayout {
        rects: output.rects,
        paths: output.paths,
        labels: output.labels,
        size: output.size,
        real_layers: real_layer_ids,
        real_layer_count: distinct.len(),
        reversed,
        stats,
    })
}

/// 把每层投影进 `[0, available]`，保持层内次序与最小间距。
fn project_into(graph: &Layered, sep: &Sep<'_>, u: &mut [f64], available: f64) {
    let mut min = f64::INFINITY;
    for (node, x) in u.iter().enumerate() {
        min = min.min(x - sep.extent(node).0);
    }
    for x in u.iter_mut() {
        *x -= min;
    }
    for layer in &graph.layers {
        let Some(&first) = layer.first() else {
            continue;
        };
        u[first] = u[first].max(sep.extent(first).0);
        for pair in layer.windows(2) {
            u[pair[1]] = u[pair[1]].max(u[pair[0]] + sep.separation(pair[0], pair[1]));
        }
        let last = *layer.last().unwrap();
        u[last] = u[last].min(available - sep.extent(last).1);
        for pair in layer.windows(2).rev() {
            u[pair[0]] = u[pair[0]].min(u[pair[1]] - sep.separation(pair[0], pair[1]));
        }
        u[first] = u[first].max(sep.extent(first).0);
        for pair in layer.windows(2) {
            u[pair[1]] = u[pair[1]].max(u[pair[0]] + sep.separation(pair[0], pair[1]));
        }
    }
}

/// 把溢出的层交错拆成更多行；返回是否成功拆分。
fn split_layer(graph: &Layered, base: &[usize], expansion: &mut Expansion, layer: usize) -> bool {
    let position = graph.positions();
    let key = |node: usize| {
        let layer = graph.nodes[node].layer;
        (position[node] as f64 + 0.5) / graph.layers[layer].len().max(1) as f64
    };
    let base_layer = graph.base_of_layer[layer];
    let mut members: Vec<(f64, usize, usize)> = (0..base.len())
        .filter(|node| base[*node] == base_layer)
        .map(|node| (key(node), graph.nodes[node].layer, node))
        .collect();
    let rows = expansion.sub_rows[base_layer];
    if members.len() <= rows {
        return false;
    }
    let rows = rows + 1;
    members.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    for (index, (_, _, node)) in members.iter().enumerate() {
        expansion.row_of[*node] = index % rows;
    }
    expansion.sub_rows[base_layer] = rows;
    true
}
