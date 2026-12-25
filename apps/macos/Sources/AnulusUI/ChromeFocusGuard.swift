import AppKit

/// Clears lingering AppKit focus rings from non-text window chrome controls (titlebar/toolbar items,
/// buttons, segmented controls, pop-up buttons, and steppers) after window activation, session switches,
/// or pointer clicks, while preserving real keyboard focus navigation (`Tab` / `⇧Tab` / arrows /
/// `Space` / `Return` / `⌃` keys) and interactive list/outline views (`NSOutlineView` / `NSTableView`).
@MainActor
public final class ChromeFocusGuard {
    public enum Mode: Equatable, Sendable {
        case mainWindow
        case sheet
        case settings
        case stats
    }

    private weak var window: NSWindow?
    public let mode: Mode
    private var observation: NSKeyValueObservation?
    private nonisolated(unsafe) var keyObserver: NSObjectProtocol?
    private weak var pendingResponder: NSResponder?
    private var pendingGeneration: UInt64 = 0
    private let currentEventProvider: () -> NSEvent?

    public init(
        window: NSWindow,
        mode: Mode = .mainWindow,
        currentEventProvider: @escaping () -> NSEvent? = { NSApp?.currentEvent }
    ) {
        self.window = window
        self.mode = mode
        self.currentEventProvider = currentEventProvider
        observation = window.observe(\.firstResponder, options: [.old, .new]) { [weak self] _, change in
            let old = change.oldValue ?? nil
            MainActor.assumeIsolated { self?.firstResponderChanged(from: old) }
        }
        keyObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.didBecomeKeyNotification,
            object: window,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.firstResponderChanged(from: nil) }
        }
        firstResponderChanged(from: nil)
        DispatchQueue.main.async { [weak self] in
            self?.firstResponderChanged(from: nil)
        }
    }

    deinit {
        observation?.invalidate()
        if let keyObserver {
            NotificationCenter.default.removeObserver(keyObserver)
        }
    }

    public func sweepIfNeeded() {
        clearChromeFocusImmediately()
        firstResponderChanged(from: nil)
        DispatchQueue.main.async { [weak self] in
            self?.clearChromeFocusImmediately()
            self?.firstResponderChanged(from: nil)
        }
    }

    public func clearChromeFocusImmediately() {
        guard let window,
              isGuardedChromeControl(window.firstResponder, of: window),
              !userNavigated() else {
            return
        }
        pendingResponder = nil
        pendingGeneration &+= 1
        window.makeFirstResponder(nil)
    }

    public func firstResponderChanged(from old: NSResponder?) {
        guard let window else { return }
        let currentResponder = window.firstResponder
        guard isGuardedChromeControl(currentResponder, of: window) else {
            pendingResponder = nil
            pendingGeneration &+= 1
            return
        }
        // Snapshot keyboard navigation synchronously while NSApp.currentEvent still reflects
        // the triggering keyDown event rather than a subsequent .mouseMoved on the next tick.
        if userNavigated() {
            pendingResponder = nil
            pendingGeneration &+= 1
            return
        }
        if pendingResponder === currentResponder {
            return
        }
        let previous = (old as? NSView).flatMap { view in
            view.window === window && !isGuardedChromeControl(view, of: window) ? view : nil
        }
        pendingResponder = currentResponder
        pendingGeneration &+= 1
        let generation = pendingGeneration
        DispatchQueue.main.async { [weak self, weak currentResponder] in
            guard let self, let window = self.window else { return }
            guard self.pendingGeneration == generation else { return }
            self.pendingResponder = nil
            guard let currentResponder,
                  window.firstResponder === currentResponder,
                  self.isGuardedChromeControl(currentResponder, of: window) else {
                return
            }
            let target: NSView?
            switch self.mode {
            case .mainWindow:
                target = previous
            case .sheet, .settings, .stats:
                target = nil
            }
            if !(target.map { window.makeFirstResponder($0) } ?? false) {
                window.makeFirstResponder(nil)
            }
        }
    }

    private func userNavigated() -> Bool {
        guard let event = currentEventProvider() else { return false }
        switch event.type {
        case .keyDown:
            return Self.isKeyboardNavigationKey(event)
        default:
            return false
        }
    }

    private nonisolated static func isKeyboardNavigationKey(_ event: NSEvent) -> Bool {
        if event.modifierFlags.contains(.control) {
            return true
        }
        switch event.keyCode {
        case 36, 76: // Return / Enter
            return true
        case 48: // Tab / Shift+Tab
            return true
        case 49: // Space
            return true
        case 123, 124, 125, 126: // Left / Right / Down / Up arrows
            return true
        default:
            return false
        }
    }

    public func isGuardedChromeControl(_ responder: NSResponder?, of window: NSWindow) -> Bool {
        if isInToolbarOrTitlebar(responder, of: window) {
            return true
        }
        return isGuardedNonTextControl(responder)
    }

    public func isInToolbarOrTitlebar(_ responder: NSResponder?, of window: NSWindow) -> Bool {
        guard let view = responder as? NSView, !Self.isTextInputView(view) else { return false }
        if window.toolbar?.items.contains(where: { item in
            item.view.map { view.isDescendant(of: $0) } ?? false
        }) == true {
            return true
        }
        var ancestor: NSView? = view
        while let current = ancestor {
            let className = NSStringFromClass(type(of: current))
            if Self.isToolbarOrTitlebarClassName(className) {
                return true
            }
            ancestor = current.superview
        }
        if let contentView = window.contentView,
           view !== contentView,
           !view.isDescendant(of: contentView) {
            return true
        }
        return false
    }

    public func isGuardedNonTextControl(_ responder: NSResponder?) -> Bool {
        guard let view = responder as? NSView, !Self.isTextInputView(view) else { return false }
        if view is NSTableView || view is NSOutlineView || view is NSBrowser {
            return false
        }
        if view is NSButton || view is NSSegmentedControl || view is NSPopUpButton || view is NSStepper {
            return true
        }
        let className = NSStringFromClass(type(of: view))
        if className.contains("Button")
            || className.contains("Segmented")
            || className.contains("PopUp")
            || className.contains("Stepper") {
            return true
        }
        return false
    }

    private static func isTextInputView(_ view: NSView) -> Bool {
        if view is NSTextView || view is NSTextField || view is NSSearchField || view is NSComboBox {
            return true
        }
        var current: NSView? = view.superview
        while let node = current {
            if node is NSTextView || node is NSTextField || node is NSSearchField || node is NSComboBox {
                return true
            }
            current = node.superview
        }
        return false
    }

    private static func isToolbarOrTitlebarClassName(_ className: String) -> Bool {
        className.contains("NSToolbar")
            || className.contains("NSTitlebar")
            || className.contains("ToolbarItem")
            || className.contains("ToolbarButton")
            || className.contains("ToolbarPlatter")
            || className.contains("TitlebarAccessory")
    }
}
