//! Phase 2 · 紧凑分层与跨层长边虚拟节点注入（Graphviz `dot` 分层思路）。
//!
//! 先按最长路径给出可行分层，再做局部边长收紧：入度多于出度的节点贴近上游、
//! 出度多于入度的节点贴近下游，消除无谓的跨多层长边。随后由 [`Expansion`]
//! 把“基础层”展开为最终层序：
//!
//! - 不再为相邻层带标签边强建“整排全宽标签虚拟墙”，让真实节点保持自然紧凑排布；
//! - 跨越多层的长边与跨层回边在每个中间层插入 `Kind::LongEdge` 虚拟通道节点，
//!   为后续 `C^1` 分段样条保留无阻挡的平滑曲线走廊；
//! - 窄宽下同层节点放不下时，把该基础层交错拆成多行以收敛在可见宽度内。

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// 分层图节点类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// 真实节点（组件内局部序号）。
    Real(usize),
    /// 长边虚拟通道节点（所属边序号）。
    LongEdge(usize),
}

impl Kind {
    pub(crate) fn is_dummy(self) -> bool {
        !matches!(self, Kind::Real(_))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LNode {
    pub kind: Kind,
    pub layer: usize,
    /// 层内轴尺寸（TB/BT 为宽，LR/RL 为高）。
    pub size_u: f64,
    /// 层轴尺寸（TB/BT 为高，LR/RL 为宽）。
    pub size_v: f64,
    /// 层内轴负向/正向附加外延（自环与其标签占位）。
    pub margin_lo: f64,
    pub margin_hi: f64,
}

/// 已定向的分层边：`upper` 位于较小层，`lower` 位于较大层。
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayerEdge {
    pub upper: usize,
    pub lower: usize,
    /// 该边是否携带边标签（用于在相邻长边虚拟通道之间留出适度呼吸空间）。
    pub has_label: bool,
    /// 是否进入分层图布线（可见且非自环）。
    pub routed: bool,
    /// 是否为逻辑反转的回边。
    pub reversed: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Layered {
    pub nodes: Vec<LNode>,
    pub layers: Vec<Vec<usize>>,
    /// 每条原始边自上而下经过的分层节点序列；不布线的边为 `None`。
    pub chains: Vec<Option<Vec<usize>>>,
    /// 每个分层节点在上一层/下一层的相邻节点（按线段计数，可重复）。
    pub upper: Vec<Vec<usize>>,
    pub lower: Vec<Vec<usize>>,
    /// 与 `upper`/`lower` 一一对应的所属原始边序号。
    pub upper_edge: Vec<Vec<usize>>,
    pub lower_edge: Vec<Vec<usize>>,
    /// 每条原始边是否为“弱对齐”边：反转回边，或通向反馈支路的边
    /// （下端节点只经回边返回上游、没有继续向下的边）。弱边不抢占主轴对齐。
    pub edge_weak: Vec<bool>,
    /// 每条原始边是否携带标签。
    pub edge_labeled: Vec<bool>,
    /// 每层对应的基础层。
    pub base_of_layer: Vec<usize>,
}

impl Layered {
    pub(crate) fn positions(&self) -> Vec<usize> {
        let mut position = vec![0usize; self.nodes.len()];
        for layer in &self.layers {
            for (index, node) in layer.iter().enumerate() {
                position[*node] = index;
            }
        }
        position
    }
}

/// 最长路径分层 + 局部边长收紧。`arcs` 必须无环（已完成逻辑反转）且不含自环。
pub(crate) fn assign_layers(count: usize, arcs: &[(usize, usize)]) -> Vec<usize> {
    let mut succs = vec![Vec::new(); count];
    let mut preds = vec![Vec::new(); count];
    let mut indegree = vec![0usize; count];
    for &(a, b) in arcs {
        if a == b {
            continue;
        }
        succs[a].push(b);
        preds[b].push(a);
        indegree[b] += 1;
    }
    let mut heap: BinaryHeap<Reverse<usize>> = (0..count)
        .filter(|&n| indegree[n] == 0)
        .map(Reverse)
        .collect();
    let mut topo = Vec::with_capacity(count);
    let mut rank = vec![0usize; count];
    while let Some(Reverse(node)) = heap.pop() {
        topo.push(node);
        for &next in &succs[node] {
            rank[next] = rank[next].max(rank[node] + 1);
            indegree[next] -= 1;
            if indegree[next] == 0 {
                heap.push(Reverse(next));
            }
        }
    }
    if topo.len() != count {
        // 输入并非 DAG：退回全部同层，由调用方回退。
        return vec![0; count];
    }
    // 局部收紧：代价 Σ(边长)，对每个节点在可行区间内取最优端点。
    for _ in 0..(count * 2).max(4) {
        let mut changed = false;
        for &node in topo.iter().rev().chain(topo.iter()) {
            let lo = preds[node].iter().map(|p| rank[*p] + 1).max().unwrap_or(0);
            let hi = succs[node].iter().map(|s| rank[*s] - 1).min();
            let target = match preds[node].len().cmp(&succs[node].len()) {
                std::cmp::Ordering::Greater => lo,
                std::cmp::Ordering::Less => hi.unwrap_or(rank[node]),
                std::cmp::Ordering::Equal => rank[node],
            };
            let target = target.max(lo).min(hi.unwrap_or(usize::MAX));
            if target != rank[node] {
                rank[node] = target;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let min = rank.iter().copied().min().unwrap_or(0);
    for value in &mut rank {
        *value -= min;
    }
    rank
}

/// 基础层到最终层序的展开方案（仅在窄宽溢出时拆行，不注入整排标签虚拟层）。
#[derive(Clone, Debug)]
pub(crate) struct Expansion {
    /// 每个基础层拆成的物理行数（≥ 1）。
    pub sub_rows: Vec<usize>,
    /// 每个真实节点所在物理行。
    pub row_of: Vec<usize>,
}

impl Expansion {
    pub(crate) fn initial(base: &[usize]) -> Self {
        let layers = base.iter().copied().max().map_or(0, |max| max + 1);
        Self {
            sub_rows: vec![1; layers],
            row_of: vec![0; base.len()],
        }
    }
}

/// 展开后的最终层信息。
pub(crate) struct Plan {
    pub rank: Vec<usize>,
    pub layer_count: usize,
    pub base_of_layer: Vec<usize>,
}

pub(crate) fn plan(base: &[usize], expansion: &Expansion) -> Plan {
    let layers = expansion.sub_rows.len();
    let mut offset = vec![0usize; layers + 1];
    for r in 0..layers {
        offset[r + 1] = offset[r] + expansion.sub_rows[r];
    }
    let layer_count = offset[layers];
    let mut base_of_layer = vec![0usize; layer_count];
    for r in 0..layers {
        for layer in offset[r]..offset[r + 1] {
            base_of_layer[layer] = r;
        }
    }
    let rank: Vec<usize> = base
        .iter()
        .zip(&expansion.row_of)
        .map(|(b, row)| offset[*b] + row)
        .collect();
    Plan {
        rank,
        layer_count,
        base_of_layer,
    }
}

/// 按最终层序构建分层图：真实节点在前（序号与组件局部序号一致），
/// 随后按边序仅在跨多层边中间插入 `LongEdge` 虚拟通道节点。
pub(crate) fn build(
    sizes: &[(f64, f64)],
    margins: &[(f64, f64)],
    edges: &[LayerEdge],
    plan: &Plan,
) -> Layered {
    let mut nodes: Vec<LNode> = sizes
        .iter()
        .enumerate()
        .map(|(index, &(size_u, size_v))| LNode {
            kind: Kind::Real(index),
            layer: plan.rank[index],
            size_u,
            size_v,
            margin_lo: margins[index].0,
            margin_hi: margins[index].1,
        })
        .collect();
    let mut layers = vec![Vec::new(); plan.layer_count];
    for (index, node) in nodes.iter().enumerate() {
        layers[node.layer].push(index);
    }
    let mut chains = Vec::with_capacity(edges.len());
    let mut upper = vec![Vec::new(); nodes.len()];
    let mut lower = vec![Vec::new(); nodes.len()];
    let mut upper_edge = vec![Vec::new(); nodes.len()];
    let mut lower_edge = vec![Vec::new(); nodes.len()];
    for (index, edge) in edges.iter().enumerate() {
        if !edge.routed {
            chains.push(None);
            continue;
        }
        let (top, bottom) = (plan.rank[edge.upper], plan.rank[edge.lower]);
        debug_assert!(top < bottom);
        let mut chain = vec![edge.upper];
        for layer in top + 1..bottom {
            let id = nodes.len();
            nodes.push(LNode {
                kind: Kind::LongEdge(index),
                layer,
                size_u: 0.0,
                size_v: 0.0,
                margin_lo: 0.0,
                margin_hi: 0.0,
            });
            upper.push(Vec::new());
            lower.push(Vec::new());
            upper_edge.push(Vec::new());
            lower_edge.push(Vec::new());
            layers[layer].push(id);
            chain.push(id);
        }
        chain.push(edge.lower);
        for pair in chain.windows(2) {
            lower[pair[0]].push(pair[1]);
            upper[pair[1]].push(pair[0]);
            lower_edge[pair[0]].push(index);
            upper_edge[pair[1]].push(index);
        }
        chains.push(Some(chain));
    }
    let mut has_down = vec![false; sizes.len()];
    let mut feeds_back = vec![false; sizes.len()];
    for edge in edges.iter().filter(|edge| edge.upper != edge.lower) {
        has_down[edge.upper] = true;
        if edge.reversed {
            feeds_back[edge.lower] = true;
        }
    }
    let edge_weak = edges
        .iter()
        .map(|edge| {
            edge.reversed
                || (edge.upper != edge.lower && feeds_back[edge.lower] && !has_down[edge.lower])
        })
        .collect();
    let edge_labeled = edges.iter().map(|edge| edge.has_label).collect();
    // 初始层内序：真实节点按源码序；虚拟节点取“更专属”的真实端点（该侧度数更小，
    // 平局取层距更近者，再平局取下端）的源码序，使扇出与汇合的长边通道落在
    // 其专属端点附近；回边虚拟链初始靠右。
    let real_count = sizes.len();
    let mut key = vec![0.0_f64; nodes.len()];
    for (index, value) in key.iter_mut().enumerate().take(real_count) {
        *value = index as f64;
    }
    for (index, chain) in chains.iter().enumerate() {
        let Some(chain) = chain else { continue };
        let (top, bottom) = (chain[0], *chain.last().unwrap());
        let (top_layer, bottom_layer) = (nodes[top].layer, nodes[bottom].layer);
        let (top_degree, bottom_degree) = (lower[top].len(), upper[bottom].len());
        for &node in &chain[1..chain.len() - 1] {
            let layer = nodes[node].layer;
            let use_bottom = match top_degree.cmp(&bottom_degree) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => bottom_layer - layer <= layer - top_layer,
            };
            key[node] = if edges[index].reversed {
                (real_count + index) as f64
            } else if use_bottom {
                bottom as f64 + 0.5
            } else {
                top as f64 + 0.5
            };
        }
    }
    for layer in &mut layers {
        layer.sort_by(|a, b| key[*a].total_cmp(&key[*b]).then(a.cmp(b)));
    }
    Layered {
        nodes,
        layers,
        chains,
        upper,
        lower,
        upper_edge,
        lower_edge,
        edge_weak,
        edge_labeled,
        base_of_layer: plan.base_of_layer.clone(),
    }
}
