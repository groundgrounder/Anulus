import AnulusCore
import AppKit
import SwiftUI

/// UTF-16 line-start offset index supporting `O(log L)` offset-to-line binary search,
/// `O(1)` line-to-range lookup, and incremental edit patching.
public struct LineOffsetIndex: Equatable, Sendable {
    public private(set) var lineStarts: [Int]
    public private(set) var utf16Length: Int
    private var hasNonLFLineBreaks: Bool
    private var explicitLFLineCount: Int?

    public nonisolated var lineCount: Int {
        lineStarts.count
    }

    /// Exact count of `0x0A` (`\n`) bytes plus one, matching `FileInspectorStore.draftLineCount`.
    public nonisolated var lfLineCount: Int {
        explicitLFLineCount ?? lineStarts.count
    }

    public nonisolated init(_ text: String) {
        var starts: [Int] = [0]
        let units = Array(text.utf16)
        let count = units.count
        var lfBreaks = 0
        var nonLF = false
        var i = 0
        while i < count {
            let unit = units[i]
            if unit == 0x000A {
                lfBreaks += 1
                starts.append(i + 1)
            } else if unit == 0x000D {
                if i + 1 < count && units[i + 1] == 0x000A {
                    // CRLF breaks once after `\n`.
                } else {
                    nonLF = true
                    starts.append(i + 1)
                }
            } else if unit == 0x2028 || unit == 0x2029 {
                nonLF = true
                starts.append(i + 1)
            }
            i += 1
        }
        self.lineStarts = starts
        self.utf16Length = count
        self.hasNonLFLineBreaks = nonLF
        self.explicitLFLineCount = nonLF ? (lfBreaks + 1) : nil
    }

    public nonisolated init(nsString: NSString) {
        let count = nsString.length
        var starts: [Int] = [0]
        var lfBreaks = 0
        var nonLF = false
        if count > 0 {
            let chunkSize = 4096
            var buffer = [unichar](repeating: 0, count: min(count, chunkSize))
            var offset = 0
            while offset < count {
                let len = min(chunkSize, count - offset)
                nsString.getCharacters(&buffer, range: NSRange(location: offset, length: len))
                for idx in 0..<len {
                    let unit = buffer[idx]
                    let pos = offset + idx
                    if unit == 0x000A {
                        lfBreaks += 1
                        starts.append(pos + 1)
                    } else if unit == 0x000D {
                        let nextIsLF: Bool
                        if idx + 1 < len {
                            nextIsLF = buffer[idx + 1] == 0x000A
                        } else if pos + 1 < count {
                            nextIsLF = nsString.character(at: pos + 1) == 0x000A
                        } else {
                            nextIsLF = false
                        }
                        if !nextIsLF {
                            nonLF = true
                            starts.append(pos + 1)
                        }
                    } else if unit == 0x2028 || unit == 0x2029 {
                        nonLF = true
                        starts.append(pos + 1)
                    }
                }
                offset += len
            }
        }
        self.lineStarts = starts
        self.utf16Length = count
        self.hasNonLFLineBreaks = nonLF
        self.explicitLFLineCount = nonLF ? (lfBreaks + 1) : nil
    }

    /// Incrementally updates line starts after an `NSTextStorage` edit in `fullText`.
    public nonisolated mutating func applyEdit(in fullText: NSString, editedRange: NSRange, changeInLength: Int) {
        let newTotal = fullText.length
        let oldTotal = utf16Length
        guard oldTotal + changeInLength == newTotal, oldTotal > 0, newTotal > 0 else {
            self = LineOffsetIndex(nsString: fullText)
            return
        }
        let patchStart = max(0, editedRange.location - 1)
        let oldReplacedLen = max(0, editedRange.length - changeInLength)
        let oldPatchEnd = min(oldTotal, editedRange.location + oldReplacedLen + 1)
        let newPatchEnd = min(newTotal, NSMaxRange(editedRange) + 1)

        var newBreaks: [Int] = []
        var sawNonLFInPatch = false
        if patchStart < newPatchEnd {
            let scanLen = newPatchEnd - patchStart
            var buffer = [unichar](repeating: 0, count: scanLen)
            fullText.getCharacters(&buffer, range: NSRange(location: patchStart, length: scanLen))
            for idx in 0..<scanLen {
                let unit = buffer[idx]
                let pos = patchStart + idx
                if unit == 0x000A {
                    newBreaks.append(pos + 1)
                } else if unit == 0x000D {
                    let nextIsLF: Bool
                    if idx + 1 < scanLen {
                        nextIsLF = buffer[idx + 1] == 0x000A
                    } else if pos + 1 < newTotal {
                        nextIsLF = fullText.character(at: pos + 1) == 0x000A
                    } else {
                        nextIsLF = false
                    }
                    if !nextIsLF {
                        sawNonLFInPatch = true
                        newBreaks.append(pos + 1)
                    }
                } else if unit == 0x2028 || unit == 0x2029 {
                    sawNonLFInPatch = true
                    newBreaks.append(pos + 1)
                }
            }
        }

        // Keep prefix `<= patchStart`, drop `(patchStart, oldPatchEnd]`, shift `> oldPatchEnd`.
        let dropStartIdx = firstIndexGreaterThan(patchStart)
        let dropEndIdx = firstIndexGreaterThan(oldPatchEnd)
        if changeInLength != 0 && dropEndIdx < lineStarts.count {
            for idx in dropEndIdx..<lineStarts.count {
                lineStarts[idx] += changeInLength
            }
        }
        lineStarts.replaceSubrange(dropStartIdx..<dropEndIdx, with: newBreaks)
        utf16Length = newTotal

        if sawNonLFInPatch {
            hasNonLFLineBreaks = true
        }
        if hasNonLFLineBreaks {
            explicitLFLineCount = Self.countLF(in: fullText) + 1
        } else {
            explicitLFLineCount = nil
        }
    }

