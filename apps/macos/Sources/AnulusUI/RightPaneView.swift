import AnulusCore
import SwiftUI

/// Right pane: single-file workspace browser, pure-icon `pencil`↔`book` mode toggle + external open
/// inside one Liquid Glass capsule, and clean preview/source slots with target-line navigation.
public struct RightPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Bindable var inspector: FileInspectorStore
    let onExternalOpen: () -> Void
    let onCollapseInspector: () -> Void

    public init(
        inspector: FileInspectorStore,
        onExternalOpen: @escaping () -> Void,
        onCollapseInspector: @escaping () -> Void = {}
    ) {
        self.inspector = inspector
        self.onExternalOpen = onExternalOpen
        self.onCollapseInspector = onCollapseInspector
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }

    public var body: some View {
        VStack(spacing: 0) {
            topBar

            Group {
                switch inspector.mode {
                case .files:
                    fileListView
                case .preview:
                    filePreviewSlotView
                case .source:
                    fileSourceSlotView
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxHeight: .infinity)
    }

    private var topBar: some View {
        HStack(spacing: 8) {
            HStack(spacing: 5) {
                if inspector.showsBackButton {
                    InspectorBackButton(dark: dark, increasedContrast: increasedContrast) {
                        inspector.navigateBack()
                    }
                }
                Text(inspector.headerTitle)
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .frame(minWidth: 0, alignment: .leading)

            Spacer(minLength: 4)

            HStack(spacing: 6) {
                if inspector.mode != .files, inspector.document != nil {
                    GlassCapsuleContainer {
                        let isSource = inspector.mode == .source
                        GlassCapsuleIconButton(
                            systemImage: isSource ? "book" : "pencil",
                            label: isSource ? L10n.string("inspector.read_preview") : L10n.string("inspector.edit_source"),
                            accessibilityID: "inspector-mode-toggle"
                        ) {
                            inspector.togglePreviewAndSource()
                        }
                        GlassCapsuleIconButton(
                            systemImage: "arrow.up.forward.square",
                            label: L10n.string("inspector.external_open"),
                            accessibilityID: "inspector-external-open"
                        ) {
                            onExternalOpen()
                        }
                    }
                }

                GlassCircleButton(
                    systemImage: "sidebar.right",
                    label: L10n.string("inspector.collapse"),
                    iconSize: 13.5,
                    accessibilityID: "inspector-collapse-button"
                ) {
                    onCollapseInspector()
                }
            }
        }
        .padding(.horizontal, 12)
        .frame(height: ChromeMetrics.topBarHeight)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }

    // MARK: - View 1: Workspace Directory Browser

    private var fileListView: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 1) {
                if !inspector.relativeDirectoryPath.isEmpty {
                    Text(inspector.relativeDirectoryPath)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .padding(.horizontal, 8)
                        .padding(.bottom, 8)
                }

                if inspector.rootURL == nil {
                    Text(L10n.string("inspector.select_workspace"))
                        .font(.system(size: 12.5))
                        .foregroundStyle(.tertiary)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.top, 48)
                } else if inspector.entries.isEmpty {
                    Text(L10n.string("inspector.folder_empty"))
                        .font(.system(size: 12.5))
                        .foregroundStyle(.tertiary)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.top, 48)
                } else {
                    ForEach(inspector.entries) { entry in
                        FileBrowserRowView(
                            entry: entry,
                            selected: inspector.document?.url.path == entry.url.path,
                            dark: dark,
                            increasedContrast: increasedContrast
                        ) {
                            inspector.openEntry(entry)
                        }
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 10)
        }
    }

    // MARK: - View 2: Reading Preview Slot (Reserved for Core Text / Mermaid in Next Phase)

    private var filePreviewSlotView: some View {
        Group {
            if let error = inspector.errorMessage {
                inspectorErrorPlaceholder(error)
            } else if let doc = inspector.document {
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 12) {
                        let parsed = parseFrontmatterAndBody(doc.text)
                        if !parsed.frontmatter.isEmpty {
                            VStack(alignment: .leading, spacing: 4) {
                                ForEach(Array(parsed.frontmatter.enumerated()), id: \.offset) { _, pair in
                                    HStack(alignment: .firstTextBaseline, spacing: 12) {
                                        Text(pair.key)
                                            .font(.system(size: 11.5, weight: .medium))
                                            .foregroundStyle(.tertiary)
                                            .frame(width: 54, alignment: .leading)
                                        Text(pair.value)
                                            .font(.system(size: 11, design: .monospaced))
                                            .foregroundStyle(.primary)
                                            .textSelection(.enabled)
                                    }
                                }
                            }
                            .padding(.horizontal, 11)
                            .padding(.vertical, 9)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 10, style: .continuous)
                                    .strokeBorder(
                                        ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast),
                                        lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                                    )
                            )
                        }

                        if doc.isMarkdown {
                            AssistantRichContentSlot(
                                markdown: parsed.body,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onOpenLink: { _ in },
                                onCopiedCode: {}
                            )
                        } else {
                            Text(SyntaxHighlighterBridge.attributedCode(doc.text, language: doc.language, dark: dark))
                                .font(.system(size: 12, design: .monospaced))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    .padding(.horizontal, 18)
                    .padding(.top, 16)
                    .padding(.bottom, 28)
                }
                .background(ChromePalette.canvasBackground(dark: dark))
            }
        }
    }

    // MARK: - View 3: Source View Slot (Line-Numbered + Syntax Tokens + Target Line Highlight)

    private var fileSourceSlotView: some View {
        Group {
            if let error = inspector.errorMessage {
                inspectorErrorPlaceholder(error)
            } else if let doc = inspector.document {
                VStack(spacing: 0) {
                    HStack {
                        Text(L10n.format("inspector.source_meta", Int64(doc.lines.count)))
                            .font(.system(size: 11))
                            .monospacedDigit()
                            .foregroundStyle(.tertiary)
                        Spacer()
                        if let line = doc.highlightedLine {
                            Text(L10n.format("inspector.line_indicator", Int64(line)))
                                .font(.system(size: 11, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(Color.accentColor)
                        }
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .overlay(alignment: .bottom) {
                        Rectangle()
                            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                            .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                    }

                    ScrollViewReader { proxy in
                        ScrollView([.vertical, .horizontal]) {
                            LazyVStack(alignment: .leading, spacing: 0) {
                                ForEach(Array(doc.lines.enumerated()), id: \.offset) { idx, lineText in
                                    let lineNumber = idx + 1
                                    let highlighted = doc.highlightedLine == lineNumber
                                    HStack(alignment: .firstTextBaseline, spacing: 0) {
                                        Text("\(lineNumber)")
                                            .font(.system(size: 11, design: .monospaced))
                                            .monospacedDigit()
                                            .foregroundStyle(highlighted ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.tertiary))
                                            .frame(width: 38, alignment: .trailing)
                                            .padding(.trailing, 10)

                                        Text(SyntaxHighlighterBridge.attributedCode(lineText, language: doc.language, dark: dark))
                                            .font(.system(size: 11.5, design: .monospaced))
                                            .lineLimit(1)
                                            .fixedSize(horizontal: true, vertical: false)
                                            .textSelection(.enabled)
                                    }
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.trailing, 16)
                                    .padding(.vertical, 2)
                                    .background(highlighted ? Color.accentColor.opacity(dark ? 0.18 : 0.11) : .clear)
                                    .id("source-line-\(lineNumber)")
                                }
                            }
                            .frame(minWidth: 320, alignment: .leading)
                            .padding(.vertical, 8)
                        }
                        .defaultScrollAnchor(.topLeading)
                        .task(id: inspector.scrollRequestCounter) {
                            if let line = doc.highlightedLine, doc.lines.count > 30 {
                                await Task.yield()
                                proxy.scrollTo("source-line-\(line)", anchor: .center)
                            }
                        }
                    }
                }
                .background(ChromePalette.canvasBackground(dark: dark))
            }
        }
    }

    private func inspectorErrorPlaceholder(_ message: String) -> some View {
        VStack(spacing: 8) {
            Image(systemName: "doc.questionmark")
                .font(.system(size: 24, weight: .light))
                .foregroundStyle(.tertiary)
            Text(message)
                .font(.system(size: 12.5))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 20)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(ChromePalette.canvasBackground(dark: dark))
    }

    private func parseFrontmatterAndBody(_ text: String) -> (frontmatter: [(key: String, value: String)], body: String) {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        guard lines.first?.trimmingCharacters(in: .whitespaces) == "---" else {
            return ([], text)
        }
        var pairs: [(key: String, value: String)] = []
        for idx in 1..<lines.count {
            let trimmed = lines[idx].trimmingCharacters(in: .whitespaces)
            if trimmed == "---" {
                let remaining = lines.dropFirst(idx + 1).joined(separator: "\n")
                return (pairs, remaining)
            }
            if let colon = lines[idx].firstIndex(of: ":") {
                let k = String(lines[idx][..<colon]).trimmingCharacters(in: .whitespaces)
                let v = String(lines[idx][lines[idx].index(after: colon)...]).trimmingCharacters(in: .whitespaces)
                if !k.isEmpty {
                    pairs.append((k, v))
                }
            }
        }
        return ([], text)
    }
}

private struct InspectorBackButton: View {
    let dark: Bool
    let increasedContrast: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: "chevron.left")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(hovered ? .primary : .secondary)
                .frame(width: 26, height: 26)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help(L10n.string("inspector.back_folder"))
        .accessibilityLabel(L10n.string("inspector.back_folder"))
    }
}

private struct FileBrowserRowView: View {
    let entry: FileDirectoryEntry
    let selected: Bool
    let dark: Bool
    let increasedContrast: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: entry.isDirectory ? "folder" : "doc.text")
                    .font(.system(size: 12.5, weight: .regular))
                    .foregroundStyle(Color.accentColor.opacity(0.85))
                    .frame(width: 14)

                Text(entry.name)
                    .font(.system(size: 12.5, weight: selected ? .medium : .regular))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 4)

                if !entry.isDirectory {
                    Text(SidebarProjection.formatFileSize(entry.sizeBytes))
                        .font(.system(size: 11))
                        .monospacedDigit()
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 8)
            .frame(height: 28)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(selected
                        ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast)
                        : (hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear))
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}
