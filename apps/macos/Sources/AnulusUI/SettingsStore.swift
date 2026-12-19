import AnulusCore
import Foundation

public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case general
    case workspaces
    case tools

    public var id: String { rawValue }
}

public struct WorkspaceDraftItem: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var workspaceId: String
    public var path: String

    public init(id: UUID = UUID(), workspaceId: String = "", path: String = "") {
        self.id = id
        self.workspaceId = workspaceId
        self.path = path
    }

    public static func fromExisting(_ entry: WorkspaceConfigEntryInfo) -> WorkspaceDraftItem {
        WorkspaceDraftItem(workspaceId: entry.id, path: entry.path)
    }
}

public struct ExecutionWorkspaceDraftItem: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var workspaceId: String
    public var path: String
    public var level2Id: String

    public init(id: UUID = UUID(), workspaceId: String = "", path: String = "", level2Id: String = "") {
        self.id = id
        self.workspaceId = workspaceId
        self.path = path
        self.level2Id = level2Id
    }

    public static func fromExisting(_ entry: ExecutionWorkspaceConfigEntryInfo) -> ExecutionWorkspaceDraftItem {
        ExecutionWorkspaceDraftItem(workspaceId: entry.id, path: entry.path, level2Id: entry.level2)
    }
}

public struct EnvEntryDraft: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var key: String
    public var value: String

    public init(id: UUID = UUID(), key: String = "", value: String = "") {
        self.id = id
        self.key = key
        self.value = value
    }
}

public enum CommandProbeState: Equatable, Sendable {
    case idle
    case empty
    case probing
    case found(String)
    case notFound
}

