use crate::i18n::Key;
use anulus_diagram::Color;
use gtk4::gdk;
use libadwaita as adw;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub fn parse_tag(tag: &str) -> Option<Self> {
        match tag.trim().to_ascii_uppercase().as_str() {
            "NOTE" => Some(Self::Note),
            "TIP" => Some(Self::Tip),
            "IMPORTANT" => Some(Self::Important),
            "WARNING" => Some(Self::Warning),
            "CAUTION" => Some(Self::Caution),
            _ => None,
        }
    }

    pub fn css_class(self) -> &'static str {
        match self {
            Self::Note => "markdown-callout-note",
            Self::Tip => "markdown-callout-tip",
            Self::Important => "markdown-callout-important",
            Self::Warning => "markdown-callout-warning",
            Self::Caution => "markdown-callout-caution",
        }
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            Self::Note => "dialog-information-symbolic",
            Self::Tip => "starred-symbolic",
            Self::Important => "dialog-warning-symbolic",
            Self::Warning => "dialog-warning-symbolic",
            Self::Caution => "dialog-error-symbolic",
        }
    }

    pub fn title_key(self) -> Key {
        match self {
            Self::Note => Key::CalloutNoteTitle,
            Self::Tip => Key::CalloutTipTitle,
            Self::Important => Key::CalloutImportantTitle,
            Self::Warning => Key::CalloutWarningTitle,
            Self::Caution => Key::CalloutCautionTitle,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MarkdownPalette {
    pub link_fg: String,
    pub inline_code_attrs: &'static str,
    pub quote_fg: &'static str,
    pub heading_fg: &'static str,
    pub muted_fg: &'static str,
    pub task_checked_fg: &'static str,
    pub syntax_keyword: &'static str,
    pub syntax_string: &'static str,
    pub syntax_comment: &'static str,
    pub syntax_number: &'static str,
    pub syntax_heading: &'static str,
    pub diagram_hover_fill: Color,
    pub diagram_hover_border: Color,
}

impl MarkdownPalette {
    pub fn for_theme(dark: bool) -> Self {
        let link_fg = link_foreground(dark);
        if dark {
            Self {
                link_fg,
                inline_code_attrs: r##"font_family="monospace" background="#ffffff" bgalpha="10%""##,
                quote_fg: "#a8b2be",
                heading_fg: "#f2f4f8",
                muted_fg: "#9aa4b2",
                task_checked_fg: "#6fd098",
                syntax_keyword: "#c9a5f4",
                syntax_string: "#86d4a8",
                syntax_comment: "#8e98a4",
                syntax_number: "#ebb07c",
                syntax_heading: "#8eb8f5",
                diagram_hover_fill: Color {
                    r: 0.45,
                    g: 0.68,
                    b: 0.96,
                    a: 0.14,
                },
                diagram_hover_border: Color {
                    r: 0.56,
                    g: 0.76,
                    b: 0.98,
                    a: 0.80,
                },
            }
        } else {
            Self {
                link_fg,
                inline_code_attrs: r##"font_family="monospace" background="#000000" bgalpha="7%""##,
                quote_fg: "#56606d",
                heading_fg: "#1c2128",
                muted_fg: "#606a77",
                task_checked_fg: "#1e7a4c",
                syntax_keyword: "#6a3ea1",
                syntax_string: "#1f6d4c",
                syntax_comment: "#68707a",
                syntax_number: "#9a4b14",
                syntax_heading: "#1c5ca8",
                diagram_hover_fill: Color {
                    r: 0.14,
                    g: 0.44,
                    b: 0.80,
                    a: 0.10,
                },
                diagram_hover_border: Color {
                    r: 0.14,
                    g: 0.44,
                    b: 0.80,
                    a: 0.72,
                },
            }
        }
    }
}

pub fn link_foreground(dark: bool) -> String {
    link_foreground_for_accent(dark, adw::StyleManager::default().accent_color_rgba())
}

pub(crate) fn relative_luminance([r, g, b]: [f64; 3]) -> f64 {
    let linear = |channel: f64| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub(crate) fn link_foreground_for_accent(dark: bool, accent: gdk::RGBA) -> String {
    let rgb = [accent.red(), accent.green(), accent.blue()].map(f64::from);
    if !accent.alpha().is_finite()
        || accent.alpha() <= 0.0
        || rgb.iter().any(|value| !(0.0..=1.0).contains(value))
    {
        return if dark { "#7eb6f6" } else { "#1a5fb4" }.to_owned();
    }

    // Aim for at least 4.5:1 on typical GTK view and card backgrounds in each mode.
    let reference = if dark { 0.06 } else { 0.90 };
    let towards = if dark { 1.0 } else { 0.0 };
    let mix = |amount| rgb.map(|channel| channel + (towards - channel) * amount);
    let readable = |color| {
        let foreground = relative_luminance(color);
        (foreground.max(reference) + 0.05) / (foreground.min(reference) + 0.05) >= 4.55
            && (foreground > reference) == dark
    };

    let color = if readable(rgb) {
        rgb
    } else {
        let mut low = 0.0;
        let mut high = 1.0;
        for _ in 0..12 {
            let mid = (low + high) / 2.0;
            if readable(mix(mid)) {
                high = mid;
            } else {
                low = mid;
            }
        }
        mix(high)
    };
    let [r, g, b] = color.map(|channel| (channel * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}")
}
