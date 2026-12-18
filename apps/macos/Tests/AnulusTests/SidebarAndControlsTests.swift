import AnulusCore
import AppKit
import Foundation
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
        exit: SessionExitInfo? = nil
    ) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: nil,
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
        let v1 = makeSession(id: "s-v1", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-02", state: .awaitingApproval, pendingApprovals: [1], permissionLocked: true, permissionMode: .readOnly)
        let v2 = makeSession(id: "s-v2", role: .verify, workspace: "app/code", parentId: "s-l2", batchId: "b-ver", taskId: "TASK-02", state: .exited, permissionLocked: true, permissionMode: .readOnly, exit: SessionExitInfo(exitCode: 0, signal: nil))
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
                    derived: DerivedTaskStateInfo(status: .needsHuman, awaitingApproval: false, currentBriefVersion: 1, nextBriefVersion: 2, pendingVerifyVersion: nil)
                ),
            ],
            sessions: [l1, l2, directL3, v1, v2, p1, p2, manualL3],
            pendingDispatches: [],
            batches: [
                BatchOverviewInfo(batchId: "b-ver", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-02", completed: 1, total: 2),
                BatchOverviewInfo(batchId: "b-par", parentSessionId: "s-l2", workspace: "app", taskId: "TASK-03", completed: 0, total: 2),
            ],
            locks: [],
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
        // Single child is flattened directly under parent L2.
        #expect(l2Node.directChildren.map(\.id) == ["s-l3-direct"])
        // Two semantic batches: all-VERIFY vs parallel execution.
        #expect(l2Node.batches.count == 2)
        let verifyBatch = try #require(l2Node.batches.first { $0.batchId == "b-ver" })
        #expect(verifyBatch.isAllVerify)
        #expect(verifyBatch.title == "独立验收 · TASK-02")
        #expect(verifyBatch.progressText == "1/2")
        #expect(verifyBatch.children.map(\.visualState) == [.attention(reason: .approval), .exited])
        let allLocked = verifyBatch.children.allSatisfy(\.isReadOnlyLocked)
        #expect(allLocked)

        let parallelBatch = try #require(l2Node.batches.first { $0.batchId == "b-par" })
        #expect(!parallelBatch.isAllVerify)
        #expect(parallelBatch.title == "并行执行 · TASK-03")
        #expect(parallelBatch.children.first?.visualState == .attention(reason: .waitingReply))

        let taskNode = try #require(l2Ws.tasks.first)
        #expect(taskNode.canSignOff)

        // Manual L3 session still appears under L3 workspace without duplicating L2-dispatched children.
        let l3Sessions = sections[2].workspaces.first?.sessions.map(\.id) ?? []
        #expect(l3Sessions == ["s-l3-man"])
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

    @Test("Permission switching respects VERIFY read-only hard lock")
    func permissionHardLockForVerify() {
        let verifySession = makeSession(
            id: "s-ver",
            role: .verify,
            workspace: "app/code",
            permissionLocked: true,
            permissionMode: .readOnly
        )
        let store = SessionStore(overview: verifySession, host: nil)
        #expect(store.effectivePermissionLocked)
        store.selectPermissionMode(.autoApprove)
        #expect(store.permissionMode == .readOnly)
        store.selectPermissionMode(.interactive)
        #expect(store.permissionMode == .readOnly)

        let interactiveSession = makeSession(id: "s-l2", role: .l2Interactive, workspace: "app")
        let interactiveStore = SessionStore(overview: interactiveSession, host: nil)
        #expect(!interactiveStore.effectivePermissionLocked)
        interactiveStore.selectPermissionMode(.autoApprove)
        #expect(interactiveStore.permissionMode == .autoApprove)
        interactiveStore.selectPermissionMode(.readOnly)
        #expect(interactiveStore.permissionMode == .readOnly)
        #expect(interactiveStore.effectivePermissionLocked)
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
    func fileInspectorPathJumpAndLimit() throws {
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

        let jumped = inspector.openLink(destination: "main.rs:4", baseDir: temp.path, homeDir: temp.path)
        #expect(jumped)
        #expect(inspector.mode == .source)
        #expect(inspector.document?.displayName == "main.rs")
        #expect(inspector.document?.highlightedLine == 4)

        inspector.togglePreviewAndSource()
        #expect(inspector.mode == .preview)
        inspector.togglePreviewAndSource()
        #expect(inspector.mode == .source)

        #expect(inspector.openLink(destination: "notes.md", baseDir: temp.path, homeDir: temp.path))
        #expect(inspector.mode == .preview)

        inspector.openFile(at: hugeFile, line: nil, preferredMode: .source)
        #expect(inspector.errorMessage == "仅支持 2 MB 以内的文本文件")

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
}
