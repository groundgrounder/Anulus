//! 嵌套 subgraph 容器的自底向上递归布局、层次合成与跨容器边界连线路由。

use super::*;
use std::collections::HashSet;

pub(super) struct ContainerContent {
    scene: Scene,
    bounds: Option<Rect>,
}

pub(super) fn style_for_node(graph: &Graph, node: &crate::GraphNode) -> crate::Style {
    let mut style = node
        .class
        .as_ref()
        .and_then(|class| graph.class_defs.get(class))
        .cloned()
        .unwrap_or_default();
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
    style
}

fn is_cross_boundary_edge(graph: &Graph, edge: &crate::Edge) -> bool {
    graph.nodes[edge.from].owner != edge.container || graph.nodes[edge.to].owner != edge.container
}

fn collect_scope_edges(
    graph: &Graph,
    scope: Option<usize>,
    local_index: &HashMap<usize, usize>,
) -> Vec<crate::Edge> {
    let mut edges = Vec::new();
    let mut pairs: HashSet<(usize, usize)> = HashSet::new();
    for edge in &graph.edges {
        if edge.container != scope || is_cross_boundary_edge(graph, edge) {
            continue;
        }
        if let (Some(&from), Some(&to)) = (local_index.get(&edge.from), local_index.get(&edge.to)) {
            let mut local = edge.clone();
            local.from = from;
            local.to = to;
            local.container = None;
            pairs.insert((from, to));
            edges.push(local);
        }
    }
    // 为归属当前作用域的跨边界边注入不可见排序边，保证源/目标子容器相对分层与排序合理。
    let mut synthetic_id = 0x7fff_0000usize;
    for edge in &graph.edges {
        if edge.container != scope || !is_cross_boundary_edge(graph, edge) {
            continue;
        }
        let Some(mf_global) = graph.direct_child_in_scope(edge.from, scope) else {
            continue;
        };
        let Some(mt_global) = graph.direct_child_in_scope(edge.to, scope) else {
            continue;
        };
        let (Some(&from), Some(&to)) = (local_index.get(&mf_global), local_index.get(&mt_global))
        else {
            continue;
        };
        if from == to || pairs.contains(&(from, to)) || pairs.contains(&(to, from)) {
            continue;
        }
        pairs.insert((from, to));
        synthetic_id += 1;
        edges.push(crate::Edge {
            id: synthetic_id,
            from,
            to,
            source_range: edge.source_range.clone(),
            connector_range: edge.connector_range.clone(),
            label: None,
            label_range: None,
            connector: crate::Connector::default(),
            visible: false,
            container: None,
        });
    }
    edges
}

fn is_placeholder_primitive(primitive: &Primitive, container_rects: &[Rect]) -> bool {
    matches!(
        primitive,
        Primitive::GraphShape { rect, .. } if container_rects.contains(rect)
    ) || matches!(
        primitive,
        Primitive::RoundedRect { rect, .. }
            if container_rects.iter().any(|c| {
                (rect.x - c.x).abs() < 0.01
                    && (rect.y - (c.y + 1.5)).abs() < 0.01
                    && (rect.width - c.width).abs() < 0.01
                    && (rect.height - c.height).abs() < 0.01
            })
    )
}