/// Editable draft for one configured engine, retaining all unexposed advanced fields across round-trips.
public struct EngineDraftItem: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var engineId: String
    public var protocolKind: ProtocolKindInfo
    public var program: String
    public var argsText: String
    public var permissionMode: PermissionModeInfo
    public var envEntries: [EnvEntryDraft]
    public var envUnsetText: String
    public var protocolReadOnlyArgsText: String
    public var readOnlyArgsText: String
    public let base: EngineConfigEntryInfo

    public init(
        id: UUID = UUID(),
        engineId: String,
        protocolKind: ProtocolKindInfo,
        program: String,
        argsText: String,
        permissionMode: PermissionModeInfo,
        envEntries: [EnvEntryDraft],
        envUnsetText: String,
        protocolReadOnlyArgsText: String,
        readOnlyArgsText: String,
        base: EngineConfigEntryInfo
    ) {
        self.id = id
        self.engineId = engineId
        self.protocolKind = protocolKind
        self.program = program
        self.argsText = argsText
        self.permissionMode = permissionMode
        self.envEntries = envEntries
        self.envUnsetText = envUnsetText
        self.protocolReadOnlyArgsText = protocolReadOnlyArgsText
        self.readOnlyArgsText = readOnlyArgsText
        self.base = base
    }

    public static func fromExisting(_ entry: EngineConfigEntryInfo) -> EngineDraftItem {
        let inferredProtocol: ProtocolKindInfo = entry.protocol
            ?? (entry.adapter == .codex || entry.id.lowercased() == "codex"
            || URL(fileURLWithPath: entry.program).lastPathComponent.lowercased() == "codex" ? .codex : .acp)
        let effectivePermission: PermissionModeInfo = {
            guard let mode = entry.protocolPermissionMode else {
                return .interactive
            }
            if inferredProtocol == .acp && mode == .readOnly {
                return .interactive
            }
            return mode
        }()
        let sortedEnv = entry.protocolEnv.keys.sorted().map { key in
            EnvEntryDraft(key: key, value: entry.protocolEnv[key] ?? "")
        }
        return EngineDraftItem(
            engineId: entry.id,
            protocolKind: inferredProtocol,
            program: entry.program,
            argsText: formatShellArguments(args: entry.protocolArgs),
            permissionMode: effectivePermission,
            envEntries: sortedEnv,
            envUnsetText: entry.protocolEnvUnset.joined(separator: "\n"),
            protocolReadOnlyArgsText: formatShellArguments(args: entry.protocolReadOnlyArgs),
            readOnlyArgsText: formatShellArguments(args: entry.readOnlyArgs),
            base: entry
        )
    }

    public static func fromDiscovered(_ agent: DiscoveredAgentInfo, assignedId: String) -> EngineDraftItem {
        let base = EngineConfigEntryInfo(
            id: assignedId,
            program: agent.command,
            adapter: agent.adapter,
            homeMode: nil,
            readOnlyArgs: [],
            enforceLandlock: nil,
            modelArg: nil,
            defaultFamily: nil,
            protocol: agent.protocol,
            protocolArgs: agent.defaultArgs,
            protocolReadOnlyArgs: [],
            protocolModelArg: nil,
            protocolEnv: [:],
            protocolEnvUnset: [],
            protocolPermissionMode: nil,
            codexSandbox: nil,
            codexApprovalPolicy: nil
        )
        return fromExisting(base)
    }

    public static func custom(assignedId: String) -> EngineDraftItem {
        let base = EngineConfigEntryInfo(
            id: assignedId,
            program: "",
            adapter: nil,
            homeMode: nil,
            readOnlyArgs: [],
            enforceLandlock: nil,
            modelArg: nil,
            defaultFamily: nil,
            protocol: .acp,
            protocolArgs: [],
            protocolReadOnlyArgs: [],
            protocolModelArg: nil,
            protocolEnv: [:],
            protocolEnvUnset: [],
            protocolPermissionMode: nil,
            codexSandbox: nil,
            codexApprovalPolicy: nil
        )
        return fromExisting(base)
    }

    public var displayId: String {
        let trimmed = engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? L10n.string("settings.tool.unnamed") : trimmed
    }

    public var subtitle: String {
        let proto = protocolKind == .codex
            ? L10n.string("settings.protocol.codex")
            : L10n.string("settings.protocol.acp")
        let cmd = program.trimmingCharacters(in: .whitespacesAndNewlines)
        let cmdDisplay = cmd.isEmpty ? L10n.string("settings.tool.no_command") : cmd
        return "\(proto) · \(cmdDisplay)"
    }

    /// Converts the edited draft back into `EngineConfigEntryInfo`, preserving unexposed fields intact.
    public func toEngineConfigEntry() throws -> EngineConfigEntryInfo {
        let trimmedId = engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard SettingsValidation.isValidEngineId(trimmedId) else {
            throw SettingsLocalValidationError.invalidEngineId
        }
        let trimmedProgram = program.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmedProgram.isEmpty, !trimmedProgram.contains("\0") else {
            throw SettingsLocalValidationError.emptyCommand
        }
        let parsedArgs = try SettingsValidation.parseOptionalShellArgs(argsText)
        let parsedProtocolReadOnly = try SettingsValidation.parseOptionalShellArgs(protocolReadOnlyArgsText)
        let parsedReadOnly = try SettingsValidation.parseOptionalShellArgs(readOnlyArgsText)

        var envMap: [String: String] = [:]
        for row in envEntries {
            let k = row.key.trimmingCharacters(in: .whitespacesAndNewlines)
            if k.isEmpty && row.value.isEmpty {
                continue
            }
            guard SettingsValidation.isValidEnvKey(k), !row.value.contains("\0") else {
                throw SettingsLocalValidationError.invalidEnvKey
            }
            envMap[k] = row.value
        }

        var envUnset: [String] = []
        var seenUnset: Set<String> = []
        for rawLine in envUnsetText.split(separator: "\n", omittingEmptySubsequences: false) {
            let key = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            if key.isEmpty { continue }
            guard SettingsValidation.isValidEnvKey(key) else {
                throw SettingsLocalValidationError.invalidEnvKey
            }
            if seenUnset.insert(key).inserted {
                envUnset.append(key)
            }
        }

        let effectivePermission: PermissionModeInfo = {
            if protocolKind == .acp && permissionMode == .readOnly {
                return .interactive
            }
            return permissionMode
        }()

        return EngineConfigEntryInfo(
            id: trimmedId,
            program: trimmedProgram,
            adapter: base.adapter,
            homeMode: base.homeMode,
            readOnlyArgs: parsedReadOnly,
            enforceLandlock: base.enforceLandlock,
            modelArg: base.modelArg,
            defaultFamily: base.defaultFamily,
            protocol: protocolKind,
            protocolArgs: parsedArgs,
            protocolReadOnlyArgs: parsedProtocolReadOnly,
            protocolModelArg: base.protocolModelArg,
            protocolEnv: envMap,
            protocolEnvUnset: envUnset,
            protocolPermissionMode: effectivePermission,
            codexSandbox: protocolKind == .acp ? nil : base.codexSandbox,
            codexApprovalPolicy: protocolKind == .acp ? nil : base.codexApprovalPolicy
        )
    }
}

public enum SettingsLocalValidationError: Error, Equatable, Sendable {
    case invalidExternalEditorQuotes
    case invalidEngineId
    case duplicateEngineId
    case emptyCommand
    case invalidArgumentsQuotes
    case invalidEnvKey
    case invalidWorkspaceId
    case duplicateWorkspaceId
    case emptyWorkspacePath
    case invalidWorkspaceLevel2

