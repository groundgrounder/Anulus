import AnulusCore
import SwiftUI

/// Left pane: minimalist unified three-tier workspace tree, on-demand diagnostics,
/// transient receipt and pending dispatch strips, semantic multi-agent batch disclosure, and history popover.
public struct SidebarView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var store: AppStore

    public init(store: AppStore) {
        self.store = store
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var prefersOpaqueSurface: Bool { increasedContrast || reduceTransparency }

    public var body: some View {
        let diagnostics = store.overview.diagnostics
        let pendingDispatches = store.overview.pendingDispatches
        let receipts = store.overview.undeliveredReceipts

        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 12) {
                if !store.configuredPeers.isEmpty {
                    hostSwitcherMenu
                }
                if !diagnostics.isEmpty || !pendingDispatches.isEmpty || !receipts.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        if !diagnostics.isEmpty {
                            SidebarDiagnosticsStrip(
                                count: diagnostics.count,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency,
                                onOpen: { store.openDiagnosticsSheet() }
                            )
                        }
                        ForEach(receipts, id: \.receiptId) { receipt in
                            SidebarNotice(
                                title: "\(L10n.string("receipt.undelivered")) · \(receipt.taskId)",
                                subtitle: receipt.workspace,
                                tooltip: receipt.summary,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ) {
                                if receipt.reportPath != nil {
                                    Button(L10n.string("receipt.view_report")) {
                                        Task { await store.openReceiptReport(receipt) }
                                    }
                                    .buttonStyle(CompactActionButtonStyle(prominent: false, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                                }
                                Button(L10n.string("receipt.dismiss")) {
                                    store.dismissReceipt(receipt.receiptId)
                                }
                                .buttonStyle(CompactActionButtonStyle(prominent: true, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                            }
                        }
                        ForEach(pendingDispatches, id: \.jobId) { pending in
                            PendingDispatchStrip(
                                pending: pending,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency,
                                onAllow: { store.confirmDispatch(jobId: pending.jobId, allow: true) },
                                onDeny: { store.confirmDispatch(jobId: pending.jobId, allow: false) }
                            )
                        }
                    }
                }

                ForEach(store.sidebarSections) { section in
                    VStack(alignment: .leading, spacing: 1) {
                        Text(section.title)
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .padding(.leading, 18)
                            .padding(.trailing, 8)
                            .padding(.top, 4)
                            .padding(.bottom, 3)

                        ForEach(section.workspaces) { wsNode in
                            WorkspaceSectionView(
                                node: wsNode,
                                store: store,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            )
                        }
                    }
                }
            }
            .padding(.horizontal, 8)
            .padding(.top, 6)
            .padding(.bottom, 12)
        }
        .scrollIndicators(.automatic)
        .scrollEdgeEffectStyle(.soft, for: .vertical)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background {
            if prefersOpaqueSurface {
                ChromePalette.sidebarSurface(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
                .ignoresSafeArea()
            }
        }
    }

    private var hostSwitcherMenu: some View {
        let activeLabel = store.activePeerId.map { "@\($0)" } ?? L10n.string("host.local")
        return Menu {
            Button {
                Task { await store.switchHost(to: nil) }
            } label: {
                if store.activePeerId == nil {
                    Label(L10n.string("host.local"), systemImage: "checkmark")
                } else {
                    Text(L10n.string("host.local"))
                }
            }
            Divider()
            ForEach(store.configuredPeers, id: \.peerId) { peer in
                Button {
                    Task { await store.switchHost(to: peer.peerId) }
                } label: {
                    if store.activePeerId == peer.peerId {
                        Label("@\(peer.peerId)", systemImage: "checkmark")
                    } else {
                        Text("@\(peer.peerId)")
                    }
                }
            }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "server.rack")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.secondary)
                Text(activeLabel)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 4)
                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 10, weight: .medium))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .accessibilityLabel(L10n.string("host.switcher.label"))
        .accessibilityIdentifier("sidebar-host-switcher")
    }
}

