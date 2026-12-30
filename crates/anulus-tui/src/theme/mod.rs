//! Theme tokens, WCAG contrast helpers, and Helix-style TOML theme loader.

mod presets;

pub use presets::{PRESET_NAMES, ansi, catppuccin_mocha, preset_by_name};

use ratatui_core::style::Color;
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Theme {
    pub name: String,
    pub is_dark: bool,
    pub is_ansi: bool,
    pub crust: Color,
    pub mantle: Color,
    pub base: Color,
    pub surface: Color,
    pub row_active: Color,
    pub chip_bg: Color,
    pub fg: Color,
    pub fg_secondary: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_on_fill: Color,
    pub accent_wash: Color,
    pub heading: Color,
    pub link: Color,
    pub warn: Color,
    pub warn_wash: Color,
    pub ok: Color,
    pub ok_wash: Color,
    pub err: Color,
    pub err_wash: Color,
    pub syn_kw: Color,
    pub syn_str: Color,
    pub syn_num: Color,
    pub syn_comment: Color,
    pub rule: Color,
    pub rule_strong: Color,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThemeLoadResult {
    pub theme: Theme,
    pub warning: Option<String>,
}

#[derive(Deserialize)]
struct ThemeFile {
    #[serde(default)]
    inherits: Option<String>,
    #[serde(default)]
    palette: BTreeMap<String, String>,
}

/// Load a built-in theme preset, `ansi`, `<config_dir>/themes/<name>.toml`, or an explicit `.toml` path.
///
/// Any missing file, invalid TOML, or bad hex color emits a readable warning and falls back to `catppuccin_mocha`.
pub fn load_theme(spec: &str, config_dir: Option<&Path>) -> ThemeLoadResult {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return ThemeLoadResult {
            theme: catppuccin_mocha(),
            warning: None,
        };
    }
    if let Some(preset) = preset_by_name(trimmed) {
        return ThemeLoadResult {
            theme: preset,
            warning: None,
        };
    }
    let candidate = if trimmed.ends_with(".toml") || trimmed.contains(['/', '\\']) {
        Path::new(trimmed).to_path_buf()
    } else if let Some(dir) = config_dir {
        dir.join("themes").join(format!("{trimmed}.toml"))
    } else {
        return fallback(format!("unknown theme '{trimmed}'"));
    };
    let source = match fs::read_to_string(&candidate) {
        Ok(source) => source,
        Err(error) => {
            return fallback(format!(
                "could not read theme '{}': {error}",
                candidate.display()
            ));
        }
    };
    parse_theme_toml(trimmed, &source)
}

/// Parse Helix-style TOML theme text (`inherits` + `[palette]`).
pub fn parse_theme_toml(name: &str, source: &str) -> ThemeLoadResult {
    let parsed: ThemeFile = match toml::from_str(source) {
        Ok(file) => file,
        Err(error) => return fallback(format!("invalid theme TOML '{name}': {error}")),
    };
    let mut theme = match parsed.inherits.as_deref() {
        Some(base_name) => match preset_by_name(base_name) {
            Some(base) => base,
            None => {
                return fallback(format!(
                    "theme '{name}' inherits unknown preset '{base_name}'"
                ));
            }
        },
        None => catppuccin_mocha(),
    };
    theme.name = name.to_owned();
    let mut warning = None;
    for (key, value) in &parsed.palette {
        let Some(color) = parse_hex_color(value) else {
            return fallback(format!(
                "theme '{name}' has invalid color '{value}' for '{key}'"
            ));
        };
        match key.as_str() {
            "bg" | "base" => theme.base = color,
            "mantle" => theme.mantle = color,
            "crust" => theme.crust = color,
            "surface" => theme.surface = color,
            "row_active" => theme.row_active = color,
            "fg" => theme.fg = color,
            "fg_secondary" => theme.fg_secondary = color,
            "muted" => {
                theme.muted = color;
                theme.syn_comment = color;
            }
            "accent" => theme.accent = color,
            "heading" => theme.heading = color,
            "link" => theme.link = color,
            "warning" | "warn" => theme.warn = color,
            "success" | "ok" => theme.ok = color,
            "error" | "err" => theme.err = color,
            "rule" => theme.rule = color,
            "rule_strong" => theme.rule_strong = color,
            other => {
                warning = Some(format!("theme '{name}' ignored unknown key '{other}'"));
            }
        }
    }
    if let (Color::Rgb(r, g, b), _) = (theme.base, ()) {
        theme.is_dark = relative_luminance(r, g, b) < 0.35;
    }
    theme.is_ansi = false;
    ThemeLoadResult { theme, warning }
}

fn fallback(reason: String) -> ThemeLoadResult {
    ThemeLoadResult {
        theme: catppuccin_mocha(),
        warning: Some(reason),
    }
}

/// Parse a `#RRGGBB` hex color string.
pub fn parse_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::Rgb(
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

/// Compute sRGB relative luminance in `0.0..=1.0`.
pub fn relative_luminance(r: u8, g: u8, b: u8) -> f64 {
    fn channel(c: u8) -> f64 {
        let s = f64::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

/// Compute WCAG contrast ratio between two RGB colors (`1.0..=21.0`).
pub fn contrast_ratio(fg: Color, bg: Color) -> Option<f64> {
    let (Color::Rgb(fr, fg_c, fb), Color::Rgb(br, bg_c, bb)) = (fg, bg) else {
        return None;
    };
    let l1 = relative_luminance(fr, fg_c, fb);
    let l2 = relative_luminance(br, bg_c, bb);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    Some((hi + 0.05) / (lo + 0.05))
}
