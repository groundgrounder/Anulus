import AppKit
import Foundation
import SwiftUI

/// Window presentation and app activation modes for normal interactive sessions,
/// background non-intrusive automated testing/snapshots, and explicit foreground inspection.
public enum InspectionWindowMode: Equatable, Sendable {
    case interactive
    case background
    case foreground
}

/// Single source of truth governing macOS window layering, activation policy, and
/// sidebar vibrancy persistence so automated runs and Retina snapshots never steal focus
/// or switch Spaces.
public enum InspectionWindowPolicy {
    /// One level below `.normal` (0) and above desktop wallpaper, preventing automated
    /// windows from ever rising above the user's active foreground application.
    public nonisolated static let backgroundWindowLevel = NSWindow.Level(
        rawValue: NSWindow.Level.normal.rawValue - 1
    )

    /// Test-only mode override; always `nil` during normal production runs.
    @MainActor public static var modeOverrideForTesting: InspectionWindowMode?
    /// Test-only guard preventing real `NSApp.activate(...)` calls while testing `.interactive` routing.
    @MainActor public static var suppressAppActivationForTesting = false

    @MainActor public static var current: InspectionWindowMode {
        if let override = modeOverrideForTesting {
            return override
        }
        return resolve()
    }

    @MainActor public static var isBackground: Bool {
        current == .background
    }

    private nonisolated static func isTruthy(_ raw: String?) -> Bool {
        guard let raw else { return false }
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "1", "true", "yes", "on":
            return true
        default:
            return false
        }
    }

    public nonisolated static func isCurrentProcessTestHost(
        arguments: [String] = ProcessInfo.processInfo.arguments,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Bool {
        if isTruthy(environment["ANULUS_TEST_BACKGROUND"]) {
            return true
        }
        if let config = environment["XCTestConfigurationFilePath"], !config.isEmpty {
            return true
        }
        if let executable = arguments.first, !executable.hasPrefix("-") {
            let name = URL(fileURLWithPath: executable).lastPathComponent
            if name.contains("swiftpm-testing-helper")
                || name.hasSuffix("xctest")
                || name.contains("AnulusPackageTests") {
                return true
            }
        }
        return false
    }

    /// Pure resolution function shared by application launch and unit test matrices.
    public nonisolated static func resolve(
        arguments: [String] = ProcessInfo.processInfo.arguments,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        isTestHost: Bool? = nil
    ) -> InspectionWindowMode {
        let lastForegroundArg = arguments.lastIndex(of: "--inspect-foreground")
        let lastBackgroundArg = arguments.lastIndex(of: "--inspect-background")
        if let fg = lastForegroundArg, let bg = lastBackgroundArg {
            return fg > bg ? .foreground : .background
        }
        if lastForegroundArg != nil { return .foreground }
        if lastBackgroundArg != nil { return .background }

        if isTruthy(environment["ANULUS_INSPECT_FOREGROUND"]) { return .foreground }
        if isTruthy(environment["ANULUS_INSPECT_BACKGROUND"]) { return .background }

        let resolvedTestHost = isTestHost ?? isCurrentProcessTestHost(
            arguments: arguments,
            environment: environment
        )
        if resolvedTestHost {
            return .background
        }

        if hasBackgroundInspectionArgument(arguments) {
            return .background
        }

        return .interactive
    }

    private nonisolated static func hasBackgroundInspectionArgument(_ arguments: [String]) -> Bool {
        arguments.contains { arg in
            arg.hasPrefix("--snapshot=")
                || arg == "--snapshot"
                || arg == "--inspect-scene"
                || arg.hasPrefix("--inspect-scene=")
                || arg == "--inspect-popover"
                || arg.hasPrefix("--inspect-popover=")
                || arg == "--inspect-window-size"
                || arg.hasPrefix("--inspect-window-size=")
        }
    }

    public nonisolated static func activationPolicy(
        for mode: InspectionWindowMode
    ) -> NSApplication.ActivationPolicy {
        switch mode {
        case .interactive, .foreground:
            return .regular
        case .background:
            return .accessory
        }
    }

    public nonisolated static func sidebarEffectState(
        for mode: InspectionWindowMode
    ) -> NSVisualEffectView.State {
        switch mode {
        case .interactive, .foreground:
            return .followsWindowActiveState
        case .background:
            return .active
        }
    }

    @MainActor public static var defaultSidebarEffectState: NSVisualEffectView.State {
        if let override = modeOverrideForTesting {
            return sidebarEffectState(for: override)
        }
        let nonTestMode = resolve(isTestHost: false)
        return sidebarEffectState(for: nonTestMode)
    }

    @MainActor public static func configureApplication(_ app: NSApplication = .shared) {
        let policy = activationPolicy(for: current)
        if app.activationPolicy() != policy {
            app.setActivationPolicy(policy)
        }
    }

    @MainActor public static func prepareWindow(_ window: NSWindow?) {
        guard let window, isBackground else { return }
        configureBackgroundWindow(window)
    }

    @MainActor public static func present(_ window: NSWindow?, ignoringOtherApps: Bool = false) {
        switch current {
        case .interactive, .foreground:
            window?.makeKeyAndOrderFront(nil)
            activateAppIfNeeded(ignoringOtherApps: ignoringOtherApps)
        case .background:
            guard let window else { return }
            configureBackgroundWindow(window)
            window.orderBack(nil)
        }
    }

    @MainActor public static func activateAppIfNeeded(ignoringOtherApps: Bool = false) {
        guard current != .background, !suppressAppActivationForTesting else { return }
        if ignoringOtherApps {
            NSApp?.activate(ignoringOtherApps: true)
        } else {
            NSApp?.activate()
        }
    }

    @MainActor public static func orderPopup(_ popup: NSWindow, relativeTo parent: NSWindow) {
        if popup.parent == nil {
            parent.addChildWindow(popup, ordered: .above)
        }
        if isBackground {
            if popup.level != parent.level {
                popup.level = parent.level
            }
            popup.order(.above, relativeTo: parent.windowNumber)
        } else {
            popup.orderFront(nil)
        }
    }

    @MainActor private static func configureBackgroundWindow(_ window: NSWindow) {
        if window.level != backgroundWindowLevel {
            window.level = backgroundWindowLevel
        }
        var behavior = window.collectionBehavior
        behavior.insert(.ignoresCycle)
        behavior.remove(.moveToActiveSpace)
        if window.collectionBehavior != behavior {
            window.collectionBehavior = behavior
        }
        if window.hidesOnDeactivate {
            window.hidesOnDeactivate = false
        }
        if window.isVisible {
            window.orderBack(nil)
        }
    }
}

