import AppKit
import SwiftUI

/// Pure decision inputs for Escape key turn-cancellation routing.
public struct EscapeRoutingContext: Equatable, Sendable {
    public let isUnmodifiedEscape: Bool
    public let hasMarkedText: Bool
    public let popoverPresented: Bool
    public let menuTracking: Bool
    public let hasAttachedSheet: Bool
    public let hasModalWindow: Bool
    public let hasBlockingChildWindow: Bool
    public let isWindowKey: Bool
    public let isExternalControlFocused: Bool
    public let isInsideChatPane: Bool
    public let canCancelTurn: Bool

    public init(
        isUnmodifiedEscape: Bool,
        hasMarkedText: Bool = false,
        popoverPresented: Bool = false,
        menuTracking: Bool = false,
        hasAttachedSheet: Bool = false,
        hasModalWindow: Bool = false,
        hasBlockingChildWindow: Bool = false,
        isWindowKey: Bool = true,
        isExternalControlFocused: Bool = false,
        isInsideChatPane: Bool = true,
        canCancelTurn: Bool = true
    ) {
        self.isUnmodifiedEscape = isUnmodifiedEscape
        self.hasMarkedText = hasMarkedText
        self.popoverPresented = popoverPresented
        self.menuTracking = menuTracking
        self.hasAttachedSheet = hasAttachedSheet
        self.hasModalWindow = hasModalWindow
        self.hasBlockingChildWindow = hasBlockingChildWindow
        self.isWindowKey = isWindowKey
        self.isExternalControlFocused = isExternalControlFocused
        self.isInsideChatPane = isInsideChatPane
        self.canCancelTurn = canCancelTurn
    }
}

/// Pure, unit-testable Escape cancellation gate preventing accidental turn interruption
/// during IME composition, open popovers/menus/sheets, or external input focus.
public enum EscapeRoutePolicy {
    public nonisolated static func isUnmodifiedEscape(
        keyCode: UInt16,
        modifiers: NSEvent.ModifierFlags
    ) -> Bool {
        keyCode == 53 && modifiers.intersection([.shift, .control, .option, .command]).isEmpty
    }

    public nonisolated static func shouldCancelTurn(_ context: EscapeRoutingContext) -> Bool {
        context.isUnmodifiedEscape
            && !context.hasMarkedText
            && !context.popoverPresented
            && !context.menuTracking
            && !context.hasAttachedSheet
            && !context.hasModalWindow
            && !context.hasBlockingChildWindow
            && context.isWindowKey
            && !context.isExternalControlFocused
            && context.isInsideChatPane
            && context.canCancelTurn
    }
}

/// Transparent non-hit-testing probe mounting the chat pane's precision Escape monitor.
private final class ChatEscapeAnchorView: NSView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

public struct ChatEscapeAnchor: NSViewRepresentable {
    let router: ChatEscapeRouter
    let store: AppStore

    public init(router: ChatEscapeRouter, store: AppStore) {
        self.router = router
        self.store = store
    }

    @MainActor
    public final class Coordinator {
        weak var router: ChatEscapeRouter?
    }

    public func makeCoordinator() -> Coordinator { Coordinator() }

    public func makeNSView(context: Context) -> NSView {
        let view = ChatEscapeAnchorView(frame: .zero)
        view.setAccessibilityElement(false)
        context.coordinator.router = router
        router.configure(store: store)
        router.install(in: view)
        return view
    }

    public func updateNSView(_ nsView: NSView, context: Context) {
        context.coordinator.router = router
        router.configure(store: store)
        router.install(in: nsView)
    }

    public static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) {
        coordinator.router?.uninstall(from: nsView)
    }
}

@MainActor
public final class ChatEscapeRouter: NSObject {
    private final class MonitorToken: @unchecked Sendable {
        let value: Any
        init(_ value: Any) {
            self.value = value
        }
    }

    private weak var store: AppStore?
    private weak var anchor: NSView?
    private nonisolated(unsafe) var eventMonitor: MonitorToken?
    private var trackingMenus: Set<ObjectIdentifier> = []

    public override init() {
        super.init()
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
        if let token = eventMonitor {
            eventMonitor = nil
            if Thread.isMainThread {
                NSEvent.removeMonitor(token.value)
            } else {
                DispatchQueue.main.async {
                    NSEvent.removeMonitor(token.value)
                }
            }
        }
    }

    public func configure(store: AppStore) {
        self.store = store
    }

