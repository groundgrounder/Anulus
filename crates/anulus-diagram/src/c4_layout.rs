//! Mermaid `C4Context` / `C4Container` / `C4Component` / `C4Dynamic` / `C4Deployment`
//! 响应式布局引擎。

use crate::c4::{C4Boundary, C4Diagram, C4Element, C4ElementKind, C4RelDirection, C4Relation};
use crate::chart_layout::{
    CardEdge, VectorIcon, balanced_rows, bounding_rect, count_overlaps, edge_text, fit_text,
    make_hit_region, pill_height, primitives_overflow_x, push_centered_multiline,
    push_centered_runs, push_runs, push_vector_icon, record_text_boxes, route_card_edges,
    unique_hit_id, wrap_multiline,
};
use crate::graph_router::engine::{PortRule, RouteNode};
use crate::shape::outline as shape_outline;
use crate::text::{Style, TextLayout, translate};
use crate::theme::{Accent, CARD_STROKE_WIDTH, CONTAINER_STROKE_WIDTH, DiagramTheme};
use crate::{
    EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Point,
    Primitive, Rect, Scene, Shape,
};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const BOUNDARY_TITLE_SIZE: f64 = 12.6;
const BOUNDARY_HEADER_H: f64 = 32.0;
const NAME_SIZE: f64 = 13.4;
const NAME_LINE_H: f64 = 18.0;
const STEREO_SIZE: f64 = 10.2;
const TECH_SIZE: f64 = 10.2;
const TECH_H: f64 = 19.0;
const DESCR_SIZE: f64 = 11.4;
const DESCR_LINE_H: f64 = 16.0;

#[derive(Clone)]
enum C4Unit {
    Boundary(usize),
    Element(usize),
}

struct MeasuredC4Card {
    header_h: f64,
    name_layout: TextLayout,
    tech_pill_w: Option<f64>,
    descr_layout: Option<TextLayout>,
    total_h: f64,
}

struct MeasuredC4Boundary {
    header: TextLayout,
    header_h: f64,
    rows: Vec<MeasuredC4Row>,
    row_gaps: Vec<f64>,
    pad: f64,
}

struct MeasuredC4Unit {
    unit: C4Unit,
    height: f64,
    card: Option<MeasuredC4Card>,
    boundary: Option<MeasuredC4Boundary>,
}

struct MeasuredC4Row {
    units: Vec<MeasuredC4Unit>,
    col_w: f64,
    /// 本行实际列距（同行带标签关系会撑开列距）。
    gap: f64,
    height: f64,
}