/// Lightweight probe attached to SwiftUI windows so background layering is applied
/// asynchronously off Core Animation commit as soon as the backing `NSWindow` mounts.
public struct InspectionWindowProbe: NSViewRepresentable {
    public var onWindowAvailable: ((NSWindow) -> Void)?

    public init(onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.onWindowAvailable = onWindowAvailable
    }

    public func makeNSView(context: Context) -> ProbeView {
        let view = ProbeView()
        view.onWindowAvailable = onWindowAvailable
        return view
    }

    public func updateNSView(_ view: ProbeView, context: Context) {
        view.onWindowAvailable = onWindowAvailable
        view.scheduleApplyIfNeeded()
    }

    public final class ProbeView: NSView {
        var onWindowAvailable: ((NSWindow) -> Void)?
        private weak var lastConfiguredWindow: NSWindow?
        private var applyScheduled = false

        public override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            scheduleApplyIfNeeded()
        }

        func scheduleApplyIfNeeded() {
            guard let window else {
                lastConfiguredWindow = nil
                return
            }
            guard lastConfiguredWindow !== window, !applyScheduled else { return }
            applyScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.applyScheduled = false
                guard let currentWindow = self.window, self.lastConfiguredWindow !== currentWindow else { return }
                self.lastConfiguredWindow = currentWindow
                InspectionWindowPolicy.prepareWindow(currentWindow)
                self.onWindowAvailable?(currentWindow)
            }
        }
    }
}
