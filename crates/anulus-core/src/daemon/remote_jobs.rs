//! Persistent remote-job hosting and wire types for daemon-to-daemon dispatch.

use super::protocol::sha256_hex;
use crate::{
    HostSessionEvent, ProtocolPermissionMode, Role,
    config::ProxyOverride,
    engines::Observability,
    guardrails::{DispatchKind, OutcomeStatus},
    ledger::{AccessMode, ReasonCode, Tier, Usage},
    orchestrator::{HostError, ProtocolSessionOverview, git},
    paths::{OPEN_NOFOLLOW_NONBLOCK, identifier},
    routing::StackCandidate,
};
use anulus_agent::UserInputRequest;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

pub const MAX_BUNDLE_CHUNK_BYTES: usize = 1024 * 1024;
pub const MAX_BUNDLE_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_BUNDLE_CHUNKS: u32 = 64;
pub const MAX_EVIDENCE_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_TEXT_ARTIFACT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_POLL_EVENTS: usize = 256;
pub const MAX_RETAINED_EVENTS: usize = 4096;
pub const REMOTE_JOB_TTL_SECS: u64 = 24 * 3600;
pub const REMOTE_STAGING_TTL_SECS: u64 = 3600;
pub const MAX_LONG_POLL_WAIT_MS: u64 = 15_000;
const GC_MIN_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RemoteJobGcPolicy {
    pub job_ttl_secs: u64,
    pub staging_ttl_secs: u64,
    pub gc_min_interval: Duration,
}

