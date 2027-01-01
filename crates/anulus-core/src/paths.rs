use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

/// `O_NOFOLLOW | O_NONBLOCK` flags for `OpenOptionsExt::custom_flags` without needing `unsafe`.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = 0x100 | 0x4;

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "m68k"
    )
))]
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = 0o100000 | 0o4000;

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "riscv64",
        target_arch = "riscv32",
        target_arch = "s390x",
        target_arch = "loongarch64"
    )
))]
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = 0o400000 | 0o4000;

#[cfg(all(target_os = "linux", any(target_arch = "mips", target_arch = "mips64")))]
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = 0o400000 | 0o200;

#[cfg(all(
    target_os = "linux",
    any(target_arch = "sparc", target_arch = "sparc64")
))]
pub(crate) const OPEN_NOFOLLOW_NONBLOCK: i32 = 0o400000 | 0x4000;

#[cfg(unix)]
pub(crate) fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(target_os = "linux")]
    if let Ok(meta) = fs::metadata("/proc/self") {
        return Some(meta.uid());
    }
    tempfile::tempfile()
        .ok()
        .and_then(|file| file.metadata().ok())
        .map(|meta| meta.uid())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Convert `path` to an absolute path and fold `.` / `..` components lexically
/// without dereferencing symbolic links.
pub fn normalize_lexical_absolute(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut normalized = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(name) => normalized.push(name),
        }
    }
    Ok(normalized)
}

/// Resolve existing ancestors and keep a missing suffix, without normalizing away traversal.
pub(crate) fn resolve_absolute(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(invalid("expected an absolute path"));
    }
    walk(path, PathBuf::new(), None)
}

/// Resolve a relative or absolute descendant of a trusted root, including existing symlinks.
pub(crate) fn resolve_under(root: &Path, path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(invalid("empty path"));
    }
    let root = resolve_absolute(root)?;
    let relative = if path.is_absolute() {
        path.strip_prefix(&root)
            .map_err(|_| invalid("absolute path is outside the configured root"))?
    } else {
        path
    };
    walk(relative, root.clone(), Some(&root))
}

/// Task artifacts must stay in their configured subdirectory and name a file directly.
pub(crate) fn resolve_artifact(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let absolute = root.join(path);
    let parent = absolute
        .parent()
        .filter(|parent| *parent != root && absolute.file_name().is_some())
        .ok_or_else(|| invalid("task artifact needs a workspace subdirectory"))?;
    let resolved_parent = resolve_under(root, parent)?;
    if resolved_parent != parent {
        return Err(invalid(
            "task artifact directory must resolve to its configured location",
        ));
    }
    match fs::symlink_metadata(&absolute) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(invalid("task artifact must not be a symbolic link"));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(invalid("task artifact must be a regular file"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let resolved = resolve_under(root, &absolute)?;
    if resolved.parent() != Some(resolved_parent.as_path()) {
        return Err(invalid("task artifact escapes its configured directory"));
    }
    Ok(resolved)
}

/// Checks whether `candidate_dir` equals `configured_dir` or has a relative
/// subproject prefix of `1..=max_prefix_depth` non-hidden normal components
/// immediately before `configured_dir`.
pub(crate) fn match_subproject_dir(
    root: &Path,
    candidate_dir: &Path,
    configured_dir: &Path,
    max_prefix_depth: usize,
) -> Result<Option<PathBuf>, ()> {
    let rel_candidate = candidate_dir.strip_prefix(root).map_err(|_| ())?;
    let rel_configured = configured_dir.strip_prefix(root).map_err(|_| ())?;
    if rel_candidate == rel_configured {
        return Ok(None);
    }
    let cand_parts: Vec<_> = rel_candidate.components().collect();
    let conf_parts: Vec<_> = rel_configured.components().collect();
    if conf_parts.is_empty() || cand_parts.len() <= conf_parts.len() {
        return Err(());
    }
    let split = cand_parts.len() - conf_parts.len();
    if cand_parts[split..] != conf_parts[..] {
        return Err(());
    }
    let prefix_parts = &cand_parts[..split];
    if prefix_parts.is_empty() || prefix_parts.len() > max_prefix_depth {
        return Err(());
    }
    let mut prefix = PathBuf::new();
    for part in prefix_parts {
        let Component::Normal(name) = part else {
            return Err(());
        };
        let text = name.to_str().ok_or(())?;
        if text.is_empty() || text.starts_with('.') {
            return Err(());
        }
        prefix.push(name);
    }
    Ok(Some(prefix))
}

fn walk(path: &Path, mut current: PathBuf, root: Option<&Path>) -> io::Result<PathBuf> {
    for part in path.components() {
        match part {
            Component::ParentDir => return Err(invalid("parent path components are forbidden")),
            Component::CurDir => continue,
            Component::RootDir | Component::Prefix(_) => current.push(part),
            Component::Normal(_) => {
                current.push(part);
                match fs::symlink_metadata(&current) {
                    Ok(_) => current = current.canonicalize()?,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                if root.is_some_and(|root| !current.starts_with(root)) {
                    return Err(invalid("symlink escapes the configured root"));
                }
            }
        }
    }
    Ok(current)
}

pub(crate) fn expand_home(value: &str, home: &Path) -> io::Result<PathBuf> {
    if value.trim().is_empty() || value.contains('\0') {
        return Err(invalid("empty or invalid path"));
    }
    if value == "~" {
        return Ok(home.to_owned());
    }
    if let Some(suffix) = value.strip_prefix("~/") {
        if Path::new(suffix).is_absolute() {
            return Err(invalid("invalid home-relative path"));
        }
        return Ok(home.join(suffix));
    }
    if value.starts_with('~') {
        return Err(invalid("only the configured home can be expanded"));
    }
    Ok(PathBuf::from(value))
}

pub(crate) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(crate) fn workspace_id(value: &str) -> bool {
    value.split('/').all(identifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn bounded_resolution_handles_internal_links_but_rejects_escapes_and_dangling_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let real = root.join("real");
        fs::create_dir_all(&real).unwrap();
        symlink(&real, root.join("internal")).unwrap();
        symlink(temp.path(), root.join("external")).unwrap();
        symlink(root.join("missing"), root.join("dangling")).unwrap();

        assert_eq!(
            resolve_under(&root, Path::new("internal/future/file")).unwrap(),
            real.canonicalize().unwrap().join("future/file")
        );
        for path in [
            Path::new("real/../real"),
            Path::new("external/workspace/real"),
            Path::new("dangling/file"),
            temp.path(),
        ] {
            assert!(resolve_under(&root, path).is_err(), "{}", path.display());
        }
    }
}
