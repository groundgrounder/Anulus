//! 每个区域先度量子状态，再按拓扑层放置，并以共享网格路由转换。
mod node;

use crate::graph_layout::elk::{corridor, spline};
use crate::graph_layout::{assign_ranks, order_ranks};
use crate::graph_router::{Routes, route_state, safe_port_half_span};
use crate::state::*;
use crate::text::{Style as TextStyle, TextLayout, plain_wrap, translate};
use crate::theme::{self, Accent, DiagramTheme};
use crate::{
    Color, Connector, Direction, Edge, EdgeLine, FontMetrics, Graph, GraphNode, HitRegion,
    LayoutError, LayoutOptions, Marker, Metrics, Point, Primitive, Rect, Scene, Shape,
};
use std::ops::Range;
use std::time::Instant;

const SIDE: f64 = 26.0;
const CELL_GAP: f64 = 30.0;
const TEXT_SIZE: f64 = 13.4;
const TEXT_LINE: f64 = 18.0;

#[derive(Default)]
struct Layer {
    width: f64,
    height: f64,
    primitives: Vec<Primitive>,
    hits: Vec<HitRegion>,
    overlaps: usize,
}

impl Layer {
    fn append(&mut self, mut other: Self, x: f64, y: f64) {
        translate(&mut other.primitives, x, y);
        self.primitives.append(&mut other.primitives);
        for mut hit in other.hits {
            hit.rect.x += x;
            hit.rect.y += y;
            self.hits.push(hit);
        }
        self.overlaps += other.overlaps;
    }

    fn text(&mut self, mut text: TextLayout, x: f64, y: f64) {
        translate(&mut text.primitives, x, y);
        self.primitives.append(&mut text.primitives);
    }

    fn hit(&mut self, node_id: String, label: String, rect: Rect, source_range: Range<usize>) {
        self.hit_with_link(node_id, label, rect, source_range, None);
    }

    fn hit_with_link(
        &mut self,
        node_id: String,
        label: String,
        rect: Rect,
        source_range: Range<usize>,
        link: Option<&crate::wikilink::WikiLink>,
    ) {
        self.hits.push(HitRegion {
            label,
            prefix: None,
            node_id,
            rect,
            can_collapse: false,
            collapsed: false,
            source_range,
            link_target: link.map(|link| link.target.clone()),
            link_heading: link.and_then(|link| link.heading.clone()),
        });
    }

    fn shape(&mut self, rect: Rect, shape: Shape, fill: Color, stroke: Color, stroke_width: f64) {
        self.primitives.push(Primitive::GraphShape {
            rect,
            shape,
            outline: crate::shape::outline(shape, rect),
            details: Vec::new(),
            fill,
            stroke,
            stroke_width,
        });
    }

    fn rule(&mut self, from: Point, to: Point, color: Color) {
        self.primitives.push(Primitive::Line {
            from,
            to,
            width: theme::DIVIDER_WIDTH,
            color,
        });
    }
}

struct Layout<'a> {
    diagram: &'a StateDiagram,
    fonts: &'a mut dyn FontMetrics,
    theme: DiagramTheme,
    next_path: usize,
}

fn text_width(text: &TextLayout) -> f64 {
    text.primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(span) => Some(span.baseline.x + span.width),
            _ => None,
        })
        .fold(0.0, f64::max)
}

fn hard_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let lower = text.to_ascii_lowercase();
    let mut start = 0;
    let mut offset = 0;
    while let Some(index) = lower[offset..].find('<') {
        let at = offset + index;
        let Some(end) = lower[at..].find('>').map(|end| at + end) else {
            break;
        };
        let tag = lower[at + 1..end].trim();
        if tag == "br"
            || tag
                .strip_suffix('/')
                .is_some_and(|name| name.trim_end() == "br")
        {
            lines.extend(text[start..at].split('\n'));
            start = end + 1;
        }
        offset = end + 1;
    }
    lines.extend(text[start..].split('\n'));
    lines
}

