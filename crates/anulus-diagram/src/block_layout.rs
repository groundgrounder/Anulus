//! Mermaid `block-beta` / `block`（块状分层网格架构图）响应式布局引擎。

use crate::block::{BlockDiagram, BlockEdge, BlockGroup, BlockItem, BlockNode};
use crate::chart_layout::{
    CardEdge, bounding_rect, count_overlaps, edge_text, fit_text, make_hit_region, pill_height,
    primitives_overflow_x, push_centered_multiline, push_runs, record_text_boxes, route_card_edges,
    unique_hit_id, wrap_multiline,
};
use crate::graph_router::engine::{PortRule, RouteNode};
use crate::shape::{details as shape_details, outline as shape_outline};
use crate::text::Style;
use crate::theme::{Accent, CARD_STROKE_WIDTH, CONTAINER_STROKE_WIDTH, DiagramTheme};
use crate::{
    FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Primitive, Rect, Scene, Shape,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const SIDE: f64 = 24.0;
const NODE_FONT_SIZE: f64 = 13.0;
const NODE_LINE_H: f64 = 18.0;
const GROUP_TITLE_SIZE: f64 = 12.2;
const GROUP_HEADER_H: f64 = 28.0;

struct MeasuredRow {
    items: Vec<(usize, usize, usize, f64)>, // (item_idx, col_start, eff_span, natural_h)
    height: f64,
}

struct MeasuredGrid {
    eff_cols: usize,
    col_w: f64,
    col_gap: f64,
    row_gaps: Vec<f64>,
    rows: Vec<MeasuredRow>,
    child_grids: HashMap<usize, MeasuredGrid>,
    total_height: f64,
}

pub fn layout_block(
    diagram: &BlockDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.items.is_empty() {
        return Err(LayoutError("Block diagram has no items".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 18.0 } else { SIDE };
    let has_labeled_edge = diagram.edges.iter().any(|e| e.label.is_some());
    let top_pad = if has_labeled_edge && width >= 260.0 {
        side + 14.0
    } else {
        side
    };
    let inner_w = (width - 2.0 * side).max(72.0);

    let grid = measure_grid(
        &diagram.items,
        diagram.columns,
        inner_w,
        width,
        0,
        &diagram.edges,
        theme,
        fonts,
    );

    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_texts: Vec<Rect> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut node_rects: HashMap<String, (Rect, Shape)> = HashMap::new();
    let mut min_font_px = f64::INFINITY;
    let mut group_color_idx = 0usize;

    let ctx = &mut RenderCtx {
        theme,
        fonts,
        primitives: &mut primitives,
        hit_regions: &mut hit_regions,
        placed_texts: &mut placed_texts,
        used_ids: &mut used_ids,
        node_rects: &mut node_rects,
        min_font_px: &mut min_font_px,
        group_color_idx: &mut group_color_idx,
    };

    render_grid(&diagram.items, &grid, side, top_pad, ctx);

    let height = top_pad + grid.total_height + side;

    // 绘制块间连线与胶囊标签（路由走网格行/列间隙通道，避开卡片主体与已有文字）
    render_edges(
        &diagram.items,
        &diagram.edges,
        &node_rects,
        width,
        height,
        theme,
        fonts,
        &mut primitives,
        &mut placed_texts,
        &mut min_font_px,
    );

    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);
    let branch_hues: Vec<f64> = Accent::ALL.iter().map(|a| a.hue()).collect();

    let mut scene = Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: grid.eff_cols,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                NODE_FONT_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: Some(Accent::Blue.hue()),
            branch_hues,
            diagram_kind: "block".into(),
        },
    };
    crate::chart_layout::apply_scene_title(
        &mut scene,
        None,
        diagram.title.as_deref(),
        theme,
        fonts,
    );
    Ok(scene)
}

fn auto_columns(items: &[BlockItem]) -> usize {
    let total_span: usize = items
        .iter()
        .map(|it| match it {
            BlockItem::Node(n) => n.span,
            BlockItem::Group(g) => g.span,
            BlockItem::Space { span, .. } => *span,
        })
        .sum();
    total_span.clamp(1, 3)
}

