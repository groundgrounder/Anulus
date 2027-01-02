//! Staged RAII terminal mode guard with reverse-order teardown and panic restoration.

use super::ignore_terminal_disconnect;
use crate::diagram::kitty::CLEAR_ALL_IMAGES_SEQ;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::{
    io::{self, Write},
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
};

/// Enter sequence with mouse enabled: alt screen, click/wheel SGR mouse (never `?1002h`/`?1003h`), bracketed paste.
pub const ENTER_SEQ: &str = "\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?25l";

/// Enter sequence with mouse disabled: alt screen, bracketed paste, hidden cursor.
pub const ENTER_SEQ_NO_MOUSE: &str = "\x1b[?1049h\x1b[?2004h\x1b[?25l";

/// Runtime sequence enabling basic click/wheel SGR mouse reporting.
pub const MOUSE_ENABLE_SEQ: &str = "\x1b[?1000h\x1b[?1006h";

/// Runtime sequence disabling SGR mouse reporting.
pub const MOUSE_DISABLE_SEQ: &str = "\x1b[?1006l\x1b[?1000l";

/// Kitty keyboard protocol progressive enhancement push (disambiguate escape codes).
pub const KITTY_KB_PUSH_SEQ: &str = "\x1b[>1u";

/// Kitty keyboard protocol pop sequence.
pub const KITTY_KB_POP_SEQ: &str = "\x1b[<u";

/// Reverse-order teardown sequence resetting synchronized output, paste, mouse, cursor, and alt screen.
pub const EXIT_SEQ: &str =
    "\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[0 q\x1b[?25h\x1b[?1049l";

static GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);
static GUARD_KITTY_KB: AtomicBool = AtomicBool::new(false);
static IMAGES_EMITTED: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_ONCE: Once = Once::new();

/// Build the terminal enter sequence for the given mouse and Kitty keyboard capabilities.
pub fn build_enter_seq(mouse_enabled: bool, kitty_keyboard: bool) -> String {
    let base = if mouse_enabled {
        ENTER_SEQ
    } else {
        ENTER_SEQ_NO_MOUSE
    };
    if kitty_keyboard {
        format!("{base}{KITTY_KB_PUSH_SEQ}")
    } else {
        base.to_owned()
    }
}

/// Build the terminal exit sequence for the given Kitty keyboard state.
pub fn build_exit_seq(kitty_keyboard: bool) -> String {
    if kitty_keyboard {
        format!("{KITTY_KB_POP_SEQ}{EXIT_SEQ}")
    } else {
        EXIT_SEQ.to_owned()
    }
}

/// Record whether Kitty graphics images have been emitted to the active alternate screen.
pub fn mark_images_emitted(emitted: bool) {
    IMAGES_EMITTED.store(emitted, Ordering::Release);
}

/// Inspect whether a non-dumb `TerminalGuard` is currently active.
pub fn guard_active() -> bool {
    GUARD_ACTIVE.load(Ordering::Acquire)
}

fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if GUARD_ACTIVE.swap(false, Ordering::AcqRel) {
                let clear_images = IMAGES_EMITTED.swap(false, Ordering::AcqRel);
                let pop_kitty = GUARD_KITTY_KB.swap(false, Ordering::AcqRel);
                let mut stdout = io::stdout().lock();
                if clear_images {
                    let _ = stdout.write_all(CLEAR_ALL_IMAGES_SEQ);
                }
                if pop_kitty {
                    let _ = stdout.write_all(KITTY_KB_POP_SEQ.as_bytes());
                }
                let _ = stdout.write_all(EXIT_SEQ.as_bytes());
                let _ = stdout.flush();
                let _ = disable_raw_mode();
            }
            previous(info);
        }));
    });
}

/// RAII owner of raw mode, alternate screen, SGR mouse tracking, Kitty keyboard mode, and bracketed paste.
pub struct TerminalGuard {
    active: bool,
    suspended: bool,
    dumb: bool,
    mouse_enabled: bool,
    kitty_keyboard: bool,
}

impl TerminalGuard {
    /// Enter alternate screen, enable raw mode, mouse click/wheel, and bracketed paste.
    pub fn enter(dumb: bool) -> io::Result<Self> {
        Self::enter_with_options(dumb, true, !dumb && super::supports_kitty_keyboard())
    }

    /// Enter alternate screen with explicit mouse capture and Kitty keyboard protocol flags.
    pub fn enter_with_options(
        dumb: bool,
        mouse_enabled: bool,
        kitty_keyboard: bool,
    ) -> io::Result<Self> {
        install_panic_hook();
        let effective_kitty = !dumb && kitty_keyboard;
        if !dumb {
            enable_raw_mode()?;
            let seq = build_enter_seq(mouse_enabled, effective_kitty);
            if let Err(error) = write_seq(&seq) {
                let _ = disable_raw_mode();
                return Err(error);
            }
            GUARD_KITTY_KB.store(effective_kitty, Ordering::Release);
            GUARD_ACTIVE.store(true, Ordering::Release);
        } else {
            GUARD_KITTY_KB.store(false, Ordering::Release);
            GUARD_ACTIVE.store(false, Ordering::Release);
        }
        Ok(Self {
            active: true,
            suspended: false,
            dumb,
            mouse_enabled,
            kitty_keyboard: effective_kitty,
        })
    }

    /// Return whether SGR mouse reporting is currently enabled on this guard.
    pub const fn is_mouse_enabled(&self) -> bool {
        self.mouse_enabled
    }

    /// Return whether Kitty keyboard enhancement is enabled on this guard.
    pub const fn kitty_keyboard_enabled(&self) -> bool {
        self.kitty_keyboard
    }

