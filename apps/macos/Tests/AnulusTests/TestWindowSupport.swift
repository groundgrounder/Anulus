import AnulusCore
import AppKit
import CoreML
import CoreGraphics
import SwiftUI
import Testing
import Vision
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

/// Text recognized from a rendered window capture with a normalized `[0, 1] × [0, 1]`
/// bounding box using the bottom-left origin convention of Vision's `boundingBox`.
typealias RecognizedTextEntry = (text: String, bounds: CGRect)

/// Recognizes text from a real window capture.
///
/// Vision OCR runs first, retrying once with the CPU-only compute device when the
/// default GPU/ANE path fails (for example on virtualized headless macOS hosts).
/// When both Vision attempts throw, or when `preferAccessibilityFallback` is set
/// explicitly by a test, the capture is validated for real rendered pixels and the
/// window's accessibility tree is used instead of silently skipping assertions.
@MainActor
func recognizeWindowText(
    _ capture: CGImage,
    in window: NSWindow,
    recognitionLanguages: [String],
    useLanguageCorrection: Bool = false,
    customWords: [String] = [],
    preferAccessibilityFallback: Bool = false
) throws -> [RecognizedTextEntry] {
    assertRenderedBitmapNonBlank(capture)
    if !preferAccessibilityFallback {
        if let entries = recognizeTextWithVision(
            capture,
            recognitionLanguages: recognitionLanguages,
            useLanguageCorrection: useLanguageCorrection,
            customWords: customWords,
            forceCPUOnly: false
        ) {
            return entries
        }
        if let entries = recognizeTextWithVision(
            capture,
            recognitionLanguages: recognitionLanguages,
            useLanguageCorrection: useLanguageCorrection,
            customWords: customWords,
            forceCPUOnly: true
        ) {
            return entries
        }
    }
    return collectAccessibilityTextEntries(in: window.contentView, window: window)
}

/// Verifies the captured `CGImage` contains a real multi-color rendering rather than
/// a blank or single-color empty frame.
@MainActor
func assertRenderedBitmapNonBlank(
    _ image: CGImage,
    fileID: StaticString = #fileID,
    filePath: StaticString = #filePath,
    line: Int = #line,
    column: Int = #column
) {
    let summary = renderedBitmapPixelSummary(image)
    let isNonBlank = (summary?.distinctColors ?? 0) >= 4
        && (summary?.luminanceRange ?? 0) >= 0.02
        && (summary?.opaqueFraction ?? 0) >= 0.25
    #expect(
        isNonBlank,
        "Rendered capture must contain non-blank multi-color pixels (summary: \(String(describing: summary)))",
        sourceLocation: SourceLocation(fileID: "\(fileID)", filePath: "\(filePath)", line: line, column: column)
    )
}

/// Collects visible accessibility text and normalized window-space bounding boxes
/// from the `NSAccessibility` tree and AppKit subview tree.
///
/// SwiftUI exposes virtual accessibility elements that answer the public
/// accessibility selectors without formally conforming to
/// `NSAccessibilityProtocol`, and AppKit only materializes them once
/// `accessibilityEnhancedUserInterface` is enabled on the shared application.
@MainActor
func collectAccessibilityTextEntries(
    in root: NSView?,
    window: NSWindow
) -> [RecognizedTextEntry] {
    guard let root else { return [] }
    let app = NSApplication.shared
    let previousEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface") as? Bool
    if previousEnhanced != true {
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
    }
    defer {
        if previousEnhanced != true {
            app.setValue(previousEnhanced ?? false, forKey: "accessibilityEnhancedUserInterface")
        }
    }
    root.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
    window.displayIfNeeded()
    let bounds = root.bounds
    guard bounds.width > 0, bounds.height > 0 else { return [] }

    var entries: [RecognizedTextEntry] = []
    var visited: Set<ObjectIdentifier> = []
    let childrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildren)
    let navChildrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildrenInNavigationOrder)

    func visit(_ object: AnyObject) {
        let key = ObjectIdentifier(object)
        guard visited.insert(key).inserted else { return }

        if let frame = accessibilityFrameRect(of: object),
           let normalized = normalizedAccessibilityRect(frame, in: window, root: root) {
            var texts: [String] = []
            for candidate in accessibilityTextValues(of: object) {
                if let text = accessibilityText(candidate), !texts.contains(text) {
                    texts.append(text)
                }
            }
            for text in texts {
                entries.append((text: text, bounds: normalized))
            }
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
            for subview in view.subviews {
                visit(subview)
            }
        }
    }

    visit(root)
    return entries
}

