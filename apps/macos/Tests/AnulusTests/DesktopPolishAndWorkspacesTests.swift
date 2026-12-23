import AnulusCore
import AppKit
import Foundation
import SwiftUI
import Testing
@testable import AnulusUI

@Suite("A2-A4: Sidebar L3, Timeline M32e, Model Memory, Focus Guard, Status Bar & Workspaces")
@MainActor
struct DesktopPolishAndWorkspacesTests {
    // MARK: - Helpers

    private func makeControls(
        models: [ModelOptionInfo] = [],
        thoughtLevels: [ThoughtLevelOptionInfo] = [],
        currentModelId: String? = nil,
        currentThoughtLevelId: String? = nil
    ) -> SessionControlsInfo {
        SessionControlsInfo(
            models: models,
            thoughtLevels: thoughtLevels,
            currentModelId: currentModelId,
            currentThoughtLevelId: currentThoughtLevelId,
            modelConfigId: "model",
            thoughtLevelConfigId: "thought_level"
        )
    }

    private func makeSession(
        id: String,
        label: String? = nil,
        title: String? = nil,
        briefVersion: String? = nil,
        role: RoleInfo,
        workspace: String,
        cwd: String = "/tmp/ws",
        engine: String = "sample",
        model: String? = "default-model",
        requestedModel: String? = nil,
        jobId: String? = nil,
        taskId: String? = nil,
        parentId: String? = nil,
        handoffOrigin: String? = nil,
        batchId: String? = nil,
        state: SessionStateInfo = .ready,
        permissionMode: PermissionModeInfo = .interactive,
        permissionLocked: Bool = false,
        controls: SessionControlsInfo? = nil,
        exit: SessionExitInfo? = nil
    ) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: label,
            title: title,
            briefVersion: briefVersion,
            role: role,
            workspace: workspace,
            cwd: cwd,
            engine: engine,
            model: model,
            requestedModel: requestedModel,
            jobId: jobId,
            taskId: taskId,
            governanceWorkspace: parentId != nil ? "dev" : nil,
            parentSessionId: parentId,
            parentJobId: nil,
            handoffOrigin: handoffOrigin,
            batchId: batchId,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: state,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: permissionMode,
                accessMode: role == .verify ? .readOnly : .write,
                permissionLocked: permissionLocked,
                canSwitchPermissionLive: !permissionLocked,
                controls: controls ?? makeControls(),
                activeTurn: state == .running ? 1 : nil,
                capabilities: CapabilitiesInfo(
                    loadSession: true,
                    resumeSession: true,
                    closeSession: true,
                    mcpStdio: true,
                    mcpHttp: false,
                    mcpSse: false,
                    interactiveApproval: true,
                    readOnly: true
                ),
                engineSessionId: "ext-\(id)",
                exit: exit
            )
        )
    }

    // MARK: - A2 Tests

    @Test("A2: Sidebar projects L3/VERIFY under L3 workspaces, formats brief versions without vv, and preserves title and cwd leaf")
    func a2SidebarProjectionNamingAndInspectorLeaf() throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let l2Titled = makeSession(
            id: "s-l2",
            label: nil,
            title: "规划与派发会话",
            role: .l2Interactive,
            workspace: "dev",
            cwd: "/tmp/dev-root",
            engine: "codex"
        )
        let l2Labeled = makeSession(
            id: "s-l2-labeled",
            label: "置顶标签",
            title: "被覆盖标题",
            role: .l2Interactive,
            workspace: "dev",
            cwd: "/tmp/dev-root",
            engine: "codex"
        )
        let l2Fallback = makeSession(
            id: "s-l2-fallback",
            label: nil,
            title: nil,
            role: .l2Interactive,
            workspace: "dev",
            cwd: "/tmp/dev-root",
            engine: "claude"
        )
        let l3Single = makeSession(
            id: "s-l3-single",
            briefVersion: "v3",
            role: .l3,
            workspace: "dev/code",
            cwd: "/tmp/Anulus-anl-core-04",
            engine: "agy",
            jobId: "job-l3",
            taskId: "ANL-CORE-04",
            parentId: "s-l2",
            state: .running
        )
        let verifyA = makeSession(
            id: "s-ver-a",
            briefVersion: "v3",
            role: .verify,
            workspace: "dev/code",
            cwd: "/tmp/Anulus-verify-a",
            engine: "omp",
            jobId: "job-v1",
            taskId: "ANL-CORE-04",
            parentId: "s-l2",
            batchId: "batch-v",
            state: .running,
            permissionMode: .autoApprove,
            permissionLocked: false
        )
        let verifyB = makeSession(
            id: "s-ver-b",
            briefVersion: "3",
            role: .verify,
            workspace: "dev/code",
            cwd: "/tmp/Anulus-verify-b",
            engine: "codex",
            jobId: "job-v2",
            taskId: "ANL-CORE-04",
            parentId: "s-l2",
            batchId: "batch-v",
            state: .exited,
            permissionMode: .autoApprove,
            permissionLocked: false,
            exit: SessionExitInfo(exitCode: 0, signal: nil)
        )

        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "dev", path: "/tmp/dev-root", role: .l2Interactive, parent: nil),
                WorkspaceOverviewInfo(id: "dev/code", path: "/tmp/code", role: .l3, parent: "dev"),
            ],
            tasks: [],
            sessions: [l2Titled, l2Labeled, l2Fallback, l3Single, verifyA, verifyB],
            pendingDispatches: [],
            batches: [
                BatchOverviewInfo(
                    batchId: "batch-v",
                    parentSessionId: "s-l2",
                    workspace: "dev",
                    taskId: "ANL-CORE-04",
                    completed: 1,
                    total: 2
                ),
            ],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let sections = SidebarProjection.buildSections(from: overview)
        let l2Ws = try #require(sections.first(where: { $0.role == .l2Interactive })?.workspaces.first)
        #expect(l2Ws.batches.isEmpty)
        #expect(l2Ws.sessions.map(\.displayName) == ["规划与派发会话", "置顶标签", "claude"])
        for l2SessionNode in l2Ws.sessions {
            #expect(l2SessionNode.directChildren.isEmpty)
            #expect(l2SessionNode.batches.isEmpty)
        }

        let l3Ws = try #require(sections.first(where: { $0.role == .l3 })?.workspaces.first)
        #expect(l3Ws.sessions.map(\.id) == ["s-l3-single"])
        let singleNode = try #require(l3Ws.sessions.first)
        #expect(singleNode.displayName == "ANL-CORE-04 · agy (v3)")
        #expect(!singleNode.displayName.contains("vv"))
        #expect(singleNode.tooltip.contains("Anulus-anl-core-04"))

        #expect(l3Ws.batches.count == 1)
        let batch = try #require(l3Ws.batches.first)
        #expect(batch.isAllVerify)
        #expect(batch.children.map(\.displayName) == [
            "独立验收 · ANL-CORE-04 · omp (v3)",
            "独立验收 · ANL-CORE-04 · codex (v3)",
        ])
        #expect(batch.children.allSatisfy { !$0.displayName.contains("vv") })
        #expect(batch.children[0].tooltip.contains("Anulus-verify-a"))
        #expect(batch.children[0].tooltip.contains(L10n.string("permission.read_only")))

        // Selecting a worktree child updates right inspector display name to actual cwd leaf,
        // and returnToParentSession navigates cleanly back to parent L2.
        let app = AppStore()
        app.applyOverview(overview)
        app.inspector.mode = .files
        app.selectSession("s-l3-single")
        #expect(app.activeSessionId == "s-l3-single")
        #expect(app.inspector.rootDisplayName == "Anulus-anl-core-04")
        #expect(app.inspector.headerTitle == "Anulus-anl-core-04")
        #expect(app.activeSessionOverview?.parentSessionId == "s-l2")

        app.returnToParentSession()
        #expect(app.activeSessionId == "s-l2")
    }

    @Test("A2: applyOverview skips identical snapshots and MainWindowController configures background policy synchronously before presentation")
    func a2OverviewSkipAndAsyncWindowProbe() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let s1 = makeSession(id: "s-1", role: .l2Interactive, workspace: "dev", state: .ready)
        let s2 = makeSession(id: "s-2", role: .l2Interactive, workspace: "dev", state: .ready)
        var overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "dev", path: "/tmp/dev", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [s1, s2],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let app = AppStore()
        defer { app.shutdown() }
        app.applyOverview(overview)
        let store1 = try #require(app.sessionStores["s-1"])
        let store2 = try #require(app.sessionStores["s-2"])
        let initialSync1 = store1.overviewSyncCount
        let initialSync2 = store2.overviewSyncCount

        // Identical snapshot returns early without touching any SessionStore.
        for _ in 0..<5 {
            app.applyOverview(overview)
        }
        #expect(store1.overviewSyncCount == initialSync1)
        #expect(store2.overviewSyncCount == initialSync2)

        // Mutating only s-2 syncs s-2 while skipping unchanged s-1.
        overview.sessions[1].waitingReply = true
        app.applyOverview(overview)
        #expect(store1.overviewSyncCount == initialSync1)
        #expect(store2.overviewSyncCount == initialSync2 + 1)

        // MainWindowController configures background window layering and single focus guard synchronously before presentation.
        let controller = MainWindowController(store: app)
        let window = try #require(controller.window)
        defer { controller.teardown() }
        #expect(window.contentViewController === controller.splitController)
        #expect(window.level == InspectionWindowPolicy.backgroundWindowLevel)
        #expect(window.collectionBehavior.contains(.ignoresCycle))
        #expect(!window.collectionBehavior.contains(.moveToActiveSpace))
        #expect(!window.hidesOnDeactivate)
        #expect(controller.focusGuard.mode == .mainWindow)
    }

    @Test("A2: Exited session repeated clicks never duplicate ANULUS START or assistant messages")
    func a2ExitedSessionNoDuplicateReplay() throws {
        let overview = makeSession(
            id: "s-exited-job",
            role: .l3,
            workspace: "dev/code",
            jobId: "job-99",
            taskId: "T-99",
            parentId: "s-l2",
            state: .running
        )
        let session = SessionStore(overview: overview, host: nil)

        func replayInitialBatch() {
            session.applyEvent(.turnSubmitted(
                turnId: 1,
                text: "[ANULUS START] role=L3 task=T-99 brief=v1",
                origin: .dispatch
            ))
            session.applyEvent(.turnStarted(turnId: 1))
            session.applyEvent(.textDelta(turnId: 1, itemId: 1, text: "Work done."))
            session.applyEvent(.turnFinished(turnId: 1, status: .completed, usage: nil, resolvedModel: "m1"))
            session.applyEvent(.exited(code: 0, signal: nil, requested: false, groupReaped: false))
        }

        replayInitialBatch()
        replayInitialBatch()
        replayInitialBatch()

        let govEntries = session.timeline.filter {
            if case .governance = $0 { return true }
            return false
        }
        let assistantEntries = session.timeline.compactMap { item -> AssistantTurnModel? in
            if case let .assistant(model) = item { return model }
            return nil
        }
        #expect(govEntries.count == 1)
        #expect(assistantEntries.count == 1)
        #expect(assistantEntries.first?.text == "Work done.")
    }

    @Test("A2: ErrorLocalizer preserves sanitized detail for all codes and job sessions hide retry actions")
    func a2ErrorDetailsAndDispatchedJobRetrySuppression() {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let allCodes = [
            "ProtocolError", "InvalidFrame", "InvalidConfig",
            "SpawnFailed", "TransportClosed", "Timeout",
            "ResumeUnavailable", "TurnBusy", "UnsupportedCapability",
            "InvalidInput", "QueueFull", "ApprovalExpired",
            "UnexpectedFutureCode",
        ]
        for code in allCodes {
            let localized = ErrorLocalizer.localizeProtocolError(code: code, detail: "quota exhausted (429)")
            #expect(localized.message.contains("quota exhausted (429)"), "Missing detail for \(code)")
        }

        let secretDetail = "rate limit ANULUS_SESSION_TOKEN=topsecret999 Bearer secret_bearer_42"
        let scrubbed = ErrorLocalizer.localizeProtocolError(code: "ProtocolError", detail: secretDetail)
        #expect(scrubbed.message.contains("rate limit"))
        #expect(!scrubbed.message.contains("topsecret999"))
        #expect(!scrubbed.message.contains("secret_bearer_42"))

        // Dispatched job session hides Retry Connection in both error banner and exited strip.
        let jobSession = SessionStore(
            overview: makeSession(id: "s-job", role: .l3, workspace: "dev/code", jobId: "job-1", taskId: "T-1"),
            host: nil
        )
        jobSession.applyEvent(.error(code: "ProtocolError", stage: "turn", protocolCode: 429, detail: "quota limit"))
        #expect(jobSession.errorBanner?.message.contains("quota limit") == true)
        #expect(!jobSession.showsRetryInErrorBanner)
        jobSession.applyEvent(.exited(code: 1, signal: nil, requested: false, groupReaped: false))
        #expect(!jobSession.showsRetryOnExit)

        // Manual session still permits Retry Connection on retryable error and abnormal exit.
        let manualSession = SessionStore(
            overview: makeSession(id: "s-manual", role: .l2Interactive, workspace: "dev", jobId: nil),
            host: nil
        )
        manualSession.applyEvent(.error(code: "ProtocolError", stage: "turn", protocolCode: 429, detail: "quota limit"))
        #expect(manualSession.showsRetryInErrorBanner)
        manualSession.applyEvent(.exited(code: 1, signal: nil, requested: false, groupReaped: false))
        #expect(manualSession.showsRetryOnExit)
    }

    // MARK: - A3 Tests

    @Test("The network stage uses bilingual copy and retains redacted details")
    func protocolNetworkErrorLocalization() {
        defer { L10n.resetConfigurationForTesting() }
        for (language, marker) in [("en", "network or proxy"), ("zh-Hans", "网络或代理")] {
            L10n.configure(language: language)
            let error = ErrorLocalizer.localizeProtocolError(
                code: "ProtocolError", stage: "codex_network", detail: "HTTP 502 Bearer secret-value"
            )
            #expect(error.retryable && error.message.contains(marker))
            #expect(error.message.contains("HTTP 502") && error.message.contains("[REDACTED]"))
            #expect(!error.message.contains("secret-value"))
        }
    }

    @Test("Timeline seals groups on the first text delta, updates prior tools in place, and round-trips v1 segments")
    func interleavedTimelineRoundTrip() throws {
        let overview = makeSession(id: "timeline", role: .l2Interactive, workspace: "dev")
        let session = SessionStore(overview: overview, host: nil)
        func update(_ item: UInt64, _ title: String, status: String = "inProgress") {
            session.applyEvent(.toolUpdated(update: .init(
                turnId: 1, itemId: item, kind: "command", title: title, status: status,
                structuredContent: [], content: [], subagent: nil
            )))
        }
        session.applyEvent(.turnStarted(turnId: 1))
        update(1, "Scan")
        guard case let .assistant(single) = try #require(session.timeline.last),
              let singleGroup = single.blocks.first?.traceGroup else { throw CancellationError() }
        #expect(!singleGroup.showsGroupHeader)
        session.applyEvent(.thoughtDelta(turnId: 1, itemId: 2, text: "Think"))
        guard case let .assistant(multiple) = try #require(session.timeline.last),
              let multipleGroup = multiple.blocks.first?.traceGroup else { throw CancellationError() }
        #expect(multipleGroup.showsGroupHeader)
        #expect(multipleGroup.summaryText.contains(L10n.string("chat.thought.label")))
        session.applyEvent(.textDelta(turnId: 1, itemId: 3, text: "A"))
        update(4, "Verify")
        session.applyEvent(.textDelta(turnId: 1, itemId: 5, text: "First"))
        update(1, "Scan complete", status: "completed")
        session.applyEvent(.textDelta(turnId: 1, itemId: 5, text: " result"))
        session.applyEvent(.textDelta(turnId: 1, itemId: 6, text: "Second"))

        guard case let .assistant(stream) = try #require(session.timeline.last),
              case let .traceGroup(first) = stream.blocks[0],
              case let .text(intro) = stream.blocks[1],
              case .traceGroup = stream.blocks[2],
              case let .text(result) = stream.blocks[3],
              case let .text(conclusion) = stream.blocks[4] else { throw CancellationError() }
        #expect(stream.blocks.count == 5)
        #expect(!first.expanded && !first.isActive)
        #expect(first.steps.first?.title == "Scan complete")
        #expect(intro.text == "A")
        #expect(result.text == "First result")
        #expect(conclusion.text == "Second")
        #expect(!stream.isStreamingText(result) && stream.isStreamingText(conclusion))
        #expect(stream.text == "A\n\nFirst result\n\nSecond")
        session.applyEvent(.turnFinished(turnId: 1, status: .completed, usage: nil, resolvedModel: "saved-model"))
        let raw = session.transcriptJSONSnapshot()
        #expect(parseTranscriptJson(raw: raw).count == 6)
        let restored = SessionStore(overview: overview, host: nil)
        #expect(restored.restoreFromTranscriptJSON(raw))
        guard case let .assistant(history) = try #require(restored.timeline.last),
              case let .traceGroup(historyGroup) = history.blocks[0] else { throw CancellationError() }
        #expect(restored.timeline.count == 1)
        #expect(history.blocks.count == 5 && history.text == stream.text)
        #expect(historyGroup.steps.map(\.title) == first.steps.map(\.title))
        #expect(history.resolvedModel == "saved-model")

        var pinned = AssistantTurnModel(turnId: 1, blocks: [
            .traceGroup(.init(steps: first.steps, expanded: true, userToggled: true))
        ])
        pinned.appendText(itemId: 7, text: "Body")
        #expect(pinned.blocks.first?.traceGroup?.expanded == true)
    }

    @Test("Only subagent metadata creates cards, and the checklist follows the active turn")
    func subagentCardsAndPlans() throws {
        let overview = makeSession(id: "subagent", role: .l2Interactive, workspace: "dev")
        let session = SessionStore(overview: overview, host: nil)
        let meta = SubagentInfo(
            action: "spawn", role: "reviewer", agentType: "research",
            agentId: "helper", prompt: "Inspect result", agentStatus: "inProgress"
        )
        func tool(_ itemId: UInt64, _ title: String, status: String, subagent: SubagentInfo? = nil, content: [String] = []) {
            session.applyEvent(.toolUpdated(update: .init(
                turnId: 3, itemId: itemId, kind: "mcp", title: title, status: status,
                structuredContent: [], content: content, subagent: subagent
            )))
        }
        session.applyEvent(.turnStarted(turnId: 3))
        tool(1, "anulus_dispatch", status: "completed")
        tool(2, "anulus_handoff", status: "completed")
        tool(3, "invoke_subagent", status: "running", subagent: meta)
        session.applyEvent(.textDelta(turnId: 3, itemId: 4, text: "Working"))
        tool(3, "invoke_subagent", status: "completed", content: ["Found the result"])
        guard case let .assistant(turn) = try #require(session.timeline.last),
              case let .subagent(card) = turn.blocks[1],
              case let .text(segment) = turn.blocks[2] else { throw CancellationError() }
        #expect(turn.steps.map(\.title) == ["anulus_dispatch", "anulus_handoff"])
        #expect(card.title == "reviewer" && card.subagent.agentType == "research")
        #expect(card.status == "completed" && card.subagent.prompt == "Inspect result")
        #expect(card.tool.output == "Found the result")
        #expect(turn.isStreamingText(segment))
        session.toggleSubagent(turnItemId: turn.id, cardId: card.id)
        if case let .assistant(updated) = session.timeline.last, case let .subagent(expanded) = updated.blocks[1] {
            #expect(expanded.tool.expanded)
        } else {
            Issue.record("Expanded subagent card missing")
        }

        let replay = SessionStore(overview: overview, host: nil)
        #expect(replay.applyReplayedEntries([
            .init(kind: .tool, id: "tool", text: nil, toolKind: "mcp",
                  title: "anulus_dispatch", status: "completed", content: [], subagent: nil),
            .init(kind: .tool, id: "agent", text: nil, toolKind: "collab",
                  title: "spawn_agent", status: "completed", content: ["Result"], subagent: meta)
        ]))
        let restored = SessionStore(overview: overview, host: nil)
        #expect(restored.restoreFromTranscriptJSON(replay.transcriptJSONSnapshot()))
        for source in [replay, restored] {
            guard case let .assistant(history) = try #require(source.timeline.last),
                  case let .subagent(card) = history.blocks[1] else { throw CancellationError() }
            #expect(history.steps.map(\.title) == ["anulus_dispatch"])
            #expect(card.subagent == meta && card.tool.output == "Result")
        }

        let statuses: [PlanEntryStatusInfo] = [.pending, .completed, .inProgress, .skipped, .failed]
        let entries = statuses.enumerated().map { PlanEntryInfo(content: "Step \($0.offset)", status: $0.element) }
        session.applyEvent(.planUpdated(turnId: 3, explanation: "Check results", entries: entries))
        #expect(session.planChecklist?.completedCount == 1)
        #expect(session.planChecklist?.currentStep == entries[2])
        #expect(session.planChecklist?.explanation == "Check results")
        #expect(!session.planChecklistExpanded)
        session.planChecklistExpanded.toggle()
        session.applyEvent(.planUpdated(turnId: 3, explanation: nil, entries: entries))
        #expect(session.planChecklistExpanded)
        #expect(Set(statuses.map { PlanChecklistBar.stepPresentation($0).symbol }).count == 5)
        session.applyEvent(.turnStarted(turnId: 4))
        session.applyEvent(.planUpdated(turnId: 3, explanation: nil, entries: entries))
        #expect(session.planChecklist == nil && !session.planChecklistExpanded)
        session.applyEvent(.planUpdated(turnId: 4, explanation: nil, entries: entries))
        session.planChecklistExpanded.toggle()
        session.applyEvent(.planUpdated(turnId: 4, explanation: nil, entries: []))
        #expect(session.planChecklist == nil && !session.planChecklistExpanded)
    }

    @Test("An expanded checklist fits short plans and scrolls long plans in the background window")
    func expandedPlanChecklistHeight() async throws {
        func measureChecklist(stepCount: Int) async throws -> (
            barHeight: CGFloat, viewportHeight: CGFloat, contentHeight: CGFloat, hasVerticalScroller: Bool
        ) {
            let plan = PlanChecklistModel(turnId: 1, explanation: nil, entries: (1...stepCount).map {
                PlanEntryInfo(content: "Step \($0)", status: .pending)
            })
            var height: CGFloat?
            let window = mountTestWindow(VStack(spacing: 0) {
                Color.clear.frame(maxHeight: .infinity)
                PlanChecklistBar(plan: plan, expanded: .constant(true), dark: false, increasedContrast: false)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            })
            defer { window.close() }
            await pumpTestWindow(window)
            await pumpTestWindow(window)

            let scrollView = try #require(findAppKitView(NSScrollView.self, in: window.contentView))
            return (
                try #require(height), scrollView.contentView.bounds.height,
                scrollView.contentView.documentRect.height, scrollView.hasVerticalScroller
            )
        }

        let short = try await measureChecklist(stepCount: 5)
        #expect((100...125).contains(short.barHeight))
        #expect(short.contentHeight == short.viewportHeight)
        #expect(!short.hasVerticalScroller)

        let long = try await measureChecklist(stepCount: 15)
        #expect((165...180).contains(long.barHeight))
        #expect(long.viewportHeight == 145)
        #expect(long.contentHeight > long.viewportHeight)
        #expect(long.hasVerticalScroller)
    }

    @Test("Only initial backlog deduplicates the restored conversation tail")
    func replayedTailAndRepeatedLiveMessages() {
        let overview = makeSession(id: "replay", role: .l2Interactive, workspace: "dev")
        let session = SessionStore(overview: overview, host: nil)
        let old = #"{"version":1,"entries":[{"kind":"user","text":"可以"},{"kind":"assistant","text":"Old answer"},{"kind":"user","text":"Different"},{"kind":"governance","origin":"receipt","text":"Receipt"}]}"#
        #expect(session.restoreFromTranscriptJSON(old))
        session.applyInitialEvents([
            .turnSubmitted(turnId: 8, text: "Different", origin: .user),
            .turnSubmitted(turnId: 9, text: "Receipt", origin: .receipt),
            .turnSubmitted(turnId: 10, text: "可以", origin: .user)
        ])
        session.applyEvent(.turnSubmitted(turnId: 11, text: "可以", origin: .user))
        session.applyEvent(.turnSubmitted(turnId: 12, text: "Receipt", origin: .receipt))
        session.applyEvent(.turnSubmitted(turnId: 13, text: "Receipt", origin: .receipt))
        let users = session.timeline.compactMap { item -> String? in
            if case let .user(_, text) = item { return text }
            return nil
        }
        let receipts = session.timeline.filter {
            if case .governance(_, .receipt, "Receipt", _) = $0 { return true }
            return false
        }
        #expect(users == ["可以", "Different", "可以", "可以"])
        #expect(receipts.count == 3)
    }

    @Test("Bottom tracking follows content growth and respects an upward scroll during a forced scroll")
    func timelineBottomTracking() {
        var state = TimelineBottomTracking()
        let bottom = TimelineBottomTracking.Metrics(nearBottom: true, contentHeight: 500, contentOffsetY: 200)
        let grown = TimelineBottomTracking.Metrics(nearBottom: false, contentHeight: 630, contentOffsetY: 231)
        var follows = state.geometryChanged(from: bottom, to: grown)
        #expect(follows)
        #expect(state.stickToBottom)
        state.beginForceScroll()
        follows = state.geometryChanged(from: bottom, to: grown)
        #expect(follows)
        var repeats = state.shouldRepeatForceScroll()
        #expect(repeats)
        state.beginForceScroll()
        let upward = TimelineBottomTracking.Metrics(nearBottom: false, contentHeight: 500, contentOffsetY: 155)
        follows = state.geometryChanged(from: bottom, to: upward)
        #expect(!follows)
        #expect(!state.stickToBottom && state.leftBottomDuringForceScroll)
        repeats = state.shouldRepeatForceScroll()
        #expect(!repeats)
        follows = state.geometryChanged(from: upward, to: grown)
        #expect(!follows)
        follows = state.geometryChanged(from: grown, to: bottom)
        #expect(!follows)
        #expect(state.stickToBottom)
    }

    @Test("A3: Timeline merges ToolUpdate.content, splits Thought-Tool-Thought, isolates session usage, localizes tool statuses, and retains empty failed turns")
    func a3TimelineAlignmentUsageIsolationAndStatuses() throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let session = SessionStore(
            overview: makeSession(id: "s-m32e", role: .l2Interactive, workspace: "dev"),
            host: nil
        )
        session.applyEvent(.turnStarted(turnId: 1))
        session.applyEvent(.thoughtDelta(turnId: 1, itemId: 1, text: "First "))
        session.applyEvent(.thoughtDelta(turnId: 1, itemId: 1, text: "thought"))
        session.applyEvent(.toolUpdated(update: ToolUpdateInfo(
            turnId: 1,
            itemId: 2,
            kind: "command",
            title: "cargo test",
            status: "timed_out",
            structuredContent: ["{\"text\":\"structured detail\"}"],
            content: ["plain stdout chunk"],
            subagent: nil
        )))
        // Same itemId after a tool must start a new independent thought step.
        session.applyEvent(.thoughtDelta(turnId: 1, itemId: 1, text: "Second thought"))

        let turnUsage = TurnUsageInfo(
            input: 210, output: 45, cacheRead: nil, cacheWrite: nil,
            reasoning: nil, total: 255, cost: nil, scope: .turn
        )
        let sessionUsage = TurnUsageInfo(
            input: 9999, output: 4444, cacheRead: nil, cacheWrite: nil,
            reasoning: nil, total: 14443, cost: nil, scope: .session
        )
        session.applyEvent(.usageUpdated(turnId: 1, usage: turnUsage))
        session.applyEvent(.usageUpdated(turnId: 1, usage: sessionUsage))
        session.applyEvent(.turnFinished(turnId: 1, status: .completed, usage: sessionUsage, resolvedModel: "m-1"))

        guard case let .assistant(model) = session.timeline.first else {
            Issue.record("Missing assistant turn")
            return
        }
        #expect(model.steps.count == 3)
        guard case let .thought(t1) = model.steps[0],
              case let .tool(tool) = model.steps[1],
              case let .thought(t2) = model.steps[2] else {
            Issue.record("Unexpected trace step order: \(model.steps)")
            return
        }
        #expect(t1.text == "First thought")
        #expect(t2.text == "Second thought")
        #expect(model.steps[0].id != model.steps[2].id)
        #expect(tool.output.contains("plain stdout chunk"))
        #expect(tool.output.contains("structured detail"))
        #expect(model.usage == turnUsage)
        #expect(session.sessionUsage == sessionUsage)

        // All tool statuses map to localized labels, semantic tones, and preserve rawStatus for tooltip.
        for (raw, expectedTone) in [
            ("completed", ToolStatusTone.neutral),
            ("in_progress", .running),
            ("inProgress", .running),
            ("inprogress", .running),
            ("running", .running),
            ("pending", .running),
            ("failed", .error),
            ("error", .error),
            ("declined", .error),
            ("rejected", .error),
            ("denied", .error),
            ("aborted", .error),
            ("cancelled", .error),
            ("canceled", .error),
            ("timeout", .error),
            ("timed_out", .error),
            ("timedout", .error),
            ("expired", .error),
        ] {
            let desc = ToolStatusLocalizer.describe(raw)
            #expect(desc.tone == expectedTone, "Wrong tone for \(raw)")
            #expect(desc.rawStatus == raw)
            #expect(!desc.label.isEmpty)
            #expect(desc.label != raw)
        }
        #expect(SessionStore.formatToolOutput(
            content: ["  first", "second  ", "first", " "],
            structuredContent: [#"{"text":" first "}"#, #""second""#, #"{"text":"third"}"#, "third"]
        ) == "first\nsecond\nthird")

        // Empty-text terminal .failed and .cancelled assistant turns are retained in transcript snapshot.
        session.applyEvent(.turnStarted(turnId: 2))
        session.applyEvent(.turnFinished(turnId: 2, status: .failed, usage: nil, resolvedModel: nil))
        session.applyEvent(.turnStarted(turnId: 3))
        session.applyEvent(.turnFinished(turnId: 3, status: .cancelled, usage: nil, resolvedModel: nil))
        let snapshot = session.snapshotTranscriptEntries()
        let statuses = snapshot.compactMap { entry -> TurnStatusInfo? in
            if case let .assistant(info) = entry { return info.status }
            return nil
        }
        #expect(statuses == [.completed, .completed, .completed, .failed, .cancelled])
    }

    @Test("A3: AutoApprove hides AllowOnce silently, reveals non-allowed outcomes, and hides checkmark for AllowAlways-only")
    func a3AutoApproveHidingAndAllowAlwaysOnlyCard() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let session = SessionStore(
            overview: makeSession(id: "s-auto", role: .l2Interactive, workspace: "dev", state: .running, permissionMode: .autoApprove),
            host: nil
        )

        // 1. AllowOnce under AutoApprove stays hidden; resolved as .allowed remains hidden.
        session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
            id: 10, turnId: 1, itemId: nil, title: "read file",
            options: [ApprovalOptionInfo(kind: .allowOnce, label: "Allow"), ApprovalOptionInfo(kind: .rejectOnce, label: "Deny")]
        )))
        #expect(session.sessionState == .running)
        #expect(session.timeline.isEmpty)
        session.applyEvent(.approvalResolved(id: 10, disposition: .allowed))
        #expect(session.timeline.isEmpty)

        // 2. AllowOnce hidden request that resolves as .denied/.cancelled/.expired reveals terminal row.
        for (idx, disp) in [ApprovalDispositionInfo.denied, .cancelled, .expired].enumerated() {
            let id = UInt64(20 + idx)
            session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
                id: id, turnId: 1, itemId: nil, title: "cmd-\(id)",
                options: [ApprovalOptionInfo(kind: .allowOnce, label: "Allow")]
            )))
            #expect(session.sessionState == .running)
            session.applyEvent(.approvalResolved(id: id, disposition: disp))
        }
        guard case let .assistant(turn) = session.timeline.first else {
            Issue.record("Expected assistant turn with revealed approvals")
            return
        }
        #expect(turn.approvals.map(\.disposition) == [.denied, .cancelled, .expired])

        // 3. AllowAlways-only request stays visible in AutoApprove and hides the allow-once checkmark button.
        session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
            id: 30, turnId: 1, itemId: nil, title: "grant workspace write",
            options: [
                ApprovalOptionInfo(kind: .allowAlways, label: "Always Allow"),
                ApprovalOptionInfo(kind: .rejectOnce, label: "Deny"),
            ]
        )))
        #expect(session.sessionState == .awaitingApproval)
        guard case let .assistant(updated) = session.timeline.first,
              let alwaysOnly = updated.approvals.first(where: { $0.approvalId == 30 }) else {
            Issue.record("Missing AllowAlways-only approval row")
            return
        }
        #expect(!alwaysOnly.offersAllowOnce)
        #expect(!alwaysOnly.showsAllowOnceButton)
        #expect(alwaysOnly.showsAllowAlwaysButton)

        let window = mountTestWindow(InlineApprovalRowView(
            item: alwaysOnly,
            dark: false,
            increasedContrast: false,
            onDecide: { _ in }
        ))
        defer { window.close() }
        await pumpTestWindow(window)
        let allowOnceBtn = findAppKitView(NSButton.self, in: window.contentView) {
            $0.accessibilityIdentifier() == "approval-allow-once-30"
        }
        #expect(allowOnceBtn == nil)
    }

    @Test("A3: Bounded transcript save distinguishes false, true, and thrown errors, and restores truncated flag")
    func a3BoundedTranscriptSemantics() async throws {
        let host = ControlAndTranscriptStubHost()
        let session = SessionStore(
            overview: makeSession(id: "s-tr", role: .l2Interactive, workspace: "dev"),
            host: host
        )

        // 1. Bounded save returning false -> clean, NOT truncated, no error.
        host.boundedSaveResult = .success(false)
        session.applyEvent(.textDelta(turnId: 1, itemId: 1, text: "short"))
        await session.persistTranscriptNow()
        #expect(!session.transcriptDirty)
        #expect(!session.transcriptTruncated)
        #expect(session.errorBanner == nil)

        // 2. Bounded save returning true -> clean, truncated = true, no error.
        host.boundedSaveResult = .success(true)
        session.applyEvent(.textDelta(turnId: 1, itemId: 1, text: " more"))
        await session.persistTranscriptNow()
        #expect(!session.transcriptDirty)
        #expect(session.transcriptTruncated)
        #expect(session.errorBanner == nil)

        // 3. Bounded save throwing -> stays dirty and shows errorBanner.
        host.boundedSaveResult = .failure(AnulusFfiError.Operation(message: "disk full"))
        session.applyEvent(.textDelta(turnId: 1, itemId: 1, text: " failed"))
        await session.persistTranscriptNow()
        #expect(session.transcriptDirty)
        #expect(session.errorBanner?.message == L10n.string("chat.transcript_save_error"))

        // 4. Restoring JSON with `"truncated": true` sets transcriptTruncated.
        let fresh = SessionStore(
            overview: makeSession(id: "s-tr2", role: .l2Interactive, workspace: "dev"),
            host: nil
        )
        let truncatedJSON = #"{"version":1,"truncated":true,"entries":[{"kind":"user","text":"hello"}]}"#
        #expect(fresh.restoreFromTranscriptJSON(truncatedJSON))
        #expect(fresh.transcriptTruncated)
    }

    @Test("Engine controls persist confirmed choices and retry restoration when a turn finishes")
    func a3EngineControlPreferencesLifecycle() async throws {
        let suiteName = "anulus.engine.prefs.test.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suiteName))
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let prefs = EngineControlPreferences(userDefaults: defaults)

        let catalog = makeControls(
            models: [
                ModelOptionInfo(id: "m-default", name: "Default", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
                ModelOptionInfo(id: "m-pro", name: "Pro", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ],
            thoughtLevels: [
                ThoughtLevelOptionInfo(id: "low", name: "Low", description: nil),
                ThoughtLevelOptionInfo(id: "high", name: "High", description: nil),
            ],
            currentModelId: "m-default",
            currentThoughtLevelId: "low"
        )

        // 1. Failing RPC never persists preference.
        let host = ControlAndTranscriptStubHost()
        host.controlsToReturn = catalog
        host.setModelError = AnulusFfiError.Operation(message: "Timeout")
        let s1 = SessionStore(
            overview: makeSession(id: "s-1", role: .l2Interactive, workspace: "dev", engine: "eng-a", controls: catalog),
            host: host,
            controlPreferences: prefs
        )
        s1.selectModel("m-pro")
        try await waitForCondition(timeout: .seconds(3)) { s1.errorBanner != nil }
        #expect(prefs.preference(for: "eng-a") == nil)

        // 2. Confirmed RPC saves model and thought level for eng-a only.
        host.setModelError = nil
        s1.selectModel("m-pro")
        try await waitForCondition(timeout: .seconds(3)) { prefs.preference(for: "eng-a")?.modelId == "m-pro" }
        s1.selectThoughtLevel("high")
        try await waitForCondition(timeout: .seconds(3)) { prefs.preference(for: "eng-a")?.thoughtLevelId == "high" }
        #expect(prefs.preference(for: "eng-b") == nil)
        #expect(EngineControlPreferences(userDefaults: defaults).sessionPreference(for: "s-1")
            == .init(modelId: "m-pro", thoughtLevelId: "high"))

        // 3. New manual session (even with engine-filled overview.model != nil, requestedModel == nil)
        // restores asynchronously off main thread and retries after TurnBusy.
        let restoreHost = ControlAndTranscriptStubHost()
        restoreHost.controlsToReturn = catalog
        restoreHost.failModelOnceWithTurnBusy = true
        let sManual = SessionStore(
            overview: makeSession(
                id: "s-manual-new",
                role: .l2Interactive,
                workspace: "dev",
                engine: "eng-a",
                model: "m-default",
                requestedModel: nil,
                jobId: nil
            ),
            host: restoreHost,
            controlPreferences: prefs
        )
        sManual.applyEvent(.controlsUpdated(controls: catalog))
        try await waitForCondition(timeout: .seconds(3)) { restoreHost.setModelCalls.count == 1 }
        // First attempt hit TurnBusy -> deferred until turnFinished.
        sManual.applyEvent(.turnStarted(turnId: 1))
        sManual.applyEvent(.turnFinished(turnId: 1, status: .completed, usage: nil, resolvedModel: nil))
        try await waitForCondition(timeout: .seconds(3)) {
            restoreHost.setModelCalls.count == 2
                && restoreHost.setThoughtCalls == ["high"]
                && sManual.controls.currentModelId == "m-pro"
                && sManual.controls.currentThoughtLevelId == "high"
        }
        #expect(!restoreHost.calledControlOnMainThread)

        // 4. Dispatched jobs and explicit new-session models keep their supplied controls.
        let guardHost = ControlAndTranscriptStubHost()
        guardHost.controlsToReturn = catalog
        let sJob = SessionStore(
            overview: makeSession(id: "s-job", role: .l3, workspace: "dev/code", engine: "eng-a", jobId: "job-1"),
            host: guardHost,
            controlPreferences: prefs
        )
        let sExplicit = SessionStore(
            overview: makeSession(id: "s-req", role: .l2Interactive, workspace: "dev", engine: "eng-a", requestedModel: "m-default"),
            host: guardHost,
            controlPreferences: prefs
        )
        let sResumed = SessionStore(
            overview: makeSession(id: "s-res", role: .l2Interactive, workspace: "dev", engine: "eng-a"),
            host: guardHost,
            controlPreferences: prefs,
            isResumedSession: true
        )
        sJob.applyEvent(.controlsUpdated(controls: catalog))
        sExplicit.applyEvent(.controlsUpdated(controls: catalog))
        try await Task.sleep(for: .milliseconds(80))
        #expect(guardHost.setModelCalls.isEmpty)
        #expect(guardHost.setThoughtCalls.isEmpty)

        // Old history has only the engine's thought preference.
        sResumed.applyEvent(.controlsUpdated(controls: catalog))
        try await waitForCondition(timeout: .seconds(3)) { sResumed.controls.currentThoughtLevelId == "high" }
        #expect(guardHost.setThoughtCalls == ["high"])
        #expect(guardHost.setModelCalls.isEmpty)
    }

    @Test("Session preferences keep the latest 200 selections and restore through overview and a transient not-ready response")
    func resumedControlsAndDeferredReady() async throws {
        let suite = "anulus.session-controls.test.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = EngineControlPreferences(userDefaults: defaults)
        prefs.saveModel("engine-model", thoughtLevelId: "low", for: "sample")
        for index in 0..<201 {
            prefs.saveSessionPreference(.init(modelId: "manual", thoughtLevelId: "xhigh"), for: "session-\(index)")
        }
        #expect(prefs.sessionPreference(for: "session-0") == nil)
        #expect(prefs.sessionPreference(for: "session-1")?.thoughtLevelId == "xhigh")
        prefs.saveSessionPreference(.init(modelId: "manual", thoughtLevelId: "xhigh"), for: "session-1")
        prefs.saveSessionPreference(.init(modelId: "manual"), for: "next")
        #expect(prefs.sessionPreference(for: "session-1") != nil)
        #expect(prefs.sessionPreference(for: "session-2") == nil)

        let catalog = makeControls(
            models: ["engine-model", "manual"].map {
                .init(id: $0, name: $0, description: nil, thoughtLevels: [], defaultThoughtLevelId: nil)
            },
            thoughtLevels: ["low", "xhigh"].map { .init(id: $0, name: $0, description: nil) },
            currentModelId: "engine-model", currentThoughtLevelId: "low"
        )
        let host = ControlAndTranscriptStubHost()
        host.controlsToReturn = catalog
        host.failNextModel(.Invalid(message: "protocol session is not ready"))
        let starting = makeSession(
            id: "session-1", role: .l2Interactive, workspace: "dev", requestedModel: "engine-model", state: .starting
        )
        let session = SessionStore(overview: starting, host: host, controlPreferences: prefs, isResumedSession: true)
        var next = starting
        next.protocol.controls = catalog
        session.syncOverview(next)
        #expect(host.setModelCalls.isEmpty)
        next.protocol.state = .ready
        session.syncOverview(next)
        try await waitForCondition(timeout: .seconds(10)) { session.controls.currentThoughtLevelId == "xhigh" }
        #expect(host.setModelCalls == ["manual", "manual"])
        #expect(host.setThoughtCalls == ["xhigh"])
    }

    @Test("Model and thought controls ignore repeat clicks and permission failures roll back in request order")
    func controlClickAndPermissionRaces() async throws {
        let host = ControlAndTranscriptStubHost()
        let overview = makeSession(id: UUID().uuidString, role: .l2Interactive, workspace: "dev")
        let suite = "anulus.control-race.test.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = EngineControlPreferences(userDefaults: defaults)
        host.controlsToReturn = overview.protocol.controls
        let session = SessionStore(overview: overview, host: host, controlPreferences: prefs)

        session.selectModel("manual")
        session.selectModel("other")
        session.selectThoughtLevel("premature")
        try await waitForCondition(timeout: .seconds(3)) { prefs.sessionPreference(for: overview.sessionId)?.modelId == "manual" }
        #expect(host.setModelCalls == ["manual"] && host.setThoughtCalls.isEmpty)
        session.selectThoughtLevel("xhigh")
        session.selectThoughtLevel("low")
        try await waitForCondition(timeout: .seconds(3)) { prefs.sessionPreference(for: overview.sessionId)?.thoughtLevelId == "xhigh" }
        #expect(host.setThoughtCalls == ["xhigh"])

        host.configurePermissionFailure(.interactive)
        session.selectPermissionMode(.autoApprove)
        session.selectPermissionMode(.interactive)
        #expect(session.permissionMode == .interactive)
        try await waitForCondition(timeout: .seconds(3)) { session.errorBanner != nil }
        #expect(host.permissionCalls == [.autoApprove, .interactive])
        #expect(session.permissionMode == .autoApprove)
    }

    // MARK: - A4 Tests

    @Test("A4: ChromeFocusGuard clears chrome control focus on activation/clicks, preserves Tab/Control navigation, and editors set focusRingType none")
    func a4ChromeFocusGuardAndEditorFocusRingNone() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 420),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }
        let root = NSView(frame: NSRect(x: 0, y: 0, width: 600, height: 420))
        let button = NSButton(title: "Tap", target: nil, action: nil)
        let segmented = NSSegmentedControl(labels: ["One", "Two"], trackingMode: .selectOne, target: nil, action: nil)
        let popup = NSPopUpButton(frame: NSRect(x: 0, y: 40, width: 120, height: 28), pullsDown: false)
        popup.addItems(withTitles: ["A", "B"])
        let textField = NSTextField(frame: NSRect(x: 0, y: 80, width: 180, height: 24))
        for view in [button, segmented, popup, textField] {
            root.addSubview(view)
        }
        window.contentView = root
        TestWindowSupport.present(window)

        var simulatedEvent: NSEvent?
        let focusGuard = ChromeFocusGuard(window: window, mode: .sheet) { simulatedEvent }
        defer { _ = focusGuard }

        // Without keyboard navigation, chrome controls lose focus asynchronously.
        simulatedEvent = nil
        for chromeControl in [button, segmented, popup] {
            _ = window.makeFirstResponder(chromeControl)
            try await Task.sleep(for: .milliseconds(40))
            #expect(window.firstResponder !== chromeControl)
        }

        // Real keyboard Tab navigation preserves focus on chrome buttons.
        simulatedEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "\t",
            charactersIgnoringModifiers: "\t",
            isARepeat: false,
            keyCode: 48
        )
        _ = window.makeFirstResponder(button)
        try await Task.sleep(for: .milliseconds(40))
        #expect(window.firstResponder === button)

        // Control-key navigation also preserves focus.
        simulatedEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [.control],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber,
            context: nil,
            characters: "f",
            charactersIgnoringModifiers: "f",
            isARepeat: false,
            keyCode: 3
        )
        _ = window.makeFirstResponder(segmented)
        try await Task.sleep(for: .milliseconds(40))
        #expect(window.firstResponder === segmented)

        // All three AppKit editors explicitly set focusRingType = .none on scrollView and textView.
        let editorWindow = mountTestWindow(VStack {
            ChatComposerTextView(
                text: .constant(""),
                isFocused: .constant(false),
                hasMarkedText: .constant(false),
                contentHeight: .constant(30),
                isEnabled: true,
                focusRequest: 0,
                onSubmit: {},
                onCancelAttempt: { _ in false }
            )
            .frame(height: 40)
            SourceEditorTextView(
                text: .constant("let x = 1"),
                language: "swift",
                highlightedLine: nil,
                documentLoadToken: UUID(),
                scrollRequestCounter: 0,
                dark: false,
                increasedContrast: false,
                onSave: {}
            )
            .frame(height: 80)
            PlainMonospacedEditor(text: .constant("k = 1"), accessibilityLabel: "Plain")
                .frame(height: 50)
        })
        defer { editorWindow.close() }
        await pumpTestWindow(editorWindow)

        let composer = try #require(findAppKitView(ComposerNSTextView.self, in: editorWindow.contentView))
        let source = try #require(findAppKitView(SourceEditorNSTextView.self, in: editorWindow.contentView))
        let plain = try #require(findAppKitView(NSTextView.self, in: editorWindow.contentView) {
            $0.accessibilityLabel() == "Plain"
        })
        for textView in [composer as NSTextView, source as NSTextView, plain] {
            #expect(textView.focusRingType == NSFocusRingType.none)
            let scrollView = try #require(textView.enclosingScrollView)
            #expect(scrollView.focusRingType == NSFocusRingType.none)
        }
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
    }

    @Test("A4: Inline error routing covers activeSession==nil, inspector read/external open failures, and stats export failure")
    func a4InlineErrorRoutingWithoutToasts() async throws {
        let host = ControlAndTranscriptStubHost()
        host.failAllActions = true
        let app = AppStore()
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: AppStore.emptyOverview)
        defer { app.shutdown() }

        // 1. activeSession == nil -> confirmDispatch failure surfaces in globalErrorBanner.
        #expect(app.activeSession == nil)
        app.confirmDispatch(jobId: "job-missing", allow: true)
        try await waitForCondition(timeout: .seconds(3)) { app.globalErrorBanner != nil }
        #expect(app.globalErrorBanner?.message == L10n.string("error.transport_closed"))
        app.dismissGlobalErrorBanner()
        #expect(app.globalErrorBanner == nil)

        // 2. Missing local file -> visible in inspector.errorMessage; unresolvable link -> inspector.saveErrorMessage.
        await app.openWorkspaceLink("definitely/missing/file.rs")
        #expect(app.rightInspectorVisible)
        #expect(app.inspector.errorMessage == L10n.string("inspector.file_read_error"))
        await app.openWorkspaceLink("")
        #expect(app.inspector.saveErrorMessage == L10n.string("inspector.file_read_error"))
        app.inspector.dismissSaveError()

        // 3. Failed external open -> visible in inspector.saveErrorMessage.
        app.openCurrentFileExternally()
        #expect(app.inspector.saveErrorMessage == L10n.string("inspector.external_open_error"))

        // 4. Stats export failure -> visible in StatsStore.exportErrorMessage.
        let stats = StatsStore(host: host)
        let tmpOut = FileManager.default.temporaryDirectory.appending(path: "anulus-stats-err-\(UUID()).json")
        defer { try? FileManager.default.removeItem(at: tmpOut) }
        let exported = await stats.exportReport(format: .json, to: tmpOut)
        #expect(!exported)
        #expect(stats.exportErrorMessage == L10n.string("stats.error.export"))
        stats.dismissExportError()
        #expect(stats.exportErrorMessage == nil)
    }

    @Test("A4: StatusBarController hides/restores without closing host, keeps strong menu targets, and tracks App Nap token")
    func a4StatusBarBackgroundPersistenceAndAppNap() async throws {
        TestWindowSupport.ensureBackgroundHost()

        let mockNap = MockAppNapManager()
        var appliedPolicies: [NSApplication.ActivationPolicy] = []
        let controller = StatusBarController(
            appNapManager: mockNap,
            allowSystemStatusItem: false,
            applyActivationPolicy: { appliedPolicies.append($0) }
        )

        // Strong menu item targets stay alive and invoke callbacks.
        var showClicks = 0
        var statsClicks = 0
        var quitClicks = 0
        controller.onShowWindow = { showClicks += 1 }
        controller.onOpenStats = { statsClicks += 1 }
        controller.onRequestQuit = { quitClicks += 1 }
        #expect(controller.showWindowItem.target != nil)
        #expect(controller.openStatsItem.target != nil)
        #expect(controller.quitItem.target != nil)
        #expect(controller.openStatsItem.title == L10n.string("stats.title"))
        let showIdx = controller.menu.index(of: controller.showWindowItem)
        let statsIdx = controller.menu.index(of: controller.openStatsItem)
        let quitIdx = controller.menu.index(of: controller.quitItem)
        #expect(statsIdx == showIdx + 1)
        #expect(quitIdx > statsIdx)
        #expect(controller.menu.item(at: statsIdx + 1)?.isSeparatorItem == true)
        let showAction = try #require(controller.showWindowItem.action)
        let statsAction = try #require(controller.openStatsItem.action)
        let quitAction = try #require(controller.quitItem.action)
        #expect(NSApplication.shared.sendAction(showAction, to: controller.showWindowItem.target, from: controller.showWindowItem))
        #expect(NSApplication.shared.sendAction(statsAction, to: controller.openStatsItem.target, from: controller.openStatsItem))
        #expect(NSApplication.shared.sendAction(quitAction, to: controller.quitItem.target, from: controller.quitItem))
        #expect(showClicks == 1)
        #expect(statsClicks == 1)
        #expect(quitClicks == 1)

        // Delegate hides main window on close without prompting quit confirmation or shutting down host.
        let host = ControlAndTranscriptStubHost()
        let app = AppStore()
        var overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "dev", path: "/tmp/dev", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [makeSession(id: "s-run", role: .l2Interactive, workspace: "dev", state: .running)],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: overview)
        defer { app.shutdown() }

        let delegate = AnulusAppDelegate(statusBarController: controller)
        delegate.bindStore(app)
        let mainController = try #require(delegate.ensureMainWindowController())
        let window = try #require(mainController.window)
        defer { mainController.teardown() }

        // Active running session acquires App Nap token immediately.
        #expect(controller.state.appNapTokenActive)
        #expect(mockNap.beginCount == 1)
        #expect(mockNap.endCount == 0)
        #expect(controller.statusSummaryItem.title.contains("1"))

        // Closing main window hides to menu bar, switches policy to .accessory, never closes host.
        #expect(!delegate.applicationShouldTerminateAfterLastWindowClosed(NSApplication.shared))
        #expect(!mainController.windowShouldClose(window))
        #expect(controller.state.isHiddenToMenuBar)
        #expect(controller.state.activationPolicy == .accessory)
        #expect(controller.state.statusItemInstalled)
        #expect(appliedPolicies.last == .accessory)
        #expect(host.closeCount == 0)

        // Tray menu Run Statistics item still opens the independent stats window while hidden to menu bar.
        #expect(NSApplication.shared.sendAction(statsAction, to: controller.openStatsItem.target, from: controller.openStatsItem))
        #expect(app.statsWindow != nil)
        #expect(app.activeStatsStore != nil)
        app.closeStatsWindow()

        // Reopen restores .regular policy.
        #expect(delegate.applicationShouldHandleReopen(NSApplication.shared, hasVisibleWindows: false))
        #expect(!controller.state.isHiddenToMenuBar)
        #expect(controller.state.activationPolicy == .regular)
        #expect(appliedPolicies.last == .regular)

        // Transitioning to idle releases App Nap token.
        overview.sessions[0].protocol.state = .ready
        app.applyOverview(overview)
        #expect(!controller.state.appNapTokenActive)
        #expect(mockNap.endCount == 1)

        // Re-acquiring while running then tearing down releases token and uninstalls status item.
        overview.sessions[0].protocol.state = .running
        app.applyOverview(overview)
        #expect(controller.state.appNapTokenActive)
        #expect(mockNap.beginCount == 2)
        controller.teardown()
        #expect(!controller.state.appNapTokenActive)
        #expect(!controller.state.statusItemInstalled)
        #expect(mockNap.endCount == 2)

        // Only quit path consults WindowCloseGuard.
        #expect(WindowCloseGuard.requiresConfirmation(hasRunningWork: true, hasUnsavedFile: false))
        #expect(!WindowCloseGuard.requiresConfirmation(hasRunningWork: false, hasUnsavedFile: false))
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
    }

    @Test("Settings atomically save routes, renamed workspace IDs, and tool references")
    func routingSettingsRoundTrip() async throws {
        let fixture = try WorkspaceSettingsHostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }
        let settings = SettingsStore(host: host, pathEnv: fixture.pathEnv, homeDir: fixture.root.path)
        defer { settings.teardown() }
        await settings.load()

        #expect(SettingsTab.allCases == [.general, .workspaces, .tools, .routing])
        #expect(settings.profiles.map(\.name) == ["general", "cheap", "verify", "verify_cross"])
        #expect(settings.profiles.filter(\.isRequired).map(\.name) == ["general", "verify"])
        #expect(settings.profiles.first { $0.name == "cheap" }?.isRequired == false)
        #expect(settings.profiles.first { $0.name == "verify_cross" }?.isRequired == false)
        #expect(settings.profiles.first { $0.name == "cheap" }?.section == .execution)
        #expect(settings.profiles.first { $0.name == "verify_cross" }?.section == .verification)

        let sample = try #require(settings.drafts.first)
        let general = try #require(settings.profiles.firstIndex { $0.name == "general" })
        let verify = try #require(settings.profiles.firstIndex { $0.name == "verify" })
        settings.deleteProfile(settings.profiles[general].id)
        settings.deleteProfile(settings.profiles[verify].id)
        #expect(settings.profiles.filter(\.isRequired).map(\.name) == ["general", "verify"])
        #expect(settings.profilesReferencingTool(sample.id) == ["general", "cheap", "verify_cross"])
        let secondary = settings.addCustomTool()
        settings.updateSelectedDraft { $0.program = sample.program }
        let routeId = settings.profiles[general].id
        settings.addCandidate(to: routeId)
        let added = try #require(settings.profiles[general].candidates.last?.id)
        settings.profiles[general].candidates[1].toolId = secondary
        settings.profiles[general].candidates[1].model = "sample-model-v2"
        settings.profiles[general].candidates[1].thoughtLevel = "high"
        #expect(settings.profilesReferencingTool(secondary) == ["general"])
        settings.moveCandidate(added, in: routeId, by: -1)
        #expect(settings.profiles[general].candidates.first?.id == added)
        settings.addCandidate(to: routeId)
        let redundant = try #require(settings.profiles[general].candidates.last?.id)
        settings.deleteCandidate(redundant, from: routeId)
        settings.addCandidate(to: settings.profiles[verify].id)
        settings.profiles[verify].candidates[0].toolId = secondary
        settings.addProfile(in: .verification)
        let custom = try #require(settings.selectedProfileIndex)
        let customId = settings.profiles[custom].id
        settings.profiles[custom].candidates[0].toolId = secondary
        settings.profiles[custom].name = "verify_custom_review"

        let parent = settings.addLevel2Workspace()
        settings.updateLevel2Workspace(id: parent) {
            $0.workspaceId = "media"
            $0.path = "~/alternate/media"
        }
        let child = settings.addLevel3Workspace()
        settings.setLevel3WorkspacePath(fixture.root.appending(path: "storage/media").path, id: child)
        #expect(settings.level3Workspaces.first?.workspaceId == "storage/media")
        let secondChild = settings.addLevel3Workspace()
        settings.setLevel3WorkspacePath(fixture.root.appending(path: "storage/media").path, id: secondChild)
        #expect(settings.level3Workspaces.last?.workspaceId == "storage/media-2")
        settings.removeLevel3Workspace(id: secondChild)

        let before = try Data(contentsOf: fixture.config)
        settings.updateSelectedDraft { $0.envEntries = [.init(key: "bad key", value: "fixture")] }
        settings.activeTab = .general
        settings.selectedDraftId = sample.id
        #expect(await settings.save() == nil)
        #expect(settings.activeTab == .tools)
        #expect(settings.selectedDraftId == secondary)
        #expect(settings.advancedExpanded)
        #expect(try Data(contentsOf: fixture.config) == before)
        settings.updateSelectedDraft { $0.envEntries = [] }

        settings.profiles[custom].name = "general"
        settings.selectedProfileId = routeId
        #expect(await settings.save() == nil)
        #expect(settings.activeTab == .routing)
        #expect(settings.selectedProfileId == customId)
        #expect(try Data(contentsOf: fixture.config) == before)
        settings.profiles[custom].name = "verify_custom_review"

        settings.confirmBeforeDispatch = true
        settings.skipAutoVerify = true
        _ = try #require(await settings.save())
        let profiles = try host.configuredProfiles()
        let saved = try #require(profiles.first { $0.id == "general" })
        #expect(saved.candidates.map(\.engine) == ["custom", "sample"])
        #expect(saved.candidates.first?.model == "sample-model-v2")
        #expect(saved.candidates.first?.thoughtLevel == "high")
        #expect(profiles.first { $0.id == "cheap" }?.candidates.first?.modelFamily == "example")
        #expect(profiles.contains { $0.id == "verify_custom_review" })
        #expect(try host.runtimeSettings().confirmBeforeDispatch)
        #expect(try host.runtimeSettings().skipAutoVerify)
        #expect(try host.configuredWorkspaces().level3.map(\.id) == ["storage/media"])

        settings.selectDraft(sample.id)
        settings.deleteSelectedTool()
        for legacy in settings.profiles.filter({ ["cheap", "verify_cross"].contains($0.name) }) {
            #expect(legacy.candidates.isEmpty)
            settings.deleteProfile(legacy.id)
        }
        settings.deleteProfile(customId)
        #expect(settings.profilesReferencingTool(secondary) == ["general", "verify"])
        _ = try #require(await settings.save())
        #expect(try host.configuredEngines().map(\.id) == ["custom"])
        let after = try host.configuredProfiles()
        #expect(after.map(\.id) == ["general", "verify"])
        #expect(after.allSatisfy { $0.candidates.map(\.engine) == ["custom"] })
    }

    @Test("A4: Permission picker drops Tool Default and Workspaces tab validates, abbreviates, saves atomically, and protects active workspaces")
    func a4PermissionsAndWorkspacesEndToEnd() async throws {
        // 1. Permission picker options and nil -> .interactive mapping.
        #expect(PermissionPickerChoice.availableChoices(for: .acp) == [.interactive, .autoApprove])
        #expect(PermissionPickerChoice.availableChoices(for: .codex) == [.interactive, .autoApprove])
        #expect(PermissionPickerChoice(from: nil) == .interactive)
        #expect(LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=settings-workspaces"]).inspectScene == .settingsWorkspaces)

        let nilPermEngine = EngineConfigEntryInfo(
            id: "acp-nil", program: "sample", adapter: .configured, homeMode: nil, readOnlyArgs: [],
            enforceLandlock: nil, modelArg: nil, defaultFamily: nil, protocol: .acp, protocolArgs: [],
            protocolReadOnlyArgs: [], protocolModelArg: nil, protocolEnv: [:], protocolEnvUnset: [],
            protocolPermissionMode: nil, codexSandbox: nil, codexApprovalPolicy: nil
        )
        #expect(EngineDraftItem.fromExisting(nilPermEngine).permissionMode == .interactive)

        // 2. $HOME abbreviation helper.
        #expect(SettingsValidation.abbreviateHomePath("/sample-home/Projects/app", homeDir: "/sample-home") == "~/Projects/app")
        #expect(SettingsValidation.abbreviateHomePath("/sample-home", homeDir: "/sample-home") == "~")
        #expect(SettingsValidation.abbreviateHomePath("/opt/other/app", homeDir: "/sample-home") == "/opt/other/app")

        // 3. Real AnulusHostHandle end-to-end workspaces load (preserving ~/), trim validation, saveFullSettings,
        // overview refresh, and active-workspace protection error localization without secret leaks.
        let fixture = try WorkspaceSettingsHostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }

        let appStore = AppStore(
            launchOptions: LaunchOptions(
                configPath: fixture.config.path,
                dataDir: fixture.dataDir.path,
                homeDir: fixture.root.path
            )
        )
        defer { appStore.shutdown() }
        appStore.attachOpenedHost(host, choices: try host.choices(), initialOverview: try host.overview())

        let settings = SettingsStore(host: host, pathEnv: fixture.pathEnv, homeDir: fixture.root.path)
        defer { settings.teardown() }
        await settings.load()
        #expect(settings.errorMessage == nil)
        #expect(settings.level1Workspace.workspaceId == "root")
        #expect(settings.level1Workspace.path == "~/root")
        #expect(settings.level2Workspaces.map(\.workspaceId) == ["ws-alpha"])
        #expect(settings.level2Workspaces.first?.path == "~/ws-alpha")

        // Trim-before-duplicate check catches " ws-alpha " colliding with "ws-alpha".
        let dupL2 = settings.addLevel2Workspace()
        settings.updateLevel2Workspace(id: dupL2) {
            $0.workspaceId = " ws-alpha "
            $0.path = "~/ws-dup"
        }
        #expect(await settings.save() == nil)
        #expect(settings.errorMessage == L10n.string("settings.error.workspace_duplicate"))

        // Empty path rejected.
        settings.updateLevel2Workspace(id: dupL2) {
            $0.workspaceId = " ws-beta "
            $0.path = "   "
        }
        #expect(await settings.save() == nil)
        #expect(settings.errorMessage == L10n.string("settings.error.workspace_path"))

        // Invalid level2 reference on level3 rejected.
        let newL3 = settings.addLevel3Workspace()
        let betaDir = fixture.root.appending(path: "ws-beta").path
        let repoDir = fixture.root.appending(path: "ws-repo").path
        settings.setLevel2WorkspacePath(betaDir, id: dupL2)
        #expect(settings.level2Workspaces.first(where: { $0.id == dupL2 })?.path == "~/ws-beta")
        settings.updateLevel3Workspace(id: newL3) {
            $0.workspaceId = " ws-beta/repo "
            $0.level2Id = "missing-l2"
        }
        settings.setLevel3WorkspacePath(repoDir, id: newL3)
        #expect(settings.level3Workspaces.first?.workspaceId == "ws-repo")
        #expect(await settings.save() == nil)
        #expect(settings.errorMessage == L10n.string("settings.error.workspace_level2"))

        // Fix the parent and customize the auto-filled workspace ID.
        settings.updateLevel3Workspace(id: newL3) {
            $0.workspaceId = " ws-beta/repo "
            $0.level2Id = " ws-beta "
        }
        let saved = try #require(await settings.save())
        appStore.applySavedSettings(choices: saved.choices, externalEditor: saved.externalEditor)
        try await waitForCondition(timeout: .seconds(3)) {
            appStore.overview.workspaces.contains { $0.id == "ws-beta" }
                && appStore.overview.workspaces.contains { $0.id == "ws-beta/repo" }
        }
        let persistedWs = try host.configuredWorkspaces()
        #expect(persistedWs.level2.map(\.id) == ["ws-alpha", "ws-beta"])
        #expect(persistedWs.level3.map(\.id) == ["ws-beta/repo"])
        #expect(persistedWs.level3.first?.path == "~/ws-repo")
        #expect(persistedWs.level3.first?.level2 == "ws-beta")

        // Open an active session in ws-alpha, then try deleting ws-alpha -> backend blocks & localizes cleanly.
        let sid = try host.openSession(request: SessionRequestInput(
            role: .l2Interactive,
            workspace: "ws-alpha",
            profile: "general",
            stackOverride: [],
            modelOverride: nil,
            proxyOverride: .followRules,
            label: nil,
            permissionMode: nil
        ))
        defer { try? host.killSession(sessionId: sid) }

        let alphaRowId = try #require(settings.level2Workspaces.first(where: { $0.workspaceId == "ws-alpha" })?.id)
        settings.removeLevel2Workspace(id: alphaRowId)
        #expect(await settings.save() == nil)
        let activeErr = try #require(settings.errorMessage)
        #expect(activeErr == L10n.string("settings.error.workspace_active"))
        #expect(!activeErr.contains(WorkspaceSettingsHostFixture.engineSecret))
        #expect(!activeErr.contains("ANULUS_SESSION_TOKEN"))
        try? host.killSession(sessionId: sid)
        await appStore.shutdown().value
    }

    @Test("A4: retrySession restores persisted thought_level strictly before subsequent submitTurn")
    func a4RetrySessionRestoresThoughtLevelStrictlyBeforeSubmitTurn() async throws {
        for resumable in [true, false] {
            let suite = "anulus.retry-thought-order.\(UUID().uuidString)"
            let defaults = try #require(UserDefaults(suiteName: suite))
            defer { defaults.removePersistentDomain(forName: suite) }

            let host = RetryOrderingStubHost(resumable: resumable)
            let app = AppStore(
                launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
                userDefaults: defaults
            )
            // Persist user's explicit model + xhigh thought level before the session exited.
            app.controlPreferences.saveSessionPreference(
                PersistedEngineControls(modelId: "m-pro", thoughtLevelId: "xhigh"),
                for: "sess-old"
            )
            app.controlPreferences.saveThoughtLevel("xhigh", modelId: "m-pro", for: "sample")

            let exited = SessionOverviewInfo(
                sessionId: "sess-old",
                label: "Manual L2",
                title: "Manual L2",
                briefVersion: nil,
                role: .l2Interactive,
                workspace: "ws-alpha",
                cwd: "/tmp/ws",
                engine: "sample",
                model: "m-pro",
                requestedModel: "m-pro",
                jobId: nil,
                taskId: nil,
                governanceWorkspace: nil,
                parentSessionId: nil,
                parentJobId: nil,
                handoffOrigin: nil,
                batchId: nil,
                waitingReply: false,
                protocol: ProtocolSessionOverviewInfo(
                    protocol: .acp,
                    state: .exited,
                    pendingApprovals: [],
                    pendingInboxCount: 0,
                    queuedUserTurns: [],
                    permissionMode: .interactive,
                    accessMode: .write,
                    permissionLocked: false,
                    canSwitchPermissionLive: true,
                    controls: host.defaultControls,
                    activeTurn: nil,
                    capabilities: CapabilitiesInfo(
                        loadSession: resumable,
                        resumeSession: resumable,
                        closeSession: true,
                        mcpStdio: true,
                        mcpHttp: false,
                        mcpSse: false,
                        interactiveApproval: true,
                        readOnly: true
                    ),
                    engineSessionId: resumable ? "ext-retry-1" : nil,
                    exit: SessionExitInfo(exitCode: 1, signal: nil)
                )
            )
            let initialOverview = HostOverviewInfo(
                workspaces: [WorkspaceOverviewInfo(id: "ws-alpha", path: "/tmp/ws", role: .l2Interactive, parent: nil)],
                tasks: [],
                sessions: [exited],
                pendingDispatches: [],
                batches: [],
                locks: [],
                undeliveredReceipts: [],
                diagnostics: [:]
            )
            host.setOverview(initialOverview)
            app.attachOpenedHost(
                host,
                choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
                initialOverview: initialOverview
            )
            defer { app.shutdown() }

            let oldStore = try #require(app.sessionStores["sess-old"])
            oldStore.triggerRetry()

            let expectedNextId = resumable ? "sess-old" : "sess-reopened"
            try await waitForCondition(timeout: .seconds(12)) {
                guard app.activeSessionId == expectedNextId,
                      let next = app.activeSession,
                      !next.exited,
                      next !== oldStore else {
                    return false
                }
                return true
            }

            // User immediately submits a turn right as the restarted session becomes ready,
            // while setSessionThoughtLevel is still in-flight (delayed ~60ms on stub host).
            let restarted = try #require(app.activeSession)
            restarted.composerText = "Continue task with xhigh reasoning"
            #expect(restarted.submitComposerPrompt())

            try await waitForCondition(timeout: .seconds(12)) {
                host.callLog.contains("submitTurn:\(expectedNextId):Continue task with xhigh reasoning")
            }

            let log = host.callLog
            let thoughtIdx = try #require(log.firstIndex(of: "setThought:\(expectedNextId):xhigh"))
            let submitIdx = try #require(log.firstIndex(of: "submitTurn:\(expectedNextId):Continue task with xhigh reasoning"))
            #expect(thoughtIdx < submitIdx, "Expected setSessionThoughtLevel before submitTurn, got: \(log)")
            #expect(restarted.controls.currentThoughtLevelId == "xhigh")
        }
    }
}

