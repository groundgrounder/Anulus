//! Interactive event loop and offscreen frame snapshot entry points.

pub mod actions;
mod actions_history;
mod composer_state;
mod dirty_guard;
pub mod editor_state;
pub mod external_editor;
pub mod federation_state;
pub mod input;
mod input_modes;
pub mod input_prompts;
pub mod input_rails;
mod input_settings;
mod input_vim;
mod inspector_state;
pub mod overlays;
pub mod paste;
pub mod settings_actions;
pub mod state;
pub mod sync;
mod transcript;
pub mod vim;

use crate::{
    TuiLaunchOptions,
    diagram::{cell_pixel_size, kitty::CLEAR_ALL_IMAGES_SEQ, resolve_protocol},
    i18n::{Key, fmt1, resolve_language, text},
    theme::load_theme_with_config_path,
    tty::{FrameWriter, TerminalGuard, TerminalMode, is_terminal_disconnect, render_buffer_plain},
    ui,
};
use anulus_core::{AnulusHost, agent::TerminationSignalGuard};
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
    Terminate,
    InputClosed,
}

fn build_initial_state(
    options: &TuiLaunchOptions,
    host: &AnulusHost,
    mode: TerminalMode,
    dump_frame_mode: bool,
) -> state::AppState {
    let lang = resolve_language(options.lang_override, options.config_language);
    let loaded = load_theme_with_config_path(
        &options.theme_spec,
        options.config_dir.as_deref(),
        options.config_path.as_deref(),
    );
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
    app_state.mouse_enabled = options.mouse_enabled;
    app_state.mouse_override = options.mouse_override;
    app_state.vim = vim::VimState::for_keymap(keymap);
    app_state.config_dir = options.config_dir.clone();
    app_state.config_path = options.config_path.clone();
    app_state.home_dir = options.home_dir.clone();
    app_state.is_remote_peer = host.is_remote_peer();
    app_state.remote_peer_id = options
        .peer_id
        .clone()
        .or_else(|| host.remote_peer_id().map(str::to_owned));
    if !app_state.is_remote_peer {
        app_state.federation = host.federation_overview().unwrap_or_default();
    }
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
            let mut last_size = crossterm::terminal::size().ok();
            let poll_wait = if cfg!(unix) {
                Duration::ZERO
            } else {
                Duration::from_millis(50)
            };
            while !reader_flag.load(Ordering::Acquire) {
                if TerminationSignalGuard::pending().is_some() {
                    let _ = tx.send(LoopMessage::Terminate);
                    break;
                }
                let ready = match TerminationSignalGuard::wait_stdin_ready(50) {
                    Ok(Some(ready)) => ready,
                    Ok(None) => {
                        if !reader_flag.load(Ordering::Acquire) {
                            let _ = tx.send(LoopMessage::InputClosed);
                        }
                        break;
                    }
                    Err(_) => {
                        if !reader_flag.load(Ordering::Acquire) {
                            let _ = tx.send(LoopMessage::InputClosed);
                        }
                        break;
                    }
                };
                if TerminationSignalGuard::pending().is_some() {
                    let _ = tx.send(LoopMessage::Terminate);
                    break;
                }
                let current_size = crossterm::terminal::size().ok();
                if current_size != last_size {
                    last_size = current_size;
                    if let Some((w, h)) = current_size
                        && tx.send(LoopMessage::Term(TermEvent::Resize(w, h))).is_err()
                    {
                        break;
                    }
                }
                if !ready {
                    continue;
                }
                loop {
                    if reader_flag.load(Ordering::Acquire) {
                        return;
                    }
                    if matches!(
                        TerminationSignalGuard::wait_stdin_ready(0),
                        Ok(None) | Err(_)
                    ) {
                        if !reader_flag.load(Ordering::Acquire) {
                            let _ = tx.send(LoopMessage::InputClosed);
                        }
                        return;
                    }
                    match event::poll(poll_wait) {
                        Ok(true) => match event::read() {
                            Ok(ev) => {
                                if tx.send(LoopMessage::Term(ev)).is_err() {
                                    return;
                                }
                            }
                            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                                if TerminationSignalGuard::pending().is_some() {
                                    let _ = tx.send(LoopMessage::Terminate);
                                    return;
                                }
                            }
                            Err(_) => {
                                if !reader_flag.load(Ordering::Acquire) {
                                    let _ = tx.send(LoopMessage::InputClosed);
                                }
                                return;
                            }
                        },
                        Ok(false) => break,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                            if TerminationSignalGuard::pending().is_some() {
                                let _ = tx.send(LoopMessage::Terminate);
                                return;
                            }
                        }
                        Err(_) => {
                            if !reader_flag.load(Ordering::Acquire) {
                                let _ = tx.send(LoopMessage::InputClosed);
                            }
                            return;
                        }
                    }
                }
            }
        })?;
    Ok((stop_reader, handle))
}

