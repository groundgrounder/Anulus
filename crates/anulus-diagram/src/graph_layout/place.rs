//! 节点放置：分层换行、LR 容器 band 与分支成组。

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn place_nodes(
    graph: &Graph,
    order: &[Vec<usize>],
    ranks: &[usize],
    accepted: &[bool],
    boxes: &mut [BoxedNode],
    available: f64,
    outer: f64,
    container_members: bool,
    label_widths: &[Option<f64>],
) -> (f64, Vec<usize>) {
    let mut groups = vec![0; boxes.len()];
    if container_members && graph.direction == Direction::LeftToRight {
        return place_lr_container_nodes(
            graph,
            order,
            ranks,
            accepted,
            boxes,
            available,
            outer,
            label_widths,
        );
    }
    if matches!(
        graph.direction,
        Direction::LeftToRight | Direction::RightToLeft
    ) {
        return place_horizontal(graph, order, ranks, boxes, available, outer, label_widths);
    }
    if available >= 240.0
        && let Some((height, bands)) = place_branches(graph, ranks, boxes, available, label_widths)
    {
        return (height, bands);
    }
    let mut rows = Vec::<Vec<usize>>::new();
    for rank in order {
        let mut row = Vec::new();
        let mut used = 0.0;
        for node in rank {
            let need = boxes[*node].rect.width + if row.is_empty() { 0.0 } else { NODE_GAP };
            if !row.is_empty() && used + need > available {
                rows.push(std::mem::take(&mut row));
                used = 0.0;
            }
            used += boxes[*node].rect.width + if row.is_empty() { 0.0 } else { NODE_GAP };
            row.push(*node);
        }
        if !row.is_empty() {
            rows.push(row);
        }
    }
    if graph.direction == Direction::BottomToTop {
        rows.reverse();
    }
    let mut row_of = vec![0usize; boxes.len()];
    for (group, row) in rows.iter().enumerate() {
        for &node in row {
            row_of[node] = group;
        }
    }
    let mut y = outer;
    for (group, row) in rows.iter().enumerate() {
        let height = row
            .iter()
            .map(|node| boxes[*node].rect.height)
            .fold(0.0, f64::max);
        let total = row.iter().map(|node| boxes[*node].rect.width).sum::<f64>()
            + NODE_GAP * row.len().saturating_sub(1) as f64;
        let mut x = outer + (available - total).max(0.0) / 2.0;
        for node in row {
            boxes[*node].rect.x = x;
            boxes[*node].rect.y = y + (height - boxes[*node].rect.height) / 2.0;
            groups[*node] = group;
            x += boxes[*node].rect.width + NODE_GAP;
        }
        y += height;
        if group + 1 < rows.len() {
            y += tb_row_gap(graph, &row_of, group, available, label_widths);
        }
    }
    // 同高的反馈支路放在主干右侧；主干保持一条竖直阅读轴。
    for edge in &graph.edges {
        if edge.from == edge.to || ranks[edge.from] != ranks[edge.to] {
            continue;
        }
        let from = boxes[edge.from].rect;
        let to = boxes[edge.to].rect;
        let dx = from.x + from.width / 2.0 - (outer + available / 2.0);
        if dx < 0.0 && to.x + to.width - dx < outer + available {
            let moved = boxes
                .iter()
                .map(|boxed| {
                    boxed.rect.width < from.width * 1.2
                        && (boxed.rect.x + boxed.rect.width / 2.0 - (outer + available / 2.0)).abs()
                            < 1.0
                })
                .collect::<Vec<_>>();
            let clear = boxes.iter().enumerate().all(|(i, boxed)| {
                if !moved[i] {
                    return true;
                }
                let candidate = Rect {
                    x: boxed.rect.x + dx,
                    ..boxed.rect
                };
                candidate.x >= outer
                    && boxes.iter().enumerate().all(|(j, other)| {
                        i == j
                            || moved[j]
                            || !candidate.intersects(Rect {
                                x: other.rect.x - 8.0,
                                y: other.rect.y - 8.0,
                                width: other.rect.width + 16.0,
                                height: other.rect.height + 16.0,
                            })
                    })
            });
            // 反馈支路不能把其它层的主干推入同层相邻节点。
            if clear {
                for (boxed, moved) in boxes.iter_mut().zip(moved) {
                    if moved {
                        boxed.rect.x += dx;
                    }
                }
            }
        }
    }
    (y + outer, groups)
}

/// TB/BT 相邻物理层间的按需动态层距：无边标签或单标签稀疏层隙维持原有紧凑 `rank_gap`，
/// 仅在存在多条带标签边（含平行/双向/汇合）的密集层隙按标签层数与尺寸增高并设上限。
fn tb_row_gap(
    graph: &Graph,
    row_of: &[usize],
    gap: usize,
    available: f64,
    label_widths: &[Option<f64>],
) -> f64 {
    let base = rank_gap(graph);
    let mut direct_labeled = 0usize;
    let mut cross_labeled = 0usize;
    let mut direct_total = 0usize;
    let mut has_backward_direct = false;
    let mut direct_pill_sum = 0.0_f64;
    let mut pair_labeled = BTreeMap::<(usize, usize), usize>::new();
    let mut node_labeled = HashMap::<usize, usize>::new();

    for (index, edge) in graph.edges.iter().enumerate() {
        if !edge.visible || edge.from == edge.to {
            continue;
        }
        let r_from = row_of[edge.from];
        let r_to = row_of[edge.to];
        if r_from == r_to {
            continue;
        }
        let lo = r_from.min(r_to);
        let hi = r_from.max(r_to);
        if !(lo <= gap && hi > gap) {
            continue;
        }
        let direct = lo == gap && hi == gap + 1;
        if direct {
            direct_total += 1;
        }
        if let Some(width) = label_widths[index] {
            cross_labeled += 1;
            if direct {
                direct_labeled += 1;
                direct_pill_sum += width + theme::EDGE_LABEL_PAD_X * 2.0 + 18.0;
                if r_from > r_to {
                    has_backward_direct = true;
                }
                let pair = (edge.from.min(edge.to), edge.from.max(edge.to));
                *pair_labeled.entry(pair).or_default() += 1;
                *node_labeled.entry(edge.from).or_default() += 1;
                *node_labeled.entry(edge.to).or_default() += 1;
            }
        }
    }

    // 稀疏层隙（无标签或最多 1 条带标签边穿过）严格保持原有紧凑层距。
    if cross_labeled <= 1 && direct_labeled <= 1 {
        return base;
    }
    if direct_labeled == 0 {
        return base.max(RANK_GAP_DENSE);
    }

    let max_pair = pair_labeled.values().copied().max().unwrap_or(0);
    let max_node = node_labeled.values().copied().max().unwrap_or(0);
    let usable_w = (available * 0.88).max(80.0);
    let width_tiers = (direct_pill_sum / usable_w).ceil().max(1.0) as usize;
    let density_tiers = if direct_labeled >= 4 {
        direct_labeled.div_ceil(2)
    } else {
        1
    };
    let tiers = width_tiers
        .max(max_pair)
        .max(max_node.div_ceil(2))
        .max(density_tiers)
        .clamp(1, 5);
    let end_pad = if has_backward_direct { 34.0 } else { 28.0 };
    let per_tier = EDGE_LABEL_HEIGHT + 12.0;
    let extra_lanes = direct_total.saturating_sub(3) as f64 * 4.0;
    let needed = end_pad + tiers as f64 * per_tier + extra_lanes;
    let cap = if available < 240.0 { 160.0 } else { 220.0 };
    base.max(needed).min(cap)
}

