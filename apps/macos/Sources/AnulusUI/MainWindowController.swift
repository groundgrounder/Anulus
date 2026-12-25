import AnulusCore
import AppKit
import SwiftUI

/// Pure AppKit main window owner directly hosting `MainSplitViewController` as
/// `window.contentViewController`, owning the single `ChromeFocusGuard`, unified
/// toolbar minimum-size compensation, and native `window.beginSheet` modal panels.
@MainActor
public final class MainWindowController: NSWindowController, NSWindowDelegate {
    public let store: AppStore
    public let splitController: MainSplitViewController
    public let focusGuard: ChromeFocusGuard

    private weak var statusBarController: StatusBarController?
    private let onShouldClose: ((NSWindow) -> Bool)?

    private var presentedSheetID: UUID?
    private var presentedSheetWindow: NSWindow?
    private var sheetFocusGuard: ChromeFocusGuard?
    private var lastFocusSweepKey: String = ""

    private lazy var bridge = ObservationBridge(
        read: { [weak self] in
            guard let self else { return }
            _ = store.activeSheet?.id
            _ = store.colorSchemePreference
            #if DEBUG
            _ = store.inspectIncreasedContrastOverride
            _ = store.inspectReduceTransparencyOverride
            #endif
            _ = store.activeSessionId
            _ = store.activeSessionOverview
            _ = store.leftSidebarVisible
            _ = store.rightInspectorVisible
        },
        sync: { [weak self] in
            self?.refreshWindowState()
        }
    )