    /// 1-based line number for a UTF-16 character offset using `O(log L)` binary search.
    public nonisolated func lineNumber(forUTF16Offset offset: Int) -> Int {
        guard !lineStarts.isEmpty else { return 1 }
        let clamped = min(max(0, offset), utf16Length)
        var lo = 0
        var hi = lineStarts.count - 1
        while lo < hi {
            let mid = (lo + hi + 1) >> 1
            if lineStarts[mid] <= clamped {
                lo = mid
            } else {
                hi = mid - 1
            }
        }
        return lo + 1
    }

    /// UTF-16 range (including trailing line break) for a 1-based line number in `O(1)`.
    public nonisolated func utf16Range(forLine lineNumber: Int) -> NSRange? {
        guard lineNumber >= 1, lineNumber <= lineStarts.count else { return nil }
        let start = lineStarts[lineNumber - 1]
        let end = lineNumber < lineStarts.count ? lineStarts[lineNumber] : utf16Length
        return NSRange(location: start, length: max(0, end - start))
    }

    private nonisolated func firstIndexGreaterThan(_ value: Int) -> Int {
        var lo = 0
        var hi = lineStarts.count
        while lo < hi {
            let mid = (lo + hi) >> 1
            if lineStarts[mid] <= value {
                lo = mid + 1
            } else {
                hi = mid
            }
        }
        return lo
    }

    private nonisolated static func countLF(in nsString: NSString) -> Int {
        let count = nsString.length
        guard count > 0 else { return 0 }
        let chunkSize = 4096
        var buffer = [unichar](repeating: 0, count: min(count, chunkSize))
        var offset = 0
        var total = 0
        while offset < count {
            let len = min(chunkSize, count - offset)
            nsString.getCharacters(&buffer, range: NSRange(location: offset, length: len))
            for idx in 0..<len where buffer[idx] == 0x000A {
                total += 1
            }
            offset += len
        }
        return total
    }
}

public enum SourceHighlightMode: Equatable, Sendable {
    case full
    case visibleWindow
    case skipLongLine
}

private struct HighlightedTokenRange: Sendable {
    let range: NSRange
    let kind: SyntaxTokenKind
}

/// Native AppKit monospaced source editor with line-number ruler, target-line highlight,
/// IME-safe typing, full Undo/Redo, background Rust syntax highlighting (via temporary attributes
/// so undo history stays clean), and `Cmd+S` save dispatch.
public struct SourceEditorTextView: NSViewRepresentable {
    public nonisolated static let codeLineSpacing: CGFloat = ChromeMetrics.codeLineSpacing
    public nonisolated static let fullHighlightMaxBytes: Int = 512 * 1024
    public nonisolated static let maxSingleLineBytes: Int = 16 * 1024
    private nonisolated static let visibleWindowBufferLines: Int = 60
    private nonisolated static let visibleWindowMaxUTF16Length: Int = 64 * 1024

    public nonisolated static func highlightMode(for source: String) -> SourceHighlightMode {
        let utf8Count = source.utf8.count
        if utf8Count <= maxSingleLineBytes {
            return .full
        }
        var currentLineBytes = 0
        for byte in source.utf8 {
            if byte == 0x0A {
                currentLineBytes = 0
            } else {
                currentLineBytes += 1
                if currentLineBytes > maxSingleLineBytes {
                    return .skipLongLine
                }
            }
        }
        return utf8Count > fullHighlightMaxBytes ? .visibleWindow : .full
    }

    @Binding var text: String
    let language: String?
    let highlightedLine: Int?
    let documentLoadToken: UUID
    let scrollRequestCounter: Int
    let dark: Bool
    let increasedContrast: Bool
    let draftRevision: UInt64?
    let onEditorTextChange: ((String, Int) -> UInt64)?
    let onCompositionChanged: (UUID, Bool) -> Void
    let onSave: () -> Void

