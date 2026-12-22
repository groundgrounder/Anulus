import AnulusCore
import Foundation

/// Humanized, secret-free error presentation for protocol runtime and host FFI failures.
public struct LocalizedSessionError: Equatable, Sendable {
    public let message: String
    public let retryable: Bool

    public init(message: String, retryable: Bool) {
        self.message = message
        self.retryable = retryable
    }
}

public enum ErrorLocalizer {
    public static func localizeProtocolError(
        code: String, stage: String? = nil, detail: String? = nil
    ) -> LocalizedSessionError {
        if let detailLower = detail?.lowercased(), detailLower.contains("auth_required") {
            return LocalizedSessionError(
                message: L10n.string("error.auth_required"),
                retryable: false
            )
        }
        let normalized = code.trimmingCharacters(in: .whitespacesAndNewlines)
        let base: LocalizedSessionError
        switch (stage, normalized) {
        case ("codex_network", _):
            base = LocalizedSessionError(message: L10n.string("error.codex_network"), retryable: true)
        case (_, "SpawnFailed"):
            base = LocalizedSessionError(
                message: L10n.string("error.spawn_failed"),
                retryable: true
            )
        case (_, "TransportClosed"):
            base = LocalizedSessionError(
                message: L10n.string("error.transport_closed"),
                retryable: true
            )
        case (_, "Timeout"):
            base = LocalizedSessionError(
                message: L10n.string("error.timeout"),
                retryable: true
            )
        case (_, "ResumeUnavailable"):
            base = LocalizedSessionError(
                message: L10n.string("error.resume_unavailable"),
                retryable: true
            )
        case (_, "TurnBusy"):
            base = LocalizedSessionError(
                message: L10n.string("error.turn_busy"),
                retryable: false
            )
        case (_, "UnsupportedCapability"):
            base = LocalizedSessionError(
                message: L10n.string("error.unsupported_capability"),
                retryable: false
            )
        case (_, "ProtocolError"), (_, "InvalidFrame"):
            base = LocalizedSessionError(
                message: L10n.string("error.protocol"),
                retryable: true
            )
        case (_, "InvalidConfig"):
            base = LocalizedSessionError(
                message: L10n.string("error.invalid_config"),
                retryable: true
            )
        case (_, "InvalidInput"):
            base = LocalizedSessionError(
                message: L10n.string("error.invalid_input"),
                retryable: false
            )
        case (_, "QueueFull"):
            base = LocalizedSessionError(
                message: L10n.string("error.queue_full"),
                retryable: false
            )
        case (_, "ApprovalExpired"):
            base = LocalizedSessionError(
                message: L10n.string("error.approval_expired"),
                retryable: false
            )
        default:
            base = LocalizedSessionError(
                message: L10n.string("error.generic"),
                retryable: true
            )
        }
        guard let sanitized = sanitizeDetail(detail) else {
            return base
        }
        return LocalizedSessionError(
            message: "\(base.message) · \(sanitized)",
            retryable: base.retryable
        )
    }

