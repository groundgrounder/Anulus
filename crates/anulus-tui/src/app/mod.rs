//! Interactive event loop and offscreen frame snapshot entry points.

pub mod actions;
mod composer_state;
pub mod editor_state;
pub mod external_editor;
pub mod input;
mod input_modes;
pub mod input_prompts;
pub mod input_rails;
mod input_vim;
mod inspector_state;
pub mod overlays;
pub mod settings_actions;
pub mod state;
pub mod sync;
mod transcript;
pub mod vim;

use crate::{
    TuiLaunchOptions,
    diagram::{cell_pixel_size, kitty::CLEAR_ALL_IMAGES_SEQ, resolve_protocol},
    i18n::{Key, fmt1, resolve_language, text},
    theme::load_theme,
    tty::{FrameWriter, TerminalGuard, TerminalMode, render_buffer_plain},
    ui,
};
use anulus_core::AnulusHost;
use crossterm::event::{self, Event as TermEvent};
use ratatui_core::{buffer::Buffer, layout::Rect};
use std::{
    io::{self, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug, Eq, PartialEq)]
enum FileSnapshot {
    Bytes(Vec<u8>),
    Meta {
        len: u64,
        modified: Option<SystemTime>,
    },
    Missing,
}

fn read_file_snapshot(path: &Path) -> FileSnapshot {
    const SNAPSHOT_LIMIT: u64 = 2 * 1024 * 1024;
    match anulus_core::agent::open_regular_file_nonblocking(path) {
        Ok(file) => {
            let meta = file.metadata().ok();
            let mut buf = Vec::new();
            if file.take(SNAPSHOT_LIMIT + 1).read_to_end(&mut buf).is_ok()
                && buf.len() as u64 <= SNAPSHOT_LIMIT
            {
                return FileSnapshot::Bytes(buf);
            }
            FileSnapshot::Meta {
                len: meta.as_ref().map_or(0, std::fs::Metadata::len),
                modified: meta.and_then(|m| m.modified().ok()),
            }
        }
        Err(_) => FileSnapshot::Missing,
    }
}

enum LoopMessage {
    Term(TermEvent),
    HostWake,
    ProbeDone(settings_actions::ProbeOutcomeMessage),
}

fn build_initial_state(
    options: &TuiLaunchOptions,
    host: &AnulusHost,
    mode: TerminalMode,
    dump_frame_mode: bool,
) -> state::AppState {
    let lang = resolve_language(options.lang_override, options.config_language);
    let loaded = load_theme(&options.theme_spec, options.config_dir.as_deref());
    let keymap = options.keymap_override.unwrap_or(options.config_keymap);
    let mut app_state = state::AppState::new(
        lang,
        loaded.theme,
        options.proto,
        host.is_remote(),
        options.workspace_hint.clone(),
        options.session_hint.clone(),
    );
    app_state.lang_override = options.lang_override;
    app_state.theme_spec = options.theme_spec.clone();
    app_state.theme_override = options.theme_override;
    app_state.proto_override = options.proto_override;
    app_state.keymap_mode = keymap;
    app_state.keymap_override = options.keymap_override;
    app_state.vim = vim::VimState::for_keymap(keymap);
    app_state.config_dir = options.config_dir.clone();
    app_state.config_path = options.config_path.clone();
    app_state.home_dir = options.home_dir.clone();
    app_state.dump_frame_mode = dump_frame_mode;
    app_state.effective_protocol = resolve_protocol(options.proto, mode, dump_frame_mode);
    app_state.cell_px = if dump_frame_mode {
        crate::diagram::DEFAULT_CELL_PX
    } else {
        cell_pixel_size()
    };
    if let Some(warning) = loaded.warning {
        app_state.set_toast(fmt1(lang, Key::ThemeFallbackNotice, &warning), true);
    }
    app_state
}

