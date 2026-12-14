//! 路由前的端点方向推断、同源并行边槽位与端口偏移。

use super::*;
use std::collections::BTreeMap;

pub(super) type EdgeSide = (bool, bool, bool, bool);
pub(super) type Endpoint = (Point, Point);
pub(super) type Ends = (Endpoint, Endpoint);

pub(super) struct EdgePlan {
    pub sides: Vec<EdgeSide>,
    pub peer_counts: Vec<usize>,
    pub peer_slots: Vec<usize>,
}

pub(super) fn plan_edges(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    accepted: &[bool],
    lr_bands: Option<&[usize]>,
    vertical: bool,
    positive: bool,
    preferred: Option<(usize, usize)>,
) -> EdgePlan {
    let mut edge_sides = Vec::with_capacity(graph.edges.len());
    let mut peer_totals = BTreeMap::<(usize, usize), usize>::new();
    for edge in &graph.edges {
        *peer_totals.entry((edge.from, edge.to)).or_default() += 1;
    }
    let mut peer_seen = BTreeMap::<(usize, usize), usize>::new();
    let mut peer_counts = Vec::with_capacity(graph.edges.len());
    let mut peer_slots = Vec::with_capacity(graph.edges.len());
    for edge in &graph.edges {
        let key = (edge.from, edge.to);
        let slot = peer_seen.entry(key).or_default();
        peer_counts.push(peer_totals[&key]);
        peer_slots.push(*slot);
        *slot += 1;
    }
    let mut long_edge_slot = 0usize;
    let mut long_node_side: Vec<Option<bool>> = vec![None; nodes.len()];
    for (index, edge) in graph.edges.iter().enumerate() {
        let (from, _) = nodes[edge.from];
        let (to, _) = nodes[edge.to];
        let mut a_vertical = vertical;
        let mut b_vertical = vertical;
        let mut a_positive = positive;
        let mut b_positive = !positive;
        if edge.from == edge.to {
            a_vertical = false;
            a_positive = true;
            b_vertical = true;
            b_positive = false;
        } else if !accepted[index] {
            a_vertical = false;
            b_vertical = false;
            a_positive = true;
            b_positive = true;
        } else if let Some(bands) = lr_bands {
            if bands[edge.from] < bands[edge.to] {
                // 真正跨 band 的边从源底部离开，并只在目标顶部汇入。
                a_vertical = true;
                b_vertical = true;
                a_positive = true;
                b_positive = false;
            } else if bands[edge.from] == bands[edge.to] {
                // 同一 band 的 LR 边固定走源右侧到目标左侧。
                a_vertical = false;
                b_vertical = false;
                a_positive = true;
                b_positive = false;
            }
        } else if !vertical && (from.y - to.y).abs() > from.height.max(to.height) {
            // LR/RL 折回下一行，仍从下一行的源码起点继续阅读。
            a_vertical = true;
            b_vertical = true;
            a_positive = true;
            b_positive = false;
        } else if vertical && (from.y - to.y).abs() < 1.0 {
            a_vertical = false;
            b_vertical = false;
            a_positive = from.x < to.x;
            b_positive = !a_positive;
        }
        // 回边从靠近目标的竖直边出发，再沿目标朝向源节点的侧面汇入。这样
        // 不会与同节点的主链端口共用一条竖线，也不会为绕行额外挪动中心端。
        let backward =
            vertical && ((positive && to.y < from.y - 1.0) || (!positive && to.y > from.y + 1.0));
        if backward {
            a_vertical = true;
            a_positive = !positive;
            b_vertical = false;
            b_positive = from.x + from.width / 2.0 > to.x + to.width / 2.0;
        }
        let long_edge = !backward
            && nodes.len() <= 48
            && vertical
            && accepted[index]
            && (to.y - from.y).abs() > from.height + to.height + 60.0;
        if long_edge {
            // 连续的长边交替走左右外侧。相邻跳边的区间只在节点层边界相接，
            // 横向引线不会穿过上一条边的竖向通道。
            let source_side = long_node_side[edge.from].map(|side| !side);
            let target_side = long_node_side[edge.to].map(|side| !side);
            let side = source_side
                .or(target_side)
                .unwrap_or(long_edge_slot % 2 == 1);
            a_vertical = false;
            b_vertical = false;
            a_positive = side;
            b_positive = side;
            long_node_side[edge.from] = Some(side);
            long_node_side[edge.to] = Some(side);
            long_edge_slot += 1;
        }
        if long_edge {
            if graph
                .edges
                .iter()
                .filter(|other| other.from == edge.from)
                .count()
                >= 3
            {
                // 跨带扇出沿左侧，跨带汇合沿右侧，避免来回边共用一条总线。
                a_vertical = false;
                a_positive = false;
            }
            if graph
                .edges
                .iter()
                .filter(|other| other.to == edge.to)
                .count()
                >= 3
            {
                b_vertical = false;
                b_positive = true;
            }
        }
        if let Some((selected, sides)) = preferred
            && selected == index
        {
            if nodes.len() <= 24 {
                a_vertical = if sides & 2 == 0 { vertical } else { !vertical };
                b_vertical = if sides & 8 == 0 { vertical } else { !vertical };
                a_positive = sides & 1 != 0;
                b_positive = sides & 4 != 0;
            } else {
                a_vertical = !vertical;
                b_vertical = !vertical;
                a_positive = sides & 1 != 0;
                b_positive = sides & 2 != 0;
            }
        }
        if let Some(bands) = lr_bands
            && accepted[index]
        {
            if bands[edge.from] < bands[edge.to] {
                a_vertical = true;
                b_vertical = true;
                a_positive = true;
                b_positive = false;
            } else if bands[edge.from] == bands[edge.to] {
                a_vertical = false;
                b_vertical = false;
                a_positive = true;
                b_positive = false;
            }
        }
        if backward {
            a_vertical = true;
            a_positive = !positive;
            b_vertical = false;
            b_positive = from.x + from.width / 2.0 > to.x + to.width / 2.0;
        }
        // 重复边不合并成一条线。不同目标的同源前缀和同目的后缀允许共用端口。
        let peers = peer_counts[index];
        let slot = peer_slots[index];
        // LR 容器内的重复边由 band 决定方向，端口间距与网格通道负责分离；
        // 其余图仍改走独立外侧通道，标签不挤在相距数像素的共同前后缀上。
        let band_directed = lr_bands.is_some() && accepted[index];
        if peers > 1 && slot > 0 && !band_directed {
            a_vertical = !vertical;
            b_vertical = !vertical;
            a_positive = slot % 2 == 1;
            b_positive = a_positive;
        }
        edge_sides.push((a_vertical, a_positive, b_vertical, b_positive));
    }
    EdgePlan {
        sides: edge_sides,
        peer_counts,
        peer_slots,
    }
}

