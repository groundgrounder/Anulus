//! Single-exit DEC 2026 synchronized diff writer over `ratatui_core::buffer::Buffer`.

use super::TerminalMode;
use crate::app::vim::CursorShape;
use ratatui_core::{
    buffer::{Buffer, Cell, CellDiffOption},
    layout::Rect,
    style::{Color, Modifier},
};
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

pub const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
pub const SYNC_END: &[u8] = b"\x1b[?2026l";

/// Diffs successive `Buffer` frames and emits at most one synchronized `write_all` + `flush`.
///
/// Unchanged frames produce strictly `0` output bytes.
pub struct FrameWriter<W: Write> {
    out: W,
    mode: TerminalMode,
    prev: Option<Buffer>,
    prev_cursor: Option<(u16, u16)>,
    prev_cursor_shape: Option<CursorShape>,
    scratch: Vec<u8>,
}

impl<W: Write> FrameWriter<W> {
    pub fn new(out: W, mode: TerminalMode) -> Self {
        Self {
            out,
            mode,
            prev: None,
            prev_cursor: None,
            prev_cursor_shape: None,
            scratch: Vec::with_capacity(8192),
        }
    }

    pub fn mode(&self) -> TerminalMode {
        self.mode
    }

    pub fn invalidate(&mut self) {
        self.prev = None;
        self.prev_cursor = None;
        self.prev_cursor_shape = None;
    }

    pub fn into_inner(self) -> W {
        self.out
    }

    /// Submit `next` and optional 0-indexed `cursor` position. Returns exact bytes written.
    pub fn present(&mut self, next: &Buffer, cursor: Option<(u16, u16)>) -> io::Result<usize> {
        self.present_with_graphics(next, cursor, &[], None)
    }

    /// Submit `next` together with optional Kitty APC commands and cursor shape inside one
    /// atomic `DEC 2026` synchronized commit. Unchanged frames emit strictly `0` bytes.
    pub fn present_with_graphics(
        &mut self,
        next: &Buffer,
        cursor: Option<(u16, u16)>,
        pending_apc: &[u8],
        cursor_shape: Option<CursorShape>,
    ) -> io::Result<usize> {
        let resized = self.prev.as_ref().is_none_or(|prev| prev.area != next.area);
        let cursor_changed = self.prev_cursor != cursor;
        let shape_changed = cursor_shape.is_some() && self.prev_cursor_shape != cursor_shape;

        if pending_apc.is_empty()
            && !resized
            && !cursor_changed
            && !shape_changed
            && self.prev.as_ref() == Some(next)
        {
            return Ok(0);
        }

        self.scratch.clear();
        let monochrome = self.mode.monochrome();

        if self.mode.dumb {
            let plain = render_buffer_plain(next);
            self.scratch.extend_from_slice(plain.as_bytes());
            self.scratch.push(b'\n');
        } else {
            self.scratch.extend_from_slice(SYNC_BEGIN);
            self.scratch.extend_from_slice(b"\x1b[?25l");
            if resized {
                self.scratch.extend_from_slice(b"\x1b[0m\x1b[2J\x1b[H");
            }
            if !pending_apc.is_empty() {
                self.scratch.extend_from_slice(pending_apc);
            }
            self.encode_diff(next, resized, monochrome);
            self.scratch.extend_from_slice(b"\x1b[0m");
            if let Some(shape) = cursor_shape {
                self.scratch.extend_from_slice(shape.escape_seq());
            }
            if let Some((cx, cy)) = cursor {
                let row = cy.saturating_add(1);
                let col = cx.saturating_add(1);
                let _ = write!(self.scratch, "\x1b[{row};{col}H\x1b[?25h");
            }
            self.scratch.extend_from_slice(SYNC_END);
        }

        let written = self.scratch.len();
        self.out.write_all(&self.scratch)?;
        self.out.flush()?;

        self.prev = Some(next.clone());
        self.prev_cursor = cursor;
        if cursor_shape.is_some() {
            self.prev_cursor_shape = cursor_shape;
        }
        Ok(written)
    }

    fn encode_diff(&mut self, next: &Buffer, full_redraw: bool, monochrome: bool) {
        let area: Rect = next.area;
        let mut active_fg: Option<Color> = None;
        let mut active_bg: Option<Color> = None;
        let mut active_mod: Option<Modifier> = None;
        let mut cur_pos: Option<(u16, u16)> = None;

        for y in area.top()..area.bottom() {
            let mut x = area.left();
            while x < area.right() {
                let cell = &next[(x, y)];
                let unchanged =
                    !full_redraw && self.prev.as_ref().is_some_and(|prev| prev[(x, y)] == *cell);
                let width = cell_width(cell);
                if unchanged {
                    x = x.saturating_add(width.max(1));
                    continue;
                }
                if cell.diff_option == CellDiffOption::Skip {
                    x = x.saturating_add(1);
                    continue;
                }
                if cur_pos != Some((x, y)) {
                    let row = y.saturating_add(1);
                    let col = x.saturating_add(1);
                    let _ = write!(self.scratch, "\x1b[{row};{col}H");
                }
                write_style_delta(
                    &mut self.scratch,
                    cell,
                    monochrome,
                    &mut active_fg,
                    &mut active_bg,
                    &mut active_mod,
                );
                let sym = cell.symbol();
                if sym.is_empty() {
                    self.scratch.push(b' ');
                } else {
                    self.scratch.extend_from_slice(sym.as_bytes());
                }
                let advance = width.max(1);
                cur_pos = Some((x.saturating_add(advance), y));
                x = x.saturating_add(advance);
            }
        }
    }
}

