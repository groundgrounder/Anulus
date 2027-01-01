//! Terminal lifecycle guard, capabilities detection, and DEC 2026 frame output.

pub mod clipboard;
mod guard;
mod writer;

pub use guard::{
    ENTER_SEQ, ENTER_SEQ_NO_MOUSE, EXIT_SEQ, KITTY_KB_POP_SEQ, KITTY_KB_PUSH_SEQ,
    MOUSE_DISABLE_SEQ, MOUSE_ENABLE_SEQ, TerminalGuard, build_enter_seq, build_exit_seq,
    guard_active, mark_images_emitted,
};
pub use writer::{FrameWriter, SYNC_BEGIN, SYNC_END, render_buffer_plain};

/// Terminal rendering capabilities derived from environment variables.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TerminalMode {
    pub no_color: bool,
    pub dumb: bool,
}

impl TerminalMode {
    /// Detect `NO_COLOR` (any non-empty value disables color) and `TERM=dumb`.
    pub fn from_env() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let dumb = std::env::var("TERM")
            .ok()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("dumb"));
        Self { no_color, dumb }
    }

    /// Construct an explicit mode (useful in unit tests and offscreen snapshots).
    pub const fn new(no_color: bool, dumb: bool) -> Self {
        Self { no_color, dumb }
    }

    /// True when RGB/ANSI colors should be omitted.
    pub const fn monochrome(self) -> bool {
        self.no_color || self.dumb
    }
}

/// Detect whether the active terminal safely supports Kitty keyboard enhancement (`CSI > 1 u`).
pub fn supports_kitty_keyboard() -> bool {
    supports_kitty_keyboard_with_env(|key| std::env::var(key).ok())
}

/// Pure environment-lookup variant of Kitty keyboard capability detection for tests.
pub fn supports_kitty_keyboard_with_env<F>(env: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if env("TMUX").is_some_and(|v| !v.trim().is_empty()) {
        return false;
    }
    if let Some(term) = env("TERM") {
        let normalized = term.trim().to_ascii_lowercase();
        if matches!(normalized.as_str(), "dumb" | "linux") {
            return false;
        }
    }
    if env("KITTY_WINDOW_ID").is_some_and(|v| !v.trim().is_empty())
        || env("GHOSTTY_RESOURCES_DIR").is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if let Some(program) = env("TERM_PROGRAM") {
        let tp = program.trim().to_ascii_lowercase();
        return tp.contains("ghostty")
            || tp.contains("kitty")
            || tp.contains("wezterm")
            || tp.contains("alacritty")
            || tp.contains("iterm")
            || tp == "foot"
            || tp == "rio";
    }
    false
}
