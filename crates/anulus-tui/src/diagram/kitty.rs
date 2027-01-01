//! Kitty graphics protocol Unicode placeholder (`U+10EEEE`) encoder and bounded LRU registry.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use ratatui_core::style::Color;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Write as _,
};

/// Sentinel character defined by the Kitty graphics Unicode placeholder specification.
pub const PLACEHOLDER_CHAR: char = '\u{10EEEE}';

/// APC command removing all uploaded images when suspending or exiting the alternate screen.
pub const CLEAR_ALL_IMAGES_SEQ: &[u8] = b"\x1b_Ga=d,d=a,q=2;\x1b\\";

/// Default maximum images retained concurrently in terminal memory.
pub const DEFAULT_MAX_IMAGES: usize = 32;

const MAX_CHUNK_BYTES: usize = 4096;

/// Official Kitty Unicode placeholder combining diacritics table for row/column indices.
const DIACRITICS: &[char] = &[
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}', '\u{033E}', '\u{033F}',
    '\u{0346}', '\u{034A}', '\u{034B}', '\u{034C}', '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}',
    '\u{035B}', '\u{0363}', '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036A}', '\u{036B}', '\u{036C}', '\u{036D}', '\u{036E}', '\u{036F}', '\u{0483}', '\u{0484}',
    '\u{0485}', '\u{0486}', '\u{0487}', '\u{0592}', '\u{0593}', '\u{0594}', '\u{0595}', '\u{0597}',
    '\u{0598}', '\u{0599}', '\u{059C}', '\u{059D}', '\u{059E}', '\u{059F}', '\u{05A0}', '\u{05A1}',
    '\u{05A8}', '\u{05A9}', '\u{05AB}', '\u{05AC}', '\u{05AF}', '\u{05C4}', '\u{0610}', '\u{0611}',
    '\u{0612}', '\u{0613}', '\u{0614}', '\u{0615}', '\u{0616}', '\u{0617}', '\u{0657}', '\u{0658}',
    '\u{0659}', '\u{065A}', '\u{065B}', '\u{065D}', '\u{065E}', '\u{06D6}', '\u{06D7}', '\u{06D8}',
    '\u{06D9}', '\u{06DA}', '\u{06DB}', '\u{06DC}', '\u{06DF}', '\u{06E0}', '\u{06E1}', '\u{06E2}',
    '\u{06E4}', '\u{06E7}', '\u{06E8}', '\u{06EB}', '\u{06EC}', '\u{0730}', '\u{0732}', '\u{0733}',
    '\u{0735}', '\u{0736}', '\u{073A}', '\u{073D}', '\u{073F}', '\u{0740}', '\u{0741}', '\u{0743}',
    '\u{0745}', '\u{0747}', '\u{0749}', '\u{074A}', '\u{07EB}', '\u{07EC}', '\u{07ED}', '\u{07EE}',
    '\u{07EF}', '\u{07F0}', '\u{07F1}', '\u{07F3}', '\u{0816}', '\u{0817}', '\u{0818}', '\u{0819}',
    '\u{081B}', '\u{081C}', '\u{081D}', '\u{081E}', '\u{081F}', '\u{0820}', '\u{0821}', '\u{0822}',
    '\u{0823}', '\u{0825}', '\u{0826}', '\u{0827}', '\u{0829}', '\u{082A}', '\u{082B}', '\u{082C}',
];

/// Return the placeholder glyph cell string (`U+10EEEE` + row/col diacritics).
pub fn placeholder_cell(row: u16, col: u16) -> String {
    let row_d = DIACRITICS
        .get(row as usize)
        .copied()
        .unwrap_or(DIACRITICS[0]);
    let col_d = DIACRITICS
        .get(col as usize)
        .copied()
        .unwrap_or(DIACRITICS[0]);
    let mut out = String::with_capacity(8);
    out.push(PLACEHOLDER_CHAR);
    out.push(row_d);
    out.push(col_d);
    out
}

/// Encode a 24-bit Kitty image ID as a truecolor foreground color.
pub const fn image_id_color(id: u32) -> Color {
    Color::Rgb(
        ((id >> 16) & 0xFF) as u8,
        ((id >> 8) & 0xFF) as u8,
        (id & 0xFF) as u8,
    )
}