pub(super) fn layout_container_graph(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<GraphScene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    let outer_pad = outer_margin(options.width);
    let pad = container_pad(options.width);
    let available = (options.width - outer_pad * 2.0).max(40.0);

    // 按嵌套深度自底向上（叶容器优先）逐层排布容器内容。
    let depths: Vec<usize> = (0..graph.containers.len())
        .map(|i| graph.container_depth(i))
        .collect();
    let mut bottom_up: Vec<usize> = (0..graph.containers.len()).collect();
    bottom_up.sort_by(|&a, &b| depths[b].cmp(&depths[a]).then(a.cmp(&b)));

    let mut contents: Vec<Option<ContainerContent>> =
        (0..graph.containers.len()).map(|_| None).collect();
    let mut sizes = HashMap::<usize, (f64, f64)>::new();

    for container_index in bottom_up {
        let container = &graph.containers[container_index];
        let depth = depths[container_index];
        let max_container_w = (available - (depth as f64) * pad * 2.0).max(40.0);
        let inner_avail = (max_container_w - pad * 2.0).max(36.0);
        let child_layout_w = if options.width >= 320.0 {
            inner_avail.max(120.0)
        } else {
            (inner_avail + outer_margin(options.width) * 2.0).max(120.0)
        };
        let visible_override = (options.width < 320.0).then_some(inner_avail);

        // 直接成员包含直接普通节点与直接子容器节点（子容器按递归排出的尺寸占位）。
        let members: Vec<usize> = container
            .members
            .iter()
            .copied()
            .filter(|&node_idx| graph.nodes[node_idx].owner == Some(container_index))
            .collect();
        let local_index: HashMap<usize, usize> = members
            .iter()
            .enumerate()
            .map(|(local, &global)| (global, local))
            .collect();
        let nodes: Vec<crate::GraphNode> = members
            .iter()
            .map(|&global| {
                let mut node = graph.nodes[global].clone();
                node.owner = None;
                if node.kind == crate::GraphNodeKind::Container {
                    node.label.clear();
                    node.preferred_size = sizes.get(&global).copied();
                } else {
                    node.preferred_size = None;
                }
                node
            })
            .collect();
        let edges = collect_scope_edges(graph, Some(container_index), &local_index);
        let inner_graph = Graph {
            title: None,
            direction: container.direction,
            warnings: graph.warnings.clone(),
            nodes,
            edges,
            class_defs: graph.class_defs.clone(),
            inline_styles: graph.inline_styles.clone(),
            forest: graph.forest,
            containers: Vec::new(),
            uses_v11_syntax: false,
        };
        let inner = if inner_graph.nodes.is_empty() {
            ContainerContent {
                scene: Scene {
                    width: child_layout_w,
                    height: CONTAINER_TITLE_GAP + pad * 2.0,
                    primitives: Vec::new(),
                    hit_regions: Vec::new(),
                    metrics: Metrics {
                        columns: 1,
                        diagram_height: CONTAINER_TITLE_GAP + pad * 2.0,
                        min_font_px: 15.0,
                        horizontal_overflow: false,
                        node_overlaps: 0,
                        fonts: Vec::new(),
                        layout_ms: 0.0,
                        root_hue: None,
                        diagram_kind: "flowchart".into(),
                        branch_hues: Vec::new(),
                    },
                },
                bounds: None,
            }
        } else {
            let result = layout_graph_inner(
                &inner_graph,
                &LayoutOptions {
                    width: child_layout_w,
                    theme: options.theme,
                    ..LayoutOptions::default()
                },
                fonts,
                true,
                visible_override,
            )?;
            ContainerContent {
                bounds: scene_content_bounds(&result.scene),
                scene: result.scene,
            }
        };
        let title = &graph.nodes[container.node_index].label;
        let title_width = fonts
            .measure(title, EDGE_LABEL_SIZE, 600)
            .width
            .min((max_container_w - pad * 2.0).max(20.0));
        let content_width = inner.bounds.map_or(0.0, |bounds| bounds.width);
        let content_height = inner.bounds.map_or(0.0, |bounds| bounds.height);
        let min_container_w = 180.0_f64.min(max_container_w);
        let width = (title_width + pad * 2.0 + 16.0)
            .max(content_width + pad * 2.0)
            .max(min_container_w)
            .min(max_container_w);
        let title_height = container_title_height(&container_title_lines(
            title,
            (width - pad * 2.0).max(20.0),
            fonts,
        ));
        let height = if inner.bounds.is_some() {
            title_height + pad + content_height + pad
        } else {
            title_height + pad
        };
        sizes.insert(container.node_index, (width, height));
        contents[container_index] = Some(inner);
    }

    let contents: Vec<ContainerContent> = contents
        .into_iter()
        .map(|item| item.expect("every container laid out"))
        .collect();

    // 根图作用域仅包含顶层普通节点与顶层容器节点（owner.is_none()）。
    let outer_indices: Vec<usize> = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.owner.is_none())
        .map(|(index, _)| index)
        .collect();
    let outer_index: HashMap<usize, usize> = outer_indices
        .iter()
        .enumerate()
        .map(|(outer, &global)| (global, outer))
        .collect();
    let outer_nodes: Vec<crate::GraphNode> = outer_indices
        .iter()
        .map(|&index| {
            let mut node = graph.nodes[index].clone();
            if node.kind == crate::GraphNodeKind::Container {
                node.label.clear();
                node.preferred_size = sizes.get(&index).copied();
            }
            node
        })
        .collect();
    let outer_edges = collect_scope_edges(graph, None, &outer_index);
    let outer_graph = Graph {
        title: None,
        direction: graph.direction,
        warnings: graph.warnings.clone(),
        nodes: outer_nodes,
        edges: outer_edges,
        class_defs: graph.class_defs.clone(),
        inline_styles: graph.inline_styles.clone(),
        forest: graph.forest,
        containers: Vec::new(),
        uses_v11_syntax: false,
    };
    let outer = layout_graph_inner(
        &outer_graph,
        &LayoutOptions {
            width: options.width,
            theme: options.theme,
            previous: options.previous.clone(),
            ..LayoutOptions::default()
        },
        fonts,
        false,
        None,
    )?;

    Ok(compose_container_scene(
        graph, options, fonts, contents, outer, &depths, pad, started,
    ))
}