    public var localizedMessage: String {
        switch self {
        case .invalidExternalEditorQuotes:
            return L10n.string("settings.error.editor_quotes")
        case .invalidEngineId:
            return L10n.string("settings.error.engine_id")
        case .duplicateEngineId:
            return L10n.string("settings.error.engine_duplicate")
        case .emptyCommand:
            return L10n.string("settings.error.engine_command")
        case .invalidArgumentsQuotes:
            return L10n.string("settings.error.engine_args")
        case .invalidEnvKey:
            return L10n.string("settings.error.engine_env")
        case .invalidWorkspaceId:
            return L10n.string("settings.error.workspace_id")
        case .duplicateWorkspaceId:
            return L10n.string("settings.error.workspace_duplicate")
        case .emptyWorkspacePath:
            return L10n.string("settings.error.workspace_path")
        case .invalidWorkspaceLevel2:
            return L10n.string("settings.error.workspace_level2")
        }
    }
}

/// Pure, unit-testable validation, discovery deduplication, and secret-free error localization.
public enum SettingsValidation {
    public nonisolated static func isValidEngineId(_ value: String) -> Bool {
        guard !value.isEmpty, value != ".", value != ".." else { return false }
        return value.utf8.allSatisfy { byte in
            (byte >= 0x30 && byte <= 0x39)
                || (byte >= 0x41 && byte <= 0x5A)
                || (byte >= 0x61 && byte <= 0x7A)
                || byte == 0x2E || byte == 0x5F || byte == 0x2D
        }
    }

    public nonisolated static func isValidWorkspaceId(_ value: String) -> Bool {
        guard !value.isEmpty else { return false }
        return value.split(separator: "/", omittingEmptySubsequences: false).allSatisfy { segment in
            isValidEngineId(String(segment))
        }
    }