/// Format chunked Kitty APC upload sequence for `png_bytes` using Unicode placeholders (`U=1`).
pub fn encode_upload_apc(id: u32, cols: u16, rows: u16, png_bytes: &[u8]) -> Vec<u8> {
    let encoded = BASE64.encode(png_bytes);
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 128);
    if bytes.is_empty() {
        return out;
    }
    let chunks: Vec<&[u8]> = bytes.chunks(MAX_CHUNK_BYTES).collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        let more = u8::from(idx + 1 < chunks.len());
        if idx == 0 {
            let mut header = String::new();
            let _ = write!(
                header,
                "\x1b_Ga=T,f=100,t=d,U=1,q=2,i={id},c={cols},r={rows},m={more};"
            );
            out.extend_from_slice(header.as_bytes());
        } else {
            let mut header = String::new();
            let _ = write!(header, "\x1b_Gm={more};");
            out.extend_from_slice(header.as_bytes());
        }
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// Format a Kitty APC command deleting a specific image ID.
pub fn encode_delete_apc(id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={id},q=2;\x1b\\").into_bytes()
}

/// Tracks images uploaded into the active terminal alternate screen with bounded LRU eviction.
pub struct ImageRegistry {
    max_images: usize,
    next_id: u32,
    entries: HashMap<u64, (u32, u16, u16)>,
    order: VecDeque<u64>,
    frame_active: bool,
    frame_keys: HashSet<u64>,
    pending_apc: Vec<u8>,
    has_emitted: bool,
}

impl Default for ImageRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_IMAGES)
    }
}

impl ImageRegistry {
    pub fn new(max_images: usize) -> Self {
        Self {
            max_images: max_images.max(1),
            next_id: 1,
            entries: HashMap::new(),
            order: VecDeque::new(),
            frame_active: false,
            frame_keys: HashSet::new(),
            pending_apc: Vec::new(),
            has_emitted: false,
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame_active = true;
        self.frame_keys.clear();
    }

    /// Finish a render frame, evicting only images not visible in the final viewport slice.
    pub fn end_frame(&mut self, visible_ids: &HashSet<u32>) {
        self.frame_active = false;
        self.frame_keys.clear();
        while self.entries.len() > self.max_images {
            let Some(pos) = self.order.iter().position(|key| {
                self.entries
                    .get(key)
                    .is_some_and(|(id, _, _)| !visible_ids.contains(id))
            }) else {
                break;
            };
            if let Some(evicted_key) = self.order.remove(pos)
                && let Some((evicted_id, _, _)) = self.entries.remove(&evicted_key)
            {
                self.pending_apc
                    .extend_from_slice(&encode_delete_apc(evicted_id));
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn has_emitted(&self) -> bool {
        self.has_emitted
    }

    /// Ensure `(cache_key, cols, rows)` is uploaded; queues eviction + upload APCs when needed.
    pub fn ensure_uploaded(
        &mut self,
        cache_key: u64,
        cols: u16,
        rows: u16,
        png_bytes: &[u8],
    ) -> u32 {
        if self.frame_active {
            self.frame_keys.insert(cache_key);
        }
        if let Some(&(id, prev_c, prev_r)) = self.entries.get(&cache_key)
            && prev_c == cols
            && prev_r == rows
        {
            if let Some(pos) = self.order.iter().position(|k| *k == cache_key) {
                self.order.remove(pos);
            }
            self.order.push_back(cache_key);
            return id;
        }
        if let Some((old_id, _, _)) = self.entries.remove(&cache_key) {
            if let Some(pos) = self.order.iter().position(|k| *k == cache_key) {
                self.order.remove(pos);
            }
            self.pending_apc
                .extend_from_slice(&encode_delete_apc(old_id));
        }
        while self.entries.len() >= self.max_images {
            let candidate_pos = if self.frame_active {
                self.order
                    .iter()
                    .position(|key| !self.frame_keys.contains(key))
            } else {
                (!self.order.is_empty()).then_some(0)
            };
            let Some(pos) = candidate_pos else {
                break;
            };
            if let Some(oldest_key) = self.order.remove(pos)
                && let Some((evicted_id, _, _)) = self.entries.remove(&oldest_key)
            {
                self.pending_apc
                    .extend_from_slice(&encode_delete_apc(evicted_id));
            }
        }
        let id = self.next_id;
        self.next_id = if self.next_id >= 0x00FF_FFFE {
            1
        } else {
            self.next_id + 1
        };
        self.pending_apc
            .extend_from_slice(&encode_upload_apc(id, cols, rows, png_bytes));
        self.entries.insert(cache_key, (id, cols, rows));
        self.order.push_back(cache_key);
        self.has_emitted = true;
        id
    }

    /// Drain all queued APC upload/delete commands for inclusion in the next `DEC 2026` commit.
    pub fn take_pending_apc(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_apc)
    }

    /// Reset uploaded state after suspend/resume or resize wipe.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.frame_active = false;
        self.frame_keys.clear();
        self.pending_apc.clear();
        self.next_id = 1;
    }
}