    public init(
        text: Binding<String>,
        language: String?,
        highlightedLine: Int?,
        documentLoadToken: UUID,
        scrollRequestCounter: Int,
        dark: Bool,
        increasedContrast: Bool,
        draftRevision: UInt64? = nil,
        onEditorTextChange: ((String, Int) -> UInt64)? = nil,
        onCompositionChanged: @escaping (UUID, Bool) -> Void = { _, _ in },
        onSave: @escaping () -> Void
    ) {
        self._text = text
        self.language = language
        self.highlightedLine = highlightedLine
        self.documentLoadToken = documentLoadToken
        self.scrollRequestCounter = scrollRequestCounter
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.draftRevision = draftRevision
        self.onEditorTextChange = onEditorTextChange
        self.onCompositionChanged = onCompositionChanged
        self.onSave = onSave
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    public func makeNSView(context: Context) -> NSView {
        let container = NSView()

        let scrollView = NSScrollView()
        scrollView.translatesAutoresizingMaskIntoConstraints = false
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = true
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = false
        scrollView.contentView.drawsBackground = false
        scrollView.contentView.postsBoundsChangedNotifications = true
        scrollView.focusRingType = .none

        let textView = SourceEditorNSTextView()
        textView.delegate = context.coordinator
        textView.focusRingType = .none
        textView.isEditable = true
        textView.isSelectable = true
        textView.isRichText = false
        textView.importsGraphics = false
        textView.allowsUndo = true
        textView.usesFindBar = true
        textView.isIncrementalSearchingEnabled = true
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.isContinuousSpellCheckingEnabled = false
        textView.isGrammarCheckingEnabled = false
        textView.drawsBackground = false
        let monoFont = NSFont.monospacedSystemFont(ofSize: 12.0, weight: .regular)
        let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
        let paragraphStyle = Self.makeCodeParagraphStyle()
        textView.font = monoFont
        textView.textColor = palette.bodyText
        textView.defaultParagraphStyle = paragraphStyle
        textView.typingAttributes = [
            .font: monoFont,
            .foregroundColor: palette.bodyText,
            .paragraphStyle: paragraphStyle,
        ]
        textView.insertionPointColor = NSColor.controlAccentColor
        textView.textContainerInset = NSSize(width: 8, height: 10)
        textView.isHorizontallyResizable = true
        textView.isVerticallyResizable = true
        textView.autoresizingMask = [.width]
        textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        textView.minSize = NSSize(width: 0, height: 0)
        textView.textContainer?.widthTracksTextView = false
        textView.textContainer?.containerSize = NSSize(
            width: CGFloat.greatestFiniteMagnitude,
            height: CGFloat.greatestFiniteMagnitude
        )
        textView.textContainer?.lineFragmentPadding = 4
        textView.setTextResettingLineIndex(text)
        Self.applyParagraphStyle(to: textView)
        textView.highlightedLine = highlightedLine
        textView.darkTheme = dark
        textView.setAccessibilityLabel(L10n.string("inspector.editor.accessibility_label"))
        textView.setAccessibilityIdentifier("inspector-source-editor")
        textView.onMarkedTextChanged = { [weak coordinator = context.coordinator] in
            coordinator?.syncComposition()
        }
        textView.onSaveShortcut = { [weak coordinator = context.coordinator] in
            coordinator?.triggerSave()
        }

        scrollView.documentView = textView

        let gutter = LineNumberRulerView(scrollView: scrollView, textView: textView)
        gutter.translatesAutoresizingMaskIntoConstraints = false
        gutter.darkTheme = dark
        gutter.increasedContrast = increasedContrast
        gutter.highlightedLine = highlightedLine

        container.addSubview(gutter)
        container.addSubview(scrollView)
        NSLayoutConstraint.activate([
            gutter.leadingAnchor.constraint(equalTo: container.leadingAnchor),
            gutter.topAnchor.constraint(equalTo: container.topAnchor),
            gutter.bottomAnchor.constraint(equalTo: container.bottomAnchor),
            gutter.widthAnchor.constraint(equalToConstant: LineNumberRulerView.gutterWidth),

            scrollView.leadingAnchor.constraint(equalTo: gutter.trailingAnchor),
            scrollView.trailingAnchor.constraint(equalTo: container.trailingAnchor),
            scrollView.topAnchor.constraint(equalTo: container.topAnchor),
            scrollView.bottomAnchor.constraint(equalTo: container.bottomAnchor),
        ])

        context.coordinator.textView = textView
        context.coordinator.scrollView = scrollView
        context.coordinator.rulerView = gutter
        context.coordinator.installScrollObserver(on: scrollView)
        context.coordinator.scheduleSyntaxHighlighting(debounceMs: 0)
        context.coordinator.scrollToHighlightedLineIfNeeded(force: true)
        return container
    }

    public func updateNSView(_ container: NSView, context: Context) {
        let coordinator = context.coordinator
        let themeChanged = coordinator.lastDark != dark || coordinator.lastIncreasedContrast != increasedContrast
        let langChanged = coordinator.lastLanguage != language
        let loadChanged = coordinator.lastLoadToken != documentLoadToken
        let scrollChanged = coordinator.lastScrollCounter != scrollRequestCounter
        let lineChanged = coordinator.lastHighlightedLine != highlightedLine

        coordinator.parent = self
        guard let textView = coordinator.textView else { return }

        if themeChanged {
            coordinator.lastDark = dark
            coordinator.lastIncreasedContrast = increasedContrast
            let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
            textView.textColor = palette.bodyText
            var typing = textView.typingAttributes
            typing[.foregroundColor] = palette.bodyText
            typing[.paragraphStyle] = Self.makeCodeParagraphStyle()
            textView.typingAttributes = typing
            textView.darkTheme = dark
            coordinator.rulerView?.darkTheme = dark
            coordinator.rulerView?.increasedContrast = increasedContrast
        }

        if lineChanged {
            coordinator.lastHighlightedLine = highlightedLine
            textView.highlightedLine = highlightedLine
            coordinator.rulerView?.highlightedLine = highlightedLine
            textView.needsDisplay = true
            coordinator.rulerView?.needsDisplay = true
        }

        if loadChanged {
            coordinator.lastLoadToken = documentLoadToken
            coordinator.lastLanguage = language
            coordinator.clearEditorSyncMarkers()
            coordinator.isProgrammaticUpdate = true
            textView.unmarkText()
            textView.setTextResettingLineIndex(text)
            Self.applyParagraphStyle(to: textView)
            coordinator.editorUndoManager.removeAllActions()
            coordinator.wasComposing = false
            coordinator.isProgrammaticUpdate = false
            coordinator.scheduleSyntaxHighlighting(debounceMs: 0)
            coordinator.rulerView?.needsDisplay = true
        } else if !textView.hasMarkedText() {
            let needsExternalSync: Bool
            if let rev = draftRevision, rev == coordinator.lastEditorCommittedRevision {
                needsExternalSync = false
            } else if draftRevision == nil, coordinator.matchesLastEmittedText(text) {
                needsExternalSync = false
            } else {
                needsExternalSync = textView.string != text
            }
            if needsExternalSync {
                coordinator.clearEditorSyncMarkers()
                coordinator.isProgrammaticUpdate = true
                let savedSelection = textView.selectedRange()
                textView.setTextResettingLineIndex(text)
                Self.applyParagraphStyle(to: textView)
                let maxLoc = (text as NSString).length
                let clamped = NSRange(location: min(savedSelection.location, maxLoc), length: 0)
                textView.setSelectedRange(clamped)
                coordinator.isProgrammaticUpdate = false
                coordinator.scheduleSyntaxHighlighting(debounceMs: 0)
                coordinator.rulerView?.needsDisplay = true
            } else if themeChanged || langChanged {
                coordinator.lastLanguage = language
                coordinator.scheduleSyntaxHighlighting(debounceMs: 0)
                coordinator.rulerView?.needsDisplay = true
            }
        } else if themeChanged || langChanged {
            coordinator.lastLanguage = language
            coordinator.scheduleSyntaxHighlighting(debounceMs: 0)
            coordinator.rulerView?.needsDisplay = true
        }

        if scrollChanged || (loadChanged && highlightedLine != nil) {
            coordinator.lastScrollCounter = scrollRequestCounter
            coordinator.scrollToHighlightedLineIfNeeded(force: true)
        }
    }

    public static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
        coordinator.teardown()
        guard let textView = coordinator.textView else { return }
        textView.onMarkedTextChanged = nil
        textView.delegate = nil
        if coordinator.wasComposing {
            let token = coordinator.lastLoadToken
            let onCompositionChanged = coordinator.parent.onCompositionChanged
            DispatchQueue.main.async { onCompositionChanged(token, false) }
        }
    }

