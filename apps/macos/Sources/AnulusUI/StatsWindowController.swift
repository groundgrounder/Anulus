import AnulusCore
import AppKit
import SwiftUI

/// Owns the native non-modal independent Run Statistics `NSWindow` for an `AppStore`.
/// Directly hosts `StatsSplitViewController` as `window.contentViewController` with a unified
/// pure-icon AppKit toolbar (`StatsToolbarController`), full-height Liquid Glass sidebar, responsive
/// `window.title` / `window.subtitle`, unified toolbar minimum-size compensation, and a single `ChromeFocusGuard`.
@MainActor
public final class StatsWindowController: NSObject, NSWindowDelegate {
    public nonisolated static let defaultSize = NSSize(width: 1040, height: 720)
    public nonisolated static let minimumSize = NSSize(width: 840, height: 560)

    public private(set) var window: NSWindow?
    public private(set) var splitController: StatsSplitViewController?
    public private(set) var focusGuard: ChromeFocusGuard?

    public var activeStore: StatsStore? {
        windowState.store
    }

    public var toolbarController: StatsToolbarController? {
        splitController?.toolbarController
    }

    private let windowState = StatsWindowState()
    private var isClosingProgrammatically = false
    private var lastSweptSection: StatsSection?

    private lazy var bridge = ObservationBridge(
        read: { [weak self] in
            guard let self else { return }
            _ = windowState.store
            _ = windowState.colorScheme
            _ = windowState.increasedContrastOverride
            _ = windowState.reduceTransparencyOverride
            splitController?.toolbarController.observeContent()
        },
        sync: { [weak self] in
            self?.refreshWindowState()
        }
    )

    public var isVisible: Bool {
        window?.isVisible == true && activeStore != nil
    }