    public init(
        store: AppStore,
        initialSize: NSSize? = nil,
        statusBarController: StatusBarController? = nil,
        window customWindow: NSWindow? = nil,
        onShouldClose: ((NSWindow) -> Bool)? = nil
    ) {
        self.store = store
        self.statusBarController = statusBarController
        self.onShouldClose = onShouldClose
        self.splitController = MainSplitViewController(store: store)

        #if DEBUG
        let requestedSize = initialSize
            ?? store.launchOptions.windowSize
            ?? NSSize(width: 1360, height: 840)
        #else
        let requestedSize = initialSize ?? NSSize(width: 1360, height: 840)
        #endif
        let window = customWindow ?? NSWindow(
            contentRect: NSRect(origin: .zero, size: requestedSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        self.focusGuard = ChromeFocusGuard(window: window, mode: .mainWindow)
        super.init(window: window)

        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.titleVisibility = .visible
        window.titlebarAppearsTransparent = false
        window.titlebarSeparatorStyle = .none
        window.toolbarStyle = .unified
        syncWindowTitle(on: window)
        window.styleMask.insert(.fullSizeContentView)
        window.isMovableByWindowBackground = false
        window.initialFirstResponder = nil
        window.collectionBehavior.insert(.fullScreenPrimary)
        window.identifier = NSUserInterfaceItemIdentifier("anulus-main-window")
        window.setAccessibilityIdentifier("anulus-main-window")

        applyAppearance(to: window)
        InspectionWindowPolicy.prepareWindow(window)
        if NSApplication.shared.activationPolicy() == .prohibited {
            window.ignoresMouseEvents = true
        }
        window.setContentSize(requestedSize)
        window.center()

        let frame = window.frame
        splitController.view.frame = NSRect(origin: .zero, size: frame.size)
        window.contentViewController = splitController
        splitController.toolbarController.attach(to: window)
        window.setFrame(frame, display: false)
        updateMinimumFrameSize()
        window.delegate = self

        splitController.requestSync()
        bridge.request()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    public func present() {
        guard let window else { return }
        applyAppearance(to: window)
        InspectionWindowPolicy.prepareWindow(window)
        InspectionWindowPolicy.present(window)
        window.makeFirstResponder(nil)
        focusGuard.sweepIfNeeded()
        splitController.requestSync()
        bridge.request()
    }

    public func sweepFocusGuardIfNeeded() {
        focusGuard.sweepIfNeeded()
    }

    public func updateMinimumFrameSize() {
        guard let window else { return }
        let target = NSSize(
            width: ChromeMetrics.minWindowWidth,
            height: ChromeMetrics.minWindowHeight
        )
        guard window.minSize != target else { return }
        window.minSize = target
        // Unified toolbars can add bar height into minSize on read-back; compensate by the delta.
        let extraHeight = window.minSize.height - target.height
        if extraHeight > 0 {
            window.minSize = NSSize(width: target.width, height: target.height - extraHeight)
        }
    }

    public func teardown() {
        if let window, let sheetWindow = presentedSheetWindow {
            window.endSheet(sheetWindow)
        }
        presentedSheetWindow = nil
        presentedSheetID = nil
        sheetFocusGuard = nil
        window?.delegate = nil
        window?.orderOut(nil)
        window?.close()
    }

    // MARK: - NSWindowDelegate

    public func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard sender === window else { return true }
        if let onShouldClose {
            return onShouldClose(sender)
        }
        if let statusBarController {
            statusBarController.hideMainWindowToMenuBar(sender)
            return false
        }
        return true
    }

    public func windowWillClose(_ notification: Notification) {
        if let window, let sheetWindow = presentedSheetWindow {
            window.endSheet(sheetWindow)
        }
        presentedSheetWindow = nil
        presentedSheetID = nil
        sheetFocusGuard = nil
    }

    // MARK: - Reactive State & Native Sheet Presentation

    private func refreshWindowState() {
        guard let window else { return }
        syncWindowTitle(on: window)
        applyAppearance(to: window)
        if let sheetWindow = presentedSheetWindow {
            applyAppearance(to: sheetWindow)
        }
        #if DEBUG
        store.settingsWindowController.applyAppearance(
            store.colorSchemePreference,
            increasedContrastOverride: store.inspectIncreasedContrastOverride,
            reduceTransparencyOverride: store.inspectReduceTransparencyOverride
        )
        store.statsWindowController.applyAppearance(
            store.colorSchemePreference,
            increasedContrastOverride: store.inspectIncreasedContrastOverride,
            reduceTransparencyOverride: store.inspectReduceTransparencyOverride
        )
        #else
        store.settingsWindowController.applyAppearance(store.colorSchemePreference)
        store.statsWindowController.applyAppearance(store.colorSchemePreference)
        #endif

        let sweepKey = "\(store.activeSessionId ?? "")|\(store.leftSidebarVisible)|\(store.rightInspectorVisible)"
        if sweepKey != lastFocusSweepKey {
            lastFocusSweepKey = sweepKey
            focusGuard.sweepIfNeeded()
        }

        syncSheetPresentation(on: window)
    }

    private func syncWindowTitle(on window: NSWindow) {
        let nextTitle: String
        let nextSubtitle: String
        if let overview = store.activeSessionOverview {
            nextTitle = SidebarProjection.sessionDisplayName(
                overview,
                isChild: overview.parentSessionId != nil
            )
            nextSubtitle = Self.windowSubtitle(for: overview)
        } else {
            nextTitle = L10n.string("app.title")
            nextSubtitle = ""
        }
        if window.title != nextTitle {
            window.title = nextTitle
        }
        if window.subtitle != nextSubtitle {
            window.subtitle = nextSubtitle
        }
    }

    private static func windowSubtitle(for overview: SessionOverviewInfo) -> String {
        guard overview.role != .verify else { return "" }
        switch SidebarProjection.visualState(for: overview) {
        case .running:
            return L10n.string("status.running")
        case .attention(.approval):
            return L10n.string("status.approval")
        case .attention(.userInput):
            return L10n.string("status.user_input")
        case .attention(.waitingReply):
            return L10n.string("status.waiting_reply")
        case .ready, .exited:
            return ""
        }
    }

    private func syncSheetPresentation(on window: NSWindow) {
        if let existingSheetWindow = presentedSheetWindow,
           store.activeSheet?.id != presentedSheetID {
            window.endSheet(existingSheetWindow)
            return
        }

        guard presentedSheetWindow == nil, let sheet = store.activeSheet else { return }

        let hosting = NSHostingController(rootView: makeSheetContent(sheet))
        hosting.sizingOptions = []
        let size = Self.sheetContentSize(for: sheet)
        let sheetWindow = NSWindow(
            contentRect: NSRect(origin: .zero, size: size),
            styleMask: [.titled],
            backing: .buffered,
            defer: false
        )
        sheetWindow.isReleasedWhenClosed = false
        sheetWindow.contentViewController = hosting
        sheetWindow.setContentSize(size)
        sheetWindow.initialFirstResponder = nil
        applyAppearance(to: sheetWindow)
        if InspectionWindowPolicy.isBackground {
            var behavior = sheetWindow.collectionBehavior
            behavior.insert(.ignoresCycle)
            behavior.remove(.moveToActiveSpace)
            sheetWindow.collectionBehavior = behavior
            sheetWindow.hidesOnDeactivate = false
        }
        if NSApplication.shared.activationPolicy() == .prohibited {
            sheetWindow.ignoresMouseEvents = true
        }

        sheetFocusGuard = ChromeFocusGuard(window: sheetWindow, mode: .sheet)

        presentedSheetID = sheet.id
        presentedSheetWindow = sheetWindow
        store.sheetDidAppear(id: sheet.id)

        window.beginSheet(sheetWindow) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.handleSheetEnded(id: sheet.id, sheetWindow: sheetWindow)
            }
        }
        sheetWindow.makeFirstResponder(nil)
        sheetFocusGuard?.sweepIfNeeded()
    }

