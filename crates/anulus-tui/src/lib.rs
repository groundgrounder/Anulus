//! Frameless terminal workbench client for Anulus shared and standalone hosts.

#![forbid(unsafe_code)]

pub mod app;
pub mod diagram;
pub mod i18n;
pub mod theme;
pub mod tty;
pub mod ui;

pub use anulus_core::{TuiGraphicsProtocol, TuiKeymapMode, TuiLanguage};

use anulus_core::AnulusHost;
use std::{io, path::PathBuf, sync::Arc};

/// Launch options passed from `anulus tui` into the terminal client.
#[derive(Clone, Debug)]
pub struct TuiLaunchOptions {
    pub lang_override: Option<TuiLanguage>,
    pub config_language: TuiLanguage,
    pub theme_spec: String,
    pub theme_override: bool,
    pub config_dir: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub proto: TuiGraphicsProtocol,
    pub proto_override: bool,
    pub keymap_override: Option<TuiKeymapMode>,
    pub config_keymap: TuiKeymapMode,
    pub mouse_override: bool,
    pub mouse_enabled: bool,
    pub workspace_hint: Option<String>,
    pub session_hint: Option<String>,
    pub peer_id: Option<String>,
}

/// Render a single plain-text offscreen frame for testing and snapshot checks.
pub fn dump_frame(
    host: Arc<AnulusHost>,
    options: &TuiLaunchOptions,
    cols: u16,
    rows: u16,
) -> io::Result<String> {
    app::dump_frame(host, options, cols, rows)
}

/// Run the interactive terminal workbench until detach exit.
pub fn run(host: Arc<AnulusHost>, options: &TuiLaunchOptions) -> io::Result<()> {
    app::run_interactive(host, options)
}
