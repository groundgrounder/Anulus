//! Apply a filesystem write policy in the child immediately before exec.

#[cfg(target_os = "linux")]
use anulus_core::agent::{
    open_char_device_nofollow, open_directory_nofollow, open_regular_file_nofollow,
};
#[cfg(target_os = "linux")]
use landlock::{
    ABI, Access, AccessFs, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus,
};
use std::{error::Error, ffi::OsString};
#[cfg(target_os = "linux")]
use std::{
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::Command,
};

#[cfg(target_os = "linux")]
fn normalize_writable_path(path: &Path) -> Result<PathBuf, &'static str> {
    if !path.is_absolute() {
        return Err("invalid writable path for read-only engine launch");
    }
    let mut normalized = PathBuf::new();
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::Normal(part) => {
                has_normal = true;
                normalized.push(part);
            }
            Component::ParentDir | Component::CurDir | Component::Prefix(_) => {
                return Err("invalid writable path for read-only engine launch");
            }
        }
    }
    if !has_normal {
        return Err("invalid writable path for read-only engine launch");
    }
    Ok(normalized)
}

#[cfg(target_os = "linux")]
pub fn exec(args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    let mut args = args.peekable();
    let dir_write = AccessFs::from_write(ABI::V3);
    let file_write = AccessFs::WriteFile | AccessFs::Truncate;
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(dir_write)?
        .create()?;
    while args.peek().is_some_and(|arg| arg != "--") {
        let arg = args.next().expect("peeked writable entry");
        if arg == "--file" {
            let file = args
                .next()
                .filter(|value| value != "--")
                .ok_or("missing writable file for read-only engine launch")?;
            let file = normalize_writable_path(Path::new(&file))?;
            let file_fd = open_regular_file_nofollow(&file)
                .map_err(|_| "invalid writable file for read-only engine launch")?;
            ruleset = ruleset.add_rule(PathBeneath::new(&file_fd, file_write))?;
        } else {
            let directory = normalize_writable_path(Path::new(&arg))?;
            let dir_fd = open_directory_nofollow(&directory)
                .map_err(|_| "invalid writable directory for read-only engine launch")?;
            ruleset = ruleset.add_rule(PathBeneath::new(&dir_fd, dir_write))?;
        }
    }
    if args.next().is_none() {
        return Err("missing engine command for read-only launch".into());
    }
    let program = args
        .next()
        .ok_or("missing engine executable for read-only launch")?;
    // Allow writing and truncating the standard null sink without granting
    // write access to the controlling terminal (/dev/tty).
    let null_fd = open_char_device_nofollow(Path::new("/dev/null"))
        .map_err(|_| "invalid /dev/null device for read-only engine launch")?;
    ruleset = ruleset.add_rule(PathBeneath::new(&null_fd, file_write))?;
    let status = ruleset.restrict_self()?;
    if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
        return Err("the kernel could not enforce the read-only engine launch policy".into());
    }
    // Overlay ABI::V5 BestEffort IoctlDev restriction on Linux >= 6.10 so newly opened
    // devices (such as O_RDONLY /dev/tty) cannot receive terminal ioctls.
    let ioctl_ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(ABI::V5) & AccessFs::IoctlDev)?
        .create()?
        .add_rule(PathBeneath::new(&null_fd, AccessFs::IoctlDev))?;
    let _ = ioctl_ruleset.restrict_self()?;
    Err(Command::new(program).args(args).exec().into())
}

#[cfg(not(target_os = "linux"))]
pub fn exec(_args: impl Iterator<Item = OsString>) -> Result<(), Box<dyn Error>> {
    Err("read-only landlock launcher is only supported on Linux".into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn writable_dir_validation_rejects_root_relative_and_parent_components() {
        assert!(normalize_writable_path(Path::new("/")).is_err());
        assert!(normalize_writable_path(Path::new("///")).is_err());
        assert!(normalize_writable_path(Path::new("relative/dir")).is_err());
        assert!(normalize_writable_path(Path::new("/tmp/../tmp")).is_err());
        assert!(normalize_writable_path(Path::new("/tmp/foo/..")).is_err());
        assert_eq!(
            normalize_writable_path(Path::new("/tmp/reports/")).unwrap(),
            PathBuf::from("/tmp/reports")
        );
    }
}