struct LoopThreadsGuard {
    stop_reader: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    probe_stop: Arc<AtomicBool>,
    probe_fwd: Option<JoinHandle<()>>,
}

impl LoopThreadsGuard {
    fn stop_reader(&mut self) {
        self.stop_reader.store(true, Ordering::Release);
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }

    fn replace_reader(&mut self, stop_reader: Arc<AtomicBool>, reader: JoinHandle<()>) {
        self.stop_reader();
        self.stop_reader = stop_reader;
        self.reader = Some(reader);
    }
}

impl Drop for LoopThreadsGuard {
    fn drop(&mut self) {
        self.stop_reader.store(true, Ordering::Release);
        self.probe_stop.store(true, Ordering::Release);
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.probe_fwd.take() {
            let _ = handle.join();
        }
    }
}

fn clear_terminal_images(app_state: &state::AppState) {
    if let Ok(registry) = app_state.image_registry.lock()
        && registry.has_emitted()
    {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(CLEAR_ALL_IMAGES_SEQ);
        let _ = stdout.flush();
        crate::tty::mark_images_emitted(false);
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
    if host.is_remote_peer() {
        app_state.inspector.configure_remote_host(host.clone());
    } else {
        app_state.inspector.configure_federated_host(host.clone());
    }
    let mut host_sync = sync::HostSync::new(host, None);
    host_sync.bootstrap(&mut app_state);
    let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
    let (_hits, _cursor) = ui::render(&app_state, &mut buffer);
    Ok(render_buffer_plain(&buffer))
}

/// Run the interactive terminal workbench until the user detaches (`q` / `Ctrl+D` / `/detach` / `:q`),
/// receives a termination signal, or the controlling terminal disconnects.
pub fn run_interactive(host: Arc<AnulusHost>, options: &TuiLaunchOptions) -> io::Result<()> {
    let mode = TerminalMode::from_env();
    let kitty_kb = !mode.dumb && crate::tty::supports_kitty_keyboard();
    let mut guard =
        match TerminalGuard::enter_with_options(mode.dumb, options.mouse_enabled, kitty_kb) {
            Ok(guard) => guard,
            Err(err) if is_terminal_disconnect(&err) => return Ok(()),
            Err(err) => return Err(err),
        };
    let mut signals_guard = Some(TerminationSignalGuard::install()?);
    let mut writer = FrameWriter::new(io::stdout(), mode);

    let (tx, rx) = mpsc::channel::<LoopMessage>();
    let (stop_reader, reader) = spawn_input_reader(tx.clone())?;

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
        });
    let probe_fwd = match probe_fwd {
        Ok(handle) => handle,
        Err(err) => {
            stop_reader.store(true, Ordering::Release);
            let _ = reader.join();
            return Err(err);
        }
    };
    let mut threads = LoopThreadsGuard {
        stop_reader,
        reader: Some(reader),
        probe_stop,
        probe_fwd: Some(probe_fwd),
    };

    let wake_tx = tx.clone();
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let _ = wake_tx.send(LoopMessage::HostWake);
    });

    let mut app_state = build_initial_state(options, &host, mode, false);
    if host.is_remote_peer() {
        app_state.inspector.configure_remote_host(host.clone());
    } else {
        app_state.inspector.configure_federated_host(host.clone());
    }
    app_state.probe_tx = Some(probe_tx);
    let mut host_sync = sync::HostSync::new(host, Some(wake));
    host_sync.bootstrap(&mut app_state);

    let (mut cols, mut rows) = crossterm::terminal::size().unwrap_or((120, 36));
    app_state.viewport_cols = cols;
    app_state.viewport_rows = rows;
    let mut hits = ui::layout::HitMap::default();
    let mut dirty = true;
    let mut loop_error: Option<io::Error> = None;

    loop {
        if signals_guard
            .as_ref()
            .is_some_and(TerminationSignalGuard::triggered)
        {
            break;
        }
        if app_state.expire_toast() {
            dirty = true;
        }
        if let Some(payload) = app_state.pending_clipboard.take() {
            match crate::tty::clipboard::copy_to_clipboard(&payload, mode.dumb) {
                Ok(true) => {
                    app_state.set_toast(text(app_state.lang, Key::StatusCopiedTruncated), false);
                }
                Ok(false) => {}
                Err(err) => {
                    app_state.set_toast(
                        fmt1(app_state.lang, Key::StatusActionFailed, &err.to_string()),
                        false,
                    );
                }
            }
            dirty = true;
        }
        if guard.is_mouse_enabled() != app_state.mouse_enabled
            && let Err(err) = guard.set_mouse_enabled(app_state.mouse_enabled)
        {
            if !is_terminal_disconnect(&err) {
                loop_error = Some(err);
            }
            break;
        }
        if let Some(launch) = app_state.pending_editor.take() {
            threads.stop_reader();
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
                drop(signals_guard.take());
                if let Err(err) = guard.suspend_for_child() {
                    if !is_terminal_disconnect(&err) {
                        loop_error = Some(err);
                    }
                    break;
                }
                let status = external_editor::run_external_editor(&spec, &launch.path, launch.line);
                if let Err(err) = guard.resume_after_child() {
                    if !is_terminal_disconnect(&err) {
                        loop_error = Some(err);
                    }
                    break;
                }
                match TerminationSignalGuard::install() {
                    Ok(sig_guard) => signals_guard = Some(sig_guard),
                    Err(err) => {
                        loop_error = Some(err);
                        break;
                    }
                }
                if let Ok(mut reg) = app_state.image_registry.lock() {
                    reg.clear();
                }
                writer.invalidate();
                if let Ok((w, h)) = crossterm::terminal::size() {
                    cols = w;
                    rows = h;
                    app_state.viewport_cols = w;
                    app_state.viewport_rows = h;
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
            if matches!(
                TerminationSignalGuard::wait_stdin_ready(0),
                Ok(None) | Err(_)
            ) {
                break;
            }
            match spawn_input_reader(tx.clone()) {
                Ok((next_stop, next_reader)) => threads.replace_reader(next_stop, next_reader),
                Err(err) => {
                    loop_error = Some(err);
                    break;
                }
            }
            dirty = true;
        }
        if dirty {
            app_state.effective_protocol = resolve_protocol(app_state.proto, mode, false);
            let mut buffer = Buffer::empty(Rect::new(0, 0, cols.max(20), rows.max(8)));
            let (next_hits, cursor) = ui::render(&app_state, &mut buffer);
            hits = next_hits;
            let (pending_apc, emitted) = app_state
                .image_registry
                .lock()
                .map(|mut reg| (reg.take_pending_apc(), reg.has_emitted()))
                .unwrap_or_default();
            if emitted {
                crate::tty::mark_images_emitted(true);
            }
            let cursor_shape = if mode.dumb {
                None
            } else {
                Some(app_state.effective_cursor_shape())
            };
            if let Err(err) =
                writer.present_with_graphics(&buffer, cursor, &pending_apc, cursor_shape)
            {
                if !is_terminal_disconnect(&err) {
                    loop_error = Some(err);
                }
                break;
            }
            dirty = false;
        }
        if app_state.should_quit {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(LoopMessage::Terminate | LoopMessage::InputClosed) => break,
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
                app_state.viewport_rows = h;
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

    // Ordered graceful teardown:
    // 1. Signal background HostSync worker to stop without blocking terminal restoration.
    host_sync.request_shutdown();
    // 2. Close probe channel and join input + probe relay threads so no further TTY reads occur.
    drop(app_state.probe_tx.take());
    drop(threads);
    // 3. Clear emitted graphics and restore terminal modes (disconnect I/O errors are tolerated).
    clear_terminal_images(&app_state);
    let restore_result = guard.restore();
    // 4. Restore previous signal dispositions now that the terminal is back in cooked mode.
    drop(signals_guard.take());
    // 5. Join background HostSync worker cleanly before returning to CLI host teardown.
    drop(rx);
    host_sync.shutdown();

    if let Some(err) = loop_error {
        return Err(err);
    }
    restore_result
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
