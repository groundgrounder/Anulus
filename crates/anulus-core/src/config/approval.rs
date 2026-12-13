use crate::paths::resolve_under;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    Manual,
    Allowlist,
    Denylist,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalDecision {
    Approve,
    RequireManual,
}

#[derive(Clone, Debug, Default)]
pub struct ApprovalPolicy {
    pub mode: ApprovalMode,
    allowlist_patterns: Vec<Regex>,
    denylist_patterns: Vec<Regex>,
}

impl ApprovalPolicy {
    pub fn new(
        mode: ApprovalMode,
        allowlist_patterns: &[impl AsRef<str>],
        denylist_patterns: &[impl AsRef<str>],
    ) -> Result<Self, regex::Error> {
        fn compile(patterns: &[impl AsRef<str>]) -> Result<Vec<Regex>, regex::Error> {
            patterns
                .iter()
                .map(|pattern| Regex::new(pattern.as_ref()))
                .collect()
        }
        Ok(Self {
            mode,
            allowlist_patterns: compile(allowlist_patterns)?,
            denylist_patterns: compile(denylist_patterns)?,
        })
    }

    pub fn allowlist_patterns(&self) -> impl Iterator<Item = &str> {
        self.allowlist_patterns.iter().map(Regex::as_str)
    }

    pub fn denylist_patterns(&self) -> impl Iterator<Item = &str> {
        self.denylist_patterns.iter().map(Regex::as_str)
    }
}

impl Serialize for ApprovalPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            mode: ApprovalMode,
            allowlist_patterns: Vec<&'a str>,
            denylist_patterns: Vec<&'a str>,
        }

        Wire {
            mode: self.mode,
            allowlist_patterns: self.allowlist_patterns().collect(),
            denylist_patterns: self.denylist_patterns().collect(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ApprovalPolicy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct Raw {
            mode: ApprovalMode,
            allowlist_patterns: Vec<String>,
            denylist_patterns: Vec<String>,
        }
        let raw = Raw::deserialize(deserializer)?;
        Self::new(raw.mode, &raw.allowlist_patterns, &raw.denylist_patterns)
            .map_err(serde::de::Error::custom)
    }
}

