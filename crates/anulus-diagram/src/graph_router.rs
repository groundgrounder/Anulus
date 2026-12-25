//! 统一共享正交布线入口：将全部 8 类带连线 Mermaid 图型收口至单一几何布线引擎。
use crate::geometry::segment_intersects;
use crate::{Direction, Graph, LayoutError, Point, Rect, Shape};

const CLEARANCE: f64 = 10.0;

/// 无标签端口组在节点同侧占用的半幅比例（以边中点为原点）。
pub(crate) const PORT_SPAN_RATIO: f64 = 0.22;
/// 同侧相邻无标签端口的最小中心间距；0.25px 余量吸收浮点误差。
pub(crate) const MIN_PORT_GAP: f64 = 6.0;
const PORT_GAP_MARGIN: f64 = 0.25;

pub(crate) mod engine;
mod grid;
pub(crate) mod label;
pub(crate) mod packing;
mod route_plan;

use engine::{GeometricRequest, PortRule, PortSide, RouteEdge, RouteNode, route_geometric};
use route_plan::{
    band_corridors, clear_side_self_loops, compute_ends, fill_parallel_paths, plan_edges,
};

/// 同侧 `ports` 个端口保持最小间距所需的最短节点边长。
pub(crate) fn min_port_side(ports: usize) -> f64 {
    ports.saturating_sub(1) as f64 * (MIN_PORT_GAP + PORT_GAP_MARGIN) / (2.0 * PORT_SPAN_RATIO)
}

/// 节点在指定轴向（`vertical = true` 表示顶/底水平边，`false` 表示左/右竖直边）上
/// 避开圆角与斜边端点后的安全端口半幅（以边中点为原点）。
pub(crate) fn safe_port_half_span(shape: Shape, rect: Rect, vertical: bool) -> f64 {
    let len = if vertical { rect.width } else { rect.height };
    if len <= 4.0 {
        return 0.0;
    }
    let raw = match shape {
        Shape::Rectangle | Shape::Rounded | Shape::Container => {
            let radius = 10.0_f64.min(rect.height / 2.0).min(rect.width / 2.0);
            (len / 2.0 - radius - 1.5).max(0.0).min(len * 0.36)
        }
        Shape::Stadium => {
            let radius = rect.height.min(rect.width) / 2.0;
            if vertical {
                (rect.width / 2.0 - radius - 2.0)
                    .max(0.0)
                    .min(rect.width * 0.36)
            } else {
                (rect.height * 0.22).min((rect.height / 2.0 - 4.0).max(0.0))
            }
        }
        Shape::Diamond => len * 0.22,
        Shape::Hexagon => {
            if vertical {
                (rect.width * 0.34 - 3.0).max(0.0).min(rect.width * 0.32)
            } else {
                rect.height * 0.22
            }
        }
        Shape::Trapezoid
        | Shape::TrapezoidReverse
        | Shape::Parallelogram
        | Shape::ParallelogramReverse
        | Shape::Asymmetric => {
            if vertical {
                (rect.width * 0.34 - 3.0).max(0.0).min(rect.width * 0.32)
            } else {
                rect.height * 0.24
            }
        }
        Shape::Circle | Shape::DoubleCircle | Shape::Cloud => len * 0.24,
        Shape::Document => {
            let cr = 6.0_f64.min(rect.width * 0.18).min(rect.height * 0.18);
            if vertical {
                (rect.width / 2.0 - cr - 2.0)
                    .max(0.0)
                    .min(rect.width * 0.34)
            } else {
                (rect.height / 2.0 - cr - 4.0)
                    .max(0.0)
                    .min(rect.height * 0.26)
            }
        }
        Shape::Delay => {
            let rr = (rect.height / 2.0).min(rect.width * 0.45);
            if vertical {
                (rect.width / 2.0 - rr - 2.0)
                    .max(0.0)
                    .min(rect.width * 0.32)
            } else {
                rect.height * 0.24
            }
        }
        Shape::NotchedRectangle => {
            let cut = (rect.height * 0.30)
                .clamp(8.0, 15.0)
                .min(rect.width * 0.28)
                .min(rect.height * 0.45);
            if vertical {
                (rect.width / 2.0 - cut - 2.0)
                    .max(0.0)
                    .min(rect.width * 0.34)
            } else {
                (rect.height / 2.0 - cut - 2.0)
                    .max(0.0)
                    .min(rect.height * 0.30)
            }
        }
        Shape::ManualInput => {
            if vertical {
                (rect.width * 0.34 - 2.0).max(0.0)
            } else {
                rect.height * 0.24
            }
        }
        Shape::Cylinder => {
            let cap = (rect.height * 0.18).min(10.0);
            if vertical {
                rect.width * 0.30
            } else {
                (rect.height / 2.0 - cap - 2.0)
                    .max(0.0)
                    .min(rect.height * 0.30)
            }
        }
        Shape::Comment => {
            let radius = 8.0_f64.min(rect.height / 2.0).min(rect.width / 2.0);
            (len / 2.0 - radius - 2.0).max(0.0).min(len * 0.34)
        }
        Shape::Subroutine => {
            if vertical {
                (rect.width / 2.0 - 9.0).max(0.0).min(rect.width * 0.34)
            } else {
                rect.height * 0.34
            }
        }
        Shape::Text => len * 0.34,
    };
    raw.min((len / 2.0 - 2.0).max(0.0))
}

