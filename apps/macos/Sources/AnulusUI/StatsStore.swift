import AnulusCore
import Foundation

public enum StatsBreakdownTab: String, CaseIterable, Identifiable, Sendable {
    case modelFamily
    case model
    case engine
    case profile
    case workspace

    public var id: String { rawValue }
}

/// Pure formatting helpers for multi-dimensional run statistics.
public enum StatsFormatter {
    public nonisolated static func groupedInteger(_ value: UInt64) -> String {
        groupedDigits(String(value))
    }

    public nonisolated static func groupedDigits(_ raw: String) -> String {
        let digits = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard digits.count > 3, digits.allSatisfy(\.isASCII) else { return digits }
        var out = ""
        out.reserveCapacity(digits.count + (digits.count - 1) / 3)
        for (idx, ch) in digits.enumerated() {
            if idx > 0 && (digits.count - idx) % 3 == 0 {
                out.append(",")
            }
            out.append(ch)
        }
        return out
    }

    public nonisolated static func sumTokenTotals(_ a: String, _ b: String) -> String {
        let lhs = UInt64(a.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        let rhs = UInt64(b.trimmingCharacters(in: .whitespacesAndNewlines)) ?? 0
        let (sum, overflow) = lhs.addingReportingOverflow(rhs)
        return overflow ? a : groupedInteger(sum)
    }

    public static func formatDuration(_ seconds: Double?) -> String {
        guard let seconds, seconds.isFinite else { return L10n.string("stats.unknown") }
        return L10n.format("stats.duration_sec", seconds)
    }

    public static func formatDurationInt(_ seconds: UInt64?) -> String {
        guard let seconds else { return L10n.string("stats.unknown") }
        return L10n.format("stats.duration_sec", Double(seconds))
    }

    public static func formatPercent(_ ratio: Double?) -> String {
        guard let ratio, ratio.isFinite else { return L10n.string("stats.unknown") }
        return String(format: "%.1f%%", ratio * 100.0)
    }

    public nonisolated static func formatUSD(_ value: Double) -> String {
        String(format: "$%.3f", value.isFinite ? value : 0.0)
    }

    public static func displayFamily(_ family: String) -> String {
        let trimmed = family.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty || trimmed == "unknown" {
            return L10n.string("stats.unknown")
        }
        return trimmed
    }

    public static func displayOptionalName(_ name: String?) -> String {
        guard let name, !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return L10n.string("stats.unknown")
        }
        return name
    }

    public static func localizedEvent(_ kind: EventKindInfo) -> String {
        switch kind {
        case .dispatched: return L10n.string("stats.event.dispatched")
        case .replied: return L10n.string("stats.event.replied")
        case .aborted: return L10n.string("stats.event.aborted")
        case .delivered: return L10n.string("stats.event.delivered")
        case .gapBlocked: return L10n.string("stats.event.gap_blocked")
        case .externalBlocked: return L10n.string("stats.event.external_blocked")
        case .verifyStarted: return L10n.string("stats.event.verify_started")
        case .verifyPassed: return L10n.string("stats.event.verify_passed")
        case .verifyRework: return L10n.string("stats.event.verify_rework")
        case .needsHuman: return L10n.string("stats.event.needs_human")
        case .humanSignedOff: return L10n.string("stats.event.human_signed_off")
        case .lightDone: return L10n.string("stats.event.light_done")
        case .manualOverride: return L10n.string("stats.event.manual_override")
        case .handoffStarted: return L10n.string("stats.event.handoff_started")
        case .handoffDelivered: return L10n.string("stats.event.handoff_delivered")
        case .handoffEscalated: return L10n.string("stats.event.handoff_escalated")
        case .failed: return L10n.string("stats.event.failed")
        }
    }

    public static func localizedReason(_ code: ReasonCodeInfo) -> String {
        switch code {
        case .ok: return L10n.string("stats.reason.ok")
        case .techBug: return L10n.string("stats.reason.tech_bug")
        case .specGap: return L10n.string("stats.reason.spec_gap")
        case .whitelistGap: return L10n.string("stats.reason.whitelist_gap")
        case .envIssue: return L10n.string("stats.reason.env_issue")
        case .humanGate: return L10n.string("stats.reason.human_gate")
        case .externalDep: return L10n.string("stats.reason.external_dep")
        case .scopeConflict: return L10n.string("stats.reason.scope_conflict")
        }
    }

    public nonisolated static func defaultExportFilename(for format: StatsFormat) -> String {
        switch format {
        case .json: return "anulus-stats.json"
        case .csv: return "anulus-stats.csv"
        case .markdown: return "anulus-stats.md"
        }
    }
}

