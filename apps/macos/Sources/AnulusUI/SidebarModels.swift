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

public struct SidebarTaskGroup: Identifiable, Equatable, Sendable {
    public var id: String { project ?? "__root__" }
    public let project: String?
    public let tasks: [SidebarTaskNode]
}

public struct SidebarWorkspaceNode: Identifiable, Equatable, Sendable {
    public var id: String { workspace.id }
    public let workspace: WorkspaceOverviewInfo
    public let displayName: String
    public let sessions: [SidebarSessionNode]
    public let tasks: [SidebarTaskNode]
    public let activeTasks: [SidebarTaskNode]
    public let completedTasks: [SidebarTaskNode]
    public let activeTaskGroups: [SidebarTaskGroup]
    public let completedTaskGroups: [SidebarTaskGroup]
    public let hasTaskAttention: Bool
}

public struct SidebarWorkspaceGroup: Identifiable, Equatable, Sendable {
    public var id: String { parent }
    public let parent: String
    public let workspaces: [SidebarWorkspaceNode]
}

public enum SidebarL3Entry: Identifiable, Equatable, Sendable {
    case workspace(SidebarWorkspaceNode)
    case group(SidebarWorkspaceGroup)

    public var id: String {
        switch self {
        case let .workspace(node): return "ws::\(node.id)"
        case let .group(group): return "grp::\(group.id)"
        }
    }
}

public struct SidebarTierSection: Identifiable, Equatable, Sendable {
    public var id: String { title }
    public let role: RoleInfo
    public let title: String
    public let workspaces: [SidebarWorkspaceNode]
    public let l3Entries: [SidebarL3Entry]
}

/// Projects `HostOverviewInfo` into the calm three-tier sidebar tree with semantic batch grouping.
public enum SidebarProjection {
    public static func buildSections(from overview: HostOverviewInfo) -> [SidebarTierSection] {
        let tiers: [(RoleInfo, String)] = [
            (.l1, L10n.string("sidebar.tier.l1")),
            (.l2Interactive, L10n.string("sidebar.tier.l2")),
            (.l3, L10n.string("sidebar.tier.l3")),
        ]
        return tiers.map { role, title in
            let rawWorkspaces = overview.workspaces.filter { $0.role == role }
            if role == .l3 {
                var parentCounts: [String: Int] = [:]
                for ws in rawWorkspaces {
                    if let parent = ws.parent {
                        parentCounts[parent, default: 0] += 1
                    }
                }
                let built = rawWorkspaces.map { ws -> SidebarWorkspaceNode in
                    let shouldStrip = ws.parent.flatMap { parentCounts[$0] }.map { $0 >= 2 } ?? false
                    let displayName = shouldStrip
                        ? stripParentPrefix(ws.id, parent: ws.parent)
                        : ws.id
                    return buildWorkspace(ws, displayName: displayName, overview: overview)
                }
                var entries: [SidebarL3Entry] = []
                var emittedGroups: Set<String> = []
                for node in built {
                    if let parent = node.workspace.parent, (parentCounts[parent] ?? 0) >= 2 {
                        if emittedGroups.insert(parent).inserted {
                            let members = built.filter { $0.workspace.parent == parent }
                            entries.append(.group(SidebarWorkspaceGroup(parent: parent, workspaces: members)))
                        }
                    } else {
                        entries.append(.workspace(node))
                    }
                }
                return SidebarTierSection(role: role, title: title, workspaces: built, l3Entries: entries)
            }
            let workspaces = rawWorkspaces.map { buildWorkspace($0, displayName: $0.id, overview: overview) }
            return SidebarTierSection(role: role, title: title, workspaces: workspaces, l3Entries: [])
        }
    }

    private static func stripParentPrefix(_ id: String, parent: String?) -> String {
        guard let parent, !parent.isEmpty else { return id }
        let prefix = parent.hasSuffix("/") ? parent : "\(parent)/"
        guard id.hasPrefix(prefix) else { return id }
        let trimmed = String(id.dropFirst(prefix.count))
        return trimmed.isEmpty ? id : trimmed
    }

    private static func groupTasks(_ tasks: [SidebarTaskNode]) -> [SidebarTaskGroup] {
        var order: [String?] = []
        var grouped: [String?: [SidebarTaskNode]] = [:]
        for task in tasks {
            if grouped[task.project] == nil {
                order.append(task.project)
                grouped[task.project] = []
            }
            grouped[task.project]?.append(task)
        }
        return order.map { key in
            SidebarTaskGroup(project: key, tasks: grouped[key] ?? [])
        }
    }

