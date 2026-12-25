//! Phase 4 · Brandes–Köpf 坐标分配。
//!
//! 四向（上左/上右/下左/下右）中位数对齐，先标记与内段（虚拟—虚拟）交叉的
//! 一类冲突，使长边与标签虚拟节点链优先拉直；每个方向按块做最左（最右）紧凑，
//! 最后对齐到最窄布局并取两个中位数的平均值得到平衡坐标。平衡结果若违反层内
//! 间距约束，则回退为最窄的单向布局。

use super::layer::Layered;
use std::collections::HashSet;

/// 层内相邻节点 `left`（在左）与 `right` 的最小中心距。
pub(crate) trait Separation {
    fn separation(&self, left: usize, right: usize) -> f64;
    fn extent(&self, node: usize) -> (f64, f64);
}

pub(crate) struct Assignment {
    pub balanced: Vec<f64>,
    pub narrowest: Vec<f64>,
}

pub(crate) fn assign(graph: &Layered, sep: &dyn Separation) -> Assignment {
    let count = graph.nodes.len();
    if count == 0 {
        return Assignment {
            balanced: Vec::new(),
            narrowest: Vec::new(),
        };
    }
    let position = graph.positions();
    let marked = mark_type1_conflicts(graph, &position);
    let mut layouts = Vec::with_capacity(4);
    for down in [true, false] {
        for left in [true, false] {
            layouts.push(one_direction(graph, &position, &marked, sep, down, left));
        }
    }
    let widths: Vec<(f64, f64)> = layouts
        .iter()
        .map(|xs| {
            let mut min = f64::INFINITY;
            let mut max = f64::NEG_INFINITY;
            for (node, x) in xs.iter().enumerate() {
                let (lo, hi) = sep.extent(node);
                min = min.min(x - lo);
                max = max.max(x + hi);
            }
            (min, max)
        })
        .collect();
    let narrow = (0..4)
        .min_by(|a, b| {
            (widths[*a].1 - widths[*a].0)
                .total_cmp(&(widths[*b].1 - widths[*b].0))
                .then(a.cmp(b))
        })
        .unwrap_or(0);
    // 左向布局对齐最窄布局左缘，右向布局对齐其右缘。
    for (index, layout) in layouts.iter_mut().enumerate() {
        let left = index % 2 == 0;
        let shift = if left {
            widths[narrow].0 - widths[index].0
        } else {
            widths[narrow].1 - widths[index].1
        };
        for x in layout.iter_mut() {
            *x += shift;
        }
    }
    let mut balanced = vec![0.0; count];
    for (node, value) in balanced.iter_mut().enumerate() {
        let mut values = [
            layouts[0][node],
            layouts[1][node],
            layouts[2][node],
            layouts[3][node],
        ];
        values.sort_by(f64::total_cmp);
        *value = (values[1] + values[2]) / 2.0;
    }
    let narrowest = layouts[narrow].clone();
    if !respects_separation(graph, &balanced, sep) {
        balanced = narrowest.clone();
    }
    Assignment {
        balanced,
        narrowest,
    }
}

pub(crate) fn respects_separation(graph: &Layered, xs: &[f64], sep: &dyn Separation) -> bool {
    graph.layers.iter().all(|layer| {
        layer
            .windows(2)
            .all(|pair| xs[pair[1]] - xs[pair[0]] >= sep.separation(pair[0], pair[1]) - 1e-6)
    })
}

fn is_inner(graph: &Layered, upper: usize, lower: usize) -> bool {
    graph.nodes[upper].kind.is_dummy() && graph.nodes[lower].kind.is_dummy()
}

/// 标记与内段交叉的非内段（一类冲突），记为 `(upper, lower)`。
fn mark_type1_conflicts(graph: &Layered, position: &[usize]) -> HashSet<(usize, usize)> {
    let mut marked = HashSet::new();
    for layer in 1..graph.layers.len() {
        let upper_len = graph.layers[layer - 1].len();
        if upper_len == 0 {
            continue;
        }
        let row = &graph.layers[layer];
        let mut k0 = 0usize;
        let mut scan = 0usize;
        for (l1, &v) in row.iter().enumerate() {
            let inner_upper = graph.upper[v]
                .iter()
                .copied()
                .find(|&u| is_inner(graph, u, v));
            if l1 + 1 == row.len() || inner_upper.is_some() {
                let k1 = inner_upper.map_or(upper_len - 1, |u| position[u]);
                while scan <= l1 {
                    let w = row[scan];
                    for &u in &graph.upper[w] {
                        if (position[u] < k0 || position[u] > k1) && !is_inner(graph, u, w) {
                            marked.insert((u, w));
                        }
                    }
                    scan += 1;
                }
                k0 = k1;
            }
        }
    }
    marked
}

