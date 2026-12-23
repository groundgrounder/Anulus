//! Git worktree inspection, clean-tree enforcement, and isolated handoff worktrees.

use super::{HostError, Result};
use crate::{ErrorCode, GuardrailError, bus::random_hex};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WorktreeCreation {
    pub repo_root: PathBuf,
    pub worktree_dir: PathBuf,
    pub branch: String,
    pub execution_cwd: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum WorktreePlan {
    /// Handoff targeting an already-linked worktree of the registered level3 repository.
    ReuseLinked { branch: Option<String> },
    /// Handoff targeting the main registered level3 repository: create a sibling worktree on start.
    CreateIsolated { repo_root: PathBuf, subdir: PathBuf },
    /// Handoff targeting a pure non-Git level3 directory guarded by directory write locks.
    DirectNonGit,
}

pub(super) struct GitReadOnlySnapshot {
    repo_root: PathBuf,
    head: Option<String>,
    entries: BTreeMap<PathBuf, GitStatusEntry>,
}

#[derive(Eq, PartialEq)]
enum GitWorktreeFile {
    Blob { id: String, executable: bool },
    Symlink(PathBuf),
}

#[derive(Eq, PartialEq)]
struct GitStatusEntry {
    code: [u8; 2],
    original: Option<PathBuf>,
    index: Vec<Vec<u8>>,
    worktree: Option<GitWorktreeFile>,
}

fn dirty(message: impl Into<String>) -> HostError {
    GuardrailError::new(ErrorCode::ErrDirtyWorktree, message).into()
}

fn run_git(path_env: Option<&OsStr>, cwd: &Path, args: &[&str]) -> Result<std::process::Output> {
    git_command(path_env, cwd)
        .args(args)
        .output()
        .map_err(|error| HostError::operation(format!("failed to invoke git: {error}")))
}

fn git_command(path_env: Option<&OsStr>, cwd: &Path) -> Command {
    let mut command = Command::new("git");
    if let Some(path) = path_env {
        command.env("PATH", path);
    }
    command
        .arg("-C")
        .arg(cwd)
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn git_stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().to_owned()
}

/// Returns `Ok(Some(toplevel))` if `cwd` is inside a Git working tree, or `Ok(None)` otherwise.
pub(super) fn worktree_toplevel(path_env: Option<&OsStr>, cwd: &Path) -> Result<Option<PathBuf>> {
    let inside = run_git(path_env, cwd, &["rev-parse", "--is-inside-work-tree"])?;
    if !inside.status.success() || git_stdout(&inside) != "true" {
        return Ok(None);
    }
    git_toplevel(path_env, cwd).map(Some)
}

fn git_toplevel(path_env: Option<&OsStr>, cwd: &Path) -> Result<PathBuf> {
    let top = run_git(path_env, cwd, &["rev-parse", "--show-toplevel"])?;
    if !top.status.success() {
        return Err(HostError::operation(format!(
            "git rev-parse --show-toplevel failed: {}",
            git_stderr(&top)
        )));
    }
    let path = path_from_bytes(top.stdout.strip_suffix(b"\n").unwrap_or(&top.stdout));
    let canonical = path.canonicalize().unwrap_or(path);
    Ok(canonical)
}

pub(super) fn capture_read_only_snapshot(
    path_env: Option<&OsStr>,
    cwd: &Path,
    report: &Path,
    evidence: &Path,
) -> Result<Option<GitReadOnlySnapshot>> {
    let inside = run_git(path_env, cwd, &["rev-parse", "--is-inside-work-tree"])?;
    if !inside.status.success() && !git_stderr(&inside).contains("not a git repository") {
        return Err(dirty(format!(
            "cannot inspect Git worktree: {}",
            git_stderr(&inside)
        )));
    }
    if !inside.status.success() || git_stdout(&inside) != "true" {
        return Ok(None);
    }
    let repo_root = git_toplevel(path_env, cwd)?;
    let output = run_git(
        path_env,
        &repo_root,
        &["rev-parse", "--verify", "--quiet", "HEAD"],
    )?;
    let head = if output.status.success() {
        Some(git_stdout(&output))
    } else if output.status.code() == Some(1) && output.stderr.is_empty() {
        None // A Git worktree may start on an unborn branch.
    } else {
        return Err(dirty(format!(
            "cannot read Git HEAD: {}",
            git_stderr(&output)
        )));
    };
    let entries = read_only_status(path_env, &repo_root, report, evidence)?;
    Ok(Some(GitReadOnlySnapshot {
        repo_root,
        head,
        entries,
    }))
}

pub(super) fn verify_read_only_snapshot(
    path_env: Option<&OsStr>,
    before: &GitReadOnlySnapshot,
    report: &Path,
    evidence: &Path,
) -> Result<()> {
    let after = capture_read_only_snapshot(path_env, &before.repo_root, report, evidence)
        .map_err(|error| dirty(format!("cannot verify read-only Git snapshot: {error}")))?
        .ok_or_else(|| dirty("read-only Git worktree is missing"))?;
    if before.repo_root != after.repo_root {
        return Err(dirty("read-only Git worktree root changed"));
    }
    let mut changes = Vec::new();
    if before.head != after.head {
        changes.push(format!(
            "HEAD changed from {} to {}",
            before.head.as_deref().unwrap_or("(unborn)"),
            after.head.as_deref().unwrap_or("(unborn)")
        ));
    }
    for path in before.entries.keys().chain(
        after
            .entries
            .keys()
            .filter(|path| !before.entries.contains_key(*path)),
    ) {
        if before.entries.get(path) != after.entries.get(path) {
            changes.push(format!("changed path {:?}", path));
            if changes.len() == 16 {
                changes.push("additional paths may have changed".into());
                break;
            }
        }
    }
    if !changes.is_empty() {
        return Err(dirty(format!(
            "read-only Git worktree changed: {}",
            changes.join(", ")
        )));
    }
    Ok(())
}

fn read_only_status(
    path_env: Option<&OsStr>,
    root: &Path,
    report: &Path,
    evidence: &Path,
) -> Result<BTreeMap<PathBuf, GitStatusEntry>> {
    let status = |untracked| {
        run_git(
            path_env,
            root,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--ignore-submodules=none",
                untracked,
            ],
        )
        .and_then(checked_stdout)
    };
    let mut output = status("--untracked-files=normal")?;
    // Git can group an untracked directory with both the report and unrelated files.
    if output
        .split(|byte| *byte == 0)
        .any(|row| row.starts_with(b"?? ") && row.ends_with(b"/"))
    {
        output = status("--untracked-files=all")?;
    }
    let mut rows = output
        .split(|byte| *byte == 0)
        .filter(|row| !row.is_empty());
    let excluded = |path: &Path| {
        let full = root.join(path);
        full == report || full.starts_with(evidence)
    };
    let mut entries = BTreeMap::new();
    while let Some(row) = rows.next() {
        let [x, y, b' ', path @ ..] = row else {
            return Err(dirty("invalid Git porcelain status entry"));
        };
        let path = path_from_bytes(path);
        let original = if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            Some(path_from_bytes(
                rows.next()
                    .ok_or_else(|| dirty("missing Git rename source"))?,
            ))
        } else {
            None
        };
        if excluded(&path) && original.as_deref().is_none_or(excluded) {
            continue;
        }
        let entry = GitStatusEntry {
            code: [*x, *y],
            original,
            index: Vec::new(),
            worktree: worktree_file(path_env, root, &path)?,
        };
        entries.insert(path, entry);
    }
    if entries
        .values()
        .any(|entry| !matches!(entry.code[0], b' ' | b'?'))
    {
        let index = checked_stdout(run_git(path_env, root, &["ls-files", "--stage", "-z"])?)?;
        for row in index.split(|byte| *byte == 0) {
            let mut fields = row.splitn(2, |byte| *byte == b'\t');
            if let (Some(info), Some(path)) = (fields.next(), fields.next())
                && let Some(entry) = entries.get_mut(Path::new(OsStr::from_bytes(path)))
            {
                entry.index.push(info.to_vec());
            }
        }
    }
    Ok(entries)
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

