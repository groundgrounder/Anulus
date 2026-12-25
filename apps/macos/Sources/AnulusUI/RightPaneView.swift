import AnulusCore
import AppKit
import SwiftUI

/// Right pane for workspace browsing, native file previews, and source editing.
/// Top-bar navigation and actions are owned by the native AppKit `NSToolbar`.
public struct RightPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var inspector: FileInspectorStore
    let canInsertPathIntoComposer: Bool
    let onExternalOpen: () -> Void
    let onExternalOpenURL: (URL) -> Void
    let onInsertPath: (URL) -> Void
    let onCopyRelativePath: (URL) -> Void
    let onRevealInFinder: (URL) -> Void
    let onCollapseInspector: () -> Void
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void

    @State private var treeScrollOffset: CGFloat = 0
    @State private var externalPollWasPaused = false

    private struct ExternalPollKey: Equatable {
        let url: URL?
        let active: Bool
    }

    public init(
        inspector: FileInspectorStore,
        canInsertPathIntoComposer: Bool = true,
        onExternalOpen: @escaping () -> Void,
        onExternalOpenURL: ((URL) -> Void)? = nil,
        onInsertPath: @escaping (URL) -> Void = { _ in },
        onCopyRelativePath: ((URL) -> Void)? = nil,
        onRevealInFinder: @escaping (URL) -> Void = { url in
            NSWorkspace.shared.activateFileViewerSelecting([url])
        },
        onCollapseInspector: @escaping () -> Void = {},
        onOpenLink: @escaping (String) -> Void = { _ in },
        onCopiedCode: @escaping () -> Void = {}
    ) {
        self.inspector = inspector
        self.canInsertPathIntoComposer = canInsertPathIntoComposer
        self.onExternalOpen = onExternalOpen
        self.onExternalOpenURL = onExternalOpenURL ?? { url in
            _ = inspector.openEntryExternally(at: url, externalEditor: nil)
        }
        self.onInsertPath = onInsertPath
        self.onCopyRelativePath = onCopyRelativePath ?? { url in
            let relative = inspector.relativePath(for: url)
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(relative, forType: .string)
        }
        self.onRevealInFinder = onRevealInFinder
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
                if inspector.mode == .files {
                    fileListView
                } else if let error = inspector.errorMessage {
                    inspectorErrorPlaceholder(error)
                } else if let doc = inspector.document {
                    switch doc.content {
                    case .text:
                        if inspector.mode == .source {
                            fileSourceView(doc)
                        } else {
                            textPreviewView(doc)
                        }
                    case let .image(metadata):
                        if let image = inspector.previewImage {
                            imagePreview(image, metadata: metadata, name: doc.displayName)
                        }
                    case let .nonText(info):
                        nonTextCard(doc, info: info)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: ExternalPollKey(
            url: inspector.document?.url,
            active: inspector.shouldPollExternalChanges
        )) {
            guard inspector.shouldPollExternalChanges else {
                externalPollWasPaused = true
                return
            }
            if externalPollWasPaused {
                externalPollWasPaused = false
                _ = await inspector.checkForExternalChanges()
            }
            while !Task.isCancelled && inspector.shouldPollExternalChanges {
                try? await Task.sleep(for: .seconds(1))
                if Task.isCancelled || !inspector.shouldPollExternalChanges { break }
                _ = await inspector.checkForExternalChanges()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            guard inspector.shouldPollExternalChanges else { return }
            Task { await inspector.checkForExternalChanges() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { _ in
            guard inspector.shouldPollExternalChanges else { return }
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

    private func imagePreview(_ image: NSImage, metadata: FileImageMetadata, name: String) -> some View {
        let canvas = RoundedRectangle(cornerRadius: 10)
        return VStack(spacing: 10) {
            Image(nsImage: image)
                .resizable()
                .scaledToFit()
                .padding(10)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.primary.opacity(dark ? 0.08 : 0.04), in: canvas)
                .overlay {
                    canvas.strokeBorder(Color.primary.opacity(increasedContrast ? 0.65 : 0.2))
                }
                .accessibilityLabel(name)
                .accessibilityIdentifier("inspector-image-preview")

            Text(L10n.format(
                "inspector.image_summary",
                metadata.formatLabel,
                Int64(metadata.pixelWidth),
                Int64(metadata.pixelHeight),
                FileInspectorStore.formatByteSize(metadata.byteSize)
            ))
            .font(.system(size: 11))
            .monospacedDigit()
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)
        }
        .padding(16)
        .background(ChromePalette.canvasBackground(dark: dark))
    }

    private func nonTextCard(_ doc: FileDocumentSnapshot, info: FileNonTextInfo) -> some View {
        let card = RoundedRectangle(cornerRadius: 12)
        return ScrollView {
            VStack(spacing: 12) {
                Image(systemName: nonTextSymbol(for: doc.url, reason: info.reason))
                    .font(.system(size: 28, weight: .light))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)

                VStack(spacing: 4) {
                    Text(doc.displayName)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(2)
                        .truncationMode(.middle)
                    Text(L10n.format("inspector.file_summary", info.formatLabel, FileInspectorStore.formatByteSize(info.byteSize)))
                        .font(.system(size: 11))
                        .monospacedDigit()
                    Text(inspector.relativePath(for: doc.url))
                        .font(.system(size: 11, design: .monospaced))
                        .lineLimit(2)
                        .truncationMode(.middle)
                }
                .foregroundStyle(.secondary)

                Text(nonTextExplanation(info.reason))
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)

                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { nonTextActions(doc.url) }
                    VStack(spacing: 6) { nonTextActions(doc.url) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
            .multilineTextAlignment(.center)
            .padding(18)
            .frame(maxWidth: 330)
            .background(Color.primary.opacity(dark ? 0.06 : 0.03), in: card)
            .overlay {
                card.strokeBorder(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
            }
            .padding(16)
            .frame(maxWidth: .infinity)
        }
        .defaultScrollAnchor(.center, for: .alignment)
        .background(ChromePalette.canvasBackground(dark: dark))
    }

    @ViewBuilder
    private func nonTextActions(_ url: URL) -> some View {
        Button(L10n.string("inspector.external_open"), action: onExternalOpen)
            .accessibilityIdentifier("inspector-card-external-open")
        Button(L10n.string("inspector.menu.reveal_in_finder")) { onRevealInFinder(url) }
            .accessibilityIdentifier("inspector-card-reveal-finder")
    }

    private func nonTextExplanation(_ reason: FileNonTextReason) -> String {
        switch reason {
        case .binary: L10n.string("inspector.binary_file")
        case .tooLargeText: L10n.string("inspector.file_too_large")
        case .tooLargeImage: L10n.string("inspector.image_too_large")
        case .brokenImage: L10n.string("inspector.image_decode_error")
        }
    }

    private func nonTextSymbol(for url: URL, reason: FileNonTextReason) -> String {
        if reason == .brokenImage { return "photo.badge.exclamationmark" }
        if FileInspectorStore.isImagePath(url) { return "photo" }
        switch url.pathExtension.lowercased() {
        case "pdf": return "doc.richtext"
        case "zip", "tar", "gz", "bz2", "xz", "7z", "rar", "zst": return "doc.zipper"
        default: return "doc"
        }
    }

    // MARK: - View 1: Workspace Hierarchical File Tree (AppKit NSOutlineView)

    private var fileListView: some View {
        let hasRootPath = !inspector.relativeDirectoryPath.isEmpty
        let topHintInset: CGFloat = hasRootPath ? 24 : 6
        let hintFade = max(0.0, min(1.0, 1.0 - (treeScrollOffset / 18.0)))

        return ZStack(alignment: .top) {
            WorkspaceFileTreeView(
                inspector: inspector,
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency,
                topInset: topHintInset,
                actions: WorkspaceFileTreeActions(
                    canInsertPath: canInsertPathIntoComposer,
                    onOpenFile: { url in
                        Task { await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil) }
                    },
                    onInsertPath: onInsertPath,
                    onCopyRelativePath: onCopyRelativePath,
                    onOpenExternal: onExternalOpenURL,
                    onRevealInFinder: onRevealInFinder
                ),
                onScrollOffsetChange: { offset in
                    treeScrollOffset = offset
                }
            )
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if hasRootPath {
                HStack(spacing: 0) {
                    Text(inspector.relativeDirectoryPath)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 8 + ChromeMetrics.sidebarRowHorizontalPadding)
                .padding(.top, 4)
                .padding(.bottom, 4)
                .offset(y: -treeScrollOffset)
                .opacity(hintFade)
                .allowsHitTesting(false)
                .accessibilityIdentifier("inspector-root-path-hint")
            }

            if inspector.rootURL == nil {
                Text(L10n.string("inspector.select_workspace"))
                    .font(.system(size: 12.5))
                    .foregroundStyle(.tertiary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
                    .allowsHitTesting(false)
            } else if inspector.entries.isEmpty {
                Text(L10n.string("inspector.folder_empty"))
                    .font(.system(size: 12.5))
                    .foregroundStyle(.tertiary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
                    .allowsHitTesting(false)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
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

    private func textPreviewView(_ doc: FileDocumentSnapshot) -> some View {
        let text = previewText
        return ScrollView(.vertical) {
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
                    HorizontalPassthroughScrollView(showsIndicators: true, expandsWidth: true) {
                        SourcePreviewText(
                            source: text,
                            language: doc.language,
                            dark: dark,
                            increasedContrast: increasedContrast || reduceTransparency
                        )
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

    // MARK: - View 3: Lightweight AppKit Source Editor & Conflict Banner

    private func fileSourceView(_ doc: FileDocumentSnapshot) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(L10n.format("inspector.source_meta", Int64(inspector.draftLineCount)))
                    .font(.system(size: 11))
                    .monospacedDigit()
                    .foregroundStyle(.tertiary)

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
                increasedContrast: increasedContrast || reduceTransparency,
                draftRevision: inspector.draftRevision,
                onEditorTextChange: { newText, lineCount in
                    inspector.updateDraftTextFromEditor(newText, lineCount: lineCount)
                },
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
        let increasedContrast: Bool
    }

    let source: String
    let language: String?
    let dark: Bool
    let increasedContrast: Bool
    @State private var highlighted: (input: Input, text: AttributedString)?

    var body: some View {
        let input = Input(source: source, language: language, dark: dark, increasedContrast: increasedContrast)
        Group {
            if let highlighted, highlighted.input == input {
                Text(highlighted.text)
            } else {
                Text(source)
            }
        }
        .font(.system(size: 12, design: .monospaced))
        .lineSpacing(ChromeMetrics.codeLineSpacing)
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: input) {
            let text = await Task.detached(priority: .utility) {
                SyntaxHighlighterBridge.attributedCode(
                    input.source,
                    language: input.language,
                    dark: input.dark,
                    increasedContrast: input.increasedContrast
                )
            }.value
            guard !Task.isCancelled else { return }
            highlighted = (input, text)
        }
    }
}
