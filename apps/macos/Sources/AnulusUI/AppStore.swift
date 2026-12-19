import AnulusCore
import AppKit
import Foundation
import SwiftUI

@MainActor
struct AppSheet: Identifiable {
    enum Content {
        case newSession(NewSessionDraft)
        case settings(SettingsStore, autoLoad: Bool)
        case stats(StatsStore, autoLoad: Bool)
        case diagnostics
    }

    let id = UUID()
    let content: Content

    func teardown() {
        switch content {
        case let .settings(store, _): store.teardown()
        case let .stats(store, _): store.teardown()
        case .newSession, .diagnostics: break
        }
    }
}

public struct NewSessionDraft: Equatable, Sendable {
    public var workspace: WorkspaceOverviewInfo
    public var profile: String
    public var engine: String // empty means route by profile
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
    public var rightInspectorVisible: Bool = true
    public var leftSidebarWidth: CGFloat = ChromeMetrics.defaultLeftWidth
    public var rightInspectorWidth: CGFloat = ChromeMetrics.defaultRightWidth

    public var isLoading: Bool = true
    public var configLoadError: String?
    public var overview: HostOverviewInfo = HostOverviewInfo(
        workspaces: [],
        tasks: [],
        sessions: [],
        pendingDispatches: [],
        batches: [],
        locks: [],
        diagnostics: [:]
    )
    public var choices: HostChoicesInfo = HostChoicesInfo(profiles: [], engines: [])
    public var activeSessionId: String?
    public var expandedBatches: Set<String> = []
    public var sessionStores: [String: SessionStore] = [:]

    public var inspector = FileInspectorStore()

    public var historyWorkspaceId: String?
    public var historyEntries: [SessionHistoryEntryInfo] = []
    public var loadingHistory: Bool = false

    private(set) var activeSheet: AppSheet?
    private(set) var dismissingSheet: AppSheet?
    private var queuedSheet: AppSheet?
    public var toastMessage: String?

    private var host: (any AnulusHostHandleProtocol)?
    private var resolvedPathEnv: String?
    private var cachedExternalEditor: [String]?
    private var refreshTask: Task<Void, Never>?
    private var refreshInFlight: Bool = false
    private var toastTask: Task<Void, Never>?
    private var launchMetaBySession: [String: SessionRequestInput] = [:]
    private var seenBatches: Set<String> = []
    private var isShutDown: Bool = false

    public init(launchOptions: LaunchOptions = .parse()) {
        self.launchOptions = launchOptions
        self.colorSchemePreference = launchOptions.colorScheme
        if let lang = launchOptions.language, !lang.isEmpty {
            L10n.configure(language: lang)
        }
        self.inspector.onSaved = { [weak self] in
            self?.showToast(L10n.string("toast.saved"))
        }
    }

    public var activeSession: SessionStore? {
        guard let activeSessionId else { return nil }
        return sessionStores[activeSessionId]
    }

