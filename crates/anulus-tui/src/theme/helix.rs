//! Helix-style TOML theme parser (`[ui.*]`, `[markup.*]`, `[diagnostic.*]`, `[palette]`)
//! with symbolic palette references and WCAG AA derived-color recomputation.

use super::{
    Theme, ThemeLoadResult, catppuccin_mocha, contrast_ratio, parse_hex_color, preset_by_name,
    relative_luminance,
};
use ratatui_core::style::Color;
use std::collections::{BTreeMap, HashSet};

const MAX_ALIAS_DEPTH: usize = 8;

/// Parse Helix-style TOML theme text (`inherits`, `[palette]`, `[ui.*]`, `[markup.*]`, `[diagnostic.*]`).
pub fn parse_theme_toml(name: &str, source: &str) -> ThemeLoadResult {
    let root: toml::Table = match toml::from_str(source) {
        Ok(table) => table,
        Err(error) => return fallback(format!("invalid theme TOML '{name}': {error}")),
    };

    let mut theme = match root.get("inherits") {
        Some(toml::Value::String(base_name)) => match preset_by_name(base_name) {
            Some(base) => base,
            None => {
                return fallback(format!(
                    "theme '{name}' inherits unknown preset '{base_name}'"
                ));
            }
        },
        Some(_) => {
            return fallback(format!("theme '{name}' has non-string 'inherits' value"));
        }
        None => catppuccin_mocha(),
    };
    theme.name = name.to_owned();
    theme.is_ansi = false;

    // Collect string entries from `[palette]` for symbolic lookup.
    let mut palette_raw: BTreeMap<String, String> = BTreeMap::new();
    let mut unknown_keys: Vec<String> = Vec::new();
    let mut explicit: HashSet<&'static str> = HashSet::new();

    if let Some(palette_val) = root.get("palette") {
        let Some(palette_tbl) = palette_val.as_table() else {
            return fallback(format!("theme '{name}' has non-table [palette]"));
        };
        for (k, v) in palette_tbl {
            match v.as_str() {
                Some(s) => {
                    palette_raw.insert(k.clone(), s.to_owned());
                }
                None => {
                    return fallback(format!(
                        "theme '{name}' has invalid non-string color for palette '{k}'"
                    ));
                }
            }
        }
    }

    // Track keys in `[palette]` that are referenced by `[ui.*]`/`[markup.*]`/`[diagnostic.*]`
    // or other palette aliases so arbitrary named palette entries are not flagged as unknown.
    let mut palette_referenced: HashSet<String> = HashSet::new();
    for val in palette_raw.values() {
        let trimmed = val.trim();
        if !trimmed.starts_with('#') && palette_raw.contains_key(trimmed) {
            palette_referenced.insert(trimmed.to_owned());
        }
    }

    // First collect all UI/markup/diagnostic overrides (including dotted keys inside `[ui]` etc.).
    let mut style_entries: Vec<(String, &toml::Value)> = Vec::new();
    for (top_key, top_val) in &root {
        match top_key.as_str() {
            "inherits" | "palette" => {}
            "ui" | "markup" | "diagnostic" => match top_val {
                toml::Value::Table(sub) => {
                    collect_section(top_key, top_val, sub, &mut style_entries)
                }
                other => style_entries.push((top_key.clone(), other)),
            },
            other
                if other.starts_with("ui.")
                    || other.starts_with("markup.")
                    || other.starts_with("diagnostic.") =>
            {
                style_entries.push((other.to_owned(), top_val));
            }
            other => {
                collect_unknown_keys(other, top_val, &mut unknown_keys);
            }
        }
    }

    // Apply `[palette]` known slots first so `[ui.*]` can override or reference them.
    for (key, raw) in &palette_raw {
        let known_slot = matches!(
            key.as_str(),
            "bg" | "base"
                | "mantle"
                | "crust"
                | "surface"
                | "row_active"
                | "chip_bg"
                | "fg"
                | "fg_secondary"
                | "muted"
                | "accent"
                | "accent_on_fill"
                | "accent_wash"
                | "heading"
                | "link"
                | "warning"
                | "warn"
                | "warn_wash"
                | "success"
                | "ok"
                | "ok_wash"
                | "error"
                | "err"
                | "err_wash"
                | "syn_kw"
                | "syn_str"
                | "syn_num"
                | "syn_comment"
                | "rule"
                | "rule_strong"
        );
        if known_slot {
            let Some(color) = resolve_color(raw, &palette_raw, 0) else {
                return fallback(format!(
                    "theme '{name}' has invalid color '{raw}' for '{key}'"
                ));
            };
            apply_palette_slot(&mut theme, &mut explicit, key, color);
        }
    }

    // Apply Helix `[ui.*]`, `[markup.*]`, `[diagnostic.*]` style rules.
    for (selector, val) in style_entries {
        let (fg_raw, bg_raw, ul_color_raw) = extract_style_refs(val);
        for raw_ref in [fg_raw, bg_raw, ul_color_raw].into_iter().flatten() {
            let trimmed = raw_ref.trim();
            if !trimmed.starts_with('#') && palette_raw.contains_key(trimmed) {
                palette_referenced.insert(trimmed.to_owned());
            }
        }
        let resolve_opt = |raw_opt: Option<&str>| -> Result<Option<Color>, String> {
            let Some(raw) = raw_opt else {
                return Ok(None);
            };
            match resolve_color(raw, &palette_raw, 0) {
                Some(c) => Ok(Some(c)),
                None => Err(format!(
                    "theme '{name}' has invalid color '{raw}' for '{selector}'"
                )),
            }
        };
        let fg = match resolve_opt(fg_raw) {
            Ok(c) => c,
            Err(msg) => return fallback(msg),
        };
        let bg = match resolve_opt(bg_raw) {
            Ok(c) => c,
            Err(msg) => return fallback(msg),
        };
        let ul = match resolve_opt(ul_color_raw) {
            Ok(c) => c,
            Err(msg) => return fallback(msg),
        };
        if !apply_helix_selector(&mut theme, &mut explicit, &selector, fg, bg, ul) {
            unknown_keys.push(selector);
        }
    }

    // Any palette key that is neither a known slot nor referenced by another entry is reported.
    for key in palette_raw.keys() {
        let known_slot = matches!(
            key.as_str(),
            "bg" | "base"
                | "mantle"
                | "crust"
                | "surface"
                | "row_active"
                | "chip_bg"
                | "fg"
                | "fg_secondary"
                | "muted"
                | "accent"
                | "accent_on_fill"
                | "accent_wash"
                | "heading"
                | "link"
                | "warning"
                | "warn"
                | "warn_wash"
                | "success"
                | "ok"
                | "ok_wash"
                | "error"
                | "err"
                | "err_wash"
                | "syn_kw"
                | "syn_str"
                | "syn_num"
                | "syn_comment"
                | "rule"
                | "rule_strong"
        );
        if !known_slot && !palette_referenced.contains(key) {
            unknown_keys.push(format!("palette.{key}"));
        }
    }

    if let Color::Rgb(r, g, b) = theme.base {
        theme.is_dark = relative_luminance(r, g, b) < 0.35;
    }
    recompute_derived_colors(&mut theme, &explicit);

    unknown_keys.sort();
    unknown_keys.dedup();
    let warning = if unknown_keys.is_empty() {
        None
    } else {
        Some(format!(
            "theme '{name}' ignored unknown keys: {}",
            unknown_keys.join(", ")
        ))
    };

    ThemeLoadResult { theme, warning }
}