private final class RetryOrderingStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private let resumable: Bool
    private var overviewValue = AppStore.emptyOverview
    private var controlsBySession: [String: SessionControlsInfo] = [:]
    private var events: [String] = []

    let defaultControls = SessionControlsInfo(
        models: [
            ModelOptionInfo(id: "m-std", name: "Standard", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "m-pro", name: "Pro", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
        ],
        thoughtLevels: [
            ThoughtLevelOptionInfo(id: "high", name: "High", description: nil),
            ThoughtLevelOptionInfo(id: "xhigh", name: "Extra High", description: nil),
        ],
        currentModelId: "m-pro",
        currentThoughtLevelId: "high",
        modelConfigId: "model",
        thoughtLevelConfigId: "thought_level"
    )

    init(resumable: Bool) {
        self.resumable = resumable
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(resumable:) for this stub")
    }

    var callLog: [String] { lock.withLock { events } }

    func setOverview(_ overview: HostOverviewInfo) {
        lock.withLock { overviewValue = overview }
    }

    override func overview() throws -> HostOverviewInfo {
        lock.withLock { overviewValue }
    }

    override func listSessionHistory(workspace: String?) throws -> [SessionHistoryEntryInfo] {
        guard resumable else { return [] }
        return [
            SessionHistoryEntryInfo(
                format: 1,
                sessionId: "sess-old",
                workspace: "ws-alpha",
                role: .l2Interactive,
                engine: "sample",
                adapter: .acp,
                externalSessionId: "ext-retry-1",
                label: "Manual L2",
                title: "Manual L2",
                model: "m-pro",
                createdAtMs: 1_000,
                updatedAtMs: 2_000,
                status: .exited,
                hasTranscript: false
            ),
        ]
    }

    override func sessionProtocol(sessionId: String) throws -> ProtocolSessionOverviewInfo? {
        lock.withLock {
            overviewValue.sessions.first { $0.sessionId == sessionId }?.protocol
        }
    }

    override func resumeHistorySession(historySessionId: String, request: SessionRequestInput) throws -> String {
        lock.withLock {
            events.append("resume:\(historySessionId)")
            let ready = makeReadySession(id: historySessionId, controls: defaultControls)
            controlsBySession[historySessionId] = defaultControls
            overviewValue.sessions = [ready]
            return historySessionId
        }
    }

    override func openSession(request: SessionRequestInput) throws -> String {
        lock.withLock {
            let newId = "sess-reopened"
            events.append("open:\(newId)")
            let ready = makeReadySession(id: newId, controls: defaultControls)
            controlsBySession[newId] = defaultControls
            overviewValue.sessions = [ready]
            return newId
        }
    }

    override func sessionControls(sessionId: String) throws -> SessionControlsInfo? {
        lock.withLock { controlsBySession[sessionId] ?? defaultControls }
    }

    override func setSessionModel(sessionId: String, modelId: String) throws {
        Thread.sleep(forTimeInterval: 0.03)
        lock.withLock {
            events.append("setModel:\(sessionId):\(modelId)")
            var ctrl = controlsBySession[sessionId] ?? defaultControls
            ctrl.currentModelId = modelId
            controlsBySession[sessionId] = ctrl
        }
    }

    override func setSessionThoughtLevel(sessionId: String, levelId: String) throws {
        // Deliberately slower than instant user submission to expose race regressions.
        Thread.sleep(forTimeInterval: 0.06)
        lock.withLock {
            events.append("setThought:\(sessionId):\(levelId)")
            var ctrl = controlsBySession[sessionId] ?? defaultControls
            ctrl.currentThoughtLevelId = levelId
            controlsBySession[sessionId] = ctrl
        }
    }

    override func submitTurn(sessionId: String, text: String) throws {
        lock.withLock {
            events.append("submitTurn:\(sessionId):\(text)")
        }
    }

    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        throw AnulusFfiError.Operation(message: "stub")
    }

    private func makeReadySession(id: String, controls: SessionControlsInfo) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: "Manual L2",
            title: "Manual L2",
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "ws-alpha",
            cwd: "/tmp/ws",
            engine: "sample",
            model: "m-pro",
            requestedModel: "m-pro",
            jobId: nil,
            taskId: nil,
            governanceWorkspace: nil,
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: .ready,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: controls,
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: resumable ? "ext-retry-1" : nil,
                exit: nil
            )
        )
    }
}

