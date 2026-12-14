//! 类图的三段式卡片、命名空间分组与关系端点矢量。

use crate::class::*;
use crate::graph_router::{
    Routes,
    packing::{Corridor, Pill, markers},
    route_uml,
};
use crate::text::TextLayout;
use crate::theme::{self, DiagramTheme};
use crate::uml::{self, Layer};
use crate::{
    Color, Connector, Edge, EdgeLine, FontMetrics, Graph, HitRegion, LayoutError, LayoutOptions,
    Marker, Metrics, Point, Primitive, Rect, Scene, Shape,
};
use std::ops::Range;
use std::time::Instant;

const NAME_SIZE: f64 = 15.0;
const STEREOTYPE_SIZE: f64 = 12.6;
const MEMBER_SIZE: f64 = 13.2;
const MEMBER_LINE: f64 = 17.5;
const NOTE_SIZE: f64 = 13.0;
const NOTE_LINE: f64 = 17.0;
const NOTE_GAP: f64 = 44.0;
const MIN_CARD: f64 = 132.0;
const MAX_CARD: f64 = 280.0;
const NS_PAD: f64 = 10.0;
const NS_TOP: f64 = 28.0;
const BLOCK_GAP: f64 = 40.0;

struct Cell {
    layer: Layer,
    /// 卡片在 cell 内的矩形；类命中区域使用它。
    rect: Rect,
    notes: Vec<(Rect, Range<usize>, String)>,
}

impl Cell {
    fn size(&self) -> (f64, f64) {
        (self.layer.width, self.layer.height)
    }
}

struct Layout<'a> {
    diagram: &'a ClassDiagram,
    fonts: &'a mut dyn FontMetrics,
    theme: DiagramTheme,
    next_path: usize,
    label_limit: f64,
}

fn text_width(text: &TextLayout) -> f64 {
    uml::text_width(text)
}

