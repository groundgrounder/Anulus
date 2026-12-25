import AnulusCore
import AppKit
import Foundation
import SwiftUI

/// Bounded cache key for prepared Markdown/Mermaid documents (width bucketed at 12pt).
public struct MarkdownCacheKey: Hashable, Sendable {
    public let sourceHash: UInt64
    public let sourceUTF8Count: Int
    public let mmd: Bool
    public let dark: Bool
    public let widthBucket: Int
    public let compact: Bool
    public let baseDir: String

    public nonisolated init(
        source: String,
        mmd: Bool,
        dark: Bool,
        contentWidth: Double,
        compact: Bool,
        baseDir: String?
    ) {
        self.sourceHash = Self.fnv1a64(source)
        self.sourceUTF8Count = source.utf8.count
        self.mmd = mmd
        self.dark = dark
        if mmd || Self.mayContainMermaid(source) {
            let clampedWidth = max(220.0, contentWidth.isFinite ? contentWidth : 480.0)
            self.widthBucket = Int((clampedWidth / 12.0).rounded())
        } else {
            self.widthBucket = 0
        }
        self.compact = compact
        self.baseDir = baseDir ?? ""
    }

    public nonisolated static func mayContainMermaid(_ source: String) -> Bool {
        source.range(of: "mermaid", options: .caseInsensitive) != nil
    }

    public nonisolated static func fnv1a64(_ text: String) -> UInt64 {
        var hash: UInt64 = 0xcbf29ce484222325
        for byte in text.utf8 {
            hash ^= UInt64(byte)
            hash = hash &* 0x100000001b3
        }
        return hash
    }
}

private final class MarkdownHotCache: @unchecked Sendable {
    private static let capacity = 64
    private let lock = NSLock()
    private var entries: [MarkdownCacheKey: (source: String, prepared: PreparedMarkdownInfo)] = [:]
    private var lruOrder: [MarkdownCacheKey] = []

    func lookup(_ key: MarkdownCacheKey, source: String) -> PreparedMarkdownInfo? {
        lock.lock()
        defer { lock.unlock() }
        guard let hit = entries[key], hit.source == source else { return nil }
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        return hit.prepared
    }

    func store(_ key: MarkdownCacheKey, source: String, prepared: PreparedMarkdownInfo) {
        lock.lock()
        defer { lock.unlock() }
        entries[key] = (source, prepared)
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        while lruOrder.count > Self.capacity {
            let evicted = lruOrder.removeFirst()
            entries.removeValue(forKey: evicted)
        }
    }

    func clear() {
        lock.lock()
        entries.removeAll()
        lruOrder.removeAll()
        lock.unlock()
    }

    var count: Int {
        lock.lock()
        defer { lock.unlock() }
        return entries.count
    }
}

/// Shared, zero-WebView Markdown & 22-type Mermaid preparation pipeline backed by `AnulusCore.MarkdownEngineHandle`.
public final class MarkdownRenderPipeline: @unchecked Sendable {
    public static let shared = MarkdownRenderPipeline()

    private let engineLock = NSLock()
    private var cachedEngine: (any MarkdownEngineHandleProtocol)?
    private let engineFactory: @Sendable () throws -> any MarkdownEngineHandleProtocol
    private let hotCache = MarkdownHotCache()

    public init(
        engine: (any MarkdownEngineHandleProtocol)? = nil,
        engineFactory: @escaping @Sendable () throws -> any MarkdownEngineHandleProtocol = {
            try MarkdownEngineHandle()
        }
    ) {
        self.cachedEngine = engine
        self.engineFactory = engineFactory
    }

    public func cachedSync(
        source: String,
        mmd: Bool,
        dark: Bool,
        contentWidth: Double,
        compact: Bool,
        baseDir: String?
    ) -> PreparedMarkdownInfo? {
        let key = MarkdownCacheKey(
            source: source,
            mmd: mmd,
            dark: dark,
            contentWidth: contentWidth,
            compact: compact,
            baseDir: baseDir
        )
        return hotCache.lookup(key, source: source)
    }

    public var cachedEntryCount: Int {
        hotCache.count
    }

    public func clearCache() {
        hotCache.clear()
    }

