import AnulusCore
import AppKit
import SwiftUI

/// Composite trigger key combining session identity and force-scroll counter so
/// switching between sessions with equal counters always resets stick-to-bottom and scrolls down.
public struct SessionScrollTriggerKey: Equatable, Hashable, Sendable {
    public let sessionId: String
    public let counter: Int

    public init(sessionId: String, counter: Int) {
        self.sessionId = sessionId
        self.counter = counter
    }

    @MainActor
    public init(session: SessionStore) {
        self.sessionId = session.sessionId
        self.counter = session.forceScrollToBottomCounter
    }
}

/// Pure layout model verifying mirror-symmetric topbar toggle placement across all pane states.
public struct TopBarSymmetryState: Equatable, Sendable {
    public let showsLeftExpandInCenter: Bool
    public let showsRightExpandInCenter: Bool
    public let showsRightCollapseInInspector: Bool
    public let showsReturnParentInCenter: Bool
    public let showsCenterStopSessionButton: Bool

    public init(
        showsLeftExpandInCenter: Bool,
        showsRightExpandInCenter: Bool,
        showsRightCollapseInInspector: Bool,
        showsReturnParentInCenter: Bool,
        showsCenterStopSessionButton: Bool
    ) {
        self.showsLeftExpandInCenter = showsLeftExpandInCenter
        self.showsRightExpandInCenter = showsRightExpandInCenter
        self.showsRightCollapseInInspector = showsRightCollapseInInspector
        self.showsReturnParentInCenter = showsReturnParentInCenter
        self.showsCenterStopSessionButton = showsCenterStopSessionButton
    }
}

public enum TopBarSymmetryLayout {
    public nonisolated static func resolve(
        leftSidebarVisible: Bool,
        rightInspectorVisible: Bool,
        isChildSession: Bool
    ) -> TopBarSymmetryState {
        TopBarSymmetryState(
            showsLeftExpandInCenter: !leftSidebarVisible,
            showsRightExpandInCenter: !rightInspectorVisible,
            showsRightCollapseInInspector: rightInspectorVisible,
            showsReturnParentInCenter: isChildSession,
            showsCenterStopSessionButton: false
        )
    }
}