    public nonisolated static func abbreviateHomePath(_ path: String, homeDir: String = NSHomeDirectory()) -> String {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "" }
        let normalizedHome = URL(fileURLWithPath: homeDir, isDirectory: true).standardizedFileURL.path
        let resolvedHome = URL(fileURLWithPath: homeDir, isDirectory: true)
            .resolvingSymlinksInPath()
            .standardizedFileURL.path
        let candidates = resolvedHome == normalizedHome ? [normalizedHome] : [normalizedHome, resolvedHome]
        for home in candidates where !home.isEmpty && home != "/" {
            let cleanHome = home.hasSuffix("/") ? String(home.dropLast()) : home
            if trimmed == cleanHome {
                return "~"
            }
            let prefix = cleanHome + "/"
            if trimmed.hasPrefix(prefix) {
                return "~/" + trimmed.dropFirst(prefix.count)
            }
        }
        return trimmed
    }

    public nonisolated static func uniqueWorkspaceId(base: String, existing: Set<String>) -> String {
        let sanitized = isValidWorkspaceId(base) ? base : "workspace"
        if !existing.contains(sanitized) {
            return sanitized
        }
        var suffix = 2
        while true {
            let candidate = "\(sanitized)-\(suffix)"
            if !existing.contains(candidate) {
                return candidate
            }
            suffix += 1
        }
    }

    public nonisolated static func isValidEnvKey(_ key: String) -> Bool {
        guard !key.isEmpty, !key.hasPrefix("ANULUS_") else { return false }
        return !key.contains(where: { $0.isWhitespace || $0 == "=" || $0 == "\0" })
    }

    public nonisolated static func parseOptionalShellArgs(_ raw: String) throws -> [String] {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return [] }
        do {
            let parsed = try parseShellArguments(raw: trimmed)
            if parsed.contains(where: { $0.contains("\0") }) {
                throw SettingsLocalValidationError.invalidArgumentsQuotes
            }
            return parsed
        } catch is SettingsLocalValidationError {
            throw SettingsLocalValidationError.invalidArgumentsQuotes
        } catch {
            throw SettingsLocalValidationError.invalidArgumentsQuotes
        }
    }

    public nonisolated static func uniqueEngineId(base: String, existing: [EngineDraftItem]) -> String {
        let used = Set(existing.map { $0.engineId.trimmingCharacters(in: .whitespacesAndNewlines) })
        let sanitized = isValidEngineId(base) ? base : "tool"
        if !used.contains(sanitized) {
            return sanitized
        }
        var suffix = 2
        while true {
            let candidate = "\(sanitized)-\(suffix)"
            if !used.contains(candidate) {
                return candidate
            }
            suffix += 1
        }
    }

    public nonisolated static func hasIdConflict(for itemId: UUID, in drafts: [EngineDraftItem]) -> Bool {
        guard let target = drafts.first(where: { $0.id == itemId }) else { return false }
        let trimmed = target.engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        if !isValidEngineId(trimmed) {
            return true
        }
        return drafts.contains { other in
            other.id != itemId && other.engineId.trimmingCharacters(in: .whitespacesAndNewlines) == trimmed
        }
    }

    public nonisolated static func filterUnconfiguredDiscovered(
        _ discovered: [DiscoveredAgentInfo],
        configured: [EngineDraftItem],
        probe: (String) -> CommandProbeInfo
    ) -> [DiscoveredAgentInfo] {
        let configuredIds = Set(configured.map { $0.engineId.trimmingCharacters(in: .whitespacesAndNewlines) })
        let configuredPrograms = configured
            .map { $0.program.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let configuredProgramSet = Set(configuredPrograms)
        let configuredBasenames = Set(configuredPrograms.map {
            URL(fileURLWithPath: $0, isDirectory: false).lastPathComponent
        })
        let resolvedPaths = Set(configuredPrograms.compactMap { probe($0).resolvedPath })

        return discovered.filter { agent in
            !configuredIds.contains(agent.id)
                && !configuredProgramSet.contains(agent.command)
                && !configuredBasenames.contains(agent.command)
                && !resolvedPaths.contains(agent.resolvedPath)
        }
    }

    /// Maps FFI/validation errors strictly to humanized copy without ever echoing secret values or proxy credentials.
    public static func localizeSaveError(_ error: Error) -> String {
        if let local = error as? SettingsLocalValidationError {
            return local.localizedMessage
        }
        if let ffi = error as? AnulusFfiError {
            switch ffi {
            case let .Invalid(message), let .Operation(message):
                return localizeRawSettingsMessage(message)
            case .Closed:
                return L10n.string("error.transport_closed")
            case .Guardrail:
                return L10n.string("settings.error.save_failed")
            }
        }
        return L10n.string("settings.error.save_failed")
    }

    public static func localizeRawSettingsMessage(_ raw: String) -> String {
        let lower = raw.lowercased()
        if lower.contains("changed on disk") || lower.contains("conflict") {
            return L10n.string("settings.error.disk_conflict")
        }
        if lower.contains("has an active session")
            || lower.contains("directory lock")
            || (lower.contains("workspace") && lower.contains("cannot be changed")) {
            return L10n.string("settings.error.workspace_active")
        }
        if lower.contains("duplicate workspace id") {
            return L10n.string("settings.error.workspace_duplicate")
        }
        if lower.contains("unknown level2 workspace") || lower.contains("unknown governance workspace") {
            return L10n.string("settings.error.workspace_level2")
        }
        if lower.contains("invalid workspace id") || lower.contains("missing level1 workspace") {
            return L10n.string("settings.error.workspace_id")
        }
        if lower.contains("workspace") && lower.contains("invalid path") {
            return L10n.string("settings.error.workspace_path")
        }
        if lower.contains("config_path") || lower.contains("host_id") {
            return L10n.string("error.startup_config")
        }
        if lower.contains("duplicate engines.id") {
            return L10n.string("settings.error.engine_duplicate")
        }
        if lower.contains("invalid proxy_toml") {
            return L10n.string("settings.error.proxy_toml")
        }
        if lower.contains("external_editor") || lower.contains("unbalanced shell argument") {
            return L10n.string("settings.error.editor_quotes")
        }
        if lower.contains("protocol_env") || lower.contains("environment") {
            return L10n.string("settings.error.engine_env")
        }
        if lower.contains("codex_sandbox") || lower.contains("codex_approval_policy") {
            return L10n.string("settings.error.save_failed")
        }
        if lower.contains("profiles") || lower.contains("unknown engine") {
            return L10n.string("settings.error.profile_ref")
        }
        return L10n.string("settings.error.save_failed")
    }
}

/// Observable controller for the native macOS Master-Detail Settings sheet.
@Observable
@MainActor
public final class SettingsStore {
    public var activeTab: SettingsTab = .general
    public var isLoading: Bool = false
    public var isSaving: Bool = false
    public var errorMessage: String?

    // General fields
    public var confirmBeforeDispatch: Bool = false
    public var strictDirect: Bool = false
    public var externalEditorText: String = ""
    public var proxyToml: String = ""

    // Workspaces state
    public var level1Workspace = WorkspaceDraftItem(workspaceId: "root", path: "~/root")
    public var level2Workspaces: [WorkspaceDraftItem] = []
    public var level3Workspaces: [ExecutionWorkspaceDraftItem] = []

    // Tools Master-Detail state
    public var drafts: [EngineDraftItem] = []
    public var selectedDraftId: UUID?
    public var discoveredAgents: [DiscoveredAgentInfo] = []
    public var isScanningDiscovered: Bool = false
    public var commandProbeState: CommandProbeState = .idle

