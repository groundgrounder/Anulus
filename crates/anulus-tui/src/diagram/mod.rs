//! Mermaid diagram rendering facade (Kitty `U+10EEEE` 2x graphics + frameless text fallback).

pub mod fallback;
pub mod kitty;
pub mod raster;

use crate::{theme::Theme, tty::TerminalMode};
use anulus_core::TuiGraphicsProtocol;
use ratatui_core::style::Color;
use std::{
    collections::{HashMap, VecDeque},
    env,
    hash::{Hash, Hasher},
    sync::{Arc, Mutex},
};

const MAX_RENDER_CACHE_ENTRIES: usize = 32;
pub const DEFAULT_CELL_PX: (u16, u16) = (8, 16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectiveProtocol {
    KittyUnicode,
    Ascii,
}

/// Resolve the active diagram rendering mode from config, terminal mode, and env markers.
pub fn resolve_protocol(
    configured: TuiGraphicsProtocol,
    mode: TerminalMode,
    dump_frame: bool,
) -> EffectiveProtocol {
    let env_get = |name: &str| env::var(name).ok();
    resolve_protocol_with_env(configured, mode, dump_frame, env_get)
}

pub fn resolve_protocol_with_env<F>(
    configured: TuiGraphicsProtocol,
    mode: TerminalMode,
    dump_frame: bool,
    env_get: F,
) -> EffectiveProtocol
where
    F: Fn(&str) -> Option<String>,
{
    if dump_frame || mode.dumb || configured == TuiGraphicsProtocol::Ascii {
        return EffectiveProtocol::Ascii;
    }
    if configured == TuiGraphicsProtocol::KittyUnicode {
        return EffectiveProtocol::KittyUnicode;
    }
    let in_tmux = env_get("TMUX").is_some_and(|v| !v.trim().is_empty());
    if in_tmux {
        return EffectiveProtocol::Ascii;
    }

    let kitty_window = env_get("KITTY_WINDOW_ID").is_some_and(|v| !v.trim().is_empty());
    let ghostty_dir = env_get("GHOSTTY_RESOURCES_DIR").is_some_and(|v| !v.trim().is_empty());
    let term_is_kitty = env_get("TERM").is_some_and(|v| {
        let lower = v.trim().to_ascii_lowercase();
        lower == "xterm-kitty" || lower.contains("kitty")
    });
    let term_prog_supports = env_get("TERM_PROGRAM").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "ghostty" | "wezterm" | "kitty"
        )
    });
    let has_graphics_marker = kitty_window || ghostty_dir || term_is_kitty || term_prog_supports;

    let is_ssh = env_get("SSH_CONNECTION").is_some_and(|v| !v.trim().is_empty())
        || env_get("SSH_TTY").is_some_and(|v| !v.trim().is_empty());
    if is_ssh && !has_graphics_marker {
        return EffectiveProtocol::Ascii;
    }
    if has_graphics_marker {
        EffectiveProtocol::KittyUnicode
    } else {
        EffectiveProtocol::Ascii
    }
}

/// Detect pixel dimensions of one terminal cell, falling back to `8x16` when unavailable.
pub fn cell_pixel_size() -> (u16, u16) {
    match crossterm::terminal::window_size() {
        Ok(ws) if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 => {
            let cw = (ws.width / ws.columns).max(1);
            let ch = (ws.height / ws.rows).max(1);
            (cw, ch)
        }
        _ => DEFAULT_CELL_PX,
    }
}

#[derive(Clone, Debug)]
pub struct GraphicsDiagramAsset {
    pub cache_key: u64,
    pub cols: u16,
    pub rows: u16,
    pub png_bytes: Arc<[u8]>,
}

/// Thread-safe bounded LRU cache of rasterized Mermaid PNG diagrams.
#[derive(Default)]
pub struct DiagramCache {
    inner: Mutex<DiagramCacheInner>,
}

#[derive(Default)]
struct DiagramCacheInner {
    renderer: Option<raster::MermaidRasterizer>,
    init_failed: bool,
    entries: HashMap<u64, GraphicsDiagramAsset>,
    order: VecDeque<u64>,
}

impl DiagramCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn render_graphics(
        &self,
        source: &str,
        max_cols: u16,
        cell_px: (u16, u16),
        theme: &Theme,
    ) -> Option<GraphicsDiagramAsset> {
        // Under the 16-slot ANSI palette the real terminal background is unknown; avoid
        // pre-compositing an opaque dark rectangle and let callers fall back to ASCII.
        if theme.is_ansi {
            return None;
        }
        let max_cols = max_cols.clamp(16, kitty::MAX_PLACEHOLDER_INDEX);
        let base_rgb = theme_base_rgb(theme);
        let key = compute_cache_key(source, max_cols, cell_px, theme.is_dark, base_rgb);
        let mut inner = self.inner.lock().unwrap();
        if let Some(asset) = inner.entries.get(&key).cloned() {
            touch_lru(&mut inner.order, key);
            return Some(asset);
        }
        if inner.init_failed {
            return None;
        }
        if inner.renderer.is_none() {
            match raster::MermaidRasterizer::new() {
                Ok(renderer) => inner.renderer = Some(renderer),
                Err(_) => {
                    inner.init_failed = true;
                    return None;
                }
            }
        }
        let renderer = inner.renderer.as_mut()?;
        let logical_width = f64::from(max_cols) * f64::from(cell_px.0.max(1));
        let rendered = renderer.render_png(source, logical_width, theme.is_dark, base_rgb)?;
        let cols = ((rendered.logical_width / f64::from(cell_px.0.max(1))).ceil() as u16)
            .clamp(1, max_cols);
        let rows =
            ((rendered.logical_height / f64::from(cell_px.1.max(1))).ceil() as u16).clamp(1, 48);
        let asset = GraphicsDiagramAsset {
            cache_key: key,
            cols,
            rows,
            png_bytes: Arc::from(rendered.png_bytes),
        };
        if inner.entries.len() >= MAX_RENDER_CACHE_ENTRIES
            && let Some(oldest) = inner.order.pop_front()
        {
            inner.entries.remove(&oldest);
        }
        inner.order.push_back(key);
        inner.entries.insert(key, asset.clone());
        Some(asset)
    }
}

pub fn theme_base_rgb(theme: &Theme) -> [u8; 3] {
    match theme.base {
        Color::Rgb(r, g, b) => [r, g, b],
        _ if theme.is_dark => [0x1E, 0x1E, 0x2E],
        _ => [0xEF, 0xF1, 0xF5],
    }
}

fn compute_cache_key(
    source: &str,
    max_cols: u16,
    cell_px: (u16, u16),
    is_dark: bool,
    base_rgb: [u8; 3],
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    max_cols.hash(&mut hasher);
    cell_px.hash(&mut hasher);
    is_dark.hash(&mut hasher);
    base_rgb.hash(&mut hasher);
    hasher.finish()
}

fn touch_lru(order: &mut VecDeque<u64>, key: u64) {
    if let Some(pos) = order.iter().position(|k| *k == key) {
        order.remove(pos);
    }
    order.push_back(key);
}