    private func handleSheetEnded(id: UUID, sheetWindow: NSWindow) {
        if presentedSheetWindow === sheetWindow {
            presentedSheetWindow = nil
            presentedSheetID = nil
            sheetFocusGuard = nil
        }
        sheetWindow.orderOut(nil)
        if store.activeSheet?.id == id {
            store.dismissSheet(id: id)
        }
        store.sheetDidDismiss()
        bridge.request()
    }

    private static func sheetContentSize(for sheet: AppSheet) -> NSSize {
        switch sheet.content {
        case .newSession:
            return NewSessionSheetView.preferredContentSize
        case .diagnostics:
            return NSSize(width: 560, height: 420)
        }
    }

    private func makeSheetContent(_ sheet: AppSheet) -> AnyView {
        let content: AnyView
        switch sheet.content {
        case let .newSession(draft):
            content = AnyView(
                NewSessionSheetView(
                    initialDraft: draft,
                    engines: store.choices.engines,
                    onCancel: { [weak store] in store?.dismissSheet(id: sheet.id) },
                    onCreate: { [weak store] updatedDraft in
                        guard store?.activeSheet?.id == sheet.id else { return }
                        store?.submitNewSession(updatedDraft)
                    }
                )
            )
        case .diagnostics:
            content = AnyView(
                DiagnosticsView(
                    store: store,
                    onClose: { [weak store] in store?.dismissSheet(id: sheet.id) }
                )
            )
        }
        #if DEBUG
        return AnyView(
            content
                .preferredColorScheme(store.preferredSwiftUIColorScheme)
                .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
                .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
        )
        #else
        return AnyView(
            content
                .preferredColorScheme(store.preferredSwiftUIColorScheme)
        )
        #endif
    }

    private func applyAppearance(to targetWindow: NSWindow) {
        #if DEBUG
        if store.inspectIncreasedContrastOverride {
            targetWindow.appearance = NSAppearance(
                named: store.colorSchemePreference == .dark
                    ? .accessibilityHighContrastDarkAqua
                    : .accessibilityHighContrastAqua
            )
            return
        }
        #endif
        switch store.colorSchemePreference {
        case .system:
            targetWindow.appearance = nil
        case .light:
            targetWindow.appearance = NSAppearance(named: .aqua)
        case .dark:
            targetWindow.appearance = NSAppearance(named: .darkAqua)
        }
    }
}
