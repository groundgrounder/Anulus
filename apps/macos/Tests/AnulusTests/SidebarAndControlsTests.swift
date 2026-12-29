import AnulusCore
import AppKit
import Foundation
import SwiftUI
import Testing
@testable import AnulusUI

@Suite("Sidebar, Model Picker, IME/Escape, Permissions, Errors, Inspector & L10n")
@MainActor
struct SidebarAndControlsTests {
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
        role: RoleInfo,
        workspace: String,
        parentId: String? = nil,
        batchId: String? = nil,
        taskId: String? = nil,
        state: SessionStateInfo = .ready,
        pendingApprovals: [UInt64] = [],
        waitingReply: Bool = false,
        unread: UInt64 = 0,
        permissionLocked: Bool = false,
        permissionMode: PermissionModeInfo = .interactive,
        accessMode: AccessModeInfo? = nil,
        exit: SessionExitInfo? = nil
    ) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: label,
            title: nil,
            briefVersion: nil,
            role: role,
            workspace: workspace,
            cwd: "/tmp/ws",
            engine: "sample",
            model: "sample-v2",
            requestedModel: nil,
            jobId: nil,
            taskId: taskId,
            governanceWorkspace: nil,
            parentSessionId: parentId,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: batchId,
            waitingReply: waitingReply,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: state,
                pendingApprovals: pendingApprovals,
                pendingInboxCount: unread,
                queuedUserTurns: [],
                permissionMode: permissionMode,
                accessMode: accessMode ?? (role == .verify ? .readOnly : .write),
                permissionLocked: permissionLocked,
                canSwitchPermissionLive: !permissionLocked,
                controls: makeControls(),
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: nil,
                exit: exit
            )
        )
    }

    @Test("Sidebar builds three tiers, monochrome states, flat single children, and semantic batches")
    func sidebarThreeTierAndSemanticBatchProjection() throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let l1 = makeSession(id: "s-l1", role: .l1, workspace: "global", state: .ready)
        let l2 = makeSession(id: "s-l2", role: .l2Interactive, workspace: "app", state: .running, unread: 2)
        let directL3 = makeSession(id: "s-l3-direct", role: .l3, workspace: "app/code", parentId: "s-l2", taskId: "TASK-01", state: .running)
        let v1 = makeSession(id: "s-v1", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-02", state: .awaitingApproval, pendingApprovals: [1], permissionMode: .autoApprove)
        let v2 = makeSession(id: "s-v2", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-02", state: .exited, permissionMode: .autoApprove, exit: SessionExitInfo(exitCode: 0, signal: nil))
        let p1 = makeSession(id: "s-p1", role: .l3, workspace: "app/code", parentId: "s-l2", batchId: "b-par", taskId: "TASK-03", waitingReply: true)
        let p2 = makeSession(id: "s-p2", role: .l3, workspace: "app/code", parentId: "s-l2", batchId: "b-par", taskId: "TASK-03", state: .running)
        let manualL3 = makeSession(id: "s-l3-man", role: .l3, workspace: "app/code", state: .ready)

        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "global", path: "/tmp/g", role: .l1, parent: nil),
                WorkspaceOverviewInfo(id: "app", path: "/tmp/a", role: .l2Interactive, parent: "global"),
                WorkspaceOverviewInfo(id: "app/code", path: "/tmp/c", role: .l3, parent: "app"),
            ],
            tasks: [
                TaskOverviewInfo(
                    workspace: "app",
                    taskId: "TASK-02",
                    title: "Core Shell",
                    derived: DerivedTaskStateInfo(status: .needsHuman, awaitingApproval: false, currentBriefVersion: 1, nextBriefVersion: 2, pendingVerifyVersion: nil),
                    project: nil,
                    planPath: nil,
                    planLine: nil
                ),
            ],
            sessions: [l1, l2, directL3, v1, v2, p1, p2, manualL3],
            pendingDispatches: [],
            batches: [
                BatchOverviewInfo(batchId: "b-ver", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-02", completed: 1, total: 2),
                BatchOverviewInfo(batchId: "b-par", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-03", completed: 0, total: 2),
            ],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let sections = SidebarProjection.buildSections(from: overview)
        #expect(sections.count == 3)
        #expect(sections.map(\.role) == [.l1, .l2Interactive, .l3])

        let l1Node = try #require(sections[0].workspaces.first?.sessions.first)
        #expect(l1Node.visualState == .ready)

        let l2Ws = try #require(sections[1].workspaces.first)
        let l2Node = try #require(l2Ws.sessions.first)
        #expect(l2Node.visualState == .running)
        #expect(l2Node.unreadCount == 2)
        // L2 sessions never nest L3/VERIFY children or batches.
        #expect(l2Node.directChildren.isEmpty)
        #expect(l2Node.batches.isEmpty)
        #expect(l2Ws.batches.isEmpty)

        // All L3/VERIFY sessions live directly under their target L3 workspace:
        // flat single tasks/manual sessions in `.sessions`, multi-member batches in `.batches`.
        let l3Ws = try #require(sections[2].workspaces.first)
        #expect(l3Ws.sessions.map(\.id) == ["s-l3-direct", "s-l3-man"])
        #expect(l3Ws.batches.count == 2)
        let verifyBatch = try #require(l3Ws.batches.first { $0.batchId == "b-ver" })
        #expect(verifyBatch.isAllVerify)
        #expect(verifyBatch.title == "独立验收 · TASK-02")
        #expect(verifyBatch.progressText == "1/2")
        #expect(verifyBatch.children.map(\.visualState) == [.attention(reason: .approval), .exited])
        let allLocked = verifyBatch.children.allSatisfy(\.isReadOnlyLocked)
        #expect(allLocked)

        let parallelBatch = try #require(l3Ws.batches.first { $0.batchId == "b-par" })
        #expect(!parallelBatch.isAllVerify)
        #expect(parallelBatch.title == "并行执行 · TASK-03")
        #expect(parallelBatch.children.first?.visualState == .attention(reason: .waitingReply))
    }

    @Test("Sidebar parent rows aggregate active child sessions with attention, summary, and tooltip")
    func sidebarActiveChildrenProjection() throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let parent = makeSession(
            id: "parent", label: "主会话", role: .l2Interactive, workspace: "app",
            state: .running, unread: 2
        )
        let running1 = makeSession(
            id: "child-a", label: "甲", role: .l3, workspace: "app/code", parentId: "parent", state: .running
        )
        let running2 = makeSession(
            id: "child-b", label: "乙", role: .l3, workspace: "app/code", parentId: "parent", state: .ready
        )
        let exitedState = makeSession(
            id: "child-exited-state", label: "丙", role: .l3, workspace: "app/code",
            parentId: "parent", state: .exited
        )
        let exitedFlag = makeSession(
            id: "child-exited-flag", label: "丁", role: .l3, workspace: "app/code",
            parentId: "parent", state: .running, exit: SessionExitInfo(exitCode: 0, signal: nil)
        )
        let unrelated = makeSession(
            id: "child-other", label: "无关", role: .l3, workspace: "app/code",
            parentId: "other-parent", state: .running
        )

        func makeOverview(_ sessions: [SessionOverviewInfo]) -> HostOverviewInfo {
            HostOverviewInfo(
                workspaces: [
                    WorkspaceOverviewInfo(id: "app", path: "/tmp/app", role: .l2Interactive, parent: nil),
                    WorkspaceOverviewInfo(id: "app/code", path: "/tmp/app/code", role: .l3, parent: "app"),
                ],
                tasks: [],
                sessions: [parent] + sessions,
                pendingDispatches: [],
                batches: [],
                locks: [],
                undeliveredReceipts: [],
                diagnostics: [:]
            )
        }
        func parentNode(in overview: HostOverviewInfo) throws -> SidebarSessionNode {
            let nodes = SidebarProjection.buildSections(from: overview).flatMap(\.workspaces).flatMap(\.sessions)
            return try #require(nodes.first { $0.id == parent.sessionId })
        }

        let activeOverview = makeOverview([running1, running2, exitedState, exitedFlag, unrelated])
        #expect(SidebarProjection.activeChildSessions(
            in: activeOverview, parentSessionId: parent.sessionId
        ).map(\.sessionId) == [running1.sessionId, running2.sessionId])

        let node = try parentNode(in: activeOverview)
        #expect(node.activeChildCount == 2)
        #expect(!node.activeChildrenNeedAttention)
        #expect(node.activeChildrenSummary == "活跃子会话：2（甲、乙）")
        #expect(node.tooltip.contains("2 条未读回执"))
        #expect(node.tooltip.hasSuffix(" · 活跃子会话：2（甲、乙）"))

        let attentionChildren: [(String, SessionOverviewInfo)] = [
            ("approval", makeSession(
                id: "child-approval", label: "审批", role: .verify, workspace: "app/code",
                parentId: "parent", state: .running, pendingApprovals: [1]
            )),
            ("userInput", makeSession(
                id: "child-input", label: "输入", role: .l3, workspace: "app/code",
                parentId: "parent", state: .awaitingApproval
            )),
            ("waitingReply", makeSession(
                id: "child-reply", label: "回复", role: .l3, workspace: "app/code",
                parentId: "parent", waitingReply: true
            )),
        ]
        for (reason, child) in attentionChildren {
            let attentionNode = try parentNode(in: makeOverview([running1, child]))
            #expect(attentionNode.activeChildCount == 2, "\(reason)")
            #expect(attentionNode.activeChildrenNeedAttention, "\(reason)")
        }

        let three = [running1, running2, makeSession(
            id: "child-c", label: "C", role: .l3, workspace: "app/code", parentId: "parent"
        )]
        let threeNode = try parentNode(in: makeOverview(three))
        #expect(threeNode.activeChildrenSummary == "活跃子会话：3（甲、乙、C）")
        L10n.configure(language: "en")
        let threeNodeEn = try parentNode(in: makeOverview(three))
        #expect(threeNodeEn.activeChildrenSummary == "Active child sessions: 3 (甲, 乙, C)")

        let four = three + [makeSession(
            id: "child-d", label: "D", role: .l3, workspace: "app/code", parentId: "parent"
        )]
        let fourNodeEn = try parentNode(in: makeOverview(four))
        #expect(fourNodeEn.activeChildrenSummary == "Active child sessions: 4 (甲, 乙, C, +1)")
        L10n.configure(language: "zh-Hans")
        let fourNode = try parentNode(in: makeOverview(four))
        #expect(fourNode.activeChildrenSummary == "活跃子会话：4（甲、乙、C、+1）")
        #expect(fourNode.tooltip.contains("活跃子会话：4（甲、乙、C、+1）"))

        let exitedOverview = makeOverview([exitedState, exitedFlag])
        let exitedNode = try parentNode(in: exitedOverview)
        #expect(exitedNode.activeChildCount == 0)
        #expect(!exitedNode.activeChildrenNeedAttention)
        #expect(exitedNode.activeChildrenSummary == nil)
        #expect(!exitedNode.tooltip.contains("活跃子会话"))

        let defaultValueNode = SidebarSessionNode(
            session: parent,
            displayName: "主会话",
            visualState: .running,
            isReadOnlyLocked: false,
            unreadCount: 0,
            tooltip: "主会话",
            directChildren: [],
            batches: []
        )
        #expect(defaultValueNode.activeChildCount == 0)
        #expect(!defaultValueNode.activeChildrenNeedAttention)
        #expect(defaultValueNode.activeChildrenSummary == nil)
    }

    @Test("Sidebar renders active child badges for normal and attention parents")
    func sidebarActiveChildrenRendering() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let normalParent = makeSession(
            id: "parent-normal", label: "主会话", role: .l2Interactive, workspace: "app",
            state: .running, unread: 3
        )
        let normalChild = makeSession(
            id: "child-normal", label: "执行", role: .l3, workspace: "app/code",
            parentId: "parent-normal", state: .running
        )
        let attentionParent = makeSession(
            id: "parent-attention", label: "值班会话", role: .l2Interactive, workspace: "ops", state: .running
        )
        let attentionChild = makeSession(
            id: "child-attention", label: "验收", role: .verify, workspace: "ops/code",
            parentId: "parent-attention", state: .awaitingApproval
        )
        let exitedParent = makeSession(
            id: "parent-exited", label: "结束会话", role: .l2Interactive, workspace: "done", state: .running
        )
        let exitedChild = makeSession(
            id: "child-exited", label: "已退出", role: .l3, workspace: "done/code",
            parentId: "parent-exited", state: .exited, exit: SessionExitInfo(exitCode: 0, signal: nil)
        )

        var overview = AppStore.emptyOverview
        overview.workspaces = [
            WorkspaceOverviewInfo(id: "app", path: "/tmp/app", role: .l2Interactive, parent: nil),
            WorkspaceOverviewInfo(id: "app/code", path: "/tmp/app/code", role: .l3, parent: "app"),
            WorkspaceOverviewInfo(id: "ops", path: "/tmp/ops", role: .l2Interactive, parent: nil),
            WorkspaceOverviewInfo(id: "ops/code", path: "/tmp/ops/code", role: .l3, parent: "ops"),
            WorkspaceOverviewInfo(id: "done", path: "/tmp/done", role: .l2Interactive, parent: nil),
            WorkspaceOverviewInfo(id: "done/code", path: "/tmp/done/code", role: .l3, parent: "done"),
        ]
        overview.sessions = [
            normalParent, normalChild, attentionParent, attentionChild, exitedParent, exitedChild,
        ]
        let app = AppStore()
        defer { app.shutdown() }
        app.isLoading = false
        app.applyOverview(overview)
        let controller = mountMainWindowController(store: app, size: NSSize(width: 1200, height: 760))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)
        let sidebarRoot = controller.splitController.sidebarHostingController.view
        #expect(sidebarRoot.bounds.width > 0)
        #expect(app.sidebarSections.flatMap(\.workspaces).flatMap(\.sessions).contains {
            $0.id == "parent-normal" && $0.activeChildCount == 1 && !$0.activeChildrenNeedAttention
        })
        #expect(app.sidebarSections.flatMap(\.workspaces).flatMap(\.sessions).contains {
            $0.id == "parent-attention" && $0.activeChildCount == 1 && $0.activeChildrenNeedAttention
        })
        #expect(app.sidebarSections.flatMap(\.workspaces).flatMap(\.sessions).contains {
            $0.id == "parent-exited" && $0.activeChildCount == 0 && $0.activeChildrenSummary == nil
        })

        for dark in [false, true] {
            let renderer = ImageRenderer(content: SidebarView(store: app)
                .environment(\.colorScheme, dark ? .dark : .light)
                .frame(width: 340, height: 520)
                .background(ChromePalette.sidebarSurface(
                    dark: dark, increasedContrast: false, reduceTransparency: true
                )))
            renderer.scale = 2
            let image = try #require(renderer.cgImage)
            #expect(image.width == 680 && image.height == 1040)
        }
    }

    @Test("SessionStore background transcript parsing matches restoreFromTranscriptJSON and keeps metadata")
    func sessionStoreBackgroundTranscriptParseMatchesRestore() throws {
        let overview = makeSession(id: "s-bg", role: .l2Interactive, workspace: "app")
        let turn = UUID()
        let group = UUID()
        let raw = TranscriptBlockMetadata.encode([
            TranscriptSegment(
                entry: .assistant(item: .init(
                    text: "Alpha", thoughts: [],
                    tools: [.init(title: "Scan", kind: "command", status: "completed", output: "ok")],
                    approvals: [], status: .completed, model: "saved-model", usage: nil
                )),
                metadata: .init(turn: turn, traceGroup: group, textItem: 2)
            ),
            TranscriptSegment(
                entry: .assistant(item: .init(
                    text: "Beta", thoughts: [], tools: [], approvals: [],
                    status: .completed, model: nil, usage: nil
                )),
                metadata: .init(turn: turn, textItem: 3)
            ),
        ])
        let truncatedRaw = raw.replacingOccurrences(
            of: "\"version\":1", with: "\"version\":1,\"truncated\":true"
        )
        #expect(truncatedRaw != raw)
        #expect(truncatedRaw.contains("\"truncated\":true"))

        let payload = SessionStore.parseRestoredTranscript(truncatedRaw)
        #expect(payload.truncated)
        #expect(payload.entries.count == 2)
        #expect(payload.metadata.count == 2)
        #expect(payload.metadata[0]?.traceGroup == group)
        #expect(payload.metadata[0]?.turn == turn)

        let sync = SessionStore(overview: overview, host: nil)
        let background = SessionStore(overview: overview, host: nil)
        #expect(sync.restoreFromTranscriptJSON(truncatedRaw))
        #expect(background.applyRestoredTranscript(payload))
        #expect(sync.transcriptTruncated)
        #expect(background.transcriptTruncated)
        #expect(sync.timeline.count == 1)
        #expect(background.timeline.count == 1)

        func assistantTurn(in store: SessionStore) throws -> AssistantTurnModel {
            try #require(store.timeline.last.flatMap { item -> AssistantTurnModel? in
                if case let .assistant(model) = item { return model }
                return nil
            })
        }
        let syncTurn = try assistantTurn(in: sync)
        let backgroundTurn = try assistantTurn(in: background)
        #expect(syncTurn.id == turn && backgroundTurn.id == turn)
        #expect(syncTurn.text == "Alpha\n\nBeta")
        #expect(backgroundTurn.text == syncTurn.text)
        #expect(backgroundTurn.resolvedModel == syncTurn.resolvedModel)
        #expect(syncTurn.resolvedModel == "saved-model")

        let syncGroup = try #require(syncTurn.blocks.first?.traceGroup)
        let backgroundGroup = try #require(backgroundTurn.blocks.first?.traceGroup)
        #expect(syncGroup.id == group && backgroundGroup.id == group)
        #expect(syncGroup.steps.map(\.title) == ["Scan"])
        #expect(backgroundGroup.steps.map(\.title) == ["Scan"])
        #expect(syncTurn.blocks.count == backgroundTurn.blocks.count)

        func textItemIds(_ turn: AssistantTurnModel) -> [UInt64] {
            turn.blocks.compactMap { block in
                if case let .text(segment) = block { return segment.itemId }
                return nil
            }
        }
        #expect(textItemIds(syncTurn) == [2, 3])
        #expect(textItemIds(backgroundTurn) == [2, 3])

        let emptyPayload = SessionStore.parseRestoredTranscript("")
        #expect(!emptyPayload.truncated && emptyPayload.entries.isEmpty)
        let emptyStore = SessionStore(overview: overview, host: nil)
        #expect(!emptyStore.applyRestoredTranscript(emptyPayload))
        #expect(!emptyStore.restoreFromTranscriptJSON(""))
        #expect(emptyStore.timeline.isEmpty)
    }

    @Test("ModelPickerLogic searches >=100 models and disambiguates duplicate names by provider")
    func modelPickerLargeListAndProviderDisambiguation() throws {
        var models: [ModelOptionInfo] = [
            ModelOptionInfo(id: "anthropic/claude-sonnet-4", name: "Claude Sonnet 4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "openrouter/claude-sonnet-4", name: "Claude Sonnet 4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "openai/gpt-5.4", name: "GPT-5.4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
        ]
        for idx in 1...117 {
            models.append(ModelOptionInfo(
                id: "provider-\(idx % 7)/model-\(idx)",
                name: "Model \(idx)",
                description: nil,
                thoughtLevels: [],
                defaultThoughtLevelId: nil
            ))
        }
        #expect(models.count == 120)

        let controls = makeControls(models: models, currentModelId: "openrouter/claude-sonnet-4")
        let allItems = ModelPickerLogic.buildItems(controls: controls)
        #expect(allItems.count == 120)

        let anth = try #require(allItems.first { $0.id == "anthropic/claude-sonnet-4" })
        let router = try #require(allItems.first { $0.id == "openrouter/claude-sonnet-4" })
        let unique = try #require(allItems.first { $0.id == "openai/gpt-5.4" })
        #expect(anth.providerTag == "anthropic")
        #expect(router.providerTag == "openrouter")
        #expect(router.isSelected)
        #expect(unique.providerTag == nil)

        let byProvider = ModelPickerLogic.buildItems(controls: controls, query: "openrouter")
        #expect(byProvider.map(\.id) == ["openrouter/claude-sonnet-4"])

        let byNumber = ModelPickerLogic.buildItems(controls: controls, query: "model-115")
        #expect(byNumber.map(\.id) == ["provider-3/model-115"])

        let empty = ModelPickerLogic.buildItems(controls: controls, query: "nonexistent-xyz")
        #expect(empty.isEmpty)
    }

    @Test("IME safety and precision Escape routing matrix")
    func imeSafetyAndEscapeRoutingMatrix() {
        // IME marked text blocks both Return submit and Escape cancel.
        #expect(ComposerKeyAction.decide(keyCode: 36, modifiers: [], hasMarkedText: true) == .passthrough)
        #expect(ComposerKeyAction.decide(keyCode: 53, modifiers: [], hasMarkedText: true) == .passthrough)
        #expect(ComposerKeyAction.decide(keyCode: 36, modifiers: [], hasMarkedText: false) == .submit)
        #expect(ComposerKeyAction.decide(keyCode: 36, modifiers: [.shift], hasMarkedText: false) == .insertNewline)
        #expect(ComposerKeyAction.decide(keyCode: 53, modifiers: [], hasMarkedText: false) == .cancelAttempt)
        #expect(ComposerKeyAction.decide(keyCode: 53, modifiers: [.command], hasMarkedText: false) == .passthrough)

        // Precision Escape routing matrix.
        #expect(EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: false)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, hasMarkedText: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, popoverPresented: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, menuTracking: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, hasAttachedSheet: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, hasModalWindow: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, hasBlockingChildWindow: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, isWindowKey: false)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, isExternalControlFocused: true)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, isInsideChatPane: false)))
        #expect(!EscapeRoutePolicy.shouldCancelTurn(EscapeRoutingContext(isUnmodifiedEscape: true, canCancelTurn: false)))
    }

    @Test("Read-only access keeps its badge when the approval strategy changes")
    func readOnlyAccessAndApprovalStrategy() {
        for role in [RoleInfo.verify, .l3] {
            let session = makeSession(id: "read-only", role: role, workspace: "app/code", accessMode: .readOnly)
            let store = SessionStore(overview: session, host: nil)
            #expect(store.isReadOnly)
            #expect(!store.permissionLocked)
            store.selectPermissionMode(.autoApprove)
            #expect(store.permissionMode == .autoApprove)
            store.selectPermissionMode(.interactive)
            #expect(store.permissionMode == .interactive)
            #expect(store.isReadOnly)
        }

        let session = makeSession(id: "locked", role: .l3, workspace: "app/code", permissionLocked: true)
        let store = SessionStore(overview: session, host: nil)
        store.selectPermissionMode(.autoApprove)
        #expect(store.permissionMode == .interactive)
        #expect(!store.isReadOnly)
    }

    @Test("ErrorLocalizer maps all runtime codes to humanized copy without leaking raw details")
    func errorLocalizerMapping() {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let retryableCodes = ["SpawnFailed", "TransportClosed", "Timeout", "ResumeUnavailable", "ProtocolError", "InvalidFrame", "InvalidConfig"]
        let nonRetryableCodes = ["TurnBusy", "UnsupportedCapability", "InvalidInput", "QueueFull", "ApprovalExpired"]

        for code in retryableCodes {
            let localized = ErrorLocalizer.localizeProtocolError(code: code)
            #expect(localized.retryable)
            #expect(!localized.message.contains(code))
        }
        for code in nonRetryableCodes {
            let localized = ErrorLocalizer.localizeProtocolError(code: code)
            #expect(!localized.retryable)
            #expect(!localized.message.contains(code))
        }

        let secretBearing = "SpawnFailed with ANULUS_SESSION_TOKEN=supersecret123"
        let mapped = ErrorLocalizer.localizeRawHostError(secretBearing)
        #expect(mapped.retryable)
        #expect(!mapped.message.contains("supersecret123"))
        #expect(!mapped.message.contains("ANULUS_SESSION_TOKEN"))
    }

    @Test("FileInspectorStore opens workspace paths with line highlight and enforces 2 MB limit")
    func fileInspectorPathJumpAndLimit() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let temp = FileManager.default.temporaryDirectory
            .appending(path: "anulus-inspector-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }

        let codeFile = temp.appending(path: "main.rs")
        try "line 1\nline 2\nline 3\nfn target() {}\nline 5\n".write(to: codeFile, atomically: true, encoding: .utf8)
        let mdFile = temp.appending(path: "notes.md")
        try "# Title\n\nBody paragraph.\n".write(to: mdFile, atomically: true, encoding: .utf8)
        let hugeFile = temp.appending(path: "huge.txt")
        try Data(repeating: 0x41, count: Int(FileInspectorStore.maxFileSizeBytes) + 64).write(to: hugeFile)

        let inspector = FileInspectorStore()
        inspector.browseWorkspace(path: temp.path, displayName: "sample")
        #expect(inspector.mode == .files)
        #expect(inspector.entries.count == 3)

        let jumped = await inspector.openLink(destination: "main.rs:4", baseDir: temp.path, homeDir: temp.path)
        #expect(jumped)
        #expect(inspector.mode == .source)
        #expect(inspector.document?.displayName == "main.rs")
        #expect(inspector.document?.highlightedLine == 4)

        await inspector.togglePreviewAndSource()
        #expect(inspector.mode == .preview)
        await inspector.togglePreviewAndSource()
        #expect(inspector.mode == .source)

        #expect(await inspector.openLink(destination: "notes.md", baseDir: temp.path, homeDir: temp.path))
        #expect(inspector.mode == .preview)

        await inspector.openFile(at: hugeFile, line: nil, preferredMode: .source)
        #expect(inspector.document?.content == .nonText(FileNonTextInfo(
            byteSize: FileInspectorStore.maxFileSizeBytes + 64, formatLabel: "TXT", reason: .tooLargeText
        )))
        #expect(inspector.errorMessage == nil)
        #expect(!inspector.isEditableDocument)

        inspector.navigateBack()
        #expect(inspector.mode == .files)
    }

    @Test("Bilingual localization and copy-glossary gate pass with zero violations")
    func bilingualLocalizationAndCopyGate() throws {
        L10n.configure(language: "en")
        #expect(L10n.string("sidebar.tier.l2") == "Level 2")
        #expect(L10n.string("action.allow") == "Allow")
        L10n.configure(language: "zh-Hans")
        #expect(L10n.string("sidebar.tier.l2") == "二级工作区")
        #expect(L10n.string("action.allow") == "放行")
        L10n.resetConfigurationForTesting()

        let repoRoot = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { url, _ in
            url.deletingLastPathComponent()
        }
        let script = repoRoot.appending(path: "tools/check-macos-copy.py")
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        process.arguments = ["-B", script.path]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        try process.run()
        process.waitUntilExit()
        let output = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        #expect(process.terminationStatus == 0, "copy gate failed: \(output)")
        #expect(output.contains("PASS:"))
    }

    @Test("Sidebar batch collapse persists across repeated overview polls and prunes stale keys")
    func batchCollapsePersistsAcrossOverviewPolls() {
        let appStore = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        let l2 = makeSession(id: "s-l2", role: .l2Interactive, workspace: "app", state: .running)
        let v1 = makeSession(id: "s-v1", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-01")
        let v2 = makeSession(id: "s-v2", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-01")
        let p1 = makeSession(id: "s-p1", role: .l3, workspace: "app/code", parentId: "s-l2", batchId: "b-par", taskId: "TASK-02")
        let p2 = makeSession(id: "s-p2", role: .l3, workspace: "app/code", parentId: "s-l2", batchId: "b-par", taskId: "TASK-02")

        let batchVer = BatchOverviewInfo(batchId: "b-ver", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-01", completed: 1, total: 2)
        let batchPar = BatchOverviewInfo(batchId: "b-par", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-02", completed: 0, total: 2)
        let verKey = "s-l2::b-ver"
        let parKey = "s-l2::b-par"

        func makeOverview(sessions: [SessionOverviewInfo], batches: [BatchOverviewInfo]) -> HostOverviewInfo {
            HostOverviewInfo(
                workspaces: [
                    WorkspaceOverviewInfo(id: "app", path: "/tmp/a", role: .l2Interactive, parent: nil),
                    WorkspaceOverviewInfo(id: "app/code", path: "/tmp/c", role: .l3, parent: "app"),
                ],
                tasks: [],
                sessions: sessions,
                pendingDispatches: [],
                batches: batches,
                locks: [],
                undeliveredReceipts: [],
                diagnostics: [:]
            )
        }

        let firstOverview = makeOverview(sessions: [l2, v1, v2], batches: [batchVer])
        appStore.applyOverview(firstOverview)
        #expect(appStore.expandedBatches.contains(verKey))

        // Collapse manually and verify repeated 350ms polling refreshes keep it collapsed.
        appStore.toggleBatchExpanded(verKey)
        #expect(!appStore.expandedBatches.contains(verKey))
        for _ in 0..<5 {
            appStore.applyOverview(firstOverview)
            #expect(!appStore.expandedBatches.contains(verKey))
        }

        // Introducing a new batch expands only the new batch while keeping the collapsed batch folded.
        let secondOverview = makeOverview(sessions: [l2, v1, v2, p1, p2], batches: [batchVer, batchPar])
        appStore.applyOverview(secondOverview)
        #expect(appStore.expandedBatches.contains(parKey))
        #expect(!appStore.expandedBatches.contains(verKey))

        // Re-expanding persists across subsequent refreshes.
        appStore.toggleBatchExpanded(verKey)
        appStore.applyOverview(secondOverview)
        #expect(appStore.expandedBatches.contains(verKey))
        #expect(appStore.expandedBatches.contains(parKey))

        // Removing a finished batch prunes stale keys so a future batch starts clean.
        let thirdOverview = makeOverview(sessions: [l2, p1, p2], batches: [batchPar])
        appStore.applyOverview(thirdOverview)
        #expect(!appStore.expandedBatches.contains(verKey))
        #expect(appStore.expandedBatches.contains(parKey))

        appStore.applyOverview(secondOverview)
        #expect(appStore.expandedBatches.contains(verKey))
    }

    @Test("Cross-session switching isolates force-scroll trigger keys, drafts, and AppKit undo stack")
    func crossSessionScrollTriggerAndComposerUndoIsolation() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let appStore = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        appStore.isLoading = false
        let sessA = makeSession(id: "sess-a", role: .l2Interactive, workspace: "app", state: .ready)
        let sessB = makeSession(id: "sess-b", role: .l2Interactive, workspace: "app", state: .ready)
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "app", path: "/tmp/a", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessA, sessB],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        appStore.applyOverview(overview)

        let storeA = try #require(appStore.sessionStores["sess-a"])
        let storeB = try #require(appStore.sessionStores["sess-b"])

        // Selecting both sessions once produces equal counters (1 == 1) but distinct composite trigger keys.
        #expect(storeA.forceScrollToBottomCounter == 1)
        appStore.selectSession("sess-b")
        #expect(storeB.forceScrollToBottomCounter == 1)
        #expect(SessionScrollTriggerKey(session: storeA) != SessionScrollTriggerKey(session: storeB))

        appStore.selectSession("sess-a")
        #expect(storeA.forceScrollToBottomCounter == 2)
        #expect(
            SessionScrollTriggerKey(session: storeA)
                != SessionScrollTriggerKey(sessionId: storeA.sessionId, counter: 1)
        )

        // Mount CenterPaneView in a non-intrusive background test window and verify ComposerNSTextView & undo isolation.
        storeA.composerText = ""
        storeB.composerText = "Draft kept for session B"

        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 920, height: 640),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }
        let hostingView = NSHostingView(rootView: CenterPaneView(store: appStore))
        hostingView.frame = NSRect(x: 0, y: 0, width: 920, height: 640)
        window.contentView = hostingView
        TestWindowSupport.present(window)

        func pumpLayout() async {
            hostingView.layoutSubtreeIfNeeded()
            window.layoutIfNeeded()
            try? await Task.sleep(for: .milliseconds(40))
            hostingView.layoutSubtreeIfNeeded()
            window.layoutIfNeeded()
        }

        func findComposerTextView(in root: NSView?) -> ComposerNSTextView? {
            guard let root else { return nil }
            if let tv = root as? ComposerNSTextView {
                return tv
            }
            for child in root.subviews {
                if let found = findComposerTextView(in: child) {
                    return found
                }
            }
            return nil
        }

        await pumpLayout()
        let textViewA = try #require(findComposerTextView(in: window.contentView))
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
        #expect(window.level == TestWindowSupport.backgroundWindowLevel)

        _ = window.makeFirstResponder(textViewA)
        textViewA.insertText("Draft typed in session A", replacementRange: NSRange(location: 0, length: 0))
        await pumpLayout()
        #expect(textViewA.string == "Draft typed in session A")
        #expect(storeA.composerText == "Draft typed in session A")
        #expect(textViewA.undoManager?.canUndo == true)

        // Switch to session B: composer view is recreated and prior session's undo stack is cleared.
        appStore.selectSession("sess-b")
        await pumpLayout()
        let textViewB = try #require(findComposerTextView(in: window.contentView))
        #expect(textViewB !== textViewA)
        #expect(textViewB.string == "Draft kept for session B")
        #expect(storeA.composerText == "Draft typed in session A")
        #expect(textViewB.undoManager?.canUndo == false)

        textViewB.undoManager?.undo()
        await pumpLayout()
        #expect(textViewB.string == "Draft kept for session B")
        #expect(storeB.composerText == "Draft kept for session B")

        // Switch back to session A: session A's draft remains intact without leaking undo history.
        appStore.selectSession("sess-a")
        await pumpLayout()
        let textViewA2 = try #require(findComposerTextView(in: window.contentView))
        #expect(textViewA2 !== textViewB)
        #expect(textViewA2.string == "Draft typed in session A")
        #expect(textViewA2.undoManager?.canUndo == false)
    }

    @Test("Failed prompt submission restores original draft without clobbering new edits, and shutdown persists once")
    func submitFailureRollbackAndSingleShutdownPersist() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let stubHost = StubTestHostHandle()
        let sessionOverview = makeSession(id: "s-fail", role: .l2Interactive, workspace: "app", state: .ready)
        let session = SessionStore(overview: sessionOverview, host: stubHost)

        // 1. Failing submit with empty composer restores exact original input and focuses input.
        stubHost.setSubmitHandler { _, _ in
            throw AnulusFfiError.Operation(message: "TransportClosed")
        }
        session.composerText = "  Original unsent prompt  "
        #expect(session.submitComposerPrompt())
        #expect(session.composerText.isEmpty)

        try await waitUntilCondition(timeout: .seconds(3)) {
            session.errorBanner != nil
        }
        #expect(session.composerText == "  Original unsent prompt  ")
        #expect(session.focusInputCounter == 1)

        // 2. Failing submit does NOT overwrite text typed by the user while the request was in flight.
        session.dismissErrorBanner()
        let gate = DispatchSemaphore(value: 0)
        stubHost.setSubmitHandler { _, _ in
            _ = gate.wait(timeout: .now() + 2.0)
            throw AnulusFfiError.Operation(message: "Timeout")
        }
        session.composerText = "First failed prompt"
        #expect(session.submitComposerPrompt())
        #expect(session.composerText.isEmpty)
        session.composerText = "Fresh user draft"
        gate.signal()

        try await waitUntilCondition(timeout: .seconds(3)) {
            session.errorBanner != nil
        }
        #expect(session.composerText == "Fresh user draft")

        // 3. AppStore.shutdown() persists each non-empty session transcript exactly once (no duplicate write).
        let appStore = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "app", path: "/tmp/a", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessionOverview],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        appStore.attachOpenedHost(
            stubHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: overview
        )
        let managed = try #require(appStore.sessionStores["s-fail"])
        managed.timeline = [.user(id: UUID(), text: "Persist once check")]
        stubHost.resetSaveCount()
        await appStore.shutdown().value
        #expect(stubHost.saveTranscriptCallCount == 1)
    }
    @Test("Native new-session sheet cancels without opening and submits the edited draft")
    func nativeNewSessionSheetLifecycle() async throws {
        let app = AppStore()
        let host = StubTestHostHandle()
        let workspace = WorkspaceOverviewInfo(id: "app", path: "/tmp", role: .l2Interactive, parent: nil)
        var initial = AppStore.emptyOverview
        initial.workspaces = [workspace]
        let opened = makeSession(id: "opened", role: .l2Interactive, workspace: workspace.id)
        host.setOverview(initial)
        host.setOpenResult(opened)
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: [], engines: ["sample"]), initialOverview: initial)
        defer { app.shutdown() }

        let controller = mountMainWindowController(store: app)
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        app.presentNewSessionSheet(for: workspace)
        var sheet = try await waitForNativeSheet(in: window)
        let firstID = try #require(app.activeSheet?.id)
        app.dismissSheet(id: firstID)
        try await waitUntilCondition(timeout: .seconds(3)) {
            window.attachedSheet == nil && app.dismissingSheet == nil && app.activeSheet == nil
        }
        await pumpTestWindow(window)
        #expect(host.openRequests.isEmpty)

        app.presentNewSessionSheet(for: workspace)
        sheet = try await waitForNativeSheet(in: window)
        #expect(sheet.sheetParent === window)
        guard case var .newSession(draft) = app.activeSheet?.content else {
            Issue.record("Missing draft for a presented sheet")
            return
        }
        draft.engine = "sample"
        draft.model = " sample-v2 "
        draft.label = " Edited session "
        draft.proxyMode = .forceDisable
        app.submitNewSession(draft)
        try await waitUntilCondition(timeout: .seconds(3)) {
            window.attachedSheet == nil && app.dismissingSheet == nil && app.activeSessionId == opened.sessionId
        }
        await pumpTestWindow(window)
        let request = try #require(host.openRequests.first)
        #expect(host.openRequests.count == 1)
        #expect(request.workspace == workspace.id)
        #expect(request.role == workspace.role)
        #expect(request.profile == "general")
        #expect(request.stackOverride == [StackCandidateInput(engine: "sample", model: "sample-v2", modelFamily: nil)])
        #expect(request.modelOverride == "sample-v2")
        #expect(request.label == "Edited session")
        #expect(request.proxyOverride == .forceDisable)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
    }

    @Test("A resumed session replaces the exited store after an overlapping overview refresh")
    func sameProcessHistoryResumeAndMergedRefresh() async throws {
        let app = AppStore()
        let host = StubTestHostHandle()
        let old = makeSession(id: "history", role: .l2Interactive, workspace: "app", state: .exited)
        let live = makeSession(id: old.sessionId, role: old.role, workspace: old.workspace)
        var initial = AppStore.emptyOverview
        initial.sessions = [old]
        let gate = DispatchSemaphore(value: 0)
        host.setOverview(initial)
        host.blockNextOverview(on: gate)
        host.setOpenResult(live)
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: initial)
        defer { app.shutdown() }
        app.loginEnvironment = { .init(proxyEnvironment: ["FTP_PROXY": "http://resume.invalid:8124"]) }
        app.resolveInheritedProxy = { $0 }
        let exitedStore = try #require(app.activeSession)
        try await waitUntilCondition(timeout: .seconds(3)) { exitedStore.pollTask == nil }

        let refresh = Task { await app.refreshOverview() }
        defer { gate.signal() }
        try await waitUntilCondition(timeout: .seconds(3)) { host.overviewBlocked }
        let entry = SessionHistoryEntryInfo(
            format: 1, sessionId: old.sessionId, workspace: old.workspace, role: old.role,
            engine: old.engine, adapter: .acp, externalSessionId: "external", label: nil,
            title: "History", model: old.model, createdAtMs: 0, updatedAtMs: 0, status: .exited, hasTranscript: false
        )
        app.resumeHistoryEntry(entry)
        try await waitUntilCondition(timeout: .seconds(3)) { host.historyResumed }
        try await Task.sleep(for: .milliseconds(50))
        gate.signal()
        await refresh.value
        try await waitUntilCondition(timeout: .seconds(3)) { app.activeSession?.isReady == true }
        let resumed = try #require(app.activeSession)
        #expect(resumed !== exitedStore)
        #expect(resumed.sessionId == live.sessionId)
        try await waitUntilCondition(timeout: .seconds(3)) { resumed.pollTask == nil }
        let subscriptions = host.subscriptionCount
        resumed.attachIfNeeded()
        try await waitUntilCondition(timeout: .seconds(3)) { host.subscriptionCount > subscriptions && resumed.pollTask == nil }
        #expect(host.overviewCallCount >= 2)
        #expect(host.proxyAtLaunch == [["FTP_PROXY": "http://resume.invalid:8124"]])
    }

    @Test("Manual launch uses the selected tool's saved controls and remembers the tool across app instances")
    func manualLaunchUsesSavedModel() async throws {
        let suite = "anulus.manual-launch.test.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let app = AppStore(userDefaults: defaults)
        defer { app.shutdown() }
        let host = StubTestHostHandle()
        let workspace = WorkspaceOverviewInfo(id: "app", path: "/tmp/app", role: .l2Interactive, parent: nil)
        var opened = makeSession(id: "new", role: .l2Interactive, workspace: workspace.id)
        opened.requestedModel = "saved-model"
        opened.protocol.controls = makeControls(
            thoughtLevels: [.init(id: "high", name: "High", description: nil)],
            currentModelId: "saved-model"
        )
        var initial = AppStore.emptyOverview
        initial.workspaces = [workspace]
        host.setOverview(initial)
        host.setOpenResult(opened)
        app.loginEnvironment = { .init(path: "/usr/bin", proxyEnvironment: ["HTTPS_PROXY": "http://login.invalid:8123"]) }
        app.resolveInheritedProxy = { $0 }
        app.attachOpenedHost(
            host, choices: HostChoicesInfo(profiles: ["compat"], engines: ["first", "sample"]), initialOverview: initial
        )
        app.controlPreferences.saveModel("saved-model", thoughtLevelId: "high", for: "sample")
        app.presentNewSessionSheet(for: workspace)
        guard case var .newSession(draft) = app.activeSheet?.content else { throw CancellationError() }
        #expect(draft.engine == "first")
        draft.engine = "sample"
        app.submitNewSession(draft)
        try await waitUntilCondition(timeout: .seconds(8)) {
            host.openRequests.count == 1 && host.thoughtChanges == ["high"]
        }
        let request = try #require(host.openRequests.first)
        #expect(request.profile == "compat")
        #expect(request.modelOverride == "saved-model")
        #expect(request.stackOverride == [.init(engine: "sample", model: "saved-model", modelFamily: nil)])
        #expect(host.proxyAtLaunch == [["HTTPS_PROXY": "http://login.invalid:8123"]])

        app.loginEnvironment = { .init(proxyEnvironment: ["HTTPS_PROXY": "http://retry.invalid:8124"]) }
        let active = try #require(app.activeSession)
        active.triggerRetry()
        try await waitUntilCondition(timeout: .seconds(4)) { host.openRequests.count == 2 }
        #expect(host.openRequests.last?.stackOverride == request.stackOverride)
        #expect(host.proxyAtLaunch.last == ["HTTPS_PROXY": "http://retry.invalid:8124"])

        let reopened = AppStore(userDefaults: defaults)
        defer { reopened.shutdown() }
        reopened.choices = app.choices
        reopened.presentNewSessionSheet(for: workspace)
        guard case let .newSession(remembered) = reopened.activeSheet?.content else { throw CancellationError() }
        #expect(remembered.engine == "sample")
        if let sheet = reopened.activeSheet { reopened.dismissSheet(id: sheet.id) }
        reopened.choices.engines = ["first"]
        reopened.presentNewSessionSheet(for: workspace)
        guard case let .newSession(fallback) = reopened.activeSheet?.content else { throw CancellationError() }
        #expect(fallback.engine == "first")
    }

    @Test("Cross-workspace handoff keeps its direct and batch children visible once")
    func handoffProjectionPopoverCleanupAndExitEviction() throws {
        let l2A = WorkspaceOverviewInfo(id: "a", path: "/tmp/a", role: .l2Interactive, parent: nil)
        let l2B = WorkspaceOverviewInfo(id: "b", path: "/tmp/b", role: .l2Interactive, parent: nil)
        let l3 = WorkspaceOverviewInfo(id: "b/dev", path: "/tmp/dev", role: .l3, parent: "b")
        let parent = makeSession(id: "parent", role: .l2Interactive, workspace: l2A.id)
        let handoff = makeSession(id: "handoff", role: .l2Handoff, workspace: l2B.id, parentId: parent.sessionId)
        let child = makeSession(id: "child", role: .l3, workspace: l3.id, parentId: handoff.sessionId)
        let verifier = makeSession(
            id: "verify", role: .verify, workspace: l3.id, parentId: handoff.sessionId,
            batchId: "batch", state: .awaitingApproval
        )
        let exited = makeSession(id: "exited", role: .l3, workspace: l3.id, state: .exited)
        var overview = AppStore.emptyOverview
        overview.workspaces = [l2A, l2B, l3]
        overview.sessions = [parent, handoff, child, verifier, exited]
        overview.batches = [BatchOverviewInfo(
            batchId: "batch", parentSessionId: handoff.sessionId, workspace: l2B.id, taskId: "T",
            completed: 0, total: 1
        )]

        let app = AppStore()
        app.applyOverview(overview)
        let nodes = app.sidebarSections.flatMap(\.workspaces).flatMap(\.sessions)
        #expect(nodes.map(\.id) == ["parent", "handoff", "child", "verify", "exited"])
        let handoffNode = try #require(nodes.first { $0.id == handoff.sessionId })
        #expect(handoffNode.directChildren.isEmpty)
        #expect(handoffNode.batches.isEmpty)
        let verifyNode = try #require(nodes.first { $0.id == verifier.sessionId })
        #expect(verifyNode.isReadOnlyLocked)
        #expect(verifyNode.tooltip.contains(verifier.protocol.permissionMode.localizedLabel))
        #expect(verifyNode.tooltip.contains(L10n.string("permission.read_only")))

        app.openHistoryPopover(for: l2A.id)
        app.leftSidebarVisible = false
        #expect(app.historyWorkspaceId == nil)
        let oldSelection = try #require(app.activeSession)
        oldSelection.modelPopoverPresented = true
        app.selectSession(verifier.sessionId)
        #expect(!oldSelection.anyPopoverPresented)
        #expect(app.activeSession?.isReadOnly == true)
        app.activeSession?.selectPermissionMode(.autoApprove)
        #expect(app.activeSession?.permissionMode == .autoApprove)

        app.selectSession(exited.sessionId)
        overview.sessions.removeLast()
        app.applyOverview(overview)
        #expect(app.sessionStores[exited.sessionId] == nil)
        #expect(app.activeSessionId == child.sessionId)

        app.selectSession(verifier.sessionId)
        let evicted = try #require(app.activeSession)
        #expect(!evicted.exited)
        overview.sessions.removeAll { $0.sessionId == verifier.sessionId }
        app.applyOverview(overview)
        #expect(evicted.exited && evicted.sessionState == .exited)
        #expect(app.sessionStores[verifier.sessionId] == nil)
        #expect(app.activeSessionId == handoff.sessionId)
    }

    @Test("Failed cancellation, approval, and transcript writes stay recoverable")
    func sessionOperationFailuresRollBack() async throws {
        let host = StubTestHostHandle()
        let overview = makeSession(id: "session", role: .l2Interactive, workspace: "app", state: .running)
        let session = SessionStore(overview: overview, host: host)
        host.setOperationFailure("Timeout")
        session.cancelActiveTurn()
        #expect(session.sessionState == .cancelling)
        try await waitUntilCondition(timeout: .seconds(3)) { session.sessionState == .running }
        #expect(session.canCancelWithEscape)

        session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
            id: 1, turnId: 1, itemId: nil, title: "Approve", options: []
        )))
        func decisionSent() -> Bool? {
            guard case let .assistant(turn) = session.timeline.last else { return nil }
            return turn.approvals.first?.decisionSent
        }
        #expect(decisionSent() == false)
        session.decideApproval(approvalId: 1, decision: .allowOnce)
        #expect(decisionSent() == true)
        try await waitUntilCondition(timeout: .seconds(3)) { decisionSent() == false }
        host.setOperationFailure("protocol approval is no longer pending")
        session.decideApproval(approvalId: 1, decision: .allowOnce)
        try await waitUntilCondition(timeout: .seconds(3)) {
            session.errorBanner?.message == L10n.string("error.approval_expired")
        }
        #expect(decisionSent() == true)

        session.applyEvent(.textDelta(turnId: 1, itemId: 1, text: "Transcript retained"))
        await session.persistTranscriptNow()
        #expect(session.transcriptDirty)
        #expect(session.errorBanner?.message == L10n.string("chat.transcript_save_error"))
        host.setOperationFailure(nil)
        session.dismissErrorBanner()
        await session.persistTranscriptNow()
        #expect(!session.transcriptDirty)
        #expect(session.errorBanner == nil)
        #expect(host.saveTranscriptCallCount == 2)
    }

    @Test("A4: Sidebar metrics remove footer/sign-off strips, toolbar drops chart.bar, stats opens independent window, and diagnostics appears on demand")
    func a4SidebarRowMetricsPlanAAndOnDemandDiagnosticsStrip() async throws {
        TestWindowSupport.ensureBackgroundHost()
        #expect((30...32).contains(ChromeMetrics.sidebarRowHeight))
        #expect((8...10).contains(ChromeMetrics.sidebarRowHorizontalPadding))
        #expect(ChromeMetrics.rowRadius == 8)
        #expect((26...28).contains(ChromeMetrics.inlineActionButtonSize))
        #expect(ChromeMetrics.inlineActionIconSize == 14)

        // Folders retain accent tint; documents use neutral secondary (lifting to primary on selection/hover).
        #expect(ChromePalette.fileIconTone(isDirectory: true, selected: false, hovered: false) == .accent)
        #expect(ChromePalette.fileIconTone(isDirectory: true, selected: true, hovered: false) == .accent)
        #expect(ChromePalette.fileIconTone(isDirectory: false, selected: false, hovered: false) == .secondary)
        #expect(ChromePalette.fileIconTone(isDirectory: false, selected: true, hovered: false) == .primary)
        #expect(ChromePalette.fileIconTone(isDirectory: false, selected: false, hovered: true) == .primary)

        let app = AppStore()
        defer { app.shutdown() }
        app.isLoading = false
        let controller = mountMainWindowController(store: app, size: NSSize(width: 1200, height: 760))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let sidebarRoot = controller.splitController.sidebarHostingController.view
        let sidebarIDs = collectAccessibilityIdentifiers(in: sidebarRoot)
        #expect(!sidebarIDs.contains("sidebar-stats-button"))
        #expect(!sidebarIDs.contains("sidebar-settings-button"))
        #expect(!sidebarIDs.contains("sidebar-diagnostics-strip"))

        // Toolbar never mounts toolbar-stats-button; opening stats presents an independent non-modal window
        // and reuses it across module switches.
        let toolbar = try #require(window.toolbar)
        #expect(!toolbar.items.contains { $0.view?.accessibilityIdentifier() == "toolbar-stats-button" })
        app.openStatsWindow(section: .rhythm)
        let statsWin = try #require(app.statsWindow)
        #expect(statsWin !== window)
        #expect(window.attachedSheet == nil)
        #expect(app.activeStatsStore?.selectedSection == .rhythm)
        app.openStatsWindow(section: .runs)
        #expect(app.statsWindow === statsWin)
        #expect(app.activeStatsStore?.selectedSection == .runs)
        app.closeStatsWindow()

        // Diagnostics continues to open as a native AppKit sheet on the main window.
        app.openDiagnosticsSheet()
        _ = try await waitForNativeSheet(in: window)
        if let diagID = app.activeSheet?.id {
            app.dismissSheet(id: diagID)
        }
        try await waitUntilCondition(timeout: .seconds(3)) {
            window.attachedSheet == nil && app.activeSheet == nil && app.dismissingSheet == nil
        }

        // Populating diagnostics surfaces the compact top-left diagnostics strip on demand,
        // and clearing diagnostics returns the notice area to zero vertical space.
        let sidebarScroll = try #require(findAppKitView(NSScrollView.self, in: sidebarRoot))
        let baselineContentHeight = sidebarScroll.documentView?.bounds.height ?? 0

        var overviewWithDiag = AppStore.emptyOverview
        overviewWithDiag.diagnostics = ["config.watch": "Fallback polling active"]
        app.applyOverview(overviewWithDiag)
        await pumpTestWindow(window)
        await pumpTestWindow(window)
        let diagContentHeight = sidebarScroll.documentView?.bounds.height ?? 0
        #expect(diagContentHeight >= baselineContentHeight + 24)

        app.applyOverview(AppStore.emptyOverview)
        await pumpTestWindow(window)
        await pumpTestWindow(window)
        let clearedContentHeight = sidebarScroll.documentView?.bounds.height ?? 0
        #expect(abs(clearedContentHeight - baselineContentHeight) <= 1.0)

        let diagSidebarIDs = collectAccessibilityIdentifiers(in: sidebarRoot)
        #expect(!diagSidebarIDs.contains("sidebar-stats-button"))
        #expect(!diagSidebarIDs.contains("sidebar-settings-button"))

        let sidebarSourceURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appending(path: "Sources/AnulusUI/SidebarView.swift")
        let sidebarSource = try String(contentsOf: sidebarSourceURL, encoding: .utf8)
        #expect(!sidebarSource.contains("footerBar"))
        #expect(!sidebarSource.contains("SidebarFooterButton"))
        #expect(!sidebarSource.contains("PendingSignOffStrip"))
        #expect(!sidebarSource.contains("sidebar-stats-button"))
        #expect(!sidebarSource.contains("sidebar-settings-button"))
        #expect(sidebarSource.contains("sidebar-diagnostics-strip"))
    }

    @Test("Sidebar unifies all three tiers flatly and preserves workspace session collapse across polling")
    func sidebarUnifiedTiersAndSessionCollapsePersistence() throws {
        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "global", path: "/tmp/g", role: .l1, parent: nil),
                WorkspaceOverviewInfo(id: "domain", path: "/tmp/d", role: .l2Interactive, parent: "global"),
                WorkspaceOverviewInfo(id: "domain/alpha", path: "/tmp/a", role: .l3, parent: "domain"),
                WorkspaceOverviewInfo(id: "domain/beta", path: "/tmp/b", role: .l3, parent: "domain"),
                WorkspaceOverviewInfo(id: "standalone", path: "/tmp/x", role: .l3, parent: nil),
            ],
            tasks: [],
            sessions: [
                makeSession(id: "s-l2", role: .l2Interactive, workspace: "domain", state: .running),
                makeSession(id: "s-l3", role: .l3, workspace: "domain/alpha", state: .ready),
            ],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let store = AppStore()
        store.applyOverview(overview)
        #expect(store.collapsedWorkspaces.isEmpty)
        #expect(store.sidebarSections.count == 3)
        #expect(store.sidebarSections[0].workspaces.map(\.displayName) == ["global"])
        #expect(store.sidebarSections[1].workspaces.map(\.displayName) == ["domain"])
        // L3 workspaces stay completely flat with full IDs (no parent grouping wrapper or prefix stripping).
        #expect(store.sidebarSections[2].workspaces.map(\.id) == ["domain/alpha", "domain/beta", "standalone"])
        #expect(store.sidebarSections[2].workspaces.map(\.displayName) == ["domain/alpha", "domain/beta", "standalone"])

        // Collapsing a workspace persists across repeated 350ms overview polls.
        store.toggleWorkspaceCollapsed("domain")
        #expect(store.collapsedWorkspaces.contains("domain"))
        for _ in 0..<5 {
            store.applyOverview(overview)
            #expect(store.collapsedWorkspaces.contains("domain"))
        }
        store.toggleWorkspaceCollapsed("domain")
        store.applyOverview(overview)
        #expect(!store.collapsedWorkspaces.contains("domain"))
    }

    @Test("Sidebar never renders sign-off cards even for needsHuman tasks while signOffTask still records host events")
    func sidebarOmitsPendingSignOffStripAndSignOffActionWorks() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let baselineOverview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "domain", path: "/tmp/d", role: .l2Interactive, parent: nil),
            ],
            tasks: [],
            sessions: [],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        var withNeedsHumanOverview = baselineOverview
        withNeedsHumanOverview.tasks = [
            TaskOverviewInfo(
                workspace: "domain",
                taskId: "T-SIGN",
                title: "Task T-SIGN",
                derived: DerivedTaskStateInfo(status: .needsHuman, awaitingApproval: false, currentBriefVersion: 1, nextBriefVersion: 2, pendingVerifyVersion: nil),
                project: "beta",
                planPath: "beta/plan.yaml",
                planLine: 8
            ),
        ]

        let store = AppStore()
        defer { store.shutdown() }
        store.isLoading = false
        store.applyOverview(baselineOverview)

        let controller = mountMainWindowController(store: store, size: NSSize(width: 1180, height: 740))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let sidebarRoot = controller.splitController.sidebarHostingController.view
        let sidebarScroll = try #require(findAppKitView(NSScrollView.self, in: sidebarRoot))
        let baselineHeight = sidebarScroll.documentView?.bounds.height ?? 0

        store.applyOverview(withNeedsHumanOverview)
        await pumpTestWindow(window)
        await pumpTestWindow(window)
        let withNeedsHumanHeight = sidebarScroll.documentView?.bounds.height ?? 0
        #expect(abs(withNeedsHumanHeight - baselineHeight) <= 1.0)

        store.signOffTask(workspace: "domain", taskId: "T-SIGN")
        #expect(store.overview.tasks.first?.derived.status == .completed)
        #expect(store.globalErrorBanner == nil)

        // Also confirm host-backed signOffTask dispatches recordHumanEvent(.humanSignedOff).
        let stubHost = StubTestHostHandle()
        stubHost.setOverview(withNeedsHumanOverview)
        let hostStore = AppStore()
        hostStore.attachOpenedHost(
            stubHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: withNeedsHumanOverview
        )
        hostStore.signOffTask(workspace: "domain", taskId: "T-SIGN")
        let deadline = ContinuousClock.now + .seconds(3)
        while stubHost.recordedHumanEvents.isEmpty && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(15))
        }
        #expect(stubHost.recordedHumanEvents == ["domain::T-SIGN::humanSignedOff"])
        await hostStore.shutdown().value
    }

    @Test("Undelivered receipts render, open their report, and can be dismissed")
    func undeliveredReceiptNoticeActions() async throws {
        let temp = FileManager.default.temporaryDirectory
            .appending(path: "anulus-receipt-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let report = temp.appending(path: "receipt.md")
        try Data("# receipt\n".utf8).write(to: report)
        let receipt = UndeliveredReceiptInfo(
            receiptId: "receipt-ui", workspace: "domain", callerSessionId: "session-ui",
            jobId: "job-ui", batchId: nil, role: .l3, taskId: "TASK-UI", briefVersion: "v1",
            status: "delivered", reasonCode: "spec_gap", engine: "sample", model: nil,
            reportPath: report.path, artifactVersion: "artifact-ui", executionCwd: temp.path,
            summary: "Needs review", envelope: "[ANULUS OUTCOME]", createdAt: "2026-12-20T00:00:00Z"
        )
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "domain", path: temp.path, role: .l2Interactive, parent: nil)],
            tasks: [], sessions: [], pendingDispatches: [], batches: [], locks: [],
            undeliveredReceipts: [receipt], diagnostics: [:]
        )
        let store = AppStore()
        store.applyOverview(overview)
        #expect(store.overview.undeliveredReceipts.map(\.receiptId) == ["receipt-ui"])

        await store.openReceiptReport(receipt)
        #expect(store.rightInspectorVisible)
        #expect(store.inspector.document?.url.standardizedFileURL == report.standardizedFileURL)

        store.dismissReceipt(receipt.receiptId)
        #expect(store.overview.undeliveredReceipts.isEmpty)
        let stub = StubTestHostHandle()
        stub.setOverview(overview)
        let hostStore = AppStore()
        hostStore.attachOpenedHost(
            stub,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: overview
        )
        hostStore.dismissReceipt(receipt.receiptId)
        let deadline = ContinuousClock.now + .seconds(3)
        while stub.dismissedReceiptIds.isEmpty && ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(15))
        }
        #expect(stub.dismissedReceiptIds == [receipt.receiptId])
        await hostStore.shutdown().value
    }

    @Test("Clicking a running session in history switches directly without calling resumeHistorySession")
    func resumeHistoryEntrySwitchesToRunningSession() throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let host = StubTestHostHandle()
        let liveSession = makeSession(id: "sess-live", role: .l2Interactive, workspace: "domain", state: .ready)
        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "domain", path: "/tmp/d", role: .l2Interactive, parent: nil),
            ],
            tasks: [],
            sessions: [liveSession],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        host.setOverview(overview)

        let store = AppStore()
        store.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: overview)
        store.activeSessionId = nil
        store.historyWorkspaceId = "domain"

        let runningEntry = SessionHistoryEntryInfo(
            format: 1,
            sessionId: "sess-live",
            workspace: "domain",
            role: .l2Interactive,
            engine: "sample",
            adapter: .acp,
            externalSessionId: "ext-1",
            label: nil,
            title: "Live Session",
            model: "sample-v2",
            createdAtMs: 1_000,
            updatedAtMs: 2_000,
            status: .running,
            hasTranscript: true
        )
        store.resumeHistoryEntry(runningEntry)
        #expect(store.historyWorkspaceId == nil)
        #expect(store.activeSessionId == "sess-live")
        #expect(!host.historyResumed)

        // Fallback mapping if backend reports "already running" during a race.
        let mapped = ErrorLocalizer.localizeRawHostError("history session is already running")
        #expect(!mapped.retryable)
        #expect(mapped.message == L10n.string("error.session_already_running"))
        store.shutdown()
    }

    @Test("A2: Right-pane Plan B NSOutlineView file tree, symlink-cycle protection, single-pass NSMenu actions, and source sub-bar cleanup")
    func a2WorkspaceFileTreeOutlineAndContextMenu() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let tempRoot = FileManager.default.temporaryDirectory
            .appending(path: "anulus-tree-\(UUID().uuidString)", directoryHint: .isDirectory)
        let wsA = tempRoot.appending(path: "ws-alpha", directoryHint: .isDirectory)
        let wsB = tempRoot.appending(path: "ws-beta", directoryHint: .isDirectory)
        let nestedDir = wsA.appending(path: "src/ui", directoryHint: .isDirectory)
        let spacedDir = wsA.appending(path: "docs/my guide", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: nestedDir, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: spacedDir, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: wsA.appending(path: ".git"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: wsA.appending(path: "target"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: wsA.appending(path: ".build"), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: wsB.appending(path: "pkg"), withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempRoot) }

        let swiftFile = nestedDir.appending(path: "Theme.swift")
        let spacedFile = spacedDir.appending(path: "Read Me.md")
        let dsStore = wsA.appending(path: ".DS_Store")
        let betaFile = wsB.appending(path: "pkg/app.rs")
        try "struct Theme {}\n".write(to: swiftFile, atomically: true, encoding: .utf8)
        try "# Guide\n".write(to: spacedFile, atomically: true, encoding: .utf8)
        try "ignored".write(to: dsStore, atomically: true, encoding: .utf8)
        try "fn main() {}\n".write(to: betaFile, atomically: true, encoding: .utf8)

        // Create a symlink cycle pointing back to the workspace root inside src/.
        let cycleLink = wsA.appending(path: "src/loop-root")
        try FileManager.default.createSymbolicLink(at: cycleLink, withDestinationURL: wsA)

        // Create a temp external-editor script capturing the opened file path.
        let editorLog = tempRoot.appending(path: "external-open.log")
        let editorScript = tempRoot.appending(path: "fake-editor.sh")
        try "#!/bin/sh\nprintf '%s' \"$1\" > \"\(editorLog.path)\"\n".write(
            to: editorScript, atomically: true, encoding: .utf8
        )
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: editorScript.path)

        let app = AppStore()
        defer { app.shutdown() }
        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "ws-alpha", path: wsA.path, role: .l2Interactive, parent: nil),
                WorkspaceOverviewInfo(id: "ws-beta", path: wsB.path, role: .l3, parent: "ws-alpha"),
            ],
            tasks: [],
            sessions: [makeSession(id: "s-tree", role: .l2Interactive, workspace: "ws-alpha", state: .ready)],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        app.applyOverview(overview)
        app.inspector.browseWorkspace(path: wsA.path, displayName: "ws-alpha", switchToFiles: true)

        var revealedURLs: [URL] = []
        let rightPane = RightPaneView(
            inspector: app.inspector,
            canInsertPathIntoComposer: app.activeSession?.exited == false,
            onExternalOpen: {},
            onExternalOpenURL: { url in
                _ = app.inspector.openEntryExternally(at: url, externalEditor: [editorScript.path])
            },
            onInsertPath: { url in
                app.insertFilePathIntoActiveComposer(url)
            },
            onCopyRelativePath: { url in
                app.copyRelativePathToPasteboard(url)
            },
            onRevealInFinder: { url in
                revealedURLs.append(url)
            }
        )
        let window = mountTestWindow(rightPane, size: NSSize(width: 380, height: 640))
        defer { window.close() }
        await pumpTestWindow(window)

        let scroll = try #require(findAppKitView(WorkspaceFileTreeScrollView.self, in: window.contentView))
        let outline = try #require(findAppKitView(WorkspaceFileOutlineView.self, in: window.contentView))
        let coordinator = try #require(outline.delegate as? WorkspaceFileTreeView.Coordinator)

        #expect(scroll.automaticallyAdjustsContentInsets)
        #expect(outline.rowHeight == ChromeMetrics.sidebarRowHeight)
        #expect(outline.rowHeight == 30)

        // Skipped noise entries (.git, .DS_Store, target, .build) must not appear at root.
        let rootNames = coordinator.roots.map(\.entry.name)
        #expect(rootNames == ["docs", "src"])
        #expect(!rootNames.contains(".git"))
        #expect(!rootNames.contains(".DS_Store"))
        #expect(!rootNames.contains("target"))
        #expect(!rootNames.contains(".build"))

        // Lazy expansion of multi-level directories + symlink cycle blocking.
        let srcNode = try #require(coordinator.roots.first { $0.entry.name == "src" })
        #expect(!srcNode.childrenLoaded)
        outline.expandItem(srcNode)
        await pumpTestWindow(window)
        #expect(srcNode.childrenLoaded)
        #expect(app.inspector.expandedDirectoryPaths.contains(srcNode.entry.url.standardizedFileURL.path))

        let loopNode = try #require(srcNode.children.first { $0.entry.name == "loop-root" })
        #expect(loopNode.isSymlinkCycle)
        #expect(!loopNode.isExpandableDirectory)
        #expect(!coordinator.outlineView(outline, isItemExpandable: loopNode))

        let uiNode = try #require(srcNode.children.first { $0.entry.name == "ui" })
        #expect(uiNode.isExpandableDirectory)
        outline.expandItem(uiNode)
        await pumpTestWindow(window)

        let themeNode = try #require(uiNode.children.first { $0.entry.name == "Theme.swift" })
        let themeRow = outline.row(forItem: themeNode)
        #expect(themeRow >= 0)

        // Single-pass native NSMenu on a file row with SF Symbols, 2 separators, and all 5 actions.
        let fileMenu = try #require(coordinator.contextMenu(forRow: themeRow, in: outline))
        let separators = fileMenu.items.filter(\.isSeparatorItem)
        let actionItems = fileMenu.items.filter { !$0.isSeparatorItem }
        #expect(separators.count == 2)
        #expect(actionItems.count == 5)
        for item in actionItems {
            #expect(item.image != nil)
        }

        // Trigger Insert Path into Composer (verify exact parity with ComposerPasteboard.filePaths).
        let uniquePB = NSPasteboard.withUniqueName()
        defer { uniquePB.releaseGlobally() }
        uniquePB.writeObjects([spacedFile as NSURL])
        #expect(
            FileInspectorStore.formatPathForComposer(spacedFile.path)
                == ComposerPasteboard.filePaths(uniquePB)
        )
        let insertItem = try #require(actionItems.first { $0.identifier?.rawValue == "tree-menu-insert-path" })
        _ = insertItem.target?.perform(insertItem.action, with: insertItem)
        #expect(app.activeSession?.composerText == FileInspectorStore.formatPathForComposer(themeNode.entry.url.path))

        // Trigger Copy Relative Path and verify system pasteboard.
        let copyItem = try #require(actionItems.first { $0.identifier?.rawValue == "tree-menu-copy-relative-path" })
        _ = copyItem.target?.perform(copyItem.action, with: copyItem)
        #expect(NSPasteboard.general.string(forType: .string) == "src/ui/Theme.swift")

        // Trigger Open Externally (launches temp editor script with file path).
        let externalItem = try #require(actionItems.first { $0.identifier?.rawValue == "tree-menu-open-external" })
        _ = externalItem.target?.perform(externalItem.action, with: externalItem)
        try await waitUntilCondition(timeout: .seconds(3)) {
            FileManager.default.fileExists(atPath: editorLog.path)
        }
        let openedPath = try String(contentsOf: editorLog, encoding: .utf8)
        #expect(URL(fileURLWithPath: openedPath).resolvingSymlinksInPath() == swiftFile.resolvingSymlinksInPath())

        // Trigger Reveal in Finder handler.
        let revealItem = try #require(actionItems.first { $0.identifier?.rawValue == "tree-menu-reveal-in-finder" })
        _ = revealItem.target?.perform(revealItem.action, with: revealItem)
        #expect(revealedURLs.map { $0.resolvingSymlinksInPath().path } == [swiftFile.resolvingSymlinksInPath().path])

        // Single-pass NSMenu on a folder toggles expansion cleanly.
        let srcRow = outline.row(forItem: srcNode)
        let folderMenu = try #require(coordinator.contextMenu(forRow: srcRow, in: outline))
        let toggleFolderItem = try #require(folderMenu.items.first { $0.identifier?.rawValue == "tree-menu-toggle-folder" })
        #expect(toggleFolderItem.title == L10n.string("inspector.menu.collapse_folder"))
        _ = toggleFolderItem.target?.perform(toggleFolderItem.action, with: toggleFolderItem)
        await pumpTestWindow(window)
        #expect(!outline.isItemExpanded(srcNode))

        // Re-expand, switch workspace, and verify expanded state resets for the new workspace.
        outline.expandItem(srcNode)
        await pumpTestWindow(window)
        #expect(!app.inspector.expandedDirectoryPaths.isEmpty)
        app.inspector.browseWorkspace(path: wsB.path, displayName: "ws-beta", switchToFiles: true)
        await pumpTestWindow(window)
        #expect(app.inspector.expandedDirectoryPaths.isEmpty)
        #expect(coordinator.roots.map(\.entry.name) == ["pkg"])

        // Switch back to ws-alpha, open source mode, dirty the file, and verify duplicate
        // inspector-dirty-indicator is gone while the sub-bar Save button remains present and enabled.
        app.inspector.browseWorkspace(path: wsA.path, displayName: "ws-alpha", switchToFiles: false)
        await app.inspector.openFile(at: swiftFile, line: 1, preferredMode: .source)
        app.inspector.draftText = "struct Theme { let updated = true }\n"
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        #expect(app.inspector.isDirty)
        #expect(app.inspector.canSave)
        let ids = collectAccessibilityIdentifiers(in: window.contentView)
        #expect(!ids.contains("inspector-dirty-indicator"))
        #expect(ids.contains("inspector-source-editor"))

        let rightPaneSourceURL = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appending(path: "Sources/AnulusUI/RightPaneView.swift")
        let rightPaneSource = try String(contentsOf: rightPaneSourceURL, encoding: .utf8)
        #expect(!rightPaneSource.contains("inspector-dirty-indicator"))
        #expect(rightPaneSource.contains("inspector-save-button"))

        await app.inspector.saveCurrentDocument()
        #expect(!app.inspector.isDirty)
        #expect(try String(contentsOf: swiftFile, encoding: .utf8) == "struct Theme { let updated = true }\n")
    }

    @Test("A3: Narrow 960pt composer control guard and locked/live permission menu protections")
    func a3NarrowComposerGuardAndLockedPermissionProtection() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let narrowMetrics = ComposerControlLayout.resolve(availableWidth: 360)
        #expect(narrowMetrics.compactPermissionButton)
        #expect(narrowMetrics.maxModelButtonWidth >= 120 && narrowMetrics.maxModelButtonWidth <= 320)

        let wideMetrics = ComposerControlLayout.resolve(availableWidth: 640)
        #expect(!wideMetrics.compactPermissionButton)
        #expect(wideMetrics.maxModelButtonWidth == 320)

        // Mount full shell at 960x620 with both sidebars open and a long model name.
        let suite = "anulus.narrow-composer.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
            userDefaults: defaults
        )
        defer { app.shutdown() }
        app.isLoading = false
        app.leftSidebarVisible = true
        app.rightInspectorVisible = true
        let controls = SessionControlsInfo(
            models: [
                ModelOptionInfo(
                    id: "claude-sonnet-4-5-extended",
                    name: "Claude Sonnet 4.5 Extended",
                    description: nil,
                    thoughtLevels: [],
                    defaultThoughtLevelId: nil
                ),
            ],
            thoughtLevels: [
                ThoughtLevelOptionInfo(id: "high", name: "High", description: nil),
            ],
            currentModelId: "claude-sonnet-4-5-extended",
            currentThoughtLevelId: "high",
            modelConfigId: "model",
            thoughtLevelConfigId: "thought_level"
        )
        var sessionOverview = makeSession(
            id: "s-narrow", role: .l2Interactive, workspace: "ws-narrow", state: .ready
        )
        sessionOverview.protocol.controls = controls
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "ws-narrow", path: "/tmp", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessionOverview],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        app.applyOverview(overview)

        let controller = mountMainWindowController(store: app, size: NSSize(width: 960, height: 620))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)
        let split = controller.splitController
        let centerView = split.centerHostingController.view
        let effectiveCenterW = centerView.frame.width - centerView.safeAreaInsets.left - centerView.safeAreaInsets.right
        #expect(effectiveCenterW >= ChromeMetrics.centerMinWidth - 2)
        let resolvedForCenter = ComposerControlLayout.resolve(availableWidth: effectiveCenterW - 52)
        #expect(resolvedForCenter.compactPermissionButton)
        #expect(resolvedForCenter.maxModelButtonWidth < effectiveCenterW)

        // Locked permission mode (e.g., VERIFY read-only) rejects switches.
        var lockedOverview = makeSession(id: "s-locked", role: .verify, workspace: "ws-narrow", state: .ready)
        lockedOverview.protocol.permissionLocked = true
        lockedOverview.protocol.permissionMode = .interactive
        let lockedSession = SessionStore(overview: lockedOverview, host: nil)
        lockedSession.selectPermissionMode(.autoApprove)
        #expect(lockedSession.permissionMode == .interactive)

        // Non-live-switchable auto-approve session refuses switching back to interactive.
        var oneWayOverview = makeSession(id: "s-oneway", role: .l3, workspace: "ws-narrow", state: .ready)
        oneWayOverview.protocol.permissionMode = .autoApprove
        oneWayOverview.protocol.canSwitchPermissionLive = false
        let oneWaySession = SessionStore(overview: oneWayOverview, host: nil)
        oneWaySession.selectPermissionMode(.interactive)
        #expect(oneWaySession.permissionMode == .autoApprove)
    }

    @Test("Composer model pill hugs short labels and caps long labels without squeezing trailing controls")
    func composerModelPillHugAndCapLayout() async throws {
        let shortName = "Gemini Neon"
        let thoughtName = "Extra"
        let longName = "Claude Sonnet 4.5 Extended Enterprise Preview With Deep Reasoning Mode"

        let wideShort = try await measureComposerPill(
            modelName: shortName,
            thoughtName: thoughtName,
            size: NSSize(width: 720, height: 600)
        )
        #expect(wideShort.cap == 320)
        #expect(wideShort.pill.width > 60 && wideShort.pill.width < 200)
        #expect(wideShort.pill.width < wideShort.cap)

        let wideLong = try await measureComposerPill(
            modelName: longName,
            thoughtName: thoughtName,
            size: NSSize(width: 720, height: 600)
        )
        #expect(wideLong.cap == 320)
        #expect(wideLong.pill.width <= wideLong.cap + 0.5)
        #expect(wideLong.pill.width > wideShort.pill.width + 100)
        #expect(wideLong.permission.width == wideShort.permission.width)
        #expect(wideLong.send.width == wideShort.send.width)
        #expect(wideLong.permission.minX >= wideLong.pill.maxX + 10)
        #expect(wideLong.send.minX >= wideLong.permission.maxX)
        #expect(wideLong.permission.width > 20)
        #expect(wideLong.send.width >= 24)

        let narrowShort = try await measureComposerPill(
            modelName: shortName,
            thoughtName: thoughtName,
            size: NSSize(width: 440, height: 600)
        )
        let narrowLong = try await measureComposerPill(
            modelName: longName,
            thoughtName: thoughtName,
            size: NSSize(width: 440, height: 600)
        )
        #expect(narrowShort.cap < 320)
        #expect(narrowLong.cap == narrowShort.cap)
        #expect(narrowShort.pill.width > 60 && narrowShort.pill.width < 200)
        #expect(narrowLong.pill.width <= narrowLong.cap + 0.5)
        #expect(narrowLong.pill.width > narrowShort.pill.width + 100)
        #expect(narrowLong.permission.width == narrowShort.permission.width)
        #expect(narrowLong.send.width == narrowShort.send.width)
        #expect(narrowLong.permission.minX >= narrowLong.pill.maxX + 10)
        #expect(narrowLong.send.minX >= narrowLong.permission.maxX)
    }

    private struct ComposerPillFrames {
        let cap: CGFloat
        let pill: NSRect
        let permission: NSRect
        let send: NSRect
    }

    @MainActor
    private func measureComposerPill(
        modelName: String,
        thoughtName: String,
        size: NSSize
    ) async throws -> ComposerPillFrames {
        TestWindowSupport.ensureBackgroundHost()
        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        defer { app.shutdown() }
        app.isLoading = false

        let controls = SessionControlsInfo(
            models: [
                ModelOptionInfo(
                    id: "model-pill",
                    name: modelName,
                    description: nil,
                    thoughtLevels: [],
                    defaultThoughtLevelId: nil
                ),
            ],
            thoughtLevels: [
                ThoughtLevelOptionInfo(id: "extra", name: thoughtName, description: nil),
            ],
            currentModelId: "model-pill",
            currentThoughtLevelId: "extra",
            modelConfigId: "model",
            thoughtLevelConfigId: "thought_level"
        )
        var sessionOverview = makeSession(
            id: "s-pill", role: .l2Interactive, workspace: "ws-pill", state: .ready
        )
        sessionOverview.protocol.controls = controls
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "ws-pill", path: "/tmp", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessionOverview],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        app.applyOverview(overview)
        app.selectSession("s-pill")

        let window = mountTestWindow(CenterPaneView(store: app), size: size)
        defer { window.close() }
        for _ in 0..<4 {
            await pumpTestWindow(window)
        }

        // SwiftUI hosts the model pill as a key-view proxy whose frame is the rendered pill bounds.
        let root = try #require(window.contentView)
        let pillView = try #require(findViewByClassName(containing: "KeyViewProxy", in: root))
        let pill = pillView.convert(pillView.bounds, to: root)
        #expect(abs(pill.height - 24) <= 0.5)
        let permissionView = try #require(findViewByClassName(containing: "AppKitPopUpAdaptor", in: root))
        let permission = permissionView.convert(permissionView.bounds, to: root)
        let focusRings = collectAppKitViews(NSView.self, in: root) {
            NSStringFromClass(type(of: $0)).contains("FocusRingView")
        }
        let sendView = try #require(
            focusRings.max { $0.convert($0.bounds, to: root).maxX < $1.convert($1.bounds, to: root).maxX }
        )
        let send = sendView.convert(sendView.bounds, to: root)
        let rowWidth = min(size.width - 52, ChromeMetrics.chatColumnMaxWidth)
        let cap = ComposerControlLayout.resolve(availableWidth: rowWidth).maxModelButtonWidth
        return ComposerPillFrames(cap: cap, pill: pill, permission: permission, send: send)
    }

    @Test("Sidebar attention state and window subtitle surface awaiting user input")
    func sidebarUserInputAttentionAndWindowSubtitle() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let inputSession = makeSession(
            id: "s-user-input",
            role: .l2Interactive,
            workspace: "app",
            state: .awaitingApproval,
            pendingApprovals: [],
            waitingReply: false
        )
        #expect(SidebarProjection.visualState(for: inputSession) == .attention(reason: .userInput))
        #expect(SidebarProjection.visualState(for: inputSession).localizedLabel == L10n.string("status.user_input"))

        // Pending approvals take precedence over userInput.
        let approvalSession = makeSession(
            id: "s-approval",
            role: .l2Interactive,
            workspace: "app",
            state: .awaitingApproval,
            pendingApprovals: [42],
            waitingReply: false
        )
        #expect(SidebarProjection.visualState(for: approvalSession) == .attention(reason: .approval))

        // Waiting reply takes precedence over userInput when no approvals are pending.
        let replySession = makeSession(
            id: "s-reply",
            role: .l2Interactive,
            workspace: "app",
            state: .awaitingApproval,
            pendingApprovals: [],
            waitingReply: true
        )
        #expect(SidebarProjection.visualState(for: replySession) == .attention(reason: .waitingReply))

        let app = AppStore()
        var overview = AppStore.emptyOverview
        overview.workspaces = [WorkspaceOverviewInfo(id: "app", path: "/tmp/app", role: .l2Interactive, parent: nil)]
        overview.sessions = [inputSession]
        app.applyOverview(overview)

        let controller = mountMainWindowController(store: app)
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        #expect(window.subtitle == L10n.string("status.user_input"))
    }

    @Test("Normal exit focus falls back to parent, then same workspace, then empty state without cross-workspace jump")
    func normalExitThreeTierFocusFallback() async throws {
        let wsA = WorkspaceOverviewInfo(id: "ws-a", path: "/tmp/a", role: .l2Interactive, parent: nil)
        let wsACode = WorkspaceOverviewInfo(id: "ws-a/code", path: "/tmp/a-code", role: .l3, parent: "ws-a")
        let wsB = WorkspaceOverviewInfo(id: "ws-b", path: "/tmp/b", role: .l2Interactive, parent: nil)

        let parent = makeSession(id: "s-parent", role: .l2Interactive, workspace: "ws-a", state: .ready)
        let child = makeSession(id: "s-child", role: .l3, workspace: "ws-a/code", parentId: "s-parent", taskId: "T-1", state: .running)
        let peerExited = makeSession(
            id: "s-peer-exit",
            role: .l3,
            workspace: "ws-a/code",
            state: .exited,
            exit: SessionExitInfo(exitCode: 1, signal: nil)
        )
        let peerActive = makeSession(id: "s-peer-live", role: .l3, workspace: "ws-a/code", state: .ready)
        let otherWs = makeSession(id: "s-other-ws", role: .l2Interactive, workspace: "ws-b", state: .ready)

        func makeOverview(_ sessions: [SessionOverviewInfo]) -> HostOverviewInfo {
            HostOverviewInfo(
                workspaces: [wsA, wsACode, wsB],
                tasks: [],
                sessions: sessions,
                pendingDispatches: [],
                batches: [],
                locks: [],
                undeliveredReceipts: [],
                diagnostics: [:]
            )
        }

        let app = AppStore()
        defer { app.shutdown() }
        app.applyOverview(makeOverview([parent, child, peerExited, peerActive, otherWs]))
        #expect(app.activeSessionId == "s-parent")

        // 1. Child with surviving parent -> jumps back to parent and tears down child store.
        app.selectSession("s-child")
        let childStore = try #require(app.sessionStores["s-child"])
        app.applyOverview(makeOverview([parent, peerExited, peerActive, otherWs]))
        #expect(app.activeSessionId == "s-parent")
        #expect(app.sessionStores["s-child"] == nil)
        #expect(childStore.exited)

        // 2. Peer with no surviving parent -> prefers non-exited session in same workspace.
        let orphan = makeSession(id: "s-orphan", role: .l3, workspace: "ws-a/code", parentId: "missing-parent", state: .running)
        app.applyOverview(makeOverview([parent, orphan, peerExited, peerActive, otherWs]))
        app.selectSession("s-orphan")
        app.applyOverview(makeOverview([parent, peerExited, peerActive, otherWs]))
        #expect(app.activeSessionId == "s-peer-live")
        #expect(app.sessionStores["s-orphan"] == nil)

        // 3. Active peer removed -> falls back to remaining exited session in same workspace.
        app.applyOverview(makeOverview([parent, peerExited, otherWs]))
        #expect(app.activeSessionId == "s-peer-exit")

        // 4. Last session in workspace removed -> empty state (nil), never jumps to ws-b.
        app.applyOverview(makeOverview([parent, otherWs]))
        #expect(app.activeSessionId == nil)
        #expect(app.sessionStores["s-peer-exit"] == nil)

        // Subsequent poll while activeSessionId is already nil stays nil.
        app.applyOverview(makeOverview([otherWs]))
        #expect(app.activeSessionId == nil)
    }

    @Test("Abnormal exited session supports Remove from List and triggers focus fallback")
    func abnormalExitDismissFromList() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let ws = WorkspaceOverviewInfo(id: "ws-main", path: "/tmp/m", role: .l2Interactive, parent: nil)
        let running = makeSession(id: "s-run", role: .l2Interactive, workspace: "ws-main", state: .ready)
        let abnormal = makeSession(
            id: "s-abnormal",
            role: .l2Interactive,
            workspace: "ws-main",
            state: .exited,
            exit: SessionExitInfo(exitCode: 1, signal: nil)
        )
        let overviewWithBoth = HostOverviewInfo(
            workspaces: [ws],
            tasks: [],
            sessions: [running, abnormal],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let nodes = SidebarProjection.buildSections(from: overviewWithBoth).flatMap(\.workspaces).flatMap(\.sessions)
        let runNode = try #require(nodes.first { $0.id == "s-run" })
        let abnormalNode = try #require(nodes.first { $0.id == "s-abnormal" })
        #expect(runNode.canTerminate && !runNode.canDismissFromList)
        #expect(!abnormalNode.canTerminate && abnormalNode.canDismissFromList)

        let host = LifecycleAndPreviewStubHost(overview: overviewWithBoth)
        let app = AppStore()
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: overviewWithBoth)
        app.selectSession("s-abnormal")
        let abnormalStore = try #require(app.sessionStores["s-abnormal"])

        app.dismissExitedSession("s-abnormal")
        try await waitUntilCondition(timeout: .seconds(5)) {
            host.dismissedSessionIds == ["s-abnormal"] && app.sessionStores["s-abnormal"] == nil
        }
        #expect(abnormalStore.exited)
        #expect(app.activeSessionId == "s-run")
        #expect(!app.overview.sessions.contains { $0.sessionId == "s-abnormal" })
    }

    @Test("History dispatched job opens read-only transient preview with zero process launch and releases on switch")
    func historyDispatchedJobOpensReadOnlyTransientPreview() async throws {
        let ws = WorkspaceOverviewInfo(id: "ws-l2", path: "/tmp/l2", role: .l2Interactive, parent: nil)
        let wsCode = WorkspaceOverviewInfo(id: "ws-l3", path: "/tmp/l3", role: .l3, parent: "ws-l2")
        let liveL2 = makeSession(id: "s-live-l2", role: .l2Interactive, workspace: "ws-l2", state: .ready)
        let initial = HostOverviewInfo(
            workspaces: [ws, wsCode],
            tasks: [],
            sessions: [liveL2],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let previewTranscript = TranscriptBlockMetadata.encode([
            TranscriptSegment(entry: .user(text: "Run check")),
            TranscriptSegment(
                entry: .assistant(item: .init(
                    text: "Saved readonly result",
                    thoughts: [],
                    tools: [],
                    approvals: [],
                    status: .completed,
                    model: "sample-v2",
                    usage: nil
                ))
            ),
        ])

        let host = LifecycleAndPreviewStubHost(overview: initial)
        host.setTranscript(previewTranscript, for: "hist-l3-job")
        host.setTranscript(previewTranscript, for: "hist-verify-job")
        host.setTranscript(previewTranscript, for: "hist-handoff-job")
        host.setTranscript(previewTranscript, for: "hist-l2-job")

        let app = AppStore()
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: initial)

        let dispatchedEntries: [SessionHistoryEntryInfo] = [
            SessionHistoryEntryInfo(
                format: 1, sessionId: "hist-l3-job", workspace: "ws-l3", role: .l3,
                engine: "sample", adapter: .acp, externalSessionId: "ext-l3", label: nil,
                title: "L3 Job", model: "sample-v2", jobId: "job-l3", taskId: "TASK-1", briefVersion: "v1",
                createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
            ),
            SessionHistoryEntryInfo(
                format: 1, sessionId: "hist-verify-job", workspace: "ws-l3", role: .verify,
                engine: "sample", adapter: .acp, externalSessionId: "ext-v", label: nil,
                title: "Verify Job", model: "sample-v2", jobId: "job-v", taskId: "TASK-1", briefVersion: "v1",
                createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
            ),
            SessionHistoryEntryInfo(
                format: 1, sessionId: "hist-handoff-job", workspace: "ws-l2", role: .l2Handoff,
                engine: "sample", adapter: .acp, externalSessionId: "ext-h", label: nil,
                title: "Handoff Job", model: "sample-v2", jobId: "job-h", taskId: "TASK-2", briefVersion: "v2",
                createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
            ),
            SessionHistoryEntryInfo(
                format: 1, sessionId: "hist-l2-job", workspace: "ws-l2", role: .l2Interactive,
                engine: "sample", adapter: .acp, externalSessionId: "ext-l2j", label: nil,
                title: "Tagged Job", model: "sample-v2", jobId: "job-l2j", taskId: "TASK-3", briefVersion: nil,
                createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
            ),
        ]

        var previousPreview: SessionStore?
        for entry in dispatchedEntries {
            app.resumeHistoryEntry(entry)
            let preview = try #require(app.transientPreviewStore)
            if let previousPreview {
                #expect(previousPreview !== preview)
            }
            previousPreview = preview
            #expect(app.activeSession === preview)
            #expect(app.activeSessionId == entry.sessionId)
            #expect(app.activeSessionOverview?.jobId == entry.jobId)
            #expect(app.activeSessionOverview?.taskId == entry.taskId)
            #expect(app.activeSessionOverview?.briefVersion == entry.briefVersion)
            #expect(preview.isHistoryPreview)
            #expect(preview.exited)
            #expect(preview.sessionState == .exited)
            #expect(preview.isReadOnly)
            #expect(preview.permissionLocked)
            #expect(!preview.showsRetryOnExit)
            #expect(!preview.showsResumeOnExit)
            #expect(!preview.canSubmitPrompt)
            try await waitUntilCondition(timeout: .seconds(5)) {
                preview.timeline.contains { item in
                    if case let .assistant(turn) = item { return turn.text.contains("Saved readonly result") }
                    return false
                }
            }
        }

        // Background overview refreshes do not clobber the transient preview focus.
        let unrelated = makeSession(id: "s-unrelated", role: .l2Interactive, workspace: "ws-l2", state: .ready)
        app.applyOverview(HostOverviewInfo(
            workspaces: [ws, wsCode],
            tasks: [],
            sessions: [liveL2, unrelated],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        ))
        #expect(app.activeSessionId == "hist-l2-job")
        #expect(app.activeSession === previousPreview)

        // Zero process launches, zero event stream subscriptions for preview entries, zero transcript writes.
        let dispatchedIds = Set(dispatchedEntries.map(\.sessionId))
        #expect(host.openSessionCount == 0)
        #expect(host.resumeHistoryCount == 0)
        #expect(host.subscribedSessionIds.allSatisfy { !dispatchedIds.contains($0) })
        #expect(host.saveTranscriptCount == 0)

        // Switching to a sidebar session immediately releases the transient preview.
        app.selectSession("s-live-l2")
        #expect(app.transientPreviewStore == nil)
        #expect(app.activeSessionId == "s-live-l2")

        // Browsing a workspace while previewing also releases the transient preview.
        app.resumeHistoryEntry(dispatchedEntries[0])
        #expect(app.transientPreviewStore != nil)
        app.browseWorkspace(ws)
        #expect(app.transientPreviewStore == nil)
        #expect(app.activeSessionId == nil)

        // Interactive L1 / L2_INTERACTIVE history entry with jobId == nil still resumes CLI process.
        let interactiveEntry = SessionHistoryEntryInfo(
            format: 1, sessionId: "hist-interactive", workspace: "ws-l2", role: .l2Interactive,
            engine: "sample", adapter: .acp, externalSessionId: "ext-int", label: nil,
            title: "Interactive Chat", model: "sample-v2", jobId: nil, taskId: nil, briefVersion: nil,
            createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
        )
        host.setHistoryEntries([interactiveEntry], for: "ws-l2")
        app.resumeHistoryEntry(interactiveEntry)
        try await waitUntilCondition(timeout: .seconds(5)) { host.resumeHistoryCount == 1 }
        #expect(app.transientPreviewStore == nil)
    }

    @Test("Abnormal exited retained session keeps history preview across overview refresh and switches only when online")
    func abnormalExitedRetainedSessionHistoryPreviewSurvivesOverviewRefresh() async throws {
        let ws = WorkspaceOverviewInfo(id: "ws-l2", path: "/tmp/l2", role: .l2Interactive, parent: nil)
        let wsCode = WorkspaceOverviewInfo(id: "ws-l3", path: "/tmp/l3", role: .l3, parent: "ws-l2")
        let liveL2 = makeSession(id: "s-live-l2", role: .l2Interactive, workspace: "ws-l2", state: .ready)
        let abnormal = makeSession(
            id: "s-abn",
            role: .l3,
            workspace: "ws-l3",
            state: .exited,
            exit: SessionExitInfo(exitCode: 1, signal: nil)
        )
        func makeOverview(_ sessions: [SessionOverviewInfo]) -> HostOverviewInfo {
            HostOverviewInfo(
                workspaces: [ws, wsCode],
                tasks: [],
                sessions: sessions,
                pendingDispatches: [],
                batches: [],
                locks: [],
                undeliveredReceipts: [],
                diagnostics: [:]
            )
        }
        let initial = makeOverview([liveL2, abnormal])
        let previewTranscript = TranscriptBlockMetadata.encode([
            TranscriptSegment(entry: .user(text: "Run check")),
            TranscriptSegment(
                entry: .assistant(item: .init(
                    text: "Saved readonly result",
                    thoughts: [],
                    tools: [],
                    approvals: [],
                    status: .completed,
                    model: "sample-v2",
                    usage: nil
                ))
            ),
        ])
        let host = LifecycleAndPreviewStubHost(overview: initial)
        host.setTranscript(previewTranscript, for: "s-abn")
        host.setTranscript(previewTranscript, for: "s-history-only")
        let app = AppStore()
        defer { app.shutdown() }
        app.attachOpenedHost(
            host,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: initial
        )

        func entry(sessionId: String, jobId: String, taskId: String) -> SessionHistoryEntryInfo {
            SessionHistoryEntryInfo(
                format: 1, sessionId: sessionId, workspace: "ws-l3", role: .l3,
                engine: "sample", adapter: .acp, externalSessionId: "ext-\(sessionId)", label: nil,
                title: "Dispatched Job", model: "sample-v2", jobId: jobId, taskId: taskId, briefVersion: "v1",
                createdAtMs: 1, updatedAtMs: 2, status: .exited, hasTranscript: true
            )
        }
        func timelineIntact(_ preview: SessionStore) -> Bool {
            let hasUser = preview.timeline.contains { item in
                if case let .user(_, text) = item { return text.contains("Run check") }
                return false
            }
            let hasAssistant = preview.timeline.contains { item in
                if case let .assistant(turn) = item { return turn.text.contains("Saved readonly result") }
                return false
            }
            return hasUser && hasAssistant
        }

        // Historical dispatched child that is also retained in overview as abnormal-exited.
        app.resumeHistoryEntry(entry(sessionId: "s-abn", jobId: "job-abn", taskId: "TASK-ABN"))
        let preview = try #require(app.transientPreviewStore)
        #expect(app.activeSession === preview)
        #expect(app.activeSessionId == "s-abn")
        #expect(app.activeSessionOverview?.jobId == "job-abn")
        #expect(preview.isHistoryPreview)
        #expect(preview.isReadOnly)
        try await waitUntilCondition(timeout: .seconds(5)) { timelineIntact(preview) }

        // Overview refresh that changes another session and keeps s-abn exited must preserve the preview.
        let runningL2 = makeSession(id: "s-live-l2", role: .l2Interactive, workspace: "ws-l2", state: .running)
        app.applyOverview(makeOverview([runningL2, abnormal]))
        #expect(app.transientPreviewStore === preview)
        #expect(app.activeSession === preview)
        #expect(app.activeSessionId == "s-abn")
        #expect(app.activeSessionOverview?.jobId == "job-abn")
        #expect(app.activeSessionOverview?.protocol.accessMode == .readOnly)
        #expect(timelineIntact(preview))
        #expect(!host.subscribedSessionIds.contains("s-abn"))

        // Same id becoming online releases the preview and switches to the live store.
        preview.modelPopoverPresented = true
        let onlineAbn = makeSession(id: "s-abn", role: .l3, workspace: "ws-l3", state: .ready)
        app.applyOverview(makeOverview([runningL2, onlineAbn]))
        #expect(app.transientPreviewStore == nil)
        #expect(!preview.modelPopoverPresented)
        #expect(app.activeSessionId == "s-abn")
        #expect(app.activeSession !== preview)
        let onlineStore = try #require(app.sessionStores["s-abn"])
        #expect(app.activeSession === onlineStore)
        #expect(app.activeSessionOverview?.protocol.state == .ready)
        #expect(onlineStore.isReady)
        try await waitUntilCondition(timeout: .seconds(5)) { host.subscribedSessionIds.contains("s-abn") }

        // History-only id newly inserted as exited creates a store without attaching it behind the preview.
        app.resumeHistoryEntry(entry(sessionId: "s-history-only", jobId: "job-hist-only", taskId: "TASK-HIST"))
        let secondPreview = try #require(app.transientPreviewStore)
        #expect(secondPreview !== preview)
        #expect(app.activeSession === secondPreview)
        #expect(app.activeSessionOverview?.jobId == "job-hist-only")
        try await waitUntilCondition(timeout: .seconds(5)) { timelineIntact(secondPreview) }
        let exitedHistoryOnly = makeSession(
            id: "s-history-only",
            role: .l3,
            workspace: "ws-l3",
            state: .exited,
            exit: SessionExitInfo(exitCode: 2, signal: nil)
        )
        app.applyOverview(makeOverview([runningL2, onlineAbn, exitedHistoryOnly]))
        #expect(app.transientPreviewStore === secondPreview)
        #expect(app.activeSession === secondPreview)
        #expect(app.activeSessionId == "s-history-only")
        #expect(timelineIntact(secondPreview))
        #expect(!host.subscribedSessionIds.contains("s-history-only"))

        // Only an online state releases this preview as well.
        let runningHistoryOnly = makeSession(id: "s-history-only", role: .l3, workspace: "ws-l3", state: .running)
        app.applyOverview(makeOverview([runningL2, onlineAbn, runningHistoryOnly]))
        #expect(app.transientPreviewStore == nil)
        #expect(app.activeSessionId == "s-history-only")
        #expect(app.activeSession !== secondPreview)
        let historyOnlyStore = try #require(app.sessionStores["s-history-only"])
        #expect(app.activeSession === historyOnlyStore)
        #expect(app.activeSessionOverview?.protocol.state == .running)
        #expect(historyOnlyStore.isReady)
        try await waitUntilCondition(timeout: .seconds(5)) { host.subscribedSessionIds.contains("s-history-only") }
    }

    @Test("AppStore.refreshOverview uses overviewIfChanged and skips applyOverview when unchanged")
    func refreshOverviewUsesIncrementalRevision() async throws {
        let ws = WorkspaceOverviewInfo(id: "ws-inc", path: "/tmp/i", role: .l2Interactive, parent: nil)
        let session = makeSession(id: "s-inc", role: .l2Interactive, workspace: "ws-inc", state: .ready)
        let v1 = HostOverviewInfo(
            workspaces: [ws],
            tasks: [],
            sessions: [session],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        var sessionV2 = session
        sessionV2.title = "Updated Title"
        let v2 = HostOverviewInfo(
            workspaces: [ws],
            tasks: [],
            sessions: [sessionV2],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let host = LifecycleAndPreviewStubHost(overview: v1)
        host.setIncrementalUpdates([
            HostOverviewUpdateInfo(revision: 5, overview: v1),
            HostOverviewUpdateInfo(revision: 5, overview: nil),
            HostOverviewUpdateInfo(revision: 6, overview: v2),
        ])

        let app = AppStore()
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]), initialOverview: v1)
        let store = try #require(app.sessionStores["s-inc"])

        await app.refreshOverview()
        let syncAfterFirst = store.overviewSyncCount

        await app.refreshOverview()
        #expect(store.overviewSyncCount == syncAfterFirst)

        await app.refreshOverview()
        #expect(store.overviewSyncCount == syncAfterFirst + 1)
        #expect(app.overview.sessions.first?.title == "Updated Title")
        #expect(host.recordedSinceRevisions == [nil, 5, 5])
    }

    @Test("SessionStore coalesces transcript writes while busy and flushes immediately on finish")
    func sessionStoreCoalescesBusyTranscriptWrites() async throws {
        let overview = makeSession(id: "s-coal", role: .l2Interactive, workspace: "ws-c", state: .ready)
        let host = StubTestHostHandle()
        let store = SessionStore(overview: overview, host: host)

        store.applyEvent(.turnSubmitted(turnId: 1, text: "Hello", origin: .user))
        store.applyEvent(.textDelta(turnId: 1, itemId: 1, text: "Draft "))
        store.applyEvent(.textDelta(turnId: 1, itemId: 1, text: "response"))
        #expect(store.isBusy)
        // Not written synchronously while turn is busy.
        #expect(host.saveTranscriptCallCount == 0)

        // Turn finish flushes immediately without waiting for the debounce timer.
        store.applyEvent(.turnFinished(turnId: 1, status: .completed, usage: nil, resolvedModel: nil))
        try await waitUntilCondition(timeout: .seconds(5)) { host.saveTranscriptCallCount == 1 }
        #expect(!store.transcriptDirty)

        // Long busy turn eventually persists once after the short coalesce window.
        host.resetSaveCount()
        store.applyEvent(.turnSubmitted(turnId: 2, text: "Second", origin: .user))
        store.applyEvent(.textDelta(turnId: 2, itemId: 2, text: "Streaming..."))
        try await waitUntilCondition(timeout: .seconds(2)) { host.saveTranscriptCallCount == 1 }
        #expect(store.isBusy)
        await store.teardown()?.value
    }

}

