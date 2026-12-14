use super::{
    code_card::CodeBlockCard,
    install_vertical_scroll_passthrough,
    parser::{CodeBlockData, DiagramBlockData},
    theme::MarkdownPalette,
};
use crate::i18n::{Key, text};
use anulus_diagram::{
    Color, DiagramEngine, DiagramError, EdgeLine, Marker, Point, Primitive, Rect, Scene, Shape,
    TextSpan, Theme,
};
use gtk4::{cairo, gdk, gio, glib, graphene, pango, prelude::*, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone, Debug)]
pub(super) struct DiagramHighlight {
    rect: Rect,
    fill: Color,
    border: Color,
    border_width: f64,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct DiagramCanvas {
        pub scene: RefCell<Option<Scene>>,
        pub(super) highlight: RefCell<Option<DiagramHighlight>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DiagramCanvas {
        const NAME: &'static str = "AnulusDiagramCanvas";
        type Type = super::DiagramCanvas;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for DiagramCanvas {}

    impl WidgetImpl for DiagramCanvas {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let scene = self.scene.borrow();
            let size = match (orientation, scene.as_ref()) {
                (gtk4::Orientation::Horizontal, Some(scene)) => {
                    scene.width.ceil().max(120.0) as i32
                }
                (gtk4::Orientation::Vertical, Some(scene)) => scene.height.ceil().max(48.0) as i32,
                (gtk4::Orientation::Horizontal, None) => 120,
                (gtk4::Orientation::Vertical, None) => 48,
                _ => 48,
            };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let scene_guard = self.scene.borrow();
            let Some(scene) = scene_guard.as_ref() else {
                return;
            };
            let widget = self.obj();
            let w = (widget.width() as f32).max(scene.width as f32).max(1.0);
            let h = (widget.height() as f32).max(scene.height as f32).max(1.0);
            let bounds = graphene::Rect::new(0.0, 0.0, w, h);

            {
                let cr = snapshot.append_cairo(&bounds);
                let highlight = self.highlight.borrow();
                draw_scene_geometry(&cr, scene, highlight.as_ref());
            }

            for primitive in &scene.primitives {
                if let Primitive::Text(span) = primitive {
                    draw_scene_text(&widget, snapshot, span);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct DiagramCanvas(ObjectSubclass<imp::DiagramCanvas>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl DiagramCanvas {
    pub fn new() -> Self {
        glib::Object::new()
    }

    pub fn set_scene(&self, scene: Option<Scene>) {
        *self.imp().scene.borrow_mut() = scene;
        *self.imp().highlight.borrow_mut() = None;
        self.queue_resize();
        self.queue_draw();
    }

    fn set_highlight(&self, highlight: Option<DiagramHighlight>) {
        *self.imp().highlight.borrow_mut() = highlight;
        self.queue_draw();
    }

    pub fn has_scene(&self) -> bool {
        self.imp().scene.borrow().is_some()
    }

    pub fn hit_test_at(&self, x: f64, y: f64) -> Option<(String, Rect, bool, bool)> {
        let scene = self.imp().scene.borrow();
        let hit = scene.as_ref()?.hit_test(Point { x, y })?;
        Some((
            hit.node_id.clone(),
            hit.rect,
            hit.can_collapse,
            hit.collapsed,
        ))
    }
}

pub struct DiagramCard {
    pub widget: gtk4::Box,
    stack: gtk4::Stack,
    canvas: DiagramCanvas,
    error_label: gtk4::Label,
    fallback_code: CodeBlockCard,
    data: DiagramBlockData,
    engine: Option<Arc<DiagramEngine>>,
    collapsed: Rc<RefCell<Vec<String>>>,
    dark: Rc<Cell<bool>>,
    width: Rc<Cell<f64>>,
    render_gen: Rc<Cell<u64>>,
}

impl DiagramCard {
    pub fn new(
        data: DiagramBlockData,
        initial: Result<Scene, DiagramError>,
        dark: bool,
        content_width: f64,
        engine: Option<Arc<DiagramEngine>>,
    ) -> Rc<Self> {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.add_css_class("markdown-diagram-card");
        widget.set_hexpand(true);

        let stack = gtk4::Stack::new();
        stack.set_vhomogeneous(false);
        stack.set_hhomogeneous(false);

        let canvas = DiagramCanvas::new();
        canvas.set_halign(gtk4::Align::Start);
        canvas.set_valign(gtk4::Align::Start);

        let scroller = gtk4::ScrolledWindow::builder()
            .child(&canvas)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        scroller.add_css_class("markdown-diagram-scroll");
        install_vertical_scroll_passthrough(&scroller);
        stack.add_named(&scroller, Some("canvas"));

        let fallback_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        fallback_box.add_css_class("markdown-diagram-fallback");
        let error_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let warn_icon = gtk4::Image::from_icon_name("dialog-warning-symbolic");
        warn_icon.add_css_class("warning-icon");
        warn_icon.set_valign(gtk4::Align::Start);
        let error_label = gtk4::Label::new(None);
        error_label.set_wrap(true);
        error_label.set_xalign(0.0);
        error_label.set_hexpand(true);
        error_label.add_css_class("markdown-diagram-error-text");
        error_row.append(&warn_icon);
        error_row.append(&error_label);
        fallback_box.append(&error_row);

        let fallback_code = CodeBlockCard::new(
            &CodeBlockData {
                language: Some("mermaid".to_owned()),
                code: data.source.clone(),
                closed: true,
            },
            dark,
        );
        fallback_box.append(&fallback_code.widget);
        stack.add_named(&fallback_box, Some("error"));

        widget.append(&stack);

        let card = Rc::new(Self {
            widget,
            stack,
            canvas,
            error_label,
            fallback_code,
            data,
            engine,
            collapsed: Rc::new(RefCell::new(Vec::new())),
            dark: Rc::new(Cell::new(dark)),
            width: Rc::new(Cell::new(content_width.max(120.0))),
            render_gen: Rc::new(Cell::new(0)),
        });

        card.apply_result(initial);
        card.bind_interactions();
        card
    }

    #[cfg(test)]
    pub fn is_fallback(&self) -> bool {
        self.stack.visible_child_name().as_deref() == Some("error")
    }

    #[cfg(test)]
    pub fn canvas(&self) -> &DiagramCanvas {
        &self.canvas
    }

    fn apply_result(&self, result: Result<Scene, DiagramError>) {
        match result {
            Ok(scene) => {
                self.canvas.set_scene(Some(scene));
                self.stack.set_visible_child_name("canvas");
            }
            Err(error) => {
                self.canvas.set_scene(None);
                self.error_label.set_text(error_message(&error));
                self.stack.set_visible_child_name("error");
            }
        }
    }

    fn bind_interactions(self: &Rc<Self>) {
        let motion = gtk4::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, x, y| {
                if let Some((_id, rect, true, collapsed)) = this.canvas.hit_test_at(x, y) {
                    let palette = MarkdownPalette::for_theme(this.dark.get());
                    this.canvas.set_highlight(Some(DiagramHighlight {
                        rect,
                        fill: palette.diagram_hover_fill,
                        border: palette.diagram_hover_border,
                        border_width: 1.5,
                    }));
                    this.canvas.set_cursor_from_name(Some("pointer"));
                    let tip = if collapsed {
                        text(Key::DiagramExpandTooltip)
                    } else {
                        text(Key::DiagramCollapseTooltip)
                    };
                    this.canvas.set_tooltip_text(Some(tip));
                } else {
                    this.canvas.set_highlight(None);
                    this.canvas.set_cursor(None);
                    this.canvas.set_tooltip_text(None);
                }
            }
        ));
        motion.connect_leave(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.canvas.set_highlight(None);
                this.canvas.set_cursor(None);
                this.canvas.set_tooltip_text(None);
            }
        ));
        self.canvas.add_controller(motion);

        let click = gtk4::GestureClick::new();
        click.connect_released(glib::clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _n, x, y| {
                if let Some((node_id, _rect, true, _collapsed)) = this.canvas.hit_test_at(x, y) {
                    {
                        let mut collapsed = this.collapsed.borrow_mut();
                        if let Some(pos) = collapsed.iter().position(|item| item == &node_id) {
                            collapsed.remove(pos);
                        } else {
                            collapsed.push(node_id);
                        }
                    }
                    this.rerender_async();
                }
            }
        ));
        self.canvas.add_controller(click);
    }

    pub fn apply_theme(self: &Rc<Self>, dark: bool) {
        let changed = self.dark.replace(dark) != dark;
        self.fallback_code.apply_theme(dark);
        if changed && self.canvas.has_scene() {
            self.rerender_async();
        }
    }

    pub fn relayout_to_width(self: &Rc<Self>, width: f64) {
        let width = width.max(120.0);
        if (width - self.width.get()).abs() < 12.0 {
            return;
        }
        self.width.set(width);
        if self.canvas.has_scene() {
            self.rerender_async();
        }
    }

    fn rerender_async(self: &Rc<Self>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let generation = self.render_gen.get().wrapping_add(1);
        self.render_gen.set(generation);
        let source = self.data.source.clone();
        let width = self.width.get();
        let theme = if self.dark.get() {
            Theme::Dark
        } else {
            Theme::Light
        };
        let collapsed = self.collapsed.borrow().clone();

        glib::MainContext::default().spawn_local(glib::clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let result = gio::spawn_blocking(move || {
                    engine.render_block(&source, true, 1, width, theme, &collapsed)
                })
                .await
                .unwrap_or_else(|_| {
                    Err(DiagramError::Engine {
                        kind: "worker".into(),
                    })
                });
                if this.render_gen.get() == generation {
                    this.apply_result(result);
                }
            }
        ));
    }
}

