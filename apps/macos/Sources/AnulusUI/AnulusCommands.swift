import AppKit
import SwiftUI

/// Single source of truth for macOS menu bar commands and standard keyboard shortcuts.
/// Covers App, File, Edit, View, Statistics, Window, and Help menu groups.
public struct AnulusCommands: Commands {
    @Bindable var store: AppStore
    let onRequestQuit: () -> Void
    let onShowAbout: () -> Void

    public init(
        store: AppStore,
        onRequestQuit: @escaping () -> Void,
        onShowAbout: @escaping () -> Void
    ) {
        self.store = store
        self.onRequestQuit = onRequestQuit
        self.onShowAbout = onShowAbout
    }

    public var body: some Commands {
        // 1. App Menu (About, Settings Cmd+,, Quit Cmd+Q; Services/Hide preserved natively)
        CommandGroup(replacing: .appInfo) {
            Button(L10n.string("menu.about")) {
                onShowAbout()
            }
        }
        CommandGroup(replacing: .appSettings) {
            Button(L10n.string("menu.settings")) {
                store.openSettingsWindow()
            }
            .keyboardShortcut(",", modifiers: .command)
        }
        CommandGroup(replacing: .appTermination) {
            Button(L10n.string("menu.quit")) {
                onRequestQuit()
            }
            .keyboardShortcut("q", modifiers: .command)
        }

        // 2. File Menu (New Session Cmd+N, Reload Cmd+R, Save File Cmd+S, Close Window Cmd+W)
        CommandGroup(replacing: .newItem) {
            Button(L10n.string("menu.new_session")) {
                store.presentNewSessionSheet()
            }
            .keyboardShortcut("n", modifiers: .command)
            .disabled(store.overview.workspaces.isEmpty)

            Button(L10n.string("menu.reload_config")) {
                Task { await store.reloadConfiguration() }
            }
            .keyboardShortcut("r", modifiers: .command)
        }
        CommandGroup(replacing: .saveItem) {
            Button(L10n.string("menu.save_file")) {
                Task { await store.saveInspectedFile() }
            }
            .keyboardShortcut("s", modifiers: .command)
            .disabled(!store.inspector.canSave)

            Divider()

            Button(L10n.string("menu.close_window")) {
                NSApp.keyWindow?.performClose(nil)
            }
            .keyboardShortcut("w", modifiers: .command)
        }

        // 3. Edit Menu (Standard Undo/Redo/Cut/Copy/Paste/Select All retained natively by SwiftUI)

        // 4. View Menu (Toggle Left Sidebar Cmd+Ctrl+S, Toggle Files Opt+Cmd+I, Appearance)
        CommandGroup(after: .sidebar) {
            Button(store.leftSidebarVisible
                   ? L10n.string("menu.hide_sidebar")
                   : L10n.string("menu.show_sidebar")) {
                store.leftSidebarVisible.toggle()
            }
            .keyboardShortcut("s", modifiers: [.command, .control])

            Button(store.rightInspectorVisible
                   ? L10n.string("menu.hide_files")
                   : L10n.string("menu.show_files")) {
                store.rightInspectorVisible.toggle()
            }
            .keyboardShortcut("i", modifiers: [.option, .command])

            Divider()

            Picker(
                L10n.string("menu.appearance"),
                selection: Binding(
                    get: { store.colorSchemePreference },
                    set: { store.setColorScheme($0) }
                )
            ) {
                Text(L10n.string("appearance.system")).tag(AppColorSchemePreference.system)
                Text(L10n.string("appearance.light")).tag(AppColorSchemePreference.light)
                Text(L10n.string("appearance.dark")).tag(AppColorSchemePreference.dark)
            }
        }

        // 5. Statistics Menu (independent top-level menu between View and Window)
        CommandMenu(L10n.string("menu.stats")) {
            Button(L10n.string("stats.nav.overview")) {
                store.openStatsWindow(section: .overview)
            }
            .keyboardShortcut("1", modifiers: [.option, .command])

            Button(L10n.string("stats.nav.usage")) {
                store.openStatsWindow(section: .usage)
            }
            .keyboardShortcut("2", modifiers: [.option, .command])

            Button(L10n.string("stats.nav.quality")) {
                store.openStatsWindow(section: .quality)
            }
            .keyboardShortcut("3", modifiers: [.option, .command])

            Button(L10n.string("stats.nav.rhythm")) {
                store.openStatsWindow(section: .rhythm)
            }
            .keyboardShortcut("4", modifiers: [.option, .command])

            Button(L10n.string("stats.nav.runs")) {
                store.openStatsWindow(section: .runs)
            }
            .keyboardShortcut("5", modifiers: [.option, .command])
        }

        // 6. Help Menu
        CommandGroup(replacing: .help) {
            Button(L10n.string("menu.diagnostics")) {
                store.openDiagnosticsSheet()
            }
        }
    }
}

