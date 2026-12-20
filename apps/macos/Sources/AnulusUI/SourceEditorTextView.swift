import AnulusCore
import AppKit
import SwiftUI

/// Native AppKit monospaced source editor with line-number ruler, target-line highlight,
/// IME-safe typing, full Undo/Redo, debounced Rust syntax highlighting (via temporary attributes
/// so undo history stays clean), and `Cmd+S` save dispatch.
public struct SourceEditorTextView: NSViewRepresentable {
    public nonisolated static let codeLineSpacing: CGFloat = ChromeMetrics.codeLineSpacing

    @Binding var text: String
    let language: String?
    let highlightedLine: Int?
    let documentLoadToken: UUID
    let scrollRequestCounter: Int
    let dark: Bool
    let increasedContrast: Bool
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
        textView.string = text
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
        context.coordinator.applySyntaxHighlightingImmediate()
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
            coordinator.isProgrammaticUpdate = true
            textView.unmarkText()
            textView.string = text
            Self.applyParagraphStyle(to: textView)
            coordinator.editorUndoManager.removeAllActions()
            coordinator.wasComposing = false
            coordinator.isProgrammaticUpdate = false
            coordinator.applySyntaxHighlightingImmediate()
            coordinator.rulerView?.needsDisplay = true
        } else if !textView.hasMarkedText(), textView.string != text {
            coordinator.isProgrammaticUpdate = true
            let savedSelection = textView.selectedRange()
            textView.string = text
            Self.applyParagraphStyle(to: textView)
            let maxLoc = (text as NSString).length
            let clamped = NSRange(location: min(savedSelection.location, maxLoc), length: 0)
            textView.setSelectedRange(clamped)
            coordinator.isProgrammaticUpdate = false
            coordinator.applySyntaxHighlightingImmediate()
            coordinator.rulerView?.needsDisplay = true
        } else if themeChanged || langChanged {
            coordinator.lastLanguage = language
            coordinator.applySyntaxHighlightingImmediate()
            coordinator.rulerView?.needsDisplay = true
        }

        if scrollChanged || (loadChanged && highlightedLine != nil) {
            coordinator.lastScrollCounter = scrollRequestCounter
            coordinator.scrollToHighlightedLineIfNeeded(force: true)
        }
    }

    public static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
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
        private var highlightTask: Task<Void, Never>?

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
        }

        public func undoManager(for view: NSTextView) -> UndoManager? {
            editorUndoManager
        }

        func syncComposition() {
            guard !isProgrammaticUpdate, let textView else { return }
            let marked = textView.hasMarkedText()
            guard marked != wasComposing else { return }
            wasComposing = marked
            if !marked { parent.text = textView.string }
            parent.onCompositionChanged(lastLoadToken, marked)
        }

        public func textDidChange(_ notification: Notification) {
            guard !isProgrammaticUpdate, let textView else { return }
            syncComposition()
            if !textView.hasMarkedText() {
                parent.text = textView.string
            }
            rulerView?.needsDisplay = true
            scheduleDebouncedSyntaxHighlight()
        }

        func triggerSave() {
            guard let textView, !textView.hasMarkedText() else { return }
            if parent.text != textView.string {
                parent.text = textView.string
            }
            parent.onSave()
        }

        private func scheduleDebouncedSyntaxHighlight() {
            highlightTask?.cancel()
            highlightTask = Task { @MainActor [weak self] in
                try? await Task.sleep(for: .milliseconds(120))
                guard !Task.isCancelled else { return }
                self?.applySyntaxHighlightingImmediate()
            }
        }

        func applySyntaxHighlightingImmediate() {
            highlightTask?.cancel()
            guard let textView,
                  let layoutManager = textView.layoutManager else { return }
            let source = textView.string
            let nsLen = (source as NSString).length
            let fullRange = NSRange(location: 0, length: nsLen)
            let palette = MarkdownVisualPalette.forTheme(
                dark: parent.dark,
                increasedContrast: parent.increasedContrast
            )
            layoutManager.removeTemporaryAttribute(.foregroundColor, forCharacterRange: fullRange)
            guard nsLen > 0, let lang = parent.language, !lang.isEmpty else {
                textView.needsDisplay = true
                return
            }
            let tokens = highlightSyntax(language: lang, source: source)
            guard !tokens.isEmpty else { return }
            let mapper = ScalarUTF16Mapper(source)
            for token in tokens {
                guard let range = mapper.nsRange(scalarStart: Int(token.start), scalarEnd: Int(token.end)),
                      NSMaxRange(range) <= nsLen else { continue }
                layoutManager.addTemporaryAttribute(
                    .foregroundColor,
                    value: palette.nsColor(for: token.kind),
                    forCharacterRange: range
                )
            }
            textView.needsDisplay = true
        }

        func scrollToHighlightedLineIfNeeded(force: Bool) {
            guard force, let targetLine = parent.highlightedLine, targetLine > 0,
                  let textView else { return }
            let nsText = textView.string as NSString
            guard nsText.length > 0 else { return }
            var currentLine = 1
            var lineRange = NSRange(location: 0, length: 0)
            var index = 0
            while index <= nsText.length {
                lineRange = nsText.lineRange(for: NSRange(location: min(index, max(0, nsText.length - 1)), length: 0))
                if currentLine == targetLine {
                    break
                }
                let nextIndex = NSMaxRange(lineRange)
                if nextIndex <= index || nextIndex >= nsText.length {
                    break
                }
                index = nextIndex
                currentLine += 1
            }
            let targetStartRange = NSRange(location: lineRange.location, length: 0)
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

/// Custom editable `NSTextView` with target-line highlight band and `Cmd+S` save key handling.
public final class SourceEditorNSTextView: NSTextView {
    public var highlightedLine: Int?
    public var darkTheme: Bool = false
    public var onSaveShortcut: (() -> Void)?
    var onMarkedTextChanged: (() -> Void)?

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

        var currentLine = 1
        var index = 0
        var lineCharRange: NSRange?
        while index < nsText.length {
            let range = nsText.lineRange(for: NSRange(location: index, length: 0))
            if currentLine == targetLine {
                lineCharRange = range
                break
            }
            let next = NSMaxRange(range)
            if next <= index { break }
            index = next
            currentLine += 1
        }
        guard let charRange = lineCharRange else { return }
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

        let fullWidth = NSRect(
            x: 0, y: max(0, visibleTop - originY),
            width: max(bounds.width, visibleRect.maxX), height: visibleRect.height
        )
        let visibleGlyphRange = layoutManager.glyphRange(forBoundingRect: fullWidth, in: container)
        guard visibleGlyphRange.location != NSNotFound else { return }
        let firstChar = visibleGlyphRange.length == 0
            ? nsText.length : layoutManager.characterIndexForGlyph(at: visibleGlyphRange.location)
        // Count lines preceding the first visible character.
        var lineNumber = 1
        var scanIdx = 0
        while scanIdx < firstChar && scanIdx < nsText.length {
            let lineRange = nsText.lineRange(for: NSRange(location: scanIdx, length: 0))
            let next = NSMaxRange(lineRange)
            if next <= scanIdx { break }
            scanIdx = next
            lineNumber += 1
        }

        var charIndex = firstChar
        let visibleCharEnd = NSMaxRange(layoutManager.characterRange(forGlyphRange: visibleGlyphRange, actualGlyphRange: nil))
        while charIndex <= visibleCharEnd && charIndex < nsText.length {
            let lineRange = nsText.lineRange(for: NSRange(location: charIndex, length: 0))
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
            let next = NSMaxRange(lineRange)
            if next <= charIndex { break }
            charIndex = next
            lineNumber += 1
        }

        // Draw trailing empty line number when text ends with a newline.
        if nsText.length > 0, nsText.character(at: nsText.length - 1) == 0x0A {
            let extra = layoutManager.extraLineFragmentRect
            if extra.height > 0 {
                let y = extra.minY + originY - visibleTop
                let isHighlighted = highlightedLine == lineNumber
                drawLineNumber(
                    lineNumber,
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