impl Layout<'_> {
    fn text(
        &mut self,
        text: &str,
        max_width: f64,
        size: f64,
        weight: u16,
        color: Color,
    ) -> TextLayout {
        let style = TextStyle {
            size,
            weight,
            color,
        };
        let line_height = if size > TEXT_SIZE {
            size + 5.0
        } else {
            TEXT_LINE
        };
        let mut block = TextLayout {
            primitives: Vec::new(),
            height: 0.0,
        };
        if text.trim().is_empty() {
            return block;
        }
        for line in hard_lines(text) {
            let mut part = plain_wrap(&[(line.trim(), style)], max_width, line_height, self.fonts);
            translate(&mut part.primitives, 0.0, block.height);
            block.primitives.append(&mut part.primitives);
            block.height += part.height.max(line_height);
        }
        block
    }

    fn path(&mut self, layer: &mut Layer, points: Vec<Point>, mark: PathMark<'_>) -> usize {
        let edge_id = self.next_path;
        self.next_path += 1;
        let (source_range, label_range, line, end, color, width) = match mark {
            PathMark::Arrow(edge) => (
                edge.source_range.clone(),
                edge.label_range.clone(),
                EdgeLine::Solid,
                Marker::Arrow,
                self.theme.edge,
                theme::EDGE_WIDTH,
            ),
            PathMark::Dotted(source) => (
                source,
                None,
                EdgeLine::Dotted,
                Marker::None,
                self.theme.edge_reply,
                theme::EDGE_WIDTH_SUBTLE,
            ),
        };
        layer.primitives.push(Primitive::GraphPath {
            edge_id,
            corner_radius: 0.0,
            points,
            source_range,
            label_range,
            line,
            start: Marker::None,
            end,
            color,
            width,
        });
        edge_id
    }

    fn prepare_region(
        &mut self,
        region: &StateRegion,
        prefix: &str,
        width: f64,
    ) -> Result<Layer, LayoutError> {
        if region.nodes.is_empty() {
            return Ok(Layer::default());
        }
        let (vertical, reverse) = axes(region.direction);
        let graph = routing_graph(region)?;
        let (ranks, count, accepted) = assign_ranks(&graph);
        let order = order_ranks(&graph, &ranks, count);
        let inner = (width - SIDE * 2.0).max(64.0);
        let base_label_limit = (inner * if vertical { 0.39 } else { 0.25 }).clamp(50.0, 216.0);
        let solo_narrow_limit = (width - 36.0).clamp(72.0, 124.0);
        let pair_narrow_limit = ((width - 28.0) * 0.44).clamp(44.0, 80.0);
        let labels: Vec<_> = region
            .transitions
            .iter()
            .enumerate()
            .map(|(idx, edge)| {
                let is_parallel_pair = edge.from != edge.to
                    && region.transitions.iter().enumerate().any(|(j, other)| {
                        j != idx
                            && ((other.from == edge.from && other.to == edge.to)
                                || (other.from == edge.to && other.to == edge.from))
                    });
                let limit = if vertical && width < 220.0 {
                    if is_parallel_pair || edge.from == edge.to || !accepted[idx] {
                        pair_narrow_limit
                    } else {
                        solo_narrow_limit
                    }
                } else {
                    base_label_limit
                };
                self.text(
                    edge.label.as_deref().unwrap_or(""),
                    limit,
                    TEXT_SIZE,
                    400,
                    self.theme.edge_label_text,
                )
            })
            .collect();
        let tallest_label = labels.iter().map(|text| text.height).fold(0.0, f64::max);
        let widest_label = labels.iter().map(text_width).fold(0.0, f64::max);
        let mut cells: Vec<_> = (0..region.nodes.len()).map(|_| None).collect();
        let layers_per_row = if vertical { 1 } else { count.min(3) };
        let mut notes = vec![Vec::new(); region.nodes.len()];
        for (index, note) in region.notes.iter().enumerate() {
            notes
                .get_mut(note.target)
                .ok_or_else(|| LayoutError("Invalid state note target".into()))?
                .push((index, note));
        }
        for rank in &order {
            let requested = if vertical { rank.len() } else { layers_per_row };
            let slots =
                requested.min(((inner + CELL_GAP) / (106.0 + CELL_GAP)).floor().max(1.0) as usize);
            let limit = ((inner + CELL_GAP) / slots as f64 - CELL_GAP).max(64.0);
            let has_simple = rank
                .iter()
                .any(|&i| !matches!(region.nodes[i].kind, crate::state::StateKind::Composite(_)));
            let composite_limit = if vertical && slots >= 2 && has_simple {
                // 复合状态与简单叶子同行时，为复合容器保留更充裕的内部布线宽度（其余列按叶子最小宽度估算）。
                let leaf_reserve = (slots - 1) as f64 * (84.0 + CELL_GAP);
                (inner - leaf_reserve).max(limit)
            } else {
                limit
            };
            for &index in rank {
                let node = &region.nodes[index];
                let key = format!("{prefix}state-{}", node.id);
                let cell_limit = if matches!(node.kind, crate::state::StateKind::Composite(_)) {
                    composite_limit
                } else {
                    limit
                };
                cells[index] = Some(self.cell(node, &notes[index], key, cell_limit, vertical)?);
            }
        }
        let cells: Vec<_> = cells.into_iter().flatten().collect();
        let (rows, gap_x, default_gap_y) = if vertical {
            let rows = order
                .into_iter()
                .flat_map(|rank| {
                    pack(
                        rank.into_iter().map(|index| vec![index]),
                        &cells,
                        inner,
                        CELL_GAP,
                    )
                })
                .collect();
            (rows, CELL_GAP, (tallest_label + 36.0).max(48.0))
        } else {
            let gap = (widest_label + 24.0).clamp(44.0, 115.0);
            (
                pack(order, &cells, inner, gap),
                gap,
                (tallest_label + 34.0).max(52.0),
            )
        };
        // 按相邻行实际转换标签局部计算行距：无标签过渡（如 [*]->草稿、已归档->[*]）
        // 不被双向并发转换的最坏折行标签撑爆，大幅抑制极窄宽总高膨胀。
        let mut row_of_node = vec![0usize; cells.len()];
        for (r, row) in rows.iter().enumerate() {
            for col in row {
                for &node_idx in col {
                    row_of_node[node_idx] = r;
                }
            }
        }
        let row_gaps: Vec<f64> = (0..rows.len().saturating_sub(1))
            .map(|gap_idx| {
                if !vertical {
                    return default_gap_y;
                }
                let mut direct_edges: Vec<(usize, usize, f64)> = Vec::new();
                let mut direct_max_w = 0.0_f64;
                let mut crossing_labeled = false;
                for (edge, text) in region.transitions.iter().zip(&labels) {
                    if text.height <= 0.0 || edge.from == edge.to {
                        continue;
                    }
                    let (ra, rb) = (row_of_node[edge.from], row_of_node[edge.to]);
                    let (lo, hi) = (ra.min(rb), ra.max(rb));
                    if (lo == gap_idx && hi > gap_idx) || (hi == gap_idx + 1 && lo <= gap_idx) {
                        direct_edges.push((edge.from, edge.to, text.height));
                        direct_max_w = direct_max_w.max(text_width(text));
                    } else if lo < gap_idx && hi > gap_idx + 1 {
                        crossing_labeled = true;
                    }
                }
                if direct_edges.is_empty() {
                    return if crossing_labeled { 44.0 } else { 34.0 };
                }
                let shares_endpoint = direct_edges.iter().enumerate().any(|(i, &(a, b, _))| {
                    direct_edges[i + 1..]
                        .iter()
                        .any(|&(c, d, _)| a == c || a == d || b == c || b == d)
                });
                let mut direct_heights: Vec<f64> =
                    direct_edges.iter().map(|&(_, _, h)| h).collect();
                direct_heights.sort_by(|a, b| b.total_cmp(a));
                let tallest = direct_heights[0];
                if direct_heights.len() == 1 {
                    (tallest + 40.0).max(56.0)
                } else if 2.0 * direct_max_w + 48.0 > inner || (shares_endpoint && inner < 320.0) {
                    // 并行或共端分叉边在较窄区域内端口相邻，水平难以并排两个胶囊，
                    // 须预留两层标签与两端 12px 端口净空。
                    let second = direct_heights[1];
                    let cap = if inner < 130.0 { 132.0 } else { 164.0 };
                    (tallest + second + 52.0).clamp(76.0, cap)
                } else {
                    (tallest + 38.0).max(52.0)
                }
            })
            .collect();
        // 标签可占用首尾的留白，长反馈边也有容器外侧通道。
        let end_pad = if vertical {
            SIDE
        } else {
            SIDE + tallest_label / 2.0
        };
        let (mut layer, positions) = place_cells(
            &rows,
            &cells,
            gap_x,
            &row_gaps,
            end_pad,
            (vertical, reverse),
            width,
        );
        let previous_width = layer.width;
        if widest_label > 0.0 {
            let loop_room = region
                .transitions
                .iter()
                .filter(|edge| edge.from == edge.to)
                .map(|edge| cells[edge.from].rect.width / 2.0 + 36.0)
                .fold(0.0, f64::max);
            let max_card = cells.iter().map(|c| c.rect.width).fold(0.0_f64, f64::max);
            let has_parallel_labeled = region.transitions.iter().enumerate().any(|(i, e)| {
                labels[i].height > 0.0
                    && e.from != e.to
                    && region.transitions.iter().enumerate().any(|(j, o)| {
                        j != i
                            && ((o.from == e.from && o.to == e.to)
                                || (o.from == e.to && o.to == e.from))
                    })
            });
            let bypass_room = region
                .transitions
                .iter()
                .zip(&labels)
                .filter(|(edge, text)| {
                    text.height > 0.0
                        && edge.from != edge.to
                        && row_of_node[edge.from].abs_diff(row_of_node[edge.to]) > 1
                })
                .map(|(_, text)| {
                    if has_parallel_labeled {
                        max_card / 2.0 + widest_label + text_width(text) * 0.65 + 56.0
                    } else {
                        max_card / 2.0 + text_width(text) + 48.0
                    }
                })
                .fold(0.0, f64::max);
            let side_room = (widest_label + loop_room + 24.0).max(bypass_room + 20.0);
            layer.width = layer.width.max((2.0 * side_room).min(width));
        }
        let dx = (layer.width - previous_width) / 2.0;
        let positions: Vec<_> = positions
            .into_iter()
            .map(|point| Point {
                x: point.x + dx,
                ..point
            })
            .collect();
        self.emit_region(
            &mut layer, cells, positions, graph, &accepted, labels, region, prefix,
        )?;
        Ok(layer)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_region(
        &mut self,
        layer: &mut Layer,
        cells: Vec<node::Cell>,
        positions: Vec<Point>,
        mut graph: Graph,
        accepted: &[bool],
        labels: Vec<TextLayout>,
        region: &StateRegion,
        prefix: &str,
    ) -> Result<(), LayoutError> {
        let mut obstacles: Vec<_> = cells
            .iter()
            .zip(&positions)
            .map(|(cell, position)| (offset_rect(cell.rect, *position), cell.shape))
            .collect();
        for (cell, position) in cells.iter().zip(&positions) {
            for note in &cell.notes {
                obstacles.push((offset_rect(note.rect, *position), Shape::Rounded));
                graph.nodes.push(route_node("", note.source_range.clone()));
            }
        }
        layer.overlaps = obstacles
            .iter()
            .enumerate()
            .map(|(index, (rect, _))| {
                obstacles[..index]
                    .iter()
                    .filter(|(other, _)| rect.intersects(*other))
                    .count()
            })
            .sum();
        let label_sizes: Vec<_> = labels
            .iter()
            .map(|text| (text.height > 0.0).then(|| (text_width(text), text.height + 6.0)))
            .collect();
        let routes = if graph.edges.is_empty() {
            None
        } else {
            // 子区域在外框内居中，借用两侧内边距走线，仍在框内保留描边净空。
            let inset = if prefix.is_empty() { 0.0 } else { 10.0 };
            for (rect, _) in &mut obstacles {
                rect.x += inset;
            }
            let mut routes = route_state_splines(
                &graph,
                &obstacles,
                accepted,
                (layer.width + inset * 2.0, layer.height),
                &label_sizes,
            )?;
            for point in routes.paths.iter_mut().flatten() {
                point.x -= inset;
            }
            for rect in routes.labels.iter_mut().flatten() {
                rect.x -= inset;
            }
            Some(routes)
        };
        let mut edge_hits = Layer::default();
        if let Some(routes) = routes {
            for (index, (points, label)) in routes.paths.into_iter().zip(labels).enumerate() {
                let transition = &region.transitions[index];
                let hit_rect = routes.labels[index].unwrap_or_else(|| path_hit_rect(&points));
                let edge_id = self.path(layer, points, PathMark::Arrow(transition));
                if let Some(rect) = routes.labels[index] {
                    self.theme
                        .push_edge_label_halo(&mut layer.primitives, edge_id, rect);
                    let label_w = text_width(&label);
                    let label_h = label.height;
                    layer.text(
                        label,
                        rect.x + (rect.width - label_w) / 2.0,
                        rect.y + (rect.height - label_h) / 2.0,
                    );
                }
                let label = transition
                    .label
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        format!(
                            "{} → {}",
                            region.nodes[transition.from].label, region.nodes[transition.to].label
                        )
                    });
                edge_hits.hit(
                    format!("{prefix}transition-{index}"),
                    label,
                    hit_rect,
                    transition.source_range.clone(),
                );
            }
        }
        for (cell, position) in cells.into_iter().zip(positions) {
            layer.append(cell.layer, position.x, position.y);
        }
        layer.hits.append(&mut edge_hits.hits);
        Ok(())
    }
}