/// 普通 LR/RL 列距下限。
const COLUMN_GAP: f64 = 32.0;
/// 互不相连的弱连通分量之间的纵向间距。
const COMPONENT_GAP: f64 = 40.0;
/// 标签胶囊两侧为箭头与端点短段保留的余量。
const LABEL_ARROW_ROOM: f64 = 28.0;
/// 水平分带动态规划列数阈值；超过后切换至贪心 + 二分快速分带，避免 `O(n⁴)` 退化。
const FAST_BAND_THRESHOLD: usize = 64;

fn band_span(widths: &[f64], gaps: &[f64], range: &std::ops::Range<usize>) -> f64 {
    if range.is_empty() {
        return 0.0;
    }
    widths[range.clone()].iter().sum::<f64>()
        + gaps[range.start..range.end.saturating_sub(1)]
            .iter()
            .sum::<f64>()
}

fn greedy_band_count(widths: &[f64], gaps: &[f64], limit: f64) -> usize {
    if widths.is_empty() {
        return 0;
    }
    let mut bands = 1usize;
    let mut cur = widths[0];
    for i in 1..widths.len() {
        let next = cur + gaps[i - 1] + widths[i];
        if next <= limit {
            cur = next;
        } else {
            bands += 1;
            cur = widths[i];
        }
    }
    bands
}

fn greedy_band_ranges(widths: &[f64], gaps: &[f64], limit: f64) -> Vec<std::ops::Range<usize>> {
    if widths.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0usize;
    let mut cur = widths[0];
    for i in 1..widths.len() {
        let next = cur + gaps[i - 1] + widths[i];
        if next <= limit {
            cur = next;
        } else {
            ranges.push(start..i);
            start = i;
            cur = widths[i];
        }
    }
    ranges.push(start..widths.len());
    ranges
}

