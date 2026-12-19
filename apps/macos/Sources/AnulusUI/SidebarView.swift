import AnulusCore
import SwiftUI

/// Left pane: monochrome-first three-tier workspace tree, quiet pending dispatch strip,
/// semantic multi-agent batch disclosure, monochrome task ledger, history popover, and footer.
public struct SidebarView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Bindable var store: AppStore

    public init(store: AppStore) {
        self.store = store
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }

    public var body: some View {
        VStack(spacing: 0) {
            topBar

            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 12) {
                    if !store.overview.pendingDispatches.isEmpty {
                        ForEach(store.overview.pendingDispatches, id: \.jobId) { pending in
                            PendingDispatchStrip(
                                pending: pending,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onAllow: { store.confirmDispatch(jobId: pending.jobId, allow: true) },
                                onDeny: { store.confirmDispatch(jobId: pending.jobId, allow: false) }
                            )
                        }
                    }

                    ForEach(store.sidebarSections) { section in
                        VStack(alignment: .leading, spacing: 1) {
                            Text(section.title)
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(.tertiary)
                                .padding(.horizontal, 8)
                                .padding(.top, 4)
                                .padding(.bottom, 3)

                            if section.role == .l3 {
                                ForEach(section.l3Entries) { entry in
                                    switch entry {
                                    case let .workspace(wsNode):
                                        WorkspaceSectionView(
                                            node: wsNode,
                                            store: store,
                                            dark: dark,
                                            increasedContrast: increasedContrast
                                        )
                                    case let .group(group):
                                        L3GroupDisclosureView(
                                            group: group,
                                            collapsed: store.collapsedL3Groups.contains(group.id),
                                            store: store,
                                            dark: dark,
                                            increasedContrast: increasedContrast
                                        )
                                    }
                                }
                            } else {
                                ForEach(section.workspaces) { wsNode in
                                    WorkspaceSectionView(
                                        node: wsNode,
                                        store: store,
                                        dark: dark,
                                        increasedContrast: increasedContrast
                                    )
                                }
                            }
                        }
                    }
                }
                .padding(.horizontal, 8)
                .padding(.top, 2)
                .padding(.bottom, 12)
            }
            .scrollIndicators(.automatic)

            footerBar
        }
        .frame(maxHeight: .infinity)
    }

    /// Top 52pt region aligns with native macOS traffic lights (leading edge kept clear)
    /// and places the 34pt glass collapse button on the trailing edge.
    private var topBar: some View {
        HStack {
            Spacer(minLength: 76)
            GlassCircleButton(
                systemImage: "sidebar.left",
                label: L10n.string("sidebar.collapse"),
                accessibilityID: "sidebar-collapse-button"
            ) {
                store.leftSidebarVisible = false
            }
        }
        .padding(.leading, 16)
        .padding(.trailing, 12)
        .frame(height: ChromeMetrics.topBarHeight)
    }

    private var footerBar: some View {
        HStack(spacing: 4) {
            SidebarFooterButton(
                systemImage: "chart.bar",
                title: L10n.string("sidebar.stats"),
                dark: dark,
                increasedContrast: increasedContrast,
                accessibilityID: "sidebar-stats-button"
            ) {
                store.openStatsSheet()
            }

            SidebarFooterButton(
                systemImage: "gearshape",
                title: L10n.string("sidebar.settings"),
                dark: dark,
                increasedContrast: increasedContrast,
                accessibilityID: "sidebar-settings-button"
            ) {
                store.openSettingsSheet()
            }

            if !store.overview.diagnostics.isEmpty {
                Button {
                    store.openDiagnosticsSheet()
                } label: {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(ChromePalette.amber(dark: dark))
                        .frame(width: 28, height: 28)
                        .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
                }
                .buttonStyle(.plain)
                .help(L10n.string("diagnostics.title"))
                .accessibilityLabel(L10n.string("diagnostics.title"))
            }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 7)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }
}

private struct PendingDispatchStrip: View {
    let pending: PendingDispatchInfo
    let dark: Bool
    let increasedContrast: Bool
    let onAllow: () -> Void
    let onDeny: () -> Void