enum PathMark<'a> {
    Arrow(&'a StateTransition),
    Dotted(Range<usize>),
}

/// 状态图风格 3 样条路由：在 `route_state` 拓扑与伪状态安全端口基础上，升级为
/// 对称 `()` 平行/双向弧、圆润泪滴自环、跨层流畅外拱大弧、避障平滑弯弧与无外框光晕标签。
fn route_state_splines(
    graph: &Graph,
    obstacles: &[(Rect, Shape)],
    accepted: &[bool],
    size: (f64, f64),
    label_sizes: &[Option<(f64, f64)>],
) -> Result<Routes, LayoutError> {
    use crate::geometry::{count_pair_crossings, segment_intersects};
    use crate::graph_router::label::inflate;
    use std::collections::BTreeMap;

    const PORT_GAP: f64 = 12.6;
    let base = route_state(graph, obstacles, accepted, size, label_sizes)?;
    let edge_count = graph.edges.len();
    if edge_count == 0 {
        return Ok(base);
    }

    let (width, height) = size;
    let vertical = matches!(
        graph.direction,
        Direction::TopToBottom | Direction::BottomToTop
    );
    let flow = match graph.direction {
        Direction::TopToBottom => Point { x: 0.0, y: 1.0 },
        Direction::BottomToTop => Point { x: 0.0, y: -1.0 },
        Direction::LeftToRight => Point { x: 1.0, y: 0.0 },
        Direction::RightToLeft => Point { x: -1.0, y: 0.0 },
    };
    let cross = if vertical {
        Point { x: 1.0, y: 0.0 }
    } else {
        Point { x: 0.0, y: 1.0 }
    };
    let to_u = |p: Point| p.x * cross.x + p.y * cross.y;
    let to_v = |p: Point| p.x * flow.x + p.y * flow.y;
    let rect_center = |r: Rect| Point {
        x: r.x + r.width / 2.0,
        y: r.y + r.height / 2.0,
    };
    let all_rects: Vec<Rect> = obstacles.iter().map(|&(r, _)| r).collect();
    let in_canvas = |pts: &[Point]| -> bool {
        pts.iter().all(|p| {
            p.x.is_finite()
                && p.y.is_finite()
                && p.x >= 1.0
                && p.x <= width - 1.0
                && p.y >= 1.0
                && p.y <= height - 1.0
        })
    };
    let hits_other = |pts: &[Point], skip_a: usize, skip_b: usize, pad: f64| -> bool {
        all_rects.iter().enumerate().any(|(idx, &r)| {
            if idx == skip_a || idx == skip_b {
                return false;
            }
            let box_r = if pad > 0.0 { inflate(r, pad) } else { r };
            pts.windows(2)
                .any(|pair| segment_intersects(pair[0], pair[1], box_r))
        })
    };
    let side_of_stub = |a: Point, b: Point| -> (bool, bool) {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let is_v = dy.abs() > dx.abs();
        (is_v, if is_v { dy > 0.0 } else { dx > 0.0 })
    };

    let mut final_paths: Vec<Option<Vec<Point>>> = vec![None; edge_count];
    let mut bow_hints = vec![0.0_f64; edge_count];
    let mut loop_apexes: Vec<Option<Point>> = vec![None; edge_count];
    let mut self_loop_sides: Vec<Vec<f64>> = vec![Vec::new(); obstacles.len()];
    let mut used_ports: Vec<(usize, (bool, bool), Point)> = Vec::new();
    let port_clear = |used: &[(usize, (bool, bool), Point)],
                      node: usize,
                      side: (bool, bool),
                      pt: Point|
     -> bool {
        used.iter()
            .filter(|&&(n, s, _)| n == node && s == side)
            .all(|&(_, _, q)| (pt.x - q.x).hypot(pt.y - q.y) >= PORT_GAP - 0.1)
    };

    // 1. 自环升级为圆润泪滴/拱形三次贝塞尔闭环（首尾贴合同侧直边、分离 ≥ 12.6 px）。
    let mut loops_per_node = vec![0usize; obstacles.len()];
    for (idx, edge) in graph.edges.iter().enumerate() {
        if edge.from != edge.to {
            continue;
        }
        let node = edge.from;
        let (rect, shape) = obstacles[node];
        let loop_idx = loops_per_node[node];
        loops_per_node[node] += 1;
        let center = rect_center(rect);
        let cur_u = to_u(center);
        let size_u = if vertical { rect.width } else { rect.height };
        let size_v = if vertical { rect.height } else { rect.width };
        let u_hi = if vertical { width } else { height };
        let pos_space = u_hi - (cur_u + size_u / 2.0);
        let neg_space = (cur_u - size_u / 2.0).max(0.0);
        let prefer_pos = if let Some(bp) = base.paths.get(idx).filter(|p| p.len() >= 2) {
            let d = (bp[1].x - bp[0].x) * cross.x + (bp[1].y - bp[0].y) * cross.y;
            if d.abs() > 0.5 {
                d > 0.0
            } else {
                pos_space >= neg_space
            }
        } else {
            pos_space >= neg_space
        };
        let flat_half = if matches!(shape, Shape::Rounded | Shape::Rectangle | Shape::Container) {
            let r = theme::CARD_RADIUS
                .min(rect.width / 2.0)
                .min(rect.height / 2.0);
            (size_v / 2.0 - r - 1.0).max(6.4)
        } else {
            safe_port_half_span(shape, rect, !vertical).max(6.4)
        };
        let half_sep = 6.5_f64.max((size_v * 0.18).min(8.5)).min(flat_half);
        let base_reach = 28.0 + 16.0 * loop_idx as f64;
        let sides_order = if prefer_pos {
            [true, false]
        } else {
            [false, true]
        };
        'side_loop: for side_pos in sides_order {
            let side_sign = if side_pos { 1.0 } else { -1.0 };
            let side_dir = Point {
                x: cross.x * side_sign,
                y: cross.y * side_sign,
            };
            let avail = if side_pos { pos_space } else { neg_space };
            let port_at = |offset_v: f64| -> Point {
                let probe = Point {
                    x: center.x + flow.x * offset_v,
                    y: center.y + flow.y * offset_v,
                };
                let fixed = if !vertical { probe.x } else { probe.y };
                crate::shape::port(shape, rect, !vertical, fixed, side_pos)
            };
            let p_out = port_at(-half_sep);
            let p_in = port_at(half_sep);
            if (p_out.x - p_in.x).hypot(p_out.y - p_in.y) < PORT_GAP - 0.1 {
                continue;
            }
            for &scale_r in &[1.0, 0.78, 0.58, 0.42] {
                let reach = (base_reach * scale_r).min((avail - 3.0).max(14.0));
                if reach < 14.0 {
                    continue;
                }
                let apex = Point {
                    x: center.x + side_dir.x * (size_u / 2.0 + reach),
                    y: center.y + side_dir.y * (size_u / 2.0 + reach),
                };
                let spread = (half_sep * 1.65).max(14.0);
                let c1 = Point {
                    x: p_out.x + side_dir.x * (reach * 0.90) - flow.x * (half_sep * 0.45),
                    y: p_out.y + side_dir.y * (reach * 0.90) - flow.y * (half_sep * 0.45),
                };
                let c2 = Point {
                    x: apex.x - flow.x * spread,
                    y: apex.y - flow.y * spread,
                };
                let c3 = Point {
                    x: apex.x + flow.x * spread,
                    y: apex.y + flow.y * spread,
                };
                let c4 = Point {
                    x: p_in.x + side_dir.x * (reach * 0.90) + flow.x * (half_sep * 0.45),
                    y: p_in.y + side_dir.y * (reach * 0.90) + flow.y * (half_sep * 0.45),
                };
                let mut pts = spline::sample_cubic(p_out, c1, c2, apex, 12);
                let second = spline::sample_cubic(apex, c3, c4, p_in, 12);
                pts.extend_from_slice(&second[1..]);
                let s0 = side_of_stub(pts[0], pts[1]);
                let s1 = side_of_stub(*pts.last().unwrap(), pts[pts.len() - 2]);
                if in_canvas(&pts)
                    && !hits_other(&pts, node, node, 2.0)
                    && spline::max_turn_angle_deg(&pts) < 35.0
                    && port_clear(&used_ports, node, s0, pts[0])
                    && port_clear(&used_ports, node, s1, *pts.last().unwrap())
                {
                    used_ports.push((node, s0, pts[0]));
                    used_ports.push((node, s1, *pts.last().unwrap()));
                    self_loop_sides[node].push(side_sign);
                    loop_apexes[idx] = Some(apex);
                    bow_hints[idx] = side_sign;
                    final_paths[idx] = Some(pts);
                    break 'side_loop;
                }
            }
        }
    }

    // 2. 相邻平行与双向转换升级为对称 `()` 三次贝塞尔弧（如 草稿 <-> 审核中、Probe <-> Lease）。
    let mut pair_groups: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (idx, edge) in graph.edges.iter().enumerate() {
        if edge.from != edge.to {
            let key = (edge.from.min(edge.to), edge.from.max(edge.to));
            pair_groups.entry(key).or_default().push(idx);
        }
    }
    let flow_side = |lower: bool| -> (bool, bool) {
        match graph.direction {
            Direction::TopToBottom => (true, lower),
            Direction::BottomToTop => (true, !lower),
            Direction::LeftToRight => (false, lower),
            Direction::RightToLeft => (false, !lower),
        }
    };
    for ((u, v), members) in &pair_groups {
        if members.len() < 2 {
            continue;
        }
        let (ru, su) = obstacles[*u];
        let (rv, sv) = obstacles[*v];
        let (cu, cv) = (rect_center(ru), rect_center(rv));
        let (upper, lower, r_up, s_up, r_lo, s_lo) = if to_v(cu) <= to_v(cv) {
            (*u, *v, ru, su, rv, sv)
        } else {
            (*v, *u, rv, sv, ru, su)
        };
        let up_v_end =
            to_v(rect_center(r_up)) + if vertical { r_up.height } else { r_up.width } / 2.0;
        let lo_v_start =
            to_v(rect_center(r_lo)) - if vertical { r_lo.height } else { r_lo.width } / 2.0;
        let gap_v = lo_v_start - up_v_end;
        if gap_v < 18.0 {
            continue;
        }
        // 检查两卡片间无横亘障碍卡。
        let band_u0 = to_u(rect_center(r_up)).min(to_u(rect_center(r_lo))) - 40.0;
        let band_u1 = to_u(rect_center(r_up)).max(to_u(rect_center(r_lo))) + 40.0;
        let blocked_between = all_rects.iter().enumerate().any(|(k, &r)| {
            if k == upper || k == lower {
                return false;
            }
            let c = rect_center(r);
            let hv = if vertical { r.height } else { r.width } / 2.0;
            let hu = if vertical { r.width } else { r.height } / 2.0;
            let rv0 = to_v(c) - hv;
            let rv1 = to_v(c) + hv;
            let ru0 = to_u(c) - hu;
            let ru1 = to_u(c) + hu;
            rv1 > up_v_end + 1.0 && rv0 < lo_v_start - 1.0 && ru1 > band_u0 && ru0 < band_u1
        });
        if blocked_between {
            continue;
        }
        let m = members.len();
        let span_up = safe_port_half_span(s_up, r_up, vertical);
        let span_lo = safe_port_half_span(s_lo, r_lo, vertical);
        let min_span = span_up.min(span_lo);
        if min_span * 2.0 < (m - 1) as f64 * PORT_GAP {
            continue;
        }
        // 确保无其它相邻直连转换占用这两个对向面（跨层长回边由步骤 3 走外侧大弧，不抢占此处）。
        let up_face = flow_side(true);
        let lo_face = flow_side(false);
        let is_skip_edge = |e: &Edge| -> bool {
            if e.from == e.to {
                return false;
            }
            let rf = obstacles[e.from].0;
            let rt = obstacles[e.to].0;
            let cf = rect_center(rf);
            let ct = rect_center(rt);
            let hu_f = if vertical { rf.width } else { rf.height } / 2.0;
            let hu_t = if vertical { rt.width } else { rt.height } / 2.0;
            if (to_u(cf) - to_u(ct)).abs() > (hu_f + hu_t) * 0.75 + 24.0 {
                return false;
            }
            let u_lo = (to_u(cf) - hu_f).min(to_u(ct) - hu_t) - 6.0;
            let u_hi = (to_u(cf) + hu_f).max(to_u(ct) + hu_t) + 6.0;
            let (vl, vh) = (to_v(cf).min(to_v(ct)), to_v(cf).max(to_v(ct)));
            all_rects.iter().enumerate().any(|(k, &r)| {
                k != e.from && k != e.to && {
                    let c = rect_center(r);
                    let hu = if vertical { r.width } else { r.height } / 2.0;
                    let cv = to_v(c);
                    let cu = to_u(c);
                    cv > vl + 4.0 && cv < vh - 4.0 && cu + hu > u_lo && cu - hu < u_hi
                }
            })
        };
        let other_uses_face = graph.edges.iter().enumerate().any(|(j, e)| {
            if members.contains(&j) || is_skip_edge(e) {
                return false;
            }
            let Some(bp) = base.paths.get(j).filter(|p| p.len() >= 2) else {
                return false;
            };
            let s0 = side_of_stub(bp[0], bp[1]);
            let s1 = side_of_stub(*bp.last().unwrap(), bp[bp.len() - 2]);
            (e.from == upper && s0 == up_face)
                || (e.to == upper && s1 == up_face)
                || (e.from == lower && s0 == lo_face)
                || (e.to == lower && s1 == lo_face)
        });
        if other_uses_face {
            continue;
        }

        let mut sorted = members.clone();
        sorted.sort_by_key(|&e| (graph.edges[e].from != upper, e));
        let max_lw = sorted
            .iter()
            .filter_map(|&e| label_sizes[e].map(|(w, _)| w))
            .fold(0.0_f64, f64::max);
        let port_step = (2.0 * min_span / (m - 1) as f64).clamp(PORT_GAP, 18.0);
        let u_up_c = to_u(rect_center(r_up));
        let u_lo_c = to_u(rect_center(r_lo));
        let avail_u = if vertical { width } else { height };
        let desired_bow = if vertical {
            (max_lw * 0.38 + 20.0).clamp(24.0, (avail_u * 0.22).clamp(18.0, 48.0))
        } else {
            34.0
        };

        let mut built: Vec<(usize, Vec<Point>, f64)> = Vec::with_capacity(m);
        let mut all_ok = true;
        for (k, &e) in sorted.iter().enumerate() {
            let slot = k as f64 - (m - 1) as f64 / 2.0;
            let p_up =
                crate::shape::port(s_up, r_up, up_face.0, u_up_c + slot * port_step, up_face.1);
            let p_lo =
                crate::shape::port(s_lo, r_lo, lo_face.0, u_lo_c + slot * port_step, lo_face.1);
            let dv = to_v(p_lo) - to_v(p_up);
            let dv_ctrl = dv * 0.36;
            let max_ctrl_bow = dv_ctrl * 0.80;
            let mut chosen = None;
            for &scale_b in &[1.0, 0.72, 0.45, 0.20] {
                let ctrl_bow =
                    (slot * desired_bow * (4.0 / 3.0) * scale_b).clamp(-max_ctrl_bow, max_ctrl_bow);
                let p1 = Point {
                    x: p_up.x + flow.x * dv_ctrl + cross.x * ctrl_bow,
                    y: p_up.y + flow.y * dv_ctrl + cross.y * ctrl_bow,
                };
                let p2 = Point {
                    x: p_lo.x - flow.x * dv_ctrl + cross.x * ctrl_bow,
                    y: p_lo.y - flow.y * dv_ctrl + cross.y * ctrl_bow,
                };
                let mut pts = spline::sample_cubic(p_up, p1, p2, p_lo, 22);
                if graph.edges[e].from == lower {
                    pts.reverse();
                }
                if in_canvas(&pts)
                    && !hits_other(&pts, upper, lower, 1.5)
                    && spline::max_turn_angle_deg(&pts) < 28.0
                {
                    chosen = Some(pts);
                    break;
                }
            }
            if let Some(pts) = chosen {
                built.push((e, pts, slot));
            } else {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            for (e, pts, slot) in built {
                let edge = &graph.edges[e];
                let s0 = side_of_stub(pts[0], pts[1]);
                let s1 = side_of_stub(*pts.last().unwrap(), pts[pts.len() - 2]);
                used_ports.push((edge.from, s0, pts[0]));
                used_ports.push((edge.to, s1, *pts.last().unwrap()));
                bow_hints[e] = slot;
                final_paths[e] = Some(pts);
            }
        }
    }

    // 3. 跨层长转换 / 绕行回边（如 已发布 -> 草稿）升级为整条舒展外拱单三次贝塞尔大弧。
    for (idx, edge) in graph.edges.iter().enumerate() {
        if final_paths[idx].is_some() || edge.from == edge.to {
            continue;
        }
        let (r_from, s_from) = obstacles[edge.from];
        let (r_to, s_to) = obstacles[edge.to];
        let c_from = rect_center(r_from);
        let c_to = rect_center(r_to);
        let hu_from = if vertical {
            r_from.width
        } else {
            r_from.height
        } / 2.0;
        let hu_to = if vertical { r_to.width } else { r_to.height } / 2.0;
        // 仅对同一主通道（横向中心对齐）上的跨层绕行边升级为单段外拱大弧；
        // 换行折回边（如 LR 多行换行）交由步骤 4 沿行间通道平滑。
        if (to_u(c_from) - to_u(c_to)).abs() > (hu_from + hu_to) * 0.75 + 24.0 {
            continue;
        }
        let u_band_lo = (to_u(c_from) - hu_from).min(to_u(c_to) - hu_to) - 6.0;
        let u_band_hi = (to_u(c_from) + hu_from).max(to_u(c_to) + hu_to) + 6.0;
        let v_from = to_v(c_from);
        let v_to = to_v(c_to);
        let (v_lo, v_hi) = (v_from.min(v_to), v_from.max(v_to));
        // 识别真正横亘在源与目标通道之间的中间状态卡或便签。
        let mid_cards: Vec<usize> = all_rects
            .iter()
            .enumerate()
            .filter(|&(k, &r)| {
                if k == edge.from || k == edge.to {
                    return false;
                }
                let c = rect_center(r);
                let hu = if vertical { r.width } else { r.height } / 2.0;
                let cv = to_v(c);
                let cu = to_u(c);
                cv > v_lo + 4.0 && cv < v_hi - 4.0 && cu + hu > u_band_lo && cu - hu < u_band_hi
            })
            .map(|(k, _)| k)
            .collect();
        if mid_cards.is_empty() {
            continue;
        }
        let pos_loops: usize = mid_cards
            .iter()
            .map(|&k| self_loop_sides[k].iter().filter(|&&s| s > 0.0).count())
            .sum();
        let neg_loops: usize = mid_cards
            .iter()
            .map(|&k| self_loop_sides[k].iter().filter(|&&s| s < 0.0).count())
            .sum();
        let u_limit = if vertical { width } else { height };
        let mut obs_u_min = f64::INFINITY;
        let mut obs_u_max = f64::NEG_INFINITY;
        for &k in &mid_cards {
            let r = all_rects[k];
            let cu = to_u(rect_center(r));
            let hu = if vertical { r.width } else { r.height } / 2.0;
            obs_u_min = obs_u_min.min(cu - hu);
            obs_u_max = obs_u_max.max(cu + hu);
        }
        for path in final_paths.iter().flatten() {
            for &p in path {
                let pv = to_v(p);
                if pv >= v_lo - 4.0 && pv <= v_hi + 4.0 {
                    let pu = to_u(p);
                    obs_u_min = obs_u_min.min(pu);
                    obs_u_max = obs_u_max.max(pu);
                }
            }
        }
        let prefer_neg = if neg_loops != pos_loops {
            neg_loops < pos_loops
        } else {
            obs_u_min >= (u_limit - obs_u_max)
        };
        let side_order = if prefer_neg { [-1.0, 1.0] } else { [1.0, -1.0] };

        'outer_arch: for side_sign in side_order {
            let side_pos = side_sign > 0.0;
            let p_from = crate::shape::port(
                s_from,
                r_from,
                !vertical,
                if vertical {
                    r_from.y + r_from.height / 2.0
                } else {
                    r_from.x + r_from.width / 2.0
                },
                side_pos,
            );
            let p_to = crate::shape::port(
                s_to,
                r_to,
                !vertical,
                if vertical {
                    r_to.y + r_to.height / 2.0
                } else {
                    r_to.x + r_to.width / 2.0
                },
                side_pos,
            );
            let lat_side = (!vertical, side_pos);
            if !port_clear(&used_ports, edge.from, lat_side, p_from)
                || !port_clear(&used_ports, edge.to, lat_side, p_to)
            {
                continue;
            }
            let u_from = to_u(p_from);
            let u_to = to_u(p_to);
            let dv_dir = v_to - v_from;
            let outer_edge = if side_pos { obs_u_max } else { obs_u_min };
            // 若同侧跨区间内存在已建的带标签平行弧，为该弧外侧标签预留净空，避免外弧横穿标签。
            let inner_label_w = final_paths
                .iter()
                .enumerate()
                .filter(|(j, opt)| {
                    opt.is_some()
                        && bow_hints[*j] * side_sign > 0.0
                        && opt.as_ref().unwrap().iter().any(|&p| {
                            let pv = to_v(p);
                            pv >= v_lo - 4.0 && pv <= v_hi + 4.0
                        })
                })
                .filter_map(|(j, _)| {
                    label_sizes[j].map(|(lw, _)| lw + theme::EDGE_LABEL_PAD_X * 2.0)
                })
                .fold(0.0_f64, f64::max);
            let own_half_w =
                label_sizes[idx].map_or(0.0, |(lw, _)| (lw + theme::EDGE_LABEL_PAD_X * 2.0) * 0.5);
            let clear_label_extra = if inner_label_w > 0.0 {
                inner_label_w + 18.0
            } else {
                (own_half_w + 18.0).clamp(24.0, 56.0)
            };
            let max_room = if side_pos {
                (u_limit - 4.0 - outer_edge).max(0.0)
            } else {
                (outer_edge - 4.0).max(0.0)
            };
            let min_safe_extra = if own_half_w > 0.0 && max_room > own_half_w + 16.0 {
                (max_room - own_half_w - 6.0).min(clear_label_extra)
            } else {
                clear_label_extra.min((max_room - 2.0).max(8.0))
            };
            for &extra in &[min_safe_extra, clear_label_extra, 28.0, 16.0, 10.0, 6.0] {
                let raw_peak = outer_edge + side_sign * extra;
                let peak_u = raw_peak.clamp(3.0, (u_limit - 3.0).max(3.0));
                if (peak_u - outer_edge) * side_sign < 5.0 {
                    continue;
                }
                let u_c = (peak_u - 0.125 * (u_from + u_to)) / 0.75;
                let from_uv = |uu: f64, vv: f64| Point {
                    x: cross.x * uu + flow.x * vv,
                    y: cross.y * uu + flow.y * vv,
                };
                let p1 = from_uv(u_c, v_from + 0.08 * dv_dir);
                let p2 = from_uv(u_c, v_to - 0.08 * dv_dir);
                let pts = spline::sample_cubic(p_from, p1, p2, p_to, 28);
                let s0 = side_of_stub(pts[0], pts[1]);
                let s1 = side_of_stub(*pts.last().unwrap(), pts[pts.len() - 2]);
                let zero_crossings = final_paths
                    .iter()
                    .flatten()
                    .all(|other| count_pair_crossings(&pts, other) == 0);
                if in_canvas(&pts)
                    && !hits_other(&pts, edge.from, edge.to, 2.0)
                    && spline::max_turn_angle_deg(&pts) < 25.0
                    && s0 == lat_side
                    && s1 == lat_side
                    && zero_crossings
                {
                    used_ports.push((edge.from, s0, pts[0]));
                    used_ports.push((edge.to, s1, *pts.last().unwrap()));
                    bow_hints[idx] = side_sign;
                    final_paths[idx] = Some(pts);
                    break 'outer_arch;
                }
            }
        }
    }

    // 4. 其余转换：2 点对齐直连保持利落直线，斜向与绕行路径经共享避障平滑样条拟合。
    let mut resolved: Vec<Vec<Point>> = Vec::with_capacity(edge_count);
    for (idx, opt) in final_paths.iter().enumerate() {
        resolved.push(opt.clone().unwrap_or_else(|| base.paths[idx].clone()));
    }
    for (idx, edge) in graph.edges.iter().enumerate() {
        if final_paths[idx].is_some() || resolved[idx].len() <= 2 {
            continue;
        }
        let non_ep: Vec<Rect> = all_rects
            .iter()
            .enumerate()
            .filter(|&(n, _)| n != edge.from && n != edge.to)
            .map(|(_, &r)| r)
            .collect();
        let avoid_paths: Vec<Vec<Point>> = resolved
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != idx)
            .map(|(_, p)| p.clone())
            .collect();
        resolved[idx] = corridor::smooth_corridor_spline(
            &resolved[idx],
            &corridor::CorridorSmoothOptions {
                obstacles: &non_ep,
                canvas: size,
                min_y: None,
                avoid_paths: &avoid_paths,
                avoid_labels: &[],
                clearance: 2.0,
            },
        );
    }

    // 5. 统一轻盈无边框光晕标签排布（硬保 12 px 端点符号净空、零压卡、零碰撞、归属清晰）。
    let start_markers = vec![false; edge_count];
    let end_markers = vec![true; edge_count];
    let labels = corridor::place_general_spline_labels(&corridor::GeneralLabelInput {
        paths: &resolved,
        external_paths: &[],
        label_sizes,
        pads: &crate::graph_router::label::FLOWCHART_PADS,
        obstacles: &all_rects,
        cards: &all_rects,
        existing_labels: &[],
        start_markers: &start_markers,
        end_markers: &end_markers,
        symbol_clearance: 12.5,
        bow_hints: &bow_hints,
        loop_apexes: &loop_apexes,
        cross,
        bounds: Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
    });

    Ok(Routes {
        paths: resolved,
        labels,
    })
}

