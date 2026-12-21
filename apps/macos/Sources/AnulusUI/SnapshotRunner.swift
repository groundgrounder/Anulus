import AnulusCore
import AppKit
import CoreGraphics
import Foundation
import ScreenCaptureKit
import SwiftUI

/// Background non-intrusive Retina 2x screenshot runner using `SCShareableContent.currentProcess`
/// so automated captures never steal focus, switch Spaces, or trigger Screen Recording prompts.
@MainActor
public enum SnapshotRunner {
    public static func run(
        store: AppStore,
        windowController: MainWindowController,
        outputPath: String
    ) async throws {
        guard let window = windowController.window else {
            throw CocoaError(.fileWriteUnknown)
        }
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
        if store.launchOptions.inspectScene == .shellIncreasedContrast {
            store.inspectIncreasedContrastOverride = true
            store.inspectReduceTransparencyOverride = false
            window.appearance = NSAppearance(
                named: store.colorSchemePreference == .dark
                    ? .accessibilityHighContrastDarkAqua
                    : .accessibilityHighContrastAqua
            )
        } else {
            store.inspectIncreasedContrastOverride = false
            store.inspectReduceTransparencyOverride = false
        }
        store.inspectForceInactiveToolbar = (store.launchOptions.inspectScene == .shellInactive)

        if store.launchOptions.inspectScene == .stats {
            window.orderOut(nil)
            let seeded = makeShowcaseStatsStore()
            store.openStatsWindow(seeded: seeded)
            defer { store.closeStatsWindow() }
            if let explicitSize = store.launchOptions.windowSize,
               let statsWindow = store.statsWindow {
                statsWindow.setContentSize(explicitSize)
            }
            try await Task.sleep(for: .milliseconds(650))
            guard let statsWindow = store.statsWindow else {
                throw CocoaError(.fileWriteUnknown)
            }
            statsWindow.makeFirstResponder(nil)
            try await Task.sleep(for: .milliseconds(150))
            try await captureWindowComposite(window: statsWindow, to: outputPath)
            return
        }
        if let settingsTab = settingsTabForScene(store.launchOptions.inspectScene) {
            window.orderOut(nil)
            let expandCatalog = store.launchOptions.inspectScene == .settingsTools
            let selectedProfileName: String? = switch store.launchOptions.inspectScene {
            case .settingsRoutingVerify: "verify_light"
            case .settingsRouting: "code"
            default: nil
            }
            let seeded = makeShowcaseSettingsStore(
                tab: settingsTab,
                expandCatalog: expandCatalog,
                selectedProfileName: selectedProfileName
            )
            store.openSettingsWindow(seeded: seeded)
            defer { store.closeSettingsWindow() }
            try await Task.sleep(for: .milliseconds(650))
            guard let settingsWindow = store.settingsWindow else {
                throw CocoaError(.fileWriteUnknown)
            }
            settingsWindow.makeFirstResponder(nil)
            try await Task.sleep(for: .milliseconds(150))
            try await captureWindowComposite(window: settingsWindow, to: outputPath)
            return
        }
        if let explicitSize = store.launchOptions.windowSize {
            window.setContentSize(explicitSize)
        } else if store.launchOptions.inspectScene == .shellNarrow {
            store.leftSidebarWidth = ChromeMetrics.leftMinWidth
            window.setContentSize(NSSize(width: ChromeMetrics.minWindowWidth, height: ChromeMetrics.minWindowHeight))
        } else {
            window.setContentSize(NSSize(width: 1360, height: 840))
        }
        windowController.updateMinimumFrameSize()
        windowController.present()
        try await Task.sleep(for: .milliseconds(950))
        window.makeFirstResponder(nil)
        windowController.splitController.syncToolbarNow()

        // If a popover, sheet, or scrolled scene was requested, apply it after layout settles.
        if let scene = store.launchOptions.inspectScene {
            switch scene {
            case .modelPopover:
                store.activeSession?.modelPopoverPresented = true
                try await Task.sleep(for: .milliseconds(450))
            case .historyPopover:
                store.loadingHistory = false
                store.historyWorkspaceId = "workspace-app"
                try await Task.sleep(for: .milliseconds(450))
            case .shellScrolled:
                scrollAllPanesForPocketBlur(in: window)
                try await Task.sleep(for: .milliseconds(350))
            case .l2, .verify, .editorConflict, .settings, .settingsWorkspaces, .settingsTools, .settingsRouting, .settingsRoutingVerify, .stats, .shellBrowse, .shellIncreasedContrast, .shellNarrow, .shellInactive, .shellDiagnostics, .fileTreeMarkdown:
                break
            }
        }

        try await captureWindowComposite(window: window, to: outputPath)
    }