    public func install(in anchor: NSView) {
        if let current = self.anchor, current !== anchor,
           current.window != nil, anchor.window == nil {
            return
        }
        if self.anchor === anchor, eventMonitor != nil { return }
        if eventMonitor != nil { uninstall() }
        self.anchor = anchor
        if let monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown, handler: { [weak self] event in
            self?.route(event) == true ? nil : event
        }) {
            eventMonitor = MonitorToken(monitor)
        }
        let notifications = NotificationCenter.default
        notifications.addObserver(
            self,
            selector: #selector(menuDidBeginTracking(_:)),
            name: NSMenu.didBeginTrackingNotification,
            object: nil
        )
        notifications.addObserver(
            self,
            selector: #selector(menuDidEndTracking(_:)),
            name: NSMenu.didEndTrackingNotification,
            object: nil
        )
    }

    public func uninstall() {
        if let token = eventMonitor {
            NSEvent.removeMonitor(token.value)
        }
        eventMonitor = nil
        anchor = nil
        NotificationCenter.default.removeObserver(self)
        trackingMenus.removeAll()
    }

    public func uninstall(from anchor: NSView) {
        guard self.anchor === anchor else { return }
        uninstall()
    }

    @objc private func menuDidBeginTracking(_ notification: Notification) {
        if let menu = notification.object as? NSMenu {
            trackingMenus.insert(ObjectIdentifier(menu))
        }
    }

    @objc private func menuDidEndTracking(_ notification: Notification) {
        if let menu = notification.object as? NSMenu {
            trackingMenus.remove(ObjectIdentifier(menu))
        }
    }

    public static func isBlockingChildWindow(_ child: NSWindow) -> Bool {
        guard child.isVisible else { return false }
        let className = NSStringFromClass(type(of: child))
        if className.contains("ToolbarFullScreen")
            || className.contains("ToolTip")
            || className.contains("TUINSWindow")
            || className.contains("TextInsertionIndicator") {
            return false
        }
        return true
    }

    private static func isExternalControl(_ view: NSView) -> Bool {
        if view is NSSearchField || view is NSTextField || view is SourceEditorNSTextView {
            return true
        }
        if let textView = view as? NSTextView,
           textView.isFieldEditor || textView.delegate is NSTextField {
            return true
        }
        return false
    }

    private static func visibleBoundsInWindow(for view: NSView) -> CGRect? {
        let clipped = view.bounds.intersection(view.visibleRect)
        guard !clipped.isNull, !clipped.isEmpty else { return nil }
        let rect = view.convert(clipped, to: nil).standardized
        guard rect.width > 0, rect.height > 0 else { return nil }
        return rect
    }

    private func belongsToChatPane(_ view: NSView, anchor: NSView) -> Bool {
        if view.isDescendant(of: anchor) { return true }
        guard view.window === anchor.window,
              !view.isHiddenOrHasHiddenAncestor,
              !anchor.isDescendant(of: view),
              let anchorInWindow = Self.visibleBoundsInWindow(for: anchor),
              let viewInWindow = Self.visibleBoundsInWindow(for: view) else {
            return false
        }
        return anchorInWindow.insetBy(dx: -2, dy: -2).contains(viewInWindow)
    }

    public func route(_ event: NSEvent) -> Bool {
        let unmodifiedEscape = EscapeRoutePolicy.isUnmodifiedEscape(
            keyCode: event.keyCode,
            modifiers: event.modifierFlags
        )
        guard unmodifiedEscape,
              let anchor,
              let window = anchor.window,
              event.window === window,
              let responder = window.firstResponder else {
            return false
        }
        if responder === window {
            return cancelIfAllowed(in: window, hasMarkedText: false, isExternalControl: false, isInsidePane: true)
        }
        guard let view = responder as? NSView else { return false }
        // ComposerNSTextView handles its own Esc directly inside keyDown to respect marked text accurately.
        if view is ComposerNSTextView { return false }
        let marked = (view as? NSTextView)?.hasMarkedText() == true
        let external = Self.isExternalControl(view)
        let inside = belongsToChatPane(view, anchor: anchor)
        return cancelIfAllowed(
            in: window,
            hasMarkedText: marked,
            isExternalControl: external,
            isInsidePane: inside
        )
    }

    public func cancelIfAllowed(
        in window: NSWindow,
        hasMarkedText: Bool = false,
        isExternalControl: Bool = false,
        isInsidePane: Bool = true
    ) -> Bool {
        guard let store, let anchor, anchor.window === window, !anchor.isHiddenOrHasHiddenAncestor else {
            return false
        }
        let context = EscapeRoutingContext(
            isUnmodifiedEscape: true,
            hasMarkedText: hasMarkedText,
            popoverPresented: store.anyOverlayPresented,
            menuTracking: !trackingMenus.isEmpty || RunLoop.current.currentMode == .eventTracking,
            hasAttachedSheet: window.attachedSheet != nil,
            hasModalWindow: NSApp.modalWindow != nil,
            hasBlockingChildWindow: window.childWindows?.contains(where: Self.isBlockingChildWindow) == true,
            isWindowKey: window.isKeyWindow,
            isExternalControlFocused: isExternalControl,
            isInsideChatPane: isInsidePane,
            canCancelTurn: store.activeSession?.canCancelWithEscape == true
        )
        guard EscapeRoutePolicy.shouldCancelTurn(context) else { return false }
        store.activeSession?.cancelActiveTurn()
        return true
    }
}