impl Layout<'_> {
    fn text(
        &mut self,
        text: &str,
        max_width: f64,
        size: f64,
        weight: u16,
        color: Color,
        line_height: f64,
    ) -> TextLayout {
        uml::text_block(
            text,
            max_width,
            size,
            weight,
            color,
            line_height,
            self.fonts,
        )
    }

    fn style(&self, class: &ClassNode) -> Option<&crate::Style> {
        class
            .class
            .as_ref()
            .and_then(|name| self.diagram.class_defs.get(name))
    }

    fn card(&mut self, class: &ClassNode, limit: f64) -> (Layer, Rect) {
        let style = self.style(class);
        let card = self.theme.uml_card(style);
        let limit = limit.clamp(72.0, MAX_CARD);
        let card_pad = if limit < 120.0 { 8.0 } else { uml::CARD_PAD };
        let text_limit = (limit - 2.0 * card_pad).max(48.0);
        let stereotype = class
            .stereotype
            .as_ref()
            .map(|stereotype| format!("«{stereotype}»"));
        let stereotype_text = self.text(
            stereotype.as_deref().unwrap_or(""),
            text_limit,
            STEREOTYPE_SIZE,
            500,
            self.theme.text_muted,
            15.0,
        );
        let name = self.text(
            &crate::wikilink::display(&class.label),
            text_limit,
            NAME_SIZE,
            600,
            card.text,
            19.0,
        );
        let fields = class
            .fields
            .iter()
            .map(|member| {
                self.text(
                    &member.text,
                    text_limit,
                    MEMBER_SIZE,
                    400,
                    card.text,
                    MEMBER_LINE,
                )
            })
            .collect::<Vec<_>>();
        let methods = class
            .methods
            .iter()
            .map(|member| {
                self.text(
                    &member.text,
                    text_limit,
                    MEMBER_SIZE,
                    400,
                    card.text,
                    MEMBER_LINE,
                )
            })
            .collect::<Vec<_>>();
        let mut natural = text_width(&name).max(text_width(&stereotype_text));
        for block in fields.iter().chain(methods.iter()) {
            natural = natural.max(text_width(block));
        }
        let width = (natural + 2.0 * card_pad).clamp(MIN_CARD.min(limit), limit);
        let mut y = 7.0;
        if stereotype_text.height > 0.0 {
            y += stereotype_text.height;
        }
        let name_top = y;
        y += name.height.max(20.0);
        let header = y + 8.0;
        let section_height = |blocks: &[TextLayout]| {
            if blocks.is_empty() {
                0.0
            } else {
                6.0 + blocks.iter().map(|block| block.height + 2.0).sum::<f64>() + 4.0
            }
        };
        let fields_height = section_height(&fields);
        let methods_height = section_height(&methods);
        let has_members = !fields.is_empty() || !methods.is_empty();
        let height = header + fields_height + methods_height + 1.0;
        let card_rect = Rect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let mut layer = Layer {
            width,
            height,
            ..Layer::default()
        };
        self.theme
            .push_card_shadow(&mut layer.primitives, card_rect, Shape::Rounded);
        layer.shape(
            card_rect,
            Shape::Rounded,
            card.fill,
            card.stroke,
            theme::CARD_STROKE_WIDTH,
        );
        if has_members {
            DiagramTheme::push_card_header_band(
                &mut layer.primitives,
                card_rect,
                header,
                card.header_fill,
                card.divider,
            );
        }
        if stereotype_text.height > 0.0 {
            layer.text(stereotype_text, card_pad, 7.0);
        }
        layer.text(name, card_pad, name_top);
        let mut top = header;
        let mut first_section = true;
        for blocks in [&fields, &methods] {
            if blocks.is_empty() {
                continue;
            }
            if !first_section {
                layer.rule(
                    Point { x: 0.65, y: top },
                    Point {
                        x: width - 0.65,
                        y: top,
                    },
                    card.divider,
                );
            }
            first_section = false;
            top += 6.0;
            for block in blocks {
                layer.text(block.clone(), card_pad, top);
                top += block.height + 2.0;
            }
            top += 4.0;
        }
        (layer, card_rect)
    }

    fn cell(&mut self, class: &ClassNode, notes: &[(usize, &ClassNote)], limit: f64) -> Cell {
        let (card, rect) = self.card(class, limit);
        if notes.is_empty() {
            let mut layer = card;
            layer.width = rect.width;
            layer.height = rect.height;
            let link = crate::wikilink::extract(&class.label);
            layer.hit_with_link(
                format!("class-{}", class.id),
                crate::wikilink::display(&class.label).into_owned(),
                rect,
                class.source_range.clone(),
                link.as_ref(),
            );
            return Cell {
                layer,
                rect,
                notes: Vec::new(),
            };
        }
        let note_gap = if limit < 120.0 { 26.0 } else { NOTE_GAP };
        let space = limit - rect.width - note_gap;
        let beside = space >= 96.0;
        let note_limit = if beside {
            space.min(168.0)
        } else {
            (limit - 2.0 * uml::CARD_PAD).clamp(72.0, 168.0)
        };
        let mut prepared = Vec::new();
        for &(index, note) in notes {
            let text = self.text(
                &note.text,
                note_limit - 2.0 * uml::CARD_PAD,
                NOTE_SIZE,
                400,
                self.theme.note_text,
                NOTE_LINE,
            );
            let width = (text_width(&text) + 2.0 * uml::CARD_PAD)
                .max(64.0)
                .min(note_limit);
            let height = text.height.max(NOTE_LINE) + 16.0;
            prepared.push((index, note, text, width, height));
        }
        let note_width = prepared
            .iter()
            .map(|(_, _, _, width, _)| *width)
            .fold(0.0, f64::max);
        let note_height = prepared
            .iter()
            .map(|(_, _, _, _, height)| *height)
            .sum::<f64>()
            + note_gap * prepared.len().saturating_sub(1) as f64;
        let (width, height, card_at) = if beside {
            let height = rect.height.max(note_height);
            (
                rect.width + note_gap + note_width,
                height,
                Point {
                    x: 0.0,
                    y: (height - rect.height) / 2.0,
                },
            )
        } else {
            (
                rect.width.max(note_width),
                rect.height + note_gap + note_height,
                Point {
                    x: ((rect.width.max(note_width)) - rect.width) / 2.0,
                    y: 0.0,
                },
            )
        };
        let mut layer = Layer {
            width,
            height,
            ..Layer::default()
        };
        layer.append(card, card_at.x, card_at.y);
        let card_rect = uml::offset_rect(rect, card_at);
        let link = crate::wikilink::extract(&class.label);
        layer.hit_with_link(
            format!("class-{}", class.id),
            crate::wikilink::display(&class.label).into_owned(),
            card_rect,
            class.source_range.clone(),
            link.as_ref(),
        );
        let mut note_rects = Vec::new();
        let mut y = if beside {
            (height - note_height) / 2.0
        } else {
            card_rect.y + card_rect.height + note_gap
        };
        for (index, note, text, note_width, note_height) in prepared {
            let x = if beside {
                card_rect.x + card_rect.width + note_gap
            } else {
                (width - note_width) / 2.0
            };
            let rect = Rect {
                x,
                y,
                width: note_width,
                height: note_height,
            };
            self.theme
                .push_card_shadow(&mut layer.primitives, rect, Shape::Rounded);
            layer.shape(
                rect,
                Shape::Rounded,
                self.theme.note_fill,
                self.theme.note_stroke,
                theme::CARD_STROKE_WIDTH,
            );
            layer.text(text, rect.x + uml::CARD_PAD, rect.y + 8.0);
            layer.hit(
                format!("note-{index}"),
                note.text.clone(),
                rect,
                note.source_range.clone(),
            );
            note_rects.push((rect, note.source_range.clone(), format!("note-{index}")));
            y += note_height + note_gap;
        }
        Cell {
            layer,
            rect: card_rect,
            notes: note_rects,
        }
    }

    fn dotted(
        &mut self,
        layer: &mut Layer,
        points: Vec<Point>,
        source_range: Range<usize>,
    ) -> usize {
        let edge_id = self.next_path;
        self.next_path += 1;
        layer.primitives.push(Primitive::GraphPath {
            edge_id,
            corner_radius: theme::EDGE_CORNER_RADIUS,
            points,
            source_range,
            label_range: None,
            line: EdgeLine::Dotted,
            start: Marker::None,
            end: Marker::None,
            color: self.theme.edge_reply,
            width: theme::EDGE_WIDTH_SUBTLE,
        });
        edge_id
    }

    fn block(
        &mut self,
        members: &[usize],
        namespace: Option<usize>,
        width: f64,
        canvas_w: f64,
    ) -> Block {
        let narrow = canvas_w < 220.0;
        let ns_pad = if narrow { 6.0 } else { NS_PAD };
        let margin = if namespace.is_some() {
            if narrow { 13.0 } else { 16.0 }
        } else if narrow {
            14.0
        } else {
            uml::SIDE
        };
        let limit = (width - 2.0 * margin).clamp(72.0, MAX_CARD);
        let mut notes = vec![Vec::new(); self.diagram.classes.len()];
        for (index, note) in self.diagram.notes.iter().enumerate() {
            if let Some(target) = note.target {
                notes[target].push((index, note));
            }
        }
        let mut cells = Vec::with_capacity(members.len());
        for &member in members {
            cells.push(self.cell(&self.diagram.classes[member], &notes[member], limit));
        }
        let mut sizes = vec![(0.0, 0.0); self.diagram.classes.len()];
        for (cell, member) in cells.iter().zip(members) {
            sizes[*member] = cell.size();
        }
        let mut label_w: f64 = 0.0;
        let mut label_h: f64 = 0.;
        let mut has_cardinality = false;
        for relation in &self.diagram.relations {
            if !(members.contains(&relation.from) && members.contains(&relation.to)) {
                continue;
            }
            if let Some(label) = relation.label.as_deref().filter(|s| !s.is_empty()) {
                let measured = self.text(
                    label,
                    self.label_limit,
                    13.4,
                    500,
                    self.theme.edge_label_text,
                    16.5,
                );
                label_w = label_w.max(text_width(&measured));
                label_h = label_h.max(measured.height + 6.);
            }
            if relation
                .from_cardinality
                .as_deref()
                .is_some_and(|s| !s.is_empty())
                || relation
                    .to_cardinality
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            {
                has_cardinality = true;
            }
        }
        let label_gap = (
            if label_w > 0.0 || has_cardinality {
                (label_w + if has_cardinality { 64.0 } else { 24.0 }).clamp(56.0, 160.0)
            } else {
                0.0
            },
            if label_w > 0.0 || has_cardinality {
                // 留两端基数与箭头的空间，折行关系名按实际行高撑开。
                if has_cardinality {
                    2.0 * 40.0 + label_h.max(40.)
                } else if narrow {
                    (label_h + 32.).max(58.)
                } else {
                    (label_h + 40.).max(74.)
                }
            } else {
                0.0
            },
        );
        let placement = uml::place_block(
            members,
            self.diagram
                .relations
                .iter()
                .map(|relation| (relation.from, relation.to)),
            &sizes,
            self.diagram.direction,
            width,
            margin,
            label_gap,
        );
        let mut positions = placement.positions;
        let mut width = placement.width;
        let mut height = placement.height;
        let heading = namespace.map(|index| {
            self.text(
                &self.diagram.namespaces[index].id,
                (width - 4.).max(40.),
                13.,
                600,
                self.theme.container_title,
                16.,
            )
        });
        if let Some(text) = &heading {
            let header = NS_TOP.max(text.height + 12.);
            let top_pad = if narrow { 8.0 } else { 12.0 };
            for position in &mut positions {
                position.x += ns_pad;
                position.y += header + top_pad;
            }
            width += 2.0 * ns_pad;
            height += header + top_pad + ns_pad;
        }
        Block {
            members: members.to_vec(),
            cells,
            positions,
            width,
            height,
            namespace,
            heading,
        }
    }

    /// 关系名与端点基数同时分配。返回各边的基数位置，关系名写回路由。
    fn place_relations(
        &mut self,
        routes: &mut Routes,
        label_sizes: &[Option<(f64, f64)>],
        blocked: &[Rect],
        cards: &[Rect],
        canvas: (f64, f64),
    ) -> Vec<Vec<(Rect, TextLayout)>> {
        let mut pills = Vec::new();
        let mut ends = Vec::new();
        for (edge, relation) in self.diagram.relations.iter().enumerate() {
            let path = &routes.paths[edge];
            if let Some((width, height)) = label_sizes[edge] {
                pills.push(Pill {
                    edge,
                    size: (width + 4., height),
                    preferred: routes.labels[edge],
                    endpoint: None,
                });
            }
            for (text, point) in [
                (relation.from_cardinality.as_deref(), path.first()),
                (relation.to_cardinality.as_deref(), path.last()),
            ] {
                if let (Some(text), Some(point)) = (text.filter(|s| !s.is_empty()), point) {
                    let measured = self.text(
                        text,
                        (canvas.0 * 0.28).min(120.),
                        13.4,
                        500,
                        self.theme.text_muted,
                        16.,
                    );
                    pills.push(Pill {
                        edge,
                        size: (text_width(&measured) + 6., measured.height.max(16.) + 4.),
                        endpoint: Some(*point),
                        preferred: None,
                    });
                    ends.push((pills.len() - 1, measured));
                }
            }
        }
        let packed = Corridor {
            canvas,
            paths: &routes.paths,
            obstacles: blocked,
            cards,
        }
        .pack(&pills);
        for (p, &rect) in pills.iter().zip(&packed) {
            if p.endpoint.is_none() {
                routes.labels[p.edge] = Some(rect);
            }
        }
        let mut result = vec![Vec::new(); self.diagram.relations.len()];
        for (i, text) in ends {
            result[pills[i].edge].push((packed[i], text));
        }
        result
    }

    fn marker(&mut self, layer: &mut Layer, port: Point, out: Point, marker: ClassMarker) {
        let perp = Point {
            x: -out.y,
            y: out.x,
        };
        let point = |along: f64, side: f64| Point {
            x: port.x + out.x * along + perp.x * side,
            y: port.y + out.y * along + perp.y * side,
        };
        let color = self.theme.edge;
        let hollow = self.theme.canvas_bg;
        match marker {
            ClassMarker::None => {}
            ClassMarker::Arrow => layer.polygon(
                vec![port, point(8.5, 3.8), point(8.5, -3.8)],
                color,
                color,
                1.0,
            ),
            ClassMarker::Triangle => layer.polygon(
                vec![port, point(12.0, 5.4), point(12.0, -5.4)],
                hollow,
                color,
                theme::EDGE_WIDTH,
            ),
            ClassMarker::DiamondFilled | ClassMarker::DiamondHollow => {
                let fill = if marker == ClassMarker::DiamondFilled {
                    color
                } else {
                    hollow
                };
                layer.polygon(
                    vec![port, point(7.0, 4.6), point(14.0, 0.0), point(7.0, -4.6)],
                    fill,
                    color,
                    theme::EDGE_WIDTH,
                );
            }
        }
    }

    fn global_notes(&mut self, width: f64) -> Layer {
        let notes: Vec<_> = self
            .diagram
            .notes
            .iter()
            .filter(|note| note.target.is_none())
            .collect();
        let mut layer = Layer::default();
        if notes.is_empty() {
            return layer;
        }
        let width = width.min(420.0);
        let mut y = 0.0;
        for note in notes {
            let text = self.text(
                &note.text,
                width - 2.0 * uml::CARD_PAD,
                NOTE_SIZE,
                400,
                self.theme.note_text,
                NOTE_LINE,
            );
            let height = text.height.max(NOTE_LINE) + 16.0;
            let rect = Rect {
                x: 0.0,
                y,
                width,
                height,
            };
            self.theme
                .push_card_shadow(&mut layer.primitives, rect, Shape::Rounded);
            layer.shape(
                rect,
                Shape::Rounded,
                self.theme.note_fill,
                self.theme.note_stroke,
                theme::CARD_STROKE_WIDTH,
            );
            layer.text(text, uml::CARD_PAD, y + 8.0);
            y += height + NOTE_GAP;
        }
        layer.width = width;
        layer.height = y - NOTE_GAP;
        layer
    }
}

