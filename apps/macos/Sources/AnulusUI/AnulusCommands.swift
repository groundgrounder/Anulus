import AppKit
import SwiftUI

/// Single source of truth for macOS menu bar commands and standard keyboard shortcuts.
/// Covers all six standard macOS menu groups: App, File, Edit, View, Window, Help.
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
                store.activePlaceholderPanel = .settings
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
                store.saveInspectedFile()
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

        // 5. Window Menu (Standard macOS Window menu retained natively)

        // 6. Help Menu
        CommandGroup(replacing: .help) {
            Button(L10n.string("menu.diagnostics")) {
                store.activePlaceholderPanel = .diagnostics
            }
            .disabled(store.overview.diagnostics.isEmpty)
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
}

/// Application and main window delegate enforcing `InspectionWindowPolicy` and
/// `host.hasRunningWork()` safe close/quit interception.
@MainActor
public final class AnulusAppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    public weak var store: AppStore?
    public weak var mainWindow: NSWindow?
    private var confirmedTermination = false
    private var snapshotStarted = false

    public func applicationWillFinishLaunching(_ notification: Notification) {
        InspectionWindowPolicy.configureApplication()
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        InspectionWindowPolicy.configureApplication()
        store?.applyAppearanceToApplication()
    }

    public func registerMainWindow(_ window: NSWindow) {
        guard mainWindow !== window else { return }
        mainWindow = window
        window.delegate = self
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.styleMask.insert(.fullSizeContentView)
        window.isMovableByWindowBackground = false
        window.minSize = NSSize(width: 960, height: 620)
        window.collectionBehavior.insert(.fullScreenPrimary)
        if let requestedSize = store?.launchOptions.windowSize {
            window.setContentSize(requestedSize)
        }
        InspectionWindowPolicy.prepareWindow(window)
        if InspectionWindowPolicy.isBackground {
            InspectionWindowPolicy.present(window)
        }
        triggerSnapshotIfRequested()
    }

    public func showAboutPanel() {
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: L10n.string("app.title"),
            .applicationVersion: "0.3.0",
        ])
    }

    public func requestQuit() {
        NSApp.terminate(nil)
    }

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard !confirmedTermination,
              let store,
              WindowCloseGuard.requiresConfirmation(
                hasRunningWork: store.hasRunningWork(),
                hasUnsavedFile: store.inspector.isDirty
              ) else {
            store?.shutdown()
            return true
        }
        if presentCloseWarningAlert(
            hasUnsavedFile: store.inspector.isDirty,
            attachedTo: sender
        ) {
            confirmedTermination = true
            store.shutdown()
            return true
        }
        return false
    }

    public func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if confirmedTermination {
            store?.shutdown()
            return .terminateNow
        }
        guard let store else {
            return .terminateNow
        }
        if !WindowCloseGuard.requiresConfirmation(
            hasRunningWork: store.hasRunningWork(),
            hasUnsavedFile: store.inspector.isDirty
        ) {
            store.shutdown()
            return .terminateNow
        }
        if presentCloseWarningAlert(
            hasUnsavedFile: store.inspector.isDirty,
            attachedTo: mainWindow
        ) {
            confirmedTermination = true
            store.shutdown()
            return .terminateNow
        }
        return .terminateCancel
    }

    public func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }

    private func presentCloseWarningAlert(hasUnsavedFile: Bool, attachedTo window: NSWindow?) -> Bool {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = L10n.string("quit.alert.title")
        alert.informativeText = hasUnsavedFile
            ? L10n.string("quit.alert.unsaved_message")
            : L10n.string("quit.alert.message")
        alert.addButton(withTitle: L10n.string("action.quit"))
        alert.addButton(withTitle: L10n.string("action.cancel"))
        _ = window
        return alert.runModal() == .alertFirstButtonReturn
    }

    public func triggerSnapshotIfRequested() {
        guard !snapshotStarted,
              let store,
              let outputPath = store.launchOptions.snapshotOutputPath,
              !outputPath.isEmpty,
              let window = mainWindow else {
            return
        }
        snapshotStarted = true
        Task { @MainActor in
            do {
                try await SnapshotRunner.run(store: store, window: window, outputPath: outputPath)
                self.confirmedTermination = true
                store.shutdown()
                NSApp.terminate(nil)
            } catch {
                fputs("Anulus snapshot failed: \(error)\n", stderr)
                store.shutdown()
                exit(1)
            }
        }
    }
}