fn collect_item_ids<'a>(item: &'a BlockItem, out: &mut HashSet<&'a str>) {
    match item {
        BlockItem::Node(n) => {
            out.insert(n.id.as_str());
        }
        BlockItem::Group(g) => {
            out.insert(g.id.as_str());
            for child in &g.items {
                collect_item_ids(child, out);
            }
        }
        BlockItem::Space { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn measure_grid(
    items: &[BlockItem],
    columns: Option<usize>,
    avail_w: f64,
    canvas_w: f64,
    depth: usize,
    edges: &[BlockEdge],
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> MeasuredGrid {
    let has_edges = !edges.is_empty();
    let requested = columns.unwrap_or_else(|| auto_columns(items)).max(1);
    let col_gap = if avail_w < 240.0 {
        8.0
    } else if has_edges && depth == 0 {
        22.0
    } else {
        14.0
    };
    let min_cell_w = if avail_w >= 420.0 {
        92.0
    } else if avail_w >= 220.0 {
        66.0
    } else {
        44.0
    };
    let max_fit = ((avail_w + col_gap) / (min_cell_w + col_gap))
        .floor()
        .max(1.0) as usize;
    let eff_cols = requested.min(max_fit).max(1);
    let col_w =
        ((avail_w - col_gap * eff_cols.saturating_sub(1) as f64) / eff_cols as f64).max(24.0);

    let mut rows: Vec<MeasuredRow> = Vec::new();
    let mut child_grids: HashMap<usize, MeasuredGrid> = HashMap::new();
    let mut cur_row: Vec<(usize, usize, usize, f64)> = Vec::new();
    let mut cur_col = 0usize;

    for (idx, item) in items.iter().enumerate() {
        // 单列堆叠时忽略纯横向列占位空白，避免极窄屏产生空洞行。
        if eff_cols == 1 && matches!(item, BlockItem::Space { .. }) {
            continue;
        }
        let raw_span = match item {
            BlockItem::Node(n) => n.span,
            BlockItem::Group(g) => g.span,
            BlockItem::Space { span, .. } => *span,
        };
        let eff_span = raw_span.min(eff_cols).max(1);
        if cur_col + eff_span > eff_cols && !cur_row.is_empty() {
            let row_h = cur_row.iter().map(|e| e.3).fold(0.0_f64, f64::max);
            rows.push(MeasuredRow {
                items: std::mem::take(&mut cur_row),
                height: row_h,
            });
            cur_col = 0;
        }
        let cell_w = eff_span as f64 * col_w + eff_span.saturating_sub(1) as f64 * col_gap;
        let nat_h = match item {
            BlockItem::Space { .. } => 42.0,
            BlockItem::Node(node) => measure_node_height(node, cell_w, theme, fonts),
            BlockItem::Group(group) => {
                let pad = if cell_w < 180.0 { 8.0 } else { 12.0 };
                let inner = (cell_w - pad * 2.0).max(36.0);
                let sub = measure_grid(
                    &group.items,
                    group.columns,
                    inner,
                    canvas_w,
                    depth + 1,
                    edges,
                    theme,
                    fonts,
                );
                let header_h = if group.title.is_some() || !group.id.starts_with("block-group-") {
                    GROUP_HEADER_H
                } else {
                    12.0
                };
                let total = header_h + pad + sub.total_height + pad;
                child_grids.insert(idx, sub);
                total.max(60.0)
            }
        };
        cur_row.push((idx, cur_col, eff_span, nat_h));
        cur_col += eff_span;
    }

    if !cur_row.is_empty() {
        let row_h = cur_row.iter().map(|e| e.3).fold(0.0_f64, f64::max);
        rows.push(MeasuredRow {
            items: cur_row,
            height: row_h,
        });
    }

    // 窄宽按相邻行实际跨越边与标签高度局部计算行距，避免单个最坏标签撑爆全图。
    let gap_count = rows.len().saturating_sub(1);
    let row_gaps: Vec<f64> = if gap_count == 0 {
        Vec::new()
    } else if depth == 0 && has_edges && avail_w < 240.0 {
        let row_sets: Vec<HashSet<&str>> = rows
            .iter()
            .map(|row| {
                let mut set = HashSet::new();
                for &(item_idx, _, _, _) in &row.items {
                    collect_item_ids(&items[item_idx], &mut set);
                }
                set
            })
            .collect();
        let row_of = |id: &str| row_sets.iter().position(|set| set.contains(id));
        (0..gap_count)
            .map(|gap_idx| {
                let mut direct_labeled = 0usize;
                let mut direct_max_h = 0.0_f64;
                let mut crossing_labeled = 0usize;
                for edge in edges {
                    let Some(label) = edge
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let (Some(ra), Some(rb)) = (row_of(&edge.from), row_of(&edge.to)) else {
                        continue;
                    };
                    if ra == rb {
                        // 同行带标签边在窄宽下可能绕至紧邻行间走廊，为其保留适度空间。
                        if ra == gap_idx || ra == gap_idx + 1 {
                            let h = pill_height(&edge_text(label, canvas_w, theme, fonts));
                            direct_max_h = direct_max_h.max(h);
                            direct_labeled += 1;
                        }
                        continue;
                    }
                    let (lo, hi) = (ra.min(rb), ra.max(rb));
                    if lo == gap_idx && hi == gap_idx + 1 {
                        let h = pill_height(&edge_text(label, canvas_w, theme, fonts));
                        direct_max_h = direct_max_h.max(h);
                        direct_labeled += 1;
                    } else if lo <= gap_idx && hi > gap_idx {
                        crossing_labeled += 1;
                    }
                }
                if direct_labeled >= 2 {
                    (direct_max_h + 24.0).clamp(36.0, 56.0)
                } else if direct_labeled == 1 {
                    (direct_max_h + 16.0).clamp(30.0, 46.0)
                } else if crossing_labeled > 0 {
                    24.0
                } else {
                    18.0
                }
            })
            .collect()
    } else {
        let base_gap = if avail_w < 240.0 {
            12.0
        } else if has_edges && depth == 0 {
            32.0
        } else {
            14.0
        };
        vec![base_gap; gap_count]
    };

    let total_height: f64 =
        rows.iter().map(|r| r.height).sum::<f64>() + row_gaps.iter().sum::<f64>();

    MeasuredGrid {
        eff_cols,
        col_w,
        col_gap,
        row_gaps,
        rows,
        child_grids,
        total_height: total_height.max(44.0),
    }
}

fn measure_node_height(
    node: &BlockNode,
    cell_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> f64 {
    let display = crate::wikilink::display(&node.label);
    let pad_x = match node.shape {
        Shape::Diamond => cell_w * 0.22,
        Shape::Circle => cell_w * 0.16,
        Shape::Hexagon => cell_w * 0.16,
        _ => 12.0,
    };
    let text_w = (cell_w - pad_x * 2.0).max(20.0);
    let font_size = if cell_w < 84.0 { 11.4 } else { NODE_FONT_SIZE };
    let line_h = if cell_w < 84.0 { 15.5 } else { NODE_LINE_H };
    let laid = wrap_multiline(
        &display,
        Style {
            size: font_size,
            weight: 500,
            color: theme.text,
        },
        text_w,
        line_h,
        fonts,
    );
    match node.shape {
        Shape::Cylinder => (laid.height + 32.0).max(60.0),
        Shape::Diamond => (laid.height + 34.0).max(64.0),
        Shape::Circle => (laid.height + 24.0).max(58.0),
        _ => (laid.height + 24.0).max(48.0),
    }
}

struct RenderCtx<'a> {
    theme: DiagramTheme,
    fonts: &'a mut dyn FontMetrics,
    primitives: &'a mut Vec<Primitive>,
    hit_regions: &'a mut Vec<HitRegion>,
    placed_texts: &'a mut Vec<Rect>,
    used_ids: &'a mut HashSet<String>,
    node_rects: &'a mut HashMap<String, (Rect, Shape)>,
    min_font_px: &'a mut f64,
    group_color_idx: &'a mut usize,
}

fn render_grid(items: &[BlockItem], grid: &MeasuredGrid, x: f64, y: f64, ctx: &mut RenderCtx<'_>) {
    let mut row_y = y;
    for (row_idx, row) in grid.rows.iter().enumerate() {
        for &(item_idx, col_start, eff_span, _) in &row.items {
            let cell_x = x + col_start as f64 * (grid.col_w + grid.col_gap);
            let cell_w =
                eff_span as f64 * grid.col_w + eff_span.saturating_sub(1) as f64 * grid.col_gap;
            let cell_rect = Rect {
                x: cell_x,
                y: row_y,
                width: cell_w,
                height: row.height,
            };
            match &items[item_idx] {
                BlockItem::Space { .. } => {}
                BlockItem::Node(node) => render_node(node, cell_rect, ctx),
                BlockItem::Group(group) => {
                    if let Some(sub) = grid.child_grids.get(&item_idx) {
                        render_group(group, sub, cell_rect, ctx);
                    }
                }
            }
        }
        row_y += row.height + grid.row_gaps.get(row_idx).copied().unwrap_or(0.0);
    }
}

fn render_node(node: &BlockNode, rect: Rect, ctx: &mut RenderCtx<'_>) {
    let draw_rect = if node.shape == Shape::Circle {
        let side = rect.width.min(rect.height).max(28.0);
        Rect {
            x: rect.x + (rect.width - side) / 2.0,
            y: rect.y + (rect.height - side) / 2.0,
            width: side,
            height: side,
        }
    } else {
        rect
    };

    ctx.theme
        .push_card_shadow(ctx.primitives, draw_rect, node.shape);
    let (fill, stroke) = ctx.theme.flowchart_semantic_node(node.shape);
    let outline = shape_outline(node.shape, draw_rect);
    let details = shape_details(node.shape, draw_rect);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: node.shape,
        outline,
        details,
        fill,
        stroke,
        stroke_width: CARD_STROKE_WIDTH,
    });

    let display = crate::wikilink::display(&node.label);
    let pad_x = match node.shape {
        Shape::Diamond => draw_rect.width * 0.22,
        Shape::Circle => draw_rect.width * 0.16,
        Shape::Hexagon => draw_rect.width * 0.16,
        _ => 10.0,
    };
    let text_w = (draw_rect.width - pad_x * 2.0).max(16.0);
    let font_size = if draw_rect.width < 84.0 {
        11.2
    } else {
        NODE_FONT_SIZE
    };
    let line_h = if draw_rect.width < 84.0 {
        15.0
    } else {
        NODE_LINE_H
    };
    let top_inset = if node.shape == Shape::Cylinder {
        (draw_rect.height * 0.18).min(10.0) + 4.0
    } else {
        6.0
    };
    let avail_h = (draw_rect.height - top_inset - 6.0).max(line_h);

    let laid = wrap_multiline(
        &display,
        Style {
            size: font_size,
            weight: 500,
            color: ctx.theme.text,
        },
        text_w,
        line_h,
        ctx.fonts,
    );

    let start_idx = ctx.primitives.len();
    if laid.height <= avail_h + 1.0 && text_w >= 20.0 {
        let text_y = draw_rect.y + top_inset + ((avail_h - laid.height) / 2.0).max(0.0);
        push_centered_multiline(
            ctx.primitives,
            laid.primitives,
            draw_rect.x + pad_x,
            text_y,
            text_w,
        );
        *ctx.min_font_px = (*ctx.min_font_px).min(font_size);
    } else if text_w >= 14.0 {
        let single = fit_text(&display, font_size, 500, text_w, ctx.fonts);
        if single.width > 0.0 {
            let base_y = draw_rect.y + top_inset + avail_h * 0.5 + font_size * 0.34;
            crate::chart_layout::push_centered_runs(
                ctx.primitives,
                single,
                draw_rect.x + draw_rect.width / 2.0,
                base_y,
                Style {
                    size: font_size,
                    weight: 500,
                    color: ctx.theme.text,
                },
            );
            *ctx.min_font_px = (*ctx.min_font_px).min(font_size);
        }
    }
    record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);

    let node_id = unique_hit_id(ctx.used_ids, &node.id);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &node.label,
        draw_rect,
        node.source_range.clone(),
    ));
    ctx.node_rects
        .insert(node.id.clone(), (draw_rect, node.shape));
}

