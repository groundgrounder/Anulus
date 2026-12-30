//! Interactive event loop and offscreen frame snapshot entry points.

pub mod actions;
mod composer_state;
pub mod input;
mod inspector_state;
pub mod state;
pub mod sync;
mod transcript;

use crate::{
    TuiLaunchOptions,
    i18n::{Key, fmt1, resolve_language},
    theme::load_theme,
    tty::{FrameWriter, TerminalGuard, TerminalMode, render_buffer_plain},
    ui,
};
use anulus_core::AnulusHost;
use crossterm::event::{self, Event as TermEvent};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

enum LoopMessage {
    Term(TermEvent),
    HostWake,
}

fn build_initial_state(options: &TuiLaunchOptions, host: &AnulusHost) -> state::AppState {
    let lang = resolve_language(options.lang_override, options.config_language);
    let loaded = load_theme(&options.theme_spec, options.config_dir.as_deref());
    let mut app_state = state::AppState::new(
        lang,
        loaded.theme,
        options.proto,
        host.is_remote(),
        options.workspace_hint.clone(),
        options.session_hint.clone(),
    );
    if let Some(warning) = loaded.warning {
        app_state.set_toast(fmt1(lang, Key::ThemeFallbackNotice, &warning), true);
    }
    app_state
}

/// Render a single offscreen plain-text frame at `(cols, rows)` without touching TTY modes.
pub fn dump_frame(
    host: Arc<AnulusHost>,
    options: &TuiLaunchOptions,
    cols: u16,
    rows: u16,
) -> io::Result<String> {
    let cols = cols.max(20);
    let rows = rows.max(8);
    let mut app_state = build_initial_state(options, &host);
    let mut host_sync = sync::HostSync::new(host, None);
    host_sync.bootstrap(&mut app_state);
    let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
    let (_hits, _cursor) = ui::render(&app_state, &mut buffer);
    Ok(render_buffer_plain(&buffer))
}

/// Run the interactive terminal workbench until the user detaches (`q` / `Ctrl+D` / `/detach`).
pub fn run_interactive(host: Arc<AnulusHost>, options: &TuiLaunchOptions) -> io::Result<()> {
    let mode = TerminalMode::from_env();
    let mut guard = TerminalGuard::enter(mode.dumb)?;
    let stdout = io::stdout();
    let mut writer = FrameWriter::new(stdout.lock(), mode);

    let (tx, rx) = mpsc::channel::<LoopMessage>();
    let stop_reader = Arc::new(AtomicBool::new(false));
    let reader_flag = stop_reader.clone();
    let reader_tx = tx.clone();
    let reader = thread::Builder::new()
        .name("anulus-tui-input".into())
        .spawn(move || {
            while !reader_flag.load(Ordering::Acquire) {
                match event::poll(Duration::from_millis(50)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if reader_tx.send(LoopMessage::Term(ev)).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    },
                    Ok(false) => {}
                    Err(_) => break,
                }
            }
        })?;

    let wake_tx = tx.clone();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(LoopMessage::HostWake);
    });

    let mut app_state = build_initial_state(options, &host);
    let mut host_sync = sync::HostSync::new(host, Some(wake));
    host_sync.bootstrap(&mut app_state);

    let (mut cols, mut rows) = crossterm::terminal::size().unwrap_or((120, 36));
    let mut hits = ui::layout::HitMap::default();
    let mut dirty = true;

    loop {
        if app_state.expire_toast() {
            dirty = true;
        }
        if dirty {
            let mut buffer = Buffer::empty(Rect::new(0, 0, cols.max(20), rows.max(8)));
            let (next_hits, cursor) = ui::render(&app_state, &mut buffer);
            hits = next_hits;
            writer.present(&buffer, cursor)?;
            dirty = false;
        }
        if app_state.should_quit {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(LoopMessage::Term(TermEvent::Key(key))) => {
                if input::handle_key(&mut host_sync, &mut app_state, key) {
                    dirty = true;
                }
            }
            Ok(LoopMessage::Term(TermEvent::Paste(raw))) => {
                if input::handle_paste(&mut app_state, &raw) {
                    dirty = true;
                }
            }
            Ok(LoopMessage::Term(TermEvent::Mouse(mouse))) => {
                if input::handle_mouse(&mut host_sync, &mut app_state, mouse, &hits) {
                    dirty = true;
                }
            }
            Ok(LoopMessage::Term(TermEvent::Resize(w, h))) => {
                cols = w;
                rows = h;
                dirty = true;
            }
            Ok(LoopMessage::Term(_)) => {}
            Ok(LoopMessage::HostWake) | Err(mpsc::RecvTimeoutError::Timeout) => {
                if host_sync.poll(&mut app_state) {
                    dirty = true;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    stop_reader.store(true, Ordering::Release);
    let _ = reader.join();
    guard.restore()?;
    Ok(())
}
