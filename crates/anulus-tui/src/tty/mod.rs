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

use std::io;

/// Return `true` when an I/O error indicates the controlling terminal or output stream
/// has been closed, hung up, or revoked (e.g. PTY master closed -> `EIO`/`ENXIO`,
/// broken pipe -> `EPIPE`, revoked terminal descriptor -> `EBADF`/`ENOTTY`).
pub fn is_terminal_disconnect(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::NotConnected
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
    ) {
        return true;
    }
    #[cfg(unix)]
    {
        // POSIX errno values shared across Linux and macOS:
        // EIO (5), ENXIO (6), EBADF (9), ENOTTY (25).
        const EIO: i32 = 5;
        const ENXIO: i32 = 6;
        const EBADF: i32 = 9;
        const ENOTTY: i32 = 25;
        if matches!(err.raw_os_error(), Some(EIO | ENXIO | EBADF | ENOTTY)) {
            return true;
        }
    }
    false
}

/// Convert terminal-disconnect I/O errors into `Ok(())`, preserving unexpected errors.
pub fn ignore_terminal_disconnect(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(ref err) if is_terminal_disconnect(err) => Ok(()),
        other => other,
    }
}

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