fn axes(direction: Direction) -> (bool, bool) {
    match direction {
        Direction::TopToBottom => (true, false),
        Direction::BottomToTop => (true, true),
        Direction::LeftToRight => (false, false),
        Direction::RightToLeft => (false, true),
    }
}

fn route_node(id: &str, source_range: Range<usize>) -> GraphNode {
    GraphNode {
        id: id.to_owned(),
        label: String::new(),
        id_range: source_range.clone(),
        label_range: source_range.clone(),
        source_range,
        shape: Shape::Rectangle,
        class: None,
        kind: Default::default(),
        owner: None,
        preferred_size: None,
    }
}

fn routing_graph(region: &StateRegion) -> Result<Graph, LayoutError> {
    let nodes: Vec<_> = region
        .nodes
        .iter()
        .map(|node| route_node(&node.id, node.source_range.clone()))
        .collect();
    let edges = region
        .transitions
        .iter()
        .enumerate()
        .map(|(id, edge)| {
            if edge.from >= nodes.len() || edge.to >= nodes.len() {
                return Err(LayoutError("Invalid state transition endpoint".into()));
            }
            Ok(Edge {
                id,
                from: edge.from,
                to: edge.to,
                source_range: edge.source_range.clone(),
                connector_range: edge.source_range.clone(),
                label: edge.label.clone(),
                label_range: edge.label_range.clone(),
                connector: Connector {
                    end: Marker::Arrow,
                    ..Connector::default()
                },
                visible: true,
                container: None,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Graph {
        direction: region.direction,
        nodes,
        edges,
        ..Graph::default()
    })
}

type Rows = Vec<Vec<Vec<usize>>>;

fn column_width(column: &[usize], cells: &[node::Cell]) -> f64 {
    column
        .iter()
        .map(|&i| cells[i].layer.width)
        .fold(0.0, f64::max)
}

fn pack(
    columns: impl IntoIterator<Item = Vec<usize>>,
    cells: &[node::Cell],
    limit: f64,
    gap: f64,
) -> Rows {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut width = 0.0;
    for column in columns {
        let next = column_width(&column, cells);
        if !row.is_empty() && width + gap + next > limit {
            rows.push(std::mem::take(&mut row));
            width = 0.0;
        }
        width += if row.is_empty() { next } else { gap + next };
        row.push(column);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn row_widths(rows: &Rows, cells: &[node::Cell], gap: f64) -> Vec<f64> {
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|column| column_width(column, cells))
                .sum::<f64>()
                + gap * row.len().saturating_sub(1) as f64
        })
        .collect()
}

fn place_cells(
    rows: &Rows,
    cells: &[node::Cell],
    gap_x: f64,
    row_gaps: &[f64],
    end_pad: f64,
    (vertical, reverse): (bool, bool),
    available: f64,
) -> (Layer, Vec<Point>) {
    let row_widths = row_widths(rows, cells, gap_x);
    // 子区域已含复合状态内边距，边栏只使用排完实际行后剩下的空间。
    let content = row_widths.iter().copied().fold(0.0, f64::max);
    let width = (content + 2.0 * SIDE).min(available).max(content);
    let column_height = |column: &[usize]| {
        column.iter().map(|&i| cells[i].layer.height).sum::<f64>()
            + CELL_GAP * column.len().saturating_sub(1) as f64
    };
    let mut positions = vec![Point::default(); cells.len()];
    let mut top = end_pad;
    for (row_idx, (row, row_width)) in rows.iter().zip(row_widths).enumerate() {
        let row_height = row.iter().map(|col| column_height(col)).fold(0.0, f64::max);
        let mut x = (width - row_width) / 2.0;
        for column in row {
            let w = column_width(column, cells);
            let mut y = top + (row_height - column_height(column)) / 2.0;
            for &i in column {
                let cell = &cells[i].layer;
                let left = x + (w - cell.width) / 2.0;
                positions[i] = Point {
                    x: if !vertical && reverse {
                        width - left - cell.width
                    } else {
                        left
                    },
                    y,
                };
                y += cell.height + CELL_GAP;
            }
            x += w + gap_x;
        }
        top += row_height;
        if let Some(&gap_y) = row_gaps.get(row_idx) {
            top += gap_y;
        }
    }
    let height = top + end_pad;
    if vertical && reverse {
        for (point, cell) in positions.iter_mut().zip(cells) {
            point.y = height - point.y - cell.layer.height;
        }
    }
    (
        Layer {
            width,
            height,
            ..Layer::default()
        },
        positions,
    )
}

fn offset_rect(mut rect: Rect, offset: Point) -> Rect {
    rect.x += offset.x;
    rect.y += offset.y;
    rect
}

fn path_hit_rect(points: &[Point]) -> Rect {
    points
        .windows(2)
        .max_by(|a, b| {
            let length = |p: &[Point]| (p[0].x - p[1].x).abs() + (p[0].y - p[1].y).abs();
            length(a).total_cmp(&length(b))
        })
        .map_or(Rect::default(), |p| Rect {
            x: (p[0].x + p[1].x) / 2.0 - 7.0,
            y: (p[0].y + p[1].y) / 2.0 - 7.0,
            width: 14.0,
            height: 14.0,
        })
}

pub fn layout_state(
    diagram: &StateDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.root.nodes.is_empty() {
        return Err(LayoutError("State diagram has no states".into()));
    }
    let theme = DiagramTheme::new(options.theme);
    let mut layout = Layout {
        diagram,
        fonts,
        theme,
        next_path: 0,
    };
    let title = layout.text(
        diagram.title.as_deref().unwrap_or(""),
        options.width - 2.0 * SIDE,
        16.5,
        600,
        theme.text,
    );
    let region = layout.prepare_region(&diagram.root, "", options.width)?;
    let title_top = if title.height > 0.0 { 18.0 } else { 0.0 };
    let height = title_top + title.height + region.height;
    let x = (options.width - region.width).max(0.0) / 2.0;
    let title_x = (options.width - text_width(&title)).max(0.0) / 2.0;
    let mut layer = Layer::default();
    theme.push_canvas(&mut layer.primitives, options.width, height);
    let horizontal_overflow =
        region.width > options.width + 0.001 || text_width(&title) > options.width;
    let region_top = title_top + title.height;
    layer.text(title, title_x, title_top);
    layer.append(region, x, region_top);
    let min_font_px = layer
        .primitives
        .iter()
        .filter_map(|p| match p {
            Primitive::Text(span) => Some(span.font_size),
            _ => None,
        })
        .reduce(f64::min)
        .unwrap_or(TEXT_SIZE);
    Ok(Scene {
        width: options.width,
        height,
        primitives: layer.primitives,
        hit_regions: layer.hits,
        metrics: Metrics {
            columns: 1,
            diagram_height: height,
            min_font_px,
            horizontal_overflow,
            node_overlaps: layer.overlaps,
            fonts: layout.fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "state".into(),
        },
    })
}
