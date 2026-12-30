//! Multi-line UTF-8 composer buffer and burst paste folding state.

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PastedBlock {
    pub id: u64,
    pub line_count: usize,
    pub content: String,
}

#[derive(Clone, Debug, Default)]
pub struct ComposerState {
    pub text: String,
    pub cursor: usize,
    pub pasted_blocks: Vec<PastedBlock>,
    next_paste_id: u64,
}

impl ComposerState {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.pasted_blocks.is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.pasted_blocks.clear();
    }

    pub fn insert_char(&mut self, ch: char) {
        let idx = self.cursor.min(self.text.len());
        self.text.insert(idx, ch);
        self.cursor = idx + ch.len_utf8();
    }

    pub fn insert_str(&mut self, value: &str) {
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
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..next);
    }

    pub fn move_left(&mut self) {
        self.cursor = prev_char_boundary(&self.text, self.cursor);
    }

    pub fn move_right(&mut self) {
        self.cursor = next_char_boundary(&self.text, self.cursor);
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