fn collect_unknown_keys(prefix: &str, val: &toml::Value, out: &mut Vec<String>) {
    match val {
        toml::Value::Table(sub) if !sub.is_empty() => {
            let is_style = sub.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "fg" | "bg" | "underline" | "modifiers" | "skip_transparent"
                )
            });
            if is_style {
                out.push(prefix.to_owned());
            } else {
                for (k, v) in sub {
                    collect_unknown_keys(&format!("{prefix}.{k}"), v, out);
                }
            }
        }
        _ => out.push(prefix.to_owned()),
    }
}

fn collect_section<'a>(
    prefix: &str,
    node: &'a toml::Value,
    table: &'a toml::Table,
    out: &mut Vec<(String, &'a toml::Value)>,
) {
    let is_style_table = !table.is_empty()
        && table.keys().all(|k| {
            matches!(
                k.as_str(),
                "fg" | "bg" | "underline" | "modifiers" | "skip_transparent"
            )
        });
    if is_style_table {
        out.push((prefix.to_owned(), node));
        return;
    }
    for (k, v) in table {
        let full = format!("{prefix}.{k}");
        match v {
            toml::Value::Table(sub) => {
                collect_section(&full, v, sub, out);
            }
            other => out.push((full, other)),
        }
    }
}

fn extract_style_refs(val: &toml::Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    match val {
        toml::Value::String(s) => (Some(s.as_str()), None, None),
        toml::Value::Table(t) => {
            let fg = t.get("fg").and_then(toml::Value::as_str);
            let bg = t.get("bg").and_then(toml::Value::as_str);
            let ul = t
                .get("underline")
                .and_then(toml::Value::as_table)
                .and_then(|u| u.get("color"))
                .and_then(toml::Value::as_str);
            (fg, bg, ul)
        }
        _ => (None, None, None),
    }
}

