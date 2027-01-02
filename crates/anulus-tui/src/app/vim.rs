//! Optional practical Vim modal navigation (`Normal` / `Insert`, `:ex`, `/` search).

use anulus_core::TuiKeymapMode;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VimMode {
    #[default]
    Insert,
    Normal,
}

/// Terminal cursor shape emitted when modal state changes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CursorShape {
    #[default]
    Default,
    Block,
    Bar,
}

impl CursorShape {
    pub const fn escape_seq(self) -> &'static [u8] {
        match self {
            Self::Default => b"\x1b[0 q",
            Self::Block => b"\x1b[2 q",
            Self::Bar => b"\x1b[6 q",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VimState {
    pub mode: VimMode,
    pub pending_g: bool,
    pub pending_d: bool,
    pub pending_w: bool,
    pub command_input: Option<String>,
    pub search_input: Option<String>,
    pub last_search: Option<String>,
    pub last_stream_match_row: Option<usize>,
}

impl VimState {
    pub fn for_keymap(keymap: TuiKeymapMode) -> Self {
        let mode = match keymap {
            TuiKeymapMode::Default => VimMode::Insert,
            TuiKeymapMode::Vim => VimMode::Normal,
        };
        Self {
            mode,
            ..Self::default()
        }
    }

    pub fn on_keymap_changed(&mut self, keymap: TuiKeymapMode) {
        self.pending_g = false;
        self.pending_d = false;
        self.pending_w = false;
        self.command_input = None;
        self.search_input = None;
        self.mode = match keymap {
            TuiKeymapMode::Default => VimMode::Insert,
            TuiKeymapMode::Vim => VimMode::Normal,
        };
    }

    pub fn cursor_shape(&self, keymap: TuiKeymapMode) -> CursorShape {
        match keymap {
            TuiKeymapMode::Default => CursorShape::Default,
            TuiKeymapMode::Vim => match self.mode {
                VimMode::Normal => CursorShape::Block,
                VimMode::Insert => CursorShape::Bar,
            },
        }
    }

    pub fn clear_pending(&mut self) {
        self.pending_g = false;
        self.pending_d = false;
        self.pending_w = false;
    }

    pub fn prompt_text(&self) -> Option<String> {
        if let Some(cmd) = &self.command_input {
            Some(format!(":{cmd}"))
        } else {
            self.search_input.as_ref().map(|q| format!("/{q}"))
        }
    }
}

/// Parsed `:ex` command supported by Vim mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExCommand {
    Quit,
    Write,
    WriteForce,
    WriteQuit,
    WriteQuitForce,
    Editor,
    Settings,
    Stats,
    Jump,
}

pub fn parse_ex_command(raw: &str) -> Option<ExCommand> {
    match raw.trim() {
        "q" | "q!" | "quit" => Some(ExCommand::Quit),
        "w" | "write" => Some(ExCommand::Write),
        "w!" | "write!" => Some(ExCommand::WriteForce),
        "wq" | "x" => Some(ExCommand::WriteQuit),
        "wq!" | "x!" => Some(ExCommand::WriteQuitForce),
        "e" | "edit" | "editor" => Some(ExCommand::Editor),
        "set" | "settings" => Some(ExCommand::Settings),
        "stats" | "stat" => Some(ExCommand::Stats),
        "jump" | "find" => Some(ExCommand::Jump),
        _ => None,
    }
}