pub fn error_message(error: &DiagramError) -> &'static str {
    match error {
        DiagramError::Syntax { .. } => text(Key::DiagramSyntaxError),
        DiagramError::Unsupported { .. } | DiagramError::UnsupportedConstruct { .. } => {
            text(Key::DiagramUnsupportedError)
        }
        DiagramError::NotATree { .. }
        | DiagramError::MissingBlock { .. }
        | DiagramError::Engine { .. } => text(Key::DiagramRenderError),
    }
}

fn draw_scene_geometry(cr: &cairo::Context, scene: &Scene, highlight: Option<&DiagramHighlight>) {
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect {
                rect,
                radius,
                color,
            } => {
                set_color(cr, *color);
                draw_rounded_rect(cr, rect.x, rect.y, rect.width, rect.height, *radius);
                let _ = cr.fill();
            }
            Primitive::Line {
                from,
                to,
                width,
                color,
            } => {
                set_color(cr, *color);
                cr.set_line_width(*width);
                cr.set_dash(&[], 0.0);
                cr.move_to(from.x, from.y);
                cr.line_to(to.x, to.y);
                let _ = cr.stroke();
            }
            Primitive::GraphShape {
                rect,
                shape,
                outline,
                details,
                fill,
                stroke,
                stroke_width,
            } => {
                cr.set_dash(&[], 0.0);
                cr.set_line_width(*stroke_width);
                if outline.len() == 2 {
                    set_color(cr, *stroke);
                    cr.move_to(outline[0].x, outline[0].y);
                    cr.line_to(outline[1].x, outline[1].y);
                    let _ = cr.stroke();
                } else {
                    if outline.is_empty() && matches!(shape, Shape::Rectangle | Shape::Rounded) {
                        let radius = (rect.height / 2.0).min(10.0);
                        draw_rounded_rect(cr, rect.x, rect.y, rect.width, rect.height, radius);
                    } else if outline.is_empty() && *shape == Shape::Stadium {
                        let radius = rect.width.min(rect.height) / 2.0;
                        draw_rounded_rect(cr, rect.x, rect.y, rect.width, rect.height, radius);
                    } else if !outline.is_empty() {
                        polygon_path(cr, outline, true);
                    } else {
                        draw_rounded_rect(cr, rect.x, rect.y, rect.width, rect.height, 6.0);
                    }
                    if fill.a > 0.0 {
                        set_color(cr, *fill);
                        let _ = cr.fill_preserve();
                    }
                    if stroke.a > 0.0 && *stroke_width > 0.0 {
                        set_color(cr, *stroke);
                        let _ = cr.stroke();
                    } else {
                        cr.new_path();
                    }
                }
                if !details.is_empty() && stroke.a > 0.0 && *stroke_width > 0.0 {
                    set_color(cr, *stroke);
                    for poly in details {
                        if poly.len() >= 2 {
                            polygon_path(cr, poly, false);
                            let _ = cr.stroke();
                        }
                    }
                }
            }
            Primitive::LabelBackground { rect, color, .. } => {
                set_color(cr, *color);
                draw_rounded_rect(cr, rect.x, rect.y, rect.width, rect.height, 4.0);
                let _ = cr.fill();
            }
            Primitive::GraphPath {
                corner_radius,
                points,
                line,
                start,
                end,
                color,
                width,
                ..
            } => {
                if points.len() < 2 {
                    continue;
                }
                set_color(cr, *color);
                cr.set_line_width(*width);
                cr.set_line_join(cairo::LineJoin::Round);
                cr.set_line_cap(cairo::LineCap::Round);
                if *line == EdgeLine::Dotted {
                    cr.set_dash(&[4.0, 4.0], 0.0);
                } else {
                    cr.set_dash(&[], 0.0);
                }
                rounded_polyline_path(cr, points, *corner_radius);
                let _ = cr.stroke();
                cr.set_dash(&[], 0.0);
                draw_marker(cr, *start, points, true);
                draw_marker(cr, *end, points, false);
            }
            Primitive::Text(_) => {}
        }
    }

    if let Some(hl) = highlight {
        set_color(cr, hl.fill);
        draw_rounded_rect(cr, hl.rect.x, hl.rect.y, hl.rect.width, hl.rect.height, 7.0);
        let _ = cr.fill_preserve();
        set_color(cr, hl.border);
        cr.set_line_width(hl.border_width);
        let _ = cr.stroke();
    }
}

