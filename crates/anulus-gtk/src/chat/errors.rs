use crate::i18n::{Key, text};
use anulus_core::{
    agent::{ErrorCode, RuntimeError},
    orchestrator::RuntimeOutputFilter,
};

const INLINE_DETAIL_MAX_CHARS: usize = 160;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalizedError {
    pub message: &'static str,
    pub inline_detail: Option<String>,
    pub technical_detail: String,
    pub retryable: bool,
}

impl LocalizedError {
    pub fn display_text(&self) -> String {
        match self
            .inline_detail
            .as_deref()
            .map(str::trim)
            .filter(|detail| !detail.is_empty())
        {
            Some(detail) => format!("{} · {detail}", self.message),
            None => self.message.to_owned(),
        }
    }
}

pub fn sanitize_detail_summary(
    raw: Option<&str>,
    filter: Option<&RuntimeOutputFilter>,
) -> Option<String> {
    let raw = raw?;
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let filtered = match filter {
        Some(filter) => filter.text(collapsed),
        None => collapsed,
    };
    let redacted = crate::worker::sanitize_credentials_in_error(filtered);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() > INLINE_DETAIL_MAX_CHARS {
        let mut prefix: String = trimmed.chars().take(INLINE_DETAIL_MAX_CHARS - 1).collect();
        prefix.push('…');
        Some(prefix)
    } else {
        Some(trimmed.to_owned())
    }
}

pub fn localize_runtime_error_with_filter(
    error: &RuntimeError,
    filter: Option<&RuntimeOutputFilter>,
) -> LocalizedError {
    let (key, retryable) = if error.stage.eq_ignore_ascii_case("auth_required")
        || error
            .detail
            .as_deref()
            .is_some_and(|detail| detail.to_ascii_lowercase().contains("auth_required"))
    {
        (Key::ChatErrAuthRequired, false)
    } else if error.stage == "codex_network" {
        (Key::ChatErrNetwork, true)
    } else {
        match error.code {
            ErrorCode::SpawnFailed => (Key::ChatErrSpawnFailed, true),
            ErrorCode::TransportClosed => (Key::ChatErrTransportClosed, true),
            ErrorCode::Timeout => (Key::ChatErrTimeout, true),
            ErrorCode::ResumeUnavailable => (Key::ChatErrResumeUnavailable, true),
            ErrorCode::TurnBusy => (Key::ChatErrTurnBusy, false),
            ErrorCode::UnsupportedCapability => (Key::ChatErrUnsupportedCapability, false),
            ErrorCode::ProtocolError | ErrorCode::InvalidFrame => (Key::ChatErrProtocol, true),
            ErrorCode::InvalidConfig => (Key::ChatErrInvalidConfig, true),
            ErrorCode::InvalidInput => (Key::ChatErrInvalidInput, false),
            ErrorCode::QueueFull => (Key::ChatErrQueueFull, false),
            ErrorCode::ApprovalExpired => (Key::ChatErrApprovalExpired, false),
        }
    };
    let raw_full = error.to_string();
    let filtered_full = match filter {
        Some(filter) => filter.text(raw_full),
        None => raw_full,
    };
    LocalizedError {
        message: text(key),
        inline_detail: sanitize_detail_summary(error.detail.as_deref(), filter),
        technical_detail: crate::worker::sanitize_credentials_in_error(filtered_full),
        retryable,
    }
}

#[cfg(test)]
pub fn localize_runtime_error(error: &RuntimeError) -> LocalizedError {
    localize_runtime_error_with_filter(error, None)
}

pub fn localize_host_error_with_filter(
    raw: &str,
    filter: Option<&RuntimeOutputFilter>,
) -> LocalizedError {
    let lower = raw.to_ascii_lowercase();
    let compact = lower.replace('_', "");
    let (key, retryable) = if lower.contains("auth_required") {
        (Key::ChatErrAuthRequired, false)
    } else if lower.contains("has an active session, job, or directory lock") {
        (Key::ChatErrReloadActiveWorkspace, false)
    } else if compact.contains("errworkspacelocked") {
        (Key::ChatErrWorkspaceLocked, false)
    } else if compact.contains("errdirtyworktree") {
        (Key::ChatErrDirtyWorktree, false)
    } else if compact.contains("errroleforbidden") {
        (Key::ChatErrRoleForbidden, false)
    } else if compact.contains("errhumangaterequired") {
        (Key::ChatErrHumanGateRequired, false)
    } else if compact.contains("errunauthorized") {
        (Key::ChatErrUnauthorized, false)
    } else if compact.contains("errretrylimit") {
        (Key::ChatErrRetryLimit, false)
    } else if compact.contains("errcycledetected") {
        (Key::ChatErrCycleDetected, false)
    } else if compact.contains("errmaxdepth") {
        (Key::ChatErrMaxDepth, false)
    } else if compact.contains("errbriefversionconflict") {
        (Key::ChatErrBriefVersionConflict, false)
    } else if lower.contains("missing engine")
        || lower.contains("unknown engine")
        || lower.contains("is not configured")
        || lower.contains("no longer configured")
    {
        (Key::ChatHistoryResumeMissingEngineError, false)
    } else if lower.contains("exceeds 128 kib") || lower.contains("exceeds 128") {
        (Key::ChatErrMessageTooLong, false)
    } else if lower.contains("queuefull") || lower.contains("full inbox") {
        (Key::ChatErrQueueFull, false)
    } else if lower.contains("invalidinput") || lower.contains("invalid protocol input") {
        (Key::ChatErrInvalidInput, false)
    } else if lower.contains("codex_network")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("network is unreachable")
        || lower.contains("failed to lookup address")
        || lower.contains("proxy connect")
        || lower.contains("tls handshake")
    {
        (Key::ChatErrNetwork, true)
    } else if lower.contains("spawnfailed")
        || lower.contains("executable not found")
        || lower.contains("no such file or directory")
    {
        (Key::ChatErrSpawnFailed, true)
    } else if lower.contains("transportclosed")
        || lower.contains("no longer active")
        || lower.contains("is closing")
        || lower.contains("host is closed")
    {
        (Key::ChatErrTransportClosed, true)
    } else if lower.contains("timeout") {
        (Key::ChatErrTimeout, true)
    } else if lower.contains("resumeunavailable") || lower.contains("external session id") {
        (Key::ChatErrResumeUnavailable, true)
    } else if lower.contains("turnbusy") {
        (Key::ChatErrTurnBusy, false)
    } else if lower.contains("unsupportedcapability")
        || lower.contains("read-only session permission")
        || lower.contains("approval policy is set to never")
    {
        (Key::ChatErrUnsupportedCapability, false)
    } else if lower.contains("protocolerror") || lower.contains("invalidframe") {
        (Key::ChatErrProtocol, true)
    } else if lower.contains("invalidconfig") || lower.contains("not ready") {
        (Key::ChatErrInvalidConfig, true)
    } else if lower.contains("approvalexpired") || lower.contains("approval is no longer pending") {
        (Key::ChatErrApprovalExpired, false)
    } else {
        (Key::ChatErrGeneric, true)
    };
    let filtered = match filter {
        Some(filter) => filter.text(raw.to_owned()),
        None => raw.to_owned(),
    };
    LocalizedError {
        message: text(key),
        inline_detail: None,
        technical_detail: crate::worker::sanitize_credentials_in_error(filtered),
        retryable,
    }
}

#[cfg(test)]
pub fn localize_host_error(raw: &str) -> LocalizedError {
    localize_host_error_with_filter(raw, None)
}
