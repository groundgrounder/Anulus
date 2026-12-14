//! Mermaid `architecture-beta` / `architecture`（云与服务架构图）响应式布局引擎。

use crate::architecture::{
    ArchitectureArrow, ArchitectureDiagram, ArchitectureGroup, ArchitectureIcon,
    ArchitectureJunction, ArchitecturePort, ArchitectureService,
};
use crate::chart_layout::{
    CardEdge, VectorIcon, bounding_rect, count_overlaps, fit_text, make_hit_region,
    primitives_overflow_x, push_centered_multiline, push_runs, push_vector_icon, record_text_boxes,
    route_card_edges, unique_hit_id, wrap_multiline,
};
use crate::graph_router::engine::{PortRule, PortSide, RouteNode};
use crate::shape::outline as shape_outline;
use crate::text::Style;
use crate::theme::{Accent, CARD_STROKE_WIDTH, CONTAINER_STROKE_WIDTH, DiagramTheme};
use crate::{
    EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Primitive, Rect,
    Scene, Shape,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const GROUP_TITLE_SIZE: f64 = 12.8;
const GROUP_HEADER_H: f64 = 34.0;
const SVC_LABEL_SIZE: f64 = 12.4;
const SVC_LINE_H: f64 = 16.8;

#[derive(Clone)]
enum ArchUnit {
    Group(usize),
    Service(usize),
    Junction(usize),
}

struct MeasuredUnit {
    unit: ArchUnit,
    height: f64,
    group_layout: Option<MeasuredGroup>,
}

struct MeasuredGroup {
    rows: Vec<MeasuredArchRow>,
    row_gap: f64,
    pad: f64,
}

struct MeasuredArchRow {
    /// 每个条目记录 `(unit, col_x_offset, col_width)`，支持稀疏 2D 网格对齐与紧凑汇接点列宽。
    units: Vec<(MeasuredUnit, f64, f64)>,
    total_w: f64,
    height: f64,
}

pub fn layout_architecture(
    diagram: &ArchitectureDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.groups.is_empty() && diagram.services.is_empty() && diagram.junctions.is_empty() {
        return Err(LayoutError("Architecture diagram has no elements".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 10.0 } else { SIDE };
    let has_edges = !diagram.edges.is_empty();
    let outer_gutter = if has_edges && width >= 360.0 {
        12.0
    } else {
        0.0
    };
    let content_x = side + outer_gutter;
    let inner_w = (width - 2.0 * content_x).max(72.0);

    // 整理层级索引
    let mut top_units: Vec<ArchUnit> = Vec::new();
    let mut group_children: HashMap<String, Vec<ArchUnit>> = HashMap::new();

    for (i, g) in diagram.groups.iter().enumerate() {
        if let Some(p) = &g.parent {
            group_children
                .entry(p.clone())
                .or_default()
                .push(ArchUnit::Group(i));
        } else {
            top_units.push(ArchUnit::Group(i));
        }
    }
    for (i, s) in diagram.services.iter().enumerate() {
        if let Some(g) = &s.group {
            group_children
                .entry(g.clone())
                .or_default()
                .push(ArchUnit::Service(i));
        } else {
            top_units.push(ArchUnit::Service(i));
        }
    }
    for (i, j) in diagram.junctions.iter().enumerate() {
        if let Some(g) = &j.group {
            group_children
                .entry(g.clone())
                .or_default()
                .push(ArchUnit::Junction(i));
        } else {
            top_units.push(ArchUnit::Junction(i));
        }
    }

    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_texts: Vec<Rect> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut node_rects: HashMap<String, Rect> = HashMap::new();
    let mut node_group_map: HashMap<String, String> = HashMap::new();
    for s in &diagram.services {
        if let Some(g) = &s.group {
            node_group_map.insert(s.id.clone(), g.clone());
        }
    }
    for j in &diagram.junctions {
        if let Some(g) = &j.group {
            node_group_map.insert(j.id.clone(), g.clone());
        }
    }
    for g in &diagram.groups {
        if let Some(p) = &g.parent {
            node_group_map.insert(g.id.clone(), p.clone());
        }
    }

    let mut min_font_px = f64::INFINITY;
    let mut y = side;

    if let Some(title) = &diagram.title {
        let title_layout = wrap_multiline(
            title,
            Style {
                size: TITLE_SIZE,
                weight: 600,
                color: theme.text,
            },
            width - 2.0 * side,
            TITLE_LINE_H,
            fonts,
        );
        let h = title_layout.height;
        let start_idx = primitives.len();
        push_centered_multiline(
            &mut primitives,
            title_layout.primitives,
            side,
            y,
            width - 2.0 * side,
        );
        record_text_boxes(&primitives, start_idx, &mut placed_texts);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 16.0;
    }

    let top_col_gap = if inner_w < 260.0 {
        10.0
    } else if has_edges {
        28.0
    } else {
        16.0
    };
    let top_row_gap = if inner_w < 260.0 {
        14.0
    } else if has_edges {
        36.0
    } else {
        18.0
    };
    let top_rows = measure_unit_rows(
        &top_units,
        diagram,
        &group_children,
        &node_group_map,
        inner_w,
        top_col_gap,
        0,
        theme,
        fonts,
    );

    let max_cols = top_rows.iter().map(|r| r.units.len()).max().unwrap_or(1);

    let mut group_color_idx = 0usize;
    let mut ctx = ArchRenderCtx {
        diagram,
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

    for (row_idx, row) in top_rows.iter().enumerate() {
        let start_x = content_x + ((inner_w - row.total_w) / 2.0).max(0.0);
        for (mu, offset_x, col_w) in &row.units {
            let rect = Rect {
                x: start_x + offset_x,
                y,
                width: *col_w,
                height: row.height,
            };
            render_unit(mu, rect, &mut ctx);
        }
        y += row.height;
        if row_idx + 1 < top_rows.len() {
            y += top_row_gap;
        }
    }

    let height = y + side;

    // 端口正交路由连线
    render_arch_edges(
        diagram,
        &node_rects,
        &node_group_map,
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

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: max_cols,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                SVC_LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: Some(Accent::Blue.hue()),
            branch_hues,
            diagram_kind: "architecture".into(),
        },
    })
}

fn unit_id<'a>(unit: &ArchUnit, diagram: &'a ArchitectureDiagram) -> &'a str {
    match unit {
        ArchUnit::Group(i) => &diagram.groups[*i].id,
        ArchUnit::Service(i) => &diagram.services[*i].id,
        ArchUnit::Junction(i) => &diagram.junctions[*i].id,
    }
}

