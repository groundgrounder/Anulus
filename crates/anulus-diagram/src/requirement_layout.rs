//! Mermaid `requirementDiagram`（需求追踪图）响应式布局引擎。

use crate::chart_layout::{
    CardEdge, balanced_rows, bounding_rect, count_overlaps, edge_text, fit_text, make_hit_region,
    pill_height, primitives_overflow_x, push_centered_multiline, push_centered_runs, push_runs,
    record_text_boxes, route_card_edges, unique_hit_id, wrap_multiline,
};
use crate::graph_router::engine::{PortRule, RouteNode};
use crate::requirement::{
    RequirementDiagram, RequirementElement, RequirementItem, RequirementKind, RequirementRelKind,
    RequirementRisk,
};
use crate::shape::outline as shape_outline;
use crate::text::{Style, TextLayout, translate};
use crate::theme::{Accent, CARD_STROKE_WIDTH, DiagramTheme};
use crate::{
    EdgeLine, FontMetrics, LayoutError, LayoutOptions, Marker, Metrics, Primitive, Rect, Scene,
    Shape,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const STEREO_SIZE: f64 = 10.4;
const NAME_SIZE: f64 = 13.4;
const NAME_LINE_H: f64 = 18.0;
const BODY_SIZE: f64 = 11.6;
const BODY_LINE_H: f64 = 16.2;
const BADGE_SIZE: f64 = 10.0;
const BADGE_H: f64 = 18.0;
const MIN_CARD_W: f64 = 180.0;
const COL_GAP: f64 = 18.0;

enum ReqNode<'a> {
    Req(&'a RequirementItem),
    Elem(&'a RequirementElement),
}

impl<'a> ReqNode<'a> {
    fn name(&self) -> &'a str {
        match self {
            Self::Req(r) => &r.name,
            Self::Elem(e) => &e.name,
        }
    }

    fn source_range(&self) -> Range<usize> {
        match self {
            Self::Req(r) => r.source_range.clone(),
            Self::Elem(e) => e.source_range.clone(),
        }
    }

    fn accent(&self) -> Accent {
        match self {
            Self::Req(r) => match r.kind {
                RequirementKind::DesignConstraint => Accent::Indigo,
                RequirementKind::PerformanceRequirement => Accent::Amber,
                _ => Accent::Blue,
            },
            Self::Elem(_) => Accent::Teal,
        }
    }

    fn stereotype(&self) -> &'static str {
        match self {
            Self::Req(r) => r.kind.stereotype(),
            Self::Elem(_) => "«Element»",
        }
    }
}

struct PreparedCard<'a> {
    node: ReqNode<'a>,
    accent: Accent,
    header_h: f64,
    name_layout: TextLayout,
    risk_badge: Option<(RequirementRisk, f64)>,
    body_lines: Vec<TextLayout>,
    total_h: f64,
}