    var body: some View {
        let headline: String = pending.role == .l2Handoff
            ? "\(L10n.string("role.handoff")) · \(pending.target)"
            : "\(pending.taskId) · \(L10n.string("dispatch.awaiting_approval"))"
        let subtitle: String = "\(SidebarProjection.localizedRole(pending.role)) · \(pending.target)"

        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Circle()
                    .fill(ChromePalette.amber(dark: dark))
                    .frame(width: 6.5, height: 6.5)
                Text(headline)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Text(subtitle)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .padding(.leading, 12.5)

            HStack(spacing: 6) {
                Button(L10n.string("action.allow"), action: onAllow)
                    .buttonStyle(CompactStripButtonStyle(prominent: true, dark: dark, increasedContrast: increasedContrast))
                Button(L10n.string("action.deny"), action: onDeny)
                    .buttonStyle(CompactStripButtonStyle(prominent: false, dark: dark, increasedContrast: increasedContrast))
            }
            .padding(.leading, 12.5)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(
                    ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
        .padding(.horizontal, 2)
    }
}

private struct CompactStripButtonStyle: ButtonStyle {
    let prominent: Bool
    let dark: Bool
    let increasedContrast: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(prominent ? Color.white : Color.primary)
            .padding(.horizontal, 9)
            .frame(height: 23)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                    .fill(prominent
                        ? Color.accentColor.opacity(configuration.isPressed ? 0.85 : 1.0)
                        : ChromePalette.glassFallbackFill(dark: dark, increasedContrast: increasedContrast))
            )
            .overlay {
                if !prominent {
                    RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                        .strokeBorder(
                            ChromePalette.glassFallbackBorder(dark: dark, increasedContrast: increasedContrast),
                            lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                        )
                }
            }
    }
}

private struct WorkspaceSectionView: View {
    let node: SidebarWorkspaceNode
    @Bindable var store: AppStore
    let dark: Bool
    let increasedContrast: Bool

    @State private var headHovered = false

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            HStack(spacing: 1) {
                WorkspaceRootRowButton(
                    name: node.displayName,
                    tooltip: node.workspace.id,
                    dark: dark,
                    increasedContrast: increasedContrast
                ) {
                    store.browseWorkspace(node.workspace)
                }

                WorkspaceMiniIconButton(
                    systemImage: "clock",
                    label: L10n.string("sidebar.history"),
                    parentHovered: headHovered,
                    dark: dark,
                    increasedContrast: increasedContrast
                ) {
                    store.openHistoryPopover(for: node.workspace.id)
                }
                .popover(
                    isPresented: Binding(
                        get: { store.historyWorkspaceId == node.workspace.id },
                        set: { presented in
                            if !presented && store.historyWorkspaceId == node.workspace.id {
                                store.historyWorkspaceId = nil
                            }
                        }
                    ),
                    arrowEdge: .trailing
                ) {
                    WorkspaceHistoryPopoverView(
                        workspaceId: node.workspace.id,
                        entries: store.historyEntries,
                        loading: store.loadingHistory,
                        onSelect: { entry in store.resumeHistoryEntry(entry) }
                    )
                }

                WorkspaceMiniIconButton(
                    systemImage: "plus",
                    label: L10n.string("sidebar.new_session"),
                    parentHovered: headHovered,
                    dark: dark,
                    increasedContrast: increasedContrast
                ) {
                    store.presentNewSessionSheet(for: node.workspace)
                }
            }
            .onHover { headHovered = $0 }

            ForEach(node.sessions) { sessionNode in
                SidebarSessionRow(
                    node: sessionNode,
                    selected: store.activeSessionId == sessionNode.id,
                    indented: true,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onSelect: { store.selectSession(sessionNode.id) },
                    onKillSession: { store.killSession(sessionNode.id) }
                )

                if !sessionNode.directChildren.isEmpty || !sessionNode.batches.isEmpty {
                    HStack(alignment: .top, spacing: 7) {
                        Rectangle()
                            .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                            .frame(width: 1)
                            .padding(.vertical, 2)

                        VStack(alignment: .leading, spacing: 1) {
                            ForEach(sessionNode.directChildren) { child in
                                SidebarSessionRow(
                                    node: child,
                                    selected: store.activeSessionId == child.id,
                                    indented: false,
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    onSelect: { store.selectSession(child.id) },
                                    onKillSession: { store.killSession(child.id) }
                                )
                            }

                            ForEach(sessionNode.batches) { batch in
                                SidebarBatchDisclosureView(
                                    batch: batch,
                                    expanded: store.expandedBatches.contains(batch.id),
                                    activeSessionId: store.activeSessionId,
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    onToggle: { store.toggleBatchExpanded(batch.id) },
                                    onSelectSession: { sid in store.selectSession(sid) },
                                    onKillSession: { sid in store.killSession(sid) }
                                )
                            }
                        }
                    }
                    .padding(.leading, 20)
                    .padding(.vertical, 1)
                }
            }