    private nonisolated static func makeCodeParagraphStyle() -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.lineSpacing = codeLineSpacing
        return style
    }

    private static func applyParagraphStyle(to textView: NSTextView) {
        let style = makeCodeParagraphStyle()
        textView.defaultParagraphStyle = style
        guard let storage = textView.textStorage, storage.length > 0 else { return }
        storage.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: storage.length))
    }

    @MainActor
    public final class Coordinator: NSObject, NSTextViewDelegate {
        let editorUndoManager = UndoManager()
        var wasComposing = false
        var parent: SourceEditorTextView
        weak var textView: SourceEditorNSTextView?
        weak var scrollView: NSScrollView?
        weak var rulerView: LineNumberRulerView?
        var lastLoadToken: UUID
        var lastScrollCounter: Int
        var lastHighlightedLine: Int?
        var lastLanguage: String?
        var lastDark: Bool
        var lastIncreasedContrast: Bool
        var isProgrammaticUpdate = false
        var lastEditorCommittedRevision: UInt64?
        private var lastEmittedStorageAddress: UInt?
        private var lastEmittedUTF8Count: Int = -1
        private var highlightGeneration: UInt64 = 0
        private var highlightTask: Task<Void, Never>?
        private var activeHighlightMode: SourceHighlightMode = .full
        private var lastHighlightedWindowRange: NSRange?
        private nonisolated(unsafe) var scrollBoundsObserver: NSObjectProtocol?

        init(parent: SourceEditorTextView) {
            self.parent = parent
            self.lastLoadToken = parent.documentLoadToken
            self.lastScrollCounter = parent.scrollRequestCounter
            self.lastHighlightedLine = parent.highlightedLine
            self.lastLanguage = parent.language
            self.lastDark = parent.dark
            self.lastIncreasedContrast = parent.increasedContrast
        }

        deinit {
            highlightTask?.cancel()
            if let scrollBoundsObserver {
                NotificationCenter.default.removeObserver(scrollBoundsObserver)
            }
        }

        func teardown() {
            highlightGeneration &+= 1
            highlightTask?.cancel()
            highlightTask = nil
            if let scrollBoundsObserver {
                NotificationCenter.default.removeObserver(scrollBoundsObserver)
                self.scrollBoundsObserver = nil
            }
        }

        func installScrollObserver(on scrollView: NSScrollView) {
            if let scrollBoundsObserver {
                NotificationCenter.default.removeObserver(scrollBoundsObserver)
                self.scrollBoundsObserver = nil
            }
            scrollBoundsObserver = NotificationCenter.default.addObserver(
                forName: NSView.boundsDidChangeNotification,
                object: scrollView.contentView,
                queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, self.activeHighlightMode == .visibleWindow else { return }
                    self.scheduleSyntaxHighlighting(debounceMs: 60)
                }
            }
        }

        func clearEditorSyncMarkers() {
            lastEditorCommittedRevision = nil
            lastEmittedStorageAddress = nil
            lastEmittedUTF8Count = -1
        }

        func matchesLastEmittedText(_ candidate: String) -> Bool {
            guard let expectedAddress = lastEmittedStorageAddress,
                  candidate.utf8.count == lastEmittedUTF8Count else {
                return false
            }
            let currentAddress = candidate.utf8.withContiguousStorageIfAvailable { buffer -> UInt? in
                buffer.baseAddress.map { UInt(bitPattern: $0) }
            } ?? nil
            return currentAddress == expectedAddress
        }

        private func commitEditorTextToParent(_ textView: SourceEditorNSTextView) {
            let current = textView.string
            if let onEditorTextChange = parent.onEditorTextChange {
                lastEditorCommittedRevision = onEditorTextChange(current, textView.lineOffsetIndex.lfLineCount)
                lastEmittedStorageAddress = nil
                lastEmittedUTF8Count = -1
            } else {
                lastEditorCommittedRevision = nil
                lastEmittedUTF8Count = current.utf8.count
                lastEmittedStorageAddress = current.utf8.withContiguousStorageIfAvailable { buffer -> UInt? in
                    buffer.baseAddress.map { UInt(bitPattern: $0) }
                } ?? nil
                parent.text = current
            }
        }

        public func undoManager(for view: NSTextView) -> UndoManager? {
            editorUndoManager
        }

        func syncComposition() {
            guard !isProgrammaticUpdate, let textView else { return }
            let marked = textView.hasMarkedText()
            guard marked != wasComposing else { return }
            wasComposing = marked
            if !marked {
                commitEditorTextToParent(textView)
            }
            parent.onCompositionChanged(lastLoadToken, marked)
        }

        public func textDidChange(_ notification: Notification) {
            guard !isProgrammaticUpdate, let textView else { return }
            syncComposition()
            if !textView.hasMarkedText() {
                commitEditorTextToParent(textView)
            }
            rulerView?.needsDisplay = true
            scheduleSyntaxHighlighting(debounceMs: 120)
        }

        func triggerSave() {
            guard let textView, !textView.hasMarkedText() else { return }
            if let rev = parent.draftRevision, rev == lastEditorCommittedRevision {
                // Already synced with FileInspectorStore.
            } else if parent.text != textView.string {
                commitEditorTextToParent(textView)
            }
            parent.onSave()
        }

        func scheduleSyntaxHighlighting(debounceMs: Int) {
            highlightGeneration &+= 1
            let generation = highlightGeneration
            highlightTask?.cancel()
            highlightTask = nil

            guard let textView, let layoutManager = textView.layoutManager else { return }
            let nsText = textView.string as NSString
            let nsLen = nsText.length
            guard nsLen > 0, let lang = parent.language, !lang.isEmpty else {
                activeHighlightMode = .full
                lastHighlightedWindowRange = nil
                if nsLen > 0 {
                    layoutManager.removeTemporaryAttribute(
                        .foregroundColor,
                        forCharacterRange: NSRange(location: 0, length: nsLen)
                    )
                }
                textView.needsDisplay = true
                return
            }

            let source = textView.string
            let dark = parent.dark
            let increasedContrast = parent.increasedContrast

            // Large files (> 512 KB) use a visible-line slice so we never scan or apply millions
            // of temporary attributes on the main thread.
            let byteCount = source.utf8.count
            if byteCount > SourceEditorTextView.fullHighlightMaxBytes {
                activeHighlightMode = .visibleWindow
                guard let windowRange = computeVisibleHighlightRange(for: textView) else { return }
                let slice = nsText.substring(with: windowRange)
                highlightTask = Task { @MainActor [weak self] in
                    if debounceMs > 0 {
                        try? await Task.sleep(for: .milliseconds(debounceMs))
                    }
                    guard let self, !Task.isCancelled, self.highlightGeneration == generation else { return }
                    let result: [HighlightedTokenRange]? = await Task.detached(priority: .utility) {
                        guard SourceEditorTextView.highlightMode(for: slice) != .skipLongLine else {
                            return nil
                        }
                        let tokens = highlightSyntax(language: lang, source: slice)
                        guard !tokens.isEmpty else { return [] }
                        let mapper = ScalarUTF16Mapper(slice)
                        var mapped: [HighlightedTokenRange] = []
                        mapped.reserveCapacity(tokens.count)
                        for token in tokens {
                            guard let localRange = mapper.nsRange(
                                scalarStart: Int(token.start),
                                scalarEnd: Int(token.end)
                            ) else { continue }
                            mapped.append(HighlightedTokenRange(
                                range: NSRange(
                                    location: windowRange.location + localRange.location,
                                    length: localRange.length
                                ),
                                kind: token.kind
                            ))
                        }
                        return mapped
                    }.value
                    guard !Task.isCancelled,
                          self.highlightGeneration == generation,
                          let currentTextView = self.textView,
                          let currentLayout = currentTextView.layoutManager else { return }
                    let currentLen = (currentTextView.string as NSString).length
                    guard currentLen == nsLen, NSMaxRange(windowRange) <= currentLen else { return }
                    if let previous = self.lastHighlightedWindowRange, NSMaxRange(previous) <= currentLen {
                        currentLayout.removeTemporaryAttribute(.foregroundColor, forCharacterRange: previous)
                    }
                    currentLayout.removeTemporaryAttribute(.foregroundColor, forCharacterRange: windowRange)
                    guard let mapped = result else {
                        self.lastHighlightedWindowRange = nil
                        currentTextView.needsDisplay = true
                        return
                    }
                    let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
                    for item in mapped where NSMaxRange(item.range) <= currentLen {
                        currentLayout.addTemporaryAttribute(
                            .foregroundColor,
                            value: palette.nsColor(for: item.kind),
                            forCharacterRange: item.range
                        )
                    }
                    self.lastHighlightedWindowRange = windowRange
                    currentTextView.needsDisplay = true
                }
                return
            }

            activeHighlightMode = .full
            highlightTask = Task { @MainActor [weak self] in
                if debounceMs > 0 {
                    try? await Task.sleep(for: .milliseconds(debounceMs))
                }
                guard let self, !Task.isCancelled, self.highlightGeneration == generation else { return }
                let outcome: (mode: SourceHighlightMode, spans: [HighlightedTokenRange]) =
                    await Task.detached(priority: .utility) {
                        let mode = SourceEditorTextView.highlightMode(for: source)
                        guard mode == .full else { return (mode, []) }
                        let tokens = highlightSyntax(language: lang, source: source)
                        guard !tokens.isEmpty else { return (.full, []) }
                        let mapper = ScalarUTF16Mapper(source)
                        var mapped: [HighlightedTokenRange] = []
                        mapped.reserveCapacity(tokens.count)
                        for token in tokens {
                            guard let range = mapper.nsRange(
                                scalarStart: Int(token.start),
                                scalarEnd: Int(token.end)
                            ) else { continue }
                            mapped.append(HighlightedTokenRange(range: range, kind: token.kind))
                        }
                        return (.full, mapped)
                    }.value
                guard !Task.isCancelled,
                      self.highlightGeneration == generation,
                      let currentTextView = self.textView,
                      let currentLayout = currentTextView.layoutManager else { return }
                let currentLen = (currentTextView.string as NSString).length
                guard currentLen == nsLen else { return }
                self.activeHighlightMode = outcome.mode
                self.lastHighlightedWindowRange = nil
                let fullRange = NSRange(location: 0, length: currentLen)
                currentLayout.removeTemporaryAttribute(.foregroundColor, forCharacterRange: fullRange)
                if outcome.mode == .full && !outcome.spans.isEmpty {
                    let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
                    for item in outcome.spans where NSMaxRange(item.range) <= currentLen {
                        currentLayout.addTemporaryAttribute(
                            .foregroundColor,
                            value: palette.nsColor(for: item.kind),
                            forCharacterRange: item.range
                        )
                    }
                }
                currentTextView.needsDisplay = true
            }
        }

        private func computeVisibleHighlightRange(for textView: SourceEditorNSTextView) -> NSRange? {
            guard let layoutManager = textView.layoutManager,
                  let container = textView.textContainer else { return nil }
            let totalLen = (textView.string as NSString).length
            guard totalLen > 0 else { return nil }
            let index = textView.lineOffsetIndex
            let visibleRect = textView.visibleRect
            let originY = textView.textContainerOrigin.y
            let queryRect = NSRect(
                x: 0,
                y: max(0, visibleRect.minY - originY),
                width: max(1, visibleRect.maxX),
                height: max(200, visibleRect.height)
            )
            let visibleGlyphs = layoutManager.glyphRange(forBoundingRect: queryRect, in: container)
            let firstChar: Int
            let lastChar: Int
            if visibleGlyphs.location != NSNotFound {
                let charRange = layoutManager.characterRange(forGlyphRange: visibleGlyphs, actualGlyphRange: nil)
                firstChar = min(charRange.location, totalLen)
                lastChar = min(NSMaxRange(charRange), totalLen)
            } else {
                firstChar = 0
                lastChar = min(totalLen, SourceEditorTextView.visibleWindowMaxUTF16Length)
            }
            let startLine = max(1, index.lineNumber(forUTF16Offset: firstChar) - SourceEditorTextView.visibleWindowBufferLines)
            let endLine = min(index.lineCount, index.lineNumber(forUTF16Offset: lastChar) + SourceEditorTextView.visibleWindowBufferLines)
            let startLoc = index.utf16Range(forLine: startLine)?.location ?? 0
            let endRange = index.utf16Range(forLine: endLine)
            let endLoc = min(totalLen, endRange.map { NSMaxRange($0) } ?? totalLen)
            let cappedLen = min(max(0, endLoc - startLoc), SourceEditorTextView.visibleWindowMaxUTF16Length)
            guard cappedLen > 0 else { return nil }
            return NSRange(location: startLoc, length: cappedLen)
        }

        func scrollToHighlightedLineIfNeeded(force: Bool) {
            guard force, let targetLine = parent.highlightedLine, targetLine > 0,
                  let textView else { return }
            let nsText = textView.string as NSString
            guard nsText.length > 0 else { return }
            let index = textView.lineOffsetIndex
            let clampedLine = min(targetLine, index.lineCount)
            let lineLoc = index.utf16Range(forLine: clampedLine)?.location ?? 0
            let targetStartRange = NSRange(location: min(lineLoc, nsText.length), length: 0)
            DispatchQueue.main.async { [weak textView, weak scrollView, weak rulerView] in
                guard let textView else { return }
                textView.scrollRangeToVisible(targetStartRange)
                if let scrollView {
                    let clipView = scrollView.contentView
                    if clipView.bounds.origin.x != 0 {
                        clipView.scroll(to: NSPoint(x: 0, y: clipView.bounds.origin.y))
                        scrollView.reflectScrolledClipView(clipView)
                    }
                }
                textView.needsDisplay = true
                rulerView?.needsDisplay = true
            }
        }
    }
}