    public nonisolated static func sanitizeDetail(_ raw: String?) -> String? {
        guard let raw else { return nil }
        let collapsed = raw
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
        guard !collapsed.isEmpty else { return nil }

        var redacted = collapsed
        let patterns: [(String, String)] = [
            (#"ANULUS_[A-Z0-9_]*=[^\s,;]+"#, "[REDACTED]"),
            (#"(?i)(?:authorization\s*:\s*bearer|bearer)\s+[A-Za-z0-9._~+/=-]+"#, "Bearer [REDACTED]"),
            (#"([a-zA-Z][a-zA-Z0-9+.-]*://)[^/\s:@]+:[^/\s@]+@"#, "$1[REDACTED]@"),
            (#"(?i)\b(api[_-]?key|access[_-]?token|session[_-]?token|password|secret)\s*([:=])\s*[^\s,;\"']+"#, "$1$2[REDACTED]"),
        ]
        for (pattern, template) in patterns {
            if let regex = try? NSRegularExpression(pattern: pattern) {
                let range = NSRange(location: 0, length: (redacted as NSString).length)
                redacted = regex.stringByReplacingMatches(in: redacted, range: range, withTemplate: template)
            }
        }
        let maxLen = 280
        if redacted.count > maxLen {
            return String(redacted.prefix(maxLen - 1)) + "…"
        }
        return redacted
    }

    public static func localizeHostError(_ error: Error) -> LocalizedSessionError {
        if let ffiError = error as? AnulusFfiError {
            switch ffiError {
            case let .Guardrail(code, _, _):
                return localizeGuardrailCode(code)
            case let .Invalid(message):
                return localizeRawHostError(message)
            case let .Operation(message):
                return localizeRawHostError(message)
            case .Closed:
                return LocalizedSessionError(
                    message: L10n.string("error.transport_closed"),
                    retryable: true
                )
            }
        }
        return localizeRawHostError(error.localizedDescription)
    }

    public static func localizeGuardrailCode(_ code: String) -> LocalizedSessionError {
        switch code {
        case "ERR_WORKSPACE_LOCKED":
            return LocalizedSessionError(
                message: L10n.string("error.workspace_locked"),
                retryable: false
            )
        case "ERR_DIRTY_WORKTREE":
            return LocalizedSessionError(
                message: L10n.string("error.dirty_worktree"),
                retryable: false
            )
        case "ERR_ROLE_FORBIDDEN":
            return LocalizedSessionError(
                message: L10n.string("error.role_forbidden"),
                retryable: false
            )
        case "ERR_HUMAN_GATE_REQUIRED":
            return LocalizedSessionError(
                message: L10n.string("error.human_gate_required"),
                retryable: false
            )
        default:
            return LocalizedSessionError(
                message: L10n.string("error.generic"),
                retryable: false
            )
        }
    }

    public static func localizeRawHostError(_ raw: String) -> LocalizedSessionError {
        let lower = raw.lowercased()
        if lower.contains("auth_required") {
            return LocalizedSessionError(message: L10n.string("error.auth_required"), retryable: false)
        }
        if lower.contains("config_path") || lower.contains("host_id") {
            return LocalizedSessionError(message: L10n.string("error.startup_config"), retryable: false)
        }
        if lower.contains("invalid proxy_toml") {
            return LocalizedSessionError(message: L10n.string("settings.error.proxy_toml"), retryable: false)
        }
        if lower.contains("changed on disk") || lower.contains("configuration conflict") {
            return LocalizedSessionError(message: L10n.string("settings.error.disk_conflict"), retryable: false)
        }
        if lower.contains("has an active session, job, or directory lock") {
            return LocalizedSessionError(message: L10n.string("error.reload_active_workspace"), retryable: false)
        }
        if lower.contains("already running") {
            return LocalizedSessionError(message: L10n.string("error.session_already_running"), retryable: false)
        }
        if lower.contains("missing engine") || lower.contains("unknown engine")
            || lower.contains("is not configured") || lower.contains("no longer configured") {
            return LocalizedSessionError(message: L10n.string("error.history_missing_engine"), retryable: false)
        }
        if lower.contains("exceeds 128") || lower.contains("128 kib") {
            return LocalizedSessionError(message: L10n.string("error.message_too_long"), retryable: false)
        }
        if lower.contains("spawnfailed")
            || lower.contains("executable not found")
            || lower.contains("no such file or directory") {
            return LocalizedSessionError(message: L10n.string("error.spawn_failed"), retryable: true)
        }
        if lower.contains("transportclosed")
            || lower.contains("no longer active")
            || lower.contains("is closing")
            || lower.contains("host is closed") {
            return LocalizedSessionError(message: L10n.string("error.transport_closed"), retryable: true)
        }
        if lower.contains("timeout") {
            return LocalizedSessionError(message: L10n.string("error.timeout"), retryable: true)
        }
        if lower.contains("resumeunavailable") || lower.contains("external session id") {
            return LocalizedSessionError(message: L10n.string("error.resume_unavailable"), retryable: true)
        }
        if lower.contains("turnbusy") {
            return LocalizedSessionError(message: L10n.string("error.turn_busy"), retryable: false)
        }
        if lower.contains("unsupportedcapability")
            || lower.contains("read-only session permission")
            || lower.contains("approval policy is set to never") {
            return LocalizedSessionError(message: L10n.string("error.unsupported_capability"), retryable: false)
        }
        if lower.contains("protocolerror") || lower.contains("invalidframe") {
            return LocalizedSessionError(message: L10n.string("error.protocol"), retryable: true)
        }
        if lower.contains("invalidconfig") || lower.contains("not ready") {
            return LocalizedSessionError(message: L10n.string("error.invalid_config"), retryable: true)
        }
        if lower.contains("queuefull") || lower.contains("full inbox") {
            return LocalizedSessionError(message: L10n.string("error.queue_full"), retryable: false)
        }
        if lower.contains("invalidinput")
            || lower.contains("invalid protocol input")
            || lower.contains("user_input")
            || lower.contains("user input") {
            return LocalizedSessionError(message: L10n.string("error.invalid_input"), retryable: false)
        }
        if lower.contains("approvalexpired") || lower.contains("approval is no longer pending") {
            return LocalizedSessionError(message: L10n.string("error.approval_expired"), retryable: false)
        }
        return LocalizedSessionError(message: L10n.string("error.generic"), retryable: true)
    }
}
