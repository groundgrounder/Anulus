//! Phase 3 · 含虚拟节点的逐层交叉最小化。
//!
//! 真实节点、长边虚拟节点、标签虚拟节点与反转回边全部参与：双向重心扫描后
//! 做相邻贪心交换直至不动点，保留全程最优序；小层再以有界穷举保底。

use super::layer::{Kind, Layered};

/// 返回 `(初始交叉数, 最终交叉数)`；初始交叉数以构建时的插入序计。
/// 以插入序为首个起点，并用固定种子的确定性重排做有限次重启，保留全局最优。
pub(crate) fn minimize(graph: &mut Layered) -> (usize, usize) {
    let restarts = if graph.nodes.len() <= 80 {
        16
    } else if graph.nodes.len() <= 240 {
        6
    } else {
        2
    };
    minimize_with(graph, restarts)
}

/// 宽度自适应迭代中的快速排序：只从当前序做一轮扫描。
pub(crate) fn minimize_quick(graph: &mut Layered) -> (usize, usize) {
    minimize_with(graph, 1)
}

fn layout_tie_cost(graph: &Layered, position: &[usize]) -> f64 {
    let mut sum = 0.0;
    for layer in 0..graph.layers.len().saturating_sub(1) {
        let lu = graph.layers[layer].len().max(1) as f64;
        let lv = graph.layers[layer + 1].len().max(1) as f64;
        for &u in &graph.layers[layer] {
            let pu = (position[u] as f64 + 0.5) / lu;
            for &v in &graph.lower[u] {
                let pv = (position[v] as f64 + 0.5) / lv;
                sum += (pu - pv).abs();
            }
        }
    }
    // 交叉数打平时：
    // 1) 同端点对的平行/双向长边保持同侧成对，不拆到真实卡片两侧；
    // 2) 避免把带标签长边夹在两侧长边中间（三明治夹心挤压标签空间）。
    let endpoints = |node: usize| -> Option<(usize, usize)> {
        let Kind::LongEdge(e) = graph.nodes[node].kind else {
            return None;
        };
        let chain = graph.chains[e].as_ref()?;
        Some((chain[0], *chain.last()?))
    };
    for nodes in &graph.layers {
        let n = nodes.len();
        for i in 0..n {
            let Some(ep_i) = endpoints(nodes[i]) else {
                continue;
            };
            if i > 0
                && i + 1 < n
                && matches!(graph.nodes[nodes[i - 1]].kind, Kind::LongEdge(_))
                && matches!(graph.nodes[nodes[i + 1]].kind, Kind::LongEdge(_))
                && let Kind::LongEdge(e) = graph.nodes[nodes[i]].kind
                && graph.edge_labeled[e]
            {
                sum += 0.6;
            }
            for j in i + 1..n {
                if endpoints(nodes[j]) == Some(ep_i) {
                    let has_real_between =
                        (i + 1..j).any(|k| matches!(graph.nodes[nodes[k]].kind, Kind::Real(_)));
                    if has_real_between {
                        sum += 2.5;
                    }
                }
            }
        }
    }
    sum
}

fn normalized_span(graph: &Layered) -> f64 {
    let position = graph.positions();
    layout_tie_cost(graph, &position)
}

fn minimize_with(graph: &mut Layered, restarts: usize) -> (usize, usize) {
    let initial = total_crossings(graph);
    if graph.layers.len() < 2 {
        return (initial, initial);
    }
    let start = graph.layers.clone();
    let mut best = start.clone();
    let mut best_count = initial;
    let mut best_span = normalized_span(graph);
    for restart in 0..restarts {
        if best_count == 0 && restart > 0 {
            break;
        }
        graph.layers = start.clone();
        if restart == 1 {
            for layer in &mut graph.layers {
                layer.reverse();
            }
        } else if restart > 1 {
            let mut seed = 0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(restart as u64 + 1);
            for layer in &mut graph.layers {
                for index in (1..layer.len()).rev() {
                    seed = seed
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    let other = (seed >> 33) as usize % (index + 1);
                    layer.swap(index, other);
                }
            }
        }
        let mut local_best = graph.layers.clone();
        let mut local_count = total_crossings(graph);
        let mut local_span = normalized_span(graph);
        let mut stale = 0;
        for iteration in 0..32 {
            sweep(graph, iteration % 2 == 0);
            transpose(graph);
            let count = total_crossings(graph);
            let span = normalized_span(graph);
            if count < local_count || (count == local_count && span + 1e-6 < local_span) {
                local_count = count;
                local_span = span;
                local_best = graph.layers.clone();
                stale = 0;
            } else {
                stale += 1;
            }
            if local_count == 0 || stale >= 6 {
                break;
            }
        }
        if local_count < best_count || (local_count == best_count && local_span + 1e-6 < best_span)
        {
            best_count = local_count;
            best_span = local_span;
            best = local_best;
        }
    }
    graph.layers = best;
    if best_count > 0 && graph.nodes.len() <= 240 {
        exact_polish(graph);
    }
    let final_count = total_crossings(graph);
    (initial, final_count)
}

