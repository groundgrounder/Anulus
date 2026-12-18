//! Apply a filesystem write policy in the child immediately before exec.

#[cfg(target_os = "linux")]
use landlock::{
    ABI, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus,
};
use std::{error::Error, ffi::OsString};
#[cfg(target_os = "linux")]
use std::{os::unix::process::CommandExt, path::Path, process::Command};

#[cfg(target_os = "linux")]
pub fn exec(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let mut args = args.peekable();
    let write = AccessFs::from_write(ABI::V3);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(write)?
        .create()?;
    while args.peek().is_some_and(|arg| arg != "--") {
        let directory = args.next().expect("peeked directory");
        let directory = Path::new(&directory);
        if !directory.is_absolute() || !directory.is_dir() {
            return Err("invalid writable directory for read-only engine launch".into());
        }
        ruleset = ruleset.add_rule(PathBeneath::new(PathFd::new(directory)?, write))?;
    }
    if args.next().is_none() {
        return Err("missing engine command for read-only launch".into());
    }
    let program = args
        .next()
        .ok_or("missing engine executable for read-only launch")?;
    // Pty input/output already use inherited descriptors. A child can also
    // reopen the controlling terminal or use a conventional null sink.
    for path in ["/dev/null", "/dev/tty"] {
        if Path::new(path).exists() {
            ruleset =
                ruleset.add_rule(PathBeneath::new(PathFd::new(path)?, AccessFs::WriteFile))?;
        }
    }
    let status = ruleset.restrict_self()?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err("the kernel could not enforce the read-only engine launch policy".into());
    }
    Err(Command::new(program).args(args).exec().into())
}

#[cfg(not(target_os = "linux"))]
pub fn exec(_args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    Err("read-only landlock launcher is only supported on Linux".into())
}
