import AnulusCore
import Foundation

/// Monochrome-first session indicator state matching the v3 macOS baseline.
public enum SidebarSessionVisualState: Equatable, Sendable {
    case running
    case attention(reason: AttentionReason)
    case ready
    case exited

    public enum AttentionReason: Equatable, Sendable {
        case approval
        case waitingReply
    }

    public var localizedLabel: String {
        switch self {
        case .running:
            return L10n.string("status.running")
        case .attention(.approval):
            return L10n.string("status.approval")
        case .attention(.waitingReply):
            return L10n.string("status.waiting_reply")
        case .ready:
            return L10n.string("status.ready")
        case .exited:
            return L10n.string("status.exited")
        }
    }
}

public struct SidebarSessionNode: Identifiable, Equatable, Sendable {
    public var id: String { session.sessionId }
    public let session: SessionOverviewInfo
    public let displayName: String
    public let visualState: SidebarSessionVisualState
    public let isReadOnlyLocked: Bool
    public let unreadCount: UInt64
    public let tooltip: String
    public let directChildren: [SidebarSessionNode]
    public let batches: [SidebarBatchNode]

    public var canTerminate: Bool { visualState != .exited }

    public init(
        session: SessionOverviewInfo,
        displayName: String,
        visualState: SidebarSessionVisualState,
        isReadOnlyLocked: Bool,
        unreadCount: UInt64,
        tooltip: String,
        directChildren: [SidebarSessionNode],
        batches: [SidebarBatchNode]
    ) {
        self.session = session
        self.displayName = displayName
        self.visualState = visualState
        self.isReadOnlyLocked = isReadOnlyLocked
        self.unreadCount = unreadCount
        self.tooltip = tooltip
        self.directChildren = directChildren
        self.batches = batches
    }
}

public struct SidebarBatchNode: Identifiable, Equatable, Sendable {
    public var id: String { "\(parentSessionId)::\(batchId)" }
    public let batchId: String
    public let parentSessionId: String
    public let taskId: String
    public let title: String
    public let progressText: String
    public let isAllVerify: Bool
    public let tooltip: String
    public let children: [SidebarSessionNode]

    public init(
        batchId: String,
        parentSessionId: String,
        taskId: String,
        title: String,
        progressText: String,
        isAllVerify: Bool,
        tooltip: String,
        children: [SidebarSessionNode]
    ) {
        self.batchId = batchId
        self.parentSessionId = parentSessionId
        self.taskId = taskId
        self.title = title
        self.progressText = progressText
        self.isAllVerify = isAllVerify
        self.tooltip = tooltip
        self.children = children
    }
}

public struct SidebarTaskNode: Identifiable, Equatable, Sendable {
    public let id: String
    public let workspace: String
    public let taskId: String
    public let title: String
    public let status: TaskStatusInfo
    public let awaitingApproval: Bool
    public let canSignOff: Bool
    public let needsAttention: Bool
    public let project: String?
    public let planPath: String?
    public let planLine: UInt32?
    public let statusLabel: String
    public let tooltip: String
}

public struct SidebarWorkspaceNode: Identifiable, Equatable, Sendable {
    public var id: String { workspace.id }
    public let workspace: WorkspaceOverviewInfo
    public let displayName: String
    public let sessions: [SidebarSessionNode]
    public let batches: [SidebarBatchNode]

    public init(
        workspace: WorkspaceOverviewInfo,
        displayName: String,
        sessions: [SidebarSessionNode],
        batches: [SidebarBatchNode] = []
    ) {
        self.workspace = workspace
        self.displayName = displayName
        self.sessions = sessions
        self.batches = batches
    }
}

public struct SidebarTierSection: Identifiable, Equatable, Sendable {
    public var id: String { title }
    public let role: RoleInfo
    public let title: String
    public let workspaces: [SidebarWorkspaceNode]
}

/// Projects `HostOverviewInfo` into the minimalist unified three-tier sidebar tree
/// and top-level pending sign-off notifications.
public enum SidebarProjection {
    public static func buildSections(from overview: HostOverviewInfo) -> [SidebarTierSection] {
        let tiers: [(RoleInfo, String)] = [
            (.l1, L10n.string("sidebar.tier.l1")),
            (.l2Interactive, L10n.string("sidebar.tier.l2")),
            (.l3, L10n.string("sidebar.tier.l3")),
        ]
        return tiers.map { role, title in
            let workspaces = overview.workspaces
                .filter { $0.role == role }
                .map { buildWorkspace($0, overview: overview) }
            return SidebarTierSection(role: role, title: title, workspaces: workspaces)
        }
    }

