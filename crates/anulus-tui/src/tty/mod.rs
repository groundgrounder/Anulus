//! Terminal lifecycle guard, capabilities detection, and DEC 2026 frame output.

mod guard;
mod writer;

pub use guard::{ENTER_SEQ, EXIT_SEQ, TerminalGuard};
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
