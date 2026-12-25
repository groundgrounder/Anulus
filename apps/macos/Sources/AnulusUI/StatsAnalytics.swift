import AnulusCore
import Foundation

public struct StatsExecutionSummary: Equatable, Sendable {
    public let totalCount: UInt64
    public let deliveredCount: UInt64
    public let failedCount: UInt64

    public nonisolated init(totalCount: UInt64, deliveredCount: UInt64, failedCount: UInt64) {
        self.totalCount = totalCount
        self.deliveredCount = deliveredCount
        self.failedCount = failedCount
    }
}

public struct StatsBreakdownRunSlice: Equatable, Identifiable, Sendable {
    public let id: String
    public let label: String
    public let runs: UInt64
    public let share: Double
    public let isOther: Bool

    public nonisolated init(
        id: String,
        label: String,
        runs: UInt64,
        share: Double,
        isOther: Bool = false
    ) {
        self.id = id
        self.label = label
        self.runs = runs
        self.share = share
        self.isOther = isOther
    }
}

public struct StatsBreakdownSlice: Equatable, Identifiable, Sendable {
    public let id: String
    public let label: String
    public let tokens: Double
    public let share: Double
    public let isOther: Bool
    public let isTrial: Bool

    public nonisolated init(
        id: String,
        label: String,
        tokens: Double,
        share: Double,
        isOther: Bool = false,
        isTrial: Bool = false
    ) {
        self.id = id
        self.label = label
        self.tokens = tokens
        self.share = share
        self.isOther = isOther
        self.isTrial = isTrial
    }
}

public enum StatsTokenKind: String, CaseIterable, Identifiable, Sendable {
    case input
    case cache
    case output
    case reasoning

    public var id: String { rawValue }
}

public struct StatsTokenCompositionSlice: Equatable, Identifiable, Sendable {
    public let kind: StatsTokenKind
    public let tokens: Double
    public let share: Double

    public var id: StatsTokenKind { kind }

    public nonisolated init(kind: StatsTokenKind, tokens: Double, share: Double) {
        self.kind = kind
        self.tokens = tokens
        self.share = share
    }
}

public enum StatsRoleKind: String, CaseIterable, Identifiable, Sendable {
    case l1
    case l2
    case l3
    case verify

    public var id: String { rawValue }
}

public struct StatsRoleSlice: Equatable, Identifiable, Sendable {
    public let role: StatsRoleKind
    public let runCount: Int
    public let tokens: Double
    public let tokenShare: Double

    public var id: StatsRoleKind { role }

    public nonisolated init(
        role: StatsRoleKind,
        runCount: Int,
        tokens: Double,
        tokenShare: Double
    ) {
        self.role = role
        self.runCount = runCount
        self.tokens = tokens
        self.tokenShare = tokenShare
    }
}

public enum StatsOutcomeKind: String, CaseIterable, Identifiable, Sendable {
    case passed
    case techRework
    case specRework
    case gapBlocked
    case blockedOrFailed

    public var id: String { rawValue }
}

public struct StatsOutcomeSlice: Equatable, Identifiable, Sendable {
    public let kind: StatsOutcomeKind
    public let count: Int
    public let share: Double

    public var id: StatsOutcomeKind { kind }

    public nonisolated init(kind: StatsOutcomeKind, count: Int, share: Double) {
        self.kind = kind
        self.count = count
        self.share = share
    }
}

public enum StatsTrendGranularity: String, Equatable, Sendable {
    case day
    case week
}

public struct StatsUsageTrendPoint: Equatable, Identifiable, Sendable {
    public let bucketStart: Date
    public let runCount: Int
    public let tokens: Double
    public let costUsd: Double

    public var id: Date { bucketStart }

    public nonisolated init(bucketStart: Date, runCount: Int, tokens: Double, costUsd: Double) {
        self.bucketStart = bucketStart
        self.runCount = runCount
        self.tokens = tokens
        self.costUsd = costUsd
    }
}

public struct StatsUsageTrend: Equatable, Sendable {
    public let granularity: StatsTrendGranularity
    public let points: [StatsUsageTrendPoint]

    public nonisolated init(granularity: StatsTrendGranularity, points: [StatsUsageTrendPoint]) {
        self.granularity = granularity
        self.points = points
    }
}

public struct StatsQualitySummary: Equatable, Sendable {
    public let deliveredCount: Int
    public let gapBlockedCount: Int
    public let briefFirstStartRate: Double?
    public let verifyPassedCount: UInt64
    public let verifyReworkCount: UInt64
    public let verifyInterceptRate: Double?
    public let techBugCount: UInt64
    public let specReworkCount: UInt64
    public let techBugReworkRate: Double?

    public nonisolated init(
        deliveredCount: Int,
        gapBlockedCount: Int,
        briefFirstStartRate: Double?,
        verifyPassedCount: UInt64,
        verifyReworkCount: UInt64,
        verifyInterceptRate: Double?,
        techBugCount: UInt64,
        specReworkCount: UInt64,
        techBugReworkRate: Double?
    ) {
        self.deliveredCount = deliveredCount
        self.gapBlockedCount = gapBlockedCount
        self.briefFirstStartRate = briefFirstStartRate
        self.verifyPassedCount = verifyPassedCount
        self.verifyReworkCount = verifyReworkCount
        self.verifyInterceptRate = verifyInterceptRate
        self.techBugCount = techBugCount
        self.specReworkCount = specReworkCount
        self.techBugReworkRate = techBugReworkRate
    }
}

public enum StatsEfficiencyQuadrant: String, CaseIterable, Identifiable, Sendable {
    case fastReliable
    case slowReliable
    case fastRisky
    case slowRisky

    public var id: String { rawValue }
}

public struct StatsModelEfficiencyPoint: Equatable, Identifiable, Sendable {
    public let id: String
    public let modelFamily: String
    public let model: String?
    public let verifyPassed: UInt64
    public let verifyRework: UInt64
    public let techBug: UInt64
    public let sampleCount: UInt64
    public let firstPassRate: Double
    public let reworkRate: Double
    public let techBugReworkRate: Double
    public let medianDurationSec: Double?
    public let cacheHitRate: Double?
    public let costPerMillionUsd: Double?
    public let isTrial: Bool

    public nonisolated init(
        id: String,
        modelFamily: String,
        model: String?,
        verifyPassed: UInt64,
        verifyRework: UInt64,
        techBug: UInt64,
        sampleCount: UInt64,
        firstPassRate: Double,
        reworkRate: Double,
        techBugReworkRate: Double,
        medianDurationSec: Double?,
        cacheHitRate: Double?,
        costPerMillionUsd: Double?,
        isTrial: Bool
    ) {
        self.id = id
        self.modelFamily = modelFamily
        self.model = model
        self.verifyPassed = verifyPassed
        self.verifyRework = verifyRework
        self.techBug = techBug
        self.sampleCount = sampleCount
        self.firstPassRate = firstPassRate
        self.reworkRate = reworkRate
        self.techBugReworkRate = techBugReworkRate
        self.medianDurationSec = medianDurationSec
        self.cacheHitRate = cacheHitRate
        self.costPerMillionUsd = costPerMillionUsd
        self.isTrial = isTrial
    }
}