fn resolve_color(raw: &str, palette: &BTreeMap<String, String>, depth: usize) -> Option<Color> {
    if depth > MAX_ALIAS_DEPTH {
        return None;
    }
    let trimmed = raw.trim();
    if let Some(color) = parse_hex_color(trimmed) {
        return Some(color);
    }
    if let Some(aliased) = palette.get(trimmed) {
        return resolve_color(aliased, palette, depth + 1);
    }
    None
}

fn apply_palette_slot(
    theme: &mut Theme,
    explicit: &mut HashSet<&'static str>,
    key: &str,
    c: Color,
) {
    match key {
        "bg" | "base" => {
            theme.base = c;
            explicit.insert("base");
        }
        "mantle" => {
            theme.mantle = c;
            explicit.insert("mantle");
        }
        "crust" => {
            theme.crust = c;
            explicit.insert("crust");
        }
        "surface" => {
            theme.surface = c;
            explicit.insert("surface");
        }
        "row_active" => {
            theme.row_active = c;
            explicit.insert("row_active");
        }
        "chip_bg" => {
            theme.chip_bg = c;
            explicit.insert("chip_bg");
        }
        "fg" => {
            theme.fg = c;
            explicit.insert("fg");
        }
        "fg_secondary" => {
            theme.fg_secondary = c;
            explicit.insert("fg_secondary");
        }
        "muted" => {
            theme.muted = c;
            theme.syn_comment = c;
            explicit.insert("muted");
            explicit.insert("syn_comment");
        }
        "accent" => {
            theme.accent = c;
            explicit.insert("accent");
        }
        "accent_on_fill" => {
            theme.accent_on_fill = c;
            explicit.insert("accent_on_fill");
        }
        "accent_wash" => {
            theme.accent_wash = c;
            explicit.insert("accent_wash");
        }
        "heading" => {
            theme.heading = c;
            explicit.insert("heading");
        }
        "link" => {
            theme.link = c;
            explicit.insert("link");
        }
        "warning" | "warn" => {
            theme.warn = c;
            explicit.insert("warn");
        }
        "warn_wash" => {
            theme.warn_wash = c;
            explicit.insert("warn_wash");
        }
        "success" | "ok" => {
            theme.ok = c;
            explicit.insert("ok");
        }
        "ok_wash" => {
            theme.ok_wash = c;
            explicit.insert("ok_wash");
        }
        "error" | "err" => {
            theme.err = c;
            explicit.insert("err");
        }
        "err_wash" => {
            theme.err_wash = c;
            explicit.insert("err_wash");
        }
        "syn_kw" => {
            theme.syn_kw = c;
            explicit.insert("syn_kw");
        }
        "syn_str" => {
            theme.syn_str = c;
            explicit.insert("syn_str");
        }
        "syn_num" => {
            theme.syn_num = c;
            explicit.insert("syn_num");
        }
        "syn_comment" => {
            theme.syn_comment = c;
            explicit.insert("syn_comment");
        }
        "rule" => {
            theme.rule = c;
            explicit.insert("rule");
        }
        "rule_strong" => {
            theme.rule_strong = c;
            explicit.insert("rule_strong");
        }
        _ => {}
    }
}

