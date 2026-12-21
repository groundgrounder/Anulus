//! Native GTK4 Snapshot + Cairo + Pango vector charts for the five-module
//! Linux statistics dashboard. Never uses Cairo toy `show_text`; all labels are
//! rendered through Pango layouts for crisp CJK/Latin typography and theme parity.

use crate::markdown::diagram::draw_rounded_rect;
use gtk4::{cairo, gdk, glib, graphene, pango, prelude::*, subclass::prelude::*};
use libadwaita as adw;
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChartTone {
    Accent,
    Success,
    Amber,
    Danger,
    Indigo,
    Purple,
    Muted,
}

impl ChartTone {
    pub const SERIES: [Self; 6] = [
        Self::Accent,
        Self::Success,
        Self::Amber,
        Self::Indigo,
        Self::Purple,
        Self::Danger,
    ];

    pub fn series(index: usize) -> Self {
        Self::SERIES[index % Self::SERIES.len()]
    }

    pub fn rgba(self, dark: bool) -> (f64, f64, f64, f64) {
        match (self, dark) {
            (Self::Accent, false) => (0.110, 0.443, 0.847, 1.0), // #1c71d8
            (Self::Accent, true) => (0.384, 0.627, 0.918, 1.0),  // #62a0ea
            (Self::Success, false) => (0.149, 0.635, 0.412, 1.0), // #26a269
            (Self::Success, true) => (0.341, 0.890, 0.537, 1.0), // #57e389
            (Self::Amber, false) => (0.835, 0.545, 0.047, 1.0),  // #d58b0c
            (Self::Amber, true) => (0.973, 0.690, 0.282, 1.0),   // #f8b048
            (Self::Danger, false) => (0.753, 0.110, 0.157, 1.0), // #c01c28
            (Self::Danger, true) => (246.0 / 255.0, 97.0 / 255.0, 81.0 / 255.0, 1.0), // #f66151
            (Self::Indigo, false) => (0.369, 0.361, 0.902, 1.0), // #5e5ce6
            (Self::Indigo, true) => (0.490, 0.478, 1.000, 1.0),  // #7d7aff
            (Self::Purple, false) => (0.569, 0.255, 0.675, 1.0), // #9141ac
            (Self::Purple, true) => (0.863, 0.541, 0.867, 1.0),  // #dc8add
            (Self::Muted, false) => (0.467, 0.463, 0.482, 1.0),  // #77767b
            (Self::Muted, true) => (0.604, 0.600, 0.588, 1.0),   // #9a9996
        }
    }
}

const LEGEND_DOT_SIZE: i32 = 8;