public struct StatsEfficiencyMatrix: Equatable, Sendable {
    public let points: [StatsModelEfficiencyPoint]
    public let medianDurationReference: Double?
    public let medianFirstPassReference: Double?

    public nonisolated init(
        points: [StatsModelEfficiencyPoint],
        medianDurationReference: Double?,
        medianFirstPassReference: Double?
    ) {
        self.points = points
        self.medianDurationReference = medianDurationReference
        self.medianFirstPassReference = medianFirstPassReference
    }

    public nonisolated var plottedPoints: [StatsModelEfficiencyPoint] {
        points.filter { $0.medianDurationSec != nil }
    }

    public nonisolated func quadrant(for point: StatsModelEfficiencyPoint) -> StatsEfficiencyQuadrant? {
        guard let duration = point.medianDurationSec,
              let refDuration = medianDurationReference,
              let refPass = medianFirstPassReference else {
            return nil
        }
        let isFast = duration <= refDuration
        let isReliable = point.firstPassRate >= refPass
        switch (isFast, isReliable) {
        case (true, true): return .fastReliable
        case (false, true): return .slowReliable
        case (true, false): return .fastRisky
        case (false, false): return .slowRisky
        }
    }
}

public enum StatsTimePeriod: String, CaseIterable, Identifiable, Sendable {
    case morning
    case afternoon
    case evening
    case lateNight

    public var id: String { rawValue }
}

public struct StatsHourBucket: Equatable, Identifiable, Sendable {
    public let hour: Int
    public let runCount: Int
    public let isNight: Bool

    public var id: Int { hour }

    public nonisolated init(hour: Int, runCount: Int, isNight: Bool) {
        self.hour = hour
        self.runCount = runCount
        self.isNight = isNight
    }
}

public struct StatsWeekdayBucket: Equatable, Identifiable, Sendable {
    /// 0 = Monday ... 6 = Sunday.
    public let weekdayIndex: Int
    public let runCount: Int

    public var id: Int { weekdayIndex }

    public nonisolated init(weekdayIndex: Int, runCount: Int) {
        self.weekdayIndex = weekdayIndex
        self.runCount = runCount
    }
}

public struct StatsPeriodBucket: Equatable, Identifiable, Sendable {
    public let period: StatsTimePeriod
    public let runCount: Int
    public let share: Double
    public let tokens: Double

    public var id: StatsTimePeriod { period }

    public nonisolated init(period: StatsTimePeriod, runCount: Int, share: Double, tokens: Double) {
        self.period = period
        self.runCount = runCount
        self.share = share
        self.tokens = tokens
    }
}

public struct StatsPeakDay: Equatable, Sendable {
    public let dayStart: Date
    public let dateKey: String
    public let runCount: Int

    public nonisolated init(dayStart: Date, dateKey: String, runCount: Int) {
        self.dayStart = dayStart
        self.dateKey = dateKey
        self.runCount = runCount
    }
}

public struct StatsRhythmSummary: Equatable, Sendable {
    public let hourly: [StatsHourBucket]
    public let weekdays: [StatsWeekdayBucket]
    public let periods: [StatsPeriodBucket]
    public let activeDays: Int
    public let longestStreakDays: Int
    public let peakDay: StatsPeakDay?
    public let nightRunCount: Int
    public let parsedRunCount: Int
    public let nightShare: Double?

    public nonisolated init(
        hourly: [StatsHourBucket],
        weekdays: [StatsWeekdayBucket],
        periods: [StatsPeriodBucket],
        activeDays: Int,
        longestStreakDays: Int,
        peakDay: StatsPeakDay?,
        nightRunCount: Int,
        parsedRunCount: Int,
        nightShare: Double?
    ) {
        self.hourly = hourly
        self.weekdays = weekdays
        self.periods = periods
        self.activeDays = activeDays
        self.longestStreakDays = longestStreakDays
        self.peakDay = peakDay
        self.nightRunCount = nightRunCount
        self.parsedRunCount = parsedRunCount
        self.nightShare = nightShare
    }
}

public struct StatsHostSummary: Equatable, Identifiable, Sendable {
    public let host: String
    public let runCount: Int
    public let runShare: Double
    public let tokens: Double
    public let tokenShare: Double
    public let costUsd: Double
    public let medianDurationSec: Double?

    public var id: String { host }

    public nonisolated init(
        host: String,
        runCount: Int,
        runShare: Double,
        tokens: Double,
        tokenShare: Double,
        costUsd: Double,
        medianDurationSec: Double?
    ) {
        self.host = host
        self.runCount = runCount
        self.runShare = runShare
        self.tokens = tokens
        self.tokenShare = tokenShare
        self.costUsd = costUsd
        self.medianDurationSec = medianDurationSec
    }
}

public struct StatsIndexedRun: Sendable {
    public let run: StatsRunInfo
    public let parsedDate: Date?
    public let timestamp: TimeInterval?
    public let searchableFields: [String]

    public nonisolated init(
        run: StatsRunInfo,
        parsedDate: Date?,
        timestamp: TimeInterval?,
        searchableFields: [String]
    ) {
        self.run = run
        self.parsedDate = parsedDate
        self.timestamp = timestamp
        self.searchableFields = searchableFields
    }
}

public struct StatsRunsSearchIndex: Sendable {
    public let sortedEntries: [StatsIndexedRun]
    public let parsedDatesByEventId: [String: Date]

    public nonisolated init(runs: [StatsRunInfo]) {
        var entries: [StatsIndexedRun] = []
        entries.reserveCapacity(runs.count)
        var dates: [String: Date] = [:]
        dates.reserveCapacity(runs.count)

        for run in runs {
            let parsedDate = StatsAnalytics.parseTimestamp(run.ts)
            if let parsedDate {
                dates[run.eventId] = parsedDate
            }
            var fields: [String] = []
            fields.reserveCapacity(8)
            let rawFields: [String?] = [
                run.taskId,
                run.briefVersion,
                run.workspace,
                run.host,
                run.profile,
                run.model,
                run.engine,
                run.summary,
            ]
            for raw in rawFields {
                if let value = raw, !value.isEmpty {
                    fields.append(value.lowercased())
                }
            }
            entries.append(StatsIndexedRun(
                run: run,
                parsedDate: parsedDate,
                timestamp: parsedDate?.timeIntervalSince1970,
                searchableFields: fields
            ))
        }

        entries.sort { lhs, rhs in
            if let left = lhs.timestamp, let right = rhs.timestamp, left != right {
                return left > right
            }
            if lhs.run.ts != rhs.run.ts {
                return lhs.run.ts > rhs.run.ts
            }
            return lhs.run.eventId > rhs.run.eventId
        }
        self.sortedEntries = entries
        self.parsedDatesByEventId = dates
    }
}