/// Pure close/termination confirmation decision helper (testable without UI popups).
public enum WindowCloseGuard {
    public nonisolated static func requiresConfirmation(
        hasRunningWork: Bool,
        hasUnsavedFile: Bool = false
    ) -> Bool {
        hasRunningWork || hasUnsavedFile
    }

    @MainActor
    static func confirm(hasUnsavedFile: Bool) -> Bool {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = L10n.string("quit.alert.title")
        alert.informativeText = hasUnsavedFile
            ? L10n.string("quit.alert.unsaved_message")
            : L10n.string("quit.alert.message")
        alert.addButton(withTitle: L10n.string("action.quit"))
        alert.addButton(withTitle: L10n.string("action.cancel"))
        return alert.runModal() == .alertFirstButtonReturn
    }
}

/// Application delegate owning `MainWindowController`, enforcing `InspectionWindowPolicy`,
/// hide-to-menu-bar background persistence, App Nap assertion tracking, and
/// `host.hasRunningWork()` quit confirmation.
@MainActor
public final class AnulusAppDelegate: NSObject, NSApplicationDelegate {
    public weak var store: AppStore?
    public private(set) var mainWindowController: MainWindowController?
    public var mainWindow: NSWindow? { mainWindowController?.window }
    public let statusBarController: StatusBarController
    private var didFinishLaunching = false
    private var didBootstrapMainWindow = false
    private var confirmedTermination = false
    private var terminationPending = false
    #if DEBUG
    private var snapshotStarted = false
    #endif

    public override init() {
        self.statusBarController = StatusBarController()
        super.init()
        configureStatusBarCallbacks()
    }

    public init(statusBarController: StatusBarController) {
        self.statusBarController = statusBarController
        super.init()
        configureStatusBarCallbacks()
    }

    private func configureStatusBarCallbacks() {
        statusBarController.onShowWindow = { [weak self] in
            self?.restoreMainWindow()
        }
        statusBarController.onOpenStats = { [weak self] in
            self?.openStatsWindow()
        }
        statusBarController.onRequestQuit = { [weak self] in
            self?.requestQuit()
        }
    }

    public func bindStore(_ store: AppStore) {
        guard self.store !== store else { return }
        self.store = store
        store.onRunningStateChanged = { [weak self] count in
            self?.statusBarController.updateRunningCount(count)
        }
        statusBarController.updateRunningCount(store.activeRunningSessionCount)
        bootstrapMainWindowIfReady()
    }

    public func applicationWillFinishLaunching(_ notification: Notification) {
        InspectionWindowPolicy.configureApplication()
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        didFinishLaunching = true
        NSWindow.allowsAutomaticWindowTabbing = false
        InspectionWindowPolicy.configureApplication()
        store?.applyAppearanceToApplication()
        if !InspectionWindowPolicy.isBackground {
            statusBarController.installStatusItemIfNeeded()
        }
        if let store {
            statusBarController.updateRunningCount(store.activeRunningSessionCount)
        }
        bootstrapMainWindowIfReady()
    }

