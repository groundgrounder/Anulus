//! 22 大 Mermaid 图型共用的统一视觉设计系统（极简现代技术文档风）。
//!
//! 所有图型共享同一套画布表面、卡片边界与微浮层次、连线度量、
//! 6 色协调 OKLCH 点缀色序及浅/深双主题独立对比度调校。

use crate::er::ErKey;
use crate::sequence::FragmentKind;
use crate::{Color, Point, Primitive, Rect, Shape, Style, Theme};

/// 统一画布外圆角。
pub const CANVAS_RADIUS: f64 = 14.0;
/// 统一画布 1 px 细腻外描边宽度。
pub const CANVAS_BORDER_WIDTH: f64 = 1.0;
/// 统一卡片圆角（与 `shape::outline` 保持一致）。
pub const CARD_RADIUS: f64 = 10.0;
/// 统一卡片描边线宽。
pub const CARD_STROKE_WIDTH: f64 = 1.15;
/// 统一容器（Subgraph / Namespace / Composite / Fragment）描边线宽。
pub const CONTAINER_STROKE_WIDTH: f64 = 1.15;
/// 统一连线圆润转角半径。
pub const EDGE_CORNER_RADIUS: f64 = 8.0;
/// 统一标准连线宽度（1.4–1.5 px）。
pub const EDGE_WIDTH: f64 = 1.45;
/// 统一粗连线宽度。
pub const EDGE_WIDTH_THICK: f64 = 2.2;
/// 辅助虚线与便签引线宽度。
pub const EDGE_WIDTH_SUBTLE: f64 = 1.15;
/// 卡片内部分隔线宽度。
pub const DIVIDER_WIDTH: f64 = 1.0;
/// 时序图生命线宽度。
pub const LIFELINE_WIDTH: f64 = 1.25;
/// 边标签胶囊水平内边距（正常充裕空间）。
pub const EDGE_LABEL_PAD_X: f64 = 6.0;
/// 极窄短边（如 28 px 节点间隙）无法居中容纳宽胶囊时的紧凑回退内边距。
pub const EDGE_LABEL_PAD_X_COMPACT: f64 = 2.0;

/// 统一 6 色低饱和协调 OKLCH 色相序列：蓝 / 青绿 / 靛紫 / 琥珀 / 翠绿 / 玫红。
pub const ACCENT_HUES: [f64; 6] = [252.0, 192.0, 286.0, 66.0, 154.0, 12.0];

/// 语义点缀色枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Blue,
    Teal,
    Indigo,
    Amber,
    Emerald,
    Rose,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Blue,
        Self::Teal,
        Self::Indigo,
        Self::Amber,
        Self::Emerald,
        Self::Rose,
    ];

    pub const fn hue(self) -> f64 {
        match self {
            Self::Blue => ACCENT_HUES[0],
            Self::Teal => ACCENT_HUES[1],
            Self::Indigo => ACCENT_HUES[2],
            Self::Amber => ACCENT_HUES[3],
            Self::Emerald => ACCENT_HUES[4],
            Self::Rose => ACCENT_HUES[5],
        }
    }
}

/// 卡片视觉样式（底色、表头着色带、描边、正文色、分隔线）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardStyle {
    pub fill: Color,
    pub header_fill: Color,
    pub stroke: Color,
    pub text: Color,
    pub divider: Color,
}

/// 胶囊微徽章视觉样式（用于 ER PK/FK/UK 与 Sequence Fragment 角标）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadgeStyle {
    pub fill: Color,
    pub border: Color,
    pub text: Color,
}

/// 跨 22 大图型的单一权威设计令牌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiagramTheme {
    pub theme: Theme,
    pub dark: bool,
    pub canvas_bg: Color,
    pub canvas_border: Color,
    pub card_fill: Color,
    pub card_stroke: Color,
    pub card_shadow: Color,
    pub card_header_fill: Color,
    pub divider: Color,
    pub container_fill: Color,
    pub container_stroke: Color,
    pub container_header_fill: Color,
    pub container_title: Color,
    pub text: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub edge: Color,
    pub edge_reply: Color,
    pub edge_label_bg: Color,
    pub edge_label_border: Color,
    pub edge_label_text: Color,
    pub lifeline: Color,
    pub activation_fill: Color,
    pub actor_fill: Color,
    pub actor_icon: Color,
    pub note_fill: Color,
    pub note_stroke: Color,
    pub note_text: Color,
    pub pseudo_ink: Color,
}

