//! Engine adapter identity, structured session prompts, and observability snapshots.

use crate::{Role, Usage, paths::OPEN_NOFOLLOW_NONBLOCK};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineAdapter {
    Agy,
    Codex,
    Omp,
    #[serde(rename = "generic", alias = "configured")]
    Configured,
}

impl EngineAdapter {
    pub fn for_engine(engine: &str) -> Self {
        match engine {
            "agy" => Self::Agy,
            "codex" => Self::Codex,
            "omp" => Self::Omp,
            _ => Self::Configured,
        }
    }

    pub fn resolve(engine: &str, program: &str, explicit: Option<Self>) -> Self {
        if let Some(adapter) = explicit {
            return adapter;
        }
        match Self::for_engine(engine) {
            Self::Configured => Path::new(program)
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .map(Self::for_engine)
                .unwrap_or(Self::Configured),
            inferred => inferred,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Observability {
    pub model: Option<String>,
    pub engine_session_id: Option<String>,
    pub usage: Option<Usage>,
}

/// Build the initial dispatched prompt naming only the artifacts and operating constraints.
pub fn build_session_prompt(
    role: Role,
    execution_cwd: &Path,
    environment: &BTreeMap<String, String>,
) -> String {
    let job_part = environment
        .get("ANULUS_JOB_ID")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(|id| format!(" job={id}"))
        .unwrap_or_default();
    if role == Role::L2Handoff {
        let paths = [
            "ANULUS_SKILL_PATH",
            "ANULUS_HANDOFF_PATH",
            "ANULUS_HANDOFF_KIND",
            "ANULUS_HANDOFF_ORIGIN",
        ]
        .into_iter()
        .filter_map(|key| {
            let value = environment.get(key)?.trim();
            (!value.is_empty()).then_some((key, value))
        })
        .collect::<BTreeMap<_, _>>();
        let origin = environment
            .get("ANULUS_HANDOFF_ORIGIN")
            .map(|value| value.trim())
            .unwrap_or_default();
        let kind = environment
            .get("ANULUS_HANDOFF_KIND")
            .map(|value| value.trim())
            .unwrap_or_default();
        return format!(
            "[ANULUS START] role={role}{job_part} origin={origin} kind={kind} execution_cwd={} paths={} | Read the level2-core skill and the read-only handoff report at ANULUS_HANDOFF_PATH without modifying it. Independently assess scope and schedule. If valid and no pause criterion applies, choose one of two paths: (1) for lightweight L2 documents, briefs, or production orders in this workspace, write and self-check them directly in this L2 directory, optionally call anulus_record_event(event=\"light_done\") (L2_HANDOFF is limited to light_done), then call anulus_report_outcome(status=\"delivered\", reason_code=\"ok\", report_path=..., ...); (2) for repository code changes or heavy L3 tasks, write a brief in this workspace and dispatch L3 with access_mode=\"write\" and auto_verify=true (host isolates git repositories into a sibling worktree and guards non-git level3 directories with an exclusive write lock), wait for VERIFY to pass, then call anulus_report_outcome(status=\"delivered\", reason_code=\"ok\", ...). If out of scope, conflicting, or blocked, call anulus_report_outcome(status=\"escalated\", ...). Never call anulus_handoff.",
            json!(execution_cwd),
            json!(paths)
        );
    }
    let paths = [
        "ANULUS_SKILL_PATH",
        "ANULUS_BRIEF_PATH",
        "ANULUS_REPORT_PATH",
        "ANULUS_VERIFY_REPORT_PATH",
        "ANULUS_EVIDENCE_DIR",
        "ANULUS_ACCESS_MODE",
    ]
    .into_iter()
    .filter_map(|key| {
        let value = environment.get(key)?.trim();
        (!value.is_empty()).then_some((key, value))
    })
    .collect::<BTreeMap<_, _>>();
    format!(
        "[ANULUS START] role={role}{job_part} execution_cwd={} paths={} | Read the skill and brief at the supplied paths. Follow the access mode. Use the Anulus MCP outcome tool for this job.",
        json!(execution_cwd),
        json!(paths)
    )
}

pub(crate) fn read_only_arguments(
    cwd: &Path,
    directory: &Path,
    writable_dirs: &[&Path],
    writable_files: &[&Path],
) -> io::Result<(Vec<std::ffi::OsString>, Vec<PathBuf>)> {
    let cwd = cwd.canonicalize()?;
    let mut args = vec!["__exec-read-only".into()];
    let mut created_empty_files = Vec::new();
    for path in std::iter::once(directory).chain(writable_dirs.iter().copied()) {
        fs::create_dir_all(path)?;
        let path = path.canonicalize()?;
        if cwd.starts_with(&path) || path.starts_with(&cwd) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only job needs report, evidence and runtime paths outside its checkout",
            ));
        }
        args.push(path.into_os_string());
    }
    for file_path in writable_files {
        let parent = file_path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only writable file needs a parent directory",
            )
        })?;
        let file_name = file_path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only writable file needs a filename",
            )
        })?;
        fs::create_dir_all(parent)?;
        let canonical_parent = parent.canonicalize()?;
        let target = canonical_parent.join(file_name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
            .open(&target)
        {
            Ok(_) => created_empty_files.push(target.clone()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let meta = fs::symlink_metadata(&target)?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "read-only target report path must be a regular file",
                    ));
                }
            }
            Err(error) => return Err(error),
        }
        let canonical_file = target.canonicalize()?;
        if cwd.starts_with(&canonical_file) || canonical_file.starts_with(&cwd) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "read-only job needs report, evidence and runtime paths outside its checkout",
            ));
        }
        args.push("--file".into());
        args.push(canonical_file.into_os_string());
    }
    args.push("--".into());
    Ok((args, created_empty_files))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_checkout_rejects_writable_paths_through_a_checkout_alias() {
        let root = tempfile::tempdir().unwrap();
        let checkout = root.path().join("checkout");
        let alias = root.path().join("alias");
        fs::create_dir(&checkout).unwrap();
        std::os::unix::fs::symlink(&checkout, &alias).unwrap();
        let error = read_only_arguments(
            &alias,
            &root.path().join("runtime"),
            &[&checkout.join("nested")],
            &[],
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