    public static func pendingSignOffTasks(from overview: HostOverviewInfo) -> [SidebarTaskNode] {
        var idCounts: [String: Int] = [:]
        return overview.tasks
            .filter { $0.derived.status == .needsHuman }
            .map { task -> SidebarTaskNode in
                let label = task.derived.awaitingApproval
                    ? L10n.string("status.approval")
                    : localizedTaskStatus(task.derived.status)
                var tipParts = [task.taskId, task.title, label]
                if let planPath = task.planPath, !planPath.isEmpty {
                    tipParts.append(L10n.string("task.open_plan_hint"))
                }
                let tip = tipParts.joined(separator: " · ")
                let baseId = "\(task.workspace)::\(task.project ?? "")::\(task.planPath ?? "")::\(task.planLine.map(String.init) ?? "")::\(task.taskId)"
                let seq = idCounts[baseId, default: 0]
                idCounts[baseId] = seq + 1
                let nodeId = seq == 0 ? baseId : "\(baseId)#\(seq)"
                return SidebarTaskNode(
                    id: nodeId,
                    workspace: task.workspace,
                    taskId: task.taskId,
                    title: task.title,
                    status: task.derived.status,
                    awaitingApproval: task.derived.awaitingApproval,
                    canSignOff: true,
                    needsAttention: true,
                    project: task.project,
                    planPath: task.planPath,
                    planLine: task.planLine,
                    statusLabel: label,
                    tooltip: tip
                )
            }
    }

    private static func buildWorkspace(
        _ workspace: WorkspaceOverviewInfo,
        overview: HostOverviewInfo
    ) -> SidebarWorkspaceNode {
        var workspaceSessions = overview.sessions.filter { $0.workspace == workspace.id }
        workspaceSessions.sort { lhs, rhs in
            (lhs.role == .l2Handoff ? 1 : 0) < (rhs.role == .l2Handoff ? 1 : 0)
        }

        var batchNodes: [SidebarBatchNode] = []
        var batchedSessionIDs: Set<String> = []
        if workspace.role == .l3 {
            for batch in overview.batches {
                let members = workspaceSessions.filter {
                    $0.batchId == batch.batchId && $0.parentSessionId == batch.parentSessionId
                }
                guard members.count > 1 || (batch.total > 1 && !members.isEmpty) else { continue }
                batchedSessionIDs.formUnion(members.map(\.sessionId))
                let memberNodes = members.map {
                    buildSessionNode($0, isChild: true)
                }
                let allVerify = !memberNodes.isEmpty && memberNodes.allSatisfy { $0.session.role == .verify }
                let prefix = allVerify
                    ? L10n.string("role.verify")
                    : L10n.string("sidebar.batch.parallel")
                let title = "\(prefix) · \(batch.taskId)"
                let progress = "\(batch.completed)/\(batch.total)"
                let tip = allVerify
                    ? L10n.format("sidebar.batch.verify_tooltip", batch.taskId, Int64(clamping: batch.total))
                    : L10n.format("sidebar.batch.parallel_tooltip", batch.taskId, Int64(clamping: batch.total))
                batchNodes.append(SidebarBatchNode(
                    batchId: batch.batchId,
                    parentSessionId: batch.parentSessionId,
                    taskId: batch.taskId,
                    title: title,
                    progressText: progress,
                    isAllVerify: allVerify,
                    tooltip: tip,
                    children: memberNodes
                ))
            }
        }

        let sessionNodes = workspaceSessions
            .filter { !batchedSessionIDs.contains($0.sessionId) }
            .map { buildSessionNode($0, isChild: $0.parentSessionId != nil && $0.role != .l2Handoff) }

        return SidebarWorkspaceNode(
            workspace: workspace,
            displayName: workspace.id,
            sessions: sessionNodes,
            batches: batchNodes
        )
    }

    private static func buildSessionNode(
        _ session: SessionOverviewInfo,
        isChild: Bool
    ) -> SidebarSessionNode {
        let name = sessionDisplayName(session, isChild: isChild)
        let state = visualState(for: session)
        let mode = session.protocol.permissionMode
        let isLocked = session.role == .verify || session.protocol.permissionLocked || mode == .readOnly
        let unread = session.protocol.pendingInboxCount
        let cwdLeaf = directoryLeafName(for: session.cwd)
        var tipParts = [name]
        if let cwdLeaf {
            tipParts.append(cwdLeaf)
        }
        tipParts.append(state.localizedLabel)
        if isLocked {
            tipParts += [mode.localizedLabel, L10n.string("permission.locked_tooltip")]
        }
        if unread > 0 {
            tipParts.append(L10n.format("sidebar.unread_receipts", Int64(clamping: unread)))
        }
        let tooltip = tipParts.joined(separator: " · ")

        return SidebarSessionNode(
            session: session,
            displayName: name,
            visualState: state,
            isReadOnlyLocked: isLocked,
            unreadCount: unread,
            tooltip: tooltip,
            directChildren: [],
            batches: []
        )
    }

    public static func directoryLeafName(for path: String) -> String? {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        let leaf = URL(fileURLWithPath: trimmed).lastPathComponent
        guard !leaf.isEmpty, leaf != "/", leaf != "." else { return nil }
        return leaf
    }

    public static func normalizedBriefVersion(_ raw: String?) -> String? {
        guard let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else {
            return nil
        }
        if trimmed.hasPrefix("v") || trimmed.hasPrefix("V") {
            let suffix = trimmed.dropFirst()
            return suffix.isEmpty ? nil : "v\(suffix)"
        }
        return "v\(trimmed)"
    }

