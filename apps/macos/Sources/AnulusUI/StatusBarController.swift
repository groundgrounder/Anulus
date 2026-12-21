import AppKit
import Foundation

/// Pure state snapshot representing menu-bar background persistence and App Nap assertion status.
public struct BackgroundPersistenceState: Equatable, Sendable {
    public var isHiddenToMenuBar: Bool
    public var activationPolicy: NSApplication.ActivationPolicy
    public var statusItemInstalled: Bool
    public var runningSessionsCount: Int
    public var appNapTokenActive: Bool

    public init(
        isHiddenToMenuBar: Bool = false,
        activationPolicy: NSApplication.ActivationPolicy = .regular,
        statusItemInstalled: Bool = false,
        runningSessionsCount: Int = 0,
        appNapTokenActive: Bool = false
    ) {
        self.isHiddenToMenuBar = isHiddenToMenuBar
        self.activationPolicy = activationPolicy
        self.statusItemInstalled = statusItemInstalled
        self.runningSessionsCount = runningSessionsCount
        self.appNapTokenActive = appNapTokenActive
    }
}

/// Injectable App Nap assertion backend so production holds a real `ProcessInfo` activity token
/// while automated tests verify acquire/release transitions deterministically.
public protocol AppNapActivityManaging: AnyObject {
    func beginActivity(reason: String) -> NSObjectProtocol
    func endActivity(_ token: NSObjectProtocol)
}

public final class ProcessInfoAppNapManager: AppNapActivityManaging {
    public init() {}

    public func beginActivity(reason: String) -> NSObjectProtocol {
        ProcessInfo.processInfo.beginActivity(
            options: [.userInitiatedAllowingIdleSystemSleep],
            reason: reason
        )
    }

    public func endActivity(_ token: NSObjectProtocol) {
        ProcessInfo.processInfo.endActivity(token)
    }
}

/// Manages the macOS menu-bar status item, hide-to-tray/restore transitions (Dock icon `.accessory`/`.regular`),
/// strong menu target retention, and App Nap prevention while sessions or jobs are active.
@MainActor
public final class StatusBarController: NSObject {
    public private(set) var state = BackgroundPersistenceState()
    public let menu: NSMenu
    public let statusSummaryItem: NSMenuItem
    public let showWindowItem: NSMenuItem
    public let openStatsItem: NSMenuItem
    public let quitItem: NSMenuItem

    public var onShowWindow: (() -> Void)?
    public var onOpenStats: (() -> Void)?
    public var onRequestQuit: (() -> Void)?

    private let appNapManager: any AppNapActivityManaging
    private let allowSystemStatusItem: Bool
    private let applyActivationPolicy: (NSApplication.ActivationPolicy) -> Void
    private var statusItem: NSStatusItem?
    private var activityToken: NSObjectProtocol?

    public init(
        appNapManager: any AppNapActivityManaging = ProcessInfoAppNapManager(),
        allowSystemStatusItem: Bool? = nil,
        applyActivationPolicy: ((NSApplication.ActivationPolicy) -> Void)? = nil
    ) {
        self.appNapManager = appNapManager
        self.allowSystemStatusItem = allowSystemStatusItem ?? !InspectionWindowPolicy.isBackground
        self.applyActivationPolicy = applyActivationPolicy ?? { policy in
            guard !InspectionWindowPolicy.isBackground, let app = NSApp else { return }
            if app.activationPolicy() != policy {
                app.setActivationPolicy(policy)
            }
        }
        self.menu = NSMenu()
        self.statusSummaryItem = NSMenuItem(
            title: L10n.string("statusbar.status.idle"),
            action: nil,
            keyEquivalent: ""
        )
        self.showWindowItem = NSMenuItem(
            title: L10n.string("statusbar.show_window"),
            action: #selector(handleShowWindow(_:)),
            keyEquivalent: ""
        )
        self.openStatsItem = NSMenuItem(
            title: L10n.string("stats.title"),
            action: #selector(handleOpenStats(_:)),
            keyEquivalent: ""
        )
        self.quitItem = NSMenuItem(
            title: L10n.string("action.quit"),
            action: #selector(handleQuit(_:)),
            keyEquivalent: ""
        )
        super.init()

        // Hold `self` as the menu items' target; `StatusBarController` itself stays strongly owned
        // by `AnulusAppDelegate`, preventing weak-target deallocation.
        menu.autoenablesItems = false
        statusSummaryItem.isEnabled = false
        showWindowItem.target = self
        showWindowItem.isEnabled = true
        openStatsItem.target = self
        openStatsItem.isEnabled = true
        quitItem.target = self
        quitItem.isEnabled = true

        menu.addItem(statusSummaryItem)
        menu.addItem(.separator())
        menu.addItem(showWindowItem)
        menu.addItem(openStatsItem)
        menu.addItem(.separator())
        menu.addItem(quitItem)
    }