/// TB/BT 顶/底边容纳 `ports` 个清晰分离端口所需的最短节点宽度（考虑形状圆角/斜边）。
pub(crate) fn min_port_width_for_shape(shape: Shape, ports: usize, height: f64) -> f64 {
    if ports <= 1 {
        return 0.0;
    }
    let half_span = (ports - 1) as f64 * (MIN_PORT_GAP + PORT_GAP_MARGIN) / 2.0;
    match shape {
        Shape::Rectangle | Shape::Rounded | Shape::Container => {
            (2.0 * (half_span + 11.5)).max(half_span / 0.36 * 2.0)
        }
        Shape::Stadium => (2.0 * (half_span + height / 2.0 + 2.0)).max(half_span / 0.36 * 2.0),
        Shape::Diamond => half_span / 0.22 * 2.0,
        _ => half_span / 0.28 * 2.0,
    }
}

pub(crate) struct Routes {
    pub paths: Vec<Vec<Point>>,
    pub labels: Vec<Option<Rect>>,
}

#[derive(Clone, Copy)]
pub(crate) struct RoutePolicy<'a> {
    pub accepted: &'a [bool],
    pub lr_bands: Option<&'a [usize]>,
    /// 横向流程（LR/RL）每个节点所在的物理行带；用于带间走廊泳道与跨带边的
    /// 纵向越界约束（跨带边不得翻越源带顶缘或目标带底缘）。
    pub row_bands: Option<&'a [usize]>,
    pub distinct_ports: bool,
    /// 同侧相邻端口的最小中心间距上限；UML 端点标记需要更大的净空。
    pub port_gap: f64,
}

/// 类图与 ER 图共用：经统一几何布线引擎路由，`port_gap = 20.0` 保留菱形、
/// 空心三角与鸦脚基数净空，命名空间容器仅对端点祖先开放。
pub(crate) fn route_uml(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    containers: &[(Rect, f64)],
    soft: &[Rect],
    accepted: &[bool],
    size: (f64, f64),
    labels: &[Option<(f64, f64)>],
) -> Result<Routes, LayoutError> {
    Ok(route_structured(
        graph, nodes, containers, soft, accepted, size, labels, 20.0, false,
    ))
}

/// 状态图：经统一几何布线引擎路由，`port_gap = 12.0`，支持侧边自环与逆向转换分侧。
pub(crate) fn route_state(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    accepted: &[bool],
    size: (f64, f64),
    labels: &[Option<(f64, f64)>],
) -> Result<Routes, LayoutError> {
    Ok(route_structured(
        graph,
        nodes,
        &[],
        &[],
        accepted,
        size,
        labels,
        12.0,
        true,
    ))
}