impl DiagramTheme {
    pub fn new(theme: Theme) -> Self {
        let dark = theme == Theme::Dark;
        let neutral = |light_l, dark_l, light_c, dark_c| {
            Color::oklch(
                if dark { dark_l } else { light_l },
                if dark { dark_c } else { light_c },
                if dark { 260.0 } else { 255.0 },
            )
        };
        let blue = Accent::Blue.hue();
        Self {
            theme,
            dark,
            canvas_bg: neutral(0.985, 0.195, 0.003, 0.008),
            canvas_border: neutral(0.895, 0.305, 0.008, 0.012),
            card_fill: if dark {
                Color::oklch(0.242, 0.010, 260.0)
            } else {
                Color {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 1.0,
                }
            },
            card_stroke: neutral(0.790, 0.395, 0.015, 0.016),
            card_shadow: if dark {
                Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.28,
                }
            } else {
                Color {
                    r: 0.07,
                    g: 0.10,
                    b: 0.18,
                    a: 0.065,
                }
            },
            card_header_fill: neutral(0.955, 0.282, 0.012, 0.016),
            divider: neutral(0.885, 0.345, 0.010, 0.014),
            container_fill: neutral(0.958, 0.222, 0.009, 0.010),
            container_stroke: neutral(0.832, 0.355, 0.014, 0.015),
            container_header_fill: neutral(0.935, 0.258, 0.014, 0.015),
            container_title: neutral(0.32, 0.84, 0.018, 0.014),
            text: neutral(0.21, 0.935, 0.014, 0.008),
            text_secondary: neutral(0.38, 0.80, 0.014, 0.010),
            text_muted: neutral(0.51, 0.65, 0.014, 0.012),
            edge: Color::oklch(if dark { 0.66 } else { 0.51 }, 0.024, 255.0),
            edge_reply: Color::oklch(if dark { 0.57 } else { 0.59 }, 0.016, 255.0),
            edge_label_bg: if dark {
                Color::oklch(0.248, 0.012, 260.0)
            } else {
                Color::oklch(0.996, 0.003, 255.0)
            },
            edge_label_border: neutral(0.855, 0.365, 0.012, 0.016),
            edge_label_text: neutral(0.33, 0.86, 0.014, 0.010),
            lifeline: neutral(0.835, 0.340, 0.010, 0.012),
            activation_fill: Color::oklch(if dark { 0.66 } else { 0.64 }, 0.095, blue)
                .with_alpha(if dark { 0.34 } else { 0.22 }),
            actor_fill: Color::oklch(
                if dark { 0.268 } else { 0.962 },
                if dark { 0.028 } else { 0.020 },
                blue,
            ),
            actor_icon: Color::oklch(
                if dark { 0.76 } else { 0.47 },
                if dark { 0.10 } else { 0.115 },
                blue,
            ),
            note_fill: Color::oklch(
                if dark { 0.262 } else { 0.976 },
                if dark { 0.026 } else { 0.022 },
                if dark { 78.0 } else { 82.0 },
            ),
            note_stroke: Color::oklch(if dark { 0.45 } else { 0.855 }, 0.055, 78.0),
            note_text: neutral(0.28, 0.90, 0.016, 0.012),
            pseudo_ink: Color::oklch(if dark { 0.78 } else { 0.34 }, 0.024, 255.0),
        }
    }

    pub fn tone(self, day_l: f64, night_l: f64, chroma: f64, hue: f64) -> Color {
        Color::oklch(if self.dark { night_l } else { day_l }, chroma, hue)
    }

    /// 强调色文字 / 一级分支标题色（浅/深独立调校，保证可读对比度）。
    pub fn accent_ink(self, accent: Accent) -> Color {
        self.title_for_hue(accent.hue())
    }

    /// 按色相生成标题强调色（Mindmap 分支头与自定义根色相共用）。
    pub fn title_for_hue(self, hue: f64) -> Color {
        // 琥珀色相在浅色下略微压低明度以避免发黄发浅。
        let warm = (hue - 66.0).abs().min(360.0 - (hue - 66.0).abs()) < 26.0;
        let l = if self.dark {
            if warm { 0.79 } else { 0.77 }
        } else if warm {
            0.46
        } else {
            0.47
        };
        let c = if self.dark { 0.098 } else { 0.115 };
        Color::oklch(l, c, hue)
    }

    /// Mindmap 缩进引导竖线色。
    pub fn guide_for_hue(self, hue: f64) -> Color {
        Color::oklch(
            if self.dark { 0.39 } else { 0.855 },
            if self.dark { 0.045 } else { 0.038 },
            hue,
        )
    }

    /// Mindmap 根节点底部分隔线色（自定义根色相时同步着色）。
    pub fn rule_for_hue(self, hue: f64) -> Color {
        Color::oklch(
            if self.dark { 0.48 } else { 0.76 },
            if self.dark { 0.08 } else { 0.085 },
            hue,
        )
    }

    /// 语义形状的轻盈点缀填充与描边（低饱和 OKLCH，浅/深独立校准）。
    pub fn semantic_tint(self, accent: Accent) -> (Color, Color) {
        let hue = accent.hue();
        let fill = Color::oklch(
            if self.dark { 0.268 } else { 0.964 },
            if self.dark { 0.028 } else { 0.020 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.48 } else { 0.755 },
            if self.dark { 0.072 } else { 0.068 },
            hue,
        );
        (fill, stroke)
    }

    /// Flowchart 默认语义节点配色：起止胶囊/圆/云用淡蓝、判断菱形/六边形用淡琥珀、
    /// 数据库圆柱用淡青绿、文档/切角卡用淡靛紫、梯形/手动输入用淡翠绿、延迟用淡玫红、
    /// 注释用便签暖底、纯文字无底无框。
    pub fn flowchart_semantic_node(self, shape: Shape) -> (Color, Color) {
        match shape {
            Shape::Stadium | Shape::Circle | Shape::DoubleCircle | Shape::Cloud => {
                self.semantic_tint(Accent::Blue)
            }
            Shape::Diamond | Shape::Hexagon => self.semantic_tint(Accent::Amber),
            Shape::Cylinder => self.semantic_tint(Accent::Teal),
            Shape::Document | Shape::NotchedRectangle => self.semantic_tint(Accent::Indigo),
            Shape::Trapezoid | Shape::TrapezoidReverse | Shape::ManualInput => {
                self.semantic_tint(Accent::Emerald)
            }
            Shape::Delay => self.semantic_tint(Accent::Rose),
            Shape::Comment => (self.note_fill, self.note_stroke),
            Shape::Text => (Color::TRANSPARENT, Color::TRANSPARENT),
            _ => (self.card_fill, self.card_stroke),
        }
    }

    /// 按自定义 `classDef`/`style` 调和 Flowchart 节点颜色：
    /// 保留用户色相；浅色下尊重显式 CSS 并保证文本对比度，深色下自动调和亮底色以融入暗色画布。
    pub fn flowchart_node_colors(self, shape: Shape, style: &Style) -> (Color, Color, Color) {
        let (default_fill, default_stroke) = self.flowchart_semantic_node(shape);
        let raw_fill = style.fill.as_deref().and_then(Color::parse_css);
        let raw_stroke = style.stroke.as_deref().and_then(Color::parse_css);
        let raw_text = style.color.as_deref().and_then(Color::parse_css);

        let fill = match raw_fill {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() > 0.35 => {
                Color::oklch(0.285, 0.044, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_fill,
        };
        let stroke = match raw_stroke {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() < 0.18 => {
                Color::oklch(0.60, 0.095, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => raw_fill.map_or(default_stroke, |c| {
                Color::oklch(if self.dark { 0.56 } else { 0.66 }, 0.085, c.hue())
            }),
        };
        let text = match raw_text {
            Some(c) if !self.dark => c,
            Some(c) => {
                if fill.a >= 0.15 && c.contrast_ratio(fill) >= 4.5 {
                    c
                } else {
                    self.contrast_text(fill)
                }
            }
            None => {
                if raw_fill.is_some() && fill.a >= 0.15 && self.text.contrast_ratio(fill) < 4.5 {
                    self.contrast_text(fill)
                } else {
                    self.text
                }
            }
        };
        (fill, stroke, text)
    }

    /// Flowchart Subgraph 容器配色（支持 `style`/`classDef` 覆盖并保证标题可读）。
    pub fn flowchart_container_colors(self, style: &Style) -> (Color, Color, Color) {
        self.flowchart_container_colors_at_depth(style, 0)
    }

    /// 按嵌套深度微调 Flowchart Subgraph 表面填充与描边对比度（深度 0 与原单层配色逐字节一致）。
    pub fn flowchart_container_colors_at_depth(
        self,
        style: &Style,
        depth: usize,
    ) -> (Color, Color, Color) {
        let raw_fill = style.fill.as_deref().and_then(Color::parse_css);
        let raw_stroke = style.stroke.as_deref().and_then(Color::parse_css);
        let raw_text = style.color.as_deref().and_then(Color::parse_css);

        let default_fill = if depth == 0 {
            self.container_fill
        } else {
            let step = (depth.min(6)) as f64;
            if self.dark {
                Color::oklch(
                    (0.222 + step * 0.024).min(0.35),
                    0.011 + step * 0.002,
                    260.0,
                )
            } else {
                Color::oklch(
                    (0.958 - step * 0.022).max(0.865),
                    0.010 + step * 0.002,
                    255.0,
                )
            }
        };
        let default_stroke = if depth == 0 {
            self.container_stroke
        } else {
            let step = (depth.min(6)) as f64;
            if self.dark {
                Color::oklch((0.355 + step * 0.036).min(0.56), 0.018, 260.0)
            } else {
                Color::oklch((0.832 - step * 0.038).max(0.64), 0.018, 255.0)
            }
        };

        let fill = match raw_fill {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() > 0.35 => {
                Color::oklch(0.235, 0.026, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_fill,
        };
        let stroke = match raw_stroke {
            Some(c) if self.dark && c.a >= 0.15 && c.relative_luminance() < 0.18 => {
                Color::oklch(0.54, 0.075, c.hue()).with_alpha(c.a)
            }
            Some(c) => c,
            None => default_stroke,
        };
        let title = match raw_text {
            Some(c) if !self.dark => c,
            Some(c) => {
                if fill.a >= 0.15 && c.contrast_ratio(fill) >= 4.5 {
                    c
                } else {
                    self.contrast_text(fill)
                }
            }
            None => {
                if raw_fill.is_some() && fill.a >= 0.15 {
                    if self.container_title.contrast_ratio(fill) >= 4.5 {
                        self.container_title
                    } else {
                        self.contrast_text(fill)
                    }
                } else {
                    self.container_title
                }
            }
        };
        (fill, stroke, title)
    }

    /// 按嵌套深度微调 Flowchart Subgraph 表头带填充色（深度 0 与 `container_header_fill` 一致）。
    pub fn container_header_fill_at_depth(self, depth: usize) -> Color {
        if depth == 0 {
            return self.container_header_fill;
        }
        let step = (depth.min(6)) as f64;
        if self.dark {
            Color::oklch(
                (0.258 + step * 0.026).min(0.39),
                0.016 + step * 0.002,
                260.0,
            )
        } else {
            Color::oklch(
                (0.935 - step * 0.024).max(0.835),
                0.015 + step * 0.002,
                255.0,
            )
        }
    }

    /// Class / ER 实体卡片视觉样式（统一表头着色带与 `classDef` 主题调和）。
    pub fn uml_card(self, style: Option<&Style>) -> CardStyle {
        let Some(style) = style else {
            return CardStyle {
                fill: self.card_fill,
                header_fill: self.card_header_fill,
                stroke: self.card_stroke,
                text: self.text,
                divider: self.divider,
            };
        };
        let fill_hue = style
            .fill
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);
        let stroke_hue = style
            .stroke
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue)
            .or(fill_hue);
        let text_hue = style
            .color
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);

        let fill = fill_hue.map_or(self.card_fill, |h| {
            Color::oklch(
                if self.dark { 0.258 } else { 0.986 },
                if self.dark { 0.022 } else { 0.012 },
                h,
            )
        });
        let header_fill = fill_hue.map_or(self.card_header_fill, |h| {
            Color::oklch(
                if self.dark { 0.302 } else { 0.946 },
                if self.dark { 0.036 } else { 0.028 },
                h,
            )
        });
        let stroke = stroke_hue.map_or(self.card_stroke, |h| {
            Color::oklch(
                if self.dark { 0.50 } else { 0.72 },
                if self.dark { 0.072 } else { 0.068 },
                h,
            )
        });
        let divider = stroke_hue.map_or(self.divider, |h| {
            Color::oklch(
                if self.dark { 0.38 } else { 0.85 },
                if self.dark { 0.038 } else { 0.032 },
                h,
            )
        });
        let text = text_hue.map_or(self.text, |h| {
            Color::oklch(
                if self.dark { 0.92 } else { 0.24 },
                if self.dark { 0.032 } else { 0.048 },
                h,
            )
        });
        CardStyle {
            fill,
            header_fill,
            stroke,
            text,
            divider,
        }
    }

    /// State 普通状态 / 复合状态卡片视觉样式。
    pub fn state_card(self, composite: bool, style: Option<&Style>) -> CardStyle {
        if !composite {
            return self.uml_card(style);
        }
        let Some(style) = style else {
            return CardStyle {
                fill: self.container_fill,
                header_fill: self.container_header_fill,
                stroke: self.container_stroke,
                text: self.text,
                divider: self.divider,
            };
        };
        let fill_hue = style
            .fill
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);
        let stroke_hue = style
            .stroke
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue)
            .or(fill_hue);
        let text_hue = style
            .color
            .as_deref()
            .and_then(Color::parse_css)
            .map(Color::hue);

        let fill = fill_hue.map_or(self.container_fill, |h| {
            Color::oklch(
                if self.dark { 0.232 } else { 0.964 },
                if self.dark { 0.020 } else { 0.015 },
                h,
            )
        });
        let header_fill = fill_hue.map_or(self.container_header_fill, |h| {
            Color::oklch(
                if self.dark { 0.274 } else { 0.934 },
                if self.dark { 0.030 } else { 0.026 },
                h,
            )
        });
        let stroke = stroke_hue.map_or(self.container_stroke, |h| {
            Color::oklch(
                if self.dark { 0.48 } else { 0.74 },
                if self.dark { 0.065 } else { 0.058 },
                h,
            )
        });
        let divider = stroke_hue.map_or(self.divider, |h| {
            Color::oklch(
                if self.dark { 0.37 } else { 0.85 },
                if self.dark { 0.032 } else { 0.028 },
                h,
            )
        });
        let text = text_hue.map_or(self.text, |h| {
            Color::oklch(
                if self.dark { 0.92 } else { 0.24 },
                if self.dark { 0.032 } else { 0.048 },
                h,
            )
        });
        CardStyle {
            fill,
            header_fill,
            stroke,
            text,
            divider,
        }
    }

    /// 协调强调色微徽章配色。
    pub fn badge(self, accent: Accent) -> BadgeStyle {
        let hue = accent.hue();
        let warm = accent == Accent::Amber;
        BadgeStyle {
            fill: Color::oklch(
                if self.dark { 0.312 } else { 0.936 },
                if self.dark { 0.046 } else { 0.036 },
                hue,
            ),
            border: Color::oklch(
                if self.dark { 0.44 } else { 0.835 },
                if self.dark { 0.062 } else { 0.056 },
                hue,
            ),
            text: Color::oklch(
                if self.dark {
                    if warm { 0.84 } else { 0.83 }
                } else if warm {
                    0.41
                } else {
                    0.42
                },
                if self.dark { 0.095 } else { 0.115 },
                hue,
            ),
        }
    }

    /// ER 图 `PK` / `FK` / `UK` 键列微徽章配色。
    pub fn er_key_badge(self, key: ErKey) -> BadgeStyle {
        match key {
            ErKey::Primary => self.badge(Accent::Blue),
            ErKey::Foreign => self.badge(Accent::Teal),
            ErKey::Unique => self.badge(Accent::Indigo),
        }
    }

    /// Sequence 控制块左上角微角标配色。
    pub fn fragment_badge(self, kind: FragmentKind) -> BadgeStyle {
        match kind {
            FragmentKind::Alt | FragmentKind::Opt | FragmentKind::Rect => self.badge(Accent::Blue),
            FragmentKind::Loop => self.badge(Accent::Teal),
            FragmentKind::Par => self.badge(Accent::Indigo),
            FragmentKind::Critical => self.badge(Accent::Amber),
            FragmentKind::Break => self.badge(Accent::Rose),
        }
    }

    /// 根据背景明度挑选高对比度前景文字色。
    pub fn contrast_text(self, background: Color) -> Color {
        if background.a < 0.15 {
            return self.text;
        }
        let dark_ink = Color::oklch(0.18, 0.014, 260.0);
        let light_ink = Color::oklch(0.95, 0.008, 255.0);
        if dark_ink.contrast_ratio(background) >= light_ink.contrast_ratio(background) {
            dark_ink
        } else {
            light_ink
        }
    }

    /// 绘制统一画布底板：1 px 细腻外描边 + 统一圆角表面色（两层同心 `RoundedRect`）。
    pub fn push_canvas(self, primitives: &mut Vec<Primitive>, width: f64, height: f64) {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return;
        }
        let outer_r = CANVAS_RADIUS.min(width / 2.0).min(height / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            radius: outer_r,
            color: self.canvas_border,
        });
        let inset = CANVAS_BORDER_WIDTH;
        if width > inset * 2.0 && height > inset * 2.0 {
            let inner_w = width - inset * 2.0;
            let inner_h = height - inset * 2.0;
            let inner_r = (CANVAS_RADIUS - inset)
                .max(0.0)
                .min(inner_w / 2.0)
                .min(inner_h / 2.0);
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: inset,
                    y: inset,
                    width: inner_w,
                    height: inner_h,
                },
                radius: inner_r,
                color: self.canvas_bg,
            });
        }
    }

    /// 插入统一画布底板至 `primitives` 开头（供先排布后补背景的布局使用）。
    pub fn prepend_canvas(self, primitives: &mut Vec<Primitive>, width: f64, height: f64) {
        let mut canvas = Vec::with_capacity(2);
        self.push_canvas(&mut canvas, width, height);
        primitives.splice(0..0, canvas);
    }

    /// 识别画布底板图元（用于 Flowchart Subgraph 合成时剔除子场景画布但不误删卡片微影/胶囊）。
    pub fn is_canvas_primitive(primitive: &Primitive, scene_width: f64, scene_height: f64) -> bool {
        matches!(
            primitive,
            Primitive::RoundedRect { rect, .. }
                if rect.x <= CANVAS_BORDER_WIDTH + 0.01
                    && rect.y <= CANVAS_BORDER_WIDTH + 0.01
                    && rect.width >= scene_width - CANVAS_BORDER_WIDTH * 2.0 - 0.5
                    && rect.height >= scene_height - CANVAS_BORDER_WIDTH * 2.0 - 0.5
        )
    }

    /// 为圆角矩形/胶囊卡片绘制极克制的纸面微浮底影。
    pub fn push_card_shadow(self, primitives: &mut Vec<Primitive>, rect: Rect, shape: Shape) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            return;
        }
        let radius = match shape {
            Shape::Rectangle | Shape::Rounded | Shape::Container => {
                CARD_RADIUS.min(rect.height / 2.0).min(rect.width / 2.0)
            }
            Shape::Stadium => rect.width.min(rect.height) / 2.0,
            _ => return,
        };
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: rect.x,
                y: rect.y + 1.5,
                width: rect.width,
                height: rect.height,
            },
            radius,
            color: self.card_shadow,
        });
    }

    /// 在卡片顶部内侧绘制与圆角贴合的表头着色带与分隔细线（不使用 `Shape::Container`）。
    pub fn push_card_header_band(
        primitives: &mut Vec<Primitive>,
        card_rect: Rect,
        header_height: f64,
        fill: Color,
        divider: Color,
    ) {
        let inset = 0.65;
        let band_w = (card_rect.width - inset * 2.0).max(0.0);
        let band_h = (header_height - inset).max(0.0);
        if band_w > 2.0 && band_h > 2.0 {
            let band_rect = Rect {
                x: card_rect.x + inset,
                y: card_rect.y + inset,
                width: band_w,
                height: band_h,
            };
            let radius = (CARD_RADIUS - inset).max(0.0).min(band_w / 2.0).min(band_h);
            // 使用非标准形状（Subroutine）以保留跨 FFI 线协议的顶部双圆角自定义轮廓，且绝不误用 Shape::Container。
            primitives.push(Primitive::GraphShape {
                rect: band_rect,
                shape: Shape::Subroutine,
                outline: top_rounded_rect_outline(band_rect, radius),
                details: Vec::new(),
                fill,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
        }
        primitives.push(Primitive::Line {
            from: Point {
                x: card_rect.x + inset,
                y: card_rect.y + header_height,
            },
            to: Point {
                x: card_rect.x + card_rect.width - inset,
                y: card_rect.y + header_height,
            },
            width: DIVIDER_WIDTH,
            color: divider,
        });
    }

    /// 绘制带柔和底色与微细描边的圆角胶囊边标签（保留透明 `LabelBackground` 以兼容点击命中）。
    pub fn push_edge_label_pill(self, primitives: &mut Vec<Primitive>, edge_id: usize, rect: Rect) {
        let radius = if rect.height <= 26.0 {
            (rect.height / 2.0).min(rect.width / 2.0)
        } else {
            8.0_f64.min(rect.height / 2.0).min(rect.width / 2.0)
        };
        push_bordered_pill(
            primitives,
            rect,
            radius,
            self.edge_label_bg,
            self.edge_label_border,
            0.85,
        );
        primitives.push(Primitive::LabelBackground {
            edge_id,
            rect,
            color: Color::TRANSPARENT,
        });
    }

    /// 绘制与画布底色柔和融合的无外框圆角光晕边标签（保留透明 `LabelBackground` 以兼容点击命中）。
    ///
    /// 供流程图样条曲线边使用：干净打断底下经过的样条线段，不绘制描边外框，
    /// 浅色/深色主题下 `edge_label_text` 对光晕底对比度均远超 5.5。
    pub fn push_edge_label_halo(self, primitives: &mut Vec<Primitive>, edge_id: usize, rect: Rect) {
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.width.is_finite()
            || !rect.height.is_finite()
            || rect.width <= 0.0
            || rect.height <= 0.0
        {
            return;
        }
        let radius = 6.0_f64.min(rect.width / 2.0).min(rect.height / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect,
            radius,
            color: self.canvas_bg,
        });
        primitives.push(Primitive::LabelBackground {
            edge_id,
            rect,
            color: Color::TRANSPARENT,
        });
    }

    /// 绘制圆角胶囊微徽章（用于 ER PK/FK/UK 与 Sequence Fragment 角标）。
    pub fn push_badge(primitives: &mut Vec<Primitive>, rect: Rect, radius: f64, style: BadgeStyle) {
        let radius = radius.min(rect.width / 2.0).min(rect.height / 2.0);
        push_bordered_pill(primitives, rect, radius, style.fill, style.border, 0.8);
    }

    /// 图表系列协调强调色（用于 `pie` 扇区、`quadrantChart` 数据点等）。
    /// 前 6 项直接取 `ACCENT_HUES`，超出 6 项平滑步进色相与明度，避免撞色。
    pub fn chart_series_color(self, index: usize) -> Color {
        let base_idx = index % ACCENT_HUES.len();
        let cycle = index / ACCENT_HUES.len();
        let base_hue = ACCENT_HUES[base_idx];
        let hue = (base_hue + (cycle as f64) * 23.0).rem_euclid(360.0);
        let warm = (hue - 66.0).abs().min(360.0 - (hue - 66.0).abs()) < 26.0;
        let base_l: f64 = if self.dark {
            if warm { 0.72 } else { 0.66 }
        } else if warm {
            0.68
        } else {
            0.54
        };
        let step_l = match cycle % 3 {
            0 => 0.0,
            1 => {
                if self.dark {
                    -0.09
                } else {
                    0.09
                }
            }
            _ => {
                if self.dark {
                    0.08
                } else {
                    -0.08
                }
            }
        };
        let l = (base_l + step_l).clamp(0.45, 0.79);
        let c = if self.dark { 0.118 } else { 0.128 };
        Color::oklch(l, c, hue)
    }

    /// 四象限极克制低饱和微底色：0=Q1(右上淡翠绿)、1=Q2(左上淡蓝)、2=Q3(左下淡中性灰)、3=Q4(右下淡琥珀)。
    pub fn quadrant_fill(self, quadrant_index: usize) -> Color {
        match quadrant_index {
            0 => Color::oklch(
                if self.dark { 0.228 } else { 0.968 },
                if self.dark { 0.022 } else { 0.016 },
                Accent::Emerald.hue(),
            ),
            1 => Color::oklch(
                if self.dark { 0.230 } else { 0.968 },
                if self.dark { 0.024 } else { 0.018 },
                Accent::Blue.hue(),
            ),
            2 => Color::oklch(
                if self.dark { 0.214 } else { 0.966 },
                if self.dark { 0.008 } else { 0.005 },
                255.0,
            ),
            _ => Color::oklch(
                if self.dark { 0.232 } else { 0.972 },
                if self.dark { 0.022 } else { 0.018 },
                Accent::Amber.hue(),
            ),
        }
    }

    /// 甘特图任务条配色（返回 `(fill, stroke, text)`），清晰区分 `crit` / `active` / `done` / `default`。
    pub fn gantt_bar_colors(
        self,
        accent: Accent,
        active: bool,
        done: bool,
        crit: bool,
    ) -> (Color, Color, Color) {
        let (fill, stroke) = if crit && done {
            (
                Color::oklch(
                    if self.dark { 0.34 } else { 0.84 },
                    if self.dark { 0.058 } else { 0.055 },
                    Accent::Rose.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.50 } else { 0.68 },
                    0.08,
                    Accent::Rose.hue(),
                ),
            )
        } else if crit {
            (
                Color::oklch(
                    if self.dark { 0.61 } else { 0.54 },
                    if self.dark { 0.145 } else { 0.165 },
                    Accent::Rose.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.72 } else { 0.45 },
                    if self.dark { 0.14 } else { 0.16 },
                    Accent::Rose.hue(),
                ),
            )
        } else if active {
            (
                Color::oklch(
                    if self.dark { 0.63 } else { 0.56 },
                    if self.dark { 0.135 } else { 0.145 },
                    Accent::Blue.hue(),
                ),
                Color::oklch(
                    if self.dark { 0.74 } else { 0.47 },
                    if self.dark { 0.13 } else { 0.14 },
                    Accent::Blue.hue(),
                ),
            )
        } else if done {
            (
                Color::oklch(
                    if self.dark { 0.32 } else { 0.875 },
                    if self.dark { 0.014 } else { 0.012 },
                    255.0,
                ),
                Color::oklch(
                    if self.dark { 0.44 } else { 0.76 },
                    if self.dark { 0.018 } else { 0.016 },
                    255.0,
                ),
            )
        } else {
            let hue = accent.hue();
            let warm = accent == Accent::Amber;
            (
                Color::oklch(
                    if self.dark {
                        if warm { 0.69 } else { 0.62 }
                    } else if warm {
                        0.68
                    } else {
                        0.60
                    },
                    if self.dark { 0.105 } else { 0.115 },
                    hue,
                ),
                Color::oklch(
                    if self.dark { 0.74 } else { 0.51 },
                    if self.dark { 0.105 } else { 0.115 },
                    hue,
                ),
            )
        };
        let text = self.contrast_text(fill);
        (fill, stroke, text)
    }

    /// 用户旅程分值（`0..=5`）对应的语义点缀色：高分翠绿、中分琥珀、低分玫红。
    pub fn journey_score_accent(score: f64) -> Accent {
        if score >= 4.0 {
            Accent::Emerald
        } else if score >= 2.5 {
            Accent::Amber
        } else {
            Accent::Rose
        }
    }

    /// 用户旅程分值对应的主点缀实心色（用于迷你分值条与情绪曲线点）。
    pub fn journey_score_color(self, score: f64) -> Color {
        let accent = Self::journey_score_accent(score);
        let hue = accent.hue();
        let warm = accent == Accent::Amber;
        let l = if self.dark {
            if warm { 0.72 } else { 0.66 }
        } else if warm {
            0.66
        } else {
            0.54
        };
        let c = if self.dark { 0.125 } else { 0.138 };
        Color::oklch(l, c, hue)
    }

    /// 中性微徽章配色（用于看板 Low/Very Low 优先级、ticket 胶囊等）。
    pub fn neutral_badge(self) -> BadgeStyle {
        BadgeStyle {
            fill: self.container_header_fill,
            border: self.container_stroke,
            text: self.text_secondary,
        }
    }

    /// 柔和色系分组容器配色（用于看板列表头带、矩形树图分组容器等）：返回 `(fill, header_fill, stroke)`。
    pub fn accent_container(self, accent: Accent) -> (Color, Color, Color) {
        let hue = accent.hue();
        let fill = Color::oklch(
            if self.dark { 0.236 } else { 0.962 },
            if self.dark { 0.020 } else { 0.015 },
            hue,
        );
        let header_fill = Color::oklch(
            if self.dark { 0.278 } else { 0.936 },
            if self.dark { 0.032 } else { 0.026 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.44 } else { 0.80 },
            if self.dark { 0.062 } else { 0.056 },
            hue,
        );
        (fill, header_fill, stroke)
    }

    /// 矩形树图叶子块同色系低饱和配色（按同组序号微调明度，保证正文高对比度）：返回 `(fill, stroke)`。
    pub fn treemap_leaf_colors(self, accent: Accent, index: usize) -> (Color, Color) {
        let hue = accent.hue();
        let step = (index % 4) as f64;
        let fill = Color::oklch(
            if self.dark {
                0.285 + step * 0.015
            } else {
                0.928 - step * 0.012
            },
            if self.dark { 0.044 } else { 0.036 },
            hue,
        );
        let stroke = Color::oklch(
            if self.dark { 0.45 } else { 0.775 },
            if self.dark { 0.062 } else { 0.056 },
            hue,
        );
        (fill, stroke)
    }

    /// 协调点缀色卡片样式（用于需求卡片、C4 内部系统/容器/组件卡等）：返回标准 `CardStyle`。
    pub fn accent_card(self, accent: Accent) -> CardStyle {
        let hue = accent.hue();
        CardStyle {
            fill: self.card_fill,
            header_fill: Color::oklch(
                if self.dark { 0.292 } else { 0.946 },
                if self.dark { 0.036 } else { 0.028 },
                hue,
            ),
            stroke: Color::oklch(
                if self.dark { 0.46 } else { 0.77 },
                if self.dark { 0.066 } else { 0.060 },
                hue,
            ),
            text: self.text,
            divider: Color::oklch(
                if self.dark { 0.37 } else { 0.865 },
                if self.dark { 0.036 } else { 0.030 },
                hue,
            ),
        }
    }

    /// 克制中性灰阶卡片样式（用于 C4 外部系统 `*_Ext` 与通用中性卡）。
    pub fn neutral_card(self) -> CardStyle {
        CardStyle {
            fill: self.container_fill,
            header_fill: self.container_header_fill,
            stroke: self.container_stroke,
            text: self.text,
            divider: self.divider,
        }
    }
}