    public func installStatusItemIfNeeded() {
        state.statusItemInstalled = true
        guard allowSystemStatusItem, !InspectionWindowPolicy.isBackground, statusItem == nil else {
            return
        }
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = item.button {
            button.image = Self.makeTemplateIcon()
            button.imagePosition = .imageOnly
            button.toolTip = L10n.string("app.title")
            button.setAccessibilityLabel(L10n.string("app.title"))
        }
        item.menu = menu
        statusItem = item
    }

    public func hideMainWindowToMenuBar(_ window: NSWindow?) {
        installStatusItemIfNeeded()
        window?.orderOut(nil)
        state.isHiddenToMenuBar = true
        state.activationPolicy = .accessory
        applyActivationPolicy(.accessory)
    }

    public func restoreMainWindow(_ window: NSWindow?) {
        state.isHiddenToMenuBar = false
        state.activationPolicy = .regular
        applyActivationPolicy(.regular)
        InspectionWindowPolicy.present(window, ignoringOtherApps: true)
    }

    public func updateRunningCount(_ count: Int) {
        let clamped = max(0, count)
        state.runningSessionsCount = clamped
        if clamped > 0 {
            statusSummaryItem.title = L10n.format("statusbar.status.running", Int64(clamped))
            if activityToken == nil {
                activityToken = appNapManager.beginActivity(reason: "Anulus active background sessions")
                state.appNapTokenActive = true
            }
        } else {
            statusSummaryItem.title = L10n.string("statusbar.status.idle")
            releaseActivityToken()
        }
    }

    public func teardown() {
        releaseActivityToken()
        if let statusItem {
            NSStatusBar.system.removeStatusItem(statusItem)
            self.statusItem = nil
        }
        state.statusItemInstalled = false
    }

    private func releaseActivityToken() {
        if let token = activityToken {
            appNapManager.endActivity(token)
            activityToken = nil
        }
        state.appNapTokenActive = false
    }

    @objc public func handleShowWindow(_ sender: Any?) {
        onShowWindow?()
    }

    @objc public func handleOpenStats(_ sender: Any?) {
        onOpenStats?()
    }

    @objc public func handleQuit(_ sender: Any?) {
        onRequestQuit?()
    }

    /// Renders an 18x18pt monochrome template icon depicting Anulus's concentric rings.
    public static func makeTemplateIcon() -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let image = NSImage(size: size, flipped: false) { rect in
            let center = NSPoint(x: rect.midX, y: rect.midY)
            NSColor.black.setStroke()
            NSColor.black.setFill()

            // Outer broken ring
            let outer = NSBezierPath()
            outer.lineWidth = 1.5
            outer.lineCapStyle = .round
            outer.appendArc(withCenter: center, radius: 7.0, startAngle: 62, endAngle: 392, clockwise: false)
            outer.stroke()

            // Middle ring
            let middle = NSBezierPath()
            middle.lineWidth = 1.4
            middle.lineCapStyle = .round
            middle.appendArc(withCenter: center, radius: 4.3, startAngle: 55, endAngle: 382, clockwise: false)
            middle.stroke()

            // Inner core dot
            let core = NSBezierPath(ovalIn: NSRect(x: center.x - 1.6, y: center.y - 1.6, width: 3.2, height: 3.2))
            core.fill()

            // Beacon dot in the upper-right arc opening
            let beacon = NSBezierPath(ovalIn: NSRect(x: center.x + 3.6, y: center.y + 3.6, width: 2.3, height: 2.3))
            beacon.fill()
            return true
        }
        image.isTemplate = true
        return image
    }
}
