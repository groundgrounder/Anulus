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
    let model: AssistantTurnModel
    let dark: Bool
    let increasedContrast: Bool
    let onToggleGroup: () -> Void
    let onToggleStep: (String) -> Void
    let onOpenLink: (String) -> Void

    @State private var headerHovered = false

    public var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Button(action: onToggleGroup) {
                HStack(spacing: 5) {
                    Image(systemName: model.traceExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)
                    Text(model.traceSummaryText)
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

            if model.traceExpanded {
                HStack(alignment: .top, spacing: 10) {
                    Rectangle()
                        .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                        .frame(width: 1.5)
                        .padding(.leading, 6)

                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(model.steps) { step in
                            TraceStepRowView(
                                step: step,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onToggle: { onToggleStep(step.id) },
                                onOpenLink: onOpenLink
                            )
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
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
                        if let status = tool.status, !status.isEmpty {
                            Text(localizedToolStatus(status))
                                .font(.system(size: 11))
                                .foregroundStyle(status == "failed" ? AnyShapeStyle(ChromePalette.danger(dark: dark)) : AnyShapeStyle(.tertiary))
                                .lineLimit(1)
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

    private func localizedToolStatus(_ raw: String) -> String {
        switch raw.lowercased() {
        case "completed": return L10n.string("status.completed")
        case "in_progress", "running": return L10n.string("status.running")
        case "failed": return L10n.string("chat.turn.failed")
        default: return raw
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

                        Spacer(minLength: 8)

                        if item.offersAllowAlways {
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

/// Borderless assistant reply with trace group, approvals, basic structured markdown/code blocks,
/// clickable workspace path links, and a clean renderer slot reserved for rich Core Text / Mermaid.
public struct AssistantTurnRowView: View {
    let model: AssistantTurnModel
    let engineName: String
    let isReadOnlyVerify: Bool
    let dark: Bool
    let increasedContrast: Bool
    let onToggleTraceGroup: () -> Void
    let onToggleTraceStep: (String) -> Void
    let onDecideApproval: (UInt64, ApprovalDecisionInput) -> Void
    let onOpenLink: (String) -> Void
    let onCopied: () -> Void

    @State private var copied = false

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !model.steps.isEmpty {
                TraceGroupView(
                    model: model,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onToggleGroup: onToggleTraceGroup,
                    onToggleStep: onToggleTraceStep,
                    onOpenLink: onOpenLink
                )
            }

            ForEach(model.approvals) { approval in
                InlineApprovalRowView(
                    item: approval,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onDecide: { decision in
                        onDecideApproval(approval.approvalId, decision)
                    }
                )
            }

            if !model.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                AssistantRichContentSlot(
                    markdown: model.text,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onOpenLink: onOpenLink,
                    onCopiedCode: onCopied
                )
            }

            let meta = model.footerMeta(engineName: engineName, isReadOnlyVerify: isReadOnlyVerify)
            if !meta.isEmpty || !model.text.isEmpty {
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
                    if !model.text.isEmpty {
                        Button {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(model.text, forType: .string)
                            copied = true
                            onCopied()
                            Task {
                                try? await Task.sleep(for: .milliseconds(1200))
                                copied = false
                            }
                        } label: {
                            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                                .font(.system(size: 11, weight: .medium))
                                .foregroundStyle(.secondary)
                                .frame(width: 24, height: 24)
                                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                        }
                        .buttonStyle(.plain)
                        .help(L10n.string("chat.copy_reply"))
                        .accessibilityLabel(L10n.string("chat.copy_reply"))
                    }
                }
                .padding(.top, 2)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Clean renderer slot for assistant replies (supports headings, paragraphs, inline code,
/// syntax-highlighted fenced code blocks, and clickable workspace file links; ready for full
/// Core Text / Core Graphics rich Markdown & 22-type Mermaid upgrade in the next phase).
public struct AssistantRichContentSlot: View {
    let markdown: String
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void

    public var body: some View {
        let blocks = LightweightMarkdownParser.parse(markdown)
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in
                switch block {
                case let .heading(level, text):
                    LinkifiedTextView(
                        text: text,
                        font: .system(size: level == 1 ? 16 : 14.5, weight: .semibold),
                        dark: dark,
                        onOpenLink: onOpenLink
                    )
                    .padding(.top, 3)

                case let .paragraph(text):
                    LinkifiedTextView(
                        text: text,
                        font: .system(size: 13.5),
                        dark: dark,
                        onOpenLink: onOpenLink
                    )

                case let .code(language, code):
                    CodeBlockSurfaceView(
                        language: language,
                        code: code,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onCopied: onCopiedCode
                    )
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

public enum LightweightMarkdownBlock: Equatable, Sendable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case code(language: String?, code: String)
}

public enum LightweightMarkdownParser {
    public nonisolated static func parse(_ source: String) -> [LightweightMarkdownBlock] {
        let lines = source.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var blocks: [LightweightMarkdownBlock] = []
        var paragraphBuffer: [String] = []
        var inCode = false
        var codeLang: String?
        var codeLines: [String] = []

        func flushParagraph() {
            let joined = paragraphBuffer.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
            if !joined.isEmpty {
                blocks.append(.paragraph(joined))
            }
            paragraphBuffer.removeAll()
        }

        for line in lines {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                if inCode {
                    blocks.append(.code(language: codeLang, code: codeLines.joined(separator: "\n")))
                    inCode = false
                    codeLang = nil
                    codeLines.removeAll()
                } else {
                    flushParagraph()
                    inCode = true
                    let lang = String(trimmed.dropFirst(3)).trimmingCharacters(in: .whitespaces)
                    codeLang = lang.isEmpty ? nil : lang
                    codeLines.removeAll()
                }
                continue
            }
            if inCode {
                codeLines.append(line)
                continue
            }
            if trimmed.isEmpty {
                flushParagraph()
                continue
            }
            if trimmed.hasPrefix("#") {
                let hashes = trimmed.prefix { $0 == "#" }
                if hashes.count >= 1 && hashes.count <= 6,
                   trimmed.dropFirst(hashes.count).first == " " {
                    flushParagraph()
                    let title = String(trimmed.dropFirst(hashes.count + 1)).trimmingCharacters(in: .whitespaces)
                    blocks.append(.heading(level: hashes.count, text: title))
                    continue
                }
            }
            paragraphBuffer.append(line)
        }
        if inCode {
            blocks.append(.code(language: codeLang, code: codeLines.joined(separator: "\n")))
        } else {
            flushParagraph()
        }
        return blocks
    }
}

private struct CodeBlockSurfaceView: View {
    let language: String?
    let code: String
    let dark: Bool
    let increasedContrast: Bool
    let onCopied: () -> Void
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text((language?.isEmpty == false) ? language! : L10n.string("code.plain_text"))
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundStyle(.tertiary)
                Spacer()
                Button {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(code, forType: .string)
                    copied = true
                    onCopied()
                    Task {
                        try? await Task.sleep(for: .milliseconds(1200))
                        copied = false
                    }
                } label: {
                    Image(systemName: copied ? "checkmark" : "doc.on.doc")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 24, height: 24)
                        .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                }
                .buttonStyle(.plain)
                .help(L10n.string("chat.copy_code"))
                .accessibilityLabel(L10n.string("chat.copy_code"))
            }
            .padding(.leading, 12)
            .padding(.trailing, 6)
            .frame(height: 29)
            .overlay(alignment: .bottom) {
                Rectangle()
                    .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                    .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
            }

            ScrollView(.horizontal, showsIndicators: false) {
                Text(SyntaxHighlighterBridge.attributedCode(code, language: language, dark: dark))
                    .font(.system(size: 12, design: .monospaced))
                    .textSelection(.enabled)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.codeBorder(dark: dark, increasedContrast: increasedContrast),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
    }
}

public enum SyntaxHighlighterBridge {
    public static func attributedCode(_ source: String, language: String?, dark: Bool) -> AttributedString {
        var result = AttributedString(source)
        let tokens = highlightSyntax(language: language ?? "", source: source)
        let scalars = source.unicodeScalars
        for token in tokens {
            let startOffset = Int(token.start)
            let endOffset = Int(token.end)
            guard startOffset >= 0, endOffset <= scalars.count, startOffset < endOffset else { continue }
            guard let sIdx = scalars.index(scalars.startIndex, offsetBy: startOffset, limitedBy: scalars.endIndex),
                  let eIdx = scalars.index(scalars.startIndex, offsetBy: endOffset, limitedBy: scalars.endIndex),
                  let attrStart = AttributedString.Index(sIdx, within: result),
                  let attrEnd = AttributedString.Index(eIdx, within: result) else {
                continue
            }
            result[attrStart..<attrEnd].foregroundColor = color(for: token.kind, dark: dark)
        }
        return result
    }

    private static func color(for kind: SyntaxTokenKind, dark: Bool) -> Color {
        switch kind {
        case .keyword:
            return dark ? Color(red: 0.824, green: 0.580, blue: 0.969) : Color(red: 0.545, green: 0.192, blue: 0.722)
        case .string:
            return dark ? Color(red: 0.518, green: 0.839, blue: 0.592) : Color(red: 0.137, green: 0.478, blue: 0.231)
        case .comment:
            return dark ? Color(red: 0.494, green: 0.533, blue: 0.600) : Color(red: 0.486, green: 0.525, blue: 0.592)
        case .number:
            return dark ? Color(red: 0.941, green: 0.694, blue: 0.439) : Color(red: 0.690, green: 0.353, blue: 0.063)
        case .heading:
            return dark ? Color(red: 0.490, green: 0.706, blue: 1.000) : Color(red: 0.114, green: 0.341, blue: 0.722)
        }
    }
}

/// Renders prose with clean accent-underlined clickable file path links (zero heavy blue boxes)
/// and inline code spans, routing clicks to the right-pane inspector via `anulus-link://`.
public struct LinkifiedTextView: View {
    let text: String
    let font: Font
    var foreground: Color = .primary
    let dark: Bool
    let onOpenLink: (String) -> Void

    public var body: some View {
        Text(Self.buildAttributed(text: text, dark: dark))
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
    public nonisolated static func buildAttributed(text: String, dark: Bool) -> AttributedString {
        var result = AttributedString()
        let pattern = #"\[([^\]]+)\]\(([^)\s]+)\)|`([^`\n]+)`|((?:~\/|\.{1,2}\/|\/)?(?:[A-Za-z0-9_.-]+\/)+[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}(?::\d+(?::\d+)?|#L\d+)?|\b[A-Za-z0-9_.-]+\.(?:rs|swift|md|toml|yaml|yml|json|py|ts|tsx|js|sh|zsh|html|css|nix)(?::\d+(?::\d+)?|#L\d+)?)"#
        guard let regex = try? NSRegularExpression(pattern: pattern) else {
            return AttributedString(text)
        }
        let nsText = text as NSString
        let matches = regex.matches(in: text, range: NSRange(location: 0, length: nsText.length))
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
                span.backgroundColor = dark ? Color.white.opacity(0.06) : Color.black.opacity(0.045)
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