fn one_direction(
    graph: &Layered,
    position: &[usize],
    marked: &HashSet<(usize, usize)>,
    sep: &dyn Separation,
    down: bool,
    left: bool,
) -> Vec<f64> {
    let count = graph.nodes.len();
    let layer_count = graph.layers.len();
    // 方向内序号：左向取层内位置，右向取镜像位置。
    let vpos = |node: usize| -> usize {
        let len = graph.layers[graph.nodes[node].layer].len();
        if left {
            position[node]
        } else {
            len - 1 - position[node]
        }
    };
    let ordered = |layer: usize| -> Vec<usize> {
        let mut nodes = graph.layers[layer].clone();
        if !left {
            nodes.reverse();
        }
        nodes
    };
    let mut root: Vec<usize> = (0..count).collect();
    let mut align: Vec<usize> = (0..count).collect();
    let layer_order: Vec<usize> = if down {
        (1..layer_count).collect()
    } else {
        (0..layer_count.saturating_sub(1)).rev().collect()
    };
    for layer in layer_order {
        let mut r: isize = -1;
        for v in ordered(layer) {
            let (adjacent, adjacent_edges) = if down {
                (&graph.upper[v], &graph.upper_edge[v])
            } else {
                (&graph.lower[v], &graph.lower_edge[v])
            };
            // 真实节点优先与正向边的相邻节点对齐：回边虚拟链仍会被拉直，
            // 但不把主轴拉离其正向上下游。
            let forward: Vec<(usize, usize)> = adjacent
                .iter()
                .zip(adjacent_edges)
                .filter(|(_, edge)| !graph.edge_weak[**edge])
                .map(|(node, edge)| (*node, *edge))
                .collect();
            let mut neighbors: Vec<(usize, usize)> =
                if graph.nodes[v].kind.is_dummy() || forward.is_empty() {
                    adjacent
                        .iter()
                        .copied()
                        .zip(adjacent_edges.iter().copied())
                        .collect()
                } else {
                    forward
                };
            if neighbors.is_empty() {
                continue;
            }
            neighbors.sort_by_key(|(n, _)| vpos(*n));
            let d = neighbors.len();
            let medians = if d % 2 == 1 {
                vec![(d - 1) / 2]
            } else {
                vec![d / 2 - 1, d / 2]
            };
            for m in medians {
                if align[v] != v {
                    continue;
                }
                let (u, edge) = neighbors[m];
                // 回边不得抢占已有正向下游（上游）的真实节点。
                if graph.edge_weak[edge] && !graph.nodes[u].kind.is_dummy() {
                    let (toward, toward_edges) = if down {
                        (&graph.lower[u], &graph.lower_edge[u])
                    } else {
                        (&graph.upper[u], &graph.upper_edge[u])
                    };
                    if toward
                        .iter()
                        .zip(toward_edges)
                        .any(|(_, e)| !graph.edge_weak[*e])
                    {
                        continue;
                    }
                }
                let key = if down { (u, v) } else { (v, u) };
                if !marked.contains(&key) && r < vpos(u) as isize {
                    align[u] = v;
                    root[v] = root[u];
                    align[v] = root[v];
                    r = vpos(u) as isize;
                }
            }
        }
    }
    // 块紧凑：同层相邻约束构成块间 DAG，最长路径给出最左（镜像下最右）坐标。
    let mut constraints: Vec<Vec<(usize, f64)>> = vec![Vec::new(); count];
    let mut indegree = vec![0usize; count];
    for layer in 0..layer_count {
        let nodes = ordered(layer);
        for pair in nodes.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let gap = if left {
                sep.separation(a, b)
            } else {
                sep.separation(b, a)
            };
            let (ra, rb) = (root[a], root[b]);
            if ra == rb {
                continue;
            }
            constraints[ra].push((rb, gap));
            indegree[rb] += 1;
        }
    }
    let mut x = vec![0.0_f64; count];
    let mut queue: Vec<usize> = (0..count)
        .filter(|&n| root[n] == n && indegree[n] == 0)
        .collect();
    let mut visited = 0usize;
    while let Some(block) = queue.pop() {
        visited += 1;
        for &(next, gap) in &constraints[block] {
            x[next] = x[next].max(x[block] + gap);
            indegree[next] -= 1;
            if indegree[next] == 0 {
                queue.push(next);
            }
        }
    }
    let roots = (0..count).filter(|&n| root[n] == n).count();
    if visited < roots {
        // 理论上块图无环；防御性回退为逐层紧排。
        return packed(graph, sep);
    }
    (0..count)
        .map(|node| {
            let value = x[root[node]];
            if left { value } else { -value }
        })
        .collect()
}

