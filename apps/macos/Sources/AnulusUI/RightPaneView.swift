import AnulusCore
import AppKit
import SwiftUI

/// Right pane: single-file workspace browser, native Core Text/Mermaid preview, and lightweight
/// AppKit source editor. Top-bar navigation and actions are owned by the native AppKit `NSToolbar`.
public struct RightPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var inspector: FileInspectorStore
    let onExternalOpen: () -> Void
    let onCollapseInspector: () -> Void
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void

    public init(
        inspector: FileInspectorStore,
        onExternalOpen: @escaping () -> Void,
        onCollapseInspector: @escaping () -> Void = {},
        onOpenLink: @escaping (String) -> Void = { _ in },
        onCopiedCode: @escaping () -> Void = {}
    ) {
        self.inspector = inspector
        self.onExternalOpen = onExternalOpen
        self.onCollapseInspector = onCollapseInspector
        self.onOpenLink = onOpenLink
        self.onCopiedCode = onCopiedCode
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var prefersOpaqueSurface: Bool { increasedContrast || reduceTransparency }

    public var body: some View {
        VStack(spacing: 0) {
            if let saveError = inspector.saveErrorMessage {
                inspectorInlineErrorBar(saveError)
            }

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
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: inspector.document?.url) {
            guard inspector.document != nil else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                if Task.isCancelled { break }
                _ = await inspector.checkForExternalChanges()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            Task { await inspector.checkForExternalChanges() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { _ in
            Task { await inspector.checkForExternalChanges() }
        }
        .alert(
            L10n.string("inspector.unsaved.title"),
            isPresented: Binding(
                get: { inspector.pendingUnsavedAction != nil },
                set: { presented in
                    if !presented { inspector.cancelPendingAction() }
                }
            ),
            presenting: inspector.pendingUnsavedAction
        ) { action in
            Button(L10n.string("action.save")) {
                Task { await inspector.resolvePendingAction(action, saveFirst: true) }
            }
            Button(L10n.string("action.discard"), role: .destructive) {
                Task { await inspector.resolvePendingAction(action, saveFirst: false) }
            }
            Button(L10n.string("action.cancel"), role: .cancel) {
                inspector.cancelPendingAction()
            }
        } message: { _ in
            Text(L10n.string("inspector.unsaved.message"))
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
                        .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
                        .padding(.bottom, 6)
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
                    let selectedPath = inspector.document?.url.resolvingSymlinksInPath().standardizedFileURL.path
                    ForEach(inspector.entries) { entry in
                        FileBrowserRowView(
                            entry: entry,
                            selected: selectedPath == entry.url.resolvingSymlinksInPath().standardizedFileURL.path,
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ) {
                            Task { await inspector.requestOpenEntry(entry) }
                        }
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.top, 6)
            .padding(.bottom, 12)
        }
        .scrollIndicators(.automatic)
        .scrollEdgeEffectStyle(.soft, for: .vertical)
        .background {
            if prefersOpaqueSurface {
                ChromePalette.inspectorSurface(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
                .ignoresSafeArea()
            }
        }
    }

    // MARK: - View 2: Native Core Text / Core Graphics Reading Preview

    var previewText: String { inspector.draftText }

    private var filePreviewSlotView: some View {
        Group {
            if let error = inspector.errorMessage {
                inspectorErrorPlaceholder(error)
            } else if let doc = inspector.document {
                let text = previewText
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 12) {
                        if inspector.hasExternalConflict {
                            externalConflictBanner
                        }
                        if !text.isEmpty && (doc.isMarkdown || doc.isMermaid) {
                            MarkdownSurfaceView(
                                source: text,
                                mmd: doc.isMermaid,
                                dark: dark,
                                increasedContrast: increasedContrast || reduceTransparency,
                                compact: false,
                                baseDir: doc.url.deletingLastPathComponent().path,
                                onOpenLink: onOpenLink,
                                onCopiedCode: onCopiedCode
                            )
                        } else if !text.isEmpty {
                            ScrollView(.horizontal, showsIndicators: true) {
                                SourcePreviewText(source: text, language: doc.language, dark: dark)
                            }
                        }
                    }
                    .padding(.horizontal, 18)
                    .padding(.top, 12)
                    .padding(.bottom, 28)
                }
                .scrollEdgeEffectStyle(.soft, for: .vertical)
                .background(ChromePalette.canvasBackground(dark: dark))
            }
        }
    }

    // MARK: - View 3: Lightweight AppKit Source Editor & Conflict Banner

    private var fileSourceSlotView: some View {
        Group {
            if let error = inspector.errorMessage {
                inspectorErrorPlaceholder(error)
            } else if let doc = inspector.document {
                VStack(spacing: 0) {
                    HStack(spacing: 8) {
                        Text(L10n.format("inspector.source_meta", Int64(inspector.draftLineCount)))
                            .font(.system(size: 11))
                            .monospacedDigit()
                            .foregroundStyle(.tertiary)

                        if inspector.isDirty {
                            HStack(spacing: 4) {
                                Circle()
                                    .fill(Color.accentColor)
                                    .frame(width: 5.5, height: 5.5)
                                Text(L10n.string("inspector.unsaved_badge"))
                                    .font(.system(size: 10.5, weight: .medium))
                                    .foregroundStyle(.secondary)
                            }
                            .accessibilityIdentifier("inspector-dirty-indicator")
                        }

                        if let line = doc.highlightedLine {
                            Text(L10n.format("inspector.line_indicator", Int64(line)))
                                .font(.system(size: 11, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(Color.accentColor)
                        }

                        Spacer(minLength: 4)

                        Button(L10n.string("action.save")) {
                            Task { await inspector.saveCurrentDocument() }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.mini)
                        .disabled(!inspector.canSave)
                        .accessibilityIdentifier("inspector-save-button")
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 6)
                    .overlay(alignment: .bottom) {
                        Rectangle()
                            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                            .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                    }

                    if inspector.hasExternalConflict {
                        externalConflictBanner
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .overlay(alignment: .bottom) {
                                Rectangle()
                                    .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                                    .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                            }
                    }

                    SourceEditorTextView(
                        text: $inspector.draftText,
                        language: doc.language,
                        highlightedLine: doc.highlightedLine,
                        documentLoadToken: inspector.documentLoadToken,
                        scrollRequestCounter: inspector.scrollRequestCounter,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onCompositionChanged: { token, composing in
                            if inspector.documentLoadToken == token {
                                inspector.isComposingText = composing
                                if !composing && inspector.hasExternalConflict {
                                    Task { await inspector.checkForExternalChanges() }
                                }
                            }
                        },
                        onSave: {
                            Task { await inspector.saveCurrentDocument() }
                        }
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .background(ChromePalette.canvasBackground(dark: dark))
            }
        }
    }

    private func inspectorInlineErrorBar(_ message: String) -> some View {
        HStack(spacing: 7) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(ChromePalette.danger(dark: dark))
            Text(message)
                .font(.system(size: 11.5))
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button {
                inspector.dismissSaveError()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.plain)
            .help(L10n.string("action.dismiss"))
            .accessibilityLabel(L10n.string("action.dismiss"))
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
        .accessibilityIdentifier("inspector-inline-error-banner")
    }

    private var externalConflictBanner: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 7) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
                    .padding(.top, 1)
                Text(L10n.string("inspector.conflict.message"))
                    .font(.system(size: 11.5))
                    .foregroundStyle(.primary)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            HStack(spacing: 8) {
                Button(L10n.string("inspector.conflict.reload")) {
                    Task { await inspector.reloadFromDisk() }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .accessibilityIdentifier("inspector-conflict-reload")

                Button(L10n.string("inspector.conflict.overwrite")) {
                    Task { await inspector.overwriteSave() }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .accessibilityIdentifier("inspector-conflict-overwrite")
            }
            .padding(.leading, 19)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .fill(ChromePalette.amber(dark: dark).opacity(dark ? 0.16 : 0.09))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.amber(dark: dark).opacity(dark ? 0.34 : 0.24),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
        .accessibilityIdentifier("inspector-conflict-banner")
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
}

private struct SourcePreviewText: View {
    private struct Input: Equatable, Sendable {
        let source: String
        let language: String?
        let dark: Bool
    }

    let source: String
    let language: String?
    let dark: Bool
    @State private var highlighted: (input: Input, text: AttributedString)?

    var body: some View {
        let input = Input(source: source, language: language, dark: dark)
        Group {
            if let highlighted, highlighted.input == input {
                Text(highlighted.text)
            } else {
                Text(source)
            }
        }
        .font(.system(size: 12, design: .monospaced))
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: input) {
            let text = await Task.detached(priority: .utility) {
                SyntaxHighlighterBridge.attributedCode(input.source, language: input.language, dark: input.dark)
            }.value
            guard !Task.isCancelled else { return }
            highlighted = (input, text)
        }
    }
}

private struct FileBrowserRowView: View {
    let entry: FileDirectoryEntry
    let selected: Bool
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let action: () -> Void
    @State private var hovered = false

    private var iconStyle: Color {
        switch ChromePalette.fileIconTone(
            isDirectory: entry.isDirectory,
            selected: selected,
            hovered: hovered
        ) {
        case .accent:
            return Color.accentColor
        case .primary:
            return Color.primary
        case .secondary:
            return Color.secondary
        }
    }

    var body: some View {
        let fallback = ChromeSurfaceFallback(
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: entry.isDirectory ? "folder" : "doc.text")
                    .font(.system(size: 13.5, weight: .regular))
                    .foregroundStyle(iconStyle)
                    .frame(width: 15)

                Text(entry.name)
                    .font(.system(size: 13, weight: selected ? .medium : .regular))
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
            .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
            .frame(height: ChromeMetrics.sidebarRowHeight)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(selected
                        ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                        : (hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear))
            )
            .overlay {
                if selected && fallback.prefersOpaqueSurface {
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .strokeBorder(
                            ChromePalette.selectionBorder(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ),
                            lineWidth: 1.0
                        )
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}
