import AnulusCore
import AppKit
import SwiftUI

/// Cardless Apple-Mail double-hairline user message: transparent surface + 0.5pt (1.0pt HC) hairlines.
public struct UserMessageRowView: View {
    let text: String
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void

    public var body: some View {
        let width = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let color = ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast)
        LinkifiedTextView(
            text: text,
            font: .system(size: 13.5, weight: .medium),
            dark: dark,
            onOpenLink: onOpenLink
        )
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 2)
        .padding(.vertical, 10)
        .overlay(alignment: .top) {
            Rectangle().fill(color).frame(height: width).allowsHitTesting(false)
        }
        .overlay(alignment: .bottom) {
            Rectangle().fill(color).frame(height: width).allowsHitTesting(false)
        }
    }
}

/// Quiet collapsible governance event row (dispatch / receipt / batch summary / clarification).
public struct GovernanceRowView: View {
    let origin: TurnOriginInfo
    let text: String
    let expanded: Bool
    let dark: Bool
    let increasedContrast: Bool
    let onToggle: () -> Void
    let onOpenLink: (String) -> Void

    @State private var hovered = false

    public var body: some View {
        let meta = GovernanceClassifier.classify(origin: origin, text: text)
        VStack(alignment: .leading, spacing: 3) {
            Button(action: onToggle) {
                HStack(spacing: 6) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)

                    Text(meta.title)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(meta.isAttention ? ChromePalette.amber(dark: dark) : .secondary)
                        .lineLimit(1)

                    if !meta.summaryTag.isEmpty {
                        Spacer(minLength: 6)
                        Text(meta.summaryTag)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 3)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .onHover { hovered = $0 }

            if expanded {
                HStack(alignment: .top, spacing: 11) {
                    Rectangle()
                        .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                        .frame(width: 1.5)
                        .padding(.leading, 6)

                    LinkifiedTextView(
                        text: text,
                        font: .system(size: 11, design: .monospaced),
                        foreground: .secondary,
                        dark: dark,
                        onOpenLink: onOpenLink
                    )
                    .padding(.vertical, 4)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Cardless hairline-guided thinking and tool call trace group.
public struct TraceGroupView: View {
    let group: TraceGroupModel
    let dark: Bool
    let increasedContrast: Bool
    let onToggleGroup: () -> Void
    let onToggleStep: (String) -> Void
    let onOpenLink: (String) -> Void

    @State private var headerHovered = false

    public var body: some View {
        if !group.showsGroupHeader, let step = group.steps.first {
            stepRow(step)
        } else {
            VStack(alignment: .leading, spacing: 3) {
                groupHeader
                if group.expanded {
                    HStack(alignment: .top, spacing: 10) {
                        Rectangle()
                            .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                            .frame(width: 1.5)
                            .padding(.leading, 6)

                        VStack(alignment: .leading, spacing: 3) {
                            ForEach(group.steps) { step in stepRow(step) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var groupHeader: some View {
        Button(action: onToggleGroup) {
            HStack(spacing: 5) {
                Image(systemName: group.expanded ? "chevron.down" : "chevron.right")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(.tertiary)
                    .frame(width: 10)
                Text(group.summaryText)
                    .font(.system(size: 12))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 4)
            .padding(.vertical, 2)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .fill(headerHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { headerHovered = $0 }
    }

    private func stepRow(_ step: TraceStepModel) -> some View {
        TraceStepRowView(
            step: step, dark: dark, increasedContrast: increasedContrast,
            onToggle: { onToggleStep(step.id) }, onOpenLink: onOpenLink
        )
    }
}

public enum ToolStatusTone: Equatable, Sendable {
    case neutral
    case running
    case error
}

public struct ToolStatusDisplay: Equatable, Sendable {
    public let label: String
    public let tone: ToolStatusTone
    public let rawStatus: String

    public init(label: String, tone: ToolStatusTone, rawStatus: String) {
        self.label = label
        self.tone = tone
        self.rawStatus = rawStatus
    }
}

public enum ToolStatusLocalizer {
    public static func describe(_ raw: String) -> ToolStatusDisplay {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        switch trimmed.lowercased() {
        case "completed", "done", "succeeded", "success", "ok":
            return ToolStatusDisplay(label: L10n.string("status.completed"), tone: .neutral, rawStatus: trimmed)
        case "in_progress", "inprogress", "running", "working":
            return ToolStatusDisplay(label: L10n.string("status.running"), tone: .running, rawStatus: trimmed)
        case "pending":
            return ToolStatusDisplay(label: L10n.string("status.pending"), tone: .running, rawStatus: trimmed)
        case "failed", "error":
            return ToolStatusDisplay(label: L10n.string("chat.turn.failed"), tone: .error, rawStatus: trimmed)
        case "declined", "rejected", "denied":
            return ToolStatusDisplay(label: L10n.string("approval.denied"), tone: .error, rawStatus: trimmed)
        case "aborted", "cancelled", "canceled":
            return ToolStatusDisplay(label: L10n.string("chat.turn.cancelled"), tone: .error, rawStatus: trimmed)
        case "timeout", "timed_out", "timedout":
            return ToolStatusDisplay(label: L10n.string("status.timed_out"), tone: .error, rawStatus: trimmed)
        case "expired":
            return ToolStatusDisplay(label: L10n.string("status.expired"), tone: .error, rawStatus: trimmed)
        default:
            return ToolStatusDisplay(label: trimmed, tone: .neutral, rawStatus: trimmed)
        }
    }
}

private struct SubagentCardView: View {
    let card: SubagentCardModel
    let dark: Bool
    let increasedContrast: Bool
    let onToggle: () -> Void
    let onOpenLink: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button(action: onToggle) {
                HStack(spacing: 7) {
                    Image(systemName: "person.2.fill")
                        .foregroundStyle(.secondary)
                    Text(card.title)
                        .fontWeight(.medium)
                        .lineLimit(1)
                    ForEach(typeLabels, id: \.self) { kind in
                        Text(kind)
                            .font(.system(size: 10, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 5)
                    if let status = card.status {
                        let display = ToolStatusLocalizer.describe(status)
                        Text(display.label)
                            .foregroundStyle(statusColor(display.tone))
                            .lineLimit(1)
                            .help(display.rawStatus)
                    }
                    Image(systemName: card.tool.expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.secondary)
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityElement(children: .combine)
            if card.tool.expanded {
                if let prompt = card.subagent.prompt, !prompt.isEmpty {
                    detail(L10n.string("chat.subagent.task"), text: prompt)
                }
                if !card.tool.output.isEmpty {
                    detail(L10n.string("chat.subagent.output"), text: card.tool.output)
                }
            }
        }
        .font(.system(size: 12))
        .padding(.horizontal, 9)
        .padding(.vertical, 6)
        .background {
            RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius)
                .strokeBorder(ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast),
                              lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }

    private var typeLabels: [String] {
        var seen: Set<String> = [card.title]
        return [card.subagent.agentType, card.subagent.action].compactMap { $0 }
            .filter { !$0.isEmpty && seen.insert($0).inserted }
    }

    private func statusColor(_ tone: ToolStatusTone) -> Color {
        switch tone {
        case .neutral: .secondary
        case .running: ChromePalette.amber(dark: dark)
        case .error: ChromePalette.danger(dark: dark)
        }
    }

    private func detail(_ label: String, text: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(label)
                .font(.system(size: 11, weight: .medium))
            ScrollView(.vertical) {
                LinkifiedTextView(
                    text: text, font: .system(size: 11), foreground: .secondary,
                    dark: dark, onOpenLink: onOpenLink
                )
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 110)
        }
    }
}

struct PlanChecklistBar: View {
    private static let maximumStepsHeight: CGFloat = 145

    let plan: PlanChecklistModel
    @Binding var expanded: Bool
    let dark: Bool
    let increasedContrast: Bool
    @State private var stepsHeight: CGFloat = 0
    @State private var headerHovered = false

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Button {
                expanded.toggle()
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                    Image(systemName: "checklist")
                    Text("\(plan.completedCount)/\(plan.entries.count)")
                        .monospacedDigit()
                        .accessibilityLabel(L10n.format(
                            "chat.plan.progress", Int64(plan.completedCount), Int64(plan.entries.count)
                        ))
                    if let current = plan.currentStep {
                        Text("·")
                        Text(current.content)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 4)
                .padding(.vertical, 3)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                        .fill(headerHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .padding(.top, 2)
                .padding(.bottom, expanded ? 0 : 2)
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .onHover { headerHovered = $0 }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("plan-checklist-toggle")

            if expanded {
                if let explanation = plan.explanation, !explanation.isEmpty {
                    Text(explanation)
                        .padding(.horizontal, 4)
                        .fixedSize(horizontal: false, vertical: true)
                }
                ScrollView(.vertical) {
                    steps
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { stepsHeight = $0 }
                }
                .frame(height: min(stepsHeight, Self.maximumStepsHeight))
                .scrollDisabled(stepsHeight <= Self.maximumStepsHeight)
                .padding(.bottom, 6)
            }
        }
        .font(.system(size: 11.5))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 5)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                .allowsHitTesting(false)
        }
    }

    private var steps: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(Array(plan.entries.enumerated()), id: \.offset) { _, step in
                PlanChecklistStepRow(
                    step: step,
                    dark: dark,
                    increasedContrast: increasedContrast
                )
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    static func stepPresentation(_ status: PlanEntryStatusInfo) -> (symbol: String, label: String) {
        switch status {
        case .pending: ("circle", L10n.string("status.pending"))
        case .inProgress: ("circle.lefthalf.filled", L10n.string("status.running"))
        case .completed: ("checkmark.circle.fill", L10n.string("status.completed"))
        case .skipped: ("minus.circle", L10n.string("status.skipped"))
        case .failed: ("xmark.circle.fill", L10n.string("chat.turn.failed"))
        }
    }

    static func stepColor(_ status: PlanEntryStatusInfo, dark: Bool) -> Color {
        switch status {
        case .pending, .skipped: .secondary
        case .inProgress: ChromePalette.amber(dark: dark)
        case .completed: ChromePalette.success(dark: dark)
        case .failed: ChromePalette.danger(dark: dark)
        }
    }
}

private struct PlanChecklistStepRow: View {
    let step: PlanEntryInfo
    let dark: Bool
    let increasedContrast: Bool
    @State private var hovered = false

    var body: some View {
        let presentation = PlanChecklistBar.stepPresentation(step.status)
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Image(systemName: presentation.symbol)
                .foregroundStyle(PlanChecklistBar.stepColor(step.status, dark: dark))
                .frame(width: 13)
                .accessibilityLabel(presentation.label)
            Text(step.content)
                .foregroundStyle(step.status == .completed ? .primary : .secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 1)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
        )
        .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
        .onHover { hovered = $0 }
        .accessibilityElement(children: .combine)
    }
}

private struct TraceStepRowView: View {
    let step: TraceStepModel
    let dark: Bool
    let increasedContrast: Bool
    let onToggle: () -> Void
    let onOpenLink: (String) -> Void
    @State private var hovered = false

    var body: some View {
        switch step {
        case let .thought(thought):
            VStack(alignment: .leading, spacing: 2) {
                Button(action: onToggle) {
                    HStack(spacing: 6) {
                        Image(systemName: thought.expanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 8.5, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .frame(width: 10)
                        Text(L10n.string("chat.thought.label"))
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 4)
                    .padding(.vertical, 2)
                    .background(
                        RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                            .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                    )
                    .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                }
                .buttonStyle(.plain)
                .onHover { hovered = $0 }

                if thought.expanded && !thought.text.isEmpty {
                    detailBlock(text: thought.text, monospaced: false)
                }
            }

        case let .tool(tool):
            VStack(alignment: .leading, spacing: 2) {
                Button(action: onToggle) {
                    HStack(spacing: 6) {
                        Image(systemName: tool.expanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 8.5, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .frame(width: 10)
                        Text(tool.title)
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                        Spacer(minLength: 6)
                        if let status = tool.status?.trimmingCharacters(in: .whitespacesAndNewlines), !status.isEmpty {
                            let display = ToolStatusLocalizer.describe(status)
                            Text(display.label)
                                .font(.system(size: 11))
                                .foregroundStyle(toolStatusStyle(display.tone))
                                .lineLimit(1)
                                .help(display.rawStatus)
                        }
                    }
                    .padding(.horizontal, 4)
                    .padding(.vertical, 2)
                    .background(
                        RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                            .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                    )
                    .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                }
                .buttonStyle(.plain)
                .onHover { hovered = $0 }
                .help(tool.title)

                if tool.expanded && !tool.output.isEmpty {
                    detailBlock(text: tool.output, monospaced: true)
                }
            }
        }
    }

    private func detailBlock(text: String, monospaced: Bool) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(width: 1.5)
                .padding(.leading, 6)
            ScrollView(.vertical) {
                LinkifiedTextView(
                    text: text,
                    font: monospaced ? .system(size: 11, design: .monospaced) : .system(size: 12),
                    foreground: .secondary,
                    dark: dark,
                    onOpenLink: onOpenLink
                )
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 180)
        }
        .padding(.vertical, 2)
    }

    private func toolStatusStyle(_ tone: ToolStatusTone) -> AnyShapeStyle {
        switch tone {
        case .error:
            return AnyShapeStyle(ChromePalette.danger(dark: dark))
        case .running:
            return AnyShapeStyle(Color.accentColor)
        case .neutral:
            return AnyShapeStyle(.tertiary)
        }
    }
}

/// Minimal cardless hairline approval row collapsing to a single calm line once resolved.
public struct InlineApprovalRowView: View {
    let item: ApprovalRowModel
    let dark: Bool
    let increasedContrast: Bool
    let onDecide: (ApprovalDecisionInput) -> Void

    @State private var allowHovered = false
    @State private var denyHovered = false
    @State private var alwaysHovered = false

    public var body: some View {
        if !item.isResolved {
            HStack(alignment: .top, spacing: 10) {
                Rectangle()
                    .fill(Color.accentColor.opacity(0.78))
                    .frame(width: 1.5)
                    .padding(.leading, 5)

                VStack(alignment: .leading, spacing: 4) {
                    Text(item.title)
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(.primary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    HStack(spacing: 4) {
                        if item.showsAllowOnceButton {
                            Button {
                                onDecide(.allowOnce)
                            } label: {
                                Image(systemName: "checkmark")
                                    .font(.system(size: 11.5, weight: .semibold))
                                    .foregroundStyle(allowHovered ? ChromePalette.success(dark: dark) : .primary)
                                    .frame(width: 26, height: 26)
                                    .background(
                                        RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                            .fill(
                                                allowHovered
                                                    ? ChromePalette.success(dark: dark).opacity(dark ? 0.16 : 0.11)
                                                    : ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast)
                                            )
                                    )
                                    .overlay(
                                        RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                            .strokeBorder(
                                                allowHovered
                                                    ? ChromePalette.success(dark: dark).opacity(0.45)
                                                    : ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast),
                                                lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                                            )
                                    )
                                    .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
                            }
                            .buttonStyle(.plain)
                            .disabled(item.decisionSent)
                            .onHover { allowHovered = $0 }
                            .help(L10n.string("approval.allow_once"))
                            .accessibilityLabel(L10n.string("approval.allow_once"))
                            .accessibilityIdentifier("approval-allow-once-\(item.approvalId)")
                        }

                        Button {
                            onDecide(.deny)
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 11.5, weight: .semibold))
                                .foregroundStyle(denyHovered ? ChromePalette.danger(dark: dark) : .secondary)
                                .frame(width: 26, height: 26)
                                .background(
                                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                        .fill(
                                            denyHovered
                                                ? ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.11)
                                                : ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast)
                                        )
                                )
                                .overlay(
                                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                        .strokeBorder(
                                            denyHovered
                                                ? ChromePalette.danger(dark: dark).opacity(0.45)
                                                : ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast),
                                            lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                                        )
                                )
                                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
                        }
                        .buttonStyle(.plain)
                        .disabled(item.decisionSent)
                        .onHover { denyHovered = $0 }
                        .help(L10n.string("action.deny"))
                        .accessibilityLabel(L10n.string("action.deny"))
                        .accessibilityIdentifier("approval-deny-\(item.approvalId)")

                        Spacer(minLength: 8)

                        if item.showsAllowAlwaysButton {
                            Button {
                                onDecide(.allowAlways)
                            } label: {
                                Text(L10n.string("approval.allow_always"))
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(alwaysHovered ? .primary : .secondary)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 3)
                                    .background(
                                        RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                                            .fill(alwaysHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                                    )
                                    .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                            }
                            .buttonStyle(.plain)
                            .disabled(item.decisionSent)
                            .onHover { alwaysHovered = $0 }
                            .help(L10n.string("approval.allow_always"))
                            .accessibilityLabel(L10n.string("approval.allow_always"))
                            .accessibilityIdentifier("approval-allow-always-\(item.approvalId)")
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.vertical, 2)
        } else {
            HStack(spacing: 8) {
                Text(item.title)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 8)
                if let statusText = item.resolvedStatusText {
                    Text(statusText)
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .fixedSize()
                }
            }
            .padding(.leading, 4)
            .padding(.vertical, 1)
        }
    }
}

/// Borderless assistant reply with trace group, approvals, native Core Text rich Markdown,
/// 22-type Mermaid diagrams, syntax-highlighted code blocks, and clickable workspace links.
public struct AssistantTurnRowView: View {
    let model: AssistantTurnModel
    let engineName: String
    let isReadOnlyVerify: Bool
    var baseDir: String?
    let dark: Bool
    let increasedContrast: Bool
    let onToggleTraceGroup: (UUID) -> Void
    let onToggleTraceStep: (UUID, String) -> Void
    let onToggleSubagent: (UUID) -> Void
    let onDecideApproval: (UInt64, ApprovalDecisionInput) -> Void
    let userInputDraft: (UserInputRequestInfo) -> UserInputFormDraft
    let onUpdateUserInputDraft: (UInt64, UserInputRequestInfo, String, (inout UserInputFieldDraft) -> Void) -> Void
    let onSubmitUserInput: (UInt64) -> Void
    let onSkipUserInput: (UInt64) -> Void
    let onOpenLink: (String) -> Void
    let onCopied: () -> Void

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(model.blocks) { block in
                switch block {
                case let .traceGroup(group):
                    TraceGroupView(
                        group: group, dark: dark, increasedContrast: increasedContrast,
                        onToggleGroup: { onToggleTraceGroup(group.id) },
                        onToggleStep: { onToggleTraceStep(group.id, $0) }, onOpenLink: onOpenLink
                    )
                case let .subagent(card):
                    SubagentCardView(
                        card: card, dark: dark, increasedContrast: increasedContrast,
                        onToggle: { onToggleSubagent(card.id) }, onOpenLink: onOpenLink
                    )
                case let .approval(approval):
                    InlineApprovalRowView(
                        item: approval, dark: dark, increasedContrast: increasedContrast,
                        onDecide: { onDecideApproval(approval.approvalId, $0) }
                    )
                case let .userInput(row):
                    UserInputCardView(
                        item: row,
                        draft: userInputDraft(row.request),
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onUpdateDraft: { fieldId, mutate in
                            onUpdateUserInputDraft(row.requestId, row.request, fieldId, mutate)
                        },
                        onSubmit: { onSubmitUserInput(row.requestId) },
                        onSkip: { onSkipUserInput(row.requestId) }
                    )
                    .id(PendingUserInputScrollTarget.scrollAnchorId(for: row.requestId))
                case let .text(segment):
                    if !segment.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        AssistantRichContentSlot(
                            markdown: segment.text, dark: dark, increasedContrast: increasedContrast,
                            baseDir: baseDir, isStreaming: model.isStreamingText(segment),
                            onOpenLink: onOpenLink, onCopiedCode: onCopied
                        )
                    }
                }
            }

            let reply = model.text
            let meta = model.footerMeta(engineName: engineName, isReadOnlyVerify: isReadOnlyVerify)
            if !meta.isEmpty || !reply.isEmpty {
                HStack(spacing: 6) {
                    if !meta.isEmpty {
                        Text(meta)
                            .font(.system(size: 11))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    Spacer(minLength: 6)
                    if !reply.isEmpty {
                        CodeCardCopyButton(
                            tooltip: L10n.string("chat.copy_reply"),
                            accessibilityIdentifier: "chat-reply-copy-button",
                            dark: dark,
                            increasedContrast: increasedContrast
                        ) {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(reply, forType: .string)
                            onCopied()
                        }
                    }
                }
                .padding(.top, 2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Shared native Core Text / Core Graphics rich Markdown & 22-type Mermaid content slot.
public struct AssistantRichContentSlot: View {
    let markdown: String
    let dark: Bool
    let increasedContrast: Bool
    var baseDir: String?
    var isStreaming: Bool
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void

    public init(
        markdown: String,
        dark: Bool,
        increasedContrast: Bool,
        baseDir: String? = nil,
        isStreaming: Bool = false,
        onOpenLink: @escaping (String) -> Void,
        onCopiedCode: @escaping () -> Void
    ) {
        self.markdown = markdown
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.baseDir = baseDir
        self.isStreaming = isStreaming
        self.onOpenLink = onOpenLink
        self.onCopiedCode = onCopiedCode
    }

    public var body: some View {
        MarkdownSurfaceView(
            source: markdown,
            mmd: false,
            dark: dark,
            increasedContrast: increasedContrast,
            compact: true,
            baseDir: baseDir,
            isStreaming: isStreaming,
            onOpenLink: onOpenLink,
            onCopiedCode: onCopiedCode
        )
    }
}

private final class HighlightedCodeCache: @unchecked Sendable {
    static let shared = HighlightedCodeCache()
    private static let capacity = 128
    private static let maxCachedUTF8Bytes = 128 * 1024

    struct Key: Hashable {
        let codeHash: UInt64
        let codeUTF8Count: Int
        let tokenCount: Int
        let tokenDigest: UInt64
        let dark: Bool
        let increasedContrast: Bool
    }

    private struct Entry {
        let code: String
        let tokens: [SyntaxTokenInfo]
        let attributed: AttributedString
    }

    private let lock = NSLock()
    private var entries: [Key: Entry] = [:]
    private var lruOrder: [Key] = []

    func lookup(_ key: Key, code: String, tokens: [SyntaxTokenInfo]) -> AttributedString? {
        lock.lock()
        defer { lock.unlock() }
        guard let hit = entries[key], hit.code == code, hit.tokens == tokens else { return nil }
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        return hit.attributed
    }

    func store(_ key: Key, code: String, tokens: [SyntaxTokenInfo], attributed: AttributedString) {
        guard code.utf8.count <= Self.maxCachedUTF8Bytes else { return }
        lock.lock()
        defer { lock.unlock() }
        entries[key] = Entry(code: code, tokens: tokens, attributed: attributed)
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        while lruOrder.count > Self.capacity {
            let evicted = lruOrder.removeFirst()
            entries.removeValue(forKey: evicted)
        }
    }

    nonisolated static func tokenDigest(_ tokens: [SyntaxTokenInfo]) -> UInt64 {
        var hash: UInt64 = 0xcbf29ce484222325
        for token in tokens {
            hash ^= token.start
            hash = hash &* 0x100000001b3
            hash ^= token.end
            hash = hash &* 0x100000001b3
        }
        return hash
    }
}

public enum SyntaxHighlighterBridge {
    public nonisolated static func cachedAttributedCode(
        _ source: String,
        tokens: [SyntaxTokenInfo],
        dark: Bool,
        increasedContrast: Bool = false
    ) -> AttributedString {
        guard !source.isEmpty else { return AttributedString() }
        let key = HighlightedCodeCache.Key(
            codeHash: MarkdownCacheKey.fnv1a64(source),
            codeUTF8Count: source.utf8.count,
            tokenCount: tokens.count,
            tokenDigest: HighlightedCodeCache.tokenDigest(tokens),
            dark: dark,
            increasedContrast: increasedContrast
        )
        if let hit = HighlightedCodeCache.shared.lookup(key, code: source, tokens: tokens) {
            return hit
        }
        let built = attributedCode(source, tokens: tokens, dark: dark, increasedContrast: increasedContrast)
        HighlightedCodeCache.shared.store(key, code: source, tokens: tokens, attributed: built)
        return built
    }

    public nonisolated static func attributedCode(
        _ source: String,
        language: String?,
        dark: Bool,
        increasedContrast: Bool = false
    ) -> AttributedString {
        let tokens = highlightSyntax(language: language ?? "", source: source)
        return attributedCode(source, tokens: tokens, dark: dark, increasedContrast: increasedContrast)
    }

    public nonisolated static func attributedCode(
        _ source: String,
        tokens: [SyntaxTokenInfo],
        dark: Bool,
        increasedContrast: Bool = false
    ) -> AttributedString {
        var result = AttributedString(source)
        guard !tokens.isEmpty, !source.isEmpty else { return result }
        let scalars = source.unicodeScalars
        var scalarIndices: [String.UnicodeScalarView.Index] = []
        scalarIndices.reserveCapacity(scalars.count + 1)
        var cursor = scalars.startIndex
        while cursor < scalars.endIndex {
            scalarIndices.append(cursor)
            cursor = scalars.index(after: cursor)
        }
        scalarIndices.append(scalars.endIndex)
        let scalarCount = scalarIndices.count - 1
        let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)

        for token in tokens {
            let startOffset = Int(token.start)
            let endOffset = Int(token.end)
            guard startOffset >= 0, endOffset <= scalarCount, startOffset < endOffset else { continue }
            let sIdx = scalarIndices[startOffset]
            let eIdx = scalarIndices[endOffset]
            guard let attrStart = AttributedString.Index(sIdx, within: result),
                  let attrEnd = AttributedString.Index(eIdx, within: result) else {
                continue
            }
            result[attrStart..<attrEnd].foregroundColor = palette.swiftUIColor(for: token.kind)
        }
        return result
    }
}

private final class LinkifiedTextCache: @unchecked Sendable {
    static let shared = LinkifiedTextCache()
    private static let capacity = 128
    private static let maxCachedUTF8Bytes = 32 * 1024

    struct Key: Hashable {
        let textHash: UInt64
        let utf8Count: Int
        let dark: Bool
        let increasedContrast: Bool
        let reduceTransparency: Bool
    }

    private struct Entry {
        let text: String
        let attributed: AttributedString
    }

    private let lock = NSLock()
    private var entries: [Key: Entry] = [:]
    private var lruOrder: [Key] = []

    func lookup(_ key: Key, text: String) -> AttributedString? {
        lock.lock()
        defer { lock.unlock() }
        guard let hit = entries[key], hit.text == text else { return nil }
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        return hit.attributed
    }

    func store(_ key: Key, text: String, attributed: AttributedString) {
        guard text.utf8.count <= Self.maxCachedUTF8Bytes else { return }
        lock.lock()
        defer { lock.unlock() }
        entries[key] = Entry(text: text, attributed: attributed)
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        while lruOrder.count > Self.capacity {
            let evicted = lruOrder.removeFirst()
            entries.removeValue(forKey: evicted)
        }
    }
}

/// Renders prose with clean accent-underlined clickable file path links (zero heavy blue boxes)
/// and inline code spans, routing clicks to the right-pane inspector via `anulus-link://`.
public struct LinkifiedTextView: View {
    private nonisolated static let linkRegex: NSRegularExpression = {
        let pattern = #"\[([^\]]+)\]\(([^)\s]+)\)|`([^`\n]+)`|((?:~\/|\.{1,2}\/|\/)?(?:[A-Za-z0-9_.-]+\/)+[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}(?::\d+(?::\d+)?|#L\d+)?|\b[A-Za-z0-9_.-]+\.(?:rs|swift|md|toml|yaml|yml|json|py|ts|tsx|js|sh|zsh|html|css|nix)(?::\d+(?::\d+)?|#L\d+)?)"#
        return try! NSRegularExpression(pattern: pattern)
    }()

    let text: String
    let font: Font
    var foreground: Color = .primary
    let dark: Bool
    var increasedContrast: Bool = false
    var reduceTransparency: Bool = false
    let onOpenLink: (String) -> Void

    public var body: some View {
        Text(Self.buildAttributed(
            text: text,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        ))
            .font(font)
            .foregroundStyle(foreground)
            .lineSpacing(3.5)
            .textSelection(.enabled)
            .environment(\.openURL, OpenURLAction { url in
                if url.scheme == "anulus-link",
                   let comps = URLComponents(url: url, resolvingAgainstBaseURL: false),
                   let target = comps.queryItems?.first(where: { $0.name == "target" })?.value {
                    onOpenLink(target)
                    return .handled
                }
                if url.scheme == "http" || url.scheme == "https" || url.scheme == "mailto" {
                    NSWorkspace.shared.open(url)
                    return .handled
                }
                return .systemAction
            })
    }

    /// Detects inline code, markdown links `[label](dest)`, and workspace file path tokens (`foo/bar.rs:12`).
    public nonisolated static func buildAttributed(
        text: String,
        dark: Bool,
        increasedContrast: Bool = false,
        reduceTransparency: Bool = false
    ) -> AttributedString {
        guard !text.isEmpty else { return AttributedString() }
        let cacheKey = LinkifiedTextCache.Key(
            textHash: MarkdownCacheKey.fnv1a64(text),
            utf8Count: text.utf8.count,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
        if let hit = LinkifiedTextCache.shared.lookup(cacheKey, text: text) {
            return hit
        }

        var result = AttributedString()
        let nsText = text as NSString
        let matches = linkRegex.matches(in: text, range: NSRange(location: 0, length: nsText.length))
        var cursor = 0
        for match in matches {
            let fullRange = match.range
            if fullRange.location > cursor {
                let plain = nsText.substring(with: NSRange(location: cursor, length: fullRange.location - cursor))
                result.append(AttributedString(plain))
            }
            if match.range(at: 1).location != NSNotFound && match.range(at: 2).location != NSNotFound {
                let label = nsText.substring(with: match.range(at: 1))
                let dest = nsText.substring(with: match.range(at: 2))
                result.append(styledLink(label: label, destination: dest, monospaced: false))
            } else if match.range(at: 3).location != NSNotFound {
                let code = nsText.substring(with: match.range(at: 3))
                var span = AttributedString(code)
                span.font = .system(size: 12, design: .monospaced)
                span.backgroundColor = ChromePalette.inlineCodeFill(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
                result.append(span)
            } else if match.range(at: 4).location != NSNotFound {
                let token = nsText.substring(with: match.range(at: 4))
                result.append(styledLink(label: token, destination: token, monospaced: true))
            }
            cursor = fullRange.location + fullRange.length
        }
        if cursor < nsText.length {
            result.append(AttributedString(nsText.substring(from: cursor)))
        }
        LinkifiedTextCache.shared.store(cacheKey, text: text, attributed: result)
        return result
    }

    private nonisolated static func styledLink(label: String, destination: String, monospaced: Bool) -> AttributedString {
        var span = AttributedString(label)
        if monospaced {
            span.font = .system(size: 12, design: .monospaced)
        }
        span.foregroundColor = Color.accentColor
        span.underlineStyle = .single
        var components = URLComponents()
        components.scheme = "anulus-link"
        components.host = "open"
        components.queryItems = [URLQueryItem(name: "target", value: destination)]
        if let url = components.url {
            span.link = url
        }
        return span
    }
}