    private let host: (any AnulusHostHandleProtocol)?
    private let pathEnv: String?
    public let homeDir: String
    private let discoverProvider: @Sendable (String?) -> [DiscoveredAgentInfo]
    private let probeProvider: @Sendable (String, String?) -> CommandProbeInfo
    @ObservationIgnored private(set) var probeTask: Task<Void, Never>?
    @ObservationIgnored private var probeGeneration: UInt64 = 0
    private var scanTask: Task<Void, Never>?
    private var isTornDown = false
    private var cachedResolvedByCommand: [String: CommandProbeInfo] = [:]

    public init(
        host: (any AnulusHostHandleProtocol)?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory(),
        discoverProvider: @escaping @Sendable (String?) -> [DiscoveredAgentInfo] = discoverProtocolAgentsFfi,
        probeProvider: @escaping @Sendable (String, String?) -> CommandProbeInfo = probeCommandExecutable
    ) {
        self.host = host
        self.pathEnv = pathEnv
        self.homeDir = homeDir
        self.discoverProvider = discoverProvider
        self.probeProvider = probeProvider
    }

    public var selectedDraftIndex: Int? {
        guard let selectedDraftId else { return nil }
        return drafts.firstIndex { $0.id == selectedDraftId }
    }

    public var selectedDraft: EngineDraftItem? {
        guard let idx = selectedDraftIndex else { return nil }
        return drafts[idx]
    }

    public var externalEditorValidationError: String? {
        let trimmed = externalEditorText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        do {
            _ = try parseShellArguments(raw: trimmed)
            return nil
        } catch {
            return L10n.string("settings.error.editor_quotes")
        }
    }

    public var selectedDraftIdError: String? {
        guard let draft = selectedDraft else { return nil }
        let trimmed = draft.engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        if !SettingsValidation.isValidEngineId(trimmed) {
            return L10n.string("settings.error.engine_id")
        }
        if SettingsValidation.hasIdConflict(for: draft.id, in: drafts) {
            return L10n.string("settings.error.engine_duplicate")
        }
        return nil
    }

    public var selectedDraftArgsError: String? {
        guard let draft = selectedDraft else { return nil }
        do {
            _ = try SettingsValidation.parseOptionalShellArgs(draft.argsText)
            return nil
        } catch {
            return L10n.string("settings.error.engine_args")
        }
    }

    public var selectedDraftReadOnlyArgsError: String? {
        guard let draft = selectedDraft else { return nil }
        do {
            _ = try SettingsValidation.parseOptionalShellArgs(draft.protocolReadOnlyArgsText)
            _ = try SettingsValidation.parseOptionalShellArgs(draft.readOnlyArgsText)
            return nil
        } catch {
            return L10n.string("settings.error.engine_args")
        }
    }

    public var unconfiguredDiscoveredAgents: [DiscoveredAgentInfo] {
        SettingsValidation.filterUnconfiguredDiscovered(
            discoveredAgents,
            configured: drafts
        ) { command in
            cachedResolvedByCommand[command] ?? CommandProbeInfo(executable: false, resolvedPath: nil)
        }
    }

    var unavailableMessage: String? {
        host == nil ? L10n.string("settings.error.no_host") : nil
    }

    public var canSave: Bool {
        host != nil && !isLoading && !isSaving && externalEditorValidationError == nil
    }

    public func load() async {
        guard let host else { return }
        isLoading = true
        errorMessage = nil

        let loaded: Result<(RuntimeSettingsInfo, WorkspacesConfigInfo, [EngineConfigEntryInfo]), Error> =
            await Task.detached(priority: .userInitiated) {
                do {
                    let settings = try host.runtimeSettings()
                    let workspaces = try host.configuredWorkspaces()
                    let engines = try host.configuredEngines()
                    return .success((settings, workspaces, engines))
                } catch {
                    return .failure(error)
                }
            }.value

        guard !isTornDown, !Task.isCancelled else { return }
        isLoading = false
        switch loaded {
        case let .success((settings, workspaces, engines)):
            applyLoaded(settings: settings, workspaces: workspaces, engines: engines)
            rescanDiscoveredAgents()
        case let .failure(error):
            errorMessage = SettingsValidation.localizeSaveError(error)
        }
    }

    public func applyLoaded(
        settings: RuntimeSettingsInfo,
        workspaces: WorkspacesConfigInfo? = nil,
        engines: [EngineConfigEntryInfo]
    ) {
        confirmBeforeDispatch = settings.confirmBeforeDispatch
        strictDirect = settings.strictDirect
        externalEditorText = settings.externalEditor.map { formatShellArguments(args: $0) } ?? ""
        proxyToml = settings.proxyToml
        if let workspaces {
            level1Workspace = WorkspaceDraftItem.fromExisting(workspaces.level1)
            level2Workspaces = workspaces.level2.map(WorkspaceDraftItem.fromExisting)
            level3Workspaces = workspaces.level3.map(ExecutionWorkspaceDraftItem.fromExisting)
        }
        drafts = engines.map(EngineDraftItem.fromExisting)
        selectedDraftId = drafts.first?.id
        errorMessage = nil
        scheduleCommandProbe(immediate: true)
    }

