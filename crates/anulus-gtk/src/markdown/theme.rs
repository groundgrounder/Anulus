use crate::{
    i18n::Key,
    palette::{self, ThemeMode},
};
#[cfg(test)]
use gtk4::gdk;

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

pub type MarkdownPalette = palette::MarkdownColors;

pub fn link_foreground(dark: bool) -> String {
    palette::link_foreground(ThemeMode::new(dark, ThemeMode::current().high_contrast))
}

#[cfg(test)]
pub(crate) use crate::palette::relative_luminance;

#[cfg(test)]
pub(crate) fn link_foreground_for_accent(dark: bool, accent: gdk::RGBA) -> String {
    palette::link_foreground_for_accent(ThemeMode::new(dark, false), accent)
}
