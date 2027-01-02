//! Git worktree inspection, clean-tree enforcement, and isolated handoff worktrees.

use super::{HostError, Result};
use crate::{ErrorCode, GuardrailError, bus::random_hex};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Component, Path, PathBuf},
    process::Command,
};

const MAX_NESTED_GIT_SCAN_DEPTH: usize = 8;
const MAX_NESTED_GIT_SCAN_DIRS: usize = 4096;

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

impl GitReadOnlySnapshot {
    pub(super) fn head_commit(&self) -> Option<&str> {
        self.head.as_deref()
    }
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

pub(super) fn path_has_git_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::Normal(name) if name == OsStr::new(".git")))
}

/// Returns `Ok(Some(toplevel))` if `cwd` is inside a Git working tree, or `Ok(None)` if it is
/// genuinely outside any Git repository. Rejects `.git`/bare metadata directories and fails closed
/// on unexpected Git errors.
pub(super) fn worktree_toplevel(path_env: Option<&OsStr>, cwd: &Path) -> Result<Option<PathBuf>> {
    if path_has_git_component(cwd) {
        return Err(dirty(format!(
            "execution directory {} must not be inside a .git directory",
            cwd.display()
        )));
    }
    let probe = run_git(
        path_env,
        cwd,
        &["rev-parse", "--is-inside-git-dir", "--is-inside-work-tree"],
    )?;
    if !probe.status.success() {
        let stderr = git_stderr(&probe);
        if stderr.contains("not a git repository") {
            return Ok(None);
        }
        return Err(dirty(format!(
            "cannot inspect Git worktree at {}: {stderr}",
            cwd.display()
        )));
    }
    let stdout = String::from_utf8_lossy(&probe.stdout);
    let mut lines = stdout.lines().map(str::trim);
    let inside_git_dir = lines.next();
    let inside_work_tree = lines.next();
    if inside_git_dir == Some("true") {
        return Err(dirty(format!(
            "execution directory {} must not be inside a Git metadata directory",
            cwd.display()
        )));
    }
    if inside_work_tree != Some("true") {
        return Ok(None);
    }
    git_toplevel(path_env, cwd).map(Some)
}