pub(super) fn compute_ends(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    accepted: &[bool],
    lr_bands: Option<&[usize]>,
    plan: &EdgePlan,
    distinct_ports: bool,
    port_gap: f64,
) -> Vec<Ends> {
    let edge_sides = &plan.sides;
    let peer_counts = &plan.peer_counts;
    let peer_slots = &plan.peer_slots;
    let mut port_groups = BTreeMap::<(usize, bool, bool, bool), Vec<usize>>::new();
    // 独立端口模式下同侧出边与入边共用一组偏移，避免回边从入边端口原路折返而叠线。
    let group_key = |node: usize, outgoing: bool, vertical: bool, positive: bool| {
        (node, outgoing && !distinct_ports, vertical, positive)
    };
    for (index, edge) in graph.edges.iter().enumerate() {
        let side = edge_sides[index];
        port_groups
            .entry(group_key(edge.from, true, side.0, side.1))
            .or_default()
            .push(index);
        port_groups
            .entry(group_key(edge.to, false, side.2, side.3))
            .or_default()
            .push(index);
    }
    for (&(node, outgoing, is_vertical, _), incident) in &mut port_groups {
        incident.sort_by(|a, b| {
            let other = |index: usize| {
                let edge = &graph.edges[index];
                // 合并组里按“另一端”排序：出边看目标，入边看源。
                if edge.from == node && (outgoing || distinct_ports) && edge.to != node {
                    nodes[edge.to].0
                } else if edge.to == node && !outgoing && edge.from != node {
                    nodes[edge.from].0
                } else if outgoing {
                    nodes[edge.to].0
                } else {
                    nodes[edge.from].0
                }
            };
            let first = other(*a);
            let second = other(*b);
            let coordinate = |rect: Rect| {
                if is_vertical {
                    rect.x + rect.width / 2.0
                } else {
                    rect.y + rect.height / 2.0
                }
            };
            coordinate(first)
                .total_cmp(&coordinate(second))
                .then(a.cmp(b))
        });
    }
    let port_delta = |edge_index: usize, outgoing: bool, is_vertical: bool, is_positive: bool| {
        let node_index = if outgoing {
            graph.edges[edge_index].from
        } else {
            graph.edges[edge_index].to
        };
        let incident = &port_groups[&group_key(node_index, outgoing, is_vertical, is_positive)];
        // LR 容器的汇点即使有三条以上无标签入边，也必须保留可分辨的端口。
        let lr_container_sink = lr_bands.is_some()
            && graph.direction == Direction::LeftToRight
            && !outgoing
            && incident
                .iter()
                .all(|index| graph.edges[*index].label.is_none());
        // LR 容器内同一对节点的重复边共用 band 方向，必须各自占用端口；
        // 不同目标的同源前缀和同目的后缀仍允许共用。
        let repeated = lr_bands.is_some()
            && incident.iter().any(|index| {
                incident.iter().any(|other| {
                    other != index
                        && graph.edges[*index].from == graph.edges[*other].from
                        && graph.edges[*index].to == graph.edges[*other].to
                })
            });
        if !distinct_ports
            && !lr_container_sink
            && !repeated
            && (nodes.len() > 48
                || (incident.len() > 2
                    && incident
                        .iter()
                        .all(|index| graph.edges[*index].label.is_none())))
        {
            return 0.0;
        }
        let position = incident
            .iter()
            .position(|index| *index == edge_index)
            .unwrap_or(0);
        let count = incident.len();
        let rect = nodes[node_index].0;
        // 固定 12px 间距经 ±22% 夹紧后不足 6px 时，按节点同侧可用范围均匀压缩。
        // 布局已按入边数扩展汇点高度，因此任意数量的无标签入口仍保持至少 6px。
        let unlabeled = incident
            .iter()
            .all(|index| graph.edges[*index].label.is_none());
        let span = (if is_vertical { rect.width } else { rect.height }) * PORT_SPAN_RATIO;
        let spacing = if distinct_ports && count > 1 {
            (2.0 * span / (count - 1) as f64).min(port_gap)
        } else if !unlabeled || count < 2 || span >= MIN_PORT_GAP * (count as f64 - 2.0) {
            12.0
        } else {
            (2.0 * span / (count - 1) as f64).min(12.0)
        };
        (position as f64 - (count - 1) as f64 / 2.0) * spacing
    };
    let mut ends = Vec::with_capacity(graph.edges.len());
    for (index, edge) in graph.edges.iter().enumerate() {
        let (from, fs) = nodes[edge.from];
        let (to, ts) = nodes[edge.to];
        let (a_vertical, a_positive, b_vertical, b_positive) = edge_sides[index];
        let peers = peer_counts[index];
        let slot = peer_slots[index];
        // LR 容器内的重复边共用 band 方向，端口已经分离，外侧短段不能越过目标端口。
        let band_directed = lr_bands.is_some() && accepted[index];
        let endpoint =
            |node_index: usize, rect: Rect, shape, is_vertical, is_positive, delta: f64| {
                let clearance = if peers > 1 && slot > 0 && !band_directed {
                    28.0 + slot as f64 * 4.0
                } else {
                    CLEARANCE
                };
                let fixed = if is_vertical {
                    rect.x
                        + rect.width / 2.0
                        + delta.clamp(-rect.width * PORT_SPAN_RATIO, rect.width * PORT_SPAN_RATIO)
                } else {
                    rect.y
                        + rect.height / 2.0
                        + delta.clamp(
                            -rect.height * PORT_SPAN_RATIO,
                            rect.height * PORT_SPAN_RATIO,
                        )
                };
                let port = crate::shape::port(shape, rect, is_vertical, fixed, is_positive);
                // 平行边的外侧短段不能跨过邻近节点；其余路径仍由网格分配独立通道。
                let edge_axis = if is_vertical {
                    rect.y + if is_positive { rect.height } else { 0.0 }
                } else {
                    rect.x + if is_positive { rect.width } else { 0.0 }
                };
                let clearance = nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (other, _))| {
                        if index == node_index {
                            return None;
                        }
                        let (lo, hi, near) = if is_vertical {
                            (
                                other.x - 6.0,
                                other.x + other.width + 6.0,
                                if is_positive {
                                    other.y - 6.0
                                } else {
                                    other.y + other.height + 6.0
                                },
                            )
                        } else {
                            (
                                other.y - 6.0,
                                other.y + other.height + 6.0,
                                if is_positive {
                                    other.x - 6.0
                                } else {
                                    other.x + other.width + 6.0
                                },
                            )
                        };
                        let distance = if is_positive {
                            near - edge_axis
                        } else {
                            edge_axis - near
                        };
                        (fixed > lo && fixed < hi && distance > 0.0)
                            .then_some((distance - 1.0).max(1.0))
                    })
                    .fold(clearance, f64::min);
                let stub = if is_vertical {
                    Point {
                        x: fixed,
                        y: if is_positive {
                            rect.y + rect.height + clearance
                        } else {
                            rect.y - clearance
                        },
                    }
                } else {
                    Point {
                        x: if is_positive {
                            rect.x + rect.width + clearance
                        } else {
                            rect.x - clearance
                        },
                        y: fixed,
                    }
                };
                (port, stub)
            };
        ends.push((
            endpoint(
                edge.from,
                from,
                fs,
                a_vertical,
                a_positive,
                port_delta(index, true, a_vertical, a_positive),
            ),
            endpoint(
                edge.to,
                to,
                ts,
                b_vertical,
                b_positive,
                port_delta(index, false, b_vertical, b_positive),
            ),
        ));
    }
    // 同列向右汇入时，长边须包住所有同向短边。将源短段延伸到
    // 最内侧通道之外，避免等长的居中折线抢占后续边唯一的通道。
    if lr_bands.is_some() {
        for (index, edge) in graph.edges.iter().enumerate() {
            if edge_sides[index] != (false, true, false, false) || !accepted[index] {
                continue;
            }
            let ((source, stub), (target, end)) = ends[index];
            let inner = port_groups[&group_key(edge.to, false, false, false)]
                .iter()
                .filter(|&&i| {
                    let ((a, _), (b, _)) = ends[i];
                    (a.x - source.x).abs() < 0.001
                        && (a.y - source.y) * (target.y - a.y) > 0.0
                        && (b.y - target.y) * (target.y - source.y) > 0.0
                        && (b.y - a.y) * (target.y - source.y) > 0.0
                })
                .count();
            let lane = stub.x + inner as f64 * super::grid::CLOSE_GAP;
            if inner > 0
                && lane <= end.x + 0.001
                && nodes.iter().enumerate().all(|(i, (r, _))| {
                    i == edge.from || !segment_intersects(stub, Point { x: lane, y: stub.y }, *r)
                })
            {
                ends[index].0.1.x = lane;
            }
        }
    }
    ends
}