/// Custom editable `NSTextView` with `LineOffsetIndex`-backed target-line highlight band
/// and `Cmd+S` save key handling.
public final class SourceEditorNSTextView: NSTextView {
    public var highlightedLine: Int?
    public var darkTheme: Bool = false
    public var onSaveShortcut: (() -> Void)?
    var onMarkedTextChanged: (() -> Void)?
    public private(set) var lineOffsetIndex = LineOffsetIndex("")
    private var suppressIncrementalIndexUpdates = false
    private nonisolated(unsafe) var storageEditingObserver: NSObjectProtocol?

    public override init(frame frameRect: NSRect, textContainer container: NSTextContainer?) {
        super.init(frame: frameRect, textContainer: container)
        installStorageObserver()
    }

    public override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        installStorageObserver()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        installStorageObserver()
    }

    deinit {
        if let storageEditingObserver {
            NotificationCenter.default.removeObserver(storageEditingObserver)
        }
    }

    private func installStorageObserver() {
        guard storageEditingObserver == nil, let storage = textStorage else { return }
        storageEditingObserver = NotificationCenter.default.addObserver(
            forName: NSTextStorage.didProcessEditingNotification,
            object: storage,
            queue: nil
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self,
                      !self.suppressIncrementalIndexUpdates,
                      let editedStorage = self.textStorage,
                      editedStorage.editedMask.contains(.editedCharacters) else { return }
                self.lineOffsetIndex.applyEdit(
                    in: editedStorage.string as NSString,
                    editedRange: editedStorage.editedRange,
                    changeInLength: editedStorage.changeInLength
                )
            }
        }
    }

    func setTextResettingLineIndex(_ newText: String) {
        suppressIncrementalIndexUpdates = true
        self.string = newText
        self.lineOffsetIndex = LineOffsetIndex(newText)
        suppressIncrementalIndexUpdates = false
    }

    public override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
        onMarkedTextChanged?()
    }

    public override func unmarkText() {
        super.unmarkText()
        onMarkedTextChanged?()
    }

    public override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown,
           window?.firstResponder === self {
            let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
            if mods == [.command],
               event.charactersIgnoringModifiers?.lowercased() == "s" {
                onSaveShortcut?()
                return true
            }
        }
        return super.performKeyEquivalent(with: event)
    }

    public override func drawBackground(in rect: NSRect) {
        super.drawBackground(in: rect)
        guard let targetLine = highlightedLine, targetLine > 0,
              let layoutManager, let textContainer else { return }
        let nsText = string as NSString
        guard nsText.length > 0 else { return }

        guard let charRange = lineOffsetIndex.utf16Range(forLine: targetLine),
              charRange.location < nsText.length,
              charRange.length > 0 else { return }
        let glyphRange = layoutManager.glyphRange(forCharacterRange: charRange, actualCharacterRange: nil)
        guard glyphRange.location != NSNotFound else { return }
        var lineRect = layoutManager.boundingRect(forGlyphRange: glyphRange, in: textContainer)
        lineRect.origin.x = 0
        lineRect.origin.y += textContainerOrigin.y
        lineRect.size.width = max(bounds.width, visibleRect.width)
        guard lineRect.intersects(rect) else { return }

        let highlightColor = NSColor.controlAccentColor.withAlphaComponent(darkTheme ? 0.19 : 0.11)
        highlightColor.setFill()
        lineRect.fill()
    }
}