    /// Populates deterministic offline showcase data for Retina visual inspection snapshots.
    public func seedOfflineShowcase(
        tab: SettingsTab = .tools,
        settings: RuntimeSettingsInfo,
        workspaces: WorkspacesConfigInfo? = nil,
        engines: [EngineConfigEntryInfo],
        discovered: [DiscoveredAgentInfo],
        probeState: CommandProbeState
    ) {
        activeTab = tab
        isLoading = false
        isSaving = false
        errorMessage = nil
        applyLoaded(settings: settings, workspaces: workspaces, engines: engines)
        discoveredAgents = discovered
        isScanningDiscovered = false
        invalidateCommandProbe()
        commandProbeState = probeState
    }

    // MARK: - Workspaces Draft Mutations

    public var availableLevel2WorkspaceIds: [String] {
        var seen: Set<String> = []
        var result: [String] = []
        for item in level2Workspaces {
            let trimmed = item.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, seen.insert(trimmed).inserted {
                result.append(trimmed)
            }
        }
        return result
    }

    private func allExistingWorkspaceIds() -> Set<String> {
        var ids: Set<String> = []
        let l1 = level1Workspace.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
        if !l1.isEmpty { ids.insert(l1) }
        for item in level2Workspaces {
            let trimmed = item.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty { ids.insert(trimmed) }
        }
        for item in level3Workspaces {
            let trimmed = item.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty { ids.insert(trimmed) }
        }
        return ids
    }

    @discardableResult
    public func addLevel2Workspace() -> UUID {
        let nextId = SettingsValidation.uniqueWorkspaceId(base: "workspace", existing: allExistingWorkspaceIds())
        let item = WorkspaceDraftItem(workspaceId: nextId, path: "")
        level2Workspaces.append(item)
        errorMessage = nil
        return item.id
    }

    public func updateLevel2Workspace(id: UUID, _ mutate: (inout WorkspaceDraftItem) -> Void) {
        guard let idx = level2Workspaces.firstIndex(where: { $0.id == id }) else { return }
        mutate(&level2Workspaces[idx])
        errorMessage = nil
    }

    public func removeLevel2Workspace(id: UUID) {
        level2Workspaces.removeAll { $0.id == id }
        errorMessage = nil
    }

    @discardableResult
    public func addLevel3Workspace() -> UUID {
        let parent = availableLevel2WorkspaceIds.first ?? ""
        let base = parent.isEmpty ? "repo" : "\(parent)/repo"
        let nextId = SettingsValidation.uniqueWorkspaceId(base: base, existing: allExistingWorkspaceIds())
        let item = ExecutionWorkspaceDraftItem(workspaceId: nextId, path: "", level2Id: parent)
        level3Workspaces.append(item)
        errorMessage = nil
        return item.id
    }

    public func updateLevel3Workspace(id: UUID, _ mutate: (inout ExecutionWorkspaceDraftItem) -> Void) {
        guard let idx = level3Workspaces.firstIndex(where: { $0.id == id }) else { return }
        mutate(&level3Workspaces[idx])
        errorMessage = nil
    }

    public func removeLevel3Workspace(id: UUID) {
        level3Workspaces.removeAll { $0.id == id }
        errorMessage = nil
    }

    public func setLevel1WorkspacePath(_ rawPath: String) {
        level1Workspace.path = SettingsValidation.abbreviateHomePath(rawPath, homeDir: homeDir)
        errorMessage = nil
    }

    public func setLevel2WorkspacePath(_ rawPath: String, id: UUID) {
        let abbreviated = SettingsValidation.abbreviateHomePath(rawPath, homeDir: homeDir)
        updateLevel2Workspace(id: id) { $0.path = abbreviated }
    }

    public func setLevel3WorkspacePath(_ rawPath: String, id: UUID) {
        let abbreviated = SettingsValidation.abbreviateHomePath(rawPath, homeDir: homeDir)
        updateLevel3Workspace(id: id) { $0.path = abbreviated }
    }

