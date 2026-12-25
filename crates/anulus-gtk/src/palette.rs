use crate::stats_charts::ChartTone;
use anulus_diagram::Color;
use gtk4::gdk;
use libadwaita as adw;
use std::cell::RefCell;

pub(crate) const HIGH_CONTRAST_CSS: &str = include_str!("high_contrast.css");

thread_local! {
    static HC_CSS_PROVIDER: RefCell<Option<gtk4::CssProvider>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ThemeMode {
    pub dark: bool,
    pub high_contrast: bool,
}

impl ThemeMode {
    pub const fn new(dark: bool, high_contrast: bool) -> Self {
        Self {
            dark,
            high_contrast,
        }
    }

    pub fn current() -> Self {
        let manager = adw::StyleManager::default();
        Self::new(manager.is_dark(), manager.is_high_contrast())
    }

    const fn index(self) -> usize {
        (self.dark as usize) | ((self.high_contrast as usize) << 1)
    }

    pub fn syntax(self) -> SyntaxColors {
        syntax_colors(self)
    }

    pub fn chart_chrome(self) -> ChartChrome {
        chart_chrome(self)
    }
}

/// Attach or remove the application's high-contrast CSS layer on the default display.
pub fn sync_high_contrast_css(high_contrast: bool) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    HC_CSS_PROVIDER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if high_contrast {
            if slot.is_none() {
                let provider = gtk4::CssProvider::new();
                provider.load_from_string(HIGH_CONTRAST_CSS);
                gtk4::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                );
                *slot = Some(provider);
            }
        } else if let Some(provider) = slot.take() {
            gtk4::style_context_remove_provider_for_display(&display, &provider);
        }
    });
}

#[cfg(test)]
pub fn high_contrast_css_active() -> bool {
    HC_CSS_PROVIDER.with(|slot| slot.borrow().is_some())
}

const fn rgba(r: f64, g: f64, b: f64, a: f64) -> Color {
    Color { r, g, b, a }
}

