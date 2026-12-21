import AnulusCore
import AppKit
import SwiftUI

/// Owns the native non-modal independent Run Statistics `NSWindow` for an `AppStore`.
/// Reuses and focuses a single resizable window across repeated Statistics-menu / `⌥⌘1`–`⌥⌘5` invocations,
/// switches the active dashboard section when requested, triggers a fresh reload on refocus for live stores,
/// honors `InspectionWindowPolicy` so background tests and captures never steal focus, and pairs
/// `ChromeFocusGuard(mode: .settings)` so opening the window never leaves a focus ring on header controls.
@MainActor
public final class StatsWindowController: NSObject, NSWindowDelegate {
    public nonisolated static let defaultSize = NSSize(width: 1040, height: 720)
    public nonisolated static let minimumSize = NSSize(width: 840, height: 560)

    public private(set) var window: NSWindow?
    public private(set) var activeStore: StatsStore?

    private var hostingController: NSHostingController<AnyView>?
    private var focusGuard: ChromeFocusGuard?
    private var colorSchemePreference: AppColorSchemePreference = .system
    private var increasedContrastOverride: Bool = false
    private var reduceTransparencyOverride: Bool = false
    private var isClosingProgrammatically = false

    public var isVisible: Bool {
        window?.isVisible == true && activeStore != nil
    }

    public func present(
        store: StatsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false
    ) {
        self.colorSchemePreference = colorScheme
        self.increasedContrastOverride = increasedContrastOverride
        self.reduceTransparencyOverride = reduceTransparencyOverride

        let previousStore = activeStore
        if previousStore !== store {
            previousStore?.teardown()
            activeStore = store
        }

        let rootView = makeRootView(store: store, autoLoad: autoLoad)
        if let existingWindow = window, let hostingController {
            hostingController.rootView = rootView
            applyAppearance(to: existingWindow, preference: colorScheme)
            existingWindow.title = L10n.string("stats.title")
            InspectionWindowPolicy.prepareWindow(existingWindow)
            InspectionWindowPolicy.present(existingWindow)
            existingWindow.makeFirstResponder(nil)
            focusGuard?.sweepIfNeeded()
            return
        }

        let hosting = NSHostingController(rootView: rootView)
        hosting.sizingOptions = []

        let contentRect = NSRect(origin: .zero, size: Self.defaultSize)
        let statsWindow = NSWindow(
            contentRect: contentRect,
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        statsWindow.title = L10n.string("stats.title")
        statsWindow.titleVisibility = .visible
        statsWindow.titlebarAppearsTransparent = false
        statsWindow.isReleasedWhenClosed = false
        statsWindow.isRestorable = false
        statsWindow.initialFirstResponder = nil
        statsWindow.delegate = self
        statsWindow.contentViewController = hosting
        statsWindow.setContentSize(contentRect.size)
        statsWindow.minSize = Self.minimumSize
        statsWindow.center()
        statsWindow.identifier = NSUserInterfaceItemIdentifier("anulus-stats-window")
        statsWindow.setAccessibilityIdentifier("anulus-stats-window")

        applyAppearance(to: statsWindow, preference: colorScheme)
        InspectionWindowPolicy.prepareWindow(statsWindow)
        if NSApplication.shared.activationPolicy() == .prohibited {
            statsWindow.ignoresMouseEvents = true
        }

        self.window = statsWindow
        self.hostingController = hosting
        self.focusGuard = ChromeFocusGuard(window: statsWindow, mode: .settings)

        InspectionWindowPolicy.present(statsWindow)
        statsWindow.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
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
            activeStore?.selectedSection = section
        }
        let appearanceChanged = colorSchemePreference != colorScheme
            || (increasedContrastOverride != nil && increasedContrastOverride != self.increasedContrastOverride)
            || (reduceTransparencyOverride != nil && reduceTransparencyOverride != self.reduceTransparencyOverride)
        self.colorSchemePreference = colorScheme
        if let increasedContrastOverride {
            self.increasedContrastOverride = increasedContrastOverride
        }
        if let reduceTransparencyOverride {
            self.reduceTransparencyOverride = reduceTransparencyOverride
        }
        guard let window else { return }
        applyAppearance(to: window, preference: colorScheme)
        if appearanceChanged, let activeStore, let hostingController {
            hostingController.rootView = makeRootView(store: activeStore, autoLoad: false)
        }
        InspectionWindowPolicy.prepareWindow(window)
        InspectionWindowPolicy.present(window)
        window.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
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
        self.colorSchemePreference = preference
        if let increasedContrastOverride {
            self.increasedContrastOverride = increasedContrastOverride
        }
        if let reduceTransparencyOverride {
            self.reduceTransparencyOverride = reduceTransparencyOverride
        }
        guard let window else { return }
        applyAppearance(to: window, preference: preference)
        if let activeStore, let hostingController {
            hostingController.rootView = makeRootView(store: activeStore, autoLoad: false)
        }
    }

    public func close(matching expectedStore: StatsStore? = nil) {
        if let expectedStore, activeStore !== expectedStore {
            return
        }
        let closingStore = activeStore
        activeStore = nil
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
        hostingController = nil
        window?.delegate = nil
        window = nil
    }

    // MARK: - NSWindowDelegate

    public func windowWillClose(_ notification: Notification) {
        guard !isClosingProgrammatically else { return }
        let closing = activeStore
        activeStore = nil
        closing?.teardown()
    }

    // MARK: - Private Helpers

    private func makeRootView(store: StatsStore, autoLoad: Bool) -> AnyView {
        let swiftUIScheme: ColorScheme? = {
            switch colorSchemePreference {
            case .system: return nil
            case .light: return .light
            case .dark: return .dark
            }
        }()
        return AnyView(
            StatsView(
                model: store,
                autoLoad: autoLoad
            )
            .preferredColorScheme(swiftUIScheme)
            .environment(\.anulusIncreasedContrastOverride, increasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, reduceTransparencyOverride)
        )
    }

    private func applyAppearance(to window: NSWindow, preference: AppColorSchemePreference) {
        if increasedContrastOverride {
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