    /// Toggle terminal SGR mouse tracking at runtime (`?1000h/?1006h` or `?1006l/?1000l`).
    pub fn set_mouse_enabled(&mut self, enabled: bool) -> io::Result<()> {
        if self.mouse_enabled == enabled {
            return Ok(());
        }
        self.mouse_enabled = enabled;
        if self.active && !self.suspended && !self.dumb {
            let seq = if enabled {
                MOUSE_ENABLE_SEQ
            } else {
                MOUSE_DISABLE_SEQ
            };
            write_seq(seq)?;
        }
        Ok(())
    }

    /// Temporarily restore cooked terminal mode before launching an external child process.
    pub fn suspend_for_child(&mut self) -> io::Result<()> {
        if !self.active || self.suspended {
            return Ok(());
        }
        self.suspended = true;
        GUARD_ACTIVE.store(false, Ordering::Release);
        GUARD_KITTY_KB.store(false, Ordering::Release);
        if !self.dumb {
            let clear_images = IMAGES_EMITTED.swap(false, Ordering::AcqRel);
            let seq = build_exit_seq(self.kitty_keyboard);
            let clear_result = if clear_images {
                write_bytes(CLEAR_ALL_IMAGES_SEQ)
            } else {
                Ok(())
            };
            let write_result = write_seq(&seq);
            let raw_result = disable_raw_mode();
            clear_result.and(write_result).and(raw_result)?;
        }
        Ok(())
    }

    /// Re-enter alternate screen and raw mode after an external child process returns.
    pub fn resume_after_child(&mut self) -> io::Result<()> {
        if !self.active || !self.suspended {
            return Ok(());
        }
        if !self.dumb {
            enable_raw_mode()?;
            let seq = build_enter_seq(self.mouse_enabled, self.kitty_keyboard);
            if let Err(error) = write_seq(&seq) {
                let _ = disable_raw_mode();
                return Err(error);
            }
            GUARD_KITTY_KB.store(self.kitty_keyboard, Ordering::Release);
            GUARD_ACTIVE.store(true, Ordering::Release);
        }
        self.suspended = false;
        Ok(())
    }

    /// Restore the terminal cleanly once. Idempotent.
    ///
    /// Terminal disconnect errors (`EIO`, `ENXIO`, `EPIPE`, `EBADF`, `ENOTTY`) are tolerated
    /// so teardown after PTY EOF or `SIGHUP` completes cleanly without losing cooked-mode
    /// restoration when only part of the terminal stream closed.
    pub fn restore(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        GUARD_ACTIVE.store(false, Ordering::Release);
        GUARD_KITTY_KB.store(false, Ordering::Release);
        if self.suspended || self.dumb {
            self.suspended = false;
            return Ok(());
        }
        let clear_images = IMAGES_EMITTED.swap(false, Ordering::AcqRel);
        let seq = build_exit_seq(self.kitty_keyboard);
        restore_steps(clear_images, &seq, write_bytes, disable_raw_mode)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn restore_steps(
    clear_images: bool,
    exit_seq: &str,
    mut write_fn: impl FnMut(&[u8]) -> io::Result<()>,
    disable_raw_fn: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let clear_result = if clear_images {
        write_fn(CLEAR_ALL_IMAGES_SEQ)
    } else {
        Ok(())
    };
    let write_result = write_fn(exit_seq.as_bytes());
    let raw_result = disable_raw_fn();
    ignore_terminal_disconnect(clear_result)
        .and_then(|()| ignore_terminal_disconnect(write_result))
        .and_then(|()| ignore_terminal_disconnect(raw_result))
}

fn write_bytes(bytes: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.flush()
}

fn write_seq(seq: &str) -> io::Result<()> {
    write_bytes(seq.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tty::is_terminal_disconnect;

    #[test]
    fn disconnect_classifier_covers_broken_pipe_and_unix_pty_errnos() {
        assert!(is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::BrokenPipe
        )));
        assert!(is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::UnexpectedEof
        )));
        assert!(is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::NotConnected
        )));
        assert!(is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::ConnectionReset
        )));
        assert!(!is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(!is_terminal_disconnect(&io::Error::from(
            io::ErrorKind::InvalidInput
        )));
        #[cfg(unix)]
        for errno in [5, 6, 9, 25] {
            assert!(
                is_terminal_disconnect(&io::Error::from_raw_os_error(errno)),
                "expected errno {errno} to be classified as terminal disconnect"
            );
        }
    }

    #[test]
    fn restore_steps_tolerates_disconnect_and_always_disables_raw_mode() {
        let mut writes = 0usize;
        let mut disabled = false;
        let result = restore_steps(
            true,
            EXIT_SEQ,
            |_| {
                writes += 1;
                #[cfg(unix)]
                {
                    Err(io::Error::from_raw_os_error(5))
                }
                #[cfg(not(unix))]
                {
                    Err(io::Error::from(io::ErrorKind::BrokenPipe))
                }
            },
            || {
                disabled = true;
                #[cfg(unix)]
                {
                    Err(io::Error::from_raw_os_error(25))
                }
                #[cfg(not(unix))]
                {
                    Err(io::Error::from(io::ErrorKind::BrokenPipe))
                }
            },
        );
        assert!(result.is_ok(), "unexpected error: {result:?}");
        assert_eq!(writes, 2);
        assert!(disabled, "disable_raw_mode must still run on write EIO");
    }

    #[test]
    fn restore_steps_propagates_non_disconnect_errors_after_disabling_raw_mode() {
        let mut disabled = false;
        let err = restore_steps(
            false,
            EXIT_SEQ,
            |_| Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            || {
                disabled = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(disabled);
    }
}