/// Evaluate the complete command text captured from an active approval prompt.
/// Only recognized simple commands are eligible. The caller checks focus and
/// selects the single-use approval action.
pub fn evaluate_approval_command(
    command: &str,
    workspace_root: &Path,
    policy: &ApprovalPolicy,
) -> ApprovalDecision {
    use ApprovalDecision::{Approve, RequireManual};
    if policy.mode == ApprovalMode::Manual
        || !workspace_root.is_absolute()
        || !workspace_root.is_dir()
        || command
            .chars()
            .any(|character| character.is_control() || r#"$`;&|<>\(){}[]*?!#~"#.contains(character))
    {
        return RequireManual;
    }
    let command = command.trim();
    let Ok(words) = shell_words::split(command) else {
        return RequireManual;
    };
    let Some((program, args)) = words.split_first() else {
        return RequireManual;
    };
    let normalized = words.join(" ");
    if !recognized_command(program, args, workspace_root)
        || policy
            .denylist_patterns
            .iter()
            .any(|pattern| pattern.is_match(command) || pattern.is_match(&normalized))
    {
        return RequireManual;
    }
    match policy.mode {
        ApprovalMode::Denylist => Approve,
        ApprovalMode::Allowlist
            if policy
                .allowlist_patterns
                .iter()
                .any(|pattern| pattern.is_match(command)) =>
        {
            Approve
        }
        _ => RequireManual,
    }
}

/// Commands with arbitrary execution, effectful options, and unmodeled syntax
/// always require review, even when a configured pattern matches.
fn recognized_command(program: &str, args: &[String], root: &Path) -> bool {
    match program {
        "echo" => true,
        "pwd" | "whoami" => args.is_empty(),
        "ls" => paths_with_flags(
            args,
            root,
            &["-l", "-a", "-la", "-al", "-h", "-lah", "-lh", "--all"],
        ),
        "cat" | "wc" | "stat" => nonempty_paths(args, root),
        "head" | "tail" => match args {
            [flag, count, paths @ ..] if flag == "-n" && count.parse::<u32>().is_ok() => {
                nonempty_paths(paths, root)
            }
            paths => nonempty_paths(paths, root),
        },
        "mkdir" => nonempty_paths(args.strip_prefix(&["-p".to_owned()]).unwrap_or(args), root),
        "touch" => nonempty_paths(args, root),
        "cargo" => match args {
            [verb, options @ ..] if matches!(verb.as_str(), "test" | "check" | "clippy") => {
                options.iter().all(|arg| {
                    matches!(
                        arg.as_str(),
                        "--workspace"
                            | "--all-targets"
                            | "--locked"
                            | "--offline"
                            | "--all-features"
                            | "--no-default-features"
                            | "--lib"
                            | "--tests"
                            | "--no-run"
                    )
                })
            }
            [verb, option] => verb == "fmt" && option == "--check",
            [verb, all, check] => verb == "fmt" && all == "--all" && check == "--check",
            _ => false,
        },
        "pytest" => paths_with_flags(args, root, &["-q", "-v", "-vv", "-x", "--collect-only"]),
        "rg" => {
            let allowed = ["-n", "-i", "-F", "-l", "-c", "--no-heading"];
            let rest = args
                .iter()
                .position(|arg| !allowed.contains(&arg.as_str()))
                .map(|start| &args[start..])
                .unwrap_or_default();
            let rest = rest.strip_prefix(&["--".to_owned()]).unwrap_or(rest);
            rest.split_first().is_some_and(|(pattern, paths)| {
                !pattern.starts_with('-')
                    && !pattern.starts_with('/')
                    && !pattern.starts_with("../")
                    && paths.iter().all(|path| safe_path(path, root))
            })
        }
        "git" => match args.split_first() {
            Some((verb, flags)) if verb == "status" => flags.iter().all(|flag| {
                matches!(
                    flag.as_str(),
                    "--short" | "-s" | "--branch" | "-b" | "--porcelain" | "--ignored"
                )
            }),
            Some((verb, flags)) if verb == "branch" => flags == ["--show-current"],
            Some((verb, args)) if matches!(verb.as_str(), "diff" | "log" | "show") => {
                git_read_args(args, root)
            }
            _ => false,
        },
        _ => false,
    }
}

fn git_read_args(args: &[String], root: &Path) -> bool {
    let (options, paths) = match args.iter().position(|arg| arg == "--") {
        Some(index) => (&args[..index], &args[index + 1..]),
        None => (args, &[][..]),
    };
    options.iter().all(|arg| {
        matches!(
            arg.as_str(),
            "--stat"
                | "--shortstat"
                | "--name-only"
                | "--name-status"
                | "--oneline"
                | "--cached"
                | "--staged"
                | "--no-ext-diff"
                | "--no-textconv"
                | "-p"
                | "-s"
        ) || arg
            .strip_prefix('-')
            .is_some_and(|count| count.parse::<u32>().is_ok())
            || (!arg.starts_with('-') && !arg.contains(':') && safe_path(arg, root))
    }) && paths.iter().all(|path| safe_path(path, root))
}

fn nonempty_paths(args: &[String], root: &Path) -> bool {
    let args = args.strip_prefix(&["--".to_owned()]).unwrap_or(args);
    !args.is_empty() && args.iter().all(|arg| safe_path(arg, root))
}

fn safe_path(arg: &str, root: &Path) -> bool {
    !arg.starts_with('-')
        && resolve_under(root, Path::new(arg)).is_ok_and(|path| {
            ![
                "/etc", "/proc", "/sys", "/dev", "/boot", "/root", "/usr", "/run",
            ]
            .iter()
            .any(|restricted| path.starts_with(restricted))
                && path.iter().all(|part| {
                    !matches!(
                        part.to_str(),
                        Some(".ssh" | ".gnupg" | ".git" | ".env" | ".aws" | ".netrc")
                    ) && !part.to_str().is_some_and(|part| part.starts_with(".env."))
                })
        })
}

fn paths_with_flags(args: &[String], root: &Path, flags: &[&str]) -> bool {
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && arg.starts_with('-') {
            if !flags.contains(&arg.as_str()) {
                return false;
            }
        } else if !safe_path(arg, root) {
            return false;
        }
    }
    true
}
