//! Staged RAII terminal mode guard with reverse-order teardown and panic restoration.

use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use std::{
    io::{self, Write},
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
};

/// Enter sequence: alt screen, button+drag SGR mouse (never `?1003h`), bracketed paste.
pub const ENTER_SEQ: &str = "\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?25l";

/// Reverse-order teardown sequence resetting synchronized output, paste, mouse, cursor, and alt screen.
pub const EXIT_SEQ: &str =
    "\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[0 q\x1b[?25h\x1b[?1049l";

static GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK_ONCE: Once = Once::new();

fn install_panic_hook() {
    PANIC_HOOK_ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if GUARD_ACTIVE.swap(false, Ordering::AcqRel) {
                let mut stdout = io::stdout().lock();
                let _ = stdout.write_all(EXIT_SEQ.as_bytes());
                let _ = stdout.flush();
                let _ = disable_raw_mode();
            }
            previous(info);
        }));
    });
}

/// RAII owner of raw mode, alternate screen, SGR mouse tracking, and bracketed paste.
pub struct TerminalGuard {
    active: bool,
    suspended: bool,
    dumb: bool,
}

impl TerminalGuard {
    /// Enter alternate screen, enable raw mode, mouse click/wheel, and bracketed paste.
    pub fn enter(dumb: bool) -> io::Result<Self> {
        install_panic_hook();
        if !dumb {
            enable_raw_mode()?;
            if let Err(error) = write_seq(ENTER_SEQ) {
                let _ = disable_raw_mode();
                return Err(error);
            }
        }
        GUARD_ACTIVE.store(true, Ordering::Release);
        Ok(Self {
            active: true,
            suspended: false,
            dumb,
        })
    }

    /// Temporarily restore cooked terminal mode before launching an external child process.
    pub fn suspend_for_child(&mut self) -> io::Result<()> {
        if !self.active || self.suspended {
            return Ok(());
        }
        self.suspended = true;
        GUARD_ACTIVE.store(false, Ordering::Release);
        if !self.dumb {
            write_seq(EXIT_SEQ)?;
            disable_raw_mode()?;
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
            if let Err(error) = write_seq(ENTER_SEQ) {
                let _ = disable_raw_mode();
                return Err(error);
            }
        }
        self.suspended = false;
        GUARD_ACTIVE.store(true, Ordering::Release);
        Ok(())
    }

    /// Restore the terminal cleanly once. Idempotent.
    pub fn restore(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        GUARD_ACTIVE.store(false, Ordering::Release);
        if self.suspended || self.dumb {
            self.suspended = false;
            return Ok(());
        }
        let write_result = write_seq(EXIT_SEQ);
        let raw_result = disable_raw_mode();
        write_result.and(raw_result)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn write_seq(seq: &str) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()
}