pub fn layout_requirement(
    diagram: &RequirementDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.requirements.is_empty() && diagram.elements.is_empty() {
        return Err(LayoutError(
            "Requirement diagram has no requirements or elements".into(),
        ));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 22.0 } else { SIDE };
    let has_rels = !diagram.relations.is_empty();
    let side_gutter = if has_rels && width >= 360.0 {
        14.0
    } else {
        0.0
    };
    let content_x = side + side_gutter;
    let inner_w = (width - 2.0 * content_x).max(72.0);

    // 1. 汇总全部节点并按关系做迭代拓扑分层（自动破环）
    let mut nodes: Vec<ReqNode<'_>> = Vec::new();
    for req in &diagram.requirements {
        nodes.push(ReqNode::Req(req));
    }
    for el in &diagram.elements {
        nodes.push(ReqNode::Elem(el));
    }
    let name_to_idx: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name(), i))
        .collect();

    let mut layers = assign_layers(&nodes, diagram, &name_to_idx);
    order_layers(&mut layers, diagram, &name_to_idx);

    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_texts: Vec<Rect> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut card_rects: HashMap<String, (Rect, usize)> = HashMap::new(); // name -> (rect, visual_row)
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

    let col_gap = if inner_w < 260.0 {
        8.0
    } else if has_rels {
        COL_GAP + 10.0
    } else {
        COL_GAP
    };
    let max_cols = ((inner_w + col_gap) / (MIN_CARD_W + col_gap))
        .floor()
        .max(1.0) as usize;

    // 将每一拓扑层拆分为适配宽度的视觉行
    let mut visual_rows: Vec<Vec<usize>> = Vec::new();
    for layer in layers {
        let counts = balanced_rows(layer.len(), max_cols);
        let mut cursor = 0;
        for c in counts {
            visual_rows.push(layer[cursor..cursor + c].to_vec());
            cursor += c;
        }
    }

    // 窄宽按相邻行实际跨越边与标签高度局部计算行距，避免单个最坏折行标签全局撑爆无关行距。
    let row_of_node: HashMap<usize, usize> = visual_rows
        .iter()
        .enumerate()
        .flat_map(|(r, row)| row.iter().map(move |&idx| (idx, r)))
        .collect();
    let row_gaps: Vec<f64> = (0..visual_rows.len().saturating_sub(1))
        .map(|row_idx| {
            if !has_rels {
                return 16.0;
            }
            if width >= 320.0 {
                return 70.0;
            }
            let mut direct_count = 0usize;
            let mut direct_max_h = 0.0_f64;
            let mut cross_count = 0usize;
            for rel in &diagram.relations {
                let (Some(&a), Some(&b)) = (
                    name_to_idx.get(rel.from.as_str()),
                    name_to_idx.get(rel.to.as_str()),
                ) else {
                    continue;
                };
                let (Some(&ra), Some(&rb)) = (row_of_node.get(&a), row_of_node.get(&b)) else {
                    continue;
                };
                let (lo, hi) = (ra.min(rb), ra.max(rb));
                if lo == row_idx && hi == row_idx + 1 {
                    let h = pill_height(&edge_text(rel.kind.label(), width, theme, fonts));
                    direct_max_h = direct_max_h.max(h);
                    direct_count += 1;
                } else if lo <= row_idx && hi > row_idx {
                    cross_count += 1;
                }
            }
            if direct_count >= 2 {
                (direct_max_h + 32.0).clamp(46.0, 68.0)
            } else if direct_count == 1 {
                (direct_max_h + 22.0).clamp(38.0, 56.0)
            } else if cross_count > 0 {
                34.0
            } else {
                22.0
            }
        })
        .collect();

    let mut max_row_cols = 1usize;
    for (row_idx, row_nodes) in visual_rows.iter().enumerate() {
        let count = row_nodes.len();
        max_row_cols = max_row_cols.max(count);
        let card_w = ((inner_w - col_gap * count.saturating_sub(1) as f64) / count as f64)
            .clamp(60.0, 340.0);
        let total_row_w = card_w * count as f64 + col_gap * count.saturating_sub(1) as f64;
        let row_x = content_x + ((inner_w - total_row_w) / 2.0).max(0.0);

        let prepared: Vec<PreparedCard<'_>> = row_nodes
            .iter()
            .map(|&idx| prepare_card(&nodes[idx], card_w, theme, fonts, &mut min_font_px))
            .collect();
        let row_h = prepared.iter().map(|c| c.total_h).fold(0.0_f64, f64::max);

        for (local_i, card) in prepared.into_iter().enumerate() {
            let cx = row_x + local_i as f64 * (card_w + col_gap);
            let rect = Rect {
                x: cx,
                y,
                width: card_w,
                height: row_h,
            };
            let name = card.node.name().to_owned();
            render_card(
                card,
                rect,
                theme,
                fonts,
                &mut primitives,
                &mut hit_regions,
                &mut placed_texts,
                &mut used_ids,
                &mut min_font_px,
            );
            card_rects.insert(name, (rect, row_idx));
        }

        y += row_h;
        if let Some(&gap) = row_gaps.get(row_idx) {
            y += gap;
        }
    }

    let height = y + side;

    // 绘制需求追踪关系与圆角胶囊标签
    render_relations(
        diagram,
        &nodes,
        &card_rects,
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
            columns: max_row_cols,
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
            diagram_kind: "requirement".into(),
        },
    })
}

