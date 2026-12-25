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
        // 回边从靠近目标的竖直边出发；若与目标跨越多层或水平错开则沿目标朝向源节点的侧面汇入
        // （保持 research.mmd 等经典长回环外侧走线）；若紧邻上一层且水平投影重叠则直接从底缘汇入，
        // 避免窄宽下强扭侧入造成折返小环。
        let backward =
            vertical && ((positive && to.y < from.y - 1.0) || (!positive && to.y > from.y + 1.0));
        let (y_top, y_bot) = if from.y < to.y {
            (from.y + from.height, to.y)
        } else {
            (to.y + to.height, from.y)
        };
        let skips_row = nodes.iter().enumerate().any(|(k, (other, _))| {
            k != edge.from
                && k != edge.to
                && other.y >= y_top - 1.0
                && other.y + other.height <= y_bot + 1.0
        });
        let x_overlap = from.x < to.x + to.width - 2.0 && to.x < from.x + from.width - 2.0;
        let adjacent_direct_back = backward && !skips_row && x_overlap;
        if backward {
            a_vertical = true;
            a_positive = !positive;
            if adjacent_direct_back {
                b_vertical = true;
                b_positive = positive;
            } else {
                b_vertical = false;
                b_positive = from.x + from.width / 2.0 > to.x + to.width / 2.0;
            }
        }
        let long_edge = !backward
            && nodes.len() <= 48
            && vertical
            && accepted[index]
            && skips_row
            && (to.y - from.y).abs() > from.height + to.height + 60.0;
        if long_edge {
            // 连续的长边交替走左右外侧。相邻跳边的区间只在节点层边界相接，
            // 横向引线不会穿过上一条边的竖向通道。
            let source_side = long_node_side[edge.from].map(|side| !side);
            let target_side = long_node_side[edge.to].map(|side| !side);
            let side = source_side
                .or(target_side)
                .unwrap_or(long_edge_slot % 2 == 1);
            let from_prefers_vertical =
                matches!(nodes[edge.from].1, Shape::Diamond | Shape::Stadium)
                    && from.width >= from.height * 1.3;
            let to_prefers_vertical = matches!(nodes[edge.to].1, Shape::Diamond | Shape::Stadium)
                && to.width >= to.height * 1.3;
            if !from_prefers_vertical {
                a_vertical = false;
                a_positive = side;
            }
            if !to_prefers_vertical {
                b_vertical = false;
                b_positive = side;
            }
            long_node_side[edge.from] = Some(side);
            long_node_side[edge.to] = Some(side);
            long_edge_slot += 1;
        }
        if long_edge {
            let from_prefers_vertical =
                matches!(nodes[edge.from].1, Shape::Diamond | Shape::Stadium)
                    && from.width >= from.height * 1.3;
            let to_prefers_vertical = matches!(nodes[edge.to].1, Shape::Diamond | Shape::Stadium)
                && to.width >= to.height * 1.3;
            if !from_prefers_vertical
                && graph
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
            if !to_prefers_vertical
                && graph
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
            if adjacent_direct_back {
                b_vertical = true;
                b_positive = positive;
            } else {
                b_vertical = false;
                b_positive = from.x + from.width / 2.0 > to.x + to.width / 2.0;
            }
        }
        // 重复边不合并成一条线。TB/BT 纵向相邻或跨层重复边保持自然端口方向，
        // 交由分离端口间距、动态层距与网格多泳道并行分道，避免强踢侧边引发翻越顶层的大回环。
        let peers = peer_counts[index];
        let slot = peer_slots[index];
        let band_directed = lr_bands.is_some() && accepted[index];
        let vertical_parallel = vertical && (from.y - to.y).abs() >= 1.0;
        if peers > 1 && slot > 0 && !band_directed && !vertical_parallel {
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
    // 同侧出边与入边始终共用同一组端口偏移，避免同面双向/回边端口重合引发折返打结。
    let mut port_groups = BTreeMap::<(usize, bool, bool), Vec<(usize, bool)>>::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        let side = edge_sides[index];
        port_groups
            .entry((edge.from, side.0, side.1))
            .or_default()
            .push((index, true));
        port_groups
            .entry((edge.to, side.2, side.3))
            .or_default()
            .push((index, false));
    }
    for (&(node, is_vertical, _), incident) in &mut port_groups {
        let own = nodes[node].0;
        let own_cx = own.x + own.width / 2.0;
        let own_cy = own.y + own.height / 2.0;
        incident.sort_by(|a, b| {
            let other = |(index, outgoing): (usize, bool)| {
                let edge = &graph.edges[index];
                if outgoing {
                    nodes[edge.to].0
                } else {
                    nodes[edge.from].0
                }
            };
            let first = other(*a);
            let second = other(*b);
            let (ka, kb) = if is_vertical {
                (first.x + first.width / 2.0, second.x + second.width / 2.0)
            } else {
                (first.y + first.height / 2.0, second.y + second.height / 2.0)
            };
            if (ka - kb).abs() > 1.0 {
                return ka.total_cmp(&kb);
            }
            let (da, db, dir) = if is_vertical {
                (
                    (first.y + first.height / 2.0 - own_cy).abs(),
                    (second.y + second.height / 2.0 - own_cy).abs(),
                    ka - own_cx,
                )
            } else {
                (
                    (first.x + first.width / 2.0 - own_cx).abs(),
                    (second.x + second.width / 2.0 - own_cx).abs(),
                    ka - own_cy,
                )
            };
            if dir < -1.0 {
                da.total_cmp(&db).then(a.cmp(b))
            } else if dir > 1.0 {
                db.total_cmp(&da).then(a.cmp(b))
            } else {
                ka.total_cmp(&kb).then(a.cmp(b))
            }
        });
    }
    let port_delta = |edge_index: usize, outgoing: bool, is_vertical: bool, is_positive: bool| {
        let node_index = if outgoing {
            graph.edges[edge_index].from
        } else {
            graph.edges[edge_index].to
        };
        let incident = &port_groups[&(node_index, is_vertical, is_positive)];
        let count = incident.len();
        if count <= 1 {
            return 0.0;
        }
        let has_mixed_dir = incident.iter().any(|(_, out)| *out != outgoing);
        let any_labeled = incident
            .iter()
            .any(|(index, _)| graph.edges[*index].label.is_some());
        // LR 容器的汇点即使有三条以上无标签入边，也必须保留可分辨的端口。
        let lr_container_sink = lr_bands.is_some()
            && graph.direction == Direction::LeftToRight
            && !outgoing
            && !any_labeled;
        // 同一对节点间的平行同向或双向边必须各自占用独立端口。
        let repeated = incident.iter().any(|(index, _)| {
            incident.iter().any(|(other, _)| {
                other != index
                    && ((graph.edges[*index].from == graph.edges[*other].from
                        && graph.edges[*index].to == graph.edges[*other].to)
                        || (graph.edges[*index].from == graph.edges[*other].to
                            && graph.edges[*index].to == graph.edges[*other].from))
            })
        });
        let (rect, shape) = nodes[node_index];
        let span = if lr_bands.is_some() {
            (if is_vertical { rect.width } else { rect.height }) * PORT_SPAN_RATIO
        } else {
            super::safe_port_half_span(shape, rect, is_vertical)
        };
        let uniform = 2.0 * span / (count - 1) as f64;
        if !distinct_ports
            && !lr_container_sink
            && !repeated
            && !has_mixed_dir
            && !any_labeled
            && (nodes.len() > 48 || count > 6 || uniform < 4.0)
        {
            return 0.0;
        }
        let position = incident
            .iter()
            .position(|&(index, out)| index == edge_index && out == outgoing)
            .unwrap_or(0);
        let desired_gap = if distinct_ports {
            port_gap
        } else if lr_bands.is_some() {
            12.0
        } else if any_labeled && is_vertical {
            port_gap.max(22.0)
        } else {
            port_gap
        };
        let spacing = uniform.min(desired_gap);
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
        let kicked_parallel = peers > 1 && slot > 0 && !band_directed && !a_vertical && !b_vertical;
        let endpoint =
            |node_index: usize, rect: Rect, shape, is_vertical, is_positive, delta: f64| {
                let clearance = if kicked_parallel {
                    28.0 + slot as f64 * 4.0
                } else {
                    CLEARANCE
                };
                let max_span = if lr_bands.is_some() {
                    (if is_vertical { rect.width } else { rect.height }) * PORT_SPAN_RATIO
                } else {
                    super::safe_port_half_span(shape, rect, is_vertical)
                };
                let fixed = if is_vertical {
                    rect.x + rect.width / 2.0 + delta.clamp(-max_span, max_span)
                } else {
                    rect.y + rect.height / 2.0 + delta.clamp(-max_span, max_span)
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
    // 同列向右多汇入或多扇出时，外侧长边须包住所有同向内侧短边。按嵌套深度
    // 将源短段错开到不越过对端短段的平行车道，避免等长折线抢占后续边唯一通道。
    if lr_bands.is_some() {
        let same_column = |a: Rect, b: Rect| a.x < b.x + b.width && b.x < a.x + a.width;
        let orig_stubs: Vec<(f64, f64)> = ends
            .iter()
            .map(|((_, stub), (_, end))| (stub.x, end.x))
            .collect();
        let right_edges: Vec<usize> = (0..graph.edges.len())
            .filter(|&i| edge_sides[i] == (false, true, false, false) && accepted[i])
            .collect();
        let nesting_depth = |index: usize,
                             peers: &[(usize, bool)],
                             outgoing_group: bool|
         -> usize {
            let ((source, _), (target, _)) = ends[index];
            let dir = target.y - source.y;
            if dir.abs() < 0.001 {
                return 0;
            }
            let src_rect = nodes[graph.edges[index].from].0;
            let dst_rect = nodes[graph.edges[index].to].0;
            let candidates: Vec<usize> = peers
                .iter()
                .filter(|&&(_, out)| out == outgoing_group)
                .map(|&(i, _)| i)
                .filter(|&i| {
                    if edge_sides[i] != (false, true, false, false) || !accepted[i] {
                        return false;
                    }
                    let ((a, _), (b, _)) = ends[i];
                    let same_col = if outgoing_group {
                        same_column(dst_rect, nodes[graph.edges[i].to].0)
                    } else {
                        same_column(src_rect, nodes[graph.edges[i].from].0)
                    };
                    same_col && (b.y - a.y) * dir > 0.0
                })
                .collect();
            fn depth_of(
                cur: usize,
                dir: f64,
                ends: &[Ends],
                candidates: &[usize],
                outgoing_group: bool,
                memo: &mut BTreeMap<usize, usize>,
                visiting: &mut Vec<usize>,
            ) -> usize {
                if let Some(&d) = memo.get(&cur) {
                    return d;
                }
                if visiting.contains(&cur) {
                    return 0;
                }
                visiting.push(cur);
                let ((cs, _), (ct, _)) = ends[cur];
                let sign = dir.signum();
                let mut best = 0usize;
                for &i in candidates {
                    if i == cur {
                        continue;
                    }
                    let ((a, _), (b, _)) = ends[i];
                    let overlap = if outgoing_group {
                        (ct.y - a.y) * sign > -super::grid::CLOSE_GAP
                    } else {
                        (ct.y - a.y) * dir > 0.0
                    };
                    if (a.y - cs.y) * dir > 0.0 && overlap && (b.y - ct.y) * dir > 0.0 {
                        best = best.max(
                            1 + depth_of(i, dir, ends, candidates, outgoing_group, memo, visiting),
                        );
                    }
                }
                visiting.pop();
                memo.insert(cur, best);
                best
            }
            let mut memo = BTreeMap::new();
            let mut visiting = Vec::new();
            depth_of(
                index,
                dir,
                &ends,
                &candidates,
                outgoing_group,
                &mut memo,
                &mut visiting,
            )
        };
        let mut stub_updates = Vec::new();
        for index in right_edges {
            let edge = &graph.edges[index];
            let ((_, stub), _) = ends[index];
            let (orig_stub_x, orig_end_x) = orig_stubs[index];
            let sink_depth = nesting_depth(index, &port_groups[&(edge.to, false, false)], false);
            let source_depth = nesting_depth(index, &port_groups[&(edge.from, false, true)], true);
            let inner = sink_depth.max(source_depth);
            let lane = orig_stub_x + inner as f64 * super::grid::CLOSE_GAP;
            if inner > 0
                && lane <= orig_end_x + 0.001
                && nodes.iter().enumerate().all(|(i, (r, _))| {
                    i == edge.from || !segment_intersects(stub, Point { x: lane, y: stub.y }, *r)
                })
            {
                stub_updates.push((index, lane));
            }
        }
        for (index, lane) in stub_updates {
            ends[index].0.1.x = lane;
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
