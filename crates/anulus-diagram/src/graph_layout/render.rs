//! 最终节点、连线和标签图元组装与场景指标。

use super::*;

pub(super) struct LayoutState {
    pub boxes: Vec<BoxedNode>,
    pub ranks: Vec<usize>,
    pub groups: Vec<usize>,
    pub accepted: Vec<bool>,
    pub rank_count: usize,
    pub height: f64,
    pub column_paths: Option<Vec<Vec<Point>>>,
    /// ELK Layered 管线给出的完整正交路径与骑线标签；节点未被 previous 移动时直接使用。
    pub layered_routes: Option<crate::graph_router::Routes>,
    pub retained_nodes: usize,
    pub stability_reason: String,
}

pub(super) fn assemble_scene(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    started: Instant,
    theme: &DiagramTheme,
    state: LayoutState,
    container_members: bool,
) -> Result<GraphScene, LayoutError> {
    let LayoutState {
        boxes,
        ranks,
        groups,
        accepted,
        rank_count,
        height,
        column_paths,
        layered_routes,
        retained_nodes,
        stability_reason,
    } = state;
    let edge_color = theme.edge;
    let mut primitives = Vec::with_capacity(graph.nodes.len() * 4 + graph.edges.len() * 3 + 4);
    theme.push_canvas(&mut primitives, options.width, height);
    let label_widths = graph
        .edges
        .iter()
        .map(|edge| {
            edge.label
                .as_ref()
                .map(|label| fonts.measure(label.trim_end(), EDGE_LABEL_SIZE, 400).width)
        })
        .collect::<Vec<_>>();
    let is_column_tree = column_paths.is_some();
    let is_spline = !is_column_tree;
    let routed = if let Some(routes) = layered_routes {
        routes
    } else if let Some(paths) = column_paths {
        crate::graph_router::Routes {
            paths,
            labels: vec![None; graph.edges.len()],
        }
    } else {
        let lr_bands = (container_members && graph.direction == Direction::LeftToRight)
            .then_some(groups.as_slice());
        let row_bands = matches!(
            graph.direction,
            Direction::LeftToRight | Direction::RightToLeft
        )
        .then_some(groups.as_slice());
        let mut routes = crate::graph_router::route(
            graph,
            &boxes
                .iter()
                .map(|node| (node.rect, node.shape))
                .collect::<Vec<_>>(),
            crate::graph_router::RoutePolicy {
                distinct_ports: false,
                accepted: &accepted,
                lr_bands,
                row_bands,
                port_gap: 12.0,
            },
            options.width,
            height,
            &label_widths,
            options.previous.as_ref().filter(|_| retained_nodes > 0),
        )?;
        // 将多带折行子图与容器骨架图中的折线统一拟合为避障平滑样条（保留 2 点直连直线）。
        let top_card_y = boxes
            .iter()
            .map(|node| node.rect.y)
            .fold(f64::INFINITY, f64::min);
        let mut smoothed = routes.paths.clone();
        for (idx, edge) in graph.edges.iter().enumerate() {
            if !edge.visible || smoothed[idx].len() <= 2 {
                continue;
            }
            let obstacles: Vec<Rect> = boxes
                .iter()
                .enumerate()
                .filter(|&(n, _)| n != edge.from && n != edge.to)
                .map(|(_, b)| b.rect)
                .collect();
            let avoid_paths: Vec<Vec<Point>> = smoothed
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != idx && graph.edges[j].visible)
                .map(|(_, p)| p.clone())
                .collect();
            let avoid_labels: Vec<Rect> = routes
                .labels
                .iter()
                .enumerate()
                .filter_map(|(j, rect)| (j != idx).then_some(*rect).flatten())
                .collect();
            let orig_min_y = smoothed[idx]
                .iter()
                .map(|p| p.y)
                .fold(f64::INFINITY, f64::min);
            let min_y = if top_card_y.is_finite() && orig_min_y >= top_card_y - 0.5 {
                Some(top_card_y - 0.25)
            } else {
                None
            };
            smoothed[idx] = elk::corridor::smooth_corridor_spline(
                &smoothed[idx],
                &elk::corridor::CorridorSmoothOptions {
                    obstacles: &obstacles,
                    canvas: (options.width, height),
                    min_y,
                    avoid_paths: &avoid_paths,
                    avoid_labels: &avoid_labels,
                    clearance: 2.0,
                },
            );
        }
        routes.paths = smoothed;
        if routes.labels.iter().any(Option::is_some) {
            let cards: Vec<Rect> = boxes.iter().map(|b| b.rect).collect();
            let label_sizes: Vec<Option<(f64, f64)>> = label_widths
                .iter()
                .map(|w| w.map(|width| (width, EDGE_LABEL_HEIGHT)))
                .collect();
            let start_markers: Vec<bool> = graph
                .edges
                .iter()
                .map(|e| e.connector.start != crate::Marker::None)
                .collect();
            let end_markers: Vec<bool> = graph
                .edges
                .iter()
                .map(|e| e.connector.end != crate::Marker::None)
                .collect();
            let cross = if matches!(
                graph.direction,
                Direction::TopToBottom | Direction::BottomToTop
            ) {
                Point { x: 1.0, y: 0.0 }
            } else {
                Point { x: 0.0, y: 1.0 }
            };
            let bow_hints = vec![0.0; graph.edges.len()];
            let loop_apexes = vec![None; graph.edges.len()];
            routes.labels = elk::corridor::verify_or_replace_spline_labels(
                routes.labels,
                &elk::corridor::GeneralLabelInput {
                    paths: &routes.paths,
                    external_paths: &[],
                    label_sizes: &label_sizes,
                    pads: &crate::graph_router::label::FLOWCHART_PADS,
                    obstacles: &cards,
                    cards: &cards,
                    existing_labels: &[],
                    start_markers: &start_markers,
                    end_markers: &end_markers,
                    symbol_clearance: 0.0,
                    bow_hints: &bow_hints,
                    loop_apexes: &loop_apexes,
                    cross,
                    bounds: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: options.width,
                        height,
                    },
                },
            );
        }
        routes
    };
    let edge_paths = routed.paths;
    let corner_radius = if is_spline {
        0.0
    } else {
        theme::EDGE_CORNER_RADIUS
    };
    for (edge, points) in graph.edges.iter().zip(&edge_paths) {
        if !edge.visible {
            continue;
        }
        primitives.push(Primitive::GraphPath {
            edge_id: edge.id,
            corner_radius,
            points: points.clone(),
            source_range: edge.source_range.clone(),
            label_range: edge.label_range.clone(),
            line: edge.connector.line,
            start: edge.connector.start,
            end: edge.connector.end,
            color: edge_color,
            width: if edge.connector.line == crate::EdgeLine::Thick {
                theme::EDGE_WIDTH_THICK
            } else {
                theme::EDGE_WIDTH
            },
        });
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        if let Some(label) = &edge.label {
            let label = label.trim_end();
            let measured = fonts.measure(label, EDGE_LABEL_SIZE, 400);
            let rect =
                routed.labels[index].ok_or_else(|| LayoutError("Missing edge label".into()))?;
            if is_spline {
                theme.push_edge_label_halo(&mut primitives, edge.id, rect);
            } else {
                theme.push_edge_label_pill(&mut primitives, edge.id, rect);
            }
            let mut x = rect.x + (rect.width - measured.width) / 2.0;
            for run in measured.runs {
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
        }
    }

    let mut hits = Vec::with_capacity(graph.nodes.len());
    for (node, boxed) in graph.nodes.iter().zip(&boxes) {
        let dashed = !boxed.stroke_dasharray.is_empty();
        if !dashed && boxed.fill.a >= 0.15 {
            theme.push_card_shadow(&mut primitives, boxed.rect, boxed.shape);
        }
        let is_comment = boxed.shape == Shape::Comment;
        let is_borderless_text = boxed.shape == Shape::Text && boxed.stroke.a < 0.01;
        let shape_details = if is_comment {
            Vec::new()
        } else {
            crate::shape::details(boxed.shape, boxed.rect)
        };
        let effective_stroke = if is_comment || is_borderless_text {
            Color::TRANSPARENT
        } else if dashed {
            boxed.fill
        } else {
            boxed.stroke
        };
        let effective_stroke_width = if is_comment || is_borderless_text {
            0.0
        } else {
            boxed.stroke_width
        };
        primitives.push(Primitive::GraphShape {
            rect: boxed.rect,
            shape: boxed.shape.wire_shape(),
            outline: crate::shape::outline(boxed.shape, boxed.rect),
            details: shape_details,
            fill: boxed.fill,
            stroke: effective_stroke,
            stroke_width: effective_stroke_width,
        });
        if is_comment {
            // 注释节点采用无外框轻底 + 左侧强调花括号折线（以 Line 输出保证全平台一致渲染）。
            for seg in crate::shape::details(Shape::Comment, boxed.rect) {
                for pair in seg.windows(2) {
                    primitives.push(Primitive::Line {
                        from: pair[0],
                        to: pair[1],
                        width: 1.75,
                        color: boxed.stroke,
                    });
                }
            }
        }
        // The container compositor supplies the final outline.
        if node.kind != crate::GraphNodeKind::Container {
            push_dashed_outline(
                &mut primitives,
                boxed.shape,
                boxed.rect,
                boxed.stroke,
                boxed.stroke_width,
                &boxed.stroke_dasharray,
            );
        }
        let line_height = boxed
            .label_lines
            .iter()
            .map(|(_, _, _, size)| size + 5.0)
            .sum::<f64>();
        let y_nudge = match boxed.shape {
            Shape::Document => -3.0,
            Shape::ManualInput => 3.5,
            _ => 0.0,
        };
        let x_nudge = match boxed.shape {
            Shape::Comment => 3.5,
            _ => 0.0,
        };
        let mut baseline = boxed.rect.y + (boxed.rect.height - line_height) / 2.0 + 13.0 + y_nudge;
        for (line, line_width, _, size) in &boxed.label_lines {
            let weight = if *size < 15.0 { 400 } else { 500 };
            let measured = fonts.measure(line, *size, weight);
            let mut x = (boxed.rect.x + (boxed.rect.width - line_width) / 2.0 + x_nudge).clamp(
                boxed.rect.x + 2.0,
                (boxed.rect.x + boxed.rect.width - line_width).max(boxed.rect.x + 2.0),
            );
            for run in measured.runs {
                primitives.push(Primitive::Text(TextSpan {
                    text: run.text,
                    baseline: Point { x, y: baseline },
                    width: run.width,
                    font_size: *size,
                    font_weight: weight,
                    font_family: run.font_family,
                    color: boxed.text_color,
                }));
                x += run.width;
            }
            baseline += size + 5.0;
        }
        hits.push(HitRegion {
            node_id: node.id.clone(),
            label: boxed.display_label.clone(),
            prefix: None,
            rect: boxed.rect,
            can_collapse: false,
            collapsed: false,
            source_range: node.source_range.clone(),
            link_target: boxed.link_target.clone(),
            link_heading: boxed.link_heading.clone(),
        });
    }

    let node_overlaps = count_node_overlaps(&boxes);
    let visible_paths = graph
        .edges
        .iter()
        .zip(&edge_paths)
        .filter_map(|(edge, points)| edge.visible.then_some(points.clone()))
        .collect::<Vec<_>>();
    let edge_crossings = count_edge_crossings(&visible_paths);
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
    let fonts_used: Vec<FontInfo> = fonts.used_fonts();
    let scene = Scene {
        width: options.width,
        height,
        primitives,
        hit_regions: hits,
        metrics: Metrics {
            columns: rank_count,
            diagram_height: height,
            min_font_px: if graph
                .nodes
                .iter()
                .any(|node| !crate::text::label_parts(&node.label).sub.is_empty())
            {
                13.0
            } else if graph.edges.iter().any(|edge| edge.label.is_some()) {
                EDGE_LABEL_SIZE
            } else {
                15.0
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts_used,
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            diagram_kind: "flowchart".into(),
            root_hue: None,
            branch_hues: Vec::new(),
        },
    };
    let roots = ranks
        .iter()
        .enumerate()
        .filter(|(node, _)| {
            !graph
                .edges
                .iter()
                .any(|edge| edge.to == *node && edge.from != *node)
        })
        .count();
    Ok(GraphScene {
        previous: crate::PreviousGraph {
            direction: graph.direction,
            width: options.width,
            edges: graph
                .edges
                .iter()
                .zip(&edge_paths)
                .filter(|(edge, _)| edge.visible)
                .map(|(edge, points)| crate::EdgeAnchor {
                    edge_id: edge.id,
                    points: points.clone(),
                })
                .collect(),
            nodes: graph
                .nodes
                .iter()
                .enumerate()
                .map(|(index, node)| crate::GraphAnchor {
                    node_id: node.id.clone(),
                    rect: boxes[index].rect,
                    rank: ranks[index],
                    group: groups[index],
                })
                .collect(),
        },
        scene,
        metrics: GraphMetrics {
            ranks: rank_count,
            roots,
            edge_count: graph.visible_edge_count(),
            invisible_edges: graph.invisible_edge_count(),
            containers: graph.containers.len(),
            node_overlaps,
            edge_crossings,
            horizontal_overflow,
            retained_nodes,
            stability_reason: graph.warnings.iter().fold(
                stability_reason,
                |mut reason, (range, kind)| {
                    use std::fmt::Write;
                    let _ = write!(reason, "; {kind}@{}..{}", range.start, range.end);
                    reason
                },
            ),
        },
    })
}