#[allow(clippy::too_many_arguments)]
fn route_structured(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    containers: &[(Rect, f64)],
    soft: &[Rect],
    accepted: &[bool],
    size: (f64, f64),
    labels: &[Option<(f64, f64)>],
    port_gap: f64,
    lateral_backward: bool,
) -> Routes {
    let vertical = matches!(
        graph.direction,
        Direction::TopToBottom | Direction::BottomToTop
    );
    let (seeds, seed_labels) = clear_side_self_loops(graph, nodes, size, labels, port_gap);
    let mut route_nodes: Vec<RouteNode> = nodes
        .iter()
        .map(|&(rect, shape)| RouteNode {
            rect,
            shape,
            container: false,
            header: 0.0,
        })
        .collect();
    for &(rect, header) in containers {
        route_nodes.push(RouteNode {
            rect,
            shape: Shape::Rounded,
            container: true,
            header,
        });
    }
    let reverse_side = if vertical {
        PortSide::Left
    } else {
        PortSide::Top
    };
    let route_edges: Vec<RouteEdge> = graph
        .edges
        .iter()
        .enumerate()
        .map(|(index, edge)| {
            let has_reverse_pair = edge.from != edge.to
                && graph
                    .edges
                    .iter()
                    .any(|other| other.from == edge.to && other.to == edge.from);
            let use_lateral =
                !accepted[index] && edge.from != edge.to && (has_reverse_pair || lateral_backward);
            let (from_port, to_port) = if let Some(path) = &seeds[index] {
                let side = PortSide::from_axis(false, path[1].x > path[0].x);
                let rule = |point, stub| PortRule::PreferredAt { side, point, stub };
                (rule(path[0], path[1]), rule(path[3], path[2]))
            } else if use_lateral {
                (
                    PortRule::Preferred(reverse_side),
                    PortRule::Preferred(reverse_side),
                )
            } else {
                (PortRule::Auto, PortRule::Auto)
            };
            RouteEdge {
                from: edge.from,
                to: edge.to,
                from_port,
                to_port,
                allow_trunk: false,
                label: labels[index],
                y_bounds: None,
                seed: seeds[index].clone(),
                seed_label: seed_labels[index],
                start_marker: edge.connector.start != crate::Marker::None,
                end_marker: edge.connector.end != crate::Marker::None,
            }
        })
        .collect();
    let routed = engine::route_with_clearance(
        &GeometricRequest {
            canvas: size,
            nodes: &route_nodes,
            soft,
            existing_paths: &[],
            existing_labels: &[],
            edges: &route_edges,
            port_gap,
            label_pads: &label::FLOWCHART_PADS,
            extra_ys: &[],
            center_vertical: true,
        },
        port_gap,
        port_gap,
    );
    Routes {
        paths: routed.paths,
        labels: routed.labels,
    }
}