@MainActor
private func waitForCondition(
    timeout: Duration,
    poll: Duration = .milliseconds(15),
    sourceLocation: SourceLocation = #_sourceLocation,
    condition: @MainActor () -> Bool
) async throws {
    let deadline = ContinuousClock.now + max(timeout, .seconds(10))
    while ContinuousClock.now < deadline {
        if condition() { return }
        try await Task.sleep(for: poll)
    }
    if condition() { return }
    Issue.record("Timed out waiting for async test condition", sourceLocation: sourceLocation)
    throw CancellationError()
}

private final class MockAppNapManager: AppNapActivityManaging {
    private(set) var beginCount = 0
    private(set) var endCount = 0

    func beginActivity(reason: String) -> NSObjectProtocol {
        beginCount += 1
        return NSObject()
    }

    func endActivity(_ token: NSObjectProtocol) {
        endCount += 1
    }
}

private final class ControlAndTranscriptStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var _boundedSaveResult: Result<Bool, Error> = .success(false)
    private var _controlsToReturn: SessionControlsInfo?
    private var _setModelError: Error?
    private var nextModelError: AnulusFfiError?
    private var _failModelOnceWithTurnBusy = false
    private var _setModelCalls: [String] = []
    private var _setThoughtCalls: [String] = []
    private var _calledOnMain = false
    private var _failAllActions = false
    private var _closeCount = 0
    private var permissionFailure: PermissionModeInfo?
    private var _permissionCalls: [PermissionModeInfo] = []

    func failNextModel(_ error: AnulusFfiError) {
        lock.withLock { nextModelError = error }
    }

    func configurePermissionFailure(_ mode: PermissionModeInfo) {
        lock.withLock { permissionFailure = mode }
    }

    var permissionCalls: [PermissionModeInfo] { lock.withLock { _permissionCalls } }

    var boundedSaveResult: Result<Bool, Error> {
        get { lock.withLock { _boundedSaveResult } }
        set { lock.withLock { _boundedSaveResult = newValue } }
    }

    var controlsToReturn: SessionControlsInfo? {
        get { lock.withLock { _controlsToReturn } }
        set { lock.withLock { _controlsToReturn = newValue } }
    }

    var setModelError: Error? {
        get { lock.withLock { _setModelError } }
        set { lock.withLock { _setModelError = newValue } }
    }

    var failModelOnceWithTurnBusy: Bool {
        get { lock.withLock { _failModelOnceWithTurnBusy } }
        set { lock.withLock { _failModelOnceWithTurnBusy = newValue } }
    }

    var failAllActions: Bool {
        get { lock.withLock { _failAllActions } }
        set { lock.withLock { _failAllActions = newValue } }
    }

    var setModelCalls: [String] { lock.withLock { _setModelCalls } }
    var setThoughtCalls: [String] { lock.withLock { _setThoughtCalls } }
    var calledControlOnMainThread: Bool { lock.withLock { _calledOnMain } }
    var closeCount: Int { lock.withLock { _closeCount } }

    override func closeHost() {
        lock.withLock { _closeCount += 1 }
    }

    override func statsReportFiltered(filter: StatsFilterInput) throws -> StatsReportInfo {
        StatsReportInfo(
            overall: StatsMetricsInfo(
                totalRuns: 0, deliveries: 0, verifyPassed: 0, verifyRework: 0,
                reworkRate: nil, techBugReworkRate: nil, reasonCodes: [:],
                failures: 0, envIssues: 0, meanDurationSec: nil, medianDurationSec: nil, p90DurationSec: nil,
                tokens: StatsTokenTotalsInfo(input: "0", output: "0", cacheRead: "0", cacheWrite: "0", reasoning: "0"),
                cacheHitRate: nil,
                cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 0, estimatedSamples: 0)
            ),
            byModelFamily: [], byModel: [], byEngine: [], byProfile: [], byWorkspace: [],
            runs: [], l3AttributedQuality: []
        )
    }

    override func saveSessionTranscriptBounded(sessionId: String, json: String) throws -> Bool {
        try lock.withLock { _boundedSaveResult }.get()
    }

    override func setSessionModel(sessionId: String, modelId: String) throws {
        try lock.withLock {
            if Thread.isMainThread { _calledOnMain = true }
            _setModelCalls.append(modelId)
            if let error = nextModelError {
                nextModelError = nil
                throw error
            }
            if _failModelOnceWithTurnBusy {
                _failModelOnceWithTurnBusy = false
                throw AnulusFfiError.Operation(message: "TurnBusy")
            }
            if let err = _setModelError {
                throw err
            }
            if var ctrl = _controlsToReturn {
                ctrl.currentModelId = modelId
                _controlsToReturn = ctrl
            }
        }
    }

    override func setSessionThoughtLevel(sessionId: String, levelId: String) throws {
        lock.withLock {
            if Thread.isMainThread { _calledOnMain = true }
            _setThoughtCalls.append(levelId)
            if var ctrl = _controlsToReturn {
                ctrl.currentThoughtLevelId = levelId
                _controlsToReturn = ctrl
            }
        }
    }

    override func sessionControls(sessionId: String) throws -> SessionControlsInfo? {
        lock.withLock { _controlsToReturn }
    }

    override func setSessionPermissionMode(sessionId: String, mode: PermissionModeInfo) throws {
        try lock.withLock {
            _permissionCalls.append(mode)
            if permissionFailure == mode {
                throw AnulusFfiError.Operation(message: "Timeout")
            }
        }
    }

    override func confirmDispatch(jobId: String, allow: Bool) throws -> String {
        if lock.withLock({ _failAllActions }) {
            throw AnulusFfiError.Closed
        }
        return ""
    }

    override func exportStatsFiltered(format: StatsFormat, filter: StatsFilterInput) throws -> String {
        if lock.withLock({ _failAllActions }) {
            throw AnulusFfiError.Operation(message: "export unavailable")
        }
        return "{}"
    }
}

