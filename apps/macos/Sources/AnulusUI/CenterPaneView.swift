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

/// Center pane: borderless hairline conversation timeline scrolling beneath the native AppKit
/// toolbar (`NSScrollPocket`) and docked hairline frameless composer.
public struct CenterPaneView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var store: AppStore

    @State private var escapeRouter = ChatEscapeRouter()

    public init(store: AppStore) {
        self.store = store
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var canvasColor: Color { ChromePalette.canvasBackground(dark: dark) }

    public var body: some View {
        VStack(spacing: 0) {
            ZStack(alignment: .top) {
                contentBody
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                if let globalError = store.globalErrorBanner {
                    globalErrorBannerView(globalError)
                        .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth)
                        .padding(.horizontal, 26)
                        .padding(.top, 8)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)

            if let session = store.activeSession, !store.needsFirstLaunchSetup, store.configLoadError == nil {
                if let plan = session.planChecklist {
                    @Bindable var session = session
                    PlanChecklistBar(
                        plan: plan, expanded: $session.planChecklistExpanded,
                        dark: dark, increasedContrast: increasedContrast || reduceTransparency
                    )
                    .frame(maxWidth: ChromeMetrics.chatColumnMaxWidth)
                    .padding(.horizontal, 26)
                }
                DockedComposerView(
                    session: session,
                    escapeRouter: escapeRouter,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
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
        } else if store.needsFirstLaunchSetup {
            firstLaunchSetupState
        } else if let configError = store.configLoadError {
            configErrorState(message: configError)
        } else if let session = store.activeSession {
            SessionTimelineStreamView(
                session: session,
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency,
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
                .fill(reduceTransparency
                    ? ChromePalette.glassFallbackFill(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: true
                    )
                    : ChromePalette.canvasBackground(dark: dark))
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
                )
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.danger(dark: dark).opacity(dark ? 0.30 : 0.20),
                    lineWidth: ChromeMetrics.hairlineWidth(
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                )
        )
        .accessibilityIdentifier("global-error-banner")
    }

    private var firstLaunchSetupState: some View {
        let abbreviatedConfigPath = LaunchOptions.abbreviateHome(
            store.launchOptions.configPath,
            homeDir: store.launchOptions.homeDir
        )
        return VStack(spacing: 14) {
            Image(systemName: "folder.badge.plus")
                .font(.system(size: 32, weight: .light))
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)

            VStack(spacing: 6) {
                Text(L10n.string("setup.welcome.title"))
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(.primary)
                    .multilineTextAlignment(.center)

                Text(L10n.string("setup.welcome.description"))
                    .font(.system(size: 13))
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }

            VStack(spacing: 10) {
                HStack(spacing: 8) {
                    TextField(
                        "",
                        text: Binding(
                            get: { store.firstLaunchWorkspacePath },
                            set: { newValue in
                                store.firstLaunchWorkspacePath = newValue
                                if !store.isInitializingConfig {
                                    store.firstLaunchError = nil
                                }
                            }
                        ),
                        prompt: Text(L10n.string("setup.folder.placeholder"))
                    )
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5, design: .monospaced))
                    .padding(.horizontal, 10)
                    .padding(.vertical, 6)
                    .background(
                        RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                            .fill(ChromePalette.inputSlot(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                            .strokeBorder(
                                ChromePalette.codeBorder(
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                ),
                                lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                            )
                    )
                    .disabled(store.isInitializingConfig)
                    .onSubmit {
                        Task {
                            await store.initializeMinimalConfiguration(
                                level1Path: store.firstLaunchWorkspacePath
                            )
                        }
                    }
                    .accessibilityLabel(L10n.string("setup.folder.placeholder"))
                    .accessibilityIdentifier("first-launch-workspace-field")

                    Button(L10n.string("setup.choose_folder")) {
                        chooseFirstLaunchWorkspaceDirectory()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .fixedSize(horizontal: true, vertical: false)
                    .disabled(store.isInitializingConfig)
                    .accessibilityIdentifier("first-launch-choose-folder-button")
                }

                Text(L10n.format("setup.config_path", abbreviatedConfigPath))
                    .font(.system(size: 11.5, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(
                        RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                            .fill(ChromePalette.codeSurface(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ))
                    )
                    .frame(maxWidth: .infinity, alignment: .center)
                    .accessibilityIdentifier("first-launch-config-path")

                if let error = store.firstLaunchError {
                    Text(error)
                        .font(.system(size: 12))
                        .foregroundStyle(ChromePalette.danger(dark: dark))
                        .multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .accessibilityIdentifier("first-launch-error-label")
                }
            }
            .padding(.top, 2)

            Button(L10n.string("setup.start")) {
                Task {
                    await store.initializeMinimalConfiguration(
                        level1Path: store.firstLaunchWorkspacePath
                    )
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.regular)
            .disabled(store.isInitializingConfig)
            .padding(.top, 2)
            .accessibilityIdentifier("first-launch-start-button")

            Text(L10n.string("setup.next_step_hint"))
                .font(.system(size: 11.5))
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 2)
        }
        .frame(maxWidth: 440)
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("first-launch-setup-view")
    }

    private func chooseFirstLaunchWorkspaceDirectory() {
        guard !store.isInitializingConfig else { return }
        let panel = NSOpenPanel()
        panel.title = L10n.string("settings.workspace.browse_title")
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        let trimmed = store.firstLaunchWorkspacePath.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            let expanded = LaunchOptions.expandTilde(trimmed, homeDir: store.launchOptions.homeDir)
            if FileManager.default.fileExists(atPath: expanded) {
                panel.directoryURL = URL(fileURLWithPath: expanded, isDirectory: true)
            }
        }
        if panel.runModal() == .OK, let url = panel.url {
            store.firstLaunchWorkspacePath = LaunchOptions.abbreviateHome(
                url.path,
                homeDir: store.launchOptions.homeDir
            )
            store.firstLaunchError = nil
        }
    }

    private func configErrorState(message: String) -> some View {
        let abbreviatedConfigPath = LaunchOptions.abbreviateHome(
            store.launchOptions.configPath,
            homeDir: store.launchOptions.homeDir
        )
        return VStack(spacing: 12) {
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

            Text(abbreviatedConfigPath)
                .font(.system(size: 11.5, design: .monospaced))
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(ChromePalette.codeSurface(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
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

    mutating func pauseStickToBottomForFocusedCard() {
        stickToBottom = false
    }
}

private struct SessionTimelineStreamView: View {
    @Bindable var session: SessionStore
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let onOpenLink: (String) -> Void
    let onCopied: () -> Void

    @State private var bottomTracking = TimelineBottomTracking()
    @State private var lastForcedScrollHandled: SessionScrollTriggerKey?

    private var effectiveContrast: Bool {
        increasedContrast || reduceTransparency
    }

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
                .padding(.top, 10)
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
            .task(id: session.pendingUserInputScrollTarget) {
                guard let target = session.pendingUserInputScrollTarget else { return }
                bottomTracking.pauseStickToBottomForFocusedCard()
                withAnimation(.easeOut(duration: 0.16)) {
                    proxy.scrollTo(target.scrollAnchorId, anchor: .top)
                }
                await Task.yield()
                guard !Task.isCancelled, session.pendingUserInputScrollTarget == target else { return }
                proxy.scrollTo(target.scrollAnchorId, anchor: .top)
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
                increasedContrast: effectiveContrast,
                onOpenLink: onOpenLink
            )

        case let .governance(id, origin, text, expanded):
            GovernanceRowView(
                origin: origin,
                text: text,
                expanded: expanded,
                dark: dark,
                increasedContrast: effectiveContrast,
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
                increasedContrast: effectiveContrast,
                onToggleTraceGroup: { session.toggleTraceGroup(turnItemId: model.id, groupId: $0) },
                onToggleTraceStep: { groupId, stepId in
                    session.toggleTraceStep(turnItemId: model.id, groupId: groupId, stepId: stepId)
                },
                onToggleSubagent: { session.toggleSubagent(turnItemId: model.id, cardId: $0) },
                onDecideApproval: { approvalId, decision in
                    session.decideApproval(approvalId: approvalId, decision: decision)
                },
                userInputDraft: { request in
                    session.userInputDraft(for: request)
                },
                onUpdateUserInputDraft: { requestId, request, fieldId, mutate in
                    session.updateUserInputDraft(requestId: requestId, request: request, fieldId: fieldId, mutate)
                },
                onSubmitUserInput: { requestId in
                    session.submitUserInput(requestId: requestId)
                },
                onSkipUserInput: { requestId in
                    session.declineUserInput(requestId: requestId)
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
                .fill(reduceTransparency
                    ? ChromePalette.glassFallbackFill(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: true
                    )
                    : .clear)
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(ChromePalette.danger(dark: dark).opacity(dark ? 0.16 : 0.08))
                )
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.danger(dark: dark).opacity(dark ? 0.30 : 0.20),
                    lineWidth: ChromeMetrics.hairlineWidth(
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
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
                .fill(reduceTransparency
                    ? ChromePalette.glassFallbackFill(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: true
                    )
                    : .clear)
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                        .fill(ChromePalette.amber(dark: dark).opacity(dark ? 0.14 : 0.09))
                )
        )
        .overlay {
            if effectiveContrast {
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .strokeBorder(
                        ChromePalette.amber(dark: dark).opacity(dark ? 0.36 : 0.26),
                        lineWidth: ChromeMetrics.hairlineWidth(
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        )
                    )
            }
        }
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
                .fill(ChromePalette.subtleDivider(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ))
                .frame(height: ChromeMetrics.hairlineWidth(
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ))
        }
    }
}

/// Pure narrow-width layout policy protecting composer model/thought and permission controls
/// against wrapping or overflow clipping at `960pt` two-sidebar widths.
public struct ComposerControlMetrics: Equatable, Sendable {
    public let compactPermissionButton: Bool
    public let maxModelButtonWidth: CGFloat

    public nonisolated init(compactPermissionButton: Bool, maxModelButtonWidth: CGFloat) {
        self.compactPermissionButton = compactPermissionButton
        self.maxModelButtonWidth = maxModelButtonWidth
    }
}

public enum ComposerControlLayout {
    public nonisolated static let compactPermissionThreshold: CGFloat = 480

    public nonisolated static func resolve(availableWidth: CGFloat) -> ComposerControlMetrics {
        let safeWidth = availableWidth.isFinite ? max(160, availableWidth) : 520
        let compact = safeWidth < compactPermissionThreshold
        let trailingReserved: CGFloat = (compact ? 42 : 108) + 26 + 22
        let maxModel = min(320, max(120, safeWidth - trailingReserved))
        return ComposerControlMetrics(
            compactPermissionButton: compact,
            maxModelButtonWidth: maxModel
        )
    }
}

/// Caps the width proposal for a single child and reports the child's fitted size, so short
/// labels hug their content while oversized labels truncate at `maxWidth`.
private struct MaxWidthCapLayout: Layout {
    let maxWidth: CGFloat

    private func cappedProposal(_ proposal: ProposedViewSize) -> ProposedViewSize {
        let width: CGFloat
        if let proposed = proposal.width, proposed.isFinite {
            width = min(proposed, maxWidth)
        } else {
            width = maxWidth
        }
        return ProposedViewSize(width: width, height: proposal.height)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        return child.sizeThatFits(cappedProposal(proposal))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let child = subviews.first else { return }
        let fitted = child.sizeThatFits(
            ProposedViewSize(width: min(bounds.width, maxWidth), height: bounds.height)
        )
        child.place(
            at: bounds.origin,
            anchor: .topLeading,
            proposal: ProposedViewSize(width: fitted.width, height: fitted.height)
        )
    }
}

// MARK: - Docked Hairline Frameless Composer

private struct DockedComposerView: View {
    @Bindable var session: SessionStore
    let escapeRouter: ChatEscapeRouter
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool

    @State private var isFocused = false
    @State private var hasMarkedText = false
    @State private var textHeight: CGFloat = 30
    @State private var controlRowWidth: CGFloat = 520
    @State private var modelPillHovered = false
    @State private var permPillHovered = false

    private var effectiveContrast: Bool {
        increasedContrast || reduceTransparency
    }

    var body: some View {
        let hairlineWidth = ChromeMetrics.hairlineWidth(
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
        let hairlineColor = ChromePalette.hairline(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )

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
                        .fill(ChromePalette.subtleDivider(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        .frame(height: ChromeMetrics.hairlineWidth(
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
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
                        .fill(ChromePalette.subtleDivider(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        .frame(height: ChromeMetrics.hairlineWidth(
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                }
            }
        }
    }

    private var controlRow: some View {
        let metrics = ComposerControlLayout.resolve(availableWidth: controlRowWidth)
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
            MaxWidthCapLayout(maxWidth: metrics.maxModelButtonWidth) {
                Button {
                    session.modelPopoverPresented.toggle()
                } label: {
                    HStack(spacing: 4) {
                        Text(modelDisplay)
                            .font(.system(size: 11.5, weight: .medium))
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        if let thoughtDisplay, !thoughtDisplay.isEmpty {
                            Text("·")
                                .font(.system(size: 11.5, weight: .medium))
                                .foregroundStyle(.quaternary)
                                .fixedSize()
                            Text(thoughtDisplay)
                                .font(.system(size: 11.5, weight: .medium))
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.tail)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        if hasChoices {
                            Image(systemName: "chevron.down")
                                .font(.system(size: 8.5, weight: .semibold))
                                .foregroundStyle(.secondary)
                                .fixedSize()
                        }
                    }
                    .padding(.horizontal, 7)
                    .frame(height: 24)
                    .background(
                        Capsule()
                            .fill(modelPillHovered && controlsEditable
                                  ? ChromePalette.rowHover(
                                      dark: dark,
                                      increasedContrast: increasedContrast,
                                      reduceTransparency: reduceTransparency
                                  )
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
                    .environment(\.anulusIncreasedContrastOverride, increasedContrast)
                    .environment(\.anulusReduceTransparencyOverride, reduceTransparency)
                }
            }

            Spacer(minLength: 6)

            HStack(spacing: 4) {
                permissionMenuControl(compact: metrics.compactPermissionButton)
                sendOrStopButton
            }
            .fixedSize(horizontal: true, vertical: false)
        }
        .frame(maxWidth: .infinity, minHeight: 26)
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { newWidth in
            guard newWidth.isFinite, newWidth > 0 else { return }
            if abs(newWidth - controlRowWidth) >= 1 {
                controlRowWidth = newWidth
            }
        }
    }

    @ViewBuilder
    private func permissionMenuControl(compact: Bool) -> some View {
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
            : (compact ? "\(L10n.string("permission.label")) · \(label)" : L10n.string("permission.label"))
        let canSwitch = !session.exited && session.isReady && !locked
        let canAsk = session.canSwitchPermissionLive && !locked

        if canSwitch {
            Menu {
                Section(L10n.string("permission.label")) {
                    Toggle(
                        isOn: Binding(
                            get: { mode == .interactive },
                            set: { if $0 { session.selectPermissionMode(.interactive) } }
                        )
                    ) {
                        Label(L10n.string("permission.ask"), systemImage: "shield")
                    }
                    .disabled(!canAsk)

                    Toggle(
                        isOn: Binding(
                            get: { mode == .autoApprove },
                            set: { if $0 { session.selectPermissionMode(.autoApprove) } }
                        )
                    ) {
                        Label(L10n.string("permission.auto"), systemImage: "bolt.shield")
                    }
                }

                if !canAsk {
                    Section {
                        Text(L10n.string("permission.cannot_ask_hint"))
                    }
                }
            } label: {
                permissionCapsuleLabel(
                    symbol: symbol,
                    label: label,
                    tint: tint,
                    locked: false,
                    compact: compact,
                    hovered: permPillHovered
                )
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .onHover { permPillHovered = $0 }
            .help(tooltip)
            .accessibilityLabel(label)
            .accessibilityHint(tooltip)
            .accessibilityIdentifier("composer-permission-pill")
        } else {
            permissionCapsuleLabel(
                symbol: symbol,
                label: label,
                tint: tint,
                locked: locked,
                compact: compact,
                hovered: false
            )
            .opacity(locked ? 0.85 : 0.55)
            .help(tooltip)
            .accessibilityElement(children: .combine)
            .accessibilityLabel(label)
            .accessibilityHint(tooltip)
            .accessibilityIdentifier("composer-permission-pill")
        }
    }

    private func permissionCapsuleLabel(
        symbol: String,
        label: String,
        tint: Color,
        locked: Bool,
        compact: Bool,
        hovered: Bool
    ) -> some View {
        HStack(spacing: compact ? 2.5 : 4) {
            Image(systemName: symbol)
                .font(.system(size: 11.5, weight: .medium))
            if !compact {
                Text(label)
                    .font(.system(size: 11.5, weight: .medium))
                    .lineLimit(1)
            }
            if locked {
                Image(systemName: "lock")
                    .font(.system(size: 8.5, weight: .semibold))
            } else if !compact {
                Image(systemName: "chevron.down")
                    .font(.system(size: 8.5, weight: .semibold))
                    .opacity(0.75)
            }
        }
        .foregroundStyle(tint)
        .padding(.horizontal, compact ? 6 : 7)
        .frame(height: 24)
        .background(
            Capsule()
                .fill(hovered
                      ? ChromePalette.rowHover(
                          dark: dark,
                          increasedContrast: increasedContrast,
                          reduceTransparency: reduceTransparency
                      )
                      : .clear)
        )
        .contentShape(.capsule)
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