fn assign_layers(
    nodes: &[ReqNode<'_>],
    diagram: &RequirementDiagram,
    name_to_idx: &HashMap<&str, usize>,
) -> Vec<Vec<usize>> {
    let n = nodes.len();
    let mut adj = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for rel in &diagram.relations {
        let (Some(&a), Some(&b)) = (
            name_to_idx.get(rel.from.as_str()),
            name_to_idx.get(rel.to.as_str()),
        ) else {
            continue;
        };
        if a == b {
            continue;
        }
        let (u, v) = if rel.reversed { (b, a) } else { (a, b) };
        adj[u].push(v);
        indeg[v] += 1;
    }

    let mut layer = vec![0usize; n];
    let mut queue: VecDeque<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut visited = vec![false; n];
    let mut order = Vec::with_capacity(n);

    while order.len() < n {
        if queue.is_empty() {
            // 破环：选取最小未访问节点
            if let Some(next) = (0..n).find(|&i| !visited[i]) {
                queue.push_back(next);
            } else {
                break;
            }
        }
        while let Some(u) = queue.pop_front() {
            if visited[u] {
                continue;
            }
            visited[u] = true;
            order.push(u);
            for &v in &adj[u] {
                if !visited[v] {
                    layer[v] = layer[v].max(layer[u] + 1);
                    indeg[v] = indeg[v].saturating_sub(1);
                    if indeg[v] == 0 {
                        queue.push_back(v);
                    }
                }
            }
        }
    }

    // 无关系时，需求置上层、元素置下层以保持工程规范层次感
    if diagram.relations.is_empty()
        && !diagram.requirements.is_empty()
        && !diagram.elements.is_empty()
    {
        for (i, node) in nodes.iter().enumerate() {
            if matches!(node, ReqNode::Elem(_)) {
                layer[i] = 1;
            }
        }
    }

    let max_layer = layer.iter().copied().max().unwrap_or(0);
    let mut buckets = vec![Vec::new(); max_layer + 1];
    for (i, &l) in layer.iter().enumerate() {
        buckets[l].push(i);
    }
    buckets.into_iter().filter(|b| !b.is_empty()).collect()
}

/// 同层重心排序与小规模交叉最小化：按上下层连接关系调整每层内节点顺序，
/// 减少跨列斜穿与外侧线束堆积。
fn order_layers(
    layers: &mut [Vec<usize>],
    diagram: &RequirementDiagram,
    name_to_idx: &HashMap<&str, usize>,
) {
    let n = layers.iter().map(Vec::len).sum::<usize>();
    if layers.len() <= 1 || n == 0 {
        return;
    }
    let mut layer_of = vec![0usize; n];
    for (l, row) in layers.iter().enumerate() {
        for &node in row {
            layer_of[node] = l;
        }
    }
    let edges: Vec<(usize, usize)> = diagram
        .relations
        .iter()
        .filter_map(|rel| {
            let a = *name_to_idx.get(rel.from.as_str())?;
            let b = *name_to_idx.get(rel.to.as_str())?;
            if a == b || layer_of[a] == layer_of[b] {
                return None;
            }
            Some(if layer_of[a] < layer_of[b] {
                (a, b)
            } else {
                (b, a)
            })
        })
        .collect();
    if edges.is_empty() {
        return;
    }

    // 按居中行坐标（与实际水平居中卡片槽位等比）评估水平重心与跨层交叉。
    let centered_positions = |rows: &[Vec<usize>]| -> Vec<f64> {
        let mut pos = vec![0.0; n];
        for row in rows {
            let half = (row.len().saturating_sub(1) as f64) * 0.5;
            for (i, &node) in row.iter().enumerate() {
                pos[node] = i as f64 - half;
            }
        }
        pos
    };

    // 四轮上下双向重心扫描。
    for _ in 0..4 {
        for l in 1..layers.len() {
            let pos = centered_positions(layers);
            let mut scored: Vec<(f64, usize)> = layers[l]
                .iter()
                .map(|&node| {
                    let mut sum = 0.0;
                    let mut cnt = 0usize;
                    for &(u, v) in &edges {
                        if v == node && layer_of[u] < l {
                            sum += pos[u];
                            cnt += 1;
                        }
                    }
                    let score = if cnt > 0 { sum / cnt as f64 } else { pos[node] };
                    (score, node)
                })
                .collect();
            scored.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            layers[l] = scored.into_iter().map(|(_, node)| node).collect();
        }
        for l in (0..layers.len() - 1).rev() {
            let pos = centered_positions(layers);
            let mut scored: Vec<(f64, usize)> = layers[l]
                .iter()
                .map(|&node| {
                    let mut sum = 0.0;
                    let mut cnt = 0usize;
                    for &(u, v) in &edges {
                        if u == node && layer_of[v] > l {
                            sum += pos[v];
                            cnt += 1;
                        }
                    }
                    let score = if cnt > 0 { sum / cnt as f64 } else { pos[node] };
                    (score, node)
                })
                .collect();
            scored.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            layers[l] = scored.into_iter().map(|(_, node)| node).collect();
        }
    }

    // 有界枚举每层排列（节点数 <= 5、组合 <= 512），同时最小化跨层交叉与水平跨度。
    let score_layout = |rows: &[Vec<usize>]| -> (usize, usize) {
        let pos = centered_positions(rows);
        let mut crossings = 0usize;
        let mut span = 0.0_f64;
        for (i, &(u1, v1)) in edges.iter().enumerate() {
            let (x1a, y1a) = (pos[u1], layer_of[u1] as f64);
            let (x1b, y1b) = (pos[v1], layer_of[v1] as f64);
            span += (x1a - x1b).abs();
            for &(u2, v2) in &edges[i + 1..] {
                if u1 == u2 || u1 == v2 || v1 == u2 || v1 == v2 {
                    continue;
                }
                let (x2a, y2a) = (pos[u2], layer_of[u2] as f64);
                let (x2b, y2b) = (pos[v2], layer_of[v2] as f64);
                if y1b <= y2a || y2b <= y1a {
                    continue;
                }
                let o = |ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64| {
                    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
                };
                let o1 = o(x1a, y1a, x1b, y1b, x2a, y2a);
                let o2 = o(x1a, y1a, x1b, y1b, x2b, y2b);
                let o3 = o(x2a, y2a, x2b, y2b, x1a, y1a);
                let o4 = o(x2a, y2a, x2b, y2b, x1b, y1b);
                if (o1 > 1e-6 && o2 < -1e-6 || o1 < -1e-6 && o2 > 1e-6)
                    && (o3 > 1e-6 && o4 < -1e-6 || o3 < -1e-6 && o4 > 1e-6)
                {
                    crossings += 1;
                }
            }
        }
        (crossings, (span * 1000.0).round() as usize)
    };

    let mut variants: Vec<(usize, Vec<Vec<usize>>)> = Vec::new();
    let mut combos = 1usize;
    for (l, row) in layers.iter().enumerate() {
        if !(2..=5).contains(&row.len()) {
            continue;
        }
        let mut perm = row.clone();
        perm.sort_unstable();
        let mut perms = Vec::new();
        loop {
            perms.push(perm.clone());
            let Some(i) = (0..perm.len() - 1).rev().find(|&i| perm[i] < perm[i + 1]) else {
                break;
            };
            let j = (i + 1..perm.len())
                .rev()
                .find(|&j| perm[j] > perm[i])
                .unwrap();
            perm.swap(i, j);
            perm[i + 1..].reverse();
        }
        if combos.saturating_mul(perms.len()) > 512 {
            break;
        }
        combos *= perms.len();
        variants.push((l, perms));
    }
    if !variants.is_empty() {
        let mut best = layers.to_vec();
        let mut best_score = score_layout(&best);
        let mut trial = layers.to_vec();
        for mut choice in 0..combos {
            for (l, perms) in &variants {
                trial[*l] = perms[choice % perms.len()].clone();
                choice /= perms.len();
            }
            let s = score_layout(&trial);
            if s < best_score {
                best_score = s;
                best = trial.clone();
            }
        }
        layers.clone_from_slice(&best);
    }
}

fn prepare_card<'a>(
    node: &ReqNode<'a>,
    card_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) -> PreparedCard<'a> {
    let accent = node.accent();
    let pad_x = if card_w < 140.0 { 8.0 } else { 12.0 };
    let text_w = (card_w - pad_x * 2.0).max(24.0);

    let risk_badge = match node {
        ReqNode::Req(r) => r.risk.map(|risk| {
            let m = fonts.measure(risk.label(), BADGE_SIZE, 600);
            (risk, (m.width + 12.0).min(text_w * 0.48))
        }),
        ReqNode::Elem(_) => None,
    };

    let display_name = crate::wikilink::display(node.name());
    let name_size = if card_w < 140.0 { 11.8 } else { NAME_SIZE };
    let name_line_h = if card_w < 140.0 { 15.8 } else { NAME_LINE_H };
    let name_layout = wrap_multiline(
        &display_name,
        Style {
            size: name_size,
            weight: 600,
            color: theme.text,
        },
        text_w,
        name_line_h,
        fonts,
    );
    *min_font_px = (*min_font_px).min(name_size);

    let header_h = 8.0 + 16.0 + 4.0 + name_layout.height + 8.0;

    let mut body_lines = Vec::new();
    let body_size = if card_w < 140.0 { 10.6 } else { BODY_SIZE };
    let body_line_h = if card_w < 140.0 { 14.4 } else { BODY_LINE_H };
    let mut push_field = |prefix: &str, val: &str, color: crate::Color| {
        let content = format!("{prefix}: {val}");
        let laid = wrap_multiline(
            &content,
            Style {
                size: body_size,
                weight: 400,
                color,
            },
            text_w,
            body_line_h,
            fonts,
        );
        body_lines.push(laid);
        *min_font_px = (*min_font_px).min(body_size);
    };

    match node {
        ReqNode::Req(r) => {
            if let Some(id) = &r.id {
                push_field("ID", id, theme.text_secondary);
            }
            if let Some(text) = &r.text {
                push_field("Text", text, theme.text);
            }
            if let Some(vm) = r.verify_method {
                push_field("Verify", vm.label(), theme.text_secondary);
            }
        }
        ReqNode::Elem(e) => {
            if let Some(ty) = &e.element_type {
                push_field("Type", ty, theme.text_secondary);
            }
            if let Some(doc) = &e.doc_ref {
                push_field("DocRef", doc, theme.text_muted);
            }
        }
    }

    let body_h: f64 = if body_lines.is_empty() {
        10.0
    } else {
        10.0 + body_lines.iter().map(|l| l.height).sum::<f64>()
            + 5.0 * body_lines.len().saturating_sub(1) as f64
            + 10.0
    };

    PreparedCard {
        node: match node {
            ReqNode::Req(r) => ReqNode::Req(r),
            ReqNode::Elem(e) => ReqNode::Elem(e),
        },
        accent,
        header_h,
        name_layout,
        risk_badge,
        body_lines,
        total_h: header_h + body_h,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    mut card: PreparedCard<'_>,
    rect: Rect,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<crate::HitRegion>,
    placed_texts: &mut Vec<Rect>,
    used_ids: &mut HashSet<String>,
    min_font_px: &mut f64,
) {
    let style = theme.accent_card(card.accent);
    theme.push_card_shadow(primitives, rect, Shape::Rounded);
    let outline = shape_outline(Shape::Rounded, rect);
    primitives.push(Primitive::GraphShape {
        rect: bounding_rect(&outline),
        shape: Shape::Rounded,
        outline,
        details: Vec::new(),
        fill: style.fill,
        stroke: style.stroke,
        stroke_width: CARD_STROKE_WIDTH,
    });
    DiagramTheme::push_card_header_band(
        primitives,
        rect,
        card.header_h,
        style.header_fill,
        style.divider,
    );

    let pad_x = if rect.width < 140.0 { 8.0 } else { 12.0 };
    let mut stereo_max_w = (rect.width - pad_x * 2.0).max(16.0);

    // 风险语义微徽章（右对齐在表头首行）
    if let Some((risk, badge_w)) = card.risk_badge
        && rect.width >= 110.0
        && badge_w >= 26.0
    {
        let badge_accent = match risk {
            RequirementRisk::High => Accent::Rose,
            RequirementRisk::Medium => Accent::Amber,
            RequirementRisk::Low => Accent::Emerald,
        };
        let b_style = theme.badge(badge_accent);
        let badge_rect = Rect {
            x: rect.x + rect.width - pad_x - badge_w,
            y: rect.y + 7.0,
            width: badge_w,
            height: BADGE_H,
        };
        DiagramTheme::push_badge(primitives, badge_rect, BADGE_H / 2.0, b_style);
        let fitted = fit_text(
            risk.label(),
            BADGE_SIZE,
            600,
            (badge_w - 8.0).max(10.0),
            fonts,
        );
        if fitted.width > 0.0 {
            let start_idx = primitives.len();
            push_centered_runs(
                primitives,
                fitted,
                badge_rect.x + badge_rect.width / 2.0,
                badge_rect.y + badge_rect.height * 0.5 + BADGE_SIZE * 0.34,
                Style {
                    size: BADGE_SIZE,
                    weight: 600,
                    color: b_style.text,
                },
            );
            record_text_boxes(primitives, start_idx, placed_texts);
            *min_font_px = (*min_font_px).min(BADGE_SIZE);
        }
        stereo_max_w = (stereo_max_w - badge_w - 6.0).max(12.0);
    }

    // 表头构造型
    let stereo_m = fit_text(
        card.node.stereotype(),
        STEREO_SIZE,
        600,
        stereo_max_w,
        fonts,
    );
    if stereo_m.width > 0.0 {
        let start_idx = primitives.len();
        push_runs(
            primitives,
            stereo_m.runs,
            rect.x + pad_x,
            rect.y + 8.0 + STEREO_SIZE * 0.95,
            STEREO_SIZE,
            600,
            theme.accent_ink(card.accent),
        );
        record_text_boxes(primitives, start_idx, placed_texts);
        *min_font_px = (*min_font_px).min(STEREO_SIZE);
    }

    // 表头名称
    let start_idx = primitives.len();
    translate(
        &mut card.name_layout.primitives,
        rect.x + pad_x,
        rect.y + 28.0,
    );
    primitives.extend(card.name_layout.primitives);
    record_text_boxes(primitives, start_idx, placed_texts);

    // 正文字段
    let mut by = rect.y + card.header_h + 10.0;
    for mut line_layout in card.body_lines {
        let h = line_layout.height;
        let s_idx = primitives.len();
        translate(&mut line_layout.primitives, rect.x + pad_x, by);
        primitives.extend(line_layout.primitives);
        record_text_boxes(primitives, s_idx, placed_texts);
        by += h + 5.0;
    }

    let node_id = unique_hit_id(used_ids, card.node.name());
    hit_regions.push(make_hit_region(
        node_id,
        card.node.name(),
        rect,
        card.node.source_range(),
    ));
}