    /// Serializes first-time engine creation across concurrent callers without permanently
    /// locking out future retries when initialization fails transiently.
    private func resolveEngine() -> (any MarkdownEngineHandleProtocol)? {
        engineLock.lock()
        defer { engineLock.unlock() }
        if let existing = cachedEngine {
            return existing
        }
        guard let created = try? engineFactory() else {
            return nil
        }
        cachedEngine = created
        return created
    }

    public func prepare(
        source: String,
        mmd: Bool,
        dark: Bool,
        contentWidth: Double,
        compact: Bool,
        baseDir: String?
    ) async -> PreparedMarkdownInfo {
        let key = MarkdownCacheKey(
            source: source,
            mmd: mmd,
            dark: dark,
            contentWidth: contentWidth,
            compact: compact,
            baseDir: baseDir
        )
        if let hit = hotCache.lookup(key, source: source) {
            return hit
        }
        let clampedWidth = max(220.0, contentWidth.isFinite ? contentWidth : 480.0)
        return await Task.detached(priority: .userInitiated) { [weak self] in
            guard let self, let engine = self.resolveEngine() else {
                return PreparedMarkdownInfo(
                    frontmatter: [],
                    blocks: source.isEmpty ? [] : [
                        .richText(block: RichTextBlockInfo(text: source, spans: [], links: [], paragraphs: [])),
                    ]
                )
            }
            let prepared = engine.prepareMarkdown(
                source: source,
                mmd: mmd,
                dark: dark,
                contentWidth: clampedWidth,
                compact: compact,
                baseDir: baseDir
            )
            self.hotCache.store(key, source: source, prepared: prepared)
            return prepared
        }.value
    }

    public func renderMermaid(
        source: String,
        width: Double,
        dark: Bool,
        collapsed: [String]
    ) async -> DiagramRenderingInfo {
        let clampedWidth = max(200.0, width.isFinite ? width : 480.0)
        return await Task.detached(priority: .userInitiated) { [weak self] in
            guard let self, let engine = self.resolveEngine() else {
                return .failure(error: .Engine(kind: "unavailable"))
            }
            do {
                let scene = try engine.renderMermaidDiagram(
                    source: source,
                    width: clampedWidth,
                    dark: dark,
                    collapsed: collapsed
                )
                return .scene(data: scene)
            } catch let failure as DiagramFailureInfo {
                return .failure(error: failure)
            } catch {
                return .failure(error: .Engine(kind: "render"))
            }
        }.value
    }
}

/// Shared native zero-WebView Markdown & 22-type Mermaid reading surface serving both
/// the center conversation timeline (`compact: true`) and right inspector preview (`compact: false`).
public struct MarkdownSurfaceView: View {
    let source: String
    let mmd: Bool
    let dark: Bool
    let increasedContrast: Bool
    let compact: Bool
    let baseDir: String?
    let isStreaming: Bool
    let pipeline: MarkdownRenderPipeline
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void
    var onOpenExternalURL: ((URL) -> Void)?

    private struct SealedSnapshot {
        let source: String
        let mmd: Bool
        let dark: Bool
        let widthBucket: Int
        let compact: Bool
        let baseDir: String
        let key: MarkdownCacheKey
        let prepared: PreparedMarkdownInfo

        func matches(
            source: String,
            mmd: Bool,
            dark: Bool,
            widthBucket: Int,
            compact: Bool,
            baseDir: String
        ) -> Bool {
            self.mmd == mmd
                && self.dark == dark
                && self.widthBucket == widthBucket
                && self.compact == compact
                && self.baseDir == baseDir
                && self.source == source
        }
    }

    @State private var measuredWidth: CGFloat = 0
    @State private var prepared: PreparedMarkdownInfo?
    @State private var sealedSnapshot: SealedSnapshot?

    public init(
        source: String,
        mmd: Bool = false,
        dark: Bool,
        increasedContrast: Bool,
        compact: Bool,
        baseDir: String? = nil,
        isStreaming: Bool = false,
        pipeline: MarkdownRenderPipeline = .shared,
        onOpenLink: @escaping (String) -> Void,
        onCopiedCode: @escaping () -> Void,
        onOpenExternalURL: ((URL) -> Void)? = nil
    ) {
        self.source = source
        self.mmd = mmd
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.compact = compact
        self.baseDir = baseDir
        self.isStreaming = isStreaming
        self.pipeline = pipeline
        self.onOpenLink = onOpenLink
        self.onCopiedCode = onCopiedCode
        self.onOpenExternalURL = onOpenExternalURL
    }

