import AnulusCore
import Foundation

public struct GovernanceMeta: Equatable, Sendable {
    public let title: String
    public let summaryTag: String
    public let isAttention: Bool
}

public enum TraceStepModel: Identifiable, Equatable, Sendable {
    case thought(ThoughtStep)
    case tool(ToolStep)

    public var id: String {
        switch self {
        case let .thought(step): return "thought-\(step.id.uuidString)"
        case let .tool(step): return "tool-\(step.itemId)"
        }
    }

    var title: String {
        switch self {
        case .thought: L10n.string("chat.thought.label")
        case let .tool(step): step.title
        }
    }

    public struct ThoughtStep: Equatable, Sendable {
        public let id: UUID
        public let itemId: UInt64
        public var text: String
        public var expanded: Bool

        public init(id: UUID = UUID(), itemId: UInt64, text: String, expanded: Bool = false) {
            self.id = id
            self.itemId = itemId
            self.text = text
            self.expanded = expanded
        }
    }

    public struct ToolStep: Equatable, Sendable {
        public let itemId: UInt64
        public var title: String
        public var kind: String?
        public var status: String?
        public var output: String
        public var expanded: Bool

        public init(
            itemId: UInt64,
            title: String,
            kind: String? = nil,
            status: String? = nil,
            output: String = "",
            expanded: Bool = false
        ) {
            self.itemId = itemId
            self.title = title
            self.kind = kind
            self.status = status
            self.output = output
            self.expanded = expanded
        }
    }
}

public struct ApprovalRowModel: Identifiable, Equatable, Sendable {
    public var id: UInt64 { approvalId }
    public let approvalId: UInt64
    public let title: String
    public let offersAllowOnce: Bool
    public let offersAllowAlways: Bool
    public var decisionSent: Bool
    public var disposition: ApprovalDispositionInfo?

    public init(
        approvalId: UInt64,
        title: String,
        offersAllowOnce: Bool = true,
        offersAllowAlways: Bool,
        decisionSent: Bool = false,
        disposition: ApprovalDispositionInfo? = nil
    ) {
        self.approvalId = approvalId
        self.title = title
        self.offersAllowOnce = offersAllowOnce
        self.offersAllowAlways = offersAllowAlways
        self.decisionSent = decisionSent
        self.disposition = disposition
    }

    public var isResolved: Bool {
        disposition != nil
    }

    public var showsAllowOnceButton: Bool {
        !isResolved && offersAllowOnce
    }

    public var showsAllowAlwaysButton: Bool {
        !isResolved && offersAllowAlways
    }

    public var resolvedStatusText: String? {
        guard let disposition else { return nil }
        switch disposition {
        case .allowed: return L10n.string("approval.allowed")
        case .denied: return L10n.string("approval.denied")
        case .cancelled: return L10n.string("approval.cancelled")
        case .expired: return L10n.string("approval.expired")
        }
    }
}

public struct TraceGroupModel: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var steps: [TraceStepModel]
    public var expanded: Bool
    public var userToggled: Bool
    public var isActive: Bool

    public init(
        id: UUID = UUID(), steps: [TraceStepModel] = [], expanded: Bool = true,
        userToggled: Bool = false, isActive: Bool = true
    ) {
        self.id = id
        self.steps = steps
        self.expanded = expanded
        self.userToggled = userToggled
        self.isActive = isActive
    }

    var showsGroupHeader: Bool { steps.count > 1 }

    var summaryText: String {
        if isActive, let latest = steps.last {
            return L10n.format("chat.trace.running_step", latest.title)
        }
        return L10n.format("chat.trace.completed_steps", Int64(steps.count))
    }
}

public struct SubagentCardModel: Identifiable, Equatable, Sendable {
    public let id: UUID
    public var tool: TraceStepModel.ToolStep
    public var subagent: SubagentInfo

    public init(id: UUID = UUID(), tool: TraceStepModel.ToolStep, subagent: SubagentInfo) {
        self.id = id
        self.tool = tool
        self.subagent = subagent
    }

    var title: String {
        Self.nonblank(subagent.role) ?? Self.nonblank(subagent.agentType) ?? tool.title
    }

    var status: String? {
        Self.nonblank(subagent.agentStatus) ?? Self.nonblank(tool.status)
    }

    private static func nonblank(_ value: String?) -> String? {
        guard let value = value?.trimmingCharacters(in: .whitespacesAndNewlines), !value.isEmpty else {
            return nil
        }
        return value
    }
}

public struct TextSegmentModel: Identifiable, Equatable, Sendable {
    public let id: UUID
    public let itemId: UInt64
    public var text: String

    public init(id: UUID = UUID(), itemId: UInt64, text: String) {
        self.id = id
        self.itemId = itemId
        self.text = text
    }
}

public enum TurnBlock: Identifiable, Equatable, Sendable {
    case traceGroup(TraceGroupModel)
    case subagent(SubagentCardModel)
    case approval(ApprovalRowModel)
    case userInput(UserInputRowModel)
    case text(TextSegmentModel)

    public var id: String {
        switch self {
        case let .traceGroup(group): "trace-\(group.id)"
        case let .subagent(card): "agent-\(card.id)"
        case let .approval(row): "approval-\(row.id)"
        case let .userInput(row): "user-input-\(row.id)"
        case let .text(segment): "text-\(segment.id)"
        }
    }

    var approval: ApprovalRowModel? {
        if case let .approval(row) = self { return row }
        return nil
    }

    var userInput: UserInputRowModel? {
        if case let .userInput(row) = self { return row }
        return nil
    }

    var traceGroup: TraceGroupModel? {
        if case let .traceGroup(group) = self { return group }
        return nil
    }
}

public struct AssistantTurnModel: Identifiable, Equatable, Sendable {
    public let id: UUID
    public let turnId: UInt64?
    public var blocks: [TurnBlock]
    public var isStreaming: Bool
    public var status: TurnStatusInfo
    public var resolvedModel: String?
    public var usage: TurnUsageInfo?

    public init(
        id: UUID = UUID(),
        turnId: UInt64?,
        blocks: [TurnBlock] = [],
        isStreaming: Bool = true,
        status: TurnStatusInfo = .completed,
        resolvedModel: String? = nil,
        usage: TurnUsageInfo? = nil
    ) {
        self.id = id
        self.turnId = turnId
        self.blocks = blocks
        self.isStreaming = isStreaming
        self.status = status
        self.resolvedModel = resolvedModel
        self.usage = usage
    }

    public var text: String {
        blocks.compactMap {
            if case let .text(segment) = $0 { return segment.text }
            return nil
        }.joined(separator: "\n\n")
    }

    public var steps: [TraceStepModel] {
        blocks.compactMap(\.traceGroup).flatMap(\.steps)
    }

    public var approvals: [ApprovalRowModel] { blocks.compactMap(\.approval) }
    public var userInputs: [UserInputRowModel] { blocks.compactMap(\.userInput) }

    public var hasVisibleContent: Bool {
        blocks.contains { block in
            if case let .text(segment) = block {
                return !segment.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            }
            return true
        }
    }

    public var shouldPersistInTranscript: Bool {
        hasVisibleContent || (!isStreaming && (status == .failed || status == .cancelled))
    }

    mutating func sealTraceGroup() {
        guard case var .traceGroup(group) = blocks.last, group.isActive else { return }
        group.isActive = false
        if !group.userToggled { group.expanded = false }
        blocks[blocks.count - 1] = .traceGroup(group)
    }

    mutating func appendBlock(_ block: TurnBlock) {
        sealTraceGroup()
        blocks.append(block)
    }

    mutating func appendTraceStep(_ step: TraceStepModel) {
        if case var .traceGroup(group) = blocks.last, group.isActive {
            group.steps.append(step)
            blocks[blocks.count - 1] = .traceGroup(group)
        } else {
            blocks.append(.traceGroup(.init(steps: [step])))
        }
    }

    mutating func appendText(itemId: UInt64, text: String) {
        sealTraceGroup()
        if let index = blocks.lastIndex(where: {
            if case let .text(segment) = $0 { return segment.itemId == itemId }
            return false
        }), case var .text(segment) = blocks[index] {
            segment.text.append(text)
            blocks[index] = .text(segment)
        } else {
            appendBlock(.text(.init(itemId: itemId, text: text)))
        }
    }

    mutating func appendThought(itemId: UInt64, text: String) {
        if case var .traceGroup(group) = blocks.last, group.isActive,
           case var .thought(step) = group.steps.last, step.itemId == itemId {
            step.text.append(text)
            group.steps[group.steps.count - 1] = .thought(step)
            blocks[blocks.count - 1] = .traceGroup(group)
        } else {
            appendTraceStep(.thought(.init(itemId: itemId, text: text)))
        }
    }

    mutating func updateTool(_ update: ToolUpdateInfo, output: String) {
        func merge(into tool: inout TraceStepModel.ToolStep) {
            if let title = update.title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
                tool.title = title
            }
            if let kind = update.kind { tool.kind = kind }
            if let status = update.status { tool.status = status }
            if !output.isEmpty { tool.output = output }
        }

        for index in blocks.indices {
            switch blocks[index] {
            case var .subagent(card) where card.tool.itemId == update.itemId:
                merge(into: &card.tool)
                if let meta = update.subagent {
                    card.subagent = SubagentInfo(
                        action: meta.action.isEmpty ? card.subagent.action : meta.action,
                        role: meta.role ?? card.subagent.role,
                        agentType: meta.agentType ?? card.subagent.agentType,
                        agentId: meta.agentId ?? card.subagent.agentId,
                        prompt: meta.prompt ?? card.subagent.prompt,
                        agentStatus: meta.agentStatus ?? update.status ?? card.subagent.agentStatus
                    )
                } else if let status = update.status {
                    card.subagent.agentStatus = status
                }
                blocks[index] = .subagent(card)
                return
            case var .traceGroup(group):
                guard let stepIndex = group.steps.firstIndex(where: { step in
                    if case let .tool(tool) = step { return tool.itemId == update.itemId }
                    return false
                }), case var .tool(tool) = group.steps[stepIndex] else { continue }
                merge(into: &tool)
                if let meta = update.subagent {
                    let card = TurnBlock.subagent(.init(tool: tool, subagent: meta))
                    let before = Array(group.steps.prefix(stepIndex))
                    let after = Array(group.steps.dropFirst(stepIndex + 1))
                    var replacement: [TurnBlock] = []
                    if !before.isEmpty {
                        replacement.append(.traceGroup(.init(
                            id: group.id, steps: before, expanded: group.userToggled && group.expanded,
                            userToggled: group.userToggled, isActive: false
                        )))
                    }
                    replacement.append(card)
                    if !after.isEmpty {
                        group = .init(
                            id: before.isEmpty ? group.id : UUID(), steps: after, expanded: group.expanded,
                            userToggled: group.userToggled, isActive: group.isActive
                        )
                        replacement.append(.traceGroup(group))
                    }
                    blocks.replaceSubrange(index...index, with: replacement)
                } else {
                    group.steps[stepIndex] = .tool(tool)
                    blocks[index] = .traceGroup(group)
                }
                return
            default:
                continue
            }
        }
        let tool = TraceStepModel.ToolStep(
            itemId: update.itemId,
            title: Self.toolTitle(update.title, kind: update.kind),
            kind: update.kind, status: update.status, output: output
        )
        if let meta = update.subagent {
            appendBlock(.subagent(.init(tool: tool, subagent: meta)))
        } else {
            appendTraceStep(.tool(tool))
        }
    }

    static func toolTitle(_ title: String?, kind: String?) -> String {
        for candidate in [title, kind] {
            if let value = candidate?.trimmingCharacters(in: .whitespacesAndNewlines), !value.isEmpty {
                return value
            }
        }
        return L10n.string("chat.tool.default")
    }

    func isStreamingText(_ segment: TextSegmentModel) -> Bool {
        guard isStreaming, case let .text(last) = blocks.last else { return false }
        return segment.id == last.id
    }

    func approvalIndex(_ id: UInt64) -> Int? {
        blocks.firstIndex { $0.approval?.approvalId == id }
    }

    mutating func mutateApproval(at index: Int, _ update: (inout ApprovalRowModel) -> Void) {
        guard case var .approval(row) = blocks[index] else { return }
        update(&row)
        blocks[index] = .approval(row)
    }

    func userInputIndex(_ id: UInt64) -> Int? {
        blocks.firstIndex { $0.userInput?.requestId == id }
    }

    mutating func mutateUserInput(at index: Int, _ update: (inout UserInputRowModel) -> Void) {
        guard case var .userInput(row) = blocks[index] else { return }
        update(&row)
        blocks[index] = .userInput(row)
    }

    public func footerMeta(engineName: String, isReadOnlyVerify: Bool) -> String {
        var parts: [String] = []
        if !engineName.isEmpty {
            parts.append(engineName)
        }
        if let resolvedModel, !resolvedModel.isEmpty {
            parts.append(resolvedModel)
        }
        if let usage {
            if let input = usage.input, let output = usage.output {
                parts.append(L10n.format("chat.usage.in_out", Int64(clamping: input), Int64(clamping: output)))
            } else if let total = usage.total {
                parts.append(L10n.format("chat.usage.total", Int64(clamping: total)))
            }
        }
        if isReadOnlyVerify {
            parts.append(L10n.string("chat.meta.readonly_verify"))
        }
        if !isStreaming {
            switch status {
            case .cancelled:
                parts.append(L10n.string("chat.turn.cancelled"))
            case .failed:
                parts.append(L10n.string("chat.turn.failed"))
            case .completed:
                break
            }
        }
        return parts.joined(separator: " · ")
    }
}