/// 流程图主入口：复用同源分支平面嵌入、`previous` 保位与 LR 容器平行边种子，
/// 其余连线与边标签全部交由统一共享几何正交布线引擎完成。
pub(crate) fn route(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    policy: RoutePolicy<'_>,
    width: f64,
    height: f64,
    label_widths: &[Option<f64>],
    previous: Option<&crate::PreviousGraph>,
) -> Result<Routes, LayoutError> {
    let mut seeds = if let Some(paths) = branch_routes(graph, nodes, width) {
        paths
            .into_iter()
            .map(|p| (!p.is_empty()).then_some(p))
            .collect()
    } else {
        retained_paths(graph, nodes, width, height, previous)
    };

    let lr_bands = policy
        .lr_bands
        .filter(|_| graph.direction == Direction::LeftToRight);
    let vertical = matches!(
        graph.direction,
        Direction::TopToBottom | Direction::BottomToTop
    );
    let positive = matches!(
        graph.direction,
        Direction::TopToBottom | Direction::LeftToRight
    );
    let plan = plan_edges(
        graph,
        nodes,
        policy.accepted,
        lr_bands,
        vertical,
        positive,
        None,
    );
    let ends = compute_ends(
        graph,
        nodes,
        policy.accepted,
        lr_bands,
        &plan,
        policy.distinct_ports,
        policy.port_gap,
    );
    fill_parallel_paths(
        graph,
        nodes,
        &ends,
        &plan.sides,
        policy.accepted,
        lr_bands,
        &mut seeds,
    );
    let (corridor_ys, y_bounds) = band_corridors(graph, nodes, policy.row_bands);
    let route_nodes: Vec<RouteNode> = nodes
        .iter()
        .map(|&(rect, shape)| RouteNode {
            rect,
            shape,
            container: false,
            header: 0.0,
        })
        .collect();
    let route_edges: Vec<RouteEdge> = graph
        .edges
        .iter()
        .enumerate()
        .map(|(index, edge)| {
            let (a_vertical, a_positive, b_vertical, b_positive) = plan.sides[index];
            let from_side = PortSide::from_axis(a_vertical, a_positive);
            let to_side = PortSide::from_axis(b_vertical, b_positive);
            let ((from_pt, from_stub), (to_pt, to_stub)) = ends[index];
            let band_locked = lr_bands.is_some() && policy.accepted[index];
            let (from_port, to_port) = if band_locked {
                (
                    PortRule::FixedAt {
                        side: from_side,
                        point: from_pt,
                        stub: from_stub,
                    },
                    PortRule::FixedAt {
                        side: to_side,
                        point: to_pt,
                        stub: to_stub,
                    },
                )
            } else {
                (
                    PortRule::PreferredAt {
                        side: from_side,
                        point: from_pt,
                        stub: from_stub,
                    },
                    PortRule::PreferredAt {
                        side: to_side,
                        point: to_pt,
                        stub: to_stub,
                    },
                )
            };
            let allow_trunk = edge.label.is_none()
                && plan.peer_counts[index] == 1
                && lr_bands.is_none()
                && !policy.distinct_ports;
            RouteEdge {
                from: edge.from,
                to: edge.to,
                from_port,
                to_port,
                allow_trunk,
                label: label_widths[index].map(|w| (w, label::EDGE_LABEL_HEIGHT)),
                y_bounds: y_bounds[index],
                seed: seeds[index].clone(),
                seed_label: None,
                start_marker: edge.connector.start != crate::Marker::None,
                end_marker: edge.connector.end != crate::Marker::None,
            }
        })
        .collect();
    let routed = route_geometric(&GeometricRequest {
        canvas: (width, height),
        nodes: &route_nodes,
        soft: &[],
        existing_paths: &[],
        existing_labels: &[],
        edges: &route_edges,
        port_gap: policy.port_gap,
        label_pads: &label::FLOWCHART_PADS,
        extra_ys: &corridor_ys,
        center_vertical: false,
    });
    Ok(Routes {
        paths: routed.paths,
        labels: routed.labels,
    })
}