fn apply_helix_selector(
    theme: &mut Theme,
    explicit: &mut HashSet<&'static str>,
    selector: &str,
    fg: Option<Color>,
    bg: Option<Color>,
    ul: Option<Color>,
) -> bool {
    match selector {
        "ui.background" => {
            if let Some(c) = bg {
                theme.base = c;
                explicit.insert("base");
            }
            if let Some(c) = fg {
                theme.fg = c;
                explicit.insert("fg");
            }
            true
        }
        "ui.text" | "ui.text.focus" => {
            if let Some(c) = fg {
                theme.fg = c;
                explicit.insert("fg");
            }
            if let Some(c) = bg {
                theme.base = c;
                explicit.insert("base");
            }
            true
        }
        "ui.selection" | "ui.selection.primary" => {
            if let Some(c) = bg.or(fg) {
                theme.row_active = c;
                explicit.insert("row_active");
            }
            true
        }
        "ui.statusline" | "ui.statusline.normal" | "ui.statusline.inactive" => {
            if let Some(c) = bg {
                theme.crust = c;
                explicit.insert("crust");
            }
            if let Some(c) = fg {
                theme.fg_secondary = c;
                explicit.insert("fg_secondary");
            }
            true
        }
        "ui.menu" | "ui.menu.scroll" | "ui.popup" => {
            if let Some(c) = bg {
                theme.mantle = c;
                explicit.insert("mantle");
            }
            if let Some(c) = fg {
                theme.fg = c;
                explicit.insert("fg");
            }
            true
        }
        "ui.menu.selected" => {
            if let Some(c) = bg {
                theme.row_active = c;
                explicit.insert("row_active");
            }
            if let Some(c) = fg {
                theme.accent = c;
                explicit.insert("accent");
            }
            true
        }
        "ui.virtual.ruler" => {
            if let Some(c) = bg.or(fg) {
                theme.rule = c;
                explicit.insert("rule");
            }
            true
        }
        "markup.heading" | "markup.heading.1" | "markup.heading.2" | "markup.heading.marker" => {
            if let Some(c) = fg {
                theme.heading = c;
                explicit.insert("heading");
            }
            true
        }
        "markup.link" | "markup.link.url" | "markup.link.text" => {
            if let Some(c) = fg.or(ul) {
                theme.link = c;
                explicit.insert("link");
            }
            true
        }
        "diagnostic.error" => {
            if let Some(c) = fg.or(ul) {
                theme.err = c;
                explicit.insert("err");
            }
            true
        }
        "diagnostic.warning" => {
            if let Some(c) = fg.or(ul) {
                theme.warn = c;
                explicit.insert("warn");
            }
            true
        }
        _ => false,
    }
}