            if !node.tasks.isEmpty {
                SidebarTaskDisclosureSection(
                    node: node,
                    expanded: store.expandedTaskWorkspaces.contains(node.workspace.id),
                    showCompleted: store.showCompletedTaskWorkspaces.contains(node.workspace.id),
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onToggleExpanded: { store.toggleTasksExpanded(node.workspace.id) },
                    onToggleCompleted: { store.toggleCompletedTasks(node.workspace.id) },
                    onOpenTask: { task in store.openTaskInInspector(task) },
                    onSignOff: { task in store.signOffTask(workspace: task.workspace, taskId: task.taskId) }
                )
            }
        }
    }
}

private struct L3GroupDisclosureView: View {
    let group: SidebarWorkspaceGroup
    let collapsed: Bool
    @Bindable var store: AppStore
    let dark: Bool
    let increasedContrast: Bool
    @State private var hovered = false

    var body: some View {
        let tip = "\(group.parent) · \(group.workspaces.count)"
        VStack(alignment: .leading, spacing: 1) {
            Button {
                store.toggleL3GroupCollapsed(group.id)
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: collapsed ? "chevron.right" : "chevron.down")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)

                    Text(group.parent)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Spacer(minLength: 4)

                    Text("\(group.workspaces.count)")
                        .font(.system(size: 11))
                        .monospacedDigit()
                        .foregroundStyle(.tertiary)
                }
                .padding(.horizontal, 7)
                .frame(height: 25)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .onHover { hovered = $0 }
            .help(tip)
            .accessibilityLabel(tip)

            if !collapsed {
                HStack(alignment: .top, spacing: 6) {
                    Rectangle()
                        .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                        .frame(width: 1)
                        .padding(.vertical, 2)

                    VStack(alignment: .leading, spacing: 1) {
                        ForEach(group.workspaces) { wsNode in
                            WorkspaceSectionView(
                                node: wsNode,
                                store: store,
                                dark: dark,
                                increasedContrast: increasedContrast
                            )
                        }
                    }
                }
                .padding(.leading, 11)
                .padding(.vertical, 1)
            }
        }
    }
}

private struct SidebarTaskDisclosureSection: View {
    let node: SidebarWorkspaceNode
    let expanded: Bool
    let showCompleted: Bool
    let dark: Bool
    let increasedContrast: Bool
    let onToggleExpanded: () -> Void
    let onToggleCompleted: () -> Void
    let onOpenTask: (SidebarTaskNode) -> Void
    let onSignOff: (SidebarTaskNode) -> Void
    @State private var headerHovered = false
    @State private var toggleHovered = false

    var body: some View {
        let headerLabel = L10n.string("sidebar.tasks.header")
        let onlyCompleted = node.activeTasks.isEmpty
        VStack(alignment: .leading, spacing: 1) {
            Button(action: onToggleExpanded) {
                HStack(spacing: 6) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)

                    Text(headerLabel)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)

                    Spacer(minLength: 4)

                    if node.hasTaskAttention {
                        Circle()
                            .fill(ChromePalette.amber(dark: dark))
                            .frame(width: 6, height: 6)
                    }

                    if !node.activeTasks.isEmpty {
                        Text("\(node.activeTasks.count)")
                            .font(.system(size: 11))
                            .monospacedDigit()
                            .foregroundStyle(.tertiary)
                    }
                }
                .padding(.horizontal, 7)
                .frame(height: 24)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(headerHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .onHover { headerHovered = $0 }
            .help(headerLabel)
            .accessibilityLabel(headerLabel)

            if expanded {
                if onlyCompleted {
                    taskGroupsList(node.completedTaskGroups)
                } else {
                    taskGroupsList(node.activeTaskGroups)
                    if !node.completedTasks.isEmpty {
                        let toggleText = showCompleted
                            ? L10n.string("sidebar.tasks.hide_completed")
                            : L10n.format("sidebar.tasks.show_completed", Int64(clamping: node.completedTasks.count))
                        Button(action: onToggleCompleted) {
                            Text(toggleText)
                                .font(.system(size: 11, weight: .medium))
                                .foregroundStyle(toggleHovered ? .primary : .tertiary)
                                .padding(.horizontal, 8)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .frame(height: 22)
                                .background(
                                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                        .fill(toggleHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                                )
                                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
                        }
                        .buttonStyle(.plain)
                        .onHover { toggleHovered = $0 }

                        if showCompleted {
                            taskGroupsList(node.completedTaskGroups)
                        }
                    }
                }
            }
        }
        .padding(.leading, 10)
        .padding(.top, 4)
    }