public struct StatsOverviewSnapshot: Equatable, Sendable {
    public let executionSummary: StatsExecutionSummary
    public let tokenSlices: [StatsTokenCompositionSlice]
    public let roleSlices: [StatsRoleSlice]
    public let outcomeSlices: [StatsOutcomeSlice]
}

public struct StatsUsageSnapshot: Equatable, Sendable {
    public let trend: StatsUsageTrend
    public let totalTokens: Double
    public let hasUnroutedInteractive: Bool
    public let families: [StatsFamilyStatsInfo]
    public let models: [StatsModelStatsInfo]
    public let engines: [StatsGroupStatsInfo]
    public let profiles: [StatsGroupStatsInfo]
    public let workspaces: [StatsGroupStatsInfo]
}

public struct StatsQualitySnapshot: Equatable, Sendable {
    public let summary: StatsQualitySummary
    public let matrix: StatsEfficiencyMatrix
    public let duplicateModelNames: Set<String>
}

public struct StatsRhythmSnapshot: Equatable, Sendable {
    public let rhythm: StatsRhythmSummary
    public let hosts: [StatsHostSummary]
}

/// Pure, deterministic Swift analytics layer deriving all five dashboard modules
/// directly from `StatsReportInfo` without modifying Rust FFI types.
public enum StatsAnalytics {
    public nonisolated static func parseTimestamp(_ rfc3339: String) -> Date? {
        let trimmed = rfc3339.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        switch parseRFC3339Fast(trimmed) {
        case let .date(date):
            return date
        case .invalidDate:
            return nil
        case .unrecognized:
            break
        }
        if let withFraction = try? Date.ISO8601FormatStyle(includingFractionalSeconds: true).parse(trimmed) {
            return withFraction
        }
        return try? Date.ISO8601FormatStyle(includingFractionalSeconds: false).parse(trimmed)
    }

    private enum FastTimestampResult {
        case date(Date)
        case invalidDate
        case unrecognized
    }

    private nonisolated static func parseRFC3339Fast(_ string: String) -> FastTimestampResult {
        let bytes = Array(string.utf8)
        // Minimum: "YYYY-MM-DDTHH:MM:SSZ" (20 bytes)
        guard bytes.count >= 20 else { return .unrecognized }

        func digit(_ index: Int) -> Int? {
            let b = bytes[index]
            guard b >= 0x30 && b <= 0x39 else { return nil }
            return Int(b - 0x30)
        }
        func parse2(_ start: Int) -> Int? {
            guard let a = digit(start), let b = digit(start + 1) else { return nil }
            return a * 10 + b
        }
        func parse4(_ start: Int) -> Int? {
            guard let a = digit(start), let b = digit(start + 1),
                  let c = digit(start + 2), let d = digit(start + 3) else { return nil }
            return a * 1000 + b * 100 + c * 10 + d
        }

        let sepDateTime = bytes[10]
        guard bytes[4] == 0x2D, bytes[7] == 0x2D,
              sepDateTime == 0x54 || sepDateTime == 0x74 || sepDateTime == 0x20,
              bytes[13] == 0x3A, bytes[16] == 0x3A else {
            return .unrecognized
        }

        guard let year = parse4(0),
              let month = parse2(5),
              let day = parse2(8),
              let hour = parse2(11),
              let minute = parse2(14),
              let second = parse2(17) else {
            return .unrecognized
        }

        var idx = 19
        var fractionalSeconds = 0.0
        if idx < bytes.count && bytes[idx] == 0x2E {
            idx += 1
            let fracStart = idx
            var scale = 0.1
            var digits = 0
            while idx < bytes.count, let d = digit(idx) {
                if digits < 9 {
                    fractionalSeconds += Double(d) * scale
                    scale *= 0.1
                }
                digits += 1
                idx += 1
            }
            guard idx > fracStart else { return .unrecognized }
        }

        guard idx < bytes.count else { return .unrecognized }
        let offsetSeconds: Int
        let tzByte = bytes[idx]
        if tzByte == 0x5A || tzByte == 0x7A {
            guard idx + 1 == bytes.count else { return .unrecognized }
            offsetSeconds = 0
        } else if tzByte == 0x2B || tzByte == 0x2D {
            guard idx + 6 == bytes.count, bytes[idx + 3] == 0x3A,
                  let tzHour = parse2(idx + 1),
                  let tzMin = parse2(idx + 4) else {
                return .unrecognized
            }
            guard tzHour <= 23, tzMin <= 59 else { return .invalidDate }
            let mag = tzHour * 3_600 + tzMin * 60
            offsetSeconds = tzByte == 0x2B ? mag : -mag
        } else {
            return .unrecognized
        }

        guard month >= 1, month <= 12,
              day >= 1,
              hour >= 0, hour <= 23,
              minute >= 0, minute <= 59,
              second >= 0, second <= 59 else {
            return .invalidDate
        }

        let isLeap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
        let maxDay: Int
        switch month {
        case 2: maxDay = isLeap ? 29 : 28
        case 4, 6, 9, 11: maxDay = 30
        default: maxDay = 31
        }
        guard day <= maxDay else { return .invalidDate }

        // Howard Hinnant's days_from_civil algorithm (Gregorian calendar).
        let y = month <= 2 ? year - 1 : year
        let era = (y >= 0 ? y : y - 399) / 400
        let yoe = y - era * 400
        let mp = month > 2 ? month - 3 : month + 9
        let doy = (153 * mp + 2) / 5 + day - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        let days = era * 146_097 + doe - 719_468
        let totalSeconds = Int64(days) * 86_400 + Int64(hour * 3_600 + minute * 60 + second - offsetSeconds)
        return .date(Date(timeIntervalSince1970: Double(totalSeconds) + fractionalSeconds))
    }

    public nonisolated static func runTokens(_ run: StatsRunInfo) -> Double {
        guard let usage = run.usage else { return 0 }
        let input = Double(usage.inputTokens ?? 0)
        let cacheRead = Double(usage.cacheReadTokens ?? 0)
        let cacheWrite = Double(usage.cacheWriteTokens ?? 0)
        let output = Double(usage.outputTokens ?? 0)
        return input + cacheRead + cacheWrite + output
    }

    public nonisolated static func runCostUsd(_ run: StatsRunInfo) -> Double {
        guard let cost = run.usage?.costUsd, cost.isFinite, cost >= 0 else { return 0 }
        return cost
    }

    public nonisolated static func roleKind(for event: EventKindInfo) -> StatsRoleKind {
        switch event {
        case .interactiveTurn, .handoffStarted, .handoffDelivered, .handoffEscalated:
            return .l2
        case .verifyStarted, .verifyPassed, .verifyRework, .needsHuman:
            return .verify
        case .dispatched, .replied, .aborted, .delivered, .gapBlocked, .externalBlocked,
             .humanSignedOff, .lightDone, .manualOverride, .failed:
            return .l3
        }
    }

