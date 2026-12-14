//! Mermaid `treemap-beta`（矩形树图）Squarified Treemap 布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    count_overlaps, fit_text, format_number, format_percent, max_text_width, primitives_overflow_x,
    push_centered_multiline, push_centered_runs, push_runs, wrap_multiline,
};
use crate::text::Style;
use crate::theme::{Accent, DiagramTheme, push_bordered_pill};
use crate::treemap::{TreemapDiagram, TreemapNodeKind};
use crate::{FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Primitive, Rect, Scene};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const GROUP_LABEL_SIZE: f64 = 12.2;
const GROUP_PCT_SIZE: f64 = 10.6;
const LEAF_LABEL_SIZE: f64 = 12.4;
const LEAF_LABEL_LINE_H: f64 = 16.5;
const LEAF_SUB_SIZE: f64 = 10.8;

struct WorkItem {
    node_idx: usize,
    rect: Rect,
    depth: usize,
    accent: Accent,
    sibling_idx: usize,
}

pub fn layout_treemap(
    diagram: &TreemapDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.nodes.is_empty() || diagram.roots.is_empty() {
        return Err(LayoutError("Treemap diagram has no nodes".into()));
    }

    let values = diagram.subtree_values();
    let total: f64 = diagram.roots.iter().map(|&r| values[r]).sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(LayoutError("Treemap total weight must be positive".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 12.0 } else { SIDE };
    let inner_w = (width - 2.0 * side).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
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
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 16.0;
    }

    // 2. 依据画布宽度推算近正方形整体矩形树图画区
    let map_h = if width < 360.0 {
        (inner_w * 1.15).clamp(180.0, 320.0)
    } else if width < 560.0 {
        (inner_w * 0.72).clamp(240.0, 360.0)
    } else {
        (inner_w * 0.54).clamp(280.0, 420.0)
    };
    let root_rect = Rect {
        x: side,
        y,
        width: inner_w,
        height: map_h,
    };

    // 3. 显式工作栈迭代切分与渲染（Squarified Treemap，防深层级递归栈溢出）
    let mut stack: Vec<WorkItem> = Vec::new();
    let top_rects = squarify_indices(&diagram.roots, &values, root_rect);
    for (i, (node_idx, rect)) in top_rects.into_iter().enumerate().rev() {
        let accent = Accent::ALL[i % Accent::ALL.len()];
        stack.push(WorkItem {
            node_idx,
            rect,
            depth: 0,
            accent,
            sibling_idx: i,
        });
    }

    let mut used_hues: Vec<f64> = Vec::new();

    while let Some(item) = stack.pop() {
        let node = &diagram.nodes[item.node_idx];
        let inset = if item.depth == 0 {
            if item.rect.width > 24.0 && item.rect.height > 24.0 {
                2.5
            } else {
                0.5
            }
        } else if item.rect.width > 16.0 && item.rect.height > 16.0 {
            1.5
        } else {
            0.5
        };
        let box_rect = inset_rect(item.rect, inset);
        if box_rect.width < 1.0 || box_rect.height < 1.0 {
            continue;
        }

        let hue = item.accent.hue();
        if !used_hues.contains(&hue) && used_hues.len() < 6 {
            used_hues.push(hue);
        }

        match &node.kind {
            TreemapNodeKind::Group { children } => {
                let (fill, header_fill, stroke) = theme.accent_container(item.accent);
                let radius = (if item.depth == 0 { 8.0_f64 } else { 6.0_f64 })
                    .min(box_rect.width / 2.0)
                    .min(box_rect.height / 2.0);
                push_bordered_pill(&mut primitives, box_rect, radius, fill, stroke, 1.0);

                // 顶层与次级分组头部条（空间充裕时绘制标题与占比，空间极小时退化为纯色框）
                let want_header_h = if item.depth == 0 { 24.0 } else { 20.0 };
                let has_header = box_rect.height >= want_header_h + 18.0 && box_rect.width >= 36.0;
                let header_h = if has_header { want_header_h } else { 0.0 };

                if has_header {
                    let header_rect = Rect {
                        x: box_rect.x + 1.0,
                        y: box_rect.y + 1.0,
                        width: (box_rect.width - 2.0).max(0.0),
                        height: (header_h - 1.0).max(0.0),
                    };
                    if header_rect.width > 2.0 && header_rect.height > 2.0 {
                        let hr = (radius - 1.0)
                            .max(0.0)
                            .min(header_rect.width / 2.0)
                            .min(header_rect.height / 2.0);
                        primitives.push(Primitive::RoundedRect {
                            rect: header_rect,
                            radius: hr,
                            color: header_fill,
                        });
                    }

                    // 左侧 3 px 强调竖条
                    let bar_h = (header_h - 10.0).max(6.0);
                    let bar_rect = Rect {
                        x: box_rect.x + 7.0,
                        y: box_rect.y + (header_h - bar_h) / 2.0,
                        width: 2.8,
                        height: bar_h,
                    };
                    if bar_rect.x + bar_rect.width < box_rect.x + box_rect.width - 4.0 {
                        primitives.push(Primitive::RoundedRect {
                            rect: bar_rect,
                            radius: 1.4_f64.min(bar_rect.width / 2.0).min(bar_rect.height / 2.0),
                            color: theme.accent_ink(item.accent),
                        });
                    }

                    let pct = (values[item.node_idx] / total) * 100.0;
                    let pct_str = format_percent(pct);
                    let pct_m = fonts.measure(&pct_str, GROUP_PCT_SIZE, 500);
                    let show_pct = box_rect.width >= pct_m.width + 64.0;

                    let text_left = box_rect.x + 14.0;
                    let text_right = box_rect.x + box_rect.width
                        - 7.0
                        - if show_pct { pct_m.width + 6.0 } else { 0.0 };
                    let avail_title_w = (text_right - text_left).max(0.0);
                    if avail_title_w >= 12.0 {
                        let label_m =
                            fit_text(&node.label, GROUP_LABEL_SIZE, 600, avail_title_w, fonts);
                        if label_m.width > 0.0 {
                            let baseline = box_rect.y
                                + header_h / 2.0
                                + (label_m.ascent - label_m.descent) / 2.0;
                            push_runs(
                                &mut primitives,
                                label_m.runs,
                                text_left,
                                baseline,
                                GROUP_LABEL_SIZE,
                                600,
                                theme.accent_ink(item.accent),
                            );
                            min_font_px = min_font_px.min(GROUP_LABEL_SIZE);
                        }
                    }

                    if show_pct {
                        let px = box_rect.x + box_rect.width - 7.0 - pct_m.width;
                        let baseline =
                            box_rect.y + header_h / 2.0 + (pct_m.ascent - pct_m.descent) / 2.0;
                        push_runs(
                            &mut primitives,
                            pct_m.runs,
                            px,
                            baseline,
                            GROUP_PCT_SIZE,
                            500,
                            theme.text_muted,
                        );
                        min_font_px = min_font_px.min(GROUP_PCT_SIZE);
                    }

                    // 分组 HitRegion 仅覆盖表头条，不与内部叶子重叠
                    hit_regions.push(HitRegion {
                        label: node.label.clone(),
                        prefix: Some(format_number(values[item.node_idx])),
                        node_id: format!("group-{}", item.node_idx),
                        rect: Rect {
                            x: box_rect.x,
                            y: box_rect.y,
                            width: box_rect.width,
                            height: header_h,
                        },
                        can_collapse: false,
                        collapsed: false,
                        source_range: node.source_range.clone(),
                        link_target: None,
                        link_heading: None,
                    });
                }

                let inner_pad = if box_rect.width > 40.0 && box_rect.height > 40.0 {
                    4.0
                } else {
                    1.5
                };
                let body_rect = Rect {
                    x: box_rect.x + inner_pad,
                    y: box_rect.y + header_h + inner_pad,
                    width: (box_rect.width - inner_pad * 2.0).max(0.0),
                    height: (box_rect.height - header_h - inner_pad * 2.0).max(0.0),
                };
                if body_rect.width >= 2.0 && body_rect.height >= 2.0 {
                    let child_rects = squarify_indices(children, &values, body_rect);
                    // 若整张树图仅有一个顶层根分组，为二级分支赋予 6 色协调色序以增强区分度
                    let recolor_children = item.depth == 0 && diagram.roots.len() == 1;
                    for (ci, (child_idx, child_rect)) in child_rects.into_iter().enumerate().rev() {
                        let child_accent = if recolor_children {
                            Accent::ALL[ci % Accent::ALL.len()]
                        } else {
                            item.accent
                        };
                        stack.push(WorkItem {
                            node_idx: child_idx,
                            rect: child_rect,
                            depth: item.depth + 1,
                            accent: child_accent,
                            sibling_idx: ci,
                        });
                    }
                }
            }
            TreemapNodeKind::Leaf { value } => {
                let (fill, stroke) = theme.treemap_leaf_colors(item.accent, item.sibling_idx);
                let radius = 6.0_f64.min(box_rect.width / 2.0).min(box_rect.height / 2.0);
                push_bordered_pill(&mut primitives, box_rect, radius, fill, stroke, 1.0);

                // 自适应文字展示：大块居中双行（名称 + 数值/占比），中块仅名称，极小块自动省略
                render_leaf_label(
                    &mut primitives,
                    box_rect,
                    &node.label,
                    *value,
                    total,
                    theme,
                    fonts,
                    &mut min_font_px,
                );

                hit_regions.push(HitRegion {
                    label: node.label.clone(),
                    prefix: Some(format_number(*value)),
                    node_id: format!("leaf-{}", item.node_idx),
                    rect: box_rect,
                    can_collapse: false,
                    collapsed: false,
                    source_range: node.source_range.clone(),
                    link_target: None,
                    link_heading: None,
                });
            }
        }
    }

    let height = y + map_h + side;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: diagram.roots.len().max(1),
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                LEAF_LABEL_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: used_hues,
            diagram_kind: "treemap".into(),
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn render_leaf_label(
    primitives: &mut Vec<Primitive>,
    rect: Rect,
    label: &str,
    value: f64,
    total: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) {
    let pad_x = 6.0;
    let pad_y = 5.0;
    let avail_w = rect.width - pad_x * 2.0;
    let avail_h = rect.height - pad_y * 2.0;
    if avail_w < 22.0 || avail_h < 15.0 {
        return;
    }

    let pct = (value / total) * 100.0;
    let sub_full = format!("{} · {}", format_number(value), format_percent(pct));
    let sub_short = format_percent(pct);

    // 尝试大块双行布局（名称 + 数值/占比）
    if avail_w >= 44.0 && avail_h >= 34.0 {
        let name_layout = wrap_multiline(
            label,
            Style {
                size: LEAF_LABEL_SIZE,
                weight: 600,
                color: theme.text,
            },
            avail_w,
            LEAF_LABEL_LINE_H,
            fonts,
        );
        let name_w = max_text_width(&name_layout.primitives);
        let sub_m = {
            let m_full = fonts.measure(&sub_full, LEAF_SUB_SIZE, 500);
            if m_full.width <= avail_w {
                Some(m_full)
            } else {
                let m_short = fonts.measure(&sub_short, LEAF_SUB_SIZE, 500);
                (m_short.width <= avail_w).then_some(m_short)
            }
        };

        if let Some(sub_m) = sub_m {
            let sub_h = 14.5;
            let gap = 3.0;
            let total_h = name_layout.height + gap + sub_h;
            if total_h <= avail_h && name_w <= avail_w + 0.5 {
                let top_y = rect.y + (rect.height - total_h) / 2.0;
                push_centered_multiline(
                    primitives,
                    name_layout.primitives,
                    rect.x + pad_x,
                    top_y,
                    avail_w,
                );
                let sub_baseline = top_y
                    + name_layout.height
                    + gap
                    + sub_h / 2.0
                    + (sub_m.ascent - sub_m.descent) / 2.0;
                push_centered_runs(
                    primitives,
                    sub_m,
                    rect.x + rect.width / 2.0,
                    sub_baseline,
                    Style {
                        size: LEAF_SUB_SIZE,
                        weight: 500,
                        color: theme.text_secondary,
                    },
                );
                *min_font_px = min_font_px.min(LEAF_LABEL_SIZE).min(LEAF_SUB_SIZE);
                return;
            }
        }
    }

    // 中等面积：仅展示名称（先尝试自然换行，放不下则单行省略）
    let name_layout = wrap_multiline(
        label,
        Style {
            size: LEAF_LABEL_SIZE,
            weight: 600,
            color: theme.text,
        },
        avail_w,
        LEAF_LABEL_LINE_H,
        fonts,
    );
    let name_w = max_text_width(&name_layout.primitives);
    if name_layout.height <= avail_h && name_w <= avail_w + 0.5 {
        let top_y = rect.y + (rect.height - name_layout.height) / 2.0;
        push_centered_multiline(
            primitives,
            name_layout.primitives,
            rect.x + pad_x,
            top_y,
            avail_w,
        );
        *min_font_px = min_font_px.min(LEAF_LABEL_SIZE);
        return;
    }

    let fitted = fit_text(label, LEAF_LABEL_SIZE, 550, avail_w, fonts);
    if fitted.width > 0.0 && fitted.ascent + fitted.descent <= avail_h + 1.0 {
        let baseline = rect.y + rect.height / 2.0 + (fitted.ascent - fitted.descent) / 2.0;
        push_centered_runs(
            primitives,
            fitted,
            rect.x + rect.width / 2.0,
            baseline,
            Style {
                size: LEAF_LABEL_SIZE,
                weight: 550,
                color: theme.text,
            },
        );
        *min_font_px = min_font_px.min(LEAF_LABEL_SIZE);
    }
}

fn inset_rect(r: Rect, pad: f64) -> Rect {
    let p = pad.min(r.width * 0.25).min(r.height * 0.25);
    Rect {
        x: r.x + p,
        y: r.y + p,
        width: (r.width - p * 2.0).max(0.0),
        height: (r.height - p * 2.0).max(0.0),
    }
}

/// Squarified Treemap 算法：按权重降序切分为近正方形矩形。
fn squarify_indices(indices: &[usize], values: &[f64], bounds: Rect) -> Vec<(usize, Rect)> {
    let mut items: Vec<(usize, f64)> = indices
        .iter()
        .copied()
        .map(|idx| (idx, values[idx].max(0.0)))
        .filter(|(_, v)| *v > 0.0 && v.is_finite())
        .collect();
    if items.is_empty() || bounds.width <= 0.0 || bounds.height <= 0.0 {
        return Vec::new();
    }
    items.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let total_val: f64 = items.iter().map(|(_, v)| *v).sum();
    let total_area = bounds.width * bounds.height;
    if total_val <= 0.0 || total_area <= 0.0 {
        return Vec::new();
    }

    let areas: Vec<(usize, f64)> = items
        .into_iter()
        .map(|(idx, v)| (idx, v / total_val * total_area))
        .collect();

    let mut result = Vec::with_capacity(areas.len());
    let mut rem = bounds;
    let mut row: Vec<(usize, f64)> = Vec::new();
    let mut cursor = 0usize;

    while cursor < areas.len() {
        let short_side = rem.width.min(rem.height).max(1e-6);
        let next = areas[cursor];
        if row.is_empty() {
            row.push(next);
            cursor += 1;
        } else {
            let cur_worst = worst_aspect(&row, short_side);
            row.push(next);
            let new_worst = worst_aspect(&row, short_side);
            if new_worst <= cur_worst {
                cursor += 1;
            } else {
                row.pop();
                layout_row(&row, &mut rem, &mut result);
                row.clear();
            }
        }
    }
    if !row.is_empty() {
        layout_row(&row, &mut rem, &mut result);
    }

    result
}

fn worst_aspect(row: &[(usize, f64)], side: f64) -> f64 {
    let sum: f64 = row.iter().map(|(_, a)| *a).sum();
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let mut min_a = f64::INFINITY;
    let mut max_a = 0.0_f64;
    for &(_, a) in row {
        min_a = min_a.min(a);
        max_a = max_a.max(a);
    }
    if min_a <= 0.0 {
        return f64::INFINITY;
    }
    let s2 = sum * sum;
    let w2 = side * side;
    ((w2 * max_a) / s2).max(s2 / (w2 * min_a))
}

fn layout_row(row: &[(usize, f64)], rem: &mut Rect, out: &mut Vec<(usize, Rect)>) {
    let sum: f64 = row.iter().map(|(_, a)| *a).sum();
    if sum <= 0.0 || rem.width <= 0.0 || rem.height <= 0.0 {
        return;
    }
    if rem.width >= rem.height {
        let strip_w = (sum / rem.height).min(rem.width);
        let mut cy = rem.y;
        let end_y = rem.y + rem.height;
        for (i, &(idx, area)) in row.iter().enumerate() {
            let h = if i + 1 == row.len() {
                (end_y - cy).max(0.0)
            } else {
                (area / strip_w.max(1e-6)).min((end_y - cy).max(0.0))
            };
            out.push((
                idx,
                Rect {
                    x: rem.x,
                    y: cy,
                    width: strip_w,
                    height: h,
                },
            ));
            cy += h;
        }
        rem.x += strip_w;
        rem.width = (rem.width - strip_w).max(0.0);
    } else {
        let strip_h = (sum / rem.width).min(rem.height);
        let mut cx = rem.x;
        let end_x = rem.x + rem.width;
        for (i, &(idx, area)) in row.iter().enumerate() {
            let w = if i + 1 == row.len() {
                (end_x - cx).max(0.0)
            } else {
                (area / strip_h.max(1e-6)).min((end_x - cx).max(0.0))
            };
            out.push((
                idx,
                Rect {
                    x: cx,
                    y: rem.y,
                    width: w,
                    height: strip_h,
                },
            ));
            cx += w;
        }
        rem.y += strip_h;
        rem.height = (rem.height - strip_h).max(0.0);
    }
}