    public func buildValidatedWorkspaces() throws -> WorkspacesConfigInfo {
        var seenIds: Set<String> = []
        let l1Id = level1Workspace.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
        let l1Path = level1Workspace.path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard SettingsValidation.isValidWorkspaceId(l1Id) else {
            throw SettingsLocalValidationError.invalidWorkspaceId
        }
        guard !l1Path.isEmpty, !l1Path.contains("\0") else {
            throw SettingsLocalValidationError.emptyWorkspacePath
        }
        seenIds.insert(l1Id)

        var l2Entries: [WorkspaceConfigEntryInfo] = []
        var validLevel2Ids: Set<String> = []
        for item in level2Workspaces {
            let id = item.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
            let path = item.path.trimmingCharacters(in: .whitespacesAndNewlines)
            guard SettingsValidation.isValidWorkspaceId(id) else {
                throw SettingsLocalValidationError.invalidWorkspaceId
            }
            guard seenIds.insert(id).inserted else {
                throw SettingsLocalValidationError.duplicateWorkspaceId
            }
            guard !path.isEmpty, !path.contains("\0") else {
                throw SettingsLocalValidationError.emptyWorkspacePath
            }
            validLevel2Ids.insert(id)
            l2Entries.append(WorkspaceConfigEntryInfo(id: id, path: path))
        }

        var l3Entries: [ExecutionWorkspaceConfigEntryInfo] = []
        for item in level3Workspaces {
            let id = item.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
            let path = item.path.trimmingCharacters(in: .whitespacesAndNewlines)
            let level2 = item.level2Id.trimmingCharacters(in: .whitespacesAndNewlines)
            guard SettingsValidation.isValidWorkspaceId(id) else {
                throw SettingsLocalValidationError.invalidWorkspaceId
            }
            guard seenIds.insert(id).inserted else {
                throw SettingsLocalValidationError.duplicateWorkspaceId
            }
            guard !path.isEmpty, !path.contains("\0") else {
                throw SettingsLocalValidationError.emptyWorkspacePath
            }
            guard !level2.isEmpty, validLevel2Ids.contains(level2) else {
                throw SettingsLocalValidationError.invalidWorkspaceLevel2
            }
            l3Entries.append(ExecutionWorkspaceConfigEntryInfo(id: id, path: path, level2: level2))
        }

        return WorkspacesConfigInfo(
            level1: WorkspaceConfigEntryInfo(id: l1Id, path: l1Path),
            level2: l2Entries,
            level3: l3Entries
        )
    }

    public func selectDraft(_ id: UUID) {
        guard selectedDraftId != id else { return }
        selectedDraftId = id
        scheduleCommandProbe(immediate: true)
    }

    public func updateSelectedDraft(_ mutate: (inout EngineDraftItem) -> Void) {
        guard let idx = selectedDraftIndex else { return }
        let oldProgram = drafts[idx].program
        mutate(&drafts[idx])
        if drafts[idx].protocolKind == .acp && drafts[idx].permissionMode == .readOnly {
            drafts[idx].permissionMode = .interactive
        }
        errorMessage = nil
        if drafts[idx].program != oldProgram {
            scheduleCommandProbe(immediate: false)
        }
    }

    @discardableResult
    public func addCustomTool() -> UUID {
        let nextId = SettingsValidation.uniqueEngineId(base: "custom", existing: drafts)
        let draft = EngineDraftItem.custom(assignedId: nextId)
        drafts.append(draft)
        selectedDraftId = draft.id
        errorMessage = nil
        scheduleCommandProbe(immediate: true)
        return draft.id
    }

    @discardableResult
    public func addDiscoveredAgent(_ agent: DiscoveredAgentInfo) -> UUID {
        invalidateCommandProbe()
        let nextId = SettingsValidation.uniqueEngineId(base: agent.id, existing: drafts)
        let draft = EngineDraftItem.fromDiscovered(agent, assignedId: nextId)
        drafts.append(draft)
        cachedResolvedByCommand[agent.command] = CommandProbeInfo(
            executable: true,
            resolvedPath: agent.resolvedPath
        )
        selectedDraftId = draft.id
        errorMessage = nil
        commandProbeState = .found(agent.resolvedPath)
        return draft.id
    }

    public func deleteSelectedTool() {
        guard let idx = selectedDraftIndex else { return }
        drafts.remove(at: idx)
        selectedDraftId = drafts.isEmpty ? nil : drafts[min(idx, drafts.count - 1)].id
        scheduleCommandProbe(immediate: true)
        errorMessage = nil
    }

    public func addEnvEntryToSelected() {
        updateSelectedDraft { draft in
            draft.envEntries.append(EnvEntryDraft())
        }
    }

    public func removeEnvEntryFromSelected(entryId: UUID) {
        updateSelectedDraft { draft in
            draft.envEntries.removeAll { $0.id == entryId }
        }
    }