pub fn layout_c4(
    diagram: &C4Diagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.elements.is_empty() {
        return Err(LayoutError("C4 diagram has no elements".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 18.0 } else { SIDE };
    let has_rels = !diagram.relations.is_empty();
    let outer_gutter = if has_rels && width >= 360.0 {
        14.0
    } else {
        0.0
    };
    let content_x = side + outer_gutter;
    let inner_w = (width - 2.0 * content_x).max(72.0);

    // 将顶层单元划分为经典 C4 层次：
    // Band 0: Person / Person_Ext
    // Band 1: 边界与内部系统/容器/组件
    // Band 2: 外部系统/外部容器/外部组件（非 Person）
    let mut children_by_boundary: HashMap<String, Vec<C4Unit>> = HashMap::new();
    let mut band_persons: Vec<C4Unit> = Vec::new();
    let mut band_core: Vec<C4Unit> = Vec::new();
    let mut band_external: Vec<C4Unit> = Vec::new();

    for (i, b) in diagram.boundaries.iter().enumerate() {
        if let Some(parent) = &b.parent {
            children_by_boundary
                .entry(parent.clone())
                .or_default()
                .push(C4Unit::Boundary(i));
        } else {
            band_core.push(C4Unit::Boundary(i));
        }
    }
    for (i, el) in diagram.elements.iter().enumerate() {
        if let Some(b) = &el.boundary {
            children_by_boundary
                .entry(b.clone())
                .or_default()
                .push(C4Unit::Element(i));
        } else if el.kind.is_person() {
            band_persons.push(C4Unit::Element(i));
        } else if el.kind.is_external() {
            band_external.push(C4Unit::Element(i));
        } else {
            band_core.push(C4Unit::Element(i));
        }
    }

    let bands: Vec<Vec<C4Unit>> = [band_persons, band_core, band_external]
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect();

    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_texts: Vec<Rect> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut alias_rects: HashMap<String, (Rect, f64)> = HashMap::new();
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

    // 有关系时列间与行间保留布线走廊：关系越多，行间泳道越多。
    let col_gap = if inner_w < 260.0 {
        10.0
    } else if has_rels && inner_w >= 400.0 {
        28.0
    } else {
        18.0
    };
    let default_row_gap = if has_rels {
        (52.0 + 4.0 * diagram.relations.len().saturating_sub(4) as f64).min(84.0)
    } else {
        18.0
    };

    let mut all_rows: Vec<MeasuredC4Row> = Vec::new();
    for band in &bands {
        let rows = measure_c4_rows(
            band,
            diagram,
            &children_by_boundary,
            inner_w,
            col_gap,
            0,
            width,
            theme,
            fonts,
            &mut min_font_px,
        );
        all_rows.extend(rows);
    }
    let row_gaps = c4_row_gaps(
        &all_rows,
        diagram,
        width,
        inner_w,
        default_row_gap,
        theme,
        fonts,
    );

    let max_cols = all_rows.iter().map(|r| r.units.len()).max().unwrap_or(1);

    let mut ctx = C4RenderCtx {
        diagram,
        theme,
        fonts,
        primitives: &mut primitives,
        hit_regions: &mut hit_regions,
        placed_texts: &mut placed_texts,
        used_ids: &mut used_ids,
        alias_rects: &mut alias_rects,
        min_font_px: &mut min_font_px,
    };

    for (row_idx, row) in all_rows.into_iter().enumerate() {
        let count = row.units.len();
        let total_w = row.col_w * count as f64 + row.gap * count.saturating_sub(1) as f64;
        let start_x = content_x + ((inner_w - total_w) / 2.0).max(0.0);
        for (i, mu) in row.units.into_iter().enumerate() {
            let ux = start_x + i as f64 * (row.col_w + row.gap);
            let rect = Rect {
                x: ux,
                y,
                width: row.col_w,
                height: row.height,
            };
            render_c4_unit(mu, rect, &mut ctx);
        }
        y += row.height;
        if let Some(&gap) = row_gaps.get(row_idx) {
            y += gap;
        }
    }

    let height = y + side;

    render_c4_relations(
        diagram,
        &alias_rects,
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
                NAME_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: Some(Accent::Blue.hue()),
            branch_hues,
            diagram_kind: "c4".into(),
        },
    })
}

fn relation_caption(rel: &C4Relation) -> String {
    match (rel.label.as_str(), &rel.tech) {
        ("", Some(t)) => format!("[{t}]"),
        (l, Some(t)) => format!("{l} [{t}]"),
        (l, None) => l.to_owned(),
    }
}

/// 两端落在同一行内的带标签关系所需的列距：胶囊宽度加两端箭头与短段余量。
fn relation_label_gap(
    units: &[C4Unit],
    counts: &[usize],
    diagram: &C4Diagram,
    fonts: &mut dyn FontMetrics,
) -> f64 {
    let mut row_of: HashMap<&str, usize> = HashMap::new();
    let mut cursor = 0;
    for (row_idx, &count) in counts.iter().enumerate() {
        for unit in &units[cursor..cursor + count] {
            if let C4Unit::Element(index) = unit {
                row_of.insert(diagram.elements[*index].alias.as_str(), row_idx);
            }
        }
        cursor += count;
    }
    diagram
        .relations
        .iter()
        .filter(|rel| {
            matches!(
                (row_of.get(rel.from.as_str()), row_of.get(rel.to.as_str())),
                (Some(a), Some(b)) if a == b
            )
        })
        .map(|rel| {
            let text = relation_caption(rel);
            if text.trim().is_empty() {
                0.0
            } else {
                fonts.measure(text.trim(), 10.6, 500).width + 12.0 + 36.0
            }
        })
        .fold(0.0, f64::max)
}