@MainActor
private func accessibilityFrameRect(of object: AnyObject) -> NSRect? {
    if let accessible = object as? NSAccessibilityProtocol {
        return accessible.accessibilityFrame()
    }
    guard let nsObject = object as? NSObject,
          nsObject.responds(to: NSSelectorFromString("accessibilityFrame")) else { return nil }
    return (nsObject.value(forKey: "accessibilityFrame") as? NSValue)?.rectValue
}

@MainActor
private func accessibilityTextValues(of object: AnyObject) -> [Any?] {
    if let accessible = object as? NSAccessibilityProtocol {
        return [
            accessible.accessibilityValue(),
            accessible.accessibilityTitle(),
            accessible.accessibilityLabel(),
        ]
    }
    guard let nsObject = object as? NSObject else { return [] }
    let selectors = [
        NSSelectorFromString("accessibilityValue"),
        NSSelectorFromString("accessibilityTitle"),
        NSSelectorFromString("accessibilityLabel"),
    ]
    var values: [Any?] = []
    for selector in selectors where nsObject.responds(to: selector) {
        values.append(nsObject.perform(selector)?.takeUnretainedValue())
    }
    return values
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

private func accessibilityText(_ value: Any?) -> String? {
    let raw: String
    if let string = value as? String {
        raw = string
    } else if let attributed = value as? NSAttributedString {
        raw = attributed.string
    } else {
        return nil
    }
    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    return trimmed.isEmpty ? nil : trimmed
}

@MainActor
private func normalizedAccessibilityRect(
    _ screenFrame: NSRect,
    in window: NSWindow,
    root: NSView
) -> CGRect? {
    guard screenFrame.width > 0, screenFrame.height > 0,
          screenFrame.width.isFinite, screenFrame.height.isFinite,
          screenFrame.origin.x.isFinite, screenFrame.origin.y.isFinite else { return nil }
    let windowRect = window.convertFromScreen(screenFrame)
    let local = root.convert(windowRect, from: nil)
    let bounds = root.bounds
    let raw = CGRect(
        x: (local.minX - bounds.minX) / bounds.width,
        y: (local.minY - bounds.minY) / bounds.height,
        width: local.width / bounds.width,
        height: local.height / bounds.height
    )
    let clipped = raw.intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
    guard !clipped.isNull, clipped.width > 0.001, clipped.height > 0.001 else { return nil }
    return clipped
}

@MainActor
private func recognizeTextWithVision(
    _ capture: CGImage,
    recognitionLanguages: [String],
    useLanguageCorrection: Bool,
    customWords: [String],
    forceCPUOnly: Bool
) -> [RecognizedTextEntry]? {
    let request = VNRecognizeTextRequest()
    request.recognitionLanguages = recognitionLanguages
    request.usesLanguageCorrection = useLanguageCorrection
    request.customWords = customWords
    if forceCPUOnly {
        configureCPUOnly(request)
    }
    do {
        try VNImageRequestHandler(cgImage: capture).perform([request])
    } catch {
        return nil
    }
    return (request.results ?? []).compactMap { observation in
        observation.topCandidates(1).first.map { ($0.string, observation.boundingBox) }
    }
}

private func configureCPUOnly(_ request: VNRecognizeTextRequest) {
    guard let cpuDevice = MLComputeDevice.allComputeDevices.first(where: { device in
        if case .cpu = device { return true }
        return false
    }) else { return }
    let supported = (try? request.supportedComputeStageDevices) ?? [:]
    if supported.isEmpty {
        request.setComputeDevice(cpuDevice, for: .main)
        return
    }
    for (stage, devices) in supported {
        if devices.contains(where: { device in
            if case .cpu = device { return true }
            return false
        }) {
            request.setComputeDevice(cpuDevice, for: stage)
        }
    }
}

private func renderedBitmapPixelSummary(
    _ image: CGImage
) -> (distinctColors: Int, luminanceRange: Double, opaqueFraction: Double)? {
    let width = image.width
    let height = image.height
    guard width > 0, height > 0 else { return nil }
    let bytesPerRow = width * 4
    var pixels = [UInt8](repeating: 0, count: bytesPerRow * height)
    let rendered = pixels.withUnsafeMutableBytes { buffer -> Bool in
        guard let base = buffer.baseAddress,
              let context = CGContext(
                  data: base,
                  width: width,
                  height: height,
                  bitsPerComponent: 8,
                  bytesPerRow: bytesPerRow,
                  space: CGColorSpaceCreateDeviceRGB(),
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              ) else { return false }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        return true
    }
    guard rendered else { return nil }

    let step = max(1, min(width, height) / 256)
    var colors: Set<UInt32> = []
    var opaque = 0
    var samples = 0
    var minimumLuminance = 1.0
    var maximumLuminance = 0.0
    for y in Swift.stride(from: 0, to: height, by: step) {
        for x in Swift.stride(from: 0, to: width, by: step) {
            let offset = y * bytesPerRow + x * 4
            let alpha = pixels[offset + 3]
            samples += 1
            if alpha > 0 { opaque += 1 }
            let red = Int(pixels[offset])
            let green = Int(pixels[offset + 1])
            let blue = Int(pixels[offset + 2])
            let key = UInt32(red >> 4) << 8 | UInt32(green >> 4) << 4 | UInt32(blue >> 4)
            colors.insert(key)
            let luminance = (0.2126 * Double(red) + 0.7152 * Double(green) + 0.0722 * Double(blue)) / 255.0
            minimumLuminance = min(minimumLuminance, luminance)
            maximumLuminance = max(maximumLuminance, luminance)
        }
    }
    guard samples > 0 else { return nil }
    return (
        distinctColors: colors.count,
        luminanceRange: maximumLuminance - minimumLuminance,
        opaqueFraction: Double(opaque) / Double(samples)
    )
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
func drainMainDispatchQueue(hops: Int = 2) async {
    for _ in 0..<hops {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async {
                continuation.resume()
            }
        }
    }
}

@MainActor
func pumpTestWindow(_ window: NSWindow) async {
    await drainMainDispatchQueue()
    window.contentView?.layoutSubtreeIfNeeded()
    window.layoutIfNeeded()
    try? await Task.sleep(for: .milliseconds(35))
    await drainMainDispatchQueue()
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
    override func dismissExitedSession(sessionId: String) throws {}
    override func pendingUserInputs(sessionId: String) throws -> [UserInputRequestInfo] { [] }
    override func respondUserInput(sessionId: String, id: UInt64, answers: [UserInputAnswerInput]?) throws {}
    override func exportStats(format: StatsFormat, workspace: String?, hostFilter: String?) throws -> String { "" }
    override func hasActiveSessions() -> Bool { false }
    override func hasRunningWork() -> Bool { false }
    override func hostHello() throws -> HostHelloInfo {
        HostHelloInfo(
            protocolVersion: 1,
            appVersion: "0.5.2",
            hostId: "stub",
            os: "macos",
            arch: "arm64",
            capabilities: ["remote_fs_read"],
            workspaces: [],
            repos: []
        )
    }
    override func configuredPeers() -> [PeerEntryInfo] { [] }
    override func isRemotePeer() -> Bool { false }
    override func remotePeerId() -> String? { nil }
    override func isSharedDaemon() -> Bool { false }
    override func listPairedClients() throws -> [PairedClientInfo] { [] }
    override func listSessionDir(sessionId: String, relPath: String, maxEntries: UInt32) throws -> RemoteDirListingInfo {
        RemoteDirListingInfo(sessionId: sessionId, relPath: relPath, entries: [], truncated: false)
    }
    override func pairRemoteClient(label: String) throws -> PairingBundleInfo {
        throw AnulusFfiError.Invalid(message: "stub")
    }
    override func readSessionFile(sessionId: String, relPath: String, maxBytes: UInt64) throws -> RemoteFileContentInfo {
        RemoteFileContentInfo(sessionId: sessionId, relPath: relPath, content: nil, isBinary: false, truncated: false, totalBytes: 0)
    }
    override func revokePairedClient(clientId: String) throws -> Bool { false }
    override func shutdownSharedDaemon() throws {}
    override func killSession(sessionId: String) throws {}
    override func listSessionHistory(workspace: String?) throws -> [SessionHistoryEntryInfo] { [] }
    override func loadSessionTranscript(sessionId: String) throws -> String? { nil }
    override func openSession(request: SessionRequestInput) throws -> String {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func overview() throws -> HostOverviewInfo { AppStore.emptyOverview }
    override func overviewIfChanged(sinceRevision: UInt64?) throws -> HostOverviewUpdateInfo {
        let next = (sinceRevision ?? 0) &+ 1
        return HostOverviewUpdateInfo(revision: max(1, next), overview: try overview())
    }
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