    private static func buildWorkspace(
        _ workspace: WorkspaceOverviewInfo,
        displayName: String,
        overview: HostOverviewInfo
    ) -> SidebarWorkspaceNode {
        var workspaceSessions = overview.sessions.filter { $0.workspace == workspace.id }
        let displayableWorkspaces = Set(overview.workspaces.filter { $0.role == .l2Interactive }.map(\.id))
        let parentIDs = Set(overview.sessions.filter {
            ($0.role == .l2Interactive || $0.role == .l2Handoff) && displayableWorkspaces.contains($0.workspace)
        }.map(\.sessionId))
        workspaceSessions.removeAll { session in
            // A handoff appears at the top level of its target workspace.
            guard session.role != .l2Handoff, let parentId = session.parentSessionId else { return false }
            return parentIDs.contains(parentId)
        }
        workspaceSessions.sort { lhs, rhs in
            (lhs.role == .l2Handoff ? 1 : 0) < (rhs.role == .l2Handoff ? 1 : 0)
        }

        let sessionNodes = workspaceSessions.map { session in
            buildSessionNode(session, overview: overview, isChild: false, includeChildren: parentIDs.contains(session.sessionId))
        }

        var idCounts: [String: Int] = [:]
        let tasks = overview.tasks
            .filter { $0.workspace == workspace.id }
            .map { task -> SidebarTaskNode in
                let label = task.derived.awaitingApproval
                    ? L10n.string("status.approval")
                    : localizedTaskStatus(task.derived.status)
                var tipParts = [task.taskId, task.title, label]
                if let planPath = task.planPath, !planPath.isEmpty {
                    tipParts.append(L10n.string("task.open_plan_hint"))
                }
                let tip = tipParts.joined(separator: " · ")
                let needsAttention = task.derived.awaitingApproval
                    || task.derived.status == .needsHuman
                    || task.derived.status == .rework
                    || task.derived.status == .blocked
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
                    canSignOff: task.derived.status == .needsHuman,
                    needsAttention: needsAttention,
                    project: task.project,
                    planPath: task.planPath,
                    planLine: task.planLine,
                    statusLabel: label,
                    tooltip: tip
                )
            }
        let activeTasks = tasks.filter { $0.status != .completed }
        let completedTasks = tasks.filter { $0.status == .completed }

        return SidebarWorkspaceNode(
            workspace: workspace,
            displayName: displayName,
            sessions: sessionNodes,
            tasks: tasks,
            activeTasks: activeTasks,
            completedTasks: completedTasks,
            activeTaskGroups: groupTasks(activeTasks),
            completedTaskGroups: groupTasks(completedTasks),
            hasTaskAttention: activeTasks.contains(where: \.needsAttention)
        )
    }

    private static func buildSessionNode(
        _ session: SessionOverviewInfo,
        overview: HostOverviewInfo,
        isChild: Bool,
        includeChildren: Bool
    ) -> SidebarSessionNode {
        let name = sessionDisplayName(session, isChild: isChild)
        let state = visualState(for: session)
        let mode = session.protocol.permissionMode
        let isLocked = session.role == .verify || session.protocol.permissionLocked || mode == .readOnly
        let unread = session.protocol.pendingInboxCount
        var tipParts = [name, state.localizedLabel]
        if isLocked {
            tipParts += [mode.localizedLabel, L10n.string("permission.locked_tooltip")]
        }
        if unread > 0 {
            tipParts.append(L10n.format("sidebar.unread_receipts", Int64(clamping: unread)))
        }
        let tooltip = tipParts.joined(separator: " · ")

        guard includeChildren else {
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

        let allChildren = overview.sessions.filter {
            $0.parentSessionId == session.sessionId && $0.role != .l2Handoff
        }
        let parentBatches = overview.batches.filter { $0.parentSessionId == session.sessionId }
        let batchIDs = Set(parentBatches.map(\.batchId))
        let directChildren = allChildren
            .filter { child in child.batchId.map { !batchIDs.contains($0) } ?? true }
            .map { buildSessionNode($0, overview: overview, isChild: true, includeChildren: false) }

        let batchNodes: [SidebarBatchNode] = parentBatches.map { batch in
            let members = allChildren
                .filter { $0.batchId == batch.batchId }
                .map { buildSessionNode($0, overview: overview, isChild: true, includeChildren: false) }
            let allVerify = !members.isEmpty && members.allSatisfy { $0.session.role == .verify }
            let prefix = allVerify
                ? L10n.string("role.verify")
                : L10n.string("sidebar.batch.parallel")
            let title = "\(prefix) · \(batch.taskId)"
            let progress = "\(batch.completed)/\(batch.total)"
            let tip = allVerify
                ? L10n.format("sidebar.batch.verify_tooltip", batch.taskId, Int64(clamping: batch.total))
                : L10n.format("sidebar.batch.parallel_tooltip", batch.taskId, Int64(clamping: batch.total))
            return SidebarBatchNode(
                batchId: batch.batchId,
                parentSessionId: batch.parentSessionId,
                taskId: batch.taskId,
                title: title,
                progressText: progress,
                isAllVerify: allVerify,
                tooltip: tip,
                children: members
            )
        }

        return SidebarSessionNode(
            session: session,
            displayName: name,
            visualState: state,
            isReadOnlyLocked: isLocked,
            unreadCount: unread,
            tooltip: tooltip,
            directChildren: directChildren,
            batches: batchNodes
        )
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

    public static func sessionDisplayName(_ session: SessionOverviewInfo, isChild: Bool) -> String {
        if let custom = session.label?.trimmingCharacters(in: .whitespacesAndNewlines), !custom.isEmpty {
            return custom
        }
        if session.role == .l2Handoff {
            let detail: String? = isChild
                ? session.workspace
                : (session.handoffOrigin ?? session.taskId)
            if let detail, !detail.isEmpty {
                return "\(L10n.string("role.handoff")) · \(detail)"
            }
            return L10n.string("role.handoff")
        }
        if let task = session.taskId, !task.isEmpty {
            if session.role == .verify {
                return "\(L10n.string("role.verify")) · \(task)"
            }
            if isChild {
                let leaf = URL(fileURLWithPath: session.cwd).lastPathComponent
                if !leaf.isEmpty {
                    return "\(task) · \(leaf)"
                }
            }
            return task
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
