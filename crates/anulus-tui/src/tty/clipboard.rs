//! Clipboard copy via OSC 52 (with tmux DCS passthrough) and Linux graphical fallbacks.

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use std::{
    env,
    io::{self, Write},
    process::{Command, Stdio},
};

/// Maximum UTF-8 byte payload sent through OSC 52 to keep terminal escape sequences bounded.
pub const MAX_OSC52_BYTES: usize = 64 * 1024;

/// Truncate `text` on a valid UTF-8 boundary to at most `max_bytes`.
/// Returns `(slice, was_truncated)`.
pub fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

/// Encode `text` into an OSC 52 clipboard escape sequence, wrapping in DCS passthrough for tmux.
/// Returns `(sequence, was_truncated)`.
pub fn encode_osc52(text: &str, in_tmux: bool) -> (String, bool) {
    let (bounded, truncated) = truncate_utf8_bytes(text, MAX_OSC52_BYTES);
    let encoded = BASE64.encode(bounded.as_bytes());
    let seq = if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    };
    (seq, truncated)
}

/// Write an OSC 52 clipboard sequence directly to `out`.
pub fn write_osc52(out: &mut impl Write, text: &str, in_tmux: bool) -> io::Result<bool> {
    let (seq, truncated) = encode_osc52(text, in_tmux);
    out.write_all(seq.as_bytes())?;
    out.flush()?;
    Ok(truncated)
}

/// Return true when running inside tmux.
pub fn is_tmux() -> bool {
    env::var_os("TMUX").is_some_and(|v| !v.is_empty())
}

/// Choose candidate Linux graphical clipboard commands based on display environment variables.
pub fn linux_clipboard_candidates(
    wayland_display: Option<&str>,
    x11_display: Option<&str>,
) -> Vec<(&'static str, &'static [&'static str])> {
    let mut out = Vec::new();
    if wayland_display.is_some_and(|v| !v.trim().is_empty()) {
        out.push(("wl-copy", &[][..]));
    }
    if x11_display.is_some_and(|v| !v.trim().is_empty()) {
        out.push(("xclip", &["-selection", "clipboard"][..]));
        out.push(("xsel", &["--clipboard", "--input"][..]));
    }
    out
}

fn try_linux_clipboard_fallback(text: &str) -> io::Result<bool> {
    let wayland = env::var("WAYLAND_DISPLAY").ok();
    let display = env::var("DISPLAY").ok();
    let candidates = linux_clipboard_candidates(wayland.as_deref(), display.as_deref());
    let mut last_err = None;
    for (program, args) in candidates {
        match Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take()
                    && let Err(err) = stdin.write_all(text.as_bytes())
                {
                    last_err = Some(err);
                    let _ = child.wait();
                    continue;
                }
                match child.wait() {
                    Ok(status) if status.success() => return Ok(true),
                    Ok(_) => {}
                    Err(err) => last_err = Some(err),
                }
            }
            Err(err) => last_err = Some(err),
        }
    }
    if let Some(err) = last_err {
        Err(err)
    } else {
        Ok(false)
    }
}

/// Copy `text` preferring OSC 52 on interactive terminals, falling back to Linux clipboard tools.
/// Returns `Ok(truncated)` when written.
pub fn copy_to_clipboard(text: &str, dumb: bool) -> io::Result<bool> {
    if !dumb {
        let mut stdout = io::stdout().lock();
        if let Ok(truncated) = write_osc52(&mut stdout, text, is_tmux()) {
            return Ok(truncated);
        }
    }
    let (bounded, truncated) = truncate_utf8_bytes(text, MAX_OSC52_BYTES);
    if try_linux_clipboard_fallback(bounded)? {
        return Ok(truncated);
    }
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "clipboard unavailable",
    ))
}