fn collect_c4_aliases<'a>(
    unit: &MeasuredC4Unit,
    diagram: &'a C4Diagram,
    out: &mut HashSet<&'a str>,
) {
    match &unit.unit {
        C4Unit::Element(idx) => {
            out.insert(diagram.elements[*idx].alias.as_str());
        }
        C4Unit::Boundary(idx) => {
            out.insert(diagram.boundaries[*idx].alias.as_str());
            if let Some(b) = &unit.boundary {
                for row in &b.rows {
                    for child in &row.units {
                        collect_c4_aliases(child, diagram, out);
                    }
                }
            }
        }
    }
}

/// 按相邻行实际跨越关系与标签宽高局部计算行距：极窄宽下避免单个最坏折行标签全局撑爆，
/// 常规宽（≥220px）下若同行跨距内多个标签总宽超过行宽，则为该间隙预留两层标签纵向净空。
fn c4_row_gaps(
    rows: &[MeasuredC4Row],
    diagram: &C4Diagram,
    canvas_w: f64,
    avail_w: f64,
    default_gap: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
) -> Vec<f64> {
    let count = rows.len().saturating_sub(1);
    if count == 0 {
        return Vec::new();
    }
    if diagram.relations.is_empty() || avail_w >= 360.0 {
        return vec![default_gap; count];
    }
    let row_sets: Vec<HashSet<&str>> = rows
        .iter()
        .map(|row| {
            let mut set = HashSet::new();
            for unit in &row.units {
                collect_c4_aliases(unit, diagram, &mut set);
            }
            set
        })
        .collect();
    let row_of =
        |alias: &str| -> Option<usize> { row_sets.iter().position(|set| set.contains(alias)) };
    (0..count)
        .map(|gap_idx| {
            let mut direct_count = 0usize;
            let mut direct_max_h = 0.0_f64;
            let mut direct_total_w = 0.0_f64;
            let mut cross_count = 0usize;
            let mut cross_max_h = 0.0_f64;
            for rel in &diagram.relations {
                let (Some(ra), Some(rb)) = (row_of(&rel.from), row_of(&rel.to)) else {
                    continue;
                };
                let caption = relation_caption(rel);
                let (w, h) = if caption.trim().is_empty() {
                    (0.0, 0.0)
                } else {
                    let laid = edge_text(&caption, canvas_w, theme, fonts);
                    (crate::uml::text_width(&laid) + 12.0, pill_height(&laid))
                };
                if ra == rb {
                    // 同行关系若列间距放不下标签胶囊，其标签会落入该行紧邻的纵向通道。
                    if ra == gap_idx && w > rows[ra].gap + 4.0 {
                        direct_count += 1;
                        direct_max_h = direct_max_h.max(h);
                        direct_total_w += w + 8.0;
                    }
                    continue;
                }
                let (lo, hi) = (ra.min(rb), ra.max(rb));
                if lo == gap_idx && hi == gap_idx + 1 {
                    direct_count += 1;
                    direct_max_h = direct_max_h.max(h);
                    if w > 0.0 {
                        direct_total_w += w + 8.0;
                    }
                } else if lo <= gap_idx && hi > gap_idx {
                    cross_count += 1;
                    cross_max_h = cross_max_h.max(h);
                }
            }
            if direct_count == 0 && cross_count == 0 {
                22.0
            } else if direct_count == 0 {
                (cross_max_h + 16.0).clamp(32.0, 46.0)
            } else if direct_count == 1 {
                (direct_max_h + 18.0).clamp(36.0, 56.0)
            } else if canvas_w >= 220.0 && direct_total_w > avail_w * 0.78 {
                let tiers = (direct_total_w / (avail_w * 0.78)).ceil().clamp(2.0, 3.0);
                (tiers * direct_max_h + (tiers - 1.0) * 10.0 + 34.0)
                    .max(default_gap)
                    .min(118.0)
            } else {
                (direct_max_h + 28.0).clamp(48.0, 72.0)
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn measure_c4_rows(
    units: &[C4Unit],
    diagram: &C4Diagram,
    children_by_boundary: &HashMap<String, Vec<C4Unit>>,
    avail_w: f64,
    col_gap: f64,
    depth: usize,
    canvas_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> Vec<MeasuredC4Row> {
    if units.is_empty() {
        return Vec::new();
    }
    let has_boundary = units.iter().any(|u| matches!(u, C4Unit::Boundary(_)));
    let min_unit_w = if has_boundary {
        if depth == 0 { 280.0 } else { 180.0 }
    } else if avail_w >= 440.0 {
        175.0
    } else if avail_w >= 260.0 {
        130.0
    } else {
        72.0
    };
    let max_cols = ((avail_w + col_gap) / (min_unit_w + col_gap))
        .floor()
        .max(1.0) as usize;
    let max_cols = if has_boundary && depth == 0 {
        max_cols.min(2)
    } else {
        max_cols.min(3)
    };
    let counts = balanced_rows(units.len(), max_cols);
    let used_cols = counts.iter().copied().max().unwrap_or(1);
    // 同一行内存在带标签关系时，在不减少实际列数且不压窄卡片的前提下撑开列距。
    let label_gap = relation_label_gap(units, &counts, diagram, fonts).min(148.0);
    let col_gap = if used_cols >= 2
        && label_gap > col_gap
        && (used_cols as f64) * min_unit_w + (used_cols - 1) as f64 * label_gap <= avail_w + 0.01
    {
        label_gap
    } else {
        col_gap
    };
    let mut rows = Vec::new();
    let mut cursor = 0;

    for count in counts {
        let raw_col_w =
            ((avail_w - col_gap * count.saturating_sub(1) as f64) / count as f64).max(48.0);
        let col_w = if !has_boundary && depth == 0 {
            raw_col_w.min(290.0)
        } else {
            raw_col_w
        };
        let mut measured = Vec::with_capacity(count);
        for unit in &units[cursor..cursor + count] {
            measured.push(measure_c4_unit(
                unit,
                diagram,
                children_by_boundary,
                col_w,
                depth,
                canvas_w,
                theme,
                fonts,
                min_font_px,
            ));
        }
        let row_h = measured.iter().map(|m| m.height).fold(0.0_f64, f64::max);
        rows.push(MeasuredC4Row {
            units: measured,
            col_w,
            gap: col_gap,
            height: row_h,
        });
        cursor += count;
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn measure_c4_unit(
    unit: &C4Unit,
    diagram: &C4Diagram,
    children_by_boundary: &HashMap<String, Vec<C4Unit>>,
    width: f64,
    depth: usize,
    canvas_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> MeasuredC4Unit {
    match unit {
        C4Unit::Boundary(idx) => {
            let b = &diagram.boundaries[*idx];
            let pad = if width < 200.0 { 10.0 } else { 14.0 };
            let inner_w = (width - pad * 2.0).max(44.0);
            let has_rels = !diagram.relations.is_empty();
            let col_gap = if inner_w < 220.0 {
                10.0
            } else if has_rels && inner_w >= 400.0 {
                28.0
            } else {
                18.0
            };
            let bottom_chan = if has_rels {
                if canvas_w < 200.0 { 26.0 } else { 44.0 }
            } else {
                0.0
            };
            let children = children_by_boundary
                .get(&b.alias)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let rows = measure_c4_rows(
                children,
                diagram,
                children_by_boundary,
                inner_w,
                col_gap,
                depth + 1,
                canvas_w,
                theme,
                fonts,
                min_font_px,
            );
            let inner_default_gap = if has_rels && canvas_w >= 240.0 {
                54.0
            } else {
                46.0
            };
            let row_gaps = c4_row_gaps(
                &rows,
                diagram,
                canvas_w,
                inner_w,
                inner_default_gap,
                theme,
                fonts,
            );
            let content_h: f64 = if rows.is_empty() {
                36.0
            } else {
                rows.iter().map(|r| r.height).sum::<f64>() + row_gaps.iter().sum::<f64>()
            };
            let b_type = b
                .boundary_type
                .as_deref()
                .unwrap_or_else(|| b.kind.default_type());
            let display = crate::wikilink::display(&b.label);
            let header = wrap_multiline(
                &format!("{display}  [{b_type}]"),
                Style {
                    size: BOUNDARY_TITLE_SIZE,
                    weight: 600,
                    color: theme.container_title,
                },
                (width - 24.).max(16.),
                17.,
                fonts,
            );
            let header_h = BOUNDARY_HEADER_H.max(header.height + 12.);
            let total_h = header_h + pad + content_h + bottom_chan + pad;
            MeasuredC4Unit {
                unit: unit.clone(),
                height: total_h,
                card: None,
                boundary: Some(MeasuredC4Boundary {
                    rows,
                    row_gaps,
                    pad,
                    header,
                    header_h,
                }),
            }
        }
        C4Unit::Element(idx) => {
            let el = &diagram.elements[*idx];
            let card = measure_c4_card(el, width, theme, fonts, min_font_px);
            let h = card.total_h;
            MeasuredC4Unit {
                unit: unit.clone(),
                height: h,
                card: Some(card),
                boundary: None,
            }
        }
    }
}

fn measure_c4_card(
    el: &C4Element,
    card_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> MeasuredC4Card {
    let pad_x = if card_w < 130.0 { 8.0 } else { 12.0 };
    let text_w = (card_w - pad_x * 2.0).max(24.0);
    let display_name = crate::wikilink::display(&el.label);
    let name_size = if card_w < 130.0 { 11.6 } else { NAME_SIZE };
    let name_lh = if card_w < 130.0 { 15.6 } else { NAME_LINE_H };
    let name_layout = wrap_multiline(
        &display_name,
        Style {
            size: name_size,
            weight: 600,
            color: theme.text,
        },
        text_w,
        name_lh,
        fonts,
    );
    *min_font_px = (*min_font_px).min(name_size);

    let icon_band = if el.kind.is_person() && card_w >= 84.0 {
        26.0
    } else {
        0.0
    };
    let header_h = 8.0 + icon_band + 15.0 + 3.0 + name_layout.height + 8.0;

    let tech_pill_w = el.tech.as_ref().map(|t| {
        let label = format!("[{t}]");
        let m = fonts.measure(&label, TECH_SIZE, 500);
        (m.width + 14.0).min(text_w)
    });

    let descr_layout = el.descr.as_ref().map(|d| {
        let size = if card_w < 130.0 { 10.4 } else { DESCR_SIZE };
        let lh = if card_w < 130.0 { 14.2 } else { DESCR_LINE_H };
        *min_font_px = (*min_font_px).min(size);
        wrap_multiline(
            d,
            Style {
                size,
                weight: 400,
                color: theme.text_secondary,
            },
            text_w,
            lh,
            fonts,
        )
    });

    let mut body_h = 8.0;
    if tech_pill_w.is_some() {
        body_h += TECH_H + 6.0;
    }
    if let Some(ref d) = descr_layout {
        body_h += d.height + 8.0;
    } else {
        body_h += 4.0;
    }

    MeasuredC4Card {
        header_h,
        name_layout,
        tech_pill_w,
        descr_layout,
        total_h: header_h + body_h,
    }
}

struct C4RenderCtx<'a> {
    diagram: &'a C4Diagram,
    theme: DiagramTheme,
    fonts: &'a mut dyn FontMetrics,
    primitives: &'a mut Vec<Primitive>,
    hit_regions: &'a mut Vec<HitRegion>,
    placed_texts: &'a mut Vec<Rect>,
    used_ids: &'a mut HashSet<String>,
    alias_rects: &'a mut HashMap<String, (Rect, f64)>,
    min_font_px: &'a mut f64,
}

fn render_c4_unit(mu: MeasuredC4Unit, rect: Rect, ctx: &mut C4RenderCtx<'_>) {
    match mu.unit {
        C4Unit::Boundary(idx) => {
            let b = &ctx.diagram.boundaries[idx];
            render_c4_boundary(b, mu.boundary.unwrap(), rect, ctx);
        }
        C4Unit::Element(idx) => {
            let el = &ctx.diagram.elements[idx];
            render_c4_element(el, mu.card.unwrap(), rect, ctx);
        }
    }
}

fn element_accent(kind: C4ElementKind) -> Accent {
    if kind.is_person() {
        Accent::Blue
    } else if kind.is_database() {
        Accent::Teal
    } else if kind.is_queue() {
        Accent::Amber
    } else {
        match kind {
            C4ElementKind::System | C4ElementKind::SystemExt => Accent::Blue,
            C4ElementKind::Container | C4ElementKind::ContainerExt => Accent::Teal,
            _ => Accent::Indigo,
        }
    }
}

fn render_c4_boundary(
    boundary: &C4Boundary,
    layout: MeasuredC4Boundary,
    rect: Rect,
    ctx: &mut C4RenderCtx<'_>,
) {
    // 柔和圆角容器底板 + 细虚线边界框
    let fill_outline = shape_outline(Shape::Rounded, rect);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&fill_outline),
        shape: Shape::Rounded,
        outline: fill_outline,
        details: Vec::new(),
        fill: ctx.theme.container_fill,
        stroke: crate::Color::TRANSPARENT,
        stroke_width: 0.0,
    });

    // 闭合虚线外框（合法 source_range，绝不硬编码 0..0）
    let mut border_pts = vec![
        Point {
            x: rect.x,
            y: rect.y,
        },
        Point {
            x: rect.x + rect.width,
            y: rect.y,
        },
        Point {
            x: rect.x + rect.width,
            y: rect.y + rect.height,
        },
        Point {
            x: rect.x,
            y: rect.y + rect.height,
        },
        Point {
            x: rect.x,
            y: rect.y,
        },
    ];
    // 略微内缩确保描边落在边界内
    for pt in &mut border_pts {
        pt.x =
            pt.x.clamp(rect.x + 0.5, (rect.x + rect.width - 0.5).max(rect.x + 0.5));
        pt.y =
            pt.y.clamp(rect.y + 0.5, (rect.y + rect.height - 0.5).max(rect.y + 0.5));
    }
    ctx.primitives.push(Primitive::GraphPath {
        edge_id: 10000 + ctx.hit_regions.len(),
        corner_radius: 10.0,
        points: border_pts,
        source_range: boundary.source_range.clone(),
        label_range: None,
        line: EdgeLine::Dotted,
        start: Marker::None,
        end: Marker::None,
        color: ctx.theme.container_stroke,
        width: CONTAINER_STROKE_WIDTH,
    });

    // 边界顶部左对齐标头
    let mut header = layout.header;
    translate(
        &mut header.primitives,
        rect.x + 12.,
        rect.y + (layout.header_h - header.height) / 2.,
    );
    let start_idx = ctx.primitives.len();
    ctx.primitives.extend(header.primitives);
    record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
    *ctx.min_font_px = (*ctx.min_font_px).min(BOUNDARY_TITLE_SIZE);

    // 边界 HitRegion 仅覆盖顶部表头带，确保与内部卡片零重叠
    let header_rect = Rect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: layout.header_h,
    };
    let node_id = unique_hit_id(ctx.used_ids, &boundary.alias);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &boundary.label,
        header_rect,
        boundary.source_range.clone(),
    ));
    ctx.alias_rects
        .insert(boundary.alias.clone(), (rect, layout.header_h));

    let mut cy = rect.y + layout.header_h + layout.pad;
    let inner_w = (rect.width - layout.pad * 2.0).max(24.0);
    for (row_idx, row) in layout.rows.into_iter().enumerate() {
        let count = row.units.len();
        let total_w = row.col_w * count as f64 + row.gap * count.saturating_sub(1) as f64;
        let start_x = rect.x + layout.pad + ((inner_w - total_w) / 2.0).max(0.0);
        for (i, child) in row.units.into_iter().enumerate() {
            let ux = start_x + i as f64 * (row.col_w + row.gap);
            let child_rect = Rect {
                x: ux,
                y: cy,
                width: row.col_w,
                height: row.height,
            };
            render_c4_unit(child, child_rect, ctx);
        }
        cy += row.height;
        if let Some(&gap) = layout.row_gaps.get(row_idx) {
            cy += gap;
        }
    }
}

fn render_c4_element(
    el: &C4Element,
    mut card: MeasuredC4Card,
    rect: Rect,
    ctx: &mut C4RenderCtx<'_>,
) {
    let external = el.kind.is_external();
    let accent = element_accent(el.kind);
    let style = if external {
        ctx.theme.neutral_card()
    } else {
        ctx.theme.accent_card(accent)
    };
    let ink = if external {
        ctx.theme.text_muted
    } else {
        ctx.theme.accent_ink(accent)
    };

    ctx.theme
        .push_card_shadow(ctx.primitives, rect, Shape::Rounded);
    let outline = shape_outline(Shape::Rounded, rect);
    ctx.primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Rounded,
        outline,
        details: Vec::new(),
        fill: style.fill,
        stroke: style.stroke,
        stroke_width: CARD_STROKE_WIDTH,
    });
    DiagramTheme::push_card_header_band(
        ctx.primitives,
        rect,
        card.header_h,
        style.header_fill,
        style.divider,
    );

    let pad_x = if rect.width < 130.0 { 8.0 } else { 12.0 };
    let text_w = (rect.width - pad_x * 2.0).max(16.0);
    let mut hy = rect.y + 8.0;

    // Person 人形矢量徽标，或数据库/队列小图标
    if el.kind.is_person() && rect.width >= 84.0 {
        let icon_rect = Rect {
            x: rect.x + (rect.width - 22.0) / 2.0,
            y: hy,
            width: 22.0,
            height: 22.0,
        };
        push_vector_icon(
            ctx.primitives,
            VectorIcon::Person,
            icon_rect,
            ink,
            style.fill,
        );
        hy += 26.0;
    } else if (el.kind.is_database() || el.kind.is_queue()) && rect.width >= 110.0 {
        let icon = if el.kind.is_database() {
            VectorIcon::Database
        } else {
            VectorIcon::Queue
        };
        let icon_rect = Rect {
            x: rect.x + rect.width - pad_x - 16.0,
            y: rect.y + 7.0,
            width: 16.0,
            height: 16.0,
        };
        push_vector_icon(ctx.primitives, icon, icon_rect, ink, style.fill);
    }

    // 构造型标签
    let stereo_text = format!("«{}»", el.kind.stereotype());
    let stereo_max_w = if (el.kind.is_database() || el.kind.is_queue()) && rect.width >= 110.0 {
        (text_w - 22.0).max(12.0)
    } else {
        text_w
    };
    let stereo_m = fit_text(&stereo_text, STEREO_SIZE, 600, stereo_max_w, ctx.fonts);
    if stereo_m.width > 0.0 {
        let start_idx = ctx.primitives.len();
        if el.kind.is_person() {
            push_centered_runs(
                ctx.primitives,
                stereo_m,
                rect.x + rect.width / 2.0,
                hy + STEREO_SIZE * 0.95,
                Style {
                    size: STEREO_SIZE,
                    weight: 600,
                    color: ink,
                },
            );
        } else {
            push_runs(
                ctx.primitives,
                stereo_m.runs,
                rect.x + pad_x,
                hy + STEREO_SIZE * 0.95,
                STEREO_SIZE,
                600,
                ink,
            );
        }
        record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);
        *ctx.min_font_px = (*ctx.min_font_px).min(STEREO_SIZE);
    }
    hy += 18.0;

    // 卡片名称
    let start_idx = ctx.primitives.len();
    if el.kind.is_person() {
        push_centered_multiline(
            ctx.primitives,
            card.name_layout.primitives,
            rect.x + pad_x,
            hy,
            text_w,
        );
    } else {
        translate(&mut card.name_layout.primitives, rect.x + pad_x, hy);
        ctx.primitives.extend(card.name_layout.primitives);
    }
    record_text_boxes(ctx.primitives, start_idx, ctx.placed_texts);

    // 正文区：[tech] 微胶囊 + 折行描述
    let mut by = rect.y + card.header_h + 8.0;
    if let (Some(tech), Some(pill_w)) = (&el.tech, card.tech_pill_w)
        && pill_w >= 24.0
    {
        let pill_x = if el.kind.is_person() {
            rect.x + (rect.width - pill_w) / 2.0
        } else {
            rect.x + pad_x
        };
        let pill_rect = Rect {
            x: pill_x,
            y: by,
            width: pill_w,
            height: TECH_H,
        };
        let b_style = if external {
            ctx.theme.neutral_badge()
        } else {
            ctx.theme.badge(accent)
        };
        DiagramTheme::push_badge(ctx.primitives, pill_rect, TECH_H / 2.0, b_style);
        let fitted = fit_text(
            &format!("[{tech}]"),
            TECH_SIZE,
            500,
            (pill_w - 8.0).max(10.0),
            ctx.fonts,
        );
        if fitted.width > 0.0 {
            let s_idx = ctx.primitives.len();
            push_centered_runs(
                ctx.primitives,
                fitted,
                pill_rect.x + pill_rect.width / 2.0,
                pill_rect.y + pill_rect.height * 0.5 + TECH_SIZE * 0.34,
                Style {
                    size: TECH_SIZE,
                    weight: 500,
                    color: b_style.text,
                },
            );
            record_text_boxes(ctx.primitives, s_idx, ctx.placed_texts);
            *ctx.min_font_px = (*ctx.min_font_px).min(TECH_SIZE);
        }
        by += TECH_H + 6.0;
    }

    if let Some(mut descr) = card.descr_layout {
        let s_idx = ctx.primitives.len();
        if el.kind.is_person() {
            push_centered_multiline(ctx.primitives, descr.primitives, rect.x + pad_x, by, text_w);
        } else {
            translate(&mut descr.primitives, rect.x + pad_x, by);
            ctx.primitives.extend(descr.primitives);
        }
        record_text_boxes(ctx.primitives, s_idx, ctx.placed_texts);
    }

    let node_id = unique_hit_id(ctx.used_ids, &el.alias);
    ctx.hit_regions.push(make_hit_region(
        node_id,
        &el.label,
        rect,
        el.source_range.clone(),
    ));
    ctx.alias_rects.insert(el.alias.clone(), (rect, 0.));
}