public struct PlanChecklistModel: Equatable, Sendable {
    public let turnId: UInt64
    public let explanation: String?
    public let entries: [PlanEntryInfo]

    var completedCount: Int { entries.count { $0.status == .completed } }
    var currentStep: PlanEntryInfo? { entries.first { $0.status == .inProgress } }
}

struct RestoredTranscriptPayload: Sendable {
    let entries: [TranscriptEntryInfo]
    let metadata: [TranscriptBlockMetadata?]
    let truncated: Bool
}

// Each ordered segment is a standard v1 assistant entry. Optional fields let the
// macOS reader reassemble a turn while older readers can still display every segment.
struct TranscriptBlockMetadata: Codable, Sendable {
    var turn: UUID
    var traceGroup: UUID?
    var textItem: UInt64?
    var subagent: SavedSubagent?
    var unfinished: Bool?

    struct SavedSubagent: Codable, Sendable {
        let action: String
        let role: String?
        let agentType: String?
        let agentId: String?
        let prompt: String?
        let agentStatus: String?

        init(_ info: SubagentInfo) {
            action = info.action
            role = info.role
            agentType = info.agentType
            agentId = info.agentId
            prompt = info.prompt
            agentStatus = info.agentStatus
        }

        var info: SubagentInfo {
            .init(action: action, role: role, agentType: agentType, agentId: agentId,
                  prompt: prompt, agentStatus: agentStatus)
        }
    }

    static func read(from raw: String, count: Int) -> [Self?] {
        let fallback = Array<Self?>(repeating: nil, count: count)
        guard let root = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: Any],
              let entries = root["entries"] as? [Any] else { return fallback }
        let decoder = JSONDecoder()
        let metadata: [Self?] = entries.compactMap { rawEntry -> (Self?)? in
            guard let entry = rawEntry as? [String: Any] else { return nil }
            switch entry["kind"] as? String {
            case "user":
                return entry["text"] is String ? .some(nil) : nil
            case "governance":
                return entry["origin"] is String && entry["text"] is String ? .some(nil) : nil
            case "assistant":
                guard let value = entry["macosBlock"],
                      let data = try? JSONSerialization.data(withJSONObject: value, options: .fragmentsAllowed)
                else { return .some(nil) }
                return .some(try? decoder.decode(Self.self, from: data))
            default:
                return nil
            }
        }
        return metadata.count == count ? metadata : fallback
    }

    static func encode(_ segments: [TranscriptSegment]) -> String {
        let raw = encodeTranscriptJson(entries: segments.map(\.entry))
        guard segments.contains(where: { $0.metadata != nil }),
              var root = try? JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: Any],
              var entries = root["entries"] as? [[String: Any]], entries.count == segments.count else { return raw }
        let encoder = JSONEncoder()
        for index in entries.indices {
            if let metadata = segments[index].metadata,
               let data = try? encoder.encode(metadata),
               let object = try? JSONSerialization.jsonObject(with: data) {
                entries[index]["macosBlock"] = object
            }
        }
        root["entries"] = entries
        guard let data = try? JSONSerialization.data(withJSONObject: root, options: .sortedKeys) else { return raw }
        return String(decoding: data, as: UTF8.self)
    }
}

struct TranscriptSegment: Sendable {
    var entry: TranscriptEntryInfo
    var metadata: TranscriptBlockMetadata?
}

public enum ChatTimelineItem: Identifiable, Equatable, Sendable {
    case user(id: UUID, text: String)
    case governance(id: UUID, origin: TurnOriginInfo, text: String, expanded: Bool)
    case assistant(AssistantTurnModel)

    public var id: UUID {
        switch self {
        case let .user(id, _): return id
        case let .governance(id, _, _, _): return id
        case let .assistant(model): return model.id
        }
    }
}

public enum GovernanceClassifier {
    public static func classify(origin: TurnOriginInfo, text: String) -> GovernanceMeta {
        let meta = extractMetaTag(text)
        if text.hasPrefix("[ANULUS BATCH OUTCOME]") {
            return GovernanceMeta(
                title: L10n.string("chat.gov.batch_receipt"),
                summaryTag: meta,
                isAttention: text.contains("failed=") && !text.contains("failed=0")
            )
        }
        if text.hasPrefix("[ANULUS OUTCOME]") {
            let attention = text.contains("status=gap_blocked")
                || text.contains("status=failed")
                || text.contains("status=rework")
            return GovernanceMeta(
                title: L10n.string("chat.gov.receipt"),
                summaryTag: meta,
                isAttention: attention
            )
        }
        switch origin {
        case .dispatch:
            return GovernanceMeta(
                title: L10n.string("chat.gov.dispatch"),
                summaryTag: meta,
                isAttention: false
            )
        case .receipt:
            return GovernanceMeta(
                title: L10n.string("chat.gov.receipt"),
                summaryTag: meta,
                isAttention: false
            )
        case .reply:
            return GovernanceMeta(
                title: L10n.string("chat.gov.reply"),
                summaryTag: meta,
                isAttention: false
            )
        case .user:
            return GovernanceMeta(
                title: L10n.string("chat.gov.dispatch"),
                summaryTag: meta,
                isAttention: false
            )
        }
    }

    private static func extractMetaTag(_ text: String) -> String {
        let firstLine = text.split(separator: "\n", maxSplits: 1).first.map(String.init) ?? ""
        let headerPart = firstLine.split(separator: "|", maxSplits: 1).first.map(String.init) ?? firstLine
        let tokens = headerPart.split(separator: " ")
        var pairs: [String] = []
        for token in tokens {
            if token.hasPrefix("task=")
                || token.hasPrefix("brief=")
                || token.hasPrefix("status=")
                || token.hasPrefix("role=") {
                if let value = token.split(separator: "=", maxSplits: 1).last {
                    pairs.append(String(value))
                }
            }
        }
        return pairs.prefix(3).joined(separator: " · ")
    }
}

/// Scroll target identifier emitted when a new interactive user-input card arrives,
/// guiding `SessionTimelineStreamView` to anchor the top of the card into view.
public struct PendingUserInputScrollTarget: Equatable, Hashable, Sendable {
    public let requestId: UInt64
    public let token: UInt64

    public nonisolated init(requestId: UInt64, token: UInt64) {
        self.requestId = requestId
        self.token = token
    }

    public nonisolated var scrollAnchorId: String {
        Self.scrollAnchorId(for: requestId)
    }

    public nonisolated static func scrollAnchorId(for requestId: UInt64) -> String {
        "anulus-user-input-top-\(requestId)"
    }
}

struct PreparedSessionEvent: Sendable {
    let event: HostSessionEventInfo
    let preformattedToolOutput: String?
}

/// Manages the live protocol event stream, composer controls, approvals, queued turns,
/// and cross-restart v1 transcript persistence for one Anulus session.
@Observable
@MainActor
public final class SessionStore {
    public let sessionId: String
    public var overview: SessionOverviewInfo
    public var timeline: [ChatTimelineItem] = []
    public var composerText: String = ""
    public var controls: SessionControlsInfo
    public var fallbackModel: String?
    public var permissionMode: PermissionModeInfo
    public var permissionLocked: Bool
    public var canSwitchPermissionLive: Bool
    public var sessionState: SessionStateInfo
    public var waitingReply: Bool
    public var capabilities: CapabilitiesInfo?
    public var engineSessionId: String?
    public var queuedUserTurns: [QueuedUserTurnInfo] = []
    public var pendingInboxCount: UInt64 = 0
    public var errorBanner: LocalizedSessionError?
    public var exited: Bool = false
    public var exitInfo: SessionExitInfo?
    public var abnormalExit: Bool = false
    public var hadRetryableError: Bool = false
    public var transcriptTruncated: Bool = false
    public var sessionUsage: TurnUsageInfo?
    public private(set) var planChecklist: PlanChecklistModel?
    public var planChecklistExpanded = false
    public var userInputDrafts: [UInt64: UserInputFormDraft] = [:]

    public var forceScrollToBottomCounter: Int = 0
    public var softScrollToBottomCounter: Int = 0
    public private(set) var pendingUserInputScrollTarget: PendingUserInputScrollTarget?
    public var focusInputCounter: Int = 0

    public var modelPopoverPresented: Bool = false

    public let controlPreferences: EngineControlPreferences
    public let isHistoryPreview: Bool
    private let isResumedSession: Bool
    private weak var host: (any AnulusHostHandleProtocol)?
    private var stream: SessionEventStream?
    private(set) var pollTask: Task<Void, Never>?
    private var pollGeneration: UInt64 = 0
    @ObservationIgnored private var isApplyingEventBatch = false
    @ObservationIgnored private var batchNeedsSoftScroll = false
    @ObservationIgnored private var userInputScrollToken: UInt64 = 0
    private var turnIndexById: [UInt64: UUID] = [:]
    private var appliedSubmittedTurnIds: Set<UInt64> = []
    private var completedTurnIds: Set<UInt64> = []
    private var latestTurnId: UInt64?
    private var completedExitedAttach = false
    internal private(set) var overviewSyncCount: Int = 0
    private var pendingUsageByTurn: [UInt64: TurnUsageInfo] = [:]
    private var hiddenAutoApprovals: [UInt64: (turnId: UInt64, row: ApprovalRowModel, afterBlock: String?)] = [:]
    private var resolvedUserInputIds: Set<UInt64> = []
    private var restoredHistory: Bool = false
    private var unfinishedRestoredTurns: Set<UUID> = []
    private var replayChecked: Bool = false
    private var titleUpdatedFromUser: Bool = false
    private var userSelectedControlsInSession: Bool = false
    private var appliedEnginePreferenceRestore: Bool = false
    private var pendingDeferredControlRestore: Bool = false
    private var restoringControlsInFlight: Bool = false
    private var turnFinishedDuringControlRestore: Bool = false
    private var deferredReadyRetryUsed = false
    private var controlRestoreTask: Task<Void, Never>?
    private var controlSelectionTask: Task<Void, Never>?
    private var permissionTask: Task<Void, Never>?
    private var pendingSubmitTask: Task<Void, Never>?
    private var inFlightTasks: [UUID: Task<Void, Never>] = [:]
    private var teardownTask: Task<Void, Never>?
    private var permissionSequence: UInt64 = 0
    private var confirmedPermissionMode: PermissionModeInfo
    private var isTornDown = false
    private(set) var transcriptDirty = false
    private var transcriptRevision: UInt64 = 0
    private var savedTranscriptRevision: UInt64?
    private var enqueuedTranscriptRevision: UInt64?
    private var transcriptWrite: Task<Void, Never>?
    private var transcriptDebounceTask: Task<Void, Never>?
    private static let busyTranscriptCoalesceDelay: Duration = .milliseconds(220)
    private var nextSyntheticItemId: UInt64 = 900_000