fn checked_stdout(output: std::process::Output) -> Result<Vec<u8>> {
    if !output.status.success() {
        return Err(dirty(format!(
            "cannot read Git worktree state: {}",
            git_stderr(&output)
        )));
    }
    Ok(output.stdout)
}

fn worktree_file(
    path_env: Option<&OsStr>,
    root: &Path,
    path: &Path,
) -> Result<Option<GitWorktreeFile>> {
    let full = root.join(path);
    let metadata = match fs::symlink_metadata(&full) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(dirty(format!("cannot inspect {path:?}: {error}"))),
    };
    if metadata.is_symlink() {
        return fs::read_link(full)
            .map(|target| Some(GitWorktreeFile::Symlink(target)))
            .map_err(|error| dirty(format!("cannot inspect {path:?}: {error}")));
    }
    if !metadata.is_file() {
        return Ok(None);
    }
    // A file that was already dirty can change while retaining the same XY status.
    let output = git_command(path_env, root)
        .args(["hash-object", "--no-filters", "--"])
        .arg(path)
        .output()
        .map_err(|error| dirty(format!("cannot check {path:?}: {error}")))?;
    let id = checked_stdout(output)?;
    Ok(Some(GitWorktreeFile::Blob {
        id: String::from_utf8_lossy(&id).trim().into(),
        executable: metadata.permissions().mode() & 0o100 != 0,
    }))
}