    public func present(
        store: StatsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false,
        customWindow: NSWindow? = nil
    ) {
        windowState.colorScheme = colorScheme
        windowState.increasedContrastOverride = increasedContrastOverride
        windowState.reduceTransparencyOverride = reduceTransparencyOverride

        let previousStore = windowState.store
        if previousStore !== store {
            previousStore?.teardown()
            windowState.store = store
        }

        if let existingWindow = window {
            syncWindowTitle(on: existingWindow)
            applyAppearance(to: existingWindow, preference: colorScheme)
            splitController?.toolbarController.syncItems()
            InspectionWindowPolicy.prepareWindow(existingWindow)
            InspectionWindowPolicy.present(existingWindow)
            existingWindow.makeFirstResponder(nil)
            focusGuard?.sweepIfNeeded()
            bridge.request()
            if autoLoad {
                Task { [weak store] in
                    await store?.reload()
                }
            }
            return
        }

        let split = StatsSplitViewController(state: windowState)
        let contentRect = NSRect(origin: .zero, size: Self.defaultSize)
        let statsWindow = customWindow ?? NSWindow(
            contentRect: contentRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        statsWindow.styleMask.insert([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView])
        statsWindow.isReleasedWhenClosed = false
        statsWindow.isRestorable = false
        statsWindow.titleVisibility = .visible
        statsWindow.titlebarAppearsTransparent = false
        statsWindow.titlebarSeparatorStyle = .none
        statsWindow.toolbarStyle = .unified
        statsWindow.isMovableByWindowBackground = false
        statsWindow.initialFirstResponder = nil
        statsWindow.identifier = NSUserInterfaceItemIdentifier("anulus-stats-window")
        statsWindow.setAccessibilityIdentifier("anulus-stats-window")
        syncWindowTitle(on: statsWindow)

        applyAppearance(to: statsWindow, preference: colorScheme)
        InspectionWindowPolicy.prepareWindow(statsWindow)
        if NSApplication.shared.activationPolicy() == .prohibited {
            statsWindow.ignoresMouseEvents = true
        }
        statsWindow.setContentSize(Self.defaultSize)
        statsWindow.center()

        let frame = statsWindow.frame
        split.view.frame = NSRect(origin: .zero, size: frame.size)
        statsWindow.contentViewController = split
        split.toolbarController.attach(to: statsWindow)
        statsWindow.setFrame(frame, display: false)
        statsWindow.delegate = self

        self.window = statsWindow
        self.splitController = split
        self.focusGuard = ChromeFocusGuard(window: statsWindow, mode: .settings)
        self.lastSweptSection = store.selectedSection
        updateMinimumFrameSize()

        InspectionWindowPolicy.present(statsWindow)
        statsWindow.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
        bridge.request()

        if autoLoad {
            Task { [weak store] in
                await store?.reload()
            }
        }
    }

    /// Brings an already-open Statistics window to focus, optionally switches section, and optionally triggers a refresh.
    public func focusExistingWindow(
        section: StatsSection? = nil,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool? = nil,
        reduceTransparencyOverride: Bool? = nil,
        triggerReload: Bool = true
    ) {
        if let section {
            windowState.store?.selectedSection = section
        }
        windowState.colorScheme = colorScheme
        if let increasedContrastOverride {
            windowState.increasedContrastOverride = increasedContrastOverride
        }
        if let reduceTransparencyOverride {
            windowState.reduceTransparencyOverride = reduceTransparencyOverride
        }
        guard let window else { return }
        syncWindowTitle(on: window)
        applyAppearance(to: window, preference: colorScheme)
        splitController?.toolbarController.syncItems()
        InspectionWindowPolicy.prepareWindow(window)
        InspectionWindowPolicy.present(window)
        window.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
        bridge.request()
        if triggerReload, let activeStore {
            Task { [weak activeStore] in
                await activeStore?.reload()
            }
        }
    }

    public func applyAppearance(
        _ preference: AppColorSchemePreference,
        increasedContrastOverride: Bool? = nil,
        reduceTransparencyOverride: Bool? = nil
    ) {
        windowState.colorScheme = preference
        if let increasedContrastOverride {
            windowState.increasedContrastOverride = increasedContrastOverride
        }
        if let reduceTransparencyOverride {
            windowState.reduceTransparencyOverride = reduceTransparencyOverride
        }
        guard let window else { return }
        applyAppearance(to: window, preference: preference)
    }

    public func updateMinimumFrameSize() {
        guard let window else { return }
        let target = Self.minimumSize
        guard window.minSize != target else { return }
        window.minSize = target
        // Unified toolbars can add bar height into minSize on read-back; compensate by the delta.
        let extraHeight = window.minSize.height - target.height
        if extraHeight > 0 {
            window.minSize = NSSize(width: target.width, height: target.height - extraHeight)
        }
    }

    public func close(matching expectedStore: StatsStore? = nil) {
        if let expectedStore, activeStore !== expectedStore {
            return
        }
        let closingStore = windowState.store
        windowState.store = nil
        closingStore?.teardown()
        guard let window else { return }
        isClosingProgrammatically = true
        window.orderOut(nil)
        window.close()
        isClosingProgrammatically = false
    }

    public func teardown() {
        close(matching: nil)
        focusGuard = nil
        splitController = nil
        window?.delegate = nil
        window = nil
    }

    // MARK: - NSWindowDelegate

    public func windowWillClose(_ notification: Notification) {
        guard !isClosingProgrammatically else { return }
        let closing = windowState.store
        windowState.store = nil
        closing?.teardown()
    }

    // MARK: - Reactive Synchronization

    private func refreshWindowState() {
        guard let window else { return }
        syncWindowTitle(on: window)
        applyAppearance(to: window, preference: windowState.colorScheme)
        splitController?.toolbarController.syncItems()

        let currentSection = windowState.store?.selectedSection
        if currentSection != lastSweptSection {
            lastSweptSection = currentSection
            focusGuard?.sweepIfNeeded()
        }
    }

    /// Builds the native `window.subtitle` string summarizing the active filter scope.
    public static func filterSubtitle(for store: StatsStore?) -> String {
        guard let store else {
            return StatsTimeRange.all.title
        }
        var parts: [String] = [store.selectedTimeRange.title]
        if let workspace = store.selectedWorkspace, !workspace.isEmpty {
            parts.append(workspace)
        }
        if let host = store.selectedHost, !host.isEmpty {
            parts.append(host)
        }
        return parts.joined(separator: " · ")
    }

    private func syncWindowTitle(on window: NSWindow) {
        let nextTitle = windowState.store?.selectedSection.title ?? L10n.string("stats.title")
        if window.title != nextTitle {
            window.title = nextTitle
        }
        let nextSubtitle = Self.filterSubtitle(for: windowState.store)
        if window.subtitle != nextSubtitle {
            window.subtitle = nextSubtitle
        }
    }

    private func applyAppearance(to window: NSWindow, preference: AppColorSchemePreference) {
        if windowState.increasedContrastOverride {
            window.appearance = NSAppearance(
                named: preference == .dark
                    ? .accessibilityHighContrastDarkAqua
                    : .accessibilityHighContrastAqua
            )
            return
        }
        switch preference {
        case .system:
            window.appearance = nil
        case .light:
            window.appearance = NSAppearance(named: .aqua)
        case .dark:
            window.appearance = NSAppearance(named: .darkAqua)
        }
    }
}
