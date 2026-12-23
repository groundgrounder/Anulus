import AnulusCore
import AppKit
import SwiftUI
@testable import AnulusUI

/// Non-intrusive background window harness for macOS unit tests.
/// Forces `.prohibited` activation policy and sub-normal window level (`orderBack(nil)`)
/// so Swift Testing suites never bounce the Dock, switch Spaces, or steal foreground focus.
@MainActor
enum TestWindowSupport {
    static let preferredActivationPolicy: NSApplication.ActivationPolicy = .prohibited
    static let backgroundWindowLevel = InspectionWindowPolicy.backgroundWindowLevel
    private static var configuredHost = false

    static func ensureBackgroundHost() {
        let app = NSApplication.shared
        if !configuredHost || app.activationPolicy() != preferredActivationPolicy {
            _ = app.setActivationPolicy(preferredActivationPolicy)
            configuredHost = true
        }
    }

    static func configure(_ window: NSWindow) {
        ensureBackgroundHost()
        window.isReleasedWhenClosed = false
        if window.level != backgroundWindowLevel {
            window.level = backgroundWindowLevel
        }
        window.ignoresMouseEvents = true
        window.hidesOnDeactivate = false
        var behavior = window.collectionBehavior
        behavior.insert(.ignoresCycle)
        behavior.remove(.moveToActiveSpace)
        if window.collectionBehavior != behavior {
            window.collectionBehavior = behavior
        }
    }

    static func present(_ window: NSWindow, firstResponder: NSResponder? = nil) {
        configure(window)
        window.orderBack(nil)
        if let firstResponder {
            _ = window.makeFirstResponder(firstResponder)
        }
    }
}

/// Deterministic test window intercepting accidental front-ordering while allowing
/// explicit `simulatesKeyWindow` assertions for Escape routing and responder tests.
@MainActor
final class NonIntrusiveTestWindow: NSWindow {
    var simulatesKeyWindow = false

    override init(
        contentRect: NSRect,
        styleMask style: NSWindow.StyleMask,
        backing backingStoreType: NSWindow.BackingStoreType,
        defer flag: Bool
    ) {
        super.init(contentRect: contentRect, styleMask: style, backing: backingStoreType, defer: flag)
        isReleasedWhenClosed = false
    }

    override var canBecomeKey: Bool { true }
    override var isKeyWindow: Bool { simulatesKeyWindow || super.isKeyWindow }

    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

    override func makeKeyAndOrderFront(_ sender: Any?) {
        TestWindowSupport.present(self)
    }

    override func orderFront(_ sender: Any?) {
        TestWindowSupport.present(self)
    }

    override func orderFrontRegardless() {
        TestWindowSupport.present(self)
    }

    override func makeKey() {
        TestWindowSupport.present(self)
    }
}


@MainActor
func mountTestWindow<Content: View>(
    _ content: Content,
    size: NSSize = NSSize(width: 1150, height: 720)
) -> NonIntrusiveTestWindow {
    let frame = NSRect(origin: .zero, size: size)
    let window = NonIntrusiveTestWindow(
        contentRect: frame,
        styleMask: [.titled, .closable, .resizable, .fullSizeContentView],
        backing: .buffered,
        defer: false
    )
    let hostingView = NSHostingView(rootView: content)
    hostingView.frame = frame
    window.contentView = hostingView
    TestWindowSupport.present(window)
    return window
}

@MainActor
func mountMainWindowController(
    store: AppStore,
    size: NSSize = NSSize(width: 1360, height: 840),
    customWindow: NonIntrusiveTestWindow? = nil
) -> MainWindowController {
    TestWindowSupport.ensureBackgroundHost()
    let window = customWindow ?? NonIntrusiveTestWindow(
        contentRect: NSRect(origin: .zero, size: size),
        styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
        backing: .buffered,
        defer: false
    )
    let controller = MainWindowController(
        store: store,
        initialSize: size,
        window: window
    )
    controller.present()
    return controller
}

@MainActor
func findSplitShellController(in window: NSWindow) -> MainSplitViewController? {
    if let controller = window.contentViewController as? MainSplitViewController {
        return controller
    }
    func search(_ view: NSView?) -> MainSplitViewController? {
        guard let view else { return nil }
        if let split = view as? TrackingSplitView,
           let controller = split.delegate as? MainSplitViewController {
            return controller
        }
        var responder = view.nextResponder
        while let current = responder {
            if let controller = current as? MainSplitViewController {
                return controller
            }
            responder = current.nextResponder
        }
        for child in view.subviews {
            if let found = search(child) {
                return found
            }
        }
        return nil
    }
    return search(window.contentView)
}

@MainActor
func collectAppKitViews<View: NSView>(
    _ type: View.Type,
    in root: NSView?,
    matching predicate: (View) -> Bool = { _ in true }
) -> [View] {
    guard let root else { return [] }
    var results: [View] = []
    if let view = root as? View, predicate(view) {
        results.append(view)
    }
    for child in root.subviews {
        results.append(contentsOf: collectAppKitViews(type, in: child, matching: predicate))
    }
    return results
}