/// C4 关系统一交给共享正交布线引擎：边界作为容器（只对端点祖先开放），元素卡片
/// 作为硬障碍，边界标题等文字作为软障碍。
#[allow(clippy::too_many_arguments)]
fn render_c4_relations(
    diagram: &C4Diagram,
    alias_rects: &HashMap<String, (Rect, f64)>,
    canvas_w: f64,
    canvas_h: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    placed_texts: &mut Vec<Rect>,
    min_font_px: &mut f64,
) {
    let boundaries: HashSet<&str> = diagram
        .boundaries
        .iter()
        .map(|b| b.alias.as_str())
        .collect();
    let mut index: HashMap<&str, usize> = HashMap::new();
    let mut nodes: Vec<RouteNode> = Vec::new();
    // 元素与边界按源码顺序登记，保证路由输入确定。
    for alias in diagram
        .elements
        .iter()
        .map(|el| el.alias.as_str())
        .chain(diagram.boundaries.iter().map(|b| b.alias.as_str()))
    {
        if index.contains_key(alias) {
            continue;
        }
        if let Some(&(rect, header)) = alias_rects.get(alias) {
            index.insert(alias, nodes.len());
            nodes.push(RouteNode {
                rect,
                shape: Shape::Rounded,
                container: boundaries.contains(alias),
                header,
            });
        }
    }
    let edges: Vec<CardEdge> = diagram
        .relations
        .iter()
        .enumerate()
        .filter_map(|(edge_idx, rel)| {
            let from = *index.get(rel.from.as_str())?;
            let to = *index.get(rel.to.as_str())?;
            let pill_text = relation_caption(rel);
            let (start, end) = match rel.direction {
                C4RelDirection::Bi => (Marker::Arrow, Marker::Arrow),
                C4RelDirection::Back => (Marker::Arrow, Marker::None),
                _ => (Marker::None, Marker::Arrow),
            };
            Some(CardEdge {
                id: edge_idx,
                from,
                to,
                from_port: PortRule::Auto,
                to_port: PortRule::Auto,
                label: (!pill_text.is_empty()).then_some(pill_text),
                source_range: rel.source_range.clone(),
                label_range: (!rel.label.is_empty() || rel.tech.is_some())
                    .then(|| rel.source_range.clone()),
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
        16.0,
        theme,
        fonts,
        min_font_px,
    );
}
