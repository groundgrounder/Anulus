import AnulusCore
import AppKit
import Charts
import SwiftUI

extension StatsSection {
    public var title: String {
        switch self {
        case .overview: L10n.string("stats.nav.overview")
        case .usage: L10n.string("stats.nav.usage")
        case .quality: L10n.string("stats.nav.quality")
        case .rhythm: L10n.string("stats.nav.rhythm")
        case .runs: L10n.string("stats.nav.runs")
        }
    }

    var icon: String {
        switch self {
        case .overview: "square.grid.2x2"
        case .usage: "chart.bar"
        case .quality: "checkmark.seal"
        case .rhythm: "clock"
        case .runs: "list.bullet.rectangle"
        }
    }
}

private extension StatsRunStatusFilter {
    var title: String {
        switch self {
        case .all: L10n.string("stats.runs.filter.all")
        case .interactive: L10n.string("stats.runs.filter.interactive")
        case .passed: L10n.string("stats.runs.filter.passed")
        case .rework: L10n.string("stats.runs.filter.rework")
        case .blocked: L10n.string("stats.runs.filter.blocked")
        case .failed: L10n.string("stats.runs.filter.failed")
        }
    }
}

private extension StatsTrendMetric {
    var title: String {
        switch self {
        case .tokens: L10n.string("stats.trend.tokens")
        case .cost: L10n.string("stats.trend.cost")
        }
    }
}

private extension StatsTokenKind {
    var title: String {
        switch self {
        case .input: L10n.string("stats.token.input")
        case .cache: L10n.string("stats.token.cache")
        case .output: L10n.string("stats.token.output")
        case .reasoning: L10n.string("stats.token.reasoning")
        }
    }

    func color(dark: Bool) -> Color {
        switch self {
        case .input: return .accentColor
        case .cache: return ChromePalette.success(dark: dark)
        case .output: return ChromePalette.amber(dark: dark)
        case .reasoning: return Color(nsColor: .systemPurple)
        }
    }
}

private extension StatsRoleKind {
    var title: String {
        switch self {
        case .l1: L10n.string("stats.role.l1")
        case .l2: L10n.string("stats.role.l2")
        case .l3: L10n.string("stats.role.l3")
        case .verify: L10n.string("stats.role.verify")
        }
    }

    func color(dark: Bool) -> Color {
        switch self {
        case .l1: return Color(nsColor: .systemPurple)
        case .l2: return Color(nsColor: .systemTeal)
        case .l3: return .accentColor
        case .verify: return ChromePalette.success(dark: dark)
        }
    }
}

private extension StatsOutcomeKind {
    var title: String {
        switch self {
        case .passed: L10n.string("stats.outcome.passed")
        case .techRework: L10n.string("stats.outcome.tech_rework")
        case .specRework: L10n.string("stats.outcome.spec_rework")
        case .gapBlocked: L10n.string("stats.outcome.gap_blocked")
        case .blockedOrFailed: L10n.string("stats.outcome.blocked_failed")
        }
    }

    func color(dark: Bool) -> Color {
        switch self {
        case .passed: return ChromePalette.success(dark: dark)
        case .techRework: return ChromePalette.danger(dark: dark)
        case .specRework: return ChromePalette.amber(dark: dark)
        case .gapBlocked: return Color(nsColor: .systemIndigo)
        case .blockedOrFailed: return Color.secondary
        }
    }
}

private extension StatsTimePeriod {
    var title: String {
        switch self {
        case .morning: L10n.string("stats.period.morning")
        case .afternoon: L10n.string("stats.period.afternoon")
        case .evening: L10n.string("stats.period.evening")
        case .lateNight: L10n.string("stats.period.late_night")
        }
    }
}

private struct QualityBarSegment: Identifiable {
    let id: String
    let modelLabel: String
    let kind: StatsOutcomeKind
    let count: Int
}

private struct BreakdownData {
    let families: [StatsFamilyStatsInfo]
    let models: [StatsModelStatsInfo]
    let engines: [StatsGroupStatsInfo]
    let profiles: [StatsGroupStatsInfo]
    let workspaces: [StatsGroupStatsInfo]
}

private struct BreakdownChartItem {
    let id: String
    let label: String
    let tokens: Double
    let runs: UInt64
    let isTrial: Bool
}

/// Semantic value tinting for borderless dashboard KPI primary figures.
public enum StatsKpiTone: Equatable, Sendable {
    case primary
    case secondary
    case success
    case amber

    func color(dark: Bool) -> Color {
        switch self {
        case .primary: return .primary
        case .secondary: return .secondary
        case .success: return ChromePalette.success(dark: dark)
        case .amber: return ChromePalette.amber(dark: dark)
        }
    }
}

/// Resolved presentation model for a single column inside a borderless KPI strip.
public struct StatsKpiItem: Identifiable, Equatable, Sendable {
    public let id: String
    public let title: String
    public let value: String
    public let tone: StatsKpiTone
    public let detail: String
    public let tooltip: String?

    public init(
        id: String,
        title: String,
        value: String,
        tone: StatsKpiTone = .primary,
        detail: String,
        tooltip: String? = nil
    ) {
        self.id = id
        self.title = title
        self.value = value
        self.tone = tone
        self.detail = detail
        self.tooltip = tooltip
    }
}

/// Full-height Liquid Glass sidebar navigation for the independent Run Statistics window.
struct StatsSidebarView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var model: StatsStore

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var prefersOpaqueSurface: Bool { increasedContrast || reduceTransparency }

    var body: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 3) {
                ForEach(StatsSection.allCases) { section in
                    StatsNavRow(
                        title: section.title,
                        icon: section.icon,
                        selected: model.selectedSection == section,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency,
                        accessibilityIdentifier: "stats-nav-\(section.rawValue)"
                    ) {
                        model.selectedSection = section
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.top, 8)
            .padding(.bottom, 12)
        }
        .scrollIndicators(.automatic)
        .scrollEdgeEffectStyle(.soft, for: .vertical)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background {
            if prefersOpaqueSurface {
                ChromePalette.sidebarSurface(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
                .ignoresSafeArea()
            }
        }
    }
}