private struct SidebarDiagnosticsStrip: View {
    let count: Int
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let onOpen: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: onOpen) {
            HStack(spacing: 7) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
                Text(L10n.string("diagnostics.title"))
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 4)
                Text("\(count)")
                    .font(.system(size: 11, weight: .semibold))
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 1.5)
                    .background(
                        Capsule()
                            .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                    )
                Image(systemName: "chevron.right")
                    .font(.system(size: 9.5, weight: .semibold))
                    .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                    .fill(hovered
                          ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                          : ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
            )
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                    .strokeBorder(
                        ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency),
                        lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                    )
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 2)
        .onHover { hovered = $0 }
        .help(L10n.string("diagnostics.title"))
        .accessibilityLabel(L10n.string("diagnostics.title"))
        .accessibilityIdentifier("sidebar-diagnostics-strip")
    }
}

private struct PendingDispatchStrip: View {
    let pending: PendingDispatchInfo
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let onAllow: () -> Void
    let onDeny: () -> Void

    var body: some View {
        let headline: String = pending.role == .l2Handoff
            ? "\(L10n.string("role.handoff")) · \(pending.target)"
            : "\(pending.taskId) · \(L10n.string("dispatch.awaiting_approval"))"
        let subtitle: String = "\(SidebarProjection.localizedRole(pending.role)) · \(pending.target)"

        SidebarNotice(
            title: headline,
            subtitle: subtitle,
            tooltip: headline,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        ) {
            Button(L10n.string("action.allow"), action: onAllow)
                .buttonStyle(CompactActionButtonStyle(prominent: true, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
            Button(L10n.string("action.deny"), action: onDeny)
                .buttonStyle(CompactActionButtonStyle(prominent: false, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
        }
    }
}

private struct SidebarNotice<Actions: View>: View {
    let title: String
    let subtitle: String
    let tooltip: String
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    @ViewBuilder let actions: () -> Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Circle()
                    .fill(ChromePalette.amber(dark: dark))
                    .frame(width: 6.5, height: 6.5)
                Text(title)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }
            .help(tooltip)

            Text(subtitle)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.middle)
                .padding(.leading, 12.5)

            HStack(spacing: 6, content: actions)
            .padding(.leading, 12.5)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                .fill(ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                )
        )
        .padding(.horizontal, 2)
    }
}

private struct WorkspaceSectionView: View {
    let node: SidebarWorkspaceNode
    @Bindable var store: AppStore
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool

    @State private var headHovered = false
    @State private var chevronHovered = false