    public var activeSessionOverview: SessionOverviewInfo? {
        guard let activeSessionId else { return nil }
        return overview.sessions.first { $0.sessionId == activeSessionId }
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

    public func setColorScheme(_ preference: AppColorSchemePreference) {
        colorSchemePreference = preference
        applyAppearanceToApplication()
    }

    /// Starts the local Rust host handle off the main thread using resolved login shell PATH.
    public func start() async {
        isLoading = true
        configLoadError = nil
        applyAppearanceToApplication()

        let options = launchOptions
        let loginPath = await LoginShellEnvironment.resolvedPath()
        let mergedPath = effectiveAgentPath(
            loginPath: loginPath,
            currentPath: ProcessInfo.processInfo.environment["PATH"],
            homeDir: options.homeDir
        )
        self.resolvedPathEnv = mergedPath
        let mcpProgram = RuntimeLocator.resolveMcpProgram(pathEnv: mergedPath)
        let skillsRoot = RuntimeLocator.resolveSkillsRoot(homeDir: options.homeDir)
        let hostId = defaultHostId()

        let openResult: Result<(AnulusHostHandle, HostChoicesInfo, HostOverviewInfo, [String]?), Error> =
            await Task.detached(priority: .userInitiated) {
                do {
                    try FileManager.default.createDirectory(
                        atPath: options.dataDir,
                        withIntermediateDirectories: true
                    )
                    let handle = try AnulusHostHandle.open(
                        configPath: options.configPath,
                        homeDir: options.homeDir,
                        hostId: hostId,
                        mcpProgram: mcpProgram,
                        skillsRoot: skillsRoot,
                        dataDir: options.dataDir,
                        pathEnv: mergedPath
                    )
                    let choices = try handle.choices()
                    let overview = try handle.overview()
                    let externalEditor = (try? handle.runtimeSettings())?.externalEditor
                    return .success((handle, choices, overview, externalEditor))
                } catch {
                    return .failure(error)
                }
            }.value

        isLoading = false
        switch openResult {
        case let .success((handle, choices, initialOverview, externalEditor)):
            attachOpenedHost(
                handle,
                choices: choices,
                initialOverview: initialOverview,
                externalEditor: externalEditor
            )
        case let .failure(error):
            configLoadError = ErrorLocalizer.localizeHostError(error).message
        }
    }

    /// Injects an already-opened host (used by tests and offline fixtures).
    public func attachOpenedHost(
        _ handle: any AnulusHostHandleProtocol,
        choices: HostChoicesInfo,
        initialOverview: HostOverviewInfo,
        externalEditor: [String]? = nil
    ) {
        self.host = handle
        self.choices = choices
        self.cachedExternalEditor = externalEditor
        self.isLoading = false
        self.configLoadError = nil
        self.isShutDown = false
        applyOverview(initialOverview)
        if inspector.rootURL == nil, let firstWS = initialOverview.workspaces.first {
            inspector.browseWorkspace(path: firstWS.path, displayName: firstWS.id, switchToFiles: true)
        }
        startRefreshLoop()
    }

    public func reloadConfiguration() async {
        shutdownHostOnly()
        await start()
    }

    public func hasRunningWork() -> Bool {
        host?.hasRunningWork() ?? false
    }

    public func shutdown() {
        guard !isShutDown else { return }
        isShutDown = true
        shutdownHostOnly()
    }

    private func shutdownHostOnly() {
        refreshTask?.cancel()
        refreshTask = nil
        for store in sessionStores.values {
            store.teardown()
        }
        sessionStores.removeAll()
        seenBatches.removeAll()
        expandedBatches.removeAll()
        clearSheets()
        host?.closeHost()
        host = nil
    }

    private func startRefreshLoop() {
        refreshTask?.cancel()
        refreshTask = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(350))
                if Task.isCancelled { break }
                await self?.refreshOverview()
            }
        }
    }

    public func refreshOverview() async {
        guard !refreshInFlight, let host else { return }
        refreshInFlight = true
        defer { refreshInFlight = false }
        let fetched: HostOverviewInfo? = await Task.detached(priority: .utility) {
            try? host.overview()
        }.value
        if let fetched {
            applyOverview(fetched)
        }
    }

    public func applyOverview(_ next: HostOverviewInfo) {
        overview = next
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
            if let existing = sessionStores[session.sessionId] {
                existing.syncOverview(session)
            } else {
                let store = makeSessionStore(for: session)
                sessionStores[session.sessionId] = store
            }
        }
        if activeSessionId == nil, let first = next.sessions.first {
            selectSession(first.sessionId)
        }
    }

    private func makeSessionStore(for session: SessionOverviewInfo) -> SessionStore {
        let store = SessionStore(overview: session, host: host)
        store.onToast = { [weak self] msg in
            self?.showToast(msg)
        }
        store.onRetry = { [weak self] sid, externalId, canResume in
            self?.retrySession(sessionId: sid, externalId: externalId, canResume: canResume)
        }
        store.onResume = { [weak self] sid, externalId in
            self?.resumeExternalSession(sessionId: sid, externalId: externalId)
        }
        return store
    }

    public func selectSession(_ sessionId: String) {
        guard let sessionOverview = overview.sessions.first(where: { $0.sessionId == sessionId }) else {
            return
        }
        if activeSessionId != sessionId {
            activeSession?.modelPopoverPresented = false
            activeSession?.permissionPopoverPresented = false
        }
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
            inspector.browseWorkspace(
                path: sessionOverview.cwd,
                displayName: sessionOverview.workspace,
                switchToFiles: true
            )
        }
    }

    public func returnToParentSession() {
        guard let parentId = activeSessionOverview?.parentSessionId else { return }
        selectSession(parentId)
    }

    public func killActiveSession() {
        guard let sessionId = activeSessionId else { return }
        killSession(sessionId)
    }

    public func killSession(_ sessionId: String) {
        guard let host else { return }
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.killSession(sessionId: sessionId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case .success:
                self.showToast(L10n.string("toast.session_stopped"))
                await self.refreshOverview()
            case let .failure(error):
                self.activeSession?.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func confirmDispatch(jobId: String, allow: Bool) {
        guard let host else {
            overview.pendingDispatches.removeAll { $0.jobId == jobId }
            showToast(allow ? L10n.string("toast.dispatch_allowed") : L10n.string("toast.dispatch_denied"))
            return
        }
        Task { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    return .success(try host.confirmDispatch(jobId: jobId, allow: allow))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case .success:
                self.showToast(
                    allow ? L10n.string("toast.dispatch_allowed") : L10n.string("toast.dispatch_denied")
                )
                await self.refreshOverview()
            case let .failure(error):
                self.showToast(ErrorLocalizer.localizeHostError(error).message)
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
            showToast(L10n.string("toast.human_signed_off"))
            return
        }
        let summary = L10n.string("task.sign_off_summary")
        Task { [weak self] in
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
            guard let self else { return }
            switch result {
            case .success:
                self.showToast(L10n.string("toast.human_signed_off"))
                await self.refreshOverview()
            case let .failure(error):
                self.showToast(ErrorLocalizer.localizeHostError(error).message)
            }
        }
    }

    public func browseWorkspace(_ workspace: WorkspaceOverviewInfo) {
        rightInspectorVisible = true
        inspector.requestBrowseWorkspace(path: workspace.path, displayName: workspace.id, switchToFiles: true)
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
            showToast(L10n.string("inspector.file_read_error"))
        }
    }

    public func saveInspectedFile() async {
        guard inspector.canSave else { return }
        if await !inspector.saveCurrentDocument(), !rightInspectorVisible || inspector.mode == .preview {
            showToast(inspector.saveErrorMessage ?? L10n.string("inspector.conflict.message"))
        }
    }

    public func openCurrentFileExternally() {
        if inspector.openCurrentExternally(externalEditor: cachedExternalEditor) {
            showToast(L10n.string("toast.opened_externally"))
        } else {
            showToast(L10n.string("inspector.external_open_error"))
        }
    }

    // MARK: - History Popover & New Session Sheet

    public func openHistoryPopover(for workspaceId: String) {
        if historyWorkspaceId == workspaceId {
            historyWorkspaceId = nil
            return
        }
        historyWorkspaceId = workspaceId
        loadingHistory = true
        historyEntries = []
        guard let host else {
            loadingHistory = false
            return
        }
        Task { [weak self] in
            let entries: [SessionHistoryEntryInfo] = await Task.detached(priority: .userInitiated) {
                (try? host.listSessionHistory(workspace: workspaceId)) ?? []
            }.value
            guard let self, self.historyWorkspaceId == workspaceId else { return }
            self.historyEntries = entries.sorted { $0.updatedAtMs > $1.updatedAtMs }
            self.loadingHistory = false
        }
    }

    public func resumeHistoryEntry(_ entry: SessionHistoryEntryInfo) {
        historyWorkspaceId = nil
        guard let host else { return }
        let defaultProfile = choices.profiles.contains("general")
            ? "general"
            : (choices.profiles.first ?? "general")
        let request = SessionRequestInput(
            role: entry.role,
            workspace: entry.workspace,
            profile: defaultProfile,
            stackOverride: [StackCandidateInput(engine: entry.engine, model: entry.model, modelFamily: nil)],
            modelOverride: entry.model,
            proxyOverride: .followRules,
            label: entry.label ?? (entry.title.isEmpty ? nil : entry.title),
            permissionMode: nil
        )
        Task { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    return .success(try host.resumeHistorySession(
                        historySessionId: entry.sessionId,
                        request: request
                    ))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case let .success(sessionId):
                self.launchMetaBySession[sessionId] = request
                await self.refreshOverview()
                self.selectSession(sessionId)
                let title = entry.title.isEmpty ? entry.engine : entry.title
                self.showToast(L10n.format("toast.session_resumed", title))
            case let .failure(error):
                self.showToast(ErrorLocalizer.localizeHostError(error).message)
            }
        }
    }

    public func presentNewSessionSheet(for workspace: WorkspaceOverviewInfo? = nil) {
        let target: WorkspaceOverviewInfo? = workspace
            ?? activeSessionOverview.flatMap { active in
                overview.workspaces.first { $0.id == active.workspace }
            }
            ?? overview.workspaces.first(where: { $0.role == .l2Interactive })
            ?? overview.workspaces.first
        guard let target else { return }
        let defaultProfile = choices.profiles.contains("general")
            ? "general"
            : (choices.profiles.first ?? "general")
        presentSheet(.newSession(NewSessionDraft(
            workspace: target,
            profile: defaultProfile,
            engine: "",
            model: "",
            label: "",
            proxyMode: .followRules
        )))
    }

    public func submitNewSession() {
        guard case let .newSession(draft) = activeSheet?.content else { return }
        submitNewSession(draft)
    }

    public func submitNewSession(_ draft: NewSessionDraft) {
        guard let sheet = activeSheet, case .newSession = sheet.content else { return }
        dismissSheet(id: sheet.id)
        guard let host else { return }

        let trimmedModel = draft.model.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLabel = draft.label.trimmingCharacters(in: .whitespacesAndNewlines)
        let stackOverride: [StackCandidateInput] = draft.engine.isEmpty
            ? []
            : [StackCandidateInput(
                engine: draft.engine,
                model: trimmedModel.isEmpty ? nil : trimmedModel,
                modelFamily: nil
            )]
        let proxyOverride: ProxyOverrideInput = {
            switch draft.proxyMode {
            case .followRules: return .followRules
            case .forceEnable: return .forceEnable(profile: nil)
            case .forceDisable: return .forceDisable
            }
        }()
        let request = SessionRequestInput(
            role: draft.workspace.role,
            workspace: draft.workspace.id,
            profile: draft.profile,
            stackOverride: stackOverride,
            modelOverride: trimmedModel.isEmpty ? nil : trimmedModel,
            proxyOverride: proxyOverride,
            label: trimmedLabel.isEmpty ? nil : trimmedLabel,
            permissionMode: nil
        )
        Task { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    return .success(try host.openSession(request: request))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case let .success(sessionId):
                self.launchMetaBySession[sessionId] = request
                await self.refreshOverview()
                self.selectSession(sessionId)
                self.showToast(L10n.string("toast.session_created"))
            case let .failure(error):
                self.showToast(ErrorLocalizer.localizeHostError(error).message)
            }
        }
    }

    private func retrySession(sessionId: String, externalId: String?, canResume: Bool) {
        guard let host, let current = overview.sessions.first(where: { $0.sessionId == sessionId }) else {
            return
        }
        let request = launchMetaBySession[sessionId] ?? SessionRequestInput(
            role: current.role,
            workspace: current.workspace,
            profile: choices.profiles.contains("general") ? "general" : (choices.profiles.first ?? "general"),
            stackOverride: [StackCandidateInput(engine: current.engine, model: current.model, modelFamily: nil)],
            modelOverride: current.model ?? current.requestedModel,
            proxyOverride: .followRules,
            label: current.label,
            permissionMode: current.protocol.permissionMode
        )
        Task { [weak self] in
            let result: Result<String, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    if canResume, let externalId, !externalId.isEmpty {
                        return .success(try host.resumeSession(request: request, externalSessionId: externalId))
                    }
                    return .success(try host.openSession(request: request))
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case let .success(nextId):
                self.launchMetaBySession[nextId] = request
                await self.refreshOverview()
                self.selectSession(nextId)
            case let .failure(error):
                self.activeSession?.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    private func resumeExternalSession(sessionId: String, externalId: String) {
        retrySession(sessionId: sessionId, externalId: externalId, canResume: true)
    }

    public func toggleBatchExpanded(_ batchKey: String) {
        seenBatches.insert(batchKey)
        if expandedBatches.contains(batchKey) {
            expandedBatches.remove(batchKey)
        } else {
            expandedBatches.insert(batchKey)
        }
    }

    public func openSettingsSheet(seeded: SettingsStore? = nil) {
        if case .settings = (queuedSheet ?? activeSheet)?.content { return }
        presentSheet(.settings(
            seeded ?? SettingsStore(host: host, pathEnv: resolvedPathEnv),
            autoLoad: seeded == nil
        ))
    }

    public func openStatsSheet(seeded: StatsStore? = nil) {
        if case .stats = (queuedSheet ?? activeSheet)?.content { return }
        presentSheet(.stats(
            seeded ?? StatsStore(host: host, knownWorkspaces: overview.workspaces.map(\.id)),
            autoLoad: seeded == nil
        ))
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
        if dismissingSheet == nil {
            activeSheet = next
        } else {
            queuedSheet?.teardown()
            queuedSheet = next
        }
    }

    func dismissSheet(id: UUID) {
        guard let sheet = activeSheet, sheet.id == id else { return }
        activeSheet = nil
        if InspectionWindowPolicy.isBackground {
            sheet.teardown()
        } else {
            dismissingSheet = sheet
        }
    }

    func sheetDidDismiss() {
        dismissingSheet?.teardown()
        dismissingSheet = nil
        if let next = queuedSheet {
            queuedSheet = nil
            activeSheet = next
        }
    }

    private func clearSheets() {
        activeSheet?.teardown()
        dismissingSheet?.teardown()
        queuedSheet?.teardown()
        activeSheet = nil
        dismissingSheet = nil
        queuedSheet = nil
    }

    public func applySavedSettings(
        choices: HostChoicesInfo,
        externalEditor: [String]?,
        from source: SettingsStore? = nil
    ) {
        self.choices = choices
        self.cachedExternalEditor = externalEditor
        if let sheet = activeSheet,
           case let .settings(current, _) = sheet.content,
           current === source {
            dismissSheet(id: sheet.id)
        }
        showToast(L10n.string("toast.settings_saved"))
    }

    public func showToast(_ message: String) {
        toastMessage = message
        toastTask?.cancel()
        toastTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(1800))
            if !Task.isCancelled {
                self?.toastMessage = nil
            }
        }
    }
}