/// Native macOS five-module Run Statistics detail canvas with Swift Charts visualizations
/// and borderless top KPI strips paired with a native AppKit split sidebar and unified toolbar.
public struct StatsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var model: StatsStore
    let autoLoad: Bool
    @State private var detailWidth: CGFloat = 0

    public init(
        model: StatsStore,
        autoLoad: Bool = true
    ) {
        self.model = model
        self.autoLoad = autoLoad
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var hairline: CGFloat {
        ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
    }

    private var cardFill: Color {
        ChromePalette.settingsCardFill(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    private var cardBorder: Color {
        ChromePalette.settingsCardBorder(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    private var subtleFill: Color {
        let reinforced = increasedContrast || reduceTransparency
        return dark
            ? Color.white.opacity(reinforced ? 0.08 : 0.04)
            : Color.black.opacity(reinforced ? 0.045 : 0.022)
    }

    private var isCompactOverview: Bool {
        detailWidth > 0 && detailWidth < 760
    }

    private var tokenDonutSize: CGFloat {
        guard detailWidth > 0 else { return 148 }
        let t = min(max((detailWidth - 680) / (840 - 680), 0), 1)
        return (104 + (148 - 104) * t).rounded()
    }

    public var body: some View {
        VStack(spacing: 0) {
            if let exportErr = model.exportErrorMessage {
                exportErrorBanner(exportErr)
            }

            contentBody
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
            if abs(width - detailWidth) >= 0.5 {
                detailWidth = width
            }
        }
        .task {
            if autoLoad {
                await model.reload()
            }
        }
    }

    private func exportErrorBanner(_ exportErr: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(ChromePalette.danger(dark: dark))
            Text(exportErr)
                .font(.system(size: 12))
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button {
                model.dismissExportError()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 20, height: 20)
            }
            .buttonStyle(.plain)
            .help(L10n.string("action.dismiss"))
            .accessibilityLabel(L10n.string("action.dismiss"))
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 8)
        .background(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: hairline)
        }
        .accessibilityIdentifier("stats-export-error-banner")
    }

    @ViewBuilder
    private var contentBody: some View {
        if model.isLoading && model.report == nil {
            VStack(spacing: 10) {
                ProgressView()
                Text(L10n.string("common.loading"))
                    .font(.system(size: 12.5))
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let err = model.errorMessage {
            VStack(spacing: 10) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 24, weight: .light))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
                Text(err)
                    .font(.system(size: 13))
                    .foregroundStyle(.secondary)
                Button(L10n.string("action.reload")) {
                    Task { await model.reload() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let report = model.report {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch model.selectedSection {
                    case .overview: overviewModule(report)
                    case .usage: usageModule(report)
                    case .quality: qualityModule(report)
                    case .rhythm: rhythmModule(report)
                    case .runs: runsModule(report)
                    }
                }
                .padding(18)
            }
            .scrollEdgeEffectStyle(.soft, for: .vertical)
        } else {
            Text(L10n.string("stats.empty"))
                .font(.system(size: 13))
                .foregroundStyle(.tertiary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    // MARK: - Module 1: Overview

    private func overviewModule(_ report: StatsReportInfo) -> some View {
        let tokenSlices = StatsAnalytics.tokenComposition(from: report.overall.tokens)
        let roleSlices = StatsAnalytics.roleBreakdown(from: report.runs)
        let outcomeSlices = StatsAnalytics.outcomeBreakdown(from: report.runs)

        return VStack(alignment: .leading, spacing: 16) {
            overviewKpiRow(report.overall, runs: report.runs)

            HStack(alignment: .top, spacing: 14) {
                tokenCompositionCard(tokenSlices)
                    .frame(maxWidth: .infinity)
                roleShareCard(roleSlices)
                    .frame(maxWidth: .infinity)
            }

            outcomeDistributionCard(outcomeSlices)
        }
    }

    // MARK: - KPI Presentation Builders

    public static func overviewKpiItems(
        for metrics: StatsMetricsInfo,
        runs: [StatsRunInfo] = []
    ) -> [StatsKpiItem] {
        let execution = StatsAnalytics.l3ExecutionSummary(from: runs, fallback: metrics)
        let passRate = StatsFormatter.firstPassRate(passed: metrics.verifyPassed, rework: metrics.verifyRework)
        let passTone: StatsKpiTone = {
            guard let passRate else { return .secondary }
            return passRate >= 0.80 ? .success : .amber
        }()
        let totalTokens = StatsFormatter.totalTokens(metrics.tokens)
        let tokenDetail = L10n.format(
            "stats.kpi.token_cache_hit",
            StatsFormatter.formatPercent(metrics.cacheHitRate)
        )

        let cost = StatsFormatter.totalCost(metrics.cost)
        let fourthItem: StatsKpiItem
        if let cost {
            let unitCost: Double? = {
                guard cost.isFinite, cost >= 0, totalTokens.isFinite, totalTokens > 0 else { return nil }
                let rate = cost / (totalTokens / 1_000_000)
                return rate.isFinite ? rate : nil
            }()
            let unitCostText = unitCost.map {
                L10n.format("stats.cost.per_million_value", StatsFormatter.formatUSD($0))
            } ?? L10n.string("stats.unavailable")
            fourthItem = StatsKpiItem(
                id: "overview-cost",
                title: L10n.string("stats.kpi.equivalent_cost"),
                value: StatsFormatter.formatUSD(cost),
                tone: .primary,
                detail: L10n.format("stats.kpi.cost_avg_detail", unitCostText),
                tooltip: Self.costBreakdownTooltip(metrics.cost)
            )
        } else {
            fourthItem = StatsKpiItem(
                id: "overview-duration",
                title: L10n.string("stats.kpi.median_duration"),
                value: StatsFormatter.formatDuration(metrics.medianDurationSec),
                tone: .primary,
                detail: L10n.format("stats.kpi.p90_duration", StatsFormatter.formatDurationInt(metrics.p90DurationSec)),
                tooltip: nil
            )
        }

        return [
            StatsKpiItem(
                id: "overview-runs",
                title: L10n.string("stats.kpi.executions"),
                value: StatsFormatter.groupedInteger(execution.totalCount),
                tone: .primary,
                detail: L10n.format(
                    "stats.kpi.execution_counts",
                    StatsFormatter.groupedInteger(execution.deliveredCount),
                    StatsFormatter.groupedInteger(execution.failedCount)
                )
            ),
            StatsKpiItem(
                id: "overview-first-pass",
                title: L10n.string("stats.kpi.first_pass"),
                value: StatsFormatter.formatPercent(passRate),
                tone: passTone,
                detail: L10n.format(
                    "stats.kpi.quality_counts",
                    StatsFormatter.groupedInteger(metrics.verifyPassed),
                    StatsFormatter.groupedInteger(metrics.verifyRework)
                )
            ),
            StatsKpiItem(
                id: "overview-tokens",
                title: L10n.string("stats.metric.tokens"),
                value: StatsFormatter.compactTokens(totalTokens),
                tone: .primary,
                detail: tokenDetail,
                tooltip: L10n.format("stats.kpi.reasoning", StatsFormatter.compactTokens(Double(metrics.tokens.reasoning) ?? 0))
            ),
            fourthItem,
        ]
    }

    public static func qualityKpiItems(for summary: StatsQualitySummary) -> [StatsKpiItem] {
        let firstStartTone: StatsKpiTone = {
            guard let rate = summary.briefFirstStartRate else { return .secondary }
            return rate >= 0.85 ? .success : .amber
        }()
        let techReworkTone: StatsKpiTone = {
            guard let rate = summary.techBugReworkRate else { return .secondary }
            return rate < 0.15 ? .success : .amber
        }()
        return [
            StatsKpiItem(
                id: "quality-first-start",
                title: L10n.string("stats.kpi.brief_first_start"),
                value: StatsFormatter.formatPercent(summary.briefFirstStartRate),
                tone: firstStartTone,
                detail: L10n.format(
                    "stats.kpi.brief_first_start_detail",
                    StatsFormatter.groupedInteger(UInt64(summary.deliveredCount)),
                    StatsFormatter.groupedInteger(UInt64(summary.gapBlockedCount))
                )
            ),
            StatsKpiItem(
                id: "quality-intercept",
                title: L10n.string("stats.kpi.verify_intercept"),
                value: StatsFormatter.formatPercent(summary.verifyInterceptRate),
                tone: .primary,
                detail: L10n.format(
                    "stats.kpi.verify_intercept_detail",
                    StatsFormatter.groupedInteger(summary.verifyPassedCount),
                    StatsFormatter.groupedInteger(summary.verifyReworkCount)
                )
            ),
            StatsKpiItem(
                id: "quality-tech-rework",
                title: L10n.string("stats.metric.tech_bug_rate"),
                value: StatsFormatter.formatPercent(summary.techBugReworkRate),
                tone: techReworkTone,
                detail: L10n.format(
                    "stats.kpi.tech_rework_detail",
                    StatsFormatter.groupedInteger(summary.techBugCount),
                    StatsFormatter.groupedInteger(summary.specReworkCount)
                )
            ),
        ]
    }

    public static func rhythmKpiItems(for rhythm: StatsRhythmSummary) -> [StatsKpiItem] {
        [
            StatsKpiItem(
                id: "rhythm-active-days",
                title: L10n.string("stats.kpi.active_days"),
                value: L10n.format("stats.rhythm.days_value", StatsFormatter.groupedInteger(UInt64(rhythm.activeDays))),
                tone: .primary,
                detail: L10n.format("stats.rhythm.total_runs_detail", StatsFormatter.groupedInteger(UInt64(rhythm.parsedRunCount)))
            ),
            StatsKpiItem(
                id: "rhythm-streak",
                title: L10n.string("stats.kpi.longest_streak"),
                value: L10n.format("stats.rhythm.days_value", StatsFormatter.groupedInteger(UInt64(rhythm.longestStreakDays))),
                tone: .primary,
                detail: L10n.string("stats.rhythm.streak_detail")
            ),
            StatsKpiItem(
                id: "rhythm-peak",
                title: L10n.string("stats.kpi.peak_day"),
                value: rhythm.peakDay.map {
                    L10n.format("stats.rhythm.runs_value", StatsFormatter.groupedInteger(UInt64($0.runCount)))
                } ?? L10n.string("stats.unavailable"),
                tone: .primary,
                detail: rhythm.peakDay?.dateKey ?? L10n.string("stats.unavailable")
            ),
            StatsKpiItem(
                id: "rhythm-night",
                title: L10n.string("stats.kpi.night_share"),
                value: StatsFormatter.formatPercent(rhythm.nightShare),
                tone: .primary,
                detail: L10n.format("stats.rhythm.night_window", StatsFormatter.groupedInteger(UInt64(rhythm.nightRunCount)))
            ),
        ]
    }

    private func overviewKpiRow(_ metrics: StatsMetricsInfo, runs: [StatsRunInfo]) -> some View {
        kpiStrip(Self.overviewKpiItems(for: metrics, runs: runs))
    }

    private func tokenCompositionCard(_ slices: [StatsTokenCompositionSlice]) -> some View {
        let nonZero = slices.filter { $0.tokens > 0 }
        let minVisualShare = nonZero.count > 1 ? min(0.03, 0.5 / Double(nonZero.count)) : 1.0
        let angularInset: CGFloat = nonZero.count > 1 ? 1.0 : 0
        let compact = isCompactOverview
        let donutSize = tokenDonutSize
        return chartCard(title: L10n.string("stats.section.token_composition")) {
            if nonZero.isEmpty {
                emptyChartPlaceholder
            } else {
                HStack(alignment: .center, spacing: compact ? 10 : 14) {
                    Chart(nonZero) { slice in
                        SectorMark(
                            angle: .value(
                                L10n.string("stats.column.tokens"),
                                max(slice.share, minVisualShare)
                            ),
                            innerRadius: .ratio(0.62),
                            angularInset: angularInset
                        )
                        .cornerRadius(2)
                        .foregroundStyle(slice.kind.color(dark: dark))
                    }
                    .chartLegend(.hidden)
                    .frame(width: donutSize, height: donutSize)

                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(slices) { slice in
                            HStack(spacing: 0) {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(slice.kind.color(dark: dark))
                                        .frame(width: 7, height: 7)
                                    Text(slice.kind.title)
                                        .font(.system(size: compact ? 11 : 11.5))
                                        .foregroundStyle(.primary)
                                        .lineLimit(1)
                                        .layoutPriority(1)
                                }
                                Spacer(minLength: 4)
                                HStack(spacing: compact ? 4 : 6) {
                                    Text(StatsFormatter.compactTokens(slice.tokens))
                                        .font(.system(size: compact ? 11 : 11.5, weight: .medium))
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                    Text(StatsFormatter.formatPercent(slice.share))
                                        .font(.system(size: compact ? 10.5 : 11))
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                        .frame(width: compact ? 36 : 40, alignment: .trailing)
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .frame(minHeight: 158)
            }
        }
    }

    private func roleShareCard(_ slices: [StatsRoleSlice]) -> some View {
        let nonZero = slices.filter { $0.tokens > 0 }
        let minVisualShare = nonZero.count > 1 ? min(0.03, 0.5 / Double(nonZero.count)) : 1.0
        let angularInset: CGFloat = nonZero.count > 1 ? 1.0 : 0
        let compact = isCompactOverview
        let donutSize = tokenDonutSize
        return chartCard(title: L10n.string("stats.section.role_share")) {
            if nonZero.isEmpty {
                emptyChartPlaceholder
            } else {
                HStack(alignment: .center, spacing: compact ? 10 : 14) {
                    Chart(nonZero) { slice in
                        SectorMark(
                            angle: .value(
                                L10n.string("stats.column.tokens"),
                                max(slice.tokenShare, minVisualShare)
                            ),
                            innerRadius: .ratio(0.62),
                            angularInset: angularInset
                        )
                        .cornerRadius(2)
                        .foregroundStyle(slice.role.color(dark: dark))
                    }
                    .chartLegend(.hidden)
                    .frame(width: donutSize, height: donutSize)

                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(slices) { slice in
                            HStack(spacing: 0) {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(slice.role.color(dark: dark))
                                        .frame(width: 7, height: 7)
                                    Text(slice.role.title)
                                        .font(.system(size: compact ? 11 : 11.5))
                                        .foregroundStyle(.primary)
                                        .lineLimit(1)
                                        .layoutPriority(1)
                                }
                                Spacer(minLength: 4)
                                HStack(spacing: compact ? 4 : 6) {
                                    Text(StatsFormatter.compactTokens(slice.tokens))
                                        .font(.system(size: compact ? 11 : 11.5, weight: .medium))
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                    Text(StatsFormatter.formatPercent(slice.tokenShare))
                                        .font(.system(size: compact ? 10.5 : 11))
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                        .frame(width: compact ? 36 : 40, alignment: .trailing)
                                }
                            }
                            .accessibilityElement(children: .combine)
                            .accessibilityLabel(slice.role.title)
                            .accessibilityValue(StatsFormatter.formatPercent(slice.tokenShare))
                            .accessibilityIdentifier("stats-role-row-\(slice.role.rawValue)")
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .frame(minHeight: 158)
            }
        }
    }

    private func outcomeDistributionCard(_ slices: [StatsOutcomeSlice]) -> some View {
        let total = slices.reduce(0) { $0 + $1.count }
        let nonZero = slices.filter { $0.count > 0 }
        return chartCard(title: L10n.string("stats.section.outcome_distribution")) {
            if total == 0 {
                emptyChartPlaceholder
            } else {
                VStack(alignment: .leading, spacing: 12) {
                    Chart(nonZero) { slice in
                        BarMark(
                            x: .value(L10n.string("stats.column.runs"), slice.count),
                            stacking: .normalized
                        )
                        .foregroundStyle(slice.kind.color(dark: dark))
                    }
                    .chartXAxis(.hidden)
                    .chartYAxis(.hidden)
                    .chartLegend(.hidden)
                    .frame(height: 18)
                    .clipShape(Capsule())

                    HStack(spacing: 12) {
                        ForEach(slices) { slice in
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(slice.kind.color(dark: dark))
                                        .frame(width: 7, height: 7)
                                    Text(slice.kind.title)
                                        .font(.system(size: 11))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                }
                                HStack(alignment: .firstTextBaseline, spacing: 5) {
                                    Text(StatsFormatter.groupedInteger(UInt64(slice.count)))
                                        .font(.system(size: 15, weight: .semibold))
                                        .monospacedDigit()
                                    Text(StatsFormatter.formatPercent(slice.share))
                                        .font(.system(size: 11))
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            }
        }
    }

    // MARK: - Module 2: Usage

    private func usageModule(_ report: StatsReportInfo) -> some View {
        let trend = StatsAnalytics.usageTrend(from: report.runs)
        return VStack(alignment: .leading, spacing: 16) {
            usageTrendCard(trend)
            breakdownSection(report)
        }
    }

    private func usageTrendCard(_ trend: StatsUsageTrend) -> some View {
        let title = trend.granularity == .week
            ? L10n.string("stats.section.usage_trend_weekly")
            : L10n.string("stats.section.usage_trend_daily")
        let metric = model.trendMetric
        let maxValue = trend.points.map { metric == .tokens ? $0.tokens : $0.costUsd }.max() ?? 0

        return chartCard(title: title, trailing: {
            Picker(L10n.string("stats.trend.metric_label"), selection: $model.trendMetric) {
                ForEach(StatsTrendMetric.allCases) { item in
                    Text(item.title).tag(item)
                }
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .controlSize(.small)
            .fixedSize(horizontal: true, vertical: false)
        }) {
            if trend.points.isEmpty {
                emptyChartPlaceholder
            } else {
                Chart(trend.points) { point in
                    let yVal = metric == .tokens ? point.tokens : point.costUsd
                    BarMark(
                        x: .value(
                            L10n.string("stats.column.time"),
                            point.bucketStart,
                            unit: trend.granularity == .week ? .weekOfYear : .day
                        ),
                        y: .value(metric.title, yVal)
                    )
                    .cornerRadius(3)
                    .foregroundStyle(metric == .tokens ? Color.accentColor : ChromePalette.success(dark: dark))
                }
                .chartXAxis {
                    AxisMarks(values: .automatic(desiredCount: min(trend.points.count, 7))) { value in
                        AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                            .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        if let date = value.as(Date.self) {
                            AxisValueLabel {
                                Text(Self.shortMonthDay(date))
                                    .font(.system(size: 10.5))
                                    .monospacedDigit()
                            }
                        }
                    }
                }
                .chartYAxis {
                    AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { value in
                        AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                            .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        if let num = value.as(Double.self) {
                            AxisValueLabel {
                                Text(metric == .tokens
                                     ? StatsFormatter.compactTokens(num)
                                     : StatsFormatter.formatUSD(num))
                                    .font(.system(size: 10.5))
                                    .monospacedDigit()
                            }
                        }
                    }
                }
                .chartYScale(domain: 0...max(maxValue * 1.15, 1))
                .frame(height: 184)
            }
        }
    }

    private func breakdownChartID(prefix: String, name: String?) -> String {
        guard let name else { return "\(prefix)-0-" }
        return "\(prefix)-1-\(name)"
    }

    private func breakdownChartItems(
        from data: BreakdownData,
        hasUnroutedInteractive: Bool
    ) -> [BreakdownChartItem] {
        switch model.activeBreakdownTab {
        case .modelFamily:
            return data.families.map { family in
                BreakdownChartItem(
                    id: breakdownChartID(prefix: "fam", name: family.name),
                    label: StatsFormatter.displayFamily(family.name),
                    tokens: StatsFormatter.totalTokens(family.metrics.tokens),
                    runs: family.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .model:
            return data.models.map { row in
                BreakdownChartItem(
                    id: breakdownChartID(prefix: "mod", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: row.isTrial
                )
            }
        case .engine:
            return data.engines.map { row in
                BreakdownChartItem(
                    id: breakdownChartID(prefix: "eng", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .profile:
            return data.profiles.map { row in
                BreakdownChartItem(
                    id: breakdownChartID(prefix: "pro", name: row.name),
                    label: StatsFormatter.displayProfileName(
                        row.name,
                        hasUnroutedInteractive: hasUnroutedInteractive
                    ),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        case .workspace:
            return data.workspaces.map { row in
                BreakdownChartItem(
                    id: breakdownChartID(prefix: "ws", name: row.name),
                    label: StatsFormatter.displayOptionalName(row.name),
                    tokens: StatsFormatter.totalTokens(row.metrics.tokens),
                    runs: row.metrics.totalRuns,
                    isTrial: false
                )
            }
        }
    }

    private func breakdownDonutData(
        from items: [BreakdownChartItem]
    ) -> (
        tokenSlices: [StatsBreakdownSlice],
        runSlices: [StatsBreakdownRunSlice],
        colorIndexById: [String: Int]
    ) {
        let otherLabel = L10n.string("stats.other")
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
        return (tokenSlices, runSlices, colorIndexById)
    }

    private func breakdownSliceColor(
        id: String,
        isOther: Bool,
        fallbackIndex: Int,
        colorIndexById: [String: Int]
    ) -> Color {
        if isOther { return Color(nsColor: .systemGray) }
        return modelSeriesColor(index: colorIndexById[id] ?? fallbackIndex)
    }

    private func breakdownTokenShareCard(
        _ slices: [StatsBreakdownSlice],
        colorIndexById: [String: Int]
    ) -> some View {
        let nonZero = slices.filter { $0.tokens > 0 }
        let minVisualShare = nonZero.count > 1 ? min(0.03, 0.5 / Double(nonZero.count)) : 1.0
        let angularInset: CGFloat = nonZero.count > 1 ? 1.0 : 0
        let compact = isCompactOverview
        let donutSize = tokenDonutSize

        return chartCard(title: L10n.string("stats.column.token_share")) {
            if nonZero.isEmpty {
                emptyChartPlaceholder
            } else {
                HStack(alignment: .center, spacing: compact ? 10 : 14) {
                    Chart {
                        ForEach(Array(nonZero.enumerated()), id: \.element.id) { index, slice in
                            SectorMark(
                                angle: .value(
                                    L10n.string("stats.column.tokens"),
                                    max(slice.share, minVisualShare)
                                ),
                                innerRadius: .ratio(0.62),
                                angularInset: angularInset
                            )
                            .cornerRadius(2)
                            .foregroundStyle(
                                breakdownSliceColor(
                                    id: slice.id,
                                    isOther: slice.isOther,
                                    fallbackIndex: index,
                                    colorIndexById: colorIndexById
                                )
                            )
                        }
                    }
                    .chartLegend(.hidden)
                    .frame(width: donutSize, height: donutSize)

                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(Array(nonZero.enumerated()), id: \.element.id) { index, slice in
                            HStack(spacing: 0) {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(
                                            breakdownSliceColor(
                                                id: slice.id,
                                                isOther: slice.isOther,
                                                fallbackIndex: index,
                                                colorIndexById: colorIndexById
                                            )
                                        )
                                        .frame(width: 7, height: 7)
                                    Text(slice.label)
                                        .font(.system(size: compact ? 11 : 11.5))
                                        .foregroundStyle(.primary)
                                        .lineLimit(1)
                                        .truncationMode(.tail)
                                        .layoutPriority(1)
                                }
                                Spacer(minLength: 4)
                                HStack(spacing: compact ? 4 : 6) {
                                    Text(StatsFormatter.compactTokens(slice.tokens))
                                        .font(.system(size: compact ? 11 : 11.5, weight: .medium))
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                    Text(StatsFormatter.formatPercent(slice.share))
                                        .font(.system(size: compact ? 10.5 : 11))
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                        .frame(width: compact ? 36 : 40, alignment: .trailing)
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .frame(minHeight: 158)
            }
        }
    }

    private func breakdownRunShareCard(
        _ slices: [StatsBreakdownRunSlice],
        colorIndexById: [String: Int]
    ) -> some View {
        let nonZero = slices.filter { $0.runs > 0 }
        let minVisualShare = nonZero.count > 1 ? min(0.03, 0.5 / Double(nonZero.count)) : 1.0
        let angularInset: CGFloat = nonZero.count > 1 ? 1.0 : 0
        let compact = isCompactOverview
        let donutSize = tokenDonutSize

        return chartCard(title: L10n.string("stats.section.run_share")) {
            if nonZero.isEmpty {
                emptyChartPlaceholder
            } else {
                HStack(alignment: .center, spacing: compact ? 10 : 14) {
                    Chart {
                        ForEach(Array(nonZero.enumerated()), id: \.element.id) { index, slice in
                            SectorMark(
                                angle: .value(
                                    L10n.string("stats.column.runs"),
                                    max(slice.share, minVisualShare)
                                ),
                                innerRadius: .ratio(0.62),
                                angularInset: angularInset
                            )
                            .cornerRadius(2)
                            .foregroundStyle(
                                breakdownSliceColor(
                                    id: slice.id,
                                    isOther: slice.isOther,
                                    fallbackIndex: index,
                                    colorIndexById: colorIndexById
                                )
                            )
                        }
                    }
                    .chartLegend(.hidden)
                    .frame(width: donutSize, height: donutSize)

                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(Array(nonZero.enumerated()), id: \.element.id) { index, slice in
                            HStack(spacing: 0) {
                                HStack(spacing: 5) {
                                    Circle()
                                        .fill(
                                            breakdownSliceColor(
                                                id: slice.id,
                                                isOther: slice.isOther,
                                                fallbackIndex: index,
                                                colorIndexById: colorIndexById
                                            )
                                        )
                                        .frame(width: 7, height: 7)
                                    Text(slice.label)
                                        .font(.system(size: compact ? 11 : 11.5))
                                        .foregroundStyle(.primary)
                                        .lineLimit(1)
                                        .truncationMode(.tail)
                                        .layoutPriority(1)
                                }
                                Spacer(minLength: 4)
                                HStack(spacing: compact ? 4 : 6) {
                                    Text(StatsFormatter.groupedInteger(slice.runs))
                                        .font(.system(size: compact ? 11 : 11.5, weight: .medium))
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                    Text(StatsFormatter.formatPercent(slice.share))
                                        .font(.system(size: compact ? 10.5 : 11))
                                        .foregroundStyle(.secondary)
                                        .monospacedDigit()
                                        .lineLimit(1)
                                        .fixedSize(horizontal: true, vertical: false)
                                        .frame(width: compact ? 36 : 40, alignment: .trailing)
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity)
                }
                .frame(minHeight: 158)
            }
        }
    }

    private func breakdownSection(_ report: StatsReportInfo) -> some View {
        let totalTokens = StatsFormatter.totalTokens(report.overall.tokens)
        let hasUnroutedInteractive = StatsAnalytics.hasUnroutedInteractiveRuns(in: report.runs)
        let data = BreakdownData(
            families: StatsAnalytics.sortedBreakdownFamilies(report.byModelFamily),
            models: StatsAnalytics.sortedBreakdownModels(report.byModel),
            engines: StatsAnalytics.sortedBreakdownGroups(report.byEngine),
            profiles: StatsAnalytics.sortedBreakdownGroups(report.byProfile),
            workspaces: StatsAnalytics.sortedBreakdownGroups(report.byWorkspace)
        )
        let chartItems = breakdownChartItems(from: data, hasUnroutedInteractive: hasUnroutedInteractive)
        let donut = breakdownDonutData(from: chartItems)

        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                sectionTitle(L10n.string("stats.section.breakdown"))
                Spacer()
                Picker(L10n.string("stats.section.breakdown"), selection: $model.activeBreakdownTab) {
                    Text(L10n.string("stats.tab.family")).tag(StatsBreakdownTab.modelFamily)
                    Text(L10n.string("stats.tab.model")).tag(StatsBreakdownTab.model)
                    Text(L10n.string("stats.tab.engine")).tag(StatsBreakdownTab.engine)
                    Text(L10n.string("stats.tab.profile")).tag(StatsBreakdownTab.profile)
                    Text(L10n.string("stats.tab.workspace")).tag(StatsBreakdownTab.workspace)
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .controlSize(.small)
                .fixedSize(horizontal: true, vertical: false)
            }

            if !donut.tokenSlices.isEmpty || !donut.runSlices.isEmpty {
                HStack(alignment: .top, spacing: 14) {
                    breakdownTokenShareCard(
                        donut.tokenSlices,
                        colorIndexById: donut.colorIndexById
                    )
                    .frame(maxWidth: .infinity)
                    breakdownRunShareCard(
                        donut.runSlices,
                        colorIndexById: donut.colorIndexById
                    )
                    .frame(maxWidth: .infinity)
                }
            }

            table {
                breakdownHeader
                if report.runs.isEmpty {
                    emptyCardRow
                } else {
                    switch model.activeBreakdownTab {
                    case .modelFamily:
                        ForEach(Array(data.families.enumerated()), id: \.offset) { _, family in
                            familyRows(family, totalTokens: totalTokens)
                        }
                    case .model:
                        ForEach(Array(data.models.enumerated()), id: \.offset) { _, row in
                            modelRow(row, totalTokens: totalTokens)
                        }
                    case .engine:
                        groupRows(data.engines, totalTokens: totalTokens)
                    case .profile:
                        groupRows(
                            data.profiles,
                            totalTokens: totalTokens,
                            hasUnroutedInteractive: hasUnroutedInteractive
                        )
                    case .workspace:
                        groupRows(data.workspaces, totalTokens: totalTokens)
                    }
                }
            }
        }
    }

    private var breakdownHeader: some View {
        breakdownColumns(
            name: Text(L10n.string("stats.column.group")),
            runs: Text(L10n.string("stats.column.runs")),
            rate: Text(L10n.string("stats.metric.rework_rate"))
                .help(L10n.string("stats.metric.verify_rework_tooltip"))
                .accessibilityIdentifier("stats-breakdown-verify-rework-header"),
            share: Text(L10n.string("stats.column.token_share")),
            cacheHit: Text(L10n.string("stats.column.cache_hit")),
            unitCost: Text(L10n.string("stats.column.unit_cost")),
            cost: Text(L10n.string("stats.metric.cost")),
            duration: Text(L10n.string("stats.metric.mean_duration"))
        )
        .modifier(StatsTableHeader())
    }

    private func groupRows(
        _ groups: [StatsGroupStatsInfo],
        totalTokens: Double,
        hasUnroutedInteractive: Bool = false
    ) -> some View {
        ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
            rowDivider
            breakdownRow(
                name: Text(
                    hasUnroutedInteractive
                        ? StatsFormatter.displayProfileName(group.name, hasUnroutedInteractive: true)
                        : StatsFormatter.displayOptionalName(group.name)
                ),
                metrics: group.metrics,
                totalTokens: totalTokens
            )
        }
    }

    private func familyRows(_ family: StatsFamilyStatsInfo, totalTokens: Double) -> some View {
        let title = StatsFormatter.displayFamily(family.name)
        let expanded = model.expandedFamilies.contains(family.name)
        return Group {
            rowDivider
            Button {
                model.toggleFamilyExpanded(family.name)
            } label: {
                breakdownRow(
                    name: HStack(spacing: 6) {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(.secondary)
                            .frame(width: 11)
                        Text(title).fontWeight(.semibold)
                    },
                    metrics: family.metrics,
                    totalTokens: totalTokens
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(title)
            .accessibilityValue(expanded ? L10n.string("stats.family.expanded") : L10n.string("stats.family.collapsed"))

            if expanded {
                ForEach(Array(family.models.enumerated()), id: \.offset) { _, modelRowData in
                    modelRow(modelRowData, totalTokens: totalTokens, indented: true)
                }
            }
        }
    }

    private func modelRow(_ row: StatsModelStatsInfo, totalTokens: Double, indented: Bool = false) -> some View {
        Group {
            rowDivider
            breakdownRow(
                name: HStack(spacing: 6) {
                    Text(StatsFormatter.displayOptionalName(row.name))
                    if row.isTrial {
                        badge(L10n.string("stats.trial_badge"), tint: ChromePalette.amber(dark: dark))
                    }
                }
                .padding(.leading, indented ? 17 : 0),
                metrics: row.metrics,
                totalTokens: totalTokens
            )
            .background(indented ? subtleFill : Color.clear)
        }
    }

    private func breakdownRow(name: some View, metrics: StatsMetricsInfo, totalTokens: Double) -> some View {
        let tokens = StatsFormatter.totalTokens(metrics.tokens)
        let share = totalTokens > 0 ? tokens / totalTokens : 0
        let totalCost = StatsFormatter.totalCost(metrics.cost)
        let unitCost = StatsFormatter.costPerMillion(cost: totalCost, tokens: tokens)
        let source = StatsFormatter.costSource(metrics.cost)

        return breakdownColumns(
            name: name,
            runs: Text(StatsFormatter.groupedInteger(metrics.totalRuns)),
            rate: Text(StatsFormatter.formatPercent(metrics.reworkRate))
                .foregroundStyle(rateColor(metrics.reworkRate, threshold: 0.15))
                .help(L10n.string("stats.metric.verify_rework_tooltip")),
            share: HStack(spacing: 5) {
                Text(StatsFormatter.compactTokens(tokens))
                Text(StatsFormatter.formatPercent(totalTokens > 0 ? share : nil))
                    .foregroundStyle(.secondary)
                    .frame(width: 42, alignment: .trailing)
            }
            .help(StatsFormatter.formatPercent(totalTokens > 0 ? share : nil)),
            cacheHit: Text(StatsFormatter.formatPercent(metrics.cacheHitRate))
                .foregroundStyle(metrics.cacheHitRate != nil ? .primary : .secondary),
            unitCost: Text(StatsFormatter.formatUnitCost(unitCost))
                .foregroundStyle(unitCost != nil ? .primary : .secondary),
            cost: HStack(spacing: 4) {
                if source == .estimated {
                    badge(L10n.string("stats.cost.estimated"), tint: ChromePalette.amber(dark: dark))
                } else if source == .mixed {
                    badge(L10n.string("stats.cost.mixed"))
                }
                Text(StatsFormatter.formatUSD(totalCost))
            }
            .help(Self.costBreakdownTooltip(metrics.cost)),
            duration: Text(StatsFormatter.formatDuration(metrics.meanDurationSec))
        )
        .font(.system(size: 11.5))
        .monospacedDigit()
    }

    private func breakdownColumns(
        name: some View,
        runs: some View,
        rate: some View,
        share: some View,
        cacheHit: some View,
        unitCost: some View,
        cost: some View,
        duration: some View
    ) -> some View {
        HStack(spacing: 8) {
            name.frame(maxWidth: .infinity, alignment: .leading)
            runs.frame(width: 48, alignment: .trailing)
            rate.frame(width: 68, alignment: .trailing)
            share.frame(width: 116, alignment: .trailing)
            cacheHit.frame(width: 58, alignment: .trailing)
            unitCost.frame(width: 72, alignment: .trailing)
            cost.frame(width: 88, alignment: .trailing)
            duration.frame(width: 62, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 12)
        .frame(minHeight: 31)
    }

    // MARK: - Module 3: Quality

    private func qualityModule(_ report: StatsReportInfo) -> some View {
        let summary = StatsAnalytics.qualitySummary(from: report)
        let matrix = StatsAnalytics.efficiencyMatrix(from: report)

        return VStack(alignment: .leading, spacing: 16) {
            kpiStrip(Self.qualityKpiItems(for: summary))

            HStack(alignment: .top, spacing: 14) {
                l3AttributionChartCard(matrix.points)
                    .frame(maxWidth: .infinity)
                efficiencyQuadrantCard(matrix)
                    .frame(maxWidth: .infinity)
            }

            modelComparisonTable(matrix.points)
        }
    }

    private func l3AttributionChartCard(_ points: [StatsModelEfficiencyPoint]) -> some View {
        let duplicateModels = duplicateModelNames(in: points)
        let segments: [QualityBarSegment] = points.flatMap { point -> [QualityBarSegment] in
            let label = pointDisplayName(point, duplicateModels: duplicateModels)
            let specRework = point.verifyRework >= point.techBug ? Int(point.verifyRework - point.techBug) : 0
            return [
                QualityBarSegment(id: "\(point.id)-pass", modelLabel: label, kind: .passed, count: Int(point.verifyPassed)),
                QualityBarSegment(id: "\(point.id)-spec", modelLabel: label, kind: .specRework, count: specRework),
                QualityBarSegment(id: "\(point.id)-tech", modelLabel: label, kind: .techRework, count: Int(point.techBug)),
            ].filter { $0.count > 0 }
        }

        return chartCard(title: L10n.string("stats.section.l3_quality")) {
            if segments.isEmpty {
                emptyChartPlaceholder
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    Chart(segments) { seg in
                        BarMark(
                            x: .value(L10n.string("stats.column.samples"), seg.count),
                            y: .value(L10n.string("stats.column.model"), seg.modelLabel)
                        )
                        .foregroundStyle(seg.kind.color(dark: dark))
                    }
                    .chartLegend(.hidden)
                    .chartXAxis {
                        AxisMarks(values: .automatic(desiredCount: 4)) { _ in
                            AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                                .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                            AxisValueLabel()
                                .font(.system(size: 10.5).monospacedDigit())
                        }
                    }
                    .chartYAxis {
                        AxisMarks { _ in
                            AxisValueLabel()
                                .font(.system(size: 11))
                        }
                    }
                    .frame(height: 174)

                    HStack(spacing: 14) {
                        legendDot(color: StatsOutcomeKind.passed.color(dark: dark), title: StatsOutcomeKind.passed.title)
                        legendDot(color: StatsOutcomeKind.specRework.color(dark: dark), title: StatsOutcomeKind.specRework.title)
                        legendDot(color: StatsOutcomeKind.techRework.color(dark: dark), title: StatsOutcomeKind.techRework.title)
                    }
                }
            }
        }
    }

    nonisolated static func efficiencyChartDomainMax(for durations: [Double]) -> Double {
        max(durations.max() ?? 60, 60) * 1.18
    }

    nonisolated static func efficiencyPlottedX(durationSec: Double, domainMax: Double) -> Double {
        max(0, domainMax - durationSec)
    }

    private func efficiencyQuadrantCard(_ matrix: StatsEfficiencyMatrix) -> some View {
        let plotted = matrix.plottedPoints
        let xDomainMax = Self.efficiencyChartDomainMax(for: plotted.compactMap(\.medianDurationSec))
        let xTicks = [0, xDomainMax / 3, 2 * xDomainMax / 3, xDomainMax]
        let maxSamples = max(plotted.map(\.sampleCount).max() ?? 1, 1)

        return chartCard(title: L10n.string("stats.section.efficiency_matrix")) {
            if plotted.isEmpty {
                emptyChartPlaceholder
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    ZStack {
                        Chart {
                            if let refDuration = matrix.medianDurationReference {
                                RuleMark(x: .value(
                                    L10n.string("stats.axis.median_duration"),
                                    Self.efficiencyPlottedX(durationSec: refDuration, domainMax: xDomainMax)
                                ))
                                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [4, 4]))
                                    .foregroundStyle(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                            }
                            if let refPass = matrix.medianFirstPassReference {
                                RuleMark(y: .value(L10n.string("stats.axis.first_pass"), refPass * 100))
                                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [4, 4]))
                                    .foregroundStyle(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                            }
                            ForEach(Array(plotted.enumerated()), id: \.element.id) { index, point in
                                if let dur = point.medianDurationSec {
                                    let normSize = Double(point.sampleCount) / Double(maxSamples)
                                    let area = 56 + normSize * 150
                                    PointMark(
                                        x: .value(
                                            L10n.string("stats.axis.median_duration"),
                                            Self.efficiencyPlottedX(durationSec: dur, domainMax: xDomainMax)
                                        ),
                                        y: .value(L10n.string("stats.axis.first_pass"), point.firstPassRate * 100)
                                    )
                                    .symbolSize(area)
                                    .foregroundStyle(modelSeriesColor(index: index))
                                }
                            }
                        }
                        .chartXScale(domain: 0...xDomainMax)
                        .chartYScale(domain: 0...108)
                        .chartXAxis {
                            AxisMarks(values: xTicks) { value in
                                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                                    .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                                if let plottedX = value.as(Double.self) {
                                    let anchor: UnitPoint = switch value.index {
                                    case 0: .topLeading
                                    case xTicks.count - 1: .topTrailing
                                    default: .top
                                    }
                                    AxisValueLabel(anchor: anchor) {
                                        Text(StatsFormatter.formatDuration(xDomainMax - plottedX))
                                            .font(.system(size: 10))
                                            .monospacedDigit()
                                    }
                                }
                            }
                        }
                        .chartYAxis {
                            AxisMarks(position: .leading, values: [0, 25, 50, 75, 100]) { value in
                                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                                    .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                                if let pct = value.as(Double.self) {
                                    AxisValueLabel {
                                        Text(String(format: "%.0f%%", pct))
                                            .font(.system(size: 10))
                                            .monospacedDigit()
                                    }
                                }
                            }
                        }
                        .chartPlotStyle { plotArea in
                            plotArea.overlay {
                                VStack {
                                    HStack {
                                        quadrantTag(L10n.string("stats.quadrant.slow_reliable"))
                                        Spacer()
                                        quadrantTag(L10n.string("stats.quadrant.fast_reliable"))
                                    }
                                    Spacer()
                                    HStack {
                                        quadrantTag(L10n.string("stats.quadrant.slow_risky"))
                                        Spacer()
                                        quadrantTag(L10n.string("stats.quadrant.fast_risky"))
                                    }
                                }
                                .padding(6)
                                .allowsHitTesting(false)
                            }
                        }
                    }
                    .frame(height: 174)

                    let duplicateModels = duplicateModelNames(in: matrix.points)
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 108), spacing: 8, alignment: .leading)],
                        alignment: .leading,
                        spacing: 6
                    ) {
                        ForEach(Array(plotted.prefix(6).enumerated()), id: \.element.id) { index, point in
                            legendDot(
                                color: modelSeriesColor(index: index),
                                title: pointDisplayName(point, duplicateModels: duplicateModels)
                            )
                        }
                    }
                }
            }
        }
    }

    private func quadrantTag(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 9.5, weight: .medium))
            .foregroundStyle(Color.secondary.opacity(0.65))
            .lineLimit(1)
    }

    private func modelComparisonTable(_ points: [StatsModelEfficiencyPoint]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.model_comparison"))
            table {
                comparisonColumns(
                    model: Text(L10n.string("stats.column.model")),
                    samples: Text(L10n.string("stats.column.samples")),
                    firstPass: Text(L10n.string("stats.kpi.first_pass")),
                    techRework: Text(L10n.string("stats.metric.tech_bug_rate")),
                    medianDur: Text(L10n.string("stats.column.median_duration")),
                    cacheHit: Text(L10n.string("stats.column.cache_hit")),
                    unitCost: Text(L10n.string("stats.column.unit_cost"))
                )
                .modifier(StatsTableHeader())

                if points.isEmpty {
                    emptyCardRow
                } else {
                    let duplicateModels = duplicateModelNames(in: points)
                    ForEach(points) { point in
                        rowDivider
                        comparisonColumns(
                            model: HStack(spacing: 6) {
                                Text(pointDisplayName(point, duplicateModels: duplicateModels)).fontWeight(.medium)
                                if point.isTrial {
                                    badge(L10n.string("stats.trial_badge"), tint: ChromePalette.amber(dark: dark))
                                }
                            },
                            samples: Text(StatsFormatter.groupedInteger(point.sampleCount)),
                            firstPass: bar(
                                point.firstPassRate,
                                label: StatsFormatter.formatPercent(point.firstPassRate),
                                width: 46,
                                tint: rateColor(1 - point.firstPassRate, threshold: 0.2)
                            ),
                            techRework: Text(StatsFormatter.formatPercent(point.techBugReworkRate))
                                .foregroundStyle(rateColor(point.techBugReworkRate, threshold: 0.15)),
                            medianDur: Text(StatsFormatter.formatDuration(point.medianDurationSec)),
                            cacheHit: Text(StatsFormatter.formatPercent(point.cacheHitRate))
                                .foregroundStyle(point.cacheHitRate != nil ? .primary : .secondary),
                            unitCost: Text(StatsFormatter.formatUnitCost(point.costPerMillionUsd))
                                .foregroundStyle(point.costPerMillionUsd != nil ? .primary : .secondary)
                        )
                        .font(.system(size: 11.5))
                        .monospacedDigit()
                    }
                }
            }
        }
    }

    private func comparisonColumns(
        model: some View,
        samples: some View,
        firstPass: some View,
        techRework: some View,
        medianDur: some View,
        cacheHit: some View,
        unitCost: some View
    ) -> some View {
        HStack(spacing: 10) {
            model.frame(maxWidth: .infinity, alignment: .leading)
            samples.frame(width: 56, alignment: .trailing)
            firstPass.frame(width: 126, alignment: .trailing)
            techRework.frame(width: 78, alignment: .trailing)
            medianDur.frame(width: 72, alignment: .trailing)
            cacheHit.frame(width: 68, alignment: .trailing)
            unitCost.frame(width: 78, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 12)
        .frame(minHeight: 31)
    }

    // MARK: - Module 4: Rhythm

    private func rhythmModule(_ report: StatsReportInfo) -> some View {
        let rhythm = StatsAnalytics.rhythmSummary(from: report.runs)
        let hosts = StatsAnalytics.hostDistribution(from: report.runs)

        return VStack(alignment: .leading, spacing: 16) {
            kpiStrip(Self.rhythmKpiItems(for: rhythm))

            HStack(alignment: .top, spacing: 14) {
                hourlyActivityCard(rhythm.hourly, hasData: rhythm.parsedRunCount > 0)
                    .frame(maxWidth: .infinity)
                weekdayActivityCard(rhythm.weekdays, hasData: rhythm.parsedRunCount > 0)
                    .frame(maxWidth: .infinity)
            }

            HStack(alignment: .top, spacing: 14) {
                periodSummaryTable(rhythm.periods, hasData: rhythm.parsedRunCount > 0)
                    .frame(maxWidth: .infinity)
                hostDistributionTable(hosts)
                    .frame(maxWidth: .infinity)
            }
        }
    }

    private func hourlyActivityCard(_ buckets: [StatsHourBucket], hasData: Bool) -> some View {
        let maxCount = max(buckets.map(\.runCount).max() ?? 1, 1)
        return chartCard(title: L10n.string("stats.section.hourly_activity")) {
            if !hasData {
                emptyChartPlaceholder
            } else {
                Chart(buckets) { bucket in
                    BarMark(
                        x: .value(L10n.string("stats.column.time"), bucket.hour),
                        y: .value(L10n.string("stats.column.runs"), bucket.runCount)
                    )
                    .cornerRadius(2.5)
                    .foregroundStyle(bucket.isNight ? Color(nsColor: .systemIndigo) : Color.accentColor)
                }
                .chartXScale(domain: -0.5...23.5)
                .chartYScale(domain: 0...(Double(maxCount) * 1.15))
                .chartXAxis {
                    AxisMarks(values: [0, 4, 8, 12, 16, 20]) { value in
                        if let hour = value.as(Int.self) {
                            AxisValueLabel(anchor: .top) {
                                Text(String(format: "%02d", hour))
                                    .font(.system(size: 10.5))
                                    .monospacedDigit()
                            }
                        }
                    }
                }
                .chartYAxis {
                    AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { _ in
                        AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                            .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        AxisValueLabel()
                            .font(.system(size: 10.5).monospacedDigit())
                    }
                }
                .frame(height: 168)
            }
        }
    }

    private func weekdayActivityCard(_ buckets: [StatsWeekdayBucket], hasData: Bool) -> some View {
        let maxCount = max(buckets.map(\.runCount).max() ?? 1, 1)
        return chartCard(title: L10n.string("stats.section.weekday_activity")) {
            if !hasData {
                emptyChartPlaceholder
            } else {
                Chart(buckets) { bucket in
                    BarMark(
                        x: .value(L10n.string("stats.column.time"), Self.weekdayLabel(bucket.weekdayIndex)),
                        y: .value(L10n.string("stats.column.runs"), bucket.runCount)
                    )
                    .cornerRadius(4)
                    .foregroundStyle(Color.accentColor)
                }
                .chartYScale(domain: 0...(Double(maxCount) * 1.15))
                .chartXAxis {
                    AxisMarks { _ in
                        AxisValueLabel()
                            .font(.system(size: 10.5))
                    }
                }
                .chartYAxis {
                    AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { _ in
                        AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5))
                            .foregroundStyle(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        AxisValueLabel()
                            .font(.system(size: 10.5).monospacedDigit())
                    }
                }
                .frame(height: 168)
            }
        }
    }

    private func periodSummaryTable(_ periods: [StatsPeriodBucket], hasData: Bool) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.period_summary"))
            table {
                HStack(spacing: 10) {
                    Text(L10n.string("stats.column.period")).frame(maxWidth: .infinity, alignment: .leading)
                    Text(L10n.string("stats.column.runs")).frame(width: 48, alignment: .trailing)
                    Text(L10n.string("stats.column.share")).frame(width: 58, alignment: .trailing)
                    Text(L10n.string("stats.column.tokens")).frame(width: 68, alignment: .trailing)
                }
                .lineLimit(1)
                .padding(.horizontal, 12)
                .frame(minHeight: 30)
                .modifier(StatsTableHeader())

                if !hasData {
                    emptyCardRow
                } else {
                    ForEach(periods) { row in
                        rowDivider
                        HStack(spacing: 10) {
                            Text(row.period.title)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Text(StatsFormatter.groupedInteger(UInt64(row.runCount)))
                                .frame(width: 48, alignment: .trailing)
                            Text(StatsFormatter.formatPercent(row.share))
                                .foregroundStyle(.secondary)
                                .frame(width: 58, alignment: .trailing)
                            Text(StatsFormatter.compactTokens(row.tokens))
                                .frame(width: 68, alignment: .trailing)
                        }
                        .font(.system(size: 11.5))
                        .monospacedDigit()
                        .lineLimit(1)
                        .padding(.horizontal, 12)
                        .frame(minHeight: 30)
                    }
                }
            }
        }
    }

    private func hostDistributionTable(_ hosts: [StatsHostSummary]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.host_distribution"))
            table {
                HStack(spacing: 10) {
                    Text(L10n.string("stats.column.host")).frame(maxWidth: .infinity, alignment: .leading)
                    Text(L10n.string("stats.column.runs")).frame(width: 44, alignment: .trailing)
                    Text(L10n.string("stats.column.share")).frame(width: 54, alignment: .trailing)
                    Text(L10n.string("stats.column.tokens")).frame(width: 64, alignment: .trailing)
                    Text(L10n.string("stats.column.median_duration")).frame(width: 62, alignment: .trailing)
                }
                .lineLimit(1)
                .padding(.horizontal, 12)
                .frame(minHeight: 30)
                .modifier(StatsTableHeader())

                if hosts.isEmpty {
                    emptyCardRow
                } else {
                    ForEach(hosts) { row in
                        rowDivider
                        HStack(spacing: 10) {
                            Text(StatsFormatter.displayOptionalName(row.host))
                                .fontWeight(.medium)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Text(StatsFormatter.groupedInteger(UInt64(row.runCount)))
                                .frame(width: 44, alignment: .trailing)
                            Text(StatsFormatter.formatPercent(row.runShare))
                                .foregroundStyle(.secondary)
                                .frame(width: 54, alignment: .trailing)
                            Text(StatsFormatter.compactTokens(row.tokens))
                                .frame(width: 64, alignment: .trailing)
                            Text(StatsFormatter.formatDuration(row.medianDurationSec))
                                .foregroundStyle(.secondary)
                                .frame(width: 62, alignment: .trailing)
                        }
                        .font(.system(size: 11.5))
                        .monospacedDigit()
                        .lineLimit(1)
                        .padding(.horizontal, 12)
                        .frame(minHeight: 30)
                    }
                }
            }
        }
    }

    // MARK: - Module 5: Runs

    private func runsModule(_ report: StatsReportInfo) -> some View {
        let filtered = StatsAnalytics.filteredRuns(
            from: report.runs,
            status: model.runsStatusFilter,
            searchText: model.runsSearchText
        )

        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Picker(L10n.string("stats.runs.filter_label"), selection: $model.runsStatusFilter) {
                    ForEach(StatsRunStatusFilter.allCases) { item in
                        Text(item.title).tag(item)
                    }
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .controlSize(.small)
                .fixedSize(horizontal: true, vertical: false)
                .accessibilityIdentifier("stats-runs-status-filter")

                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                    TextField(L10n.string("stats.runs.search_placeholder"), text: $model.runsSearchText)
                        .textFieldStyle(.plain)
                        .font(.system(size: 12))
                        .accessibilityIdentifier("stats-runs-search-field")
                    if !model.runsSearchText.isEmpty {
                        Button {
                            model.runsSearchText = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 11.5))
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help(L10n.string("action.clear"))
                        .accessibilityLabel(L10n.string("action.clear"))
                    }
                }
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                        .fill(ChromePalette.inputSlot(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        .strokeBorder(cardBorder, lineWidth: hairline)
                )

                badge(L10n.format("stats.runs.count", StatsFormatter.groupedInteger(UInt64(filtered.count))))
                    .fixedSize(horizontal: true, vertical: false)
                    .accessibilityIdentifier("stats-runs-count")
            }

            table {
                runColumns(
                    chevron: Color.clear.frame(width: 10),
                    time: Text(L10n.string("stats.column.time")),
                    task: Text(L10n.string("stats.column.task")),
                    workspace: Text(L10n.string("stats.column.workspace")),
                    host: Text(L10n.string("stats.column.host")),
                    model: Text(L10n.string("stats.column.model")),
                    result: Text(L10n.string("stats.column.result")),
                    tokens: Text(L10n.string("stats.column.tokens")),
                    duration: Text(L10n.string("stats.column.duration"))
                )
                .modifier(StatsTableHeader())

                if filtered.isEmpty {
                    emptyCardRow
                } else {
                    let firstEventId = filtered.first?.eventId
                    LazyVStack(spacing: 0) {
                        ForEach(filtered, id: \.eventId) { run in
                            VStack(spacing: 0) {
                                if run.eventId != firstEventId {
                                    rowDivider
                                }
                                runLogRow(run)
                            }
                        }
                    }
                }
            }
        }
    }

    private func runLogRow(_ run: StatsRunInfo) -> some View {
        let interactive = run.latestEvent == .interactiveTurn
        let expanded = model.expandedRunEventIds.contains(run.eventId)
        let modelName = StatsFormatter.displayOptionalName(run.model)
        let event = StatsFormatter.localizedEvent(run.latestEvent)
        let taskTitle = run.briefVersion.map { "\(run.taskId) \($0)" } ?? run.taskId
        let taskLabel = interactive
            ? "\(StatsAnalytics.roleKind(for: run).title) \(run.taskId.prefix(11))"
            : run.taskId
        let tokens = StatsAnalytics.runTokens(run)
        let resultTooltip: String = {
            if run.latestEvent == .needsHuman {
                return L10n.string("stats.event.needs_human_tooltip")
            }
            return run.reasonCode.map(StatsFormatter.localizedReason) ?? event
        }()

        let columns = runColumns(
            chevron: Group {
                if interactive {
                    Color.clear
                } else {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 8.5, weight: .semibold))
                        .foregroundStyle(.secondary)
                }
            }
            .frame(width: 10),
            time: Text(Self.shortTimestamp(run.ts))
                .foregroundStyle(.secondary)
                .monospacedDigit(),
            task: HStack(spacing: 4) {
                Text(taskLabel).fontWeight(.medium)
                if let version = run.briefVersion {
                    Text(version).foregroundStyle(.secondary)
                }
            }
            .fontDesign(.monospaced)
            .help(taskTitle),
            workspace: Text(StatsFormatter.displayOptionalName(run.workspace))
                .foregroundStyle(.secondary),
            host: Text(StatsFormatter.displayOptionalName(run.host))
                .foregroundStyle(.secondary),
            model: HStack(spacing: 4) {
                if let profile = run.profile, !profile.isEmpty {
                    badge(profile)
                }
                Text(modelName)
                    .font(.system(size: 11, design: .monospaced))
            }
            .help(run.profile.map { "\($0) · \(modelName)" } ?? modelName),
            result: HStack(spacing: 5) {
                Circle()
                    .fill(Self.eventColor(run.latestEvent, dark: dark))
                    .frame(width: 6, height: 6)
                    .accessibilityHidden(true)
                Text(event)
                    .minimumScaleFactor(0.85)
            }
            .help(resultTooltip),
            tokens: Text(tokens > 0 ? StatsFormatter.compactTokens(tokens) : L10n.string("stats.unavailable"))
                .monospacedDigit(),
            duration: Text(StatsFormatter.formatDurationInt(run.durationSec))
                .monospacedDigit()
        )
        .font(.system(size: 11.5))
        .contentShape(Rectangle())
        return VStack(alignment: .leading, spacing: 0) {
            if interactive {
                columns
            } else {
                Button {
                    model.toggleRunExpanded(run.eventId)
                } label: {
                    columns
                }
                .buttonStyle(.plain)
            }

            if expanded && !interactive {
                VStack(alignment: .leading, spacing: 6) {
                    if let summary = run.summary, !summary.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Text(summary)
                            .font(.system(size: 11.5))
                            .foregroundStyle(.primary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text(L10n.string("stats.runs.no_summary"))
                            .font(.system(size: 11.5))
                            .foregroundStyle(.tertiary)
                    }
                    if let reason = run.reasonCode {
                        badge(StatsFormatter.localizedReason(reason))
                    }
                }
                .padding(.leading, 32)
                .padding(.trailing, 14)
                .padding(.vertical, 9)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(subtleFill)
            }
        }
    }

    private func runColumns(
        chevron: some View,
        time: some View,
        task: some View,
        workspace: some View,
        host: some View,
        model: some View,
        result: some View,
        tokens: some View,
        duration: some View
    ) -> some View {
        HStack(spacing: 5) {
            chevron
            time.frame(width: 72, alignment: .leading)
            task.frame(width: 116, alignment: .leading)
            workspace.frame(minWidth: 76, maxWidth: 92, alignment: .leading)
            host.frame(minWidth: 74, maxWidth: 86, alignment: .leading)
            model.frame(maxWidth: .infinity, alignment: .leading)
            result.frame(width: 72, alignment: .trailing)
            tokens.frame(width: 42, alignment: .trailing)
            duration.frame(width: 50, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 10)
        .frame(minHeight: 31)
    }

    // MARK: - Shared UI Components

    private func kpiStrip(_ items: [StatsKpiItem]) -> some View {
        HStack(alignment: .top, spacing: 0) {
            ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                if index > 0 {
                    Rectangle()
                        .fill(ChromePalette.subtleDivider(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        .frame(width: hairline)
                        .padding(.vertical, 6)
                }
                kpiColumn(
                    item,
                    isFirst: index == 0,
                    isLast: index == items.count - 1
                )
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.vertical, 2)
        .accessibilityIdentifier("stats-kpi-strip")
    }

    private func kpiColumn(_ item: StatsKpiItem, isFirst: Bool, isLast: Bool) -> some View {
        let content = VStack(alignment: .leading, spacing: 5) {
            Text(item.title)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Text(item.value)
                .font(.system(size: 26, weight: .semibold))
                .foregroundStyle(item.tone.color(dark: dark))
                .monospacedDigit()
                .lineLimit(1)
                .minimumScaleFactor(0.72)
            Text(item.detail)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .monospacedDigit()
                .lineLimit(1)
                .minimumScaleFactor(0.82)
                .frame(minHeight: 15, alignment: .topLeading)
        }
        .padding(.leading, isFirst ? 2 : 16)
        .padding(.trailing, isLast ? 2 : 16)
        .padding(.vertical, 4)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("stats-kpi-\(item.id)")

        return Group {
            if let tooltip = item.tooltip {
                content.help(tooltip)
            } else {
                content.help(item.detail)
            }
        }
    }

    private func chartCard<Content: View>(
        title: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        chartCard(title: title, trailing: { EmptyView() }, content: content)
    }

    private func chartCard<Trailing: View, Content: View>(
        title: String,
        @ViewBuilder trailing: () -> Trailing,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(title)
                    .font(.system(size: 12, weight: .semibold))
                    .accessibilityAddTraits(.isHeader)
                    .lineLimit(1)
                Spacer(minLength: 4)
                trailing()
            }
            content()
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(cardBackground)
    }

    private func legendDot(color: Color, title: String) -> some View {
        HStack(spacing: 5) {
            Circle()
                .fill(color)
                .frame(width: 7, height: 7)
            Text(title)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }

    private func bar(_ fraction: Double, label: String, width: CGFloat, tint: Color) -> some View {
        HStack(spacing: 7) {
            ProgressView(value: min(max(fraction, 0), 1))
                .progressViewStyle(StatsProgressStyle(
                    tint: tint,
                    track: ChromePalette.inputSlot(dark: dark, increasedContrast: increasedContrast)
                ))
                .accessibilityLabel(StatsFormatter.formatPercent(fraction))
            Text(label)
                .frame(width: width, alignment: .trailing)
        }
    }

    private func badge(_ title: String, tint: Color? = nil) -> some View {
        Text(title)
            .font(.system(size: 10, weight: .medium))
            .foregroundStyle(tint ?? .secondary)
            .lineLimit(1)
            .padding(.horizontal, 6)
            .padding(.vertical, 3)
            .background {
                Capsule().fill(tint?.opacity(increasedContrast ? 0.22 : 0.13)
                    ?? ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
            }
    }

    private func rateColor(_ ratio: Double?, threshold: Double) -> Color {
        guard let ratio else { return .secondary }
        return ratio < threshold ? ChromePalette.success(dark: dark) : ChromePalette.amber(dark: dark)
    }

    private func modelSeriesColor(index: Int) -> Color {
        let palette: [Color] = [
            .accentColor,
            ChromePalette.success(dark: dark),
            ChromePalette.amber(dark: dark),
            Color(nsColor: .systemIndigo),
            Color(nsColor: .systemPurple),
            ChromePalette.danger(dark: dark),
        ]
        return palette[index % palette.count]
    }

    private func duplicateModelNames(in points: [StatsModelEfficiencyPoint]) -> Set<String> {
        var counts: [String: Int] = [:]
        for point in points {
            if let model = point.model, !model.isEmpty {
                counts[model, default: 0] += 1
            }
        }
        return Set(counts.compactMap { $0.value > 1 ? $0.key : nil })
    }

    private func pointDisplayName(
        _ point: StatsModelEfficiencyPoint,
        duplicateModels: Set<String> = []
    ) -> String {
        guard let model = point.model, !model.isEmpty else {
            return StatsFormatter.displayFamily(point.modelFamily)
        }
        let formattedModel = StatsFormatter.displayOptionalName(model)
        if duplicateModels.contains(model) {
            return "\(formattedModel) (\(StatsFormatter.displayFamily(point.modelFamily)))"
        }
        return formattedModel
    }

    private static func costBreakdownTooltip(_ cost: StatsCostTotalsInfo) -> String {
        switch StatsFormatter.costSource(cost) {
        case .none:
            return L10n.string("stats.unavailable")
        case .actual:
            return "\(L10n.string("stats.cost.actual")) \(StatsFormatter.formatUSD(cost.actualUsd))"
        case .estimated:
            return "\(L10n.string("stats.cost.estimated")) \(StatsFormatter.formatUSD(cost.estimatedUsd))"
        case .mixed:
            return L10n.format(
                "stats.cost.breakdown_tooltip",
                StatsFormatter.formatUSD(cost.actualUsd),
                StatsFormatter.formatUSD(cost.estimatedUsd)
            )
        }
    }

    static func eventColor(_ event: EventKindInfo, dark: Bool) -> Color {
        switch event {
        case .interactiveTurn:
            Color(nsColor: .systemTeal)
        case .delivered, .verifyPassed, .needsHuman, .handoffDelivered, .humanSignedOff, .lightDone:
            ChromePalette.success(dark: dark)
        case .verifyRework, .gapBlocked, .externalBlocked, .handoffEscalated:
            ChromePalette.amber(dark: dark)
        case .failed, .aborted:
            ChromePalette.danger(dark: dark)
        default:
            .secondary
        }
    }

    private static func weekdayLabel(_ index: Int) -> String {
        switch index {
        case 0: return L10n.string("stats.weekday.mon")
        case 1: return L10n.string("stats.weekday.tue")
        case 2: return L10n.string("stats.weekday.wed")
        case 3: return L10n.string("stats.weekday.thu")
        case 4: return L10n.string("stats.weekday.fri")
        case 5: return L10n.string("stats.weekday.sat")
        default: return L10n.string("stats.weekday.sun")
        }
    }

    private static func shortMonthDay(_ date: Date) -> String {
        let comps = Calendar.current.dateComponents([.month, .day], from: date)
        return String(format: "%02d-%02d", comps.month ?? 0, comps.day ?? 0)
    }

    @MainActor
    private static let shortTimestampFormatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "MM-dd HH:mm"
        return formatter
    }()

    @MainActor
    private static func shortTimestamp(_ rfc3339: String) -> String {
        guard let date = StatsAnalytics.parseTimestamp(rfc3339) else {
            return L10n.string("stats.unavailable")
        }
        let currentZone = TimeZone.current
        if shortTimestampFormatter.timeZone != currentZone {
            shortTimestampFormatter.timeZone = currentZone
        }
        return shortTimestampFormatter.string(from: date)
    }

    private func sectionTitle(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 12, weight: .semibold))
            .accessibilityAddTraits(.isHeader)
            .padding(.horizontal, 2)
    }

    private var emptyChartPlaceholder: some View {
        Text(L10n.string("stats.empty"))
            .font(.system(size: 12))
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, minHeight: 132)
    }

    private var emptyCardRow: some View {
        Text(L10n.string("stats.empty"))
            .font(.system(size: 12))
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 18)
    }

    private var rowDivider: some View {
        Rectangle()
            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
            .frame(height: hairline)
    }

    private var cardBackground: some View {
        RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
            .fill(cardFill)
            .strokeBorder(cardBorder, lineWidth: hairline)
    }

    private func table(@ViewBuilder content: () -> some View) -> some View {
        VStack(spacing: 0, content: content)
            .clipShape(RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous))
            .background(cardBackground)
    }
}

private struct StatsNavRow: View {
    let title: String
    let icon: String
    let selected: Bool
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let accessibilityIdentifier: String
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
        let fill: Color = {
            if selected {
                return Color.accentColor.opacity(increasedContrast ? 0.24 : (dark ? 0.20 : 0.13))
            }
            if hovered {
                return ChromePalette.rowHover(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
            }
            return .clear
        }()

        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.system(size: 13, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? Color.accentColor : Color.primary)
                .frame(maxWidth: .infinity, minHeight: ChromeMetrics.sidebarRowHeight, alignment: .leading)
                .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
                .background(shape.fill(fill))
                .overlay {
                    if selected && (increasedContrast || reduceTransparency) {
                        shape.strokeBorder(Color.accentColor.opacity(0.65), lineWidth: 1.0)
                    }
                }
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovered = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(accessibilityIdentifier)
    }
}

private struct StatsTableHeader: ViewModifier {
    func body(content: Content) -> some View {
        content
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(.secondary)
            .background(.primary.opacity(0.025))
    }
}

private struct StatsProgressStyle: ProgressViewStyle {
    let tint: Color
    let track: Color

    func makeBody(configuration: Configuration) -> some View {
        GeometryReader { geometry in
            Capsule()
                .fill(track)
                .overlay(alignment: .leading) {
                    Capsule()
                        .fill(tint)
                        .frame(width: geometry.size.width * (configuration.fractionCompleted ?? 0))
                }
        }
        .frame(height: 5)
    }
}
