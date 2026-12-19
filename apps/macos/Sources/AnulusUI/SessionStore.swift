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

public struct AssistantTurnModel: Identifiable, Equatable, Sendable {
    public let id: UUID
    public let turnId: UInt64?
    public var text: String
    public var steps: [TraceStepModel]
    public var traceExpanded: Bool
    public var traceUserToggled: Bool
    public var approvals: [ApprovalRowModel]
    public var isStreaming: Bool
    public var status: TurnStatusInfo
    public var resolvedModel: String?
    public var usage: TurnUsageInfo?

    public init(
        id: UUID = UUID(),
        turnId: UInt64?,
        text: String = "",
        steps: [TraceStepModel] = [],
        traceExpanded: Bool = true,
        traceUserToggled: Bool = false,
        approvals: [ApprovalRowModel] = [],
        isStreaming: Bool = true,
        status: TurnStatusInfo = .completed,
        resolvedModel: String? = nil,
        usage: TurnUsageInfo? = nil
    ) {
        self.id = id
        self.turnId = turnId
        self.text = text
        self.steps = steps
        self.traceExpanded = traceExpanded
        self.traceUserToggled = traceUserToggled
        self.approvals = approvals
        self.isStreaming = isStreaming
        self.status = status
        self.resolvedModel = resolvedModel
        self.usage = usage
    }

