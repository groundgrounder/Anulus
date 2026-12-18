use crate::settings::mapped_enum;
use anulus_diagram::{
    Color, DiagramError, EdgeLine, FontInfo, HitRegion, Marker, Metrics, Point, Primitive, Rect,
    Scene, Shape, TextSpan,
};
use std::ops::Range;

mapped_enum!(SceneEdgeLine, EdgeLine, Solid, Dotted, Thick);

mapped_enum!(SceneMarker, Marker, None, Arrow, Circle, Cross);

mapped_enum!(
    SceneShape,
    Shape,
    Rectangle,
    Container,
    Rounded,
    Circle,
    DoubleCircle,
    Stadium,
    Subroutine,
    Cylinder,
    Diamond,
    Hexagon,
    Asymmetric,
    Parallelogram,
    ParallelogramReverse,
    Trapezoid,
    TrapezoidReverse,
    Document,
    Cloud,
    Delay,
    NotchedRectangle,
    ManualInput,
    Comment,
    Text
);

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneSourceRange {
    pub start: u64,
    pub end: u64,
}

impl From<Range<usize>> for SceneSourceRange {
    fn from(value: Range<usize>) -> Self {
        Self {
            start: value.start as u64,
            end: value.end as u64,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ScenePoint {
    pub x: f64,
    pub y: f64,
}

impl From<Point> for ScenePoint {
    fn from(value: Point) -> Self {
        Self {
            x: value.x,
            y: value.y,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl From<Rect> for SceneRect {
    fn from(value: Rect) -> Self {
        Self {
            x: value.x,
            y: value.y,
            width: value.width,
            height: value.height,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneColor {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl From<Color> for SceneColor {
    fn from(value: Color) -> Self {
        Self {
            r: value.r,
            g: value.g,
            b: value.b,
            a: value.a,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneText {
    pub text: String,
    pub baseline: ScenePoint,
    pub width: f64,
    pub font_size: f64,
    pub font_weight: u16,
    pub font_family: String,
    pub color: SceneColor,
}

impl From<TextSpan> for SceneText {
    fn from(value: TextSpan) -> Self {
        Self {
            text: value.text,
            baseline: value.baseline.into(),
            width: value.width,
            font_size: value.font_size,
            font_weight: value.font_weight,
            font_family: value.font_family,
            color: value.color.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneFont {
    pub family: String,
    pub postscript_name: String,
    pub weight: u16,
}

impl From<FontInfo> for SceneFont {
    fn from(value: FontInfo) -> Self {
        Self {
            family: value.family,
            postscript_name: value.postscript_name,
            weight: value.weight,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneHit {
    pub label: String,
    pub prefix: Option<String>,
    pub node_id: String,
    pub rect: SceneRect,
    pub can_collapse: bool,
    pub collapsed: bool,
    pub source_range: SceneSourceRange,
    pub link_target: Option<String>,
    pub link_heading: Option<String>,
}

impl From<HitRegion> for SceneHit {
    fn from(value: HitRegion) -> Self {
        Self {
            label: value.label,
            prefix: value.prefix,
            node_id: value.node_id,
            rect: value.rect.into(),
            can_collapse: value.can_collapse,
            collapsed: value.collapsed,
            source_range: value.source_range.into(),
            link_target: value.link_target,
            link_heading: value.link_heading,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneMetrics {
    pub columns: u64,
    pub diagram_height: f64,
    pub min_font_px: f64,
    pub horizontal_overflow: bool,
    pub node_overlaps: u64,
    pub fonts: Vec<SceneFont>,
    pub layout_ms: f64,
    pub root_hue: Option<f64>,
    pub branch_hues: Vec<f64>,
    pub diagram_kind: String,
}

impl From<Metrics> for SceneMetrics {
    fn from(value: Metrics) -> Self {
        Self {
            columns: value.columns as u64,
            diagram_height: value.diagram_height,
            min_font_px: value.min_font_px,
            horizontal_overflow: value.horizontal_overflow,
            node_overlaps: value.node_overlaps as u64,
            fonts: value.fonts.into_iter().map(|item0| item0.into()).collect(),
            layout_ms: value.layout_ms,
            root_hue: value.root_hue,
            branch_hues: value.branch_hues,
            diagram_kind: value.diagram_kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct SceneData {
    pub width: f64,
    pub height: f64,
    pub primitives: Vec<ScenePrimitive>,
    pub hit_regions: Vec<SceneHit>,
    pub metrics: SceneMetrics,
}

impl From<Scene> for SceneData {
    fn from(value: Scene) -> Self {
        Self {
            width: value.width,
            height: value.height,
            primitives: value
                .primitives
                .into_iter()
                .map(|item0| item0.into())
                .collect(),
            hit_regions: value
                .hit_regions
                .into_iter()
                .map(|item0| item0.into())
                .collect(),
            metrics: value.metrics.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum ScenePrimitive {
    RoundedRect {
        rect: SceneRect,
        radius: f64,
        color: SceneColor,
    },
    Line {
        from: ScenePoint,
        to: ScenePoint,
        width: f64,
        color: SceneColor,
    },
    GraphPath {
        edge_id: u64,
        corner_radius: f64,
        points: Vec<ScenePoint>,
        source_range: SceneSourceRange,
        label_range: Option<SceneSourceRange>,
        line: SceneEdgeLine,
        start: SceneMarker,
        end: SceneMarker,
        color: SceneColor,
        width: f64,
    },
    GraphShape {
        rect: SceneRect,
        shape: SceneShape,
        outline: Vec<ScenePoint>,
        details: Vec<Vec<ScenePoint>>,
        fill: SceneColor,
        stroke: SceneColor,
        stroke_width: f64,
    },
    LabelBackground {
        edge_id: u64,
        rect: SceneRect,
        color: SceneColor,
    },
    Text {
        span: SceneText,
    },
}

impl From<Primitive> for ScenePrimitive {
    fn from(value: Primitive) -> Self {
        match value {
            Primitive::RoundedRect {
                rect,
                radius,
                color,
            } => Self::RoundedRect {
                rect: rect.into(),
                radius,
                color: color.into(),
            },
            Primitive::Line {
                from,
                to,
                width,
                color,
            } => Self::Line {
                from: from.into(),
                to: to.into(),
                width,
                color: color.into(),
            },
            Primitive::GraphPath {
                edge_id,
                corner_radius,
                points,
                source_range,
                label_range,
                line,
                start,
                end,
                color,
                width,
            } => Self::GraphPath {
                edge_id: edge_id as u64,
                corner_radius,
                points: points.into_iter().map(|item0| item0.into()).collect(),
                source_range: source_range.into(),
                label_range: label_range.map(|item0| item0.into()),
                line: line.into(),
                start: start.into(),
                end: end.into(),
                color: color.into(),
                width,
            },
            Primitive::GraphShape {
                rect,
                shape,
                outline,
                details,
                fill,
                stroke,
                stroke_width,
            } => Self::GraphShape {
                rect: rect.into(),
                shape: shape.into(),
                outline: outline.into_iter().map(|item0| item0.into()).collect(),
                details: details
                    .into_iter()
                    .map(|item0| item0.into_iter().map(|item1| item1.into()).collect())
                    .collect(),
                fill: fill.into(),
                stroke: stroke.into(),
                stroke_width,
            },
            Primitive::LabelBackground {
                edge_id,
                rect,
                color,
            } => Self::LabelBackground {
                edge_id: edge_id as u64,
                rect: rect.into(),
                color: color.into(),
            },
            Primitive::Text(span) => Self::Text { span: span.into() },
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error, uniffi::Error)]
pub enum DiagramFailureInfo {
    #[error("unsupported diagram {diagram_type}")]
    Unsupported { diagram_type: String },
    #[error("unsupported construct {kind}")]
    UnsupportedConstruct {
        range: SceneSourceRange,
        kind: String,
    },
    #[error("multiple parents in the tree")]
    NotATree { multi_parent: Vec<String> },
    #[error("diagram syntax error {kind}")]
    Syntax {
        range: SceneSourceRange,
        kind: String,
    },
    #[error("missing diagram block {requested}")]
    MissingBlock { requested: u64 },
    #[error("diagram engine error {kind}")]
    Engine { kind: String },
}

impl From<DiagramError> for DiagramFailureInfo {
    fn from(error: DiagramError) -> Self {
        match error {
            DiagramError::Unsupported { diagram_type } => Self::Unsupported { diagram_type },
            DiagramError::UnsupportedConstruct { range, kind } => Self::UnsupportedConstruct {
                range: range.into(),
                kind,
            },
            DiagramError::NotATree { multi_parent } => Self::NotATree { multi_parent },
            DiagramError::Syntax { range, kind } => Self::Syntax {
                range: range.into(),
                kind,
            },
            DiagramError::MissingBlock { requested } => Self::MissingBlock {
                requested: requested as u64,
            },
            DiagramError::Engine { kind } => Self::Engine { kind },
        }
    }
}