#[derive(Clone, Debug)]
pub struct DonutSlice {
    pub share: f64,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct HorizontalBarItem {
    pub label: String,
    pub value: f64,
    pub annotation: String,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct SegmentedSlice {
    pub fraction: f64,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct VerticalBarItem {
    pub x_label: String,
    pub value: f64,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct StackedBarSegment {
    pub value: f64,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct StackedBarRow {
    pub label: String,
    pub segments: Vec<StackedBarSegment>,
}

#[derive(Clone, Debug)]
pub struct ScatterPoint {
    pub x: f64,
    pub y: f64,
    pub weight: f64,
    pub tone: ChartTone,
}

#[derive(Clone, Debug)]
pub struct QuadrantScatterData {
    pub points: Vec<ScatterPoint>,
    pub x_max: f64,
    pub y_max: f64,
    pub ref_x: Option<f64>,
    pub ref_y: Option<f64>,
    pub x_ticks: Vec<(f64, String)>,
    pub y_ticks: Vec<(f64, String)>,
    pub quadrant_labels: [String; 4], // top left, top right, bottom left, bottom right
}

impl QuadrantScatterData {
    pub(crate) fn x_position(&self, value: f64, left: f64, width: f64) -> f64 {
        let max = if self.x_max.is_finite() && self.x_max > 0.0 {
            self.x_max
        } else {
            60.0
        };
        left + (1.0 - (value / max).clamp(0.0, 1.0)) * width
    }
}

#[derive(Clone, Debug)]
pub struct VerticalBarData {
    pub items: Vec<VerticalBarItem>,
    pub y_max: f64,
    pub y_ticks: Vec<(f64, String)>,
    pub show_all_x_labels: bool,
    pub explicit_x_indices: Option<Vec<usize>>,
}

#[derive(Clone, Debug)]
pub enum ChartSpec {
    Empty,
    LegendDot {
        tone: ChartTone,
    },
    ShareBar {
        share: f64,
        tone: ChartTone,
    },
    Donut {
        slices: Vec<DonutSlice>,
        size: i32,
    },
    HorizontalBars {
        items: Vec<HorizontalBarItem>,
        max_value: f64,
        row_height: i32,
    },
    SegmentedBar {
        slices: Vec<SegmentedSlice>,
        height: i32,
    },
    VerticalBars {
        data: VerticalBarData,
        height: i32,
    },
    StackedHorizontalBars {
        rows: Vec<StackedBarRow>,
        x_max: f64,
        x_ticks: Vec<(f64, String)>,
        height: i32,
    },
    QuadrantScatter {
        data: QuadrantScatterData,
        height: i32,
    },
}

mod imp {
    use super::*;

    pub struct StatsChartCanvas {
        pub spec: RefCell<ChartSpec>,
    }

    impl Default for StatsChartCanvas {
        fn default() -> Self {
            Self {
                spec: RefCell::new(ChartSpec::Empty),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for StatsChartCanvas {
        const NAME: &'static str = "AnulusStatsChartCanvas";
        type Type = super::StatsChartCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for StatsChartCanvas {}

    impl WidgetImpl for StatsChartCanvas {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let spec = self.spec.borrow();
            let (min_sz, nat_sz) = match (&*spec, orientation) {
                (ChartSpec::Empty, gtk4::Orientation::Horizontal) => (80, 120),
                (ChartSpec::Empty, gtk4::Orientation::Vertical) => (48, 48),
                (ChartSpec::ShareBar { .. }, gtk4::Orientation::Horizontal) => (0, 160),
                (ChartSpec::ShareBar { .. }, gtk4::Orientation::Vertical) => (5, 5),
                (ChartSpec::LegendDot { .. }, _) => (LEGEND_DOT_SIZE, LEGEND_DOT_SIZE),
                (ChartSpec::Donut { size, .. }, _) => {
                    let s = (*size).max(48);
                    (s, s)
                }
                (ChartSpec::HorizontalBars { .. }, gtk4::Orientation::Horizontal) => (140, 260),
                (
                    ChartSpec::HorizontalBars {
                        items, row_height, ..
                    },
                    gtk4::Orientation::Vertical,
                ) => {
                    let h = ((items.len() as i32) * (*row_height).max(20) + 8).max(48);
                    (h, h)
                }
                (ChartSpec::SegmentedBar { .. }, gtk4::Orientation::Horizontal) => (120, 240),
                (ChartSpec::SegmentedBar { height, .. }, gtk4::Orientation::Vertical) => {
                    let h = (*height).max(12);
                    (h, h)
                }
                (ChartSpec::VerticalBars { .. }, gtk4::Orientation::Horizontal) => (160, 320),
                (ChartSpec::VerticalBars { height, .. }, gtk4::Orientation::Vertical) => {
                    let h = (*height).max(96);
                    (h, h)
                }
                (ChartSpec::StackedHorizontalBars { .. }, gtk4::Orientation::Horizontal) => {
                    (160, 300)
                }
                (ChartSpec::StackedHorizontalBars { height, .. }, gtk4::Orientation::Vertical) => {
                    let h = (*height).max(96);
                    (h, h)
                }
                (ChartSpec::QuadrantScatter { .. }, gtk4::Orientation::Horizontal) => (180, 320),
                (ChartSpec::QuadrantScatter { height, .. }, gtk4::Orientation::Vertical) => {
                    let h = (*height).max(120);
                    (h, h)
                }
                _ => (64, 64),
            };
            (min_sz, nat_sz, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            let width = widget.width();
            let height = widget.height();
            if width <= 2 || height <= 2 {
                return;
            }
            let w = f64::from(width);
            let h = f64::from(height);
            if !w.is_finite() || !h.is_finite() {
                return;
            }
            let dark = adw::StyleManager::default().is_dark();
            let spec = self.spec.borrow();
            match &*spec {
                ChartSpec::Empty => {}
                ChartSpec::LegendDot { tone } => {
                    let size = LEGEND_DOT_SIZE as f32;
                    let bounds = graphene::Rect::new(0.0, 0.0, size, size);
                    let cr = snapshot.append_cairo(&bounds);
                    let (r, g, b, a) = tone.rgba(dark);
                    let radius = f64::from(size) / 2.0;
                    cr.set_source_rgba(r, g, b, a);
                    cr.arc(radius, radius, radius, 0.0, std::f64::consts::TAU);
                    let _ = cr.fill();
                }
                ChartSpec::ShareBar { share, tone } => {
                    draw_share_bar(snapshot, w, h, *share, *tone, dark);
                }
                ChartSpec::Donut { slices, .. } => {
                    draw_donut(snapshot, w, h, slices, dark);
                }
                ChartSpec::HorizontalBars {
                    items,
                    max_value,
                    row_height,
                } => {
                    draw_horizontal_bars(
                        &widget,
                        snapshot,
                        w,
                        h,
                        items,
                        *max_value,
                        *row_height,
                        dark,
                    );
                }
                ChartSpec::SegmentedBar { slices, .. } => {
                    draw_segmented_bar(snapshot, w, h, slices, dark);
                }
                ChartSpec::VerticalBars { data, .. } => {
                    draw_vertical_bars(&widget, snapshot, w, h, data, dark);
                }
                ChartSpec::StackedHorizontalBars {
                    rows,
                    x_max,
                    x_ticks,
                    ..
                } => {
                    draw_stacked_horizontal_bars(
                        &widget, snapshot, w, h, rows, *x_max, x_ticks, dark,
                    );
                }
                ChartSpec::QuadrantScatter { data, .. } => {
                    draw_quadrant_scatter(&widget, snapshot, w, h, data, dark);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct StatsChartCanvas(ObjectSubclass<imp::StatsChartCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl StatsChartCanvas {
    pub fn new(spec: ChartSpec) -> Self {
        let canvas: Self = glib::Object::new();
        *canvas.imp().spec.borrow_mut() = spec;
        canvas
    }
}

fn grid_rgba(dark: bool) -> (f64, f64, f64, f64) {
    if dark {
        (1.0, 1.0, 1.0, 0.10)
    } else {
        (0.0, 0.0, 0.0, 0.08)
    }
}

fn guide_rgba(dark: bool) -> (f64, f64, f64, f64) {
    if dark {
        (1.0, 1.0, 1.0, 0.30)
    } else {
        (0.0, 0.0, 0.0, 0.25)
    }
}

fn track_rgba(dark: bool) -> (f64, f64, f64, f64) {
    if dark {
        (1.0, 1.0, 1.0, 0.09)
    } else {
        (0.0, 0.0, 0.0, 0.07)
    }
}

fn primary_text_rgba(dark: bool) -> gdk::RGBA {
    if dark {
        gdk::RGBA::new(1.0, 1.0, 1.0, 0.90)
    } else {
        gdk::RGBA::new(0.0, 0.0, 0.0, 0.85)
    }
}

fn secondary_text_rgba(dark: bool) -> gdk::RGBA {
    if dark {
        gdk::RGBA::new(1.0, 1.0, 1.0, 0.66)
    } else {
        gdk::RGBA::new(0.0, 0.0, 0.0, 0.60)
    }
}

fn faint_text_rgba(dark: bool) -> gdk::RGBA {
    if dark {
        gdk::RGBA::new(1.0, 1.0, 1.0, 0.50)
    } else {
        gdk::RGBA::new(0.0, 0.0, 0.0, 0.48)
    }
}

fn make_layout(
    widget: &StatsChartCanvas,
    text: &str,
    size_px: f64,
    weight: pango::Weight,
    max_width_px: Option<f64>,
) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(text));
    let mut desc = widget
        .pango_context()
        .font_description()
        .unwrap_or_default();
    desc.set_weight(weight);
    desc.set_absolute_size(size_px.max(7.0) * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    if let Some(max_w) = max_width_px
        && max_w.is_finite()
        && max_w > 4.0
    {
        layout.set_width((max_w * f64::from(pango::SCALE)) as i32);
        layout.set_ellipsize(pango::EllipsizeMode::End);
    }
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontFeatures::new("tnum=1"));
    layout.set_attributes(Some(&attrs));
    layout
}

fn draw_text(snapshot: &gtk4::Snapshot, layout: &pango::Layout, x: f64, y: f64, color: &gdk::RGBA) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    snapshot.save();
    snapshot.translate(&graphene::Point::new(x as f32, y as f32));
    snapshot.append_layout(layout, color);
    snapshot.restore();
}

fn draw_donut(snapshot: &gtk4::Snapshot, w: f64, h: f64, slices: &[DonutSlice], dark: bool) {
    let non_zero: Vec<&DonutSlice> = slices
        .iter()
        .filter(|s| s.share.is_finite() && s.share > 0.0)
        .collect();
    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let cr = snapshot.append_cairo(&bounds);

    let cx = w / 2.0;
    let cy = h / 2.0;
    let outer_r = (w.min(h) / 2.0 - 3.0).max(8.0);
    let inner_r = (outer_r * 0.62).max(4.0);
    let mid_r = (outer_r + inner_r) / 2.0;
    let stroke_w = (outer_r - inner_r).max(2.0);

    if non_zero.is_empty() {
        let (r, g, b, a) = track_rgba(dark);
        cr.set_source_rgba(r, g, b, a);
        cr.set_line_width(stroke_w);
        cr.arc(cx, cy, mid_r, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
        return;
    }

    let count = non_zero.len();
    let min_visual_share = if count > 1 {
        (0.5 / count as f64).min(0.03)
    } else {
        1.0
    };
    let visual_weights: Vec<f64> = non_zero
        .iter()
        .map(|s| s.share.max(min_visual_share))
        .collect();
    let weight_sum: f64 = visual_weights.iter().sum();
    if weight_sum <= 0.0 {
        return;
    }

    let gap_rad: f64 = if count > 1 { 0.032 } else { 0.0 };
    let mut start_angle = -std::f64::consts::FRAC_PI_2;

    cr.set_line_width(stroke_w);
    cr.set_line_cap(cairo::LineCap::Butt);

    for (slice, weight) in non_zero.iter().zip(visual_weights.iter()) {
        let span = (*weight / weight_sum) * std::f64::consts::TAU;
        let inset = (gap_rad / 2.0).min(span * 0.25);
        let a0 = start_angle + inset;
        let a1 = (start_angle + span - inset).max(a0 + 0.01);
        let (r, g, b, a) = slice.tone.rgba(dark);
        cr.set_source_rgba(r, g, b, a);
        cr.new_sub_path();
        cr.arc(cx, cy, mid_r, a0, a1);
        let _ = cr.stroke();
        start_angle += span;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_horizontal_bars(
    widget: &StatsChartCanvas,
    snapshot: &gtk4::Snapshot,
    w: f64,
    h: f64,
    items: &[HorizontalBarItem],
    max_value: f64,
    row_height: i32,
    dark: bool,
) {
    if items.is_empty() {
        return;
    }
    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let label_col_w = (w * 0.28).clamp(64.0, 128.0);
    let value_col_w = 54.0_f64.min(w * 0.22);
    let bar_x = label_col_w + 8.0;
    let bar_max_w = (w - bar_x - value_col_w - 8.0).max(16.0);
    let rh = f64::from(row_height.max(20));
    let bar_h = (rh * 0.44).clamp(8.0, 14.0);
    let denom = if max_value.is_finite() && max_value > 0.0 {
        max_value
    } else {
        1.0
    };

    {
        let cr = snapshot.append_cairo(&bounds);
        let (tr, tg, tb, ta) = track_rgba(dark);
        for (idx, item) in items.iter().enumerate() {
            let cy = 4.0 + (idx as f64 + 0.5) * rh;
            let by = cy - bar_h / 2.0;
            cr.set_source_rgba(tr, tg, tb, ta);
            draw_rounded_rect(&cr, bar_x, by, bar_max_w, bar_h, 4.0);
            let _ = cr.fill();

            let ratio = if item.value.is_finite() && item.value > 0.0 {
                (item.value / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if ratio > 0.0 {
                let fill_w = (bar_max_w * ratio).max(4.0).min(bar_max_w);
                let (r, g, b, a) = item.tone.rgba(dark);
                cr.set_source_rgba(r, g, b, a);
                draw_rounded_rect(&cr, bar_x, by, fill_w, bar_h, 4.0);
                let _ = cr.fill();
            }
        }
    }

    let primary = primary_text_rgba(dark);
    let secondary = secondary_text_rgba(dark);
    for (idx, item) in items.iter().enumerate() {
        let cy = 4.0 + (idx as f64 + 0.5) * rh;
        let lbl = make_layout(
            widget,
            &item.label,
            11.5,
            pango::Weight::Normal,
            Some(label_col_w),
        );
        let (_, lh) = lbl.pixel_size();
        draw_text(snapshot, &lbl, 0.0, cy - f64::from(lh) / 2.0, &primary);

        let val = make_layout(
            widget,
            &item.annotation,
            10.5,
            pango::Weight::Medium,
            Some(value_col_w),
        );
        let (vw, vh) = val.pixel_size();
        let vx = (w - f64::from(vw)).max(bar_x + bar_max_w + 4.0);
        draw_text(snapshot, &val, vx, cy - f64::from(vh) / 2.0, &secondary);
    }
}

fn draw_segmented_bar(
    snapshot: &gtk4::Snapshot,
    w: f64,
    h: f64,
    slices: &[SegmentedSlice],
    dark: bool,
) {
    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let cr = snapshot.append_cairo(&bounds);
    let bar_h = h.clamp(8.0, 20.0);
    let y = (h - bar_h) / 2.0;
    let radius = bar_h / 2.0;

    draw_rounded_rect(&cr, 0.0, y, w, bar_h, radius);
    cr.clip();

    let (tr, tg, tb, ta) = track_rgba(dark);
    cr.set_source_rgba(tr, tg, tb, ta);
    cr.rectangle(0.0, y, w, bar_h);
    let _ = cr.fill();

    let non_zero: Vec<&SegmentedSlice> = slices
        .iter()
        .filter(|s| s.fraction.is_finite() && s.fraction > 0.0)
        .collect();
    if non_zero.is_empty() {
        return;
    }
    let total: f64 = non_zero.iter().map(|s| s.fraction).sum();
    if total <= 0.0 {
        return;
    }

    let mut x = 0.0;
    for (idx, slice) in non_zero.iter().enumerate() {
        let seg_w = if idx + 1 == non_zero.len() {
            (w - x).max(0.0)
        } else {
            ((slice.fraction / total) * w)
                .max(3.0)
                .min((w - x).max(0.0))
        };
        if seg_w > 0.0 {
            let (r, g, b, a) = slice.tone.rgba(dark);
            cr.set_source_rgba(r, g, b, a);
            cr.rectangle(x, y, seg_w, bar_h);
            let _ = cr.fill();
            x += seg_w;
        }
    }
}

fn draw_vertical_bars(
    widget: &StatsChartCanvas,
    snapshot: &gtk4::Snapshot,
    w: f64,
    h: f64,
    data: &VerticalBarData,
    dark: bool,
) {
    if data.items.is_empty() {
        return;
    }
    let left_pad = 46.0_f64.min(w * 0.25);
    let right_pad = 10.0;
    let top_pad = 10.0;
    let bottom_pad = 24.0;
    let plot_w = (w - left_pad - right_pad).max(16.0);
    let plot_h = (h - top_pad - bottom_pad).max(24.0);
    let y_max = if data.y_max.is_finite() && data.y_max > 0.0 {
        data.y_max
    } else {
        1.0
    };

    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    {
        let cr = snapshot.append_cairo(&bounds);
        let (gr, gg, gb, ga) = grid_rgba(dark);
        cr.set_source_rgba(gr, gg, gb, ga);
        cr.set_line_width(1.0);
        for (val, _) in &data.y_ticks {
            let ratio = (*val / y_max).clamp(0.0, 1.0);
            let y = top_pad + plot_h * (1.0 - ratio);
            cr.move_to(left_pad, y.floor() + 0.5);
            cr.line_to(left_pad + plot_w, y.floor() + 0.5);
        }
        let _ = cr.stroke();

        let count = data.items.len();
        let slot_w = plot_w / count as f64;
        let gap = (slot_w * 0.24).clamp(1.5, 8.0);
        let bar_w = (slot_w - gap).clamp(2.0, 34.0);
        let radius = (bar_w * 0.25).clamp(1.5, 4.0);

        for (idx, item) in data.items.iter().enumerate() {
            let ratio = if item.value.is_finite() && item.value > 0.0 {
                (item.value / y_max).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if ratio <= 0.0 {
                continue;
            }
            let bh = (plot_h * ratio).max(2.0);
            let bx = left_pad + (idx as f64 + 0.5) * slot_w - bar_w / 2.0;
            let by = top_pad + plot_h - bh;
            let (r, g, b, a) = item.tone.rgba(dark);
            cr.set_source_rgba(r, g, b, a);
            draw_rounded_rect(&cr, bx, by, bar_w, bh, radius);
            let _ = cr.fill();
        }
    }

    let secondary = secondary_text_rgba(dark);
    for (val, label) in &data.y_ticks {
        let ratio = (*val / y_max).clamp(0.0, 1.0);
        let y = top_pad + plot_h * (1.0 - ratio);
        let layout = make_layout(
            widget,
            label,
            10.0,
            pango::Weight::Normal,
            Some(left_pad - 6.0),
        );
        let (lw, lh) = layout.pixel_size();
        let lx = (left_pad - 6.0 - f64::from(lw)).max(0.0);
        draw_text(snapshot, &layout, lx, y - f64::from(lh) / 2.0, &secondary);
    }

    let count = data.items.len();
    let slot_w = plot_w / count as f64;
    let x_indices: Vec<usize> = if let Some(ref explicit) = data.explicit_x_indices {
        explicit.iter().copied().filter(|&i| i < count).collect()
    } else if data.show_all_x_labels || count <= 7 {
        (0..count).collect()
    } else {
        let max_labels = ((plot_w / 48.0).floor() as usize).clamp(2, 7);
        let step = ((count - 1) as f64 / (max_labels - 1) as f64).max(1.0);
        let mut out = Vec::with_capacity(max_labels);
        for k in 0..max_labels {
            let idx = if k + 1 == max_labels {
                count - 1
            } else {
                ((k as f64) * step).round() as usize
            };
            if out.last().copied() != Some(idx) && idx < count {
                out.push(idx);
            }
        }
        out
    };

    let mut last_right = f64::NEG_INFINITY;
    for idx in x_indices {
        let label = &data.items[idx].x_label;
        if label.is_empty() {
            continue;
        }
        let layout = make_layout(widget, label, 10.0, pango::Weight::Normal, None);
        let (lw, _) = layout.pixel_size();
        let cx = left_pad + (idx as f64 + 0.5) * slot_w;
        let lx = (cx - f64::from(lw) / 2.0).clamp(left_pad, (w - f64::from(lw)).max(left_pad));
        if lx < last_right + 6.0 {
            continue;
        }
        last_right = lx + f64::from(lw);
        draw_text(snapshot, &layout, lx, top_pad + plot_h + 6.0, &secondary);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_stacked_horizontal_bars(
    widget: &StatsChartCanvas,
    snapshot: &gtk4::Snapshot,
    w: f64,
    h: f64,
    rows: &[StackedBarRow],
    x_max: f64,
    x_ticks: &[(f64, String)],
    dark: bool,
) {
    if rows.is_empty() {
        return;
    }
    let left_pad = (w * 0.34).clamp(72.0, 146.0);
    let right_pad = 12.0;
    let top_pad = 8.0;
    let bottom_pad = 24.0;
    let plot_w = (w - left_pad - right_pad).max(16.0);
    let plot_h = (h - top_pad - bottom_pad).max(24.0);
    let denom = if x_max.is_finite() && x_max > 0.0 {
        x_max
    } else {
        1.0
    };
    let row_slot = plot_h / rows.len() as f64;
    let bar_h = (row_slot * 0.52).clamp(10.0, 18.0);

    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    {
        let cr = snapshot.append_cairo(&bounds);
        let (gr, gg, gb, ga) = grid_rgba(dark);
        cr.set_source_rgba(gr, gg, gb, ga);
        cr.set_line_width(1.0);
        for (val, _) in x_ticks {
            let ratio = (*val / denom).clamp(0.0, 1.0);
            let x = left_pad + plot_w * ratio;
            cr.move_to(x.floor() + 0.5, top_pad);
            cr.line_to(x.floor() + 0.5, top_pad + plot_h);
        }
        let _ = cr.stroke();

        for (idx, row) in rows.iter().enumerate() {
            let cy = top_pad + (idx as f64 + 0.5) * row_slot;
            let by = cy - bar_h / 2.0;
            let mut cursor_x = left_pad;
            let total_row_val: f64 = row
                .segments
                .iter()
                .filter(|s| s.value.is_finite() && s.value > 0.0)
                .map(|s| s.value)
                .sum();
            if total_row_val <= 0.0 {
                continue;
            }
            let total_bar_w = ((total_row_val / denom).clamp(0.0, 1.0) * plot_w).max(4.0);
            cr.save().ok();
            draw_rounded_rect(&cr, left_pad, by, total_bar_w, bar_h, 3.5);
            cr.clip();
            for seg in &row.segments {
                if !seg.value.is_finite() || seg.value <= 0.0 {
                    continue;
                }
                let sw = (seg.value / total_row_val) * total_bar_w;
                let (r, g, b, a) = seg.tone.rgba(dark);
                cr.set_source_rgba(r, g, b, a);
                cr.rectangle(cursor_x, by, sw.max(1.0), bar_h);
                let _ = cr.fill();
                cursor_x += sw;
            }
            cr.restore().ok();
        }
    }

    let primary = primary_text_rgba(dark);
    let secondary = secondary_text_rgba(dark);
    for (idx, row) in rows.iter().enumerate() {
        let cy = top_pad + (idx as f64 + 0.5) * row_slot;
        let lbl = make_layout(
            widget,
            &row.label,
            11.0,
            pango::Weight::Normal,
            Some(left_pad - 8.0),
        );
        let (_, lh) = lbl.pixel_size();
        draw_text(snapshot, &lbl, 0.0, cy - f64::from(lh) / 2.0, &primary);
    }

    let mut last_right = f64::NEG_INFINITY;
    for (val, label) in x_ticks {
        let ratio = (*val / denom).clamp(0.0, 1.0);
        let cx = left_pad + plot_w * ratio;
        let layout = make_layout(widget, label, 10.0, pango::Weight::Normal, None);
        let (lw, _) = layout.pixel_size();
        let lx = (cx - f64::from(lw) / 2.0).clamp(left_pad, (w - f64::from(lw)).max(left_pad));
        if lx < last_right + 6.0 {
            continue;
        }
        last_right = lx + f64::from(lw);
        draw_text(snapshot, &layout, lx, top_pad + plot_h + 6.0, &secondary);
    }
}

fn draw_share_bar(
    snapshot: &gtk4::Snapshot,
    width: f64,
    height: f64,
    share: f64,
    tone: ChartTone,
    dark: bool,
) {
    let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let cr = snapshot.append_cairo(&bounds);
    let (r, g, b, a) = grid_rgba(dark);
    cr.set_source_rgba(r, g, b, a);
    draw_rounded_rect(&cr, 0.0, 0.0, width, height, height / 2.0);
    let _ = cr.fill();

    let fill = width * share.clamp(0.0, 1.0);
    if fill > 0.0 {
        let (r, g, b, a) = tone.rgba(dark);
        cr.set_source_rgba(r, g, b, a);
        draw_rounded_rect(&cr, 0.0, 0.0, fill, height, fill.min(height) / 2.0);
        let _ = cr.fill();
    }
}

fn draw_quadrant_scatter(
    widget: &StatsChartCanvas,
    snapshot: &gtk4::Snapshot,
    w: f64,
    h: f64,
    data: &QuadrantScatterData,
    dark: bool,
) {
    let left_pad = 38.0;
    let right_pad = 12.0;
    let top_pad = 10.0;
    let bottom_pad = 24.0;
    let plot_w = (w - left_pad - right_pad).max(24.0);
    let plot_h = (h - top_pad - bottom_pad).max(24.0);
    let y_max = if data.y_max.is_finite() && data.y_max > 0.0 {
        data.y_max
    } else {
        108.0
    };

    let map_x = |val: f64| data.x_position(val, left_pad, plot_w);
    let map_y = |val: f64| top_pad + (1.0 - (val / y_max).clamp(0.0, 1.0)) * plot_h;

    let bounds = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    {
        let cr = snapshot.append_cairo(&bounds);
        // Subtle gridlines
        let (gr, gg, gb, ga) = grid_rgba(dark);
        cr.set_source_rgba(gr, gg, gb, ga);
        cr.set_line_width(1.0);
        for (val, _) in &data.y_ticks {
            let y = map_y(*val);
            cr.move_to(left_pad, y.floor() + 0.5);
            cr.line_to(left_pad + plot_w, y.floor() + 0.5);
        }
        for (val, _) in &data.x_ticks {
            let x = map_x(*val);
            cr.move_to(x.floor() + 0.5, top_pad);
            cr.line_to(x.floor() + 0.5, top_pad + plot_h);
        }
        let _ = cr.stroke();

        // Dashed median reference lines
        let (dr, dg, db, da) = guide_rgba(dark);
        cr.set_source_rgba(dr, dg, db, da);
        cr.set_line_width(1.0);
        cr.set_dash(&[4.0, 4.0], 0.0);
        if let Some(rx) = data.ref_x.filter(|v| v.is_finite()) {
            let x = map_x(rx);
            cr.move_to(x, top_pad);
            cr.line_to(x, top_pad + plot_h);
            let _ = cr.stroke();
        }
        if let Some(ry) = data.ref_y.filter(|v| v.is_finite()) {
            let y = map_y(ry);
            cr.move_to(left_pad, y);
            cr.line_to(left_pad + plot_w, y);
            let _ = cr.stroke();
        }
        cr.set_dash(&[], 0.0);

        // Scatter points
        for pt in &data.points {
            if !pt.x.is_finite() || !pt.y.is_finite() {
                continue;
            }
            let px = map_x(pt.x);
            let py = map_y(pt.y);
            let radius = 4.5 + pt.weight.clamp(0.0, 1.0) * 5.0;
            let (r, g, b, a) = pt.tone.rgba(dark);
            cr.set_source_rgba(r, g, b, a * 0.88);
            cr.new_sub_path();
            cr.arc(px, py, radius, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgba(r, g, b, 1.0);
            cr.set_line_width(1.25);
            cr.new_sub_path();
            cr.arc(px, py, radius, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
        }
    }

    let secondary = secondary_text_rgba(dark);
    for (val, label) in &data.y_ticks {
        let y = map_y(*val);
        let layout = make_layout(
            widget,
            label,
            9.5,
            pango::Weight::Normal,
            Some(left_pad - 4.0),
        );
        let (lw, lh) = layout.pixel_size();
        let lx = (left_pad - 5.0 - f64::from(lw)).max(0.0);
        draw_text(snapshot, &layout, lx, y - f64::from(lh) / 2.0, &secondary);
    }

    let mut last_right = f64::NEG_INFINITY;
    for (val, label) in &data.x_ticks {
        let cx = map_x(*val);
        let layout = make_layout(widget, label, 9.5, pango::Weight::Normal, None);
        let (lw, _) = layout.pixel_size();
        let lx = (cx - f64::from(lw) / 2.0).clamp(left_pad, (w - f64::from(lw)).max(left_pad));
        if lx < last_right + 6.0 {
            continue;
        }
        last_right = lx + f64::from(lw);
        draw_text(snapshot, &layout, lx, top_pad + plot_h + 6.0, &secondary);
    }

    // 4 quadrant labels in corners of plot area
    let faint = faint_text_rgba(dark);
    let q_pad = 6.0;
    let [q_tl, q_tr, q_bl, q_br] = &data.quadrant_labels;

    let tl = make_layout(
        widget,
        q_tl,
        9.5,
        pango::Weight::Medium,
        Some(plot_w * 0.46),
    );
    draw_text(snapshot, &tl, left_pad + q_pad, top_pad + q_pad, &faint);

    let tr = make_layout(
        widget,
        q_tr,
        9.5,
        pango::Weight::Medium,
        Some(plot_w * 0.46),
    );
    let (trw, _) = tr.pixel_size();
    draw_text(
        snapshot,
        &tr,
        (left_pad + plot_w - q_pad - f64::from(trw)).max(left_pad),
        top_pad + q_pad,
        &faint,
    );

    let bl = make_layout(
        widget,
        q_bl,
        9.5,
        pango::Weight::Medium,
        Some(plot_w * 0.46),
    );
    let (_, blh) = bl.pixel_size();
    draw_text(
        snapshot,
        &bl,
        left_pad + q_pad,
        (top_pad + plot_h - q_pad - f64::from(blh)).max(top_pad),
        &faint,
    );

    let br = make_layout(
        widget,
        q_br,
        9.5,
        pango::Weight::Medium,
        Some(plot_w * 0.46),
    );
    let (brw, brh) = br.pixel_size();
    draw_text(
        snapshot,
        &br,
        (left_pad + plot_w - q_pad - f64::from(brw)).max(left_pad),
        (top_pad + plot_h - q_pad - f64::from(brh)).max(top_pad),
        &faint,
    );
}