pub(super) fn common_worktree_root(path_env: Option<&OsStr>, cwd: &Path) -> Option<PathBuf> {
    let output = run_git(
        path_env,
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let directory = PathBuf::from(git_stdout(&output));
    (directory.file_name()? == ".git")
        .then(|| directory.parent().map(Path::to_path_buf))
        .flatten()
}

/// Checks whether a Git working tree has uncommitted tracked edits, staged edits, or unignored files.
pub(super) fn ensure_clean_git_tree(path_env: Option<&OsStr>, cwd: &Path) -> Result<()> {
    let status = run_git(
        path_env,
        cwd,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
    )?;
    if !status.status.success() {
        return Err(dirty(format!(
            "cannot verify git working tree cleanliness at {}: {}",
            cwd.display(),
            git_stderr(&status)
        )));
    }
    if !status.stdout.is_empty() {
        return Err(dirty(format!(
            "git working tree at {} has uncommitted or untracked changes",
            cwd.display()
        )));
    }
    Ok(())
}

/// For any write dispatch: if `cwd` lies inside a Git working tree, reject dirty trees.
pub(super) fn ensure_clean_if_git(path_env: Option<&OsStr>, cwd: &Path) -> Result<Option<String>> {
    if worktree_toplevel(path_env, cwd)?.is_none() {
        return Ok(None);
    }
    ensure_clean_git_tree(path_env, cwd)?;
    current_branch(path_env, cwd)
}

pub(super) fn current_branch(path_env: Option<&OsStr>, cwd: &Path) -> Result<Option<String>> {
    let output = run_git(
        path_env,
        cwd,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )?;
    if output.status.success() {
        let name = git_stdout(&output);
        Ok((!name.is_empty()).then_some(name))
    } else {
        Ok(None)
    }
}

pub(super) fn has_valid_head(path_env: Option<&OsStr>, cwd: &Path) -> Result<bool> {
    let output = run_git(path_env, cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    Ok(output.status.success())
}

/// Validate and plan worktree isolation for an `L2_HANDOFF` write dispatch.
pub(super) fn plan_handoff_write(
    path_env: Option<&OsStr>,
    cwd: &Path,
    project_root: &Path,
) -> Result<WorktreePlan> {
    let cwd_canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let project_canonical = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    if linked_worktree(&cwd_canonical, &project_canonical) {
        if worktree_toplevel(path_env, &cwd_canonical)?.is_none() {
            return Err(dirty(format!(
                "linked worktree at {} is not a valid git working tree",
                cwd_canonical.display()
            )));
        }
        ensure_clean_git_tree(path_env, &cwd_canonical)?;
        let branch = current_branch(path_env, &cwd_canonical)?;
        return Ok(WorktreePlan::ReuseLinked { branch });
    }

    let Some(toplevel) = worktree_toplevel(path_env, &cwd_canonical)? else {
        if !cwd_canonical.starts_with(&project_canonical)
            || has_git_marker_between(&cwd_canonical, &project_canonical)
        {
            return Err(dirty(format!(
                "L2_HANDOFF write dispatch target {} is outside the level3 workspace or has an invalid .git marker",
                cwd_canonical.display()
            )));
        }
        return Ok(WorktreePlan::DirectNonGit);
    };
    if !toplevel.starts_with(&project_canonical) {
        return Err(dirty(format!(
            "registered level3 workspace {} is not a standalone git repository root",
            project_canonical.display()
        )));
    }
    if fs::symlink_metadata(project_canonical.join(".git")).is_err()
        && let Some(common_root) = common_worktree_root(path_env, &toplevel)
    {
        let common_canonical = common_root.canonicalize().unwrap_or(common_root);
        if !common_canonical.starts_with(&project_canonical) {
            return Err(dirty(format!(
                "registered level3 workspace {} is not a standalone git repository root",
                project_canonical.display()
            )));
        }
    }
    ensure_clean_git_tree(path_env, &toplevel)?;
    if !has_valid_head(path_env, &toplevel)? {
        return Err(dirty(format!(
            "git repository at {} has no valid HEAD commit for worktree isolation",
            toplevel.display()
        )));
    }
    let subdir = cwd_canonical
        .strip_prefix(&toplevel)
        .map(Path::to_path_buf)
        .map_err(|_| {
            HostError::invalid("execution directory must stay within the level3 repository")
        })?;
    Ok(WorktreePlan::CreateIsolated {
        repo_root: toplevel,
        subdir,
    })
}

fn has_git_marker_between(cwd: &Path, project_root: &Path) -> bool {
    let mut current = cwd;
    loop {
        match fs::symlink_metadata(current.join(".git")) {
            Ok(_) => return true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return true,
        }
        if current == project_root {
            return false;
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => return false,
        }
    }
}

/// Create a sibling linked worktree (`<repo>-handoff-<slug>`) and branch (`handoff/<slug>`).
pub(super) fn create_isolated_worktree(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    subdir: &Path,
    task_id: &str,
) -> Result<WorktreeCreation> {
    ensure_clean_git_tree(path_env, repo_root)?;
    if !has_valid_head(path_env, repo_root)? {
        return Err(dirty(format!(
            "git repository at {} has no valid HEAD commit for worktree isolation",
            repo_root.display()
        )));
    }
    let parent = repo_root.parent().ok_or_else(|| {
        HostError::operation("repository root needs a parent directory for sibling worktree")
    })?;
    let repo_name = repo_root
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| HostError::operation("repository directory name must be valid UTF-8"))?;

    let prefix = sanitize_slug(task_id);
    for _ in 0..8 {
        let suffix = random_hex::<4>().map_err(HostError::operation)?;
        let slug = format!("{prefix}-{suffix}");
        let worktree_dir = parent.join(format!("{repo_name}-handoff-{slug}"));
        if worktree_dir.exists() {
            continue;
        }
        let branch = format!("handoff/{slug}");
        let check_ref = run_git(
            path_env,
            repo_root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )?;
        if check_ref.status.success() {
            continue;
        }
        let worktree_arg = worktree_dir
            .to_str()
            .ok_or_else(|| HostError::operation("worktree path is not valid UTF-8"))?;
        let add = run_git(
            path_env,
            repo_root,
            &["worktree", "add", "-b", &branch, worktree_arg, "HEAD"],
        )?;
        if !add.status.success() {
            return Err(HostError::operation(format!(
                "git worktree add failed: {}",
                git_stderr(&add)
            )));
        }
        let mapped = if subdir.as_os_str().is_empty() {
            worktree_dir.clone()
        } else {
            worktree_dir.join(subdir)
        };
        let execution_cwd = match mapped.canonicalize() {
            Ok(path) if path.is_dir() && path.starts_with(&worktree_dir) => path,
            _ => {
                let rollback = WorktreeCreation {
                    repo_root: repo_root.to_path_buf(),
                    worktree_dir,
                    branch,
                    execution_cwd: mapped,
                };
                rollback_isolated_worktree(path_env, &rollback);
                return Err(HostError::invalid(
                    "requested subdirectory does not exist in HEAD for isolated worktree",
                ));
            }
        };
        return Ok(WorktreeCreation {
            repo_root: repo_root.to_path_buf(),
            worktree_dir,
            branch,
            execution_cwd,
        });
    }
    Err(HostError::operation(
        "failed to allocate a unique handoff worktree name",
    ))
}

/// Roll back a freshly created empty worktree when job startup fails before engine launch.
pub(super) fn rollback_isolated_worktree(path_env: Option<&OsStr>, created: &WorktreeCreation) {
    if let Some(dir) = created.worktree_dir.to_str() {
        let _ = run_git(
            path_env,
            &created.repo_root,
            &["worktree", "remove", "--force", dir],
        );
    }
    let _ = run_git(
        path_env,
        &created.repo_root,
        &["branch", "-D", &created.branch],
    );
    let _ = run_git(path_env, &created.repo_root, &["worktree", "prune"]);
    if created.worktree_dir.exists() {
        let _ = fs::remove_dir_all(&created.worktree_dir);
    }
}

pub(super) fn linked_worktree(cwd: &Path, project: &Path) -> bool {
    let project_canonical = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let marker = project_canonical.join(".git");
    if fs::symlink_metadata(&marker).is_ok() {
        let common = if marker.is_dir() {
            marker
        } else {
            let Ok(pointer) = fs::read_to_string(&marker) else {
                return false;
            };
            let Some(gitdir) = pointer.trim().strip_prefix("gitdir: ") else {
                return false;
            };
            let admin = project_canonical.join(gitdir);
            let Ok(common) = fs::read_to_string(admin.join("commondir")) else {
                return false;
            };
            admin.join(common.trim())
        };
        let Ok(git) = common.join("worktrees").canonicalize() else {
            return false;
        };
        return cwd
            .ancestors()
            .any(|root| is_linked_checkout_of(root, &git));
    }

    // Container-type level3 directory: accept a linked worktree belonging to a
    // standalone repository rooted strictly beneath `project`.
    let cwd_canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let Some(root) = cwd_canonical
        .ancestors()
        .find(|ancestor| fs::symlink_metadata(ancestor.join(".git")).is_ok())
    else {
        return false;
    };
    let root_marker = root.join(".git");
    let Ok(meta) = fs::symlink_metadata(&root_marker) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(pointer) = fs::read_to_string(&root_marker) else {
        return false;
    };
    let Some(gitdir) = pointer.trim().strip_prefix("gitdir: ") else {
        return false;
    };
    let Ok(admin) = root.join(gitdir).canonicalize() else {
        return false;
    };
    let Ok(common_rel) = fs::read_to_string(admin.join("commondir")) else {
        return false;
    };
    let Ok(common_dir) = admin.join(common_rel.trim()).canonicalize() else {
        return false;
    };
    if common_dir.file_name() != Some(OsStr::new(".git")) {
        return false;
    }
    let Some(common_root) = common_dir.parent() else {
        return false;
    };
    let common_root_canonical = common_root
        .canonicalize()
        .unwrap_or_else(|_| common_root.to_path_buf());
    if !common_root_canonical.starts_with(&project_canonical)
        || common_root_canonical == project_canonical
    {
        return false;
    }
    let root_canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if root_canonical == common_root_canonical {
        return false;
    }
    let Ok(worktrees) = common_dir.join("worktrees").canonicalize() else {
        return false;
    };
    is_linked_checkout_of(root, &worktrees)
}

fn is_linked_checkout_of(root: &Path, worktrees_dir: &Path) -> bool {
    let marker = root.join(".git");
    let Ok(pointer) = fs::read_to_string(&marker) else {
        return false;
    };
    let Some(path) = pointer.trim().strip_prefix("gitdir: ") else {
        return false;
    };
    let Ok(admin) = root.join(path).canonicalize() else {
        return false;
    };
    if admin.parent() != Some(worktrees_dir) {
        return false;
    }
    fs::read_to_string(admin.join("gitdir")).is_ok_and(|backlink| {
        let backlink = Path::new(backlink.trim());
        backlink == marker
            || admin
                .join(backlink)
                .canonicalize()
                .is_ok_and(|path| marker.canonicalize().is_ok_and(|expected| path == expected))
    })
}

fn sanitize_slug(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 24 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "task".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_snapshot_checks_dirty_contents_and_both_rename_paths() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let report = root.join("reports/task.md");
        let evidence = root.join("reports/evidence");
        assert!(
            capture_read_only_snapshot(None, &root, &report, &evidence)
                .unwrap()
                .is_none()
        );
        let git = |args: &[&str]| checked_stdout(run_git(None, &root, args).unwrap()).unwrap();
        git(&["init"]);
        fs::write(root.join("source file\nname"), "file to move").unwrap();
        fs::write(root.join("dirty"), "original").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Base",
        ]);
        fs::write(root.join("dirty"), "first dirty content").unwrap();
        let before = capture_read_only_snapshot(None, &root, &report, &evidence)
            .unwrap()
            .unwrap();
        let verify = || verify_read_only_snapshot(None, &before, &report, &evidence);

        fs::create_dir_all(&evidence).unwrap();
        fs::write(&report, "report").unwrap();
        fs::write(evidence.join("log"), "evidence").unwrap();
        verify().unwrap();
        fs::write(root.join("reports/extra.md"), "outside report reservation").unwrap();
        assert!(verify().unwrap_err().to_string().contains("extra.md"));
        fs::remove_file(root.join("reports/extra.md")).unwrap();

        fs::write(root.join("dirty"), "different dirty content").unwrap();
        assert!(verify().unwrap_err().to_string().contains("dirty"));
        fs::write(root.join("dirty"), "first dirty content").unwrap();
        verify().unwrap();

        git(&["mv", "source file\nname", "reports/evidence/moved"]);
        assert!(verify().unwrap_err().to_string().contains("moved"));
    }

    #[test]
    fn linked_checkout_uses_common_directory_and_relative_reverse_link() {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let worktrees = main.join(".git/worktrees");
        for path in [
            worktrees.join("one"),
            worktrees.join("two"),
            first.clone(),
            second.clone(),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        for (checkout, admin) in [(&first, "one"), (&second, "two")] {
            fs::write(
                checkout.join(".git"),
                format!("gitdir: ../main/.git/worktrees/{admin}"),
            )
            .unwrap();
            fs::write(worktrees.join(admin).join("commondir"), "../..\n").unwrap();
            let name = checkout.file_name().unwrap().to_str().unwrap();
            fs::write(
                worktrees.join(admin).join("gitdir"),
                format!("../../../../{name}/.git\n"),
            )
            .unwrap();
        }
        assert!(linked_worktree(&second, &first));
        assert!(linked_worktree(&second, &main));
        fs::write(worktrees.join("two/gitdir"), "../../../../first/.git\n").unwrap();
        assert!(!linked_worktree(&second, &first));
    }
}