    public var onActivityStateChanged: (() -> Void)?
    public var onRetry: ((String, String?, Bool) -> Void)?
    public var onResume: ((String, String) -> Void)?

    public init(
        overview: SessionOverviewInfo,
        host: (any AnulusHostHandleProtocol)?,
        controlPreferences: EngineControlPreferences = EngineControlPreferences(),
        isResumedSession: Bool = false,
        isHistoryPreview: Bool = false
    ) {
        self.sessionId = overview.sessionId
        self.overview = overview
        self.host = host
        self.controlPreferences = controlPreferences
        self.isResumedSession = isResumedSession
        self.isHistoryPreview = isHistoryPreview
        self.controls = overview.protocol.controls
        self.fallbackModel = overview.model ?? overview.requestedModel
        self.permissionMode = overview.protocol.permissionMode
        self.confirmedPermissionMode = overview.protocol.permissionMode
        self.permissionLocked = isHistoryPreview ? true : overview.protocol.permissionLocked
        self.canSwitchPermissionLive = isHistoryPreview ? false : overview.protocol.canSwitchPermissionLive
        self.sessionState = isHistoryPreview ? .exited : overview.protocol.state
        self.waitingReply = isHistoryPreview ? false : overview.waitingReply
        self.capabilities = overview.protocol.capabilities
        self.engineSessionId = overview.protocol.engineSessionId
        self.queuedUserTurns = isHistoryPreview ? [] : overview.protocol.queuedUserTurns
        self.pendingInboxCount = isHistoryPreview ? 0 : overview.protocol.pendingInboxCount
        self.exitInfo = overview.protocol.exit
        self.exited = isHistoryPreview || overview.protocol.exit != nil || overview.protocol.state == .exited
        self.titleUpdatedFromUser = (overview.label?.isEmpty == false)
    }

    public var isReady: Bool {
        guard !exited else { return false }
        switch sessionState {
        case .starting, .handshaking, .opening, .closing, .exited:
            return false
        case .ready, .running, .awaitingApproval, .cancelling:
            return true
        }
    }

    public var isBusy: Bool {
        guard !exited else { return false }
        switch sessionState {
        case .running, .awaitingApproval, .cancelling:
            return true
        default:
            return false
        }
    }

    public var canCancelWithEscape: Bool {
        guard !exited else { return false }
        return sessionState == .running || sessionState == .awaitingApproval
    }

    public var canSubmitPrompt: Bool {
        !exited && !composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    public var canResumeExternal: Bool {
        guard let engineSessionId, !engineSessionId.isEmpty else { return false }
        return capabilities?.loadSession == true || capabilities?.resumeSession == true
    }

    public var isDispatchedJobSession: Bool {
        overview.jobId != nil
    }

    public var showsRetryOnExit: Bool {
        exited && !isHistoryPreview && !isDispatchedJobSession && (abnormalExit || hadRetryableError)
    }

    public var showsRetryInErrorBanner: Bool {
        guard let errorBanner else { return false }
        return errorBanner.retryable && !isHistoryPreview && !isDispatchedJobSession
    }

    public var showsResumeOnExit: Bool {
        exited && !isHistoryPreview && !showsRetryOnExit && canResumeExternal
    }

    public var isReadOnly: Bool {
        overview.role == .verify || overview.protocol.accessMode == .readOnly
    }

    public var anyPopoverPresented: Bool {
        modelPopoverPresented
    }

    public var exitedStatusSummary: String {
        if let signal = exitInfo?.signal {
            return L10n.format("chat.exited.signal", Int32(signal))
        }
        if let code = exitInfo?.exitCode {
            return L10n.format("chat.exited.code", Int32(code))
        }
        return L10n.string("chat.session.exited")
    }

    @discardableResult
    private func trackTask(_ operation: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let id = UUID()
        let task = Task { @MainActor [weak self] in
            defer { self?.inFlightTasks.removeValue(forKey: id) }
            await operation()
        }
        inFlightTasks[id] = task
        return task
    }

    nonisolated static func prepareEventBatch(_ events: [HostSessionEventInfo]) -> [PreparedSessionEvent] {
        events.map { event in
            if case let .toolUpdated(update) = event {
                let formatted = Self.formatToolOutput(
                    content: update.content,
                    structuredContent: update.structuredContent
                )
                return PreparedSessionEvent(event: event, preformattedToolOutput: formatted)
            }
            return PreparedSessionEvent(event: event, preformattedToolOutput: nil)
        }
    }

    private func requestSoftScroll() {
        if isApplyingEventBatch {
            batchNeedsSoftScroll = true
        } else {
            softScrollToBottomCounter += 1
        }
    }

    /// Loads saved local transcript, subscribes to live event stream, and starts background event loop.
    public func attachIfNeeded() {
        guard pollTask == nil, !completedExitedAttach, let host else { return }
        isTornDown = false
        teardownTask = nil
        pollGeneration += 1
        let generation = pollGeneration
        let sid = sessionId
        if isHistoryPreview {
            pollTask = Task { [weak self] in
                let restored: RestoredTranscriptPayload? = await Task.detached(priority: .userInitiated) {
                    guard let raw = try? host.loadSessionTranscript(sessionId: sid), !raw.isEmpty else {
                        return nil
                    }
                    return Self.parseRestoredTranscript(raw)
                }.value
                defer {
                    if let self, self.pollGeneration == generation {
                        self.completedExitedAttach = true
                        self.pollTask = nil
                    }
                }
                guard !Task.isCancelled, let self, !self.isTornDown else { return }
                if let restored, !self.restoredHistory {
                    _ = self.applyRestoredTranscript(restored)
                }
            }
            return
        }
        pollTask = Task { [weak self] in
            let bootstrap: (RestoredTranscriptPayload?, SessionEventStream, [PreparedSessionEvent], [UserInputRequestInfo])? =
                await Task.detached(priority: .userInitiated) {
                    let saved = try? host.loadSessionTranscript(sessionId: sid)
                    guard let stream = try? host.subscribeSessionEvents(sessionId: sid) else {
                        return nil
                    }
                    let initialEvents = Self.prepareEventBatch(stream.initialEvents())
                    let pendingInputs = (try? host.pendingUserInputs(sessionId: sid)) ?? []
                    let restored = saved.flatMap { raw -> RestoredTranscriptPayload? in
                        guard !raw.isEmpty else { return nil }
                        return Self.parseRestoredTranscript(raw)
                    }
                    return (restored, stream, initialEvents, pendingInputs)
                }.value

            defer {
                bootstrap?.1.closeStream()
                if let self, self.pollGeneration == generation {
                    if bootstrap != nil && self.exited {
                        self.completedExitedAttach = true
                    }
                    self.pollTask = nil
                    self.stream = nil
                }
            }
            guard !Task.isCancelled, let self, !self.isTornDown,
                  let (restored, stream, initialEvents, pendingInputs) = bootstrap else { return }
            self.stream = stream
            if let restored, !self.restoredHistory {
                _ = self.applyRestoredTranscript(restored)
            }
            self.applyPreparedInitialEvents(initialEvents, pendingUserInputs: pendingInputs)
            if self.isReady {
                await self.checkReplayedEntriesIfNeeded()
                guard !Task.isCancelled, !self.isTornDown else { return }
                self.maybeRestorePreferredControls()
            }

            while !Task.isCancelled && !self.isTornDown {
                let batch = await stream.nextEvents()
                guard !Task.isCancelled, !self.isTornDown else { break }
                if !batch.events.isEmpty {
                    let preparedEvents = await Task.detached(priority: .userInitiated) {
                        Self.prepareEventBatch(batch.events)
                    }.value
                    guard !Task.isCancelled, !self.isTornDown else { break }
                    self.applyPreparedEventBatch(preparedEvents)
                }
                if batch.disconnected { break }
            }
        }
    }

    @discardableResult
    public func teardown() -> Task<Void, Never>? {
        if let existing = teardownTask {
            return existing
        }
        isTornDown = true
        modelPopoverPresented = false
        pollGeneration += 1

        let activePoll = pollTask
        pollTask = nil
        activePoll?.cancel()
        let activeStream = stream
        stream = nil
        activeStream?.cancelWait()

        let activeSubmit = pendingSubmitTask
        pendingSubmitTask = nil
        activeSubmit?.cancel()

        let controlTasks = [controlRestoreTask, controlSelectionTask, permissionTask].compactMap { $0 }
        for task in controlTasks { task.cancel() }
        controlRestoreTask = nil
        controlSelectionTask = nil
        permissionTask = nil

        let trackedTasks = Array(inFlightTasks.values)
        inFlightTasks.removeAll()
        for task in trackedTasks { task.cancel() }

        permissionMode = confirmedPermissionMode
        restoringControlsInFlight = false
        turnFinishedDuringControlRestore = false
        pendingUserInputScrollTarget = nil
        userInputDrafts.removeAll()

        let write = enqueueTranscriptWrite(immediate: true)

        let tasksToDrain: [Task<Void, Never>] =
            [activePoll, activeSubmit].compactMap { $0 } + controlTasks + trackedTasks

        guard !tasksToDrain.isEmpty || activeStream != nil else {
            teardownTask = write
            return write
        }
        let drainTask = Task {
            for task in tasksToDrain {
                await task.value
            }
            activeStream?.closeStream()
            await write?.value
        }
        teardownTask = drainTask
        return drainTask
    }

    public func syncOverview(_ next: SessionOverviewInfo) {
        guard !isHistoryPreview else { return }
        overviewSyncCount += 1
        if self.overview != next {
            self.overview = next
        }
        if self.waitingReply != next.waitingReply {
            self.waitingReply = next.waitingReply
        }
        if let cap = next.protocol.capabilities, capabilities == nil {
            self.capabilities = cap
        }
        if let ext = next.protocol.engineSessionId, engineSessionId == nil {
            self.engineSessionId = ext
        }
        let nextFallback = next.model ?? next.requestedModel
        if let nextFallback, !nextFallback.isEmpty, self.fallbackModel != nextFallback {
            self.fallbackModel = nextFallback
        }
        if controls != next.protocol.controls {
            self.controls = next.protocol.controls
        }
        if permissionTask == nil {
            confirmedPermissionMode = next.protocol.permissionMode
            if permissionMode != confirmedPermissionMode {
                permissionMode = confirmedPermissionMode
                if permissionMode != .autoApprove { revealHiddenAutoApprovals() }
            }
        }
        let nextLocked = next.protocol.permissionLocked
        if self.permissionLocked != nextLocked {
            self.permissionLocked = nextLocked
        }
        if self.canSwitchPermissionLive != next.protocol.canSwitchPermissionLive {
            self.canSwitchPermissionLive = next.protocol.canSwitchPermissionLive
        }
        if self.pendingInboxCount != next.protocol.pendingInboxCount {
            self.pendingInboxCount = next.protocol.pendingInboxCount
        }
        if self.queuedUserTurns != next.protocol.queuedUserTurns {
            self.queuedUserTurns = next.protocol.queuedUserTurns
        }

        if !exited {
            let incomingState = next.protocol.state
            if !(sessionState == .cancelling && (incomingState == .running || incomingState == .awaitingApproval)),
               sessionState != incomingState {
                sessionState = incomingState
            }
        }
        if let exit = next.protocol.exit, !exited {
            markExited(code: exit.exitCode, signal: exit.signal, requested: false)
        }
        maybeRestorePreferredControls()
    }

    nonisolated static func parseRestoredTranscript(_ raw: String) -> RestoredTranscriptPayload {
        let parsed = parseTranscriptJson(raw: raw)
        let metadata = parsed.isEmpty
            ? []
            : TranscriptBlockMetadata.read(from: raw, count: parsed.count)
        return RestoredTranscriptPayload(
            entries: parsed,
            metadata: metadata,
            truncated: transcriptIsTruncated(raw: raw)
        )
    }

    @discardableResult
    func applyRestoredTranscript(_ payload: RestoredTranscriptPayload) -> Bool {
        if payload.truncated {
            transcriptTruncated = true
        }
        guard !payload.entries.isEmpty else { return false }
        appendRestoredEntries(payload.entries, metadata: payload.metadata)
        restoredHistory = true
        forceScrollToBottomCounter += 1
        return true
    }

    @discardableResult
    public func restoreFromTranscriptJSON(_ raw: String) -> Bool {
        applyRestoredTranscript(Self.parseRestoredTranscript(raw))
    }

    @discardableResult
    public func applyReplayedEntries(_ entries: [ReplayedEntryInfo]) -> Bool {
        guard !restoredHistory, !entries.isEmpty else { return false }
        var projected: [ChatTimelineItem] = []
        var turn = AssistantTurnModel(turnId: nil)
        var itemIds: [String: UInt64] = [:]
        for entry in entries {
            if entry.kind == .userMessage {
                if turn.hasVisibleContent {
                    turn.sealTraceGroup()
                    turn.isStreaming = false
                    projected.append(.assistant(turn))
                    turn = AssistantTurnModel(turnId: nil)
                    itemIds.removeAll()
                }
                if let text = entry.text, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    projected.append(.user(id: UUID(), text: text))
                }
                continue
            }
            let itemId = itemIds[entry.id] ?? makeSyntheticItemId()
            itemIds[entry.id] = itemId
            switch entry.kind {
            case .agentMessage:
                if let text = entry.text, !text.isEmpty { turn.appendText(itemId: itemId, text: text) }
            case .agentThought:
                if let text = entry.text, !text.isEmpty { turn.appendThought(itemId: itemId, text: text) }
            case .tool:
                turn.updateTool(ToolUpdateInfo(
                    turnId: 0, itemId: itemId, kind: entry.toolKind, title: entry.title,
                    status: entry.status, structuredContent: [], content: entry.content, subagent: entry.subagent
                ), output: Self.formatToolOutput(content: entry.content, structuredContent: []))
            case .userMessage:
                break
            }
        }
        if turn.hasVisibleContent {
            turn.sealTraceGroup()
            turn.isStreaming = false
            projected.append(.assistant(turn))
        }
        guard !projected.isEmpty else { return false }
        timeline.insert(contentsOf: projected, at: 0)
        restoredHistory = true
        markTranscriptDirty()
        enqueueTranscriptWrite()
        forceScrollToBottomCounter += 1
        return true
    }

