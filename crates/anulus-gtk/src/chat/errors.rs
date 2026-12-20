use crate::i18n::{Key, text};
use anulus_core::agent::{ErrorCode, RuntimeError};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalizedError {
    pub message: &'static str,
    pub technical_detail: String,
    pub retryable: bool,
}

pub fn localize_runtime_error(error: &RuntimeError) -> LocalizedError {
    let (key, retryable) = match error.code {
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
    };
    LocalizedError {
        message: text(key),
        technical_detail: crate::worker::sanitize_credentials_in_error(error.to_string()),
        retryable,
    }
}

pub fn localize_host_error(raw: &str) -> LocalizedError {
    let lower = raw.to_ascii_lowercase();
    let (key, retryable) = if lower.contains("spawnfailed")
        || lower.contains("executable not found")
        || lower.contains("no such file or directory")
    {
        (Key::ChatErrSpawnFailed, true)
    } else if lower.contains("transportclosed")
        || lower.contains("no longer active")
        || lower.contains("is closing")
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
    } else if lower.contains("queuefull") || lower.contains("full inbox") {
        (Key::ChatErrQueueFull, false)
    } else if lower.contains("invalidinput") || lower.contains("invalid protocol input") {
        (Key::ChatErrInvalidInput, false)
    } else if lower.contains("approvalexpired") || lower.contains("approval is no longer pending") {
        (Key::ChatErrApprovalExpired, false)
    } else {
        (Key::ChatErrGeneric, true)
    };
    LocalizedError {
        message: text(key),
        technical_detail: crate::worker::sanitize_credentials_in_error(raw.to_owned()),
        retryable,
    }
}
