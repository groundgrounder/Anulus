import AppKit
import Foundation

/// Window presentation and app activation modes for normal interactive sessions
/// and non-intrusive background automated testing/smoke runs.
public enum InspectionWindowMode: Equatable, Sendable {
    case interactive
    case background
    #if DEBUG
    case foreground
    #endif
}

/// Single source of truth governing macOS window layering and activation policy
/// so automated test hosts and background smoke runs never steal focus or switch Spaces.
public enum InspectionWindowPolicy {
    /// One level below `.normal` (0) and above desktop wallpaper, preventing automated
    /// windows from ever rising above the user's active foreground application.
    public nonisolated static let backgroundWindowLevel = NSWindow.Level(
        rawValue: NSWindow.Level.normal.rawValue - 1
    )

    #if DEBUG
    /// Test-only mode override; always `nil` during normal runs.
    @MainActor public static var modeOverrideForTesting: InspectionWindowMode?
    /// Test-only guard preventing real `NSApp.activate(...)` calls while testing `.interactive` routing.
    @MainActor public static var suppressAppActivationForTesting = false
    #endif

    @MainActor public static var current: InspectionWindowMode {
        #if DEBUG
        if let override = modeOverrideForTesting {
            return override
        }
        #endif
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
        #if DEBUG
        let lastForegroundArg = arguments.lastIndex(of: "--inspect-foreground")
        let lastBackgroundArg = arguments.lastIndex(of: "--inspect-background")
        if let fg = lastForegroundArg, let bg = lastBackgroundArg {
            return fg > bg ? .foreground : .background
        }
        if lastForegroundArg != nil { return .foreground }
        if lastBackgroundArg != nil { return .background }

        if isTruthy(environment["ANULUS_INSPECT_FOREGROUND"]) { return .foreground }
        if isTruthy(environment["ANULUS_INSPECT_BACKGROUND"]) { return .background }
        #endif

        let resolvedTestHost = isTestHost ?? isCurrentProcessTestHost(
            arguments: arguments,
            environment: environment
        )
        if resolvedTestHost {
            return .background
        }

        #if DEBUG
        if hasBackgroundInspectionArgument(arguments) {
            return .background
        }
        #endif

        return .interactive
    }

    #if DEBUG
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
    #endif

    public nonisolated static func activationPolicy(
        for mode: InspectionWindowMode
    ) -> NSApplication.ActivationPolicy {
        switch mode {
        case .interactive:
            return .regular
        case .background:
            return .accessory
        #if DEBUG
        case .foreground:
            return .regular
        #endif
        }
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
        case .interactive:
            window?.makeKeyAndOrderFront(nil)
            activateAppIfNeeded(ignoringOtherApps: ignoringOtherApps)
        case .background:
            guard let window else { return }
            configureBackgroundWindow(window)
            window.orderBack(nil)
        #if DEBUG
        case .foreground:
            window?.makeKeyAndOrderFront(nil)
            activateAppIfNeeded(ignoringOtherApps: ignoringOtherApps)
        #endif
        }
    }

    @MainActor public static func activateAppIfNeeded(ignoringOtherApps: Bool = false) {
        guard current != .background else { return }
        #if DEBUG
        guard !suppressAppActivationForTesting else { return }
        #endif
        if ignoringOtherApps {
            NSApp?.activate(ignoringOtherApps: true)
        } else {
            NSApp?.activate()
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
