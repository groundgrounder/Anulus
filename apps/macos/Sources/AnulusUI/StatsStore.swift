import AnulusCore
import Foundation

public enum StatsSection: String, CaseIterable, Identifiable, Sendable {
    case overview
    case usage
    case quality
    case rhythm
    case runs

    public var id: String { rawValue }
}

public enum StatsRunStatusFilter: String, CaseIterable, Identifiable, Sendable {
    case all
    case interactive
    case passed
    case rework
    case blocked
    case failed

    public var id: String { rawValue }
}

public enum StatsTrendMetric: String, CaseIterable, Identifiable, Sendable {
    case tokens
    case cost

    public var id: String { rawValue }
}

public enum StatsCostSource: Equatable, Sendable {
    case none
    case actual
    case estimated
    case mixed
}

public enum StatsBreakdownTab: String, CaseIterable, Identifiable, Sendable {
    case modelFamily
    case model
    case engine
    case profile
    case workspace

    public var id: String { rawValue }
}

public enum StatsTimeRange: CaseIterable, Hashable, Sendable {
    case last7Days, last15Days, last30Days, all

    var title: String {
        switch self {
        case .last7Days: L10n.string("stats.range.7d")
        case .last15Days: L10n.string("stats.range.15d")
        case .last30Days: L10n.string("stats.range.30d")
        case .all: L10n.string("stats.range.all")
        }
    }

    fileprivate func start(from now: () -> Date) -> String? {
        let days: Int
        switch self {
        case .last7Days: days = 7
        case .last15Days: days = 15
        case .last30Days: days = 30
        case .all: return nil
        }
        return now().addingTimeInterval(-Double(days * 86_400)).ISO8601Format()
    }
}

/// Pure formatting helpers for multi-dimensional run statistics.
public enum StatsFormatter {
    public nonisolated static func groupedInteger(_ value: UInt64) -> String {
        value.formatted(.number.locale(Locale(identifier: "en_US")))
    }

    public static func compactTokens(_ count: Double) -> String {
        guard count.isFinite, count >= 0 else { return L10n.string("stats.unavailable") }
        let number = FloatingPointFormatStyle<Double>(locale: Locale(identifier: "en_US"))
            .grouping(.never)
        var scaled = count
        for unit in 0...3 {
            let digits = unit == 0 ? 0 : (scaled < 10 ? 2 : 1)
            let scale = pow(10.0, Double(digits))
            if unit < 3 && (scaled * scale).rounded() / scale >= 1_000 {
                scaled /= 1_000
                continue
            }
            let value = scaled.formatted(number.precision(.fractionLength(0...digits)))
            switch unit {
            case 1: return L10n.format("stats.tokens.thousands", value)
            case 2: return L10n.format("stats.tokens.millions", value)
            case 3: return L10n.format("stats.tokens.billions", value)
            default: return value
            }
        }
        return L10n.string("stats.unavailable")
    }

    nonisolated static func cachedTokens(_ tokens: StatsTokenTotalsInfo) -> Double {
        (Double(tokens.cacheRead) ?? 0) + (Double(tokens.cacheWrite) ?? 0)
    }

    nonisolated static func totalTokens(_ tokens: StatsTokenTotalsInfo) -> Double {
        (Double(tokens.input) ?? 0) + cachedTokens(tokens) + (Double(tokens.output) ?? 0)
    }

    public static func formatDuration(_ seconds: Double?) -> String {
        formatDurationInt(seconds.flatMap { UInt64(exactly: $0.rounded()) })
    }

    public static func formatDurationInt(_ seconds: UInt64?) -> String {
        guard let seconds else { return L10n.string("stats.unavailable") }
        if seconds >= 3_600 {
            return L10n.format("stats.duration.hours", seconds / 3_600, (seconds / 60) % 60)
        }
        if seconds >= 60 {
            return L10n.format("stats.duration.minutes", seconds / 60, seconds % 60)
        }
        return L10n.format("stats.duration.seconds", seconds)
    }

    public static func formatPercent(_ ratio: Double?) -> String {
        guard let ratio, ratio.isFinite else { return L10n.string("stats.unavailable") }
        return String(format: "%.1f%%", ratio * 100.0)
    }