fn port_vec(port: ArchitecturePort) -> (i32, i32) {
    match port {
        ArchitecturePort::Left => (-1, 0),
        ArchitecturePort::Right => (1, 0),
        ArchitecturePort::Top => (0, -1),
        ArchitecturePort::Bottom => (0, 1),
    }
}

fn unit_min_width(unit: &ArchUnit, avail_w: f64, depth: usize) -> f64 {
    match unit {
        ArchUnit::Group(_) => {
            if depth == 0 {
                200.0
            } else {
                140.0
            }
        }
        ArchUnit::Junction(_) => 44.0,
        ArchUnit::Service(_) => {
            if avail_w >= 420.0 {
                92.0
            } else if avail_w >= 220.0 {
                84.0
            } else {
                64.0
            }
        }
    }
}

/// 轻量 2D 相对坐标布局：根据 `L/R/T/B` 端口边确定本作用域内各单元的相对 `(col, row)`，
/// 连通分量按拓扑相对位放置，多分量在可用宽度允许时同行平铺、否则竖向堆叠；
/// 窄宽放不下完整列时保留左右次序响应式折行。
fn plan_unit_grid(
    units: &[ArchUnit],
    diagram: &ArchitectureDiagram,
    node_group_map: &HashMap<String, String>,
    avail_w: f64,
    col_gap: f64,
    depth: usize,
) -> Vec<(usize, usize, usize)> {
    let n = units.len();
    let id_to_local: HashMap<&str, usize> = units
        .iter()
        .enumerate()
        .map(|(i, u)| (unit_id(u, diagram), i))
        .collect();
    let resolve_in_scope = |raw_id: &str, use_group: bool| -> Option<(usize, bool)> {
        let mut cur = if use_group {
            node_group_map
                .get(raw_id)
                .map(String::as_str)
                .unwrap_or(raw_id)
        } else {
            raw_id
        };
        let mut direct = true;
        for _ in 0..16 {
            if let Some(&idx) = id_to_local.get(cur) {
                return Some((idx, direct));
            }
            let parent = node_group_map.get(cur)?;
            cur = parent.as_str();
            direct = false;
        }
        None
    };

    // 汇总每对单元 (u, v) 的方向投票，直连边权重高于跨组投影边。
    let mut votes: HashMap<(usize, usize), (i32, i32, i32)> = HashMap::new();
    for edge in &diagram.edges {
        let (Some((u, du)), Some((v, dv))) = (
            resolve_in_scope(&edge.from, edge.from_group),
            resolve_in_scope(&edge.to, edge.to_group),
        ) else {
            continue;
        };
        if u == v {
            continue;
        }
        let fv = port_vec(edge.from_port);
        let tv = port_vec(edge.to_port);
        let dx = (fv.0 - tv.0).signum();
        let dy = (fv.1 - tv.1).signum();
        if dx == 0 && dy == 0 {
            continue;
        }
        let w = if du && dv { 4 } else { 1 };
        let entry = votes.entry((u, v)).or_insert((0, 0, 0));
        entry.0 += dx * w;
        entry.1 += dy * w;
        entry.2 += w;
        let rev = votes.entry((v, u)).or_insert((0, 0, 0));
        rev.0 -= dx * w;
        rev.1 -= dy * w;
        rev.2 += w;
    }

    let mut adj: Vec<Vec<(usize, i32, i32, i32)>> = vec![Vec::new(); n];
    for (&(u, v), &(sx, sy, weight)) in &votes {
        let (dx, dy) = (sx.signum(), sy.signum());
        if dx != 0 || dy != 0 {
            adj[u].push((v, dx, dy, weight));
        }
    }
    for list in &mut adj {
        list.sort_by(|a, b| b.3.cmp(&a.3).then(a.0.cmp(&b.0)));
    }

    // 逐连通分量 BFS 分配 2D 整数网格坐标。
    let mut visited = vec![false; n];
    struct Comp {
        members: Vec<(usize, usize, usize)>, // (unit_idx, col, row)
        cols: usize,
        rows: usize,
        min_w: f64,
    }
    let mut comps: Vec<Comp> = Vec::new();
    for start in 0..n {
        if visited[start] {
            continue;
        }
        visited[start] = true;
        let mut raw: Vec<(usize, i32, i32)> = vec![(start, 0, 0)];
        let mut pos_map: HashMap<usize, (i32, i32)> = HashMap::new();
        pos_map.insert(start, (0, 0));
        let mut occupied: HashSet<(i32, i32)> = HashSet::new();
        occupied.insert((0, 0));
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(start);
        while let Some(u) = queue.pop_front() {
            let (ux, uy) = pos_map[&u];
            for &(v, dx, dy, _) in &adj[u] {
                if visited[v] {
                    continue;
                }
                visited[v] = true;
                let (mut cx, mut cy) = (ux + dx, uy + dy);
                let step_x = if dx != 0 { dx } else { 0 };
                let step_y = if dy != 0 {
                    dy
                } else if dx == 0 {
                    1
                } else {
                    0
                };
                while occupied.contains(&(cx, cy)) {
                    cx += step_x;
                    cy += step_y;
                }
                occupied.insert((cx, cy));
                pos_map.insert(v, (cx, cy));
                raw.push((v, cx, cy));
                queue.push_back(v);
            }
        }
        let min_x = raw.iter().map(|t| t.1).min().unwrap_or(0);
        let min_y = raw.iter().map(|t| t.2).min().unwrap_or(0);
        let members: Vec<(usize, usize, usize)> = raw
            .into_iter()
            .map(|(idx, x, y)| (idx, (x - min_x) as usize, (y - min_y) as usize))
            .collect();
        let cols = members.iter().map(|t| t.1).max().unwrap_or(0) + 1;
        let rows = members.iter().map(|t| t.2).max().unwrap_or(0) + 1;
        let mut col_mins = vec![0.0_f64; cols];
        for &(idx, c, _) in &members {
            col_mins[c] = col_mins[c].max(unit_min_width(&units[idx], avail_w, depth));
        }
        let min_w = col_mins.iter().sum::<f64>() + col_gap * cols.saturating_sub(1) as f64;
        comps.push(Comp {
            members,
            cols,
            rows,
            min_w,
        });
    }

    // 多分量平铺：可用宽度容纳时水平并列，放不下时换行堆叠。
    let mut placed: Vec<(usize, usize, usize)> = Vec::with_capacity(n);
    let mut row_off = 0usize;
    let mut col_off = 0usize;
    let mut band_w = 0.0_f64;
    let mut band_rows = 0usize;
    for comp in comps {
        let need = if col_off == 0 {
            comp.min_w
        } else {
            band_w + col_gap + comp.min_w
        };
        if col_off > 0 && need > avail_w + 0.01 {
            row_off += band_rows;
            col_off = 0;
            band_w = 0.0;
            band_rows = 0;
        }
        for (idx, c, r) in comp.members {
            placed.push((idx, col_off + c, row_off + r));
        }
        band_w = if col_off == 0 {
            comp.min_w
        } else {
            band_w + col_gap + comp.min_w
        };
        col_off += comp.cols;
        band_rows = band_rows.max(comp.rows);
    }
    placed
}