/// Dedicated side-by-side line-number gutter synchronized with `SourceEditorTextView`'s `NSScrollView`.
/// Placed adjacent to `NSScrollView` rather than as an overlaid `NSRulerView` so column 0 is never obscured.
public final class LineNumberRulerView: NSView {
    public static let gutterWidth: CGFloat = 44

    private weak var textView: NSTextView?
    public var highlightedLine: Int?
    public var darkTheme: Bool = false
    public var increasedContrast: Bool = false

    public override var isFlipped: Bool { true }

    public init(scrollView: NSScrollView, textView: NSTextView) {
        self.textView = textView
        super.init(frame: .zero)
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleContentChanged(_:)),
            name: NSText.didChangeNotification,
            object: textView
        )
        NotificationCenter.default.addObserver(
            self,
            selector: #selector(handleContentChanged(_:)),
            name: NSView.boundsDidChangeNotification,
            object: scrollView.contentView
        )
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
    }

    @objc private func handleContentChanged(_ notification: Notification) {
        needsDisplay = true
    }

    public override func draw(_ dirtyRect: NSRect) {
        guard let textView,
              let layoutManager = textView.layoutManager,
              let container = textView.textContainer else { return }

        // Subtle right hairline seam separating gutter from editor text.
        let seamColor: NSColor = darkTheme
            ? NSColor.white.withAlphaComponent(increasedContrast ? 0.24 : 0.08)
            : NSColor(srgbRed: 0.059, green: 0.090, blue: 0.165, alpha: increasedContrast ? 0.22 : 0.08)
        seamColor.setFill()
        let seamWidth: CGFloat = increasedContrast ? 1.0 : 0.5
        NSRect(x: bounds.maxX - seamWidth, y: dirtyRect.minY, width: seamWidth, height: dirtyRect.height).fill()

        let nsText = textView.string as NSString
        let font = NSFont.monospacedDigitSystemFont(ofSize: 10.5, weight: .regular)
        let editorFont = textView.font ?? NSFont.monospacedSystemFont(ofSize: 12.0, weight: .regular)
        let textLineHeight = ceil(editorFont.ascender - editorFont.descender) + 2
        let normalColor = NSColor.tertiaryLabelColor
        let activeColor = NSColor.controlAccentColor

        let originY = textView.textContainerOrigin.y
        let visibleRect = textView.visibleRect
        let visibleTop = visibleRect.minY
        if nsText.length == 0 {
            drawLineNumber(1, y: originY - visibleTop, height: 16, font: font, color: highlightedLine == 1 ? activeColor : normalColor)
            return
        }

        let index: LineOffsetIndex
        if let sourceTextView = textView as? SourceEditorNSTextView,
           sourceTextView.lineOffsetIndex.utf16Length == nsText.length {
            index = sourceTextView.lineOffsetIndex
        } else {
            index = LineOffsetIndex(nsString: nsText)
        }

        let fullWidth = NSRect(
            x: 0, y: max(0, visibleTop - originY),
            width: max(bounds.width, visibleRect.maxX), height: visibleRect.height
        )
        let visibleGlyphRange = layoutManager.glyphRange(forBoundingRect: fullWidth, in: container)
        guard visibleGlyphRange.location != NSNotFound else { return }
        let firstChar = visibleGlyphRange.length == 0
            ? nsText.length : layoutManager.characterIndexForGlyph(at: visibleGlyphRange.location)
        var lineNumber = index.lineNumber(forUTF16Offset: firstChar)

        let visibleCharEnd = NSMaxRange(layoutManager.characterRange(forGlyphRange: visibleGlyphRange, actualGlyphRange: nil))
        while let lineRange = index.utf16Range(forLine: lineNumber),
              lineRange.location <= visibleCharEnd,
              lineRange.location < nsText.length {
            let glyphIndex = layoutManager.glyphIndexForCharacter(at: lineRange.location)
            var effectiveRange = NSRange(location: 0, length: 0)
            let lineRect = layoutManager.lineFragmentRect(forGlyphAt: glyphIndex, effectiveRange: &effectiveRange)
            let y = lineRect.minY + originY - visibleTop
            let isHighlighted = highlightedLine == lineNumber
            if isHighlighted {
                NSColor.controlAccentColor.withAlphaComponent(darkTheme ? 0.19 : 0.11).setFill()
                NSRect(x: 0, y: y, width: bounds.width - 1, height: lineRect.height).fill()
            }
            drawLineNumber(
                lineNumber,
                y: y,
                height: min(lineRect.height, textLineHeight),
                font: font,
                color: isHighlighted ? activeColor : normalColor
            )
            if lineRange.length == 0 { break }
            lineNumber += 1
        }

        // Draw trailing empty line number when text ends with a newline.
        if nsText.length > 0, nsText.character(at: nsText.length - 1) == 0x0A {
            let extra = layoutManager.extraLineFragmentRect
            if extra.height > 0 {
                let y = extra.minY + originY - visibleTop
                let trailingLine = index.lineCount
                let isHighlighted = highlightedLine == trailingLine
                drawLineNumber(
                    trailingLine,
                    y: y,
                    height: extra.height,
                    font: font,
                    color: isHighlighted ? activeColor : normalColor
                )
            }
        }
    }

    private func drawLineNumber(_ number: Int, y: CGFloat, height: CGFloat, font: NSFont, color: NSColor) {
        let str = "\(number)" as NSString
        let attrs: [NSAttributedString.Key: Any] = [
            .font: font,
            .foregroundColor: color,
        ]
        let size = str.size(withAttributes: attrs)
        let drawPoint = NSPoint(
            x: Self.gutterWidth - size.width - 9,
            y: y + max(0, (height - size.height) / 2)
        )
        str.draw(at: drawPoint, withAttributes: attrs)
    }
}