    private func checkReplayedEntriesIfNeeded() async {
        guard !isHistoryPreview, !restoredHistory, !replayChecked, !isTornDown, let host else { return }
        replayChecked = true
        let sid = sessionId
        let replayed: [ReplayedEntryInfo] = await Task.detached(priority: .utility) {
            (try? host.sessionReplayedEntries(sessionId: sid)) ?? []
        }.value
        if !Task.isCancelled, !isTornDown, !replayed.isEmpty {
            _ = applyReplayedEntries(replayed)
        }
    }

    private func makeSyntheticItemId() -> UInt64 {
        nextSyntheticItemId += 1
        return nextSyntheticItemId
    }

    private func appendRestoredEntries(_ entries: [TranscriptEntryInfo], metadata: [TranscriptBlockMetadata?]) {
        var previousTurn: UUID?
        for (index, entry) in entries.enumerated() {
            let meta = metadata[index]
            defer { previousTurn = meta?.turn }
            switch entry {
            case let .user(text):
                timeline.append(.user(id: UUID(), text: text))
            case let .governance(origin, text):
                timeline.append(.governance(id: UUID(), origin: origin, text: text, expanded: false))
            case let .assistant(info):
                if let meta, meta.unfinished == true { unfinishedRestoredTurns.insert(meta.turn) }
                var turn = AssistantTurnModel(
                    id: meta?.turn ?? UUID(), turnId: nil, isStreaming: false,
                    status: info.status, resolvedModel: info.model, usage: info.usage
                )
                let extendsTurn = meta != nil && previousTurn == meta?.turn
                if extendsTurn, case let .assistant(previous) = timeline.last {
                    turn = previous
                    turn.status = info.status
                    turn.resolvedModel = info.model ?? turn.resolvedModel
                    turn.usage = info.usage ?? turn.usage
                }
                var steps: [TraceStepModel] = []
                for thought in info.thoughts {
                    steps.append(.thought(.init(itemId: makeSyntheticItemId(), text: thought)))
                }
                for tool in info.tools {
                    let model = TraceStepModel.ToolStep(
                        itemId: makeSyntheticItemId(),
                        title: AssistantTurnModel.toolTitle(tool.title, kind: tool.kind),
                        kind: tool.kind, status: tool.status, output: tool.output ?? ""
                    )
                    if let subagent = meta?.subagent?.info {
                        turn.blocks.append(.subagent(.init(tool: model, subagent: subagent)))
                    } else {
                        steps.append(.tool(model))
                    }
                }
                if !steps.isEmpty {
                    if let groupId = meta?.traceGroup,
                       case var .traceGroup(group) = turn.blocks.last, group.id == groupId {
                        group.steps.append(contentsOf: steps)
                        turn.blocks[turn.blocks.count - 1] = .traceGroup(group)
                    } else {
                        turn.blocks.append(.traceGroup(.init(
                            id: meta?.traceGroup ?? UUID(), steps: steps, expanded: false, isActive: false
                        )))
                    }
                }
                for appr in info.approvals {
                    turn.blocks.append(.approval(ApprovalRowModel(
                        approvalId: makeSyntheticItemId(),
                        title: appr.title,
                        offersAllowAlways: false,
                        decisionSent: true,
                        disposition: appr.disposition
                    )))
                }
                if !info.text.isEmpty {
                    turn.blocks.append(.text(.init(itemId: meta?.textItem ?? makeSyntheticItemId(), text: info.text)))
                }
                if extendsTurn {
                    timeline[timeline.count - 1] = .assistant(turn)
                } else {
                    timeline.append(.assistant(turn))
                }
            }
        }
    }

    // Match only the overlap between the restored tail and the subscription's initial history.
    func applyInitialEvents(
        _ events: [HostSessionEventInfo],
        pendingUserInputs: [UserInputRequestInfo] = []
    ) {
        applyPreparedInitialEvents(
            events.map { PreparedSessionEvent(event: $0, preformattedToolOutput: nil) },
            pendingUserInputs: pendingUserInputs
        )
    }

    private func applyPreparedInitialEvents(
        _ preparedEvents: [PreparedSessionEvent],
        pendingUserInputs: [UserInputRequestInfo] = []
    ) {
        struct Submission: Equatable {
            let origin: TurnOriginInfo
            let text: String
        }
        let stored: [(submission: Submission, reply: AssistantTurnModel?)] = timeline.indices.compactMap { index in
            let submission: Submission
            switch timeline[index] {
            case let .user(_, text): submission = .init(origin: .user, text: text)
            case let .governance(_, origin, text, _): submission = .init(origin: origin, text: text)
            case .assistant: return nil
            }
            let next = index + 1
            let reply: AssistantTurnModel?
            if next < timeline.count, case let .assistant(model) = timeline[next] {
                reply = model
            } else {
                reply = nil
            }
            return (submission, reply)
        }
        let backlog: [(id: UInt64, submission: Submission)] = preparedEvents.compactMap { item in
            guard case let .turnSubmitted(id, text, origin) = item.event else { return nil }
            return (id, .init(origin: origin, text: text))
        }
        var duplicateApprovals: Set<UInt64> = []
        var duplicateUserInputs: Set<UInt64> = []
        if restoredHistory && !isResumedSession {
            var overlap = min(stored.count, backlog.count)
            while overlap > 0,
                  !stored.suffix(overlap).map(\.submission).elementsEqual(backlog.prefix(overlap).map(\.submission)) {
                overlap -= 1
            }
            for (saved, replayed) in zip(stored.suffix(overlap), backlog) {
                appliedSubmittedTurnIds.insert(replayed.id)
                guard let reply = saved.reply else { continue }
                if unfinishedRestoredTurns.contains(reply.id),
                   let index = timeline.firstIndex(where: { $0.id == reply.id }) {
                    timeline[index] = .assistant(.init(id: reply.id, turnId: replayed.id))
                    turnIndexById[replayed.id] = reply.id
                } else {
                    completedTurnIds.insert(replayed.id)
                }
            }
        }
        unfinishedRestoredTurns.removeAll()
        var filteredEvents: [PreparedSessionEvent] = []
        filteredEvents.reserveCapacity(preparedEvents.count + pendingUserInputs.count)
        for item in preparedEvents {
            let event = item.event
            if case let .approvalRequested(request) = event, completedTurnIds.contains(request.turnId) {
                duplicateApprovals.insert(request.id)
                continue
            }
            if case let .approvalResolved(id, _) = event, duplicateApprovals.contains(id) { continue }
            if case let .userInputRequested(request) = event, completedTurnIds.contains(request.turnId) {
                duplicateUserInputs.insert(request.id)
                continue
            }
            if case let .userInputResolved(id, _) = event, duplicateUserInputs.contains(id) { continue }
            filteredEvents.append(item)
        }
        if !exited {
            for request in pendingUserInputs {
                guard !duplicateUserInputs.contains(request.id),
                      !resolvedUserInputIds.contains(request.id),
                      !completedTurnIds.contains(request.turnId) else {
                    continue
                }
                filteredEvents.append(PreparedSessionEvent(
                    event: .userInputRequested(request: request),
                    preformattedToolOutput: nil
                ))
            }
        }
        applyPreparedEventBatch(filteredEvents)
    }

    public func applyEventBatch(_ events: [HostSessionEventInfo]) {
        applyPreparedEventBatch(events.map { PreparedSessionEvent(event: $0, preformattedToolOutput: nil) })
    }

    func applyPreparedEventBatch(_ preparedEvents: [PreparedSessionEvent]) {
        guard !preparedEvents.isEmpty else { return }
        let wasBatching = isApplyingEventBatch
        isApplyingEventBatch = true
        if !wasBatching {
            batchNeedsSoftScroll = false
        }
        defer {
            if !wasBatching {
                let shouldScroll = batchNeedsSoftScroll
                batchNeedsSoftScroll = false
                isApplyingEventBatch = false
                if shouldScroll {
                    softScrollToBottomCounter += 1
                }
            }
        }
        for item in preparedEvents {
            applyEvent(item.event, preformattedToolOutput: item.preformattedToolOutput)
        }
    }

