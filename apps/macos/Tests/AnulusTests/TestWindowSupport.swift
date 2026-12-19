import AppKit
import SwiftUI
@testable import AnulusUI

/// Non-intrusive background window harness for macOS unit tests.
/// Forces `.prohibited` activation policy and sub-normal window level (`orderBack(nil)`)
/// so Swift Testing suites never bounce the Dock, switch Spaces, or steal foreground focus.
@MainActor
enum TestWindowSupport {
    static let preferredActivationPolicy: NSApplication.ActivationPolicy = .prohibited
    static let backgroundWindowLevel = InspectionWindowPolicy.backgroundWindowLevel
    private static var configuredHost = false

    static func ensureBackgroundHost() {
        let app = NSApplication.shared
        if !configuredHost || app.activationPolicy() != preferredActivationPolicy {
            _ = app.setActivationPolicy(preferredActivationPolicy)
            configuredHost = true
        }
    }

    static func configure(_ window: NSWindow) {
        ensureBackgroundHost()
        window.isReleasedWhenClosed = false
        if window.level != backgroundWindowLevel {
            window.level = backgroundWindowLevel
        }
        window.ignoresMouseEvents = true
        window.hidesOnDeactivate = false
        var behavior = window.collectionBehavior
        behavior.insert(.ignoresCycle)
        behavior.remove(.moveToActiveSpace)
        if window.collectionBehavior != behavior {
            window.collectionBehavior = behavior
        }
    }

    static func present(_ window: NSWindow, firstResponder: NSResponder? = nil) {
        configure(window)
        window.orderBack(nil)
        if let firstResponder {
            _ = window.makeFirstResponder(firstResponder)
        }
    }
}

/// Deterministic test window intercepting accidental front-ordering while allowing
/// explicit `simulatesKeyWindow` assertions for Escape routing and responder tests.
@MainActor
final class NonIntrusiveTestWindow: NSWindow {
    var simulatesKeyWindow = false

    override var canBecomeKey: Bool { true }
    override var isKeyWindow: Bool { simulatesKeyWindow || super.isKeyWindow }

    override func makeKeyAndOrderFront(_ sender: Any?) {
        TestWindowSupport.present(self)
    }

    override func orderFront(_ sender: Any?) {
        TestWindowSupport.present(self)
    }

    override func orderFrontRegardless() {
        TestWindowSupport.present(self)
    }

    override func makeKey() {
        TestWindowSupport.present(self)
    }
}


@MainActor
func mountTestWindow<Content: View>(_ content: Content) -> NonIntrusiveTestWindow {
    let frame = NSRect(x: 0, y: 0, width: 1150, height: 720)
    let window = NonIntrusiveTestWindow(
        contentRect: frame, styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false
    )
    let hostingView = NSHostingView(rootView: content)
    hostingView.frame = frame
    window.contentView = hostingView
    TestWindowSupport.present(window)
    return window
}

@MainActor
func pumpTestWindow(_ window: NSWindow) async {
    window.contentView?.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
    try? await Task.sleep(for: .milliseconds(35))
    window.contentView?.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
}

@MainActor
func findAppKitView<View: NSView>(
    _ type: View.Type, in root: NSView?, matching predicate: (View) -> Bool = { _ in true }
) -> View? {
    guard let root else { return nil }
    if let view = root as? View, predicate(view) { return view }
    for child in root.subviews {
        if let found = findAppKitView(type, in: child, matching: predicate) { return found }
    }
    return nil
}

@MainActor
func waitForNativeSheet(in window: NSWindow) async throws -> NSWindow {
    let deadline = ContinuousClock.now + .seconds(3)
    while ContinuousClock.now < deadline {
        await pumpTestWindow(window)
        if let sheet = window.attachedSheet, sheet.contentView != nil {
            return sheet
        }
    }
    throw CocoaError(.userCancelled)
}