    @ViewBuilder
    private func taskGroupsList(_ groups: [SidebarTaskGroup]) -> some View {
        let showGroupHeaders = groups.count > 1 || groups.contains { $0.project != nil }
        VStack(alignment: .leading, spacing: 1) {
            ForEach(groups) { group in
                if showGroupHeaders {
                    Text(group.project ?? L10n.string("sidebar.tasks.root"))
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .padding(.horizontal, 8)
                        .padding(.top, 3)
                        .padding(.bottom, 1)
                }
                ForEach(group.tasks) { task in
                    SidebarTaskRow(
                        task: task,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onOpen: { onOpenTask(task) },
                        onSignOff: { onSignOff(task) }
                    )
                }
            }
        }
        .padding(.leading, 6)
    }
}

private struct WorkspaceRootRowButton: View {
    let name: String
    let tooltip: String
    let dark: Bool
    let increasedContrast: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: "folder")
                    .font(.system(size: 13, weight: .regular))
                    .foregroundStyle(Color.accentColor.opacity(0.88))
                Text(name)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 2)
            }
            .padding(.horizontal, 7)
            .frame(height: 27)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help(tooltip)
    }
}

private struct WorkspaceMiniIconButton: View {
    let systemImage: String
    let label: String
    let parentHovered: Bool
    let dark: Bool
    let increasedContrast: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 12, weight: .regular))
                .foregroundStyle(hovered ? .primary : .tertiary)
                .opacity(hovered ? 1.0 : (parentHovered ? 0.92 : 0.58))
                .frame(width: 24, height: 24)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help(label)
        .accessibilityLabel(label)
    }
}

private struct SidebarSessionRow: View {
    let node: SidebarSessionNode
    let selected: Bool
    let indented: Bool
    let dark: Bool
    let increasedContrast: Bool
    let onSelect: () -> Void
    let onKillSession: () -> Void
    @State private var hovered = false

    var body: some View {
        let isExited = node.visualState == .exited
        Button(action: onSelect) {
            HStack(spacing: 7) {
                statusDot
                    .frame(width: 12, height: 12)

                Text(node.displayName)
                    .font(.system(size: 12.5, weight: selected ? .medium : .regular))
                    .foregroundStyle(isExited && !selected ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 4)

                if node.isReadOnlyLocked {
                    Image(systemName: "lock")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.tertiary)
                }

                if node.unreadCount > 0 {
                    Text("\(node.unreadCount)")
                        .font(.system(size: 11, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(Color.accentColor)
                        .padding(.horizontal, 2)
                }
            }
            .padding(.horizontal, 8)
            .frame(height: indented ? 28 : 27)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(selected
                        ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast)
                        : (hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear))
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .padding(.leading, indented ? 10 : 0)
        .onHover { hovered = $0 }
        .contextMenu {
            if node.canTerminate {
                Button(L10n.string("action.stop_session"), role: .destructive) {
                    onKillSession()
                }
            }
        }
        .help(node.tooltip)
        .accessibilityLabel(node.tooltip)
    }

    @ViewBuilder
    private var statusDot: some View {
        switch node.visualState {
        case .running:
            Circle()
                .fill(Color.accentColor)
                .frame(width: 6, height: 6)
        case .attention:
            Circle()
                .fill(ChromePalette.amber(dark: dark))
                .frame(width: 6, height: 6)
        case .ready:
            Circle()
                .strokeBorder(Color.secondary.opacity(0.65), lineWidth: 1.25)
                .frame(width: 6.5, height: 6.5)
        case .exited:
            Circle()
                .fill(Color.secondary.opacity(0.35))
                .frame(width: 6, height: 6)
        }
    }
}

private struct SidebarBatchDisclosureView: View {
    let batch: SidebarBatchNode
    let expanded: Bool
    let activeSessionId: String?
    let dark: Bool
    let increasedContrast: Bool
    let onToggle: () -> Void
    let onSelectSession: (String) -> Void
    let onKillSession: (String) -> Void
    @State private var hovered = false