fn render_group(group: &BlockGroup, sub: &MeasuredGrid, rect: Rect, ctx: &mut RenderCtx<'_>) {
    let accent = Accent::ALL[*ctx.group_color_idx % Accent::ALL.len()];
    *ctx.group_color_idx += 1;
    let (fill, header_fill, stroke) = ctx.theme.accent_container(accent);

    let outline = shape_outline(Shape::Rounded, rect);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Rounded,
        outline,
        details: Vec::new(),
        fill,
        stroke,
        stroke_width: CONTAINER_STROKE_WIDTH,
    });

    let show_header = group.title.is_some() || !group.id.starts_with("block-group-");
    let header_h = if show_header { GROUP_HEADER_H } else { 12.0 };
    if show_header {
        DiagramTheme::push_card_header_band(ctx.primitives, rect, header_h, header_fill, stroke);
        let raw_title = group.title.as_deref().unwrap_or(&group.id);
        let display = crate::wikilink::display(raw_title);
        let max_w = (rect.width - 20.0).max(16.0);
        let m = fit_text(&display, GROUP_TITLE_SIZE, 600, max_w, ctx.fonts);
        if m.width > 0.0 {
            let start_idx = ctx.primitives.len();
            push_runs(
                ctx.primitives,
                m.runs,
                rect.x + 10.0,
                rect.y + header_h * 0.5 + GROUP_TITLE_SIZE * 0.34,
                GROUP_TITLE_SIZE,
                600,
                ctx.theme.accent_ink(accent),
            );
            record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
            *ctx.min_font_px = (*ctx.min_font_px).min(GROUP_TITLE_SIZE);
        }

        // 容器 HitRegion 仅覆盖表头带，确保与内部子节点零重叠。
        let header_rect = Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: header_h,
        };
        let node_id = unique_hit_id(ctx.used_ids, &group.id);
        ctx.hit_regions.push(make_hit_region(
            node_id,
            raw_title,
            header_rect,
            group.source_range.clone(),
        ));
    }

    ctx.node_rects
        .insert(group.id.clone(), (rect, Shape::Rounded));

    let pad = if rect.width < 180.0 { 8.0 } else { 12.0 };
    render_grid(
        &group.items,
        sub,
        rect.x + pad,
        rect.y + header_h + pad,
        ctx,
    );
}