@MainActor
func collectAccessibilityIdentifiers(in root: NSView?) -> Set<String> {
    guard let root else { return [] }
    root.layoutSubtreeIfNeeded()
    root.window?.displayIfNeeded()
    var ids: Set<String> = []
    var visited: Set<ObjectIdentifier> = []
    let idSelector = #selector(NSAccessibilityProtocol.accessibilityIdentifier)
    let childrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildren)
    let navChildrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildrenInNavigationOrder)

    func visit(_ object: AnyObject) {
        let key = ObjectIdentifier(object)
        guard visited.insert(key).inserted else { return }
        if object.responds(to: idSelector),
           let id = object.perform(idSelector)?.takeUnretainedValue() as? String,
           !id.isEmpty {
            ids.insert(id)
        }
        if object.responds(to: childrenSelector),
           let children = object.perform(childrenSelector)?.takeUnretainedValue() as? [AnyObject] {
            for child in children {
                visit(child)
            }
        }
        if object.responds(to: navChildrenSelector),
           let children = object.perform(navChildrenSelector)?.takeUnretainedValue() as? [AnyObject] {
            for child in children {
                visit(child)
            }
        }
        if let view = object as? NSView {
            let id = view.accessibilityIdentifier()
            if !id.isEmpty { ids.insert(id) }
            for sub in view.subviews {
                visit(sub)
            }
        }
    }

    visit(root)
    return ids
}

@MainActor
func findViewByClassName(containing needle: String, in root: NSView?) -> NSView? {
    guard let root else { return nil }
    if NSStringFromClass(type(of: root)).contains(needle) {
        return root
    }
    for child in root.subviews {
        if let found = findViewByClassName(containing: needle, in: child) {
            return found
        }
    }
    return nil
}

@MainActor
func pumpTestWindow(_ window: NSWindow) async {
    window.contentView?.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
    try? await Task.sleep(for: .milliseconds(35))
    window.contentView?.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
}

@MainActor
func findAppKitView<View: NSView>(
    _ type: View.Type, in root: NSView?, matching predicate: (View) -> Bool = { _ in true }
) -> View? {
    guard let root else { return nil }
    if let view = root as? View, predicate(view) { return view }
    for child in root.subviews {
        if let found = findAppKitView(type, in: child, matching: predicate) { return found }
    }
    return nil
}

@MainActor
func waitForNativeSheet(in window: NSWindow) async throws -> NSWindow {
    let deadline = ContinuousClock.now + .seconds(3)
    while ContinuousClock.now < deadline {
        await pumpTestWindow(window)
        if let sheet = window.attachedSheet, sheet.contentView != nil {
            return sheet
        }
    }
    throw CocoaError(.userCancelled)
}

/// Safe `AnulusHostHandle` test base overriding every UniFFI method so zero-handle
/// stubs can never dereference a null Rust handle (preventing SIGSEGV).
class BaseStubHostHandle: AnulusHostHandle, @unchecked Sendable {
    private let catalogStubLock = NSLock()
    private var _cachedCatalogHandler: (@Sendable () throws -> [EngineCatalogEntryInfo])?
    private var _probeCatalogHandler: (@Sendable (String) throws -> EngineCatalogEntryInfo)?
    private var _probeProtocolEngineHandler: (@Sendable (
        EngineConfigEntryInfo,
        String?,
        Bool?,
        UInt32?,
        ProtocolProbeCancellation?
    ) throws -> ProtocolProbeInfo)?