    @discardableResult
    public func ensureMainWindowController(
        initialSize: NSSize? = nil,
        window customWindow: NSWindow? = nil
    ) -> MainWindowController? {
        if let existing = mainWindowController {
            return existing
        }
        guard let store else { return nil }
        let controller = MainWindowController(
            store: store,
            initialSize: initialSize,
            statusBarController: statusBarController,
            window: customWindow,
            onShouldClose: { [weak self] sender in
                self?.handleMainWindowShouldClose(sender) ?? true
            }
        )
        mainWindowController = controller
        return controller
    }

    private func bootstrapMainWindowIfReady() {
        guard didFinishLaunching, !didBootstrapMainWindow, let store else { return }
        didBootstrapMainWindow = true
        store.applyAppearanceToApplication()
        statusBarController.updateRunningCount(store.activeRunningSessionCount)
        let controller = ensureMainWindowController()
        controller?.present()
        #if DEBUG
        if store.launchOptions.inspectScene == nil {
            Task { @MainActor in
                await store.start()
            }
        }
        triggerSnapshotIfRequested()
        #else
        Task { @MainActor in
            await store.start()
        }
        #endif
    }

    private func handleMainWindowShouldClose(_ sender: NSWindow) -> Bool {
        if confirmedTermination {
            return true
        }
        if mainWindow === sender {
            statusBarController.hideMainWindowToMenuBar(sender)
            return false
        }
        return true
    }

    public nonisolated static func resolveApplicationVersion(bundle: Bundle = .main) -> String {
        if let raw = bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                return trimmed
            }
        }
        return "0.3.0"
    }

    public func showAboutPanel() {
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: L10n.string("app.title"),
            .applicationVersion: Self.resolveApplicationVersion(),
        ])
    }

    public func requestQuit() {
        // AppKit may enter a nested run loop while awaiting the termination reply.
        // Call it from the run loop so an executing main-actor job can return first.
        RunLoop.main.perform {
            MainActor.assumeIsolated { NSApp.terminate(nil) }
        }
    }

    public func restoreMainWindow() {
        let controller = ensureMainWindowController()
        statusBarController.restoreMainWindow(controller?.window)
        controller?.sweepFocusGuardIfNeeded()
    }

    public func openStatsWindow(section: StatsSection? = nil) {
        store?.openStatsWindow(section: section)
        InspectionWindowPolicy.present(store?.statsWindow, ignoringOtherApps: true)
    }

    public func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            restoreMainWindow()
        }
        return true
    }

    public func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let store else {
            statusBarController.teardown()
            return .terminateNow
        }
        guard !terminationPending else { return .terminateLater }
        terminationPending = true
        Task {
            if !confirmedTermination {
                let needsConfirmation = await store.requiresShutdownConfirmation()
                if needsConfirmation && !WindowCloseGuard.confirm(hasUnsavedFile: store.inspector.hasUnsavedEdits) {
                    terminationPending = false
                    sender.reply(toApplicationShouldTerminate: false)
                    return
                }
            }
            confirmedTermination = true
            statusBarController.teardown()
            mainWindowController?.teardown()
            await store.shutdown().value
            sender.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }

    public func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    #if DEBUG
    public func triggerSnapshotIfRequested() {
        guard !snapshotStarted,
              let store,
              let outputPath = store.launchOptions.snapshotOutputPath,
              !outputPath.isEmpty,
              let controller = ensureMainWindowController() else {
            return
        }
        snapshotStarted = true
        Task { @MainActor in
            do {
                try await SnapshotRunner.run(
                    store: store,
                    windowController: controller,
                    outputPath: outputPath
                )
                self.confirmedTermination = true
                self.statusBarController.teardown()
                self.requestQuit()
            } catch {
                fputs("Anulus snapshot failed: \(error)\n", stderr)
                self.statusBarController.teardown()
                await store.shutdown().value
                exit(1)
            }
        }
    }
    #endif
}