/// 大规模水平列集的快速分带：先贪心求不超宽的最小带数，再二分收紧每带宽度以保持行长均衡。
fn partition_bands_fast(
    widths: &[f64],
    gaps: &[f64],
    available: f64,
    min_bands: usize,
) -> Vec<std::ops::Range<usize>> {
    let n = widths.len();
    if n == 0 {
        return Vec::new();
    }
    let limit_hi = available + 0.01;
    let fit = greedy_band_ranges(widths, gaps, limit_hi);
    let target_k = fit.len().max(min_bands).min(n);
    if target_k >= n {
        return (0..n).map(|i| i..i + 1).collect();
    }
    if target_k <= 1 {
        return fit;
    }
    let mut hi = fit
        .iter()
        .filter(|range| range.len() > 1)
        .map(|range| band_span(widths, gaps, range))
        .fold(0.0_f64, f64::max)
        .min(limit_hi);
    let mut lo = widths
        .iter()
        .copied()
        .filter(|&w| w <= limit_hi)
        .fold(0.0_f64, f64::max)
        .min(hi);
    if hi <= lo + 0.01 {
        return fit;
    }
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if greedy_band_count(widths, gaps, mid) <= target_k {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    greedy_band_ranges(widths, gaps, hi)
}

/// 弱连通分量编号（含隐形排序边），按各分量首个节点的源码顺序编号。
pub(super) fn weak_components(graph: &Graph, count: usize) -> (Vec<usize>, usize) {
    let mut parent: Vec<usize> = (0..count).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for edge in &graph.edges {
        let (a, b) = (find(&mut parent, edge.from), find(&mut parent, edge.to));
        if a != b {
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut ids = vec![usize::MAX; count];
    let mut component = vec![0; count];
    let mut next = 0;
    for (node, slot) in component.iter_mut().enumerate() {
        let root = find(&mut parent, node);
        if ids[root] == usize::MAX {
            ids[root] = next;
            next += 1;
        }
        *slot = ids[root];
    }
    (component, next)
}

/// 普通 LR/RL：各弱连通分量独立分列、折行并纵向堆叠，互不相连的链条绝不交错。
fn place_horizontal(
    graph: &Graph,
    order: &[Vec<usize>],
    ranks: &[usize],
    boxes: &mut [BoxedNode],
    available: f64,
    outer: f64,
    label_widths: &[Option<f64>],
) -> (f64, Vec<usize>) {
    let mut groups = vec![0; boxes.len()];
    let (component, count) = weak_components(graph, boxes.len());
    let mut y = outer;
    let mut band_base = 0;
    for id in 0..count {
        let columns: Vec<Vec<usize>> = order
            .iter()
            .map(|rank| {
                rank.iter()
                    .copied()
                    .filter(|node| component[*node] == id)
                    .collect::<Vec<_>>()
            })
            .filter(|rank| !rank.is_empty())
            .collect();
        if columns.is_empty() {
            continue;
        }
        let (bottom, bands) = place_horizontal_component(
            graph,
            &columns,
            ranks,
            boxes,
            available,
            outer,
            y,
            label_widths,
            &mut groups,
            band_base,
        );
        band_base += bands;
        y = bottom + COMPONENT_GAP;
    }
    (y - COMPONENT_GAP + outer, groups)
}

#[allow(clippy::too_many_arguments)]
fn place_horizontal_component(
    graph: &Graph,
    columns: &[Vec<usize>],
    ranks: &[usize],
    boxes: &mut [BoxedNode],
    available: f64,
    outer: f64,
    top: f64,
    label_widths: &[Option<f64>],
    groups: &mut [usize],
    band_base: usize,
) -> (f64, usize) {
    let widths: Vec<f64> = columns
        .iter()
        .map(|column| {
            column
                .iter()
                .map(|node| boxes[*node].rect.width)
                .fold(0.0, f64::max)
        })
        .collect();
    let mut column_of = HashMap::new();
    for (index, column) in columns.iter().enumerate() {
        for node in column {
            column_of.insert(*node, index);
        }
    }
    // gaps[i] 为第 i 列与第 i+1 列之间的列距（O(E + n) 预计算相邻列最宽标签）。
    let mut adj_widest = vec![0.0_f64; columns.len()];
    for (edge, label_width) in graph.edges.iter().zip(label_widths) {
        let Some(width) = *label_width else {
            continue;
        };
        let (Some(&a), Some(&b)) = (column_of.get(&edge.from), column_of.get(&edge.to)) else {
            continue;
        };
        if a.abs_diff(b) == 1 {
            let slot = a.min(b);
            adj_widest[slot] = adj_widest[slot].max(width);
        }
    }
    let gaps: Vec<f64> = (0..columns.len())
        .map(|i| {
            if i + 1 >= columns.len() || adj_widest[i] <= 0.0 {
                COLUMN_GAP
            } else {
                (adj_widest[i] + theme::EDGE_LABEL_PAD_X * 2.0 + LABEL_ARROW_ROOM)
                    .max(COLUMN_GAP)
                    .min((available * 0.5).max(COLUMN_GAP))
            }
        })
        .collect();
    let span = |range: &std::ops::Range<usize>| band_span(&widths, &gaps, range);
    let min_k = columns.len().div_ceil(4).max(1);
    let ranges = if columns.len() > FAST_BAND_THRESHOLD {
        partition_bands_fast(&widths, &gaps, available, min_k)
    } else {
        let weights: Vec<f64> = widths.iter().zip(&gaps).map(|(w, g)| w + g).collect();
        let mut k = min_k;
        loop {
            let ranges = crate::partition(&weights, k);
            if ranges.iter().all(|range| span(range) <= available + 0.01) || k == columns.len() {
                break ranges;
            }
            k += 1;
        }
    };
    let band_of_column: Vec<usize> = {
        let mut result = vec![0; columns.len()];
        for (band, range) in ranges.iter().enumerate() {
            for column in range.clone() {
                result[column] = band;
            }
        }
        result
    };
    let mut y = top;
    let band_count = ranges.len();
    for (band, range) in ranges.into_iter().enumerate() {
        let total = span(&range);
        let mut x = outer + (available - total).max(0.0) / 2.0;
        let visual: Vec<usize> = if graph.direction == Direction::RightToLeft {
            range.clone().rev().collect()
        } else {
            range.clone().collect()
        };
        for (position, &index) in visual.iter().enumerate() {
            let mut node_y = y;
            for node in &columns[index] {
                boxes[*node].rect.x = x + (widths[index] - boxes[*node].rect.width) / 2.0;
                boxes[*node].rect.y = node_y;
                groups[*node] = band_base + band;
                node_y += boxes[*node].rect.height + COLUMN_GAP;
            }
            if let Some(next) = visual.get(position + 1) {
                x += widths[index] + gaps[index.min(*next)];
            }
        }
        align_band_centers(graph, columns, &column_of, ranks, boxes, range.clone(), y);
        let bottom = range
            .clone()
            .flat_map(|index| columns[index].iter())
            .map(|node| boxes[*node].rect.y + boxes[*node].rect.height)
            .fold(y, f64::max);
        // 跨带边越多，带间走廊越宽，为每条跨带边留出独立水平泳道。
        let crossing: Vec<usize> = graph
            .edges
            .iter()
            .enumerate()
            .filter(|(_, edge)| {
                let (Some(a), Some(b)) = (column_of.get(&edge.from), column_of.get(&edge.to))
                else {
                    return false;
                };
                let (a, b) = (band_of_column[*a], band_of_column[*b]);
                a.min(b) <= band && a.max(b) > band
            })
            .map(|(index, _)| index)
            .collect();
        let labelled = crossing.iter().any(|index| label_widths[*index].is_some());
        let gap = LR_BAND_GAP.max(
            16.0 + 12.0 * crossing.len() as f64
                + if labelled {
                    EDGE_LABEL_HEIGHT + 8.0
                } else {
                    0.0
                },
        );
        y = if band + 1 < band_count {
            bottom + gap
        } else {
            bottom
        };
    }
    (y, band_count)
}

/// band 内按列从左到右把子节点对齐到上游父节点中心，再把只连下游的源节点
/// 反向对齐到其子节点中心；同列始终保持原次序且不重叠。
fn align_band_centers(
    graph: &Graph,
    columns: &[Vec<usize>],
    column_of: &HashMap<usize, usize>,
    ranks: &[usize],
    boxes: &mut [BoxedNode],
    range: std::ops::Range<usize>,
    top: f64,
) {
    let in_band = |node: usize| column_of.get(&node).is_some_and(|c| range.contains(c));
    let center =
        |boxes: &[BoxedNode], node: usize| boxes[node].rect.y + boxes[node].rect.height / 2.0;
    for index in range.clone() {
        let mut next_y = top;
        for &node in &columns[index] {
            let parents: Vec<f64> = graph
                .edges
                .iter()
                .filter(|edge| {
                    edge.to == node
                        && edge.from != node
                        && in_band(edge.from)
                        && column_of[&edge.from] < index
                        && ranks[edge.from] <= ranks[node]
                })
                .map(|edge| center(boxes, edge.from))
                .collect();
            let desired = if parents.is_empty() {
                boxes[node].rect.y
            } else {
                parents.iter().sum::<f64>() / parents.len() as f64 - boxes[node].rect.height / 2.0
            };
            boxes[node].rect.y = desired.max(next_y);
            next_y = boxes[node].rect.y + boxes[node].rect.height + COLUMN_GAP;
        }
    }
    for index in range.clone().rev() {
        let column = &columns[index];
        for (position, &node) in column.iter().enumerate() {
            let has_parent = graph.edges.iter().any(|edge| {
                edge.to == node
                    && edge.from != node
                    && in_band(edge.from)
                    && column_of[&edge.from] < index
            });
            if has_parent {
                continue;
            }
            let children: Vec<f64> = graph
                .edges
                .iter()
                .filter(|edge| {
                    edge.from == node
                        && edge.to != node
                        && in_band(edge.to)
                        && column_of[&edge.to] > index
                })
                .map(|edge| center(boxes, edge.to))
                .collect();
            if children.is_empty() {
                continue;
            }
            let height = boxes[node].rect.height;
            let lower = if position == 0 {
                top
            } else {
                let above = boxes[column[position - 1]].rect;
                above.y + above.height + COLUMN_GAP
            };
            let upper = column.get(position + 1).map_or(f64::INFINITY, |below| {
                boxes[*below].rect.y - COLUMN_GAP - height
            });
            if upper < lower {
                continue;
            }
            let desired = children.iter().sum::<f64>() / children.len() as f64 - height / 2.0;
            boxes[node].rect.y = desired.clamp(lower, upper);
        }
    }
}

/// 顶层 LR 容器的成员按宽度选择最少连续 band；所有 band 共用同一列起点。
#[allow(clippy::too_many_arguments)]
fn place_lr_container_nodes(
    graph: &Graph,
    order: &[Vec<usize>],
    ranks: &[usize],
    accepted: &[bool],
    boxes: &mut [BoxedNode],
    available: f64,
    outer: f64,
    label_widths: &[Option<f64>],
) -> (f64, Vec<usize>) {
    let mut groups = vec![0; boxes.len()];
    if order.is_empty() {
        return (outer * 2.0, groups);
    }
    let widths = order
        .iter()
        .map(|rank| {
            rank.iter()
                .map(|node| boxes[*node].rect.width)
                .fold(0.0, f64::max)
        })
        .collect::<Vec<_>>();
    // 单带在温和收窄列距（仍 >= 15px）即可排下时保持 1 带水平汇合，避免被一刀切折成多行蛇形。
    let single_sum: f64 = widths.iter().sum();
    let gaps = order.len().saturating_sub(1);
    let col_gap = if gaps > 0 && single_sum + NODE_GAP * gaps as f64 <= available + 0.01 {
        NODE_GAP
    } else if gaps > 0
        && available >= 320.0
        && single_sum + LR_COMPACT_GAP * gaps as f64 <= available + 0.01
    {
        ((available - single_sum) / gaps as f64).clamp(LR_COMPACT_GAP, NODE_GAP)
    } else {
        NODE_GAP
    };
    let band_width = |range: &std::ops::Range<usize>| {
        widths[range.clone()].iter().sum::<f64>() + col_gap * range.len().saturating_sub(1) as f64
    };
    let ranges = if order.len() > FAST_BAND_THRESHOLD {
        let uniform_gaps = vec![col_gap; order.len()];
        partition_bands_fast(&widths, &uniform_gaps, available, 1)
    } else {
        let weights = widths
            .iter()
            .map(|width| width + col_gap)
            .collect::<Vec<_>>();
        let mut band_count = 1usize;
        loop {
            let ranges = crate::partition(&weights, band_count);
            if ranges
                .iter()
                .all(|range| band_width(range) <= available + 0.01)
                || band_count == order.len()
            {
                break ranges;
            }
            band_count += 1;
        }
    };
    let widest = ranges.iter().map(&band_width).fold(0.0, f64::max);
    let origin = outer + (available - widest).max(0.0) / 2.0;
    let band_count = ranges.len();
    let mut band_of_rank = vec![0usize; order.len()];
    for (band, range) in ranges.iter().enumerate() {
        for rank in range.clone() {
            band_of_rank[rank] = band;
        }
    }
    let mut top = outer;
    for (band, range) in ranges.iter().enumerate() {
        let mut x = origin;
        for rank in range.clone() {
            let mut node_y = top;
            for node in &order[rank] {
                boxes[*node].rect.x = x + (widths[rank] - boxes[*node].rect.width) / 2.0;
                boxes[*node].rect.y = node_y;
                groups[*node] = band;
                node_y += boxes[*node].rect.height + NODE_GAP;
            }
            x += widths[rank] + col_gap;
        }

        // 先按 rank 从左到右设定汇点的垂直中心，再在同一列内消解重叠。
        for rank in range.clone() {
            let mut next_y = top;
            for node in &order[rank] {
                let parents = graph
                    .edges
                    .iter()
                    .enumerate()
                    .filter(|(index, edge)| {
                        accepted[*index]
                            && edge.to == *node
                            && edge.from != *node
                            && ranks[edge.from] < rank
                            && groups[edge.from] == band
                    })
                    .map(|(_, edge)| {
                        let rect = boxes[edge.from].rect;
                        rect.y + rect.height / 2.0
                    })
                    .collect::<Vec<_>>();
                let desired_top = if parents.is_empty() {
                    boxes[*node].rect.y
                } else {
                    parents.iter().sum::<f64>() / parents.len() as f64
                        - boxes[*node].rect.height / 2.0
                };
                boxes[*node].rect.y = desired_top.max(next_y);
                next_y = boxes[*node].rect.y + boxes[*node].rect.height + NODE_GAP;
            }
        }
        // 反向垂直居中：无同带前驱且仅连向下一列唯一单卡节点的源卡对齐子节点中心，
        // 消除不等高主干首列产生的无谓斜坠折线。
        for rank in range.clone().rev() {
            let column = &order[rank];
            for (position, &node) in column.iter().enumerate() {
                let has_parent = graph.edges.iter().enumerate().any(|(index, edge)| {
                    accepted[index]
                        && edge.to == node
                        && edge.from != node
                        && ranks[edge.from] < rank
                        && groups[edge.from] == band
                });
                if has_parent {
                    continue;
                }
                let mut children: Vec<usize> = graph
                    .edges
                    .iter()
                    .enumerate()
                    .filter(|(index, edge)| {
                        accepted[*index]
                            && edge.from == node
                            && edge.to != node
                            && ranks[edge.to] > rank
                            && groups[edge.to] == band
                    })
                    .map(|(_, edge)| edge.to)
                    .collect();
                children.sort_unstable();
                children.dedup();
                if children.len() != 1 {
                    continue;
                }
                let child = children[0];
                let child_rank = ranks[child];
                if child_rank != rank + 1 || order[child_rank].len() != 1 {
                    continue;
                }
                let height = boxes[node].rect.height;
                let lower = if position == 0 {
                    top
                } else {
                    let above = boxes[column[position - 1]].rect;
                    above.y + above.height + NODE_GAP
                };
                let upper = column.get(position + 1).map_or(f64::INFINITY, |below| {
                    boxes[*below].rect.y - NODE_GAP - height
                });
                if upper < lower {
                    continue;
                }
                let child_rect = boxes[child].rect;
                let desired = child_rect.y + child_rect.height / 2.0 - height / 2.0;
                boxes[node].rect.y = desired.clamp(lower, upper);
            }
        }
        let bottom = boxes
            .iter()
            .zip(&groups)
            .filter(|(_, group)| **group == band)
            .map(|(node, _)| node.rect.y + node.rect.height)
            .fold(top, f64::max);
        let crossing: Vec<usize> = graph
            .edges
            .iter()
            .enumerate()
            .filter(|(_, edge)| {
                let a = band_of_rank[ranks[edge.from]];
                let b = band_of_rank[ranks[edge.to]];
                a.min(b) <= band && a.max(b) > band
            })
            .map(|(index, _)| index)
            .collect();
        let labelled = crossing.iter().any(|index| label_widths[*index].is_some());
        let gap = LR_BAND_GAP.max(
            16.0 + 12.0 * crossing.len() as f64
                + if labelled {
                    EDGE_LABEL_HEIGHT + 8.0
                } else {
                    0.0
                },
        );
        top = if band + 1 < band_count {
            bottom + gap
        } else {
            bottom
        };
    }
    (top + outer, groups)
}

pub(super) fn place_branches(
    graph: &Graph,
    ranks: &[usize],
    boxes: &mut [BoxedNode],
    available: f64,
    label_widths: &[Option<f64>],
) -> Option<(f64, Vec<usize>)> {
    // 首个分叉到共同汇合之间，以完整分支为宽度分组单位。
    let mut parents = vec![Vec::new(); boxes.len()];
    let mut children = vec![Vec::new(); boxes.len()];
    for edge in &graph.edges {
        if ranks[edge.from] >= ranks[edge.to] || edge.connector.line == crate::EdgeLine::Dotted {
            continue;
        }
        if !parents[edge.to].contains(&edge.from) {
            parents[edge.to].push(edge.from);
            children[edge.from].push(edge.to);
        }
    }
    let root =
        (0..boxes.len()).find(|node| parents[*node].is_empty() && children[*node].len() >= 3)?;
    let branches = &children[root];
    let mut members = Vec::new();
    for branch in branches {
        let mut list = vec![*branch];
        let mut cursor = 0;
        while cursor < list.len() {
            for child in &children[list[cursor]] {
                if parents[*child].len() == 1 {
                    list.push(*child);
                }
            }
            cursor += 1;
        }
        members.push(list);
    }
    let widths: Vec<_> = members
        .iter()
        .map(|members| {
            members
                .iter()
                .map(|node| boxes[*node].rect.width)
                .fold(0.0, f64::max)
        })
        .collect();
    if members
        .iter()
        .any(|nodes| nodes.iter().any(|node| children[*node].len() > 1))
    {
        return None;
    }
    let first_rank = branches.iter().map(|node| ranks[*node]).min()?;
    let last_rank = members.iter().flatten().map(|node| ranks[*node]).max()?;
    let branch_nodes: std::collections::HashSet<_> = members.iter().flatten().copied().collect();
    if (0..boxes.len()).any(|node| {
        !branch_nodes.contains(&node) && (first_rank..=last_rank).contains(&ranks[node])
    }) {
        return None;
    }
    let mut groups = vec![0; boxes.len()];
    let mut y = OUTER;
    let wrap_rank_rows = |nodes: Vec<usize>, boxes: &[BoxedNode]| -> Vec<Vec<usize>> {
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut used = 0.0;
        for node in nodes {
            let need = boxes[node].rect.width + if row.is_empty() { 0.0 } else { NODE_GAP };
            if !row.is_empty() && used + need > available {
                rows.push(std::mem::take(&mut row));
                used = 0.0;
            }
            used += boxes[node].rect.width + if row.is_empty() { 0.0 } else { NODE_GAP };
            row.push(node);
        }
        if !row.is_empty() {
            rows.push(row);
        }
        rows
    };
    let mut common = |range: std::ops::Range<usize>, y: &mut f64| {
        for rank in range {
            let nodes: Vec<_> = (0..boxes.len())
                .filter(|node| !branch_nodes.contains(node) && ranks[*node] == rank)
                .collect();
            for row in wrap_rank_rows(nodes, boxes) {
                let width = row.iter().map(|node| boxes[*node].rect.width).sum::<f64>()
                    + NODE_GAP * row.len().saturating_sub(1) as f64;
                let height = row
                    .iter()
                    .map(|node| boxes[*node].rect.height)
                    .fold(0.0, f64::max);
                let mut x = OUTER + (available - width).max(0.0) / 2.0;
                for node in row {
                    boxes[node].rect.x = x;
                    boxes[node].rect.y = *y + (height - boxes[node].rect.height) / 2.0;
                    x += boxes[node].rect.width + NODE_GAP;
                }
                *y += height + rank_gap(graph);
            }
        }
    };
    common(0..first_rank, &mut y);
    let mut start = 0;
    let mut band = 0;
    let branch_available = (available - 2.0 * (branches.len() as f64 * 3.0 + 10.0))
        .max(widths.iter().copied().fold(0.0, f64::max));
    while start < branches.len() {
        let mut end = start;
        let mut used = 0.0;
        while end < branches.len()
            && (end == start || used + NODE_GAP + widths[end] <= branch_available)
        {
            used += widths[end] + if end == start { 0.0 } else { NODE_GAP };
            end += 1;
        }
        let mut x = OUTER + (available - used) / 2.0;
        let mut bottom = y;
        for branch in start..end {
            let mut node_y = y;
            for node in &members[branch] {
                boxes[*node].rect.x = x + (widths[branch] - boxes[*node].rect.width) / 2.0;
                boxes[*node].rect.y = node_y;
                groups[*node] = band;
                node_y += boxes[*node].rect.height + rank_gap(graph);
            }
            bottom = bottom.max(node_y);
            x += widths[branch] + NODE_GAP;
        }
        y = bottom + 48.0;
        start = end;
        band += 1;
    }
    // 借用结束后安排共同汇合（窄宽下按行自动折行，防止同层反馈节点水平溢出画布）。
    let mut merge_rows = Vec::new();
    for rank in last_rank + 1..=ranks.iter().copied().max().unwrap_or(0) {
        let nodes: Vec<_> = (0..boxes.len())
            .filter(|node| !branch_nodes.contains(node) && ranks[*node] == rank)
            .collect();
        merge_rows.extend(wrap_rank_rows(nodes, boxes));
    }
    let mut merge_row_of = vec![0usize; boxes.len()];
    for (idx, row) in merge_rows.iter().enumerate() {
        for &node in row {
            merge_row_of[node] = idx + 1;
        }
    }
    for (row_idx, row) in merge_rows.iter().enumerate() {
        let total = row.iter().map(|node| boxes[*node].rect.width).sum::<f64>()
            + NODE_GAP * row.len().saturating_sub(1) as f64;
        let height = row
            .iter()
            .map(|node| boxes[*node].rect.height)
            .fold(0.0, f64::max);
        let mut x = OUTER + (available - total).max(0.0) / 2.0;
        for &node in row {
            boxes[node].rect.x = x;
            boxes[node].rect.y = y + (height - boxes[node].rect.height) / 2.0;
            groups[node] = band;
            x += boxes[node].rect.width + NODE_GAP;
        }
        y += height;
        if row_idx + 1 < merge_rows.len() {
            y += tb_row_gap(graph, &merge_row_of, row_idx + 1, available, label_widths);
        }
    }
    let final_bottom = boxes
        .iter()
        .map(|boxed| boxed.rect.y + boxed.rect.height)
        .fold(OUTER, f64::max);
    if graph.direction == Direction::BottomToTop {
        // 每个物理带只反转自身的层序，分支成员和左右次序不变。
        for boxed in boxes {
            boxed.rect.y = final_bottom - boxed.rect.y - boxed.rect.height + OUTER;
        }
    }
    Some((final_bottom + OUTER, groups))
}

/// LR 容器单带温和收窄时的最小列距与最小水平内边距（保证单行可读、卡宽 >= 80px）。
const LR_COMPACT_GAP: f64 = 15.0;
const LR_COMPACT_PAD: f64 = 14.0;

struct LrContainerPlan {
    columns: usize,
    h_pad: f64,
    col_gap: f64,
    min_card_w: f64,
}

/// LR 容器每带目标列数与间距：标准间距放得下时一行排完；若单行略超但在温和收窄
/// 列距（>= 15px）与卡内边距（>= 14px，卡宽仍 >= 80px 且单行可读）后可排成 1 带，
/// 优先保持 1 带水平并行汇合；否则按舒适宽度均衡分到最少的带数。
fn lr_container_plan(
    graph: &Graph,
    fonts: &mut dyn FontMetrics,
    rank_count: usize,
    visible_width: f64,
) -> LrContainerPlan {
    let rank_count = rank_count.max(1);
    let natural = graph
        .nodes
        .iter()
        .map(|node| {
            let link = crate::wikilink::extract(&node.label);
            let display = link
                .as_ref()
                .map_or(node.label.as_str(), |link| link.display.as_str());
            let label = crate::text::label_parts(display);
            let main = format!("{}{}", label.main, label.rest);
            main.split('\n')
                .map(|line| fonts.measure(line.trim(), 15.0, 500).width)
                .fold(0.0, f64::max)
        })
        .fold(0.0, f64::max);
    let readable = natural.clamp(56.0, 120.0);
    let fit = (((visible_width + NODE_GAP) / (readable + 24.0 + NODE_GAP)).floor() as usize).max(1);
    if rank_count <= fit {
        return LrContainerPlan {
            columns: rank_count,
            h_pad: 24.0,
            col_gap: NODE_GAP,
            min_card_w: 64.0,
        };
    }
    if visible_width >= 320.0 && rank_count > 1 && natural <= 96.0 {
        let min_card = (natural + LR_COMPACT_PAD).max(80.0);
        let gaps = (rank_count - 1) as f64;
        let min_total = rank_count as f64 * min_card + gaps * LR_COMPACT_GAP;
        if min_total <= visible_width + 0.01 {
            let slack = (visible_width - min_total).max(0.0);
            let extra_gap = (slack / gaps).min(NODE_GAP - LR_COMPACT_GAP);
            let col_gap = LR_COMPACT_GAP + extra_gap;
            let rem = (slack - extra_gap * gaps).max(0.0);
            let extra_pad = (rem / rank_count as f64).min(24.0 - LR_COMPACT_PAD);
            return LrContainerPlan {
                columns: rank_count,
                h_pad: LR_COMPACT_PAD + extra_pad,
                col_gap,
                min_card_w: 80.0,
            };
        }
    }
    let rows = rank_count.div_ceil(fit);
    LrContainerPlan {
        columns: rank_count.div_ceil(rows),
        h_pad: 24.0,
        col_gap: NODE_GAP,
        min_card_w: 64.0,
    }
}

/// 单个连续长英文/代码标识符在画布允许时的单行内容展宽上限。
const IDENTIFIER_MAX_CONTENT_WIDTH: f64 = 336.0;
/// ELK 分层管线启用标识符展宽的最小可见宽度（对应 480px 画布扣除两侧 30px 外边距）。
const LAYERED_IDENTIFIER_MIN_VISIBLE: f64 = 420.0;

fn shape_extra_width(shape: Shape, narrow: bool) -> f64 {
    match shape {
        Shape::Hexagon
        | Shape::Asymmetric
        | Shape::Parallelogram
        | Shape::ParallelogramReverse
        | Shape::Delay => {
            if narrow {
                10.0
            } else {
                20.0
            }
        }
        Shape::Trapezoid | Shape::TrapezoidReverse => {
            if narrow {
                12.0
            } else {
                24.0
            }
        }
        Shape::Document => {
            if narrow {
                4.0
            } else {
                8.0
            }
        }
        Shape::Cloud => {
            if narrow {
                16.0
            } else {
                36.0
            }
        }
        Shape::NotchedRectangle | Shape::Comment => {
            if narrow {
                10.0
            } else {
                18.0
            }
        }
        Shape::ManualInput => {
            if narrow {
                6.0
            } else {
                10.0
            }
        }
        _ => 0.0,
    }
}

fn shape_max_content_width(shape: Shape, visible_width: f64, h_pad: f64, narrow: bool) -> f64 {
    match shape {
        Shape::Diamond => (visible_width / 1.45 - h_pad).max(24.0),
        _ => (visible_width - shape_extra_width(shape, narrow) - h_pad).max(24.0),
    }
}

/// 判断单个空白分隔片段是否为连续英文/代码标识符（CamelCase、snake_case、kebab-case、路径等）。
fn is_code_identifier_token(token: &str) -> bool {
    let trimmed =
        token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';'));
    trimmed.len() >= 8
        && trimmed.is_ascii()
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
        && trimmed.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | ':' | '$' | '@')
        })
}