    private static func settingsTabForScene(_ scene: SnapshotScenePreset?) -> SettingsTab? {
        switch scene {
        case .settings: return .general
        case .settingsWorkspaces: return .workspaces
        case .settingsTools: return .tools
        case .settingsRouting, .settingsRoutingVerify: return .routing
        default: return nil
        }
    }

    private static func scrollAllPanesForPocketBlur(in window: NSWindow) {
        guard let splitView = findFirstView(of: NSSplitView.self, in: window.contentView) else {
            return
        }
        let offsets: [CGFloat] = [130, 180, 150]
        for (index, paneView) in splitView.arrangedSubviews.prefix(3).enumerated() {
            guard let scrollView = findPrimaryScrollView(in: paneView) else { continue }
            scrollToVisibleOffset(scrollView, downBy: offsets[index])
        }
        window.contentView?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    private static func findFirstView<T: NSView>(of type: T.Type, in root: NSView?) -> T? {
        guard let root else { return nil }
        if let match = root as? T { return match }
        for child in root.subviews {
            if let match = findFirstView(of: type, in: child) { return match }
        }
        return nil
    }

    private static func findPrimaryScrollView(in root: NSView?) -> NSScrollView? {
        guard let root else { return nil }
        var candidates: [NSScrollView] = []
        func collect(_ node: NSView) {
            if let sv = node as? NSScrollView {
                candidates.append(sv)
            }
            for child in node.subviews {
                collect(child)
            }
        }
        collect(root)
        return candidates.max { lhs, rhs in
            (lhs.bounds.width * lhs.bounds.height) < (rhs.bounds.width * rhs.bounds.height)
        }
    }

    private static func scrollToVisibleOffset(_ scrollView: NSScrollView, downBy offset: CGFloat) {
        guard let documentView = scrollView.documentView else { return }
        let docBounds = documentView.bounds
        let clipBounds = scrollView.contentView.bounds
        let insets = scrollView.contentInsets
        guard docBounds.height > clipBounds.height + 20 else { return }
        let targetY: CGFloat
        if documentView.isFlipped {
            let minY = -insets.top
            let maxY = max(minY, docBounds.maxY - clipBounds.height + insets.bottom)
            targetY = min(maxY, minY + offset)
        } else {
            let topY = docBounds.maxY - clipBounds.height + insets.top
            let minY = docBounds.minY - insets.bottom
            targetY = max(minY, topY - offset)
        }
        scrollView.contentView.scroll(to: NSPoint(x: clipBounds.origin.x, y: targetY))
        scrollView.reflectScrolledClipView(scrollView.contentView)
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
        let baseMarkdown = L10n.string("showcase.doc.markdown")
        let specContent = scene == .shellScrolled
            ? ([baseMarkdown, baseMarkdown, baseMarkdown].joined(separator: "\n\n---\n\n"))
            : baseMarkdown
        try? specContent.write(to: specFile, atomically: true, encoding: .utf8)

        // Add realistic multi-level workspace entries so NSOutlineView directory tree captures exercise
        // nested lazy expansion, accent folders, neutral documents, and right-aligned file sizes.
        let subDocs = wsApp.appending(path: "docs", directoryHint: .isDirectory)
        let subDocsArch = subDocs.appending(path: "architecture", directoryHint: .isDirectory)
        let subModules = wsApp.appending(path: "modules", directoryHint: .isDirectory)
        let subModulesUI = subModules.appending(path: "inspector", directoryHint: .isDirectory)
        try? FileManager.default.createDirectory(at: subDocsArch, withIntermediateDirectories: true)
        try? FileManager.default.createDirectory(at: subModulesUI, withIntermediateDirectories: true)
        try? "# Rendering Pipeline\n\nNative Core Text layout.\n".write(
            to: subDocsArch.appending(path: "rendering.md"),
            atomically: true,
            encoding: .utf8
        )
        try? "# Protocol Notes\n\nJSON-RPC framing.\n".write(
            to: subDocsArch.appending(path: "protocol.md"),
            atomically: true,
            encoding: .utf8
        )
        try? "# Changelog\n\n- Native outline file tree\n".write(
            to: subDocs.appending(path: "changelog.md"),
            atomically: true,
            encoding: .utf8
        )
        try? String(repeating: "struct FileNode {}\n", count: 85).write(
            to: subModulesUI.appending(path: "outline_tree.swift"),
            atomically: true,
            encoding: .utf8
        )
        try? String(repeating: "enum Palette {}\n", count: 52).write(
            to: subModulesUI.appending(path: "syntax_palette.swift"),
            atomically: true,
            encoding: .utf8
        )
        try? "export const version = \"0.3.0\";\n".write(
            to: wsApp.appending(path: "release-notes.md"),
            atomically: true,
            encoding: .utf8
        )
        try? String(repeating: "key = \"value\"\n", count: 90).write(
            to: wsApp.appending(path: "workspace-config.toml"),
            atomically: true,
            encoding: .utf8
        )
        try? String(repeating: "fn check() -> bool { true }\n", count: 140).write(
            to: wsApp.appending(path: "transport_layer.rs"),
            atomically: true,
            encoding: .utf8
        )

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
            ModelOptionInfo(
                id: "anthropic/claude-sonnet-4",
                name: scene == .shellNarrow ? "Claude Sonnet 4.5 Extended" : "Claude Sonnet 4",
                description: nil,
                thoughtLevels: [],
                defaultThoughtLevelId: nil
            ),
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
            currentThoughtLevelId: scene == .shellNarrow ? "high" : "medium",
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
                state: (scene == .modelPopover || scene == .fileTreeMarkdown || scene == .shellNarrow) ? .ready : .running,
                pendingApprovals: [],
                pendingInboxCount: (scene == .fileTreeMarkdown || scene == .shellNarrow) ? 0 : 1,
                queuedUserTurns: (scene == .fileTreeMarkdown || scene == .shellNarrow) ? [] : [
                    QueuedUserTurnInfo(id: 101, text: L10n.string("showcase.queued.text"))
                ],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: richControls,
                activeTurn: (scene == .modelPopover || scene == .fileTreeMarkdown || scene == .shellNarrow) ? nil : 2,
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

        var extraWorkspaces: [WorkspaceOverviewInfo] = []
        var extraSessions: [SessionOverviewInfo] = []
        if scene == .shellScrolled {
            // Seed additional workspaces/sessions so the left sidebar overflows vertically
            // and clearly demonstrates native NSScrollPocket blur when scrolled.
            for idx in 1...6 {
                let wsId = "workspace-app/module-\(idx)"
                extraWorkspaces.append(
                    WorkspaceOverviewInfo(id: wsId, path: wsCheckout.path, role: .l3, parent: "workspace-app")
                )
                extraSessions.append(
                    SessionOverviewInfo(
                        sessionId: "sess-extra-\(idx)",
                        label: nil,
                        title: nil,
                        briefVersion: "v1",
                        role: .l3,
                        workspace: wsId,
                        cwd: wsCheckout.path,
                        engine: idx.isMultiple(of: 2) ? "claude" : "codex",
                        model: "gpt-5.4",
                        requestedModel: nil,
                        jobId: "job-extra-\(idx)",
                        taskId: "MOD-0\(idx)",
                        governanceWorkspace: "workspace-app",
                        parentSessionId: "sess-l2",
                        parentJobId: nil,
                        handoffOrigin: nil,
                        batchId: nil,
                        waitingReply: false,
                        protocol: ProtocolSessionOverviewInfo(
                            protocol: .codex,
                            state: idx == 1 ? .running : .ready,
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
                            engineSessionId: "ext-extra-\(idx)",
                            exit: nil
                        )
                    )
                )
            }
        }

        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "global", path: baseDir.path, role: .l1, parent: nil),
                WorkspaceOverviewInfo(id: "workspace-app", path: wsApp.path, role: .l2Interactive, parent: "global"),
                WorkspaceOverviewInfo(id: "workspace-app/checkout", path: wsCheckout.path, role: .l3, parent: "workspace-app"),
            ] + extraWorkspaces,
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
            sessions: [l1Overview, l2Overview, l3Dispatched, verifyOne, verifyTwo, l3Manual] + extraSessions,
            pendingDispatches: scene == .shellBrowse ? [] : [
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
            undeliveredReceipts: [],
            diagnostics: scene == .shellDiagnostics
                ? [
                    "config.watch": "Fallback polling active",
                    "mcp.transport": "Retrying local helper socket",
                ]
                : [:]
        )

