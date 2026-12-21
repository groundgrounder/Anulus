import AnulusCore
import AppKit
import SwiftUI

/// Native macOS independent multi-dimensional run statistics window with workspace/host filtering and JSON/CSV/Markdown export.
public struct StatsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var model: StatsStore
    let autoLoad: Bool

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
        let reinforced = increasedContrast || reduceTransparency
        return dark
            ? Color.white.opacity(reinforced ? 0.08 : 0.045)
            : Color.black.opacity(reinforced ? 0.045 : 0.024)
    }

    private var cardBorder: Color {
        ChromePalette.codeBorder(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    public var body: some View {
        VStack(spacing: 0) {
            headerBar

            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: hairline)

            if let exportErr = model.exportErrorMessage {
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

            Group {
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
                    statsScrollContent(report)
                } else {
                    Text(L10n.string("stats.empty"))
                        .font(.system(size: 13))
                        .foregroundStyle(.tertiary)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChromeFocusGuardAnchor(mode: .settings, sweepTrigger: model.activeBreakdownTab))
        .task {
            if autoLoad {
                await model.reload()
            }
        }
        .onChange(of: model.selectedTimeRange) { _, _ in
            Task { await model.reload() }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            Text(L10n.string("stats.title"))
                .font(.headline)
                .fixedSize()
                .accessibilityAddTraits(.isHeader)

            Picker(L10n.string("stats.range.label"), selection: $model.selectedTimeRange) {
                ForEach(StatsTimeRange.allCases, id: \.self) { range in
                    Text(range.title).tag(range)
                }
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .controlSize(.small)
            .fixedSize(horizontal: true, vertical: false)
            .padding(.leading, 4)

            Spacer(minLength: 8)

            Picker(
                L10n.string("stats.filter.workspace"),
                selection: Binding(
                    get: { model.selectedWorkspace ?? "" },
                    set: { value in
                        model.selectedWorkspace = value.isEmpty ? nil : value
                        Task { await model.reload() }
                    }
                )
            ) {
                Text(L10n.string("stats.filter.all_workspaces")).tag("")
                ForEach(model.availableWorkspaces, id: \.self) { ws in
                    Text(ws).tag(ws)
                }
            }
            .labelsHidden()
            .controlSize(.small)
            .frame(width: 130)
            .accessibilityLabel(L10n.string("stats.filter.workspace"))

            Picker(
                L10n.string("stats.filter.host"),
                selection: Binding(
                    get: { model.selectedHost ?? "" },
                    set: { value in
                        model.selectedHost = value.isEmpty ? nil : value
                        Task { await model.reload() }
                    }
                )
            ) {
                Text(L10n.string("stats.filter.all_hosts")).tag("")
                ForEach(model.availableHosts, id: \.self) { host in
                    Text(host).tag(host)
                }
            }
            .labelsHidden()
            .controlSize(.small)
            .frame(width: 112)
            .accessibilityLabel(L10n.string("stats.filter.host"))

            Button {
                Task { await model.reload() }
            } label: {
                if model.isLoading {
                    ProgressView()
                        .controlSize(.mini)
                } else {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 14))
                }
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(model.isLoading)
            .help(L10n.string("action.reload"))
            .accessibilityLabel(L10n.string("action.reload"))

            Menu {
                Button(L10n.string("stats.export.json")) { exportReport(.json) }
                Button(L10n.string("stats.export.csv")) { exportReport(.csv) }
                Button(L10n.string("stats.export.markdown")) { exportReport(.markdown) }
            } label: {
                Label(L10n.string("stats.export.menu"), systemImage: "square.and.arrow.up")
                    .font(.system(size: 12, weight: .medium))
            }
            .menuStyle(.borderedButton)
            .controlSize(.small)
            .disabled(model.report == nil || model.isLoading)
            .accessibilityIdentifier("stats-export-menu")
        }
        .padding(.horizontal, 18)
        .frame(height: 52)
    }

    private func statsScrollContent(_ report: StatsReportInfo) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                overviewSection(report.overall)
                breakdownSection(report)
                l3QualitySection(report.l3AttributedQuality)
                recentRunsSection(model.recentRuns)
            }
            .padding(18)
        }
    }

    private func overviewSection(_ metrics: StatsMetricsInfo) -> some View {
        let passRate = StatsFormatter.firstPassRate(passed: metrics.verifyPassed, rework: metrics.verifyRework)
        let totalTokens = StatsFormatter.totalTokens(metrics.tokens)
        let cost = StatsFormatter.totalCost(metrics.cost)
        let unitCost = StatsFormatter.costPerMillion(cost: cost, tokens: totalTokens)

        return HStack(alignment: .top, spacing: 10) {
            kpiCard(
                title: L10n.string("stats.kpi.runs"),
                value: StatsFormatter.groupedInteger(metrics.totalRuns),
                detail: L10n.format(
                    "stats.kpi.run_counts",
                    StatsFormatter.groupedInteger(metrics.deliveries),
                    StatsFormatter.groupedInteger(metrics.failures),
                    StatsFormatter.groupedInteger(metrics.envIssues)
                )
            ) {
                badge(model.reportTimeRange.title, tint: .accentColor)
            }
            kpiCard(
                title: L10n.string("stats.kpi.first_pass"),
                value: StatsFormatter.formatPercent(passRate),
                detail: L10n.format(
                    "stats.kpi.quality_counts",
                    StatsFormatter.groupedInteger(metrics.verifyPassed),
                    StatsFormatter.groupedInteger(metrics.verifyRework),
                    StatsFormatter.formatPercent(metrics.techBugReworkRate)
                )
            ) {
                if let passRate {
                    badge(
                        passRate >= 0.8 ? L10n.string("stats.quality.steady") : L10n.string("stats.quality.review"),
                        tint: rateColor(1 - passRate, threshold: 0.2)
                    )
                }
            }
            kpiCard(
                title: L10n.string("stats.metric.tokens"),
                value: StatsFormatter.compactTokens(totalTokens),
                detail: L10n.format(
                    "stats.kpi.token_counts",
                    StatsFormatter.compactTokens(Double(metrics.tokens.input) ?? 0),
                    StatsFormatter.compactTokens(StatsFormatter.cachedTokens(metrics.tokens)),
                    StatsFormatter.compactTokens(Double(metrics.tokens.output) ?? 0)
                )
            ) {
                if let hitRate = metrics.cacheHitRate {
                    badge(
                        L10n.format("stats.kpi.cache_hit", StatsFormatter.formatPercent(hitRate)),
                        tint: ChromePalette.success(dark: dark)
                    )
                }
            }
            .help(L10n.format("stats.kpi.reasoning", StatsFormatter.compactTokens(Double(metrics.tokens.reasoning) ?? 0)))
            kpiCard(
                title: L10n.string("stats.kpi.cost_duration"),
                value: StatsFormatter.formatUSD(cost),
                detail: L10n.format(
                    "stats.kpi.duration",
                    StatsFormatter.formatDuration(metrics.medianDurationSec),
                    StatsFormatter.formatDurationInt(metrics.p90DurationSec)
                )
            ) {
                if let unitCost {
                    badge(L10n.format("stats.kpi.cost_per_million", StatsFormatter.formatUSD(unitCost)))
                }
            }
        }
    }

    private func kpiCard(
        title: String,
        value: String,
        detail: String,
        @ViewBuilder badge: () -> some View
    ) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 4) {
                Text(title)
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                Spacer(minLength: 0)
                badge()
            }
            .frame(height: 19)
            Text(value)
                .font(.system(size: 25, weight: .semibold))
                .monospacedDigit()
                .lineLimit(1)
                .minimumScaleFactor(0.7)
            Text(detail)
                .font(.system(size: 10.5))
                .foregroundStyle(.secondary)
                .monospacedDigit()
                .lineLimit(2)
                .minimumScaleFactor(0.85)
                .frame(height: 28, alignment: .topLeading)
                .help(detail)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(cardBackground)
        .accessibilityElement(children: .combine)
    }

    private func breakdownSection(_ report: StatsReportInfo) -> some View {
        let totalTokens = StatsFormatter.totalTokens(report.overall.tokens)
        return VStack(alignment: .leading, spacing: 8) {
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
                .frame(width: 418)
            }

            table {
                breakdownHeader
                if report.runs.isEmpty {
                    emptyCardRow
                } else {
                    switch model.activeBreakdownTab {
                    case .modelFamily:
                        ForEach(Array(report.byModelFamily.enumerated()), id: \.offset) { _, family in
                            familyRows(family, totalTokens: totalTokens)
                        }
                    case .model:
                        ForEach(Array(report.byModel.enumerated()), id: \.offset) { _, row in
                            modelRow(row, totalTokens: totalTokens)
                        }
                    case .engine: groupRows(report.byEngine, totalTokens: totalTokens)
                    case .profile: groupRows(report.byProfile, totalTokens: totalTokens)
                    case .workspace: groupRows(report.byWorkspace, totalTokens: totalTokens)
                    }
                }
            }
        }
    }

    private var breakdownHeader: some View {
        breakdownColumns(
            name: Text(L10n.string("stats.column.group")),
            counts: Text(L10n.string("stats.column.run_counts")),
            rate: Text(L10n.string("stats.metric.rework_rate"))
                .help(L10n.string("stats.metric.verify_rework_tooltip"))
                .accessibilityIdentifier("stats-breakdown-verify-rework-header"),
            share: Text(L10n.string("stats.column.token_share")),
            cost: Text(L10n.string("stats.metric.cost")),
            duration: Text(L10n.string("stats.metric.mean_duration"))
        )
        .modifier(StatsTableHeader())
    }

    private func groupRows(_ groups: [StatsGroupStatsInfo], totalTokens: Double) -> some View {
        ForEach(Array(groups.enumerated()), id: \.offset) { _, group in
            rowDivider
            breakdownRow(
                name: Text(StatsFormatter.displayOptionalName(group.name)),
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
                    name: HStack(spacing: 7) {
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
                ForEach(Array(family.models.enumerated()), id: \.offset) { _, model in
                    modelRow(model, totalTokens: totalTokens, indented: true)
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
                .padding(.leading, indented ? 18 : 0),
                metrics: row.metrics,
                totalTokens: totalTokens
            )
            .background(indented ? cardFill : Color.clear)
        }
    }

    private func breakdownRow(name: some View, metrics: StatsMetricsInfo, totalTokens: Double) -> some View {
        let tokens = StatsFormatter.totalTokens(metrics.tokens)
        let share = totalTokens > 0 ? tokens / totalTokens : 0
        return breakdownColumns(
            name: name,
            counts: Text(counts(metrics.totalRuns, metrics.verifyRework)),
            rate: Text(StatsFormatter.formatPercent(metrics.reworkRate))
                .foregroundStyle(rateColor(metrics.reworkRate, threshold: 0.15))
                .help(L10n.string("stats.metric.verify_rework_tooltip")),
            share: bar(share, label: StatsFormatter.compactTokens(tokens), width: 60, tint: .accentColor)
                .help(StatsFormatter.formatPercent(totalTokens > 0 ? share : nil)),
            cost: Text(StatsFormatter.formatUSD(StatsFormatter.totalCost(metrics.cost))),
            duration: Text(StatsFormatter.formatDuration(metrics.meanDurationSec))
        )
        .font(.system(size: 12))
        .monospacedDigit()
    }

    private func breakdownColumns(
        name: some View, counts: some View, rate: some View,
        share: some View, cost: some View, duration: some View
    ) -> some View {
        HStack(spacing: 14) {
            name.frame(maxWidth: .infinity, alignment: .leading)
            counts.frame(width: 112, alignment: .trailing)
            rate.frame(width: 92, alignment: .trailing)
            share.frame(width: 158, alignment: .trailing)
            cost.frame(width: 88, alignment: .trailing)
            duration.frame(width: 86, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 13)
        .frame(minHeight: 31)
    }

    private func l3QualitySection(_ records: [StatsAttributedQualityInfo]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.l3_quality"))
            table {
                qualityColumns(
                    model: Text(L10n.string("stats.column.model")),
                    counts: Text(L10n.string("stats.column.quality_counts")),
                    rate: Text(L10n.string("stats.metric.tech_bug_rate"))
                )
                .modifier(StatsTableHeader())

                if records.isEmpty {
                    emptyCardRow
                } else {
                    ForEach(Array(records.enumerated()), id: \.offset) { _, record in
                        let title = record.model.map(StatsFormatter.displayOptionalName)
                            ?? StatsFormatter.displayFamily(record.modelFamily)
                        let rate = record.techBugReworkRate
                        rowDivider
                        qualityColumns(
                            model: Text(title).fontWeight(.medium).help(title),
                            counts: Text(counts(record.verifyPassed, record.verifyRework)),
                            rate: bar(rate, label: StatsFormatter.formatPercent(rate), width: 48, tint: rateColor(rate, threshold: 0.15))
                        )
                        .font(.system(size: 12))
                        .monospacedDigit()
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func qualityColumns(model: some View, counts: some View, rate: some View) -> some View {
        HStack(spacing: 14) {
            model.frame(maxWidth: .infinity, alignment: .leading)
            counts.frame(width: 120, alignment: .trailing)
            rate.frame(width: 170, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 13)
        .frame(minHeight: 31)
    }

    private func recentRunsSection(_ runs: [StatsRunInfo]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.recent_runs"))
            table {
                runColumns(
                    task: Text(L10n.string("stats.column.task")),
                    route: Text(L10n.string("stats.column.route_model")),
                    result: Text(L10n.string("stats.column.result")),
                    duration: Text(L10n.string("stats.column.duration"))
                )
                .modifier(StatsTableHeader())

                if runs.isEmpty {
                    emptyCardRow
                } else {
                    ForEach(Array(runs.enumerated()), id: \.offset) { _, run in
                        rowDivider
                        recentRunRow(run)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func recentRunRow(_ run: StatsRunInfo) -> some View {
        let name = StatsFormatter.displayOptionalName(run.model)
        let event = StatsFormatter.localizedEvent(run.latestEvent)
        let task = run.briefVersion.map { "\(run.taskId) \($0)" } ?? run.taskId
        let resultTooltip: String = {
            if run.latestEvent == .needsHuman {
                return L10n.string("stats.event.needs_human_tooltip")
            }
            return run.reasonCode.map(StatsFormatter.localizedReason) ?? event
        }()
        return runColumns(
            task: HStack(spacing: 4) {
                Text(run.taskId).fontWeight(.medium)
                if let version = run.briefVersion {
                    Text(version).foregroundStyle(.secondary)
                }
            }
            .fontDesign(.monospaced)
            .help(task),
            route: HStack(spacing: 4) {
                if let profile = run.profile, !profile.isEmpty {
                    badge(profile)
                }
                Text(name)
                    .font(.system(size: 11, design: .monospaced))
            }
            .help(run.profile.map { "\($0) · \(name)" } ?? name),
            result: HStack(spacing: 5) {
                Circle()
                    .fill(Self.eventColor(run.latestEvent, dark: dark))
                    .frame(width: 6, height: 6)
                    .accessibilityHidden(true)
                Text(event)
                    .minimumScaleFactor(0.85)
            }
            .help(resultTooltip),
            duration: Text(StatsFormatter.formatDurationInt(run.durationSec)).monospacedDigit()
        )
        .font(.system(size: 11.5))
    }

    private func runColumns(task: some View, route: some View, result: some View, duration: some View) -> some View {
        HStack(spacing: 12) {
            task.frame(width: 176, alignment: .leading)
            route.frame(maxWidth: .infinity, alignment: .leading)
            result.frame(width: 116, alignment: .trailing)
            duration.frame(width: 76, alignment: .trailing)
        }
        .lineLimit(1)
        .padding(.horizontal, 13)
        .frame(minHeight: 31)
    }

    private func counts(_ first: UInt64, _ second: UInt64) -> String {
        L10n.format("stats.column.counts", StatsFormatter.groupedInteger(first), StatsFormatter.groupedInteger(second))
    }

    private func bar(_ fraction: Double, label: String, width: CGFloat, tint: Color) -> some View {
        HStack(spacing: 8) {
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

    static func eventColor(_ event: EventKindInfo, dark: Bool) -> Color {
        switch event {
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

    private func sectionTitle(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 12, weight: .semibold))
            .accessibilityAddTraits(.isHeader)
            .padding(.horizontal, 2)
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
        RoundedRectangle(cornerRadius: 10)
            .fill(cardFill)
            .strokeBorder(cardBorder, lineWidth: hairline)
    }

    private func table(@ViewBuilder content: () -> some View) -> some View {
        VStack(spacing: 0, content: content)
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .background(cardBackground)
    }

    private func exportReport(_ format: StatsFormat) {
        let panel = NSSavePanel()
        panel.title = L10n.string("stats.export.title")
        panel.nameFieldStringValue = StatsFormatter.defaultExportFilename(for: format)
        guard panel.runModal() == .OK, let destination = panel.url else { return }

        Task {
            _ = await model.exportReport(format: format, to: destination)
        }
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