fn cell_width(cell: &Cell) -> u16 {
    let w = UnicodeWidthStr::width(cell.symbol());
    w.clamp(0, 2) as u16
}

fn write_style_delta(
    out: &mut Vec<u8>,
    cell: &Cell,
    monochrome: bool,
    active_fg: &mut Option<Color>,
    active_bg: &mut Option<Color>,
    active_mod: &mut Option<Modifier>,
) {
    let target_fg = if monochrome { Color::Reset } else { cell.fg };
    let target_bg = if monochrome { Color::Reset } else { cell.bg };
    let target_mod = cell.modifier;
    if *active_fg == Some(target_fg)
        && *active_bg == Some(target_bg)
        && *active_mod == Some(target_mod)
    {
        return;
    }
    out.extend_from_slice(b"\x1b[0");
    if target_mod.contains(Modifier::BOLD) {
        out.extend_from_slice(b";1");
    }
    if target_mod.contains(Modifier::DIM) {
        out.extend_from_slice(b";2");
    }
    if target_mod.contains(Modifier::ITALIC) {
        out.extend_from_slice(b";3");
    }
    if target_mod.contains(Modifier::UNDERLINED) {
        out.extend_from_slice(b";4");
    }
    if target_mod.contains(Modifier::REVERSED) {
        out.extend_from_slice(b";7");
    }
    if target_mod.contains(Modifier::CROSSED_OUT) {
        out.extend_from_slice(b";9");
    }
    if !monochrome {
        write_sgr_color(out, true, target_fg);
        write_sgr_color(out, false, target_bg);
    }
    out.push(b'm');
    *active_fg = Some(target_fg);
    *active_bg = Some(target_bg);
    *active_mod = Some(target_mod);
}

fn write_sgr_color(out: &mut Vec<u8>, fg: bool, color: Color) {
    let base = if fg { 30 } else { 40 };
    let bright = if fg { 90 } else { 100 };
    match color {
        Color::Reset => {}
        Color::Black => {
            let _ = write!(out, ";{base}");
        }
        Color::Red => {
            let _ = write!(out, ";{}", base + 1);
        }
        Color::Green => {
            let _ = write!(out, ";{}", base + 2);
        }
        Color::Yellow => {
            let _ = write!(out, ";{}", base + 3);
        }
        Color::Blue => {
            let _ = write!(out, ";{}", base + 4);
        }
        Color::Magenta => {
            let _ = write!(out, ";{}", base + 5);
        }
        Color::Cyan => {
            let _ = write!(out, ";{}", base + 6);
        }
        Color::Gray => {
            let _ = write!(out, ";{}", base + 7);
        }
        Color::DarkGray => {
            let _ = write!(out, ";{bright}");
        }
        Color::LightRed => {
            let _ = write!(out, ";{}", bright + 1);
        }
        Color::LightGreen => {
            let _ = write!(out, ";{}", bright + 2);
        }
        Color::LightYellow => {
            let _ = write!(out, ";{}", bright + 3);
        }
        Color::LightBlue => {
            let _ = write!(out, ";{}", bright + 4);
        }
        Color::LightMagenta => {
            let _ = write!(out, ";{}", bright + 5);
        }
        Color::LightCyan => {
            let _ = write!(out, ";{}", bright + 6);
        }
        Color::White => {
            let _ = write!(out, ";{}", bright + 7);
        }
        Color::Indexed(idx) => {
            let prefix = if fg { 38 } else { 48 };
            let _ = write!(out, ";{prefix};5;{idx}");
        }
        Color::Rgb(r, g, b) => {
            let prefix = if fg { 38 } else { 48 };
            let _ = write!(out, ";{prefix};2;{r};{g};{b}");
        }
    }
}

/// Convert a `Buffer` into plain text lines without ANSI escapes (for `--dump-frame` and `TERM=dumb`).
pub fn render_buffer_plain(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::with_capacity(area.width as usize * area.height as usize);
    for y in area.top()..area.bottom() {
        if y > area.top() {
            out.push('\n');
        }
        let mut line = String::with_capacity(area.width as usize);
        let mut x = area.left();
        while x < area.right() {
            let cell = &buf[(x, y)];
            if cell.diff_option == CellDiffOption::Skip {
                x = x.saturating_add(1);
                continue;
            }
            let sym = cell.symbol();
            if sym.is_empty() {
                line.push(' ');
                x = x.saturating_add(1);
            } else {
                line.push_str(sym);
                let w = cell_width(cell).max(1);
                x = x.saturating_add(w);
            }
        }
        out.push_str(line.trim_end_matches(' '));
    }
    out
}