pub(super) fn build_boxes(
    graph: &Graph,
    fonts: &mut dyn FontMetrics,
    theme: &DiagramTheme,
    container_members: bool,
    rank_count: usize,
    visible_width: f64,
    layered: bool,
) -> Vec<BoxedNode> {
    let mut boxes = Vec::with_capacity(graph.nodes.len());
    let lr_container = container_members && graph.direction == Direction::LeftToRight;
    let lr_plan = lr_container.then(|| lr_container_plan(graph, fonts, rank_count, visible_width));
    for node in &graph.nodes {
        let link = crate::wikilink::extract(&node.label);
        let display = link
            .as_ref()
            .map_or(node.label.as_str(), |link| link.display.as_str());
        let label = crate::text::label_parts(display);
        let main = format!("{}{}", label.main, label.rest);
        let horizontal = matches!(
            graph.direction,
            Direction::LeftToRight | Direction::RightToLeft
        );
        let narrow = visible_width < 240.0;
        let h_pad = if narrow {
            12.0
        } else {
            lr_plan.as_ref().map_or(24.0, |p| p.h_pad)
        };
        let shape_cap = shape_max_content_width(node.shape, visible_width, h_pad, narrow);
        let limit = if narrow {
            196.0_f64
                .min((visible_width - 16.0).max(24.0))
                .min(shape_cap)
        } else if let Some(plan) = &lr_plan {
            // 按折行后每带的目标列数分配可读宽度，而不是按总列数压扁卡片。
            let columns = plan.columns as f64;
            (((visible_width - plan.col_gap * (columns - 1.0)) / columns) - plan.h_pad).max(48.0)
        } else if horizontal {
            ((visible_width - 32.0 * 3.0) / 4.0 - 8.0).max(48.0)
        } else {
            196.0_f64.min(shape_cap)
        };
        let mut label_lines = Vec::new();
        for (body, size) in [(&main, 15.0), (&label.sub, 13.0)] {
            let weight = if size < 15.0 { 400 } else { 500 };
            if body.is_empty() {
                continue;
            }
            // 短拉丁单词保留完整宽度；非极窄宽下单个长代码标识符在画布允许时适度展宽，
            // 使 25–32 字符级标识符在常规阅读宽优先单行完整呈现且不水平溢出。
            let mut word_width = if horizontal && !narrow {
                body.split(|c: char| !c.is_ascii_alphanumeric())
                    .map(|word| fonts.measure(word, size, weight).width.min(196.0))
                    .fold(limit, f64::max)
            } else {
                limit
            };
            // ELK 分层管线仅在常规宽度（画布 >= 480px）展宽；更窄时交给反孤儿折行，
            // 让同层节点与虚拟通道优先收敛在一行内。
            let widen = !layered || visible_width >= LAYERED_IDENTIFIER_MIN_VISIBLE;
            if !narrow && lr_plan.is_none() && widen {
                let ident_cap = shape_cap.min(IDENTIFIER_MAX_CONTENT_WIDTH);
                if ident_cap > word_width {
                    for token in body.split_whitespace() {
                        if is_code_identifier_token(token) {
                            let token_w = fonts.measure(token, size, weight).width;
                            if token_w > word_width {
                                word_width = word_width.max((token_w + 0.5).min(ident_cap));
                            }
                        }
                    }
                }
            }
            for line in wrap_label(body, word_width, size, weight, fonts) {
                // 行尾空白不参与可见排版；CoreText 与 OpenType 对空格宽度定义不同，
                // 保留会在窄标签上放大成可测的字宽误差。
                let line = line.trim_end();
                if line.is_empty() {
                    continue;
                }
                let measured = fonts.measure(line, size, weight);
                label_lines.push((line.to_string(), measured.width, measured.ascent, size));
            }
        }
        let content_width = label_lines
            .iter()
            .map(|(_, width, _, _)| *width)
            .fold(0.0, f64::max);
        let content_height = label_lines
            .iter()
            .map(|(_, _, _, size)| size + 5.0)
            .sum::<f64>();
        let min_w = if narrow {
            36.0
        } else {
            lr_plan.as_ref().map_or(64.0, |p| p.min_card_w)
        };
        let mut width = (content_width + h_pad).max(min_w);
        let mut height = if node.shape == Shape::Text {
            (content_height + 10.0).max(28.0)
        } else {
            (content_height + 16.0).max(40.0)
        };
        match node.shape {
            Shape::Diamond => {
                width = (width * 1.45).min(visible_width.max(min_w));
                height *= 1.45;
            }
            Shape::Hexagon
            | Shape::Asymmetric
            | Shape::Parallelogram
            | Shape::ParallelogramReverse => {
                width += if narrow { 10.0 } else { 20.0 };
            }
            Shape::Trapezoid | Shape::TrapezoidReverse => {
                width += if narrow { 12.0 } else { 24.0 };
            }
            Shape::Document => {
                width += if narrow { 4.0 } else { 8.0 };
                height += if narrow { 8.0 } else { 14.0 };
            }
            Shape::Cloud => {
                width += if narrow { 16.0 } else { 36.0 };
                height += if narrow { 14.0 } else { 24.0 };
            }
            Shape::Delay => {
                width += if narrow { 10.0 } else { 20.0 };
            }
            Shape::NotchedRectangle => {
                width += if narrow { 10.0 } else { 18.0 };
            }
            Shape::ManualInput => {
                width += if narrow { 6.0 } else { 10.0 };
                height += if narrow { 8.0 } else { 14.0 };
            }
            Shape::Comment => {
                width += if narrow { 10.0 } else { 18.0 };
            }
            _ => {}
        }
        if narrow {
            width = width.min(visible_width.max(min_w));
        }
        let (mut width, mut height) = if matches!(node.shape, Shape::Circle | Shape::DoubleCircle) {
            let diameter = if narrow {
                width.max(height).min(visible_width.max(min_w))
            } else {
                width.max(height)
            };
            (diameter, diameter)
        } else {
            (width, height)
        };
        let class_style = node
            .class
            .as_ref()
            .and_then(|class| graph.class_defs.get(class))
            .cloned()
            .unwrap_or_default();
        let mut style = class_style;
        if let Some(inline) = graph.inline_styles.get(&node.id) {
            if inline.fill.is_some() {
                style.fill = inline.fill.clone();
            }
            if inline.stroke.is_some() {
                style.stroke = inline.stroke.clone();
            }
            if inline.color.is_some() {
                style.color = inline.color.clone();
            }
            if inline.stroke_width.is_some() {
                style.stroke_width = inline.stroke_width;
            }
            if inline.stroke_dasharray.is_some() {
                style.stroke_dasharray = inline.stroke_dasharray.clone();
            }
        }
        let preferred_size = node.preferred_size.map(|(width, height)| {
            (
                width.clamp(min_w, visible_width.max(min_w)),
                height.max(36.0),
            )
        });
        if let Some((preferred_width, preferred_height)) = preferred_size {
            width = preferred_width;
            height = preferred_height;
        }
        let (fill, stroke, text_color) = theme.flowchart_node_colors(node.shape, &style);
        boxes.push(BoxedNode {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            shape: node.shape,
            fill,
            stroke,
            text_color,
            stroke_width: style.stroke_width.unwrap_or(theme::CARD_STROKE_WIDTH),
            stroke_dasharray: style
                .stroke_dasharray
                .as_deref()
                .and_then(normalize_dasharray)
                .unwrap_or_default(),
            label_lines,
            display_label: display.to_owned(),
            link_target: link.as_ref().map(|link| link.target.clone()),
            link_heading: link.as_ref().and_then(|link| link.heading.clone()),
        });
    }

    // 高扇出和汇合给每条边留独立端口，避免端点装饰互相覆盖或挤向卡片圆角。
    let vertical_graph = matches!(
        graph.direction,
        Direction::TopToBottom | Direction::BottomToTop
    );
    for (index, boxed) in boxes.iter_mut().enumerate() {
        let incoming = graph.edges.iter().filter(|edge| edge.to == index).count();
        let outgoing = graph.edges.iter().filter(|edge| edge.from == index).count();
        let degree = outgoing.max(incoming);
        // ELK 分层管线的 TB/BT 端口只在顶/底边分布，无需为侧边端口加高卡片。
        if degree >= 4 && graph.nodes.len() <= 48 && !(layered && vertical_graph) {
            boxed.rect.height = boxed.rect.height.max((degree - 1) as f64 * 12.0 + 20.0);
        }
        if vertical_graph && degree >= 3 && graph.nodes.len() <= 48 && visible_width >= 180.0 {
            let min_w = crate::graph_router::min_port_width_for_shape(
                boxed.shape,
                degree,
                boxed.rect.height,
            );
            boxed.rect.width = boxed.rect.width.max(min_w.min(visible_width));
        }
        if container_members && graph.direction == Direction::LeftToRight && incoming >= 2 {
            boxed.rect.height = boxed.rect.height.max((incoming as f64 - 1.0) * 14.0 + 20.0);
            // 顶/底入口只能占用宽度的 22%；按入口数量反推最小宽度，
            // 使任意数量的同侧无标签入口在端口中点仍保持最小间距。
            let widest = (visible_width - CONTAINER_PAD * 2.0).max(64.0);
            boxed.rect.width = boxed
                .rect
                .width
                .max(crate::graph_router::min_port_side(incoming).min(widest));
        }
    }
    boxes
}