    public nonisolated static func roleKind(for run: StatsRunInfo) -> StatsRoleKind {
        switch run.latestEvent {
        case .interactiveTurn:
            return run.role == .l1 ? .l1 : .l2
        case .failed, .aborted:
            if run.role == .l2Handoff { return .l2 }
            if run.role == .verify { return .verify }
            let profile = run.profile?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            if profile?.hasPrefix("verify") == true { return .verify }
        default:
            break
        }
        return roleKind(for: run.latestEvent)
    }

    public nonisolated static func median(_ values: [Double]) -> Double? {
        let valid = values.filter(\.isFinite).sorted()
        guard !valid.isEmpty else { return nil }
        let mid = valid.count / 2
        if valid.count.isMultiple(of: 2) {
            return (valid[mid - 1] + valid[mid]) / 2.0
        }
        return valid[mid]
    }

    // MARK: - 1. Overview: L3 Executions, Token Composition, Role Share, Verification Outcomes

    public nonisolated static func l3ExecutionSummary(
        from runs: [StatsRunInfo],
        fallback: StatsMetricsInfo
    ) -> StatsExecutionSummary {
        guard !runs.isEmpty else {
            return StatsExecutionSummary(
                totalCount: fallback.totalRuns,
                deliveredCount: fallback.deliveries,
                failedCount: fallback.failures
            )
        }
        var total: UInt64 = 0
        var delivered: UInt64 = 0
        var failed: UInt64 = 0
        for run in runs {
            guard run.latestEvent != .interactiveTurn, roleKind(for: run) == .l3 else { continue }
            total += 1
            switch run.latestEvent {
            case .delivered:
                delivered += 1
            case .failed, .aborted, .externalBlocked:
                failed += 1
            default:
                break
            }
        }
        return StatsExecutionSummary(totalCount: total, deliveredCount: delivered, failedCount: failed)
    }

    public nonisolated static func hasUnroutedInteractiveRuns(in runs: [StatsRunInfo]) -> Bool {
        runs.contains { run in
            guard run.latestEvent == .interactiveTurn else { return false }
            guard let profile = run.profile?.trimmingCharacters(in: .whitespacesAndNewlines) else {
                return true
            }
            return profile.isEmpty
        }
    }

    public nonisolated static func breakdownDonutSlices(
        from items: [(id: String, label: String, tokens: Double, isTrial: Bool)],
        otherLabel: String,
        maxPrimarySlices: Int = 5
    ) -> [StatsBreakdownSlice] {
        let positive = items
            .filter { $0.tokens.isFinite && $0.tokens > 0 }
            .sorted { lhs, rhs in
                if lhs.tokens != rhs.tokens {
                    return lhs.tokens > rhs.tokens
                }
                return lhs.id < rhs.id
            }
        let total = positive.reduce(0.0) { $0 + $1.tokens }
        guard !positive.isEmpty, total > 0 else { return [] }

        let limit = max(1, maxPrimarySlices)
        if positive.count > limit {
            let primary = positive.prefix(limit).map { item in
                StatsBreakdownSlice(
                    id: item.id,
                    label: item.label,
                    tokens: item.tokens,
                    share: item.tokens / total,
                    isOther: false,
                    isTrial: item.isTrial
                )
            }
            let otherTokens = positive.dropFirst(limit).reduce(0.0) { $0 + $1.tokens }
            return primary + [
                StatsBreakdownSlice(
                    id: "breakdown-other",
                    label: otherLabel,
                    tokens: otherTokens,
                    share: otherTokens / total,
                    isOther: true,
                    isTrial: false
                )
            ]
        }

        return positive.map { item in
            StatsBreakdownSlice(
                id: item.id,
                label: item.label,
                tokens: item.tokens,
                share: item.tokens / total,
                isOther: false,
                isTrial: item.isTrial
            )
        }
    }

    public nonisolated static func breakdownRunDonutSlices(
        from items: [(id: String, label: String, runs: UInt64, tokens: Double)],
        otherLabel: String,
        maxPrimarySlices: Int = 5
    ) -> [StatsBreakdownRunSlice] {
        func tokens(_ item: (id: String, label: String, runs: UInt64, tokens: Double)) -> Double {
            item.tokens.isFinite ? item.tokens : 0
        }
        let positive = items
            .filter { $0.runs > 0 }
            .sorted { lhs, rhs in
                if lhs.runs != rhs.runs {
                    return lhs.runs > rhs.runs
                }
                let lhsTokens = tokens(lhs)
                let rhsTokens = tokens(rhs)
                if lhsTokens != rhsTokens {
                    return lhsTokens > rhsTokens
                }
                return lhs.id < rhs.id
            }
        let totalRuns = positive.reduce(0.0) { $0 + Double($1.runs) }
        guard !positive.isEmpty, totalRuns > 0 else { return [] }

        let limit = max(1, maxPrimarySlices)
        if positive.count > limit {
            let primary = positive.prefix(limit).map { item in
                StatsBreakdownRunSlice(
                    id: item.id,
                    label: item.label,
                    runs: item.runs,
                    share: Double(item.runs) / totalRuns,
                    isOther: false
                )
            }
            let otherRuns = positive.dropFirst(limit).reduce(UInt64(0)) { $0 + $1.runs }
            return primary + [
                StatsBreakdownRunSlice(
                    id: "breakdown-other",
                    label: otherLabel,
                    runs: otherRuns,
                    share: Double(otherRuns) / totalRuns,
                    isOther: true
                )
            ]
        }

        return positive.map { item in
            StatsBreakdownRunSlice(
                id: item.id,
                label: item.label,
                runs: item.runs,
                share: Double(item.runs) / totalRuns,
                isOther: false
            )
        }
    }

    public nonisolated static func sortedBreakdownFamilies(
        _ families: [StatsFamilyStatsInfo]
    ) -> [StatsFamilyStatsInfo] {
        families.map { family in
            StatsFamilyStatsInfo(
                name: family.name,
                metrics: family.metrics,
                models: sortedBreakdownModels(family.models)
            )
        }.sorted { lhs, rhs in
            breakdownSortPrecedes(
                tokens: StatsFormatter.totalTokens(lhs.metrics.tokens),
                runs: lhs.metrics.totalRuns,
                name: canonicalBreakdownName(lhs.name),
                beforeTokens: StatsFormatter.totalTokens(rhs.metrics.tokens),
                beforeRuns: rhs.metrics.totalRuns,
                beforeName: canonicalBreakdownName(rhs.name)
            )
        }
    }