/// 块间连线交给共享正交布线引擎：嵌套分组为容器（只对端点祖先开放），块为硬障碍，
/// 跨列/跨行/跨分组连线绕开中间块体，标签不压块文字。
#[allow(clippy::too_many_arguments)]
fn render_edges(
    items: &[BlockItem],
    edges: &[BlockEdge],
    node_rects: &HashMap<String, (Rect, Shape)>,
    canvas_w: f64,
    canvas_h: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    placed_texts: &mut Vec<Rect>,
    min_font_px: &mut f64,
) {
    fn collect<'a>(items: &'a [BlockItem], out: &mut Vec<(&'a str, Option<f64>)>) {
        for item in items {
            match item {
                BlockItem::Node(node) => out.push((node.id.as_str(), None)),
                BlockItem::Group(group) => {
                    let show_header =
                        group.title.is_some() || !group.id.starts_with("block-group-");
                    out.push((
                        group.id.as_str(),
                        Some(if show_header { GROUP_HEADER_H } else { 0.0 }),
                    ));
                    collect(&group.items, out);
                }
                BlockItem::Space { .. } => {}
            }
        }
    }
    let mut ids = Vec::new();
    collect(items, &mut ids);
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut nodes: Vec<RouteNode> = Vec::new();
    for (id, header) in ids {
        if index.contains_key(id) {
            continue;
        }
        if let Some(&(rect, shape)) = node_rects.get(id) {
            index.insert(id, nodes.len());
            nodes.push(RouteNode {
                rect,
                shape: if header.is_some() {
                    Shape::Rounded
                } else {
                    shape
                },
                container: header.is_some(),
                header: header.unwrap_or(0.0),
            });
        }
    }
    let card_edges: Vec<CardEdge> = edges
        .iter()
        .enumerate()
        .filter_map(|(edge_idx, edge)| {
            Some(CardEdge {
                id: edge_idx,
                from: *index.get(edge.from.as_str())?,
                to: *index.get(edge.to.as_str())?,
                from_port: PortRule::Auto,
                to_port: PortRule::Auto,
                label: edge.label.clone(),
                source_range: edge.source_range.clone(),
                label_range: edge.label.as_ref().map(|_| edge.source_range.clone()),
                line: edge.line,
                start: edge.start,
                end: edge.end,
            })
        })
        .collect();
    route_card_edges(
        primitives,
        placed_texts,
        &nodes,
        &card_edges,
        (canvas_w, canvas_h),
        14.0,
        theme,
        fonts,
        min_font_px,
    );
}