private final class LifecycleAndPreviewStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var currentOverview: HostOverviewInfo
    private var revision: UInt64 = 1
    private var scriptedUpdates: [HostOverviewUpdateInfo] = []
    private var sinceRevisions: [UInt64?] = []
    private var dismissed: [String] = []
    private var transcripts: [String: String] = [:]
    private var historyByWorkspace: [String: [SessionHistoryEntryInfo]] = [:]
    private var openCount = 0
    private var resumeCount = 0
    private var subSessionIds: [String] = []
    private var saveCount = 0

    init(overview: HostOverviewInfo) {
        self.currentOverview = overview
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(overview:...) for LifecycleAndPreviewStubHost")
    }

    var dismissedSessionIds: [String] { lock.withLock { dismissed } }
    var recordedSinceRevisions: [UInt64?] { lock.withLock { sinceRevisions } }
    var openSessionCount: Int { lock.withLock { openCount } }
    var resumeHistoryCount: Int { lock.withLock { resumeCount } }
    var subscribedSessionIds: [String] { lock.withLock { subSessionIds } }
    var saveTranscriptCount: Int { lock.withLock { saveCount } }

    func setIncrementalUpdates(_ updates: [HostOverviewUpdateInfo]) {
        lock.withLock { scriptedUpdates = updates }
    }

    func setTranscript(_ json: String, for sessionId: String) {
        lock.withLock { transcripts[sessionId] = json }
    }

    func setHistoryEntries(_ entries: [SessionHistoryEntryInfo], for workspace: String) {
        lock.withLock { historyByWorkspace[workspace] = entries }
    }

    override func overview() throws -> HostOverviewInfo {
        lock.withLock { currentOverview }
    }

    override func overviewIfChanged(sinceRevision: UInt64?) throws -> HostOverviewUpdateInfo {
        lock.withLock {
            sinceRevisions.append(sinceRevision)
            if !scriptedUpdates.isEmpty {
                let next = scriptedUpdates.removeFirst()
                if let ov = next.overview { currentOverview = ov }
                revision = next.revision
                return next
            }
            return HostOverviewUpdateInfo(revision: revision, overview: currentOverview)
        }
    }

    override func dismissExitedSession(sessionId: String) throws {
        lock.withLock {
            dismissed.append(sessionId)
            currentOverview.sessions.removeAll { $0.sessionId == sessionId }
            revision &+= 1
        }
    }

    override func loadSessionTranscript(sessionId: String) throws -> String? {
        lock.withLock { transcripts[sessionId] }
    }

    override func listSessionHistory(workspace: String?) throws -> [SessionHistoryEntryInfo] {
        lock.withLock {
            if let workspace { return historyByWorkspace[workspace] ?? [] }
            return historyByWorkspace.values.flatMap { $0 }
        }
    }

    override func openSession(request: SessionRequestInput) throws -> String {
        lock.withLock { openCount += 1 }
        throw AnulusFfiError.Operation(message: "stub")
    }

    override func resumeHistorySession(historySessionId: String, request: SessionRequestInput) throws -> String {
        lock.withLock {
            resumeCount += 1
            return historySessionId
        }
    }

    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        lock.withLock { subSessionIds.append(sessionId) }
        throw AnulusFfiError.Operation(message: "stub")
    }

    override func saveSessionTranscriptBounded(sessionId: String, json: String) throws -> Bool {
        lock.withLock { saveCount += 1 }
        return false
    }
}