/// 横向流程的带间走廊：为每条走廊按跨带边数生成平行水平泳道，并给出每条
/// 跨带边允许的纵向范围（正向跨带边不得高于源带顶缘或低于目标带底缘）。
pub(super) fn band_corridors(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    bands: Option<&[usize]>,
) -> (Vec<f64>, Vec<Option<(f64, f64)>>) {
    let mut bounds = vec![None; graph.edges.len()];
    let Some(bands) = bands.filter(|bands| bands.len() == nodes.len()) else {
        return (Vec::new(), bounds);
    };
    let count = bands.iter().copied().max().map_or(0, |max| max + 1);
    let mut extents: Vec<Option<(f64, f64)>> = vec![None; count];
    for ((rect, _), band) in nodes.iter().zip(bands) {
        let extent = extents[*band].get_or_insert((rect.y, rect.y + rect.height));
        extent.0 = extent.0.min(rect.y);
        extent.1 = extent.1.max(rect.y + rect.height);
    }
    let mut ordered: Vec<(f64, f64)> = extents.iter().flatten().copied().collect();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut lanes = Vec::new();
    for pair in ordered.windows(2) {
        let (top, bottom) = (pair[0].1, pair[1].0);
        if bottom - top < 24.0 {
            continue;
        }
        let middle = (top + bottom) / 2.0;
        let crossing = graph
            .edges
            .iter()
            .filter(|edge| {
                let a = nodes[edge.from].0;
                let b = nodes[edge.to].0;
                let (ca, cb) = (a.y + a.height / 2.0, b.y + b.height / 2.0);
                (ca < middle) != (cb < middle)
            })
            .count();
        if crossing < 2 {
            continue;
        }
        let lo = top + CLEARANCE + 4.0;
        let hi = bottom - CLEARANCE - 4.0;
        if hi <= lo {
            continue;
        }
        let lane_count = crossing.min(((hi - lo) / 6.0) as usize + 1);
        for k in 0..lane_count {
            lanes.push(lo + (hi - lo) * (k as f64 + 0.5) / lane_count as f64);
        }
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        let (from, to) = (bands[edge.from], bands[edge.to]);
        if from == to {
            continue;
        }
        if let (Some(source), Some(target)) = (extents[from], extents[to]) {
            bounds[index] = Some(if source.0 < target.0 {
                (source.0 - 0.5, target.1 + 0.5)
            } else {
                (target.0 - CLEARANCE - 0.5, source.1 + CLEARANCE + 0.5)
            });
        }
    }
    (lanes, bounds)
}

