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
            fixtureDir = applyShowcaseScene(scene, to: store)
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
        try await Task.sleep(for: .milliseconds(650))

        // If a popover scene was requested, open it after the window layout settles.
        if let scene = store.launchOptions.inspectScene {
            switch scene {
            case .modelPopover:
                store.activeSession?.modelPopoverPresented = true
                try await Task.sleep(for: .milliseconds(450))
            case .historyPopover:
                store.loadingHistory = false
                store.historyWorkspaceId = "workspace-app"
                try await Task.sleep(for: .milliseconds(450))
            case .l2, .verify:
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

        let filter = SCContentFilter(desktopIndependentWindow: baseWindow)
        let scale = max(2.0, CGFloat(filter.pointPixelScale))
        let config = SCStreamConfiguration()
        config.width = max(1, Int((baseWindow.frame.width * scale).rounded()))
        config.height = max(1, Int((baseWindow.frame.height * scale).rounded()))
        config.showsCursor = false
        config.ignoreGlobalClipSingleWindow = true

        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)

        let outputURL = URL(fileURLWithPath: outputPath)
        try FileManager.default.createDirectory(
            at: outputURL.deletingLastPathComponent(),
            withIntermediateDirectories: true
        )

        let rep = NSBitmapImageRep(cgImage: image)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            throw CocoaError(.fileWriteUnknown)
        }
        try png.write(to: outputURL, options: .atomic)
    }

    /// Populates a clean, secret-free offline showcase scene for deterministic Retina visual verification.
    @discardableResult
    public static func applyShowcaseScene(_ scene: SnapshotScenePreset, to store: AppStore) -> URL {
        let baseDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-snapshot-fixture-\(UUID().uuidString)", directoryHint: .isDirectory)
        let wsApp = baseDir.appending(path: "workspace-app", directoryHint: .isDirectory)
        let wsCheckout = baseDir.appending(path: "workspace-checkout", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: wsApp, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: wsCheckout, withIntermediateDirectories: true)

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
            label: L10n.string("showcase.session.l2"),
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

        let verifyOne = SessionOverviewInfo(
            sessionId: "sess-verify-1",
            label: L10n.string("showcase.session.verify_a"),
            role: .verify,
            workspace: "workspace-app/checkout",
            cwd: wsCheckout.path,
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
                permissionMode: .readOnly,
                permissionLocked: true,
                canSwitchPermissionLive: false,
                controls: richControls,
                activeTurn: 1,
                capabilities: nil,
                engineSessionId: "ext-v1",
                exit: nil
            )
        )

        let verifyTwo = SessionOverviewInfo(
            sessionId: "sess-verify-2",
            label: L10n.string("showcase.session.verify_b"),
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
                permissionMode: .readOnly,
                permissionLocked: true,
                canSwitchPermissionLive: false,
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
                    derived: DerivedTaskStateInfo(status: .completed, awaitingApproval: false, currentBriefVersion: 3, nextBriefVersion: 4, pendingVerifyVersion: nil)
                ),
                TaskOverviewInfo(
                    workspace: "workspace-app",
                    taskId: "UI-02",
                    title: L10n.string("showcase.task.signoff"),
                    derived: DerivedTaskStateInfo(status: .needsHuman, awaitingApproval: false, currentBriefVersion: 1, nextBriefVersion: 2, pendingVerifyVersion: nil)
                ),
            ],
            sessions: [l1Overview, l2Overview, verifyOne, verifyTwo, l3Manual],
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
                    text: L10n.string("showcase.l2.assistant_reply"),
                    steps: [
                        .thought(.init(itemId: 1, text: L10n.string("showcase.l2.thought"), expanded: false)),
                        .tool(.init(itemId: 2, title: "read_file bus_transport.rs", kind: "read", status: "completed", output: "L12: Ok(stream) => return Ok(stream),", expanded: false)),
                        .tool(.init(itemId: 3, title: "./tools/test-macos.sh", kind: "command", status: "completed", output: "PASS", expanded: false)),
                    ],
                    traceExpanded: true,
                    traceUserToggled: true,
                    approvals: [
                        ApprovalRowModel(
                            approvalId: 501,
                            title: "git status --short -- apps/macos",
                            offersAllowAlways: true
                        ),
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
                    text: L10n.string("showcase.verify.reply"),
                    steps: [
                        .tool(.init(itemId: 11, title: "cargo test --locked -p anulus-ffi", kind: "command", status: "completed", output: "ok. 11 passed; 0 failed", expanded: false)),
                        .tool(.init(itemId: 12, title: "anulus_report_outcome(status=\"passed\")", kind: "mcp", status: "completed", output: "ok: true", expanded: false)),
                    ],
                    traceExpanded: true,
                    traceUserToggled: true,
                    approvals: [],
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
            store.selectSession("sess-verify-1")
            store.inspector.browseWorkspace(path: wsCheckout.path, displayName: "workspace-app/checkout", switchToFiles: false)
            store.inspector.openFile(at: busFile, line: 12, preferredMode: .source)
        case .l2, .modelPopover, .historyPopover:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: false)
            store.inspector.openFile(at: specFile, line: nil, preferredMode: .preview)
        }
        return baseDir
    }
}
