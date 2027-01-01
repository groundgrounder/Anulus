import AnulusCore
import Foundation

public enum SettingsTab: String, CaseIterable, Identifiable, Sendable {
    case general
    case workspaces
    case tools
    case routing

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
        let sortedEnv = entry.protocolEnv.keys.sorted().map { key in
            EnvEntryDraft(key: key, value: entry.protocolEnv[key] ?? "")
        }
        return EngineDraftItem(
            engineId: entry.id,
            protocolKind: inferredProtocol,
            program: entry.program,
            argsText: formatShellArguments(args: entry.protocolArgs),
            permissionMode: entry.protocolPermissionMode ?? .interactive,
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

    public static func fromPreset(_ preset: ProtocolAgentPresetInfo, assignedId: String) -> EngineDraftItem {
        let base = EngineConfigEntryInfo(
            id: assignedId,
            program: preset.command,
            adapter: preset.adapter,
            homeMode: nil,
            readOnlyArgs: [],
            enforceLandlock: nil,
            modelArg: nil,
            defaultFamily: nil,
            protocol: preset.protocol,
            protocolArgs: preset.defaultArgs,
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
        let parsedProtocolReadOnly: [String]
        let parsedReadOnly: [String]
        do {
            parsedProtocolReadOnly = try SettingsValidation.parseOptionalShellArgs(protocolReadOnlyArgsText)
            parsedReadOnly = try SettingsValidation.parseOptionalShellArgs(readOnlyArgsText)
        } catch {
            throw SettingsLocalValidationError.invalidAdvancedArgumentsQuotes
        }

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
            protocolPermissionMode: permissionMode,
            codexSandbox: protocolKind == .acp ? nil : base.codexSandbox,
            codexApprovalPolicy: protocolKind == .acp ? nil : base.codexApprovalPolicy
        )
    }
}

enum RoutingSection: CaseIterable {
    case execution
    case verification

    var sortOrder: Int {
        switch self {
        case .execution: 0
        case .verification: 1
        }
    }

    var title: String {
        switch self {
        case .execution: L10n.string("settings.route.execution")
        case .verification: L10n.string("settings.route.verification")
        }
    }

    var defaultProfileID: String {
        switch self {
        case .execution: "custom"
        case .verification: "verify_custom"
        }
    }

    var selectionHint: String {
        switch self {
        case .execution: L10n.string("settings.route.execution_hint")
        case .verification: L10n.string("settings.route.verification_hint")
        }
    }

    static func section(for name: String) -> Self {
        let id = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return id == "verify" || id.hasPrefix("verify_") ? .verification : .execution
    }
}

struct RouteCandidateDraft: Identifiable {
    let id = UUID()
    var toolId: UUID?
    var model: String
    var thoughtLevel: String
    let modelFamily: String?

    init(toolId: UUID?, model: String = "", thoughtLevel: String = "", modelFamily: String? = nil) {
        self.toolId = toolId
        self.model = model
        self.thoughtLevel = thoughtLevel
        self.modelFamily = modelFamily
    }

    func validatedConfig(engine: EngineConfigEntryInfo?) throws -> ProfileCandidateConfigInfo {
        guard let engine else { throw SettingsLocalValidationError.invalidRouteTool }
        func optionalValue(_ text: String) throws -> String? {
            guard !text.contains("\0") else { throw SettingsLocalValidationError.invalidRouteCandidate }
            return text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : text
        }
        return try .init(
            engine: engine.id, model: optionalValue(model), modelFamily: modelFamily, thoughtLevel: optionalValue(thoughtLevel)
        )
    }
}

struct RouteProfileDraft: Identifiable {
    static let requiredIDs = ["general", "verify"]
    static let recommendedIDs = ["fast", "general", "code", "writing", "analysis", "verify"]
    static let maxDescriptionLength = 280

    let id = UUID()
    var name: String
    let isRequired: Bool
    var candidates: [RouteCandidateDraft]
    var customDescription: String = ""

    var section: RoutingSection { RoutingSection.section(for: name) }

    var defaultDescription: String? {
        switch name.trimmingCharacters(in: .whitespacesAndNewlines) {
        case "fast": L10n.string("settings.route.desc.fast")
        case "general": L10n.string("settings.route.desc.general")
        case "code": L10n.string("settings.route.desc.code")
        case "writing": L10n.string("settings.route.desc.writing")
        case "analysis", "deep": L10n.string("settings.route.desc.analysis")
        case "verify": L10n.string("settings.route.desc.verify")
        default: nil
        }
    }

    var displayDescription: String? {
        let trimmed = customDescription.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? defaultDescription : trimmed
    }

    var descriptionValidationError: String? {
        do {
            _ = try validatedDescription()
            return nil
        } catch let error as SettingsLocalValidationError {
            return error.localizedMessage
        } catch {
            return nil
        }
    }