    init() {
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    func setCachedEngineCatalogHandler(_ handler: (@Sendable () throws -> [EngineCatalogEntryInfo])?) {
        catalogStubLock.withLock { _cachedCatalogHandler = handler }
    }

    func setProbeEngineCatalogHandler(_ handler: (@Sendable (String) throws -> EngineCatalogEntryInfo)?) {
        catalogStubLock.withLock { _probeCatalogHandler = handler }
    }

    func setProbeProtocolEngineHandler(
        _ handler: (@Sendable (
            EngineConfigEntryInfo,
            String?,
            Bool?,
            UInt32?,
            ProtocolProbeCancellation?
        ) throws -> ProtocolProbeInfo)?
    ) {
        catalogStubLock.withLock { _probeProtocolEngineHandler = handler }
    }

    override func busAddress() throws -> String { "" }
    override func cachedEngineCatalog() throws -> [EngineCatalogEntryInfo] {
        if let handler = catalogStubLock.withLock({ _cachedCatalogHandler }) {
            return try handler()
        }
        return []
    }
    override func cancelQueuedTurn(sessionId: String, queuedId: UInt64) throws -> String? { nil }
    override func cancelTurn(sessionId: String) throws {}
    override func choices() throws -> HostChoicesInfo { HostChoicesInfo(profiles: [], engines: []) }
    override func closeHost() {}
    override func configuredEngines() throws -> [EngineConfigEntryInfo] { [] }
    override func configuredProfiles() throws -> [ProfileConfigEntryInfo] { [] }
    override func configuredWorkspaces() throws -> WorkspacesConfigInfo {
        WorkspacesConfigInfo(
            level1: WorkspaceConfigEntryInfo(id: "root", path: "~/root"),
            level2: [],
            level3: []
        )
    }
    override func confirmDispatch(jobId: String, allow: Bool) throws -> String { "" }
    override func decideApproval(sessionId: String, approvalId: UInt64, decision: ApprovalDecisionInput) throws {}
    override func pendingUserInputs(sessionId: String) throws -> [UserInputRequestInfo] { [] }
    override func respondUserInput(sessionId: String, id: UInt64, answers: [UserInputAnswerInput]?) throws {}
    override func exportStats(format: StatsFormat, workspace: String?, hostFilter: String?) throws -> String { "" }
    override func hasActiveSessions() -> Bool { false }
    override func hasRunningWork() -> Bool { false }
    override func killSession(sessionId: String) throws {}
    override func listSessionHistory(workspace: String?) throws -> [SessionHistoryEntryInfo] { [] }
    override func loadSessionTranscript(sessionId: String) throws -> String? { nil }
    override func openSession(request: SessionRequestInput) throws -> String {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func overview() throws -> HostOverviewInfo { AppStore.emptyOverview }
    override func probeEngineCatalog(engine: String) throws -> EngineCatalogEntryInfo {
        if let handler = catalogStubLock.withLock({ _probeCatalogHandler }) {
            return try handler(engine)
        }
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func probeProtocolEngine(
        engine: EngineConfigEntryInfo,
        proxyToml: String?,
        strictDirect: Bool?,
        timeoutMs: UInt32?,
        cancellation: ProtocolProbeCancellation?
    ) throws -> ProtocolProbeInfo {
        if let handler = catalogStubLock.withLock({ _probeProtocolEngineHandler }) {
            return try handler(engine, proxyToml, strictDirect, timeoutMs, cancellation)
        }
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func recordHumanEvent(
        workspace: String,
        taskId: String,
        kind: EventKindInfo,
        reportPath: String?,
        artifactVersion: String?,
        summary: String
    ) throws -> String { "evt-stub" }
    override func reloadConfig() throws -> HostChoicesInfo { try choices() }
    override func resumeHistorySession(historySessionId: String, request: SessionRequestInput) throws -> String {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func resumeSession(request: SessionRequestInput, externalSessionId: String) throws -> String {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func runtimeSettings() throws -> RuntimeSettingsInfo {
        RuntimeSettingsInfo(
            confirmBeforeDispatch: false,
            skipAutoVerify: false,
            strictDirect: false,
            proxyToml: "",
            externalEditor: nil
        )
    }
    override func saveAllSettings(
        settings: RuntimeSettingsUpdateInput,
        workspaces: WorkspacesConfigInfo,
        engines: [EngineConfigEntryInfo]
    ) throws -> HostChoicesInfo {
        HostChoicesInfo(profiles: [], engines: engines.map(\.id))
    }
    override func saveFullSettings(
        settings: RuntimeSettingsUpdateInput,
        workspaces: WorkspacesConfigInfo,
        engines: [EngineConfigEntryInfo],
        profiles: [ProfileConfigEntryInfo]
    ) throws -> HostChoicesInfo {
        HostChoicesInfo(profiles: profiles.map(\.id), engines: engines.map(\.id))
    }
    override func saveSessionTranscript(sessionId: String, json: String) throws {}
    override func saveSessionTranscriptBounded(sessionId: String, json: String) throws -> Bool { false }
    override func saveSettingsAndEngines(
        settings: RuntimeSettingsUpdateInput,
        engines: [EngineConfigEntryInfo]
    ) throws -> HostChoicesInfo {
        HostChoicesInfo(profiles: [], engines: engines.map(\.id))
    }
    override func sessionControls(sessionId: String) throws -> SessionControlsInfo? { nil }
    override func sessionObservability(sessionId: String) throws -> ObservabilityInfo? { nil }
    override func sessionProtocol(sessionId: String) throws -> ProtocolSessionOverviewInfo? { nil }
    override func sessionReplayedEntries(sessionId: String) throws -> [ReplayedEntryInfo] { [] }
    override func setInheritedProxyEnv(env: [String: String]) throws {}
    override func setSessionModel(sessionId: String, modelId: String) throws {}
    override func setSessionPermissionMode(sessionId: String, mode: PermissionModeInfo) throws {}
    override func setSessionThoughtLevel(sessionId: String, levelId: String) throws {}
    override func statsReport(workspace: String?, hostFilter: String?) throws -> StatsReportInfo {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func submitTurn(sessionId: String, text: String) throws {}
    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func updateSessionTitle(sessionId: String, title: String) throws -> SessionHistoryEntryInfo {
        throw AnulusFfiError.Operation(message: "stub")
    }
}
