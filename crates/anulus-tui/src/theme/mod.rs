//! Theme tokens, WCAG contrast helpers, and Helix-style TOML theme loader.

mod helix;
mod presets;

pub use helix::parse_theme_toml;
pub use presets::{PRESET_NAMES, ansi, catppuccin_mocha, preset_by_name};

use ratatui_core::style::Color;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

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

/// Discover all selectable themes: 10 built-in presets, `ansi`, and `<themes>/*.toml`.
///
/// When `config_path` is a symlink, the canonical target's parent `themes/` directory is also
/// scanned. `custom` appears only when a `custom.toml` file actually exists.
pub fn discover_theme_options(
    config_dir: Option<&Path>,
    config_path: Option<&Path>,
) -> Vec<String> {
    let mut options: Vec<String> = PRESET_NAMES.iter().map(|s| (*s).to_owned()).collect();
    options.push("ansi".into());

    let builtin: BTreeSet<String> = options.iter().cloned().collect();
    let mut custom_names = BTreeSet::new();

    for themes_dir in candidate_themes_dirs(config_dir, config_path) {
        let Ok(entries) = fs::read_dir(&themes_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && !stem.is_empty()
                && !builtin.contains(stem)
            {
                custom_names.insert(stem.to_owned());
            }
        }
    }

    options.extend(custom_names);
    options
}

fn candidate_themes_dirs(config_dir: Option<&Path>, config_path: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = config_dir {
        dirs.push(dir.join("themes"));
    }
    if let Some(cfg) = config_path {
        if let Some(parent) = cfg.parent() {
            let p = parent.join("themes");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
        if let Ok(canon) = cfg.canonicalize()
            && let Some(parent) = canon.parent()
        {
            let p = parent.join("themes");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// Resolve an existing `custom.toml` or default target path inside `config_dir` (or canonical target).
pub fn resolve_custom_theme_path(
    config_dir: Option<&Path>,
    config_path: Option<&Path>,
) -> Option<PathBuf> {
    for dir in candidate_themes_dirs(config_dir, config_path) {
        let candidate = dir.join("custom.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    config_dir
        .map(|d| d.join("themes").join("custom.toml"))
        .or_else(|| {
            config_path
                .and_then(|p| p.canonicalize().ok())
                .and_then(|c| c.parent().map(|p| p.join("themes").join("custom.toml")))
        })
}

/// Load a built-in theme preset, `ansi`, `<config_dir>/themes/<name>.toml`, or an explicit `.toml` path.
///
/// Relative paths (such as `themes/noctalia.toml`) are resolved relative to `config_dir` first,
/// then fall back to the current working directory. Any missing file, invalid TOML, or bad hex
/// color emits a readable warning and falls back to `catppuccin_mocha`.
pub fn load_theme(spec: &str, config_dir: Option<&Path>) -> ThemeLoadResult {
    load_theme_with_config_path(spec, config_dir, None)
}

/// Like [`load_theme`], additionally probing the canonical parent directory when `config_path` is a symlink.
pub fn load_theme_with_config_path(
    spec: &str,
    config_dir: Option<&Path>,
    config_path: Option<&Path>,
) -> ThemeLoadResult {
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
        let raw_path = Path::new(trimmed);
        if raw_path.is_absolute() {
            raw_path.to_path_buf()
        } else {
            let mut found = None;
            if let Some(dir) = config_dir {
                let p = dir.join(raw_path);
                if p.is_file() {
                    found = Some(p);
                }
            }
            if found.is_none()
                && let Some(cfg) = config_path
                && let Ok(canon) = cfg.canonicalize()
                && let Some(parent) = canon.parent()
            {
                let p = parent.join(raw_path);
                if p.is_file() {
                    found = Some(p);
                }
            }
            if let Some(p) = found {
                p
            } else if raw_path.is_file() {
                raw_path.to_path_buf()
            } else {
                config_dir
                    .map(|dir| dir.join(raw_path))
                    .unwrap_or_else(|| raw_path.to_path_buf())
            }
        }
    } else {
        let dirs = candidate_themes_dirs(config_dir, config_path);
        if dirs.is_empty() {
            return fallback(format!("unknown theme '{trimmed}'"));
        }
        let file_name = format!("{trimmed}.toml");
        dirs.iter()
            .map(|d| d.join(&file_name))
            .find(|p| p.is_file())
            .unwrap_or_else(|| dirs[0].join(&file_name))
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