    func validatedDescription() throws -> String? {
        if customDescription.contains(where: { $0 == "\n" || $0 == "\r" || $0 == "\0" }) {
            throw SettingsLocalValidationError.invalidRouteDescription
        }
        let trimmed = customDescription.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        guard trimmed.unicodeScalars.count <= Self.maxDescriptionLength else {
            throw SettingsLocalValidationError.invalidRouteDescription
        }
        return trimmed
    }
}

public enum SettingsLocalValidationError: Error, Equatable, Sendable {
    case invalidExternalEditorQuotes
    case invalidEngineId
    case duplicateEngineId
    case emptyCommand
    case invalidArgumentsQuotes
    case invalidAdvancedArgumentsQuotes
    case invalidEnvKey
    case invalidWorkspaceId
    case duplicateWorkspaceId
    case emptyWorkspacePath
    case invalidWorkspaceLevel2
    case invalidRouteID
    case duplicateRouteID
    case emptyRoute
    case invalidRouteTool
    case invalidRouteCandidate
    case invalidRouteDescription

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
        case .invalidArgumentsQuotes, .invalidAdvancedArgumentsQuotes:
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
        case .invalidRouteID:
            return L10n.string("settings.error.route_id")
        case .duplicateRouteID:
            return L10n.string("settings.error.route_duplicate")
        case .emptyRoute:
            return L10n.string("settings.error.route_empty")
        case .invalidRouteTool:
            return L10n.string("settings.error.profile_ref")
        case .invalidRouteCandidate:
            return L10n.string("settings.error.route_candidate")
        case .invalidRouteDescription:
            return L10n.string("settings.error.route_description")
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
        LaunchOptions.abbreviateHome(path, homeDir: homeDir)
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

    static func workspaceID(for directory: URL, existing: Set<String>) -> String {
        func name(_ component: String) -> String {
            let parts = component.split { character in
                !character.isASCII || (!character.isLetter && !character.isNumber && !".-_".contains(character))
            }
            let result = parts.joined(separator: "-")
            return isValidEngineId(result) ? result : "workspace"
        }

        let leaf = name(directory.lastPathComponent)
        if !existing.contains(leaf) { return leaf }
        let parent = name(directory.deletingLastPathComponent().lastPathComponent)
        return uniqueWorkspaceId(base: "\(parent)/\(leaf)", existing: existing)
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
        if lower.contains("profile_descriptions") || lower.contains("profile description") {
            return L10n.string("settings.error.route_description")
        }
        if lower.contains("profile") || lower.contains("unknown engine") {
            return L10n.string("settings.error.profile_ref")
        }
        return L10n.string("settings.error.save_failed")
    }

    /// Maps engine catalog probe errors strictly to humanized copy without echoing secrets.
    public static func localizeCatalogProbeError(_ error: Error) -> String {
        if let ffi = error as? AnulusFfiError {
            switch ffi {
            case let .Invalid(message), let .Operation(message):
                let lower = message.lowercased()
                if lower.contains("unknown engine")
                    || lower.contains("not configured")
                    || lower.contains("no longer configured") {
                    return L10n.string("settings.tool.catalog.save_first")
                }
            case .Closed:
                return L10n.string("error.transport_closed")
            case .Guardrail:
                return L10n.string("settings.tool.catalog.probe_failed")
            }
        }
        let localized = ErrorLocalizer.localizeHostError(error).message
        if localized == L10n.string("error.generic") {
            return L10n.string("settings.tool.catalog.probe_failed")
        }
        return localized
    }

    /// Maps protocol draft connection probe errors strictly to humanized copy without echoing secrets.
    public static func localizeConnectionProbeError(_ error: Error) -> String {
        if let ffi = error as? AnulusFfiError {
            switch ffi {
            case let .Invalid(message), let .Operation(message):
                let lower = message.lowercased()
                if lower.contains("auth_required") {
                    return L10n.string("error.auth_required")
                }
                if lower.contains("invalid proxy_toml") {
                    return L10n.string("settings.error.proxy_toml")
                }
                if lower.contains("cancelled") || lower.contains("canceled") {
                    return L10n.string("settings.tool.connection.cancelled")
                }
                if lower.contains("invalid protocol engine draft") {
                    return L10n.string("settings.tool.connection.invalid_draft")
                }
            case .Closed:
                return L10n.string("error.transport_closed")
            case .Guardrail:
                return L10n.string("settings.tool.connection.failed")
            }
        }
        let localized = ErrorLocalizer.localizeHostError(error).message
        if localized == L10n.string("error.generic") {
            return L10n.string("settings.tool.connection.failed")
        }
        return localized
    }
}

public enum ConnectionProbeState: Equatable, Sendable {
    case idle
    case probing
    case succeeded(ProtocolProbeInfo)
    case failed(String)
}

/// Observable controller for the native macOS Master-Detail Settings sheet.
@Observable
@MainActor
public final class SettingsStore {
    public var activeTab: SettingsTab = .general
    public var isLoading: Bool = false
    public var isSaving: Bool = false
    public var errorMessage: String?
    public var externalConfigChanged: Bool = false

    // General fields
    public var confirmBeforeDispatch: Bool = false
    public var skipAutoVerify: Bool = false
    public var strictDirect: Bool = false {
        didSet {
            if !isApplyingLoaded && oldValue != strictDirect {
                invalidateAllConnectionProbes()
            }
        }
    }
    public var externalEditorText: String = ""
    public var proxyToml: String = "" {
        didSet {
            if !isApplyingLoaded && oldValue != proxyToml {
                invalidateAllConnectionProbes()
            }
        }
    }

    // Workspaces state
    public var level1Workspace = WorkspaceDraftItem(workspaceId: "root", path: "~/root")
    public var level2Workspaces: [WorkspaceDraftItem] = []
    public var level3Workspaces: [ExecutionWorkspaceDraftItem] = []