/// 同一对节点在 LR 容器内的重复边按 band 方向单独编排通道：端口顺序与
/// 通道顺序一致，路径彼此平行、不交叉，再由共享网格为其它边让路。
pub(super) fn fill_parallel_paths(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    ends: &[Ends],
    edge_sides: &[EdgeSide],
    accepted: &[bool],
    lr_bands: Option<&[usize]>,
    seeds: &mut [Option<Vec<Point>>],
) {
    let mut placed = seeds.iter().flatten().cloned().collect::<Vec<_>>();
    let mut parallel_groups = BTreeMap::<(usize, usize), Vec<usize>>::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        if accepted[index] && lr_bands.is_some() && edge.from != edge.to && edge.label.is_none() {
            parallel_groups
                .entry((edge.from, edge.to))
                .or_default()
                .push(index);
        }
    }
    for group in parallel_groups.values() {
        if group.len() < 2 {
            continue;
        }
        let (a_vertical, _, b_vertical, _) = edge_sides[group[0]];
        if group.iter().any(|index| {
            let (a, _, b, _) = edge_sides[*index];
            a != a_vertical || b != b_vertical
        }) {
            continue;
        }
        let count = group.len();
        let margin = 4.0;
        let vertical = a_vertical && b_vertical;
        let horizontal = !a_vertical && !b_vertical;
        if !vertical && !horizontal {
            continue;
        }
        let (first_source, _) = ends[group[0]].0;
        let (first_target, _) = ends[group[0]].1;
        let span = if vertical {
            first_target.y - first_source.y
        } else {
            first_target.x - first_source.x
        };
        if span - margin * 2.0 < (count - 1) as f64 * 2.0 {
            continue;
        }
        let mut paths = Vec::with_capacity(count);
        for (slot, index) in group.iter().enumerate() {
            let (source, _) = ends[*index].0;
            let (target, _) = ends[*index].1;
            let step = slot as f64 / (count - 1) as f64;
            let path = if vertical {
                let y = source.y + margin + step * (target.y - source.y - margin * 2.0);
                simplify(vec![
                    source,
                    Point { x: source.x, y },
                    Point { x: target.x, y },
                    target,
                ])
            } else {
                // 上方的入口先折向更靠近目标的一侧，通道次序与端口次序相反。
                let x = target.x - margin - step * (target.x - source.x - margin * 2.0);
                simplify(vec![
                    source,
                    Point { x, y: source.y },
                    Point { x, y: target.y },
                    target,
                ])
            };
            paths.push((*index, path));
        }
        let clear = paths.iter().all(|(_, path)| {
            path.windows(2).all(|pair| {
                nodes.iter().enumerate().all(|(node, (rect, _))| {
                    node == graph.edges[group[0]].from
                        || node == graph.edges[group[0]].to
                        || !segment_intersects(pair[0], pair[1], *rect)
                })
            }) && placed.iter().all(|other| !orthogonal_cross(path, other))
        }) && paths.iter().enumerate().all(|(index, (_, path))| {
            paths[index + 1..]
                .iter()
                .all(|(_, other)| !orthogonal_cross(path, other))
        });
        if !clear {
            continue;
        }
        placed.extend(paths.iter().map(|(_, path)| path.clone()));
        for (index, path) in paths {
            seeds[index] = Some(path);
        }
    }
}

