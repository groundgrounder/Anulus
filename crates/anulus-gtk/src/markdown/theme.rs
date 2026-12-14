use crate::i18n::Key;
use anulus_diagram::Color;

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

#[derive(Clone, Copy, Debug)]
pub struct MarkdownPalette {
    pub link_fg: &'static str,
    pub inline_code_fg: &'static str,
    pub inline_code_bg: &'static str,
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
        if dark {
            Self {
                link_fg: "#7eb6f6",
                inline_code_fg: "#e8b482",
                inline_code_bg: "#2d323b",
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
                link_fg: "#1a5fb4",
                inline_code_fg: "#8b3e17",
                inline_code_bg: "#eef1f6",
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