    // Tools Master-Detail state
    public var drafts: [EngineDraftItem] = []
    public var selectedDraftId: UUID?
    public private(set) var protocolPresets: [ProtocolAgentPresetInfo] = []
    public var discoveredAgents: [DiscoveredAgentInfo] = []
    public var isScanningDiscovered: Bool = false
    public var commandProbeState: CommandProbeState = .idle
    public var connectionProbeStateByDraftId: [UUID: ConnectionProbeState] = [:]
    public var catalogByEngine: [String: EngineCatalogEntryInfo] = [:]
    public var probingEngineIds: Set<String> = []
    public var catalogErrorByEngine: [String: String] = [:]
    public var catalogExpandedByEngine: Set<String> = []
    public private(set) var persistedEngineIds: Set<String> = []
    var advancedExpanded = false

    var profiles: [RouteProfileDraft] = []
    var selectedProfileId: UUID?
    public let isRemotePeer: Bool
    public var pairedClients: [PairedClientInfo] = []
    public var pairingLabel: String = ""
    public var lastPairingBundle: PairingBundleInfo? = nil
    public var pairingError: String? = nil
    public var isPairing: Bool = false

    private var loadFailed = false
    #if DEBUG
    private var isOfflineShowcase = false
    #endif

    private let host: (any AnulusHostHandleProtocol)?
    private let pathEnv: String?
    public let homeDir: String
    private let discoverProvider: @Sendable (String?) -> [DiscoveredAgentInfo]
    private let probeProvider: @Sendable (String, String?) -> CommandProbeInfo
    private let protocolPresetsProvider: @Sendable () -> [ProtocolAgentPresetInfo]
    private typealias LoadedSettingsPayload = (
        RuntimeSettingsInfo,
        WorkspacesConfigInfo,
        [EngineConfigEntryInfo],
        [ProfileConfigEntryInfo],
        [EngineCatalogEntryInfo]
    )
    @ObservationIgnored private var loadTask: Task<Result<LoadedSettingsPayload, Error>, Never>?
    @ObservationIgnored private var loadGeneration: UInt64 = 0
    @ObservationIgnored private(set) var probeTask: Task<Void, Never>?
    @ObservationIgnored private var probeGeneration: UInt64 = 0
    @ObservationIgnored private var connectionProbeTasks: [UUID: Task<Void, Never>] = [:]
    @ObservationIgnored private var connectionProbeCancellations: [UUID: ProtocolProbeCancellation] = [:]
    @ObservationIgnored private var connectionProbeGenerations: [UUID: UInt64] = [:]
    @ObservationIgnored private var catalogProbeTasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var catalogProbeGenerations: [String: UInt64] = [:]
    @ObservationIgnored private var isApplyingLoaded = false
    private var scanTask: Task<Void, Never>?
    private var isTornDown = false
    private var cachedResolvedByCommand: [String: CommandProbeInfo] = [:]

    public init(
        host: (any AnulusHostHandleProtocol)?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory(),
        isRemotePeer: Bool = false,
        discoverProvider: @escaping @Sendable (String?) -> [DiscoveredAgentInfo] = discoverProtocolAgentsFfi,
        probeProvider: @escaping @Sendable (String, String?) -> CommandProbeInfo = probeCommandExecutable,
        protocolPresetsProvider: @escaping @Sendable () -> [ProtocolAgentPresetInfo] = protocolAgentPresets
    ) {
        self.host = host
        self.pathEnv = pathEnv
        self.homeDir = homeDir
        self.isRemotePeer = isRemotePeer
        self.discoverProvider = discoverProvider
        self.probeProvider = probeProvider
        self.protocolPresetsProvider = protocolPresetsProvider
        self.protocolPresets = protocolPresetsProvider()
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
        #if DEBUG
        host == nil && !isOfflineShowcase ? L10n.string("settings.error.no_host") : nil
        #else
        host == nil ? L10n.string("settings.error.no_host") : nil
        #endif
    }

    public var canSave: Bool {
        host != nil && !loadFailed && !isLoading && !isSaving
    }

    public func load() async {
        guard let host, !isTornDown else { return }
        loadTask?.cancel()
        loadGeneration &+= 1
        let generation = loadGeneration
        isLoading = true
        errorMessage = nil

        let task = Task.detached(priority: .userInitiated) { () -> Result<LoadedSettingsPayload, Error> in
            do {
                try Task.checkCancellation()
                let settings = try host.runtimeSettings()
                try Task.checkCancellation()
                let workspaces = try host.configuredWorkspaces()
                try Task.checkCancellation()
                let engines = try host.configuredEngines()
                try Task.checkCancellation()
                let profiles = try host.configuredProfiles()
                try Task.checkCancellation()
                let catalog = (try? host.cachedEngineCatalog()) ?? []
                return .success((settings, workspaces, engines, profiles, catalog))
            } catch {
                return .failure(error)
            }
        }
        loadTask = task
        let loaded = await task.value

        guard !isTornDown, !Task.isCancelled, generation == loadGeneration else { return }
        loadTask = nil
        isLoading = false
        switch loaded {
        case let .success((settings, workspaces, engines, profiles, catalog)):
            applyLoaded(
                settings: settings,
                workspaces: workspaces,
                engines: engines,
                profiles: profiles,
                engineCatalog: catalog
            )
            rescanDiscoveredAgents()
        case let .failure(error):
            loadFailed = true
            errorMessage = SettingsValidation.localizeSaveError(error)
        }
    }

