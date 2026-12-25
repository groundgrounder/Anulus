import AnulusCore
import Foundation
import Testing
@testable import AnulusUI

@Suite("Offline Protocol Host End-to-End")
@MainActor
struct OfflineProtocolEndToEndTests {
    @Test("Codex streams an interleaved reply and reconnects twice under the same sidebar session")
    func interleavedCodexReconnect() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let fixture = try OfflineHostFixture(protocolKind: "codex")
        let host = try fixture.open()
        defer { host.closeHost() }
        let app = AppStore(launchOptions: LaunchOptions(
            configPath: fixture.config.path, dataDir: fixture.dataDir.path, homeDir: fixture.root.path
        ))
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: try host.choices(), initialOverview: try host.overview())
        let id = try host.openSession(request: fixture.request)
        await app.refreshOverview()
        app.selectSession(id)
        let original = try #require(app.activeSession)
        try await waitUntil(timeout: .seconds(8)) { original.isReady && original.canResumeExternal }
        original.composerText = "DEMO_INTERLEAVED"
        #expect(original.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            if case let .assistant(turn) = original.timeline.last {
                return !turn.isStreaming && turn.text.contains("Final result")
            }
            return false
        }
        try checkInterleavedReply(original)
        await original.persistTranscriptNow()

        original.triggerRetry()
        try await waitUntil(timeout: .seconds(8)) {
            app.activeSession !== original && app.activeSession?.isReady == true
        }
        let retried = try #require(app.activeSession)
        try await waitUntil(timeout: .seconds(8)) { !retried.timeline.isEmpty && retried.canResumeExternal }
        #expect(retried.sessionId == id && app.overview.sessions.map(\.sessionId) == [id])
        try checkInterleavedReply(retried)

        try host.killSession(sessionId: id)
        try await waitUntil(timeout: .seconds(8)) { retried.exited }
        retried.triggerResume()
        try await waitUntil(timeout: .seconds(8)) {
            app.activeSession !== retried && app.activeSession?.isReady == true
        }
        let resumed = try #require(app.activeSession)
        #expect(resumed.sessionId == id && app.overview.sessions.map(\.sessionId) == [id])
        try await waitUntil(timeout: .seconds(8)) { !resumed.timeline.isEmpty }
        resumed.composerText = "DEMO_INTERLEAVED"
        #expect(resumed.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            resumed.timeline.count {
                if case .user(_, "DEMO_INTERLEAVED") = $0 { return true }
                return false
            } == 2
        }
    }

    private func checkInterleavedReply(_ session: SessionStore) throws {
        guard case let .assistant(turn) = try #require(session.timeline.last),
              turn.blocks.count == 5,
              case let .traceGroup(first) = turn.blocks[0],
              case let .text(update) = turn.blocks[1],
              case let .subagent(agent) = turn.blocks[2],
              case let .traceGroup(second) = turn.blocks[3],
              case let .text(conclusion) = turn.blocks[4] else {
            Issue.record("Unexpected interleaved reply")
            return
        }
        #expect(first.steps.map(\.title) == ["Read input"])
        #expect(update.text == "Input loaded.")
        #expect(agent.title.hasPrefix("Subagent spawn") && agent.subagent.prompt == "Check the result")
        #expect(second.steps.map(\.title) == ["Verify output"])
        #expect(conclusion.text == "Final result.")
        if turn.turnId != nil {
            #expect(session.planChecklist?.completedCount == 1)
            #expect(session.planChecklist?.currentStep?.content == "Verify output")
        }
    }

    @Test("Live Codex tool titles and output reach the chat timeline")
    func liveCodexToolTimeline() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let fixture = try OfflineHostFixture(protocolKind: "codex")
        let host = try fixture.open()
        defer { host.closeHost() }
        let app = AppStore(launchOptions: LaunchOptions(
            configPath: fixture.config.path, dataDir: fixture.dataDir.path, homeDir: fixture.root.path
        ))
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: try host.choices(), initialOverview: try host.overview())
        let id = try host.openSession(request: fixture.request)
        await app.refreshOverview()
        app.selectSession(id)
        let session = try #require(app.activeSession)
        try await waitUntil(timeout: .seconds(8)) { session.isReady }
        session.composerText = "DEMO_CODEX_TOOLS"
        #expect(session.submitComposerPrompt())

        var turn: AssistantTurnModel?
        try await waitUntil(timeout: .seconds(8)) {
            turn = session.timeline.compactMap {
                if case let .assistant(model) = $0, !model.isStreaming,
                   model.text.contains("The sample checks are complete.") {
                    return model
                }
                return nil
            }.last
            return turn != nil
        }
        let observed = try #require(turn)
        let tools = observed.steps.compactMap { step -> TraceStepModel.ToolStep? in
            if case let .tool(tool) = step { return tool }
            return nil
        }
        #expect(tools.map(\.title) == ["cargo test", "src/lib.rs", "read_report", "Rust documentation"])
        #expect(tools.map(\.output) == ["3 tests passed", "+ pub mod report;", "Report loaded", ""])

        if let path = ProcessInfo.processInfo.environment["ANULUS_CODEX_TIMELINE_SNAPSHOT"] {
            let window = mountTestWindow(CenterPaneView(store: app))
            defer { window.close() }
            for block in observed.blocks {
                guard case let .traceGroup(group) = block else { continue }
                if !group.expanded { session.toggleTraceGroup(turnItemId: observed.id, groupId: group.id) }
                for step in group.steps {
                    session.toggleTraceStep(turnItemId: observed.id, groupId: group.id, stepId: step.id)
                }
            }
            await pumpTestWindow(window)
            try await ShowcaseTestSupport.captureWindowComposite(window: window, to: path)
        }
    }

    @Test("Full end-to-end session lifecycle: streaming, approvals, queue withdraw, redaction, path jump, close guard, and cross-restart recovery")
    func fullOfflineProtocolLifecycle() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let fixture = try OfflineHostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }

        let choices = try host.choices()
        let initialOverview = try host.overview()
        let appStore = AppStore(
            launchOptions: LaunchOptions(
                configPath: fixture.config.path,
                dataDir: fixture.dataDir.path,
                homeDir: fixture.root.path
            )
        )
        defer { appStore.shutdown() }
        appStore.attachOpenedHost(host, choices: choices, initialOverview: initialOverview)

        // 1. Open interactive L2 session & wait until Ready.
        let sessionId = try host.openSession(request: fixture.request)
        await appStore.refreshOverview()
        appStore.selectSession(sessionId)
        let session = try #require(appStore.activeSession)

        try await waitUntil(timeout: .seconds(8)) {
            session.isReady
        }
        #expect(!(await appStore.hasRunningWork()))
        #expect(!WindowCloseGuard.requiresConfirmation(hasRunningWork: await appStore.hasRunningWork()))

        // 2. Submit DEMO_RICH -> verify thoughts, tools, markdown reply, and trace auto-collapse.
        session.composerText = "DEMO_RICH"
        #expect(session.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            session.timeline.contains { item in
                if case let .assistant(model) = item {
                    return !model.isStreaming
                        && model.text.contains("架构摘要")
                        && model.steps.count >= 3
                        && model.blocks.allSatisfy {
                            if case let .traceGroup(group) = $0 { return !group.expanded }
                            return true
                        }
                }
                return false
            }
        }

        // 3. Submit DEMO_APPROVAL -> verify pending inline approval, running work gate, and resolution collapse.
        session.composerText = "DEMO_APPROVAL"
        #expect(session.submitComposerPrompt())
        var pendingApprovalId: UInt64?
        try await waitUntil(timeout: .seconds(8)) {
            for item in session.timeline {
                if case let .assistant(model) = item,
                   let pending = model.approvals.first(where: { !$0.isResolved }) {
                    pendingApprovalId = pending.approvalId
                    return true
                }
            }
            return false
        }
        let approvalId = try #require(pendingApprovalId)
        #expect(session.sessionState == .awaitingApproval)
        #expect(await appStore.hasRunningWork())

        session.decideApproval(approvalId: approvalId, decision: .allowOnce)
        try await waitUntil(timeout: .seconds(8)) {
            session.sessionState == .ready && session.timeline.contains { item in
                if case let .assistant(model) = item {
                    return model.approvals.contains { $0.approvalId == approvalId && $0.disposition == .allowed }
                }
                return false
            }
        }

        // 4. Submit DEMO_HOLD -> enqueue user turn -> withdraw queued turn back to composer -> cancel active turn.
        session.composerText = "DEMO_HOLD"
        #expect(session.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            let running = await appStore.hasRunningWork()
            return session.sessionState == .running && running
        }
        #expect(WindowCloseGuard.requiresConfirmation(hasRunningWork: await appStore.hasRunningWork()))

        let queuedText = "follow-up queued turn to withdraw"
        session.composerText = queuedText
        #expect(session.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            session.queuedUserTurns.contains { $0.text == queuedText }
        }
        let queuedId = try #require(session.queuedUserTurns.first(where: { $0.text == queuedText })?.id)
        session.withdrawQueuedTurn(queuedId: queuedId)
        try await waitUntil(timeout: .seconds(8)) {
            !session.queuedUserTurns.contains { $0.id == queuedId } && session.composerText == queuedText
        }
        session.composerText = ""

        session.cancelActiveTurn()
        try await waitUntil(timeout: .seconds(8)) {
            let running = await appStore.hasRunningWork()
            return session.sessionState == .ready && !running
        }

        // 5. Submit FFI_SECRETS -> verify ANULUS_SESSION_TOKEN, engine key, and proxy credentials never reach UI/transcript.
        session.composerText = "FFI_SECRETS"
        #expect(session.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            session.sessionState == .ready && session.timeline.contains { item in
                if case let .assistant(model) = item {
                    return !model.isStreaming && model.text.contains("Step 1: info is true")
                }
                return false
            }
        }
        let credData = try Data(contentsOf: fixture.root.appending(path: "credentials/\(sessionId).cred"))
        let credMap = try #require(JSONSerialization.jsonObject(with: credData) as? [String: String])
        let token = try #require(credMap["ANULUS_SESSION_TOKEN"])
        let transcriptDump = session.transcriptJSONSnapshot()
        let timelineDump = String(describing: session.timeline)
        for secret in [token, OfflineHostFixture.engineSecret, OfflineHostFixture.proxySecret, OfflineHostFixture.proxyUser] {
            #expect(!transcriptDump.contains(secret))
            #expect(!timelineDump.contains(secret))
        }

        // 6. Submit DEMO_PATH -> click workspace link -> verify right pane opens target file and line.
        session.composerText = "DEMO_PATH"
        #expect(session.submitComposerPrompt())
        try await waitUntil(timeout: .seconds(8)) {
            session.sessionState == .ready && session.timeline.contains { item in
                if case let .assistant(model) = item {
                    return !model.isStreaming && model.text.contains("01-preview.md:9")
                }
                return false
            }
        }
        await appStore.openWorkspaceLink("src.rs:4")
        #expect(appStore.inspector.mode == .source)
        #expect(appStore.inspector.document?.displayName == "src.rs")
        #expect(appStore.inspector.document?.highlightedLine == 4)

        // 7. Persist transcript, close host, reopen fresh host, and verify cross-restart double-layer recovery + auto-scroll.
        let preSaveRaw = session.transcriptJSONSnapshot()
        #expect(preSaveRaw.contains("DEMO_RICH"), "preSaveRaw=\(preSaveRaw.prefix(300))")
        await session.persistTranscriptNow()
        await appStore.shutdown().value

        let reopenedHost = try fixture.open()
        defer { reopenedHost.closeHost() }
        let reopenedStore = AppStore(
            launchOptions: LaunchOptions(
                configPath: fixture.config.path,
                dataDir: fixture.dataDir.path,
                homeDir: fixture.root.path
            )
        )
        defer { reopenedStore.shutdown() }
        reopenedStore.attachOpenedHost(
            reopenedHost,
            choices: try reopenedHost.choices(),
            initialOverview: try reopenedHost.overview()
        )

        let history = try reopenedHost.listSessionHistory(workspace: OfflineHostFixture.workspace)
        let savedEntry = try #require(history.first { $0.sessionId == sessionId })
        #expect(savedEntry.hasTranscript)
        let loadedRaw = try reopenedHost.loadSessionTranscript(sessionId: sessionId)
        #expect(loadedRaw?.contains("DEMO_RICH") == true, "loadedRaw=\(loadedRaw?.prefix(300) ?? "nil")")

        let resumedId = try reopenedHost.resumeHistorySession(historySessionId: sessionId, request: fixture.request)
        #expect(resumedId == sessionId)
        await reopenedStore.refreshOverview()
        reopenedStore.selectSession(resumedId)
        let resumedSession = try #require(reopenedStore.activeSession)

        try await waitUntil(timeout: .seconds(8)) {
            resumedSession.isReady && !resumedSession.timeline.isEmpty
        }
        #expect(resumedSession.forceScrollToBottomCounter >= 2)
        #expect(
            resumedSession.timeline.contains { item in
                if case let .user(_, text) = item { return text == "DEMO_RICH" }
                return false
            }
        )
        #expect(
            resumedSession.timeline.contains { item in
                if case let .user(_, text) = item { return text == "DEMO_PATH" }
                return false
            }
        )

        // Also verify ACP replay fallback when no local transcript was pre-loaded.
        let replayOnlyStore = SessionStore(overview: resumedSession.overview, host: reopenedHost)
        let replayed = try reopenedHost.sessionReplayedEntries(sessionId: resumedId)
        #expect(!replayed.isEmpty)
        #expect(replayOnlyStore.applyReplayedEntries(replayed))
        #expect(replayOnlyStore.forceScrollToBottomCounter == 1)
        #expect(!replayOnlyStore.timeline.isEmpty)
    }

    @Test("DEMO_INPUT submits and skips user input under AutoApprove for both ACP and Codex with secret redaction", arguments: ["acp", "codex"])
    func demoUserInputAutoApproveBothProtocols(protocolKind: String) async throws {
        TestWindowSupport.ensureBackgroundHost()
        let fixture = try OfflineHostFixture(protocolKind: protocolKind)
        let host = try fixture.open()
        defer { host.closeHost() }

        let app = AppStore(
            launchOptions: LaunchOptions(
                configPath: fixture.config.path,
                dataDir: fixture.dataDir.path,
                homeDir: fixture.root.path
            )
        )
        defer { app.shutdown() }
        app.attachOpenedHost(host, choices: try host.choices(), initialOverview: try host.overview())

        var req = fixture.request
        req.permissionMode = .autoApprove
        let sessionId = try host.openSession(request: req)
        await app.refreshOverview()
        app.selectSession(sessionId)
        let session = try #require(app.activeSession)
        try await waitUntil(timeout: .seconds(8)) { session.isReady }
        #expect(session.permissionMode == .autoApprove)

        // 1. Trigger DEMO_INPUT -> card appears & session enters .awaitingApproval despite AutoApprove.
        session.composerText = "DEMO_INPUT"
        #expect(session.submitComposerPrompt())
        var firstRequest: UserInputRequestInfo?
        try await waitUntil(timeout: .seconds(8)) {
            for item in session.timeline {
                if case let .assistant(model) = item,
                   let pending = model.userInputs.first(where: { !$0.isResolved }) {
                    firstRequest = pending.request
                    return session.sessionState == .awaitingApproval
                }
            }
            return false
        }
        let first = try #require(firstRequest)
        let secretPassphrase = "mock-passphrase-\(protocolKind)-8821"
        #expect(session.userInputDrafts[first.id]?.fields["q2"]?.textValue == "")

        // Fill single-select + secret passphrase and submit.
        session.updateUserInputDraft(requestId: first.id, request: first, fieldId: "q1") {
            $0.selectedSingleIndex = 0
        }
        session.updateUserInputDraft(requestId: first.id, request: first, fieldId: "q2") {
            $0.textValue = secretPassphrase
        }
        session.submitUserInput(requestId: first.id)

        try await waitUntil(timeout: .seconds(8)) {
            guard session.sessionState == .ready else { return false }
            return session.timeline.contains { item in
                guard case let .assistant(model) = item else { return false }
                return !model.isStreaming
                    && model.text.contains("INPUT received")
                    && model.userInputs.contains { $0.requestId == first.id && $0.disposition == .submitted }
            }
        }
        #expect(session.userInputDrafts[first.id] == nil)
        let transcriptAfterSubmit = session.transcriptJSONSnapshot()
        let timelineAfterSubmit = String(describing: session.timeline)
        #expect(!transcriptAfterSubmit.contains(secretPassphrase))
        #expect(!timelineAfterSubmit.contains(secretPassphrase))
        #expect(!transcriptAfterSubmit.contains("hidden-fixture-default"))
        #expect(!timelineAfterSubmit.contains("hidden-fixture-default"))
        let submittedTurn = session.timeline.compactMap { item -> AssistantTurnModel? in
            if case let .assistant(model) = item,
               model.userInputs.contains(where: { $0.requestId == first.id }) {
                return model
            }
            return nil
        }.last
        let resolvedFirst = try #require(submittedTurn?.userInputs.first { $0.requestId == first.id })
        #expect(resolvedFirst.resolvedSummary?.contains("••••••") == true)
        #expect(submittedTurn?.text.contains("[redacted]") == true)
        let toolOutputs = submittedTurn?.steps.compactMap { step -> String? in
            if case let .tool(tool) = step { return tool.output }
            return nil
        }.joined(separator: "\n") ?? ""
        #expect(toolOutputs.contains("[redacted]"))
        #expect(!toolOutputs.contains(secretPassphrase))

        // 2. Trigger DEMO_INPUT again and decline/skip.
        session.composerText = "DEMO_INPUT"
        #expect(session.submitComposerPrompt())
        var secondRequestId: UInt64?
        try await waitUntil(timeout: .seconds(8)) {
            for item in session.timeline {
                if case let .assistant(model) = item,
                   let pending = model.userInputs.first(where: { !$0.isResolved }) {
                    secondRequestId = pending.requestId
                    return session.sessionState == .awaitingApproval
                }
            }
            return false
        }
        let secondId = try #require(secondRequestId)
        session.declineUserInput(requestId: secondId)
        try await waitUntil(timeout: .seconds(8)) {
            guard session.sessionState == .ready else { return false }
            return session.timeline.contains { item in
                guard case let .assistant(model) = item else { return false }
                return !model.isStreaming
                    && model.text.contains("INPUT decline")
                    && model.userInputs.contains { $0.requestId == secondId && $0.disposition == .declined }
            }
        }
        #expect(session.userInputDrafts.isEmpty)
    }
}