    public var hasVisibleContent: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !steps.isEmpty
            || !approvals.isEmpty
    }

    public var shouldPersistInTranscript: Bool {
        hasVisibleContent || (!isStreaming && (status == .failed || status == .cancelled))
    }

    public var traceSummaryText: String {
        if isStreaming {
            return L10n.string("chat.trace.running")
        }
        return L10n.format("chat.trace.completed_steps", Int64(steps.count))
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

    public var forceScrollToBottomCounter: Int = 0
    public var softScrollToBottomCounter: Int = 0
    public var focusInputCounter: Int = 0

    public var modelPopoverPresented: Bool = false
    public var permissionPopoverPresented: Bool = false

    public let controlPreferences: EngineControlPreferences
    private let isResumedSession: Bool
    private weak var host: (any AnulusHostHandleProtocol)?
    private var stream: SessionEventStream?
    private(set) var pollTask: Task<Void, Never>?
    private var pollGeneration: UInt64 = 0
    private var turnIndexById: [UInt64: UUID] = [:]
    private var appliedSubmittedTurnIds: Set<UInt64> = []
    private var completedTurnIds: Set<UInt64> = []
    private var completedExitedAttach = false
    internal private(set) var overviewSyncCount: Int = 0
    private var pendingUsageByTurn: [UInt64: TurnUsageInfo] = [:]
    private var hiddenAutoApprovals: [UInt64: (turnId: UInt64, row: ApprovalRowModel)] = [:]
    private var restoredHistory: Bool = false
    private var replayChecked: Bool = false
    private var titleUpdatedFromUser: Bool = false
    private var userSelectedControlsInSession: Bool = false
    private var appliedEnginePreferenceRestore: Bool = false
    private var pendingDeferredControlRestore: Bool = false
    private var restoringControlsInFlight: Bool = false
    private var turnFinishedDuringControlRestore: Bool = false
    private var controlRestoreTask: Task<Void, Never>?
    private(set) var transcriptDirty = false
    private var transcriptRevision: UInt64 = 0
    private var savedTranscriptRevision: UInt64?
    private var enqueuedTranscriptRevision: UInt64?
    private var transcriptWrite: Task<Void, Never>?
    private var nextSyntheticItemId: UInt64 = 900_000

    public var onActivityStateChanged: (() -> Void)?
    public var onRetry: ((String, String?, Bool) -> Void)?
    public var onResume: ((String, String) -> Void)?

    public init(
        overview: SessionOverviewInfo,
        host: (any AnulusHostHandleProtocol)?,
        controlPreferences: EngineControlPreferences = EngineControlPreferences(),
        isResumedSession: Bool = false
    ) {
        self.sessionId = overview.sessionId
        self.overview = overview
        self.host = host
        self.controlPreferences = controlPreferences
        self.isResumedSession = isResumedSession
        self.controls = overview.protocol.controls
        self.fallbackModel = overview.model ?? overview.requestedModel
        self.permissionMode = overview.protocol.permissionMode
        self.permissionLocked = overview.protocol.permissionLocked || overview.role == .verify
        self.canSwitchPermissionLive = overview.protocol.canSwitchPermissionLive
        self.sessionState = overview.protocol.state
        self.waitingReply = overview.waitingReply
        self.capabilities = overview.protocol.capabilities
        self.engineSessionId = overview.protocol.engineSessionId
        self.queuedUserTurns = overview.protocol.queuedUserTurns
        self.pendingInboxCount = overview.protocol.pendingInboxCount
        self.exitInfo = overview.protocol.exit
        self.exited = overview.protocol.exit != nil || overview.protocol.state == .exited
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
        exited && !isDispatchedJobSession && (abnormalExit || hadRetryableError)
    }

    public var showsRetryInErrorBanner: Bool {
        guard let errorBanner else { return false }
        return errorBanner.retryable && !isDispatchedJobSession
    }

    public var showsResumeOnExit: Bool {
        exited && !showsRetryOnExit && canResumeExternal
    }

    public var effectivePermissionLocked: Bool {
        permissionLocked || permissionMode == .readOnly || overview.role == .verify
    }

    public var anyPopoverPresented: Bool {
        modelPopoverPresented || permissionPopoverPresented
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

    /// Loads saved local transcript, subscribes to live event stream, and starts background polling.
    public func attachIfNeeded() {
        guard pollTask == nil, !completedExitedAttach, let host else { return }
        pollGeneration += 1
        let generation = pollGeneration
        let sid = sessionId
        pollTask = Task { [weak self] in
            let bootstrap: (String?, SessionEventStream)? = await Task.detached(priority: .userInitiated) {
                let saved = try? host.loadSessionTranscript(sessionId: sid)
                guard let stream = try? host.subscribeSessionEvents(sessionId: sid) else {
                    return nil
                }
                return (saved, stream)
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
            guard !Task.isCancelled, let (savedJSON, stream) = bootstrap else { return }
            self?.stream = stream
            if let savedJSON, !savedJSON.isEmpty, self?.restoredHistory == false {
                _ = self?.restoreFromTranscriptJSON(savedJSON)
            }
            for event in stream.initialEvents() {
                self?.applyEvent(event)
            }
            if self?.isReady == true {
                await self?.checkReplayedEntriesIfNeeded()
                self?.maybeRestorePreferredControls()
            }

            while !Task.isCancelled {
                let batch = await Task.detached(priority: .userInitiated) {
                    stream.pollEvents(timeoutMs: 60)
                }.value
                guard !Task.isCancelled, let self else { break }
                for event in batch.events {
                    self.applyEvent(event)
                }
                if batch.disconnected { break }
            }
        }
    }

    @discardableResult
    public func teardown() -> Task<Void, Never>? {
        modelPopoverPresented = false
        permissionPopoverPresented = false
        pollGeneration += 1
        pollTask?.cancel()
        pollTask = nil
        controlRestoreTask?.cancel()
        controlRestoreTask = nil
        restoringControlsInFlight = false
        turnFinishedDuringControlRestore = false
        stream?.closeStream()
        stream = nil
        return enqueueTranscriptWrite()
    }

    public func syncOverview(_ next: SessionOverviewInfo) {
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
        if self.permissionMode != next.protocol.permissionMode {
            self.permissionMode = next.protocol.permissionMode
        }
        let nextLocked = next.protocol.permissionLocked || next.role == .verify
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
        if !exited && (!controls.models.isEmpty || !controls.thoughtLevels.isEmpty) {
            maybeRestorePreferredControls()
        }
    }

    @discardableResult
    public func restoreFromTranscriptJSON(_ raw: String) -> Bool {
        let parsed = parseTranscriptJson(raw: raw)
        if transcriptIsTruncated(raw: raw) {
            transcriptTruncated = true
        }
        guard !parsed.isEmpty else { return false }
        appendRestoredEntries(parsed, prepend: false)
        restoredHistory = true
        forceScrollToBottomCounter += 1
        return true
    }

    @discardableResult
    public func applyReplayedEntries(_ entries: [ReplayedEntryInfo]) -> Bool {
        guard !restoredHistory, !entries.isEmpty else { return false }
        let json = transcriptFromReplayedEntries(entries: entries)
        let parsed = parseTranscriptJson(raw: json)
        guard !parsed.isEmpty else { return false }
        appendRestoredEntries(parsed, prepend: true)
        restoredHistory = true
        markTranscriptDirty()
        enqueueTranscriptWrite()
        forceScrollToBottomCounter += 1
        return true
    }

    private func checkReplayedEntriesIfNeeded() async {
        guard !restoredHistory, !replayChecked, let host else { return }
        replayChecked = true
        let sid = sessionId
        let replayed: [ReplayedEntryInfo] = await Task.detached(priority: .utility) {
            (try? host.sessionReplayedEntries(sessionId: sid)) ?? []
        }.value
        if !Task.isCancelled, !replayed.isEmpty {
            _ = applyReplayedEntries(replayed)
        }
    }

    private func appendRestoredEntries(_ entries: [TranscriptEntryInfo], prepend: Bool) {
        var projected: [ChatTimelineItem] = []
        projected.reserveCapacity(entries.count)
        for entry in entries {
            switch entry {
            case let .user(text):
                projected.append(.user(id: UUID(), text: text))
            case let .governance(origin, text):
                projected.append(.governance(id: UUID(), origin: origin, text: text, expanded: false))
            case let .assistant(info):
                var steps: [TraceStepModel] = []
                for thought in info.thoughts {
                    nextSyntheticItemId += 1
                    steps.append(.thought(.init(itemId: nextSyntheticItemId, text: thought, expanded: false)))
                }
                for tool in info.tools {
                    nextSyntheticItemId += 1
                    let title = tool.title?.trimmingCharacters(in: .whitespacesAndNewlines)
                    let display = (title?.isEmpty == false ? title! : (tool.kind ?? L10n.string("chat.tool.default")))
                    steps.append(.tool(.init(
                        itemId: nextSyntheticItemId,
                        title: display,
                        kind: tool.kind,
                        status: tool.status,
                        output: tool.output ?? "",
                        expanded: false
                    )))
                }
                let approvals: [ApprovalRowModel] = info.approvals.enumerated().map { idx, appr in
                    ApprovalRowModel(
                        approvalId: UInt64(9_000_000 + idx),
                        title: appr.title,
                        offersAllowAlways: false,
                        decisionSent: true,
                        disposition: appr.disposition
                    )
                }
                let turn = AssistantTurnModel(
                    turnId: nil,
                    text: info.text,
                    steps: steps,
                    traceExpanded: false,
                    traceUserToggled: false,
                    approvals: approvals,
                    isStreaming: false,
                    status: info.status,
                    resolvedModel: info.model,
                    usage: info.usage
                )
                projected.append(.assistant(turn))
            }
        }
        if prepend {
            timeline.insert(contentsOf: projected, at: 0)
        } else {
            timeline.append(contentsOf: projected)
        }
    }

    public func applyEvent(_ event: HostSessionEventInfo) {
        switch event {
        case let .queueUpdated(items):
            queuedUserTurns = items
            onActivityStateChanged?()

        case let .turnSubmitted(turnId, text, origin):
            guard appliedSubmittedTurnIds.insert(turnId).inserted else { return }
            if origin == .user {
                // Deduplicate identical trailing user entry when replaying initial events right after transcript load.
                let alreadyRestored = restoredHistory && timeline.contains {
                    if case let .user(_, existing) = $0 { return existing == text }
                    return false
                }
                if case let .user(_, existing) = timeline.last, existing == text {
                    // Already restored from local transcript.
                } else if !alreadyRestored {
                    timeline.append(.user(id: UUID(), text: text))
                }
            } else {
                let alreadyRestored = restoredHistory && timeline.contains {
                    if case let .governance(_, existingOrigin, existingText, _) = $0 {
                        return existingOrigin == origin && existingText == text
                    }
                    return false
                }
                if case let .governance(_, existingOrigin, existingText, _) = timeline.last,
                   existingOrigin == origin,
                   existingText == text {
                    // Already restored.
                } else if !alreadyRestored {
                    timeline.append(.governance(id: UUID(), origin: origin, text: text, expanded: false))
                }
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
            Task { [weak self] in
                await self?.refreshControlsFromHost()
                await self?.checkReplayedEntriesIfNeeded()
            }

        case let .controlsUpdated(nextControls):
            controls = nextControls
            maybeRestorePreferredControls()

        case let .turnStarted(turnId):
            guard !completedTurnIds.contains(turnId) else { return }
            _ = ensureAssistantTurn(turnId: turnId)
            sessionState = .running
            onActivityStateChanged?()
            softScrollToBottomCounter += 1

        case let .textDelta(turnId, _, text):
            guard !completedTurnIds.contains(turnId) else { return }
            mutateAssistantTurn(turnId: turnId) { model in
                model.text.append(text)
            }
            markTranscriptDirty()
            softScrollToBottomCounter += 1

        case let .thoughtDelta(turnId, itemId, text):
            guard !completedTurnIds.contains(turnId), !text.isEmpty else { return }
            mutateAssistantTurn(turnId: turnId) { model in
                if case var .thought(step) = model.steps.last, step.itemId == itemId {
                    step.text.append(text)
                    model.steps[model.steps.count - 1] = .thought(step)
                } else {
                    model.steps.append(.thought(.init(itemId: itemId, text: text, expanded: false)))
                }
            }
            markTranscriptDirty()
            softScrollToBottomCounter += 1

        case let .toolUpdated(update):
            guard !completedTurnIds.contains(update.turnId) else { return }
            let formattedOutput = Self.formatToolOutput(
                content: update.content,
                structuredContent: update.structuredContent
            )
            let resolvedTitle: String = {
                if let raw = update.title?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
                    return raw
                }
                if let kind = update.kind?.trimmingCharacters(in: .whitespacesAndNewlines), !kind.isEmpty {
                    return kind
                }
                return L10n.string("chat.tool.default")
            }()
            mutateAssistantTurn(turnId: update.turnId) { model in
                if let idx = model.steps.firstIndex(where: {
                    if case let .tool(step) = $0 { return step.itemId == update.itemId }
                    return false
                }), case var .tool(step) = model.steps[idx] {
                    if let title = update.title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
                        step.title = title
                    }
                    if let kind = update.kind { step.kind = kind }
                    if let status = update.status { step.status = status }
                    if !formattedOutput.isEmpty { step.output = formattedOutput }
                    model.steps[idx] = .tool(step)
                } else {
                    model.steps.append(.tool(.init(
                        itemId: update.itemId,
                        title: resolvedTitle,
                        kind: update.kind,
                        status: update.status,
                        output: formattedOutput,
                        expanded: false
                    )))
                }
            }
            markTranscriptDirty()
            softScrollToBottomCounter += 1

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
                hiddenAutoApprovals[request.id] = (turnId: request.turnId, row: row)
                return
            }
            sessionState = .awaitingApproval
            mutateAssistantTurn(turnId: request.turnId) { model in
                if !model.approvals.contains(where: { $0.approvalId == request.id }) {
                    model.approvals.append(row)
                }
            }
            softScrollToBottomCounter += 1

        case let .approvalResolved(id, disposition):
            if let hidden = hiddenAutoApprovals.removeValue(forKey: id) {
                if disposition != .allowed {
                    var revealed = hidden.row
                    revealed.decisionSent = true
                    revealed.disposition = disposition
                    mutateAssistantTurn(turnId: hidden.turnId) { model in
                        if !model.approvals.contains(where: { $0.approvalId == id }) {
                            model.approvals.append(revealed)
                        }
                    }
                    markTranscriptDirty()
                    enqueueTranscriptWrite()
                    softScrollToBottomCounter += 1
                }
                return
            }
            var hasUnresolved = false
            for idx in timeline.indices {
                guard case var .assistant(model) = timeline[idx] else { continue }
                var changed = false
                for aIdx in model.approvals.indices {
                    if model.approvals[aIdx].approvalId == id {
                        model.approvals[aIdx].decisionSent = true
                        model.approvals[aIdx].disposition = disposition
                        changed = true
                    }
                    if !model.approvals[aIdx].isResolved {
                        hasUnresolved = true
                    }
                }
                if changed {
                    timeline[idx] = .assistant(model)
                    markTranscriptDirty()
                    enqueueTranscriptWrite()
                }
            }
            if !hasUnresolved && sessionState == .awaitingApproval {
                sessionState = .running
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
                if !model.traceUserToggled {
                    model.traceExpanded = false
                }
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
            enqueueTranscriptWrite()
            softScrollToBottomCounter += 1

        case let .error(code, _, _, detail):
            let localized = ErrorLocalizer.localizeProtocolError(code: code, detail: detail)
            showLocalizedError(localized)

        case let .exited(code, signal, requested, _):
            markExited(code: code, signal: signal, requested: requested)
        }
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
        for idx in timeline.indices {
            if case var .assistant(model) = timeline[idx], model.isStreaming {
                model.isStreaming = false
                model.status = .failed
                timeline[idx] = .assistant(model)
                markTranscriptDirty()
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
        restoringControlsInFlight = false
        turnFinishedDuringControlRestore = false
        modelPopoverPresented = false
        permissionPopoverPresented = false
        if transcriptDirty {
            enqueueTranscriptWrite()
        }
    }

    // MARK: - User Actions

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
        Task { [weak self] in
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
            guard let self else { return }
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
        guard canCancelWithEscape else { return }
        sessionState = .cancelling
        guard let host else { return }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.cancelTurn(sessionId: sid)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            if case let .failure(error) = result {
                guard let self else { return }
                if self.sessionState == .cancelling {
                    self.sessionState = self.overview.protocol.state
                }
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func withdrawQueuedTurn(queuedId: UInt64) {
        guard let host else { return }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<String?, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    let withdrawn = try host.cancelQueuedTurn(sessionId: sid, queuedId: queuedId)
                    return .success(withdrawn)
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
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
        for idx in timeline.indices {
            guard case var .assistant(model) = timeline[idx] else { continue }
            if let aIdx = model.approvals.firstIndex(where: { $0.approvalId == approvalId }) {
                guard !model.approvals[aIdx].decisionSent else { return }
                model.approvals[aIdx].decisionSent = true
                timeline[idx] = .assistant(model)
                break
            }
        }
        guard let host else { return }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.decideApproval(sessionId: sid, approvalId: approvalId, decision: decision)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            if case let .failure(error) = result {
                guard let self else { return }
                let localized = ErrorLocalizer.localizeHostError(error)
                if localized.message != L10n.string("error.approval_expired") {
                    for index in self.timeline.indices {
                        guard case var .assistant(model) = self.timeline[index],
                              let pending = model.approvals.firstIndex(where: { $0.approvalId == approvalId }),
                              !model.approvals[pending].isResolved else { continue }
                        model.approvals[pending].decisionSent = false
                        self.timeline[index] = .assistant(model)
                    }
                }
                self.showLocalizedError(localized)
            }
        }
    }

    public func selectModel(_ modelId: String) {
        modelPopoverPresented = false
        guard !isBusy, controls.currentModelId != modelId else { return }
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
            return
        }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionModel(sessionId: sid, modelId: modelId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case .success:
                await self.refreshControlsFromHost(triggerRestore: false)
                let confirmed = self.controls.currentModelId?.trimmingCharacters(in: .whitespacesAndNewlines)
                let savedModel = (confirmed?.isEmpty == false ? confirmed! : modelId)
                self.controlPreferences.saveModel(
                    savedModel,
                    thoughtLevelId: self.controls.currentThoughtLevelId,
                    clearThoughtIfUnsupported: self.controls.thoughtLevels.isEmpty,
                    for: engineId
                )
            case let .failure(error):
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func selectThoughtLevel(_ levelId: String) {
        modelPopoverPresented = false
        guard !isBusy, controls.currentThoughtLevelId != levelId else { return }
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
            return
        }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionThoughtLevel(sessionId: sid, levelId: levelId)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case .success:
                await self.refreshControlsFromHost(triggerRestore: false)
                let confirmed = self.controls.currentThoughtLevelId?.trimmingCharacters(in: .whitespacesAndNewlines)
                let savedLevel = (confirmed?.isEmpty == false ? confirmed! : levelId)
                self.controlPreferences.saveThoughtLevel(
                    savedLevel,
                    modelId: self.controls.currentModelId,
                    for: engineId
                )
            case let .failure(error):
                self.showLocalizedError(ErrorLocalizer.localizeHostError(error))
            }
        }
    }

    public func selectPermissionMode(_ mode: PermissionModeInfo) {
        permissionPopoverPresented = false
        guard !effectivePermissionLocked, permissionMode != mode else { return }
        if mode == .interactive && !canSwitchPermissionLive {
            return
        }
        guard let host else {
            permissionMode = mode
            if mode == .readOnly {
                permissionLocked = true
            }
            if mode != .autoApprove {
                revealHiddenAutoApprovals()
            }
            return
        }
        let sid = sessionId
        Task { [weak self] in
            let result: Result<Void, Error> = await Task.detached(priority: .userInitiated) {
                do {
                    try host.setSessionPermissionMode(sessionId: sid, mode: mode)
                    return .success(())
                } catch {
                    return .failure(error)
                }
            }.value
            guard let self else { return }
            switch result {
            case .success:
                self.permissionMode = mode
                if mode == .readOnly {
                    self.permissionLocked = true
                }
                if mode != .autoApprove {
                    self.revealHiddenAutoApprovals()
                }
            case let .failure(error):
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

    public func toggleTraceGroup(turnItemId: UUID) {
        guard let idx = timeline.firstIndex(where: { $0.id == turnItemId }),
              case var .assistant(model) = timeline[idx] else {
            return
        }
        model.traceUserToggled = true
        model.traceExpanded.toggle()
        timeline[idx] = .assistant(model)
    }

    public func toggleTraceStep(turnItemId: UUID, stepId: String) {
        guard let idx = timeline.firstIndex(where: { $0.id == turnItemId }),
              case var .assistant(model) = timeline[idx],
              let sIdx = model.steps.firstIndex(where: { $0.id == stepId }) else {
            return
        }
        switch model.steps[sIdx] {
        case var .thought(step):
            step.expanded.toggle()
            model.steps[sIdx] = .thought(step)
        case var .tool(step):
            step.expanded.toggle()
            model.steps[sIdx] = .tool(step)
        }
        timeline[idx] = .assistant(model)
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
        var out: [TranscriptEntryInfo] = []
        out.reserveCapacity(timeline.count)
        for item in timeline {
            switch item {
            case let .user(_, text):
                out.append(.user(text: text))
            case let .governance(_, origin, text, _):
                out.append(.governance(origin: origin, text: text))
            case let .assistant(model):
                guard model.shouldPersistInTranscript else { continue }
                let thoughts = model.steps.compactMap { step -> String? in
                    if case let .thought(t) = step, !t.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        return t.text
                    }
                    return nil
                }
                let tools = model.steps.compactMap { step -> TranscriptToolInfo? in
                    if case let .tool(t) = step {
                        return TranscriptToolInfo(
                            title: t.title,
                            kind: t.kind,
                            status: t.status,
                            output: t.output.isEmpty ? nil : t.output
                        )
                    }
                    return nil
                }
                let approvals = model.approvals.compactMap { appr -> TranscriptApprovalInfo? in
                    guard let disposition = appr.disposition else { return nil }
                    return TranscriptApprovalInfo(title: appr.title, disposition: disposition)
                }
                out.append(.assistant(item: TranscriptAssistantInfo(
                    text: model.text,
                    thoughts: thoughts,
                    tools: tools,
                    approvals: approvals,
                    status: model.status,
                    model: model.resolvedModel,
                    usage: model.usage
                )))
            }
        }
        return out
    }

    public func transcriptJSONSnapshot() -> String {
        encodeTranscriptJson(entries: snapshotTranscriptEntries())
    }

    private func markTranscriptDirty() {
        transcriptRevision += 1
        transcriptDirty = true
    }

    public func persistTranscriptNow() async {
        await enqueueTranscriptWrite()?.value
    }

    @discardableResult
    private func enqueueTranscriptWrite() -> Task<Void, Never>? {
        let revision = transcriptRevision
        if enqueuedTranscriptRevision == revision { return transcriptWrite }
        guard savedTranscriptRevision != revision, let host else { return transcriptWrite }
        let entries = snapshotTranscriptEntries()
        guard !entries.isEmpty else { return transcriptWrite }
        let previous = transcriptWrite
        let sid = sessionId
        enqueuedTranscriptRevision = revision
        let write = Task { [weak self] in
            await previous?.value
            let saveResult: Result<Bool, Error> = await Task.detached(priority: .utility) {
                do {
                    let json = encodeTranscriptJson(entries: entries)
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
                self.showLocalizedError(LocalizedSessionError(
                    message: L10n.string("chat.transcript_save_error"),
                    retryable: false
                ))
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
                if !model.approvals.contains(where: { $0.approvalId == entry.row.approvalId }) {
                    model.approvals.append(entry.row)
                }
            }
        }
        if !exited && sessionState != .cancelling {
            sessionState = .awaitingApproval
        }
        softScrollToBottomCounter += 1
    }

    private var isEligibleForEnginePreferenceRestore: Bool {
        overview.jobId == nil
            && !isResumedSession
            && !restoredHistory
            && !userSelectedControlsInSession
            && (overview.requestedModel?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
    }

    private nonisolated static func isTurnBusyError(_ error: Error) -> Bool {
        if let ffi = error as? AnulusFfiError {
            switch ffi {
            case let .Operation(message), let .Invalid(message):
                let lower = message.lowercased()
                return lower.contains("turnbusy") || lower.contains("turn_busy") || lower.contains("turn is active")
            default:
                return false
            }
        }
        let lower = error.localizedDescription.lowercased()
        return lower.contains("turnbusy") || lower.contains("turn_busy")
    }

    public func maybeRestorePreferredControls() {
        guard !exited,
              isEligibleForEnginePreferenceRestore,
              !appliedEnginePreferenceRestore,
              !restoringControlsInFlight,
              let host else {
            return
        }
        guard !controls.models.isEmpty || !controls.thoughtLevels.isEmpty else {
            return
        }
        guard let preference = controlPreferences.preference(for: overview.engine) else {
            appliedEnginePreferenceRestore = true
            pendingDeferredControlRestore = false
            return
        }

        let savedModelID = preference.modelId?.trimmingCharacters(in: .whitespacesAndNewlines)
        let savedThoughtID = preference.thoughtLevelId?.trimmingCharacters(in: .whitespacesAndNewlines)
        let hasSavedThought = savedThoughtID.map { !$0.isEmpty } ?? false
        let waitingForThoughtCatalog = hasSavedThought && controls.thoughtLevels.isEmpty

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

        guard targetModelID != nil || targetThoughtID != nil else {
            if waitingForThoughtCatalog {
                pendingDeferredControlRestore = true
            } else {
                appliedEnginePreferenceRestore = true
                pendingDeferredControlRestore = false
            }
            return
        }

        if isBusy {
            pendingDeferredControlRestore = true
            return
        }

        pendingDeferredControlRestore = false
        restoringControlsInFlight = true
        turnFinishedDuringControlRestore = false
        let sid = sessionId
        controlRestoreTask = Task { [weak self] in
            let outcome: (appliedAny: Bool, hitTurnBusy: Bool) = await Task.detached(priority: .utility) {
                var appliedAny = false
                var hitTurnBusy = false
                if let targetModelID {
                    do {
                        try host.setSessionModel(sessionId: sid, modelId: targetModelID)
                        appliedAny = true
                    } catch {
                        if Self.isTurnBusyError(error) {
                            hitTurnBusy = true
                        }
                    }
                }
                if !hitTurnBusy, let targetThoughtID {
                    do {
                        try host.setSessionThoughtLevel(sessionId: sid, levelId: targetThoughtID)
                        appliedAny = true
                    } catch {
                        if Self.isTurnBusyError(error) {
                            hitTurnBusy = true
                        }
                    }
                }
                return (appliedAny, hitTurnBusy)
            }.value

            guard let self, !Task.isCancelled else { return }
            self.restoringControlsInFlight = false
            self.controlRestoreTask = nil

            if outcome.hitTurnBusy {
                let finishedMeanwhile = self.turnFinishedDuringControlRestore
                self.turnFinishedDuringControlRestore = false
                if !self.userSelectedControlsInSession {
                    self.pendingDeferredControlRestore = true
                    if finishedMeanwhile && !self.isBusy && !self.exited {
                        self.maybeRestorePreferredControls()
                    }
                }
                return
            }
            self.turnFinishedDuringControlRestore = false
            if outcome.appliedAny {
                await self.refreshControlsFromHost(triggerRestore: false)
                if let savedThoughtID, !savedThoughtID.isEmpty,
                   !self.userSelectedControlsInSession,
                   self.controls.thoughtLevels.contains(where: { $0.id == savedThoughtID }),
                   self.controls.currentThoughtLevelId != savedThoughtID {
                    self.maybeRestorePreferredControls()
                    return
                }
            }
            if waitingForThoughtCatalog && self.controls.thoughtLevels.isEmpty {
                self.pendingDeferredControlRestore = true
            } else {
                self.appliedEnginePreferenceRestore = true
                self.pendingDeferredControlRestore = false
            }
        }
    }

    private func refreshControlsFromHost(triggerRestore: Bool = true) async {
        guard let host else { return }
        let sid = sessionId
        let fetched: SessionControlsInfo? = await Task.detached(priority: .utility) {
            try? host.sessionControls(sessionId: sid)
        }.value
        if let fetched, self.controls != fetched {
            self.controls = fetched
        }
        if triggerRestore {
            maybeRestorePreferredControls()
        }
    }

    public nonisolated static func formatToolOutput(
        content: [String],
        structuredContent: [String]
    ) -> String {
        var parts: [String] = []
        for raw in content {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                parts.append(trimmed)
            }
        }
        let structured = formatStructuredContent(structuredContent)
        if !structured.isEmpty {
            parts.append(structured)
        }
        return parts.joined(separator: "\n")
    }

    private nonisolated static func formatStructuredContent(_ items: [String]) -> String {
        var parts: [String] = []
        for raw in items {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            if let data = trimmed.data(using: .utf8),
               let obj = try? JSONSerialization.jsonObject(with: data) {
                if let str = obj as? String {
                    parts.append(str)
                } else if let dict = obj as? [String: Any], let text = dict["text"] as? String {
                    parts.append(text)
                } else if let pretty = try? JSONSerialization.data(withJSONObject: obj, options: [.prettyPrinted, .sortedKeys]),
                          let prettyStr = String(data: pretty, encoding: .utf8) {
                    parts.append(prettyStr)
                } else {
                    parts.append(trimmed)
                }
            } else {
                parts.append(trimmed)
            }
        }
        return parts.joined(separator: "\n")
    }
}
