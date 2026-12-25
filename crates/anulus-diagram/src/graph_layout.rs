use crate::geometry::segment_intersects;
use crate::graph::{Direction, Graph, Shape};
use crate::theme::{self, DiagramTheme};
use crate::{
    Color, FontInfo, FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive,
    Rect, Scene, TextSpan,
};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

mod column;
mod container;
pub(crate) mod elk;
mod place;
mod rank;
mod render;
mod retain;
mod scene;

#[cfg(test)]
use crate::graph_router::label::marker_clearance;
use column::column_tree_layout;
use container::layout_container_graph;
use place::{build_boxes, place_nodes};
use rank::{align_feedback_ranks, permutations_of};
pub(crate) use rank::{assign_ranks, order_ranks};
use render::{LayoutState, assemble_scene};
use retain::retain_positions;
#[cfg(test)]
use retain::vertical_bands;
pub(crate) use scene::{MAX_DASHARRAY_LEN, normalize_dasharray};
use scene::{
    container_title_height, container_title_lines, count_edge_crossings, count_node_overlaps,
    push_dashed_outline, scene_content_bounds, translated_primitive, wrap_label,
};

const NODE_GAP: f64 = 28.0;
const RANK_GAP_COMPACT: f64 = 28.0;
const RANK_GAP_DENSE: f64 = 44.0;
const EDGE_LABEL_SIZE: f64 = 13.6;
const EDGE_LABEL_HEIGHT: f64 = crate::graph_router::label::EDGE_LABEL_HEIGHT;
const LR_BAND_GAP: f64 = 48.0;

/// 稀疏链保持紧凑步距；连边密集或节点多时保留较大层距，避免走线折点膨胀。
fn rank_gap(graph: &Graph) -> f64 {
    if graph.nodes.len() > 32 || graph.edges.len() * 5 > graph.nodes.len() * 6 {
        RANK_GAP_DENSE
    } else {
        RANK_GAP_COMPACT
    }
}
const OUTER: f64 = 30.0;

pub(super) fn outer_margin(width: f64) -> f64 {
    if width < 220.0 {
        12.0
    } else if width < 320.0 {
        16.0
    } else {
        OUTER
    }
}

pub(super) fn container_pad(width: f64) -> f64 {
    if width < 220.0 {
        4.0
    } else if width < 320.0 {
        8.0
    } else {
        CONTAINER_PAD
    }
}

#[derive(Clone, Debug)]
pub struct GraphMetrics {
    pub ranks: usize,
    pub roots: usize,
    pub edge_count: usize,
    pub invisible_edges: usize,
    pub containers: usize,
    pub node_overlaps: usize,
    pub edge_crossings: usize,
    pub horizontal_overflow: bool,
    pub retained_nodes: usize,
    pub stability_reason: String,
}

#[derive(Clone, Debug)]
pub struct GraphScene {
    pub scene: Scene,
    pub metrics: GraphMetrics,
    pub previous: crate::PreviousGraph,
}

#[derive(Clone)]
struct BoxedNode {
    rect: Rect,
    shape: Shape,
    fill: Color,
    stroke: Color,
    text_color: Color,
    stroke_width: f64,
    stroke_dasharray: Vec<f64>,
    label_lines: Vec<(String, f64, f64, f64)>,
    display_label: String,
    link_target: Option<String>,
    link_heading: Option<String>,
}

