import AppKit
import SwiftUI

/// Pure decision helper for AppKit composer key events (IME-safe Return & Shift+Return).
public enum ComposerKeyAction: Equatable, Sendable {
    case submit
    case insertNewline
    case cancelAttempt
    case passthrough

    public nonisolated static func decide(
        keyCode: UInt16,
        modifiers: NSEvent.ModifierFlags,
        hasMarkedText: Bool
    ) -> ComposerKeyAction {
        if hasMarkedText {
            return .passthrough
        }
        let cleanMods = modifiers.intersection([.shift, .control, .option, .command])
        if keyCode == 53 && cleanMods.isEmpty {
            return .cancelAttempt
        }
        let isReturn = keyCode == 36 || keyCode == 76
        if isReturn {
            if cleanMods == [.shift] {
                return .insertNewline
            }
            if cleanMods.isEmpty {
                return .submit
            }
        }
        return .passthrough
    }
}

/// Native AppKit multi-line text view for the docked hairline composer.
/// Supports 1–6 auto-sizing rows, IME-safe Return submission, Shift+Return newlines,
/// precision Escape cancellation, and Finder file path drag-and-drop.
public struct ChatComposerTextView: NSViewRepresentable {
    @Binding var text: String
    @Binding var isFocused: Bool
    @Binding var hasMarkedText: Bool
    @Binding var contentHeight: CGFloat
    let isEnabled: Bool
    let focusRequest: Int
    let onSubmit: () -> Void
    let onCancelAttempt: (NSWindow) -> Bool

    public init(
        text: Binding<String>,
        isFocused: Binding<Bool>,
        hasMarkedText: Binding<Bool>,
        contentHeight: Binding<CGFloat>,
        isEnabled: Bool,
        focusRequest: Int,
        onSubmit: @escaping () -> Void,
        onCancelAttempt: @escaping (NSWindow) -> Bool
    ) {
        self._text = text
        self._isFocused = isFocused
        self._hasMarkedText = hasMarkedText
        self._contentHeight = contentHeight
        self.isEnabled = isEnabled
        self.focusRequest = focusRequest
        self.onSubmit = onSubmit
        self.onCancelAttempt = onCancelAttempt
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    public func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = false
        scrollView.contentView.drawsBackground = false
        scrollView.focusRingType = .none

        let textView = ComposerNSTextView()
        textView.delegate = context.coordinator
        textView.focusRingType = .none
        textView.drawsBackground = false
        textView.isRichText = false
        textView.importsGraphics = false
        textView.allowsUndo = true
        textView.isEditable = isEnabled
        textView.isSelectable = true
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.font = NSFont.systemFont(ofSize: 13.5, weight: .regular)
        textView.textColor = NSColor.labelColor
        textView.insertionPointColor = NSColor.controlAccentColor
        textView.textContainerInset = NSSize(width: 2, height: 4)
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = true
        textView.autoresizingMask = [.width]
        textView.textContainer?.lineFragmentPadding = 2
        textView.textContainer?.widthTracksTextView = true
        textView.textContainer?.containerSize = NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude)
        textView.string = text
        textView.setAccessibilityLabel(L10n.string("chat.composer.accessibility_label"))
        textView.setAccessibilityIdentifier("chat-composer-input")

        textView.onFocusChanged = { [weak coordinator = context.coordinator] focused in
            coordinator?.updateFocus(focused)
        }
        textView.onSubmitAttempt = { [weak coordinator = context.coordinator] in
            coordinator?.submit()
        }
        textView.onCancelAttempt = { [weak coordinator = context.coordinator] window in
            coordinator?.parent.onCancelAttempt(window) == true
        }
        textView.onMarkedTextChanged = { [weak coordinator = context.coordinator] marked in
            coordinator?.updateMarkedText(marked)
        }

        scrollView.documentView = textView
        context.coordinator.textView = textView
        context.coordinator.recalculateHeight()
        return scrollView
    }

    public func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let textView = context.coordinator.textView else { return }
        if textView.isEditable != isEnabled {
            textView.isEditable = isEnabled
        }
        if !textView.hasMarkedText() && textView.string != text {
            textView.string = text
            textView.setSelectedRange(NSRange(location: (text as NSString).length, length: 0))
            context.coordinator.recalculateHeight()
        }
        if context.coordinator.lastFocusRequest != focusRequest {
            context.coordinator.lastFocusRequest = focusRequest
            DispatchQueue.main.async { [weak textView] in
                guard let textView, textView.isEditable, let window = textView.window else { return }
                window.makeFirstResponder(textView)
            }
        }
    }

    @MainActor
    public final class Coordinator: NSObject, NSTextViewDelegate {
        let editorUndoManager = UndoManager()

        public func undoManager(for view: NSTextView) -> UndoManager? {
            editorUndoManager
        }

        var parent: ChatComposerTextView
        weak var textView: ComposerNSTextView?
        var lastFocusRequest: Int

        init(parent: ChatComposerTextView) {
            self.parent = parent
            self.lastFocusRequest = parent.focusRequest
        }

        public func textDidChange(_ notification: Notification) {
            guard let textView else { return }
            let marked = textView.hasMarkedText()
            if parent.hasMarkedText != marked {
                parent.hasMarkedText = marked
            }
            if !marked {
                parent.text = textView.string
            }
            recalculateHeight()
        }

        func updateMarkedText(_ marked: Bool) {
            if parent.hasMarkedText != marked {
                parent.hasMarkedText = marked
            }
        }

        func updateFocus(_ focused: Bool) {
            if parent.isFocused != focused {
                parent.isFocused = focused
            }
        }

        func submit() {
            guard let textView, textView.isEditable, !textView.hasMarkedText() else { return }
            parent.text = textView.string
            parent.onSubmit()
        }

        func recalculateHeight() {
            guard let textView,
                  let layoutManager = textView.layoutManager,
                  let container = textView.textContainer else {
                return
            }
            layoutManager.ensureLayout(for: container)
            let used = layoutManager.usedRect(for: container).height
            let inset = textView.textContainerInset.height * 2
            let target = min(max(ceil(used + inset), 30), 116)
            if abs(parent.contentHeight - target) > 0.5 {
                DispatchQueue.main.async { [weak self] in
                    self?.parent.contentHeight = target
                }
            }
        }
    }
}