/// 旧通道只有在端点、真实轮廓和当前全部障碍仍有效时才能复用。
fn retained_paths(
    graph: &Graph,
    nodes: &[(Rect, Shape)],
    width: f64,
    height: f64,
    previous: Option<&crate::PreviousGraph>,
) -> Vec<Option<Vec<Point>>> {
    let Some(previous) = previous.filter(|old| {
        old.direction == graph.direction && !graph.edges.iter().any(|edge| edge.label.is_some())
    }) else {
        return vec![None; graph.edges.len()];
    };
    graph
        .edges
        .iter()
        .map(|edge| {
            if edge.label.is_some() {
                return None;
            }
            let mut points = previous
                .edges
                .iter()
                .find(|old| old.edge_id == edge.id)?
                .points
                .clone();
            if points.len() < 2 {
                return None;
            }
            let is_orthogonal = points.windows(2).all(|pair| {
                (pair[0].x - pair[1].x).abs() <= 0.001 || (pair[0].y - pair[1].y).abs() <= 0.001
            });
            if !is_orthogonal {
                let unchanged = [edge.from, edge.to].into_iter().all(|node| {
                    previous
                        .nodes
                        .iter()
                        .find(|n| n.node_id == graph.nodes[node].id)
                        .is_some_and(|old| {
                            let rect = nodes[node].0;
                            (rect.x - old.rect.x).abs() < 0.01
                                && (rect.y - old.rect.y).abs() < 0.01
                                && (rect.width - old.rect.width).abs() < 0.01
                                && (rect.height - old.rect.height).abs() < 0.01
                        })
                });
                if !unchanged {
                    return None;
                }
                if points.iter().any(|p| {
                    !p.x.is_finite()
                        || !p.y.is_finite()
                        || p.x < 1.0
                        || p.x > width - 1.0
                        || p.y < 1.0
                        || p.y > height - 1.0
                }) {
                    return None;
                }
                for (i, pair) in points.windows(2).enumerate() {
                    if nodes.iter().enumerate().any(|(n, (rect, _))| {
                        !(i == 0 && n == edge.from || i == points.len() - 2 && n == edge.to)
                            && segment_intersects(pair[0], pair[1], *rect)
                    }) {
                        return None;
                    }
                }
                return Some(points);
            }
            for (node, at, adjacent) in [
                (edge.from, 0, 1),
                (edge.to, points.len() - 1, points.len() - 2),
            ] {
                let old = previous
                    .nodes
                    .iter()
                    .find(|n| n.node_id == graph.nodes[node].id)?
                    .rect;
                let (rect, shape) = nodes[node];
                let tip = points[at];
                let next = points[adjacent];
                let vertical = (tip.x - next.x).abs() < 0.001;
                let positive = if vertical {
                    next.y > tip.y
                } else {
                    next.x > tip.x
                };
                let fixed = if vertical {
                    rect.x + (tip.x - old.x) / old.width * rect.width
                } else {
                    rect.y + (tip.y - old.y) / old.height * rect.height
                };
                let tip = crate::shape::port(shape, rect, vertical, fixed, positive);
                points[at] = tip;
                if points.len() > 2 {
                    if vertical {
                        points[adjacent].x = tip.x;
                    } else {
                        points[adjacent].y = tip.y;
                    }
                }
                let next = points[adjacent];
                if if vertical {
                    (next.y - tip.y) * if positive { 1.0 } else { -1.0 } <= 0.0
                } else {
                    (next.x - tip.x) * if positive { 1.0 } else { -1.0 } <= 0.0
                } {
                    return None;
                }
            }
            if points.iter().any(|p| {
                !p.x.is_finite()
                    || !p.y.is_finite()
                    || p.x < 1.0
                    || p.x > width - 1.0
                    || p.y < 1.0
                    || p.y > height - 1.0
            }) {
                return None;
            }
            for (i, pair) in points.windows(2).enumerate() {
                if (pair[0].x - pair[1].x).abs() > 0.001 && (pair[0].y - pair[1].y).abs() > 0.001 {
                    return None;
                }
                if nodes.iter().enumerate().any(|(n, (rect, _))| {
                    !(i == 0 && n == edge.from || i == points.len() - 2 && n == edge.to)
                        && segment_intersects(pair[0], pair[1], *rect)
                }) {
                    return None;
                }
            }
            Some(points)
        })
        .collect()
}