#[allow(clippy::too_many_arguments)]
fn compose_container_scene(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    contents: Vec<ContainerContent>,
    outer: GraphScene,
    depths: &[usize],
    pad: f64,
    started: Instant,
) -> GraphScene {
    let theme = DiagramTheme::new(options.theme);
    let node_by_id: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| (node.id.as_str(), idx))
        .collect();

    // 全局节点（普通节点 + 容器节点）的最终坐标映射。
    let mut global_rects: HashMap<usize, Rect> = HashMap::new();
    for hit in &outer.scene.hit_regions {
        if let Some(&global_idx) = node_by_id.get(hit.node_id.as_str()) {
            global_rects.insert(global_idx, hit.rect);
        }
    }

    let top_container_ids: HashSet<&str> = graph
        .containers
        .iter()
        .filter(|c| c.parent.is_none())
        .map(|c| graph.nodes[c.node_index].id.as_str())
        .collect();
    let top_container_rects: Vec<Rect> = graph
        .containers
        .iter()
        .filter(|c| c.parent.is_none())
        .filter_map(|c| global_rects.get(&c.node_index).copied())
        .collect();

    let mut primitives: Vec<Primitive> = outer
        .scene
        .primitives
        .iter()
        .filter(|primitive| !is_placeholder_primitive(primitive, &top_container_rects))
        .cloned()
        .collect();
    let mut hits: Vec<HitRegion> = outer
        .scene
        .hit_regions
        .iter()
        .filter(|hit| !top_container_ids.contains(hit.node_id.as_str()))
        .cloned()
        .collect();
    let mut previous_nodes: Vec<crate::GraphAnchor> = outer
        .previous
        .nodes
        .iter()
        .filter(|node| !top_container_ids.contains(node.node_id.as_str()))
        .cloned()
        .collect();

    // 按嵌套深度自顶向下（外层先绘、内层后绘）合成容器与直接成员。
    let mut top_down: Vec<usize> = (0..graph.containers.len()).collect();
    top_down.sort_by(|&a, &b| depths[a].cmp(&depths[b]).then(a.cmp(&b)));

    let mut container_primitives = Vec::new();
    let mut container_hits: Vec<(usize, HitRegion)> = Vec::new();
    let mut container_title_rects: Vec<Rect> = Vec::new();
    let mut min_font = outer.scene.metrics.min_font_px;

    for container_index in top_down {
        let container = &graph.containers[container_index];
        let depth = depths[container_index];
        let node = &graph.nodes[container.node_index];
        let Some(&rect) = global_rects.get(&container.node_index) else {
            continue;
        };
        let style = style_for_node(graph, node);
        let (fill, stroke, title_color) = theme.flowchart_container_colors_at_depth(&style, depth);
        let dash = style
            .stroke_dasharray
            .as_deref()
            .and_then(normalize_dasharray)
            .unwrap_or_default();
        let stroke_width = style.stroke_width.unwrap_or(theme::CONTAINER_STROKE_WIDTH);
        container_primitives.push(Primitive::GraphShape {
            rect,
            shape: Shape::Container,
            outline: crate::shape::outline(Shape::Container, rect),
            details: Vec::new(),
            fill,
            stroke,
            stroke_width: if dash.is_empty() { stroke_width } else { 0.0 },
        });
        push_dashed_outline(
            &mut container_primitives,
            Shape::Container,
            rect,
            stroke,
            stroke_width,
            &dash,
        );
        let title = &node.label;
        let lines = container_title_lines(title, (rect.width - pad * 2.0).max(20.0), fonts);
        let title_height = container_title_height(&lines);
        let title_text_w = lines.iter().map(|(_, m)| m.width).fold(0.0_f64, f64::max);
        if title_text_w > 0.0 {
            container_title_rects.push(Rect {
                x: (rect.x + pad - 2.0).max(rect.x),
                y: rect.y,
                width: (title_text_w + 8.0).min(rect.width),
                height: title_height,
            });
        }
        if style.fill.is_none() && contents[container_index].bounds.is_some() {
            DiagramTheme::push_card_header_band(
                &mut container_primitives,
                rect,
                title_height,
                theme.container_header_fill_at_depth(depth),
                theme.divider,
            );
        }
        let mut baseline = rect.y + 16.5;
        for (_line, measured) in lines {
            let mut x = rect.x + pad;
            for run in measured.runs {
                container_primitives.push(Primitive::Text(TextSpan {
                    text: run.text,
                    baseline: Point { x, y: baseline },
                    width: run.width,
                    font_size: EDGE_LABEL_SIZE,
                    font_weight: 600,
                    font_family: run.font_family,
                    color: title_color,
                }));
                x += run.width;
            }
            baseline += 18.0;
        }
        container_hits.push((
            depth,
            HitRegion {
                label: node.label.clone(),
                prefix: None,
                node_id: node.id.clone(),
                rect,
                can_collapse: false,
                collapsed: false,
                source_range: container.source_range.clone(),
                link_target: None,
                link_heading: None,
            },
        ));
        if let Some(anchor) = outer
            .previous
            .nodes
            .iter()
            .find(|anchor| anchor.node_id == node.id)
            .cloned()
        {
            previous_nodes.push(anchor);
        } else {
            previous_nodes.push(crate::GraphAnchor {
                node_id: node.id.clone(),
                rect,
                rank: 0,
                group: container_index + 1,
            });
        }

        let content = &contents[container_index];
        if let Some(bounds) = content.bounds {
            let mut dx = rect.x + pad - bounds.x;
            let dy = rect.y + title_height + pad - bounds.y;
            if bounds.x + dx + bounds.width > options.width - 1.0 {
                dx = (options.width - 1.0 - bounds.width - bounds.x).max(rect.x + 1.0 - bounds.x);
            }

            // 识别当前容器的直接子容器占位符，将它们记录为全局坐标并在复制图元时剔除占位框。
            let child_container_ids: HashSet<&str> = graph
                .containers
                .iter()
                .filter(|c| c.parent == Some(container_index))
                .map(|c| graph.nodes[c.node_index].id.as_str())
                .collect();
            let mut child_placeholder_rects: Vec<Rect> = Vec::new();
            for hit in &content.scene.hit_regions {
                if child_container_ids.contains(hit.node_id.as_str()) {
                    child_placeholder_rects.push(hit.rect);
                    if let Some(&child_global) = node_by_id.get(hit.node_id.as_str()) {
                        let mut translated = hit.rect;
                        translated.x += dx;
                        translated.y += dy;
                        global_rects.insert(child_global, translated);
                    }
                }
            }

            for primitive in &content.scene.primitives {
                if DiagramTheme::is_canvas_primitive(
                    primitive,
                    content.scene.width,
                    content.scene.height,
                ) || is_placeholder_primitive(primitive, &child_placeholder_rects)
                {
                    continue;
                }
                primitives.push(translated_primitive(primitive, dx, dy));
            }
            for hit in &content.scene.hit_regions {
                if child_container_ids.contains(hit.node_id.as_str()) {
                    continue;
                }
                let mut hit = hit.clone();
                hit.rect.x += dx;
                hit.rect.y += dy;
                if let Some(&global_idx) = node_by_id.get(hit.node_id.as_str()) {
                    global_rects.insert(global_idx, hit.rect);
                }
                hits.push(hit.clone());
                previous_nodes.push(crate::GraphAnchor {
                    node_id: hit.node_id,
                    rect: hit.rect,
                    rank: 0,
                    group: container_index + 1,
                });
            }
            min_font = min_font.min(content.scene.metrics.min_font_px);
        }
    }

    // 容器底板与标题位于画布底板之上、成员图元与跨边界连线之下（外层容器先绘、内层容器后绘）。
    let insert_at = primitives
        .iter()
        .take_while(|p| DiagramTheme::is_canvas_primitive(p, options.width, outer.scene.height))
        .count();
    primitives.splice(insert_at..insert_at, container_primitives);

    // 跨容器边界连线在全部容器合成至最终全局坐标后，交给共享正交布线引擎统一路由：
    // 普通节点为卡片硬障碍，容器只对端点祖先开放，标题栏与已有标签为软障碍。
    let cross_edges: Vec<&crate::Edge> = graph
        .edges
        .iter()
        .filter(|edge| {
            edge.visible
                && is_cross_boundary_edge(graph, edge)
                && global_rects.contains_key(&edge.from)
                && global_rects.contains_key(&edge.to)
        })
        .collect();
    if !cross_edges.is_empty() {
        use crate::graph_router::engine::{
            GeometricRequest, PortRule, RouteEdge, RouteNode, route_geometric,
        };
        let existing_paths: Vec<Vec<Point>> = primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::GraphPath { points, .. } => Some(points.clone()),
                _ => None,
            })
            .collect();
        let existing_labels: Vec<Rect> = primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::LabelBackground { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        let mut route_index: HashMap<usize, usize> = HashMap::new();
        let mut route_nodes: Vec<RouteNode> = Vec::new();
        for (index, node) in graph.nodes.iter().enumerate() {
            if let Some(&rect) = global_rects.get(&index) {
                route_index.insert(index, route_nodes.len());
                route_nodes.push(RouteNode {
                    rect,
                    shape: node.shape,
                    container: node.kind == crate::GraphNodeKind::Container,
                    header: 0.0,
                });
            }
        }
        let measured: Vec<Option<crate::Measurement>> = cross_edges
            .iter()
            .map(|edge| {
                edge.label
                    .as_deref()
                    .map(str::trim_end)
                    .filter(|label| !label.is_empty())
                    .map(|label| fonts.measure(label, EDGE_LABEL_SIZE, 400))
            })
            .collect();
        let route_edges: Vec<RouteEdge> = cross_edges
            .iter()
            .zip(&measured)
            .map(|(edge, measured)| {
                let mut route = RouteEdge::simple(
                    route_index[&edge.from],
                    route_index[&edge.to],
                    PortRule::Auto,
                    PortRule::Auto,
                    measured
                        .as_ref()
                        .map(|measured| (measured.width, EDGE_LABEL_HEIGHT)),
                );
                route.start_marker = edge.connector.start != crate::Marker::None;
                route.end_marker = edge.connector.end != crate::Marker::None;
                route
            })
            .collect();
        let mut soft = container_title_rects.clone();
        soft.extend(existing_labels.iter().copied());
        let mut routed = route_geometric(&GeometricRequest {
            canvas: (options.width, outer.scene.height),
            nodes: &route_nodes,
            soft: &soft,
            existing_paths: &existing_paths,
            existing_labels: &existing_labels,
            edges: &route_edges,
            port_gap: 12.0,
            label_pads: &crate::graph_router::label::FLOWCHART_PADS,
            extra_ys: &[],
            center_vertical: false,
        });

        // 将跨容器边界折线平滑拟合为无 90° 死角的风格 3 样条（避让非端点卡片、非祖先容器与标题栏）。
        let contains_rect_loose = |outer_r: Rect, inner_r: Rect| {
            inner_r.x >= outer_r.x - 0.5
                && inner_r.y >= outer_r.y - 0.5
                && inner_r.x + inner_r.width <= outer_r.x + outer_r.width + 0.5
                && inner_r.y + inner_r.height <= outer_r.y + outer_r.height + 0.5
        };
        let mut smoothed = routed.paths.clone();
        for (idx, edge) in cross_edges.iter().enumerate() {
            if smoothed[idx].len() <= 2 {
                continue;
            }
            let from_idx = route_index[&edge.from];
            let to_idx = route_index[&edge.to];
            let from_rect = route_nodes[from_idx].rect;
            let to_rect = route_nodes[to_idx].rect;
            let mut obstacles: Vec<Rect> = route_nodes
                .iter()
                .enumerate()
                .filter(|&(n, rn)| {
                    if n == from_idx || n == to_idx {
                        return false;
                    }
                    if rn.container
                        && (contains_rect_loose(rn.rect, from_rect)
                            || contains_rect_loose(rn.rect, to_rect))
                    {
                        return false;
                    }
                    true
                })
                .map(|(_, rn)| rn.rect)
                .collect();
            obstacles.extend(container_title_rects.iter().copied());
            let mut avoid_paths = existing_paths.clone();
            for (j, p) in smoothed.iter().enumerate() {
                if j != idx {
                    avoid_paths.push(p.clone());
                }
            }
            let mut avoid_labels = existing_labels.clone();
            for (j, lbl) in routed.labels.iter().enumerate() {
                if j != idx
                    && let Some(r) = lbl
                {
                    avoid_labels.push(*r);
                }
            }
            smoothed[idx] = elk::corridor::smooth_corridor_spline(
                &smoothed[idx],
                &elk::corridor::CorridorSmoothOptions {
                    obstacles: &obstacles,
                    canvas: (options.width, outer.scene.height),
                    min_y: None,
                    avoid_paths: &avoid_paths,
                    avoid_labels: &avoid_labels,
                    clearance: 2.0,
                },
            );
        }
        routed.paths = smoothed;

        if routed.labels.iter().any(Option::is_some) {
            let ordinary_cards: Vec<Rect> = route_nodes
                .iter()
                .filter(|rn| !rn.container)
                .map(|rn| rn.rect)
                .collect();
            let mut label_obstacles = ordinary_cards.clone();
            label_obstacles.extend(container_title_rects.iter().copied());
            let label_sizes: Vec<Option<(f64, f64)>> = measured
                .iter()
                .map(|m| m.as_ref().map(|m| (m.width, EDGE_LABEL_HEIGHT)))
                .collect();
            let start_markers: Vec<bool> = cross_edges
                .iter()
                .map(|e| e.connector.start != crate::Marker::None)
                .collect();
            let end_markers: Vec<bool> = cross_edges
                .iter()
                .map(|e| e.connector.end != crate::Marker::None)
                .collect();
            let cross_axis = if matches!(
                graph.direction,
                Direction::TopToBottom | Direction::BottomToTop
            ) {
                Point { x: 1.0, y: 0.0 }
            } else {
                Point { x: 0.0, y: 1.0 }
            };
            let bow_hints = vec![0.0; cross_edges.len()];
            let loop_apexes = vec![None; cross_edges.len()];
            routed.labels = elk::corridor::verify_or_replace_spline_labels(
                routed.labels,
                &elk::corridor::GeneralLabelInput {
                    paths: &routed.paths,
                    external_paths: &existing_paths,
                    label_sizes: &label_sizes,
                    pads: &crate::graph_router::label::FLOWCHART_PADS,
                    obstacles: &label_obstacles,
                    cards: &ordinary_cards,
                    existing_labels: &existing_labels,
                    start_markers: &start_markers,
                    end_markers: &end_markers,
                    symbol_clearance: 0.0,
                    bow_hints: &bow_hints,
                    loop_apexes: &loop_apexes,
                    cross: cross_axis,
                    bounds: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: options.width,
                        height: outer.scene.height,
                    },
                },
            );
        }

        // 先绘制全部跨边界样条连线，再绘制轻盈无外框光晕标签。
        for (edge, points) in cross_edges.iter().zip(&routed.paths) {
            primitives.push(Primitive::GraphPath {
                edge_id: edge.id,
                corner_radius: 0.0,
                points: points.clone(),
                source_range: edge.source_range.clone(),
                label_range: edge.label_range.clone(),
                line: edge.connector.line,
                start: edge.connector.start,
                end: edge.connector.end,
                color: theme.edge,
                width: if edge.connector.line == crate::EdgeLine::Thick {
                    theme::EDGE_WIDTH_THICK
                } else {
                    theme::EDGE_WIDTH
                },
            });
        }
        for ((edge, measured), rect) in cross_edges.iter().zip(measured).zip(&routed.labels) {
            let (Some(measured), Some(rect)) = (measured, rect) else {
                continue;
            };
            let rect = *rect;
            theme.push_edge_label_halo(&mut primitives, edge.id, rect);
            let mut x = rect.x + (rect.width - measured.width).max(0.0) / 2.0;
            for run in measured.runs {
                if x + run.width > options.width - 2.0 {
                    break;
                }
                primitives.push(Primitive::Text(TextSpan {
                    text: run.text,
                    baseline: Point {
                        x,
                        y: rect.y + EDGE_LABEL_HEIGHT * 0.7,
                    },
                    width: run.width,
                    font_size: EDGE_LABEL_SIZE,
                    font_weight: 400,
                    font_family: run.font_family,
                    color: theme.edge_label_text,
                }));
                x += run.width;
            }
            min_font = min_font.min(EDGE_LABEL_SIZE);
        }
    }

    // 关键命中契约（适配 Apple SceneRenderer.topHit 与 Scene::hit_test）：
    // 普通节点排在最前，容器命中区按深度降序排列（内层容器必须排在外层容器之前）。
    container_hits.sort_by_key(|item| std::cmp::Reverse(item.0));
    hits.extend(container_hits.into_iter().map(|(_, hit)| hit));

    let edges = primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::GraphPath {
                edge_id, points, ..
            } => Some(crate::EdgeAnchor {
                edge_id: *edge_id,
                points: points.clone(),
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    let horizontal_overflow = primitives.iter().any(|primitive| match primitive {
        Primitive::Text(span) => {
            span.baseline.x < 0.0 || span.baseline.x + span.width > options.width
        }
        Primitive::GraphShape { rect, .. } | Primitive::LabelBackground { rect, .. } => {
            rect.x < 0.0 || rect.x + rect.width > options.width
        }
        Primitive::GraphPath { points, width, .. } => points
            .iter()
            .any(|point| point.x - width / 2.0 < 0.0 || point.x + width / 2.0 > options.width),
        Primitive::RoundedRect { .. } | Primitive::Line { .. } => false,
    });
    let node_overlaps = outer.metrics.node_overlaps
        + contents
            .iter()
            .map(|content| content.scene.metrics.node_overlaps)
            .sum::<usize>();
    let all_paths: Vec<Vec<Point>> = primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::GraphPath { points, .. } => Some(points.clone()),
            _ => None,
        })
        .collect();
    let edge_crossings = count_edge_crossings(&all_paths);
    let ranks = outer.metrics.ranks.max(
        contents
            .iter()
            .map(|content| content.scene.metrics.columns)
            .max()
            .unwrap_or(1),
    );
    let retained_nodes = previous_nodes.len();
    let scene = Scene {
        width: options.width,
        height: outer.scene.height,
        primitives,
        hit_regions: hits,
        metrics: Metrics {
            columns: ranks,
            diagram_height: outer.scene.height,
            min_font_px: min_font.min(EDGE_LABEL_SIZE),
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "flowchart".into(),
        },
    };
    GraphScene {
        scene,
        metrics: GraphMetrics {
            ranks,
            roots: outer.metrics.roots,
            edge_count: graph.visible_edge_count(),
            invisible_edges: graph.invisible_edge_count(),
            containers: graph.containers.len(),
            node_overlaps,
            edge_crossings,
            horizontal_overflow,
            retained_nodes,
            stability_reason: format!("container_graph;{}", outer.metrics.stability_reason),
        },
        previous: crate::PreviousGraph {
            direction: graph.direction,
            width: options.width,
            nodes: previous_nodes,
            edges,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Color, DeterministicMetrics, Direction, Theme};

    #[test]
    fn dashed_subgraph_emits_only_its_composed_outline() {
        let source = "flowchart LR\nsubgraph A[Area]\nB[Child]\nend\nA --> C[Outside]\nstyle A stroke:#4d2b86,stroke-width:2px,stroke-dasharray:4 2";
        let crate::Diagram::Graph(graph) = crate::parse_diagram(source).unwrap() else {
            panic!("expected a flowchart");
        };
        assert_eq!(graph.direction, Direction::LeftToRight);
        let options = LayoutOptions {
            width: 700.0,
            theme: Theme::Light,
            ..LayoutOptions::default()
        };
        let result = crate::layout_graph(&graph, &options, &mut DeterministicMetrics).unwrap();
        let rect = result
            .scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == "A")
            .unwrap()
            .rect;
        let color = Color::parse_css("#4d2b86").unwrap();
        let mut expected = Vec::new();
        push_dashed_outline(
            &mut expected,
            Shape::Container,
            rect,
            color,
            2.0,
            &[4.0, 2.0],
        );
        let actual: Vec<_> = result
            .scene
            .primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::Line { color: stroke, .. } if *stroke == color => {
                    Some(primitive.clone())
                }
                _ => None,
            })
            .collect();
        assert!(!expected.is_empty());
        assert_eq!(actual, expected);
        assert!(result.scene.primitives.iter().any(|primitive| matches!(primitive,
            Primitive::GraphShape { shape: Shape::Container, rect: bounds, stroke_width, .. } if *bounds == rect && *stroke_width == 0.0
        )));
    }
}