@MainActor
private func waitUntilCondition(
    timeout: Duration,
    poll: Duration = .milliseconds(15),
    condition: @MainActor () -> Bool
) async throws {
    let deadline = ContinuousClock.now + max(timeout, .seconds(10))
    while ContinuousClock.now < deadline {
        if condition() {
            return
        }
        try await Task.sleep(for: poll)
    }
    if condition() {
        return
    }
    Issue.record("Timed out waiting for async test condition")
    throw CancellationError()
}

private final class StubTestHostHandle: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var submitHandler: (@Sendable (String, String) throws -> Void)?
    private var _saveTranscriptCallCount: Int = 0
    private var _recordedHumanEvents: [String] = []
    private var _dismissedReceiptIds: [String] = []

    override init() {
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        super.init(unsafeFromHandle: handle)
    }

    var saveTranscriptCallCount: Int {
        lock.withLock { _saveTranscriptCallCount }
    }

    var recordedHumanEvents: [String] {
        lock.withLock { _recordedHumanEvents }
    }

    var dismissedReceiptIds: [String] {
        lock.withLock { _dismissedReceiptIds }
    }

    func resetSaveCount() {
        lock.withLock { _saveTranscriptCallCount = 0 }
    }

    func setSubmitHandler(_ handler: @escaping @Sendable (String, String) throws -> Void) {
        lock.withLock { submitHandler = handler }
    }

    private var overviewValue = AppStore.emptyOverview
    private var nextSession: SessionOverviewInfo?
    private var requests: [SessionRequestInput] = []
    private var resumeCalled = false
    private var pendingOverviewGate: DispatchSemaphore?
    private var blocked = false
    private var overviewCalls = 0
    private var subscriptions = 0
    private var operationFailure: String?

    var openRequests: [SessionRequestInput] { lock.withLock { requests } }
    private var thoughtLevels: [String] = []
    var thoughtChanges: [String] { lock.withLock { thoughtLevels } }

    override func setSessionThoughtLevel(sessionId: String, levelId: String) throws {
        lock.withLock { thoughtLevels.append(levelId) }
    }

    override func dismissUndeliveredReceipt(receiptId: String) throws {
        lock.withLock { _dismissedReceiptIds.append(receiptId) }
    }

    private var proxyEnvironment: [String: String] = [:]
    private var launchProxies: [[String: String]] = []
    var proxyAtLaunch: [[String: String]] { lock.withLock { launchProxies } }

    override func setInheritedProxyEnv(env: [String: String]) throws {
        lock.withLock { proxyEnvironment = env }
    }
    var historyResumed: Bool { lock.withLock { resumeCalled } }
    var overviewBlocked: Bool { lock.withLock { blocked } }
    var overviewCallCount: Int { lock.withLock { overviewCalls } }
    var subscriptionCount: Int { lock.withLock { subscriptions } }

    func setOverview(_ overview: HostOverviewInfo) {
        lock.withLock { overviewValue = overview }
    }

    func setOpenResult(_ session: SessionOverviewInfo) {
        lock.withLock { nextSession = session }
    }

    func blockNextOverview(on gate: DispatchSemaphore) {
        lock.withLock { pendingOverviewGate = gate }
    }

    func setOperationFailure(_ message: String?) {
        lock.withLock { operationFailure = message }
    }

    override func overview() throws -> HostOverviewInfo {
        let (snapshot, gate) = lock.withLock {
            overviewCalls += 1
            let gate = pendingOverviewGate
            pendingOverviewGate = nil
            if gate != nil { blocked = true }
            return (overviewValue, gate)
        }
        _ = gate?.wait(timeout: .now() + 3)
        return snapshot
    }

    override func openSession(request: SessionRequestInput) throws -> String {
        try lock.withLock {
            requests.append(request)
            launchProxies.append(proxyEnvironment)
            guard let nextSession else { throw AnulusFfiError.Closed }
            overviewValue.sessions = [nextSession]
            return nextSession.sessionId
        }
    }

    override func resumeHistorySession(historySessionId: String, request: SessionRequestInput) throws -> String {
        try lock.withLock {
            resumeCalled = true
            launchProxies.append(proxyEnvironment)
            guard let nextSession, nextSession.sessionId == historySessionId else { throw AnulusFfiError.Closed }
            overviewValue.sessions = [nextSession]
            return nextSession.sessionId
        }
    }

    override func cancelTurn(sessionId: String) throws {
        try checkOperation()
    }

    override func decideApproval(sessionId: String, approvalId: UInt64, decision: ApprovalDecisionInput) throws {
        try checkOperation()
    }

    private func checkOperation() throws {
        if let failure = lock.withLock({ operationFailure }) {
            throw AnulusFfiError.Operation(message: failure)
        }
    }

    override func hasRunningWork() -> Bool { false }

    override func closeHost() {}

    override func loadSessionTranscript(sessionId: String) throws -> String? { nil }

    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        lock.withLock { subscriptions += 1 }
        throw AnulusFfiError.Operation(message: "stub")
    }

    override func sessionReplayedEntries(sessionId: String) throws -> [ReplayedEntryInfo] { [] }

    override func submitTurn(sessionId: String, text: String) throws {
        let handler = lock.withLock { submitHandler }
        try handler?(sessionId, text)
    }

    override func saveSessionTranscript(sessionId: String, json: String) throws {
        lock.withLock { _saveTranscriptCallCount += 1 }
        try checkOperation()
    }

    override func saveSessionTranscriptBounded(sessionId: String, json: String) throws -> Bool {
        lock.withLock { _saveTranscriptCallCount += 1 }
        try checkOperation()
        return false
    }

    override func recordHumanEvent(
        workspace: String,
        taskId: String,
        kind: EventKindInfo,
        reportPath: String?,
        artifactVersion: String?,
        summary: String
    ) throws -> String {
        lock.withLock { _recordedHumanEvents.append("\(workspace)::\(taskId)::\(kind)") }
        return "evt-signoff"
    }
}
