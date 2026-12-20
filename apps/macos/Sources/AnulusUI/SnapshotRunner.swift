import AnulusCore
import AppKit
import CoreGraphics
import Foundation
import ScreenCaptureKit

/// Background non-intrusive Retina 2x screenshot runner using `SCShareableContent.currentProcess`
/// so automated captures never steal focus, switch Spaces, or trigger Screen Recording prompts.
@MainActor
public enum SnapshotRunner {
    public static func run(store: AppStore, window: NSWindow, outputPath: String) async throws {
        // Wait for initial host startup when running against a live host; offline showcase scenes seed immediately.
        if store.launchOptions.inspectScene == nil {
            let deadline = ContinuousClock.now + .seconds(10)
            while store.isLoading && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(40))
            }
        } else {
            store.isLoading = false
        }

        let fixtureDir: URL?
        if let scene = store.launchOptions.inspectScene {
            fixtureDir = await applyShowcaseScene(scene, to: store)
        } else {
            fixtureDir = nil
        }
        defer {
            if let fixtureDir {
                try? FileManager.default.removeItem(at: fixtureDir)
            }
        }

        store.applyAppearanceToApplication()
        InspectionWindowPolicy.present(window)
        try await Task.sleep(for: .milliseconds(950))

        // If a popover or sheet scene was requested, open it after the window layout settles.
        if let scene = store.launchOptions.inspectScene {
            switch scene {
            case .modelPopover:
                store.activeSession?.modelPopoverPresented = true
                try await Task.sleep(for: .milliseconds(450))
            case .historyPopover:
                store.loadingHistory = false
                store.historyWorkspaceId = "workspace-app"
                try await Task.sleep(for: .milliseconds(450))
            case .settings:
                store.openSettingsSheet(seeded: makeShowcaseSettingsStore(tab: .routing))
                try await Task.sleep(for: .milliseconds(550))
            case .settingsWorkspaces:
                store.openSettingsSheet(seeded: makeShowcaseSettingsStore(tab: .workspaces))
                try await Task.sleep(for: .milliseconds(550))
            case .stats:
                store.openStatsSheet(seeded: makeShowcaseStatsStore())
                try await Task.sleep(for: .milliseconds(550))
            case .l2, .verify, .editorConflict:
                break
            }
        }

        try await captureWindowComposite(window: window, to: outputPath)
    }

    /// Captures the main window (including attached Liquid Glass popovers and sheets natively
    /// composited by ScreenCaptureKit) at Retina 2x backing scale without activating or
    /// disturbing foreground applications.
    public static func captureWindowComposite(window: NSWindow, to outputPath: String) async throws {
        let content = try await SCShareableContent.currentProcess
        let baseID = CGWindowID(window.windowNumber)
        guard let baseWindow = content.windows.first(where: { $0.windowID == baseID }) else {
            throw CocoaError(.fileWriteUnknown)
        }

        let baseImage = try await captureSingleSCWindow(baseWindow)
        let finalImage: CGImage
        if let sheet = window.attachedSheet,
           let sheetWindow = content.windows.first(where: { $0.windowID == CGWindowID(sheet.windowNumber) }) {
            let sheetImage = try await captureSingleSCWindow(sheetWindow)
            finalImage = compositeSheet(
                sheetImage: sheetImage,
                sheetFrame: sheetWindow.frame,
                onto: baseImage,
                baseFrame: baseWindow.frame
            ) ?? baseImage
        } else {
            finalImage = baseImage
        }

        let outputURL = URL(fileURLWithPath: outputPath)
        try FileManager.default.createDirectory(
            at: outputURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        let rep = NSBitmapImageRep(cgImage: finalImage)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            throw CocoaError(.fileWriteUnknown)
        }
        try png.write(to: outputURL, options: .atomic)
    }

    private static func captureSingleSCWindow(_ scWindow: SCWindow) async throws -> CGImage {
        let filter = SCContentFilter(desktopIndependentWindow: scWindow)
        let scale = max(2.0, CGFloat(filter.pointPixelScale))
        let config = SCStreamConfiguration()
        config.width = max(1, Int((scWindow.frame.width * scale).rounded()))
        config.height = max(1, Int((scWindow.frame.height * scale).rounded()))
        config.showsCursor = false
        config.ignoreGlobalClipSingleWindow = true
        return try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
    }

    private static func compositeSheet(
        sheetImage: CGImage,
        sheetFrame: CGRect,
        onto baseImage: CGImage,
        baseFrame: CGRect
    ) -> CGImage? {
        guard baseFrame.width > 0, baseFrame.height > 0 else { return nil }
        let scaleX = CGFloat(baseImage.width) / baseFrame.width
        let scaleY = CGFloat(baseImage.height) / baseFrame.height
        let colorSpace = baseImage.colorSpace ?? CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil,
            width: baseImage.width,
            height: baseImage.height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return nil
        }
        let fullRect = CGRect(x: 0, y: 0, width: baseImage.width, height: baseImage.height)
        ctx.draw(baseImage, in: fullRect)
        ctx.setFillColor(CGColor(gray: 0, alpha: 0.16))
        ctx.fill(fullRect)

        let drawRect = CGRect(
            x: (sheetFrame.minX - baseFrame.minX) * scaleX,
            y: (baseFrame.maxY - sheetFrame.maxY) * scaleY,
            width: sheetFrame.width * scaleX,
            height: sheetFrame.height * scaleY
        )
        ctx.draw(sheetImage, in: drawRect)
        return ctx.makeImage()
    }

    /// Populates a clean, secret-free offline showcase scene for deterministic Retina visual verification.
    @discardableResult
    public static func applyShowcaseScene(_ scene: SnapshotScenePreset, to store: AppStore) async -> URL {
        let baseDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-snapshot-fixture-\(UUID().uuidString)", directoryHint: .isDirectory)
        let wsApp = baseDir.appending(path: "workspace-app", directoryHint: .isDirectory)
        let wsCheckout = baseDir.appending(path: "workspace-checkout", directoryHint: .isDirectory)
        let wsVerifyWorktree = baseDir.appending(path: "checkout-core-01-verify", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: wsApp, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: wsCheckout, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: wsVerifyWorktree, withIntermediateDirectories: true)

        let specFile = wsApp.appending(path: "architecture-notes.md")
        let specContent = L10n.string("showcase.doc.markdown")
        try? specContent.write(to: specFile, atomically: true, encoding: .utf8)

        let busFile = wsCheckout.appending(path: "bus_transport.rs")
        let busContent = (1...24).map { idx -> String in
            switch idx {
            case 1: return "use std::os::unix::net::UnixStream;"
            case 2: return "use std::path::Path;"
            case 3: return "use std::time::{Duration, Instant};"
            case 4: return ""
            case 5: return "const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);"
            case 6: return "const RETRY_DELAY: Duration = Duration::from_millis(15);"
            case 7: return ""
            case 8: return "pub fn connect(path: &Path) -> std::io::Result<UnixStream> {"
            case 9: return "    let deadline = Instant::now() + CONNECT_TIMEOUT;"
            case 10: return "    loop {"
            case 11: return "        match UnixStream::connect(path) {"
            case 12: return "            Ok(stream) => return Ok(stream),"
            case 13: return "            Err(err) if is_transient(&err) && path.exists() => {"
            case 14: return "                if Instant::now() >= deadline {"
            case 15: return "                    return Err(err);"
            case 16: return "                }"
            case 17: return "                std::thread::sleep(RETRY_DELAY);"
            case 18: return "            }"
            case 19: return "            Err(err) => return Err(err),"
            case 20: return "        }"
            case 21: return "    }"
            case 22: return "}"
            default: return ""
            }
        }.joined(separator: "\n")
        try? busContent.write(to: busFile, atomically: true, encoding: .utf8)
        let verifyBusFile = wsVerifyWorktree.appending(path: "bus_transport.rs")
        try? busContent.write(to: verifyBusFile, atomically: true, encoding: .utf8)
        try? "[package]\nname = \"anulus-core\"\nversion = \"0.3.0\"\n"
            .write(to: wsVerifyWorktree.appending(path: "Cargo.toml"), atomically: true, encoding: .utf8)

        let models: [ModelOptionInfo] = [
            ModelOptionInfo(id: "anthropic/claude-sonnet-4", name: "Claude Sonnet 4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "openrouter/claude-sonnet-4", name: "Claude Sonnet 4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "openai/gpt-5.4", name: "GPT-5.4", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
            ModelOptionInfo(id: "google/gemini-2.5-pro", name: "Gemini 2.5 Pro", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil),
        ]
        let thoughts: [ThoughtLevelOptionInfo] = [
            ThoughtLevelOptionInfo(id: "low", name: L10n.string("showcase.effort.low"), description: nil),
            ThoughtLevelOptionInfo(id: "medium", name: L10n.string("showcase.effort.medium"), description: nil),
            ThoughtLevelOptionInfo(id: "high", name: L10n.string("showcase.effort.high"), description: nil),
        ]
        let richControls = SessionControlsInfo(
            models: models,
            thoughtLevels: thoughts,
            currentModelId: "anthropic/claude-sonnet-4",
            currentThoughtLevelId: "medium",
            modelConfigId: "model",
            thoughtLevelConfigId: "thought_level"
        )
        let emptyControls = SessionControlsInfo(
            models: [],
            thoughtLevels: [],
            currentModelId: nil,
            currentThoughtLevelId: nil,
            modelConfigId: nil,
            thoughtLevelConfigId: nil
        )

        let l1Overview = SessionOverviewInfo(
            sessionId: "sess-l1",
            label: L10n.string("showcase.session.l1"),
            title: nil,
            briefVersion: nil,
            role: .l1,
            workspace: "global",
            cwd: baseDir.path,
            engine: "codex",
            model: "gpt-5.4",
            requestedModel: nil,
            jobId: nil,
            taskId: nil,
            governanceWorkspace: nil,
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .codex,
                state: .ready,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: emptyControls,
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: "ext-l1",
                exit: nil
            )
        )

        let l2Overview = SessionOverviewInfo(
            sessionId: "sess-l2",
            label: nil,
            title: L10n.string("showcase.session.l2"),
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "workspace-app",
            cwd: wsApp.path,
            engine: "codex",
            model: "gpt-5.4",
            requestedModel: nil,
            jobId: nil,
            taskId: nil,
            governanceWorkspace: "workspace-app",
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: scene == .modelPopover ? .ready : .running,
                pendingApprovals: [],
                pendingInboxCount: 1,
                queuedUserTurns: [
                    QueuedUserTurnInfo(id: 101, text: L10n.string("showcase.queued.text"))
                ],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: richControls,
                activeTurn: scene == .modelPopover ? nil : 2,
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
                engineSessionId: "ext-l2",
                exit: nil
            )
        )

        let l3Dispatched = SessionOverviewInfo(
            sessionId: "sess-l3-task",
            label: nil,
            title: nil,
            briefVersion: "v2",
            role: .l3,
            workspace: "workspace-app/checkout",
            cwd: wsCheckout.path,
            engine: "codex",
            model: "gpt-5.4",
            requestedModel: nil,
            jobId: "job-l3-01",
            taskId: "UI-02",
            governanceWorkspace: "workspace-app",
            parentSessionId: "sess-l2",
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .codex,
                state: .running,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: emptyControls,
                activeTurn: 1,
                capabilities: nil,
                engineSessionId: "ext-l3-01",
                exit: nil
            )
        )

        let verifyOne = SessionOverviewInfo(
            sessionId: "sess-verify-1",
            label: nil,
            title: L10n.string("showcase.session.verify_a"),
            briefVersion: "v3",
            role: .verify,
            workspace: "workspace-app/checkout",
            cwd: wsVerifyWorktree.path,
            engine: "claude",
            model: "claude-sonnet-4",
            requestedModel: nil,
            jobId: "job-v1",
            taskId: "CORE-01",
            governanceWorkspace: "workspace-app",
            parentSessionId: "sess-l2",
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: "batch-verify-01",
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: .awaitingApproval,
                pendingApprovals: [77],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .autoApprove,
                accessMode: .readOnly,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: richControls,
                activeTurn: 1,
                capabilities: nil,
                engineSessionId: "ext-v1",
                exit: nil
            )
        )

        let verifyTwo = SessionOverviewInfo(
            sessionId: "sess-verify-2",
            label: nil,
            title: L10n.string("showcase.session.verify_b"),
            briefVersion: "v3",
            role: .verify,
            workspace: "workspace-app/checkout",
            cwd: wsCheckout.path,
            engine: "codex",
            model: "gpt-5.4",
            requestedModel: nil,
            jobId: "job-v2",
            taskId: "CORE-01",
            governanceWorkspace: "workspace-app",
            parentSessionId: "sess-l2",
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: "batch-verify-01",
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .codex,
                state: .exited,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .autoApprove,
                accessMode: .readOnly,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: emptyControls,
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: "ext-v2",
                exit: SessionExitInfo(exitCode: 0, signal: nil)
            )
        )

        let l3Manual = SessionOverviewInfo(
            sessionId: "sess-l3-manual",
            label: L10n.string("showcase.session.l3_manual"),
            title: nil,
            briefVersion: nil,
            role: .l3,
            workspace: "workspace-app/checkout",
            cwd: wsCheckout.path,
            engine: "codex",
            model: "gpt-5.4",
            requestedModel: nil,
            jobId: nil,
            taskId: nil,
            governanceWorkspace: nil,
            parentSessionId: nil,
            parentJobId: nil,
            handoffOrigin: nil,
            batchId: nil,
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .codex,
                state: .exited,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: emptyControls,
                activeTurn: nil,
                capabilities: nil,
                engineSessionId: nil,
                exit: SessionExitInfo(exitCode: 0, signal: nil)
            )
        )

        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "global", path: baseDir.path, role: .l1, parent: nil),
                WorkspaceOverviewInfo(id: "workspace-app", path: wsApp.path, role: .l2Interactive, parent: "global"),
                WorkspaceOverviewInfo(id: "workspace-app/checkout", path: wsCheckout.path, role: .l3, parent: "workspace-app"),
            ],
            tasks: [
                TaskOverviewInfo(
                    workspace: "workspace-app",
                    taskId: "CORE-01",
                    title: L10n.string("showcase.task.done"),
                    derived: DerivedTaskStateInfo(status: .completed, awaitingApproval: false, currentBriefVersion: 3, nextBriefVersion: 4, pendingVerifyVersion: nil),
                    project: "alpha",
                    planPath: "alpha/plan.yaml",
                    planLine: 2
                ),
                TaskOverviewInfo(
                    workspace: "workspace-app",
                    taskId: "UI-02",
                    title: L10n.string("showcase.task.signoff"),
                    derived: DerivedTaskStateInfo(status: .needsHuman, awaitingApproval: false, currentBriefVersion: 1, nextBriefVersion: 2, pendingVerifyVersion: nil),
                    project: "beta",
                    planPath: "beta/plan.yaml",
                    planLine: 4
                ),
            ],
            sessions: [l1Overview, l2Overview, l3Dispatched, verifyOne, verifyTwo, l3Manual],
            pendingDispatches: [
                PendingDispatchInfo(
                    jobId: "job-pending-01",
                    taskId: "UI-02",
                    target: "workspace-app/checkout",
                    role: .l3,
                    parentSessionId: "sess-l2"
                ),
            ],
            batches: [
                BatchOverviewInfo(
                    batchId: "batch-verify-01",
                    parentSessionId: "sess-l2",
                    workspace: "workspace-app",
                    taskId: "CORE-01",
                    completed: 1,
                    total: 2
                ),
            ],
            locks: [],
            diagnostics: [:]
        )

        store.isLoading = false
        store.configLoadError = nil
        store.choices = HostChoicesInfo(profiles: ["general", "verify_cross"], engines: ["codex", "claude"])
        store.applyOverview(overview)
        store.expandedBatches.insert("sess-l2::batch-verify-01")

        if let l2Store = store.sessionStores["sess-l2"] {
            l2Store.timeline = [
                .governance(
                    id: UUID(),
                    origin: .receipt,
                    text: "[ANULUS OUTCOME] job=job-01 role=VERIFY task=CORE-01 brief=v3 status=passed | \(L10n.string("showcase.gov.summary"))",
                    expanded: false
                ),
                .user(id: UUID(), text: L10n.string("showcase.l2.user_prompt")),
                .assistant(AssistantTurnModel(
                    turnId: 1,
                    blocks: [
                        .traceGroup(.init(steps: [
                            .thought(.init(itemId: 1, text: L10n.string("showcase.l2.thought"))),
                            .tool(.init(itemId: 2, title: "read_file bus_transport.rs", kind: "read", status: "completed"))
                        ], isActive: false)),
                        .text(.init(itemId: 3, text: L10n.string("showcase.l2.update"))),
                        .subagent(.init(tool: .init(
                            itemId: 4, title: "spawn_agent", status: "completed",
                            output: L10n.string("showcase.agent.output"), expanded: true
                        ), subagent: .init(
                            action: "spawn", role: L10n.string("showcase.agent.role"), agentType: "research",
                            agentId: nil, prompt: L10n.string("showcase.agent.prompt"), agentStatus: nil
                        ))),
                        .traceGroup(.init(steps: [
                            .tool(.init(itemId: 5, title: "./tools/test-macos.sh", kind: "command", status: "inProgress"))
                        ])),
                        .approval(ApprovalRowModel(
                            approvalId: 501,
                            title: "git status --short -- apps/macos",
                            offersAllowAlways: true
                        )),
                        .text(.init(itemId: 6, text: scene == .l2
                            ? L10n.string("showcase.l2.result")
                            : L10n.string("showcase.l2.assistant_reply"))),
                    ],
                    isStreaming: false,
                    status: .completed,
                    resolvedModel: "gpt-5.4",
                    usage: TurnUsageInfo(
                        input: 1420,
                        output: 386,
                        cacheRead: nil,
                        cacheWrite: nil,
                        reasoning: nil,
                        total: 1806,
                        cost: nil,
                        scope: .turn
                    )
                )),
            ]
        }

        if let verifyStore = store.sessionStores["sess-verify-1"] {
            verifyStore.timeline = [
                .governance(
                    id: UUID(),
                    origin: .dispatch,
                    text: "[ANULUS START] role=VERIFY task=CORE-01 brief=v3 | execution_cwd=workspace-app/checkout",
                    expanded: true
                ),
                .assistant(AssistantTurnModel(
                    turnId: 1,
                    blocks: [
                        .traceGroup(.init(steps: [
                            .tool(.init(itemId: 11, title: "cargo test --locked -p anulus-ffi", kind: "command", status: "completed", output: "ok. 11 passed; 0 failed")),
                            .tool(.init(itemId: 12, title: "anulus_report_outcome(status=\"passed\")", kind: "mcp", status: "completed", output: "ok: true")),
                        ], isActive: false)),
                        .text(.init(itemId: 13, text: L10n.string("showcase.verify.reply"))),
                    ],
                    isStreaming: false,
                    status: .completed,
                    resolvedModel: "claude-sonnet-4",
                    usage: nil
                )),
            ]
        }

        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        store.historyEntries = [
            SessionHistoryEntryInfo(
                format: 1,
                sessionId: "hist-1",
                workspace: "workspace-app",
                role: .l2Interactive,
                engine: "codex",
                adapter: .codex,
                externalSessionId: "ext-h1",
                label: nil,
                title: L10n.string("showcase.session.l2"),
                model: "gpt-5.4",
                createdAtMs: nowMs - 840_000,
                updatedAtMs: nowMs - 840_000,
                status: .exited,
                hasTranscript: true
            ),
            SessionHistoryEntryInfo(
                format: 1,
                sessionId: "hist-2",
                workspace: "workspace-app",
                role: .l2Interactive,
                engine: "claude",
                adapter: .acp,
                externalSessionId: "ext-h2",
                label: nil,
                title: L10n.string("showcase.history.second"),
                model: "claude-sonnet-4",
                createdAtMs: nowMs - 7_200_000,
                updatedAtMs: nowMs - 7_200_000,
                status: .exited,
                hasTranscript: true
            ),
        ]

        store.rightInspectorVisible = true
        switch scene {
        case .verify:
            store.inspector.mode = .files
            store.selectSession("sess-verify-1")
        case .editorConflict:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsCheckout.path, displayName: "workspace-app/checkout", switchToFiles: false)
            await store.inspector.openFile(at: busFile, line: 12, preferredMode: .source)
            // Create a realistic local edit followed by an external on-disk change so both dirty indicator and conflict banner display.
            let localEdit = busContent.replacingOccurrences(
                of: "const RETRY_DELAY: Duration = Duration::from_millis(15);",
                with: "const RETRY_DELAY: Duration = Duration::from_millis(25);"
            )
            store.inspector.draftText = localEdit
            let externalEdit = busContent.replacingOccurrences(
                of: "const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);",
                with: "const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);"
            )
            try? externalEdit.write(to: busFile, atomically: true, encoding: .utf8)
            _ = await store.inspector.checkForExternalChanges()
        case .l2, .modelPopover, .historyPopover, .settings, .settingsWorkspaces, .stats:
            store.selectSession("sess-l2")
            if scene == .l2, let session = store.activeSession {
                session.applyEvent(.planUpdated(turnId: 1, explanation: nil, entries: [
                    .init(content: L10n.string("showcase.plan.first"), status: .completed),
                    .init(content: L10n.string("showcase.plan.second"), status: .completed),
                    .init(content: L10n.string("showcase.plan.third"), status: .inProgress),
                    .init(content: L10n.string("showcase.plan.fourth"), status: .skipped),
                    .init(content: L10n.string("showcase.plan.fifth"), status: .pending)
                ]))
                session.planChecklistExpanded = store.colorSchemePreference == .dark
            }
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: false)
            await store.inspector.openFile(at: specFile, line: nil, preferredMode: .preview)
        }
        return baseDir
    }

    private static func makeShowcaseSettingsStore(tab: SettingsTab) -> SettingsStore {
        let store = SettingsStore(host: nil, pathEnv: nil)
        let settings = RuntimeSettingsInfo(
            confirmBeforeDispatch: true,
            strictDirect: false,
            proxyToml: "# [proxy]\n# http = \"http://127.0.0.1:7890\"\n",
            externalEditor: ["zed", "--wait"]
        )
        let workspaces = WorkspacesConfigInfo(
            level1: WorkspaceConfigEntryInfo(id: "global", path: "~/workspaces/global"),
            level2: [
                WorkspaceConfigEntryInfo(id: "workspace-app", path: "~/workspaces/app"),
                WorkspaceConfigEntryInfo(id: "workspace-docs", path: "~/workspaces/docs"),
            ],
            level3: [
                ExecutionWorkspaceConfigEntryInfo(
                    id: "workspace-app/checkout",
                    path: "~/Projects/app-checkout",
                    level2: "workspace-app"
                ),
                ExecutionWorkspaceConfigEntryInfo(
                    id: "workspace-app/sdk",
                    path: "~/Projects/app-sdk",
                    level2: "workspace-app"
                ),
            ]
        )
        let engines: [EngineConfigEntryInfo] = [
            EngineConfigEntryInfo(
                id: "codex",
                program: "codex",
                adapter: .codex,
                homeMode: nil,
                readOnlyArgs: [],
                enforceLandlock: nil,
                modelArg: nil,
                defaultFamily: "gpt",
                protocol: .codex,
                protocolArgs: ["app-server"],
                protocolReadOnlyArgs: [],
                protocolModelArg: nil,
                protocolEnv: ["RUST_LOG": "info"],
                protocolEnvUnset: [],
                protocolPermissionMode: .interactive,
                codexSandbox: "workspace-write",
                codexApprovalPolicy: "on-request"
            ),
            EngineConfigEntryInfo(
                id: "claude",
                program: "claude-agent-acp",
                adapter: .configured,
                homeMode: nil,
                readOnlyArgs: [],
                enforceLandlock: nil,
                modelArg: nil,
                defaultFamily: "claude",
                protocol: .acp,
                protocolArgs: [],
                protocolReadOnlyArgs: ["--permission-mode", "plan"],
                protocolModelArg: nil,
                protocolEnv: [:],
                protocolEnvUnset: [],
                protocolPermissionMode: .interactive,
                codexSandbox: nil,
                codexApprovalPolicy: nil
            ),
        ]
        let discovered: [DiscoveredAgentInfo] = [
            DiscoveredAgentInfo(
                id: "gemini",
                displayName: "Gemini CLI",
                command: "gemini",
                resolvedPath: "/opt/homebrew/bin/gemini",
                protocol: .acp,
                adapter: .configured,
                defaultArgs: ["--experimental-acp"]
            ),
            DiscoveredAgentInfo(
                id: "omp",
                displayName: "OMP",
                command: "omp",
                resolvedPath: "/opt/homebrew/bin/omp",
                protocol: .acp,
                adapter: .omp,
                defaultArgs: ["acp"]
            ),
        ]
        let codeCandidate = ProfileCandidateConfigInfo(
            engine: "codex", model: "gpt-5.4", modelFamily: "gpt", thoughtLevel: "high"
        )
        let writingCandidate = ProfileCandidateConfigInfo(
            engine: "claude", model: "claude-sonnet-4", modelFamily: "claude", thoughtLevel: nil
        )
        let defaultCandidate = ProfileCandidateConfigInfo(
            engine: "codex", model: nil, modelFamily: nil, thoughtLevel: nil
        )
        let profiles: [ProfileConfigEntryInfo] = [
            .init(id: "fast", candidates: [defaultCandidate]),
            .init(id: "general", candidates: [defaultCandidate, writingCandidate]),
            .init(id: "code", candidates: [codeCandidate, writingCandidate, defaultCandidate]),
            .init(id: "writing", candidates: [writingCandidate]),
            .init(id: "deep", candidates: [codeCandidate, writingCandidate]),
            .init(id: "verify", candidates: [writingCandidate, codeCandidate]),
            .init(id: "verify_cross", candidates: [writingCandidate]),
        ]
        store.seedOfflineShowcase(
            tab: tab,
            settings: settings,
            workspaces: workspaces,
            engines: engines,
            profiles: profiles,
            discovered: discovered,
            probeState: .found("/opt/homebrew/bin/codex")
        )
        store.selectedProfileId = store.profiles.first { $0.name == "code" }?.id
        return store
    }

    private static func makeShowcaseStatsStore() -> StatsStore {
        let store = StatsStore(host: nil, knownWorkspaces: ["workspace-app", "workspace-app/checkout"])
        let claudeSonnetMetrics = StatsMetricsInfo(
            totalRuns: 18,
            deliveries: 16,
            verifyPassed: 15,
            verifyRework: 1,
            reworkRate: 1.0 / 16.0,
            techBugReworkRate: 1.0 / 16.0,
            reasonCodes: ["ok": 15, "tech_bug": 1],
            failures: 0,
            envIssues: 0,
            meanDurationSec: 42.6,
            medianDurationSec: 38.0,
            p90DurationSec: 74,
            tokens: StatsTokenTotalsInfo(input: "124800", output: "28400", cacheRead: "86200", cacheWrite: "11200", reasoning: "6400"),
            cost: StatsCostTotalsInfo(actualUsd: 1.248, estimatedUsd: 0.140, actualSamples: 16, estimatedSamples: 2)
        )
        let gptMetrics = StatsMetricsInfo(
            totalRuns: 16,
            deliveries: 14,
            verifyPassed: 12,
            verifyRework: 2,
            reworkRate: 2.0 / 14.0,
            techBugReworkRate: 1.0 / 14.0,
            reasonCodes: ["ok": 12, "tech_bug": 1, "spec_gap": 1],
            failures: 1,
            envIssues: 0,
            meanDurationSec: 51.2,
            medianDurationSec: 44.5,
            p90DurationSec: 89,
            tokens: StatsTokenTotalsInfo(input: "118200", output: "24900", cacheRead: "54100", cacheWrite: "0", reasoning: "19800"),
            cost: StatsCostTotalsInfo(actualUsd: 0.962, estimatedUsd: 0.085, actualSamples: 14, estimatedSamples: 2)
        )
        let geminiMetrics = StatsMetricsInfo(
            totalRuns: 4,
            deliveries: 3,
            verifyPassed: 3,
            verifyRework: 0,
            reworkRate: 0.0,
            techBugReworkRate: 0.0,
            reasonCodes: ["ok": 3],
            failures: 0,
            envIssues: 1,
            meanDurationSec: 33.4,
            medianDurationSec: 31.0,
            p90DurationSec: 48,
            tokens: StatsTokenTotalsInfo(input: "32600", output: "7900", cacheRead: "9400", cacheWrite: "0", reasoning: "3100"),
            cost: StatsCostTotalsInfo(actualUsd: 0.214, estimatedUsd: 0.032, actualSamples: 3, estimatedSamples: 1)
        )
        let overall = StatsMetricsInfo(
            totalRuns: 38,
            deliveries: 33,
            verifyPassed: 30,
            verifyRework: 3,
            reworkRate: 3.0 / 33.0,
            techBugReworkRate: 2.0 / 33.0,
            reasonCodes: ["ok": 30, "tech_bug": 2, "spec_gap": 1],
            failures: 1,
            envIssues: 1,
            meanDurationSec: 45.2,
            medianDurationSec: 39.5,
            p90DurationSec: 82,
            tokens: StatsTokenTotalsInfo(input: "275600", output: "61200", cacheRead: "149700", cacheWrite: "11200", reasoning: "29300"),
            cost: StatsCostTotalsInfo(actualUsd: 2.424, estimatedUsd: 0.257, actualSamples: 33, estimatedSamples: 5)
        )

        let report = StatsReportInfo(
            overall: overall,
            byModelFamily: [
                StatsFamilyStatsInfo(
                    name: "claude",
                    metrics: claudeSonnetMetrics,
                    models: [
                        StatsModelStatsInfo(name: "claude-sonnet-4", isTrial: false, metrics: claudeSonnetMetrics),
                    ]
                ),
                StatsFamilyStatsInfo(
                    name: "gpt",
                    metrics: gptMetrics,
                    models: [
                        StatsModelStatsInfo(name: "gpt-5.4", isTrial: false, metrics: gptMetrics),
                    ]
                ),
                StatsFamilyStatsInfo(
                    name: "gemini",
                    metrics: geminiMetrics,
                    models: [
                        StatsModelStatsInfo(name: "gemini-2.5-pro", isTrial: true, metrics: geminiMetrics),
                    ]
                ),
            ],
            byModel: [
                StatsModelStatsInfo(name: "claude-sonnet-4", isTrial: false, metrics: claudeSonnetMetrics),
                StatsModelStatsInfo(name: "gpt-5.4", isTrial: false, metrics: gptMetrics),
                StatsModelStatsInfo(name: "gemini-2.5-pro", isTrial: true, metrics: geminiMetrics),
            ],
            byEngine: [
                StatsGroupStatsInfo(name: "claude", metrics: claudeSonnetMetrics),
                StatsGroupStatsInfo(name: "codex", metrics: gptMetrics),
                StatsGroupStatsInfo(name: "gemini", metrics: geminiMetrics),
            ],
            byProfile: [
                StatsGroupStatsInfo(name: "general", metrics: claudeSonnetMetrics),
                StatsGroupStatsInfo(name: "verify_cross", metrics: gptMetrics),
            ],
            byWorkspace: [
                StatsGroupStatsInfo(name: "workspace-app", metrics: claudeSonnetMetrics),
                StatsGroupStatsInfo(name: "workspace-app/checkout", metrics: gptMetrics),
            ],
            runs: [
                StatsRunInfo(
                    workspace: "workspace-app",
                    host: "mac-studio",
                    taskId: "CORE-01",
                    jobId: "job-01",
                    eventId: "ev-01",
                    ts: "2026-12-19T04:42:10Z",
                    latestEvent: .verifyPassed,
                    engine: "claude",
                    model: "claude-sonnet-4",
                    modelFamily: "claude",
                    profile: "verify_cross",
                    durationSec: 41,
                    reasonCode: .ok,
                    usage: LedgerUsageInfo(
                        inputTokens: 8420,
                        outputTokens: 1920,
                        cacheReadTokens: 4200,
                        cacheWriteTokens: 0,
                        reasoningTokens: 480,
                        costUsd: 0.084,
                        costEstimated: false
                    ),
                    summary: nil
                ),
                StatsRunInfo(
                    workspace: "workspace-app/checkout",
                    host: "mac-studio",
                    taskId: "UI-02",
                    jobId: "job-02",
                    eventId: "ev-02",
                    ts: "2026-12-19T04:28:05Z",
                    latestEvent: .delivered,
                    engine: "codex",
                    model: "gpt-5.4",
                    modelFamily: "gpt",
                    profile: "general",
                    durationSec: 53,
                    reasonCode: .ok,
                    usage: LedgerUsageInfo(
                        inputTokens: 9150,
                        outputTokens: 2140,
                        cacheReadTokens: 3100,
                        cacheWriteTokens: 0,
                        reasoningTokens: 1320,
                        costUsd: 0.068,
                        costEstimated: false
                    ),
                    summary: nil
                ),
            ],
            l3AttributedQuality: [
                StatsAttributedQualityInfo(
                    modelFamily: "claude",
                    model: "claude-sonnet-4",
                    verifyPassed: 15,
                    verifyRework: 1,
                    techBug: 1,
                    reworkRate: 1.0 / 16.0,
                    techBugReworkRate: 1.0 / 16.0
                ),
                StatsAttributedQualityInfo(
                    modelFamily: "gpt",
                    model: "gpt-5.4",
                    verifyPassed: 12,
                    verifyRework: 2,
                    techBug: 1,
                    reworkRate: 2.0 / 14.0,
                    techBugReworkRate: 1.0 / 14.0
                ),
            ]
        )

        store.seedOfflineShowcase(
            report: report,
            workspaces: ["workspace-app", "workspace-app/checkout"],
            hosts: ["mac-studio"]
        )
        return store
    }
}