        store.isLoading = false
        store.configLoadError = nil
        store.choices = HostChoicesInfo(profiles: ["general", "verify_cross"], engines: ["codex", "claude"])
        store.applyOverview(overview)
        store.expandedBatches.insert("sess-l2::batch-verify-01")

        if let l2Store = store.sessionStores["sess-l2"] {
            var timeline: [ChatTimelineItem]
            if scene == .fileTreeMarkdown {
                timeline = [
                    .user(id: UUID(), text: L10n.string("showcase.l2.user_prompt")),
                    .assistant(AssistantTurnModel(
                        turnId: 1,
                        blocks: [
                            .text(.init(itemId: 1, text: L10n.string("showcase.l2.assistant_reply"))),
                        ],
                        isStreaming: false,
                        status: .completed,
                        resolvedModel: "claude-sonnet-4",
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
            } else {
                timeline = [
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
            if scene == .shellScrolled {
                for extraTurn in 2...4 {
                    timeline.append(.user(id: UUID(), text: L10n.string("showcase.l2.user_prompt")))
                    timeline.append(.assistant(AssistantTurnModel(
                        turnId: UInt64(extraTurn),
                        blocks: [
                            .text(.init(itemId: UInt64(extraTurn * 10), text: L10n.string("showcase.l2.result"))),
                            .text(.init(itemId: UInt64(extraTurn * 10 + 1), text: L10n.string("showcase.l2.assistant_reply"))),
                        ],
                        isStreaming: false,
                        status: .completed,
                        resolvedModel: "gpt-5.4",
                        usage: nil
                    )))
                }
            }
            l2Store.timeline = timeline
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
        case .shellIncreasedContrast:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: true)
            // Keep a document selected in the list so the 1pt high-contrast selection stroke is visible
            // alongside folder (accent) and document (secondary) icons.
            await store.inspector.openFile(at: specFile, line: nil, preferredMode: .files)
        case .shellNarrow:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: true)
            store.inspector.expandDirectoryForShowcase(subDocs)
        case .shellBrowse:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: true)
            store.inspector.expandDirectoryForShowcase(subDocs)
            store.inspector.expandDirectoryForShowcase(subModules)
        case .fileTreeMarkdown:
            store.selectSession("sess-l2")
            if let session = store.activeSession {
                session.applyEvent(.planUpdated(turnId: 1, explanation: nil, entries: [
                    .init(content: L10n.string("showcase.plan.first"), status: .completed),
                    .init(content: L10n.string("showcase.plan.second"), status: .completed),
                    .init(content: L10n.string("showcase.plan.third"), status: .inProgress),
                    .init(content: L10n.string("showcase.plan.fourth"), status: .skipped),
                    .init(content: L10n.string("showcase.plan.fifth"), status: .pending),
                ]))
                session.planChecklistExpanded = true
            }
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: true)
            store.inspector.expandDirectoryForShowcase(subDocs)
            store.inspector.expandDirectoryForShowcase(subDocsArch)
            store.inspector.expandDirectoryForShowcase(subModules)
            store.inspector.expandDirectoryForShowcase(subModulesUI)
        case .shellScrolled, .shellInactive, .shellDiagnostics:
            store.selectSession("sess-l2")
            store.inspector.browseWorkspace(path: wsApp.path, displayName: "workspace-app", switchToFiles: false)
            await store.inspector.openFile(at: specFile, line: nil, preferredMode: .preview)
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
        case .l2, .modelPopover, .historyPopover, .settings, .settingsWorkspaces, .settingsTools, .settingsRouting, .settingsRoutingVerify, .stats:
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

    private static func makeShowcaseSettingsStore(
        tab: SettingsTab,
        expandCatalog: Bool = false,
        selectedProfileName: String? = nil
    ) -> SettingsStore {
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
            .init(id: "fast", candidates: [defaultCandidate], description: nil),
            .init(id: "general", candidates: [defaultCandidate, writingCandidate], description: nil),
            .init(id: "code", candidates: [codeCandidate, writingCandidate, defaultCandidate], description: nil),
            .init(id: "writing", candidates: [writingCandidate], description: nil),
            .init(id: "deep", candidates: [codeCandidate, writingCandidate], description: nil),
            .init(id: "verify", candidates: [writingCandidate, codeCandidate], description: nil),
            .init(
                id: "verify_light",
                candidates: [writingCandidate, defaultCandidate],
                description: L10n.string("showcase.route.verify_light_desc")
            ),
        ]
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        let codexThoughts: [ThoughtLevelOptionInfo] = [
            ThoughtLevelOptionInfo(id: "low", name: L10n.string("showcase.effort.low"), description: nil),
            ThoughtLevelOptionInfo(id: "medium", name: L10n.string("showcase.effort.medium"), description: nil),
            ThoughtLevelOptionInfo(id: "high", name: L10n.string("showcase.effort.high"), description: nil),
        ]
        let codexProThoughts: [ThoughtLevelOptionInfo] = codexThoughts + [
            ThoughtLevelOptionInfo(id: "xhigh", name: "XHigh", description: nil),
        ]
        let engineCatalog: [EngineCatalogEntryInfo] = [
            EngineCatalogEntryInfo(
                engine: "codex",
                models: [
                    ModelOptionInfo(
                        id: "gpt-5.4",
                        name: "GPT-5.4",
                        description: nil,
                        thoughtLevels: codexProThoughts,
                        defaultThoughtLevelId: "high"
                    ),
                    ModelOptionInfo(
                        id: "gpt-5.4-mini",
                        name: "GPT-5.4 Mini",
                        description: nil,
                        thoughtLevels: Array(codexThoughts.prefix(2)),
                        defaultThoughtLevelId: "medium"
                    ),
                    ModelOptionInfo(
                        id: "gpt-5.3-codex",
                        name: "GPT-5.3 Codex",
                        description: nil,
                        thoughtLevels: [],
                        defaultThoughtLevelId: nil
                    ),
                ],
                thoughtLevels: codexThoughts,
                updatedAtMs: nowMs - 480_000
            ),
            EngineCatalogEntryInfo(
                engine: "claude",
                models: [
                    ModelOptionInfo(
                        id: "claude-sonnet-4",
                        name: "Claude Sonnet 4",
                        description: nil,
                        thoughtLevels: codexThoughts,
                        defaultThoughtLevelId: "medium"
                    ),
                    ModelOptionInfo(
                        id: "claude-opus-4",
                        name: "Claude Opus 4",
                        description: nil,
                        thoughtLevels: Array(codexThoughts.suffix(2)),
                        defaultThoughtLevelId: "high"
                    ),
                ],
                thoughtLevels: codexThoughts,
                updatedAtMs: nowMs - 1_200_000
            ),
        ]
        store.seedOfflineShowcase(
            tab: tab,
            settings: settings,
            workspaces: workspaces,
            engines: engines,
            profiles: profiles,
            discovered: discovered,
            probeState: .found("/opt/homebrew/bin/codex"),
            engineCatalog: engineCatalog,
            expandedCatalogEngines: expandCatalog ? ["codex"] : []
        )
        let targetProfile = selectedProfileName ?? "code"
        store.selectedProfileId = store.profiles.first { $0.name == targetProfile }?.id
        return store
    }

    private static func makeShowcaseStatsStore() -> StatsStore {
        let workspaces = ["example-app", "example-docs"]
        let hosts = ["workstation", "archive"]
        let store = StatsStore(host: nil, knownWorkspaces: workspaces)

        func metrics(
            runs: UInt64, deliveries: UInt64, passed: UInt64, rework: UInt64, defects: UInt64,
            failures: UInt64, envIssues: UInt64, input: UInt64, output: UInt64, cache: UInt64,
            cost: Double, median: Double, p90: UInt64
        ) -> StatsMetricsInfo {
            let decided = Double(passed + rework)
            return StatsMetricsInfo(
                totalRuns: runs,
                deliveries: deliveries,
                verifyPassed: passed,
                verifyRework: rework,
                reworkRate: Double(rework) / decided,
                techBugReworkRate: Double(defects) / decided,
                reasonCodes: [:],
                failures: failures,
                envIssues: envIssues,
                meanDurationSec: median * 1.3,
                medianDurationSec: median,
                p90DurationSec: p90,
                tokens: StatsTokenTotalsInfo(
                    input: String(input), output: String(output), cacheRead: String(cache),
                    cacheWrite: "0", reasoning: String(output / 10)
                ),
                cacheHitRate: Double(cache) / Double(cache + input),
                cost: StatsCostTotalsInfo(actualUsd: cost, estimatedUsd: 0, actualSamples: runs, estimatedSamples: 0)
            )
        }

        let overall = metrics(
            runs: 212, deliveries: 100, passed: 90, rework: 17, defects: 13, failures: 4, envIssues: 2,
            input: 410_000_000, output: 62_000_000, cache: 8_850_000_000, cost: 3_264, median: 372, p90: 1_120
        )
        let familyA = metrics(
            runs: 152, deliveries: 64, passed: 73, rework: 12, defects: 10, failures: 3, envIssues: 1,
            input: 270_000_000, output: 40_000_000, cache: 6_600_000_000, cost: 2_528, median: 420, p90: 1_200
        )
        let primary = metrics(
            runs: 147, deliveries: 62, passed: 70, rework: 12, defects: 10, failures: 3, envIssues: 1,
            input: 258_000_000, output: 37_000_000, cache: 6_548_000_000, cost: 2_483, median: 436, p90: 1_200
        )
        let preview = metrics(
            runs: 5, deliveries: 2, passed: 3, rework: 0, defects: 0, failures: 0, envIssues: 0,
            input: 12_000_000, output: 3_000_000, cache: 52_000_000, cost: 45, median: 85, p90: 184
        )
        let familyB = metrics(
            runs: 37, deliveries: 20, passed: 13, rework: 3, defects: 2, failures: 1, envIssues: 1,
            input: 86_000_000, output: 15_000_000, cache: 1_700_000_000, cost: 567, median: 355, p90: 920
        )
        let familyC = metrics(
            runs: 23, deliveries: 16, passed: 4, rework: 2, defects: 1, failures: 0, envIssues: 0,
            input: 54_000_000, output: 7_000_000, cache: 550_000_000, cost: 169, median: 45, p90: 204
        )
        let models = [
            StatsModelStatsInfo(name: "alpha-main", isTrial: false, metrics: primary),
            StatsModelStatsInfo(name: "alpha-preview", isTrial: true, metrics: preview),
            StatsModelStatsInfo(name: "beta-pro", isTrial: false, metrics: familyB),
            StatsModelStatsInfo(name: "gamma-fast", isTrial: false, metrics: familyC),
        ]
        let runs: [(String, String?, Int, EventKindInfo, String, UInt64)] = [
            ("DOCS-01", nil, 3, .failed, "fast", 45),
            ("CORE-04", "v1", 0, .delivered, "general", 3_900),
            ("UI-02", "v1", 0, .verifyRework, "general", 962),
            ("ANL-MAC-05A-3", "v1", 2, .needsHuman, "code", 585),
            ("UI-02", "v2", 1, .verifyPassed, "general", 738),
        ]
        let recentRuns = runs.enumerated().map { index, run in
            let (task, version, model, event, profile, duration) = run
            return StatsRunInfo(
                workspace: workspaces[index % workspaces.count],
                host: hosts[index % hosts.count],
                taskId: task,
                jobId: "sample-job-\(index)",
                briefVersion: version,
                eventId: "sample-event-\(index)",
                ts: "2026-12-19T04:0\(index):00Z",
                latestEvent: event,
                engine: "example",
                model: models[model].name,
                modelFamily: nil,
                profile: profile,
                durationSec: duration,
                reasonCode: nil,
                usage: nil,
                summary: nil
            )
        }
        let quality: [(String, String, UInt64, UInt64, UInt64)] = [
            ("Alpha", "alpha-main", 64, 12, 10),
            ("Alpha", "alpha-preview", 5, 0, 0),
            ("Beta", "beta-pro", 17, 3, 2),
            ("Gamma", "gamma-fast", 4, 2, 1),
        ]
        let report = StatsReportInfo(
            overall: overall,
            byModelFamily: [
                StatsFamilyStatsInfo(name: "Alpha", metrics: familyA, models: Array(models[0...1])),
                StatsFamilyStatsInfo(name: "Beta", metrics: familyB, models: [models[2]]),
                StatsFamilyStatsInfo(name: "Gamma", metrics: familyC, models: [models[3]]),
            ],
            byModel: models,
            byEngine: [
                StatsGroupStatsInfo(name: "Tool A", metrics: familyA),
                StatsGroupStatsInfo(name: "Tool B", metrics: familyB),
                StatsGroupStatsInfo(name: "Tool C", metrics: familyC),
            ],
            byProfile: [
                StatsGroupStatsInfo(name: "general", metrics: familyA),
                StatsGroupStatsInfo(name: "code", metrics: familyB),
                StatsGroupStatsInfo(name: "fast", metrics: familyC),
            ],
            byWorkspace: [StatsGroupStatsInfo(name: workspaces[0], metrics: overall)],
            runs: recentRuns,
            l3AttributedQuality: quality.map { family, model, passed, rework, defects in
                let decided = Double(passed + rework)
                return StatsAttributedQualityInfo(
                    modelFamily: family, model: model, verifyPassed: passed, verifyRework: rework, techBug: defects,
                    reworkRate: Double(rework) / decided, techBugReworkRate: Double(defects) / decided
                )
            }
        )

        store.seedOfflineShowcase(report: report, workspaces: workspaces, hosts: hosts)
        return store
    }
}