fn git_toplevel(path_env: Option<&OsStr>, cwd: &Path) -> Result<PathBuf> {
    let top = run_git(path_env, cwd, &["rev-parse", "--show-toplevel"])?;
    if !top.status.success() {
        return Err(dirty(format!(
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
    let Some(repo_root) = worktree_toplevel(path_env, cwd)? else {
        return Ok(None);
    };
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
    let mut batch_files: Vec<(PathBuf, bool)> = Vec::new();
    let mut single_files: Vec<(PathBuf, bool)> = Vec::new();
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
        let worktree = inspect_worktree_entry(root, &path, &mut batch_files, &mut single_files)?;
        entries.insert(
            path,
            GitStatusEntry {
                code: [*x, *y],
                original,
                index: Vec::new(),
                worktree,
            },
        );
    }
    hash_worktree_files(path_env, root, &batch_files, &single_files, &mut entries)?;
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

fn inspect_worktree_entry(
    root: &Path,
    path: &Path,
    batch: &mut Vec<(PathBuf, bool)>,
    single: &mut Vec<(PathBuf, bool)>,
) -> Result<Option<GitWorktreeFile>> {
    let full = root.join(path);
    let meta = match fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(dirty(format!("cannot inspect {path:?}: {err}"))),
    };
    if meta.is_symlink() {
        return fs::read_link(full)
            .map(|target| Some(GitWorktreeFile::Symlink(target)))
            .map_err(|err| dirty(format!("cannot inspect {path:?}: {err}")));
    }
    if meta.is_file() {
        let exec = meta.permissions().mode() & 0o100 != 0;
        let special = path
            .as_os_str()
            .as_bytes()
            .iter()
            .any(|b| matches!(*b, b'\n' | b'\r' | b'\\' | b'"'));
        (if special { single } else { batch }).push((path.to_path_buf(), exec));
    }
    Ok(None)
}

fn hash_worktree_files(
    path_env: Option<&OsStr>,
    root: &Path,
    batch: &[(PathBuf, bool)],
    single: &[(PathBuf, bool)],
    entries: &mut BTreeMap<PathBuf, GitStatusEntry>,
) -> Result<()> {
    let mut set_blob = |path: &Path, executable: bool, id: String| {
        if let Some(entry) = entries.get_mut(path) {
            entry.worktree = Some(GitWorktreeFile::Blob { id, executable });
        }
    };
    if !batch.is_empty() {
        let mut child = git_command(path_env, root)
            .args(["hash-object", "--no-filters", "--stdin-paths"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| dirty(format!("cannot hash worktree files: {e}")))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let (output, written) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || -> std::io::Result<()> {
                use std::io::Write;
                for (path, _) in batch {
                    stdin.write_all(path.as_os_str().as_bytes())?;
                    stdin.write_all(b"\n")?;
                }
                Ok(())
            });
            (child.wait_with_output(), writer.join())
        });
        let stdout =
            checked_stdout(output.map_err(|e| dirty(format!("cannot hash worktree files: {e}")))?)?;
        written
            .map_err(|_| dirty("hash-object writer panicked"))?
            .map_err(|e| dirty(format!("cannot hash worktree files: {e}")))?;
        let ids: Vec<&str> = std::str::from_utf8(&stdout)
            .map_err(|_| dirty("invalid UTF-8 from git hash-object"))?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if ids.len() != batch.len() {
            return Err(dirty("git hash-object returned unexpected entry count"));
        }
        for ((path, exec), id) in batch.iter().zip(ids) {
            set_blob(path, *exec, id.into());
        }
    }
    for (path, exec) in single {
        let out = git_command(path_env, root)
            .args(["hash-object", "--no-filters", "--"])
            .arg(path)
            .output()
            .map_err(|e| dirty(format!("cannot check {path:?}: {e}")))?;
        let id = checked_stdout(out)?;
        set_blob(path, *exec, String::from_utf8_lossy(&id).trim().into());
    }
    Ok(())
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
    let raw = path_from_bytes(output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout));
    let directory = raw.canonicalize().unwrap_or(raw);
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

/// Inspect a Git working tree for any staged, tracked, untracked, or submodule modifications and
/// return up to 32 porcelain status lines describing uncommitted changes.
pub(crate) fn uncommitted_status_entries(
    path_env: Option<&OsStr>,
    cwd: &Path,
) -> Result<Vec<String>> {
    let status = run_git(
        path_env,
        cwd,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    if !status.status.success() {
        return Err(dirty(format!(
            "cannot verify git working tree cleanliness at {}: {}",
            cwd.display(),
            git_stderr(&status)
        )));
    }
    let entries = String::from_utf8_lossy(&status.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(32)
        .map(str::to_owned)
        .collect();
    Ok(entries)
}

/// For any write dispatch: if `cwd` lies inside a Git working tree, reject dirty trees and return
/// `(Some(toplevel), current_branch)`; if `cwd` is a non-Git container directory holding nested Git
/// repositories, reject direct writes.
pub(super) fn ensure_clean_write_target(
    path_env: Option<&OsStr>,
    cwd: &Path,
) -> Result<(Option<PathBuf>, Option<String>)> {
    let Some(toplevel) = worktree_toplevel(path_env, cwd)? else {
        if has_nested_git_marker(cwd)? {
            return Err(dirty(format!(
                "non-Git directory {} contains nested Git repositories; target a specific repository instead",
                cwd.display()
            )));
        }
        return Ok((None, None));
    };
    ensure_clean_git_tree(path_env, &toplevel)?;
    let branch = current_branch(path_env, &toplevel)?;
    Ok((Some(toplevel), branch))
}

#[cfg(test)]
pub(super) fn ensure_clean_if_git(path_env: Option<&OsStr>, cwd: &Path) -> Result<Option<String>> {
    ensure_clean_write_target(path_env, cwd).map(|(_, branch)| branch)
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

fn ensure_common_root_within_project(
    path_env: Option<&OsStr>,
    toplevel: &Path,
    project_canonical: &Path,
) -> Result<()> {
    let Some(common_root) = common_worktree_root(path_env, toplevel) else {
        return Err(dirty(format!(
            "cannot resolve common Git repository root for {}",
            toplevel.display()
        )));
    };
    let common_canonical = common_root.canonicalize().unwrap_or(common_root);
    if !common_canonical.starts_with(project_canonical) {
        return Err(dirty(format!(
            "registered level3 workspace {} is not a standalone git repository root (backed by {})",
            project_canonical.display(),
            common_canonical.display()
        )));
    }
    Ok(())
}

/// Validate and plan worktree isolation for an `L2_HANDOFF` write dispatch.
pub(super) fn plan_handoff_write(
    path_env: Option<&OsStr>,
    cwd: &Path,
    project_root: &Path,
) -> Result<WorktreePlan> {
    if path_has_git_component(cwd) {
        return Err(dirty(format!(
            "execution directory {} must not be inside a .git directory",
            cwd.display()
        )));
    }
    let cwd_canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    if path_has_git_component(&cwd_canonical) {
        return Err(dirty(format!(
            "execution directory {} must not be inside a .git directory",
            cwd_canonical.display()
        )));
    }
    let project_canonical = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    if let Some(checkout) = resolve_linked_worktree(&cwd_canonical, &project_canonical) {
        let Some(toplevel) = worktree_toplevel(path_env, &cwd_canonical)? else {
            return Err(dirty(format!(
                "linked worktree at {} is not a valid git working tree",
                cwd_canonical.display()
            )));
        };
        if toplevel != checkout.checkout_root {
            return Err(dirty(format!(
                "linked worktree at {} resolved to unexpected repository root {}",
                cwd_canonical.display(),
                toplevel.display()
            )));
        }
        ensure_common_root_within_project(path_env, &toplevel, &project_canonical)?;
        ensure_clean_git_tree(path_env, &toplevel)?;
        if !has_valid_head(path_env, &toplevel)? {
            return Err(dirty(format!(
                "linked worktree at {} has no valid HEAD commit",
                toplevel.display()
            )));
        }
        let branch = current_branch(path_env, &toplevel)?;
        return Ok(WorktreePlan::ReuseLinked { branch });
    }

    let Some(toplevel) = worktree_toplevel(path_env, &cwd_canonical)? else {
        if !cwd_canonical.starts_with(&project_canonical)
            || has_git_marker_between(&cwd_canonical, &project_canonical)
            || has_nested_git_marker(&cwd_canonical)?
        {
            return Err(dirty(format!(
                "L2_HANDOFF write dispatch target {} is outside the level3 workspace, has an invalid .git marker, or contains nested Git repositories",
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
    ensure_common_root_within_project(path_env, &toplevel, &project_canonical)?;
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

/// Bounded BFS scan that never follows symlinks to detect nested `.git` markers beneath a
/// container-style non-Git directory.
fn has_nested_git_marker(root: &Path) -> Result<bool> {
    let mut queue = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0usize));
    let mut visited_dirs = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let entries = fs::read_dir(&dir).map_err(|error| {
            dirty(format!(
                "cannot inspect directory {} for nested Git repositories: {error}",
                dir.display()
            ))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                dirty(format!(
                    "cannot read directory entry under {}: {error}",
                    dir.display()
                ))
            })?;
            if entry.file_name() == OsStr::new(".git") {
                return Ok(true);
            }
            let file_type = entry.file_type().map_err(|error| {
                dirty(format!(
                    "cannot inspect entry type under {}: {error}",
                    dir.display()
                ))
            })?;
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            if depth < MAX_NESTED_GIT_SCAN_DEPTH && visited_dirs < MAX_NESTED_GIT_SCAN_DIRS {
                visited_dirs += 1;
                queue.push_back((entry.path(), depth + 1));
            }
        }
    }
    Ok(false)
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

struct LinkedCheckout {
    checkout_root: PathBuf,
    common_dir: PathBuf,
    common_root: PathBuf,
}

fn resolve_gitfile_common_dir(root: &Path, marker: &Path) -> Option<(PathBuf, PathBuf)> {
    let meta = fs::symlink_metadata(marker).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let pointer = fs::read_to_string(marker).ok()?;
    let gitdir = pointer.trim().strip_prefix("gitdir: ")?;
    let admin = root.join(gitdir).canonicalize().ok()?;
    let common_rel = fs::read_to_string(admin.join("commondir")).ok()?;
    let common_dir = admin.join(common_rel.trim()).canonicalize().ok()?;
    if common_dir.file_name() != Some(OsStr::new(".git")) {
        return None;
    }
    let common_meta = fs::symlink_metadata(&common_dir).ok()?;
    if common_meta.file_type().is_symlink() || !common_meta.is_dir() {
        return None;
    }
    Some((admin, common_dir))
}

fn resolve_linked_checkout(cwd_canonical: &Path) -> Option<LinkedCheckout> {
    let root = cwd_canonical
        .ancestors()
        .find(|ancestor| fs::symlink_metadata(ancestor.join(".git")).is_ok())?;
    let marker = root.join(".git");
    let (admin, common_dir) = resolve_gitfile_common_dir(root, &marker)?;
    let worktrees_dir = common_dir.join("worktrees").canonicalize().ok()?;
    if admin.parent() != Some(worktrees_dir.as_path()) {
        return None;
    }
    let backlink_ok = fs::read_to_string(admin.join("gitdir")).is_ok_and(|backlink| {
        let backlink = Path::new(backlink.trim());
        backlink == marker
            || admin
                .join(backlink)
                .canonicalize()
                .is_ok_and(|path| marker.canonicalize().is_ok_and(|expected| path == expected))
    });
    if !backlink_ok {
        return None;
    }
    let common_root = common_dir.parent()?.canonicalize().ok()?;
    let checkout_root = root.canonicalize().ok()?;
    if checkout_root == common_root {
        return None;
    }
    Some(LinkedCheckout {
        checkout_root,
        common_dir,
        common_root,
    })
}

fn resolve_linked_worktree(cwd: &Path, project: &Path) -> Option<LinkedCheckout> {
    if path_has_git_component(cwd) {
        return None;
    }
    let cwd_canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    if path_has_git_component(&cwd_canonical) {
        return None;
    }
    let project_canonical = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_path_buf());
    let checkout = resolve_linked_checkout(&cwd_canonical)?;
    let project_marker = project_canonical.join(".git");
    if let Ok(meta) = fs::symlink_metadata(&project_marker) {
        if meta.file_type().is_symlink() {
            return None;
        }
        let project_common_dir = if meta.is_dir() {
            project_marker.canonicalize().ok()?
        } else if meta.is_file() {
            resolve_gitfile_common_dir(&project_canonical, &project_marker)?.1
        } else {
            return None;
        };
        (checkout.common_dir == project_common_dir).then_some(checkout)
    } else {
        (checkout.common_root.starts_with(&project_canonical)
            && checkout.common_root != project_canonical)
            .then_some(checkout)
    }
}

pub(super) fn linked_worktree(cwd: &Path, project: &Path) -> bool {
    resolve_linked_worktree(cwd, project).is_some()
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

pub(crate) const MAX_RECENT_COMMITS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RemoteWorktree {
    pub repo_root: PathBuf,
    pub worktree_dir: PathBuf,
    pub branch: Option<String>,
    pub incoming_ref: Option<String>,
    pub execution_cwd: PathBuf,
}

pub(crate) fn is_valid_git_oid(oid: &str) -> bool {
    (oid.len() == 40 || oid.len() == 64)
        && oid
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(crate) fn head_commit(path_env: Option<&OsStr>, cwd: &Path) -> Result<String> {
    let output = run_git(path_env, cwd, &["rev-parse", "--verify", "HEAD"])?;
    if !output.status.success() {
        return Err(dirty(format!(
            "git repository at {} has no valid HEAD commit: {}",
            cwd.display(),
            git_stderr(&output)
        )));
    }
    let oid = git_stdout(&output);
    if !is_valid_git_oid(&oid) {
        return Err(HostError::operation("git returned an invalid HEAD OID"));
    }
    Ok(oid)
}

pub(crate) fn recent_commits(
    path_env: Option<&OsStr>,
    cwd: &Path,
    limit: usize,
) -> Result<Vec<String>> {
    let bounded = limit.clamp(1, MAX_RECENT_COMMITS);
    let max_arg = format!("--max-count={bounded}");
    let output = run_git(path_env, cwd, &["rev-list", &max_arg, "HEAD"])?;
    if !output.status.success() {
        return Err(HostError::operation(format!(
            "git rev-list failed: {}",
            git_stderr(&output)
        )));
    }
    let commits = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| is_valid_git_oid(line))
        .map(str::to_owned)
        .collect();
    Ok(commits)
}

pub(crate) fn commit_exists(path_env: Option<&OsStr>, repo_root: &Path, oid: &str) -> Result<bool> {
    if !is_valid_git_oid(oid) {
        return Err(HostError::invalid("invalid git commit OID"));
    }
    let spec = format!("{oid}^{{commit}}");
    let output = run_git(path_env, repo_root, &["cat-file", "-e", &spec])?;
    if output.status.success() {
        return Ok(true);
    }
    if output.status.code() == Some(1) || output.status.code() == Some(128) {
        return Ok(false);
    }
    Err(HostError::operation(format!(
        "git cat-file failed: {}",
        git_stderr(&output)
    )))
}

pub(crate) fn check_commits(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    base_commit: &str,
    recent: &[String],
) -> Result<(bool, Option<String>)> {
    if !is_valid_git_oid(base_commit) {
        return Err(HostError::invalid("invalid base_commit OID"));
    }
    if worktree_toplevel(path_env, repo_root)?.is_none() {
        return Err(HostError::invalid(format!(
            "configured level3 path {} is not a git repository",
            repo_root.display()
        )));
    }
    if commit_exists(path_env, repo_root, base_commit)? {
        return Ok((true, Some(base_commit.to_owned())));
    }
    for oid in recent.iter().take(MAX_RECENT_COMMITS) {
        if is_valid_git_oid(oid) && commit_exists(path_env, repo_root, oid)? {
            return Ok((false, Some(oid.clone())));
        }
    }
    Ok((false, None))
}

pub(crate) fn is_ancestor(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    ancestor: &str,
    descendant: &str,
) -> Result<bool> {
    if !is_valid_git_oid(ancestor) || !is_valid_git_oid(descendant) {
        return Err(HostError::invalid("invalid git commit OID"));
    }
    let output = run_git(
        path_env,
        repo_root,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )?;
    if output.status.success() {
        return Ok(true);
    }
    if output.status.code() == Some(1) {
        return Ok(false);
    }
    Err(HostError::operation(format!(
        "git merge-base failed: {}",
        git_stderr(&output)
    )))
}

fn is_safe_bundle_ref(target_ref: &str) -> bool {
    target_ref == "HEAD"
        || (target_ref.starts_with("refs/")
            && !target_ref.contains("..")
            && !target_ref
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control()))
}

pub(crate) fn create_bundle(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    from_common: Option<&str>,
    target_ref: &str,
    bundle_path: &Path,
) -> Result<()> {
    create_bundle_with_timeout(
        path_env,
        repo_root,
        from_common,
        target_ref,
        bundle_path,
        std::time::Duration::from_secs(120),
    )
}

pub(crate) fn create_bundle_with_timeout(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    from_common: Option<&str>,
    target_ref: &str,
    bundle_path: &Path,
    timeout: std::time::Duration,
) -> Result<()> {
    if !is_safe_bundle_ref(target_ref) {
        return Err(HostError::invalid("invalid git bundle target ref"));
    }
    if let Some(common) = from_common
        && !is_valid_git_oid(common)
    {
        return Err(HostError::invalid("invalid common ancestor OID"));
    }
    let bundle_arg = bundle_path
        .to_str()
        .ok_or_else(|| HostError::operation("bundle path must be valid UTF-8"))?;
    let exclude;
    let mut args = vec!["bundle", "create", bundle_arg, target_ref];
    if let Some(common) = from_common {
        exclude = format!("^{common}");
        args.push(&exclude);
    }
    let mut child = git_command(path_env, repo_root)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| HostError::operation(format!("failed to invoke git: {error}")))?;
    let mut stderr_pipe = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe.take(64 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stderr_reader.join();
                    let _ = fs::remove_file(bundle_path);
                    return Err(HostError::operation(format!(
                        "git bundle create timed out after {}s",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_reader.join();
                let _ = fs::remove_file(bundle_path);
                return Err(HostError::operation(format!(
                    "failed waiting for git bundle create: {error}"
                )));
            }
        }
    };
    let stderr_bytes = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        let _ = fs::remove_file(bundle_path);
        return Err(HostError::operation(format!(
            "git bundle create failed: {}",
            String::from_utf8_lossy(&stderr_bytes).trim()
        )));
    }
    Ok(())
}

pub(crate) fn create_outbound_ref(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    job_id: &str,
    commit: &str,
) -> Result<String> {
    if !crate::paths::identifier(job_id) {
        return Err(HostError::invalid("invalid job_id for outbound git ref"));
    }
    if !is_valid_git_oid(commit) {
        return Err(HostError::invalid(
            "invalid commit OID for outbound git ref",
        ));
    }
    let ref_name = format!("refs/anulus/outbound/{job_id}");
    let out = run_git(path_env, repo_root, &["update-ref", &ref_name, commit])?;
    if !out.status.success() {
        return Err(HostError::operation(format!(
            "failed to pin outbound git ref {ref_name}: {}",
            git_stderr(&out)
        )));
    }
    Ok(ref_name)
}

pub(crate) fn delete_outbound_ref(path_env: Option<&OsStr>, repo_root: &Path, ref_name: &str) {
    if ref_name.starts_with("refs/anulus/outbound/") && !ref_name.contains("..") {
        let _ = run_git(path_env, repo_root, &["update-ref", "-d", ref_name]);
    }
}

pub(crate) fn list_incoming_refs(
    path_env: Option<&OsStr>,
    repo_root: &Path,
) -> Result<Vec<String>> {
    let output = run_git(
        path_env,
        repo_root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/anulus/incoming",
        ],
    )?;
    if !output.status.success() {
        return Err(HostError::operation(format!(
            "git for-each-ref failed: {}",
            git_stderr(&output)
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("refs/anulus/incoming/"))
        .map(str::to_owned)
        .collect())
}

pub(crate) fn verify_branch_resolves_to(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    branch: &str,
    expected_oid: &str,
) -> Result<bool> {
    if !is_valid_git_oid(expected_oid) {
        return Err(HostError::invalid("invalid expected OID"));
    }
    let full_ref = format!("refs/heads/{branch}");
    let out = run_git(path_env, repo_root, &["rev-parse", "--verify", &full_ref])?;
    if !out.status.success() {
        return Ok(false);
    }
    Ok(git_stdout(&out) == expected_oid && commit_exists(path_env, repo_root, expected_oid)?)
}

fn read_bundle_head(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    bundle_path: &Path,
) -> Result<(String, String)> {
    let bundle_arg = bundle_path
        .to_str()
        .ok_or_else(|| HostError::operation("bundle path must be valid UTF-8"))?;
    let verify = run_git(path_env, repo_root, &["bundle", "verify", bundle_arg])?;
    if !verify.status.success() {
        return Err(HostError::invalid(format!(
            "git bundle verification failed: {}",
            git_stderr(&verify)
        )));
    }
    let heads = run_git(path_env, repo_root, &["bundle", "list-heads", bundle_arg])?;
    if !heads.status.success() {
        return Err(HostError::operation(format!(
            "git bundle list-heads failed: {}",
            git_stderr(&heads)
        )));
    }
    let line = String::from_utf8_lossy(&heads.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| HostError::invalid("git bundle contains no refs"))?
        .to_owned();
    let (oid, src_ref) = line
        .split_once(char::is_whitespace)
        .ok_or_else(|| HostError::invalid("malformed git bundle head entry"))?;
    let src_ref = src_ref.trim();
    if !is_valid_git_oid(oid) || !is_safe_bundle_ref(src_ref) {
        return Err(HostError::invalid("git bundle head entry is invalid"));
    }
    Ok((oid.to_owned(), src_ref.to_owned()))
}

pub(crate) fn incoming_ref_name(job_id: &str) -> Result<String> {
    if !crate::paths::identifier(job_id) {
        return Err(HostError::invalid("invalid job_id for incoming git ref"));
    }
    Ok(format!("refs/anulus/incoming/{job_id}"))
}

pub(crate) fn import_incoming_bundle(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    bundle_path: &Path,
    job_id: &str,
) -> Result<(String, String)> {
    let dest_ref = incoming_ref_name(job_id)?;
    let (oid, src_ref) = read_bundle_head(path_env, repo_root, bundle_path)?;
    let bundle_arg = bundle_path
        .to_str()
        .ok_or_else(|| HostError::operation("bundle path must be valid UTF-8"))?;
    let refspec = format!("+{src_ref}:{dest_ref}");
    let fetch = run_git(
        path_env,
        repo_root,
        &["fetch", "--no-tags", "--force", bundle_arg, &refspec],
    )?;
    if !fetch.status.success() {
        return Err(HostError::operation(format!(
            "failed to import incoming git bundle: {}",
            git_stderr(&fetch)
        )));
    }
    Ok((oid, dest_ref))
}

fn validate_safe_subdir(subdir: &str) -> Result<PathBuf> {
    if subdir.is_empty() || subdir == "." {
        return Ok(PathBuf::new());
    }
    if subdir.contains('\0') {
        return Err(HostError::invalid("repo_subdir must not contain NUL bytes"));
    }
    let path = Path::new(subdir);
    if path.is_absolute() {
        return Err(HostError::invalid("repo_subdir must be relative"));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(seg) if seg != OsStr::new(".git") => clean.push(seg),
            _ => {
                return Err(HostError::invalid(
                    "repo_subdir contains forbidden path component",
                ));
            }
        }
    }
    Ok(clean)
}

pub(crate) struct RemoteWorktreeRequest<'a> {
    pub repo_root: &'a Path,
    pub worktree_dir: &'a Path,
    pub task_id: &'a str,
    pub start_commit: &'a str,
    pub repo_subdir: Option<&'a str>,
    pub read_only: bool,
    pub incoming_ref: Option<String>,
}

pub(crate) fn create_remote_job_worktree(
    path_env: Option<&OsStr>,
    request: RemoteWorktreeRequest<'_>,
) -> Result<RemoteWorktree> {
    let RemoteWorktreeRequest {
        repo_root,
        worktree_dir,
        task_id,
        start_commit,
        repo_subdir,
        read_only,
        incoming_ref,
    } = request;
    if !is_valid_git_oid(start_commit) {
        return Err(HostError::invalid("invalid start_commit OID"));
    }
    if !commit_exists(path_env, repo_root, start_commit)? {
        return Err(HostError::invalid(format!(
            "commit {start_commit} is not present in target repository"
        )));
    }
    let subdir = match repo_subdir {
        Some(raw) => validate_safe_subdir(raw)?,
        None => PathBuf::new(),
    };
    if worktree_dir.exists() {
        let _ = fs::remove_dir_all(worktree_dir);
    }
    if let Some(parent) = worktree_dir.parent() {
        fs::create_dir_all(parent).map_err(HostError::operation)?;
    }
    let wt_arg = worktree_dir
        .to_str()
        .ok_or_else(|| HostError::operation("worktree path must be valid UTF-8"))?;
    let branch = if read_only {
        let add = run_git(
            path_env,
            repo_root,
            &["worktree", "add", "--detach", wt_arg, start_commit],
        )?;
        if !add.status.success() {
            return Err(HostError::operation(format!(
                "git worktree add --detach failed: {}",
                git_stderr(&add)
            )));
        }
        None
    } else {
        let prefix = sanitize_slug(task_id);
        let mut chosen = None;
        for _ in 0..8 {
            let suffix = random_hex::<4>().map_err(HostError::operation)?;
            let candidate = format!("remote/{prefix}-{suffix}");
            let check = run_git(
                path_env,
                repo_root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{candidate}"),
                ],
            )?;
            if !check.status.success() {
                chosen = Some(candidate);
                break;
            }
        }
        let branch_name = chosen.ok_or_else(|| {
            HostError::operation("failed to allocate a unique remote worktree branch")
        })?;
        let add = run_git(
            path_env,
            repo_root,
            &["worktree", "add", "-b", &branch_name, wt_arg, start_commit],
        )?;
        if !add.status.success() {
            return Err(HostError::operation(format!(
                "git worktree add failed: {}",
                git_stderr(&add)
            )));
        }
        Some(branch_name)
    };
    let canonical_wt = worktree_dir
        .canonicalize()
        .unwrap_or_else(|_| worktree_dir.to_path_buf());
    let mapped = if subdir.as_os_str().is_empty() {
        canonical_wt.clone()
    } else {
        canonical_wt.join(&subdir)
    };
    let execution_cwd = match mapped.canonicalize() {
        Ok(path) if path.is_dir() && path.starts_with(&canonical_wt) => path,
        _ => {
            cleanup_remote_worktree(
                path_env,
                repo_root,
                &canonical_wt,
                branch.as_deref(),
                incoming_ref.as_deref(),
            );
            return Err(HostError::invalid(
                "requested repo_subdir does not exist in base_commit",
            ));
        }
    };
    Ok(RemoteWorktree {
        repo_root: repo_root.to_path_buf(),
        worktree_dir: canonical_wt,
        branch,
        incoming_ref,
        execution_cwd,
    })
}

pub(crate) fn cleanup_remote_worktree(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    worktree_dir: &Path,
    branch: Option<&str>,
    incoming_ref: Option<&str>,
) {
    if let Some(dir) = worktree_dir.to_str() {
        let _ = run_git(path_env, repo_root, &["worktree", "remove", "--force", dir]);
    }
    if worktree_dir.exists() {
        let _ = fs::remove_dir_all(worktree_dir);
    }
    if let Some(branch) = branch
        && branch.starts_with("remote/")
        && !branch.contains("..")
    {
        let _ = run_git(path_env, repo_root, &["branch", "-D", branch]);
    }
    if let Some(incoming_ref) = incoming_ref
        && incoming_ref.starts_with("refs/anulus/incoming/")
        && !incoming_ref.contains("..")
    {
        let _ = run_git(path_env, repo_root, &["update-ref", "-d", incoming_ref]);
    }
    let _ = run_git(path_env, repo_root, &["worktree", "prune"]);
}

pub(crate) fn import_result_bundle_to_branch(
    path_env: Option<&OsStr>,
    repo_root: &Path,
    bundle_path: &Path,
    task_id: &str,
    brief_version: &str,
    expected_head: Option<&str>,
) -> Result<(String, String)> {
    let (oid, src_ref) = read_bundle_head(path_env, repo_root, bundle_path)?;
    if let Some(expected) = expected_head
        && oid != expected
    {
        return Err(HostError::invalid(format!(
            "result bundle commit {oid} does not match expected head {expected}"
        )));
    }
    let safe_task = sanitize_branch_segment(task_id);
    let safe_ver = sanitize_branch_segment(brief_version);
    let base_name = format!("remote/{safe_task}-{safe_ver}");
    if base_name == "main" || base_name == "master" {
        return Err(HostError::invalid(
            "refusing to import into protected branch",
        ));
    }
    let bundle_arg = bundle_path
        .to_str()
        .ok_or_else(|| HostError::operation("bundle path must be valid UTF-8"))?;
    for attempt in 0..8 {
        let candidate = if attempt == 0 {
            base_name.clone()
        } else {
            let suffix = random_hex::<3>().map_err(HostError::operation)?;
            format!("{base_name}-{suffix}")
        };
        let full_ref = format!("refs/heads/{candidate}");
        let check_fmt = run_git(path_env, repo_root, &["check-ref-format", &full_ref])?;
        if !check_fmt.status.success() {
            return Err(HostError::invalid(format!(
                "invalid remote branch name: {candidate}"
            )));
        }
        let exists = run_git(
            path_env,
            repo_root,
            &["show-ref", "--verify", "--quiet", &full_ref],
        )?;
        if exists.status.success() {
            continue;
        }
        // Fetch without --force so an existing branch is never overwritten.
        let refspec = format!("{src_ref}:{full_ref}");
        let fetch = run_git(
            path_env,
            repo_root,
            &["fetch", "--no-tags", bundle_arg, &refspec],
        )?;
        if !fetch.status.success() {
            return Err(HostError::operation(format!(
                "failed to import result bundle into {full_ref}: {}",
                git_stderr(&fetch)
            )));
        }
        let resolved = run_git(path_env, repo_root, &["rev-parse", "--verify", &full_ref])?;
        if !resolved.status.success() || git_stdout(&resolved) != oid {
            let _ = run_git(path_env, repo_root, &["update-ref", "-d", &full_ref]);
            return Err(HostError::operation(format!(
                "imported branch {full_ref} did not resolve to {oid}"
            )));
        }
        return Ok((candidate, oid));
    }
    Err(HostError::operation(
        "failed to allocate a unique local remote/* branch name",
    ))
}

fn sanitize_branch_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(|ch| ch == '-' || ch == '.');
    if trimmed.is_empty() || trimmed.contains("..") {
        "task".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn delete_incoming_ref(path_env: Option<&OsStr>, repo_root: &Path, incoming_ref: &str) {
    if incoming_ref.starts_with("refs/anulus/incoming/") && !incoming_ref.contains("..") {
        let _ = run_git(path_env, repo_root, &["update-ref", "-d", incoming_ref]);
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

    fn init_committed_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let git = |args: &[&str]| checked_stdout(run_git(None, dir, args).unwrap()).unwrap();
        git(&["init"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "Initial",
        ]);
    }

    fn assert_dirty_err<T>(result: Result<T>) {
        let Err(error) = result else {
            panic!("expected ErrDirtyWorktree, got Ok");
        };
        assert!(
            matches!(error, HostError::Guardrail(ref g) if g.error_code == ErrorCode::ErrDirtyWorktree),
            "expected ErrDirtyWorktree, got {error:?}"
        );
    }

    #[test]
    fn container_root_with_nested_git_repo_rejects_direct_write_and_allows_specific_repo() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let container = root.join("repos");
        let app = container.join("app");
        let pure = container.join("docs");
        init_committed_repo(&app);
        fs::create_dir_all(&pure).unwrap();
        fs::write(pure.join("notes.txt"), "plain\n").unwrap();

        // Direct write to container root containing nested Git repo must be rejected.
        assert_dirty_err(plan_handoff_write(None, &container, &container));
        assert_dirty_err(ensure_clean_if_git(None, &container));

        // Direct write to pure non-Git subdir without nested repos still works.
        assert_eq!(
            plan_handoff_write(None, &pure, &container).unwrap(),
            WorktreePlan::DirectNonGit
        );
        assert_eq!(ensure_clean_if_git(None, &pure).unwrap(), None);

        // Targeting the nested Git repo itself plans an isolated worktree.
        assert_eq!(
            plan_handoff_write(None, &app, &container).unwrap(),
            WorktreePlan::CreateIsolated {
                repo_root: app,
                subdir: PathBuf::new(),
            }
        );
    }

    #[test]
    fn nested_external_linked_worktree_and_external_project_root_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let ws_repo = root.join("ws-repo");
        let ws_wt = root.join("ws-repo-wt");
        let outside = root.join("outside-secret");
        init_committed_repo(&ws_repo);
        init_committed_repo(&outside);

        // Create a valid linked worktree of ws_repo.
        checked_stdout(
            run_git(
                None,
                &ws_repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "wt-1",
                    ws_wt.to_str().unwrap(),
                    "HEAD",
                ],
            )
            .unwrap(),
        )
        .unwrap();
        // Embed an external linked worktree of `outside` inside both `ws_wt` and `ws_repo`.
        let ext_in_wt = ws_wt.join("ext-wt");
        let ext_in_repo = ws_repo.join("ext-wt");
        checked_stdout(
            run_git(
                None,
                &outside,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "ext-1",
                    ext_in_wt.to_str().unwrap(),
                    "HEAD",
                ],
            )
            .unwrap(),
        )
        .unwrap();
        checked_stdout(
            run_git(
                None,
                &outside,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "ext-2",
                    ext_in_repo.to_str().unwrap(),
                    "HEAD",
                ],
            )
            .unwrap(),
        )
        .unwrap();

        // Innermost `.git` wins: external embedded linked worktrees are rejected.
        assert!(!linked_worktree(&ext_in_wt, &ws_repo));
        assert!(!linked_worktree(&ext_in_repo, &ws_repo));
        assert_dirty_err(plan_handoff_write(None, &ext_in_wt, &ws_repo));
        assert_dirty_err(plan_handoff_write(None, &ext_in_repo, &ws_repo));

        // A registered level3 workspace that is itself a linked worktree backed by an outside repo
        // cannot be reused or isolated by L2_HANDOFF.
        assert_dirty_err(plan_handoff_write(None, &ws_wt, &ws_wt));
    }

    #[test]
    fn reuse_linked_rejects_unborn_head() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let wt = root.join("repo-unborn");
        init_committed_repo(&repo);
        checked_stdout(
            run_git(
                None,
                &repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "orphan-wt",
                    wt.to_str().unwrap(),
                    "HEAD",
                ],
            )
            .unwrap(),
        )
        .unwrap();
        // Switch the linked worktree to an unborn branch and clean the index/tree.
        checked_stdout(run_git(None, &wt, &["checkout", "--orphan", "unborn"]).unwrap()).unwrap();
        checked_stdout(run_git(None, &wt, &["rm", "-rf", "."]).unwrap()).unwrap();
        assert!(linked_worktree(&wt, &repo));
        assert!(!has_valid_head(None, &wt).unwrap());
        assert_dirty_err(plan_handoff_write(None, &wt, &repo));
    }

    #[test]
    fn git_dir_bare_repo_and_git_errors_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        init_committed_repo(&repo);
        let dot_git = repo.join(".git");
        let report = root.join("report.md");
        let evidence = root.join("evidence");

        // `<repo>/.git` must be rejected everywhere.
        assert_dirty_err(worktree_toplevel(None, &dot_git));
        assert_dirty_err(capture_read_only_snapshot(
            None, &dot_git, &report, &evidence,
        ));
        assert_dirty_err(ensure_clean_if_git(None, &dot_git));
        assert_dirty_err(plan_handoff_write(None, &dot_git, &repo));

        // Bare repo (`--is-inside-git-dir == true`) must also be rejected.
        let bare = root.join("bare.git");
        fs::create_dir_all(&bare).unwrap();
        checked_stdout(run_git(None, &bare, &["init", "--bare"]).unwrap()).unwrap();
        assert_dirty_err(worktree_toplevel(None, &bare));
        assert_dirty_err(capture_read_only_snapshot(None, &bare, &report, &evidence));
        assert_dirty_err(plan_handoff_write(None, &bare, &root));

        // Non-"not a git repository" Git errors (e.g. corrupt `.git` gitfile) fail closed.
        let corrupt = root.join("corrupt");
        fs::create_dir_all(&corrupt).unwrap();
        fs::write(corrupt.join(".git"), "not a valid gitdir pointer\n").unwrap();
        assert_dirty_err(worktree_toplevel(None, &corrupt));
        assert_dirty_err(ensure_clean_if_git(None, &corrupt));
        assert_dirty_err(capture_read_only_snapshot(
            None, &corrupt, &report, &evidence,
        ));
    }
}
