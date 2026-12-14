//! Mermaid `sankey-beta`（桑基流向图）响应式布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    bounding_rect, count_overlaps, fit_text, format_number, primitives_overflow_x,
    push_centered_multiline, push_runs, text_box_overlaps, wrap_multiline,
};
use crate::sankey::SankeyDiagram;
use crate::text::Style;
use crate::theme::DiagramTheme;
use crate::{
    Color, FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect,
    Scene, Shape,
};
use std::collections::VecDeque;
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const LABEL_SIZE: f64 = 12.4;
const VALUE_SIZE: f64 = 10.6;
const BEZIER_STEPS: usize = 24;

#[derive(Clone, Copy)]
struct NodeBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    layer: usize,
    flow: f64,
    color: Color,
}

pub fn layout_sankey(
    diagram: &SankeyDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.nodes.is_empty() || diagram.links.is_empty() {
        return Err(LayoutError("Sankey diagram has no links".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 12.0 } else { SIDE };
    let inner_w = (width - 2.0 * side).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_text_boxes: Vec<Rect> = Vec::new();
    let mut min_font_px = f64::INFINITY;
    let mut y = side;

    // 1. 顶部居中标题
    if let Some(title) = &diagram.title {
        let layout = wrap_multiline(
            title,
            Style {
                size: TITLE_SIZE,
                weight: 600,
                color: theme.text,
            },
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = layout.height;
        push_centered_multiline(&mut primitives, layout.primitives, side, y, inner_w);
        placed_text_boxes.push(Rect {
            x: side,
            y,
            width: inner_w,
            height: h,
        });
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 18.0;
    }

    let n = diagram.nodes.len();
    let mut in_flow = vec![0.0_f64; n];
    let mut out_flow = vec![0.0_f64; n];
    let mut out_links: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_links: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (li, link) in diagram.links.iter().enumerate() {
        out_flow[link.source] += link.value;
        in_flow[link.target] += link.value;
        out_links[link.source].push(li);
        in_links[link.target].push(li);
    }
    let node_flow: Vec<f64> = (0..n)
        .map(|i| in_flow[i].max(out_flow[i]).max(1e-12))
        .collect();

    // 2. 迭代拓扑分层（最长路径层级，纯汇点右对齐至末列）
    let layers = compute_layers(n, &diagram.links, &out_links);
    let num_cols = layers.iter().copied().max().unwrap_or(0) + 1;
    let mut cols: Vec<Vec<usize>> = vec![Vec::new(); num_cols];
    for (ni, &layer) in layers.iter().enumerate() {
        cols[layer].push(ni);
    }

    // 3. 计算列宽、节点竖条宽与垂直比例
    let bar_w = if num_cols <= 1 {
        14.0
    } else {
        let max_bar = (inner_w / (num_cols as f64 * 2.5)).max(4.0);
        if width < 260.0 {
            8.0_f64.min(max_bar)
        } else if width < 480.0 {
            11.0_f64.min(max_bar)
        } else {
            14.0_f64.min(max_bar)
        }
    };

    let max_col_nodes = cols.iter().map(Vec::len).max().unwrap_or(1);
    let node_gap = if max_col_nodes > 10 {
        8.0
    } else if width < 360.0 {
        10.0
    } else {
        16.0
    };
    let min_node_h = if width < 300.0 { 6.0 } else { 12.0 };
    let target_plot_h = (max_col_nodes as f64 * 64.0).clamp(220.0, 380.0);

    let mut ky = f64::INFINITY;
    for col in &cols {
        if col.is_empty() {
            continue;
        }
        let col_flow: f64 = col.iter().map(|&ni| node_flow[ni]).sum();
        let avail = (target_plot_h - col.len().saturating_sub(1) as f64 * node_gap).max(24.0);
        if col_flow > 0.0 {
            ky = ky.min(avail / col_flow);
        }
    }
    if !ky.is_finite() || ky <= 0.0 {
        ky = 1.0;
    }

    let node_h: Vec<f64> = (0..n)
        .map(|i| (node_flow[i] * ky).max(min_node_h))
        .collect();

    let col_total_h = |col: &[usize]| -> f64 {
        col.iter().map(|&ni| node_h[ni]).sum::<f64>()
            + col.len().saturating_sub(1) as f64 * node_gap
    };
    let plot_h = cols
        .iter()
        .map(|c| col_total_h(c))
        .fold(target_plot_h, f64::max);

    // 4. 初始纵排 + 重心法往返松弛（4 轮）以减少流带交叉
    let plot_top = y;
    let mut node_y = vec![plot_top; n];
    pack_columns(&cols, &node_h, plot_top, plot_h, node_gap, &mut node_y);

    for _ in 0..4 {
        // 前向扫：按入边来源 Y 加权重心排序
        for col in cols.iter_mut().skip(1) {
            col.sort_by(|&a, &b| {
                let ya = weighted_neighbor_y(a, &in_links[a], true, diagram, &node_y, &node_h);
                let yb = weighted_neighbor_y(b, &in_links[b], true, diagram, &node_y, &node_h);
                ya.total_cmp(&yb).then_with(|| a.cmp(&b))
            });
            pack_single_column(col, &node_h, plot_top, plot_h, node_gap, &mut node_y);
        }
        // 后向扫：按出边目标 Y 加权重心排序
        for col in cols.iter_mut().rev().skip(1) {
            col.sort_by(|&a, &b| {
                let ya = weighted_neighbor_y(a, &out_links[a], false, diagram, &node_y, &node_h);
                let yb = weighted_neighbor_y(b, &out_links[b], false, diagram, &node_y, &node_h);
                ya.total_cmp(&yb).then_with(|| a.cmp(&b))
            });
            pack_single_column(col, &node_h, plot_top, plot_h, node_gap, &mut node_y);
        }
    }

    // 5. 计算每列横坐标与协调配色
    let col_x: Vec<f64> = (0..num_cols)
        .map(|c| {
            if num_cols <= 1 {
                side
            } else {
                side + c as f64 * (inner_w - bar_w) / (num_cols - 1) as f64
            }
        })
        .collect();

    let mut boxes = vec![
        NodeBox {
            x: side,
            y: plot_top,
            width: bar_w,
            height: min_node_h,
            layer: 0,
            flow: 1.0,
            color: theme.chart_series_color(0),
        };
        n
    ];
    let mut color_cursor = 0usize;
    for (c, col) in cols.iter().enumerate() {
        for &ni in col {
            boxes[ni] = NodeBox {
                x: col_x[c],
                y: node_y[ni],
                width: bar_w,
                height: node_h[ni],
                layer: c,
                flow: node_flow[ni],
                color: theme.chart_series_color(color_cursor),
            };
            color_cursor += 1;
        }
    }

    // 6. 端口按对端 Y 排序并生成高精度三次贝塞尔顺滑流带
    let mut src_ports: Vec<(f64, f64)> = vec![(0.0, 0.0); diagram.links.len()];
    let mut dst_ports: Vec<(f64, f64)> = vec![(0.0, 0.0); diagram.links.len()];

    for u in 0..n {
        let mut sorted = out_links[u].clone();
        sorted.sort_by(|&a, &b| {
            let ta = diagram.links[a].target;
            let tb = diagram.links[b].target;
            let ya = boxes[ta].y + boxes[ta].height * 0.5;
            let yb = boxes[tb].y + boxes[tb].height * 0.5;
            ya.total_cmp(&yb)
                .then_with(|| boxes[ta].layer.cmp(&boxes[tb].layer))
                .then_with(|| a.cmp(&b))
        });
        let total_out = out_flow[u].max(1e-12);
        let used_h = boxes[u].height * (total_out / boxes[u].flow).min(1.0);
        let mut cursor = boxes[u].y + (boxes[u].height - used_h) * 0.5;
        for li in sorted {
            let h = used_h * (diagram.links[li].value / total_out);
            src_ports[li] = (cursor, cursor + h);
            cursor += h;
        }
    }

    for v in 0..n {
        let mut sorted = in_links[v].clone();
        sorted.sort_by(|&a, &b| {
            let sa = diagram.links[a].source;
            let sb = diagram.links[b].source;
            let ya = boxes[sa].y + boxes[sa].height * 0.5;
            let yb = boxes[sb].y + boxes[sb].height * 0.5;
            ya.total_cmp(&yb)
                .then_with(|| boxes[sa].layer.cmp(&boxes[sb].layer))
                .then_with(|| a.cmp(&b))
        });
        let total_in = in_flow[v].max(1e-12);
        let used_h = boxes[v].height * (total_in / boxes[v].flow).min(1.0);
        let mut cursor = boxes[v].y + (boxes[v].height - used_h) * 0.5;
        for li in sorted {
            let h = used_h * (diagram.links[li].value / total_in);
            dst_ports[li] = (cursor, cursor + h);
            cursor += h;
        }
    }

    let ribbon_alpha = if theme.dark { 0.34 } else { 0.28 };
    for (li, link) in diagram.links.iter().enumerate() {
        let src = boxes[link.source];
        let dst = boxes[link.target];
        let x0 = src.x + src.width;
        let x1 = dst.x;
        let (sy0, sy1) = src_ports[li];
        let (ty0, ty1) = dst_ports[li];
        let outline = sankey_ribbon_outline(x0, sy0, sy1, x1, ty0, ty1);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&outline),
            shape: Shape::Subroutine,
            outline,
            details: Vec::new(),
            fill: src.color.with_alpha(ribbon_alpha),
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
    }

    // 7. 绘制圆角节点竖条与 HitRegion
    let bar_radius = 4.0_f64.min(bar_w / 2.0);
    for (ni, b) in boxes.iter().enumerate() {
        let rect = Rect {
            x: b.x,
            y: b.y,
            width: b.width,
            height: b.height,
        };
        let r = bar_radius.min(rect.height / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect,
            radius: r,
            color: b.color,
        });
        hit_regions.push(HitRegion {
            label: diagram.nodes[ni].name.clone(),
            prefix: Some(format_number(b.flow)),
            node_id: format!("node-{ni}"),
            rect,
            can_collapse: false,
            collapsed: false,
            source_range: diagram.nodes[ni].source_range.clone(),
            link_target: None,
            link_heading: None,
        });
    }

    // 8. 节点标签：按列间隙自适应计算文字预算，带柔和托底，严格零出界、零叠字
    let gap_w = if num_cols > 1 {
        ((inner_w - bar_w) / (num_cols - 1) as f64 - bar_w).max(0.0)
    } else {
        (inner_w - bar_w).max(0.0)
    };
    let label_pad = 7.0;

    for (c, col) in cols.iter().enumerate() {
        // 最左列向右贴靠，最右列向左贴靠，中间列向右贴靠（保证全部标签位于 [side..width-side] 内）
        let place_right = c + 1 < num_cols;
        // 若同一列间隙被左右两列共同使用，平分间隙宽度；否则独占间隙
        let shared_gap = if place_right {
            c + 1 == num_cols - 1
        } else {
            num_cols >= 2
        };
        let max_label_w = if shared_gap {
            ((gap_w - label_pad * 2.0 - 8.0) * 0.5).max(0.0)
        } else {
            (gap_w - label_pad * 2.0 - 4.0).max(0.0)
        };
        if max_label_w < 14.0 {
            continue;
        }

        for &ni in col {
            let b = boxes[ni];
            let name = &diagram.nodes[ni].name;
            let val_str = format_number(b.flow);
            let show_two_lines = b.height >= 30.0 && max_label_w >= 36.0;

            let name_m = fit_text(name, LABEL_SIZE, 600, max_label_w - 8.0, fonts);
            if name_m.width <= 0.0 {
                continue;
            }
            let val_m = if show_two_lines {
                let m = fit_text(&val_str, VALUE_SIZE, 500, max_label_w - 8.0, fonts);
                (m.width > 0.0).then_some(m)
            } else {
                None
            };

            let content_w = val_m
                .as_ref()
                .map_or(name_m.width, |vm| name_m.width.max(vm.width));
            let pill_pad_x = 4.0;
            let pill_pad_y = 2.5;
            let content_h = if val_m.is_some() { 29.0 } else { 16.0 };
            let pill_w = (content_w + pill_pad_x * 2.0).min(max_label_w);
            let pill_h = content_h + pill_pad_y * 2.0;

            let pill_x = if place_right {
                (b.x + b.width + label_pad).min(width - side - pill_w)
            } else {
                (b.x - label_pad - pill_w).max(side)
            };
            let ideal_y = (b.y + (b.height - pill_h) * 0.5)
                .clamp(plot_top, (plot_top + plot_h - pill_h).max(plot_top));

            let mut candidate = Rect {
                x: pill_x,
                y: ideal_y,
                width: pill_w,
                height: pill_h,
            };
            if text_box_overlaps(&placed_text_boxes, candidate, 1.0) {
                // 若两行托底发生垂直重叠，降级为单行重试
                let single_h = 16.0 + pill_pad_y * 2.0;
                let single_w = (name_m.width + pill_pad_x * 2.0).min(max_label_w);
                let sx = if place_right {
                    (b.x + b.width + label_pad).min(width - side - single_w)
                } else {
                    (b.x - label_pad - single_w).max(side)
                };
                let sy = (b.y + (b.height - single_h) * 0.5)
                    .clamp(plot_top, (plot_top + plot_h - single_h).max(plot_top));
                let single_cand = Rect {
                    x: sx,
                    y: sy,
                    width: single_w,
                    height: single_h,
                };
                if !text_box_overlaps(&placed_text_boxes, single_cand, 1.0) {
                    emit_node_label(
                        &mut primitives,
                        single_cand,
                        name_m,
                        None,
                        place_right,
                        pill_pad_x,
                        theme,
                    );
                    placed_text_boxes.push(single_cand);
                    min_font_px = min_font_px.min(LABEL_SIZE);
                }
                continue;
            }

            candidate.x = candidate
                .x
                .clamp(side, (width - side - candidate.width).max(side));
            let has_val = val_m.is_some();
            emit_node_label(
                &mut primitives,
                candidate,
                name_m,
                val_m,
                place_right,
                pill_pad_x,
                theme,
            );
            placed_text_boxes.push(candidate);
            min_font_px = min_font_px.min(LABEL_SIZE);
            if has_val {
                min_font_px = min_font_px.min(VALUE_SIZE);
            }
        }
    }

    let height = plot_top + plot_h + side;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);
    let branch_hues: Vec<f64> = (0..n.min(6))
        .map(|i| crate::theme::ACCENT_HUES[i % crate::theme::ACCENT_HUES.len()])
        .collect();

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: num_cols,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues,
            diagram_kind: "sankey".into(),
        },
    })
}