pub(crate) fn push_bordered_pill(
    primitives: &mut Vec<Primitive>,
    rect: Rect,
    radius: f64,
    fill: Color,
    border: Color,
    border_width: f64,
) {
    if !rect.x.is_finite()
        || !rect.y.is_finite()
        || !rect.width.is_finite()
        || !rect.height.is_finite()
        || rect.width <= 0.0
        || rect.height <= 0.0
    {
        return;
    }
    let radius = if radius.is_finite() {
        radius.max(0.0).min(rect.width / 2.0).min(rect.height / 2.0)
    } else {
        0.0
    };
    primitives.push(Primitive::RoundedRect {
        rect,
        radius,
        color: border,
    });
    if rect.width > border_width * 2.0 && rect.height > border_width * 2.0 {
        let inner_w = rect.width - border_width * 2.0;
        let inner_h = rect.height - border_width * 2.0;
        let inner_r = (radius - border_width)
            .max(0.0)
            .min(inner_w / 2.0)
            .min(inner_h / 2.0);
        primitives.push(Primitive::RoundedRect {
            rect: Rect {
                x: rect.x + border_width,
                y: rect.y + border_width,
                width: inner_w,
                height: inner_h,
            },
            radius: inner_r,
            color: fill,
        });
    }
}

/// 顶部双圆角、底部平直的多边形轮廓，用于贴合卡片圆角的表头着色带。
pub fn top_rounded_rect_outline(r: Rect, radius: f64) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let radius = radius.max(0.0).min(w / 2.0).min(h);
    let mut points = Vec::with_capacity(28);
    // 左上圆角（180° -> 270°）
    for step in 0..=12 {
        let theta = (180.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + radius + radius * theta.cos(),
            y: y + radius + radius * theta.sin(),
        });
    }
    // 右上圆角（270° -> 360°）
    for step in 0..=12 {
        let theta = (-90.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + w - radius + radius * theta.cos(),
            y: y + radius + radius * theta.sin(),
        });
    }
    // 底部直角
    points.push(Point { x: x + w, y: y + h });
    points.push(Point { x, y: y + h });
    points
}

/// 顶部平直、底部双圆角的多边形轮廓，用于 `xychart-beta` 负值柱体。
pub fn bottom_rounded_rect_outline(r: Rect, radius: f64) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let radius = radius.max(0.0).min(w / 2.0).min(h);
    let mut points = Vec::with_capacity(28);
    // 顶部直角
    points.push(Point { x, y });
    points.push(Point { x: x + w, y });
    // 右下圆角（0° -> 90°）
    for step in 0..=12 {
        let theta = (step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + w - radius + radius * theta.cos(),
            y: y + h - radius + radius * theta.sin(),
        });
    }
    // 左下圆角（90° -> 180°）
    for step in 0..=12 {
        let theta = (90.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: x + radius + radius * theta.cos(),
            y: y + h - radius + radius * theta.sin(),
        });
    }
    points
}