    public static func formatUSD(_ value: Double?) -> String {
        guard let value, value.isFinite, value >= 0 else { return L10n.string("stats.unavailable") }
        let digits = switch value {
        case 0, 0.01..<1_000: 2
        case 1_000...: 0
        default: 4
        }
        if value > 0 && value < 0.0001 {
            return L10n.string("stats.cost.below_minimum")
        }
        return value.formatted(
            .currency(code: "USD").locale(Locale(identifier: "en_US"))
                .precision(.fractionLength(0...digits))
        )
    }

    static func totalCost(_ cost: StatsCostTotalsInfo) -> Double? {
        guard cost.actualSamples > 0 || cost.estimatedSamples > 0 else { return nil }
        return cost.actualUsd + cost.estimatedUsd
    }

    public nonisolated static func costSource(_ cost: StatsCostTotalsInfo) -> StatsCostSource {
        switch (cost.actualSamples > 0, cost.estimatedSamples > 0) {
        case (false, false): return .none
        case (true, false): return .actual
        case (false, true): return .estimated
        case (true, true): return .mixed
        }
    }

    static func costPerMillion(cost: Double?, tokens: Double) -> Double? {
        guard let cost, cost.isFinite, cost > 0, tokens.isFinite, tokens > 0 else { return nil }
        let rate = cost / (tokens / 1_000_000)
        return rate.isFinite ? rate : nil
    }

    public static func formatUnitCost(_ rate: Double?) -> String {
        guard let rate, rate.isFinite, rate > 0 else { return L10n.string("stats.unavailable") }
        return L10n.format("stats.cost.per_million_value", formatUSD(rate))
    }