    public func rescanDiscoveredAgents() {
        scanTask?.cancel()
        isScanningDiscovered = true
        let pathEnv = self.pathEnv
        let discover = self.discoverProvider
        let probe = self.probeProvider
        let programs = drafts.map { $0.program.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        scanTask = Task { [weak self] in
            let result: ([DiscoveredAgentInfo], [String: CommandProbeInfo]) =
                await Task.detached(priority: .utility) {
                    let agents = discover(pathEnv)
                    var resolved: [String: CommandProbeInfo] = [:]
                    for program in programs {
                        resolved[program] = probe(program, pathEnv)
                    }
                    return (agents, resolved)
                }.value
            guard let self, !Task.isCancelled else { return }
            self.cachedResolvedByCommand.merge(result.1) { _, new in new }
            self.discoveredAgents = result.0
            self.isScanningDiscovered = false
        }
    }

    public func scheduleCommandProbe(immediate: Bool = false) {
        invalidateCommandProbe()
        guard let draft = selectedDraft else {
            commandProbeState = .idle
            return
        }
        let command = draft.program.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !command.isEmpty else {
            commandProbeState = .empty
            return
        }
        commandProbeState = .probing
        let generation = probeGeneration
        let draftId = draft.id
        let program = draft.program
        let pathEnv = self.pathEnv
        let probe = self.probeProvider
        probeTask = Task { [weak self] in
            if !immediate {
                try? await Task.sleep(for: .milliseconds(180))
            }
            guard !Task.isCancelled else { return }
            let info = await Task.detached(priority: .utility) {
                probe(command, pathEnv)
            }.value
            guard let self, !Task.isCancelled,
                  self.probeGeneration == generation,
                  self.selectedDraftId == draftId,
                  self.selectedDraft?.program == program else { return }
            self.probeTask = nil
            self.cachedResolvedByCommand[command] = info
            if info.executable, let resolved = info.resolvedPath {
                self.commandProbeState = .found(resolved)
            } else {
                self.commandProbeState = .notFound
            }
        }
    }

    private func invalidateCommandProbe() {
        probeTask?.cancel()
        probeTask = nil
        probeGeneration &+= 1
    }

    /// Validates all drafts and atomically persists settings and engines via `host.saveSettingsAndEngines`.
    public func save() async -> (choices: HostChoicesInfo, externalEditor: [String]?)? {
        guard let host else {
            errorMessage = unavailableMessage
            return nil
        }
        guard !isSaving, !isTornDown else { return nil }
        isSaving = true
        errorMessage = nil
        defer { isSaving = false }

        let parsedExternal: [String]?
        let trimmedEditor = externalEditorText.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmedEditor.isEmpty {
            parsedExternal = nil
        } else {
            do {
                let parsed = try parseShellArguments(raw: trimmedEditor)
                parsedExternal = parsed.isEmpty ? nil : parsed
            } catch {
                errorMessage = SettingsLocalValidationError.invalidExternalEditorQuotes.localizedMessage
                return nil
            }
        }

        var entries: [EngineConfigEntryInfo] = []
        var seenIds: Set<String> = []
        for draft in drafts {
            do {
                let entry = try draft.toEngineConfigEntry()
                guard seenIds.insert(entry.id).inserted else {
                    errorMessage = SettingsLocalValidationError.duplicateEngineId.localizedMessage
                    return nil
                }
                entries.append(entry)
            } catch let validationError as SettingsLocalValidationError {
                errorMessage = validationError.localizedMessage
                return nil
            } catch {
                errorMessage = SettingsValidation.localizeSaveError(error)
                return nil
            }
        }

        let workspacesToSave: WorkspacesConfigInfo
        do {
            workspacesToSave = try buildValidatedWorkspaces()
        } catch let validationError as SettingsLocalValidationError {
            errorMessage = validationError.localizedMessage
            return nil
        } catch {
            errorMessage = SettingsValidation.localizeSaveError(error)
            return nil
        }

        let updateInput = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: confirmBeforeDispatch,
            strictDirect: strictDirect,
            proxyToml: proxyToml,
            externalEditor: parsedExternal
        )
        let enginesToSave = entries

        let saveResult: Result<HostChoicesInfo, Error> = await Task.detached(priority: .userInitiated) {
            do {
                return .success(try host.saveAllSettings(
                    settings: updateInput,
                    workspaces: workspacesToSave,
                    engines: enginesToSave
                ))
            } catch {
                return .failure(error)
            }
        }.value

        switch saveResult {
        case let .success(choices):
            return (choices, parsedExternal)
        case let .failure(error):
            errorMessage = SettingsValidation.localizeSaveError(error)
            return nil
        }
    }

    func belongsToHost(_ current: (any AnulusHostHandleProtocol)?) -> Bool {
        host === current
    }

    public func teardown() {
        isTornDown = true
        invalidateCommandProbe()
        scanTask?.cancel()
    }
}