fn spawn_input_reader(
    tx: mpsc::Sender<LoopMessage>,
) -> io::Result<(Arc<AtomicBool>, JoinHandle<()>)> {
    let stop_reader = Arc::new(AtomicBool::new(false));
    let reader_flag = stop_reader.clone();
    let handle = thread::Builder::new()
        .name("anulus-tui-input".into())
        .spawn(move || {
            while !reader_flag.load(Ordering::Acquire) {
                match event::poll(Duration::from_millis(50)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if tx.send(LoopMessage::Term(ev)).is_err() {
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
    Ok((stop_reader, handle))
}

fn clear_terminal_images(app_state: &state::AppState) {
    if let Ok(registry) = app_state.image_registry.lock()
        && registry.has_emitted()
    {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(CLEAR_ALL_IMAGES_SEQ);
        let _ = stdout.flush();
    }
}

/// Report a deferred editor request with no resolvable editor without touching terminal images.
fn process_pending_editor_missing(app_state: &mut state::AppState, out: &mut impl Write) {
    app_state.set_toast(text(app_state.lang, Key::StatusEditorMissing), false);
    let _ = out.flush();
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
    let mode = TerminalMode::from_env();
    let mut app_state = build_initial_state(options, &host, mode, true);
    let mut host_sync = sync::HostSync::new(host, None);
    host_sync.bootstrap(&mut app_state);
    let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
    let (_hits, _cursor) = ui::render(&app_state, &mut buffer);
    Ok(render_buffer_plain(&buffer))
}

/// Run the interactive terminal workbench until the user detaches (`q` / `Ctrl+D` / `/detach` / `:q`).
pub fn run_interactive(host: Arc<AnulusHost>, options: &TuiLaunchOptions) -> io::Result<()> {
    let mode = TerminalMode::from_env();
    let mut guard = TerminalGuard::enter(mode.dumb)?;
    let stdout = io::stdout();
    let mut writer = FrameWriter::new(stdout.lock(), mode);

    let (tx, rx) = mpsc::channel::<LoopMessage>();
    let (mut stop_reader, mut reader) = spawn_input_reader(tx.clone())?;

    let (probe_tx, probe_rx) = mpsc::channel::<settings_actions::ProbeOutcomeMessage>();
    let probe_fwd_tx = tx.clone();
    let probe_stop = Arc::new(AtomicBool::new(false));
    let probe_stop_flag = probe_stop.clone();
    let probe_fwd = thread::Builder::new()
        .name("anulus-tui-probe-relay".into())
        .spawn(move || {
            while !probe_stop_flag.load(Ordering::Acquire) {
                match probe_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(msg) => {
                        if probe_fwd_tx.send(LoopMessage::ProbeDone(msg)).is_err() {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })?;

    let wake_tx = tx.clone();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(LoopMessage::HostWake);
    });

    let mut app_state = build_initial_state(options, &host, mode, false);
    app_state.probe_tx = Some(probe_tx);
    let mut host_sync = sync::HostSync::new(host, Some(wake));
    host_sync.bootstrap(&mut app_state);

    let (mut cols, mut rows) = crossterm::terminal::size().unwrap_or((120, 36));
    app_state.viewport_cols = cols;
    let mut hits = ui::layout::HitMap::default();
    let mut dirty = true;

    loop {
        if app_state.expire_toast() {
            dirty = true;
        }
        if let Some(launch) = app_state.pending_editor.take() {
            stop_reader.store(true, Ordering::Release);
            let _ = reader.join();
            let tui_editor = app_state
                .config_path
                .as_deref()
                .zip(app_state.home_dir.as_deref())
                .and_then(|(cfg_path, home)| anulus_core::Config::load(cfg_path, home).ok())
                .and_then(|cfg| cfg.tui.editor);
            let shared_editor = host_sync.host().runtime_settings().external_editor;
            if let Some(spec) =
                external_editor::resolve_editor(tui_editor.as_deref(), shared_editor.as_deref())
            {
                let before_snapshot = read_file_snapshot(&launch.path);
                clear_terminal_images(&app_state);
                guard.suspend_for_child()?;
                let status = external_editor::run_external_editor(&spec, &launch.path, launch.line);
                guard.resume_after_child()?;
                if let Ok(mut reg) = app_state.image_registry.lock() {
                    reg.clear();
                }
                writer.invalidate();
                if let Ok((w, h)) = crossterm::terminal::size() {
                    cols = w;
                    rows = h;
                    app_state.viewport_cols = w;
                }
                app_state.cell_px = cell_pixel_size();
                let after_snapshot = read_file_snapshot(&launch.path);
                let disk_changed = before_snapshot != after_snapshot;
                let same_file =
                    app_state.inspector.selected_file.as_deref() == Some(launch.path.as_path());
                app_state.inspector.rebuild_tree();
                match status {
                    Ok(st) if st.success() => {
                        if launch.reload_config {
                            settings_actions::reload_after_config_edit(&host_sync, &mut app_state);
                        } else if same_file {
                            app_state.inspector.reload_open_file();
                            app_state
                                .set_toast(text(app_state.lang, Key::StatusFileReloaded), false);
                        }
                    }
                    Ok(st) => {
                        let code_str = st.code().map_or_else(
                            || text(app_state.lang, Key::StatusEditorSignal).into(),
                            |c| c.to_string(),
                        );
                        if disk_changed {
                            if launch.reload_config {
                                settings_actions::reload_after_config_edit(
                                    &host_sync,
                                    &mut app_state,
                                );
                            } else if same_file {
                                app_state.inspector.reload_open_file();
                            }
                            app_state.set_toast(
                                fmt1(app_state.lang, Key::StatusEditorFailedReloaded, &code_str),
                                false,
                            );
                        } else {
                            app_state.set_toast(
                                fmt1(app_state.lang, Key::StatusEditorFailed, &code_str),
                                false,
                            );
                        }
                    }
                    Err(error) => {
                        app_state.set_toast(
                            fmt1(app_state.lang, Key::StatusEditorFailed, &error.to_string()),
                            false,
                        );
                    }
                }
            } else {
                let mut stdout = io::stdout().lock();
                process_pending_editor_missing(&mut app_state, &mut stdout);
            }
            let (next_stop, next_reader) = spawn_input_reader(tx.clone())?;
            stop_reader = next_stop;
            reader = next_reader;
            dirty = true;
        }
        if dirty {
            app_state.effective_protocol = resolve_protocol(app_state.proto, mode, false);
            let mut buffer = Buffer::empty(Rect::new(0, 0, cols.max(20), rows.max(8)));
            let (next_hits, cursor) = ui::render(&app_state, &mut buffer);
            hits = next_hits;
            let pending_apc = app_state
                .image_registry
                .lock()
                .map(|mut reg| reg.take_pending_apc())
                .unwrap_or_default();
            let cursor_shape = if mode.dumb {
                None
            } else {
                Some(app_state.vim.cursor_shape(app_state.keymap_mode))
            };
            writer.present_with_graphics(&buffer, cursor, &pending_apc, cursor_shape)?;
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
                app_state.viewport_cols = w;
                app_state.cell_px = cell_pixel_size();
                dirty = true;
            }
            Ok(LoopMessage::Term(_)) => {}
            Ok(LoopMessage::ProbeDone(msg)) => {
                settings_actions::apply_probe_result(&mut app_state, msg);
                dirty = true;
            }
            Ok(LoopMessage::HostWake) | Err(mpsc::RecvTimeoutError::Timeout) => {
                if host_sync.poll(&mut app_state) {
                    dirty = true;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    stop_reader.store(true, Ordering::Release);
    probe_stop.store(true, Ordering::Release);
    drop(app_state.probe_tx.take());
    let _ = reader.join();
    let _ = probe_fwd.join();
    clear_terminal_images(&app_state);
    guard.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{i18n::TuiLanguage, theme::catppuccin_mocha};
    use anulus_core::TuiGraphicsProtocol;

    #[test]
    fn missing_editor_toast_preserves_uploaded_images_and_emits_no_clear_sequence() {
        let mut app_state = state::AppState::new(
            TuiLanguage::En,
            catppuccin_mocha(),
            TuiGraphicsProtocol::Ascii,
            false,
            None,
            None,
        );
        {
            let mut registry = app_state.image_registry.lock().unwrap();
            registry.ensure_uploaded(1, 10, 5, b"png");
            let _ = registry.take_pending_apc();
            assert!(registry.has_emitted());
            assert!(!registry.is_empty());
        }

        let mut out = Vec::new();
        process_pending_editor_missing(&mut app_state, &mut out);

        assert!(
            out.is_empty(),
            "missing editor must not clear terminal images"
        );
        assert_eq!(
            app_state.toast.as_ref().map(|(msg, _)| msg.as_str()),
            Some(text(TuiLanguage::En, Key::StatusEditorMissing))
        );
        let registry = app_state.image_registry.lock().unwrap();
        assert_eq!(registry.len(), 1);
        assert!(registry.has_emitted());
    }
}