struct Block {
    members: Vec<usize>,
    cells: Vec<Cell>,
    positions: Vec<Point>,
    width: f64,
    height: f64,
    namespace: Option<usize>,
    heading: Option<TextLayout>,
}

fn endpoint(points: &[Point], at_start: bool) -> Option<(Point, Point)> {
    if points.len() < 2 {
        return None;
    }
    let (port, next) = if at_start {
        (points[0], points[1])
    } else {
        (points[points.len() - 1], points[points.len() - 2])
    };
    let direction = uml::unit(port, next)?;
    Some((port, direction))
}

fn routing_graph(
    diagram: &ClassDiagram,
    nodes: &[(String, Range<usize>)],
    class_to_node: &[usize],
) -> Graph {
    let edges = diagram
        .relations
        .iter()
        .enumerate()
        .map(|(id, relation)| Edge {
            id,
            from: class_to_node[relation.from],
            to: class_to_node[relation.to],
            source_range: relation.source_range.clone(),
            connector_range: relation.connector_range.clone(),
            label: relation.label.clone(),
            label_range: relation.label_range.clone(),
            connector: Connector {
                line: relation.line,
                ..Connector::default()
            },
            visible: true,
            container: None,
        })
        .collect();
    uml::routing_graph(diagram.direction, nodes, edges)
}