    var body: some View {
        VStack(alignment: .leading, spacing: 1) {
            Button(action: onToggle) {
                HStack(spacing: 6) {
                    Image(systemName: expanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)

                    Text(batch.title)
                        .font(.system(size: 12.5, weight: .regular))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Spacer(minLength: 4)

                    Text(batch.progressText)
                        .font(.system(size: 11))
                        .monospacedDigit()
                        .foregroundStyle(.tertiary)

                    if batch.isAllVerify {
                        Image(systemName: "lock")
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(.tertiary)
                    }
                }
                .padding(.horizontal, 7)
                .frame(height: 27)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
                )
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .onHover { hovered = $0 }
            .help(batch.tooltip)
            .accessibilityLabel(batch.tooltip)

            if expanded {
                HStack(alignment: .top, spacing: 7) {
                    Rectangle()
                        .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        .frame(width: 1)
                        .padding(.vertical, 2)

                    VStack(alignment: .leading, spacing: 1) {
                        ForEach(batch.children) { member in
                            SidebarSessionRow(
                                node: member,
                                selected: activeSessionId == member.id,
                                indented: false,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onSelect: { onSelectSession(member.id) },
                                onKillSession: { onKillSession(member.id) }
                            )
                        }
                    }
                }
                .padding(.leading, 9)
                .padding(.vertical, 1)
            }
        }
    }
}

private struct SidebarTaskRow: View {
    let task: SidebarTaskNode
    let dark: Bool
    let increasedContrast: Bool
    let onOpen: () -> Void
    let onSignOff: () -> Void
    @State private var rowHovered = false
    @State private var signHovered = false

    var body: some View {
        HStack(spacing: 2) {
            Button(action: onOpen) {
                HStack(spacing: 7) {
                    taskIcon
                        .frame(width: 13, height: 13)

                    Text(task.title)
                        .font(.system(size: 12))
                        .foregroundStyle(task.status == .completed ? .tertiary : .secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)

                    Spacer(minLength: 4)
                }
                .padding(.leading, 8)
                .padding(.trailing, task.canSignOff ? 4 : 8)
                .frame(height: 26)
                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
            }
            .buttonStyle(.plain)
            .help(task.tooltip)
            .accessibilityLabel(task.tooltip)

            if task.canSignOff {
                Button(action: onSignOff) {
                    Image(systemName: "checkmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(signHovered ? Color.accentColor : .secondary)
                        .frame(width: 22, height: 22)
                        .background(
                            RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
                                .fill(signHovered ? Color.accentColor.opacity(dark ? 0.18 : 0.11) : .clear)
                        )
                        .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                }
                .buttonStyle(.plain)
                .padding(.trailing, 4)
                .onHover { signHovered = $0 }
                .help(L10n.string("task.sign_off"))
                .accessibilityLabel(L10n.string("task.sign_off"))
            }
        }
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                .fill(rowHovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
        )
        .onHover { rowHovered = $0 }
    }

    @ViewBuilder
    private var taskIcon: some View {
        if task.awaitingApproval || task.status == .needsHuman {
            Image(systemName: "record.circle")
                .font(.system(size: 11.5, weight: .regular))
                .foregroundStyle(ChromePalette.amber(dark: dark))
        } else {
            switch task.status {
            case .completed:
                Image(systemName: "checkmark.circle")
                    .font(.system(size: 11.5, weight: .regular))
                    .foregroundStyle(.tertiary)
            case .running:
                Image(systemName: "circle.inset.filled")
                    .font(.system(size: 11.5, weight: .regular))
                    .foregroundStyle(Color.accentColor)
            case .rework, .blocked:
                Image(systemName: "exclamationmark.circle")
                    .font(.system(size: 11.5, weight: .regular))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
            case .pending, .pendingVerification, .needsHuman:
                Image(systemName: "circle")
                    .font(.system(size: 11.5, weight: .regular))
                    .foregroundStyle(.tertiary)
            }
        }
    }
}

private struct SidebarFooterButton: View {
    let systemImage: String
    let title: String
    let dark: Bool
    let increasedContrast: Bool
    let accessibilityID: String
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: systemImage)
                    .font(.system(size: 12.5, weight: .regular))
                Text(title)
                    .font(.system(size: 12, weight: .medium))
            }
            .foregroundStyle(hovered ? .primary : .secondary)
            .frame(maxWidth: .infinity)
            .frame(height: 28)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
        .help(title)
        .accessibilityLabel(title)
        .accessibilityIdentifier(accessibilityID)
    }
}

