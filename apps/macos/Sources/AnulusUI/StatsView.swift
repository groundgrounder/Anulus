import AnulusCore
import AppKit
import SwiftUI

/// Native macOS multi-dimensional run statistics sheet with workspace/host filtering and JSON/CSV/Markdown export.
public struct StatsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Bindable var model: StatsStore
    let autoLoad: Bool
    let onClose: () -> Void

    public init(
        model: StatsStore,
        autoLoad: Bool = true,
        onClose: @escaping () -> Void
    ) {
        self.model = model
        self.autoLoad = autoLoad
        self.onClose = onClose
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }
    private var hairline: CGFloat { ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast) }

    private var cardFill: Color {
        dark
            ? Color.white.opacity(increasedContrast ? 0.08 : 0.045)
            : Color.black.opacity(increasedContrast ? 0.045 : 0.024)
    }

    private var cardBorder: Color {
        ChromePalette.codeBorder(dark: dark, increasedContrast: increasedContrast)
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
        .frame(width: 840, height: 640)
        .task {
            if autoLoad {
                await model.reload()
            }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 10) {
            Text(L10n.string("sidebar.stats"))
                .font(.system(size: 14.5, weight: .semibold))
                .foregroundStyle(.primary)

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
            .frame(width: 154)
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
            .frame(width: 130)
            .accessibilityLabel(L10n.string("stats.filter.host"))

            Button {
                Task { await model.reload() }
            } label: {
                Image(systemName: "arrow.clockwise")
                    .font(.system(size: 12, weight: .medium))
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
            .disabled(model.report == nil)
            .accessibilityIdentifier("stats-export-menu")

            Button(L10n.string("action.close")) {
                onClose()
            }
            .keyboardShortcut(.cancelAction)
            .controlSize(.small)
        }
        .padding(.horizontal, 18)
        .frame(height: 52)
    }

    private func statsScrollContent(_ report: StatsReportInfo) -> some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 18) {
                overviewSection(report.overall)
                breakdownSection(report)
                l3QualitySection(report.l3AttributedQuality)
                recentRunsSection(report.runs)
            }
            .padding(18)
        }
    }

    // MARK: - 1. Overview KPI Grid

    private func overviewSection(_ overall: StatsMetricsInfo) -> some View {
        let totalCost = overall.cost.actualUsd + overall.cost.estimatedUsd
        let costSub = "\(L10n.string("stats.cost.actual")) \(StatsFormatter.formatUSD(overall.cost.actualUsd)) · \(L10n.string("stats.cost.estimated")) \(StatsFormatter.formatUSD(overall.cost.estimatedUsd))"
        let durationSub = "\(L10n.string("stats.duration.median")) \(StatsFormatter.formatDuration(overall.medianDurationSec)) · \(L10n.string("stats.duration.p90")) \(StatsFormatter.formatDurationInt(overall.p90DurationSec))"
        let tokenSub = "\(L10n.string("stats.tokens.in")) \(StatsFormatter.groupedDigits(overall.tokens.input)) · \(L10n.string("stats.tokens.out")) \(StatsFormatter.groupedDigits(overall.tokens.output)) · \(L10n.string("stats.tokens.cache")) \(StatsFormatter.sumTokenTotals(overall.tokens.cacheRead, overall.tokens.cacheWrite)) · \(L10n.string("stats.tokens.reasoning")) \(StatsFormatter.groupedDigits(overall.tokens.reasoning))"

        return VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.overview"))

            LazyVGrid(
                columns: Array(repeating: GridItem(.flexible(), spacing: 10), count: 4),
                spacing: 10
            ) {
                kpiCard(
                    label: L10n.string("stats.metric.total_runs"),
                    value: StatsFormatter.groupedInteger(overall.totalRuns),
                    detail: "\(L10n.string("stats.metric.deliveries")) \(StatsFormatter.groupedInteger(overall.deliveries))"
                )
                kpiCard(
                    label: L10n.string("stats.metric.verify_passed"),
                    value: StatsFormatter.groupedInteger(overall.verifyPassed),
                    detail: "\(L10n.string("stats.metric.verify_rework")) \(StatsFormatter.groupedInteger(overall.verifyRework))"
                )
                kpiCard(
                    label: L10n.string("stats.metric.rework_rate"),
                    value: StatsFormatter.formatPercent(overall.reworkRate),
                    detail: "\(L10n.string("stats.metric.tech_bug_rate")) \(StatsFormatter.formatPercent(overall.techBugReworkRate))"
                )
                kpiCard(
                    label: L10n.string("stats.metric.failures"),
                    value: StatsFormatter.groupedInteger(overall.failures),
                    detail: "\(L10n.string("stats.metric.env_issues")) \(StatsFormatter.groupedInteger(overall.envIssues))"
                )
                kpiCard(
                    label: L10n.string("stats.metric.mean_duration"),
                    value: StatsFormatter.formatDuration(overall.meanDurationSec),
                    detail: durationSub
                )
                kpiCard(
                    label: L10n.string("stats.metric.tokens"),
                    value: StatsFormatter.sumTokenTotals(overall.tokens.input, overall.tokens.output),
                    detail: tokenSub
                )
                kpiCard(
                    label: L10n.string("stats.metric.cost"),
                    value: StatsFormatter.formatUSD(totalCost),
                    detail: costSub
                )
                kpiCard(
                    label: L10n.string("stats.metric.deliveries"),
                    value: StatsFormatter.groupedInteger(overall.deliveries),
                    detail: "\(L10n.string("stats.metric.verify_passed")) \(StatsFormatter.groupedInteger(overall.verifyPassed))"
                )
            }
        }
    }

    private func kpiCard(label: String, value: String, detail: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(.secondary)
                .lineLimit(1)
            Text(value)
                .font(.system(size: 18, weight: .semibold))
                .monospacedDigit()
                .foregroundStyle(.primary)
                .lineLimit(1)
            Text(detail)
                .font(.system(size: 10.5))
                .monospacedDigit()
                .foregroundStyle(.tertiary)
                .lineLimit(2)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, minHeight: 74, alignment: .topLeading)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(cardFill)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(cardBorder, lineWidth: hairline)
        )
    }

    // MARK: - 2. Grouped Breakdown

    private func breakdownSection(_ report: StatsReportInfo) -> some View {
        VStack(alignment: .leading, spacing: 8) {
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
                .frame(maxWidth: 460)
            }

            VStack(spacing: 0) {
                switch model.activeBreakdownTab {
                case .modelFamily:
                    if report.byModelFamily.isEmpty {
                        emptyCardRow
                    } else {
                        ForEach(Array(report.byModelFamily.enumerated()), id: \.offset) { idx, family in
                            if idx > 0 { rowDivider }
                            familyGroupRow(family)
                        }
                    }

                case .model:
                    if report.byModel.isEmpty {
                        emptyCardRow
                    } else {
                        ForEach(Array(report.byModel.enumerated()), id: \.offset) { idx, item in
                            if idx > 0 { rowDivider }
                            metricSummaryRow(
                                title: StatsFormatter.displayOptionalName(item.name),
                                badge: item.isTrial ? L10n.string("stats.trial_badge") : nil,
                                metrics: item.metrics,
                                indented: false
                            )
                        }
                    }

                case .engine:
                    groupRows(report.byEngine)
                case .profile:
                    groupRows(report.byProfile)
                case .workspace:
                    groupRows(report.byWorkspace)
                }
            }
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(cardFill)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(cardBorder, lineWidth: hairline)
            )
        }
    }

    @ViewBuilder
    private func groupRows(_ groups: [StatsGroupStatsInfo]) -> some View {
        if groups.isEmpty {
            emptyCardRow
        } else {
            ForEach(Array(groups.enumerated()), id: \.offset) { idx, item in
                if idx > 0 { rowDivider }
                metricSummaryRow(
                    title: StatsFormatter.displayOptionalName(item.name),
                    badge: nil,
                    metrics: item.metrics,
                    indented: false
                )
            }
        }
    }

    private func familyGroupRow(_ family: StatsFamilyStatsInfo) -> some View {
        let expanded = model.expandedFamilies.contains(family.name)
        return VStack(spacing: 0) {
            Button {
                model.toggleFamilyExpanded(family.name)
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)
                    metricRowContent(
                        title: StatsFormatter.displayFamily(family.name),
                        badge: nil,
                        metrics: family.metrics
                    )
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 9)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if expanded {
                ForEach(Array(family.models.enumerated()), id: \.offset) { _, subModel in
                    rowDivider
                    metricSummaryRow(
                        title: StatsFormatter.displayOptionalName(subModel.name),
                        badge: subModel.isTrial ? L10n.string("stats.trial_badge") : nil,
                        metrics: subModel.metrics,
                        indented: true
                    )
                }
            }
        }
    }

    private func metricSummaryRow(
        title: String,
        badge: String?,
        metrics: StatsMetricsInfo,
        indented: Bool
    ) -> some View {
        metricRowContent(title: title, badge: badge, metrics: metrics)
            .padding(.leading, indented ? 30 : 14)
            .padding(.trailing, 14)
            .padding(.vertical, 8)
    }

    private func metricRowContent(title: String, badge: String?, metrics: StatsMetricsInfo) -> some View {
        let totalCost = metrics.cost.actualUsd + metrics.cost.estimatedUsd
        return HStack(spacing: 10) {
            HStack(spacing: 6) {
                Text(title)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                if let badge {
                    Text(badge)
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(
                            Capsule()
                                .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
                        )
                }
            }
            Spacer(minLength: 8)
            Text(
                "\(L10n.string("stats.metric.total_runs")) \(StatsFormatter.groupedInteger(metrics.totalRuns)) · "
                    + "\(L10n.string("stats.metric.verify_rework")) \(StatsFormatter.groupedInteger(metrics.verifyRework)) · "
                    + "\(L10n.string("stats.metric.failures")) \(StatsFormatter.groupedInteger(metrics.failures)) · "
                    + "\(StatsFormatter.formatDuration(metrics.meanDurationSec)) · "
                    + "\(StatsFormatter.formatUSD(totalCost))"
            )
            .font(.system(size: 11.5))
            .monospacedDigit()
            .foregroundStyle(.secondary)
            .lineLimit(1)
        }
    }

    // MARK: - 3. L3 Attributed Quality

    private func l3QualitySection(_ records: [StatsAttributedQualityInfo]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.l3_quality"))

            VStack(spacing: 0) {
                if records.isEmpty {
                    emptyCardRow
                } else {
                    ForEach(Array(records.enumerated()), id: \.offset) { idx, record in
                        if idx > 0 { rowDivider }
                        HStack(spacing: 10) {
                            Text("\(StatsFormatter.displayFamily(record.modelFamily)) · \(StatsFormatter.displayOptionalName(record.model))")
                                .font(.system(size: 12.5, weight: .medium))
                                .foregroundStyle(.primary)
                                .lineLimit(1)
                            Spacer(minLength: 8)
                            Text(
                                "\(L10n.string("stats.metric.verify_passed")) \(StatsFormatter.groupedInteger(record.verifyPassed)) · "
                                    + "\(L10n.string("stats.metric.verify_rework")) \(StatsFormatter.groupedInteger(record.verifyRework)) · "
                                    + "\(L10n.string("stats.metric.tech_bugs")) \(StatsFormatter.groupedInteger(record.techBug)) · "
                                    + "\(L10n.string("stats.metric.rework_rate")) \(StatsFormatter.formatPercent(record.reworkRate)) · "
                                    + "\(L10n.string("stats.metric.tech_bug_rate")) \(StatsFormatter.formatPercent(record.techBugReworkRate))"
                            )
                            .font(.system(size: 11.5))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                    }
                }
            }
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(cardFill)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(cardBorder, lineWidth: hairline)
            )
        }
    }

    // MARK: - 4. Recent Runs

    private func recentRunsSection(_ runs: [StatsRunInfo]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            sectionTitle(L10n.string("stats.section.recent_runs"))

            VStack(spacing: 0) {
                if runs.isEmpty {
                    emptyCardRow
                } else {
                    ForEach(Array(runs.prefix(25).enumerated()), id: \.offset) { idx, run in
                        if idx > 0 { rowDivider }
                        HStack(spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(run.taskId)
                                        .font(.system(size: 12, weight: .semibold, design: .monospaced))
                                        .foregroundStyle(.primary)
                                    Text(run.workspace)
                                        .font(.system(size: 11.5))
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                    Text(StatsFormatter.localizedEvent(run.latestEvent))
                                        .font(.system(size: 10.5, weight: .medium))
                                        .foregroundStyle(.secondary)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 1.5)
                                        .background(
                                            Capsule()
                                                .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
                                        )
                                }
                                HStack(spacing: 6) {
                                    Text(run.engine ?? L10n.string("stats.unknown"))
                                    Text("·")
                                    Text(run.model ?? L10n.string("stats.unknown"))
                                    if let reason = run.reasonCode {
                                        Text("·")
                                        Text(StatsFormatter.localizedReason(reason))
                                    }
                                }
                                .font(.system(size: 11))
                                .foregroundStyle(.tertiary)
                                .lineLimit(1)
                            }
                            Spacer(minLength: 8)
                            VStack(alignment: .trailing, spacing: 2) {
                                Text(StatsFormatter.formatDurationInt(run.durationSec))
                                    .font(.system(size: 11.5, weight: .medium))
                                    .monospacedDigit()
                                    .foregroundStyle(.secondary)
                                Text(run.host)
                                    .font(.system(size: 10.5, design: .monospaced))
                                    .foregroundStyle(.tertiary)
                            }
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                    }
                }
            }
            .background(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(cardFill)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(cardBorder, lineWidth: hairline)
            )
        }
    }

    private func sectionTitle(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 2)
    }

    private var emptyCardRow: some View {
        Text(L10n.string("stats.empty"))
            .font(.system(size: 12))
            .foregroundStyle(.tertiary)
            .frame(maxWidth: .infinity, alignment: .center)
            .padding(.vertical, 18)
    }

    private var rowDivider: some View {
        Rectangle()
            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
            .frame(height: hairline)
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