    public func applyEvent(_ event: HostSessionEventInfo) {
        applyEvent(event, preformattedToolOutput: nil)
    }

    private func applyEvent(_ event: HostSessionEventInfo, preformattedToolOutput: String?) {
        switch event {
        case let .queueUpdated(items):
            queuedUserTurns = items
            onActivityStateChanged?()

        case let .turnSubmitted(turnId, text, origin):
            guard appliedSubmittedTurnIds.insert(turnId).inserted else { return }
            beginPlanTurn(turnId)
            if origin == .user {
                timeline.append(.user(id: UUID(), text: text))
            } else {
                timeline.append(.governance(id: UUID(), origin: origin, text: text, expanded: false))
            }
            _ = ensureAssistantTurn(turnId: turnId)
            sessionState = .running
            onActivityStateChanged?()
            markTranscriptDirty()
            enqueueTranscriptWrite()
            forceScrollToBottomCounter += 1

        case let .ready(identity, caps):
            engineSessionId = identity.engineSessionId
            capabilities = caps
            if let confirmed = identity.sessionConfirmedModel, !confirmed.isEmpty {
                fallbackModel = confirmed
            }
            if sessionState == .starting || sessionState == .handshaking || sessionState == .opening {
                sessionState = .ready
                onActivityStateChanged?()
            }
            trackTask { [weak self] in
                guard let self, !Task.isCancelled, !self.isTornDown else { return }
                await self.refreshControlsFromHost()
                guard !Task.isCancelled, !self.isTornDown else { return }
                await self.checkReplayedEntriesIfNeeded()
            }

        case let .controlsUpdated(nextControls):
            controls = nextControls
            maybeRestorePreferredControls()

        case let .turnStarted(turnId):
            guard !completedTurnIds.contains(turnId) else { return }
            beginPlanTurn(turnId)
            _ = ensureAssistantTurn(turnId: turnId)
            sessionState = .running
            onActivityStateChanged?()
            requestSoftScroll()

        case let .textDelta(turnId, itemId, text):
            guard !completedTurnIds.contains(turnId), !text.isEmpty else { return }
            mutateAssistantTurn(turnId: turnId) { model in
                model.appendText(itemId: itemId, text: text)
            }
            markTranscriptDirty()
            requestSoftScroll()

        case let .thoughtDelta(turnId, itemId, text):
            guard !completedTurnIds.contains(turnId), !text.isEmpty else { return }
            mutateAssistantTurn(turnId: turnId) { model in
                model.appendThought(itemId: itemId, text: text)
            }
            markTranscriptDirty()
            requestSoftScroll()

        case let .planUpdated(turnId, explanation, entries):
            guard !exited, latestTurnId.map({ turnId >= $0 }) ?? true else { return }
            beginPlanTurn(turnId)
            if entries.isEmpty {
                planChecklist = nil
                planChecklistExpanded = false
            } else {
                planChecklist = .init(turnId: turnId, explanation: explanation, entries: entries)
            }

        case let .toolUpdated(update):
            guard !completedTurnIds.contains(update.turnId) else { return }
            let formattedOutput = preformattedToolOutput ?? Self.formatToolOutput(
                content: update.content,
                structuredContent: update.structuredContent
            )
            mutateAssistantTurn(turnId: update.turnId) { model in
                model.updateTool(update, output: formattedOutput)
            }
            markTranscriptDirty()
            requestSoftScroll()

        case let .approvalRequested(request):
            let rawTitle = request.title?.trimmingCharacters(in: .whitespacesAndNewlines)
            let title = (rawTitle?.isEmpty == false) ? rawTitle! : L10n.string("approval.default_title")
            let offersOnce = request.options.isEmpty || request.options.contains { $0.kind == .allowOnce }
            let offersAlways = request.options.contains { $0.kind == .allowAlways }
            let row = ApprovalRowModel(
                approvalId: request.id,
                title: title,
                offersAllowOnce: offersOnce,
                offersAllowAlways: offersAlways
            )
            if permissionMode == .autoApprove && offersOnce {
                let anchor = timeline.first(where: { $0.id == turnIndexById[request.turnId] })
                let lastBlock: String?
                if case let .assistant(model) = anchor {
                    lastBlock = model.blocks.last?.id
                } else {
                    lastBlock = nil
                }
                hiddenAutoApprovals[request.id] = (turnId: request.turnId, row: row, afterBlock: lastBlock)
                return
            }
            sessionState = .awaitingApproval
            onActivityStateChanged?()
            mutateAssistantTurn(turnId: request.turnId) { model in
                if model.approvalIndex(request.id) == nil {
                    model.appendBlock(.approval(row))
                }
            }
            requestSoftScroll()

        case let .approvalResolved(id, disposition):
            if let hidden = hiddenAutoApprovals.removeValue(forKey: id) {
                if disposition != .allowed {
                    var revealed = hidden.row
                    revealed.decisionSent = true
                    revealed.disposition = disposition
                    mutateAssistantTurn(turnId: hidden.turnId) { model in
                        Self.insertRevealedApproval(revealed, after: hidden.afterBlock, into: &model)
                    }
                    markTranscriptDirty()
                    enqueueTranscriptWrite()
                    requestSoftScroll()
                }
                return
            }
            for idx in timeline.indices {
                guard case var .assistant(model) = timeline[idx] else { continue }
                if model.turnId != nil, let index = model.approvalIndex(id) {
                    model.mutateApproval(at: index) {
                        $0.decisionSent = true
                        $0.disposition = disposition
                    }
                    timeline[idx] = .assistant(model)
                    markTranscriptDirty()
                    enqueueTranscriptWrite()
                }
            }
            if !hasPendingInteractivePrompt && sessionState == .awaitingApproval {
                sessionState = .running
                onActivityStateChanged?()
            }

        case let .userInputRequested(request):
            guard !resolvedUserInputIds.contains(request.id) else { return }
            if hasUserInput(requestId: request.id) {
                return
            }
            let row = UserInputRowModel(request: request)
            if userInputDrafts[request.id] == nil {
                userInputDrafts[request.id] = UserInputFormDraft(request: row.request)
            }
            if !exited && sessionState != .cancelling {
                sessionState = .awaitingApproval
                onActivityStateChanged?()
            }
            mutateAssistantTurn(turnId: request.turnId) { model in
                if model.userInputIndex(request.id) == nil {
                    model.appendBlock(.userInput(row))
                }
            }
            userInputScrollToken &+= 1
            pendingUserInputScrollTarget = PendingUserInputScrollTarget(
                requestId: request.id,
                token: userInputScrollToken
            )
            batchNeedsSoftScroll = false

        case let .userInputResolved(id, disposition):
            resolvedUserInputIds.insert(id)
            userInputDrafts.removeValue(forKey: id)
            if pendingUserInputScrollTarget?.requestId == id {
                pendingUserInputScrollTarget = nil
            }
            for idx in timeline.indices {
                guard case var .assistant(model) = timeline[idx],
                      let inputIndex = model.userInputIndex(id) else {
                    continue
                }
                model.mutateUserInput(at: inputIndex) { row in
                    row.isSubmitting = false
                    row.disposition = disposition
                    row.fieldErrors = [:]
                    row.formError = nil
                    row.blankOptionalConfirmed = false
                    row.formNotice = nil
                    if disposition == .submitted {
                        row.resolvedSummary = row.pendingSubmittedSummary
                    } else {
                        row.resolvedSummary = nil
                    }
                    row.pendingSubmittedSummary = nil
                }
                timeline[idx] = .assistant(model)
            }
            if !hasPendingInteractivePrompt && sessionState == .awaitingApproval {
                sessionState = .running
                onActivityStateChanged?()
            }

        case let .usageUpdated(turnId, usage):
            switch usage.scope {
            case .session:
                sessionUsage = usage
            case .turn:
                if let turnId {
                    pendingUsageByTurn[turnId] = usage
                }
            case .unspecified:
                if let turnId, pendingUsageByTurn[turnId]?.scope != .turn {
                    pendingUsageByTurn[turnId] = usage
                }
            }

        case let .turnFinished(turnId, status, usage, resolvedModel):
            guard completedTurnIds.insert(turnId).inserted else { return }
            let effectiveUsage: TurnUsageInfo?
            if let usage {
                switch usage.scope {
                case .session:
                    sessionUsage = usage
                    effectiveUsage = pendingUsageByTurn.removeValue(forKey: turnId)
                case .turn:
                    pendingUsageByTurn.removeValue(forKey: turnId)
                    effectiveUsage = usage
                case .unspecified:
                    let pending = pendingUsageByTurn.removeValue(forKey: turnId)
                    effectiveUsage = pending?.scope == .turn ? pending : usage
                }
            } else {
                effectiveUsage = pendingUsageByTurn.removeValue(forKey: turnId)
            }
            mutateAssistantTurn(turnId: turnId) { model in
                model.isStreaming = false
                model.status = status
                if let resolvedModel, !resolvedModel.isEmpty {
                    model.resolvedModel = resolvedModel
                }
                if let effectiveUsage {
                    model.usage = effectiveUsage
                }
                model.sealTraceGroup()
            }
            if let resolvedModel, !resolvedModel.isEmpty {
                fallbackModel = resolvedModel
            }
            if !exited {
                sessionState = .ready
                onActivityStateChanged?()
                if restoringControlsInFlight {
                    turnFinishedDuringControlRestore = true
                } else if pendingDeferredControlRestore {
                    maybeRestorePreferredControls()
                }
            }
            markTranscriptDirty()
            enqueueTranscriptWrite(immediate: true)
            requestSoftScroll()

        case let .error(code, stage, _, detail):
            let localized = ErrorLocalizer.localizeProtocolError(code: code, stage: stage, detail: detail)
            showLocalizedError(localized)

        case let .exited(code, signal, requested, _):
            markExited(code: code, signal: signal, requested: requested)
        }
    }

    private func beginPlanTurn(_ turnId: UInt64) {
        guard latestTurnId.map({ turnId > $0 }) ?? true else { return }
        latestTurnId = turnId
        planChecklist = nil
        planChecklistExpanded = false
    }

    private func ensureAssistantTurn(turnId: UInt64) -> Int {
        if let uuid = turnIndexById[turnId],
           let index = timeline.firstIndex(where: { $0.id == uuid }) {
            return index
        }
        let model = AssistantTurnModel(turnId: turnId)
        turnIndexById[turnId] = model.id
        timeline.append(.assistant(model))
        return timeline.count - 1
    }

    private func mutateAssistantTurn(turnId: UInt64, _ body: (inout AssistantTurnModel) -> Void) {
        let index = ensureAssistantTurn(turnId: turnId)
        guard case var .assistant(model) = timeline[index] else { return }
        body(&model)
        timeline[index] = .assistant(model)
    }

    private func markExited(code: Int32?, signal: Int32?, requested: Bool) {
        pendingUserInputScrollTarget = nil
        userInputDrafts.removeAll()
        for idx in timeline.indices {
            if case var .assistant(model) = timeline[idx] {
                var changed = false
                if model.isStreaming {
                    model.isStreaming = false
                    model.status = .failed
                    model.sealTraceGroup()
                    changed = true
                    markTranscriptDirty()
                }
                for blockIndex in model.blocks.indices {
                    if case var .userInput(row) = model.blocks[blockIndex], !row.isResolved {
                        row.isSubmitting = false
                        row.disposition = .cancelled
                        row.fieldErrors = [:]
                        row.formError = nil
                        row.blankOptionalConfirmed = false
                        row.formNotice = nil
                        row.pendingSubmittedSummary = nil
                        row.resolvedSummary = nil
                        model.blocks[blockIndex] = .userInput(row)
                        changed = true
                    }
                }
                if changed {
                    timeline[idx] = .assistant(model)
                }
            }
        }
        exited = true
        sessionState = .exited
        onActivityStateChanged?()
        exitInfo = SessionExitInfo(exitCode: code, signal: signal)
        abnormalExit = !requested && code != 0
        queuedUserTurns = []
        pendingInboxCount = 0
        hiddenAutoApprovals.removeAll()
        controlRestoreTask?.cancel()
        controlRestoreTask = nil
        pendingSubmitTask?.cancel()
        pendingSubmitTask = nil
        restoringControlsInFlight = false
        turnFinishedDuringControlRestore = false
        modelPopoverPresented = false
        if transcriptDirty {
            enqueueTranscriptWrite(immediate: true)
        }
    }