#[allow(clippy::too_many_arguments)]
fn measure_unit_rows(
    units: &[ArchUnit],
    diagram: &ArchitectureDiagram,
    group_children: &HashMap<String, Vec<ArchUnit>>,
    node_group_map: &HashMap<String, String>,
    avail_w: f64,
    col_gap: f64,
    depth: usize,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> Vec<MeasuredArchRow> {
    if units.is_empty() {
        return Vec::new();
    }
    let placed = plan_unit_grid(units, diagram, node_group_map, avail_w, col_gap, depth);
    let num_cols = placed.iter().map(|t| t.1).max().unwrap_or(0) + 1;
    let num_rows = placed.iter().map(|t| t.2).max().unwrap_or(0) + 1;

    let mut grid_rows: Vec<Vec<(usize, usize)>> = vec![Vec::new(); num_rows];
    for &(idx, c, r) in &placed {
        grid_rows[r].push((c, idx));
    }
    for row in &mut grid_rows {
        row.sort_by_key(|&(c, idx)| (c, idx));
    }

    // 计算每一列所需的最小宽度与是否纯汇接点列。
    let mut col_min_w = vec![0.0_f64; num_cols];
    let mut col_only_junction = vec![true; num_cols];
    for &(idx, c, _) in &placed {
        col_min_w[c] = col_min_w[c].max(unit_min_width(&units[idx], avail_w, depth));
        if !matches!(units[idx], ArchUnit::Junction(_)) {
            col_only_junction[c] = false;
        }
    }
    let grid_min_w = col_min_w.iter().sum::<f64>() + col_gap * num_cols.saturating_sub(1) as f64;

    if grid_min_w <= avail_w + 0.01 {
        // 整张 2D 网格可无折行排下：保留跨行精确列对齐，汇接点列保持紧凑宽度。
        let junction_total: f64 = (0..num_cols)
            .filter(|&c| col_only_junction[c] && col_min_w[c] > 0.0)
            .map(|c| col_min_w[c])
            .sum();
        let flex_cols = (0..num_cols)
            .filter(|&c| !col_only_junction[c] && col_min_w[c] > 0.0)
            .count();
        let gaps_total = col_gap * num_cols.saturating_sub(1) as f64;
        let flex_w = if flex_cols > 0 {
            ((avail_w - gaps_total - junction_total) / flex_cols as f64).max(48.0)
        } else {
            44.0
        };
        let col_widths: Vec<f64> = (0..num_cols)
            .map(|c| {
                if col_only_junction[c] {
                    col_min_w[c].max(44.0)
                } else {
                    flex_w
                }
            })
            .collect();
        let mut col_xs = vec![0.0_f64; num_cols];
        let mut cx = 0.0;
        for c in 0..num_cols {
            col_xs[c] = cx;
            cx += col_widths[c] + col_gap;
        }
        let grid_total_w = col_widths.iter().sum::<f64>() + gaps_total;
        let mut rows = Vec::new();
        for row in grid_rows {
            if row.is_empty() {
                continue;
            }
            // 若该行单列居中且满宽，直接使用 avail_w；否则使用精确网格列偏移对齐上下行。
            let full_grid_align = num_cols > 1;
            let mut measured = Vec::with_capacity(row.len());
            for (c, idx) in row {
                let w = if full_grid_align {
                    col_widths[c]
                } else {
                    avail_w
                };
                let ox = if full_grid_align { col_xs[c] } else { 0.0 };
                measured.push((
                    measure_unit(
                        &units[idx],
                        diagram,
                        group_children,
                        node_group_map,
                        w,
                        depth,
                        theme,
                        fonts,
                    ),
                    ox,
                    w,
                ));
            }
            let row_h = measured
                .iter()
                .map(|(m, _, _)| m.height)
                .fold(0.0_f64, f64::max);
            rows.push(MeasuredArchRow {
                units: measured,
                total_w: if full_grid_align {
                    grid_total_w
                } else {
                    avail_w
                },
                height: row_h,
            });
        }
        return rows;
    }

    // 窄宽响应式折行：按拓扑行序和行内左到右顺序将超宽行拆分为多条子行。
    let mut rows = Vec::new();
    for logical_row in grid_rows {
        if logical_row.is_empty() {
            continue;
        }
        let mut sub_rows: Vec<Vec<usize>> = Vec::new();
        let mut cur: Vec<usize> = Vec::new();
        let mut used = 0.0;
        for (_, idx) in logical_row {
            let w = unit_min_width(&units[idx], avail_w, depth);
            let need = if cur.is_empty() {
                w
            } else {
                used + col_gap + w
            };
            if !cur.is_empty() && need > avail_w + 0.01 {
                sub_rows.push(std::mem::take(&mut cur));
                used = 0.0;
            }
            used += if cur.is_empty() { w } else { col_gap + w };
            cur.push(idx);
        }
        if !cur.is_empty() {
            sub_rows.push(cur);
        }
        for sub in sub_rows {
            let count = sub.len();
            let col_w =
                ((avail_w - col_gap * count.saturating_sub(1) as f64) / count as f64).max(36.0);
            let mut measured = Vec::with_capacity(count);
            for (i, idx) in sub.into_iter().enumerate() {
                measured.push((
                    measure_unit(
                        &units[idx],
                        diagram,
                        group_children,
                        node_group_map,
                        col_w,
                        depth,
                        theme,
                        fonts,
                    ),
                    i as f64 * (col_w + col_gap),
                    col_w,
                ));
            }
            let row_h = measured
                .iter()
                .map(|(m, _, _)| m.height)
                .fold(0.0_f64, f64::max);
            let total_w = col_w * count as f64 + col_gap * count.saturating_sub(1) as f64;
            rows.push(MeasuredArchRow {
                units: measured,
                total_w,
                height: row_h,
            });
        }
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn measure_unit(
    unit: &ArchUnit,
    diagram: &ArchitectureDiagram,
    group_children: &HashMap<String, Vec<ArchUnit>>,
    node_group_map: &HashMap<String, String>,
    width: f64,
    depth: usize,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> MeasuredUnit {
    match unit {
        ArchUnit::Group(idx) => {
            let group = &diagram.groups[*idx];
            let pad = if width < 180.0 { 10.0 } else { 14.0 };
            let inner_w = (width - pad * 2.0).max(40.0);
            let col_gap = if inner_w < 200.0 { 10.0 } else { 20.0 };
            let row_gap = if inner_w < 200.0 { 14.0 } else { 24.0 };
            let children = group_children
                .get(&group.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let rows = measure_unit_rows(
                children,
                diagram,
                group_children,
                node_group_map,
                inner_w,
                col_gap,
                depth + 1,
                theme,
                fonts,
            );
            let content_h: f64 = if rows.is_empty() {
                34.0
            } else {
                rows.iter().map(|r| r.height).sum::<f64>()
                    + row_gap * rows.len().saturating_sub(1) as f64
            };
            let total_h = GROUP_HEADER_H + pad + content_h + pad;
            MeasuredUnit {
                unit: unit.clone(),
                height: total_h,
                group_layout: Some(MeasuredGroup { rows, row_gap, pad }),
            }
        }
        ArchUnit::Service(idx) => {
            let svc = &diagram.services[*idx];
            let display = crate::wikilink::display(&svc.label);
            let pad_x = if width < 110.0 { 8.0 } else { 12.0 };
            let text_w = (width - pad_x * 2.0).max(20.0);
            let size = if width < 100.0 { 10.8 } else { SVC_LABEL_SIZE };
            let lh = if width < 100.0 { 14.5 } else { SVC_LINE_H };
            let laid = wrap_multiline(
                &display,
                Style {
                    size,
                    weight: 500,
                    color: theme.text,
                },
                text_w,
                lh,
                fonts,
            );
            let icon_h = if width >= 84.0 { 26.0 } else { 0.0 };
            let h = (12.0 + icon_h + laid.height + 12.0).max(58.0);
            MeasuredUnit {
                unit: unit.clone(),
                height: h,
                group_layout: None,
            }
        }
        ArchUnit::Junction(_) => MeasuredUnit {
            unit: unit.clone(),
            height: 44.0,
            group_layout: None,
        },
    }
}

struct ArchRenderCtx<'a> {
    diagram: &'a ArchitectureDiagram,
    theme: DiagramTheme,
    fonts: &'a mut dyn FontMetrics,
    primitives: &'a mut Vec<Primitive>,
    hit_regions: &'a mut Vec<HitRegion>,
    placed_texts: &'a mut Vec<Rect>,
    used_ids: &'a mut HashSet<String>,
    node_rects: &'a mut HashMap<String, Rect>,
    min_font_px: &'a mut f64,
    group_color_idx: &'a mut usize,
}

fn render_unit(mu: &MeasuredUnit, rect: Rect, ctx: &mut ArchRenderCtx<'_>) {
    match &mu.unit {
        ArchUnit::Group(idx) => {
            let group = &ctx.diagram.groups[*idx];
            let layout = mu.group_layout.as_ref().unwrap();
            render_group(group, layout, rect, ctx);
        }
        ArchUnit::Service(idx) => {
            let svc = &ctx.diagram.services[*idx];
            render_service(svc, rect, ctx);
        }
        ArchUnit::Junction(idx) => {
            let junc = &ctx.diagram.junctions[*idx];
            render_junction(junc, rect, ctx);
        }
    }
}

fn map_arch_icon(icon: Option<&ArchitectureIcon>) -> VectorIcon {
    match icon {
        Some(ArchitectureIcon::Cloud) => VectorIcon::Cloud,
        Some(ArchitectureIcon::Server) => VectorIcon::Server,
        Some(ArchitectureIcon::Database) => VectorIcon::Database,
        Some(ArchitectureIcon::Disk) => VectorIcon::Disk,
        Some(ArchitectureIcon::Internet) => VectorIcon::Internet,
        _ => VectorIcon::Cube,
    }
}

fn render_group(
    group: &ArchitectureGroup,
    layout: &MeasuredGroup,
    rect: Rect,
    ctx: &mut ArchRenderCtx<'_>,
) {
    let accent = Accent::ALL[*ctx.group_color_idx % Accent::ALL.len()];
    *ctx.group_color_idx += 1;
    let (fill, header_fill, stroke) = ctx.theme.accent_container(accent);
    let ink = ctx.theme.accent_ink(accent);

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
    DiagramTheme::push_card_header_band(ctx.primitives, rect, GROUP_HEADER_H, header_fill, stroke);

    let mut title_x = rect.x + 12.0;
    if rect.width >= 100.0 {
        let icon_rect = Rect {
            x: rect.x + 10.0,
            y: rect.y + (GROUP_HEADER_H - 18.0) / 2.0,
            width: 18.0,
            height: 18.0,
        };
        push_vector_icon(
            ctx.primitives,
            map_arch_icon(group.icon.as_ref()),
            icon_rect,
            ink,
            fill,
        );
        title_x = icon_rect.x + icon_rect.width + 8.0;
    }

    let display = crate::wikilink::display(&group.label);
    let max_title_w = (rect.x + rect.width - 10.0 - title_x).max(16.0);
    let m = fit_text(&display, GROUP_TITLE_SIZE, 600, max_title_w, ctx.fonts);
    if m.width > 0.0 {
        let start_idx = ctx.primitives.len();
        push_runs(
            ctx.primitives,
            m.runs,
            title_x,
            rect.y + GROUP_HEADER_H * 0.5 + GROUP_TITLE_SIZE * 0.34,
            GROUP_TITLE_SIZE,
            600,
            ink,
        );
        record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
        *ctx.min_font_px = (*ctx.min_font_px).min(GROUP_TITLE_SIZE);
    }

    // 分组 HitRegion 仅覆盖表头带，确保与内部服务卡零重叠
    let header_rect = Rect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: GROUP_HEADER_H,
    };
    let node_id = unique_hit_id(ctx.used_ids, &group.id);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &group.label,
        header_rect,
        group.source_range.clone(),
    ));
    ctx.node_rects.insert(group.id.clone(), rect);

    let mut cy = rect.y + GROUP_HEADER_H + layout.pad;
    let inner_w = (rect.width - layout.pad * 2.0).max(24.0);
    for (row_idx, row) in layout.rows.iter().enumerate() {
        let start_x = rect.x + layout.pad + ((inner_w - row.total_w) / 2.0).max(0.0);
        for (child, offset_x, col_w) in &row.units {
            let child_rect = Rect {
                x: start_x + offset_x,
                y: cy,
                width: *col_w,
                height: row.height,
            };
            render_unit(child, child_rect, ctx);
        }
        cy += row.height;
        if row_idx + 1 < layout.rows.len() {
            cy += layout.row_gap;
        }
    }
}

fn render_service(svc: &ArchitectureService, rect: Rect, ctx: &mut ArchRenderCtx<'_>) {
    let icon_accent = match svc.icon {
        Some(ArchitectureIcon::Database) => Accent::Teal,
        Some(ArchitectureIcon::Cloud) => Accent::Blue,
        Some(ArchitectureIcon::Disk) => Accent::Amber,
        Some(ArchitectureIcon::Internet) => Accent::Indigo,
        _ => Accent::Blue,
    };
    let (tint_fill, _) = ctx.theme.semantic_tint(icon_accent);
    let ink = ctx.theme.accent_ink(icon_accent);

    ctx.theme
        .push_card_shadow(ctx.primitives, rect, Shape::Rounded);
    let outline = shape_outline(Shape::Rounded, rect);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Rounded,
        outline,
        details: Vec::new(),
        fill: ctx.theme.card_fill,
        stroke: ctx.theme.card_stroke,
        stroke_width: CARD_STROKE_WIDTH,
    });

    let pad_x = if rect.width < 110.0 { 8.0 } else { 12.0 };
    let text_w = (rect.width - pad_x * 2.0).max(16.0);
    let size = if rect.width < 100.0 {
        10.8
    } else {
        SVC_LABEL_SIZE
    };
    let lh = if rect.width < 100.0 { 14.5 } else { SVC_LINE_H };
    let display = crate::wikilink::display(&svc.label);
    let laid = wrap_multiline(
        &display,
        Style {
            size,
            weight: 500,
            color: ctx.theme.text,
        },
        text_w,
        lh,
        ctx.fonts,
    );

    let show_icon = rect.width >= 84.0 && rect.height >= 48.0;
    let block_h = if show_icon {
        22.0 + 6.0 + laid.height
    } else {
        laid.height
    };
    let top_y = rect.y + ((rect.height - block_h) / 2.0).max(6.0);

    let text_y = if show_icon {
        let icon_rect = Rect {
            x: rect.x + (rect.width - 22.0) / 2.0,
            y: top_y,
            width: 22.0,
            height: 22.0,
        };
        push_vector_icon(
            ctx.primitives,
            map_arch_icon(svc.icon.as_ref()),
            icon_rect,
            ink,
            tint_fill,
        );
        top_y + 28.0
    } else {
        top_y
    };

    if laid.height <= rect.y + rect.height - text_y + 2.0 && text_w >= 18.0 {
        let start_idx = ctx.primitives.len();
        push_centered_multiline(
            ctx.primitives,
            laid.primitives,
            rect.x + pad_x,
            text_y,
            text_w,
        );
        record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
        *ctx.min_font_px = (*ctx.min_font_px).min(size);
    } else if text_w >= 14.0 {
        let single = fit_text(&display, size, 500, text_w, ctx.fonts);
        if single.width > 0.0 {
            let start_idx = ctx.primitives.len();
            crate::chart_layout::push_centered_runs(
                ctx.primitives,
                single,
                rect.x + rect.width / 2.0,
                rect.y + rect.height * 0.5 + size * 0.34,
                Style {
                    size,
                    weight: 500,
                    color: ctx.theme.text,
                },
            );
            record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
            *ctx.min_font_px = (*ctx.min_font_px).min(size);
        }
    }

    let node_id = unique_hit_id(ctx.used_ids, &svc.id);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &svc.label,
        rect,
        svc.source_range.clone(),
    ));
    ctx.node_rects.insert(svc.id.clone(), rect);
}

