//! Safe external editor resolution and direct argv execution (never invokes `sh -c`).

use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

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

/// Resolve editor command using strict precedence: config `external_editor` -> `$VISUAL` -> `$EDITOR`.
pub fn resolve_editor(configured: Option<&[String]>) -> Option<EditorSpec> {
    let visual = env::var("VISUAL").ok();
    let editor = env::var("EDITOR").ok();
    resolve_editor_from(configured, visual.as_deref(), editor.as_deref())
}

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

/// Build direct argv list placing `+line` or file:line positioning for recognized editors.
pub fn build_command_args(spec: &EditorSpec, path: &Path, line: Option<usize>) -> Vec<String> {
    let mut args = spec.args.clone();
    let target = path.to_string_lossy().into_owned();
    let bin_name = Path::new(&spec.program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match line.filter(|l| *l > 0) {
        Some(line_no) => {
            if matches!(
                bin_name.as_str(),
                "vi" | "vim" | "nvim" | "nano" | "emacs" | "emacsclient" | "less" | "kak"
            ) {
                args.push(format!("+{line_no}"));
                args.push(target);
            } else if matches!(bin_name.as_str(), "code" | "codium" | "cursor" | "zed") {
                args.push("-g".into());
                args.push(format!("{target}:{line_no}"));
            } else if matches!(bin_name.as_str(), "hx" | "helix") {
                args.push(format!("{target}:{line_no}"));
            } else {
                args.push(target);
            }
        }
        None => args.push(target),
    }
    args
}

/// Execute the external editor directly against inherited stdio.
pub fn run_external_editor(
    spec: &EditorSpec,
    path: &Path,
    line: Option<usize>,
) -> io::Result<ExitStatus> {
    let args = build_command_args(spec, path, line);
    Command::new(&spec.program).args(args).status()
}