    // MARK: - User Actions

    public func insertPathIntoComposer(_ rawPath: String) {
        guard !exited else { return }
        let formatted = FileInspectorStore.formatPathForComposer(rawPath)
        guard !formatted.isEmpty else { return }
        let prefix = composerText.last.map { $0.isWhitespace ? "" : " " } ?? ""
        composerText.append(prefix + formatted)
        focusInputCounter += 1
    }

    @discardableResult
    public func submitComposerPrompt() -> Bool {
        guard !exited else { return false }
        let originalText = composerText
        let trimmed = originalText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, let host else { return false }
        composerText = ""
        forceScrollToBottomCounter += 1

        let sid = sessionId
        let shouldUpdateTitle = !titleUpdatedFromUser
        if shouldUpdateTitle {
            titleUpdatedFromUser = true
        }
        let previousSubmit = pendingSubmitTask
        pendingSubmitTask = Task { [weak self] in
            await previousSubmit?.value
            guard let self, !Task.isCancelled, !self.exited, !self.isTornDown else { return }
            await self.ensureControlsAppliedBeforeSubmit()
            guard !Task.isCancelled, !self.exited, !self.isTornDown else { return }
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.submitTurn(sessionId: sid, text: trimmed)
                    if shouldUpdateTitle {
                        let condensed = trimmed
                            .components(separatedBy: .whitespacesAndNewlines)
                            .filter { !$0.isEmpty }
                            .joined(separator: " ")
                        let shortTitle = String(condensed.prefix(48))
                        if !shortTitle.isEmpty {
                            _ = try? host.updateSessionTitle(sessionId: sid, title: shortTitle)
                        }
                    }
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard !Task.isCancelled, !self.isTornDown else { return }
            if case let .failure(error) = result {
                if shouldUpdateTitle && self.timeline.isEmpty {
                    self.titleUpdatedFromUser = false
                }
                if self.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    self.composerText = originalText
                    self.focusInputCounter += 1
                }
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
        return true
    }

    public func cancelActiveTurn() {
        guard canCancelWithEscape, !isTornDown else { return }
        sessionState = .cancelling
        guard let host else { return }
        let sid = sessionId
        trackTask { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.cancelTurn(sessionId: sid)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            if case let .failure(error) = result {
                guard let self, !Task.isCancelled, !self.isTornDown else { return }
                if self.sessionState == .cancelling {
                    self.sessionState = self.overview.protocol.state
                }
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func withdrawQueuedTurn(queuedId: UInt64) {
        guard !isTornDown, let host else { return }
        let sid = sessionId
        trackTask { [weak self] in
            let result: Result<String?, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    let withdrawn = try host.cancelQueuedTurn(sessionId: sid, queuedId: queuedId)
                    return .success(withdrawn)
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isTornDown else { return }
            switch result {
            case let .success(withdrawnText):
                self.queuedUserTurns.removeAll { $0.id == queuedId }
                if let withdrawnText {
                    if self.composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        self.composerText = withdrawnText
                        self.focusInputCounter += 1
                    }
                }
            case let .failure(error):
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func decideApproval(approvalId: UInt64, decision: ApprovalDecisionInput) {
        guard !isTornDown else { return }
        for idx in timeline.indices {
            guard case var .assistant(model) = timeline[idx],
                  let index = model.approvalIndex(approvalId),
                  let row = model.blocks[index].approval else { continue }
            guard !row.decisionSent else { return }
            model.mutateApproval(at: index) { $0.decisionSent = true }
            timeline[idx] = .assistant(model)
            break
        }
        guard let host else { return }
        let sid = sessionId
        trackTask { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.decideApproval(sessionId: sid, approvalId: approvalId, decision: decision)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            if case let .failure(error) = result {
                guard let self, !Task.isCancelled, !self.isTornDown else { return }
                let localized = ErrorLocalizer.localizeHostError(error)
                if localized.message != L10n.string("error.approval_expired") {
                    for index in self.timeline.indices {
                        guard case var .assistant(model) = self.timeline[index],
                              let pending = model.approvalIndex(approvalId),
                              model.blocks[pending].approval?.isResolved == false else { continue }
                        model.mutateApproval(at: pending) { $0.decisionSent = false }
                        self.timeline[index] = .assistant(model)
                    }
                }
                self.showLocalizedError(localized)
            }
        }
    }

    public func userInputDraft(for request: UserInputRequestInfo) -> UserInputFormDraft {
        userInputDrafts[request.id] ?? UserInputFormDraft(request: UserInputFormValidator.sanitizedRequest(request))
    }

    public func updateUserInputDraft(
        requestId: UInt64,
        request: UserInputRequestInfo,
        fieldId: String,
        _ update: (inout UserInputFieldDraft) -> Void
    ) {
        guard !exited, let existing = locateUserInput(requestId: requestId), !existing.row.isResolved else {
            return
        }
        var formDraft = userInputDrafts[requestId] ?? UserInputFormDraft(request: existing.row.request)
        var fieldDraft = formDraft.fields[fieldId] ?? {
            if let field = existing.row.request.fields.first(where: { $0.id == fieldId }) {
                return UserInputFieldDraft(field: field)
            }
            return UserInputFieldDraft()
        }()
        update(&fieldDraft)
        formDraft.fields[fieldId] = fieldDraft
        userInputDrafts[requestId] = formDraft
        if existing.row.fieldErrors[fieldId] != nil
            || existing.row.formError != nil
            || existing.row.blankOptionalConfirmed
            || existing.row.formNotice != nil {
            mutateUserInput(requestId: requestId) { row in
                row.fieldErrors.removeValue(forKey: fieldId)
                row.formError = nil
                row.blankOptionalConfirmed = false
                row.formNotice = nil
            }
        }
    }

    public func submitUserInput(requestId: UInt64) {
        guard !exited,
              !isTornDown,
              let located = locateUserInput(requestId: requestId),
              !located.row.isResolved,
              !located.row.isSubmitting else {
            return
        }
        let request = located.row.request
        let draft = userInputDrafts[requestId] ?? UserInputFormDraft(request: request)
        switch UserInputFormValidator.validate(request: request, draft: draft) {
        case let .invalid(fieldErrors, formError):
            mutateUserInput(requestId: requestId) { row in
                row.fieldErrors = fieldErrors
                row.formError = formError
                row.blankOptionalConfirmed = false
                row.formNotice = nil
            }
        case let .valid(answers):
            if UserInputFormValidator.hasUnansweredOptionalFields(request: request, answers: answers),
               !located.row.blankOptionalConfirmed {
                mutateUserInput(requestId: requestId) { row in
                    row.fieldErrors = [:]
                    row.formError = nil
                    row.blankOptionalConfirmed = true
                    row.formNotice = L10n.string("user_input.confirm_blank_optional")
                }
                return
            }
            let redacted = UserInputFormValidator.redactedSummary(for: request, answers: answers)
            mutateUserInput(requestId: requestId) { row in
                row.fieldErrors = [:]
                row.formError = nil
                row.blankOptionalConfirmed = false
                row.formNotice = nil
                row.isSubmitting = true
                row.pendingSubmittedSummary = redacted
            }
            guard let host else { return }
            let sid = sessionId
            trackTask { [weak self] in
                let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                    do {
                        try host.respondUserInput(sessionId: sid, id: requestId, answers: answers)
                        return .success(())
                    } catch {
                        return .failure(error)
                    }
                }.value
                guard let self, !Task.isCancelled, !self.isTornDown else { return }
                if case let .failure(error) = result {
                    let localized = ErrorLocalizer.localizeHostError(error)
                    self.mutateUserInput(requestId: requestId) { row in
                        guard !row.isResolved else { return }
                        row.isSubmitting = false
                        row.pendingSubmittedSummary = nil
                        row.formError = localized.message
                    }
                }
            }
        }
    }

    public func declineUserInput(requestId: UInt64) {
        guard !exited,
              !isTornDown,
              let located = locateUserInput(requestId: requestId),
              !located.row.isResolved,
              !located.row.isSubmitting else {
            return
        }
        mutateUserInput(requestId: requestId) { row in
            row.fieldErrors = [:]
            row.formError = nil
            row.blankOptionalConfirmed = false
            row.formNotice = nil
            row.isSubmitting = true
            row.pendingSubmittedSummary = nil
        }
        guard let host else { return }
        let sid = sessionId
        trackTask { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.respondUserInput(sessionId: sid, id: requestId, answers: nil)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isTornDown else { return }
            if case let .failure(error) = result {
                let localized = ErrorLocalizer.localizeHostError(error)
                self.mutateUserInput(requestId: requestId) { row in
                    guard !row.isResolved else { return }
                    row.isSubmitting = false
                    row.formError = localized.message
                }
            }
        }
    }

    private var hasPendingInteractivePrompt: Bool {
        timeline.contains { item in
            guard case let .assistant(model) = item else { return false }
            return model.approvals.contains { !$0.isResolved }
                || model.userInputs.contains { !$0.isResolved }
        }
    }

    private func hasUserInput(requestId: UInt64) -> Bool {
        locateUserInput(requestId: requestId) != nil
    }

    private func locateUserInput(
        requestId: UInt64
    ) -> (timelineIndex: Int, blockIndex: Int, row: UserInputRowModel)? {
        for idx in timeline.indices {
            guard case let .assistant(model) = timeline[idx],
                  let blockIndex = model.userInputIndex(requestId),
                  case let .userInput(row) = model.blocks[blockIndex] else {
                continue
            }
            return (idx, blockIndex, row)
        }
        return nil
    }

    private func mutateUserInput(requestId: UInt64, _ update: (inout UserInputRowModel) -> Void) {
        guard let located = locateUserInput(requestId: requestId),
              case var .assistant(model) = timeline[located.timelineIndex] else {
            return
        }
        model.mutateUserInput(at: located.blockIndex, update)
        timeline[located.timelineIndex] = .assistant(model)
    }

    public func selectModel(_ modelId: String) {
        modelPopoverPresented = false
        guard !exited, !isTornDown, !isBusy, controlSelectionTask == nil, !restoringControlsInFlight,
              controls.currentModelId != modelId else { return }
        userSelectedControlsInSession = true
        pendingDeferredControlRestore = false
        let engineId = overview.engine
        guard let host else {
            controls.currentModelId = modelId
            controlPreferences.saveModel(
                modelId,
                thoughtLevelId: controls.currentThoughtLevelId,
                clearThoughtIfUnsupported: controls.thoughtLevels.isEmpty,
                for: engineId
            )
            saveConfirmedSessionControls(model: modelId, thought: controls.currentThoughtLevelId)
            return
        }
        let sid = sessionId
        controlSelectionTask = Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionModel(sessionId: sid, modelId: modelId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isTornDown else { return }
            defer { self.controlSelectionTask = nil }
            switch result {
            case .success:
                let fetched = await self.refreshControlsFromHost(triggerRestore: false)
                guard !Task.isCancelled, !self.isTornDown else { return }
                if fetched == nil { self.controls.currentModelId = modelId }
                let savedModel = fetched?.currentModelId ?? modelId
                let thought = self.controls.currentThoughtLevelId
                self.controlPreferences.saveModel(
                    savedModel,
                    thoughtLevelId: thought,
                    clearThoughtIfUnsupported: self.controls.thoughtLevels.isEmpty,
                    for: engineId
                )
                self.saveConfirmedSessionControls(model: savedModel, thought: thought)
            case let .failure(error):
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func selectThoughtLevel(_ levelId: String) {
        modelPopoverPresented = false
        guard !exited, !isTornDown, !isBusy, controlSelectionTask == nil, !restoringControlsInFlight,
              controls.currentThoughtLevelId != levelId else { return }
        userSelectedControlsInSession = true
        pendingDeferredControlRestore = false
        let engineId = overview.engine
        guard let host else {
            controls.currentThoughtLevelId = levelId
            controlPreferences.saveThoughtLevel(
                levelId,
                modelId: controls.currentModelId,
                for: engineId
            )
            saveConfirmedSessionControls(model: controls.currentModelId, thought: levelId)
            return
        }
        let sid = sessionId
        controlSelectionTask = Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionThoughtLevel(sessionId: sid, levelId: levelId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self, !Task.isCancelled, !self.isTornDown else { return }
            defer { self.controlSelectionTask = nil }
            switch result {
            case .success:
                let fetched = await self.refreshControlsFromHost(triggerRestore: false)
                guard !Task.isCancelled, !self.isTornDown else { return }
                if fetched == nil { self.controls.currentThoughtLevelId = levelId }
                let savedLevel = fetched?.currentThoughtLevelId ?? levelId
                self.controlPreferences.saveThoughtLevel(
                    savedLevel,
                    modelId: self.controls.currentModelId,
                    for: engineId
                )
                self.saveConfirmedSessionControls(model: self.controls.currentModelId, thought: savedLevel)
            case let .failure(error):
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    private func saveConfirmedSessionControls(model: String?, thought: String?) {
        controlPreferences.saveSessionPreference(.init(modelId: model, thoughtLevelId: thought), for: sessionId)
    }

    public func selectPermissionMode(_ mode: PermissionModeInfo) {
        guard !exited, !isTornDown, !permissionLocked, permissionMode != mode else { return }
        if mode == .interactive && !canSwitchPermissionLive {
            return
        }
        guard let host else {
            confirmedPermissionMode = mode
            permissionMode = mode
            if mode != .autoApprove {
                revealHiddenAutoApprovals()
            }
            return
        }
        let sid = sessionId
        let previous = permissionTask
        permissionSequence += 1
        let sequence = permissionSequence
        permissionMode = mode
        permissionTask = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled, !self.exited, !self.isTornDown else { return }
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionPermissionMode(sessionId: sid, mode: mode)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard !Task.isCancelled, !self.exited, !self.isTornDown else { return }
            if case .success = result {
                self.confirmedPermissionMode = mode
            }
            guard sequence == self.permissionSequence else { return }
            self.permissionTask = nil
            self.permissionMode = self.confirmedPermissionMode
            if self.permissionMode != .autoApprove {
                self.revealHiddenAutoApprovals()
            }
            if case let .failure(error) = result {
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func toggleGovernanceItem(id: UUID) {
        guard let idx = timeline.firstIndex(where: { $0.id == id }),
              case let .governance(itemId, origin, text, expanded) = timeline[idx] else {
            return
        }
        timeline[idx] = .governance(id: itemId, origin: origin, text: text, expanded: !expanded)
    }

    public func toggleTraceGroup(turnItemId: UUID, groupId: UUID) {
        guard let idx = timeline.firstIndex(where: { $0.id == turnItemId }),
              case var .assistant(model) = timeline[idx],
              let blockIndex = model.blocks.firstIndex(where: { $0.traceGroup?.id == groupId }),
              case var .traceGroup(group) = model.blocks[blockIndex] else { return }
        group.userToggled = true
        group.expanded.toggle()
        model.blocks[blockIndex] = .traceGroup(group)
        timeline[idx] = .assistant(model)
    }

    public func toggleTraceStep(turnItemId: UUID, groupId: UUID, stepId: String) {
        guard let idx = timeline.firstIndex(where: { $0.id == turnItemId }),
              case var .assistant(model) = timeline[idx],
              let blockIndex = model.blocks.firstIndex(where: { $0.traceGroup?.id == groupId }),
              case var .traceGroup(group) = model.blocks[blockIndex],
              let sIdx = group.steps.firstIndex(where: { $0.id == stepId }) else {
            return
        }
        switch group.steps[sIdx] {
        case var .thought(step):
            step.expanded.toggle()
            group.steps[sIdx] = .thought(step)
        case var .tool(step):
            step.expanded.toggle()
            group.steps[sIdx] = .tool(step)
        }
        model.blocks[blockIndex] = .traceGroup(group)
        timeline[idx] = .assistant(model)
    }

    public func toggleSubagent(turnItemId: UUID, cardId: UUID) {
        guard let index = timeline.firstIndex(where: { $0.id == turnItemId }),
              case var .assistant(model) = timeline[index],
              let blockIndex = model.blocks.firstIndex(where: {
                  if case let .subagent(card) = $0 { return card.id == cardId }
                  return false
              }),
              case var .subagent(card) = model.blocks[blockIndex] else { return }
        card.tool.expanded.toggle()
        model.blocks[blockIndex] = .subagent(card)
        timeline[index] = .assistant(model)
    }

    public func dismissErrorBanner() {
        errorBanner = nil
    }

    public func triggerRetry() {
        onRetry?(sessionId, engineSessionId, canResumeExternal)
    }

    public func triggerResume() {
        guard let engineSessionId else { return }
        onResume?(sessionId, engineSessionId)
    }

    public func showLocalizedError(_ error: LocalizedSessionError) {
        errorBanner = error
        if error.retryable {
            hadRetryableError = true
        }
    }

    public func snapshotTranscriptEntries() -> [TranscriptEntryInfo] {
        snapshotTranscriptSegments().map(\.entry)
    }

    private func snapshotTranscriptSegments() -> [TranscriptSegment] {
        var out: [TranscriptSegment] = []
        out.reserveCapacity(timeline.count)
        for item in timeline {
            switch item {
            case let .user(_, text):
                out.append(.init(entry: .user(text: text)))
            case let .governance(_, origin, text, _):
                out.append(.init(entry: .governance(origin: origin, text: text)))
            case let .assistant(model):
                guard model.shouldPersistInTranscript else { continue }
                let first = out.count
                let metadata = TranscriptBlockMetadata(turn: model.id, unfinished: model.isStreaming ? true : nil)
                func append(
                    text: String = "", thoughts: [String] = [], tools: [TranscriptToolInfo] = [],
                    approvals: [TranscriptApprovalInfo] = [], metadata: TranscriptBlockMetadata
                ) {
                    out.append(.init(entry: .assistant(item: .init(
                        text: text, thoughts: thoughts, tools: tools, approvals: approvals,
                        status: model.status, model: nil, usage: nil
                    )), metadata: metadata))
                }
                for block in model.blocks {
                    switch block {
                    case let .traceGroup(group):
                        var meta = metadata
                        meta.traceGroup = group.id
                        for step in group.steps {
                            switch step {
                            case let .thought(thought):
                                append(thoughts: [thought.text], metadata: meta)
                            case let .tool(tool):
                                append(tools: [Self.transcriptTool(tool)], metadata: meta)
                            }
                        }
                    case let .subagent(card):
                        var meta = metadata
                        meta.subagent = .init(card.subagent)
                        append(tools: [Self.transcriptTool(card.tool)], metadata: meta)
                    case let .approval(row):
                        if let disposition = row.disposition {
                            append(approvals: [.init(title: row.title, disposition: disposition)], metadata: metadata)
                        }
                    case .userInput:
                        // Never persist interactive question forms or answers (including secrets) in transcripts.
                        break
                    case let .text(segment):
                        var meta = metadata
                        meta.textItem = segment.itemId
                        append(text: segment.text, metadata: meta)
                    }
                }
                if out.count == first {
                    guard !model.isStreaming && model.status != .completed else { continue }
                    append(metadata: metadata)
                }
                if case var .assistant(info) = out[out.count - 1].entry {
                    info.model = model.resolvedModel
                    info.usage = model.usage
                    out[out.count - 1].entry = .assistant(item: info)
                }
            }
        }
        return out
    }

    public func transcriptJSONSnapshot() -> String {
        TranscriptBlockMetadata.encode(snapshotTranscriptSegments())
    }

    private static func transcriptTool(_ tool: TraceStepModel.ToolStep) -> TranscriptToolInfo {
        .init(title: tool.title, kind: tool.kind, status: tool.status, output: tool.output.isEmpty ? nil : tool.output)
    }

    private func markTranscriptDirty() {
        transcriptRevision += 1
        transcriptDirty = true
    }

    public func persistTranscriptNow() async {
        await enqueueTranscriptWrite(immediate: true)?.value
    }

    @discardableResult
    private func enqueueTranscriptWrite(immediate: Bool = false) -> Task<Void, Never>? {
        guard !isHistoryPreview else { return nil }
        if !immediate && isBusy {
            guard transcriptRevision != savedTranscriptRevision,
                  transcriptRevision != enqueuedTranscriptRevision,
                  host != nil else {
                return transcriptWrite
            }
            if transcriptDebounceTask == nil {
                transcriptDebounceTask = Task { @MainActor [weak self] in
                    try? await Task.sleep(for: Self.busyTranscriptCoalesceDelay)
                    guard let self else { return }
                    self.transcriptDebounceTask = nil
                    guard !Task.isCancelled, !self.isTornDown else { return }
                    self.enqueueTranscriptWrite(immediate: true)
                }
            }
            return transcriptWrite
        }
        transcriptDebounceTask?.cancel()
        transcriptDebounceTask = nil
        let revision = transcriptRevision
        if enqueuedTranscriptRevision == revision { return transcriptWrite }
        guard savedTranscriptRevision != revision, let host else { return transcriptWrite }
        let entries = snapshotTranscriptSegments()
        guard !entries.isEmpty else { return transcriptWrite }
        let previous = transcriptWrite
        let sid = sessionId
        enqueuedTranscriptRevision = revision
        let write = Task { [weak self] in
            await previous?.value
            let saveResult: Result<Bool, Error> = await Task.detached(priority: .utility) {
                do {
                    let json = TranscriptBlockMetadata.encode(entries)
                    let truncated = try host.saveSessionTranscriptBounded(sessionId: sid, json: json)
                    return .success(truncated)
                } catch {
                    return .failure(error)
                }
            }.value

            guard let self else { return }
            if self.enqueuedTranscriptRevision == revision {
                self.enqueuedTranscriptRevision = nil
                self.transcriptWrite = nil
            }
            switch saveResult {
            case let .success(truncated):
                self.savedTranscriptRevision = revision
                if self.transcriptRevision == revision { self.transcriptDirty = false }
                if truncated {
                    self.transcriptTruncated = true
                }
            case .failure:
                self.transcriptDirty = true
                if !self.isTornDown {
                    self.showLocalizedError(LocalizedSessionError(
                        message: L10n.string("chat.transcript_save_error"),
                        retryable: false
                    ))
                }
            }
        }
        transcriptWrite = write
        return write
    }

    private func revealHiddenAutoApprovals() {
        guard !hiddenAutoApprovals.isEmpty else { return }
        let pending = hiddenAutoApprovals.values.sorted { $0.row.approvalId < $1.row.approvalId }
        hiddenAutoApprovals.removeAll()
        for entry in pending {
            mutateAssistantTurn(turnId: entry.turnId) { model in
                Self.insertRevealedApproval(entry.row, after: entry.afterBlock, into: &model)
            }
        }
        if !exited && sessionState != .cancelling {
            sessionState = .awaitingApproval
        }
        softScrollToBottomCounter += 1
    }

    private static func insertRevealedApproval(
        _ row: ApprovalRowModel, after anchor: String?, into model: inout AssistantTurnModel
    ) {
        guard model.approvalIndex(row.approvalId) == nil else { return }
        if let anchor, let index = model.blocks.firstIndex(where: { $0.id == anchor }),
           index == model.blocks.count - 1 {
            model.appendBlock(.approval(row))
        } else {
            var index = anchor.flatMap { id in model.blocks.firstIndex { $0.id == id } }.map { $0 + 1 } ?? 0
            while index < model.blocks.count, let existing = model.blocks[index].approval,
                  existing.approvalId < row.approvalId {
                index += 1
            }
            model.blocks.insert(.approval(row), at: index)
        }
    }

    private var isEligibleForEnginePreferenceRestore: Bool {
        overview.jobId == nil && !userSelectedControlsInSession
    }

    private enum RestoreDelay {
        case busy
        case notReady
    }

    private nonisolated static func restoreDelay(for error: Error) -> RestoreDelay? {
        let message: String
        if let ffi = error as? AnulusFfiError {
            switch ffi {
            case let .Operation(raw), let .Invalid(raw): message = raw
            default: return nil
            }
        } else {
            message = error.localizedDescription
        }
        let lower = message.lowercased()
        if lower.contains("not ready") { return .notReady }
        if lower.contains("turnbusy") || lower.contains("turn_busy") || lower.contains("turn is active") {
            return .busy
        }
        return nil
    }

    private struct PreferredControlTargets {
        let savedModelID: String?
        let savedThoughtID: String?
        let targetModelID: String?
        let targetThoughtID: String?
        let waitingForCatalog: Bool
        let waitingForThoughtCatalog: Bool

        var hasSavedPreference: Bool {
            (savedModelID?.isEmpty == false) || (savedThoughtID?.isEmpty == false)
        }
    }

    private func resolvePreferredControlTargets() -> PreferredControlTargets {
        let engine = controlPreferences.preference(for: overview.engine)
        let savedSession = controlPreferences.sessionPreference(for: sessionId)
        let resumed = isResumedSession || restoredHistory
        let requested = overview.requestedModel?.trimmingCharacters(in: .whitespacesAndNewlines)
        let allowEngineModel = !resumed && (requested?.isEmpty ?? true)
        let savedModelID = savedSession?.modelId ?? (allowEngineModel ? engine?.modelId : nil)
        let useEngineThought = resumed || allowEngineModel || requested == engine?.modelId
        let savedThoughtID = savedSession?.thoughtLevelId ?? (useEngineThought ? engine?.thoughtLevelId : nil)
        let hasSavedModel = savedModelID.map { !$0.isEmpty } ?? false
        let hasSavedThought = savedThoughtID.map { !$0.isEmpty } ?? false
        let waitingForThoughtCatalog = hasSavedThought && controls.thoughtLevels.isEmpty
        let waitingForModelCatalog = hasSavedModel && controls.models.isEmpty

        let targetModelID: String? = {
            guard let savedModelID, !savedModelID.isEmpty,
                  controls.models.contains(where: { $0.id == savedModelID }),
                  controls.currentModelId != savedModelID else {
                return nil
            }
            return savedModelID
        }()
        let targetThoughtID: String? = {
            guard let savedThoughtID, !savedThoughtID.isEmpty,
                  controls.thoughtLevels.contains(where: { $0.id == savedThoughtID }),
                  controls.currentThoughtLevelId != savedThoughtID else {
                return nil
            }
            return savedThoughtID
        }()

        return PreferredControlTargets(
            savedModelID: savedModelID,
            savedThoughtID: savedThoughtID,
            targetModelID: targetModelID,
            targetThoughtID: targetThoughtID,
            waitingForCatalog: waitingForThoughtCatalog || waitingForModelCatalog,
            waitingForThoughtCatalog: waitingForThoughtCatalog
        )
    }

    private var needsPreferredControlRestoreBeforeSubmit: Bool {
        guard !exited, !isTornDown, isEligibleForEnginePreferenceRestore, !appliedEnginePreferenceRestore else {
            return false
        }
        if restoringControlsInFlight || pendingDeferredControlRestore {
            return true
        }
        let targets = resolvePreferredControlTargets()
        return targets.targetModelID != nil || targets.targetThoughtID != nil || targets.waitingForCatalog
    }

    /// Ensures any in-flight or pending persisted model / thought-level restoration completes
    /// strictly before `host.submitTurn` dispatches a user message to the engine.
    private func ensureControlsAppliedBeforeSubmit() async {
        let deadline = ContinuousClock.now + .seconds(2)
        var restoreAttempts = 0
        var catalogRefreshed = false

        while !Task.isCancelled, !exited, !isTornDown, ContinuousClock.now < deadline {
            if let selectionTask = controlSelectionTask {
                await selectionTask.value
                continue
            }
            if let restoreTask = controlRestoreTask {
                await restoreTask.value
                continue
            }
            guard needsPreferredControlRestoreBeforeSubmit else { break }
            if isBusy { break }
            if !isReady {
                try? await Task.sleep(for: .milliseconds(25))
                continue
            }
            let targets = resolvePreferredControlTargets()
            if targets.targetModelID == nil && targets.targetThoughtID == nil {
                if targets.waitingForCatalog && !catalogRefreshed {
                    catalogRefreshed = true
                    _ = await refreshControlsFromHost(triggerRestore: true)
                    if controlRestoreTask != nil { continue }
                    let refreshedTargets = resolvePreferredControlTargets()
                    if refreshedTargets.targetModelID == nil && refreshedTargets.targetThoughtID == nil {
                        break
                    }
                } else {
                    break
                }
            }
            guard restoreAttempts < 6 else { break }
            restoreAttempts += 1
            maybeRestorePreferredControls()
            if controlRestoreTask == nil {
                break
            }
        }
    }

    public func maybeRestorePreferredControls() {
        guard !isHistoryPreview,
              !exited, !isTornDown,
              isEligibleForEnginePreferenceRestore,
              !appliedEnginePreferenceRestore,
              !restoringControlsInFlight,
              controlSelectionTask == nil,
              let host else {
            return
        }
        guard !controls.models.isEmpty || !controls.thoughtLevels.isEmpty else {
            return
        }
        let targets = resolvePreferredControlTargets()
        let savedThoughtID = targets.savedThoughtID
        let waitingForThoughtCatalog = targets.waitingForThoughtCatalog
        let targetModelID = targets.targetModelID
        let targetThoughtID = targets.targetThoughtID

        guard targetModelID != nil || targetThoughtID != nil else {
            if targets.waitingForCatalog {
                pendingDeferredControlRestore = true
            } else {
                appliedEnginePreferenceRestore = true
                pendingDeferredControlRestore = false
            }
            return
        }

        if isBusy || !isReady {
            pendingDeferredControlRestore = true
            return
        }

        pendingDeferredControlRestore = false
        restoringControlsInFlight = true
        turnFinishedDuringControlRestore = false
        let sid = sessionId
        controlRestoreTask = Task { [weak self] in
            let outcome: (appliedModel: Bool, appliedThought: Bool, delay: RestoreDelay?) =
                await Task.detached(priority: .userInitiated) {
                var appliedModel = false
                if let targetModelID {
                    do {
                        try host.setSessionModel(sessionId: sid, modelId: targetModelID)
                        appliedModel = true
                    } catch {
                        if let delay = Self.restoreDelay(for: error) {
                            return (false, false, delay)
                        }
                    }
                }
                if !appliedModel, let targetThoughtID {
                    do {
                        try host.setSessionThoughtLevel(sessionId: sid, levelId: targetThoughtID)
                        return (false, true, nil)
                    } catch {
                        if let delay = Self.restoreDelay(for: error) {
                            return (false, false, delay)
                        }
                    }
                }
                return (appliedModel, false, nil)
            }.value

            guard let self, !Task.isCancelled, !self.isTornDown else { return }
            if outcome.appliedModel || outcome.appliedThought {
                let fetched = await self.refreshControlsFromHost(triggerRestore: false)
                guard !Task.isCancelled, !self.isTornDown else { return }
                if fetched == nil {
                    if outcome.appliedModel { self.controls.currentModelId = targetModelID }
                    if outcome.appliedThought { self.controls.currentThoughtLevelId = targetThoughtID }
                }
            }

            let finishedMeanwhile = self.turnFinishedDuringControlRestore
            self.turnFinishedDuringControlRestore = false
            if let delay = outcome.delay {
                self.pendingDeferredControlRestore = true
                if finishedMeanwhile {
                    self.restoringControlsInFlight = false
                    self.controlRestoreTask = nil
                    self.maybeRestorePreferredControls()
                } else if delay == .notReady, !self.deferredReadyRetryUsed {
                    self.deferredReadyRetryUsed = true
                    try? await Task.sleep(for: .milliseconds(150))
                    guard !Task.isCancelled, !self.exited, !self.isTornDown else {
                        self.restoringControlsInFlight = false
                        self.controlRestoreTask = nil
                        return
                    }
                    self.restoringControlsInFlight = false
                    self.controlRestoreTask = nil
                    self.maybeRestorePreferredControls()
                } else {
                    self.restoringControlsInFlight = false
                    self.controlRestoreTask = nil
                }
                return
            }
            self.restoringControlsInFlight = false
            self.controlRestoreTask = nil
            if outcome.appliedModel,
               self.controls.currentModelId == targetModelID, let savedThoughtID,
               self.controls.currentThoughtLevelId != savedThoughtID {
                self.maybeRestorePreferredControls()
                return
            }
            if waitingForThoughtCatalog && self.controls.thoughtLevels.isEmpty {
                self.pendingDeferredControlRestore = true
            } else {
                self.appliedEnginePreferenceRestore = true
                self.pendingDeferredControlRestore = false
            }
        }
    }

    @discardableResult
    private func refreshControlsFromHost(triggerRestore: Bool = true) async -> SessionControlsInfo? {
        guard !isTornDown, let host else { return nil }
        let sid = sessionId
        let fetched: SessionControlsInfo? = await Task.detached(priority: .utility) {
            try? host.sessionControls(sessionId: sid)
        }.value
        guard !Task.isCancelled, !exited, !isTornDown else { return nil }
        if let fetched, self.controls != fetched {
            self.controls = fetched
        }
        if triggerRestore {
            maybeRestorePreferredControls()
        }
        return fetched
    }

    public nonisolated static func formatToolOutput(
        content: [String],
        structuredContent: [String]
    ) -> String {
        var seen: Set<String> = []
        return (content + formatStructuredContent(structuredContent))
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty && seen.insert($0).inserted }
            .joined(separator: "\n")
    }

    private nonisolated static func formatStructuredContent(_ items: [String]) -> [String] {
        var parts: [String] = []
        for raw in items {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            if let data = trimmed.data(using: .utf8),
               let obj = try? JSONSerialization.jsonObject(with: data, options: .fragmentsAllowed) {
                if let str = obj as? String {
                    parts.append(str)
                } else if let dict = obj as? [String: Any], let text = dict["text"] as? String {
                    parts.append(text)
                } else if JSONSerialization.isValidJSONObject(obj),
                          let pretty = try? JSONSerialization.data(withJSONObject: obj, options: [.prettyPrinted, .sortedKeys]),
                          let prettyStr = String(data: pretty, encoding: .utf8) {
                    parts.append(prettyStr)
                } else {
                    parts.append(trimmed)
                }
            } else {
                parts.append(trimmed)
            }
        }
        return parts
    }
}