/// Observable controller for multi-dimensional run statistics, workspace/host filtering, and decoupled export.
@Observable
@MainActor
public final class StatsStore {
    public var report: StatsReportInfo?
    public var isLoading: Bool = false
    public var errorMessage: String?
    public var exportErrorMessage: String?
    public var selectedWorkspace: String?
    public var selectedHost: String?
    public var availableWorkspaces: [String] = []
    public var availableHosts: [String] = []
    public var activeBreakdownTab: StatsBreakdownTab = .modelFamily
    public var expandedFamilies: Set<String> = []

    private let host: (any AnulusHostHandleProtocol)?
    private let knownWorkspaces: [String]
    @ObservationIgnored private var reloadGeneration: UInt64 = 0
    @ObservationIgnored private var reloadTask: Task<Result<StatsReportInfo, Error>, Never>?

    public init(host: (any AnulusHostHandleProtocol)?, knownWorkspaces: [String] = []) {
        self.host = host
        self.knownWorkspaces = knownWorkspaces
        self.availableWorkspaces = Array(Set(knownWorkspaces)).sorted()
    }

    public func reload() async {
        guard let host else { return }
        reloadTask?.cancel()
        reloadGeneration &+= 1
        let generation = reloadGeneration
        isLoading = true
        errorMessage = nil
        let wsFilter = selectedWorkspace
        let hostFilter = selectedHost

        let task = Task.detached(priority: .userInitiated) { () -> Result<StatsReportInfo, Error> in
            do {
                try Task.checkCancellation()
                return .success(try host.statsReport(workspace: wsFilter, hostFilter: hostFilter))
            } catch {
                return .failure(error)
            }
        }
        reloadTask = task
        let result = await task.value

        guard generation == reloadGeneration else { return }
        reloadTask = nil
        guard selectedWorkspace == wsFilter, selectedHost == hostFilter else { return }
        isLoading = false
        switch result {
        case let .success(loaded):
            report = loaded
            mergeFilterOptions(from: loaded)
            if expandedFamilies.isEmpty, let first = loaded.byModelFamily.first {
                expandedFamilies.insert(first.name)
            }
        case .failure:
            errorMessage = L10n.string("stats.error.load")
        }
    }

    func teardown() {
        reloadGeneration &+= 1
        reloadTask?.cancel()
        reloadTask = nil
        isLoading = false
    }

    public func seedOfflineShowcase(
        report: StatsReportInfo,
        workspaces: [String],
        hosts: [String]
    ) {
        self.isLoading = false
        self.errorMessage = nil
        self.report = report
        self.availableWorkspaces = workspaces
        self.availableHosts = hosts
        if let first = report.byModelFamily.first {
            self.expandedFamilies.insert(first.name)
        }
    }

    public func toggleFamilyExpanded(_ name: String) {
        if expandedFamilies.contains(name) {
            expandedFamilies.remove(name)
        } else {
            expandedFamilies.insert(name)
        }
    }

    /// Generates formatted export text off the main thread using `host.exportStats`.
    public func generateExportContent(format: StatsFormat) async throws -> String {
        guard let host else {
            throw AnulusFfiError.Closed
        }
        let wsFilter = selectedWorkspace
        let hostFilter = selectedHost
        return try await Task.detached(priority: .userInitiated) {
            try host.exportStats(format: format, workspace: wsFilter, hostFilter: hostFilter)
        }.value
    }

    /// Atomically writes generated export content to the chosen destination URL (decoupled from `NSSavePanel`).
    public nonisolated func writeExport(_ content: String, to url: URL) throws {
        try Data(content.utf8).write(to: url, options: .atomic)
    }

    @discardableResult
    public func exportReport(format: StatsFormat, to destination: URL) async -> Bool {
        exportErrorMessage = nil
        do {
            let content = try await generateExportContent(format: format)
            try writeExport(content, to: destination)
            return true
        } catch {
            exportErrorMessage = L10n.string("stats.error.export")
            return false
        }
    }

    public func dismissExportError() {
        exportErrorMessage = nil
    }

    private func mergeFilterOptions(from loaded: StatsReportInfo) {
        var wsSet = Set(availableWorkspaces)
        wsSet.formUnion(knownWorkspaces)
        for group in loaded.byWorkspace {
            if let name = group.name, !name.isEmpty {
                wsSet.insert(name)
            }
        }
        for run in loaded.runs where !run.workspace.isEmpty {
            wsSet.insert(run.workspace)
        }
        availableWorkspaces = wsSet.sorted()

        var hostSet = Set(availableHosts)
        for run in loaded.runs where !run.host.isEmpty {
            hostSet.insert(run.host)
        }
        availableHosts = hostSet.sorted()
    }
}