    private var widthDependent: Bool {
        mmd || MarkdownCacheKey.mayContainMermaid(source)
    }

    private var effectiveWidth: Double {
        if measuredWidth >= 180 {
            return Double(measuredWidth)
        }
        return compact ? 640.0 : 340.0
    }

    private var effectiveWidthBucket: Int {
        guard widthDependent else { return 0 }
        let clampedWidth = max(220.0, effectiveWidth.isFinite ? effectiveWidth : 480.0)
        return Int((clampedWidth / 12.0).rounded())
    }

    private var matchedSealedSnapshot: SealedSnapshot? {
        guard !isStreaming,
              let sealedSnapshot,
              sealedSnapshot.matches(
                  source: source,
                  mmd: mmd,
                  dark: dark,
                  widthBucket: effectiveWidthBucket,
                  compact: compact,
                  baseDir: baseDir ?? ""
              ) else {
            return nil
        }
        return sealedSnapshot
    }

    private var requestKey: MarkdownCacheKey {
        if let matched = matchedSealedSnapshot {
            return matched.key
        }
        return MarkdownCacheKey(
            source: source,
            mmd: mmd,
            dark: dark,
            contentWidth: effectiveWidth,
            compact: compact,
            baseDir: baseDir
        )
    }

    // The open segment displays live text without reparsing unfinished fences.
    // Sealing it changes the task identity even if the source has not changed.
    var preparationKey: MarkdownCacheKey? {
        isStreaming ? nil : requestKey
    }