pub fn layout_graph(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<GraphScene, LayoutError> {
    let mut result = layout_graph_with_context(graph, options, fonts, false)?;
    if graph.title.is_some() {
        let theme = DiagramTheme::new(options.theme);
        crate::chart_layout::apply_scene_title(
            &mut result.scene,
            Some(&mut result.previous),
            graph.title.as_deref(),
            theme,
            fonts,
        );
        result.metrics.horizontal_overflow = result.scene.metrics.horizontal_overflow;
    }
    Ok(result)
}

fn layout_graph_with_context(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    container_members: bool,
) -> Result<GraphScene, LayoutError> {
    layout_graph_inner(graph, options, fonts, container_members, None)
}

pub(super) fn layout_graph_inner(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    container_members: bool,
    visible_width_override: Option<f64>,
) -> Result<GraphScene, LayoutError> {
    if !graph.containers.is_empty() {
        return layout_container_graph(graph, options, fonts);
    }
    if !container_members
        && let Some(layered) = layout_graph_layered(graph, options, fonts, visible_width_override)?
    {
        return Ok(layered);
    }
    layout_graph_legacy(
        graph,
        options,
        fonts,
        container_members,
        visible_width_override,
    )
}

fn crossing_node_flags(graph: &Graph, scene: &GraphScene) -> Vec<bool> {
    let mut flags = vec![false; graph.nodes.len()];
    let anchors: Vec<(usize, usize, &[Point])> = scene
        .previous
        .edges
        .iter()
        .filter_map(|anchor| {
            let edge = graph.edges.iter().find(|e| e.id == anchor.edge_id)?;
            (edge.visible && anchor.points.len() >= 2).then_some((
                edge.from,
                edge.to,
                anchor.points.as_slice(),
            ))
        })
        .collect();
    for i in 0..anchors.len() {
        for j in (i + 1)..anchors.len() {
            let (f0, t0, p0) = anchors[i];
            let (f1, t1, p1) = anchors[j];
            let crosses = p0.windows(2).any(|sa| {
                p1.windows(2).any(|sb| {
                    let orient = |a: Point, b: Point, c: Point| {
                        (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
                    };
                    if sa[0].x.max(sa[1].x) < sb[0].x.min(sb[1].x)
                        || sb[0].x.max(sb[1].x) < sa[0].x.min(sa[1].x)
                        || sa[0].y.max(sa[1].y) < sb[0].y.min(sb[1].y)
                        || sb[0].y.max(sb[1].y) < sa[0].y.min(sa[1].y)
                    {
                        return false;
                    }
                    orient(sa[0], sa[1], sb[0]) * orient(sa[0], sa[1], sb[1]) < -1e-6
                        && orient(sb[0], sb[1], sa[0]) * orient(sb[0], sb[1], sa[1]) < -1e-6
                })
            });
            if crosses {
                flags[f0] = true;
                flags[t0] = true;
                flags[f1] = true;
                flags[t1] = true;
            }
        }
    }
    flags
}

/// 既有分层换行布局与共享几何布线（含小图层内排列枚举）。
fn layout_graph_legacy(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    container_members: bool,
    visible_width_override: Option<f64>,
) -> Result<GraphScene, LayoutError> {
    let initial = layout_graph_with_order(
        graph,
        options,
        fonts,
        None,
        container_members,
        visible_width_override,
    )?;
    // 高边数横向多带容器子图在 `order_ranks` 阶段已完成层内枚举；
    // 跳过重复全图路由重排，避免因必交跨带边触发 10 倍以上冗余重算。
    if graph.nodes.len() > 16
        || initial.metrics.edge_crossings == 0
        || (container_members
            && matches!(
                graph.direction,
                Direction::LeftToRight | Direction::RightToLeft
            )
            && graph.edges.len() >= 16)
    {
        return Ok(initial);
    }
    let (ranks, count, _) = assign_ranks(graph);
    let base = order_ranks(graph, &ranks, count);
    let active_nodes = crossing_node_flags(graph, &initial);
    let mut best = initial;
    for rank in 0..count {
        if !(2..=3).contains(&base[rank].len())
            || !base[rank].iter().any(|&node| active_nodes[node])
        {
            continue;
        }
        let mut permutations = Vec::new();
        let mut values = base[rank].clone();
        permutations_of(&mut values, 0, &mut permutations);
        for permutation in permutations {
            if permutation == base[rank] {
                continue;
            }
            let mut order = base.clone();
            order[rank] = permutation;
            if let Ok(candidate) = layout_graph_with_order(
                graph,
                options,
                fonts,
                Some(&order),
                container_members,
                visible_width_override,
            ) && candidate.metrics.edge_crossings < best.metrics.edge_crossings
            {
                best = candidate;
            }
        }
    }
    Ok(best)
}

const CONTAINER_PAD: f64 = 12.0;
const CONTAINER_TITLE_GAP: f64 = 18.0;

fn layout_graph_with_order(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    order_override: Option<&[Vec<usize>]>,
    container_members: bool,
    visible_width_override: Option<f64>,
) -> Result<GraphScene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if graph.nodes.is_empty() {
        return Err(LayoutError("Graph has no nodes".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let outer = outer_margin(options.width);
    let visible_width = visible_width_override.unwrap_or(options.width - outer * 2.0);
    let (mut ranks, rank_count, accepted) = assign_ranks(graph);

    let mut boxes = build_boxes(
        graph,
        fonts,
        &theme,
        container_members,
        rank_count,
        visible_width,
        false,
    );

    align_feedback_ranks(graph, &mut ranks, &accepted);
    let order = order_override
        .map(<[Vec<usize>]>::to_vec)
        .unwrap_or_else(|| order_ranks(graph, &ranks, rank_count));
    let label_widths: Vec<Option<f64>> = graph
        .edges
        .iter()
        .map(|edge| {
            edge.label
                .as_ref()
                .map(|label| fonts.measure(label.trim_end(), EDGE_LABEL_SIZE, 400).width)
        })
        .collect();
    let (mut height, mut groups) = place_nodes(
        graph,
        &order,
        &ranks,
        &accepted,
        &mut boxes,
        visible_width,
        outer,
        container_members,
        &label_widths,
    );
    let mut column_paths = None;
    let mut column_stability = None;
    // 近树分列对初排和 previous 使用同一几何契约：位置只由结构和可用宽度决定，
    // 改宽是整图平移，同内容保持旧坐标，加边只影响新增分支。
    if visible_width >= 240.0
        && let Some((positions, column_height, column_groups, paths, retained, reason)) =
            column_tree_layout(
                graph,
                &boxes,
                &ranks,
                visible_width,
                options.previous.as_ref(),
            )
    {
        for (node, (x, y)) in boxes.iter_mut().zip(positions) {
            node.rect.x = x;
            node.rect.y = y;
        }
        height = column_height;
        groups = column_groups;
        column_paths = Some(paths);
        column_stability = Some((retained, reason));
    }
    // 分列路径由最终列位直接生成；不能再按旧分层锚点移动节点。
    let (retained_nodes, stability_reason) = column_stability
        .unwrap_or_else(|| retain_positions(graph, options, &mut boxes, &mut groups));
    height = height.max(
        boxes
            .iter()
            .map(|node| node.rect.y + node.rect.height + outer)
            .fold(0.0, f64::max),
    );
    assemble_scene(
        graph,
        options,
        fonts,
        started,
        &theme,
        LayoutState {
            boxes,
            ranks,
            groups,
            accepted,
            rank_count,
            height,
            column_paths,
            layered_routes: None,
            retained_nodes,
            stability_reason,
        },
        container_members,
    )
}

/// LR/RL 由 ELK 接管的真实列数上限；更长的横向链仍按整段均衡折行。
const LAYERED_MAX_HORIZONTAL_LAYERS: usize = 4;

/// ELK Layered 主力引擎：无容器的 TB/BT/LR/RL 流程图先走五阶段分层管线。
/// 近树分列契约、超宽横向长链或无法在当前宽度收敛时返回 `None`，
/// 由既有布局处理。
fn layout_graph_layered(
    graph: &Graph,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
    visible_width_override: Option<f64>,
) -> Result<Option<GraphScene>, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 || graph.nodes.is_empty() {
        return Ok(None);
    }
    // 带标签的隐形边没有可骑的线；容器骨架图（顶层子图外框作为节点）的跨边界
    // 路由由容器合成器负责：二者都交给既有布局。
    if graph
        .edges
        .iter()
        .any(|edge| !edge.visible && edge.label.is_some())
        || graph
            .nodes
            .iter()
            .any(|node| node.kind == crate::GraphNodeKind::Container)
    {
        return Ok(None);
    }
    let theme = DiagramTheme::new(options.theme);
    let outer = outer_margin(options.width);
    let visible_width = visible_width_override.unwrap_or(options.width - outer * 2.0);
    let (ranks, rank_count, _) = assign_ranks(graph);
    if visible_width >= 240.0 {
        let legacy = build_boxes(
            graph,
            fonts,
            &theme,
            false,
            rank_count,
            visible_width,
            false,
        );
        if column_tree_layout(
            graph,
            &legacy,
            &ranks,
            visible_width,
            options.previous.as_ref(),
        )
        .is_some()
        {
            return Ok(None);
        }
    }
    let mut boxes = build_boxes(graph, fonts, &theme, false, rank_count, visible_width, true);
    let nodes: Vec<elk::ElkNode> = boxes
        .iter()
        .map(|boxed| elk::ElkNode {
            width: boxed.rect.width,
            height: boxed.rect.height,
            shape: boxed.shape,
        })
        .collect();
    let edges: Vec<elk::ElkEdge> = graph
        .edges
        .iter()
        .map(|edge| elk::ElkEdge {
            from: edge.from,
            to: edge.to,
            label: edge.label.as_ref().map(|label| {
                let width = fonts.measure(label.trim_end(), EDGE_LABEL_SIZE, 400).width;
                (width + theme::EDGE_LABEL_PAD_X * 2.0, EDGE_LABEL_HEIGHT)
            }),
            visible: edge.visible,
            start_marker: edge.connector.start != crate::Marker::None,
            end_marker: edge.connector.end != crate::Marker::None,
        })
        .collect();
    let Some(layered) = elk::layout(
        &nodes,
        &edges,
        &elk::ElkOptions {
            direction: graph.direction,
            available: visible_width,
            left: outer,
            top: outer,
        },
    ) else {
        return Ok(None);
    };
    let horizontal = matches!(
        graph.direction,
        Direction::LeftToRight | Direction::RightToLeft
    );
    if horizontal && layered.layer_count > LAYERED_MAX_HORIZONTAL_LAYERS {
        return Ok(None);
    }
    for (boxed, rect) in boxes.iter_mut().zip(&layered.rects) {
        boxed.rect = *rect;
    }
    let mut groups = if horizontal {
        layered.components.clone()
    } else {
        layered.layers.clone()
    };
    let ranks = layered.layers.clone();
    let accepted: Vec<bool> = graph
        .edges
        .iter()
        .zip(&layered.reversed)
        .map(|(edge, reversed)| edge.from != edge.to && !reversed)
        .collect();
    let width_changed = options.previous.as_ref().is_some_and(|previous| {
        previous.direction == graph.direction && (previous.width - options.width).abs() > 0.25
    });
    let (retained_nodes, stability_reason) = if width_changed {
        // 改宽时以当前宽度的分层初排为准，层序与分组仍由同一结构决定。
        (0, "width_layered_relayout".to_string())
    } else {
        // 同宽 previous：分层结果与旧位置一致时沿用保位统计；若保位需要挪动节点，
        // 则以确定性的分层初排为准，避免把旧坐标与新通道拼接成交叉走线。
        let mut retained_boxes = boxes.clone();
        let mut retained_groups = groups.clone();
        let (count, reason) =
            retain_positions(graph, options, &mut retained_boxes, &mut retained_groups);
        if retained_boxes
            .iter()
            .zip(&layered.rects)
            .all(|(boxed, rect)| boxed.rect == *rect)
        {
            groups = retained_groups;
            (count, reason)
        } else {
            (0, "layered_relayout".to_string())
        }
    };
    let height = boxes
        .iter()
        .map(|node| node.rect.y + node.rect.height + outer)
        .fold(layered.bottom + outer, f64::max);
    let layered_routes = Some(crate::graph_router::Routes {
        paths: layered.paths.clone(),
        labels: layered.labels.clone(),
    });
    assemble_scene(
        graph,
        options,
        fonts,
        started,
        &theme,
        LayoutState {
            boxes,
            ranks,
            groups,
            accepted,
            rank_count: layered.layer_count,
            height,
            column_paths: None,
            layered_routes,
            retained_nodes,
            stability_reason,
        },
        false,
    )
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_diagram;
    use std::collections::BTreeSet;

    fn graph(source: &str) -> Graph {
        let crate::Diagram::Graph(graph) = parse_diagram(source).unwrap() else {
            panic!("expected graph")
        };
        graph
    }

    fn groups(nodes: &[crate::GraphAnchor]) -> BTreeSet<BTreeSet<String>> {
        let mut result = std::collections::BTreeMap::<usize, BTreeSet<String>>::new();
        for node in nodes {
            result
                .entry(node.group)
                .or_default()
                .insert(node.node_id.clone());
        }
        result.into_values().collect()
    }

    #[test]
    fn width_change_discards_stale_fanout_bands() {
        let graph = graph(include_str!("../tests/fixtures/fanout.mmd"));
        let mut fonts = crate::SystemFonts::new().unwrap();
        let initial = layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let narrow = layout_graph(
            &graph,
            &LayoutOptions {
                width: 600.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let resized = layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                previous: Some(narrow.previous),
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        assert!(resized.metrics.stability_reason.starts_with("width_"));
        assert_eq!(
            groups(&resized.previous.nodes),
            groups(&initial.previous.nodes)
        );
        assert_eq!(resized.metrics.edge_crossings, 0);
    }

    #[test]
    fn horizontal_width_change_keeps_compatible_rows() {
        let graph = graph(include_str!("../tests/fixtures/release-flow.mmd"));
        let mut fonts = crate::SystemFonts::new().unwrap();
        let initial = layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let resized = layout_graph(
            &graph,
            &LayoutOptions {
                width: 900.0,
                previous: Some(initial.previous.clone()),
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        assert_eq!(
            resized.metrics.stability_reason,
            "retained_horizontal_bands"
        );
        assert_eq!(
            groups(&resized.previous.nodes),
            groups(&initial.previous.nodes)
        );
        assert_eq!(resized.metrics.edge_crossings, 0);
    }

    #[test]
    fn width_change_discards_stale_physical_rows() {
        let graph = graph(include_str!("../tests/fixtures/graph-syntax.mmd"));
        let mut fonts = crate::SystemFonts::new().unwrap();
        let initial = layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let narrow = layout_graph(
            &graph,
            &LayoutOptions {
                width: 500.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let resized = layout_graph(
            &graph,
            &LayoutOptions {
                width: 700.0,
                previous: Some(narrow.previous),
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        assert_eq!(
            resized.metrics.stability_reason,
            "width_row_bands_invalidated"
        );
        assert_eq!(
            vertical_bands(
                &resized
                    .previous
                    .nodes
                    .iter()
                    .map(|node| node.rect)
                    .collect::<Vec<_>>()
            ),
            vertical_bands(
                &initial
                    .previous
                    .nodes
                    .iter()
                    .map(|node| node.rect)
                    .collect::<Vec<_>>()
            )
        );
        assert_eq!(resized.metrics.edge_crossings, 0);
    }

    fn relayout_fixture(direction: &str, first_members: usize) -> Graph {
        use std::fmt::Write;

        let mut source = format!("flowchart {direction}\n");
        for group in 1..=6 {
            writeln!(source, "subgraph SG_{group} [Stage {group}]\ndirection LR").unwrap();
            let members = if group == 1 { first_members } else { 3 };
            for member in 1..=members {
                writeln!(
                    source,
                    "N{group}_{member}[\"输入数据 Sample input<br/>输出结果 Stage result\"]"
                )
                .unwrap();
                if member > 1 {
                    writeln!(source, "N{group}_{} --> N{group}_{member}", member - 1).unwrap();
                }
            }
            if group == 1 && members > 3 {
                writeln!(source, "N1_1 --> N1_{members}").unwrap();
            }
            source.push_str("end\n");
        }
        source.push_str("SG_1 ~~~ SG_2 ~~~ SG_3 ~~~ SG_4 ~~~ SG_5 ~~~ SG_6\n");
        graph(&source)
    }

    fn layout_fixture(graph: &Graph, width: f64, previous: Option<&GraphScene>) -> GraphScene {
        layout_graph(
            graph,
            &LayoutOptions {
                width,
                previous: previous.map(|scene| scene.previous.clone()),
                ..Default::default()
            },
            &mut crate::DeterministicMetrics,
        )
        .unwrap()
    }

    fn anchor_rect(scene: &GraphScene, id: &str) -> Rect {
        scene
            .previous
            .nodes
            .iter()
            .find(|anchor| anchor.node_id == id)
            .unwrap()
            .rect
    }

    fn assert_relayout_bounds(scene: &GraphScene) {
        assert_eq!(scene.metrics.node_overlaps, 0);
        assert!(!scene.metrics.horizontal_overflow);
        for anchor in &scene.previous.nodes {
            let rect = anchor.rect;
            assert!(
                rect.x >= 0.0
                    && rect.y >= 0.0
                    && rect.x + rect.width <= scene.scene.width + 0.01
                    && rect.y + rect.height <= scene.scene.height + 0.01,
                "{} out of bounds: {rect:?}",
                anchor.node_id
            );
        }
    }

    fn assert_compact_containers(scene: &GraphScene, initial: &GraphScene) {
        let mut ids: Vec<_> = (1..=6).map(|i| format!("SG_{i}")).collect();
        if scene.previous.direction == Direction::BottomToTop {
            ids.reverse();
        }
        let gap = |scene: &GraphScene, pair: &[String]| {
            let upper = anchor_rect(scene, &pair[0]);
            let lower = anchor_rect(scene, &pair[1]);
            lower.y - (upper.y + upper.height)
        };
        let top = anchor_rect(scene, &ids[0]).y;
        let gaps: Vec<_> = ids.windows(2).map(|pair| gap(scene, pair)).collect();
        println!(
            "{:?} width={:.0} top={top:.2} gaps={gaps:?} height={:.2} initial_height={:.2}",
            scene.previous.direction, scene.scene.width, scene.scene.height, initial.scene.height
        );
        assert!((top - outer_margin(scene.scene.width)).abs() <= 1.0);
        for (pair, actual) in ids.windows(2).zip(gaps) {
            assert!(
                actual > 0.0 && actual <= RANK_GAP_DENSE + 1.0,
                "{pair:?}: {actual}"
            );
            assert!((actual - gap(initial, pair)).abs() <= 1.0);
        }
        assert!((scene.scene.height - initial.scene.height).abs() <= 1.0);
        assert_relayout_bounds(scene);
    }

    #[test]
    fn relayout_wider_containers_compact_to_initial_spacing() {
        let graph = relayout_fixture("TD", 6);
        let narrow = layout_fixture(&graph, 480.0, None);
        let initial = layout_fixture(&graph, 900.0, None);
        assert!(anchor_rect(&narrow, "SG_1").height - anchor_rect(&initial, "SG_1").height > 100.0);
        let wider = layout_fixture(&graph, 900.0, Some(&narrow));
        assert_compact_containers(&wider, &initial);
    }

    #[test]
    fn relayout_containers_keep_order_through_width_round_trip() {
        for direction in ["TD", "BT"] {
            let graph = relayout_fixture(direction, 6);
            let narrow = layout_fixture(&graph, 460.0, None);
            let wide = layout_fixture(&graph, 900.0, None);
            let narrower = layout_fixture(&graph, 460.0, Some(&wide));
            assert_compact_containers(&narrower, &narrow);
            let widened = layout_fixture(&graph, 900.0, Some(&narrow));
            let narrowed = layout_fixture(&graph, 460.0, Some(&widened));
            assert_compact_containers(&narrowed, &narrow);
            let widened_again = layout_fixture(&graph, 900.0, Some(&narrowed));
            assert_compact_containers(&widened, &wide);
            assert_compact_containers(&widened_again, &wide);
        }
    }

    #[test]
    fn relayout_same_width_container_height_edits_keep_order() {
        let large_graph = relayout_fixture("TD", 10);
        let small_graph = relayout_fixture("TD", 2);
        let large = layout_fixture(&large_graph, 760.0, None);
        let small = layout_fixture(&small_graph, 760.0, None);
        assert!(anchor_rect(&large, "SG_1").height - anchor_rect(&small, "SG_1").height > 100.0);
        assert_eq!(
            anchor_rect(&large, "SG_2").height,
            anchor_rect(&small, "SG_2").height
        );
        let shrunk = layout_fixture(&small_graph, 760.0, Some(&large));
        assert_compact_containers(&shrunk, &small);
        let grown = layout_fixture(&large_graph, 760.0, Some(&shrunk));
        assert_compact_containers(&grown, &large);
    }

    #[test]
    fn relayout_wider_horizontal_bands_follow_current_row_heights() {
        let graph = graph(
            "flowchart LR\nA[\"输入数据 校验结果 整理记录 提交报告 Sample input and output\"] \
             --> B --> C --> D --> E[\"输入数据 校验结果 整理记录 提交报告 Sample input and output\"] \
             --> F --> G --> H",
        );
        let narrow = layout_fixture(&graph, 480.0, None);
        let initial = layout_fixture(&graph, 900.0, None);
        let wider = layout_fixture(&graph, 900.0, Some(&narrow));
        let upper = anchor_rect(&wider, "A");
        let lower = anchor_rect(&wider, "E");
        let gap = lower.y - (upper.y + upper.height);
        println!(
            "LR top={:.2} upper_height_before={:.2} upper_height_after={:.2} second_y_before={:.2} second_y_after={:.2} gap={gap:.2} crossings={}",
            upper.y,
            anchor_rect(&narrow, "A").height,
            upper.height,
            anchor_rect(&narrow, "E").y,
            lower.y,
            wider.metrics.edge_crossings
        );
        assert!(anchor_rect(&narrow, "A").height - upper.height > 1.0);
        assert!((upper.y - outer_margin(wider.scene.width)).abs() <= 1.0);
        assert!((gap - LR_BAND_GAP).abs() <= 1.0);
        assert!(lower.y < anchor_rect(&narrow, "E").y - 1.0);
        assert_eq!(wider.metrics.stability_reason, "retained_horizontal_bands");
        assert_eq!(
            groups(&wider.previous.nodes),
            groups(&narrow.previous.nodes)
        );
        assert_eq!(
            groups(&wider.previous.nodes),
            groups(&initial.previous.nodes)
        );
        assert_eq!(wider.metrics.edge_crossings, 0);
        assert_relayout_bounds(&wider);
    }

    #[test]
    fn dense_dag_layout_uses_splines_with_minimal_layered_crossings() {
        let graph = graph(include_str!("../tests/fixtures/dense-dag.mmd"));
        let mut fonts: Vec<Box<dyn FontMetrics>> = vec![Box::new(crate::DeterministicMetrics)];
        if let Ok(system) = crate::SystemFonts::new() {
            fonts.push(Box::new(system));
        }
        for font in &mut fonts {
            let result = layout_graph(&graph, &LayoutOptions::default(), font.as_mut()).unwrap();
            assert!(
                result.metrics.edge_crossings <= 2,
                "dense-dag layered crossings {}",
                result.metrics.edge_crossings
            );
            assert_eq!(result.metrics.node_overlaps, 0);
            assert!(!result.metrics.horizontal_overflow);
            let cards: Vec<Rect> = result.scene.hit_regions.iter().map(|h| h.rect).collect();
            let mut path_count = 0usize;
            for primitive in &result.scene.primitives {
                if let Primitive::GraphPath {
                    corner_radius,
                    points,
                    ..
                } = primitive
                {
                    path_count += 1;
                    assert_eq!(*corner_radius, 0.0, "dense-dag must use style 3 splines");
                    let first = points[0];
                    let last = *points.last().unwrap();
                    for card in &cards {
                        let touches = |p: Point| {
                            p.x >= card.x - 1.5
                                && p.x <= card.x + card.width + 1.5
                                && p.y >= card.y - 1.5
                                && p.y <= card.y + card.height + 1.5
                        };
                        if touches(first) || touches(last) {
                            continue;
                        }
                        assert!(
                            points
                                .windows(2)
                                .all(|pair| !segment_intersects(pair[0], pair[1], *card)),
                            "dense-dag spline penetrates card {card:?}"
                        );
                    }
                }
            }
            assert_eq!(path_count, graph.edges.len());
        }
    }

    /// research.mmd 的 ELK 分层结构质量契约（跨平台、确定性与系统字体双口径）：
    /// 主轴竖直对齐、零交叉/零重叠/零溢出、回环走右侧通道不穿卡、3 枚标签骑线
    /// 且零碰撞/零遮箭/零压他边，总高紧凑。
    #[test]
    fn research_layered_contract_keeps_axis_feedback_and_riding_labels() {
        let graph = graph(include_str!("../tests/fixtures/research.mmd"));
        let mut fonts: Vec<Box<dyn FontMetrics>> = vec![Box::new(crate::DeterministicMetrics)];
        if let Ok(system) = crate::SystemFonts::new() {
            fonts.push(Box::new(system));
        }
        for font in &mut fonts {
            let result = layout_graph(
                &graph,
                &LayoutOptions {
                    width: 700.0,
                    ..Default::default()
                },
                font.as_mut(),
            )
            .unwrap();
            assert_eq!(result.scene.width, 700.0);
            assert!(result.scene.height <= 720.0, "{}", result.scene.height);
            assert_eq!(result.scene.hit_regions.len(), 10);
            assert_eq!(result.metrics.edge_crossings, 0);
            assert_eq!(result.metrics.node_overlaps, 0);
            assert!(!result.metrics.horizontal_overflow);

            let nodes = result
                .scene
                .hit_regions
                .iter()
                .map(|hit| (hit.node_id.as_str(), hit.rect))
                .collect::<BTreeMap<_, _>>();
            let center = |id: &str| nodes[id].x + nodes[id].width / 2.0;
            for id in ["B", "C", "D", "E", "F", "G", "H", "J"] {
                assert!(
                    (center(id) - center("A")).abs() < 0.5,
                    "axis broken at {id}"
                );
            }
            for pair in ["A", "B", "C", "D", "E", "F", "G", "H", "J"].windows(2) {
                assert!(nodes[pair[0]].y + nodes[pair[0]].height < nodes[pair[1]].y);
            }

            let paths = result
                .scene
                .primitives
                .iter()
                .filter_map(|primitive| match primitive {
                    Primitive::GraphPath {
                        edge_id,
                        corner_radius,
                        points,
                        ..
                    } => {
                        assert_eq!(*corner_radius, 0.0, "flowchart spline corner_radius");
                        Some((*edge_id, points))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(paths.len(), graph.edges.len());
            // 回环 I -> D：自 I 出发、在 D 落箭头，全程位于主轴右侧且不穿任何卡片。
            let feedback = paths[9].1;
            let (i, d) = (nodes["I"], nodes["D"]);
            assert!(feedback[0].x >= i.x - 1.0 && feedback[0].x <= i.x + i.width + 1.0);
            let tip = feedback.last().unwrap();
            assert!(tip.x >= d.x - 1.0 && tip.x <= d.x + d.width + 1.0);
            let column = nodes["G"].x + nodes["G"].width;
            assert!(
                feedback[1..feedback.len() - 1]
                    .iter()
                    .any(|point| point.x > column)
            );
            for (id, rect) in &nodes {
                if *id == "I" || *id == "D" {
                    continue;
                }
                assert!(
                    feedback
                        .windows(2)
                        .all(|pair| !segment_intersects(pair[0], pair[1], *rect)),
                    "feedback crosses {id}"
                );
            }
            // 跨层长回边必须形成连续柔和的整条外拱三次贝塞尔大弧，无折肩与长竖直直干。
            assert!(
                elk::spline::max_turn_angle_deg(feedback) < 25.0,
                "feedback arch turn too sharp: {:.1}deg",
                elk::spline::max_turn_angle_deg(feedback)
            );
            let fb_min_y = feedback.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let fb_max_y = feedback
                .iter()
                .map(|p| p.y)
                .fold(f64::NEG_INFINITY, f64::max);
            let mut max_v_run = 0.0_f64;
            let mut cur_v_run = 0.0_f64;
            for pair in feedback.windows(2) {
                if (pair[1].x - pair[0].x).abs() < 0.5 && (pair[1].y - pair[0].y).abs() > 0.5 {
                    cur_v_run += (pair[1].y - pair[0].y).abs();
                    max_v_run = max_v_run.max(cur_v_run);
                } else {
                    cur_v_run = 0.0;
                }
            }
            assert!(
                max_v_run / (fb_max_y - fb_min_y).max(1.0) < 0.30,
                "feedback arch still has straight vertical trunk: {max_v_run:.1} / {:.1}",
                fb_max_y - fb_min_y
            );

            let backgrounds = paths
                .iter()
                .filter_map(|(edge_id, _)| {
                    result
                        .scene
                        .primitives
                        .iter()
                        .find_map(|primitive| match primitive {
                            Primitive::LabelBackground {
                                edge_id: id, rect, ..
                            } if id == edge_id => Some((*edge_id, *rect)),
                            _ => None,
                        })
                })
                .collect::<Vec<_>>();
            assert_eq!(backgrounds.len(), 3);
            let dt = DiagramTheme::new(crate::Theme::Light);
            for (_, rect) in &backgrounds {
                // 轻盈无边框光晕底：无 edge_label_border 描边。
                assert!(
                    !result.scene.primitives.iter().any(|p| matches!(
                        p,
                        Primitive::RoundedRect { rect: r, color: c, .. }
                            if *r == *rect && *c == dt.edge_label_border
                    )),
                    "flowchart spline label must not draw heavy bordered pill"
                );
            }
            for text in ["是", "否", "重新检验"] {
                let span = result
                    .scene
                    .primitives
                    .iter()
                    .find_map(|primitive| match primitive {
                        Primitive::Text(span) if span.text == text => Some(span),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing label {text}"));
                assert_eq!((span.font_size, span.font_weight), (EDGE_LABEL_SIZE, 400));
            }
            let markers = paths
                .iter()
                .filter_map(|(_, path)| {
                    marker_clearance(
                        path.last(),
                        path.len().checked_sub(2).and_then(|index| path.get(index)),
                    )
                })
                .collect::<Vec<_>>();
            for (index, (edge_id, rect)) in backgrounds.iter().enumerate() {
                assert!(nodes.values().all(|node| !rect.intersects(*node)));
                for (_, other) in &backgrounds[index + 1..] {
                    let gap_x = (other.x - rect.x - rect.width).max(rect.x - other.x - other.width);
                    let gap_y =
                        (other.y - rect.y - rect.height).max(rect.y - other.y - other.height);
                    assert!(gap_x.max(gap_y) >= 6.0);
                }
                for marker in &markers {
                    assert!(!rect.intersects(*marker));
                }
                let own = paths
                    .iter()
                    .find(|(other_id, _)| other_id == edge_id)
                    .unwrap()
                    .1;
                // 紧贴所属样条（≤ 8 px）且零压其它边。
                let own_dist = own
                    .windows(2)
                    .map(|pair| crate::geometry::rect_to_segment(*rect, pair[0], pair[1]).2)
                    .fold(f64::INFINITY, f64::min);
                assert!(own_dist <= 8.0, "label {edge_id} detached: {own_dist:.2}px");
                assert!(paths.iter().all(|(other_id, path)| {
                    other_id == edge_id
                        || path
                            .windows(2)
                            .all(|pair| !segment_intersects(pair[0], pair[1], *rect))
                }));
            }
        }
    }

    #[test]
    fn same_side_and_parallel_edges_keep_distinct_ports() {
        let same_side = graph("flowchart TB\n  A --> B\n  A --> C\n  B --> C\n");
        let mut fonts = crate::SystemFonts::new().unwrap();
        let result = layout_graph(
            &same_side,
            &LayoutOptions {
                width: 700.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let paths = result
            .scene
            .primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::GraphPath { points, .. } => Some(points),
                _ => None,
            })
            .collect::<Vec<_>>();
        let c = result
            .scene
            .hit_regions
            .iter()
            .find(|hit| hit.node_id == "C")
            .unwrap()
            .rect;
        let incoming = [paths[1].last().unwrap(), paths[2].last().unwrap()];
        assert!(incoming.iter().all(|point| (point.y - c.y).abs() < 0.001));
        assert!((incoming[0].x - incoming[1].x).abs() >= 12.0);
        assert!(((incoming[0].x + incoming[1].x) / 2.0 - (c.x + c.width / 2.0)).abs() < 0.001);

        let parallel = graph("flowchart TB\n  A --> B\n  A --> B\n");
        let result = layout_graph(
            &parallel,
            &LayoutOptions {
                width: 700.0,
                ..Default::default()
            },
            &mut fonts,
        )
        .unwrap();
        let paths = result
            .scene
            .primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::GraphPath { points, .. } => Some(points),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_ne!(paths[0].first(), paths[1].first());
        assert_ne!(paths[0].last(), paths[1].last());
    }
}