    public nonisolated static func sortedBreakdownModels(
        _ models: [StatsModelStatsInfo]
    ) -> [StatsModelStatsInfo] {
        models.sorted { lhs, rhs in
            breakdownSortPrecedes(
                tokens: StatsFormatter.totalTokens(lhs.metrics.tokens),
                runs: lhs.metrics.totalRuns,
                name: canonicalBreakdownName(lhs.name),
                beforeTokens: StatsFormatter.totalTokens(rhs.metrics.tokens),
                beforeRuns: rhs.metrics.totalRuns,
                beforeName: canonicalBreakdownName(rhs.name)
            )
        }
    }

    public nonisolated static func sortedBreakdownGroups(
        _ groups: [StatsGroupStatsInfo]
    ) -> [StatsGroupStatsInfo] {
        groups.sorted { lhs, rhs in
            breakdownSortPrecedes(
                tokens: StatsFormatter.totalTokens(lhs.metrics.tokens),
                runs: lhs.metrics.totalRuns,
                name: canonicalBreakdownName(lhs.name),
                beforeTokens: StatsFormatter.totalTokens(rhs.metrics.tokens),
                beforeRuns: rhs.metrics.totalRuns,
                beforeName: canonicalBreakdownName(rhs.name)
            )
        }
    }

    private nonisolated static func canonicalBreakdownName(_ name: String?) -> String {
        guard let name else { return "" }
        return name.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private nonisolated static func breakdownSortPrecedes(
        tokens: Double,
        runs: UInt64,
        name: String,
        beforeTokens: Double,
        beforeRuns: UInt64,
        beforeName: String
    ) -> Bool {
        let lhsTokens = tokens.isFinite ? tokens : 0
        let rhsTokens = beforeTokens.isFinite ? beforeTokens : 0
        if lhsTokens != rhsTokens {
            return lhsTokens > rhsTokens
        }
        if runs != beforeRuns {
            return runs > beforeRuns
        }
        return name < beforeName
    }

    public nonisolated static func tokenComposition(from totals: StatsTokenTotalsInfo) -> [StatsTokenCompositionSlice] {
        let input = max(0, Double(totals.input) ?? 0)
        let cache = max(0, Double(totals.cacheRead) ?? 0) + max(0, Double(totals.cacheWrite) ?? 0)
        let totalOutput = max(0, Double(totals.output) ?? 0)
        let reasoning = max(0, Double(totals.reasoning) ?? 0)
        let textOutput = max(0, totalOutput - reasoning)
        let values: [(StatsTokenKind, Double)] = [
            (.input, input),
            (.cache, cache),
            (.output, textOutput),
            (.reasoning, reasoning),
        ]
        let sum = values.reduce(0.0) { $0 + $1.1 }
        return values.map { kind, amount in
            StatsTokenCompositionSlice(
                kind: kind,
                tokens: amount,
                share: sum > 0 ? amount / sum : 0
            )
        }
    }

    public nonisolated static func roleBreakdown(from runs: [StatsRunInfo]) -> [StatsRoleSlice] {
        var counts: [StatsRoleKind: Int] = [:]
        var tokenSums: [StatsRoleKind: Double] = [:]
        for run in runs {
            let role = roleKind(for: run)
            counts[role, default: 0] += 1
            tokenSums[role, default: 0] += runTokens(run)
        }
        let totalTokens = tokenSums.values.reduce(0.0, +)
        return StatsRoleKind.allCases.map { role in
            let runCount = counts[role] ?? 0
            let tokens = tokenSums[role] ?? 0
            return StatsRoleSlice(
                role: role,
                runCount: runCount,
                tokens: tokens,
                tokenShare: totalTokens > 0 ? tokens / totalTokens : 0
            )
        }
    }

    public nonisolated static func outcomeBreakdown(from runs: [StatsRunInfo]) -> [StatsOutcomeSlice] {
        var counts: [StatsOutcomeKind: Int] = [:]
        for run in runs {
            switch run.latestEvent {
            case .verifyPassed, .needsHuman:
                counts[.passed, default: 0] += 1
            case .verifyRework:
                if run.reasonCode == .techBug {
                    counts[.techRework, default: 0] += 1
                } else {
                    counts[.specRework, default: 0] += 1
                }
            case .gapBlocked:
                counts[.gapBlocked, default: 0] += 1
            case .externalBlocked, .failed, .aborted, .handoffEscalated:
                counts[.blockedOrFailed, default: 0] += 1
            case .dispatched, .replied, .delivered, .verifyStarted, .handoffStarted,
                 .handoffDelivered, .humanSignedOff, .lightDone, .manualOverride, .interactiveTurn:
                break
            }
        }
        let total = counts.values.reduce(0, +)
        return StatsOutcomeKind.allCases.map { kind in
            let count = counts[kind] ?? 0
            return StatsOutcomeSlice(
                kind: kind,
                count: count,
                share: total > 0 ? Double(count) / Double(total) : 0
            )
        }
    }

    // MARK: - 2. Usage: Daily / Weekly Trend

    public nonisolated static func usageTrend(
        from runs: [StatsRunInfo],
        timeZone: TimeZone = .current
    ) -> StatsUsageTrend {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        calendar.firstWeekday = 2 // Monday

        let parsed: [(Date, StatsRunInfo)] = runs.compactMap { run in
            guard let date = parseTimestamp(run.ts) else { return nil }
            return (date, run)
        }
        guard !parsed.isEmpty else {
            return StatsUsageTrend(granularity: .day, points: [])
        }

        let dayStarts = parsed.map { calendar.startOfDay(for: $0.0) }
        guard let minDay = dayStarts.min(), let maxDay = dayStarts.max() else {
            return StatsUsageTrend(granularity: .day, points: [])
        }

        // Compute calendar day span in UTC from local (year, month, day) components so
        // 23-hour DST spring-forward days never truncate the day difference.
        var utcCalendar = Calendar(identifier: .gregorian)
        utcCalendar.timeZone = TimeZone(secondsFromGMT: 0) ?? .gmt
        let minDayComps = calendar.dateComponents([.year, .month, .day], from: minDay)
        let maxDayComps = calendar.dateComponents([.year, .month, .day], from: maxDay)
        let spanDays: Int = {
            if let utcMin = utcCalendar.date(from: minDayComps),
               let utcMax = utcCalendar.date(from: maxDayComps),
               let diff = utcCalendar.dateComponents([.day], from: utcMin, to: utcMax).day {
                return max(0, diff)
            }
            return max(0, calendar.dateComponents([.day], from: minDay, to: maxDay).day ?? 0)
        }()
        let granularity: StatsTrendGranularity = spanDays > 45 ? .week : .day

        func bucketStart(for date: Date) -> Date {
            switch granularity {
            case .day:
                return calendar.startOfDay(for: date)
            case .week:
                return calendar.dateInterval(of: .weekOfYear, for: date)?.start
                    ?? calendar.startOfDay(for: date)
            }
        }

        struct Accumulator {
            var runs: Int = 0
            var tokens: Double = 0
            var costUsd: Double = 0
        }

        var buckets: [Date: Accumulator] = [:]
        for (date, run) in parsed {
            let key = bucketStart(for: date)
            var acc = buckets[key] ?? Accumulator()
            acc.runs += 1
            acc.tokens += runTokens(run)
            acc.costUsd += runCostUsd(run)
            buckets[key] = acc
        }

        let firstBucket = bucketStart(for: minDay)
        let lastBucket = bucketStart(for: maxDay)
        let estimatedSteps = granularity == .day ? (spanDays + 1) : ((spanDays / 7) + 2)

        if estimatedSteps <= 260 {
            var points: [StatsUsageTrendPoint] = []
            var cursor = firstBucket
            while cursor <= lastBucket {
                let acc = buckets[cursor] ?? Accumulator()
                points.append(
                    StatsUsageTrendPoint(
                        bucketStart: cursor,
                        runCount: acc.runs,
                        tokens: acc.tokens,
                        costUsd: acc.costUsd
                    )
                )
                let component: Calendar.Component = granularity == .day ? .day : .weekOfYear
                guard let nextRaw = calendar.date(byAdding: component, value: 1, to: cursor) else {
                    break
                }
                // Always re-normalize to local bucket start so midnight DST offsets
                // (e.g. 01:00 on spring-forward days) never accumulate past the final bucket.
                let next = bucketStart(for: nextRaw)
                guard next > cursor else {
                    break
                }
                cursor = next
            }
            return StatsUsageTrend(granularity: granularity, points: points)
        }

        let sortedPoints = buckets.keys.sorted().map { key in
            let acc = buckets[key] ?? Accumulator()
            return StatsUsageTrendPoint(
                bucketStart: key,
                runCount: acc.runs,
                tokens: acc.tokens,
                costUsd: acc.costUsd
            )
        }
        return StatsUsageTrend(granularity: granularity, points: sortedPoints)
    }

    // MARK: - 3. Quality: Efficacy KPIs & Four-Quadrant Matrix

    public nonisolated static func qualitySummary(from report: StatsReportInfo) -> StatsQualitySummary {
        let runs = report.runs.filter { $0.latestEvent != .interactiveTurn }
        let deliveredFromRuns = runs.filter { $0.latestEvent == .delivered }.count
        let gapBlockedCount = runs.filter { $0.latestEvent == .gapBlocked }.count
        let deliveredCount = runs.isEmpty ? Int(report.overall.deliveries) : deliveredFromRuns
        let startDenom = deliveredCount + gapBlockedCount
        let briefFirstStartRate: Double? = startDenom > 0
            ? Double(deliveredCount) / Double(startDenom)
            : nil

        let hasOverallVerify = report.overall.verifyPassed > 0 || report.overall.verifyRework > 0
        let verifyPassed: UInt64 = hasOverallVerify
            ? report.overall.verifyPassed
            : UInt64(runs.filter { $0.latestEvent == .verifyPassed || $0.latestEvent == .needsHuman }.count)
        let verifyRework: UInt64 = hasOverallVerify
            ? report.overall.verifyRework
            : UInt64(runs.filter { $0.latestEvent == .verifyRework }.count)
        let verifyDenom = verifyPassed + verifyRework
        let verifyInterceptRate: Double? = verifyDenom > 0
            ? Double(verifyRework) / Double(verifyDenom)
            : nil

        let runsVerifyRework = UInt64(runs.filter { $0.latestEvent == .verifyRework }.count)
        let runsTechBug = UInt64(runs.filter {
            $0.latestEvent == .verifyRework && $0.reasonCode == .techBug
        }.count)

        let techBugCount: UInt64
        if !runs.isEmpty && (!hasOverallVerify || runsVerifyRework == verifyRework) {
            techBugCount = min(runsTechBug, verifyRework)
        } else if let overallRate = report.overall.techBugReworkRate, overallRate.isFinite, verifyDenom > 0 {
            let inferred = UInt64(max(0.0, (overallRate * Double(verifyDenom)).rounded()))
            techBugCount = min(inferred, verifyRework)
        } else {
            techBugCount = min(runsTechBug, verifyRework)
        }
        let specReworkCount = verifyRework >= techBugCount ? (verifyRework - techBugCount) : 0

        let techBugRate: Double?
        if let overallRate = report.overall.techBugReworkRate {
            techBugRate = overallRate
        } else if verifyDenom > 0 {
            techBugRate = Double(techBugCount) / Double(verifyDenom)
        } else {
            techBugRate = nil
        }

        return StatsQualitySummary(
            deliveredCount: deliveredCount,
            gapBlockedCount: gapBlockedCount,
            briefFirstStartRate: briefFirstStartRate,
            verifyPassedCount: verifyPassed,
            verifyReworkCount: verifyRework,
            verifyInterceptRate: verifyInterceptRate,
            techBugCount: techBugCount,
            specReworkCount: specReworkCount,
            techBugReworkRate: techBugRate
        )
    }

    public nonisolated static func efficiencyMatrix(from report: StatsReportInfo) -> StatsEfficiencyMatrix {
        struct FamilyModelKey: Hashable {
            let family: String
            let model: String?
        }

        var l3RunsByKey: [FamilyModelKey: [StatsRunInfo]] = [:]
        for run in report.runs {
            // Efficiency uses L3 deliveries that can be linked to a verification outcome.
            guard run.latestEvent == .delivered else { continue }
            let key = FamilyModelKey(
                family: run.modelFamily ?? "unknown",
                model: run.model
            )
            l3RunsByKey[key, default: []].append(run)
        }

        var familyModelTrialLookup: [FamilyModelKey: Bool] = [:]
        var knownFamilies: Set<String> = []
        for family in report.byModelFamily {
            knownFamilies.insert(family.name)
            for modelEntry in family.models {
                let key = FamilyModelKey(family: family.name, model: modelEntry.name)
                familyModelTrialLookup[key] = modelEntry.isTrial
            }
        }
        let modelTrialLookup = Dictionary(
            report.byModel.compactMap { entry -> (String, Bool)? in
                guard let name = entry.name else { return nil }
                return (name, entry.isTrial)
            },
            uniquingKeysWith: { first, _ in first }
        )
        var attributedModelCounts: [String: Int] = [:]
        for record in report.l3AttributedQuality {
            if let model = record.model {
                attributedModelCounts[model, default: 0] += 1
            }
        }

        var points: [StatsModelEfficiencyPoint] = []
        points.reserveCapacity(report.l3AttributedQuality.count)

        for record in report.l3AttributedQuality {
            let sampleCount = record.verifyPassed + record.verifyRework
            let firstPassRate = sampleCount > 0
                ? Double(record.verifyPassed) / Double(sampleCount)
                : 0.0

            let key = FamilyModelKey(family: record.modelFamily, model: record.model)
            let cohortRuns = l3RunsByKey[key] ?? []

            let l3Durations: [Double] = cohortRuns.compactMap { run in
                guard let duration = run.durationSec else { return nil }
                return Double(duration)
            }
            let medianDuration = median(l3Durations)

            var cacheReadSum = 0.0
            var reportedInputSum = 0.0
            var cohortTokens = 0.0
            var cohortCostSum = 0.0
            var cohortCostSamples = 0
            for run in cohortRuns {
                cohortTokens += runTokens(run)
                guard let usage = run.usage else { continue }
                if let cacheRead = usage.cacheReadTokens {
                    let input = Double(usage.inputTokens ?? 0)
                    let cacheWrite = Double(usage.cacheWriteTokens ?? 0)
                    let cr = Double(cacheRead)
                    cacheReadSum += cr
                    reportedInputSum += input + cr + cacheWrite
                }
                if let cost = usage.costUsd, cost.isFinite, cost >= 0 {
                    cohortCostSum += cost
                    cohortCostSamples += 1
                }
            }
            let cacheHitRate: Double? = reportedInputSum > 0 ? (cacheReadSum / reportedInputSum) : nil
            let costPerMillion: Double? = cohortCostSamples > 0
                ? StatsFormatter.costPerMillion(cost: cohortCostSum, tokens: cohortTokens)
                : nil

            let isTrial: Bool
            if let familyTrial = familyModelTrialLookup[key] {
                isTrial = familyTrial
            } else if !knownFamilies.contains(record.modelFamily),
                      let model = record.model,
                      attributedModelCounts[model] == 1 {
                isTrial = modelTrialLookup[model] ?? false
            } else {
                isTrial = false
            }

            let pointID = "\(record.modelFamily)::\(record.model ?? "")"
            points.append(
                StatsModelEfficiencyPoint(
                    id: pointID,
                    modelFamily: record.modelFamily,
                    model: record.model,
                    verifyPassed: record.verifyPassed,
                    verifyRework: record.verifyRework,
                    techBug: record.techBug,
                    sampleCount: sampleCount,
                    firstPassRate: firstPassRate,
                    reworkRate: record.reworkRate,
                    techBugReworkRate: record.techBugReworkRate,
                    medianDurationSec: medianDuration,
                    cacheHitRate: cacheHitRate,
                    costPerMillionUsd: costPerMillion,
                    isTrial: isTrial
                )
            )
        }

        points.sort { lhs, rhs in
            if lhs.sampleCount != rhs.sampleCount {
                return lhs.sampleCount > rhs.sampleCount
            }
            return lhs.id < rhs.id
        }

        let plotted = points.filter { $0.medianDurationSec != nil }
        let medianDurationRef = median(plotted.compactMap(\.medianDurationSec))
        let medianPassRef = median(plotted.map(\.firstPassRate))

        return StatsEfficiencyMatrix(
            points: points,
            medianDurationReference: medianDurationRef,
            medianFirstPassReference: medianPassRef
        )
    }

    // MARK: - 4. Rhythm: 24-Hour, Weekday, Periods, Streak, Night Share & Hosts

    public nonisolated static func rhythmSummary(
        from runs: [StatsRunInfo],
        timeZone: TimeZone = .current
    ) -> StatsRhythmSummary {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        calendar.firstWeekday = 2 // Monday

        var hourCounts = Array(repeating: 0, count: 24)
        var weekdayCounts = Array(repeating: 0, count: 7)
        var periodCounts: [StatsTimePeriod: Int] = [:]
        var periodTokens: [StatsTimePeriod: Double] = [:]
        var dayCounts: [Date: Int] = [:]
        var nightCount = 0
        var parsedCount = 0

        for run in runs {
            guard let date = parseTimestamp(run.ts) else { continue }
            parsedCount += 1

            let comps = calendar.dateComponents([.hour, .weekday], from: date)
            let hour = min(max(comps.hour ?? 0, 0), 23)
            hourCounts[hour] += 1

            // Gregorian Calendar weekday: 1 = Sunday, 2 = Monday ... 7 = Saturday -> 0 = Mon ... 6 = Sun
            let weekdayIndex = ((comps.weekday ?? 2) + 5) % 7
            weekdayCounts[weekdayIndex] += 1

            let period: StatsTimePeriod
            switch hour {
            case 6...11: period = .morning
            case 12...17: period = .afternoon
            case 18...23: period = .evening
            default: period = .lateNight
            }
            periodCounts[period, default: 0] += 1
            periodTokens[period, default: 0] += runTokens(run)

            if hour >= 19 || hour <= 4 {
                nightCount += 1
            }

            let dayStart = calendar.startOfDay(for: date)
            dayCounts[dayStart, default: 0] += 1
        }

        let sortedDays = dayCounts.keys.sorted()
        let activeDays = sortedDays.count
        var longestStreak = 0
        var currentStreak = 0
        var previousDay: Date?
        for day in sortedDays {
            if let prev = previousDay,
               let expectedNext = calendar.date(byAdding: .day, value: 1, to: prev),
               calendar.isDate(expectedNext, inSameDayAs: day) {
                currentStreak += 1
            } else {
                currentStreak = 1
            }
            if currentStreak > longestStreak {
                longestStreak = currentStreak
            }
            previousDay = day
        }

        let peakDay: StatsPeakDay? = sortedDays
            .max { lhs, rhs in
                let leftCount = dayCounts[lhs] ?? 0
                let rightCount = dayCounts[rhs] ?? 0
                if leftCount != rightCount {
                    return leftCount < rightCount
                }
                return lhs < rhs
            }
            .map { day in
                let comps = calendar.dateComponents([.year, .month, .day], from: day)
                let key = String(
                    format: "%04d-%02d-%02d",
                    comps.year ?? 0,
                    comps.month ?? 0,
                    comps.day ?? 0
                )
                return StatsPeakDay(dayStart: day, dateKey: key, runCount: dayCounts[day] ?? 0)
            }

        let hourly = (0..<24).map { hour in
            StatsHourBucket(hour: hour, runCount: hourCounts[hour], isNight: hour >= 19 || hour <= 4)
        }
        let weekdays = (0..<7).map { idx in
            StatsWeekdayBucket(weekdayIndex: idx, runCount: weekdayCounts[idx])
        }
        let periods = StatsTimePeriod.allCases.map { period in
            let count = periodCounts[period] ?? 0
            return StatsPeriodBucket(
                period: period,
                runCount: count,
                share: parsedCount > 0 ? Double(count) / Double(parsedCount) : 0,
                tokens: periodTokens[period] ?? 0
            )
        }
        let nightShare: Double? = parsedCount > 0 ? Double(nightCount) / Double(parsedCount) : nil

        return StatsRhythmSummary(
            hourly: hourly,
            weekdays: weekdays,
            periods: periods,
            activeDays: activeDays,
            longestStreakDays: longestStreak,
            peakDay: peakDay,
            nightRunCount: nightCount,
            parsedRunCount: parsedCount,
            nightShare: nightShare
        )
    }

    public nonisolated static func hostDistribution(from runs: [StatsRunInfo]) -> [StatsHostSummary] {
        guard !runs.isEmpty else { return [] }
        struct Acc {
            var count: Int = 0
            var tokens: Double = 0
            var costUsd: Double = 0
            var durations: [Double] = []
        }
        var grouped: [String: Acc] = [:]
        var totalTokens = 0.0
        for run in runs {
            let key = run.host.trimmingCharacters(in: .whitespacesAndNewlines)
            var acc = grouped[key] ?? Acc()
            acc.count += 1
            let tokens = runTokens(run)
            acc.tokens += tokens
            totalTokens += tokens
            acc.costUsd += runCostUsd(run)
            if let dur = run.durationSec {
                acc.durations.append(Double(dur))
            }
            grouped[key] = acc
        }
        let totalRuns = runs.count
        return grouped.map { host, acc in
            StatsHostSummary(
                host: host,
                runCount: acc.count,
                runShare: Double(acc.count) / Double(totalRuns),
                tokens: acc.tokens,
                tokenShare: totalTokens > 0 ? acc.tokens / totalTokens : 0,
                costUsd: acc.costUsd,
                medianDurationSec: median(acc.durations)
            )
        }.sorted { lhs, rhs in
            if lhs.runCount != rhs.runCount {
                return lhs.runCount > rhs.runCount
            }
            return lhs.host < rhs.host
        }
    }

    // MARK: - 5. Runs: Reverse Chronological Status & Keyword Filtering

    public nonisolated static func normalizeSearchQuery(_ searchText: String) -> String {
        searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
    }

    public nonisolated static func buildRunsSearchIndex(from runs: [StatsRunInfo]) -> StatsRunsSearchIndex {
        StatsRunsSearchIndex(runs: runs)
    }

    public nonisolated static func filterIndexedRuns(
        _ index: StatsRunsSearchIndex,
        status: StatsRunStatusFilter,
        normalizedQuery: String
    ) -> [StatsRunInfo] {
        var result: [StatsRunInfo] = []
        result.reserveCapacity(index.sortedEntries.count)
        for entry in index.sortedEntries {
            guard matchesStatusFilter(entry.run.latestEvent, filter: status) else { continue }
            if !normalizedQuery.isEmpty {
                let matched = entry.searchableFields.contains { $0.contains(normalizedQuery) }
                guard matched else { continue }
            }
            result.append(entry.run)
        }
        return result
    }

    public nonisolated static func duplicateModelNames(in points: [StatsModelEfficiencyPoint]) -> Set<String> {
        var counts: [String: Int] = [:]
        for point in points {
            if let model = point.model, !model.isEmpty {
                counts[model, default: 0] += 1
            }
        }
        return Set(counts.compactMap { $0.value > 1 ? $0.key : nil })
    }

    public nonisolated static func buildOverviewSnapshot(from report: StatsReportInfo) -> StatsOverviewSnapshot {
        StatsOverviewSnapshot(
            executionSummary: l3ExecutionSummary(from: report.runs, fallback: report.overall),
            tokenSlices: tokenComposition(from: report.overall.tokens),
            roleSlices: roleBreakdown(from: report.runs),
            outcomeSlices: outcomeBreakdown(from: report.runs)
        )
    }

    public nonisolated static func buildUsageSnapshot(
        from report: StatsReportInfo,
        timeZone: TimeZone = .current
    ) -> StatsUsageSnapshot {
        StatsUsageSnapshot(
            trend: usageTrend(from: report.runs, timeZone: timeZone),
            totalTokens: StatsFormatter.totalTokens(report.overall.tokens),
            hasUnroutedInteractive: hasUnroutedInteractiveRuns(in: report.runs),
            families: sortedBreakdownFamilies(report.byModelFamily),
            models: sortedBreakdownModels(report.byModel),
            engines: sortedBreakdownGroups(report.byEngine),
            profiles: sortedBreakdownGroups(report.byProfile),
            workspaces: sortedBreakdownGroups(report.byWorkspace)
        )
    }

    public nonisolated static func buildQualitySnapshot(from report: StatsReportInfo) -> StatsQualitySnapshot {
        let matrix = efficiencyMatrix(from: report)
        return StatsQualitySnapshot(
            summary: qualitySummary(from: report),
            matrix: matrix,
            duplicateModelNames: duplicateModelNames(in: matrix.points)
        )
    }

    public nonisolated static func buildRhythmSnapshot(
        from report: StatsReportInfo,
        timeZone: TimeZone = .current
    ) -> StatsRhythmSnapshot {
        StatsRhythmSnapshot(
            rhythm: rhythmSummary(from: report.runs, timeZone: timeZone),
            hosts: hostDistribution(from: report.runs)
        )
    }

    public nonisolated static func matchesStatusFilter(
        _ event: EventKindInfo,
        filter: StatsRunStatusFilter
    ) -> Bool {
        switch filter {
        case .all:
            return true
        case .interactive:
            return event == .interactiveTurn
        case .passed:
            switch event {
            case .delivered, .verifyPassed, .needsHuman, .handoffDelivered,
                 .humanSignedOff, .lightDone, .manualOverride:
                return true
            default:
                return false
            }
        case .rework:
            return event == .verifyRework
        case .blocked:
            switch event {
            case .gapBlocked, .externalBlocked, .handoffEscalated:
                return true
            default:
                return false
            }
        case .failed:
            return event == .failed || event == .aborted
        }
    }

    public nonisolated static func filteredRuns(
        from runs: [StatsRunInfo],
        status: StatsRunStatusFilter,
        searchText: String
    ) -> [StatsRunInfo] {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var keyed: [(run: StatsRunInfo, timestamp: TimeInterval?)] = []
        keyed.reserveCapacity(runs.count)
        for run in runs {
            guard matchesStatusFilter(run.latestEvent, filter: status) else { continue }
            if !query.isEmpty {
                let fields: [String?] = [
                    run.taskId,
                    run.briefVersion,
                    run.workspace,
                    run.host,
                    run.profile,
                    run.model,
                    run.engine,
                    run.summary,
                ]
                let matched = fields.contains { value in
                    guard let value, !value.isEmpty else { return false }
                    return value.lowercased().contains(query)
                }
                guard matched else { continue }
            }
            keyed.append((run: run, timestamp: parseTimestamp(run.ts)?.timeIntervalSince1970))
        }
        keyed.sort { lhs, rhs in
            if let left = lhs.timestamp, let right = rhs.timestamp, left != right {
                return left > right
            }
            if lhs.run.ts != rhs.run.ts {
                return lhs.run.ts > rhs.run.ts
            }
            return lhs.run.eventId > rhs.run.eventId
        }
        return keyed.map(\.run)
    }
}