private final class WorkspaceSettingsHostFixture {
    static let engineSecret = "fixture-ws-secret-7741"

    let root: URL
    let dataDir: URL
    let config: URL
    let repository: URL
    let pathEnv: String

    init() throws {
        repository = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { url, _ in
            url.deletingLastPathComponent()
        }
        root = FileManager.default.temporaryDirectory
            .appending(path: "anulus-ws-settings-\(UUID().uuidString)", directoryHint: .isDirectory)
            .resolvingSymlinksInPath()
        dataDir = root.appending(path: "data", directoryHint: .isDirectory)
        config = root.appending(path: "config.toml")

        for rel in ["root", "ws-alpha", "ws-beta", "ws-repo", "skills", "bin", "credentials", "data"] {
            try FileManager.default.createDirectory(
                at: root.appending(path: rel),
                withIntermediateDirectories: true
            )
        }

        let mockDst = root.appending(path: "mock_protocol_engine.py")
        let mockSrc = try String(
            contentsOf: repository.appending(path: "crates/anulus-cli/tests/fixtures/mock_protocol_engine.py"),
            encoding: .utf8
        )
        try mockSrc
            .replacingOccurrences(of: "EXAMPLE_ENGINE_VALUE", with: "EXAMPLE_API_KEY")
            .write(to: mockDst, atomically: true, encoding: .utf8)

        let runner = root.appending(path: "bin/example-agent")
        try Data("#!/bin/sh\nexec python3 \"$@\"\n".utf8).write(to: runner)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: runner.path)