fn draw_scene_text(widget: &DiagramCanvas, snapshot: &gtk4::Snapshot, span: &TextSpan) {
    if span.text.is_empty() {
        return;
    }
    let layout = widget.create_pango_layout(Some(&span.text));
    let mut desc = pango::FontDescription::new();
    let family = if span.font_family.trim().is_empty() {
        "sans-serif"
    } else {
        span.font_family.as_str()
    };
    desc.set_family(family);
    desc.set_weight(pango_weight(span.font_weight));
    desc.set_absolute_size(span.font_size.max(1.0) * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));

    let baseline_px = f64::from(layout.baseline()) / f64::from(pango::SCALE);
    let top_y = span.baseline.y - baseline_px;
    let color = gdk::RGBA::new(
        span.color.r as f32,
        span.color.g as f32,
        span.color.b as f32,
        span.color.a as f32,
    );

    snapshot.save();
    snapshot.translate(&graphene::Point::new(span.baseline.x as f32, top_y as f32));
    snapshot.append_layout(&layout, &color);
    snapshot.restore();
}

fn pango_weight(weight: u16) -> pango::Weight {
    match weight {
        0..=349 => pango::Weight::Light,
        350..=449 => pango::Weight::Normal,
        450..=549 => pango::Weight::Medium,
        550..=649 => pango::Weight::Semibold,
        650..=799 => pango::Weight::Bold,
        _ => pango::Weight::Heavy,
    }
}