    public func applyLoaded(
        settings: RuntimeSettingsInfo,
        workspaces: WorkspacesConfigInfo? = nil,
        engines: [EngineConfigEntryInfo],
        profiles: [ProfileConfigEntryInfo] = [],
        engineCatalog: [EngineCatalogEntryInfo] = []
    ) {
        loadFailed = false
        isApplyingLoaded = true
        defer { isApplyingLoaded = false }
        invalidateAllConnectionProbes()
        confirmBeforeDispatch = settings.confirmBeforeDispatch
        skipAutoVerify = settings.skipAutoVerify
        strictDirect = settings.strictDirect
        externalEditorText = settings.externalEditor.map { formatShellArguments(args: $0) } ?? ""
        proxyToml = settings.proxyToml
        if let workspaces {
            level1Workspace = WorkspaceDraftItem.fromExisting(workspaces.level1)
            level2Workspaces = workspaces.level2.map(WorkspaceDraftItem.fromExisting)
            level3Workspaces = workspaces.level3.map(ExecutionWorkspaceDraftItem.fromExisting)
        }
        drafts = engines.map(EngineDraftItem.fromExisting)
        persistedEngineIds = Set(engines.map(\.id))
        catalogByEngine = Dictionary(uniqueKeysWithValues: engineCatalog.map { ($0.engine, $0) })
        probingEngineIds = []
        catalogErrorByEngine = [:]
        selectedDraftId = drafts.first?.id
        let engineIDs = Dictionary(uniqueKeysWithValues: drafts.map { ($0.engineId, $0.id) })
        func makeProfile(
            _ name: String,
            candidates: [ProfileCandidateConfigInfo],
            description: String?,
            isRequired: Bool
        ) -> RouteProfileDraft {
            RouteProfileDraft(
                name: name,
                isRequired: isRequired,
                candidates: candidates.map {
                    RouteCandidateDraft(toolId: engineIDs[$0.engine], model: $0.model ?? "",
                                        thoughtLevel: $0.thoughtLevel ?? "", modelFamily: $0.modelFamily)
                },
                customDescription: description ?? ""
            )
        }
        let requiredIDs = RouteProfileDraft.requiredIDs
        let requiredSet = Set(requiredIDs)
        var loadedProfiles = requiredIDs.map { name in
            let existing = profiles.first(where: { $0.id == name })
            return makeProfile(
                name,
                candidates: existing?.candidates ?? [],
                description: existing?.description,
                isRequired: true
            )
        }
        loadedProfiles.append(contentsOf: profiles.filter { !requiredSet.contains($0.id) }.map {
            makeProfile($0.id, candidates: $0.candidates, description: $0.description, isRequired: false)
        })
        let recommendedRank = Dictionary(
            uniqueKeysWithValues: RouteProfileDraft.recommendedIDs.enumerated().map { ($1, $0) }
        )
        let fallbackRank = RouteProfileDraft.recommendedIDs.count
        loadedProfiles.sort { lhs, rhs in
            let lhsKey = (lhs.section.sortOrder, lhs.isRequired ? 0 : 1, recommendedRank[lhs.name] ?? fallbackRank, lhs.name)
            let rhsKey = (rhs.section.sortOrder, rhs.isRequired ? 0 : 1, recommendedRank[rhs.name] ?? fallbackRank, rhs.name)
            return lhsKey < rhsKey
        }
        self.profiles = loadedProfiles
        selectedProfileId = self.profiles.first?.id
        errorMessage = nil
        scheduleCommandProbe(immediate: true)
    }

    #if DEBUG
    /// Populates deterministic offline showcase data for Retina visual inspection snapshots.
    public func seedOfflineShowcase(
        tab: SettingsTab = .tools,
        settings: RuntimeSettingsInfo,
        workspaces: WorkspacesConfigInfo? = nil,
        engines: [EngineConfigEntryInfo],
        profiles: [ProfileConfigEntryInfo] = [],
        discovered: [DiscoveredAgentInfo],
        probeState: CommandProbeState,
        engineCatalog: [EngineCatalogEntryInfo] = [],
        expandedCatalogEngines: Set<String> = [],
        connectionProbeStateByEngineId: [String: ConnectionProbeState] = [:]
    ) {
        isOfflineShowcase = true
        activeTab = tab
        isLoading = false
        isSaving = false
        errorMessage = nil
        applyLoaded(
            settings: settings,
            workspaces: workspaces,
            engines: engines,
            profiles: profiles,
            engineCatalog: engineCatalog
        )
        for draft in drafts {
            if let state = connectionProbeStateByEngineId[draft.engineId] {
                connectionProbeStateByDraftId[draft.id] = state
            }
        }
        catalogExpandedByEngine = expandedCatalogEngines
        discoveredAgents = discovered
        isScanningDiscovered = false
        invalidateCommandProbe()
        commandProbeState = probeState
    }
    #endif

    // MARK: - On-Demand Protocol Connection Test

    public func connectionProbeState(for draftId: UUID) -> ConnectionProbeState {
        connectionProbeStateByDraftId[draftId] ?? .idle
    }

