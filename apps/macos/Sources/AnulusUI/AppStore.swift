import AnulusCore
import AppKit
import Foundation
import SwiftUI

@MainActor
struct AppSheet: Identifiable {
    enum Content {
        case newSession(NewSessionDraft)
        case diagnostics
    }

    let id = UUID()
    let content: Content

    func teardown() {}
}

public struct NewSessionDraft: Equatable, Sendable {
    public var workspace: WorkspaceOverviewInfo
    public var engine: String
    public var model: String
    public var label: String
    public var proxyMode: ProxyModeChoice

    public enum ProxyModeChoice: String, CaseIterable, Equatable, Sendable {
        case followRules
        case forceEnable
        case forceDisable
    }
}

/// Top-level observable application controller coordinating host lifecycle, sessions,
/// left workspace tree, right file inspector, popovers/sheets, and close-time protection.
@Observable
@MainActor
public final class AppStore {
    public var launchOptions: LaunchOptions
    public var colorSchemePreference: AppColorSchemePreference
    public var leftSidebarVisible: Bool = true {
        didSet {
            if !leftSidebarVisible { historyWorkspaceId = nil }
        }
    }
    public var rightInspectorVisible: Bool = true {
        didSet {
            inspector.isInspectorVisible = rightInspectorVisible
        }
    }
    public private(set) var isMainWindowVisible: Bool = true {
        didSet {
            inspector.isHostWindowVisible = isMainWindowVisible
        }
    }
    public var leftSidebarWidth: CGFloat = ChromeMetrics.defaultLeftWidth
    public var rightInspectorWidth: CGFloat = ChromeMetrics.defaultRightWidth
    #if DEBUG
    var inspectIncreasedContrastOverride: Bool = false
    var inspectReduceTransparencyOverride: Bool = false
    var inspectForceInactiveToolbar: Bool = false
    #endif

    public nonisolated static let defaultFirstLaunchWorkspacePath = "~/anulus-workspace"
    public var isLoading: Bool = true
    public var needsFirstLaunchSetup: Bool = false
    public var firstLaunchWorkspacePath: String = AppStore.defaultFirstLaunchWorkspacePath
    public var firstLaunchError: String?
    public var isInitializingConfig: Bool = false
    public var configLoadError: String?
    nonisolated static let emptyOverview = HostOverviewInfo(
        workspaces: [],
        tasks: [],
        sessions: [],
        pendingDispatches: [],
        batches: [],
        locks: [],
        undeliveredReceipts: [],
        diagnostics: [:]
    )
    public var overview = AppStore.emptyOverview
    public var choices: HostChoicesInfo = HostChoicesInfo(profiles: [], engines: [])
    public var configuredPeers: [PeerEntryInfo] = []
    public var isRemotePeer: Bool = false
    public var activePeerId: String? = nil
    public var activeSessionId: String?
    public var expandedBatches: Set<String> = []
    public var collapsedWorkspaces: Set<String> = []
    public var sessionStores: [String: SessionStore] = [:]
    public private(set) var transientPreviewStore: SessionStore?

    public var inspector = FileInspectorStore()

    public var historyWorkspaceId: String? {
        didSet {
            if historyWorkspaceId == nil, oldValue != nil {
                historyRequestGeneration &+= 1
                historyRequestTask?.cancel()
                historyRequestTask = nil
                loadingHistory = false
            }
        }
    }
    public var historyEntries: [SessionHistoryEntryInfo] = []
    public var loadingHistory: Bool = false

    private(set) var activeSheet: AppSheet?
    private(set) var dismissingSheet: AppSheet?
    private var queuedSheet: AppSheet?
    private var mountedSheetID: UUID?
    public let settingsWindowController = SettingsWindowController()
    public let statsWindowController = StatsWindowController()
    public private(set) var loadedConfigFingerprint: FileDiskFingerprint?
    private var settingsPrepareTask: Task<Void, Never>?
    public var globalErrorBanner: LocalizedSessionError?
    public var onRunningStateChanged: ((Int) -> Void)?
    private var lastReportedRunningCount: Int?

    private var host: (any AnulusHostHandleProtocol)?
    private var resolvedPathEnv: String?
    private var cachedExternalEditor: [String]?
    private var refreshTask: Task<Void, Never>?
    private var overviewRefresh: Task<Void, Never>?
    private var refreshPending = false
    private var lastPollIntervalWasIdleBackoff = false
    private var hasManualVisibilityOverride = false
    private var startGeneration: UInt64 = 0
    private var historyRequestGeneration: UInt64 = 0
    private var historyRequestTask: Task<Void, Never>?
    private var startupTask: Task<Void, Never>?
    private var shutdownTask: Task<Void, Never>?
    private var inFlightHostTasks: [UUID: Task<Void, Never>] = [:]
    private var isReloading = false
    @ObservationIgnored private nonisolated(unsafe) var windowVisibilityObservers: [NSObjectProtocol] = []
    public let controlPreferences: EngineControlPreferences
    private let userDefaults: UserDefaults
    private static let lastManualEngineKey = "anulus.lastManualEngine"
    private static let leftSidebarWidthKey = "anulus.layout.leftSidebarWidth"
    private static let rightInspectorWidthKey = "anulus.layout.rightInspectorWidth"
    public nonisolated static let activeOverviewPollInterval: Duration = .milliseconds(350)
    public nonisolated static let idleBackgroundOverviewPollInterval: Duration = .milliseconds(2500)
    @ObservationIgnored private var customLoginEnvironment: (@Sendable () async -> LoginShellEnvironment.Snapshot)?
    @ObservationIgnored var loginEnvironment: @Sendable () async -> LoginShellEnvironment.Snapshot {
        get {
            customLoginEnvironment ?? { await LoginShellEnvironment.resolvedSnapshot(refresh: false) }
        }
        set {
            customLoginEnvironment = newValue
        }
    }
    @ObservationIgnored var loginEnvironmentLoader: @Sendable (_ refresh: Bool) async -> LoginShellEnvironment.Snapshot = { refresh in
        await LoginShellEnvironment.resolvedSnapshot(refresh: refresh)
    }
    @ObservationIgnored private var customResolveInheritedProxy: (@Sendable ([String: String]) -> [String: String])?
    @ObservationIgnored var resolveInheritedProxy: @Sendable ([String: String]) -> [String: String] {
        get {
            customResolveInheritedProxy ?? { SystemProxyResolver.resolve(login: $0) }
        }
        set {
            customResolveInheritedProxy = newValue
        }
    }
    @ObservationIgnored var revealInFinderHandler: (URL) -> Void = { url in
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }
    private var resumedSessionIds: Set<String> = []
    private var restartingSessionIds: Set<String> = []
    private var launchMetaBySession: [String: SessionRequestInput] = [:]
    private var seenBatches: Set<String> = []
    private var hasAppliedOverview = false
    private var lastOverviewRevision: UInt64?
    private var isShutDown: Bool = false

    public init(
        launchOptions: LaunchOptions = .parse(),
        userDefaults: UserDefaults = .standard
    ) {
        self.launchOptions = launchOptions
        self.colorSchemePreference = launchOptions.colorScheme
        self.userDefaults = userDefaults
        self.controlPreferences = EngineControlPreferences(userDefaults: userDefaults)
        #if DEBUG
        let shouldLoadSavedWidths = launchOptions.inspectScene == nil
        #else
        let shouldLoadSavedWidths = true
        #endif
        if shouldLoadSavedWidths {
            if let savedLeft = userDefaults.object(forKey: Self.leftSidebarWidthKey) as? Double,
               savedLeft.isFinite {
                self.leftSidebarWidth = SplitShellWidthPolicy.clampLeft(CGFloat(savedLeft))
            }
            if let savedRight = userDefaults.object(forKey: Self.rightInspectorWidthKey) as? Double,
               savedRight.isFinite {
                self.rightInspectorWidth = SplitShellWidthPolicy.clampRight(CGFloat(savedRight))
            }
        }
        if let lang = launchOptions.language, !lang.isEmpty {
            L10n.configure(language: lang)
        }
        inspector.isInspectorVisible = rightInspectorVisible
        inspector.isHostWindowVisible = isMainWindowVisible
        installWindowVisibilityObservers()
    }

