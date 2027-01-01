//! Protocol permission, locking, dispatch version, call-chain, and retry checks.

use crate::{
    Role,
    ledger::{AccessMode, ReasonCode},
    paths::resolve_under,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt, fs, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    ErrUnauthorized,
    ErrRoleForbidden,
    ErrCycleDetected,
    ErrMaxDepth,
    ErrWorkspaceLocked,
    ErrDirtyWorktree,
    ErrBriefVersionConflict,
    ErrRetryLimit,
    ErrHumanGateRequired,
}

#[derive(Debug, Eq, PartialEq, Serialize, thiserror::Error)]
#[error("{error_code:?}: {message}")]
pub struct GuardrailError {
    ok: bool,
    pub error_code: ErrorCode,
    pub message: String,
    #[serde(skip)]
    pub next_brief_version: Option<BriefVersion>,
}

impl GuardrailError {
    pub fn new(error_code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error_code,
            message: message.into(),
            next_brief_version: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    AnulusDispatch,
    AnulusReply,
    AnulusRecordEvent,
    AnulusHandoff,
    AnulusReportOutcome,
    AnulusStatus,
    AnulusAckReceipt,
    AnulusOpenSession,
}

pub fn check_permission(role: Role, tool: Tool) -> Result<(), GuardrailError> {
    use Tool::*;
    let allowed = match role {
        Role::L1 => matches!(tool, AnulusStatus | AnulusOpenSession),
        Role::L2Interactive => !matches!(tool, AnulusReportOutcome | AnulusOpenSession),
        Role::L2Handoff => matches!(
            tool,
            AnulusDispatch | AnulusReply | AnulusRecordEvent | AnulusReportOutcome | AnulusStatus
        ),
        Role::L3 | Role::Verify => matches!(tool, AnulusReportOutcome | AnulusStatus),
    };
    if allowed {
        Ok(())
    } else {
        Err(GuardrailError::new(
            ErrorCode::ErrRoleForbidden,
            format!("{role} cannot call {tool:?}"),
        ))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    Delivered,
    GapBlocked,
    ExternalBlocked,
    Passed,
    Rework,
    NeedsHuman,
    Escalated,
    Failed,
}

pub fn validate_outcome(
    role: Role,
    status: OutcomeStatus,
    reason: Option<ReasonCode>,
) -> Result<(), GuardrailError> {
    use OutcomeStatus::*;
    use ReasonCode as Reason;
    check_permission(role, Tool::AnulusReportOutcome)?;
    let valid_status = match role {
        Role::L3 => matches!(status, Delivered | GapBlocked | ExternalBlocked | Failed),
        Role::Verify => matches!(status, Passed | Rework | NeedsHuman | Failed),
        Role::L2Handoff => matches!(status, Delivered | Escalated | Failed),
        _ => false,
    };
    let valid_reason = match status {
        Delivered | Passed => reason == Some(Reason::Ok),
        GapBlocked => matches!(reason, Some(Reason::SpecGap | Reason::WhitelistGap)),
        ExternalBlocked => reason == Some(Reason::ExternalDep),
        Rework => matches!(
            reason,
            Some(Reason::TechBug | Reason::SpecGap | Reason::EnvIssue)
        ),
        NeedsHuman => reason == Some(Reason::HumanGate),
        Escalated | Failed => matches!(reason, Some(reason) if reason != Reason::Ok),
    };
    if valid_status && valid_reason {
        Ok(())
    } else {
        let code = if valid_status && status == NeedsHuman {
            ErrorCode::ErrHumanGateRequired
        } else {
            ErrorCode::ErrRoleForbidden
        };
        Err(GuardrailError::new(
            code,
            format!("invalid outcome for {role}: {status:?}, {reason:?}"),
        ))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WorkspaceLock {
    pub path: PathBuf,
    pub job_id: String,
    pub role: Role,
    pub access_mode: AccessMode,
}

/// The host shares this table across sessions. A mutable borrow covers the
/// conflict check and insertion as one operation.
#[derive(Debug, Default)]
pub struct WorkspaceLockTable {
    by_job: BTreeMap<String, WorkspaceLock>,
}

impl WorkspaceLockTable {
    pub fn acquire(
        &mut self,
        path: &Path,
        job_id: &str,
        role: Role,
        requested: AccessMode,
    ) -> Result<AccessMode, GuardrailError> {
        let error = |message| GuardrailError::new(ErrorCode::ErrWorkspaceLocked, message);
        let path = path
            .canonicalize()
            .map_err(|cause| error(format!("cannot resolve {}: {cause}", path.display())))?;
        if !path.is_dir() {
            return Err(error(format!(
                "{} is not an execution directory",
                path.display()
            )));
        }
        if job_id.trim().is_empty() || self.by_job.contains_key(job_id) {
            return Err(error(format!(
                "empty or already registered job ID: {job_id}"
            )));
        }
        let access_mode = if role == Role::Verify {
            AccessMode::ReadOnly
        } else {
            requested
        };
        for lock in self.by_job.values() {
            let overlaps = path.starts_with(&lock.path) || lock.path.starts_with(&path);
            if overlaps
                && (access_mode == AccessMode::Write || lock.access_mode == AccessMode::Write)
            {
                return Err(error(format!(
                    "{} is locked by {}",
                    path.display(),
                    lock.job_id
                )));
            }
        }
        self.by_job.insert(
            job_id.into(),
            WorkspaceLock {
                path,
                job_id: job_id.into(),
                role,
                access_mode,
            },
        );
        Ok(access_mode)
    }

    pub fn release(&mut self, job_id: &str) -> Option<WorkspaceLock> {
        self.by_job.remove(job_id)
    }

    /// Stable, global snapshot ordered by job ID.
    pub fn snapshot(&self) -> Vec<WorkspaceLock> {
        self.by_job.values().cloned().collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct BriefVersion(NonZeroU64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("expected a canonical v<positive integer> brief version")]
pub struct InvalidBriefVersion;

impl BriefVersion {
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl FromStr for BriefVersion {
    type Err = InvalidBriefVersion;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let number = value.strip_prefix('v').ok_or(InvalidBriefVersion)?;
        if number.starts_with('0') || !number.bytes().all(|digit| digit.is_ascii_digit()) {
            return Err(InvalidBriefVersion);
        }
        number
            .parse::<NonZeroU64>()
            .map(Self)
            .map_err(|_| InvalidBriefVersion)
    }
}

impl fmt::Display for BriefVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "v{}", self.0)
    }
}

impl TryFrom<String> for BriefVersion {
    type Error = InvalidBriefVersion;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<BriefVersion> for String {
    fn from(version: BriefVersion) -> Self {
        version.to_string()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchKind {
    Initial,
    Rework,
    Verify,
}

/// Read a task brief and check its minimum body without modifying the file.
pub fn validate_brief_document(path: &Path, role: Role, kind: DispatchKind) -> Result<(), String> {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Err("brief must be an existing regular file".into());
    }
    let text = fs::read_to_string(path).map_err(|error| match error.kind() {
        io::ErrorKind::InvalidData => "brief must be valid UTF-8",
        io::ErrorKind::NotFound => "brief must be an existing regular file",
        _ => "brief could not be read",
    })?;
    validate_brief_body(&text, role, kind)
}

fn validate_brief_body(text: &str, role: Role, kind: DispatchKind) -> Result<(), String> {
    let mut lines = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .skip_while(|line| is_brief_header(line));
    let first = lines.next().ok_or("empty brief body")?;
    let lines = std::iter::once(first).chain(lines).collect::<Vec<_>>();
    let mut body = lines.iter().copied().peekable();
    let only_headings = std::iter::from_fn(|| {
        let line = body.next()?;
        let text = line.trim_start_matches('#');
        let hashes = line.len() - text.len();
        if (1..=6).contains(&hashes) && (text.is_empty() || text.starts_with(char::is_whitespace)) {
            return Some(true);
        }
        let setext = body.next_if(|next| {
            next.bytes().all(|byte| byte == b'=') || next.bytes().all(|byte| byte == b'-')
        });
        Some(setext.is_some())
    })
    .all(|heading| heading);
    if only_headings {
        return Err("empty brief body (headings only)".into());
    }
    if role != Role::L3 {
        return Ok(());
    }
    let required: &[(&str, &[&str])] = match kind {
        DispatchKind::Initial => &[
            (
                "missing scope/deliverables/whitelist",
                &[
                    "白名单",
                    "可改",
                    "交付物",
                    "范围",
                    "允许修改",
                    "whitelist",
                    "deliverable",
                    "editable",
                    "scope",
                ],
            ),
            (
                "missing acceptance criteria",
                &["a1", "r1", "验收", "acceptance", "verification", "criteria"],
            ),
        ],
        DispatchKind::Rework => &[
            (
                "missing rework gap/repro",
                &[
                    "差距",
                    "阻断",
                    "缺陷",
                    "复现",
                    "修复",
                    "返工",
                    "gap",
                    "rework",
                    "repro",
                    "fix",
                    "fixes",
                    "fixed",
                    "fixing",
                    "defect",
                    "issue",
                    "issues",
                    "gaps",
                    "reproduce",
                    "reproduced",
                    "reproduction",
                    "reproducing",
                ],
            ),
            (
                "missing re-verification criteria",
                &[
                    "重验",
                    "验收",
                    "继承",
                    "r1",
                    "a1",
                    "verify",
                    "acceptance",
                    "inherit",
                    "regression",
                ],
            ),
        ],
        DispatchKind::Verify => &[],
    };
    let body = lines.join("\n").to_ascii_lowercase();
    let missing: Vec<_> = required
        .iter()
        .filter(|(_, keywords)| {
            !keywords.iter().any(|word| {
                if word.is_ascii() && word.len() <= 5 {
                    body.match_indices(word).any(|(start, text)| {
                        (start == 0 || !body.as_bytes()[start - 1].is_ascii_alphanumeric())
                            && body
                                .as_bytes()
                                .get(start + text.len())
                                .is_none_or(|next| !next.is_ascii_alphanumeric())
                    })
                } else {
                    body.contains(word)
                }
            })
        })
        .map(|(message, _)| *message)
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join("; "))
    }
}

fn is_brief_header(line: &str) -> bool {
    let Some(line) = line.strip_prefix("> ") else {
        return false;
    };
    let mut fields = line.split(" · ");
    matches!(
        (fields.next(), fields.next(), fields.next(), fields.next(), fields.next()),
        (Some(task), Some(version), Some(tier), Some(date), None)
            if crate::paths::identifier(task)
                && version.parse::<BriefVersion>().is_ok()
                && !tier.trim().is_empty()
                && date.len() == 10
                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
    )
}

#[derive(Clone, Copy, Debug)]
pub struct DispatchRecord<'a> {
    pub kind: DispatchKind,
    pub version: BriefVersion,
    pub batch_id: Option<&'a str>,
    pub report_path: &'a Path,
}

#[derive(Clone, Copy, Debug)]
pub struct DispatchRequest<'a> {
    pub kind: DispatchKind,
    pub version: &'a str,
    pub batch_id: Option<&'a str>,
    pub report_path: &'a Path,
}

/// History belongs to a single logical task. Supply the pending version from
/// the task state for verification, and retain historical report paths.
pub fn validate_brief_version(
    request: DispatchRequest<'_>,
    history: &[DispatchRecord<'_>],
    pending_verify: Option<BriefVersion>,
    report_root: &Path,
) -> Result<BriefVersion, GuardrailError> {
    let latest = history.iter().map(|record| record.version).max();
    let next = match request.kind {
        DispatchKind::Verify => pending_verify.filter(|pending| Some(*pending) == latest),
        _ => latest.map_or(Some(BriefVersion::FIRST), BriefVersion::next),
    };
    let conflict = |message: &str| {
        let message = match next {
            Some(next) => format!("{message}; next legal brief version: {next}"),
            None => format!("{message}; no next legal brief version for this dispatch"),
        };
        let mut error = GuardrailError::new(ErrorCode::ErrBriefVersionConflict, message);
        error.next_brief_version = next;
        error
    };
    let version = request
        .version
        .parse()
        .map_err(|_| conflict("invalid brief version"))?;
    if request
        .batch_id
        .is_some_and(|batch| batch.trim().is_empty())
    {
        return Err(conflict("batch ID is empty"));
    }
    let current_batch = Some(version) == latest
        && request.batch_id.is_some()
        && history.iter().any(|record| {
            record.version == version
                && record.kind == request.kind
                && record.batch_id == request.batch_id
        });
    let permissible = match request.kind {
        DispatchKind::Initial => {
            version == BriefVersion::FIRST && (latest.is_none() || current_batch)
        }
        DispatchKind::Rework => latest.is_some() && (Some(version) == next || current_batch),
        DispatchKind::Verify => {
            Some(version) == next
                && (current_batch
                    || !history.iter().any(|record| {
                        record.kind == DispatchKind::Verify && record.version == version
                    }))
        }
    };
    if !permissible {
        return Err(conflict("brief version conflicts with dispatch history"));
    }

    let report = resolve_under(report_root, request.report_path)
        .map_err(|_| conflict("invalid or out-of-root report path"))?;
    if report == report_root || report.is_dir() {
        return Err(conflict("report path must name a file"));
    }
    for record in history {
        let existing = resolve_under(report_root, record.report_path)
            .map_err(|_| conflict("invalid historical report path"))?;
        if report == existing {
            return Err(conflict("report path is already reserved"));
        }
    }
    Ok(version)
}

/// The service-supplied chain includes the caller's workspace.
pub fn validate_call_chain(
    caller: Role,
    chain: &[impl AsRef<str>],
    target_workspace: &str,
) -> Result<(), GuardrailError> {
    if !matches!(caller, Role::L2Interactive | Role::L2Handoff) || chain.len() >= 3 {
        return Err(GuardrailError::new(
            ErrorCode::ErrMaxDepth,
            "caller cannot extend the dispatch chain",
        ));
    }
    if target_workspace.trim().is_empty() {
        return Err(GuardrailError::new(
            ErrorCode::ErrCycleDetected,
            "target workspace is empty",
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    if chain.iter().any(|hop| !seen.insert(hop.as_ref())) || seen.contains(target_workspace) {
        return Err(GuardrailError::new(
            ErrorCode::ErrCycleDetected,
            format!("loop in call chain targeting {target_workspace}"),
        ));
    }
    Ok(())
}

/// Check before taking another retry. The count is the number already used.
pub fn check_retry_limit(
    caller: Role,
    retries_used: u32,
    interactive_limit: u32,
    handoff_limit: u32,
) -> Result<(), GuardrailError> {
    let limit = match caller {
        Role::L2Interactive => interactive_limit,
        Role::L2Handoff => handoff_limit,
        _ => {
            return Err(GuardrailError::new(
                ErrorCode::ErrRoleForbidden,
                format!("{caller} cannot retry a dispatch"),
            ));
        }
    };
    if retries_used >= limit {
        return Err(GuardrailError::new(
            ErrorCode::ErrRetryLimit,
            format!("{caller} has used its {limit} allowed retries"),
        ));
    }
    Ok(())
}
