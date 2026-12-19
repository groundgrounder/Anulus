import AnulusCore
import AppKit
import SwiftUI

/// Right pane: single-file workspace browser, pure-icon `pencil`↔`book` mode toggle + external open
/// inside one Liquid Glass capsule, mirrored `sidebar.right` collapse button, native Core Text/Mermaid
/// preview, and lightweight AppKit source editor with external modification conflict detection.
public struct RightPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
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

    private var topBar: some View {
        HStack(spacing: 8) {
            HStack(spacing: 5) {
                if inspector.showsBackButton {
                    InspectorBackButton(dark: dark, increasedContrast: increasedContrast) {
                        inspector.requestNavigateBack()
                    }
                }
                if inspector.isDirty {
                    Circle()
                        .fill(Color.accentColor)
                        .frame(width: 6.5, height: 6.5)
                        .accessibilityLabel(L10n.string("inspector.unsaved_badge"))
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
                            Task { await inspector.togglePreviewAndSource() }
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
                            Task { await inspector.requestOpenEntry(entry) }
                        }
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 10)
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
                                increasedContrast: increasedContrast,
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
                    .padding(.top, 16)
                    .padding(.bottom, 28)
                }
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

                    if let saveError = inspector.saveErrorMessage {
                        HStack(spacing: 7) {
                            Image(systemName: "exclamationmark.triangle")
                                .font(.system(size: 11.5, weight: .medium))
                                .foregroundStyle(ChromePalette.danger(dark: dark))
                            Text(saveError)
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