    deinit {
        for observer in windowVisibilityObservers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    public var effectiveOverviewPollInterval: Duration {
        (!isMainWindowVisible && activeRunningSessionCount == 0)
            ? Self.idleBackgroundOverviewPollInterval
            : Self.activeOverviewPollInterval
    }

    public func setMainWindowHiddenToMenuBar(_ hidden: Bool) {
        hasManualVisibilityOverride = true
        applyMainWindowVisibility(!hidden)
    }

    private func applyMainWindowVisibility(_ visible: Bool) {
        guard isMainWindowVisible != visible else { return }
        isMainWindowVisible = visible
        if visible && host != nil && lastPollIntervalWasIdleBackoff {
            startRefreshLoop(immediateRefresh: true)
        }
    }

    private func syncMainWindowVisibilityFromAppKitIfAvailable() {
        guard !hasManualVisibilityOverride,
              let mainWindow = NSApp?.windows.first(where: { $0.identifier?.rawValue == "anulus-main-window" }) else {
            return
        }
        let visible = mainWindow.isVisible && !mainWindow.isMiniaturized
        if isMainWindowVisible != visible {
            isMainWindowVisible = visible
        }
    }

    private func installWindowVisibilityObservers() {
        guard windowVisibilityObservers.isEmpty else { return }
        let names: [Notification.Name] = [
            NSWindow.didChangeOcclusionStateNotification,
            NSWindow.didBecomeKeyNotification,
            NSWindow.didMiniaturizeNotification,
            NSWindow.didDeminiaturizeNotification,
        ]
        for name in names {
            let observer = NotificationCenter.default.addObserver(
                forName: name,
                object: nil,
                queue: .main
            ) { [weak self] notification in
                let window = notification.object as? NSWindow
                MainActor.assumeIsolated {
                    guard let self,
                          let window,
                          window.identifier?.rawValue == "anulus-main-window" else { return }
                    let visible = window.isVisible && !window.isMiniaturized
                    self.hasManualVisibilityOverride = false
                    self.applyMainWindowVisibility(visible)
                }
            }
            windowVisibilityObservers.append(observer)
        }
    }

    private func removeWindowVisibilityObservers() {
        for observer in windowVisibilityObservers {
            NotificationCenter.default.removeObserver(observer)
        }
        windowVisibilityObservers.removeAll()
    }

    private func resolveLoginEnvironment(refresh: Bool) async -> LoginShellEnvironment.Snapshot {
        if let custom = customLoginEnvironment {
            return await custom()
        }
        return await loginEnvironmentLoader(refresh)
    }

    private func makeProxyResolver(bypassCache: Bool) -> @Sendable ([String: String]) -> [String: String] {
        if let custom = customResolveInheritedProxy {
            return custom
        }
        return { SystemProxyResolver.resolve(login: $0, bypassCache: bypassCache) }
    }

    public func persistSidebarWidths(left: CGFloat? = nil, right: CGFloat? = nil) {
        #if DEBUG
        let shouldPersist = launchOptions.inspectScene == nil
        #else
        let shouldPersist = true
        #endif
        if let left, left.isFinite {
            let clamped = SplitShellWidthPolicy.clampLeft(left)
            leftSidebarWidth = clamped
            if shouldPersist {
                userDefaults.set(Double(clamped), forKey: Self.leftSidebarWidthKey)
            }
        }
        if let right, right.isFinite {
            let clamped = SplitShellWidthPolicy.clampRight(right)
            rightInspectorWidth = clamped
            if shouldPersist {
                userDefaults.set(Double(clamped), forKey: Self.rightInspectorWidthKey)
            }
        }
    }

    public var activeSession: SessionStore? {
        guard let activeSessionId else { return nil }
        if let preview = transientPreviewStore, preview.sessionId == activeSessionId {
            return preview
        }
        return sessionStores[activeSessionId]
    }

    public var activeSessionOverview: SessionOverviewInfo? {
        guard let activeSessionId else { return nil }
        if let preview = transientPreviewStore, preview.sessionId == activeSessionId {
            return preview.overview
        }
        return overview.sessions.first(where: { $0.sessionId == activeSessionId })
    }

    public var sidebarSections: [SidebarTierSection] {
        SidebarProjection.buildSections(from: overview)
    }

    public var preferredSwiftUIColorScheme: ColorScheme? {
        switch colorSchemePreference {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }

    public var anyOverlayPresented: Bool {
        historyWorkspaceId != nil
            || activeSheet != nil
            || dismissingSheet != nil
            || (activeSession?.anyPopoverPresented == true)
    }

    public func applyAppearanceToApplication() {
        switch colorSchemePreference {
        case .system:
            NSApp?.appearance = nil
        case .light:
            NSApp?.appearance = NSAppearance(named: .aqua)
        case .dark:
            NSApp?.appearance = NSAppearance(named: .darkAqua)
        }
    }

    public var settingsWindow: NSWindow? {
        settingsWindowController.window
    }

    public var activeSettingsStore: SettingsStore? {
        settingsWindowController.activeStore
    }

    public var statsWindow: NSWindow? {
        statsWindowController.window
    }

    public var activeStatsStore: StatsStore? {
        statsWindowController.activeStore
    }

    public func setColorScheme(_ preference: AppColorSchemePreference) {
        colorSchemePreference = preference
        applyAppearanceToApplication()
        #if DEBUG
        settingsWindowController.applyAppearance(
            preference,
            increasedContrastOverride: inspectIncreasedContrastOverride,
            reduceTransparencyOverride: inspectReduceTransparencyOverride
        )
        statsWindowController.applyAppearance(
            preference,
            increasedContrastOverride: inspectIncreasedContrastOverride,
            reduceTransparencyOverride: inspectReduceTransparencyOverride
        )
        #else
        settingsWindowController.applyAppearance(preference)
        statsWindowController.applyAppearance(preference)
        #endif
    }

    public nonisolated static func readConfigDiskFingerprint(at path: String) -> FileDiskFingerprint? {
        let url = URL(fileURLWithPath: path).resolvingSymlinksInPath()
        guard let attrs = try? FileManager.default.attributesOfItem(atPath: url.path),
              attrs[.type] as? FileAttributeType == .typeRegular,
              let data = try? Data(contentsOf: url) else {
            return nil
        }
        return FileDiskFingerprint.compute(data: data, modificationDate: attrs[.modificationDate] as? Date)
    }

    public nonisolated static func configFingerprintChanged(
        from baseline: FileDiskFingerprint?,
        to current: FileDiskFingerprint?
    ) -> Bool {
        guard let baseline, let current else { return false }
        return baseline != current
    }

    private enum FirstLaunchSentinelError: Error {
        case missingConfig
    }

    typealias OpenedHost = (any AnulusHostHandleProtocol, HostChoicesInfo, HostOverviewInfo, [String]?)
    typealias HostOpener = @Sendable (LaunchOptions, String) throws -> OpenedHost
    typealias PeerHostOpener = @Sendable (LaunchOptions, String, String?) throws -> OpenedHost
    var hostOpener: HostOpener = AppStore.openHost
    var peerHostOpener: PeerHostOpener = AppStore.openTargetHost

    /// Starts the local host off the main thread using the resolved login shell PATH.
    public func start() async {
        guard !isShutDown, host == nil, shutdownTask == nil else { return }
        if let startupTask {
            await startupTask.value
            return
        }
        startGeneration += 1
        let generation = startGeneration
        isLoading = true
        configLoadError = nil
        firstLaunchError = nil
        applyAppearanceToApplication()

        let task = Task { await startHost(generation: generation) }
        startupTask = task
        await task.value
        if generation == startGeneration { startupTask = nil }
    }

    /// Atomically creates the minimal first-launch config, starts the host, and opens Settings on Tools.
    public func initializeMinimalConfiguration(level1Path: String) async {
        guard !isShutDown, host == nil, !isInitializingConfig else { return }
        let trimmed = level1Path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            firstLaunchError = L10n.string("setup.error.generic")
            return
        }

        firstLaunchError = nil
        isInitializingConfig = true
        defer { isInitializingConfig = false }

        let options = launchOptions
        let generation = startGeneration
        let result = await Task.detached(priority: .userInitiated) {
            Result {
                try initializeMinimalConfig(
                    configPath: options.configPath,
                    homeDir: options.homeDir,
                    level1Id: "root",
                    level1Path: trimmed
                )
            }
        }.value
        guard !isShutDown, generation == startGeneration else { return }

        switch result {
        case .success:
            firstLaunchWorkspacePath = trimmed
            await start()
            guard !isShutDown, host != nil else { return }
            needsFirstLaunchSetup = false
            firstLaunchError = nil
            isInitializingConfig = false
            await openSettingsWindowAndPrepare(initialTab: .tools)
        case let .failure(error):
            if case let AnulusFfiError.Invalid(message) = error,
               message.localizedCaseInsensitiveContains("already exists") {
                needsFirstLaunchSetup = false
                firstLaunchError = nil
                configLoadError = L10n.string("setup.error.already_exists")
            } else {
                firstLaunchError = L10n.string("setup.error.generic")
            }
        }
    }

    private func startHost(generation: UInt64) async {
        let options = launchOptions
        let login = await resolveLoginEnvironment(refresh: false)
        guard !isShutDown, generation == startGeneration else { return }
        let mergedPath = effectiveAgentPath(
            loginPath: login.path,
            currentPath: ProcessInfo.processInfo.environment["PATH"],
            homeDir: options.homeDir
        )
        let open = hostOpener
        let resolveProxy = makeProxyResolver(bypassCache: true)
        let loginProxies = login.proxyEnvironment
        let result = await Task.detached(priority: .userInitiated) {
            Result {
                let proxies = resolveProxy(loginProxies)
                let opened = try open(options, mergedPath)
                let fingerprint = AppStore.readConfigDiskFingerprint(at: options.configPath)
                do {
                    try opened.0.setInheritedProxyEnv(env: proxies)
                    return (opened, fingerprint)
                } catch {
                    opened.0.closeHost()
                    throw error
                }
            }
        }.value
        guard !isShutDown, generation == startGeneration else {
            if case let .success(((stale, _, _, _), _)) = result {
                await Task.detached(priority: .utility) { stale.closeHost() }.value
            }
            return
        }

        isLoading = false
        switch result {
        case let .success(((handle, choices, initialOverview, externalEditor), fingerprint)):
            resolvedPathEnv = mergedPath
            attachOpenedHost(
                handle,
                choices: choices,
                initialOverview: initialOverview,
                externalEditor: externalEditor,
                configFingerprint: fingerprint
            )
        case .failure(FirstLaunchSentinelError.missingConfig):
            needsFirstLaunchSetup = true
            firstLaunchError = nil
            configLoadError = nil
        case let .failure(error):
            needsFirstLaunchSetup = false
            firstLaunchError = nil
            configLoadError = ErrorLocalizer.localizeHostError(error).message
        }
    }

    private nonisolated static func openHost(options: LaunchOptions, pathEnv: String) throws -> OpenedHost {
        if isConfigFileMissing(configPath: options.configPath) {
            throw FirstLaunchSentinelError.missingConfig
        }
        guard FileManager.default.isReadableFile(atPath: options.configPath) else {
            throw AnulusFfiError.Invalid(message: "could not read config_path")
        }
        guard let mcpProgram = RuntimeLocator.resolveMcpProgram(pathEnv: pathEnv, homeDir: options.homeDir) else {
            throw AnulusFfiError.Operation(message: "mcp_program executable not found")
        }
        let skillsRoot = RuntimeLocator.resolveSkillsRoot(homeDir: options.homeDir)
        try FileManager.default.createDirectory(atPath: options.dataDir, withIntermediateDirectories: true)
        let useSharedDaemon = !InspectionWindowPolicy.isCurrentProcessTestHost()
            && InspectionWindowPolicy.resolve() != .background
            && ProcessInfo.processInfo.environment["ANULUS_STANDALONE_HOST"] != "1"
        let handle: AnulusHostHandle
        if useSharedDaemon {
            handle = try AnulusHostHandle.openShared(
                configPath: options.configPath,
                homeDir: options.homeDir,
                hostId: defaultHostId(),
                mcpProgram: mcpProgram,
                skillsRoot: skillsRoot,
                dataDir: options.dataDir,
                pathEnv: pathEnv
            )
        } else {
            handle = try AnulusHostHandle.open(
                configPath: options.configPath,
                homeDir: options.homeDir,
                hostId: defaultHostId(),
                mcpProgram: mcpProgram,
                skillsRoot: skillsRoot,
                dataDir: options.dataDir,
                pathEnv: pathEnv
            )
        }
        do {
            let choices = try handle.choices()
            let overview = try handle.overview()
            let externalEditor = (try? handle.runtimeSettings())?.externalEditor
            return (handle, choices, overview, externalEditor)
        } catch {
            handle.closeHost()
            throw error
        }
    }

    private nonisolated static func openTargetHost(
        options: LaunchOptions,
        pathEnv: String,
        peerId: String?
    ) throws -> OpenedHost {
        guard let peerId else {
            return try openHost(options: options, pathEnv: pathEnv)
        }
        try FileManager.default.createDirectory(atPath: options.dataDir, withIntermediateDirectories: true)
        let handle = try AnulusHostHandle.openPeer(
            configPath: options.configPath,
            homeDir: options.homeDir,
            peerId: peerId,
            dataDir: options.dataDir
        )
        do {
            let choices = try handle.choices()
            let overview = try handle.overview()
            return (handle, choices, overview, nil)
        } catch {
            handle.closeHost()
            throw error
        }
    }

    /// Gracefully releases the current host handle (preserving daemon sessions) and attaches to
    /// the local host (`peerId == nil`) or the selected configured remote peer.
    public func switchHost(to peerId: String?) async {
        guard !isShutDown else { return }
        if peerId == activePeerId && host != nil { return }
        let preservedPeers = configuredPeers
        let previousHost = host
        startGeneration &+= 1
        let generation = startGeneration
        let oldRefresh = refreshTask
        refreshTask = nil
        oldRefresh?.cancel()
        let oldOverview = overviewRefresh
        overviewRefresh = nil
        oldOverview?.cancel()
        refreshPending = false
        settingsPrepareTask?.cancel()
        settingsPrepareTask = nil
        settingsWindowController.close(matching: nil)
        statsWindowController.teardown()
        let previewDrain = transientPreviewStore?.teardown()
        transientPreviewStore = nil
        let sessionDrains = sessionStores.values.compactMap { $0.teardown() } + [previewDrain].compactMap { $0 }
        sessionStores.removeAll()
        let tracked = Array(inFlightHostTasks.values)
        inFlightHostTasks.removeAll()
        for task in tracked { task.cancel() }
        inspector.teardown()
        inspector.configureRemoteHost(nil, sessionId: nil)
        activeSessionId = nil
        overview = Self.emptyOverview
        choices = HostChoicesInfo(profiles: [], engines: [])
        hasAppliedOverview = false
        lastOverviewRevision = nil
        launchMetaBySession.removeAll()
        resumedSessionIds.removeAll()
        restartingSessionIds.removeAll()
        seenBatches.removeAll()
        expandedBatches.removeAll()
        collapsedWorkspaces.removeAll()
        historyWorkspaceId = nil
        historyEntries.removeAll()
        loadingHistory = false
        host = nil
        isLoading = true
        globalErrorBanner = nil
        configLoadError = nil

        let options = launchOptions
        let existingPath = resolvedPathEnv ?? ProcessInfo.processInfo.environment["PATH"] ?? ""
        let opener = peerHostOpener
        let result = await Task.detached(priority: .userInitiated) {
            await oldRefresh?.value
            await oldOverview?.value
            for drain in sessionDrains { await drain.value }
            for task in tracked { await task.value }
            previousHost?.closeHost()
            return Result {
                try opener(options, existingPath, peerId)
            }
        }.value
        guard !isShutDown, generation == startGeneration else {
            if case let .success((stale, _, _, _)) = result {
                await Task.detached(priority: .utility) { stale.closeHost() }.value
            }
            return
        }
        isLoading = false
        switch result {
        case let .success((nextHost, nextChoices, nextOverview, nextEditor)):
            attachOpenedHost(
                nextHost,
                choices: nextChoices,
                initialOverview: nextOverview,
                externalEditor: nextEditor
            )
            if configuredPeers.isEmpty && !preservedPeers.isEmpty {
                configuredPeers = preservedPeers
            }
        case let .failure(error):
            configuredPeers = preservedPeers
            globalErrorBanner = ErrorLocalizer.localizeHostError(error)
        }
    }

    /// Injects an already-opened host (used by tests and offline fixtures).
    public func attachOpenedHost(
        _ handle: any AnulusHostHandleProtocol,
        choices: HostChoicesInfo,
        initialOverview: HostOverviewInfo,
        externalEditor: [String]? = nil,
        configFingerprint: FileDiskFingerprint? = nil
    ) {
        self.host = handle
        self.choices = choices
        self.configuredPeers = handle.configuredPeers()
        self.isRemotePeer = handle.isRemotePeer()
        self.activePeerId = handle.remotePeerId()
        self.cachedExternalEditor = self.isRemotePeer ? nil : externalEditor
        self.loadedConfigFingerprint = configFingerprint
        self.inspector.configureRemoteHost(self.isRemotePeer ? handle : nil, sessionId: nil)
        if configFingerprint == nil {
            let configPath = launchOptions.configPath
            let generation = startGeneration
            trackHostTask { [weak self] in
                let fingerprint = await Task.detached(priority: .utility) {
                    AppStore.readConfigDiskFingerprint(at: configPath)
                }.value
                guard let self, !Task.isCancelled, !self.isShutDown,
                      self.host === handle, self.startGeneration == generation,
                      self.loadedConfigFingerprint == nil else { return }
                self.loadedConfigFingerprint = fingerprint
            }
        }
        self.isLoading = false
        self.needsFirstLaunchSetup = false
        self.firstLaunchError = nil
        self.configLoadError = nil
        self.lastOverviewRevision = nil
        applyOverview(initialOverview)
        if self.isRemotePeer {
            if let active = activeSessionOverview {
                let displayName = SidebarProjection.directoryLeafName(for: active.cwd) ?? active.workspace
                inspector.setRemoteSession(active.sessionId, displayPath: active.cwd, displayName: displayName)
                Task { @MainActor [weak self] in
                    await self?.inspector.loadRemoteDirectoryAsync(relPath: ".")
                }
            }
        } else if inspector.rootURL == nil, let firstWS = initialOverview.workspaces.first {
            inspector.browseWorkspace(path: firstWS.path, displayName: firstWS.id, switchToFiles: true)
        }
        startRefreshLoop()
    }

    public func reloadConfiguration() async {
        guard !isShutDown, !isReloading else { return }
        if host == nil {
            isReloading = true
            defer { isReloading = false }
            await start()
            return
        }
        let outcome = await reloadHostInPlace()
        guard outcome == .reloaded, let openSettings = settingsWindowController.activeStore else { return }
        await replaceOpenSettingsStore(preserving: openSettings, externalConfigChanged: false)
    }

    private enum ConfigReloadOutcome {
        case reloaded
        case failed
        case skipped
    }

    private func reloadHostInPlace() async -> ConfigReloadOutcome {
        guard !isShutDown, !isReloading, let host else { return .skipped }
        isReloading = true
        defer { isReloading = false }

        let generation = startGeneration
        let configPath = launchOptions.configPath
        let homeDir = launchOptions.homeDir
        inspector.teardown()
        let login = await resolveLoginEnvironment(refresh: true)
        guard !isShutDown, self.host === host, generation == startGeneration else { return .skipped }
        let mergedPath = effectiveAgentPath(
            loginPath: login.path,
            currentPath: ProcessInfo.processInfo.environment["PATH"],
            homeDir: homeDir
        )
        let resolveProxy = makeProxyResolver(bypassCache: true)
        let loginProxies = login.proxyEnvironment
        let detachedReload = Task.detached(priority: .userInitiated) {
            Result {
                let proxies = resolveProxy(loginProxies)
                try host.setInheritedProxyEnv(env: proxies)
                let nextChoices = try host.reloadConfig()
                let nextOverview = try host.overview()
                let externalEditor = (try? host.runtimeSettings())?.externalEditor
                let fingerprint = AppStore.readConfigDiskFingerprint(at: configPath)
                return (nextChoices, nextOverview, externalEditor, fingerprint)
            }
        }
        let reloadTrackingID = UUID()
        inFlightHostTasks[reloadTrackingID] = Task { _ = await detachedReload.value }
        defer { inFlightHostTasks.removeValue(forKey: reloadTrackingID) }
        let result = await detachedReload.value
        guard !isShutDown, self.host === host, generation == startGeneration else { return .skipped }

        switch result {
        case let .success((nextChoices, nextOverview, externalEditor, fingerprint)):
            resolvedPathEnv = mergedPath
            choices = nextChoices
            cachedExternalEditor = externalEditor
            loadedConfigFingerprint = fingerprint
            configLoadError = nil
            globalErrorBanner = nil
            lastOverviewRevision = nil
            applyOverview(nextOverview)
            return .reloaded
        case let .failure(error):
            globalErrorBanner = ErrorLocalizer.localizeHostError(error)
            return .failed
        }
    }

    private func replaceOpenSettingsStore(
        preserving previous: SettingsStore,
        externalConfigChanged: Bool
    ) async {
        guard !isShutDown, settingsWindowController.activeStore === previous else { return }
        let refreshed = SettingsStore(
            host: host,
            pathEnv: resolvedPathEnv,
            homeDir: launchOptions.homeDir,
            isRemotePeer: isRemotePeer
        )
        refreshed.activeTab = previous.activeTab
        refreshed.externalConfigChanged = externalConfigChanged
        #if DEBUG
        settingsWindowController.replaceStore(
            refreshed,
            autoLoad: false,
            colorScheme: colorSchemePreference,
            increasedContrastOverride: inspectIncreasedContrastOverride,
            reduceTransparencyOverride: inspectReduceTransparencyOverride
        )
        #else
        settingsWindowController.replaceStore(
            refreshed,
            autoLoad: false,
            colorScheme: colorSchemePreference
        )
        #endif
        await refreshed.load()
    }

    public var activeRunningSessionCount: Int {
        let busyFromOverview = overview.sessions.filter { session in
            guard session.protocol.exit == nil && session.protocol.state != .exited else { return false }
            switch session.protocol.state {
            case .starting, .handshaking, .opening, .running, .awaitingApproval, .cancelling:
                return true
            case .ready, .closing, .exited:
                return !session.protocol.queuedUserTurns.isEmpty || session.protocol.pendingInboxCount > 0
            }
        }.count
        let busyFromStores = sessionStores.values.filter {
            !$0.exited && ($0.isBusy || !$0.queuedUserTurns.isEmpty || $0.pendingInboxCount > 0)
        }.count
        let count = max(busyFromOverview, busyFromStores)
        if count > 0 { return count }
        if !overview.pendingDispatches.isEmpty || !overview.locks.isEmpty {
            return 1
        }
        return 0
    }

    public func notifyRunningStateChanged() {
        let count = activeRunningSessionCount
        guard lastReportedRunningCount != count else { return }
        lastReportedRunningCount = count
        onRunningStateChanged?(count)
        if count > 0 && host != nil && lastPollIntervalWasIdleBackoff {
            startRefreshLoop(immediateRefresh: false)
        }
    }

    public func hasRunningWork() async -> Bool {
        if sessionStores.values.contains(where: {
            $0.isBusy || !$0.queuedUserTurns.isEmpty || $0.pendingInboxCount > 0
        }) {
            return true
        }
        guard let host else { return false }
        return await Task.detached(priority: .userInitiated) { host.hasRunningWork() }.value
    }

    func requiresShutdownConfirmation() async -> Bool {
        if inspector.hasUnsavedEdits { return true }
        let running = await hasRunningWork()
        return WindowCloseGuard.requiresConfirmation(hasRunningWork: running, hasUnsavedFile: inspector.hasUnsavedEdits)
    }

    public func hasActiveSessionsForConfigReload() async -> Bool {
        if overview.sessions.contains(where: { $0.protocol.exit == nil && $0.protocol.state != .exited }) {
            return true
        }
        if sessionStores.values.contains(where: { !$0.exited }) {
            return true
        }
        if !overview.pendingDispatches.isEmpty || !overview.locks.isEmpty {
            return true
        }
        guard let host else { return false }
        return await Task.detached(priority: .userInitiated) {
            host.hasActiveSessions() || host.hasRunningWork()
        }.value
    }

    @discardableResult
    private func trackHostTask(_ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let id = UUID()
        let task = Task { @MainActor [weak self] in
            defer { self?.inFlightHostTasks.removeValue(forKey: id) }
            await operation()
        }
        inFlightHostTasks[id] = task
        return task
    }

    private func trackBackgroundDrain(_ drain: Task<Void, Never>?) {
        guard let drain else { return }
        let id = UUID()
        inFlightHostTasks[id] = Task { @MainActor [weak self] in
            defer { self?.inFlightHostTasks.removeValue(forKey: id) }
            await drain.value
        }
    }

    @discardableResult
    public func shutdown() -> Task<Void, Never> {
        isShutDown = true
        return shutdownHostOnly(preserveSettingsWindow: false)
    }

    private func shutdownHostOnly(preserveSettingsWindow: Bool = false) -> Task<Void, Never> {
        if let shutdownTask { return shutdownTask }
        startGeneration += 1
        removeWindowVisibilityObservers()
        inspector.teardown()
        historyRequestGeneration &+= 1
        historyRequestTask?.cancel()
        historyRequestTask = nil
        let starting = startupTask
        startupTask = nil
        let activeRefresh = refreshTask
        refreshTask = nil
        activeRefresh?.cancel()
        let activeOverviewRefresh = overviewRefresh
        overviewRefresh = nil
        activeOverviewRefresh?.cancel()
        refreshPending = false
        let activeSettingsPrepare: Task<Void, Never>?
        if !preserveSettingsWindow {
            activeSettingsPrepare = settingsPrepareTask
            settingsPrepareTask = nil
            activeSettingsPrepare?.cancel()
            settingsWindowController.teardown()
        } else {
            activeSettingsPrepare = nil
        }
        statsWindowController.teardown()
        let previewDrain = transientPreviewStore?.teardown()
        transientPreviewStore = nil
        let sessionDrains = sessionStores.values.compactMap { $0.teardown() } + [previewDrain].compactMap { $0 }
        sessionStores.removeAll()
        let trackedHostTasks = Array(inFlightHostTasks.values)
        inFlightHostTasks.removeAll()
        for task in trackedHostTasks {
            task.cancel()
        }
        activeSessionId = nil
        overview = Self.emptyOverview
        choices = HostChoicesInfo(profiles: [], engines: [])
        launchMetaBySession.removeAll()
        resumedSessionIds.removeAll()
        restartingSessionIds.removeAll()
        seenBatches.removeAll()
        hasAppliedOverview = false
        lastOverviewRevision = nil
        expandedBatches.removeAll()
        collapsedWorkspaces.removeAll()
        historyWorkspaceId = nil
        historyEntries.removeAll()
        loadingHistory = false
        clearSheets()
        isLoading = false
        needsFirstLaunchSetup = false
        firstLaunchError = nil
        isInitializingConfig = false
        globalErrorBanner = nil
        notifyRunningStateChanged()

        let closingHost = host
        host = nil
        resolvedPathEnv = nil
        cachedExternalEditor = nil
        loadedConfigFingerprint = nil
        let task = Task.detached(priority: .utility) {
            await starting?.value
            await activeRefresh?.value
            await activeOverviewRefresh?.value
            await activeSettingsPrepare?.value
            for drain in sessionDrains { await drain.value }
            for tracked in trackedHostTasks { await tracked.value }
            closingHost?.closeHost()
        }
        shutdownTask = task
        return task
    }

    private func startRefreshLoop(immediateRefresh: Bool = false) {
        refreshTask?.cancel()
        refreshTask = Task { [weak self] in
            if immediateRefresh {
                await self?.refreshOverview()
            }
            while !Task.isCancelled {
                guard let self else { break }
                self.syncMainWindowVisibilityFromAppKitIfAvailable()
                let interval = self.effectiveOverviewPollInterval
                self.lastPollIntervalWasIdleBackoff = interval == Self.idleBackgroundOverviewPollInterval
                try? await Task.sleep(for: interval)
                if Task.isCancelled { break }
                await self.refreshOverview()
            }
        }
    }

    public func refreshOverview() async {
        guard let host else { return }
        if let overviewRefresh {
            refreshPending = true
            await overviewRefresh.value
            return
        }
        let generation = startGeneration
        let refresh = Task {
            repeat {
                refreshPending = false
                let sinceRevision = self.lastOverviewRevision
                let update = await Task.detached(priority: .utility) {
                    try? host.overviewIfChanged(sinceRevision: sinceRevision)
                }.value
                guard !Task.isCancelled, generation == startGeneration else { return }
                if let update {
                    self.lastOverviewRevision = update.revision
                    if let fetched = update.overview {
                        applyOverview(fetched)
                    }
                }
            } while refreshPending
            overviewRefresh = nil
        }
        overviewRefresh = refresh
        await refresh.value
    }

    public func applyOverview(_ next: HostOverviewInfo) {
        guard !hasAppliedOverview || overview != next else { return }
        let isInitialApply = !hasAppliedOverview
        let previousSessionsByID = Dictionary(uniqueKeysWithValues: overview.sessions.map { ($0.sessionId, $0) })
        hasAppliedOverview = true
        let survivingIDs = Set(next.sessions.map(\.sessionId))
        if let preview = transientPreviewStore,
           next.sessions.contains(where: {
               $0.sessionId == preview.sessionId
                   && $0.protocol.state != .exited
                   && $0.protocol.exit == nil
           }) {
            releaseTransientPreview(clearActiveIdIfMatching: false)
        }
        var removedActiveSession: SessionOverviewInfo?
        if let id = activeSessionId, !survivingIDs.contains(id) {
            if transientPreviewStore?.sessionId != id {
                removedActiveSession = previousSessionsByID[id]
                activeSession?.modelPopoverPresented = false
                activeSessionId = nil
            }
        }
        overview = next
        for (id, store) in sessionStores where !survivingIDs.contains(id) {
            if !store.exited {
                store.applyEvent(.exited(code: nil, signal: nil, requested: true, groupReaped: false))
            }
            trackBackgroundDrain(store.teardown())
            sessionStores.removeValue(forKey: id)
        }
        launchMetaBySession = launchMetaBySession.filter { survivingIDs.contains($0.key) }
        var activeBatchKeys: Set<String> = []
        activeBatchKeys.reserveCapacity(next.batches.count)
        for batch in next.batches {
            let key = "\(batch.parentSessionId)::\(batch.batchId)"
            activeBatchKeys.insert(key)
            if batch.total > 0 && !seenBatches.contains(key) {
                seenBatches.insert(key)
                expandedBatches.insert(key)
            }
        }
        seenBatches.formIntersection(activeBatchKeys)
        expandedBatches.formIntersection(activeBatchKeys)
        for session in next.sessions {
            if restartingSessionIds.contains(session.sessionId), sessionStores[session.sessionId] != nil {
                continue
            }
            if let existing = sessionStores[session.sessionId],
               !existing.exited || session.protocol.state == .exited || session.protocol.exit != nil {
                if previousSessionsByID[session.sessionId] != session || existing.overview != session {
                    existing.syncOverview(session)
                }
            } else {
                let previous = sessionStores[session.sessionId]
                trackBackgroundDrain(previous?.teardown())
                let store = makeSessionStore(for: session)
                sessionStores[session.sessionId] = store
                if activeSessionId == session.sessionId,
                   transientPreviewStore?.sessionId != session.sessionId {
                    store.attachIfNeeded()
                }
            }
        }
        if activeSessionId == nil {
            if let removed = removedActiveSession {
                if let parentId = removed.parentSessionId, survivingIDs.contains(parentId) {
                    selectSession(parentId)
                } else {
                    let sameWorkspace = next.sessions.filter { $0.workspace == removed.workspace }
                    if let nextActive = sameWorkspace.first(where: {
                        $0.protocol.exit == nil && $0.protocol.state != .exited
                    }) ?? sameWorkspace.first {
                        selectSession(nextActive.sessionId)
                    }
                }
            } else if isInitialApply, let first = next.sessions.first {
                selectSession(first.sessionId)
            }
        }
        notifyRunningStateChanged()
    }

    private func releaseTransientPreview(clearActiveIdIfMatching: Bool = true) {
        guard let preview = transientPreviewStore else { return }
        transientPreviewStore = nil
        if clearActiveIdIfMatching, activeSessionId == preview.sessionId {
            activeSessionId = nil
        }
        trackBackgroundDrain(preview.teardown())
    }

    private func makeSessionStore(for session: SessionOverviewInfo) -> SessionStore {
        let store = SessionStore(
            overview: session,
            host: host,
            controlPreferences: controlPreferences,
            isResumedSession: resumedSessionIds.contains(session.sessionId)
        )
        store.onActivityStateChanged = { [weak self] in
            self?.notifyRunningStateChanged()
        }
        store.onRetry = { [weak self, weak store] sid, externalId, canResume in
            self?.retrySession(
                sessionId: sid,
                externalId: externalId,
                canResume: canResume,
                sourceOverview: store?.overview
            )
        }
        store.onResume = { [weak self, weak store] sid, externalId in
            self?.resumeExternalSession(
                sessionId: sid,
                externalId: externalId,
                sourceOverview: store?.overview
            )
        }
        return store
    }

    public func selectSession(_ sessionId: String) {
        guard let sessionOverview = overview.sessions.first(where: { $0.sessionId == sessionId }) else {
            return
        }
        if activeSessionId != sessionId {
            activeSession?.modelPopoverPresented = false
        }
        releaseTransientPreview(clearActiveIdIfMatching: false)
        activeSessionId = sessionId
        let store: SessionStore
        if let existing = sessionStores[sessionId] {
            store = existing
            store.syncOverview(sessionOverview)
        } else {
            store = makeSessionStore(for: sessionOverview)
            sessionStores[sessionId] = store
        }
        store.attachIfNeeded()
        store.forceScrollToBottomCounter += 1
        if inspector.mode == .files {
            let displayName = SidebarProjection.directoryLeafName(for: sessionOverview.cwd)
                ?? sessionOverview.workspace
            if isRemotePeer {
                inspector.setRemoteSession(sessionId, displayPath: sessionOverview.cwd, displayName: displayName)
                Task { @MainActor [weak self] in
                    await self?.inspector.loadRemoteDirectoryAsync(relPath: ".")
                }
            } else {
                inspector.browseWorkspace(
                    path: sessionOverview.cwd,
                    displayName: displayName,
                    switchToFiles: true
                )
            }
        }
    }

    public func returnToParentSession() {
        guard let parentId = activeSessionOverview?.parentSessionId else { return }
        selectSession(parentId)
    }

    public func killSession(_ sessionId: String) {
        guard !isShutDown, let host else { return }
        trackHostTask { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.killSession(sessionId: sessionId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown, self.host === host else { return }
            switch result {
            case .success:
                await self.refreshOverview()
            case let .failure(error):
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func dismissExitedSession(_ sessionId: String) {
        guard !isShutDown, let host else { return }
        trackHostTask { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.dismissExitedSession(sessionId: sessionId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown, self.host === host else { return }
            switch result {
            case .success:
                await self.refreshOverview()
            case let .failure(error):
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func confirmDispatch(jobId: String, allow: Bool) {
        guard let host else {
            overview.pendingDispatches.removeAll { $0.jobId == jobId }
            return
        }
        guard !isShutDown else { return }
        trackHostTask { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    return .success(try host.confirmDispatch(jobId: jobId, allow: allow))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown, self.host === host else { return }
            switch result {
            case .success:
                await self.refreshOverview()
            case let .failure(error):
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func signOffTask(workspace: String, taskId: String) {
        guard let host else {
            if let idx = overview.tasks.firstIndex(where: { $0.workspace == workspace && $0.taskId == taskId }) {
                var task = overview.tasks[idx]
                task.derived.status = .completed
                overview.tasks[idx] = task
            }
            return
        }
        guard !isShutDown else { return }
        let summary = L10n.string("task.sign_off_summary")
        trackHostTask { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    return .success(try host.recordHumanEvent(
                        workspace: workspace,
                        taskId: taskId,
                        kind: .humanSignedOff,
                        reportPath: nil,
                        artifactVersion: nil,
                        summary: summary
                    ))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown, self.host === host else { return }
            switch result {
            case .success:
                await self.refreshOverview()
            case let .failure(error):
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func dismissReceipt(_ receiptId: String) {
        guard let host else {
            overview.undeliveredReceipts.removeAll { $0.receiptId == receiptId }
            return
        }
        guard !isShutDown else { return }
        trackHostTask { [weak self] in
            let result = await Task.detached(priority: .userInitiated) {
                Result { try host.dismissUndeliveredReceipt(receiptId: receiptId) }
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown, self.host === host else { return }
            switch result {
            case .success:
                await self.refreshOverview()
            case let .failure(error):
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func openReceiptReport(_ receipt: UndeliveredReceiptInfo) async {
        guard let path = receipt.reportPath, path.hasPrefix("/") else { return }
        let url = URL(fileURLWithPath: path)
        rightInspectorVisible = true
        await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
    }

    public func browseWorkspace(_ workspace: WorkspaceOverviewInfo) {
        releaseTransientPreview()
        rightInspectorVisible = true
        inspector.requestBrowseWorkspace(path: workspace.path, displayName: workspace.id, switchToFiles: true)
    }

    public func toggleWorkspaceCollapsed(_ workspaceId: String) {
        if collapsedWorkspaces.contains(workspaceId) {
            collapsedWorkspaces.remove(workspaceId)
        } else {
            collapsedWorkspaces.insert(workspaceId)
        }
    }

    public func openWorkspaceLink(_ destination: String, relativeTo baseDirOverride: String? = nil) async {
        let baseDir = baseDirOverride ?? activeSessionOverview?.cwd ?? inspector.rootURL?.path
        rightInspectorVisible = true
        if await !inspector.openLink(
            destination: destination,
            baseDir: baseDir,
            homeDir: launchOptions.homeDir,
            respectUnsavedGuard: true
        ) {
            inspector.saveErrorMessage = L10n.string("inspector.file_read_error")
        }
    }

    public func saveInspectedFile() async {
        guard inspector.canSave else { return }
        if await !inspector.saveCurrentDocument() {
            if inspector.saveErrorMessage == nil && !inspector.hasExternalConflict {
                inspector.saveErrorMessage = L10n.string("inspector.conflict.message")
            }
            if !rightInspectorVisible {
                rightInspectorVisible = true
            }
        }
    }

    public func openCurrentFileExternally() {
        guard !isRemotePeer else { return }
        guard let url = inspector.document?.url else {
            rightInspectorVisible = true
            inspector.saveErrorMessage = L10n.string("inspector.external_open_error")
            return
        }
        if (!inspector.isTextDocument && inspector.errorMessage == nil) || cachedExternalEditor == nil {
            if !NSWorkspace.shared.open(url) {
                rightInspectorVisible = true
                inspector.saveErrorMessage = L10n.string("inspector.external_open_error")
            }
            return
        }
        let externalEditor = cachedExternalEditor
        let pathEnv = resolvedPathEnv
        let homeDir = launchOptions.homeDir
        Task { @MainActor [weak self] in
            guard let self else { return }
            let opened = await self.inspector.openEntryExternallyAsync(
                at: url,
                externalEditor: externalEditor,
                pathEnv: pathEnv,
                homeDir: homeDir
            )
            if !opened && !self.isShutDown {
                self.rightInspectorVisible = true
                self.inspector.saveErrorMessage = L10n.string("inspector.external_open_error")
            }
        }
    }

    public func openFileExternally(at url: URL) {
        guard !isRemotePeer else { return }
        guard let externalEditor = cachedExternalEditor else {
            if !NSWorkspace.shared.open(url) {
                rightInspectorVisible = true
                inspector.saveErrorMessage = L10n.string("inspector.external_open_error")
            }
            return
        }
        let pathEnv = resolvedPathEnv
        let homeDir = launchOptions.homeDir
        Task { @MainActor [weak self] in
            guard let self else { return }
            let opened = await self.inspector.openEntryExternallyAsync(
                at: url,
                externalEditor: externalEditor,
                pathEnv: pathEnv,
                homeDir: homeDir
            )
            if !opened && !self.isShutDown {
                self.rightInspectorVisible = true
                self.inspector.saveErrorMessage = L10n.string("inspector.external_open_error")
            }
        }
    }

    public var canInsertPathIntoActiveComposer: Bool {
        guard let activeSession else { return false }
        return !activeSession.exited
    }

    @discardableResult
    public func insertFilePathIntoActiveComposer(_ url: URL) -> Bool {
        guard let activeSession, !activeSession.exited else { return false }
        activeSession.insertPathIntoComposer(url.path)
        return true
    }

    public func copyRelativePathToPasteboard(_ url: URL, pasteboard: NSPasteboard = .general) {
        let relative = inspector.relativePath(for: url)
        pasteboard.clearContents()
        pasteboard.setString(relative, forType: .string)
    }

    public var currentInspectorRevealURL: URL? {
        guard !isRemotePeer else { return nil }
        if inspector.mode != .files, let documentURL = inspector.document?.url {
            return documentURL
        }
        return inspector.currentDirectoryURL ?? inspector.rootURL
    }

    public func revealFileInFinder(_ url: URL) {
        revealInFinderHandler(url)
    }

    @discardableResult
    public func revealCurrentInspectorTargetInFinder() -> Bool {
        guard let target = currentInspectorRevealURL else { return false }
        revealFileInFinder(target)
        return true
    }

    // MARK: - History Popover & New Session Sheet

    public func openHistoryPopover(for workspaceId: String) {
        if historyWorkspaceId == workspaceId {
            historyWorkspaceId = nil
            return
        }
        historyRequestGeneration &+= 1
        let generation = historyRequestGeneration
        historyRequestTask?.cancel()
        historyRequestTask = nil
        historyWorkspaceId = workspaceId
        loadingHistory = true
        historyEntries = []
        guard !isShutDown, let host else {
            loadingHistory = false
            return
        }
        historyRequestTask = trackHostTask { [weak self] in
            let entries: [SessionHistoryEntryInfo] = await Task.detached(priority: .userInitiated) {
                (try? host.listSessionHistory(workspace: workspaceId)) ?? []
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown,
                  self.host === host,
                  self.historyRequestGeneration == generation,
                  self.historyWorkspaceId == workspaceId else { return }
            self.historyEntries = entries.sorted { $0.updatedAtMs > $1.updatedAtMs }
            self.loadingHistory = false
            self.historyRequestTask = nil
        }
    }

    private nonisolated static func isDispatchedHistoryEntry(_ entry: SessionHistoryEntryInfo) -> Bool {
        entry.jobId != nil || entry.role == .l3 || entry.role == .verify || entry.role == .l2Handoff
    }

    public func resumeHistoryEntry(_ entry: SessionHistoryEntryInfo) {
        historyWorkspaceId = nil
        if let live = overview.sessions.first(where: { $0.sessionId == entry.sessionId }) {
            let notExited = live.protocol.state != .exited && live.protocol.exit == nil
            if notExited || entry.status == .running {
                selectSession(entry.sessionId)
                return
            }
        }
        if Self.isDispatchedHistoryEntry(entry) {
            openHistoryPreview(for: entry)
            return
        }
        releaseTransientPreview()
        let request = historyResumeRequest(entry, previous: launchMetaBySession[entry.sessionId])
        restartSession(entry.sessionId, request: request, history: entry, mayResume: true)
    }

    private func openHistoryPreview(for entry: SessionHistoryEntryInfo) {
        activeSession?.modelPopoverPresented = false
        releaseTransientPreview()
        let cwd = overview.workspaces.first(where: { $0.id == entry.workspace })?.path ?? ""
        let previewOverview = SessionOverviewInfo(
            sessionId: entry.sessionId,
            label: entry.label,
            title: entry.title.isEmpty ? nil : entry.title,
            briefVersion: entry.briefVersion,
            role: entry.role,
            workspace: entry.workspace,
            cwd: cwd,
            engine: entry.engine,
            model: entry.model,
            requestedModel: nil,
            jobId: entry.jobId,
            taskId: entry.taskId,
            governanceWorkspace: nil,
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: entry.adapter,
                state: .exited,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .readOnly,
                permissionLocked: true,
                canSwitchPermissionLive: false,
                controls: SessionControlsInfo(
                    models: [],
                    thoughtLevels: [],
                    currentModelId: nil,
                    currentThoughtLevelId: nil,
                    modelConfigId: nil,
                    thoughtLevelConfigId: nil
                ),
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: entry.externalSessionId,
                exit: SessionExitInfo(exitCode: 0, signal: nil)
            )
        )
        let preview = SessionStore(
            overview: previewOverview,
            host: host,
            controlPreferences: controlPreferences,
            isHistoryPreview: true
        )
        transientPreviewStore = preview
        activeSessionId = entry.sessionId
        preview.attachIfNeeded()
        preview.forceScrollToBottomCounter += 1
        if inspector.mode == .files, !cwd.isEmpty {
            let displayName = SidebarProjection.directoryLeafName(for: cwd) ?? entry.workspace
            inspector.browseWorkspace(path: cwd, displayName: displayName, switchToFiles: true)
        }
    }

    private func historyResumeRequest(
        _ entry: SessionHistoryEntryInfo, previous: SessionRequestInput?
    ) -> SessionRequestInput {
        let model = controlPreferences.sessionPreference(for: entry.sessionId)?.modelId ?? entry.model
        return SessionRequestInput(
            role: entry.role,
            workspace: entry.workspace,
            profile: previous?.profile ?? defaultProfile,
            stackOverride: [StackCandidateInput(engine: entry.engine, model: model, modelFamily: nil)],
            modelOverride: model,
            proxyOverride: previous?.proxyOverride ?? .followRules,
            label: entry.label ?? (entry.title.isEmpty ? nil : entry.title),
            permissionMode: previous?.permissionMode
        )
    }

    private var defaultProfile: String {
        choices.profiles.contains("general") ? "general" : (choices.profiles.first ?? "general")
    }

    public func presentNewSessionSheet(for workspace: WorkspaceOverviewInfo? = nil) {
        let target: WorkspaceOverviewInfo? = workspace
            ?? activeSessionOverview.flatMap { active in
                overview.workspaces.first { $0.id == active.workspace }
            }
            ?? overview.workspaces.first(where: { $0.role == .l2Interactive })
            ?? overview.workspaces.first
        guard let target else { return }
        presentSheet(.newSession(NewSessionDraft(
            workspace: target,
            engine: manualEngineSelection,
            model: "",
            label: "",
            proxyMode: .followRules
        )))
    }

    private var manualEngineSelection: String {
        if let last = userDefaults.string(forKey: Self.lastManualEngineKey), choices.engines.contains(last) {
            return last
        }
        return choices.engines.first ?? ""
    }

    public func submitNewSession() {
        guard case let .newSession(draft) = activeSheet?.content else { return }
        submitNewSession(draft)
    }

    public func submitNewSession(_ draft: NewSessionDraft) {
        guard let sheet = activeSheet, case .newSession = sheet.content else { return }
        let engine = choices.engines.contains(draft.engine) ? draft.engine : manualEngineSelection
        guard let host, !engine.isEmpty else { return }
        userDefaults.set(engine, forKey: Self.lastManualEngineKey)
        dismissSheet(id: sheet.id)
        releaseTransientPreview()

        let trimmedModel = draft.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLabel = draft.label.trimmingCharacters(in: .whitespacesAndNewlines)
        let model = trimmedModel.isEmpty ? controlPreferences.preference(for: engine)?.modelId : trimmedModel
        let proxyOverride: ProxyOverrideInput = switch draft.proxyMode {
        case .followRules: .followRules
        case .forceEnable: .forceEnable(profile: nil)
        case .forceDisable: .forceDisable
        }
        let request = SessionRequestInput(
            role: draft.workspace.role,
            workspace: draft.workspace.id,
            profile: defaultProfile,
            stackOverride: [StackCandidateInput(engine: engine, model: model, modelFamily: nil)],
            modelOverride: model,
            proxyOverride: proxyOverride,
            label: trimmedLabel.isEmpty ? nil : trimmedLabel,
            permissionMode: nil
        )
        trackHostTask { [weak self] in
            guard let self else { return }
            do {
                let sessionId = try await self.openSession(host: host, request: request)
                guard !Task.isCancelled, !self.isShutDown, self.host === host else { return }
                await self.refreshOverview()
                guard !Task.isCancelled, !self.isShutDown, self.host === host else { return }
                self.launchMetaBySession[sessionId] = request
                self.selectSession(sessionId)
            } catch {
                guard !Task.isCancelled, !self.isShutDown, self.host === host else { return }
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    private func openSession(host: any AnulusHostHandleProtocol, request: SessionRequestInput) async throws -> String {
        let login = await resolveLoginEnvironment(refresh: false)
        guard self.host === host else { throw CancellationError() }
        let resolveProxy = makeProxyResolver(bypassCache: false)
        let loginProxies = login.proxyEnvironment
        return try await Task.detached(priority: .userInitiated) {
            let proxies = resolveProxy(loginProxies)
            try host.setInheritedProxyEnv(env: proxies)
            return try host.openSession(request: request)
        }.value
    }

    private func retrySession(
        sessionId: String,
        externalId: String?,
        canResume: Bool,
        sourceOverview: SessionOverviewInfo? = nil
    ) {
        let current = overview.sessions.first(where: { $0.sessionId == sessionId })
            ?? sourceOverview
            ?? sessionStores[sessionId]?.overview
        guard let current else {
            guard !isShutDown, let host else { return }
            let generation = startGeneration
            trackHostTask { [weak self] in
                let saved = try? await Task.detached(priority: .userInitiated) {
                    try host.listSessionHistory(workspace: nil).first { $0.sessionId == sessionId }
                }.value
                guard let self, !Task.isCancelled, !self.isShutDown,
                      self.host === host, self.startGeneration == generation,
                      let saved else { return }
                let request = self.historyResumeRequest(saved, previous: self.launchMetaBySession[sessionId])
                self.restartSession(
                    sessionId,
                    request: request,
                    history: saved,
                    mayResume: canResume && (externalId?.isEmpty == false || saved.externalSessionId?.isEmpty == false),
                    sourceEngine: saved.engine
                )
            }
            return
        }
        let savedSessionPref = controlPreferences.sessionPreference(for: sessionId)
        let preferredModel = savedSessionPref?.modelId ?? current.model ?? current.requestedModel
        var request = launchMetaBySession[sessionId] ?? SessionRequestInput(
            role: current.role,
            workspace: current.workspace,
            profile: defaultProfile,
            stackOverride: [StackCandidateInput(engine: current.engine, model: preferredModel, modelFamily: nil)],
            modelOverride: preferredModel,
            proxyOverride: .followRules,
            label: current.label,
            permissionMode: current.protocol.permissionMode
        )
        if let savedModel = savedSessionPref?.modelId, !savedModel.isEmpty {
            request.modelOverride = savedModel
            request.stackOverride = [StackCandidateInput(engine: current.engine, model: savedModel, modelFamily: nil)]
        }
        request.permissionMode = current.protocol.permissionMode
        restartSession(
            sessionId,
            request: request,
            mayResume: canResume && externalId?.isEmpty == false,
            sourceEngine: current.engine
        )
    }

    private func restartSession(
        _ sessionId: String,
        request: SessionRequestInput,
        history: SessionHistoryEntryInfo? = nil,
        mayResume: Bool,
        sourceEngine: String? = nil
    ) {
        guard !isShutDown, let host, restartingSessionIds.insert(sessionId).inserted else { return }
        let generation = startGeneration
        let inheritedSessionPref = controlPreferences.sessionPreference(for: sessionId)
        let engineId = sourceEngine ?? history?.engine ?? request.stackOverride.first?.engine
        let inheritedEnginePref = engineId.flatMap { controlPreferences.preference(for: $0) }
        trackHostTask { [weak self] in
            guard let self else { return }
            defer {
                if self.startGeneration == generation { self.restartingSessionIds.remove(sessionId) }
            }
            do {
                let saved: SessionHistoryEntryInfo?
                if let history {
                    saved = history
                } else if mayResume {
                    saved = try await Task.detached(priority: .userInitiated) {
                        try host.listSessionHistory(workspace: request.workspace).first { $0.sessionId == sessionId }
                    }.value
                } else {
                    saved = nil
                }
                guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                let recoverable = saved?.externalSessionId?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false
                let nextId: String
                let nextRequest: SessionRequestInput
                if let saved, recoverable {
                    let resumeRequest = historyResumeRequest(saved, previous: request)
                    try await Self.closeForResume(host: host, sessionId: sessionId)
                    guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                    await self.sessionStores[sessionId]?.teardown()?.value
                    guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                    let login = await self.resolveLoginEnvironment(refresh: false)
                    guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                    let resolveProxy = self.makeProxyResolver(bypassCache: false)
                    nextId = try await Self.resumeAfterExit(
                        host: host,
                        sessionId: sessionId,
                        request: resumeRequest,
                        loginProxyEnv: login.proxyEnvironment,
                        resolveProxy: resolveProxy
                    )
                    guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                    self.sessionStores.removeValue(forKey: sessionId)
                    self.resumedSessionIds.insert(nextId)
                    nextRequest = resumeRequest
                } else {
                    nextRequest = request
                    nextId = try await self.openSession(host: host, request: request)
                }
                guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                // Carry persisted model & thought-level preferences onto the restarted session ID
                // before overview/selection so restore runs and serializes ahead of any user submitTurn.
                if let inheritedSessionPref {
                    if nextId != sessionId || self.controlPreferences.sessionPreference(for: nextId) == nil {
                        self.controlPreferences.saveSessionPreference(inheritedSessionPref, for: nextId)
                    }
                } else if let inheritedThought = inheritedEnginePref?.thoughtLevelId,
                          !inheritedThought.isEmpty,
                          self.controlPreferences.sessionPreference(for: nextId) == nil {
                    self.controlPreferences.saveSessionPreference(
                        PersistedEngineControls(
                            modelId: nextRequest.modelOverride ?? inheritedEnginePref?.modelId,
                            thoughtLevelId: inheritedThought
                        ),
                        for: nextId
                    )
                }
                await self.refreshOverview()
                guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                self.launchMetaBySession[nextId] = nextRequest
                self.selectSession(nextId)
            } catch {
                guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                self.restartingSessionIds.remove(sessionId)
                await self.refreshOverview()
                guard !Task.isCancelled, !self.isShutDown, self.host === host, self.startGeneration == generation else { return }
                self.reportError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    private nonisolated static func resumeAfterExit(
        host: any AnulusHostHandleProtocol,
        sessionId: String,
        request: SessionRequestInput,
        loginProxyEnv: [String: String],
        resolveProxy: @escaping @Sendable ([String: String]) -> [String: String]
    ) async throws -> String {
        let inner = Task.detached(priority: .userInitiated) {
            try Task.checkCancellation()
            let proxies = resolveProxy(loginProxyEnv)
            try host.setInheritedProxyEnv(env: proxies)
            let deadline = ContinuousClock.now + .seconds(8)
            while true {
                try Task.checkCancellation()
                do {
                    return try host.resumeHistorySession(historySessionId: sessionId, request: request)
                } catch AnulusFfiError.Invalid(let message)
                    where message == "history session is already running" && ContinuousClock.now < deadline {
                    // The worker can report exit before the host reaps and moves it to history.
                    try await Task.sleep(for: .milliseconds(40))
                }
            }
        }
        return try await withTaskCancellationHandler {
            try await inner.value
        } onCancel: {
            inner.cancel()
        }
    }

    private nonisolated static func closeForResume(host: any AnulusHostHandleProtocol, sessionId: String) async throws {
        let inner = Task.detached(priority: .userInitiated) {
            try Task.checkCancellation()
            guard let session = try host.sessionProtocol(sessionId: sessionId), session.state != .exited,
                  session.exit == nil else { return }
            do {
                try host.killSession(sessionId: sessionId)
            } catch AnulusFfiError.Invalid(let message) where message == "unknown live session" {
                return
            }
            let deadline = ContinuousClock.now + .seconds(8)
            while ContinuousClock.now < deadline {
                try Task.checkCancellation()
                let current = try host.sessionProtocol(sessionId: sessionId)
                if current == nil || current?.state == .exited || current?.exit != nil { return }
                try await Task.sleep(for: .milliseconds(40))
            }
            throw AnulusFfiError.Operation(message: "Timeout")
        }
        try await withTaskCancellationHandler {
            try await inner.value
        } onCancel: {
            inner.cancel()
        }
    }

    private func resumeExternalSession(
        sessionId: String,
        externalId: String,
        sourceOverview: SessionOverviewInfo? = nil
    ) {
        retrySession(
            sessionId: sessionId,
            externalId: externalId,
            canResume: true,
            sourceOverview: sourceOverview
        )
    }

    public func toggleBatchExpanded(_ batchKey: String) {
        seenBatches.insert(batchKey)
        if expandedBatches.contains(batchKey) {
            expandedBatches.remove(batchKey)
        } else {
            expandedBatches.insert(batchKey)
        }
    }

    /// Opens (or focuses) the native non-modal independent Settings window.
    public func openSettingsWindow(seeded: SettingsStore? = nil, initialTab: SettingsTab? = nil) {
        if let seeded {
            if let initialTab {
                seeded.activeTab = initialTab
            }
            settingsPrepareTask?.cancel()
            settingsPrepareTask = nil
            presentSettingsWindow(with: seeded, autoLoad: false)
            return
        }
        if settingsWindowController.isVisible, let existing = settingsWindowController.activeStore {
            #if DEBUG
            settingsWindowController.focusExistingWindow(
                initialTab: initialTab,
                colorScheme: colorSchemePreference,
                increasedContrastOverride: inspectIncreasedContrastOverride,
                reduceTransparencyOverride: inspectReduceTransparencyOverride
            )
            #else
            settingsWindowController.focusExistingWindow(
                initialTab: initialTab,
                colorScheme: colorSchemePreference
            )
            #endif
            settingsPrepareTask?.cancel()
            settingsPrepareTask = Task { [weak self] in
                await self?.checkExternalConfigForOpenSettings(existingStore: existing)
            }
            return
        }
        let settingsStore = SettingsStore(
            host: host,
            pathEnv: resolvedPathEnv,
            homeDir: launchOptions.homeDir,
            isRemotePeer: isRemotePeer
        )
        if let initialTab {
            settingsStore.activeTab = initialTab
        }
        if host != nil {
            settingsStore.isLoading = true
        }
        presentSettingsWindow(with: settingsStore, autoLoad: false)
        settingsPrepareTask?.cancel()
        settingsPrepareTask = Task { [weak self] in
            await self?.prepareSettingsStoreOnOpen(settingsStore)
        }
    }

    /// Async variant used by tests to await external-config fingerprint verification and initial load.
    public func openSettingsWindowAndPrepare(seeded: SettingsStore? = nil, initialTab: SettingsTab? = nil) async {
        openSettingsWindow(seeded: seeded, initialTab: initialTab)
        await settingsPrepareTask?.value
    }

    public func closeSettingsWindow() {
        settingsPrepareTask?.cancel()
        settingsPrepareTask = nil
        settingsWindowController.close(matching: nil)
    }

    private func presentSettingsWindow(with settingsStore: SettingsStore, autoLoad: Bool) {
        #if DEBUG
        settingsWindowController.present(
            store: settingsStore,
            autoLoad: autoLoad,
            colorScheme: colorSchemePreference,
            increasedContrastOverride: inspectIncreasedContrastOverride,
            reduceTransparencyOverride: inspectReduceTransparencyOverride,
            onReloadConfig: { [weak self] in
                Task { await self?.reloadConfiguration() }
            },
            onSaved: { [weak self] choices, externalEditor, source in
                self?.applySavedSettings(choices: choices, externalEditor: externalEditor, from: source)
            }
        )
        #else
        settingsWindowController.present(
            store: settingsStore,
            autoLoad: autoLoad,
            colorScheme: colorSchemePreference,
            onReloadConfig: { [weak self] in
                Task { await self?.reloadConfiguration() }
            },
            onSaved: { [weak self] choices, externalEditor, source in
                self?.applySavedSettings(choices: choices, externalEditor: externalEditor, from: source)
            }
        )
        #endif
    }

    private func prepareSettingsStoreOnOpen(_ settingsStore: SettingsStore) async {
        guard !isShutDown, settingsWindowController.activeStore === settingsStore else { return }
        let configPath = launchOptions.configPath
        let currentFingerprint = await Task.detached(priority: .userInitiated) {
            AppStore.readConfigDiskFingerprint(at: configPath)
        }.value
        guard !Task.isCancelled, !isShutDown, settingsWindowController.activeStore === settingsStore else { return }

        if Self.configFingerprintChanged(from: loadedConfigFingerprint, to: currentFingerprint) {
            let outcome = await reloadHostInPlace()
            guard !Task.isCancelled, !isShutDown, settingsWindowController.activeStore === settingsStore else { return }
            switch outcome {
            case .reloaded:
                await replaceOpenSettingsStore(preserving: settingsStore, externalConfigChanged: false)
                return
            case .failed:
                settingsStore.externalConfigChanged = true
            case .skipped:
                break
            }
        } else {
            settingsStore.externalConfigChanged = false
        }
        await settingsStore.load()
    }

    private func checkExternalConfigForOpenSettings(existingStore: SettingsStore) async {
        guard !isShutDown, settingsWindowController.activeStore === existingStore else { return }
        let configPath = launchOptions.configPath
        let currentFingerprint = await Task.detached(priority: .userInitiated) {
            AppStore.readConfigDiskFingerprint(at: configPath)
        }.value
        guard !Task.isCancelled, !isShutDown, settingsWindowController.activeStore === existingStore else { return }
        guard Self.configFingerprintChanged(from: loadedConfigFingerprint, to: currentFingerprint) else { return }

        let outcome = await reloadHostInPlace()
        guard !Task.isCancelled, !isShutDown, settingsWindowController.activeStore === existingStore else { return }
        switch outcome {
        case .reloaded:
            await replaceOpenSettingsStore(preserving: existingStore, externalConfigChanged: false)
        case .failed:
            existingStore.externalConfigChanged = true
        case .skipped:
            break
        }
    }

    /// Opens (or focuses, switches section, and refreshes) the native non-modal independent Run Statistics window.
    public func openStatsWindow(section: StatsSection? = nil, seeded: StatsStore? = nil) {
        if let seeded {
            if let section {
                seeded.selectedSection = section
            }
            #if DEBUG
            statsWindowController.present(
                store: seeded,
                autoLoad: false,
                colorScheme: colorSchemePreference,
                increasedContrastOverride: inspectIncreasedContrastOverride,
                reduceTransparencyOverride: inspectReduceTransparencyOverride
            )
            #else
            statsWindowController.present(
                store: seeded,
                autoLoad: false,
                colorScheme: colorSchemePreference
            )
            #endif
            return
        }
        if statsWindowController.isVisible {
            #if DEBUG
            statsWindowController.focusExistingWindow(
                section: section,
                colorScheme: colorSchemePreference,
                increasedContrastOverride: inspectIncreasedContrastOverride,
                reduceTransparencyOverride: inspectReduceTransparencyOverride,
                triggerReload: true
            )
            #else
            statsWindowController.focusExistingWindow(
                section: section,
                colorScheme: colorSchemePreference,
                triggerReload: true
            )
            #endif
            return
        }
        let statsStore = StatsStore(host: host, knownWorkspaces: overview.workspaces.map(\.id))
        if let section {
            statsStore.selectedSection = section
        }
        #if DEBUG
        statsWindowController.present(
            store: statsStore,
            autoLoad: true,
            colorScheme: colorSchemePreference,
            increasedContrastOverride: inspectIncreasedContrastOverride,
            reduceTransparencyOverride: inspectReduceTransparencyOverride
        )
        #else
        statsWindowController.present(
            store: statsStore,
            autoLoad: true,
            colorScheme: colorSchemePreference
        )
        #endif
    }

    public func closeStatsWindow() {
        statsWindowController.close(matching: nil)
    }

    public func openDiagnosticsSheet() {
        if case .diagnostics = (queuedSheet ?? activeSheet)?.content { return }
        presentSheet(.diagnostics)
    }

    private func presentSheet(_ content: AppSheet.Content) {
        let next = AppSheet(content: content)
        if let activeSheet {
            dismissSheet(id: activeSheet.id)
        }
        if dismissingSheet == nil && queuedSheet == nil {
            activeSheet = next
        } else {
            queuedSheet?.teardown()
            queuedSheet = next
        }
    }

    func dismissSheet(id: UUID) {
        guard let sheet = activeSheet, sheet.id == id else { return }
        activeSheet = nil
        if mountedSheetID == id {
            dismissingSheet = sheet
        } else {
            sheet.teardown()
        }
    }

    func sheetDidAppear(id: UUID) {
        if activeSheet?.id == id { mountedSheetID = id }
    }

    func sheetDidDismiss() {
        guard let dismissingSheet else { return }
        dismissingSheet.teardown()
        mountedSheetID = nil
        self.dismissingSheet = nil
        if queuedSheet != nil {
            // Let AppKit detach the previous sheet before presenting its replacement.
            DispatchQueue.main.async { [weak self] in
                guard let self, self.activeSheet == nil, self.dismissingSheet == nil else { return }
                self.activeSheet = self.queuedSheet
                self.queuedSheet = nil
            }
        }
    }

    private func clearSheets() {
        activeSheet?.teardown()
        dismissingSheet?.teardown()
        queuedSheet?.teardown()
        activeSheet = nil
        dismissingSheet = nil
        queuedSheet = nil
        mountedSheetID = nil
    }

    public func applySavedSettings(
        choices: HostChoicesInfo,
        externalEditor: [String]?,
        from source: SettingsStore? = nil
    ) {
        if let source, !source.belongsToHost(host) { return }
        self.choices = choices
        self.cachedExternalEditor = externalEditor
        if let source {
            settingsWindowController.close(matching: source)
        }
        let configPath = launchOptions.configPath
        let generation = startGeneration
        let expectedHost = host
        trackHostTask { [weak self] in
            let fingerprint = await Task.detached(priority: .userInitiated) {
                AppStore.readConfigDiskFingerprint(at: configPath)
            }.value
            guard let self, !Task.isCancelled, !self.isShutDown,
                  self.startGeneration == generation, self.host === expectedHost else { return }
            self.loadedConfigFingerprint = fingerprint
            await self.refreshOverview()
        }
    }

    public func reportError(_ error: LocalizedSessionError) {
        if let activeSession {
            activeSession.showLocalizedError(error)
        } else {
            globalErrorBanner = error
        }
    }

    public func dismissGlobalErrorBanner() {
        globalErrorBanner = nil
    }
}