@MainActor
private func waitUntil(
    timeout: Duration,
    poll: Duration = .milliseconds(25),
    condition: @MainActor () async -> Bool
) async throws {
    let deadline = ContinuousClock.now + timeout
    while ContinuousClock.now < deadline {
        if await condition() {
            return
        }
        try await Task.sleep(for: poll)
    }
    Issue.record("Timed out waiting for async condition")
    throw CancellationError()
}

private final class OfflineHostFixture {
    static let engineSecret = "fixture-secret-engine-key-9981"
    static let proxyUser = "proxy-acct-4410"
    static let proxySecret = "fixture-secret-proxy-pass-7742"
    static let workspace = "workspace-app"

    let root: URL
    let dataDir: URL
    let config: URL
    let repository: URL

    var request: SessionRequestInput {
        SessionRequestInput(
            role: .l2Interactive,
            workspace: Self.workspace,
            profile: "general",
            stackOverride: [],
            modelOverride: nil,
            proxyOverride: .followRules,
            label: nil,
            permissionMode: nil
        )
    }

    init(protocolKind: String = "acp") throws {
        repository = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { url, _ in
            url.deletingLastPathComponent()
        }
        root = URL(fileURLWithPath: "/tmp")
            .appending(path: "anl-e2e-\(UUID().uuidString.prefix(8))", directoryHint: .isDirectory)
            .resolvingSymlinksInPath()
        dataDir = root.appending(path: "data", directoryHint: .isDirectory)
        config = root.appending(path: "config.toml")

        for rel in ["root", Self.workspace, "skills", "bin", "credentials", "data"] {
            try FileManager.default.createDirectory(
                at: root.appending(path: rel),
                withIntermediateDirectories: true
            )
        }

        // Sample source file in workspace for DEMO_PATH right-pane jump verification.
        let srcFile = root.appending(path: "\(Self.workspace)/src.rs")
        try "fn a() {}\nfn b() {}\nfn c() {}\nfn jumped_line_four() {}\n".write(
            to: srcFile,
            atomically: true,
            encoding: .utf8
        )

        let mockDst = root.appending(path: "mock_protocol_engine.py")
        let mockSrc = try String(
            contentsOf: repository.appending(path: "crates/anulus-cli/tests/fixtures/mock_protocol_engine.py"),
            encoding: .utf8
        )
        try mockSrc
            .replacingOccurrences(of: "EXAMPLE_ENGINE_VALUE", with: "EXAMPLE_API_KEY")
            .replacingOccurrences(of: #"    elif text == "DEMO_CODEX_TOOLS" and not ACP:"#, with: Self.codexTimelineFixture)
            .write(to: mockDst, atomically: true, encoding: .utf8)

        let runner = root.appending(path: "bin/example-agent")
        try Data("#!/bin/sh\nexec python3 \"$@\"\n".utf8).write(to: runner)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: runner.path)

        let toml = """
        [level1]
        id = "root"
        path = "root"

        [[level2]]
        id = "\(Self.workspace)"
        path = "\(Self.workspace)"

        [engines.sample]
        program = "example-agent"
        adapter = "generic"
        home_mode = "isolated"
        protocol = "\(protocolKind)"
        protocol_args = ["-u", "\(mockDst.path)", "\(protocolKind)", "desktop", "--ffi", "--cred-dir", "\(root.appending(path: "credentials").path)"]
        read_only_args = ["--legacy-read"]
        protocol_read_only_args = ["--readonly"]
        model_arg = "--model"
        protocol_model_arg = "--model"
        default_family = "sample-family"
        enforce_landlock = false
        protocol_permission_mode = "interactive"

        [engines.sample.protocol_env]
        EXAMPLE_API_KEY = "\(Self.engineSecret)"

        [profiles]
        general = [{engine = "sample"}]

        [proxy]
        default_profile = "fixture"

        [proxy.profiles.fixture.env]
        HTTP_PROXY = "http://\(Self.proxyUser):\(Self.proxySecret)@127.0.0.1:9"

        [[proxy.rules]]
        engines = ["sample"]
        profile = "fixture"
        """
        try Data(toml.utf8).write(to: config)
    }