/// 需求追踪关系交给共享正交布线引擎：多层跨行与同行多关系各走独立泳道，标签
/// 按真实折线避让卡片、文字与其它连线。
#[allow(clippy::too_many_arguments)]
fn render_relations(
    diagram: &RequirementDiagram,
    nodes_in_order: &[ReqNode<'_>],
    card_rects: &HashMap<String, (Rect, usize)>,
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
    for node in nodes_in_order {
        let name = node.name();
        if index.contains_key(name) {
            continue;
        }
        if let Some(&(rect, _)) = card_rects.get(name) {
            index.insert(name, nodes.len());
            nodes.push(RouteNode {
                rect,
                shape: Shape::Rounded,
                container: false,
                header: 0.0,
            });
        }
    }
    let edges: Vec<CardEdge> = diagram
        .relations
        .iter()
        .enumerate()
        .filter_map(|(edge_idx, rel)| {
            let line = match rel.kind {
                RequirementRelKind::Traces
                | RequirementRelKind::Derives
                | RequirementRelKind::Verifies => EdgeLine::Dotted,
                _ => EdgeLine::Solid,
            };
            let (start, end) = if rel.reversed {
                (Marker::Arrow, Marker::None)
            } else {
                (Marker::None, Marker::Arrow)
            };
            Some(CardEdge {
                id: edge_idx,
                from: *index.get(rel.from.as_str())?,
                to: *index.get(rel.to.as_str())?,
                from_port: PortRule::Auto,
                to_port: PortRule::Auto,
                label: Some(rel.kind.label().to_owned()),
                source_range: rel.source_range.clone(),
                label_range: Some(rel.source_range.clone()),
                line,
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