const fn rgb_u32(hex: u32) -> (f64, f64, f64, f64) {
    (
        ((hex >> 16) & 0xff) as f64 / 255.0,
        ((hex >> 8) & 0xff) as f64 / 255.0,
        (hex & 0xff) as f64 / 255.0,
        1.0,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntaxColors {
    pub keyword: &'static str,
    pub string: &'static str,
    pub comment: &'static str,
    pub number: &'static str,
    pub heading: &'static str,
    pub line_flash_bg: &'static str,
}

// Indexed by ThemeMode::index(): [Light, Dark, HC Light, HC Dark].
const SYNTAX_TABLE: [[&str; 6]; 4] = [
    [
        "#6a3ea1", "#1f6d4c", "#68707a", "#9a4b14", "#1c5ca8", "#ddeaff",
    ],
    [
        "#c9a5f4", "#86d4a8", "#8e98a4", "#ebb07c", "#8eb8f5", "#2d425c",
    ],
    [
        "#4b1885", "#0c5132", "#3d444d", "#7a3200", "#0a3f85", "#bdd8ff",
    ],
    [
        "#e2c8ff", "#a6f4c5", "#c4cdd8", "#ffd099", "#b3d4ff", "#3b597d",
    ],
];

pub const fn syntax_colors(mode: ThemeMode) -> SyntaxColors {
    let row = SYNTAX_TABLE[mode.index()];
    SyntaxColors {
        keyword: row[0],
        string: row[1],
        comment: row[2],
        number: row[3],
        heading: row[4],
        line_flash_bg: row[5],
    }
}

#[derive(Clone, Debug)]
pub struct MarkdownColors {
    pub link_fg: String,
    pub inline_code_attrs: &'static str,
    pub quote_fg: &'static str,
    pub heading_fg: &'static str,
    pub muted_fg: &'static str,
    pub task_checked_fg: &'static str,
    pub syntax: SyntaxColors,
    pub diagram_hover_fill: Color,
    pub diagram_hover_border: Color,
}

impl MarkdownColors {
    pub fn for_mode(mode: ThemeMode) -> Self {
        markdown_colors(mode)
    }

    pub fn for_theme(dark: bool) -> Self {
        Self::for_mode(ThemeMode::new(dark, ThemeMode::current().high_contrast))
    }
}

const MARKDOWN_TOKENS: [(&str, &str, &str, &str, &str, Color, Color); 4] = [
    (
        r##"font_family="monospace" background="#000000" bgalpha="7%""##,
        "#56606d",
        "#1c2128",
        "#606a77",
        "#1e7a4c",
        rgba(0.14, 0.44, 0.80, 0.10),
        rgba(0.14, 0.44, 0.80, 0.72),
    ),
    (
        r##"font_family="monospace" background="#ffffff" bgalpha="10%""##,
        "#a8b2be",
        "#f2f4f8",
        "#9aa4b2",
        "#6fd098",
        rgba(0.45, 0.68, 0.96, 0.14),
        rgba(0.56, 0.76, 0.98, 0.80),
    ),
    (
        r##"font_family="monospace" background="#000000" bgalpha="14%""##,
        "#2c333c",
        "#000000",
        "#363e47",
        "#0c5132",
        rgba(0.08, 0.34, 0.72, 0.18),
        rgba(0.06, 0.28, 0.66, 1.0),
    ),
    (
        r##"font_family="monospace" background="#ffffff" bgalpha="20%""##,
        "#d6dde6",
        "#ffffff",
        "#cdd5df",
        "#9ef2bd",
        rgba(0.58, 0.78, 1.0, 0.24),
        rgba(0.72, 0.88, 1.0, 1.0),
    ),
];

pub fn markdown_colors(mode: ThemeMode) -> MarkdownColors {
    let (code, quote, head, muted, checked, fill, border) = MARKDOWN_TOKENS[mode.index()];
    MarkdownColors {
        link_fg: link_foreground(mode),
        inline_code_attrs: code,
        quote_fg: quote,
        heading_fg: head,
        muted_fg: muted,
        task_checked_fg: checked,
        syntax: syntax_colors(mode),
        diagram_hover_fill: fill,
        diagram_hover_border: border,
    }
}

pub fn link_foreground(mode: ThemeMode) -> String {
    link_foreground_for_accent(mode, adw::StyleManager::default().accent_color_rgba())
}

pub(crate) fn relative_luminance([r, g, b]: [f64; 3]) -> f64 {
    let linear = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

const FALLBACK_LINK_FG: [&str; 4] = ["#1a5fb4", "#7eb6f6", "#0a3f85", "#a8d2ff"];

pub(crate) fn link_foreground_for_accent(mode: ThemeMode, accent: gdk::RGBA) -> String {
    let rgb = [accent.red(), accent.green(), accent.blue()].map(f64::from);
    if !accent.alpha().is_finite()
        || accent.alpha() <= 0.0
        || rgb.iter().any(|v| !(0.0..=1.0).contains(v))
    {
        return FALLBACK_LINK_FG[mode.index()].to_owned();
    }
    let min_contrast = if mode.high_contrast { 7.05 } else { 4.55 };
    let reference = [0.90, 0.06, 0.96, 0.03][mode.index()];
    let towards = if mode.dark { 1.0 } else { 0.0 };
    let mix = |amount| rgb.map(|c| c + (towards - c) * amount);
    let readable = |color| {
        let fg = relative_luminance(color);
        (fg.max(reference) + 0.05) / (fg.min(reference) + 0.05) >= min_contrast
            && (fg > reference) == mode.dark
    };
    let color = if readable(rgb) {
        rgb
    } else {
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..14 {
            let mid = (low + high) / 2.0;
            if readable(mix(mid)) {
                high = mid;
            } else {
                low = mid;
            }
        }
        mix(high)
    };
    let [r, g, b] = color.map(|c| (c * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Adjusts a Mermaid scene color when high-contrast mode is active so thin edges and muted text
/// remain clearly legible against light or dark surfaces.
pub fn diagram_color_for_mode(color: Color, mode: ThemeMode, is_stroke_or_text: bool) -> Color {
    if !mode.high_contrast {
        return color;
    }
    if is_stroke_or_text {
        let lum = relative_luminance([color.r, color.g, color.b]);
        let target = if mode.dark { 1.0 } else { 0.0 };
        let boost = if (mode.dark && lum < 0.45) || (!mode.dark && lum > 0.35) {
            0.38
        } else {
            0.14
        };
        Color {
            r: (color.r + (target - color.r) * boost).clamp(0.0, 1.0),
            g: (color.g + (target - color.g) * boost).clamp(0.0, 1.0),
            b: (color.b + (target - color.b) * boost).clamp(0.0, 1.0),
            a: color.a.clamp(0.92, 1.0),
        }
    } else {
        Color {
            a: if color.a > 0.0 {
                (color.a + 0.08).min(1.0)
            } else {
                0.0
            },
            ..color
        }
    }
}

// Indexed by ChartTone and ThemeMode::index(): [Light, Dark, HC Light, HC Dark].
const CHART_TONES: [[u32; 4]; 8] = [
    [0x1c71d8, 0x62a0ea, 0x0b4bad, 0x96c9ff],
    [0x26a269, 0x57e389, 0x0c6f40, 0x86f5ad],
    [0xd58b0c, 0xf8b048, 0x995900, 0xffce70],
    [0xc01c28, 0xf66151, 0x960613, 0xff8b7e],
    [0x5e5ce6, 0x7d7aff, 0x3432b2, 0xacaaff],
    [0x9141ac, 0xdc8add, 0x641d82, 0xf0b2f2],
    [0x1a7f91, 0x49c3d4, 0x065a6a, 0x7ae3f2],
    [0x77767b, 0x9a9996, 0x414146, 0xccccca],
];

pub fn chart_tone_rgba(tone: ChartTone, mode: ThemeMode) -> (f64, f64, f64, f64) {
    let row = match tone {
        ChartTone::Accent => 0,
        ChartTone::Success => 1,
        ChartTone::Amber => 2,
        ChartTone::Danger => 3,
        ChartTone::Indigo => 4,
        ChartTone::Purple => 5,
        ChartTone::Teal => 6,
        ChartTone::Muted => 7,
    };
    rgb_u32(CHART_TONES[row][mode.index()])
}

#[derive(Clone, Copy, Debug)]
pub struct ChartChrome {
    pub grid: (f64, f64, f64, f64),
    pub guide: (f64, f64, f64, f64),
    pub track: (f64, f64, f64, f64),
    pub primary_text: gdk::RGBA,
    pub secondary_text: gdk::RGBA,
    pub faint_text: gdk::RGBA,
}

pub fn chart_chrome(mode: ThemeMode) -> ChartChrome {
    let c = if mode.dark { 1.0 } else { 0.0 };
    let cf = c as f32;
    let (grid_a, guide_a, track_a, primary_a, secondary_a, faint_a) = [
        (0.08, 0.25, 0.07, 0.85, 0.60, 0.48),
        (0.10, 0.30, 0.09, 0.90, 0.66, 0.50),
        (0.36, 0.68, 0.26, 1.00, 0.88, 0.76),
        (0.40, 0.72, 0.30, 1.00, 0.92, 0.80),
    ][mode.index()];
    ChartChrome {
        grid: (c, c, c, grid_a),
        guide: (c, c, c, guide_a),
        track: (c, c, c, track_a),
        primary_text: gdk::RGBA::new(cf, cf, cf, primary_a),
        secondary_text: gdk::RGBA::new(cf, cf, cf, secondary_a),
        faint_text: gdk::RGBA::new(cf, cf, cf, faint_a),
    }
}

pub struct TrayBrandPalette {
    pub badge_fill: (f64, f64, f64, f64),
    pub badge_stroke: (f64, f64, f64, f64),
    pub outer_ring: (f64, f64, f64, f64),
    pub beacon: (f64, f64, f64, f64),
    pub middle_ring: (f64, f64, f64, f64),
    pub inner_core: (f64, f64, f64, f64),
}

pub const TRAY_BRAND_PALETTE: TrayBrandPalette = TrayBrandPalette {
    badge_fill: (0.165, 0.204, 0.275, 0.96),
    badge_stroke: (1.0, 1.0, 1.0, 0.14),
    outer_ring: (0.957, 0.945, 0.914, 1.0),
    beacon: (0.933, 0.722, 0.369, 1.0),
    middle_ring: (0.659, 0.706, 0.784, 1.0),
    inner_core: (0.957, 0.945, 0.914, 1.0),
};