fn emit_node_label(
    primitives: &mut Vec<Primitive>,
    pill: Rect,
    name_m: crate::Measurement,
    val_m: Option<crate::Measurement>,
    left_aligned: bool,
    pad_x: f64,
    theme: DiagramTheme,
) {
    let r = 4.0_f64.min(pill.width / 2.0).min(pill.height / 2.0);
    primitives.push(Primitive::RoundedRect {
        rect: pill,
        radius: r,
        color: theme
            .canvas_bg
            .with_alpha(if theme.dark { 0.80 } else { 0.84 }),
    });

    let name_x = if left_aligned {
        pill.x + pad_x
    } else {
        (pill.x + pill.width - pad_x - name_m.width).max(pill.x)
    };

    if let Some(vm) = val_m {
        let name_baseline = pill.y + 2.5 + name_m.ascent;
        push_runs(
            primitives,
            name_m.runs,
            name_x,
            name_baseline,
            LABEL_SIZE,
            600,
            theme.text,
        );
        let val_x = if left_aligned {
            pill.x + pad_x
        } else {
            (pill.x + pill.width - pad_x - vm.width).max(pill.x)
        };
        let val_baseline = pill.y + 18.0 + vm.ascent;
        push_runs(
            primitives,
            vm.runs,
            val_x,
            val_baseline,
            VALUE_SIZE,
            500,
            theme.text_muted,
        );
    } else {
        let baseline = pill.y + pill.height / 2.0 + (name_m.ascent - name_m.descent) / 2.0;
        push_runs(
            primitives,
            name_m.runs,
            name_x,
            baseline,
            LABEL_SIZE,
            600,
            theme.text,
        );
    }
}