/// 单分叉、多条完整链、单汇合的平面嵌入。输入和输出分别沿两侧，带内按端口次序留通道。
fn branch_routes(graph: &Graph, nodes: &[(Rect, Shape)], width: f64) -> Option<Vec<Vec<Point>>> {
    if graph.direction != Direction::TopToBottom
        || graph.edges.iter().any(|edge| {
            edge.label.is_some()
                || edge.connector.start != crate::Marker::None
                || edge.connector.line != crate::EdgeLine::Solid
        })
    {
        return None;
    }
    let mut incoming = vec![Vec::new(); nodes.len()];
    let mut outgoing = vec![Vec::new(); nodes.len()];
    for edge in &graph.edges {
        incoming[edge.to].push(edge.from);
        outgoing[edge.from].push(edge.to);
    }
    let roots: Vec<_> = (0..nodes.len())
        .filter(|i| incoming[*i].is_empty())
        .collect();
    if roots.len() != 1 {
        return None;
    }
    let root = roots[0];
    let branches = outgoing[root].len();
    let merges: Vec<_> = (0..nodes.len())
        .filter(|i| incoming[*i].len() >= 3)
        .collect();
    if branches < 3 || merges.len() != 1 {
        return None;
    }
    let sink = merges[0];
    if (0..nodes.len())
        .any(|i| i != root && i != sink && (incoming[i].len() != 1 || outgoing[i].len() > 2))
        || outgoing[sink].len() > 1
    {
        return None;
    }
    let mut result = Vec::new();
    for edge in &graph.edges {
        let (a, ashape) = nodes[edge.from];
        let (b, bshape) = nodes[edge.to];
        let points = if edge.from == root {
            let y = b.y - 16.0;
            let lane = 14.0;
            let source = crate::shape::port(ashape, a, false, a.y + a.height / 2.0, false);
            let target = crate::shape::port(bshape, b, true, b.x + b.width / 2.0, false);
            vec![
                source,
                Point {
                    x: lane,
                    y: source.y,
                },
                Point { x: lane, y },
                Point { x: target.x, y },
                target,
            ]
        } else if edge.to == sink {
            let y = a.y + a.height + 16.0;
            let lane = width - 14.0;
            let source = crate::shape::port(ashape, a, true, a.x + a.width / 2.0, true);
            let target = crate::shape::port(bshape, b, false, b.y + b.height / 2.0, true);
            vec![
                source,
                Point { x: source.x, y },
                Point { x: lane, y },
                Point {
                    x: lane,
                    y: target.y,
                },
                target,
            ]
        } else {
            let source = crate::shape::port(ashape, a, true, a.x + a.width / 2.0, true);
            let target = crate::shape::port(bshape, b, true, b.x + b.width / 2.0, false);
            if (source.x - target.x).abs() > 0.01 {
                result.push(Vec::new());
                continue;
            }
            vec![source, target]
        };
        // 通道不足时交还一般路由，不能穿节点作为回退。
        if points.windows(2).any(|pair| {
            nodes.iter().enumerate().any(|(i, (r, _))| {
                i != edge.from && i != edge.to && segment_intersects(pair[0], pair[1], *r)
            })
        }) {
            return None;
        }
        result.push(simplify(points));
    }
    Some(result)
}

fn orthogonal_cross(first: &[Point], second: &[Point]) -> bool {
    first.windows(2).any(|a| {
        second.windows(2).any(|b| {
            let (a0, a1) = (a[0], a[1]);
            let (b0, b1) = (b[0], b[1]);
            if (a0.y - a1.y).abs() < 0.001 && (b0.x - b1.x).abs() < 0.001 {
                a0.y > b0.y.min(b1.y) + 0.001
                    && a0.y < b0.y.max(b1.y) - 0.001
                    && b0.x > a0.x.min(a1.x) + 0.001
                    && b0.x < a0.x.max(a1.x) - 0.001
            } else if (a0.x - a1.x).abs() < 0.001 && (b0.y - b1.y).abs() < 0.001 {
                a0.x > b0.x.min(b1.x) + 0.001
                    && a0.x < b0.x.max(b1.x) - 0.001
                    && b0.y > a0.y.min(a1.y) + 0.001
                    && b0.y < a0.y.max(a1.y) - 0.001
            } else {
                false
            }
        })
    })
}

