//! Multi-line UTF-8 composer buffer and burst paste folding state.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PastedBlock {
    pub id: u64,
    pub line_count: usize,
    pub content: String,
}

const MAX_COMPOSER_UNDO: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct ComposerState {
    pub text: String,
    pub cursor: usize,
    pub pasted_blocks: Vec<PastedBlock>,
    next_paste_id: u64,
    undo_stack: Vec<(String, usize)>,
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
        self.undo_stack.push((self.text.clone(), self.cursor));
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.undo_stack.pop() else {
            return false;
        };
        self.text = prev_text;
        self.cursor = prev_cursor.min(self.text.len());
        true
    }

    pub fn insert_char(&mut self, ch: char) {
        self.push_undo();
        let idx = self.cursor.min(self.text.len());
        self.text.insert(idx, ch);
        self.cursor = idx + ch.len_utf8();
    }

    pub fn insert_str(&mut self, value: &str) {
        self.push_undo();
        let idx = self.cursor.min(self.text.len());
        self.text.insert_str(idx, value);
        self.cursor = idx + value.len();
    }

    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            if self.text.is_empty() {
                self.pasted_blocks.pop();
            }
            return;
        }
        self.push_undo();
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        self.push_undo();
        let next = next_char_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..next);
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
        self.cursor = start.min(self.text.len());
    }

    pub fn move_left(&mut self) {
        self.cursor = prev_char_boundary(&self.text, self.cursor);
    }

    pub fn move_right(&mut self) {
        self.cursor = next_char_boundary(&self.text, self.cursor);
    }

    pub fn move_up(&mut self) {
        let cur = self.cursor.min(self.text.len());
        let line_start = self.text[..cur].rfind('\n').map_or(0, |p| p + 1);
        if line_start == 0 {
            return;
        }
        let col_chars = self.text[line_start..cur].chars().count();
        let prev_end = line_start - 1;
        let prev_start = self.text[..prev_end].rfind('\n').map_or(0, |p| p + 1);
        self.cursor = prev_start
            + self.text[prev_start..prev_end]
                .char_indices()
                .nth(col_chars)
                .map_or(prev_end - prev_start, |(off, _)| off);
    }

    pub fn move_down(&mut self) {
        let cur = self.cursor.min(self.text.len());
        let line_start = self.text[..cur].rfind('\n').map_or(0, |p| p + 1);
        let Some(rel_nl) = self.text[cur..].find('\n') else {
            return;
        };
        let col_chars = self.text[line_start..cur].chars().count();
        let next_start = cur + rel_nl + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map_or(self.text.len(), |off| next_start + off);
        self.cursor = next_start
            + self.text[next_start..next_end]
                .char_indices()
                .nth(col_chars)
                .map_or(next_end - next_start, |(off, _)| off);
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

    /// Normalize line endings; fold pastes with >= 4 lines into a collapsible chip.
    /// Returns `true` when folded into a chip.
    pub fn handle_paste(&mut self, raw: &str) -> bool {
        let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
        let line_count = normalized.split('\n').count();
        if line_count >= 4 {
            let id = self.next_paste_id;
            self.next_paste_id = self.next_paste_id.wrapping_add(1);
            self.pasted_blocks.push(PastedBlock {
                id,
                line_count,
                content: normalized,
            });
            true
        } else {
            self.insert_str(&normalized);
            false
        }
    }

    pub fn remove_paste(&mut self, id: u64) {
        self.pasted_blocks.retain(|block| block.id != id);
    }

    /// Expand all folded paste chips and typed text into the verbatim submission payload.
    pub fn take_payload(&mut self) -> String {
        let mut parts = Vec::with_capacity(self.pasted_blocks.len() + 1);
        for block in self.pasted_blocks.drain(..) {
            parts.push(block.content);
        }
        if !self.text.is_empty() {
            parts.push(std::mem::take(&mut self.text));
        }
        self.cursor = 0;
        parts.join("\n")
    }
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