/// Workspace-level recoverable history popover.
public struct WorkspaceHistoryPopoverView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast

    let workspaceId: String
    let entries: [SessionHistoryEntryInfo]
    let loading: Bool
    let onSelect: (SessionHistoryEntryInfo) -> Void

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }

    public var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("\(L10n.string("sidebar.history")) · \(workspaceId)")
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(.tertiary)
                .padding(.horizontal, 8)
                .padding(.top, 4)

            if loading {
                HStack(spacing: 6) {
                    ProgressView().controlSize(.small)
                    Text(L10n.string("common.loading"))
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, minHeight: 72)
            } else if entries.isEmpty {
                Text(L10n.string("history.empty"))
                    .font(.system(size: 12))
                    .foregroundStyle(.tertiary)
                    .frame(maxWidth: .infinity, minHeight: 72)
            } else {
                ScrollView(.vertical) {
                    LazyVStack(alignment: .leading, spacing: 1) {
                        ForEach(entries, id: \.sessionId) { entry in
                            HistoryPopoverRow(
                                entry: entry,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onSelect: { onSelect(entry) }
                            )
                        }
                    }
                }
                .frame(maxHeight: 220)
            }
        }
        .padding(8)
        .frame(width: 282)
    }
}

private struct HistoryPopoverRow: View {
    let entry: SessionHistoryEntryInfo
    let dark: Bool
    let increasedContrast: Bool
    let onSelect: () -> Void
    @State private var hovered = false

    var body: some View {
        let title = entry.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? (entry.label ?? entry.engine)
            : entry.title
        let timeLabel = SidebarProjection.formatRelativeHistoryTime(updatedAtMs: entry.updatedAtMs)

        Button(action: onSelect) {
            HStack(spacing: 7) {
                VStack(alignment: .leading, spacing: 1.5) {
                    Text(title)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Text(timeLabel)
                        .font(.system(size: 10.5))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                Text(entry.engine)
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1.5)
                    .background(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
                    )
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                    .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

/// Native modal sheet for creating a new session under any workspace.
public struct NewSessionSheetView: View {
    let initialDraft: NewSessionDraft
    @State private var draft: NewSessionDraft
    let choices: HostChoicesInfo
    let onCancel: () -> Void
    let onCreate: (NewSessionDraft) -> Void

    init(
        initialDraft: NewSessionDraft,
        choices: HostChoicesInfo,
        onCancel: @escaping () -> Void,
        onCreate: @escaping (NewSessionDraft) -> Void
    ) {
        self.initialDraft = initialDraft
        _draft = State(initialValue: initialDraft)
        self.choices = choices
        self.onCancel = onCancel
        self.onCreate = onCreate
    }

    private var profiles: [String] {
        choices.profiles.contains(draft.profile) ? choices.profiles : choices.profiles + [draft.profile]
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(L10n.string("sidebar.new_session"))
                    .font(.system(size: 14, weight: .semibold))
                Spacer()
                Button(action: onCancel) {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .help(L10n.string("action.close"))
                .accessibilityLabel(L10n.string("action.close"))
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)

            Divider()

            Form {
                LabeledContent(L10n.string("new_session.workspace")) {
                    Text(draft.workspace.id)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }

                Picker(L10n.string("new_session.profile"), selection: $draft.profile) {
                    ForEach(profiles, id: \.self) { profile in
                        Text(profile).tag(profile)
                    }
                }

                Picker(L10n.string("new_session.engine"), selection: $draft.engine) {
                    Text(L10n.string("new_session.route_by_profile")).tag("")
                    ForEach(choices.engines, id: \.self) { engine in
                        Text(engine).tag(engine)
                    }
                }

                TextField(
                    L10n.string("new_session.model"),
                    text: $draft.model,
                    prompt: Text(L10n.string("new_session.model_placeholder"))
                )

                TextField(
                    L10n.string("new_session.name"),
                    text: $draft.label,
                    prompt: Text(L10n.string("new_session.name_placeholder"))
                )

                Picker(L10n.string("new_session.proxy"), selection: $draft.proxyMode) {
                    Text(L10n.string("proxy.follow_rules")).tag(NewSessionDraft.ProxyModeChoice.followRules)
                    Text(L10n.string("proxy.force_enable")).tag(NewSessionDraft.ProxyModeChoice.forceEnable)
                    Text(L10n.string("proxy.force_disable")).tag(NewSessionDraft.ProxyModeChoice.forceDisable)
                }
            }
            .formStyle(.grouped)
            .scrollContentBackground(.hidden)
            .padding(.horizontal, 6)

            Divider()

            HStack {
                Spacer()
                Button(L10n.string("action.cancel"), action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button(L10n.string("action.create")) { onCreate(draft) }
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(.borderedProminent)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
        }
        .frame(width: 432)
    }
}