fn set_color(cr: &cairo::Context, color: Color) {
    cr.set_source_rgba(color.r, color.g, color.b, color.a);
}

fn draw_rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.clamp(0.0, (w / 2.0).min(h / 2.0));
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

fn polygon_path(cr: &cairo::Context, points: &[Point], closed: bool) {
    let Some(first) = points.first() else {
        return;
    };
    cr.move_to(first.x, first.y);
    for point in &points[1..] {
        cr.line_to(point.x, point.y);
    }
    if closed {
        cr.close_path();
    }
}

fn rounded_polyline_path(cr: &cairo::Context, points: &[Point], radius: f64) {
    let Some(first) = points.first() else {
        return;
    };
    cr.move_to(first.x, first.y);
    if points.len() > 2 {
        for i in 1..(points.len() - 1) {
            let a = points[i - 1];
            let b = points[i];
            let c = points[i + 1];
            let incoming = (b.x - a.x).hypot(b.y - a.y);
            let outgoing = (c.x - b.x).hypot(c.y - b.y);
            let r = radius.min(incoming / 2.0).min(outgoing / 2.0);
            if r > 0.001 && incoming > 0.0 && outgoing > 0.0 {
                let p1x = b.x + (a.x - b.x) * r / incoming;
                let p1y = b.y + (a.y - b.y) * r / incoming;
                let p2x = b.x + (c.x - b.x) * r / outgoing;
                let p2y = b.y + (c.y - b.y) * r / outgoing;
                cr.line_to(p1x, p1y);
                let cp1x = p1x + (2.0 / 3.0) * (b.x - p1x);
                let cp1y = p1y + (2.0 / 3.0) * (b.y - p1y);
                let cp2x = p2x + (2.0 / 3.0) * (b.x - p2x);
                let cp2y = p2y + (2.0 / 3.0) * (b.y - p2y);
                cr.curve_to(cp1x, cp1y, cp2x, cp2y, p2x, p2y);
            } else {
                cr.line_to(b.x, b.y);
            }
        }
    }
    if let Some(last) = points.last() {
        cr.line_to(last.x, last.y);
    }
}