impl Default for RemoteJobGcPolicy {
    fn default() -> Self {
        Self {
            job_ttl_secs: REMOTE_JOB_TTL_SECS,
            staging_ttl_secs: REMOTE_STAGING_TTL_SECS,
            gc_min_interval: GC_MIN_INTERVAL,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteBundleState {
    #[default]
    NoChanges,
    Packaged,
    DirtyWorktree,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PeerSummary {
    pub peer_id: String,
    pub transport: String,
    pub online: bool,
    pub host_id: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub capabilities: Vec<String>,
    pub workspaces: Vec<String>,
    pub repos: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PeerGitCheck {
    pub has_base: bool,
    pub common_ancestor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteBundleChunk {
    pub job_id: String,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub total_bytes: u64,
    pub total_sha256: String,
    pub data_base64: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteEvidenceFile {
    pub rel_path: String,
    pub data_base64: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoteJobSpec {
    pub job_id: String,
    pub origin_host_id: String,
    pub role: Role,
    pub task_id: String,
    pub brief_version: String,
    #[serde(with = "wire_tier")]
    pub tier: Tier,
    pub kind: DispatchKind,
    pub access_mode: AccessMode,
    pub repo_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_subdir: Option<String>,
    pub base_commit: String,
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_override: Option<Vec<StackCandidate>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_override: Option<String>,
    #[serde(default)]
    pub proxy_override: ProxyOverride,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<ProtocolPermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_parent_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_parent_family: Option<String>,
    pub brief_filename: String,
    pub brief_text: String,
    pub brief_sha256: String,
    pub report_filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l3_report_filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l3_report_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub l3_report_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_job_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RemoteJobStarted {
    pub remote_session_id: String,
    pub execution_cwd: String,
    pub worktree_branch: Option<String>,
    pub engine: String,
    pub requested_model: Option<String>,
    pub base_commit: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteJobPhase {
    Running,
    GapBlocked,
    Complete,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct RemoteJobEvent {
    pub seq: u64,
    pub event: HostSessionEvent,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoteJobResult {
    pub status: OutcomeStatus,
    pub aborted: bool,
    pub reason_code: ReasonCode,
    pub summary: String,
    pub artifact_version: Option<String>,
    pub details: Value,
    pub engine: String,
    pub model: Option<String>,
    pub model_family: Option<String>,
    pub engine_session_id: Option<String>,
    pub usage: Option<Usage>,
    pub duration_sec: Option<u64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub missing_outcome: bool,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<RemoteEvidenceFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_head_commit: Option<String>,
    #[serde(default)]
    pub has_result_bundle: bool,
    #[serde(default)]
    pub result_bundle_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_bundle_sha256: Option<String>,
    #[serde(default)]
    pub bundle_state: RemoteBundleState,
    #[serde(default)]
    pub preserve_target_artifacts: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RemoteJobPoll {
    pub job_id: String,
    pub phase: RemoteJobPhase,
    pub remote_session_id: String,
    pub events: Vec<RemoteJobEvent>,
    pub next_seq: u64,
    #[serde(default)]
    pub has_more_events: bool,
    #[serde(default)]
    pub earliest_seq: u64,
    #[serde(default)]
    pub latest_seq: u64,
    #[serde(default)]
    pub block_epoch: u64,
    pub protocol: Option<ProtocolSessionOverview>,
    pub observed: Option<Observability>,
    pub pending_approvals: Vec<u64>,
    pub pending_user_inputs: Vec<UserInputRequest>,
    pub result: Option<RemoteJobResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PersistedStaging {
    pub job_id: String,
    pub repo_id: String,
    pub repo_root: PathBuf,
    pub total_chunks: u32,
    pub next_chunk: u32,
    pub total_bytes: u64,
    pub total_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incoming_ref: Option<String>,
    pub updated_at_epoch_sec: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PersistedRemoteJob {
    pub job_id: String,
    pub repo_id: String,
    pub repo_root: PathBuf,
    pub worktree_dir: Option<PathBuf>,
    pub worktree_branch: Option<String>,
    pub incoming_ref: Option<String>,
    pub remote_session_id: Option<String>,
    pub engine: Option<String>,
    pub requested_model: Option<String>,
    pub base_commit: Option<String>,
    pub execution_cwd: Option<String>,
    pub phase: RemoteJobPhase,
    pub updated_at_epoch_sec: u64,
    pub result: Option<RemoteJobResult>,
    pub result_bundle_path: Option<PathBuf>,
}

struct BundleUploadState {
    repo_id: String,
    repo_root: PathBuf,
    total_chunks: u32,
    next_chunk: u32,
    total_bytes: u64,
    total_sha256: String,
    part_path: PathBuf,
}

pub(crate) struct BundleChunkUpload<'a> {
    pub job_id: &'a str,
    pub repo_id: &'a str,
    pub repo_root: &'a Path,
    pub chunk_index: u32,
    pub total_chunks: u32,
    pub data_base64: &'a str,
    pub total_sha256: &'a str,
}

#[derive(Default)]
struct ManagerInner {
    uploads: BTreeMap<String, BundleUploadState>,
    staging: BTreeMap<String, PersistedStaging>,
    incoming_refs: BTreeMap<String, (PathBuf, String)>,
    persisted: BTreeMap<String, PersistedRemoteJob>,
    last_gc: Option<Instant>,
}

/// Manages target-side staging directories, chunked git bundle transfers,
/// persisted remote job state (`state.json`), persisted inbound staging (`staging.json`),
/// and TTL garbage collection.
pub(crate) struct RemoteJobStore {
    root_dir: Option<PathBuf>,
    policy: RemoteJobGcPolicy,
    inner: Mutex<ManagerInner>,
}

impl RemoteJobStore {
    pub(crate) fn open_with_policy(
        data_dir: Option<&Path>,
        policy: RemoteJobGcPolicy,
    ) -> Result<Self, HostError> {
        let root_dir = data_dir.map(|dir| dir.join("daemon").join("remote-jobs"));
        let mut inner = ManagerInner::default();
        if let Some(root) = &root_dir {
            ensure_private_dir(root).map_err(HostError::operation)?;
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let ft = match entry.file_type() {
                        Ok(ft) => ft,
                        Err(_) => continue,
                    };
                    if ft.is_symlink() || !ft.is_dir() {
                        continue;
                    }
                    let state_path = entry.path().join("state.json");
                    if let Ok(record) = read_state_file(&state_path) {
                        // Any job that was still running when the daemon died cannot recover its live engine.
                        let mut record = record;
                        if record.phase != RemoteJobPhase::Complete {
                            record.phase = RemoteJobPhase::Complete;
                            record.updated_at_epoch_sec = now_epoch_sec();
                            record.result = Some(RemoteJobResult {
                                status: OutcomeStatus::Failed,
                                aborted: false,
                                reason_code: ReasonCode::EnvIssue,
                                summary: "Remote daemon restarted before job finished".into(),
                                artifact_version: None,
                                details: serde_json::json!({"daemon_restarted": true}),
                                engine: record.engine.clone().unwrap_or_default(),
                                model: None,
                                model_family: None,
                                engine_session_id: None,
                                usage: None,
                                duration_sec: None,
                                exit_code: None,
                                signal: None,
                                missing_outcome: true,
                                passed: false,
                                report_text: None,
                                report_sha256: None,
                                evidence: Vec::new(),
                                result_head_commit: None,
                                has_result_bundle: false,
                                result_bundle_bytes: 0,
                                result_bundle_sha256: None,
                                bundle_state: RemoteBundleState::NoChanges,
                                preserve_target_artifacts: false,
                            });
                            let _ = write_state_file(&entry.path(), &record);
                        }
                        let _ = fs::remove_file(entry.path().join("staging.json"));
                        inner.persisted.insert(record.job_id.clone(), record);
                        continue;
                    }
                    let staging_path = entry.path().join("staging.json");
                    if let Ok(staged) = read_staging_file(&staging_path) {
                        if let Some(ref incoming) = staged.incoming_ref {
                            inner.incoming_refs.insert(
                                staged.job_id.clone(),
                                (staged.repo_root.clone(), incoming.clone()),
                            );
                        }
                        inner.staging.insert(staged.job_id.clone(), staged);
                    }
                }
            }
        }
        Ok(Self {
            root_dir,
            policy,
            inner: Mutex::new(inner),
        })
    }

    pub(crate) fn job_dir(&self, job_id: &str) -> Result<PathBuf, HostError> {
        validate_job_id(job_id)?;
        let root = self
            .root_dir
            .as_ref()
            .ok_or_else(|| HostError::operation("remote jobs require data_dir"))?;
        Ok(root.join(job_id))
    }

    pub(crate) fn ensure_job_dir(&self, job_id: &str) -> Result<PathBuf, HostError> {
        let dir = self.job_dir(job_id)?;
        ensure_private_dir(&dir).map_err(HostError::operation)?;
        Ok(dir)
    }

    /// Garbage-collect expired completed/unacked jobs, expired inbound staging entries,
    /// orphaned job directories, and orphaned `refs/anulus/incoming/*` Git refs.
    ///
    /// Returns the list of expired job IDs removed from persistence so the caller can evict
    /// any matching completed `hosted_remote_jobs` / `exited` / `locks` entries.
    pub(crate) fn maybe_gc(
        &self,
        path_env: Option<&OsStr>,
        active_job_ids: &[String],
        repo_roots: &[PathBuf],
    ) -> Vec<String> {
        let (expired_jobs, expired_staging, known_ids) = {
            let mut inner = self.inner.lock().unwrap();
            if inner
                .last_gc
                .is_some_and(|last| last.elapsed() < self.policy.gc_min_interval)
            {
                return Vec::new();
            }
            inner.last_gc = Some(Instant::now());
            let now = now_epoch_sec();

            let expired_job_ids: Vec<String> = inner
                .persisted
                .iter()
                .filter(|(id, record)| {
                    !active_job_ids.iter().any(|live| live == *id)
                        && now.saturating_sub(record.updated_at_epoch_sec)
                            >= self.policy.job_ttl_secs
                })
                .map(|(id, _)| id.clone())
                .collect();
            let mut removed_jobs = Vec::with_capacity(expired_job_ids.len());
            for id in expired_job_ids {
                if let Some(rec) = inner.persisted.remove(&id) {
                    inner.incoming_refs.remove(&id);
                    inner.uploads.remove(&id);
                    inner.staging.remove(&id);
                    removed_jobs.push(rec);
                }
            }

            let expired_staging_ids: Vec<String> = inner
                .staging
                .iter()
                .filter(|(id, staged)| {
                    !active_job_ids.iter().any(|live| live == *id)
                        && !inner.persisted.contains_key(*id)
                        && now.saturating_sub(staged.updated_at_epoch_sec)
                            >= self.policy.staging_ttl_secs
                })
                .map(|(id, _)| id.clone())
                .collect();
            let mut removed_staging = Vec::with_capacity(expired_staging_ids.len());
            for id in expired_staging_ids {
                if let Some(staged) = inner.staging.remove(&id) {
                    inner.uploads.remove(&id);
                    inner.incoming_refs.remove(&id);
                    removed_staging.push(staged);
                }
            }

            let mut known: std::collections::BTreeSet<String> =
                active_job_ids.iter().cloned().collect();
            known.extend(inner.persisted.keys().cloned());
            known.extend(inner.staging.keys().cloned());
            known.extend(inner.uploads.keys().cloned());
            (removed_jobs, removed_staging, known)
        };

        let mut cleaned_ids = Vec::with_capacity(expired_jobs.len() + expired_staging.len());
        for record in expired_jobs {
            cleaned_ids.push(record.job_id.clone());
            if let Some(wt) = record.worktree_dir.as_deref() {
                git::cleanup_remote_worktree(
                    path_env,
                    &record.repo_root,
                    wt,
                    record.worktree_branch.as_deref(),
                    record.incoming_ref.as_deref(),
                );
            } else if let Some(incoming) = record.incoming_ref.as_deref() {
                git::delete_incoming_ref(path_env, &record.repo_root, incoming);
            }
            if let Ok(dir) = self.job_dir(&record.job_id) {
                let _ = fs::remove_dir_all(dir);
            }
        }
        for staged in expired_staging {
            cleaned_ids.push(staged.job_id.clone());
            if let Some(incoming) = staged.incoming_ref.as_deref() {
                git::delete_incoming_ref(path_env, &staged.repo_root, incoming);
            }
            if let Ok(dir) = self.job_dir(&staged.job_id) {
                let _ = fs::remove_dir_all(dir);
            }
        }

        // Sweep orphaned job directories on disk that have neither active state nor valid staging.
        if let Some(root) = &self.root_dir
            && let Ok(entries) = fs::read_dir(root)
        {
            let now = now_epoch_sec();
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_dir() {
                    continue;
                }
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if known_ids.contains(&name) {
                    continue;
                }
                let path = entry.path();
                if path.join("state.json").exists() || path.join("staging.json").exists() {
                    continue;
                }
                let stale = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .is_none_or(|d| {
                        now.saturating_sub(d.as_secs()) >= self.policy.staging_ttl_secs
                    });
                if stale {
                    let _ = fs::remove_dir_all(&path);
                    cleaned_ids.push(name);
                }
            }
        }

        // Sweep orphaned refs/anulus/incoming/<job_id> refs in configured target repos.
        for repo_root in repo_roots {
            if let Ok(refs) = git::list_incoming_refs(path_env, repo_root) {
                for incoming_ref in refs {
                    let Some(job_id) = incoming_ref.strip_prefix("refs/anulus/incoming/") else {
                        continue;
                    };
                    if !known_ids.contains(job_id) {
                        git::delete_incoming_ref(path_env, repo_root, &incoming_ref);
                        cleaned_ids.push(job_id.to_owned());
                    }
                }
            }
        }

        cleaned_ids
    }

    pub(crate) fn receive_bundle_chunk(
        &self,
        path_env: Option<&OsStr>,
        chunk: BundleChunkUpload<'_>,
    ) -> Result<bool, HostError> {
        let BundleChunkUpload {
            job_id,
            repo_id,
            repo_root,
            chunk_index,
            total_chunks,
            data_base64,
            total_sha256,
        } = chunk;
        validate_job_id(job_id)?;
        if total_chunks == 0 || total_chunks > MAX_BUNDLE_CHUNKS || chunk_index >= total_chunks {
            return Err(HostError::invalid(
                "invalid git bundle chunk index or count",
            ));
        }
        if !is_lower_sha256(total_sha256) {
            return Err(HostError::invalid("invalid total_sha256 digest"));
        }
        let decoded = base64_decode(data_base64)
            .map_err(|msg| HostError::invalid(format!("invalid bundle base64: {msg}")))?;
        if decoded.len() > MAX_BUNDLE_CHUNK_BYTES {
            return Err(HostError::invalid("git bundle chunk exceeds 1 MiB limit"));
        }

        let job_dir = self.ensure_job_dir(job_id)?;
        let part_path = job_dir.join("incoming.bundle.part");
        let final_path = job_dir.join("incoming.bundle");

        let mut inner = self.inner.lock().unwrap();
        // Idempotent retry: if the bundle was already fully imported for this job + digest, acknowledge immediately.
        if let Some(staged) = inner.staging.get(job_id)
            && staged.incoming_ref.is_some()
            && staged.repo_id == repo_id
            && staged.total_sha256 == total_sha256
            && staged.total_chunks == total_chunks
        {
            return Ok(chunk_index + 1 == total_chunks);
        }

        if chunk_index == 0 {
            // Persist staging metadata BEFORE writing chunk 0 so interrupted uploads are tracked by GC.
            let pre_staging = PersistedStaging {
                job_id: job_id.to_owned(),
                repo_id: repo_id.to_owned(),
                repo_root: repo_root.to_path_buf(),
                total_chunks,
                next_chunk: 0,
                total_bytes: 0,
                total_sha256: total_sha256.to_owned(),
                incoming_ref: None,
                updated_at_epoch_sec: now_epoch_sec(),
            };
            write_staging_file(&job_dir, &pre_staging).map_err(HostError::operation)?;
            inner.staging.insert(job_id.to_owned(), pre_staging);

            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
                .open(&part_path)
                .map_err(HostError::operation)?;
            file.write_all(&decoded).map_err(HostError::operation)?;
            file.sync_all().map_err(HostError::operation)?;
            let staged = PersistedStaging {
                job_id: job_id.to_owned(),
                repo_id: repo_id.to_owned(),
                repo_root: repo_root.to_path_buf(),
                total_chunks,
                next_chunk: 1,
                total_bytes: decoded.len() as u64,
                total_sha256: total_sha256.to_owned(),
                incoming_ref: None,
                updated_at_epoch_sec: now_epoch_sec(),
            };
            write_staging_file(&job_dir, &staged).map_err(HostError::operation)?;
            inner.staging.insert(job_id.to_owned(), staged);
            inner.uploads.insert(
                job_id.to_owned(),
                BundleUploadState {
                    repo_id: repo_id.to_owned(),
                    repo_root: repo_root.to_path_buf(),
                    total_chunks,
                    next_chunk: 1,
                    total_bytes: decoded.len() as u64,
                    total_sha256: total_sha256.to_owned(),
                    part_path: part_path.clone(),
                },
            );
        } else {
            let Some(state) = inner.uploads.get_mut(job_id) else {
                return Err(HostError::invalid("bundle upload not started"));
            };
            if state.repo_id != repo_id
                || state.total_chunks != total_chunks
                || state.total_sha256 != total_sha256
                || state.next_chunk != chunk_index
            {
                let stale = state.part_path.clone();
                inner.uploads.remove(job_id);
                inner.staging.remove(job_id);
                let _ = fs::remove_file(stale);
                let _ = fs::remove_file(job_dir.join("staging.json"));
                return Err(HostError::invalid("git bundle chunk metadata mismatch"));
            }
            let new_total = state.total_bytes.saturating_add(decoded.len() as u64);
            if new_total > MAX_BUNDLE_TOTAL_BYTES {
                let stale = state.part_path.clone();
                inner.uploads.remove(job_id);
                inner.staging.remove(job_id);
                let _ = fs::remove_file(stale);
                let _ = fs::remove_file(job_dir.join("staging.json"));
                return Err(HostError::invalid(
                    "git bundle exceeds 64 MiB total size limit",
                ));
            }
            let mut file = OpenOptions::new()
                .append(true)
                .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
                .open(&state.part_path)
                .map_err(HostError::operation)?;
            file.write_all(&decoded).map_err(HostError::operation)?;
            file.sync_all().map_err(HostError::operation)?;
            state.total_bytes = new_total;
            state.next_chunk += 1;
            let next_chunk = state.next_chunk;
            if let Some(staged) = inner.staging.get_mut(job_id) {
                staged.total_bytes = new_total;
                staged.next_chunk = next_chunk;
                staged.updated_at_epoch_sec = now_epoch_sec();
                let _ = write_staging_file(&job_dir, staged);
            }
        }

        if chunk_index + 1 < total_chunks {
            return Ok(false);
        }

        let upload = inner.uploads.remove(job_id).expect("upload state present");
        drop(inner);

        let verify_and_import = (|| -> Result<String, HostError> {
            let actual_sha = sha256_file(&upload.part_path)?;
            if !bool::from(actual_sha.as_bytes().ct_eq(upload.total_sha256.as_bytes())) {
                return Err(HostError::invalid("uploaded git bundle SHA-256 mismatch"));
            }
            fs::rename(&upload.part_path, &final_path).map_err(HostError::operation)?;
            // Persist intended incoming_ref name BEFORE fetch so even a crash mid-fetch is tracked.
            let expected_ref = git::incoming_ref_name(job_id)?;
            {
                let mut inner = self.inner.lock().unwrap();
                if let Some(staged) = inner.staging.get_mut(job_id) {
                    staged.incoming_ref = Some(expected_ref);
                    staged.updated_at_epoch_sec = now_epoch_sec();
                    let _ = write_staging_file(&job_dir, staged);
                }
            }
            let (_oid, incoming_ref) =
                git::import_incoming_bundle(path_env, &upload.repo_root, &final_path, job_id)?;
            let _ = fs::remove_file(&final_path);
            Ok(incoming_ref)
        })();
        match verify_and_import {
            Ok(incoming_ref) => {
                let mut inner = self.inner.lock().unwrap();
                if let Some(staged) = inner.staging.get_mut(job_id) {
                    staged.incoming_ref = Some(incoming_ref.clone());
                    staged.updated_at_epoch_sec = now_epoch_sec();
                    let _ = write_staging_file(&job_dir, staged);
                }
                inner
                    .incoming_refs
                    .insert(job_id.to_owned(), (upload.repo_root, incoming_ref));
                Ok(true)
            }
            Err(error) => {
                let _ = fs::remove_file(&upload.part_path);
                let _ = fs::remove_file(&final_path);
                let _ = fs::remove_file(job_dir.join("staging.json"));
                self.inner.lock().unwrap().staging.remove(job_id);
                Err(error)
            }
        }
    }

    pub(crate) fn take_incoming_ref(&self, job_id: &str) -> Option<(PathBuf, String)> {
        let mut inner = self.inner.lock().unwrap();
        let taken = inner.incoming_refs.remove(job_id).or_else(|| {
            inner.staging.get(job_id).and_then(|s| {
                s.incoming_ref
                    .as_ref()
                    .map(|r| (s.repo_root.clone(), r.clone()))
            })
        });
        inner.staging.remove(job_id);
        taken
    }

    pub(crate) fn put_persisted(&self, record: PersistedRemoteJob) -> Result<(), HostError> {
        let dir = self.ensure_job_dir(&record.job_id)?;
        write_state_file(&dir, &record).map_err(HostError::operation)?;
        let _ = fs::remove_file(dir.join("staging.json"));
        let mut inner = self.inner.lock().unwrap();
        inner.staging.remove(&record.job_id);
        inner.uploads.remove(&record.job_id);
        inner.incoming_refs.remove(&record.job_id);
        inner.persisted.insert(record.job_id.clone(), record);
        Ok(())
    }

    pub(crate) fn get_persisted(&self, job_id: &str) -> Option<PersistedRemoteJob> {
        self.inner.lock().unwrap().persisted.get(job_id).cloned()
    }

    pub(crate) fn remove_persisted(&self, job_id: &str) -> Option<PersistedRemoteJob> {
        let mut inner = self.inner.lock().unwrap();
        inner.uploads.remove(job_id);
        inner.staging.remove(job_id);
        inner.incoming_refs.remove(job_id);
        inner.persisted.remove(job_id)
    }

    pub(crate) fn has_unacked_jobs(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        !inner.persisted.is_empty() || !inner.staging.is_empty() || !inner.uploads.is_empty()
    }

    pub(crate) fn read_result_bundle_chunk(
        &self,
        job_id: &str,
        chunk_index: u32,
    ) -> Result<RemoteBundleChunk, HostError> {
        let record = self
            .get_persisted(job_id)
            .ok_or_else(|| HostError::invalid(format!("unknown remote job: {job_id}")))?;
        let bundle_path = record
            .result_bundle_path
            .as_deref()
            .ok_or_else(|| HostError::invalid("remote job has no result bundle"))?;
        let result = record
            .result
            .as_ref()
            .ok_or_else(|| HostError::invalid("remote job has no finalized result"))?;
        let total_bytes = result.result_bundle_bytes;
        let total_sha256 = result
            .result_bundle_sha256
            .clone()
            .ok_or_else(|| HostError::operation("missing result bundle SHA-256"))?;
        let total_chunks = total_bytes.div_ceil(MAX_BUNDLE_CHUNK_BYTES as u64).max(1) as u32;
        if chunk_index >= total_chunks {
            return Err(HostError::invalid("result bundle chunk_index out of range"));
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
            .open(bundle_path)
            .map_err(HostError::operation)?;
        let offset = u64::from(chunk_index) * (MAX_BUNDLE_CHUNK_BYTES as u64);
        use std::io::Seek;
        file.seek(io::SeekFrom::Start(offset))
            .map_err(HostError::operation)?;
        let mut buf = vec![0u8; MAX_BUNDLE_CHUNK_BYTES];
        let mut read_total = 0usize;
        while read_total < buf.len() {
            match file.read(&mut buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(HostError::operation(err)),
            }
        }
        buf.truncate(read_total);
        Ok(RemoteBundleChunk {
            job_id: job_id.to_owned(),
            chunk_index,
            total_chunks,
            total_bytes,
            total_sha256,
            data_base64: base64_encode(&buf),
        })
    }

    pub(crate) fn cleanup_job_dir(&self, job_id: &str) {
        if let Ok(dir) = self.job_dir(job_id) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

pub(crate) fn validate_job_id(job_id: &str) -> Result<(), HostError> {
    if !identifier(job_id) {
        return Err(HostError::invalid("invalid remote job_id"));
    }
    Ok(())
}

pub(crate) fn is_lower_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(crate) fn verify_sha256_text(text: &str, expected: &str, label: &str) -> Result<(), HostError> {
    if !is_lower_sha256(expected) {
        return Err(HostError::invalid(format!("invalid {label} SHA-256")));
    }
    let actual = sha256_hex(text.as_bytes());
    if !bool::from(actual.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(HostError::invalid(format!("{label} SHA-256 mismatch")));
    }
    Ok(())
}

pub(crate) fn validate_single_filename(name: &str, label: &str) -> Result<String, HostError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(HostError::invalid(format!(
            "{label} must be a single filename"
        )));
    }
    let path = Path::new(trimmed);
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed.to_owned()),
        _ => Err(HostError::invalid(format!(
            "{label} must be a single filename"
        ))),
    }
}

pub(crate) fn validate_relative_evidence_path(rel: &str) -> Result<PathBuf, HostError> {
    if rel.is_empty() || rel.contains('\0') {
        return Err(HostError::invalid("invalid evidence relative path"));
    }
    let path = Path::new(rel);
    if path.is_absolute() {
        return Err(HostError::invalid("evidence path must be relative"));
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => clean.push(seg),
            _ => {
                return Err(HostError::invalid(
                    "evidence path contains forbidden segment",
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(HostError::invalid("evidence path must not be empty"));
    }
    Ok(clean)
}

pub(crate) fn collect_evidence_files(evidence_dir: &Path) -> Vec<RemoteEvidenceFile> {
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    collect_evidence_walk(evidence_dir, evidence_dir, &mut total_bytes, &mut files);
    files
}

fn collect_evidence_walk(
    root: &Path,
    dir: &Path,
    total_bytes: &mut u64,
    out: &mut Vec<RemoteEvidenceFile>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_evidence_walk(root, &path, total_bytes, out);
        } else if meta.is_file() {
            let size = meta.len();
            if *total_bytes + size > MAX_EVIDENCE_TOTAL_BYTES {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let Some(rel_str) = rel.to_str() else {
                continue;
            };
            let Ok(mut file) = OpenOptions::new()
                .read(true)
                .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
                .open(&path)
            else {
                continue;
            };
            let mut bytes = Vec::new();
            if io::Read::by_ref(&mut file)
                .take(MAX_EVIDENCE_TOTAL_BYTES.saturating_sub(*total_bytes) + 1)
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            if *total_bytes + bytes.len() as u64 > MAX_EVIDENCE_TOTAL_BYTES {
                continue;
            }
            *total_bytes += bytes.len() as u64;
            let sha256 = sha256_hex(&bytes);
            out.push(RemoteEvidenceFile {
                rel_path: rel_str.to_owned(),
                data_base64: base64_encode(&bytes),
                sha256,
            });
        }
    }
}

pub(crate) fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file requires a parent"))?;
    ensure_private_dir(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file requires a parent"))?;
    fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, HostError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)
        .map_err(HostError::operation)?;
    let mut bytes = Vec::new();
    io::Read::by_ref(&mut file)
        .take(MAX_BUNDLE_TOTAL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(HostError::operation)?;
    if bytes.len() as u64 > MAX_BUNDLE_TOTAL_BYTES {
        return Err(HostError::invalid("git bundle exceeds 64 MiB limit"));
    }
    Ok(sha256_hex(&bytes))
}

fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "remote job directory must be a real directory",
                ));
            }
            if (meta.permissions().mode() & 0o777) != 0o700 {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn write_state_file(dir: &Path, record: &PersistedRemoteJob) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    write_private_file_atomic(&dir.join("state.json"), &bytes)
}

fn read_state_file(path: &Path) -> io::Result<PersistedRemoteJob> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    let mut raw = Vec::new();
    file.take(MAX_BUNDLE_TOTAL_BYTES).read_to_end(&mut raw)?;
    serde_json::from_slice(&raw).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn write_staging_file(dir: &Path, staged: &PersistedStaging) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(staged)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    bytes.push(b'\n');
    write_private_file_atomic(&dir.join("staging.json"), &bytes)
}

fn read_staging_file(path: &Path) -> io::Result<PersistedStaging> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    let mut raw = Vec::new();
    file.take(MAX_TEXT_ARTIFACT_BYTES as u64)
        .read_to_end(&mut raw)?;
    serde_json::from_slice(&raw).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OriginRemoteStage {
    Starting,
    Running,
    Disconnected,
    Imported,
    PendingCancel,
    PreservedError,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PersistedOriginRemoteJob {
    pub job_id: String,
    pub session_id: String,
    pub caller_session: String,
    pub workspace: String,
    pub target: String,
    pub role: Role,
    pub task_id: String,
    pub brief_version: String,
    #[serde(with = "wire_tier")]
    pub tier: Tier,
    pub kind: DispatchKind,
    pub access_mode: AccessMode,
    pub cwd: PathBuf,
    pub repo_root: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_subdir: Option<String>,
    pub brief_path: PathBuf,
    pub report_path: PathBuf,
    pub verify_report_path: PathBuf,
    pub evidence_dir: PathBuf,
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_job_id: Option<String>,
    #[serde(default)]
    pub auto_verify: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub peer_id: String,
    pub base_commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_session_id: Option<String>,
    #[serde(default)]
    pub after_seq: u64,
    #[serde(default)]
    pub block_epoch: u64,
    pub stage: OriginRemoteStage,
    pub created_at_epoch_sec: u64,
    pub updated_at_epoch_sec: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// Durable origin-side index of in-flight, disconnected, imported-awaiting-ACK,
/// and pending-cancel cross-host jobs for post-disconnect and post-restart reconciliation.
pub(crate) struct OriginRemoteJobStore {
    root_dir: Option<PathBuf>,
    records: Mutex<BTreeMap<String, PersistedOriginRemoteJob>>,
}

impl OriginRemoteJobStore {
    pub(crate) fn open(data_dir: Option<&Path>) -> Result<Self, HostError> {
        let root_dir = data_dir.map(|dir| dir.join("daemon").join("origin-remote-jobs"));
        let mut records = BTreeMap::new();
        if let Some(root) = &root_dir {
            ensure_private_dir(root).map_err(HostError::operation)?;
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_symlink() || !ft.is_file() {
                        continue;
                    }
                    let path = entry.path();
                    if path.extension().and_then(OsStr::to_str) != Some("json") {
                        continue;
                    }
                    if let Ok(record) = read_origin_state_file(&path) {
                        records.insert(record.job_id.clone(), record);
                    }
                }
            }
        }
        Ok(Self {
            root_dir,
            records: Mutex::new(records),
        })
    }

    pub(crate) fn list(&self) -> Vec<PersistedOriginRemoteJob> {
        self.records.lock().unwrap().values().cloned().collect()
    }

    pub(crate) fn put(&self, record: PersistedOriginRemoteJob) -> Result<(), HostError> {
        validate_job_id(&record.job_id)?;
        if let Some(root) = &self.root_dir {
            let mut bytes = serde_json::to_vec(&record).map_err(HostError::operation)?;
            bytes.push(b'\n');
            write_private_file_atomic(&root.join(format!("{}.json", record.job_id)), &bytes)
                .map_err(HostError::operation)?;
        }
        self.records
            .lock()
            .unwrap()
            .insert(record.job_id.clone(), record);
        Ok(())
    }

    pub(crate) fn update(
        &self,
        job_id: &str,
        mutate: impl FnOnce(&mut PersistedOriginRemoteJob),
    ) -> Result<(), HostError> {
        let updated = {
            let mut records = self.records.lock().unwrap();
            let Some(rec) = records.get_mut(job_id) else {
                return Ok(());
            };
            mutate(rec);
            rec.updated_at_epoch_sec = now_epoch_sec();
            rec.clone()
        };
        self.put(updated)
    }

    pub(crate) fn remove(&self, job_id: &str) {
        self.records.lock().unwrap().remove(job_id);
        if let Some(root) = &self.root_dir
            && validate_job_id(job_id).is_ok()
        {
            let _ = fs::remove_file(root.join(format!("{job_id}.json")));
        }
    }

    pub(crate) fn has_active_outbound(&self) -> bool {
        self.records.lock().unwrap().values().any(|rec| {
            matches!(
                rec.stage,
                OriginRemoteStage::Starting
                    | OriginRemoteStage::Running
                    | OriginRemoteStage::Disconnected
                    | OriginRemoteStage::Imported
                    | OriginRemoteStage::PendingCancel
            )
        })
    }
}

fn read_origin_state_file(path: &Path) -> io::Result<PersistedOriginRemoteJob> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    let mut raw = Vec::new();
    file.take(MAX_TEXT_ARTIFACT_BYTES as u64)
        .read_to_end(&mut raw)?;
    serde_json::from_slice(&raw).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

mod wire_tier {
    use crate::ledger::Tier;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(tier: &Tier, serializer: S) -> Result<S::Ok, S::Error> {
        let name = match tier {
            Tier::Light => "light",
            Tier::Standard => "standard",
            Tier::Strict => "strict",
        };
        serializer.serialize_str(name)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tier, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "light" => Ok(Tier::Light),
            "standard" => Ok(Tier::Standard),
            "strict" => Ok(Tier::Strict),
            other => Err(serde::de::Error::custom(format!("unknown tier: {other}"))),
        }
    }
}

pub(crate) fn now_epoch_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// RFC 4648 standard base64 encoder with `=` padding (zero external dependencies).
pub(crate) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0u32, u32::from);
        let b2 = chunk.get(2).copied().map_or(0u32, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Strict RFC 4648 standard base64 decoder (zero external dependencies).
pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("length must be a multiple of 4".into());
    }
    let decode_val = |byte: u8| -> Result<u8, String> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid base64 character".into()),
        }
    };
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let num_chunks = bytes.len() / 4;
    for (idx, chunk) in bytes.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == num_chunks;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        if (pad1 || pad2) && !is_last {
            return Err("unexpected padding before end".into());
        }
        if pad1 && !pad2 {
            return Err("invalid base64 padding".into());
        }
        let v0 = decode_val(chunk[0])?;
        let v1 = decode_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if !pad1 {
            let v2 = decode_val(chunk[2])?;
            out.push((v1 << 4) | (v2 >> 2));
            if !pad2 {
                let v3 = decode_val(chunk[3])?;
                out.push((v2 << 6) | v3);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_rejects_malformed_input() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0, 1, 2, 253, 254, 255],
        ] {
            let encoded = base64_encode(sample);
            let decoded = base64_decode(&encoded).unwrap();
            assert_eq!(decoded, sample);
        }
        for bad in ["a", "ab=", "==== ", "a===", "AA=A", "AA==AAAA"] {
            assert!(base64_decode(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn filename_and_evidence_path_validation() {
        assert_eq!(
            validate_single_filename("TASK-01-v1.md", "brief").unwrap(),
            "TASK-01-v1.md"
        );
        for bad in ["", "../a.md", "dir/a.md", "/abs.md", "a\\b.md", ".."] {
            assert!(validate_single_filename(bad, "brief").is_err());
        }
        assert!(validate_relative_evidence_path("sub/log.txt").is_ok());
        for bad in ["", "/abs", "../escape", "sub/../escape"] {
            assert!(validate_relative_evidence_path(bad).is_err());
        }
    }
}