    static func firstPassRate(passed: UInt64, rework: UInt64) -> Double? {
        let decided = Double(passed) + Double(rework)
        return decided > 0 ? Double(passed) / decided : nil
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

    public static func displayProfileName(
        _ profile: String?,
        hasUnroutedInteractive: Bool = false
    ) -> String {
        guard let profile, !profile.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return hasUnroutedInteractive
                ? L10n.string("stats.profile.interactive")
                : L10n.string("stats.unknown")
        }
        return profile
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
        case .interactiveTurn: return L10n.string("stats.event.interactive_turn")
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
    public var report: StatsReportInfo? {
        didSet {
            reportGeneration &+= 1
            invalidateDerivedCaches()
        }
    }
    public var isLoading: Bool = false
    public var errorMessage: String?
    public var exportErrorMessage: String?
    public var selectedWorkspace: String?
    public var selectedHost: String?
    public var selectedTimeRange: StatsTimeRange = .all
    private(set) var reportTimeRange: StatsTimeRange = .all
    public var availableWorkspaces: [String] = []
    public var availableHosts: [String] = []
    public var selectedSection: StatsSection = .overview
    public var activeBreakdownTab: StatsBreakdownTab = .modelFamily
    public var trendMetric: StatsTrendMetric = .tokens
    public var runsStatusFilter: StatsRunStatusFilter = .all
    public var runsSearchText: String = ""
    public var expandedFamilies: Set<String> = []
    public var expandedRunEventIds: Set<String> = []

    public struct BreakdownDonutSnapshot: Equatable, Sendable {
        public let tokenSlices: [StatsBreakdownSlice]
        public let runSlices: [StatsBreakdownRunSlice]
        public let colorIndexById: [String: Int]
    }

    private struct FilteredRunsCacheKey: Equatable {
        let generation: UInt64
        let status: StatsRunStatusFilter
        let normalizedQuery: String
    }

    private struct BreakdownDonutCacheKey: Hashable {
        let generation: UInt64
        let tab: StatsBreakdownTab
        let otherLabel: String
        let unknownLabel: String
        let interactiveLabel: String
    }

    private struct ReloadPayload: Sendable {
        let report: StatsReportInfo
        let overview: StatsOverviewSnapshot
        let runsIndex: StatsRunsSearchIndex
    }

    @ObservationIgnored public private(set) var reportGeneration: UInt64 = 0
    @ObservationIgnored private var cachedOverview: (generation: UInt64, snapshot: StatsOverviewSnapshot)?
    @ObservationIgnored private var cachedUsage: (generation: UInt64, timeZoneID: String, snapshot: StatsUsageSnapshot)?
    @ObservationIgnored private var cachedBreakdownDonuts: [BreakdownDonutCacheKey: BreakdownDonutSnapshot] = [:]
    @ObservationIgnored private var cachedQuality: (generation: UInt64, snapshot: StatsQualitySnapshot)?
    @ObservationIgnored private var cachedRhythm: (generation: UInt64, timeZoneID: String, snapshot: StatsRhythmSnapshot)?
    @ObservationIgnored private var cachedRunsIndex: (generation: UInt64, index: StatsRunsSearchIndex)?
    @ObservationIgnored private var cachedFilteredRuns: (key: FilteredRunsCacheKey, runs: [StatsRunInfo])?

    @ObservationIgnored internal private(set) var overviewComputationCount: Int = 0
    @ObservationIgnored internal private(set) var usageComputationCount: Int = 0
    @ObservationIgnored internal private(set) var breakdownDonutComputationCount: Int = 0
    @ObservationIgnored internal private(set) var qualityComputationCount: Int = 0
    @ObservationIgnored internal private(set) var rhythmComputationCount: Int = 0
    @ObservationIgnored internal private(set) var runsIndexBuildCount: Int = 0
    @ObservationIgnored internal private(set) var runsFilterComputationCount: Int = 0

    private var didChooseInitialFamily = false
    private let host: (any AnulusHostHandleProtocol)?
    private let knownWorkspaces: [String]
    private let now: () -> Date
    private struct Selection: Equatable {
        let workspace: String?
        let host: String?
        let range: StatsTimeRange

        func filter(now: () -> Date) -> StatsFilterInput {
            StatsFilterInput(workspace: workspace, hostFilter: host, startRfc3339: range.start(from: now), endRfc3339: nil)
        }
    }

    private var selection: Selection {
        Selection(workspace: selectedWorkspace, host: selectedHost, range: selectedTimeRange)
    }

    @ObservationIgnored private var lastRequest: (selection: Selection, filter: StatsFilterInput)?
    @ObservationIgnored private var reloadGeneration: UInt64 = 0
    @ObservationIgnored private var reloadTask: Task<Result<ReloadPayload, Error>, Never>?

    public init(host: (any AnulusHostHandleProtocol)?, knownWorkspaces: [String] = [], now: @escaping () -> Date = Date.init) {
        self.host = host
        self.knownWorkspaces = knownWorkspaces
        self.now = now
        self.availableWorkspaces = Array(Set(knownWorkspaces)).sorted()
    }

    private func invalidateDerivedCaches() {
        cachedOverview = nil
        cachedUsage = nil
        cachedBreakdownDonuts.removeAll()
        cachedQuality = nil
        cachedRhythm = nil
        cachedRunsIndex = nil
        cachedFilteredRuns = nil
    }

    public func overviewSnapshot() -> StatsOverviewSnapshot? {
        guard let report else { return nil }
        let generation = reportGeneration
        if let cached = cachedOverview, cached.generation == generation {
            return cached.snapshot
        }
        overviewComputationCount += 1
        let snapshot = StatsAnalytics.buildOverviewSnapshot(from: report)
        cachedOverview = (generation, snapshot)
        return snapshot
    }

    public func usageSnapshot(timeZone: TimeZone = .current) -> StatsUsageSnapshot? {
        guard let report else { return nil }
        let generation = reportGeneration
        let tzID = timeZone.identifier
        if let cached = cachedUsage, cached.generation == generation, cached.timeZoneID == tzID {
            return cached.snapshot
        }
        usageComputationCount += 1
        let snapshot = StatsAnalytics.buildUsageSnapshot(from: report, timeZone: timeZone)
        cachedUsage = (generation, tzID, snapshot)
        return snapshot
    }

    public func breakdownDonutSnapshot(
        for tab: StatsBreakdownTab? = nil,
        timeZone: TimeZone = .current
    ) -> BreakdownDonutSnapshot? {
        guard let usage = usageSnapshot(timeZone: timeZone) else { return nil }
        let targetTab = tab ?? activeBreakdownTab
        let otherLabel = L10n.string("stats.other")
        let key = BreakdownDonutCacheKey(
            generation: reportGeneration,
            tab: targetTab,
            otherLabel: otherLabel,
            unknownLabel: L10n.string("stats.unknown"),
            interactiveLabel: L10n.string("stats.profile.interactive")
        )
        if let cached = cachedBreakdownDonuts[key] {
            return cached
        }
        breakdownDonutComputationCount += 1
        struct ChartItem {
            let id: String
            let label: String
            let tokens: Double
            let runs: UInt64
            let isTrial: Bool
        }
        func itemID(prefix: String, name: String?) -> String {
            guard let name else { return "\(prefix)-0-" }
            return "\(prefix)-1-\(name)"
        }
        let items: [ChartItem]
        switch targetTab {
        case .modelFamily:
            items = usage.families.map { family in
                ChartItem(
                    id: itemID(prefix: "fam", name: family.name),
                    label: StatsFormatter.displayFamily(family.name),
                    tokens: StatsFormatter.totalTokens(family.metrics.tokens),
                    runs: family.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .model:
            items = usage.models.map { row in
                ChartItem(
                    id: itemID(prefix: "mod", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: row.isTrial
                )
            }
        case .engine:
            items = usage.engines.map { row in
                ChartItem(
                    id: itemID(prefix: "eng", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .profile:
            items = usage.profiles.map { row in
                ChartItem(
                    id: itemID(prefix: "pro", name: row.name),
                    label: StatsFormatter.displayProfileName(
                        row.name,
                        hasUnroutedInteractive: usage.hasUnroutedInteractive
                    ),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .workspace:
            items = usage.workspaces.map { row in
                ChartItem(
                    id: itemID(prefix: "ws", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        }
        let tokenSlices = StatsAnalytics.breakdownDonutSlices(
            from: items.map { (id: $0.id, label: $0.label, tokens: $0.tokens, isTrial: $0.isTrial) },
            otherLabel: otherLabel
        )
        let runSlices = StatsAnalytics.breakdownRunDonutSlices(
            from: items.map { (id: $0.id, label: $0.label, runs: $0.runs, tokens: $0.tokens) },
            otherLabel: otherLabel
        )
        let colorOrdered = items.sorted { lhs, rhs in
            let lhsTokens = lhs.tokens.isFinite ? lhs.tokens : 0
            let rhsTokens = rhs.tokens.isFinite ? rhs.tokens : 0
            if lhsTokens != rhsTokens {
                return lhsTokens > rhsTokens
            }
            if lhs.runs != rhs.runs {
                return lhs.runs > rhs.runs
            }
            if lhs.id != rhs.id {
                return lhs.id < rhs.id
            }
            return lhs.label < rhs.label
        }
        var colorIndexById: [String: Int] = [:]
        colorIndexById.reserveCapacity(colorOrdered.count)
        for (index, item) in colorOrdered.enumerated() {
            colorIndexById[item.id] = index
        }
        let snapshot = BreakdownDonutSnapshot(
            tokenSlices: tokenSlices,
            runSlices: runSlices,
            colorIndexById: colorIndexById
        )
        cachedBreakdownDonuts[key] = snapshot
        return snapshot
    }

    public func qualitySnapshot() -> StatsQualitySnapshot? {
        guard let report else { return nil }
        let generation = reportGeneration
        if let cached = cachedQuality, cached.generation == generation {
            return cached.snapshot
        }
        qualityComputationCount += 1
        let snapshot = StatsAnalytics.buildQualitySnapshot(from: report)
        cachedQuality = (generation, snapshot)
        return snapshot
    }

    public func rhythmSnapshot(timeZone: TimeZone = .current) -> StatsRhythmSnapshot? {
        guard let report else { return nil }
        let generation = reportGeneration
        let tzID = timeZone.identifier
        if let cached = cachedRhythm, cached.generation == generation, cached.timeZoneID == tzID {
            return cached.snapshot
        }
        rhythmComputationCount += 1
        let snapshot = StatsAnalytics.buildRhythmSnapshot(from: report, timeZone: timeZone)
        cachedRhythm = (generation, tzID, snapshot)
        return snapshot
    }

    public func runsSearchIndex() -> StatsRunsSearchIndex? {
        guard let report else { return nil }
        let generation = reportGeneration
        if let cached = cachedRunsIndex, cached.generation == generation {
            return cached.index
        }
        runsIndexBuildCount += 1
        let index = StatsAnalytics.buildRunsSearchIndex(from: report.runs)
        cachedRunsIndex = (generation, index)
        return index
    }

    public func filteredRunsSnapshot() -> [StatsRunInfo] {
        guard let index = runsSearchIndex() else { return [] }
        let normalizedQuery = StatsAnalytics.normalizeSearchQuery(runsSearchText)
        let key = FilteredRunsCacheKey(
            generation: reportGeneration,
            status: runsStatusFilter,
            normalizedQuery: normalizedQuery
        )
        if let cached = cachedFilteredRuns, cached.key == key {
            return cached.runs
        }
        runsFilterComputationCount += 1
        let filtered = StatsAnalytics.filterIndexedRuns(
            index,
            status: runsStatusFilter,
            normalizedQuery: normalizedQuery
        )
        cachedFilteredRuns = (key, filtered)
        return filtered
    }

    public func parsedTimestamp(forEventId eventId: String) -> Date? {
        runsSearchIndex()?.parsedDatesByEventId[eventId]
    }

    public func reload() async {
        guard let host else { return }
        reloadTask?.cancel()
        reloadGeneration &+= 1
        let generation = reloadGeneration
        isLoading = true
        errorMessage = nil
        let requestSelection = selection
        let filter = requestSelection.filter(now: now)
        lastRequest = (requestSelection, filter)

        let task = Task.detached(priority: .userInitiated) { () -> Result<ReloadPayload, Error> in
            do {
                try Task.checkCancellation()
                let loaded = try host.statsReportFiltered(filter: filter)
                try Task.checkCancellation()
                let overview = StatsAnalytics.buildOverviewSnapshot(from: loaded)
                let runsIndex = StatsAnalytics.buildRunsSearchIndex(from: loaded.runs)
                return .success(ReloadPayload(report: loaded, overview: overview, runsIndex: runsIndex))
            } catch {
                return .failure(error)
            }
        }
        reloadTask = task
        let result = await task.value

        guard generation == reloadGeneration else { return }
        reloadTask = nil
        isLoading = false
        guard selection == requestSelection else { return }
        switch result {
        case let .success(payload):
            report = payload.report
            let currentGeneration = reportGeneration
            cachedOverview = (currentGeneration, payload.overview)
            cachedRunsIndex = (currentGeneration, payload.runsIndex)
            reportTimeRange = requestSelection.range
            mergeFilterOptions(from: payload.report)
            if !didChooseInitialFamily, let first = payload.report.byModelFamily.first {
                expandedFamilies.insert(first.name)
                didChooseInitialFamily = true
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

    #if DEBUG
    public func seedOfflineShowcase(
        report: StatsReportInfo,
        workspaces: [String],
        hosts: [String]
    ) {
        self.isLoading = false
        self.errorMessage = nil
        self.report = report
        self.reportTimeRange = selectedTimeRange
        self.availableWorkspaces = workspaces
        self.availableHosts = hosts
        if let first = report.byModelFamily.first {
            self.expandedFamilies.insert(first.name)
            self.didChooseInitialFamily = true
        }
    }
    #endif

    public func toggleFamilyExpanded(_ name: String) {
        if expandedFamilies.contains(name) {
            expandedFamilies.remove(name)
        } else {
            expandedFamilies.insert(name)
        }
    }

    public func toggleRunExpanded(_ eventId: String) {
        if expandedRunEventIds.contains(eventId) {
            expandedRunEventIds.remove(eventId)
        } else {
            expandedRunEventIds.insert(eventId)
        }
    }

    var recentRuns: [StatsRunInfo] {
        guard let report else { return [] }
        // The ledger returns runs in ascending timestamp and event ID order.
        return Array(report.runs.reversed().prefix(25))
    }

    /// Generates formatted export text off the main thread with the same bounds as the current report.
    public func generateExportContent(format: StatsFormat) async throws -> String {
        guard let host else {
            throw AnulusFfiError.Closed
        }
        let current = selection
        let filter = lastRequest.flatMap { $0.selection == current ? $0.filter : nil }
            ?? current.filter(now: now)
        return try await Task.detached(priority: .userInitiated) {
            try host.exportStatsFiltered(format: format, filter: filter)
        }.value
    }

    /// Atomically writes generated export content to the chosen destination URL (decoupled from `NSSavePanel`).
    public nonisolated func writeExport(_ content: String, to url: URL) throws {
        try Self.writeExportFile(content, to: url)
    }

    private nonisolated static func writeExportFile(_ content: String, to url: URL) throws {
        try Data(content.utf8).write(to: url, options: .atomic)
    }

    @discardableResult
    public func exportReport(format: StatsFormat, to destination: URL) async -> Bool {
        exportErrorMessage = nil
        do {
            let content = try await generateExportContent(format: format)
            try await Task.detached(priority: .userInitiated) {
                try Self.writeExportFile(content, to: destination)
            }.value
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