fn simplify(points: Vec<Point>) -> Vec<Point> {
    let mut result: Vec<Point> = Vec::new();
    for point in points {
        if result
            .last()
            .is_some_and(|last| (last.x - point.x).abs() + (last.y - point.y).abs() < 0.001)
        {
            continue;
        }
        while result.len() >= 2 {
            let a = result[result.len() - 2];
            let b = result[result.len() - 1];
            if ((a.x - b.x).abs() < 0.001
                && (b.x - point.x).abs() < 0.001
                && (b.y - a.y) * (point.y - b.y) >= 0.0)
                || ((a.y - b.y).abs() < 0.001
                    && (b.y - point.y).abs() < 0.001
                    && (b.x - a.x) * (point.x - b.x) >= 0.0)
            {
                result.pop();
            } else {
                break;
            }
        }
        result.push(point);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route_conflicts(graph: &Graph, paths: &[Vec<Point>]) -> usize {
        let mut score = 0;
        for (i, a) in paths.iter().enumerate() {
            for (j, b) in paths.iter().enumerate().skip(i + 1) {
                for a in a.windows(2) {
                    for b in b.windows(2) {
                        let ah = (a[0].y - a[1].y).abs() < 0.001;
                        let bh = (b[0].y - b[1].y).abs() < 0.001;
                        if ah == bh {
                            let overlap = if ah {
                                (a[0].y - b[0].y).abs() < 0.001
                                    && a[0].x.min(a[1].x) < b[0].x.max(b[1].x) - 0.001
                                    && b[0].x.min(b[1].x) < a[0].x.max(a[1].x) - 0.001
                            } else {
                                (a[0].x - b[0].x).abs() < 0.001
                                    && a[0].y.min(a[1].y) < b[0].y.max(b[1].y) - 0.001
                                    && b[0].y.min(b[1].y) < a[0].y.max(a[1].y) - 0.001
                            };
                            let (first, second) = (&graph.edges[i], &graph.edges[j]);
                            if overlap
                                && (first.label.is_some()
                                    || second.label.is_some()
                                    || first.from != second.from && first.to != second.to
                                    || first.from == second.from && first.to == second.to)
                            {
                                score += 1000;
                            }
                            continue;
                        }
                        let (h, v) = if ah { (a, b) } else { (b, a) };
                        if v[0].x > h[0].x.min(h[1].x) + 0.001
                            && v[0].x < h[0].x.max(h[1].x) - 0.001
                            && h[0].y > v[0].y.min(v[1].y) + 0.001
                            && h[0].y < v[0].y.max(v[1].y) - 0.001
                        {
                            score += 1;
                        }
                    }
                }
            }
        }
        score
    }

    #[test]
    fn unchanged_fanout_channels_are_reusable() {
        let crate::Diagram::Graph(graph) =
            crate::parse_diagram(include_str!("../tests/fixtures/fanout.mmd")).unwrap()
        else {
            panic!("expected graph")
        };
        let before = crate::layout_graph(
            &graph,
            &crate::LayoutOptions::default(),
            &mut crate::SystemFonts::new().unwrap(),
        )
        .unwrap();
        let nodes = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (before.previous.nodes[i].rect, node.shape))
            .collect::<Vec<_>>();
        let seeds = retained_paths(
            &graph,
            &nodes,
            before.scene.width,
            before.scene.height,
            Some(&before.previous),
        );
        assert_eq!(
            seeds.iter().filter(|p| p.is_some()).count(),
            graph.edges.len()
        );
    }

    #[test]
    fn fanout_edits_preserve_clear_channels() {
        let source = include_str!("../tests/fixtures/fanout.mmd");
        let crate::Diagram::Graph(graph) = crate::parse_diagram(source).unwrap() else {
            panic!("expected graph")
        };
        let mut fonts = crate::SystemFonts::new().unwrap();
        for width in [700.0, 1100.0] {
            let before = crate::layout_graph(
                &graph,
                &crate::LayoutOptions {
                    width,
                    ..Default::default()
                },
                &mut fonts,
            )
            .unwrap();
            for edited in [
                format!("{source}\nJ1 --> added[新增叶]\n"),
                source.replacen("J1 --> done([汇合])", "", 1),
            ] {
                let crate::Diagram::Graph(graph) = crate::parse_diagram(&edited).unwrap() else {
                    panic!("expected graph")
                };
                let after = crate::layout_graph(
                    &graph,
                    &crate::LayoutOptions {
                        width,
                        previous: Some(before.previous.clone()),
                        ..Default::default()
                    },
                    &mut fonts,
                )
                .unwrap();
                let paths = after
                    .previous
                    .edges
                    .iter()
                    .map(|edge| edge.points.clone())
                    .collect::<Vec<_>>();
                let score = route_conflicts(&graph, &paths);
                assert_eq!(score, 0, "width={width} source={edited} paths={paths:?}");
            }
        }
    }
}
