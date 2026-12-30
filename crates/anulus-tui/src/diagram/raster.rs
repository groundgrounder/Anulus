//! Pure-Rust 2x software rasterizer over `anulus_diagram::Scene` using `tiny-skia` + `rustybuzz`.

use anulus_diagram::{
    Color as DiagramColor, DiagramEngine, EdgeLine, Marker, Point, Primitive, Scene,
    Theme as DiagramTheme,
};
use fontdb::{Database, Family, ID, Query, Source, Weight};
use rustybuzz::{
    Face, UnicodeBuffer,
    ttf_parser::{GlyphId, OutlineBuilder},
};
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use tiny_skia::{
    Color as SkiaColor, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke,
    StrokeDash, Transform,
};

const SUPERSAMPLE_SCALE: f64 = 2.0;
const MAX_CANVAS_DIM: u32 = 2048;
const MAX_CANVAS_PIXELS: u64 = 4_194_304;
const MAX_CACHED_FONT_BYTES: usize = 24 * 1024 * 1024;

pub struct RenderedPixmap {
    pub png_bytes: Vec<u8>,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub logical_width: f64,
    pub logical_height: f64,
}

type SharedFontData = Arc<dyn AsRef<[u8]> + Send + Sync>;

struct LoadedFont {
    data: SharedFontData,
    index: u32,
}

pub struct MermaidRasterizer {
    engine: DiagramEngine,
    fonts: Option<RasterFonts>,
}

impl MermaidRasterizer {
    pub fn new() -> Result<Self, String> {
        let engine = DiagramEngine::new().map_err(|e| e.to_string())?;
        let fonts = RasterFonts::new().ok();
        Ok(Self { engine, fonts })
    }

    pub fn render_png(
        &mut self,
        source: &str,
        logical_width: f64,
        is_dark: bool,
        base_rgb: [u8; 3],
    ) -> Option<RenderedPixmap> {
        let diagram_theme = if is_dark {
            DiagramTheme::Dark
        } else {
            DiagramTheme::Light
        };
        let scene = self
            .engine
            .render_block(
                source,
                true,
                1,
                logical_width.max(120.0),
                diagram_theme,
                &[],
            )
            .ok()?;
        rasterize_scene(&scene, base_rgb, self.fonts.as_mut())
    }
}