/// Center pane: soft-edged floating pure-icon top bar, borderless hairline conversation timeline,
/// and docked hairline frameless composer with zero card chrome or text bleed.
public struct CenterPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Bindable var store: AppStore

    @State private var escapeRouter = ChatEscapeRouter()

    public init(store: AppStore) {
        self.store = store
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }
    private var canvasColor: Color { ChromePalette.canvasBackground(dark: dark) }

    public var body: some View {
        VStack(spacing: 0) {
            ZStack(alignment: .top) {
                contentBody
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                VStack(spacing: 8) {
                    topBar

                    if let globalError = store.globalErrorBanner {
                        globalErrorBannerView(globalError)
                            .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth)
                            .padding(.horizontal, 26)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if let session = store.activeSession, store.configLoadError == nil {
                if let plan = session.planChecklist {
                    @Bindable var session = session
                    PlanChecklistBar(
                        plan: plan, expanded: $session.planChecklistExpanded,
                        dark: dark, increasedContrast: increasedContrast
                    )
                    .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth)
                    .padding(.horizontal, 26)
                }
                DockedComposerView(
                    session: session,
                    escapeRouter: escapeRouter,
                    dark: dark,
                    increasedContrast: increasedContrast
                )
                .id(ObjectIdentifier(session))
            }
        }
        .background(canvasColor)
        .background {
            ChatEscapeAnchor(router: escapeRouter, store: store)
                .ignoresSafeArea(edges: .top)
        }
    }

    // MARK: - Soft-Edged Pure-Icon Topbar

    private var topBar: some View {
        let symmetry = TopBarSymmetryLayout.resolve(
            leftSidebarVisible: store.leftSidebarVisible,
            rightInspectorVisible: store.rightInspectorVisible,
            isChildSession: store.activeSessionOverview?.parentSessionId != nil
        )
        return HStack(spacing: 10) {
            HStack(spacing: 8) {
                if symmetry.showsLeftExpandInCenter {
                    // Keep leading clearance for macOS traffic lights when left pane is collapsed.
                    Spacer().frame(width: 68)
                    GlassCircleButton(
                        systemImage: "sidebar.left",
                        label: L10n.string("sidebar.expand"),
                        accessibilityID: "sidebar-expand-button"
                    ) {
                        store.leftSidebarVisible = true
                    }
                }

                if let sessionOverview = store.activeSessionOverview {
                    HStack(spacing: 7) {
                        Text(SidebarProjection.sessionDisplayName(sessionOverview, isChild: sessionOverview.parentSessionId != nil))
                            .font(.system(size: 13.5, weight: .semibold))
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                            .truncationMode(.tail)

                        if let badge = activeHeaderStatus(for: sessionOverview) {
                            HStack(spacing: 5) {
                                Circle()
                                    .fill(badge.color)
                                    .frame(width: 6, height: 6)
                                Text(badge.label)
                                    .font(.system(size: 11))
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background(
                                Capsule()
                                    .fill(ChromePalette.badgeFill(dark: dark, increasedContrast: increasedContrast))
                            )
                            .help(badge.tooltip)
                            .accessibilityElement(children: .combine)
                            .accessibilityLabel(badge.tooltip)
                        }
                    }
                } else {
                    Text(L10n.string("app.title"))
                        .font(.system(size: 13.5, weight: .semibold))
                        .foregroundStyle(.primary)
                }
            }
            .frame(minWidth: 0, alignment: .leading)

            Spacer(minLength: 8)

            if symmetry.showsReturnParentInCenter || symmetry.showsRightExpandInCenter {
                HStack(spacing: 6) {
                    if symmetry.showsReturnParentInCenter {
                        GlassCircleButton(
                            systemImage: "arrow.uturn.backward",
                            label: L10n.string("action.return_parent"),
                            iconSize: 13.5,
                            accessibilityID: "topbar-return-parent"
                        ) {
                            store.returnToParentSession()
                        }
                    }

                    if symmetry.showsRightExpandInCenter {
                        GlassCircleButton(
                            systemImage: "sidebar.right",
                            label: L10n.string("inspector.expand"),
                            iconSize: 13.5,
                            accessibilityID: "inspector-expand-button"
                        ) {
                            store.rightInspectorVisible = true
                        }
                    }
                }
            }
        }
        .padding(.horizontal, 14)
        .frame(height: ChromeMetrics.topBarHeight)
        .background(alignment: .top) {
            SoftTopScrim(surfaceColor: canvasColor, increasedContrast: increasedContrast)
                .frame(height: ChromeMetrics.topBarHeight + 16)
                .ignoresSafeArea(edges: .top)
        }
    }

    private struct HeaderStatusBadge {
        let label: String
        let tooltip: String
        let color: Color
    }

    private func activeHeaderStatus(for overview: SessionOverviewInfo) -> HeaderStatusBadge? {
        if overview.role == .verify {
            return nil
        }
        let state = SidebarProjection.visualState(for: overview)
        switch state {
        case .running:
            return HeaderStatusBadge(
                label: L10n.string("status.running"),
                tooltip: L10n.string("status.session_running_tooltip"),
                color: Color.accentColor
            )
        case .attention(.approval):
            return HeaderStatusBadge(
                label: L10n.string("status.approval"),
                tooltip: L10n.string("status.approval"),
                color: ChromePalette.amber(dark: dark)
            )
        case .attention(.waitingReply):
            return HeaderStatusBadge(
                label: L10n.string("status.waiting_reply"),
                tooltip: L10n.string("status.waiting_reply"),
                color: ChromePalette.amber(dark: dark)
            )
        case .ready, .exited:
            return nil
        }
    }

    // MARK: - Main Content States

    @ViewBuilder
    private var contentBody: some View {
        if store.isLoading {
            VStack(spacing: 10) {
                ProgressView()
                Text(L10n.string("common.loading"))
                    .font(.system(size: 13))
                    .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let configError = store.configLoadError {
            configErrorState(message: configError)
        } else if let session = store.activeSession {
            SessionTimelineStreamView(
                session: session,
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: { dest in Task { await store.openWorkspaceLink(dest) } },
                onCopied: {}
            )
            .id(ObjectIdentifier(session))
        } else {
            emptyWorkspacePrompt
        }
    }

    private func globalErrorBannerView(_ error: LocalizedSessionError) -> some View {
        HStack(alignment: .center, spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(ChromePalette.danger(dark: dark))

            Text(error.message)
                .font(.system(size: 12))
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)

            Button {
                store.dismissGlobalErrorBanner()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 22, height: 22)
            }
            .buttonStyle(.plain)
            .help(L10n.string("action.dismiss"))
            .accessibilityLabel(L10n.string("action.dismiss"))
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .fill(ChromePalette.canvasBackground(dark: dark))
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
                )
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.danger(dark: dark).opacity(dark ? 0.30 : 0.20),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
        .accessibilityIdentifier("global-error-banner")
    }

    private func configErrorState(message: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "doc.badge.gearshape")
                .font(.system(size: 28, weight: .light))
                .foregroundStyle(.secondary)

            Text(L10n.string("config.error.title"))
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(.primary)

            Text(message)
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)

            Text(store.launchOptions.configPath)
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(.tertiary)
                .textSelection(.enabled)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
                )

            Button(L10n.string("action.reload")) {
                Task { await store.reloadConfiguration() }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.regular)
            .padding(.top, 4)
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var emptyWorkspacePrompt: some View {
        VStack(spacing: 10) {
            Image(systemName: "bubble.left.and.text.bubble.right")
                .font(.system(size: 26, weight: .light))
                .foregroundStyle(.tertiary)
            Text(L10n.string("chat.empty.select_workspace"))
                .font(.system(size: 13.5, weight: .medium))
                .foregroundStyle(.secondary)
            Button(L10n.string("sidebar.new_session")) {
                store.presentNewSessionSheet()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .padding(.top, 4)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

// MARK: - Scrollable Timeline Stream

struct TimelineBottomTracking {
    struct Metrics: Equatable {
        let nearBottom: Bool
        let contentHeight: CGFloat
        let contentOffsetY: CGFloat
    }

    private(set) var stickToBottom = true
    private(set) var leftBottomDuringForceScroll = false

    mutating func geometryChanged(from old: Metrics, to new: Metrics) -> Bool {
        if new.nearBottom {
            stickToBottom = true
        } else if new.contentOffsetY < old.contentOffsetY - 1 {
            if old.nearBottom { leftBottomDuringForceScroll = true }
            stickToBottom = false
        } else if stickToBottom, new.contentHeight > old.contentHeight + 1 {
            return true
        }
        return false
    }

    mutating func beginForceScroll() {
        leftBottomDuringForceScroll = false
        stickToBottom = true
    }

    mutating func shouldRepeatForceScroll() -> Bool {
        guard !leftBottomDuringForceScroll else { return false }
        stickToBottom = true
        return true
    }
}

private struct SessionTimelineStreamView: View {
    @Bindable var session: SessionStore
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void
    let onCopied: () -> Void

    @State private var bottomTracking = TimelineBottomTracking()
    @State private var lastForcedScrollHandled: SessionScrollTriggerKey?

    var body: some View {
        let forceScrollKey = SessionScrollTriggerKey(session: session)
        ScrollViewReader { proxy in
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 14) {
                    if session.isReadOnly {
                        readOnlyNoticeStrip
                    }

                    if session.transcriptTruncated {
                        transcriptTruncatedStrip
                    }

                    if let error = session.errorBanner {
                        errorBannerView(error)
                    }

                    if session.waitingReply {
                        waitingReplyStrip
                    }

                    if session.timeline.isEmpty {
                        welcomePlaceholder
                    } else {
                        LazyVStack(alignment: .leading, spacing: 14) {
                            ForEach(session.timeline) { item in
                                timelineRow(item)
                            }
                        }
                    }

                    if session.exited {
                        exitedSessionStrip
                    }

                    Color.clear
                        .frame(height: 1)
                        .id("anulus-timeline-bottom")
                }
                .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth, alignment: .leading)
                .frame(maxWidth: .infinity)
                .padding(.top, ChromeMetrics.topBarHeight + 6)
                .padding(.horizontal, 26)
                .padding(.bottom, 18)
            }
            .defaultScrollAnchor(.bottom, for: .initialOffset)
            .scrollEdgeEffectStyle(.soft, for: .vertical)
            .onScrollGeometryChange(for: TimelineBottomTracking.Metrics.self) { geo in
                let visibleBottom = geo.visibleRect.maxY
                let viewportHeight = max(geo.visibleRect.height, geo.containerSize.height)
                let nearBottom = geo.contentSize.height <= viewportHeight + 8
                    || visibleBottom >= geo.contentSize.height - 28
                return TimelineBottomTracking.Metrics(
                    nearBottom: nearBottom,
                    contentHeight: geo.contentSize.height.rounded(),
                    contentOffsetY: geo.contentOffset.y.rounded()
                )
            } action: { old, new in
                if bottomTracking.geometryChanged(from: old, to: new) {
                    proxy.scrollTo("anulus-timeline-bottom", anchor: .bottom)
                }
            }
            .task(id: forceScrollKey) {
                guard forceScrollKey.counter > 0 else { return }
                lastForcedScrollHandled = forceScrollKey
                bottomTracking.beginForceScroll()
                proxy.scrollTo("anulus-timeline-bottom", anchor: .bottom)
                await Task.yield()
                guard !Task.isCancelled, bottomTracking.shouldRepeatForceScroll() else { return }
                proxy.scrollTo("anulus-timeline-bottom", anchor: .bottom)
            }
            .onChange(of: session.softScrollToBottomCounter) { _, _ in
                guard bottomTracking.stickToBottom,
                      forceScrollKey.counter == 0 || lastForcedScrollHandled == forceScrollKey else {
                    return
                }
                withAnimation(.easeOut(duration: 0.12)) {
                    proxy.scrollTo("anulus-timeline-bottom", anchor: .bottom)
                }
            }
        }
    }

    @ViewBuilder
    private func timelineRow(_ item: ChatTimelineItem) -> some View {
        switch item {
        case let .user(_, text):
            UserMessageRowView(
                text: text,
                dark: dark,
                increasedContrast: increasedContrast,
                onOpenLink: onOpenLink
            )

        case let .governance(id, origin, text, expanded):
            GovernanceRowView(
                origin: origin,
                text: text,
                expanded: expanded,
                dark: dark,
                increasedContrast: increasedContrast,
                onToggle: { session.toggleGovernanceItem(id: id) },
                onOpenLink: onOpenLink
            )

        case let .assistant(model):
            AssistantTurnRowView(
                model: model,
                engineName: session.overview.engine,
                isReadOnlyVerify: session.isReadOnly,
                baseDir: session.overview.cwd,
                dark: dark,
                increasedContrast: increasedContrast,
                onToggleTraceGroup: { session.toggleTraceGroup(turnItemId: model.id, groupId: $0) },
                onToggleTraceStep: { groupId, stepId in
                    session.toggleTraceStep(turnItemId: model.id, groupId: groupId, stepId: stepId)
                },
                onToggleSubagent: { session.toggleSubagent(turnItemId: model.id, cardId: $0) },
                onDecideApproval: { approvalId, decision in
                    session.decideApproval(approvalId: approvalId, decision: decision)
                },
                onOpenLink: onOpenLink,
                onCopied: onCopied
            )
        }
    }

    private var readOnlyNoticeStrip: some View {
        HStack(spacing: 7) {
            Image(systemName: "lock.shield")
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(Color.accentColor)
            Text(L10n.string("chat.readonly.notice"))
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .combine)
    }

    private var transcriptTruncatedStrip: some View {
        HStack(spacing: 7) {
            Image(systemName: "clock.arrow.circlepath")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.tertiary)
            Text(L10n.string("chat.transcript.truncated"))
                .font(.system(size: 11.5))
                .foregroundStyle(.secondary)
                .lineLimit(1)
                .truncationMode(.tail)
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("chat-transcript-truncated-banner")
    }

    private func errorBannerView(_ error: LocalizedSessionError) -> some View {
        HStack(alignment: .center, spacing: 8) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(ChromePalette.danger(dark: dark))

            Text(error.message)
                .font(.system(size: 12))
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)

            if session.showsRetryInErrorBanner {
                Button(L10n.string("action.retry_connect")) {
                    session.triggerRetry()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            Button {
                session.dismissErrorBanner()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .frame(width: 22, height: 22)
            }
            .buttonStyle(.plain)
            .help(L10n.string("action.dismiss"))
            .accessibilityLabel(L10n.string("action.dismiss"))
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .fill(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.danger(dark: dark).opacity(dark ? 0.30 : 0.20),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
    }

    private var waitingReplyStrip: some View {
        HStack(spacing: 8) {
            Image(systemName: "clock.badge.exclamationmark")
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(ChromePalette.amber(dark: dark))
            Text(L10n.string("chat.waiting_reply"))
                .font(.system(size: 12))
                .foregroundStyle(.primary)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .fill(ChromePalette.amber(dark: dark).opacity(dark ? 0.14 : 0.09))
        )
    }

    private var welcomePlaceholder: some View {
        VStack(spacing: 8) {
            Image(systemName: session.exited ? "stop.circle" : "sparkles")
                .font(.system(size: 20, weight: .light))
                .foregroundStyle(.tertiary)
            Text(session.exited
                 ? L10n.string("chat.session.exited")
                 : (session.isReady ? L10n.string("chat.welcome.hint") : L10n.string("chat.session.starting")))
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 96)
    }

    private var exitedSessionStrip: some View {
        HStack(spacing: 10) {
            Text(session.exitedStatusSummary)
                .font(.system(size: 12))
                .foregroundStyle(.secondary)
            Spacer(minLength: 8)
            if session.showsRetryOnExit {
                Button(L10n.string("action.retry_connect")) {
                    session.triggerRetry()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            } else if session.showsResumeOnExit {
                Button(L10n.string("action.resume_session")) {
                    session.triggerResume()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
        }
        .padding(.top, 8)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }
}

// MARK: - Docked Hairline Frameless Composer

private struct DockedComposerView: View {
    @Bindable var session: SessionStore
    let escapeRouter: ChatEscapeRouter
    let dark: Bool
    let increasedContrast: Bool

    @State private var isFocused = false
    @State private var hasMarkedText = false
    @State private var textHeight: CGFloat = 30
    @State private var modelPillHovered = false
    @State private var permPillHovered = false

    var body: some View {
        let hairlineWidth = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
        let hairlineColor = ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast)

        VStack(spacing: 0) {
            VStack(spacing: 6) {
                if !session.exited && (!session.queuedUserTurns.isEmpty || session.pendingInboxCount > 0) {
                    queuedStrip
                }

                VStack(spacing: 6) {
                    Rectangle()
                        .fill(hairlineColor)
                        .frame(height: hairlineWidth)
                        .allowsHitTesting(false)

                    ZStack(alignment: .topLeading) {
                        if session.composerText.isEmpty && !hasMarkedText {
                            Text(L10n.string("chat.composer.placeholder"))
                                .font(.system(size: 13.5))
                                .foregroundStyle(.tertiary)
                                .padding(.top, 4)
                                .padding(.leading, 4)
                                .allowsHitTesting(false)
                        }

                        ChatComposerTextView(
                            text: $session.composerText,
                            isFocused: $isFocused,
                            hasMarkedText: $hasMarkedText,
                            contentHeight: $textHeight,
                            isEnabled: !session.exited,
                            focusRequest: session.focusInputCounter,
                            onSubmit: {
                                _ = session.submitComposerPrompt()
                            },
                            onCancelAttempt: { window in
                                escapeRouter.cancelIfAllowed(
                                    in: window,
                                    hasMarkedText: hasMarkedText,
                                    isExternalControl: false,
                                    isInsidePane: true
                                )
                            }
                        )
                        .frame(height: min(max(textHeight, 30), 116))
                    }
                    .padding(.top, 2)

                    controlRow
                }
                .padding(.bottom, 10)
            }
            .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 26)
        }
        .background(ChromePalette.canvasBackground(dark: dark))
    }

    private var queuedStrip: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(session.queuedUserTurns, id: \.id) { item in
                HStack(spacing: 8) {
                    Circle()
                        .fill(Color.accentColor)
                        .frame(width: 6, height: 6)

                    Text("\(L10n.string("chat.queued.prefix"))\(item.text.replacingOccurrences(of: "\n", with: " "))")
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help(item.text)

                    Button(L10n.string("chat.queued.withdraw")) {
                        session.withdrawQueuedTurn(queuedId: item.id)
                    }
                    .buttonStyle(.plain)
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous))
                    .accessibilityIdentifier("queued-withdraw-\(item.id)")
                }
                .padding(.top, 6)
                .padding(.bottom, 2)
                .overlay(alignment: .top) {
                    Rectangle()
                        .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                }
            }

            if session.queuedUserTurns.isEmpty && session.pendingInboxCount > 0 {
                HStack(spacing: 6) {
                    Circle()
                        .fill(Color.accentColor)
                        .frame(width: 6, height: 6)
                    Text(L10n.format("chat.queued.system_count", Int64(clamping: session.pendingInboxCount)))
                        .font(.system(size: 11.5))
                        .monospacedDigit()
                        .foregroundStyle(.secondary)
                    Spacer()
                }
                .padding(.top, 6)
                .overlay(alignment: .top) {
                    Rectangle()
                        .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                        .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
                }
            }
        }
    }

    private var controlRow: some View {
        let modelDisplay = ModelPickerLogic.currentModelDisplay(
            controls: session.controls,
            fallbackModel: session.fallbackModel
        )
        let thoughtDisplay = ModelPickerLogic.currentThoughtDisplay(controls: session.controls)
        let hasChoices = !session.controls.models.isEmpty || !session.controls.thoughtLevels.isEmpty
        let controlsEditable = !session.exited && session.isReady && !session.isBusy && hasChoices
        let modelHelp: String = {
            if session.isBusy {
                return L10n.string("chat.controls.busy_tooltip")
            }
            return hasChoices
                ? L10n.string("chat.controls.model_thought_tooltip")
                : L10n.string("chat.model.readonly_tooltip")
        }()

        return HStack(spacing: 8) {
            Button {
                session.modelPopoverPresented.toggle()
            } label: {
                HStack(spacing: 4) {
                    Text(modelDisplay)
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if let thoughtDisplay, !thoughtDisplay.isEmpty {
                        Text("·")
                            .font(.system(size: 11.5, weight: .medium))
                            .foregroundStyle(.quaternary)
                        Text(thoughtDisplay)
                            .font(.system(size: 11.5, weight: .medium))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    if hasChoices {
                        Image(systemName: "chevron.down")
                            .font(.system(size: 8.5, weight: .semibold))
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.horizontal, 7)
                .frame(height: 24)
                .background(
                    Capsule()
                        .fill(modelPillHovered && controlsEditable
                              ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast)
                              : .clear)
                )
                .contentShape(.capsule)
            }
            .buttonStyle(.plain)
            .disabled(!controlsEditable)
            .onHover { modelPillHovered = $0 }
            .help(modelHelp)
            .accessibilityLabel(modelHelp)
            .accessibilityIdentifier("composer-model-pill")
            .popover(isPresented: $session.modelPopoverPresented, arrowEdge: .top) {
                ModelThoughtPopoverView(
                    controls: session.controls,
                    onSelectModel: { modelId in session.selectModel(modelId) },
                    onSelectThoughtLevel: { levelId in session.selectThoughtLevel(levelId) }
                )
            }

            Spacer(minLength: 8)

            HStack(spacing: 4) {
                permissionPillButton
                sendOrStopButton
            }
        }
        .frame(minHeight: 26)
    }

    private var permissionPillButton: some View {
        let locked = session.permissionLocked
        let mode = session.permissionMode
        let label = mode.localizedLabel
        let symbol: String = {
            switch mode {
            case .interactive: return "shield"
            case .autoApprove: return "bolt.shield"
            }
        }()
        let tint: Color = {
            switch mode {
            case .interactive: return .secondary
            case .autoApprove: return ChromePalette.amber(dark: dark)
            }
        }()
        let tooltip = locked
            ? L10n.string("permission.locked_tooltip")
            : L10n.string("permission.label")
        let canSwitch = !session.exited && session.isReady && !locked

        return Button {
            session.permissionPopoverPresented.toggle()
        } label: {
            HStack(spacing: 4) {
                Image(systemName: symbol)
                    .font(.system(size: 11.5, weight: .medium))
                Text(label)
                    .font(.system(size: 11.5, weight: .medium))
                    .lineLimit(1)
                if locked {
                    Image(systemName: "lock")
                        .font(.system(size: 8.5, weight: .semibold))
                } else {
                    Image(systemName: "chevron.down")
                        .font(.system(size: 8.5, weight: .semibold))
                        .opacity(0.75)
                }
            }
            .foregroundStyle(tint)
            .padding(.horizontal, 7)
            .frame(height: 24)
            .background(
                Capsule()
                    .fill(permPillHovered && canSwitch
                          ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast)
                          : .clear)
            )
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .disabled(!canSwitch)
        .onHover { permPillHovered = $0 }
        .help(tooltip)
        .accessibilityLabel(label)
        .accessibilityHint(tooltip)
        .accessibilityIdentifier("composer-permission-pill")
        .popover(isPresented: $session.permissionPopoverPresented, arrowEdge: .top) {
            PermissionPopoverView(
                currentMode: session.permissionMode,
                locked: locked,
                canSwitchLive: session.canSwitchPermissionLive,
                onSelectMode: { next in session.selectPermissionMode(next) }
            )
        }
    }

    private var sendOrStopButton: some View {
        let isStop = session.isBusy
        let enabled = isStop ? !session.exited : session.canSubmitPrompt
        let bg: Color = {
            if isStop {
                return Color.primary.opacity(dark ? 0.22 : 0.14)
            }
            return enabled ? Color.accentColor : Color.primary.opacity(dark ? 0.12 : 0.08)
        }()
        let fg: Color = {
            if isStop {
                return .primary
            }
            return enabled ? .white : .secondary
        }()
        let label = isStop ? L10n.string("action.stop") : L10n.string("action.send")

        return Button {
            if isStop {
                session.cancelActiveTurn()
            } else {
                _ = session.submitComposerPrompt()
            }
        } label: {
            Image(systemName: isStop ? "stop.fill" : "arrow.up")
                .font(.system(size: isStop ? 9.5 : 11.5, weight: .semibold))
                .foregroundStyle(fg)
                .frame(width: 26, height: 26)
                .background(Circle().fill(bg))
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .help(isStop ? L10n.string("action.stop_help") : label)
        .accessibilityLabel(label)
        .accessibilityIdentifier("composer-send-stop-button")
    }
}