fn render_junction(junc: &ArchitectureJunction, rect: Rect, ctx: &mut ArchRenderCtx<'_>) {
    let r = 8.0_f64.min(rect.width / 2.0).min(rect.height / 2.0);
    let cx = rect.x + rect.width / 2.0;
    let cy = rect.y + rect.height / 2.0;
    let dot_rect = Rect {
        x: cx - r,
        y: cy - r,
        width: r * 2.0,
        height: r * 2.0,
    };
    let outline = crate::chart_layout::circle_outline(cx, cy, r, 24);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Circle,
        outline,
        details: Vec::new(),
        fill: ctx.theme.card_header_fill,
        stroke: ctx.theme.edge,
        stroke_width: 1.5,
    });
    let node_id = unique_hit_id(ctx.used_ids, &junc.id);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &junc.id,
        dot_rect,
        junc.source_range.clone(),
    ));
    ctx.node_rects.insert(junc.id.clone(), dot_rect);
}

/// 架构连线交给共享正交布线引擎：源码声明的 `L/R/T/B` 作为硬端口约束，分组
/// 作为容器（只对端点祖先开放），服务与汇接点作为硬障碍。
#[allow(clippy::too_many_arguments)]
fn render_arch_edges(
    diagram: &ArchitectureDiagram,
    node_rects: &HashMap<String, Rect>,
    node_group_map: &HashMap<String, String>,
    canvas_w: f64,
    canvas_h: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    placed_texts: &mut Vec<Rect>,
    min_font_px: &mut f64,
) {
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut nodes: Vec<RouteNode> = Vec::new();
    let ids = diagram
        .groups
        .iter()
        .map(|g| (g.id.as_str(), true))
        .chain(diagram.services.iter().map(|s| (s.id.as_str(), false)))
        .chain(diagram.junctions.iter().map(|j| (j.id.as_str(), false)));
    for (id, container) in ids {
        if index.contains_key(id) {
            continue;
        }
        if let Some(&rect) = node_rects.get(id) {
            index.insert(id, nodes.len());
            nodes.push(RouteNode {
                rect,
                shape: Shape::Rounded,
                container,
                header: if container { GROUP_HEADER_H } else { 0.0 },
            });
        }
    }
    let resolve = |id: &str, use_group: bool| -> Option<usize> {
        if use_group
            && let Some(group) = node_group_map.get(id)
            && let Some(&node) = index.get(group.as_str())
        {
            return Some(node);
        }
        index.get(id).copied()
    };
    let side = |port: ArchitecturePort| match port {
        ArchitecturePort::Left => PortSide::Left,
        ArchitecturePort::Right => PortSide::Right,
        ArchitecturePort::Top => PortSide::Top,
        ArchitecturePort::Bottom => PortSide::Bottom,
    };
    let edges: Vec<CardEdge> = diagram
        .edges
        .iter()
        .enumerate()
        .filter_map(|(edge_idx, edge)| {
            let from = resolve(&edge.from, edge.from_group)?;
            let to = resolve(&edge.to, edge.to_group)?;
            let (start, end) = match edge.arrow {
                ArchitectureArrow::None => (Marker::None, Marker::None),
                ArchitectureArrow::Forward => (Marker::None, Marker::Arrow),
                ArchitectureArrow::Backward => (Marker::Arrow, Marker::None),
                ArchitectureArrow::Both => (Marker::Arrow, Marker::Arrow),
            };
            Some(CardEdge {
                id: edge_idx,
                from,
                to,
                from_port: PortRule::Fixed(side(edge.from_port)),
                to_port: PortRule::Fixed(side(edge.to_port)),
                label: None,
                source_range: edge.source_range.clone(),
                label_range: None,
                line: EdgeLine::Solid,
                start,
                end,
            })
        })
        .collect();
    route_card_edges(
        primitives,
        placed_texts,
        &nodes,
        &edges,
        (canvas_w, canvas_h),
        10.0,
        theme,
        fonts,
        min_font_px,
    );
}