fn compute_layers(n: usize, links: &[crate::SankeyLink], out_links: &[Vec<usize>]) -> Vec<usize> {
    let mut in_deg = vec![0usize; n];
    for link in links {
        in_deg[link.target] += 1;
    }
    let mut queue: VecDeque<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    let mut layer = vec![0usize; n];
    while let Some(u) = queue.pop_front() {
        for &li in &out_links[u] {
            let v = links[li].target;
            layer[v] = layer[v].max(layer[u] + 1);
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    let max_layer = layer.iter().copied().max().unwrap_or(0);
    // 将无出边的汇点对齐到最右列，形成平衡的桑基布局
    for i in 0..n {
        if out_links[i].is_empty() && max_layer > 0 {
            layer[i] = max_layer;
        }
    }
    layer
}

fn pack_columns(
    cols: &[Vec<usize>],
    node_h: &[f64],
    plot_top: f64,
    plot_h: f64,
    gap: f64,
    node_y: &mut [f64],
) {
    for col in cols {
        pack_single_column(col, node_h, plot_top, plot_h, gap, node_y);
    }
}

fn pack_single_column(
    col: &[usize],
    node_h: &[f64],
    plot_top: f64,
    plot_h: f64,
    gap: f64,
    node_y: &mut [f64],
) {
    if col.is_empty() {
        return;
    }
    let total_h: f64 =
        col.iter().map(|&ni| node_h[ni]).sum::<f64>() + col.len().saturating_sub(1) as f64 * gap;
    let mut cy = plot_top + ((plot_h - total_h) * 0.5).max(0.0);
    for &ni in col {
        node_y[ni] = cy;
        cy += node_h[ni] + gap;
    }
}

fn weighted_neighbor_y(
    node: usize,
    links: &[usize],
    incoming: bool,
    diagram: &SankeyDiagram,
    node_y: &[f64],
    node_h: &[f64],
) -> f64 {
    if links.is_empty() {
        return node_y[node] + node_h[node] * 0.5;
    }
    let mut sum_wy = 0.0;
    let mut sum_w = 0.0;
    for &li in links {
        let link = &diagram.links[li];
        let neighbor = if incoming { link.source } else { link.target };
        let center = node_y[neighbor] + node_h[neighbor] * 0.5;
        sum_wy += center * link.value;
        sum_w += link.value;
    }
    if sum_w > 0.0 {
        sum_wy / sum_w
    } else {
        node_y[node] + node_h[node] * 0.5
    }
}

/// 生成高精度三次贝塞尔采样的变宽桑基流带闭合多边形。
fn sankey_ribbon_outline(x0: f64, sy0: f64, sy1: f64, x1: f64, ty0: f64, ty1: f64) -> Vec<Point> {
    let mx = (x0 + x1) * 0.5;
    let mut pts = Vec::with_capacity((BEZIER_STEPS + 1) * 2);
    for i in 0..=BEZIER_STEPS {
        let t = i as f64 / BEZIER_STEPS as f64;
        pts.push(cubic_bezier(
            Point { x: x0, y: sy0 },
            Point { x: mx, y: sy0 },
            Point { x: mx, y: ty0 },
            Point { x: x1, y: ty0 },
            t,
        ));
    }
    for i in (0..=BEZIER_STEPS).rev() {
        let t = i as f64 / BEZIER_STEPS as f64;
        pts.push(cubic_bezier(
            Point { x: x0, y: sy1 },
            Point { x: mx, y: sy1 },
            Point { x: mx, y: ty1 },
            Point { x: x1, y: ty1 },
            t,
        ));
    }
    pts
}

fn cubic_bezier(p0: Point, p1: Point, p2: Point, p3: Point, t: f64) -> Point {
    let u = 1.0 - t;
    let tt = t * t;
    let uu = u * u;
    let uuu = uu * u;
    let ttt = tt * t;
    Point {
        x: uuu * p0.x + 3.0 * uu * t * p1.x + 3.0 * u * tt * p2.x + ttt * p3.x,
        y: uuu * p0.y + 3.0 * uu * t * p1.y + 3.0 * u * tt * p2.y + ttt * p3.y,
    }
}
