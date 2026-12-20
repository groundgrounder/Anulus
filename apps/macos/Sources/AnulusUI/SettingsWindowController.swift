import AnulusCore
import AppKit
import SwiftUI

/// Owns the native non-modal independent Settings `NSWindow` for an `AppStore`.
/// Reuses and focuses a single window instance across repeated clicks / `Cmd+,`, honors
/// `InspectionWindowPolicy` so background tests and captures never steal foreground focus,
/// and pairs `ChromeFocusGuard(mode: .settings)` so the General tab never shows a focus ring on open.
@MainActor
public final class SettingsWindowController: NSObject, NSWindowDelegate {
    public private(set) var window: NSWindow?
    public private(set) var activeStore: SettingsStore?

    private var hostingController: NSHostingController<AnyView>?
    private var focusGuard: ChromeFocusGuard?
    private var colorSchemePreference: AppColorSchemePreference = .system
    private var increasedContrastOverride: Bool = false
    private var reduceTransparencyOverride: Bool = false
    private var onSavedCallback: ((HostChoicesInfo, [String]?, SettingsStore) -> Void)?
    private var onReloadConfigCallback: (() -> Void)?
    private var isClosingProgrammatically = false

    public var isVisible: Bool {
        window?.isVisible == true && activeStore != nil
    }

    public func present(
        store: SettingsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false,
        onReloadConfig: @escaping () -> Void,
        onSaved: @escaping (HostChoicesInfo, [String]?, SettingsStore) -> Void
    ) {
        self.colorSchemePreference = colorScheme
        self.increasedContrastOverride = increasedContrastOverride
        self.reduceTransparencyOverride = reduceTransparencyOverride
        self.onReloadConfigCallback = onReloadConfig
        self.onSavedCallback = onSaved

        let previousStore = activeStore
        if previousStore !== store {
            previousStore?.teardown()
            activeStore = store
        }

        let rootView = makeRootView(store: store, autoLoad: autoLoad)
        if let existingWindow = window, let hostingController {
            hostingController.rootView = rootView
            applyAppearance(to: existingWindow, preference: colorScheme)
            existingWindow.title = L10n.string("sidebar.settings")
            InspectionWindowPolicy.prepareWindow(existingWindow)
            InspectionWindowPolicy.present(existingWindow)
            focusGuard?.sweepIfNeeded()
            return
        }

        let hosting = NSHostingController(rootView: rootView)
        hosting.sizingOptions = []

        let contentRect = NSRect(x: 0, y: 0, width: 860, height: 580)
        let settingsWindow = NSWindow(
            contentRect: contentRect,
            styleMask: [.titled, .closable, .miniaturizable],
            backing: .buffered,
            defer: false
        )
        settingsWindow.title = L10n.string("sidebar.settings")
        settingsWindow.titleVisibility = .visible
        settingsWindow.titlebarAppearsTransparent = false
        settingsWindow.isReleasedWhenClosed = false
        settingsWindow.initialFirstResponder = nil
        settingsWindow.delegate = self
        settingsWindow.contentViewController = hosting
        settingsWindow.setContentSize(contentRect.size)
        settingsWindow.minSize = NSSize(width: 780, height: 520)
        settingsWindow.center()
        settingsWindow.setAccessibilityIdentifier("anulus-settings-window")

        applyAppearance(to: settingsWindow, preference: colorScheme)
        InspectionWindowPolicy.prepareWindow(settingsWindow)
        if NSApplication.shared.activationPolicy() == .prohibited {
            settingsWindow.ignoresMouseEvents = true
        }

        self.window = settingsWindow
        self.hostingController = hosting
        self.focusGuard = ChromeFocusGuard(window: settingsWindow, mode: .settings)

        InspectionWindowPolicy.present(settingsWindow)
        settingsWindow.makeFirstResponder(nil)
        focusGuard?.sweepIfNeeded()
    }

    /// Brings an already-open Settings window to focus (respecting `InspectionWindowPolicy`).
    public func focusExistingWindow(colorScheme: AppColorSchemePreference) {
        self.colorSchemePreference = colorScheme
        guard let window else { return }
        applyAppearance(to: window, preference: colorScheme)
        InspectionWindowPolicy.prepareWindow(window)
        InspectionWindowPolicy.present(window)
        focusGuard?.sweepIfNeeded()
    }

    public func replaceStore(
        _ newStore: SettingsStore,
        autoLoad: Bool,
        colorScheme: AppColorSchemePreference,
        increasedContrastOverride: Bool = false,
        reduceTransparencyOverride: Bool = false
    ) {
        guard let window, let hostingController else { return }
        self.colorSchemePreference = colorScheme
        self.increasedContrastOverride = increasedContrastOverride
        self.reduceTransparencyOverride = reduceTransparencyOverride
        if activeStore !== newStore {
            activeStore?.teardown()
            activeStore = newStore
        }
        hostingController.rootView = makeRootView(store: newStore, autoLoad: autoLoad)
        applyAppearance(to: window, preference: colorScheme)
        focusGuard?.sweepIfNeeded()
    }

    public func applyAppearance(_ preference: AppColorSchemePreference) {
        self.colorSchemePreference = preference
        guard let window else { return }
        applyAppearance(to: window, preference: preference)
        if let activeStore, let hostingController {
            hostingController.rootView = makeRootView(store: activeStore, autoLoad: false)
        }
    }

    public func close(matching expectedStore: SettingsStore? = nil) {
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

    private func makeRootView(store: SettingsStore, autoLoad: Bool) -> AnyView {
        let swiftUIScheme: ColorScheme? = {
            switch colorSchemePreference {
            case .system: return nil
            case .light: return .light
            case .dark: return .dark
            }
        }()
        return AnyView(
            SettingsView(
                model: store,
                autoLoad: autoLoad,
                onCancel: { [weak self, weak store] in
                    self?.close(matching: store)
                },
                onSaved: { [weak self, weak store] choices, externalEditor in
                    guard let self, let store else { return }
                    self.onSavedCallback?(choices, externalEditor, store)
                },
                onReloadConfig: { [weak self] in
                    self?.onReloadConfigCallback?()
                }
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