    public var body: some View {
        let matched = matchedSealedSnapshot
        let active: PreparedMarkdownInfo? = {
            if isStreaming { return nil }
            if let matched { return matched.prepared }
            return pipeline.cachedSync(
                source: source,
                mmd: mmd,
                dark: dark,
                contentWidth: effectiveWidth,
                compact: compact,
                baseDir: baseDir
            ) ?? prepared
        }()

        VStack(alignment: .leading, spacing: compact ? 10 : 14) {
            if let active {
                if !active.frontmatter.isEmpty {
                    MarkdownFrontmatterCardView(
                        entries: active.frontmatter,
                        dark: dark,
                        increasedContrast: increasedContrast
                    )
                }

                ForEach(Array(active.blocks.enumerated()), id: \.offset) { _, block in
                    renderBlock(block)
                }
            } else if !source.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text(source)
                    .font(.system(size: compact ? 13.5 : 14.0))
                    .foregroundStyle(.primary)
                    .lineSpacing(3.5)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { newWidth in
            guard widthDependent, newWidth.isFinite, newWidth >= 180 else { return }
            if abs(newWidth - measuredWidth) >= 8 {
                measuredWidth = newWidth
            }
        }
        .task(id: preparationKey) {
            guard let key = preparationKey else { return }
            if let cached = pipeline.cachedSync(
                source: source,
                mmd: mmd,
                dark: dark,
                contentWidth: effectiveWidth,
                compact: compact,
                baseDir: baseDir
            ) {
                prepared = cached
                sealedSnapshot = SealedSnapshot(
                    source: source,
                    mmd: mmd,
                    dark: dark,
                    widthBucket: key.widthBucket,
                    compact: compact,
                    baseDir: baseDir ?? "",
                    key: key,
                    prepared: cached
                )
                return
            }
            let result = await pipeline.prepare(
                source: source,
                mmd: mmd,
                dark: dark,
                contentWidth: effectiveWidth,
                compact: compact,
                baseDir: baseDir
            )
            guard !Task.isCancelled else { return }
            prepared = result
            sealedSnapshot = SealedSnapshot(
                source: source,
                mmd: mmd,
                dark: dark,
                widthBucket: key.widthBucket,
                compact: compact,
                baseDir: baseDir ?? "",
                key: key,
                prepared: result
            )
        }
    }

    @ViewBuilder
    private func renderBlock(_ block: MarkdownBlockInfo) -> some View {
        switch block {
        case let .richText(rich):
            RichTextBlockView(
                block: rich,
                compact: compact,
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: onOpenLink,
                onOpenExternalURL: onOpenExternalURL
            )

        case let .callout(kind, customTitle, body):
            MarkdownCalloutView(
                kind: kind,
                customTitle: customTitle,
                bodyBlock: body,
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: onOpenLink,
                onOpenExternalURL: onOpenExternalURL
            )

        case let .code(language, code, _, syntaxTokens):
            MarkdownCodeBlockView(
                language: language,
                code: code,
                syntaxTokens: syntaxTokens,
                dark: dark,
                increasedContrast: increasedContrast,
                onCopied: onCopiedCode
            )

        case let .table(alignments, headers, rows):
            MarkdownTableView(
                alignments: alignments,
                headers: headers,
                rows: rows,
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: onOpenLink,
                onOpenExternalURL: onOpenExternalURL
            )

        case let .diagram(_, diagramSource, _, rendering):
            MermaidDiagramCardView(
                source: diagramSource,
                initialRendering: rendering,
                availableWidth: CGFloat(effectiveWidth),
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: onOpenLink,
                onCopiedCode: onCopiedCode
            )

        case .rule:
            Rectangle()
                .fill(ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                .padding(.vertical, compact ? 4 : 6)
        }
    }
}

/// Restrained Frontmatter summary card.
public struct MarkdownFrontmatterCardView: View {
    let entries: [FrontmatterEntryInfo]
    let dark: Bool
    let increasedContrast: Bool

    public var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(Array(entries.enumerated()), id: \.offset) { _, pair in
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(pair.key)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.tertiary)
                        .frame(minWidth: 56, alignment: .leading)
                    Text(pair.value)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(.primary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
    }
}

/// Restrained Callout block covering all 5 `CalloutKind` variants.
public struct MarkdownCalloutView: View {
    let kind: CalloutKind
    let customTitle: String?
    let bodyBlock: RichTextBlockInfo
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?

    public var body: some View {
        let accent = MarkdownVisualPalette.calloutAccent(
            for: kind,
            dark: dark,
            increasedContrast: increasedContrast
        )
        let titleText = (customTitle?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
            ? customTitle!
            : MarkdownVisualPalette.calloutDefaultTitle(for: kind)

        HStack(alignment: .top, spacing: 0) {
            Rectangle()
                .fill(accent)
                .frame(width: 2.5)

            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Image(systemName: MarkdownVisualPalette.calloutIcon(for: kind))
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(accent)
                    Text(titleText)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(accent)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if !bodyBlock.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    RichTextBlockView(
                        block: bodyBlock,
                        compact: true,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onOpenLink: onOpenLink,
                        onOpenExternalURL: onOpenExternalURL
                    )
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .fill(accent.opacity(dark ? (increasedContrast ? 0.14 : 0.09) : (increasedContrast ? 0.10 : 0.055)))
        )
        .clipShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    accent.opacity(dark ? (increasedContrast ? 0.42 : 0.22) : (increasedContrast ? 0.36 : 0.18)),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
    }
}

/// Shared hover-pill copy button with transient accent checkmark feedback for code and Mermaid cards.
public struct CodeCardCopyButton: View {
    let tooltip: String
    let accessibilityIdentifier: String
    let dark: Bool
    let increasedContrast: Bool
    let onCopy: () -> Void

    @State private var hovered = false
    @State private var copied = false
    @State private var resetTask: Task<Void, Never>?

    public init(
        tooltip: String,
        accessibilityIdentifier: String = "code-copy-button",
        dark: Bool,
        increasedContrast: Bool,
        onCopy: @escaping () -> Void
    ) {
        self.tooltip = tooltip
        self.accessibilityIdentifier = accessibilityIdentifier
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onCopy = onCopy
    }

    public var body: some View {
        let pillFill: Color = {
            if copied {
                return Color.accentColor.opacity(dark ? 0.18 : 0.12)
            }
            if hovered {
                return ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast)
            }
            return .clear
        }()
        let iconColor: Color = {
            if copied { return Color.accentColor }
            if hovered { return Color.primary }
            return Color.secondary
        }()

        Button {
            onCopy()
            resetTask?.cancel()
            copied = true
            resetTask = Task {
                try? await Task.sleep(for: .milliseconds(1200))
                guard !Task.isCancelled else { return }
                copied = false
            }
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(iconColor)
                .frame(width: 26, height: 22)
                .background(Capsule().fill(pillFill))
                .overlay {
                    if increasedContrast && (hovered || copied) {
                        Capsule()
                            .strokeBorder(
                                copied
                                    ? Color.accentColor.opacity(0.65)
                                    : ChromePalette.selectionBorder(dark: dark, increasedContrast: true),
                                lineWidth: 1.0
                            )
                    }
                }
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .onDisappear { resetTask?.cancel() }
        .help(copied ? L10n.string("action.copied") : tooltip)
        .accessibilityLabel(copied ? L10n.string("action.copied") : tooltip)
        .accessibilityIdentifier(accessibilityIdentifier)
    }
}

/// Syntax-highlighted fenced code card directly consuming Rust Unicode-scalar `SyntaxTokenInfo` spans.
public struct MarkdownCodeBlockView: View {
    let language: String?
    let code: String
    let syntaxTokens: [SyntaxTokenInfo]
    let dark: Bool
    let increasedContrast: Bool
    let onCopied: () -> Void

    public init(
        language: String?,
        code: String,
        syntaxTokens: [SyntaxTokenInfo],
        dark: Bool,
        increasedContrast: Bool,
        onCopied: @escaping () -> Void
    ) {
        self.language = language
        self.code = code
        self.syntaxTokens = syntaxTokens
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onCopied = onCopied
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text((language?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
                     ? language!
                     : L10n.string("code.plain_text"))
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundStyle(.tertiary)
                Spacer()
                CodeCardCopyButton(
                    tooltip: L10n.string("chat.copy_code"),
                    accessibilityIdentifier: "code-block-copy-button",
                    dark: dark,
                    increasedContrast: increasedContrast
                ) {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(code, forType: .string)
                    onCopied()
                }
            }
            .padding(.leading, 12)
            .padding(.trailing, 6)
            .frame(height: 29)
            .overlay(alignment: .bottom) {
                Rectangle()
                    .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                    .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
            }

            HorizontalPassthroughScrollView(showsIndicators: true, expandsWidth: true) {
                Text(
                    SyntaxHighlighterBridge.cachedAttributedCode(
                        code,
                        tokens: syntaxTokens,
                        dark: dark,
                        increasedContrast: increasedContrast
                    )
                )
                .font(.system(size: 12, design: .monospaced))
                .lineSpacing(ChromeMetrics.codeLineSpacing)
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

private final class TableColumnWidthCache: @unchecked Sendable {
    static let shared = TableColumnWidthCache()
    private static let capacity = 64

    struct Key: Hashable {
        let contentHash: UInt64
        let headerCount: Int
        let sampledRowCount: Int
        let alignmentCount: Int
        let dark: Bool
        let increasedContrast: Bool
    }

    private struct Entry {
        let headers: [RichTextBlockInfo]
        let sampledRows: [[RichTextBlockInfo]]
        let alignments: [TableAlignmentInfo]
        let widths: [CGFloat]
    }

    private let lock = NSLock()
    private var entries: [Key: Entry] = [:]
    private var lruOrder: [Key] = []

    func lookup(
        _ key: Key,
        headers: [RichTextBlockInfo],
        sampledRows: [[RichTextBlockInfo]],
        alignments: [TableAlignmentInfo]
    ) -> [CGFloat]? {
        lock.lock()
        defer { lock.unlock() }
        guard let hit = entries[key],
              hit.alignments == alignments,
              hit.headers == headers,
              hit.sampledRows == sampledRows else {
            return nil
        }
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        return hit.widths
    }

    func store(
        _ key: Key,
        headers: [RichTextBlockInfo],
        sampledRows: [[RichTextBlockInfo]],
        alignments: [TableAlignmentInfo],
        widths: [CGFloat]
    ) {
        lock.lock()
        defer { lock.unlock() }
        entries[key] = Entry(headers: headers, sampledRows: sampledRows, alignments: alignments, widths: widths)
        lruOrder.removeAll { $0 == key }
        lruOrder.append(key)
        while lruOrder.count > Self.capacity {
            let evicted = lruOrder.removeFirst()
            entries.removeValue(forKey: evicted)
        }
    }

    nonisolated static func hashTable(
        headers: [RichTextBlockInfo],
        sampledRows: [[RichTextBlockInfo]],
        alignments: [TableAlignmentInfo]
    ) -> UInt64 {
        var hash: UInt64 = 0xcbf29ce484222325
        func mix(_ value: UInt64) {
            hash ^= value
            hash = hash &* 0x100000001b3
        }
        func mixBlock(_ block: RichTextBlockInfo) {
            mix(MarkdownCacheKey.fnv1a64(block.text))
            mix(UInt64(block.spans.count))
            mix(UInt64(block.links.count))
        }
        for alignment in alignments {
            switch alignment {
            case .left: mix(1)
            case .center: mix(2)
            case .right: mix(3)
            }
        }
        mix(UInt64(headers.count))
        for cell in headers { mixBlock(cell) }
        mix(UInt64(sampledRows.count))
        for row in sampledRows {
            mix(UInt64(row.count))
            for cell in row { mixBlock(cell) }
        }
        return hash
    }
}

/// Horizontally scrollable GFM table supporting alignment, rich inline cells, hairline dividers,
/// cached column-width calculation, and virtualized lightweight rows for large tables (`> 50` rows).
public struct MarkdownTableView: View {
    public nonisolated static let virtualizedRowThreshold = 50
    public nonisolated static let columnWidthSampleRowLimit = 80

    let alignments: [TableAlignmentInfo]
    let headers: [RichTextBlockInfo]
    let rows: [[RichTextBlockInfo]]
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?
    private static let columnMinWidth: CGFloat = 84
    private static let columnMaxWidth: CGFloat = 320
    private static let cellHorizontalPadding: CGFloat = 10

    private var columnCount: Int {
        max(headers.count, rows.map(\.count).max() ?? 0)
    }

    /// Deterministic per-column content widths: max single-line natural width across the header
    /// and up to the first 80 rows, clamped to `[84, 320]` and cached by content + theme key.
    static func columnWidths(
        headers: [RichTextBlockInfo],
        rows: [[RichTextBlockInfo]],
        alignments: [TableAlignmentInfo],
        dark: Bool,
        increasedContrast: Bool
    ) -> [CGFloat] {
        let sampledRows = rows.count > columnWidthSampleRowLimit
            ? Array(rows.prefix(columnWidthSampleRowLimit))
            : rows
        let cols = max(headers.count, sampledRows.map(\.count).max() ?? 0)
        guard cols > 0 else { return [] }

        let cacheKey = TableColumnWidthCache.Key(
            contentHash: TableColumnWidthCache.hashTable(
                headers: headers,
                sampledRows: sampledRows,
                alignments: alignments
            ),
            headerCount: headers.count,
            sampledRowCount: sampledRows.count,
            alignmentCount: alignments.count,
            dark: dark,
            increasedContrast: increasedContrast
        )
        if let cached = TableColumnWidthCache.shared.lookup(
            cacheKey,
            headers: headers,
            sampledRows: sampledRows,
            alignments: alignments
        ) {
            return cached
        }

        var widths = Array(repeating: CGFloat(0), count: cols)

        func accumulate(_ cell: RichTextBlockInfo, column: Int, isHeader: Bool) {
            guard !cell.text.isEmpty else { return }
            let align = column < alignments.count ? alignments[column] : .left
            let nsAlign: NSTextAlignment = {
                switch align {
                case .left: return .left
                case .center: return .center
                case .right: return .right
                }
            }()
            let natural = RichParagraphTextView.naturalSingleLineWidth(
                for: cell,
                compact: true,
                dark: dark,
                increasedContrast: increasedContrast,
                alignment: nsAlign,
                forceBold: isHeader
            )
            widths[column] = max(widths[column], natural)
        }

        for column in 0..<cols where column < headers.count {
            accumulate(headers[column], column: column, isHeader: true)
        }
        for row in sampledRows {
            for column in 0..<min(cols, row.count) {
                accumulate(row[column], column: column, isHeader: false)
            }
        }
        let resolved = widths.map { min(max($0, columnMinWidth), columnMaxWidth) }
        TableColumnWidthCache.shared.store(
            cacheKey,
            headers: headers,
            sampledRows: sampledRows,
            alignments: alignments,
            widths: resolved
        )
        return resolved
    }

    public var body: some View {
        let cols = columnCount
        let colWidths = Self.columnWidths(
            headers: headers,
            rows: rows,
            alignments: alignments,
            dark: dark,
            increasedContrast: increasedContrast
        )
        let hairline = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let border = ChromePalette.codeBorder(dark: dark, increasedContrast: increasedContrast)
        let divider = ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast)

        if cols > 0 {
            HorizontalPassthroughScrollView(showsIndicators: true, expandsWidth: false) {
                Group {
                    if rows.count > Self.virtualizedRowThreshold {
                        virtualizedTableContent(
                            cols: cols,
                            colWidths: colWidths,
                            hairline: hairline,
                            divider: divider
                        )
                    } else {
                        compactGridTableContent(
                            cols: cols,
                            colWidths: colWidths,
                            hairline: hairline,
                            divider: divider
                        )
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
                .overlay(alignment: .topLeading) {
                    tableVerticalBoundaries(
                        colWidths: colWidths,
                        hairline: hairline,
                        divider: divider
                    )
                }
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .strokeBorder(border, lineWidth: hairline)
                )
            }
        }
    }

    private func compactGridTableContent(
        cols: Int,
        colWidths: [CGFloat],
        hairline: CGFloat,
        divider: Color
    ) -> some View {
        Grid(horizontalSpacing: 0, verticalSpacing: 0) {
            if !headers.isEmpty {
                GridRow {
                    ForEach(0..<cols, id: \.self) { col in
                        let cell = col < headers.count
                            ? headers[col]
                            : RichTextBlockInfo(text: "", spans: [], links: [], paragraphs: [])
                        tableCellView(
                            cell,
                            column: col,
                            width: colWidths[col],
                            isHeader: true
                        )
                    }
                }
                .background(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
            }

            ForEach(Array(rows.enumerated()), id: \.offset) { rowIdx, row in
                GridRow {
                    ForEach(0..<cols, id: \.self) { col in
                        let cell = col < row.count
                            ? row[col]
                            : RichTextBlockInfo(text: "", spans: [], links: [], paragraphs: [])
                        tableCellView(
                            cell,
                            column: col,
                            width: colWidths[col],
                            isHeader: false
                        )
                    }
                }
                .background(
                    rowIdx % 2 == 1
                        ? ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast).opacity(0.45)
                        : .clear
                )
                .overlay(alignment: .top) {
                    Rectangle().fill(divider).frame(height: hairline)
                }
            }
        }
    }

    private func virtualizedTableContent(
        cols: Int,
        colWidths: [CGFloat],
        hairline: CGFloat,
        divider: Color
    ) -> some View {
        let totalWidth = colWidths.reduce(CGFloat(0)) { $0 + $1 + Self.cellHorizontalPadding * 2 }
        return LazyVStack(alignment: .leading, spacing: 0) {
            if !headers.isEmpty {
                HStack(alignment: .top, spacing: 0) {
                    ForEach(0..<cols, id: \.self) { col in
                        let cell = col < headers.count
                            ? headers[col]
                            : RichTextBlockInfo(text: "", spans: [], links: [], paragraphs: [])
                        lightweightTableCellView(
                            cell,
                            column: col,
                            width: colWidths[col],
                            isHeader: true
                        )
                    }
                }
                .frame(width: totalWidth, alignment: .leading)
                .background(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
            }

            ForEach(Array(rows.enumerated()), id: \.offset) { rowIdx, row in
                HStack(alignment: .top, spacing: 0) {
                    ForEach(0..<cols, id: \.self) { col in
                        let cell = col < row.count
                            ? row[col]
                            : RichTextBlockInfo(text: "", spans: [], links: [], paragraphs: [])
                        lightweightTableCellView(
                            cell,
                            column: col,
                            width: colWidths[col],
                            isHeader: false
                        )
                    }
                }
                .frame(width: totalWidth, alignment: .leading)
                .background(
                    rowIdx % 2 == 1
                        ? ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast).opacity(0.45)
                        : .clear
                )
                .overlay(alignment: .top) {
                    Rectangle().fill(divider).frame(height: hairline)
                }
            }
        }
        .frame(width: totalWidth, alignment: .leading)
    }

    private func lightweightTableCellView(
        _ cell: RichTextBlockInfo,
        column: Int,
        width: CGFloat,
        isHeader: Bool
    ) -> some View {
        let align = column < alignments.count ? alignments[column] : .left
        let frameAlignment: Alignment = {
            switch align {
            case .left: return .leading
            case .center: return .center
            case .right: return .trailing
            }
        }()
        let textAlignment: TextAlignment = {
            switch align {
            case .left: return .leading
            case .center: return .center
            case .right: return .trailing
            }
        }()

        return Group {
            if cell.text.isEmpty {
                Color.clear
                    .frame(width: width, height: 18, alignment: frameAlignment)
            } else {
                let built = RichTextAttributedBuilder.swiftUIAttributedString(
                    for: cell,
                    compact: true,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    forceBold: isHeader
                )
                Text(built.attributedString)
                    .multilineTextAlignment(textAlignment)
                    .lineSpacing(3.5)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .frame(width: width, alignment: frameAlignment)
                    .environment(\.openURL, OpenURLAction { url in
                        if url.scheme == RichTextAttributedBuilder.linkScheme,
                           let index = Int(url.lastPathComponent),
                           index >= 0, index < built.links.count {
                            switch RichTextAttributedBuilder.resolveClickAction(for: built.links[index]) {
                            case let .externalURL(external):
                                if let onOpenExternalURL {
                                    onOpenExternalURL(external)
                                } else {
                                    NSWorkspace.shared.open(external)
                                }
                            case let .localDestination(destination):
                                onOpenLink(destination)
                            }
                            return .handled
                        }
                        if let external = RichTextAttributedBuilder.validatedExternalURL(url.absoluteString) {
                            if let onOpenExternalURL {
                                onOpenExternalURL(external)
                            } else {
                                NSWorkspace.shared.open(external)
                            }
                            return .handled
                        }
                        return .systemAction
                    })
            }
        }
        .padding(.horizontal, Self.cellHorizontalPadding)
        .padding(.vertical, isHeader ? 7 : 6)
    }

    private func tableVerticalBoundaries(
        colWidths: [CGFloat],
        hairline: CGFloat,
        divider: Color
    ) -> some View {
        Canvas { context, size in
            guard colWidths.count > 1 else { return }
            var boundaryX: CGFloat = 0
            for col in 0..<(colWidths.count - 1) {
                boundaryX += colWidths[col] + Self.cellHorizontalPadding * 2
                let rect = CGRect(
                    x: boundaryX - hairline,
                    y: 0,
                    width: hairline,
                    height: size.height
                )
                context.fill(Path(rect), with: .color(divider))
            }
        }
        .allowsHitTesting(false)
    }

    private func tableCellView(
        _ cell: RichTextBlockInfo,
        column: Int,
        width: CGFloat,
        isHeader: Bool
    ) -> some View {
        let align = column < alignments.count ? alignments[column] : .left
        let frameAlignment: Alignment = {
            switch align {
            case .left: return .leading
            case .center: return .center
            case .right: return .trailing
            }
        }()
        let nsAlign: NSTextAlignment = {
            switch align {
            case .left: return .left
            case .center: return .center
            case .right: return .right
            }
        }()

        return Group {
            if cell.text.isEmpty {
                Color.clear
                    .frame(width: width, height: 18, alignment: frameAlignment)
            } else {
                RichTextBlockView(
                    block: cell,
                    compact: true,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    alignment: nsAlign,
                    forceBold: isHeader,
                    onOpenLink: onOpenLink,
                    onOpenExternalURL: onOpenExternalURL,
                    fitContentWidth: true,
                    maxNaturalWidth: Self.columnMaxWidth
                )
                .frame(width: width, alignment: frameAlignment)
            }
        }
        .padding(.horizontal, Self.cellHorizontalPadding)
        .padding(.vertical, isHeader ? 7 : 6)
    }
}