    /// Explicitly runs an initialize handshake against the current (possibly unsaved) draft.
    /// Never triggered automatically by opening Settings, switching tools, editing fields, or scanning.
    @discardableResult
    public func testToolConnection(for draftId: UUID) -> Task<Void, Never>? {
        guard !isTornDown, let draft = drafts.first(where: { $0.id == draftId }) else {
            return nil
        }
        invalidateConnectionProbe(for: draftId)

        guard let host else {
            connectionProbeStateByDraftId[draftId] = .failed(L10n.string("settings.error.no_host"))
            return nil
        }

        let engineEntry: EngineConfigEntryInfo
        do {
            engineEntry = try draft.toEngineConfigEntry()
        } catch {
            connectionProbeStateByDraftId[draftId] = .failed(SettingsValidation.localizeSaveError(error))
            return nil
        }

        let cancellation = ProtocolProbeCancellation()
        let proxyTomlSnapshot = proxyToml
        let strictDirectSnapshot = strictDirect
        let generation = (connectionProbeGenerations[draftId] ?? 0) &+ 1
        connectionProbeGenerations[draftId] = generation
        connectionProbeCancellations[draftId] = cancellation
        connectionProbeStateByDraftId[draftId] = .probing

        let task = Task { [weak self] in
            let result: Result<ProtocolProbeInfo, Error> = await Task.detached(priority: .userInitiated) {
                Result {
                    try host.probeProtocolEngine(
                        engine: engineEntry,
                        proxyToml: proxyTomlSnapshot,
                        strictDirect: strictDirectSnapshot,
                        timeoutMs: nil,
                        cancellation: cancellation
                    )
                }
            }.value
            guard let self,
                  !self.isTornDown,
                  !Task.isCancelled,
                  self.connectionProbeGenerations[draftId] == generation else {
                return
            }
            self.connectionProbeTasks.removeValue(forKey: draftId)
            self.connectionProbeCancellations.removeValue(forKey: draftId)
            switch result {
            case let .success(info):
                self.connectionProbeStateByDraftId[draftId] = .succeeded(info)
            case let .failure(error):
                self.connectionProbeStateByDraftId[draftId] = .failed(
                    SettingsValidation.localizeConnectionProbeError(error)
                )
            }
        }
        connectionProbeTasks[draftId] = task
        return task
    }

    public func cancelToolConnectionTest(for draftId: UUID) {
        invalidateConnectionProbe(for: draftId)
    }

    private func invalidateConnectionProbe(for draftId: UUID, removeState: Bool = false) {
        connectionProbeGenerations[draftId] = (connectionProbeGenerations[draftId] ?? 0) &+ 1
        if let cancellation = connectionProbeCancellations.removeValue(forKey: draftId) {
            cancellation.cancel()
        }
        if let task = connectionProbeTasks.removeValue(forKey: draftId) {
            task.cancel()
        }
        if removeState {
            connectionProbeStateByDraftId.removeValue(forKey: draftId)
        } else {
            connectionProbeStateByDraftId[draftId] = .idle
        }
    }

    private func invalidateAllConnectionProbes() {
        let activeIds = Set(connectionProbeTasks.keys)
            .union(connectionProbeCancellations.keys)
            .union(connectionProbeStateByDraftId.keys)
        for id in activeIds {
            invalidateConnectionProbe(for: id, removeState: true)
        }
    }

    // MARK: - Engine Model Catalog Cache & On-Demand Probe

    public func catalogEntry(forEngineId rawEngineId: String) -> EngineCatalogEntryInfo? {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return nil }
        return catalogByEngine[engineId]
    }