fn blend_rgb(a: Color, b: Color, t: f64) -> Color {
    let (Color::Rgb(ar, ag, ab), Color::Rgb(br, bg, bb)) = (a, b) else {
        return a;
    };
    let mix = |x: u8, y: u8| -> u8 {
        ((f64::from(x) * (1.0 - t)) + (f64::from(y) * t))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::Rgb(mix(ar, br), mix(ag, bg), mix(ab, bb))
}

fn pick_contrast_ink(bg: Color) -> Color {
    let dark = Color::Rgb(0x11, 0x11, 0x1B);
    let light = Color::Rgb(0xFF, 0xFF, 0xFF);
    let c_dark = contrast_ratio(dark, bg).unwrap_or(0.0);
    let c_light = contrast_ratio(light, bg).unwrap_or(0.0);
    if c_light >= c_dark {
        if c_light >= 4.5 {
            light
        } else {
            Color::Rgb(0xFF, 0xFF, 0xFF)
        }
    } else if c_dark >= 4.5 {
        dark
    } else {
        Color::Rgb(0x00, 0x00, 0x00)
    }
}

fn accessible_wash(base: Color, tint: Color, fg: Color, initial_t: f64) -> Color {
    let mut t = initial_t;
    while t >= 0.0 {
        let candidate = blend_rgb(base, tint, t);
        if contrast_ratio(fg, candidate).is_some_and(|r| r >= 4.5) {
            return candidate;
        }
        t -= 0.03;
    }
    base
}

fn ensure_fg_contrast(fg_candidate: Color, bg: Color, fallback_fg: Color) -> Color {
    if contrast_ratio(fg_candidate, bg).is_some_and(|r| r >= 4.5) {
        return fg_candidate;
    }
    for step in 1..=10 {
        let mixed = blend_rgb(fg_candidate, fallback_fg, f64::from(step) / 10.0);
        if contrast_ratio(mixed, bg).is_some_and(|r| r >= 4.5) {
            return mixed;
        }
    }
    fallback_fg
}

fn recompute_derived_colors(theme: &mut Theme, explicit: &HashSet<&'static str>) {
    let base_changed = explicit.contains("base") || explicit.contains("fg");
    let accent_changed = explicit.contains("accent") || base_changed;

    if !explicit.contains("accent_on_fill")
        && (accent_changed
            || contrast_ratio(theme.accent_on_fill, theme.accent).is_none_or(|r| r < 4.5))
    {
        theme.accent_on_fill = pick_contrast_ink(theme.accent);
    }

    let ink_target = if theme.is_dark {
        Color::Rgb(0xFF, 0xFF, 0xFF)
    } else {
        Color::Rgb(0x00, 0x00, 0x00)
    };

    if !explicit.contains("surface") && base_changed {
        theme.surface = accessible_wash(theme.base, theme.fg, theme.fg, 0.07);
    }
    if !explicit.contains("row_active") && base_changed {
        theme.row_active = accessible_wash(theme.base, theme.accent, theme.fg, 0.12);
    }
    if !explicit.contains("chip_bg")
        && (base_changed || contrast_ratio(theme.fg, theme.chip_bg).is_none_or(|r| r < 4.5))
    {
        theme.chip_bg = accessible_wash(theme.base, theme.fg, theme.fg, 0.10);
    }
    if !explicit.contains("accent_wash")
        && (accent_changed || contrast_ratio(theme.fg, theme.accent_wash).is_none_or(|r| r < 4.5))
    {
        theme.accent_wash = accessible_wash(theme.base, theme.accent, theme.fg, 0.14);
    }
    if !explicit.contains("warn_wash")
        && (base_changed
            || explicit.contains("warn")
            || contrast_ratio(theme.fg, theme.warn_wash).is_none_or(|r| r < 4.5))
    {
        theme.warn_wash = accessible_wash(theme.base, theme.warn, theme.fg, 0.14);
    }
    if !explicit.contains("ok_wash")
        && (base_changed
            || explicit.contains("ok")
            || contrast_ratio(theme.fg, theme.ok_wash).is_none_or(|r| r < 4.5))
    {
        theme.ok_wash = accessible_wash(theme.base, theme.ok, theme.fg, 0.14);
    }
    if !explicit.contains("err_wash")
        && (base_changed
            || explicit.contains("err")
            || contrast_ratio(theme.fg, theme.err_wash).is_none_or(|r| r < 4.5))
    {
        theme.err_wash = accessible_wash(theme.base, theme.err, theme.fg, 0.14);
    }
    if !explicit.contains("fg_secondary")
        && (base_changed || contrast_ratio(theme.fg_secondary, theme.base).is_none_or(|r| r < 4.5))
    {
        let blended = blend_rgb(theme.fg, theme.base, 0.18);
        theme.fg_secondary = ensure_fg_contrast(blended, theme.base, theme.fg);
    }
    if !explicit.contains("mantle") && base_changed {
        theme.mantle = blend_rgb(
            theme.base,
            ink_target,
            if theme.is_dark { 0.0 } else { 0.03 },
        );
        if theme.is_dark {
            theme.mantle = blend_rgb(theme.base, Color::Rgb(0x00, 0x00, 0x00), 0.15);
        }
    }
    if !explicit.contains("crust") && base_changed {
        theme.crust = if theme.is_dark {
            blend_rgb(theme.base, Color::Rgb(0x00, 0x00, 0x00), 0.28)
        } else {
            blend_rgb(theme.base, Color::Rgb(0x00, 0x00, 0x00), 0.07)
        };
    }
}

fn fallback(reason: String) -> ThemeLoadResult {
    ThemeLoadResult {
        theme: catppuccin_mocha(),
        warning: Some(reason),
    }
}
