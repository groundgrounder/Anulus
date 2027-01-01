//! Multi-line UTF-8 composer buffer and burst paste folding state.

use crate::ui::layout::display_width;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PastedBlock {
    pub id: u64,
    pub line_count: usize,
    pub content: String,
    pub anchor: usize,
}

const MAX_COMPOSER_UNDO: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct ComposerState {
    pub text: String,
    pub cursor: usize,
    pub pasted_blocks: Vec<PastedBlock>,
    next_paste_id: u64,
    undo_stack: Vec<(String, usize, Vec<PastedBlock>)>,
}

impl ComposerState {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.pasted_blocks.is_empty()
    }

    pub fn clear(&mut self) {
        self.push_undo();
        self.text.clear();
        self.cursor = 0;
        self.pasted_blocks.clear();
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_COMPOSER_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.text.clone(), self.cursor, self.pasted_blocks.clone()));
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor, prev_blocks)) = self.undo_stack.pop() else {
            return false;
        };
        self.text = prev_text;
        self.cursor = prev_cursor.min(self.text.len());
        self.pasted_blocks = prev_blocks;
        true
    }

    fn shift_anchors_insert(&mut self, at: usize, len: usize) {
        for block in &mut self.pasted_blocks {
            if block.anchor > at {
                block.anchor = block.anchor.saturating_add(len);
            }
        }
    }

    fn shift_anchors_remove(&mut self, start: usize, end: usize) {
        let removed = end.saturating_sub(start);
        for block in &mut self.pasted_blocks {
            if block.anchor >= end {
                block.anchor = block.anchor.saturating_sub(removed);
            } else if block.anchor > start {
                block.anchor = start;
            }
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        self.push_undo();
        let idx = self.cursor.min(self.text.len());
        self.text.insert(idx, ch);
        self.shift_anchors_insert(idx, ch.len_utf8());
        self.cursor = idx + ch.len_utf8();
    }

    pub fn insert_str(&mut self, value: &str) {
        self.push_undo();
        let idx = self.cursor.min(self.text.len());
        self.text.insert_str(idx, value);
        self.shift_anchors_insert(idx, value.len());
        self.cursor = idx + value.len();
    }

    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            if self.text.is_empty() && !self.pasted_blocks.is_empty() {
                self.push_undo();
                self.pasted_blocks.pop();
            }
            return;
        }
        self.push_undo();
        let prev = prev_grapheme_boundary(&self.text, self.cursor);
        let cur = self.cursor;
        self.text.drain(prev..cur);
        self.shift_anchors_remove(prev, cur);
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        self.push_undo();
        let next = next_grapheme_boundary(&self.text, self.cursor);
        let cur = self.cursor;
        self.text.drain(cur..next);
        self.shift_anchors_remove(cur, next);
    }

    pub fn delete_line(&mut self) {
        self.push_undo();
        let before = &self.text[..self.cursor.min(self.text.len())];
        let start = before.rfind('\n').map_or(0, |p| p + 1);
        let after = &self.text[self.cursor.min(self.text.len())..];
        let mut end = after
            .find('\n')
            .map_or(self.text.len(), |off| self.cursor + off);
        if end < self.text.len() && self.text.as_bytes()[end] == b'\n' {
            end += 1;
        }
        self.text.drain(start..end);
        self.shift_anchors_remove(start, end);
        self.cursor = start.min(self.text.len());
    }

    pub fn move_left(&mut self) {
        self.cursor = prev_grapheme_boundary(&self.text, self.cursor);
    }

    pub fn move_right(&mut self) {
        self.cursor = next_grapheme_boundary(&self.text, self.cursor);
    }

    pub fn move_up(&mut self) {
        let cur = self.cursor.min(self.text.len());
        let line_start = self.text[..cur].rfind('\n').map_or(0, |p| p + 1);
        if line_start == 0 {
            return;
        }
        let target_col = display_width(&self.text[line_start..cur]);
        let prev_end = line_start - 1;
        let prev_start = self.text[..prev_end].rfind('\n').map_or(0, |p| p + 1);
        self.cursor =
            prev_start + byte_offset_for_display_col(&self.text[prev_start..prev_end], target_col);
    }

    pub fn move_down(&mut self) {
        let cur = self.cursor.min(self.text.len());
        let line_start = self.text[..cur].rfind('\n').map_or(0, |p| p + 1);
        let Some(rel_nl) = self.text[cur..].find('\n') else {
            return;
        };
        let target_col = display_width(&self.text[line_start..cur]);
        let next_start = cur + rel_nl + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map_or(self.text.len(), |off| next_start + off);
        self.cursor =
            next_start + byte_offset_for_display_col(&self.text[next_start..next_end], target_col);
    }

    pub fn move_word_forward(&mut self) {
        let bytes = self.text.len();
        let mut idx = self.cursor.min(bytes);
        let tail = &self.text[idx..];
        let mut passed_non_ws = false;
        for (off, ch) in tail.char_indices() {
            if !passed_non_ws {
                if ch.is_whitespace() {
                    passed_non_ws = true;
                }
            } else if !ch.is_whitespace() {
                idx += off;
                self.cursor = idx;
                return;
            }
        }
        self.cursor = bytes;
    }

    pub fn move_word_backward(&mut self) {
        let cur = self.cursor.min(self.text.len());
        let head = &self.text[..cur];
        let mut seen_non_ws = false;
        let mut target = 0usize;
        for (off, ch) in head.char_indices().rev() {
            if !seen_non_ws {
                if !ch.is_whitespace() {
                    seen_non_ws = true;
                    target = off;
                }
            } else if ch.is_whitespace() {
                break;
            } else {
                target = off;
            }
        }
        self.cursor = target;
    }

    pub fn move_home(&mut self) {
        let before = &self.text[..self.cursor.min(self.text.len())];
        self.cursor = before.rfind('\n').map_or(0, |pos| pos + 1);
    }

    pub fn move_end(&mut self) {
        let after = &self.text[self.cursor.min(self.text.len())..];
        self.cursor = after
            .find('\n')
            .map_or(self.text.len(), |off| self.cursor + off);
    }

    /// Normalize line endings; fold pastes with >= 4 lines into a collapsible chip anchored at cursor.
    /// Returns `true` when folded into a chip.
    pub fn handle_paste(&mut self, raw: &str) -> bool {
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let line_count = normalized.split('\n').count();
        if line_count >= 4 {
            self.push_undo();
            let id = self.next_paste_id;
            self.next_paste_id = self.next_paste_id.wrapping_add(1);
            let anchor = self.cursor.min(self.text.len());
            self.pasted_blocks.push(PastedBlock {
                id,
                line_count,
                content: normalized,
                anchor,
            });
            true
        } else {
            self.insert_str(&normalized);
            false
        }
    }

    pub fn remove_paste(&mut self, id: u64) {
        self.push_undo();
        self.pasted_blocks.retain(|block| block.id != id);
    }

    /// Expand folded paste chips and typed text in insertion order into the submission payload.
    pub fn take_payload(&mut self) -> String {
        let mut blocks: Vec<PastedBlock> = self.pasted_blocks.drain(..).collect();
        blocks.sort_by_key(|b| (b.anchor, b.id));
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;

        let mut parts = Vec::with_capacity(blocks.len() * 2 + 1);
        let mut pos = 0usize;
        for block in blocks {
            let mut anchor = block.anchor.min(text.len());
            while anchor > pos && !text.is_char_boundary(anchor) {
                anchor -= 1;
            }
            if anchor > pos {
                let slice = &text[pos..anchor];
                if !slice.is_empty() {
                    parts.push(slice.to_owned());
                }
                pos = anchor;
            }
            parts.push(block.content);
        }
        if pos < text.len() {
            parts.push(text[pos..].to_owned());
        }
        parts.join("\n")
    }
}

pub fn prev_grapheme_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[..clamped]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

pub fn next_grapheme_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[clamped..]
        .graphemes(true)
        .next()
        .map_or(clamped, |g| clamped + g.len())
}

fn byte_offset_for_display_col(line: &str, target_col: usize) -> usize {
    let mut col = 0usize;
    for (idx, g) in line.grapheme_indices(true) {
        if col >= target_col {
            return idx;
        }
        let gw = if g == "\t" {
            4 - (col % 4)
        } else {
            UnicodeWidthStr::width(g)
        };
        if col + gw > target_col {
            return idx;
        }
        col += gw;
    }
    line.len()
}

pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[clamped..]
        .chars()
        .next()
        .map_or(clamped, |ch| clamped + ch.len_utf8())
}