/// BK 之后的块拉直：把已对齐（同坐标直连）的节点并成刚性块，按块外线段的
/// 加权中位数整体平移，消除平衡步骤留下的“阶梯”；内段（长边链）权重更高，
/// 弱边（回边与反馈支路）权重更低。平移始终保持层内次序与最小间距，且不扩大
/// 整体包络；中位数区间包含当前位置时不动，保留 BK 的对称选择。
pub(crate) fn refine(graph: &Layered, sep: &dyn Separation, xs: &mut [f64]) {
    let count = xs.len();
    if count == 0 {
        return;
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for (node, x) in xs.iter().enumerate() {
        let (lo, hi) = sep.extent(node);
        min = min.min(x - lo);
        max = max.max(x + hi);
    }
    let position = graph.positions();
    let weight = |a: usize, b: usize, edge: usize| -> f64 {
        let (ka, kb) = (graph.nodes[a].kind, graph.nodes[b].kind);
        let long_edge = |kind| matches!(kind, super::layer::Kind::LongEdge(_));
        if graph.edge_weak[edge] {
            0.25
        } else if ka.is_dummy() && kb.is_dummy() {
            2.0
        } else if long_edge(ka) || long_edge(kb) {
            // 跨层长边的端点段：让真实节点优先贴合相邻真实节点，长边链在侧旁拉直。
            0.5
        } else {
            1.0
        }
    };
    for _ in 0..24 {
        // 以当前坐标重建刚性块。
        let mut parent: Vec<usize> = (0..count).collect();
        fn find(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }
        for node in 0..count {
            for &below in &graph.lower[node] {
                if (xs[node] - xs[below]).abs() < 0.01 {
                    let (a, b) = (find(&mut parent, node), find(&mut parent, below));
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
        let mut blocks: Vec<Vec<usize>> = vec![Vec::new(); count];
        for node in 0..count {
            let root = find(&mut parent, node);
            blocks[root].push(node);
        }
        let mut moved = false;
        for root in 0..count {
            let members = &blocks[root];
            if members.is_empty() {
                continue;
            }
            let mut deltas: Vec<(f64, f64)> = Vec::new();
            for &member in members {
                for (adjacent, edges) in [
                    (&graph.upper[member], &graph.upper_edge[member]),
                    (&graph.lower[member], &graph.lower_edge[member]),
                ] {
                    for (&other, &edge) in adjacent.iter().zip(edges) {
                        if find(&mut parent, other) == root {
                            continue;
                        }
                        deltas.push((xs[other] - xs[member], weight(member, other, edge)));
                    }
                }
            }
            if deltas.is_empty() {
                continue;
            }
            deltas.sort_by(|a, b| a.0.total_cmp(&b.0));
            let total: f64 = deltas.iter().map(|d| d.1).sum();
            let mut cumulative = 0.0;
            let mut low = deltas[0].0;
            let mut high = deltas[deltas.len() - 1].0;
            for (index, (delta, w)) in deltas.iter().enumerate() {
                cumulative += w;
                if cumulative >= total / 2.0 - 1e-9 {
                    low = *delta;
                    high = if (cumulative - total / 2.0).abs() < 1e-9 {
                        deltas.get(index + 1).map_or(*delta, |next| next.0)
                    } else {
                        *delta
                    };
                    break;
                }
            }
            let desired = 0.0_f64.clamp(low, high);
            if desired.abs() < 0.01 {
                continue;
            }
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            for &member in members {
                let layer = &graph.layers[graph.nodes[member].layer];
                let index = position[member];
                let (lo_ext, hi_ext) = sep.extent(member);
                lo = lo.max(min + lo_ext - xs[member]);
                hi = hi.min(max - hi_ext - xs[member]);
                if index > 0 {
                    let left = layer[index - 1];
                    lo = lo.max(xs[left] + sep.separation(left, member) - xs[member]);
                }
                if index + 1 < layer.len() {
                    let right = layer[index + 1];
                    hi = hi.min(xs[right] - sep.separation(member, right) - xs[member]);
                }
            }
            if lo > hi + 1e-9 {
                continue;
            }
            let shift = desired.clamp(lo.min(0.0), hi.max(0.0));
            if shift.abs() < 0.01 {
                continue;
            }
            for &member in members {
                xs[member] += shift;
            }
            moved = true;
        }
        if !moved {
            break;
        }
    }
    // 二阶段居中：对于扇出根或汇合点这类具有对称加权中位数区间 `[low, high]` 的刚性块，
    // 沿区间中点柔和拉至其上下游正中（保持直链主轴纹丝不动、严格遵守层内间距与包络）。
    for _ in 0..16 {
        let mut parent: Vec<usize> = (0..count).collect();
        fn find_center(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }
        for node in 0..count {
            for &below in &graph.lower[node] {
                if (xs[node] - xs[below]).abs() < 0.01 {
                    let (a, b) = (
                        find_center(&mut parent, node),
                        find_center(&mut parent, below),
                    );
                    if a != b {
                        parent[a.max(b)] = a.min(b);
                    }
                }
            }
        }
        let mut blocks: Vec<Vec<usize>> = vec![Vec::new(); count];
        for node in 0..count {
            let root = find_center(&mut parent, node);
            blocks[root].push(node);
        }
        let mut max_shift = 0.0_f64;
        for root in 0..count {
            let members = &blocks[root];
            if members.is_empty() {
                continue;
            }
            let mut deltas: Vec<(f64, f64)> = Vec::new();
            for &member in members {
                for (adjacent, edges) in [
                    (&graph.upper[member], &graph.upper_edge[member]),
                    (&graph.lower[member], &graph.lower_edge[member]),
                ] {
                    for (&other, &edge) in adjacent.iter().zip(edges) {
                        if find_center(&mut parent, other) == root {
                            continue;
                        }
                        deltas.push((xs[other] - xs[member], weight(member, other, edge)));
                    }
                }
            }
            if deltas.len() < 2 {
                continue;
            }
            deltas.sort_by(|a, b| a.0.total_cmp(&b.0));
            let total: f64 = deltas.iter().map(|d| d.1).sum();
            let mut cumulative = 0.0;
            let mut low = deltas[0].0;
            let mut high = deltas[deltas.len() - 1].0;
            for (index, (delta, w)) in deltas.iter().enumerate() {
                cumulative += w;
                if cumulative >= total / 2.0 - 1e-9 {
                    low = *delta;
                    high = if (cumulative - total / 2.0).abs() < 1e-9 {
                        deltas.get(index + 1).map_or(*delta, |next| next.0)
                    } else {
                        *delta
                    };
                    break;
                }
            }
            if high - low < 0.05 {
                continue;
            }
            let desired = (low + high) * 0.5;
            if desired.abs() < 0.02 {
                continue;
            }
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            for &member in members {
                let layer = &graph.layers[graph.nodes[member].layer];
                let index = position[member];
                let (lo_ext, hi_ext) = sep.extent(member);
                lo = lo.max(min + lo_ext - xs[member]);
                hi = hi.min(max - hi_ext - xs[member]);
                if index > 0 {
                    let left = layer[index - 1];
                    lo = lo.max(xs[left] + sep.separation(left, member) - xs[member]);
                }
                if index + 1 < layer.len() {
                    let right = layer[index + 1];
                    hi = hi.min(xs[right] - sep.separation(member, right) - xs[member]);
                }
            }
            if lo > hi + 1e-9 {
                continue;
            }
            let shift = (desired * 0.75).clamp(lo.min(0.0), hi.max(0.0));
            if shift.abs() < 0.02 {
                continue;
            }
            for &member in members {
                xs[member] += shift;
            }
            max_shift = max_shift.max(shift.abs());
        }
        if max_shift < 0.05 {
            break;
        }
    }
}

/// 每层独立紧排（左对齐），仅作防御性回退。
pub(crate) fn packed(graph: &Layered, sep: &dyn Separation) -> Vec<f64> {
    let mut xs = vec![0.0; graph.nodes.len()];
    for layer in &graph.layers {
        let mut cursor = 0.0;
        for (index, &node) in layer.iter().enumerate() {
            if index > 0 {
                cursor += sep.separation(layer[index - 1], node);
            }
            xs[node] = cursor;
        }
    }
    xs
}