/// 相邻两层之间按直线模型统计的交叉数（树状数组计逆序对，O(E log V)）。
pub(crate) fn bilayer_crossings(graph: &Layered, position: &[usize], layer: usize) -> usize {
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for &node in &graph.layers[layer] {
        for &below in &graph.lower[node] {
            pairs.push((position[node], position[below]));
        }
    }
    if pairs.len() < 2 {
        return 0;
    }
    pairs.sort_unstable();
    let size = graph.layers.get(layer + 1).map_or(0, Vec::len) + 1;
    let mut tree = vec![0usize; size + 1];
    let mut count = 0;
    let mut seen = 0usize;
    // 同一上端的线段互不交叉：按上端分组，先统计、后插入。
    let mut index = 0;
    while index < pairs.len() {
        let mut end = index;
        while end < pairs.len() && pairs[end].0 == pairs[index].0 {
            end += 1;
        }
        for pair in &pairs[index..end] {
            // 已插入且下端严格大于当前下端的线段数。
            let mut not_greater = 0;
            let mut cursor = pair.1 + 1;
            while cursor > 0 {
                not_greater += tree[cursor];
                cursor -= 1usize << cursor.trailing_zeros();
            }
            count += seen - not_greater;
        }
        for pair in &pairs[index..end] {
            let mut cursor = pair.1 + 1;
            while cursor <= size {
                tree[cursor] += 1;
                cursor += 1usize << cursor.trailing_zeros();
            }
            seen += 1;
        }
        index = end;
    }
    count
}

pub(crate) fn total_crossings(graph: &Layered) -> usize {
    let position = graph.positions();
    (0..graph.layers.len().saturating_sub(1))
        .map(|layer| bilayer_crossings(graph, &position, layer))
        .sum()
}

/// 一次重心扫描；无相邻节点的元素保持原槽位不动。
fn sweep(graph: &mut Layered, down: bool) {
    let mut position = graph.positions();
    let count = graph.layers.len();
    let order: Vec<usize> = if down {
        (1..count).collect()
    } else {
        (0..count - 1).rev().collect()
    };
    for layer in order {
        let current = graph.layers[layer].clone();
        let mut movable: Vec<(f64, usize, usize)> = Vec::new();
        let mut fixed = vec![false; current.len()];
        for (slot, &node) in current.iter().enumerate() {
            let neighbors = if down {
                &graph.upper[node]
            } else {
                &graph.lower[node]
            };
            if neighbors.is_empty() {
                fixed[slot] = true;
                continue;
            }
            let sum: f64 = neighbors.iter().map(|n| position[*n] as f64).sum();
            movable.push((sum / neighbors.len() as f64, slot, node));
        }
        movable.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut next = movable.into_iter();
        let reordered: Vec<usize> = current
            .iter()
            .enumerate()
            .map(|(slot, &node)| {
                if fixed[slot] {
                    node
                } else {
                    next.next().map(|(_, _, node)| node).unwrap_or(node)
                }
            })
            .collect();
        for (index, node) in reordered.iter().enumerate() {
            position[*node] = index;
        }
        graph.layers[layer] = reordered;
    }
}

/// `left` 位于 `right` 左侧时两者与相邻层产生的交叉数。
fn pair_crossings(graph: &Layered, position: &[usize], left: usize, right: usize) -> usize {
    let mut count = 0;
    for adjacency in [&graph.upper, &graph.lower] {
        for &a in &adjacency[left] {
            for &b in &adjacency[right] {
                if position[a] > position[b] {
                    count += 1;
                }
            }
        }
    }
    count
}

/// 相邻贪心交换直至不动点。
fn transpose(graph: &mut Layered) {
    let mut position = graph.positions();
    for _ in 0..16 {
        let mut improved = false;
        for layer in 0..graph.layers.len() {
            for index in 0..graph.layers[layer].len().saturating_sub(1) {
                let left = graph.layers[layer][index];
                let right = graph.layers[layer][index + 1];
                let keep = pair_crossings(graph, &position, left, right);
                let swap = pair_crossings(graph, &position, right, left);
                if swap < keep {
                    graph.layers[layer].swap(index, index + 1);
                    position[left] = index + 1;
                    position[right] = index;
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
}

fn local_crossings(graph: &Layered, position: &[usize], layer: usize) -> usize {
    let mut count = 0;
    if layer > 0 {
        count += bilayer_crossings(graph, position, layer - 1);
    }
    if layer + 1 < graph.layers.len() {
        count += bilayer_crossings(graph, position, layer);
    }
    count
}

/// 小层有界穷举：在相邻层固定时取交叉最少的排列，平局保持原序。
fn exact_polish(graph: &mut Layered) {
    for _ in 0..3 {
        let mut improved = false;
        for layer in 0..graph.layers.len() {
            let size = graph.layers[layer].len();
            if !(2..=6).contains(&size) {
                continue;
            }
            let mut position = graph.positions();
            let original = graph.layers[layer].clone();
            let mut best = original.clone();
            let mut best_count = local_crossings(graph, &position, layer);
            let mut best_tie = layout_tie_cost(graph, &position);
            let mut indices: Vec<usize> = (0..size).collect();
            let mut permutations = Vec::new();
            permute(&mut indices, 0, &mut permutations);
            for permutation in permutations {
                let candidate: Vec<usize> = permutation.iter().map(|i| original[*i]).collect();
                for (index, node) in candidate.iter().enumerate() {
                    position[*node] = index;
                }
                let count = local_crossings(graph, &position, layer);
                if count > best_count {
                    continue;
                }
                graph.layers[layer] = candidate.clone();
                let tie = layout_tie_cost(graph, &position);
                if count < best_count || tie + 1e-6 < best_tie {
                    best_count = count;
                    best_tie = tie;
                    best = candidate;
                }
            }
            graph.layers[layer] = original.clone();
            if best != original {
                graph.layers[layer] = best;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
}

fn permute(values: &mut [usize], start: usize, output: &mut Vec<Vec<usize>>) {
    if start == values.len() {
        output.push(values.to_vec());
        return;
    }
    for index in start..values.len() {
        values.swap(start, index);
        permute(values, start + 1, output);
        values.swap(start, index);
    }
}
