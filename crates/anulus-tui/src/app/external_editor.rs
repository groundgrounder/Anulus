//! Safe external editor resolution and direct argv execution (never invokes `sh -c`).

use std::{
    env,
    ffi::OsStr,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

const FALLBACK_EDITORS: &[&str] = &["nvim", "vim", "nano", "vi"];

/// Deferred request processed by the interactive loop after suspending the alternate screen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingEditorLaunch {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub reload_config: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Resolve editor command using strict precedence:
/// `[tui].editor` -> `$VISUAL` -> `$EDITOR` -> shared `external_editor` (when not GUI-only
/// without a display) -> PATH fallback (`nvim` / `vim` / `nano` / `vi`).
/// Every candidate must resolve to an existing executable regular file.
pub fn resolve_editor(
    tui_editor: Option<&[String]>,
    shared_editor: Option<&[String]>,
) -> Option<EditorSpec> {
    let visual = env::var("VISUAL").ok();
    let editor = env::var("EDITOR").ok();
    let path_env = env::var_os("PATH");
    let display = env::var("DISPLAY").ok();
    let wayland = env::var("WAYLAND_DISPLAY").ok();
    let has_gui = has_graphical_env(display.as_deref(), wayland.as_deref());
    resolve_editor_with_env(
        tui_editor,
        shared_editor,
        visual.as_deref(),
        editor.as_deref(),
        path_env.as_deref(),
        has_gui,
    )
}

/// Pure syntactic precedence resolver preserved for callers without environment probing.
pub fn resolve_editor_from(
    configured: Option<&[String]>,
    visual: Option<&str>,
    editor: Option<&str>,
) -> Option<EditorSpec> {
    if let Some(parts) = configured
        && let Some((program, rest)) = parts.split_first()
        && !program.trim().is_empty()
        && !parts.iter().any(|p| p.contains('\0'))
    {
        return Some(EditorSpec {
            program: program.clone(),
            args: rest.to_vec(),
        });
    }
    for candidate in [visual, editor].into_iter().flatten() {
        let tokens = split_command(candidate);
        if let Some((program, rest)) = tokens.split_first()
            && !program.is_empty()
            && !tokens.iter().any(|p| p.contains('\0'))
        {
            return Some(EditorSpec {
                program: program.clone(),
                args: rest.to_vec(),
            });
        }
    }
    None
}

/// Resolve the first executable editor candidate according to the documented precedence order.
pub fn resolve_editor_with_env(
    tui_editor: Option<&[String]>,
    shared_editor: Option<&[String]>,
    visual: Option<&str>,
    editor: Option<&str>,
    path_env: Option<&OsStr>,
    has_gui: bool,
) -> Option<EditorSpec> {
    if let Some(spec) = probe_argv_candidate(tui_editor, path_env, true, true) {
        return Some(spec);
    }
    for candidate in [visual, editor].into_iter().flatten() {
        let tokens = split_command(candidate);
        if !tokens.is_empty()
            && let Some(spec) = probe_argv_candidate(Some(&tokens), path_env, true, true)
        {
            return Some(spec);
        }
    }
    if let Some(spec) = probe_argv_candidate(shared_editor, path_env, false, has_gui) {
        return Some(spec);
    }
    for fallback in FALLBACK_EDITORS {
        if let Some(resolved) = resolve_executable(fallback, path_env) {
            return Some(EditorSpec {
                program: resolved.to_string_lossy().into_owned(),
                args: Vec::new(),
            });
        }
    }
    None
}

fn probe_argv_candidate(
    parts: Option<&[String]>,
    path_env: Option<&OsStr>,
    allow_gui: bool,
    has_gui: bool,
) -> Option<EditorSpec> {
    let (program, rest) = parts?.split_first()?;
    if program.trim().is_empty() || parts?.iter().any(|p| p.contains('\0')) {
        return None;
    }
    if !allow_gui && is_gui_only_editor(program) && !has_gui {
        return None;
    }
    let resolved = resolve_executable(program, path_env)?;
    Some(EditorSpec {
        program: resolved.to_string_lossy().into_owned(),
        args: rest.to_vec(),
    })
}

pub fn has_graphical_env(display: Option<&str>, wayland: Option<&str>) -> bool {
    display.is_some_and(|v| !v.trim().is_empty()) || wayland.is_some_and(|v| !v.trim().is_empty())
}

pub fn is_gui_only_editor(program: &str) -> bool {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "code"
            | "codium"
            | "cursor"
            | "zed"
            | "subl"
            | "kate"
            | "gedit"
            | "gnome-text-editor"
            | "mousepad"
            | "xdg-open"
            | "open"
    )
}

pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() {
        return false;
    }
    (meta.permissions().mode() & 0o111) != 0
}

pub fn resolve_executable(program: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let trimmed = program.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let candidate = Path::new(trimmed);
    if trimmed.contains(std::path::MAIN_SEPARATOR) {
        return is_executable_file(candidate).then(|| candidate.to_path_buf());
    }
    let path_env = path_env?;
    for dir in env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let joined = dir.join(trimmed);
        if is_executable_file(&joined) {
            return Some(joined);
        }
    }
    None
}

/// Split a shell-like command string into argv tokens without executing a shell.
pub fn split_command(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    let mut in_token = false;

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some('"') if ch == '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            Some(_) => {
                current.push(ch);
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        in_token = true;
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                c => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token {
        args.push(current);
    }
    args
}

/// Build direct argv list placing `+line` or file:line positioning for recognized editors,
/// adding `--wait` for GUI editors and guarding filenames starting with `-`.
pub fn build_command_args(spec: &EditorSpec, path: &Path, line: Option<usize>) -> Vec<String> {
    let mut args = spec.args.clone();
    let raw_target = path.to_string_lossy().into_owned();
    let needs_sep = raw_target.starts_with('-');
    let safe_target = if needs_sep {
        format!("./{raw_target}")
    } else {
        raw_target.clone()
    };
    let bin_name = Path::new(&spec.program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let is_wait_gui = matches!(bin_name.as_str(), "code" | "codium" | "cursor" | "zed");
    if is_wait_gui && !args.iter().any(|a| a == "--wait" || a == "-w") {
        args.push("--wait".into());
    }

    match line.filter(|l| *l > 0) {
        Some(line_no) => {
            if matches!(
                bin_name.as_str(),
                "vi" | "vim" | "nvim" | "nano" | "emacs" | "emacsclient" | "less" | "kak" | "micro"
            ) {
                args.push(format!("+{line_no}"));
                if needs_sep {
                    args.push("--".into());
                }
                args.push(raw_target);
            } else if bin_name == "kate" {
                args.push("-l".into());
                args.push(line_no.to_string());
                if needs_sep {
                    args.push("--".into());
                }
                args.push(raw_target);
            } else if is_wait_gui {
                args.push("-g".into());
                args.push(format!("{safe_target}:{line_no}"));
            } else if matches!(bin_name.as_str(), "hx" | "helix" | "subl") {
                args.push(format!("{safe_target}:{line_no}"));
            } else {
                if needs_sep {
                    args.push("--".into());
                }
                args.push(raw_target);
            }
        }
        None => {
            if needs_sep {
                args.push("--".into());
            }
            args.push(raw_target);
        }
    }
    args
}

/// Execute the external editor directly against inherited stdio while ignoring `SIGINT`/`SIGQUIT`
/// in the parent so `Ctrl+C` inside the child editor never kills the TUI process.
pub fn run_external_editor(
    spec: &EditorSpec,
    path: &Path,
    line: Option<usize>,
) -> io::Result<ExitStatus> {
    let args = build_command_args(spec, path, line);
    let mut command = Command::new(&spec.program);
    command.args(args);
    anulus_core::agent::run_interactive_command_ignoring_sigint(&mut command)
}