/// 自环优先沿空旷一侧闭合，并提前为其文字保留空间（避免挤入相邻卡片之间的窄缝）。
pub(super) fn clear_side_self_loops(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    size: (f64, f64),
    labels: &[Option<(f64, f64)>],
    port_gap: f64,
) -> (Vec<Option<Vec<Point>>>, Vec<Option<Rect>>) {
    let obstacles: Vec<Rect> = nodes.iter().map(|(rect, _)| *rect).collect();
    let mut seeds = vec![None; graph.edges.len()];
    let mut seed_labels = vec![None; graph.edges.len()];
    let mut protected: Vec<Rect> = Vec::new();
    let mut paths: Vec<Vec<Point>> = vec![Vec::new(); graph.edges.len()];
    for (index, edge) in graph
        .edges
        .iter()
        .enumerate()
        .filter(|(_, edge)| edge.from == edge.to)
    {
        let (rect, shape) = nodes[edge.from];
        if rect.height < 18.0 {
            continue;
        }
        // 比较左右两侧到最近邻卡或画布边缘的净空，更宽敞的一侧优先。
        let clearance = |right: bool| -> f64 {
            let canvas_room = if right {
                size.0 - (rect.x + rect.width)
            } else {
                rect.x
            };
            obstacles
                .iter()
                .enumerate()
                .filter(|(i, other)| {
                    *i != edge.from
                        && other.y < rect.y + rect.height + 8.0
                        && other.y + other.height > rect.y - 8.0
                })
                .filter_map(|(_, other)| {
                    let gap = if right {
                        other.x - (rect.x + rect.width)
                    } else {
                        rect.x - (other.x + other.width)
                    };
                    (gap >= 0.0).then_some(gap)
                })
                .fold(canvas_room, f64::min)
        };
        // 优先避开存在直连邻卡的一侧（避免自环堵住邻卡直连通道），无直连邻卡差异时再比空白宽度。
        let direct_neighbors = |right: bool| -> usize {
            graph
                .edges
                .iter()
                .filter_map(|other| {
                    if other.from == edge.from && other.to != edge.from {
                        Some(other.to)
                    } else if other.to == edge.from && other.from != edge.from {
                        Some(other.from)
                    } else {
                        None
                    }
                })
                .filter(|&nbr| {
                    let other = obstacles[nbr];
                    let same_row = other.y < rect.y + rect.height + 16.0
                        && other.y + other.height > rect.y - 16.0;
                    same_row
                        && if right {
                            other.x >= rect.x + rect.width - 2.0
                        } else {
                            other.x + other.width <= rect.x + 2.0
                        }
                })
                .count()
        };
        let left_nbrs = direct_neighbors(false);
        let right_nbrs = direct_neighbors(true);
        let mut sides = [true, false];
        if right_nbrs > left_nbrs
            || (right_nbrs == left_nbrs && clearance(false) > clearance(true) + 4.0)
        {
            sides.swap(0, 1);
        }
        for right in sides {
            // 两个回环端口之间给同侧的普通关系留一个完整符号槽。
            let span = port_gap.min(rect.height * 0.32);
            let middle = rect.y + rect.height * 0.5;
            let source = crate::shape::port(shape, rect, false, middle + span, right);
            let target = crate::shape::port(shape, rect, false, middle - span, right);
            let canvas_room = if right {
                size.0 - (rect.x + rect.width)
            } else {
                rect.x
            };
            let reach = 27.0_f64.min((canvas_room - 5.0).max(port_gap + 0.5));
            if reach < port_gap - 0.01 {
                continue;
            }
            let x = if right {
                rect.x + rect.width + reach
            } else {
                rect.x - reach
            };
            if x < 4.0 || x > size.0 - 4.0 {
                continue;
            }
            let candidate = vec![
                source,
                Point { x, y: source.y },
                Point { x, y: target.y },
                target,
            ];
            let blocked = candidate.windows(2).any(|pair| {
                obstacles
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != edge.from)
                    .map(|(_, obstacle)| Rect {
                        x: obstacle.x - 6.0,
                        y: obstacle.y - 6.0,
                        width: obstacle.width + 12.0,
                        height: obstacle.height + 12.0,
                    })
                    .chain(protected.iter().copied())
                    .any(|obstacle| segment_intersects(pair[0], pair[1], obstacle))
            });
            if blocked || paths.iter().any(|path| path == &candidate) {
                continue;
            }
            paths[index] = candidate;
            let side_label = labels[index].and_then(|(width, height)| {
                let width = width + 4.0;
                let label_rect = Rect {
                    x: if right { x + 8.0 } else { x - width - 8.0 },
                    y: rect.y + (rect.height - height) / 2.0,
                    width,
                    height,
                };
                (label_rect.x >= 4.0
                    && label_rect.x + label_rect.width <= size.0 - 4.0
                    && label_rect.y >= 4.0
                    && label_rect.y + label_rect.height <= size.1 - 4.0
                    && !obstacles
                        .iter()
                        .chain(protected.iter())
                        .any(|other| label_rect.intersects(*other))
                    && !paths.iter().any(|path| {
                        path.windows(2)
                            .any(|pair| segment_intersects(pair[0], pair[1], label_rect))
                    }))
                .then_some(label_rect)
            });
            if let Some(label_rect) = side_label {
                protected.push(label_rect);
                seed_labels[index] = Some(label_rect);
            }
            seeds[index] = Some(paths[index].clone());
            break;
        }
    }
    (seeds, seed_labels)
}