fn rasterize_scene(
    scene: &Scene,
    base_rgb: [u8; 3],
    mut fonts: Option<&mut RasterFonts>,
) -> Option<RenderedPixmap> {
    if !scene.width.is_finite()
        || !scene.height.is_finite()
        || scene.width <= 0.0
        || scene.height <= 0.0
    {
        return None;
    }
    let mut scale = SUPERSAMPLE_SCALE;
    if scene.width * scale > f64::from(MAX_CANVAS_DIM) {
        scale = f64::from(MAX_CANVAS_DIM) / scene.width;
    }
    if scene.height * scale > f64::from(MAX_CANVAS_DIM) {
        scale = scale.min(f64::from(MAX_CANVAS_DIM) / scene.height);
    }
    let mut px_w = (scene.width * scale).ceil().max(1.0) as u32;
    let mut px_h = (scene.height * scale).ceil().max(1.0) as u32;
    if u64::from(px_w) * u64::from(px_h) > MAX_CANVAS_PIXELS {
        let factor = (MAX_CANVAS_PIXELS as f64 / (f64::from(px_w) * f64::from(px_h))).sqrt();
        scale *= factor;
        px_w = (scene.width * scale)
            .ceil()
            .clamp(1.0, f64::from(MAX_CANVAS_DIM)) as u32;
        px_h = (scene.height * scale)
            .ceil()
            .clamp(1.0, f64::from(MAX_CANVAS_DIM)) as u32;
    }

    let mut pixmap = Pixmap::new(px_w, px_h)?;
    // Pre-composite scene over opaque theme base background.
    pixmap.fill(SkiaColor::from_rgba8(
        base_rgb[0],
        base_rgb[1],
        base_rgb[2],
        255,
    ));
    let s = scale as f32;

    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect {
                rect,
                radius,
                color,
            } => {
                draw_rounded_rect(
                    &mut pixmap,
                    rect.x as f32 * s,
                    rect.y as f32 * s,
                    rect.width as f32 * s,
                    rect.height as f32 * s,
                    *radius as f32 * s,
                    *color,
                );
            }
            Primitive::LabelBackground { rect, color, .. } => {
                draw_rounded_rect(
                    &mut pixmap,
                    rect.x as f32 * s,
                    rect.y as f32 * s,
                    rect.width as f32 * s,
                    rect.height as f32 * s,
                    3.0 * s,
                    *color,
                );
            }
            Primitive::Line {
                from,
                to,
                width,
                color,
            } => {
                let mut pb = PathBuilder::new();
                pb.move_to(from.x as f32 * s, from.y as f32 * s);
                pb.line_to(to.x as f32 * s, to.y as f32 * s);
                if let Some(path) = pb.finish() {
                    let paint = solid_paint(*color);
                    let stroke = Stroke {
                        width: (*width as f32 * s).max(0.5),
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                }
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
                draw_graph_path(
                    &mut pixmap,
                    points,
                    *corner_radius,
                    *line,
                    *start,
                    *end,
                    *color,
                    *width,
                    s,
                );
            }
            Primitive::GraphShape {
                outline,
                details,
                fill,
                stroke,
                stroke_width,
                ..
            } => {
                if outline.len() >= 2 {
                    let mut pb = PathBuilder::new();
                    pb.move_to(outline[0].x as f32 * s, outline[0].y as f32 * s);
                    for p in &outline[1..] {
                        pb.line_to(p.x as f32 * s, p.y as f32 * s);
                    }
                    pb.close();
                    if let Some(path) = pb.finish() {
                        let fill_paint = solid_paint(*fill);
                        pixmap.fill_path(
                            &path,
                            &fill_paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                        if *stroke_width > 0.0 && stroke.a > 0.0 {
                            let stroke_paint = solid_paint(*stroke);
                            let st = Stroke {
                                width: (*stroke_width as f32 * s).max(0.5),
                                line_join: LineJoin::Round,
                                ..Stroke::default()
                            };
                            pixmap.stroke_path(
                                &path,
                                &stroke_paint,
                                &st,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }
                for detail in details {
                    if detail.len() >= 2 {
                        let mut pb = PathBuilder::new();
                        pb.move_to(detail[0].x as f32 * s, detail[0].y as f32 * s);
                        for p in &detail[1..] {
                            pb.line_to(p.x as f32 * s, p.y as f32 * s);
                        }
                        if let Some(path) = pb.finish() {
                            let stroke_paint = solid_paint(*stroke);
                            let st = Stroke {
                                width: (*stroke_width as f32 * s).max(0.5),
                                line_cap: LineCap::Round,
                                line_join: LineJoin::Round,
                                ..Stroke::default()
                            };
                            pixmap.stroke_path(
                                &path,
                                &stroke_paint,
                                &st,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }
            }
            Primitive::Text(span) => {
                if let Some(font_mgr) = fonts.as_deref_mut()
                    && span.width > 0.0
                    && !span.text.is_empty()
                {
                    font_mgr.draw_text(
                        &mut pixmap,
                        &span.text,
                        span.baseline.x as f32 * s,
                        span.baseline.y as f32 * s,
                        span.font_size as f32 * s,
                        span.font_weight,
                        &span.font_family,
                        span.color,
                    );
                }
            }
        }
    }

    let png_bytes = pixmap.encode_png().ok()?;
    Some(RenderedPixmap {
        png_bytes,
        pixel_width: px_w,
        pixel_height: px_h,
        logical_width: scene.width,
        logical_height: scene.height,
    })
}

fn solid_paint(color: DiagramColor) -> Paint<'static> {
    let mut paint = Paint::default();
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    paint.set_color_rgba8(r, g, b, a);
    paint.anti_alias = true;
    paint
}

fn draw_rounded_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: DiagramColor,
) {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let r = if radius.is_finite() {
        radius.clamp(0.0, (w * 0.5).min(h * 0.5))
    } else {
        0.0
    };
    let mut pb = PathBuilder::new();
    if r <= 0.01 {
        pb.move_to(x, y);
        pb.line_to(x + w, y);
        pb.line_to(x + w, y + h);
        pb.line_to(x, y + h);
        pb.close();
    } else {
        const K: f32 = 0.552_284_8;
        let c = r * K;
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + c, y, x + w, y + r - c, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - r + c, x + w - r + c, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - c, y + h, x, y + h - r + c, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
        pb.close();
    }
    if let Some(path) = pb.finish() {
        let paint = solid_paint(color);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_graph_path(
    pixmap: &mut Pixmap,
    points: &[Point],
    corner_radius: f64,
    line: EdgeLine,
    start: Marker,
    end: Marker,
    color: DiagramColor,
    width: f64,
    s: f32,
) {
    if let Some(first) = points.first() {
        let mut pb = PathBuilder::new();
        pb.move_to(first.x as f32 * s, first.y as f32 * s);
        for triple in points.windows(3) {
            let (a, b, c) = (triple[0], triple[1], triple[2]);
            let incoming = (b.x - a.x).hypot(b.y - a.y);
            let outgoing = (c.x - b.x).hypot(c.y - b.y);
            let radius = corner_radius.min(incoming / 2.0).min(outgoing / 2.0);
            if radius > 0.001 && incoming > 0.0 && outgoing > 0.0 {
                let bx = (b.x + (a.x - b.x) * radius / incoming) as f32 * s;
                let by = (b.y + (a.y - b.y) * radius / incoming) as f32 * s;
                let ax = (b.x + (c.x - b.x) * radius / outgoing) as f32 * s;
                let ay = (b.y + (c.y - b.y) * radius / outgoing) as f32 * s;
                pb.line_to(bx, by);
                pb.quad_to(b.x as f32 * s, b.y as f32 * s, ax, ay);
            } else {
                pb.line_to(b.x as f32 * s, b.y as f32 * s);
            }
        }
        if let Some(last) = points.last() {
            pb.line_to(last.x as f32 * s, last.y as f32 * s);
        }
        if let Some(path) = pb.finish() {
            let paint = solid_paint(color);
            let dash = if line == EdgeLine::Dotted {
                StrokeDash::new(vec![4.0 * s, 4.0 * s], 0.0)
            } else {
                None
            };
            let stroke = Stroke {
                width: (width as f32 * s).max(0.75),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
    draw_marker(pixmap, start, points, true, color, s);
    draw_marker(pixmap, end, points, false, color, s);
}

fn draw_marker(
    pixmap: &mut Pixmap,
    marker: Marker,
    points: &[Point],
    at_start: bool,
    color: DiagramColor,
    s: f32,
) {
    let (Some(point), Some(next)) = (if at_start {
        (points.first(), points.get(1))
    } else {
        (points.last(), points.get(points.len().saturating_sub(2)))
    }) else {
        return;
    };
    if marker == Marker::None {
        return;
    }
    let dx = point.x - next.x;
    let dy = point.y - next.y;
    let len = dx.hypot(dy).max(0.001);
    let ux = dx / len;
    let uy = dy / len;
    let paint = solid_paint(color);
    match marker {
        Marker::None => {}
        Marker::Arrow => {
            let bx = point.x - ux * 9.0;
            let by = point.y - uy * 9.0;
            let px = -uy * 4.0;
            let py = ux * 4.0;
            let mut pb = PathBuilder::new();
            pb.move_to(point.x as f32 * s, point.y as f32 * s);
            pb.line_to((bx + px) as f32 * s, (by + py) as f32 * s);
            pb.line_to((bx - px) as f32 * s, (by - py) as f32 * s);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
        Marker::Circle => {
            let cx = (point.x - ux * 4.25) as f32 * s;
            let cy = (point.y - uy * 4.25) as f32 * s;
            let mut pb = PathBuilder::new();
            pb.push_circle(cx, cy, 3.5 * s);
            if let Some(path) = pb.finish() {
                pixmap.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                let stroke = Stroke {
                    width: (1.5 * s).max(0.75),
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        Marker::Cross => {
            let cx = point.x - ux * 5.0;
            let cy = point.y - uy * 5.0;
            let stroke = Stroke {
                width: (1.5 * s).max(0.75),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            for sign in [-1.0, 1.0] {
                let mut pb = PathBuilder::new();
                pb.move_to(
                    (cx - ux * 3.0 - uy * 3.0 * sign) as f32 * s,
                    (cy - uy * 3.0 + ux * 3.0 * sign) as f32 * s,
                );
                pb.line_to(
                    (cx + ux * 3.0 + uy * 3.0 * sign) as f32 * s,
                    (cy + uy * 3.0 - ux * 3.0 * sign) as f32 * s,
                );
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                }
            }
        }
    }
}

struct SkiaOutline<'a> {
    pb: &'a mut PathBuilder,
    origin_x: f32,
    origin_y: f32,
    scale: f32,
}

impl OutlineBuilder for SkiaOutline<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(
            self.origin_x + x * self.scale,
            self.origin_y - y * self.scale,
        );
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(
            self.origin_x + x * self.scale,
            self.origin_y - y * self.scale,
        );
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.pb.quad_to(
            self.origin_x + x1 * self.scale,
            self.origin_y - y1 * self.scale,
            self.origin_x + x * self.scale,
            self.origin_y - y * self.scale,
        );
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.origin_x + x1 * self.scale,
            self.origin_y - y1 * self.scale,
            self.origin_x + x2 * self.scale,
            self.origin_y - y2 * self.scale,
            self.origin_x + x * self.scale,
            self.origin_y - y * self.scale,
        );
    }

    fn close(&mut self) {
        self.pb.close();
    }
}

struct RasterFonts {
    db: Database,
    faces: HashMap<ID, LoadedFont>,
    files: HashMap<PathBuf, SharedFontData>,
    cached_bytes: usize,
    fallback_id: ID,
}

impl RasterFonts {
    fn new() -> Result<Self, String> {
        let mut db = Database::new();
        db.load_system_fonts();
        let fallback_id = db
            .faces()
            .next()
            .map(|f| f.id)
            .ok_or_else(|| "no system font available".to_owned())?;
        Ok(Self {
            db,
            faces: HashMap::new(),
            files: HashMap::new(),
            cached_bytes: 0,
            fallback_id,
        })
    }

    fn load(&mut self, id: ID) -> bool {
        if self.faces.contains_key(&id) {
            return true;
        }
        let Some(info) = self.db.face(id) else {
            return false;
        };
        let index = info.index;
        let data: SharedFontData = match &info.source {
            Source::Binary(data) | Source::SharedFile(_, data) => data.clone(),
            Source::File(path) => {
                if let Some(existing) = self.files.get(path) {
                    existing.clone()
                } else {
                    let Ok(bytes) = std::fs::read(path) else {
                        return false;
                    };
                    if self.cached_bytes.saturating_add(bytes.len()) > MAX_CACHED_FONT_BYTES
                        && !self.faces.is_empty()
                    {
                        return false;
                    }
                    let shared: SharedFontData = Arc::new(bytes);
                    self.cached_bytes = self
                        .cached_bytes
                        .saturating_add(shared.as_ref().as_ref().len());
                    self.files.insert(path.clone(), shared.clone());
                    shared
                }
            }
        };
        if Face::from_slice(data.as_ref().as_ref(), index).is_none_or(|f| f.units_per_em() == 0) {
            return false;
        }
        self.faces.insert(id, LoadedFont { data, index });
        true
    }

    fn select_face(&mut self, ch: char, family: &str, weight: u16) -> Option<ID> {
        let query = Query {
            families: &[Family::Name(family), Family::SansSerif],
            weight: Weight(weight),
            ..Query::default()
        };
        if let Some(id) = self.db.query(&query)
            && self.load(id)
            && self.supports(id, ch)
        {
            return Some(id);
        }
        let all_ids: Vec<ID> = self.db.faces().map(|f| f.id).collect();
        for id in all_ids {
            if self.load(id) && self.supports(id, ch) {
                return Some(id);
            }
        }
        self.load(self.fallback_id).then_some(self.fallback_id)
    }

    fn supports(&self, id: ID, ch: char) -> bool {
        let Some(loaded) = self.faces.get(&id) else {
            return false;
        };
        Face::from_slice(loaded.data.as_ref().as_ref(), loaded.index)
            .and_then(|f| f.glyph_index(ch))
            .is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        mut cursor_x: f32,
        baseline_y: f32,
        font_size_px: f32,
        weight: u16,
        family: &str,
        color: DiagramColor,
    ) {
        let paint = solid_paint(color);
        let mut run = String::new();
        let mut run_id: Option<ID> = None;

        for ch in text.chars() {
            let next_id = self.select_face(ch, family, weight);
            if run_id != next_id && !run.is_empty() {
                if let Some(id) = run_id {
                    cursor_x =
                        self.draw_run(pixmap, id, &run, cursor_x, baseline_y, font_size_px, &paint);
                }
                run.clear();
            }
            run_id = next_id;
            run.push(ch);
        }
        if !run.is_empty()
            && let Some(id) = run_id
        {
            let _ = self.draw_run(pixmap, id, &run, cursor_x, baseline_y, font_size_px, &paint);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &self,
        pixmap: &mut Pixmap,
        id: ID,
        text: &str,
        mut cursor_x: f32,
        baseline_y: f32,
        font_size_px: f32,
        paint: &Paint<'_>,
    ) -> f32 {
        let Some(loaded) = self.faces.get(&id) else {
            return cursor_x;
        };
        let Some(face) = Face::from_slice(loaded.data.as_ref().as_ref(), loaded.index) else {
            return cursor_x;
        };
        let upm = (face.units_per_em().max(1)) as f32;
        let px_per_unit = font_size_px / upm;

        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        let shaped = rustybuzz::shape(&face, &[], buffer);
        let infos = shaped.glyph_infos();
        let positions = shaped.glyph_positions();

        let mut pb = PathBuilder::new();
        for (info, pos) in infos.iter().zip(positions.iter()) {
            let ox = cursor_x + pos.x_offset as f32 * px_per_unit;
            let oy = baseline_y - pos.y_offset as f32 * px_per_unit;
            let mut adapter = SkiaOutline {
                pb: &mut pb,
                origin_x: ox,
                origin_y: oy,
                scale: px_per_unit,
            };
            let _ = face.outline_glyph(GlyphId(info.glyph_id as u16), &mut adapter);
            cursor_x += pos.x_advance as f32 * px_per_unit;
        }
        if let Some(path) = pb.finish() {
            pixmap.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
        }
        cursor_x
    }
}