    var body: some View {
        let hasSessions = !node.sessions.isEmpty || !node.batches.isEmpty
        let isCollapsed = store.collapsedWorkspaces.contains(node.workspace.id)

        VStack(alignment: .leading, spacing: 1) {
            HStack(spacing: 1) {
                Group {
                    if hasSessions {
                        let toggleLabel = isCollapsed
                            ? L10n.string("sidebar.workspace.expand")
                            : L10n.string("sidebar.workspace.collapse")
                        Button {
                            store.toggleWorkspaceCollapsed(node.workspace.id)
                        } label: {
                            Image(systemName: isCollapsed ? "chevron.right" : "chevron.down")
                                .font(.system(size: 9, weight: .semibold))
                                .foregroundStyle(chevronHovered ? .primary : .tertiary)
                                .frame(width: 14, height: ChromeMetrics.sidebarRowHeight)
                                .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
                        }
                        .buttonStyle(.plain)
                        .onHover { chevronHovered = $0 }
                        .help(toggleLabel)
                        .accessibilityLabel(toggleLabel)
                    } else {
                        Color.clear
                            .frame(width: 14, height: ChromeMetrics.sidebarRowHeight)
                    }
                }

                WorkspaceRootRowButton(
                    name: node.displayName,
                    tooltip: node.workspace.id,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    store.browseWorkspace(node.workspace)
                }

                WorkspaceMiniIconButton(
                    systemImage: "clock",
                    label: L10n.string("sidebar.history"),
                    parentHovered: headHovered,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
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
                    .environment(\.anulusIncreasedContrastOverride, increasedContrast)
                    .environment(\.anulusReduceTransparencyOverride, reduceTransparency)
                }

                WorkspaceMiniIconButton(
                    systemImage: "plus",
                    label: L10n.string("sidebar.new_session"),
                    parentHovered: headHovered,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    store.presentNewSessionSheet(for: node.workspace)
                }
            }
            .onHover { headHovered = $0 }

            if !isCollapsed {
                ForEach(node.sessions) { sessionNode in
                    SidebarSessionRow(
                        node: sessionNode,
                        selected: store.activeSessionId == sessionNode.id,
                        indented: true,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency,
                        onSelect: { store.selectSession(sessionNode.id) },
                        onKillSession: { store.killSession(sessionNode.id) },
                        onDismissSession: { store.dismissExitedSession(sessionNode.id) }
                    )
                }

                ForEach(node.batches) { batch in
                    SidebarBatchDisclosureView(
                        batch: batch,
                        expanded: store.expandedBatches.contains(batch.id),
                        activeSessionId: store.activeSessionId,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency,
                        onToggle: { store.toggleBatchExpanded(batch.id) },
                        onSelectSession: { sid in store.selectSession(sid) },
                        onKillSession: { sid in store.killSession(sid) },
                        onDismissSession: { sid in store.dismissExitedSession(sid) }
                    )
                    .padding(.leading, 16)
                }
            }
        }
    }
}