    public func isProbingCatalog(forEngineId rawEngineId: String) -> Bool {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return false }
        return probingEngineIds.contains(engineId)
    }

    public func catalogError(forEngineId rawEngineId: String) -> String? {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return nil }
        return catalogErrorByEngine[engineId]
    }

    public func dismissCatalogError(forEngineId rawEngineId: String) {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return }
        catalogErrorByEngine.removeValue(forKey: engineId)
    }

    public func isCatalogExpanded(forEngineId rawEngineId: String) -> Bool {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return false }
        return catalogExpandedByEngine.contains(engineId)
    }

    public func toggleCatalogExpanded(forEngineId rawEngineId: String) {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty else { return }
        if catalogExpandedByEngine.contains(engineId) {
            catalogExpandedByEngine.remove(engineId)
        } else {
            catalogExpandedByEngine.insert(engineId)
        }
    }

    /// Explicitly probes a persisted engine for available models and thought levels.
    /// Never runs automatically on Settings open; unsaved or renamed drafts report an inline hint without RPC.
    @discardableResult
    public func probeCatalog(forEngineId rawEngineId: String) -> Task<Void, Never>? {
        let engineId = rawEngineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !engineId.isEmpty, !isTornDown else { return nil }
        if probingEngineIds.contains(engineId) {
            return catalogProbeTasks[engineId]
        }
        guard let host else {
            catalogErrorByEngine[engineId] = L10n.string("settings.error.no_host")
            return nil
        }
        guard persistedEngineIds.contains(engineId) else {
            catalogErrorByEngine[engineId] = L10n.string("settings.tool.catalog.save_first")
            return nil
        }

        catalogErrorByEngine.removeValue(forKey: engineId)
        probingEngineIds.insert(engineId)
        let generation = (catalogProbeGenerations[engineId] ?? 0) &+ 1
        catalogProbeGenerations[engineId] = generation

        let task = Task { [weak self] in
            let result: Result<EngineCatalogEntryInfo, Error> = await Task.detached(priority: .userInitiated) {
                Result { try host.probeEngineCatalog(engine: engineId) }
            }.value
            guard let self, !self.isTornDown, !Task.isCancelled,
                  self.catalogProbeGenerations[engineId] == generation else { return }
            self.probingEngineIds.remove(engineId)
            self.catalogProbeTasks.removeValue(forKey: engineId)
            switch result {
            case let .success(entry):
                self.catalogByEngine[entry.engine] = entry
                if entry.engine != engineId {
                    self.catalogByEngine[engineId] = entry
                }
                self.catalogErrorByEngine.removeValue(forKey: engineId)
                self.catalogExpandedByEngine.insert(engineId)
            case let .failure(error):
                self.catalogErrorByEngine[engineId] = SettingsValidation.localizeCatalogProbeError(error)
            }
        }
        catalogProbeTasks[engineId] = task
        return task
    }

    public func engineId(forToolId toolId: UUID?) -> String? {
        guard let toolId,
              let draft = drafts.first(where: { $0.id == toolId }) else {
            return nil
        }
        let trimmed = draft.engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }

    public func cachedModels(forToolId toolId: UUID?) -> [ModelOptionInfo] {
        guard let engineId = engineId(forToolId: toolId),
              let entry = catalogByEngine[engineId] else {
            return []
        }
        return entry.models
    }

    public func cachedThoughtLevels(forToolId toolId: UUID?, modelId: String?) -> [ThoughtLevelOptionInfo] {
        guard let engineId = engineId(forToolId: toolId),
              let entry = catalogByEngine[engineId] else {
            return []
        }
        let trimmedModel = modelId?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !trimmedModel.isEmpty,
           let matchedModel = entry.models.first(where: { $0.id == trimmedModel }),
           !matchedModel.thoughtLevels.isEmpty {
            return matchedModel.thoughtLevels
        }
        return entry.thoughtLevels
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

    private func allExistingWorkspaceIds(excluding rowId: UUID? = nil) -> Set<String> {
        let rows = [level1Workspace] + level2Workspaces
        let ids = rows.filter { $0.id != rowId }.map(\.workspaceId)
            + level3Workspaces.filter { $0.id != rowId }.map(\.workspaceId)
        return Set(ids.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty })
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

    private func directorySelection(_ rawPath: String, rowId: UUID) -> (path: String, id: String) {
        let path = SettingsValidation.abbreviateHomePath(rawPath, homeDir: homeDir)
        let directory = URL(fileURLWithPath: rawPath, isDirectory: true)
        let id = SettingsValidation.workspaceID(for: directory, existing: allExistingWorkspaceIds(excluding: rowId))
        return (path, id)
    }

    public func setLevel1WorkspacePath(_ rawPath: String) {
        let selection = directorySelection(rawPath, rowId: level1Workspace.id)
        level1Workspace.path = selection.path
        level1Workspace.workspaceId = selection.id
        errorMessage = nil
    }

    public func setLevel2WorkspacePath(_ rawPath: String, id: UUID) {
        guard let row = level2Workspaces.first(where: { $0.id == id }) else { return }
        let previousID = row.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines)
        let selection = directorySelection(rawPath, rowId: id)
        let otherParents = level2Workspaces.filter { $0.id != id }
        let previousIDIsUnique = !otherParents.contains {
            $0.workspaceId.trimmingCharacters(in: .whitespacesAndNewlines) == previousID
        }
        if !previousID.isEmpty, previousIDIsUnique, previousID != selection.id {
            for index in level3Workspaces.indices
            where level3Workspaces[index].level2Id.trimmingCharacters(in: .whitespacesAndNewlines) == previousID {
                level3Workspaces[index].level2Id = selection.id
            }
        }
        updateLevel2Workspace(id: id) {
            $0.path = selection.path
            $0.workspaceId = selection.id
        }
    }

    public func setLevel3WorkspacePath(_ rawPath: String, id: UUID) {
        let selection = directorySelection(rawPath, rowId: id)
        updateLevel3Workspace(id: id) {
            $0.path = selection.path
            $0.workspaceId = selection.id
        }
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
        if let previousId = selectedDraftId {
            invalidateConnectionProbe(for: previousId)
        }
        selectedDraftId = id
        scheduleCommandProbe(immediate: true)
    }

    public func updateSelectedDraft(_ mutate: (inout EngineDraftItem) -> Void) {
        guard let idx = selectedDraftIndex else { return }
        let previous = drafts[idx]
        mutate(&drafts[idx])
        let updated = drafts[idx]
        errorMessage = nil
        let connectionChanged = previous.engineId != updated.engineId
            || previous.protocolKind != updated.protocolKind
            || previous.program != updated.program
            || previous.argsText != updated.argsText
            || previous.envEntries != updated.envEntries
            || previous.envUnsetText != updated.envUnsetText
        if connectionChanged {
            invalidateConnectionProbe(for: updated.id)
        }
        if updated.program != previous.program {
            scheduleCommandProbe(immediate: false)
        }
    }

    @discardableResult
    public func addPresetTool(_ preset: ProtocolAgentPresetInfo) -> UUID {
        if let previousId = selectedDraftId {
            invalidateConnectionProbe(for: previousId)
        }
        let nextId = SettingsValidation.uniqueEngineId(base: preset.id, existing: drafts)
        let draft = EngineDraftItem.fromPreset(preset, assignedId: nextId)
        drafts.append(draft)
        selectedDraftId = draft.id
        errorMessage = nil
        scheduleCommandProbe(immediate: true)
        return draft.id
    }

    @discardableResult
    public func addCustomTool() -> UUID {
        if let previousId = selectedDraftId {
            invalidateConnectionProbe(for: previousId)
        }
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
        if let previousId = selectedDraftId {
            invalidateConnectionProbe(for: previousId)
        }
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
        let removed = drafts.remove(at: idx)
        invalidateConnectionProbe(for: removed.id, removeState: true)
        for row in profiles.indices {
            profiles[row].candidates.removeAll { $0.toolId == removed.id }
        }
        selectedDraftId = drafts.isEmpty ? nil : drafts[min(idx, drafts.count - 1)].id
        scheduleCommandProbe(immediate: true)
        errorMessage = nil
    }

    var selectedProfileIndex: Int? {
        profiles.firstIndex { $0.id == selectedProfileId }
    }

    func profilesReferencingTool(_ id: UUID) -> [String] {
        profiles.filter { $0.candidates.contains { $0.toolId == id } }.map(\.name)
    }

    func addProfile(in section: RoutingSection) {
        let used = Set(profiles.map { $0.name.trimmingCharacters(in: .whitespacesAndNewlines) })
        let name = SettingsValidation.uniqueWorkspaceId(base: section.defaultProfileID, existing: used)
        let candidates = drafts.first.map { [RouteCandidateDraft(toolId: $0.id)] } ?? []
        let profile = RouteProfileDraft(name: name, isRequired: false, candidates: candidates)
        profiles.append(profile)
        selectedProfileId = profile.id
        errorMessage = nil
    }

    func deleteProfile(_ id: UUID) {
        guard let index = profiles.firstIndex(where: { $0.id == id }), !profiles[index].isRequired else { return }
        let section = profiles.remove(at: index).section
        if selectedProfileId == id { selectedProfileId = profiles.first(where: { $0.section == section })?.id }
        errorMessage = nil
    }

    func addCandidate(to profileId: UUID) {
        guard let index = profiles.firstIndex(where: { $0.id == profileId }), let tool = drafts.first else { return }
        profiles[index].candidates.append(RouteCandidateDraft(toolId: tool.id))
        errorMessage = nil
    }

    func moveCandidate(_ id: UUID, in profileId: UUID, by offset: Int) {
        guard let index = profiles.firstIndex(where: { $0.id == profileId }),
              let source = profiles[index].candidates.firstIndex(where: { $0.id == id }) else { return }
        let target = source + offset
        guard profiles[index].candidates.indices.contains(target) else { return }
        profiles[index].candidates.swapAt(source, target)
        errorMessage = nil
    }

    func deleteCandidate(_ id: UUID, from profileId: UUID) {
        guard let index = profiles.firstIndex(where: { $0.id == profileId }) else { return }
        profiles[index].candidates.removeAll { $0.id == id }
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

    /// Validates and atomically saves all settings drafts.
    public func save() async -> (choices: HostChoicesInfo, externalEditor: [String]?)? {
        guard let host else {
            errorMessage = unavailableMessage
            return nil
        }
        guard canSave, !isTornDown else { return nil }
        isSaving = true
        errorMessage = nil
        defer { isSaving = false }

        let parsedExternal: [String]?
        do {
            let parsed = try SettingsValidation.parseOptionalShellArgs(externalEditorText)
            guard parsed.first?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty != true else {
                throw SettingsLocalValidationError.invalidExternalEditorQuotes
            }
            parsedExternal = parsed.isEmpty ? nil : parsed
        } catch {
            activeTab = .general
            errorMessage = SettingsLocalValidationError.invalidExternalEditorQuotes.localizedMessage
            return nil
        }

        let workspacesToSave: WorkspacesConfigInfo
        do {
            workspacesToSave = try buildValidatedWorkspaces()
        } catch {
            activeTab = .workspaces
            errorMessage = SettingsValidation.localizeSaveError(error)
            return nil
        }

        var entries: [EngineConfigEntryInfo] = []
        var enginesByDraftID: [UUID: EngineConfigEntryInfo] = [:]
        var seenIds: Set<String> = []
        for draft in drafts {
            do {
                let entry = try draft.toEngineConfigEntry()
                guard seenIds.insert(entry.id).inserted else {
                    throw SettingsLocalValidationError.duplicateEngineId
                }
                entries.append(entry)
                enginesByDraftID[draft.id] = entry
            } catch {
                let localError = error as? SettingsLocalValidationError
                locateTool(draft.id, advanced: localError == .invalidEnvKey || localError == .invalidAdvancedArgumentsQuotes)
                errorMessage = SettingsValidation.localizeSaveError(error)
                return nil
            }
        }

        var routeEntries: [ProfileConfigEntryInfo] = []
        var seenRouteIds: Set<String> = []
        for profile in profiles {
            do {
                let id = profile.name.trimmingCharacters(in: .whitespacesAndNewlines)
                guard SettingsValidation.isValidEngineId(id) else { throw SettingsLocalValidationError.invalidRouteID }
                guard seenRouteIds.insert(id).inserted else { throw SettingsLocalValidationError.duplicateRouteID }
                let validatedDescription = try profile.validatedDescription()
                // An absent required route leaves the host's existing alias and fallback rules in effect.
                if profile.isRequired && profile.candidates.isEmpty {
                    guard validatedDescription == nil else { throw SettingsLocalValidationError.emptyRoute }
                    continue
                }
                guard !profile.candidates.isEmpty else { throw SettingsLocalValidationError.emptyRoute }
                let candidates = try profile.candidates.map { candidate in
                    try candidate.validatedConfig(engine: candidate.toolId.flatMap { enginesByDraftID[$0] })
                }
                routeEntries.append(.init(id: id, candidates: candidates, description: validatedDescription))
            } catch {
                activeTab = .routing
                selectedProfileId = profile.id
                errorMessage = SettingsValidation.localizeSaveError(error)
                return nil
            }
        }

        let updateInput = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: confirmBeforeDispatch,
            skipAutoVerify: skipAutoVerify,
            strictDirect: strictDirect,
            proxyToml: proxyToml,
            externalEditor: parsedExternal
        )
        let enginesToSave = entries
        let profilesToSave = routeEntries
        let saveResult: Result<HostChoicesInfo, Error> = await Task.detached(priority: .userInitiated) {
            Result {
                try host.saveFullSettings(
                    settings: updateInput,
                    workspaces: workspacesToSave,
                    engines: enginesToSave,
                    profiles: profilesToSave
                )
            }
        }.value

        switch saveResult {
        case let .success(choices):
            guard !isTornDown else { return (choices, parsedExternal) }
            persistedEngineIds = Set(enginesToSave.map(\.id))
            for engineId in persistedEngineIds {
                catalogErrorByEngine.removeValue(forKey: engineId)
            }
            return (choices, parsedExternal)
        case let .failure(error):
            guard !isTornDown else { return nil }
            locateHostValidationError(error)
            errorMessage = SettingsValidation.localizeSaveError(error)
            return nil
        }
    }

    private func locateTool(_ id: UUID, advanced: Bool) {
        activeTab = .tools
        selectDraft(id)
        advancedExpanded = advanced
    }

    private func locateHostValidationError(_ error: Error) {
        guard let ffi = error as? AnulusFfiError else { return }
        let message: String
        switch ffi {
        case let .Invalid(detail), let .Operation(detail): message = detail
        default: return
        }
        let lower = message.lowercased()
        if lower.contains("workspace") || lower.contains("directory lock") {
            activeTab = .workspaces
        } else if lower.contains("proxy") || lower.contains("external_editor") {
            activeTab = .general
        } else if lower.contains("profile") {
            activeTab = .routing
            if let profile = profiles.first(where: {
                let id = $0.name.trimmingCharacters(in: .whitespacesAndNewlines)
                return message.contains("profile \(id) ") || message.hasSuffix("chain: \(id)")
            }) {
                selectedProfileId = profile.id
            }
        } else if lower.contains("engine") || lower.contains("environment") {
            activeTab = .tools
            let draft = drafts.first { message.contains("engine \($0.engineId.trimmingCharacters(in: .whitespacesAndNewlines)):") }
            if let id = draft?.id ?? selectedDraftId {
                locateTool(id, advanced: lower.contains("protocol_env") || lower.contains("environment")
                           || lower.contains("codex_sandbox") || lower.contains("codex_approval_policy"))
            }
        }
    }

    func belongsToHost(_ current: (any AnulusHostHandleProtocol)?) -> Bool {
        host === current
    }

    public func loadPairedClients() async {
        guard !isRemotePeer, !isTornDown else {
            pairedClients = []
            return
        }
        guard let host else { return }
        let fetched = await Task.detached(priority: .utility) {
            Result { try host.listPairedClients() }
        }.value
        guard !isTornDown else { return }
        if case let .success(clients) = fetched {
            pairedClients = clients
        }
    }

    public func pairClient() async {
        guard !isRemotePeer, let host, !isTornDown, !isPairing else { return }
        let trimmed = pairingLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            pairingError = L10n.string("settings.pairing.label_required")
            return
        }
        isPairing = true
        pairingError = nil
        defer { isPairing = false }
        let result = await Task.detached(priority: .userInitiated) {
            Result { try host.pairRemoteClient(label: trimmed) }
        }.value
        guard !isTornDown else { return }
        switch result {
        case let .success(bundle):
            lastPairingBundle = bundle
            pairingLabel = ""
            await loadPairedClients()
        case .failure:
            pairingError = L10n.string("settings.pairing.error")
        }
    }

    public func revokeClient(_ clientId: String) async {
        guard !isRemotePeer, let host, !isTornDown else { return }
        pairingError = nil
        let result = await Task.detached(priority: .userInitiated) {
            Result { try host.revokePairedClient(clientId: clientId) }
        }.value
        guard !isTornDown else { return }
        switch result {
        case .success(true):
            if lastPairingBundle?.clientId == clientId {
                lastPairingBundle = nil
            }
            await loadPairedClients()
        case .success(false):
            break
        case .failure:
            pairingError = L10n.string("settings.pairing.error")
        }
    }

    public func teardown() {
        isTornDown = true
        lastPairingBundle = nil
        loadGeneration &+= 1
        loadTask?.cancel()
        loadTask = nil
        isLoading = false
        invalidateCommandProbe()
        invalidateAllConnectionProbes()
        scanTask?.cancel()
        for task in catalogProbeTasks.values {
            task.cancel()
        }
        catalogProbeTasks.removeAll()
        probingEngineIds.removeAll()
    }
}