    private static let codexTimelineFixture = """
        elif text == "DEMO_INTERLEAVED" and not ACP:
            codex("item/started", item={
                "id": "input", "type": "commandExecution", "command": "Read input", "status": "inProgress"
            })
            codex("item/agentMessage/delta", itemId="intro", delta="Input loaded.")
            codex("item/completed", item={
                "id": "helper", "type": "collabAgentToolCall", "tool": "spawnAgent",
                "status": "completed", "prompt": "Check the result", "role": "reviewer",
                "agentsStates": {"reviewer": {"status": "completed", "message": "Looks good"}}
            })
            codex("item/completed", item={
                "id": "output", "type": "commandExecution", "command": "Verify output",
                "status": "completed", "aggregatedOutput": "All checks pass"
            })
            codex("turn/plan/updated", plan=[
                {"step": "Read input", "status": "completed"},
                {"step": "Verify output", "status": "inProgress"}
            ])
            codex("item/agentMessage/delta", itemId="final", delta="Final")
            codex("item/completed", item={
                "id": "input", "type": "commandExecution", "command": "Read input",
                "status": "completed", "aggregatedOutput": "Read"
            })
            codex("item/agentMessage/delta", itemId="final", delta=" result.")
        elif text == "DEMO_CODEX_TOOLS" and not ACP:
    """

    func open() throws -> AnulusHostHandle {
        try AnulusHostHandle.open(
            configPath: config.path,
            homeDir: root.path,
            hostId: "macos-test",
            mcpProgram: repository.appending(path: "target/release/anulus").path,
            skillsRoot: root.appending(path: "skills").path,
            dataDir: dataDir.path,
            pathEnv: effectiveAgentPath(
                loginPath: root.appending(path: "bin").path,
                currentPath: ProcessInfo.processInfo.environment["PATH"],
                homeDir: root.path
            )
        )
    }

    deinit {
        try? FileManager.default.removeItem(at: root)
    }
}