        pathEnv = effectiveAgentPath(
            loginPath: root.appending(path: "bin").path,
            currentPath: ProcessInfo.processInfo.environment["PATH"],
            homeDir: root.path
        )

        let toml = """
        [level1]
        id = "root"
        path = "~/root"

        [[level2]]
        id = "ws-alpha"
        path = "~/ws-alpha"

        [engines.sample]
        program = "example-agent"
        adapter = "generic"
        home_mode = "isolated"
        protocol = "acp"
        protocol_args = ["-u", "\(mockDst.path)", "acp", "desktop", "--ffi", "--cred-dir", "\(root.appending(path: "credentials").path)"]
        enforce_landlock = false
        protocol_permission_mode = "interactive"

        [engines.sample.protocol_env]
        EXAMPLE_API_KEY = "\(Self.engineSecret)"

        [profiles]
        general = [{engine = "sample"}]
        cheap = [{engine = "sample", model_family = "example"}]
        verify_cross = [{engine = "sample"}]
        """
        try Data(toml.utf8).write(to: config)
    }

    func open() throws -> AnulusHostHandle {
        try AnulusHostHandle.open(
            configPath: config.path,
            homeDir: root.path,
            hostId: "macos-ws-test",
            mcpProgram: repository.appending(path: "target/release/anulus").path,
            skillsRoot: root.appending(path: "skills").path,
            dataDir: dataDir.path,
            pathEnv: pathEnv
        )
    }

    deinit {
        try? FileManager.default.removeItem(at: root)
    }
}