@MainActor
enum ComposerPasteboard {
    enum Content: Equatable {
        case paths(String)
        case text(String)
    }

    static func read(_ pasteboard: NSPasteboard, temporaryDirectory: URL) -> Content? {
        if let paths = filePaths(pasteboard) { return .paths(paths) }
        if let text = pasteboard.string(forType: .string) { return .text(text) }
        for type in [NSPasteboard.PasteboardType.png, .tiff] {
            if let data = pasteboard.data(forType: type),
               let url = try? saveImage(data, temporaryDirectory: temporaryDirectory) {
                return .paths(formatPath(url.path))
            }
        }
        if let rtf = pasteboard.data(forType: .rtf),
           let text = NSAttributedString(rtf: rtf, documentAttributes: nil) {
            return .text(text.string)
        }
        return nil
    }

    static func filePaths(_ pasteboard: NSPasteboard) -> String? {
        let urls = pasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL]
        guard let urls, !urls.isEmpty else { return nil }
        return urls.map { formatPath($0.path) }.joined(separator: " ")
    }

    private static func formatPath(_ path: String) -> String {
        guard path.contains(where: \.isWhitespace) || path.contains("\"") || path.contains("\\") else { return path }
        let escaped = path.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        return "\"\(escaped)\""
    }

    private static func saveImage(_ data: Data, temporaryDirectory: URL) throws -> URL {
        guard let image = NSBitmapImageRep(data: data),
              let png = image.representation(using: .png, properties: [:]) else {
            throw CocoaError(.fileReadCorruptFile)
        }
        let directory = temporaryDirectory.appending(path: "anulus-pasted-images", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(
            at: directory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700]
        )
        let timestamp = Int64(Date().timeIntervalSince1970 * 1000)
        let id = UUID().uuidString.prefix(12)
        let url = directory.appending(path: "pasted-\(timestamp)-\(id).png")
        let fd = open(url.path, O_WRONLY | O_CREAT | O_EXCL, 0o600)
        guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        do {
            try file.write(contentsOf: png)
            try file.close()
        } catch {
            try? FileManager.default.removeItem(at: url)
            throw error
        }
        return url
    }
}

public final class ComposerNSTextView: NSTextView {
    public var onFocusChanged: ((Bool) -> Void)?
    public var onSubmitAttempt: (() -> Void)?
    public var onCancelAttempt: ((NSWindow) -> Bool)?
    public var onMarkedTextChanged: ((Bool) -> Void)?

    public override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted { onFocusChanged?(true) }
        return accepted
    }

    public override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned { onFocusChanged?(false) }
        return resigned
    }

    public override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
        onMarkedTextChanged?(hasMarkedText())
    }

    public override func unmarkText() {
        super.unmarkText()
        onMarkedTextChanged?(hasMarkedText())
    }

    public override func keyDown(with event: NSEvent) {
        let action = ComposerKeyAction.decide(
            keyCode: event.keyCode,
            modifiers: event.modifierFlags,
            hasMarkedText: hasMarkedText()
        )
        switch action {
        case .cancelAttempt:
            if let window, onCancelAttempt?(window) == true {
                return
            }
        case .insertNewline:
            insertNewline(nil)
            return
        case .submit:
            onSubmitAttempt?()
            return
        case .passthrough:
            break
        }
        super.keyDown(with: event)
    }

    public override func paste(_ sender: Any?) {
        pasteAsPlainText(sender)
    }

    public override func pasteAsPlainText(_ sender: Any?) {
        guard isEditable else { return }
        if !insertPaste(from: .general, temporaryDirectory: FileManager.default.temporaryDirectory) {
            super.pasteAsPlainText(sender)
        }
    }

    @discardableResult
    func insertPaste(from pasteboard: NSPasteboard, temporaryDirectory: URL) -> Bool {
        guard isEditable, let content = ComposerPasteboard.read(pasteboard, temporaryDirectory: temporaryDirectory)
        else { return false }
        switch content {
        case let .paths(paths): insertPaths(paths)
        case let .text(text): insertText(text, replacementRange: selectedRange())
        }
        return true
    }

    private func insertPaths(_ paths: String) {
        let selection = selectedRange()
        guard selection.location != NSNotFound else { return }
        let prior = (string as NSString).substring(to: selection.location)
        let prefix = prior.last.map { $0.isWhitespace ? "" : " " } ?? ""
        insertText(prefix + paths, replacementRange: selection)
    }

    public override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
        guard isEditable else { return false }
        if let paths = ComposerPasteboard.filePaths(sender.draggingPasteboard) {
            insertPaths(paths)
            return true
        }
        return super.performDragOperation(sender)
    }
}
