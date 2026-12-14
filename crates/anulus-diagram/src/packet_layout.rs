//! Mermaid `packet-beta` / `packet`（网络/协议位段图）响应式布局引擎。

use crate::chart_layout::{
    bounding_rect, count_overlaps, fit_text, make_hit_region, primitives_overflow_x,
    push_centered_multiline, push_centered_runs, record_text_boxes, text_box_overlaps,
    unique_hit_id, wrap_multiline,
};
use crate::packet::PacketDiagram;
use crate::shape::outline as shape_outline;
use crate::text::Style;
use crate::theme::{Accent, CARD_STROKE_WIDTH, DiagramTheme, push_bordered_pill};
use crate::{
    FontMetrics, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect, Scene, Shape,
};
use std::collections::HashSet;
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const TICK_SIZE: f64 = 10.2;
const LABEL_SIZE: f64 = 12.2;
const SUB_SIZE: f64 = 10.0;

pub fn layout_packet(
    diagram: &PacketDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.fields.is_empty() {
        return Err(LayoutError("Packet diagram has no fields".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let side = if width < 220.0 { 10.0 } else { SIDE };
    let inner_w = (width - 2.0 * side).max(72.0);
    let bits_per_row: u32 = if inner_w >= 420.0 {
        32
    } else if inner_w >= 210.0 {
        16
    } else {
        8
    };
    let bit_w = inner_w / bits_per_row as f64;
    let row_h: f64 = if inner_w >= 340.0 { 54.0 } else { 44.0 };
    let ruler_h: f64 = 18.0;
    let row_gap: f64 = if inner_w >= 340.0 { 16.0 } else { 12.0 };

    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut placed_texts: Vec<Rect> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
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
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = title_layout.height;
        let start_idx = primitives.len();
        push_centered_multiline(&mut primitives, title_layout.primitives, side, y, inner_w);
        record_text_boxes(&primitives, start_idx, &mut placed_texts);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 16.0;
    }

    let total_rows = diagram.total_bits.div_ceil(bits_per_row);
    let mut field_part_counts = vec![0usize; diagram.fields.len()];

    for row in 0..total_rows {
        let row_start = row * bits_per_row;
        let row_end = row_start + bits_per_row - 1;
        let ruler_y = y;
        let band_y = ruler_y + ruler_h;

        // 1. 位刻度标尺（自动步进并防叠字、防越界）
        draw_bit_ruler(
            &mut primitives,
            &mut placed_texts,
            side,
            inner_w,
            ruler_y,
            band_y,
            row_start,
            bits_per_row,
            bit_w,
            width,
            theme,
            fonts,
            &mut min_font_px,
        );

        // 2. 行底板（标示空位与统一外框）
        let row_rect = Rect {
            x: side,
            y: band_y,
            width: inner_w,
            height: row_h,
        };
        let row_outline = shape_outline(Shape::Rounded, row_rect);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&row_outline),
            shape: Shape::Rounded,
            outline: row_outline,
            details: Vec::new(),
            fill: theme.container_fill,
            stroke: theme.container_stroke,
            stroke_width: 1.0,
        });

        // 行内淡淡的 8-bit 辅助分割线（不压字）
        if bits_per_row >= 16 {
            let sub_step = if bits_per_row == 32 { 8 } else { 4 };
            let mut b = sub_step;
            while b < bits_per_row {
                let lx = side + b as f64 * bit_w;
                primitives.push(Primitive::Line {
                    from: Point {
                        x: lx,
                        y: band_y + 2.0,
                    },
                    to: Point {
                        x: lx,
                        y: band_y + row_h - 2.0,
                    },
                    width: 0.75,
                    color: theme.divider,
                });
                b += sub_step;
            }
        }

        // 3. 当前行覆盖到的所有字段位段
        for (field_idx, field) in diagram.fields.iter().enumerate() {
            if field.end_bit < row_start || field.start_bit > row_end {
                continue;
            }
            let seg_start = field.start_bit.max(row_start);
            let seg_end = field.end_bit.min(row_end);
            let seg_bits = seg_end - seg_start + 1;
            let raw_x = side + (seg_start - row_start) as f64 * bit_w;
            let raw_w = seg_bits as f64 * bit_w;
            let inset_x = (1.5_f64).min(raw_w * 0.12);
            let inset_y = 2.0_f64.min(row_h * 0.1);
            let cell = Rect {
                x: raw_x + inset_x,
                y: band_y + inset_y,
                width: (raw_w - inset_x * 2.0).max(2.0),
                height: (row_h - inset_y * 2.0).max(4.0),
            };
            let accent = Accent::ALL[field_idx % Accent::ALL.len()];
            let (fill, stroke) = theme.semantic_tint(accent);
            let radius = 6.0_f64.min(cell.width / 2.0).min(cell.height / 2.0);
            push_bordered_pill(
                &mut primitives,
                cell,
                radius,
                fill,
                stroke,
                CARD_STROKE_WIDTH,
            );

            let part = field_part_counts[field_idx];
            field_part_counts[field_idx] += 1;
            let display = crate::wikilink::display(&field.label);
            let is_continuation = seg_start > field.start_bit;
            let title_text = if is_continuation {
                format!("{display} (续)")
            } else {
                display.into_owned()
            };
            let range_text = if seg_start == seg_end {
                format!("bit {seg_start}")
            } else {
                format!("{seg_start}–{seg_end}")
            };

            let avail_text_w = (cell.width - 8.0).max(0.0);
            if avail_text_w >= 14.0 {
                let show_sub = cell.height >= 46.0 && avail_text_w >= 34.0;
                if show_sub {
                    let main_m = fit_text(&title_text, LABEL_SIZE, 600, avail_text_w, fonts);
                    let sub_m = fit_text(&range_text, SUB_SIZE, 400, avail_text_w, fonts);
                    let cx = cell.x + cell.width / 2.0;
                    if main_m.width > 0.0 {
                        let base_y = cell.y + cell.height * 0.42 + LABEL_SIZE * 0.34;
                        let candidate = Rect {
                            x: cx - main_m.width / 2.0,
                            y: base_y - LABEL_SIZE * 0.80,
                            width: main_m.width,
                            height: LABEL_SIZE * 1.02,
                        };
                        if !text_box_overlaps(&placed_texts, candidate, 1.0) {
                            let start_idx = primitives.len();
                            push_centered_runs(
                                &mut primitives,
                                main_m,
                                cx,
                                base_y,
                                Style {
                                    size: LABEL_SIZE,
                                    weight: 600,
                                    color: theme.text,
                                },
                            );
                            record_text_boxes(&primitives, start_idx, &mut placed_texts);
                            min_font_px = min_font_px.min(LABEL_SIZE);
                        }
                    }
                    if sub_m.width > 0.0 {
                        let sub_y = cell.y + cell.height * 0.74 + SUB_SIZE * 0.34;
                        let candidate = Rect {
                            x: cx - sub_m.width / 2.0,
                            y: sub_y - SUB_SIZE * 0.80,
                            width: sub_m.width,
                            height: SUB_SIZE * 1.02,
                        };
                        if !text_box_overlaps(&placed_texts, candidate, 1.0) {
                            let start_idx = primitives.len();
                            push_centered_runs(
                                &mut primitives,
                                sub_m,
                                cx,
                                sub_y,
                                Style {
                                    size: SUB_SIZE,
                                    weight: 400,
                                    color: theme.text_muted,
                                },
                            );
                            record_text_boxes(&primitives, start_idx, &mut placed_texts);
                            min_font_px = min_font_px.min(SUB_SIZE);
                        }
                    }
                } else {
                    let font_size = if avail_text_w < 26.0 { 10.0 } else { 11.4 };
                    let main_m = fit_text(&title_text, font_size, 600, avail_text_w, fonts);
                    if main_m.width > 0.0 {
                        let cx = cell.x + cell.width / 2.0;
                        let base_y = cell.y + cell.height * 0.50 + font_size * 0.34;
                        let candidate = Rect {
                            x: cx - main_m.width / 2.0,
                            y: base_y - font_size * 0.80,
                            width: main_m.width,
                            height: font_size * 1.02,
                        };
                        if !text_box_overlaps(&placed_texts, candidate, 1.0) {
                            let start_idx = primitives.len();
                            push_centered_runs(
                                &mut primitives,
                                main_m,
                                cx,
                                base_y,
                                Style {
                                    size: font_size,
                                    weight: 600,
                                    color: theme.text,
                                },
                            );
                            record_text_boxes(&primitives, start_idx, &mut placed_texts);
                            min_font_px = min_font_px.min(font_size);
                        }
                    }
                }
            }

            let base_id = if part == 0 {
                format!("packet-field-{field_idx}")
            } else {
                format!("packet-field-{field_idx}-part-{part}")
            };
            let node_id = unique_hit_id(&mut used_ids, &base_id);
            hit_regions.push(make_hit_region(
                node_id,
                &field.label,
                cell,
                field.source_range.clone(),
            ));
        }

        y = band_y + row_h;
        if row + 1 < total_rows {
            y += row_gap;
        }
    }

    let height = y + side;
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
            columns: bits_per_row as usize,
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
            root_hue: Some(Accent::Blue.hue()),
            branch_hues,
            diagram_kind: "packet".into(),
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_bit_ruler(
    primitives: &mut Vec<Primitive>,
    placed_texts: &mut Vec<Rect>,
    side: f64,
    inner_w: f64,
    ruler_y: f64,
    band_y: f64,
    row_start: u32,
    bits_per_row: u32,
    bit_w: f64,
    canvas_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    min_font_px: &mut f64,
) {
    let major_step: u32 = if bits_per_row == 32 && bit_w < 18.0 {
        8
    } else {
        4
    };

    let mut tick_bits: Vec<u32> = Vec::new();
    let mut b = 0;
    while b < bits_per_row {
        tick_bits.push(b);
        b += major_step;
    }
    if tick_bits.last().copied() != Some(bits_per_row - 1) {
        tick_bits.push(bits_per_row - 1);
    }

    let baseline_y = ruler_y + TICK_SIZE * 0.95;
    for local_bit in tick_bits {
        let abs_bit = row_start + local_bit;
        let is_last = local_bit == bits_per_row - 1;
        let tick_x = if is_last {
            side + inner_w
        } else {
            side + local_bit as f64 * bit_w
        };
        primitives.push(Primitive::Line {
            from: Point {
                x: tick_x,
                y: band_y - 4.0,
            },
            to: Point {
                x: tick_x,
                y: band_y,
            },
            width: 1.0,
            color: theme.container_stroke,
        });

        let label = abs_bit.to_string();
        let measured = fonts.measure(&label, TICK_SIZE, 500);
        if measured.width <= 0.0 {
            continue;
        }
        let raw_x = if local_bit == 0 {
            side
        } else if is_last {
            side + inner_w - measured.width
        } else {
            side + local_bit as f64 * bit_w + (bit_w - measured.width) / 2.0
        };
        let tx = raw_x.clamp(side, (canvas_w - side - measured.width).max(side));
        let candidate = Rect {
            x: tx,
            y: baseline_y - TICK_SIZE * 0.80,
            width: measured.width,
            height: TICK_SIZE * 1.02,
        };
        if !text_box_overlaps(placed_texts, candidate, 2.5) {
            let start_idx = primitives.len();
            crate::chart_layout::push_runs(
                primitives,
                measured.runs,
                tx,
                baseline_y,
                TICK_SIZE,
                500,
                theme.text_muted,
            );
            record_text_boxes(primitives, start_idx, placed_texts);
            *min_font_px = (*min_font_px).min(TICK_SIZE);
        }
    }
}