private struct WorkspaceRootRowButton: View {
    let name: String
    let tooltip: String
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: "folder")
                    .font(.system(size: 13.5, weight: .regular))
                    .foregroundStyle(Color.accentColor)
                Text(name)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                Spacer(minLength: 2)
            }
            .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
            .frame(height: ChromeMetrics.sidebarRowHeight)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear)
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
    let reduceTransparency: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: ChromeMetrics.inlineActionIconSize, weight: .regular))
                .foregroundStyle(hovered ? .primary : .tertiary)
                .opacity(hovered ? 1.0 : (parentHovered ? 0.92 : 0.58))
                .frame(width: ChromeMetrics.inlineActionButtonSize, height: ChromeMetrics.inlineActionButtonSize)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear)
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
    let reduceTransparency: Bool
    let onSelect: () -> Void
    let onKillSession: () -> Void
    let onDismissSession: () -> Void
    @State private var hovered = false

    var body: some View {
        let isExited = node.visualState == .exited
        let fallback = ChromeSurfaceFallback(
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
        Button(action: onSelect) {
            HStack(spacing: 7) {
                statusDot
                    .frame(width: 12, height: 12)

                Text(node.displayName)
                    .font(.system(size: 13, weight: selected ? .medium : .regular))
                    .foregroundStyle(isExited && !selected ? .secondary : .primary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 4)

                if node.activeChildCount > 0 {
                    let summary = node.activeChildrenSummary ?? "\(node.activeChildCount)"
                    HStack(spacing: 3) {
                        Circle()
                            .fill(node.activeChildrenNeedAttention
                                ? ChromePalette.amber(dark: dark)
                                : Color.accentColor)
                            .frame(width: 5, height: 5)
                        Text("\(node.activeChildCount)")
                            .font(.system(size: 10.5, weight: .semibold))
                            .monospacedDigit()
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 4.5)
                    .padding(.vertical, 1.5)
                    .background(
                        Capsule()
                            .fill(ChromePalette.badgeFill(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ))
                    )
                    .overlay(
                        Capsule()
                            .strokeBorder(
                                ChromePalette.hairline(
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                ),
                                lineWidth: ChromeMetrics.hairlineWidth(
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                )
                            )
                    )
                    .help(summary)
                    .accessibilityLabel(summary)
                    .accessibilityIdentifier("sidebar-active-children-\(node.id)")
                }

                if node.isReadOnlyLocked {
                    Image(systemName: "lock")
                        .font(.system(size: 10.5, weight: .medium))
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
            .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
            .frame(height: ChromeMetrics.sidebarRowHeight)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(selected
                        ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                        : (hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear))
            )
            .overlay {
                if selected && fallback.prefersOpaqueSurface {
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .strokeBorder(
                            ChromePalette.selectionBorder(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ),
                            lineWidth: 1.0
                        )
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .padding(.leading, indented ? 16 : 0)
        .onHover { hovered = $0 }
        .contextMenu {
            if node.canTerminate {
                Button(L10n.string("action.stop_session"), role: .destructive) {
                    onKillSession()
                }
            }
            if node.canDismissFromList {
                Button(L10n.string("action.remove_from_list")) {
                    onDismissSession()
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
    let reduceTransparency: Bool
    let onToggle: () -> Void
    let onSelectSession: (String) -> Void
    let onKillSession: (String) -> Void
    let onDismissSession: (String) -> Void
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
                        .font(.system(size: 13, weight: .regular))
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
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(.tertiary)
                    }
                }
                .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
                .frame(height: ChromeMetrics.sidebarRowHeight)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear)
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
                        .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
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
                                reduceTransparency: reduceTransparency,
                                onSelect: { onSelectSession(member.id) },
                                onKillSession: { onKillSession(member.id) },
                                onDismissSession: { onDismissSession(member.id) }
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

/// Workspace-level recoverable history popover.
public struct WorkspaceHistoryPopoverView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride

    let workspaceId: String
    let entries: [SessionHistoryEntryInfo]
    let loading: Bool
    let onSelect: (SessionHistoryEntryInfo) -> Void

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var prefersOpaqueSurface: Bool { increasedContrast || reduceTransparency }

    public nonisolated static func resolvedSurfaceFill(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool
    ) -> Color? {
        guard increasedContrast || reduceTransparency else { return nil }
        return ChromePalette.glassFallbackFill(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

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
                                reduceTransparency: reduceTransparency,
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
        .background {
            if let fill = Self.resolvedSurfaceFill(
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency
            ) {
                fill.ignoresSafeArea()
            }
        }
    }
}

private struct HistoryPopoverRow: View {
    let entry: SessionHistoryEntryInfo
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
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
                        RoundedRectangle(cornerRadius: ChromeMetrics.badgeRadius, style: .continuous)
                            .fill(ChromePalette.badgeFill(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ))
                    )
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                    .fill(hovered ? ChromePalette.rowHover(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    ) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

/// Native modal sheet for creating a new session under any workspace.
public struct NewSessionSheetView: View {
    public static let preferredContentSize = NSSize(width: 432, height: 326)

    @State private var draft: NewSessionDraft
    let engines: [String]
    let onCancel: () -> Void
    let onCreate: (NewSessionDraft) -> Void

    init(
        initialDraft: NewSessionDraft,
        engines: [String],
        onCancel: @escaping () -> Void,
        onCreate: @escaping (NewSessionDraft) -> Void
    ) {
        _draft = State(initialValue: initialDraft)
        self.engines = engines
        self.onCancel = onCancel
        self.onCreate = onCreate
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

                Picker(L10n.string("new_session.engine"), selection: $draft.engine) {
                    if engines.isEmpty {
                        Text(L10n.string("new_session.no_tools")).tag("")
                    }
                    ForEach(engines, id: \.self) { engine in
                        Text(engine).tag(engine)
                    }
                }
                .disabled(engines.isEmpty)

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
                    .disabled(engines.isEmpty)
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(.borderedProminent)
            }
            .padding(.horizontal, 18)
            .padding(.vertical, 12)
        }
        .frame(
            width: Self.preferredContentSize.width,
            height: Self.preferredContentSize.height
        )
        .onChange(of: engines) {
            if !engines.contains(draft.engine) {
                draft.engine = engines.first ?? ""
            }
        }
    }
}