fn draw_marker(cr: &cairo::Context, kind: Marker, points: &[Point], at_start: bool) {
    if kind == Marker::None || points.len() < 2 {
        return;
    }
    let (tip, next) = if at_start {
        (points[0], points[1])
    } else {
        (points[points.len() - 1], points[points.len() - 2])
    };
    let len = (tip.x - next.x).hypot(tip.y - next.y);
    if len <= 0.001 {
        return;
    }
    let ux = (tip.x - next.x) / len;
    let uy = (tip.y - next.y) / len;
    match kind {
        Marker::None => {}
        Marker::Arrow => {
            cr.move_to(tip.x, tip.y);
            cr.line_to(tip.x - ux * 9.0 - uy * 4.0, tip.y - uy * 9.0 + ux * 4.0);
            cr.line_to(tip.x - ux * 9.0 + uy * 4.0, tip.y - uy * 9.0 - ux * 4.0);
            cr.close_path();
            let _ = cr.fill();
        }
        Marker::Circle => {
            let cx = tip.x - ux * 4.25;
            let cy = tip.y - uy * 4.25;
            cr.set_line_width(1.5);
            cr.new_sub_path();
            cr.arc(cx, cy, 3.5, 0.0, std::f64::consts::TAU);
            let _ = cr.fill_preserve();
            let _ = cr.stroke();
        }
        Marker::Cross => {
            let cx = tip.x - ux * 5.0;
            let cy = tip.y - uy * 5.0;
            cr.set_line_width(1.5);
            for sign in [-1.0, 1.0] {
                cr.move_to(
                    cx - ux * 3.0 - uy * 3.0 * sign,
                    cy - uy * 3.0 + ux * 3.0 * sign,
                );
                cr.line_to(
                    cx + ux * 3.0 + uy * 3.0 * sign,
                    cy + uy * 3.0 - ux * 3.0 * sign,
                );
            }
            let _ = cr.stroke();
        }
    }
}
