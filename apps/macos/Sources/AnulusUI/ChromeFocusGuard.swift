import AppKit
import SwiftUI

/// Clears lingering AppKit focus rings from non-text window chrome controls (titlebar/toolbar items,
/// buttons, segmented controls, pop-up buttons, and steppers) after window activation, session switches,
/// or pointer clicks, while preserving real keyboard focus navigation (`Tab` / `⇧Tab` / `⌃` keys).
@MainActor
public final class ChromeFocusGuard {
    public enum Mode: Equatable, Sendable {
        case mainWindow
        case sheet
        case settings
    }

    private weak var window: NSWindow?
    public let mode: Mode
    private var observation: NSKeyValueObservation?
    private nonisolated(unsafe) var keyObserver: NSObjectProtocol?
    private var pending = false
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
        window.makeFirstResponder(nil)
    }

    public func firstResponderChanged(from old: NSResponder?) {
        guard let window,
              isGuardedChromeControl(window.firstResponder, of: window),
              !userNavigated(),
              !pending else {
            return
        }
        let previous = (old as? NSView).flatMap { view in
            view.window === window && !isGuardedChromeControl(view, of: window) ? view : nil
        }
        pending = true
        DispatchQueue.main.async { [weak self] in
            guard let self, let window = self.window else { return }
            self.pending = false
            guard self.isGuardedChromeControl(window.firstResponder, of: window),
                  !self.userNavigated() else {
                return
            }
            let target: NSView?
            switch self.mode {
            case .mainWindow:
                target = previous
            case .sheet, .settings:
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
            // Preserve genuine keyboard focus navigation (Tab / Shift+Tab and Control combos).
            return event.keyCode == 48 || event.modifierFlags.contains(.control)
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
        if view is NSButton || view is NSSegmentedControl || view is NSPopUpButton || view is NSStepper {
            return true
        }
        if let control = view as? NSControl, !(control is NSTextField) {
            return true
        }
        let className = NSStringFromClass(type(of: view))
        if className.contains("Button")
            || className.contains("Segmented")
            || className.contains("PopUp")
            || className.contains("HostingView") {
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

/// Mounts a `ChromeFocusGuard` onto its enclosing `NSWindow` off Core Animation commit.
public struct ChromeFocusGuardAnchor: NSViewRepresentable {
    public let mode: ChromeFocusGuard.Mode
    public var sweepTrigger: AnyHashable?

    public init(mode: ChromeFocusGuard.Mode, sweepTrigger: AnyHashable? = nil) {
        self.mode = mode
        self.sweepTrigger = sweepTrigger
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> AnchorView {
        let view = AnchorView()
        view.onWindowChanged = { [weak coordinator = context.coordinator] window in
            coordinator?.attach(to: window, mode: mode)
        }
        return view
    }

    public func updateNSView(_ view: AnchorView, context: Context) {
        view.onWindowChanged = { [weak coordinator = context.coordinator] window in
            coordinator?.attach(to: window, mode: mode)
        }
        if let window = view.window {
            context.coordinator.attach(to: window, mode: mode)
        }
        if context.coordinator.lastSweepTrigger != sweepTrigger {
            context.coordinator.lastSweepTrigger = sweepTrigger
            context.coordinator.sweep()
        }
    }

    public static func dismantleNSView(_ nsView: AnchorView, coordinator: Coordinator) {
        nsView.onWindowChanged = nil
        coordinator.detach()
    }

    public final class AnchorView: NSView {
        var onWindowChanged: ((NSWindow?) -> Void)?

        public override func hitTest(_ point: NSPoint) -> NSView? { nil }

        public override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            let currentWindow = window
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.onWindowChanged?(self.window ?? currentWindow)
            }
        }
    }

    @MainActor
    public final class Coordinator {
        private weak var guardedWindow: NSWindow?
        private var guardInstance: ChromeFocusGuard?
        var lastSweepTrigger: AnyHashable?

        func attach(to window: NSWindow?, mode: ChromeFocusGuard.Mode) {
            guard let window else {
                detach()
                return
            }
            if guardedWindow === window, guardInstance?.mode == mode {
                return
            }
            guardedWindow = window
            DispatchQueue.main.async { [weak self, weak window] in
                guard let self, let window, self.guardedWindow === window else { return }
                self.guardInstance = ChromeFocusGuard(window: window, mode: mode)
            }
        }

        func sweep() {
            guardInstance?.sweepIfNeeded()
        }

        func detach() {
            guardedWindow = nil
            guardInstance = nil
        }
    }
}
