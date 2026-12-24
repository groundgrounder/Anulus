import AnulusCore
import AppKit
import SwiftUI

/// Owns the native non-modal independent Settings `NSWindow` for an `AppStore`.
/// Directly hosts `SettingsSplitViewController` as `window.contentViewController` with a unified
/// AppKit toolbar (`SettingsToolbarController`), full-height Liquid Glass sidebar, responsive
/// `window.title`, unified toolbar minimum-size compensation, and a single `ChromeFocusGuard`.
@MainActor
public final class SettingsWindowController: NSObject, NSWindowDelegate {
    public nonisolated static let defaultSize = NSSize(width: 860, height: 580)
    public nonisolated static let minimumSize = NSSize(width: 780, height: 520)

    public private(set) var window: NSWindow?
    public private(set) var splitController: SettingsSplitViewController?
    public private(set) var focusGuard: ChromeFocusGuard?

    public var activeStore: SettingsStore? {
        windowState.store
    }

    public var toolbarController: SettingsToolbarController? {
        splitController?.toolbarController
    }

    public var increasedContrastOverride: Bool {
        windowState.increasedContrastOverride
    }

    public var reduceTransparencyOverride: Bool {
        windowState.reduceTransparencyOverride
    }

    private let windowState = SettingsWindowState()
    private var isClosingProgrammatically = false
    private var lastSweptTab: SettingsTab?

    private lazy var bridge = ObservationBridge(
        read: { [weak self] in
            guard let self else { return }
            _ = windowState.store
            _ = windowState.store?.activeTab
            _ = windowState.colorScheme
            _ = windowState.increasedContrastOverride
            _ = windowState.reduceTransparencyOverride
        },
        sync: { [weak self] in
            self?.refreshWindowState()
        }
    )

    public var isVisible: Bool {
        window?.isVisible == true && activeStore != nil
    }

    public func present(
        store: SettingsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false,
        customWindow: NSWindow? = nil,
        onReloadConfig: @escaping () -> Void,
        onSaved: @escaping (HostChoicesInfo, [String]?, SettingsStore) -> Void
    ) {
        windowState.colorScheme = colorScheme
        windowState.increasedContrastOverride = increasedContrastOverride
        windowState.reduceTransparencyOverride = reduceTransparencyOverride
        windowState.onReloadConfig = onReloadConfig
        windowState.onSaved = onSaved
        windowState.onCancel = { [weak self] source in
            self?.close(matching: source)
        }

        let previousStore = windowState.store
        if previousStore !== store {
            previousStore?.teardown()
            windowState.store = store
        }

        if let existingWindow = window {
            syncWindowTitle(on: existingWindow)
            applyAppearance(to: existingWindow, preference: colorScheme)
            InspectionWindowPolicy.prepareWindow(existingWindow)
            InspectionWindowPolicy.present(existingWindow)
            existingWindow.makeFirstResponder(nil)
            focusGuard?.sweepIfNeeded()
            bridge.request()
            if autoLoad {
                Task { [weak store] in
                    await store?.load()
                }
            }
            return
        }

        let split = SettingsSplitViewController(state: windowState)
        let contentRect = NSRect(origin: .zero, size: Self.defaultSize)
        let settingsWindow = customWindow ?? NSWindow(
            contentRect: contentRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        settingsWindow.styleMask.insert([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView])
        settingsWindow.isReleasedWhenClosed = false
        settingsWindow.isRestorable = false
        settingsWindow.titleVisibility = .visible
        settingsWindow.titlebarAppearsTransparent = false
        settingsWindow.titlebarSeparatorStyle = .none
        settingsWindow.toolbarStyle = .unified
        settingsWindow.isMovableByWindowBackground = false
        settingsWindow.initialFirstResponder = nil
        settingsWindow.identifier = NSUserInterfaceItemIdentifier("anulus-settings-window")
        settingsWindow.setAccessibilityIdentifier("anulus-settings-window")
        syncWindowTitle(on: settingsWindow)

        applyAppearance(to: settingsWindow, preference: colorScheme)
        InspectionWindowPolicy.prepareWindow(settingsWindow)
        if NSApplication.shared.activationPolicy() == .prohibited {
            settingsWindow.ignoresMouseEvents = true
        }
        settingsWindow.setContentSize(Self.defaultSize)
        settingsWindow.center()

        let frame = settingsWindow.frame
        split.view.frame = NSRect(origin: .zero, size: frame.size)
        settingsWindow.contentViewController = split
        split.toolbarController.attach(to: settingsWindow)
        settingsWindow.setFrame(frame, display: false)
        settingsWindow.delegate = self

        self.window = settingsWindow
        self.splitController = split
        self.focusGuard = ChromeFocusGuard(window: settingsWindow, mode: .settings)
        self.lastSweptTab = store.activeTab
        updateMinimumFrameSize()

        InspectionWindowPolicy.present(settingsWindow)
        settingsWindow.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
        bridge.request()

        if autoLoad {
            Task { [weak store] in
                await store?.load()
            }
        }
    }

    /// Brings an already-open Settings window to focus (respecting `InspectionWindowPolicy`).
    public func focusExistingWindow(
        initialTab: SettingsTab? = nil,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool? = nil,
        reduceTransparencyOverride: Bool? = nil
    ) {
        if let initialTab, let store = windowState.store {
            store.activeTab = initialTab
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
        InspectionWindowPolicy.prepareWindow(window)
        InspectionWindowPolicy.present(window)
        window.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
        bridge.request()
    }

    public func replaceStore(
        _ newStore: SettingsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false
    ) {
        guard let window else { return }
        windowState.colorScheme = colorScheme
        windowState.increasedContrastOverride = increasedContrastOverride
        windowState.reduceTransparencyOverride = reduceTransparencyOverride
        if windowState.store !== newStore {
            windowState.store?.teardown()
            windowState.store = newStore
        }
        syncWindowTitle(on: window)
        applyAppearance(to: window, preference: colorScheme)
        window.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
        bridge.request()
        if autoLoad {
            Task { [weak newStore] in
                await newStore?.load()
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

    public func close(matching expectedStore: SettingsStore? = nil) {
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

        let currentTab = windowState.store?.activeTab
        if currentTab != lastSweptTab {
            lastSweptTab = currentTab
            focusGuard?.sweepIfNeeded()
        }
    }

    private func syncWindowTitle(on window: NSWindow) {
        let nextTitle = windowState.store?.activeTab.title ?? L10n.string("sidebar.settings")
        if window.title != nextTitle {
            window.title = nextTitle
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