pub fn layout_class(
    diagram: &ClassDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.classes.is_empty() {
        return Err(LayoutError("Class diagram has no classes".into()));
    }
    let theme = DiagramTheme::new(options.theme);
    let narrow = options.width < 220.0;
    let label_limit = if narrow {
        (options.width - 52.0).clamp(76.0, 116.0)
    } else {
        uml::EDGE_LABEL_LIMIT.min(options.width * 0.45)
    };
    let mut layout = Layout {
        diagram,
        fonts,
        theme,
        next_path: 0,
        label_limit,
    };
    let outer_side = if narrow { 10.0 } else { uml::SIDE };
    let ns_pad = if narrow { 6.0 } else { NS_PAD };
    let block_gap = if narrow { 28.0 } else { BLOCK_GAP };
    let inner = (options.width - 2.0 * outer_side).max(options.width.min(140.0));
    let (vertical, _) = uml::axes(diagram.direction);
    let mut groups: Vec<(Option<usize>, Vec<usize>)> = Vec::new();
    if diagram.namespaces.is_empty() {
        groups.push((None, (0..diagram.classes.len()).collect()));
    } else {
        let root: Vec<usize> = diagram
            .classes
            .iter()
            .enumerate()
            .filter(|(_, class)| class.namespace.is_none())
            .map(|(index, _)| index)
            .collect();
        if !root.is_empty() {
            groups.push((None, root));
        }
        for (index, _) in diagram.namespaces.iter().enumerate() {
            let members = diagram
                .classes
                .iter()
                .enumerate()
                .filter(|(_, class)| class.namespace == Some(index))
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if !members.is_empty() {
                groups.push((Some(index), members));
            }
        }
    }
    let count = groups.len().max(1);
    let block_width = if count > 1 && !vertical {
        ((inner - block_gap * (count - 1) as f64) / count as f64)
            .max(168.0)
            .min(inner)
    } else {
        inner
    };
    let mut blocks = Vec::new();
    for (namespace, members) in groups {
        let available = if namespace.is_some() {
            (block_width - 2.0 * ns_pad).max(72.0)
        } else {
            block_width
        };
        blocks.push(layout.block(&members, namespace, available, options.width));
    }
    let rows = |blocks: &[Block]| {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut row = Vec::new();
        let mut width = 0.0;
        for (index, block) in blocks.iter().enumerate() {
            if width > 0.0 && width + block_gap + block.width > inner {
                rows.push(std::mem::take(&mut row));
                width = 0.0;
            }
            width += if width > 0.0 {
                block_gap + block.width
            } else {
                block.width
            };
            row.push(index);
        }
        if !row.is_empty() {
            rows.push(row);
        }
        rows
    };
    let rows = if vertical {
        blocks
            .iter()
            .enumerate()
            .map(|(index, _)| vec![index])
            .collect::<Vec<_>>()
    } else {
        rows(&blocks)
    };
    let content_width = rows
        .iter()
        .map(|row| {
            row.iter().map(|index| blocks[*index].width).sum::<f64>()
                + block_gap * row.len().saturating_sub(1) as f64
        })
        .fold(0.0, f64::max);
    let content_height = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|index| blocks[*index].height)
                .fold(0.0, f64::max)
        })
        .sum::<f64>()
        + block_gap * rows.len().saturating_sub(1) as f64;
    let mut offsets = vec![Point::default(); blocks.len()];
    let mut y = 0.0;
    for row in &rows {
        let width = row.iter().map(|index| blocks[*index].width).sum::<f64>()
            + block_gap * row.len().saturating_sub(1) as f64;
        let height = row
            .iter()
            .map(|index| blocks[*index].height)
            .fold(0.0, f64::max);
        let mut x = (content_width - width) / 2.0;
        for index in row {
            offsets[*index] = Point { x, y };
            x += blocks[*index].width + block_gap;
        }
        y += height + block_gap;
    }
    let title = layout.text(
        diagram.title.as_deref().unwrap_or(""),
        options.width - 2.0 * uml::SIDE,
        16.5,
        600,
        theme.text,
        21.0,
    );
    let title_top = if title.height > 0.0 { 18.0 } else { 0.0 };
    let global_notes = layout.global_notes(inner);
    let content_top = title_top + title.height;
    let height = content_top
        + content_height
        + if global_notes.height > 0.0 {
            NOTE_GAP + 6.0 + global_notes.height
        } else {
            0.0
        };
    let mut scene = Layer {
        width: options.width,
        height,
        ..Layer::default()
    };
    theme.push_canvas(&mut scene.primitives, options.width, height);
    let title_x = (options.width - text_width(&title)).max(0.0) / 2.0;
    let title_width = text_width(&title);
    scene.text(title, title_x, title_top);
    let x_offset = (options.width - content_width) / 2.0;
    let mut namespace_hits = Vec::new();
    let mut namespace_containers = Vec::new();
    let mut titles = Vec::new();
    if content_top > 0. {
        titles.push(Rect {
            width: scene.width,
            height: content_top,
            ..Default::default()
        });
    }
    if global_notes.height > 0. {
        titles.push(Rect {
            x: x_offset,
            y: content_top + content_height + NOTE_GAP + 6.,
            width: global_notes.width,
            height: global_notes.height,
        });
    }
    for (block, offset) in blocks.iter().zip(&offsets) {
        if let (Some(namespace), Some(text)) = (block.namespace, &block.heading) {
            let rect = Rect {
                x: x_offset + offset.x,
                y: content_top + offset.y,
                width: block.width,
                height: block.height,
            };
            scene.primitives.push(Primitive::GraphShape {
                rect,
                shape: Shape::Container,
                outline: crate::shape::outline(Shape::Container, rect),
                details: Vec::new(),
                fill: theme.container_fill,
                stroke: theme.container_stroke,
                stroke_width: theme::CONTAINER_STROKE_WIDTH,
            });
            let header = NS_TOP.max(text.height + 12.);
            DiagramTheme::push_card_header_band(
                &mut scene.primitives,
                rect,
                header,
                theme.container_header_fill,
                theme.divider,
            );
            namespace_containers.push((rect, header));
            let title = Rect {
                x: rect.x + ns_pad + 2.,
                y: rect.y + 6.,
                width: text_width(text),
                height: text.height,
            };
            titles.push(title);
            scene.text(text.clone(), title.x, title.y);
            namespace_hits.push(HitRegion {
                label: diagram.namespaces[namespace].id.clone(),
                prefix: None,
                node_id: format!("namespace-{}", diagram.namespaces[namespace].id),
                rect,
                can_collapse: false,
                collapsed: false,
                source_range: diagram.namespaces[namespace].source_range.clone(),
                link_target: None,
                link_heading: None,
            });
        }
    }
    let mut obstacles = Vec::new();
    let mut nodes = Vec::new();
    let mut pending_notes = Vec::new();
    let mut class_to_node = vec![0; diagram.classes.len()];
    for (block, offset) in blocks.iter().zip(&offsets) {
        for ((cell, position), &member) in
            block.cells.iter().zip(&block.positions).zip(&block.members)
        {
            let at = Point {
                x: x_offset + offset.x + position.x,
                y: content_top + offset.y + position.y,
            };
            class_to_node[member] = obstacles.len();
            obstacles.push((uml::offset_rect(cell.rect, at), Shape::Rounded));
            nodes.push((
                format!("class-{}", diagram.classes[member].id),
                diagram.classes[member].source_range.clone(),
            ));
            for (rect, range, id) in &cell.notes {
                pending_notes.push((
                    member,
                    uml::offset_rect(*rect, at),
                    range.clone(),
                    id.clone(),
                ));
            }
        }
    }
    for (_, rect, range, id) in pending_notes.iter().cloned() {
        obstacles.push((rect, Shape::Rounded));
        nodes.push((id, range));
    }
    let mut graph = routing_graph(diagram, &nodes, &class_to_node);
    // 便签虚线也占用端口与通道，与关系边一起布线。
    for (i, (member, _, range, _)) in pending_notes.iter().enumerate() {
        graph.edges.push(Edge {
            id: graph.edges.len(),
            from: class_to_node[*member],
            to: class_to_node.len() + i,
            source_range: range.clone(),
            connector_range: range.clone(),
            label: None,
            label_range: None,
            connector: Default::default(),
            visible: true,
            container: None,
        });
    }
    let (_, _, accepted) = crate::graph_layout::assign_ranks(&graph);
    let labels: Vec<_> = diagram
        .relations
        .iter()
        .map(|relation| {
            layout.text(
                relation.label.as_deref().unwrap_or(""),
                layout.label_limit,
                13.4,
                500,
                theme.edge_label_text,
                16.5,
            )
        })
        .collect();
    let mut label_sizes: Vec<_> = labels
        .iter()
        .map(|text| (text.height > 0.0).then(|| (text_width(text), text.height + 6.0)))
        .collect();
    label_sizes.resize(graph.edges.len(), None);
    let routes = if graph.edges.is_empty() {
        None
    } else {
        Some(route_uml(
            &graph,
            &obstacles,
            &namespace_containers,
            &titles,
            &accepted,
            (scene.width, scene.height),
            &label_sizes,
        )?)
    };
    let mut edge_layer = Layer::default();
    if let Some(mut routes) = routes {
        for (path, (_, _, range, _)) in routes
            .paths
            .iter()
            .skip(diagram.relations.len())
            .zip(&pending_notes)
        {
            layout.dotted(&mut edge_layer, path.clone(), range.clone());
        }
        let card_rects: Vec<_> = obstacles.iter().map(|(r, _)| *r).collect();
        let mut blocked: Vec<_> = card_rects.clone();
        blocked.extend(
            namespace_containers
                .iter()
                .map(|&(r, height)| Rect { height, ..r }),
        );
        blocked.extend(titles);
        blocked.extend(markers(&routes.paths, 20.0));
        let mut ends = layout.place_relations(
            &mut routes,
            &label_sizes,
            &blocked,
            &card_rects,
            (scene.width, scene.height),
        );
        for (index, relation) in diagram.relations.iter().enumerate() {
            let points = routes.paths[index].clone();
            if points.len() < 2 {
                continue;
            }
            let edge_id = layout.next_path;
            layout.next_path += 1;
            edge_layer.primitives.push(Primitive::GraphPath {
                edge_id,
                corner_radius: theme::EDGE_CORNER_RADIUS,
                points: points.clone(),
                source_range: relation.source_range.clone(),
                label_range: relation.label_range.clone(),
                line: relation.line,
                start: Marker::None,
                end: Marker::None,
                color: theme.edge,
                width: theme::EDGE_WIDTH,
            });
            let label_rect = routes.labels[index];
            if let Some((port, out)) = endpoint(&points, true) {
                layout.marker(&mut edge_layer, port, out, relation.start);
            }
            if let Some((port, out)) = endpoint(&points, false) {
                layout.marker(&mut edge_layer, port, out, relation.end);
            }
            for (rect, text) in ends[index].drain(..) {
                theme.push_edge_label_pill(&mut edge_layer.primitives, edge_id, rect);
                let x = rect.x + (rect.width - text_width(&text)) * 0.5;
                let y = rect.y + (rect.height - text.height) * 0.5;
                edge_layer.text(text, x, y);
            }
            let hit_rect = label_rect.unwrap_or_else(|| uml::path_hit_rect(&points));
            if let Some(rect) = label_rect {
                theme.push_edge_label_pill(&mut edge_layer.primitives, edge_id, rect);
                let label_w = text_width(&labels[index]);
                let label_h = labels[index].height;
                edge_layer.text(
                    labels[index].clone(),
                    rect.x + (rect.width - label_w) / 2.0,
                    rect.y + (rect.height - label_h) / 2.0,
                );
            }
            let label = relation
                .label
                .clone()
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| {
                    format!(
                        "{} → {}",
                        diagram.classes[relation.from].label, diagram.classes[relation.to].label
                    )
                });
            edge_layer.hit(
                format!("relation-{index}"),
                label,
                hit_rect,
                relation.source_range.clone(),
            );
        }
    }
    scene.append(edge_layer, 0.0, 0.0);
    for (block, offset) in blocks.iter_mut().zip(&offsets) {
        for (cell, position) in block.cells.iter_mut().zip(&block.positions) {
            scene.append(
                std::mem::take(&mut cell.layer),
                x_offset + offset.x + position.x,
                content_top + offset.y + position.y,
            );
        }
    }
    scene.hits.extend(namespace_hits);
    if global_notes.height > 0.0 {
        scene.append(
            global_notes,
            x_offset,
            content_top + content_height + NOTE_GAP + 6.0,
        );
    }
    let card_rects: Vec<_> = obstacles.iter().map(|(rect, _)| *rect).collect();
    let min_font_px = scene
        .primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Text(span) => Some(span.font_size),
            _ => None,
        })
        .reduce(f64::min)
        .unwrap_or(MEMBER_SIZE);
    Ok(Scene {
        width: options.width,
        height,
        primitives: scene.primitives,
        hit_regions: scene.hits,
        metrics: Metrics {
            columns: 1,
            diagram_height: height,
            min_font_px,
            horizontal_overflow: content_width > options.width + 0.001
                || title_width > options.width,
            node_overlaps: uml::overlap_count(&card_rects),
            fonts: layout.fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "class".into(),
        },
    })
}