    public static func visualState(for session: SessionOverviewInfo) -> SidebarSessionVisualState {
        if !session.protocol.pendingApprovals.isEmpty {
            return .attention(reason: .approval)
        }
        if session.waitingReply {
            return .attention(reason: .waitingReply)
        }
        if session.protocol.exit != nil || session.protocol.state == .exited {
            return .exited
        }
        switch session.protocol.state {
        case .ready:
            return .ready
        case .starting, .handshaking, .opening, .running, .awaitingApproval, .cancelling, .closing:
            return .running
        case .exited:
            return .exited
        }
    }

    public static func sessionDisplayName(_ session: SessionOverviewInfo, isChild: Bool = false) -> String {
        if let custom = session.label?.trimmingCharacters(in: .whitespacesAndNewlines), !custom.isEmpty {
            return custom
        }
        if session.role == .l2Handoff {
            let detail: String? = isChild
                ? session.workspace
                : (session.handoffOrigin ?? session.taskId)
            if let detail = detail?.trimmingCharacters(in: .whitespacesAndNewlines), !detail.isEmpty {
                return "\(L10n.string("role.handoff")) · \(detail)"
            }
            return L10n.string("role.handoff")
        }
        if (session.role == .l3 || session.role == .verify),
           let rawTask = session.taskId?.trimmingCharacters(in: .whitespacesAndNewlines),
           !rawTask.isEmpty {
            let engine = session.engine.trimmingCharacters(in: .whitespacesAndNewlines)
            var parts: [String] = []
            if session.role == .verify {
                parts.append(L10n.string("role.verify"))
            }
            parts.append(rawTask)
            if !engine.isEmpty {
                parts.append(engine)
            }
            let base = parts.joined(separator: " · ")
            if let version = normalizedBriefVersion(session.briefVersion) {
                return "\(base) (\(version))"
            }
            return base
        }
        if let title = session.title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
            return title
        }
        return session.engine
    }

    public static func localizedTaskStatus(_ status: TaskStatusInfo) -> String {
        switch status {
        case .pending: return L10n.string("status.pending")
        case .running: return L10n.string("status.running")
        case .pendingVerification: return L10n.string("status.pending_verification")
        case .rework: return L10n.string("status.rework")
        case .needsHuman: return L10n.string("status.needs_human")
        case .blocked: return L10n.string("status.blocked")
        case .completed: return L10n.string("status.completed")
        }
    }

    public static func localizedRole(_ role: RoleInfo) -> String {
        switch role {
        case .l1: return L10n.string("sidebar.tier.l1")
        case .l2Interactive: return L10n.string("sidebar.tier.l2")
        case .l2Handoff: return L10n.string("role.handoff")
        case .l3: return L10n.string("sidebar.tier.l3")
        case .verify: return L10n.string("role.verify")
        }
    }

    public static func formatRelativeHistoryTime(
        updatedAtMs: Int64,
        now: Date = Date(),
        calendar: Calendar = .current
    ) -> String {
        let nowMs = Int64(now.timeIntervalSince1970 * 1000)
        let diffSecs = max(0, (nowMs - updatedAtMs) / 1000)
        if diffSecs < 60 {
            return L10n.string("history.time.just_now")
        }
        if diffSecs < 3600 {
            return L10n.format("history.time.minutes_ago", diffSecs / 60)
        }
        let date = Date(timeIntervalSince1970: TimeInterval(updatedAtMs) / 1000.0)
        if calendar.isDateInToday(date) {
            if diffSecs < 3 * 3600 {
                return L10n.format("history.time.hours_ago", diffSecs / 3600)
            }
            let comps = calendar.dateComponents([.hour, .minute], from: date)
            let hhmm = String(format: "%02d:%02d", comps.hour ?? 0, comps.minute ?? 0)
            return "\(L10n.string("history.time.today")) \(hhmm)"
        }
        if calendar.isDateInYesterday(date) {
            return L10n.string("history.time.yesterday")
        }
        let sameYear = calendar.component(.year, from: date) == calendar.component(.year, from: now)
        let comps = calendar.dateComponents([.year, .month, .day], from: date)
        if sameYear {
            return String(format: "%02d-%02d", comps.month ?? 1, comps.day ?? 1)
        }
        return String(format: "%04d-%02d-%02d", comps.year ?? 2026, comps.month ?? 1, comps.day ?? 1)
    }

    public static func formatFileSize(_ bytes: Int64) -> String {
        if bytes < 1024 {
            return "\(bytes) B"
        }
        if bytes < 1024 * 1024 {
            return "\(max(1, bytes / 1024)) KB"
        }
        let mb = Double(bytes) / (1024.0 * 1024.0)
        return String(format: "%.1f MB", mb)
    }
}


extension PermissionModeInfo {
    var localizedLabel: String {
        switch self {
        case .interactive: L10n.string("permission.ask")
        case .autoApprove: L10n.string("permission.auto")
        case .readOnly: L10n.string("permission.read_only")
        }
    }
}
