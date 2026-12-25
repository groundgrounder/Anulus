#if DEBUG
import AnulusCore
import AppKit
import CoreGraphics
import Foundation
import ScreenCaptureKit
import SwiftUI

/// Loads development-only showcase copy from `apps/macos/DebugShowcase.json` so
/// production `Localizable.xcstrings` and Release bundles contain zero `showcase.*` keys.
private enum DebugShowcaseStrings {
    private final class Cache: @unchecked Sendable {
        let lock = NSLock()
        var loaded = false
        var table: [String: [String: String]] = [:]
    }

    private static let cache = Cache()

    static func string(_ key: String) -> String {
        let language = L10n.activeLanguage
        let entries = loadTable()
        if let entry = entries[key] {
            return entry[language] ?? entry["en"] ?? key
        }
        return key
    }

    private static func loadTable() -> [String: [String: String]] {
        cache.lock.lock()
        if cache.loaded {
            let existing = cache.table
            cache.lock.unlock()
            return existing
        }
        cache.lock.unlock()

        let decoded: [String: [String: String]] = discoverURL()
            .flatMap { try? Data(contentsOf: $0) }
            .flatMap { try? JSONDecoder().decode([String: [String: String]].self, from: $0) }
            ?? [:]

        cache.lock.lock()
        cache.table = decoded
        cache.loaded = true
        cache.lock.unlock()
        return decoded
    }

    private static func discoverURL() -> URL? {
        let fm = FileManager.default
        var candidates: [URL] = []
        if let bundled = Bundle.main.url(forResource: "DebugShowcase", withExtension: "json") {
            candidates.append(bundled)
        }
        let sourceDir = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // AnulusUI
            .deletingLastPathComponent() // Sources
            .deletingLastPathComponent() // macos
        candidates.append(sourceDir.appending(path: "DebugShowcase.json"))

        let cwd = URL(fileURLWithPath: fm.currentDirectoryPath)
        candidates.append(cwd.appending(path: "apps/macos/DebugShowcase.json"))
        candidates.append(cwd.appending(path: "DebugShowcase.json"))

        if let execURL = Bundle.main.executableURL {
            var dir = execURL.deletingLastPathComponent()
            for _ in 0..<6 {
                candidates.append(dir.appending(path: "DebugShowcase.json"))
                candidates.append(dir.appending(path: "apps/macos/DebugShowcase.json"))
                dir.deleteLastPathComponent()
            }
        }
        return candidates.first { fm.fileExists(atPath: $0.path) }
    }
}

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

        if let statsSection = statsSectionForScene(store.launchOptions.inspectScene) {
            window.orderOut(nil)
            let seeded = makeShowcaseStatsStore(section: statsSection)
            store.openStatsWindow(section: statsSection, seeded: seeded)
            defer { store.closeStatsWindow() }
            if let explicitSize = store.launchOptions.windowSize,
               let statsWindow = store.statsWindow {
                statsWindow.setContentSize(explicitSize)
            }
            try await Task.sleep(for: .milliseconds(750))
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
            if let explicitSize = store.launchOptions.windowSize,
               let settingsWindow = store.settingsWindow {
                settingsWindow.setContentSize(explicitSize)
            }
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
            case .newSessionSheet:
                let workspace = store.overview.workspaces.first { $0.id == "workspace-app" }
                store.presentNewSessionSheet(for: workspace)
                let deadline = ContinuousClock.now + .seconds(2)
                while window.attachedSheet == nil && ContinuousClock.now < deadline {
                    try await Task.sleep(for: .milliseconds(25))
                }
                try await Task.sleep(for: .milliseconds(450))
                window.attachedSheet?.makeFirstResponder(nil)
                try await Task.sleep(for: .milliseconds(150))
            case .l2, .verify, .editorConflict, .settings, .settingsWorkspaces, .settingsTools, .settingsRouting, .settingsRoutingVerify, .stats, .statsUsage, .statsQuality, .statsRhythm, .statsRuns, .shellBrowse, .shellIncreasedContrast, .shellNarrow, .shellInactive, .shellDiagnostics, .fileTreeMarkdown, .userInput:
                break
            }
        }

        try await captureWindowComposite(window: window, to: outputPath)
        if let activeID = store.activeSheet?.id {
            store.dismissSheet(id: activeID)
            let deadline = ContinuousClock.now + .seconds(1)
            while window.attachedSheet != nil && ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(25))
            }
        }
    }

    private static func statsSectionForScene(_ scene: SnapshotScenePreset?) -> StatsSection? {
        switch scene {
        case .stats: return .overview
        case .statsUsage: return .usage
        case .statsQuality: return .quality
        case .statsRhythm: return .rhythm
        case .statsRuns: return .runs
        default: return nil
        }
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
    private static func captureWindowComposite(window: NSWindow, to outputPath: String) async throws {
        let content = try await SCShareableContent.currentProcess
        let baseID = CGWindowID(window.windowNumber)
        guard let baseWindow = content.windows.first(where: { $0.windowID == baseID }) else {
            throw CocoaError(.fileWriteUnknown)
        }

        let finalImage = try await captureSingleSCWindow(baseWindow)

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
        let baseMarkdown = DebugShowcaseStrings.string("showcase.doc.markdown")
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
        try? "export const version = \"0.4.0\";\n".write(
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
        try? "[package]\nname = \"anulus-core\"\nversion = \"0.4.0\"\n"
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
            ThoughtLevelOptionInfo(id: "low", name: DebugShowcaseStrings.string("showcase.effort.low"), description: nil),
            ThoughtLevelOptionInfo(id: "medium", name: DebugShowcaseStrings.string("showcase.effort.medium"), description: nil),
            ThoughtLevelOptionInfo(id: "high", name: DebugShowcaseStrings.string("showcase.effort.high"), description: nil),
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
            label: DebugShowcaseStrings.string("showcase.session.l1"),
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
            title: DebugShowcaseStrings.string("showcase.session.l2"),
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
                state: {
                    if scene == .userInput { return .awaitingApproval }
                    if scene == .modelPopover || scene == .fileTreeMarkdown || scene == .shellNarrow { return .ready }
                    return .running
                }(),
                pendingApprovals: [],
                pendingInboxCount: (scene == .fileTreeMarkdown || scene == .shellNarrow || scene == .userInput) ? 0 : 1,
                queuedUserTurns: (scene == .fileTreeMarkdown || scene == .shellNarrow || scene == .userInput) ? [] : [
                    QueuedUserTurnInfo(id: 101, text: DebugShowcaseStrings.string("showcase.queued.text"))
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
            title: DebugShowcaseStrings.string("showcase.session.verify_a"),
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
            title: DebugShowcaseStrings.string("showcase.session.verify_b"),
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
            label: DebugShowcaseStrings.string("showcase.session.l3_manual"),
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
                    title: DebugShowcaseStrings.string("showcase.task.done"),
                    derived: DerivedTaskStateInfo(status: .completed, awaitingApproval: false, currentBriefVersion: 3, nextBriefVersion: 4, pendingVerifyVersion: nil),
                    project: "alpha",
                    planPath: "alpha/plan.yaml",
                    planLine: 2
                ),
                TaskOverviewInfo(
                    workspace: "workspace-app",
                    taskId: "UI-02",
                    title: DebugShowcaseStrings.string("showcase.task.signoff"),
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
            if scene == .userInput {
                let resolvedRequest = UserInputRequestInfo(
                    id: 901,
                    turnId: 1,
                    itemId: nil,
                    title: DebugShowcaseStrings.string("showcase.input.resolved_title"),
                    fields: []
                )
                let pendingRequest = UserInputRequestInfo(
                    id: 902,
                    turnId: 1,
                    itemId: nil,
                    title: DebugShowcaseStrings.string("showcase.input.pending_title"),
                    fields: [
                        UserInputFieldInfo(
                            id: "env",
                            header: DebugShowcaseStrings.string("showcase.input.q_env_header"),
                            label: DebugShowcaseStrings.string("showcase.input.q_env_label"),
                            description: DebugShowcaseStrings.string("showcase.input.q_env_desc"),
                            kind: .singleSelect,
                            required: true,
                            allowOther: true,
                            isSecret: false,
                            options: [
                                UserInputOptionInfo(
                                    value: "staging",
                                    label: DebugShowcaseStrings.string("showcase.input.opt_staging"),
                                    description: DebugShowcaseStrings.string("showcase.input.opt_staging_desc")
                                ),
                                UserInputOptionInfo(
                                    value: "prod",
                                    label: DebugShowcaseStrings.string("showcase.input.opt_prod"),
                                    description: DebugShowcaseStrings.string("showcase.input.opt_prod_desc")
                                ),
                            ],
                            defaultValues: ["staging"],
                            defaultBool: nil,
                            minItems: nil,
                            maxItems: nil
                        ),
                        UserInputFieldInfo(
                            id: "checks",
                            header: DebugShowcaseStrings.string("showcase.input.q_checks_header"),
                            label: DebugShowcaseStrings.string("showcase.input.q_checks_label"),
                            description: nil,
                            kind: .multiSelect,
                            required: true,
                            allowOther: false,
                            isSecret: false,
                            options: [
                                UserInputOptionInfo(value: "unit", label: DebugShowcaseStrings.string("showcase.input.opt_unit"), description: nil),
                                UserInputOptionInfo(value: "smoke", label: DebugShowcaseStrings.string("showcase.input.opt_smoke"), description: nil),
                                UserInputOptionInfo(value: "audit", label: DebugShowcaseStrings.string("showcase.input.opt_audit"), description: nil),
                            ],
                            defaultValues: ["unit"],
                            defaultBool: nil,
                            minItems: 1,
                            maxItems: 2
                        ),
                        UserInputFieldInfo(
                            id: "gradual",
                            header: DebugShowcaseStrings.string("showcase.input.q_confirm_header"),
                            label: DebugShowcaseStrings.string("showcase.input.q_confirm_label"),
                            description: nil,
                            kind: .boolean,
                            required: true,
                            allowOther: false,
                            isSecret: false,
                            options: [],
                            defaultValues: [],
                            defaultBool: true,
                            minItems: nil,
                            maxItems: nil
                        ),
                        UserInputFieldInfo(
                            id: "passphrase",
                            header: DebugShowcaseStrings.string("showcase.input.q_token_header"),
                            label: DebugShowcaseStrings.string("showcase.input.q_token_label"),
                            description: DebugShowcaseStrings.string("showcase.input.q_token_desc"),
                            kind: .text,
                            required: true,
                            allowOther: false,
                            isSecret: true,
                            options: [],
                            defaultValues: [],
                            defaultBool: nil,
                            minItems: nil,
                            maxItems: nil
                        ),
                    ]
                )
                l2Store.userInputDrafts[pendingRequest.id] = UserInputFormDraft(request: pendingRequest)
                timeline = [
                    .user(id: UUID(), text: DebugShowcaseStrings.string("showcase.l2.user_prompt")),
                    .assistant(AssistantTurnModel(
                        turnId: 1,
                        blocks: [
                            .userInput(UserInputRowModel(
                                request: resolvedRequest,
                                disposition: .submitted,
                                resolvedSummary: DebugShowcaseStrings.string("showcase.input.resolved_summary")
                            )),
                            .userInput(UserInputRowModel(request: pendingRequest)),
                        ],
                        isStreaming: true,
                        status: .completed,
                        resolvedModel: "gpt-5.4",
                        usage: nil
                    )),
                ]
            } else if scene == .fileTreeMarkdown {
                timeline = [
                    .user(id: UUID(), text: DebugShowcaseStrings.string("showcase.l2.user_prompt")),
                    .assistant(AssistantTurnModel(
                        turnId: 1,
                        blocks: [
                            .text(.init(itemId: 1, text: DebugShowcaseStrings.string("showcase.l2.assistant_reply"))),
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
                        text: "[ANULUS OUTCOME] job=job-01 role=VERIFY task=CORE-01 brief=v3 status=passed | \(DebugShowcaseStrings.string("showcase.gov.summary"))",
                        expanded: false
                    ),
                    .user(id: UUID(), text: DebugShowcaseStrings.string("showcase.l2.user_prompt")),
                    .assistant(AssistantTurnModel(
                        turnId: 1,
                        blocks: [
                            .traceGroup(.init(steps: [
                                .thought(.init(itemId: 1, text: DebugShowcaseStrings.string("showcase.l2.thought"))),
                                .tool(.init(itemId: 2, title: "read_file bus_transport.rs", kind: "read", status: "completed"))
                            ], isActive: false)),
                            .text(.init(itemId: 3, text: DebugShowcaseStrings.string("showcase.l2.update"))),
                            .subagent(.init(tool: .init(
                                itemId: 4, title: "spawn_agent", status: "completed",
                                output: DebugShowcaseStrings.string("showcase.agent.output"), expanded: true
                            ), subagent: .init(
                                action: "spawn", role: DebugShowcaseStrings.string("showcase.agent.role"), agentType: "research",
                                agentId: nil, prompt: DebugShowcaseStrings.string("showcase.agent.prompt"), agentStatus: nil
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
                                ? DebugShowcaseStrings.string("showcase.l2.result")
                                : DebugShowcaseStrings.string("showcase.l2.assistant_reply"))),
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
                    timeline.append(.user(id: UUID(), text: DebugShowcaseStrings.string("showcase.l2.user_prompt")))
                    timeline.append(.assistant(AssistantTurnModel(
                        turnId: UInt64(extraTurn),
                        blocks: [
                            .text(.init(itemId: UInt64(extraTurn * 10), text: DebugShowcaseStrings.string("showcase.l2.result"))),
                            .text(.init(itemId: UInt64(extraTurn * 10 + 1), text: DebugShowcaseStrings.string("showcase.l2.assistant_reply"))),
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
                        .text(.init(itemId: 13, text: DebugShowcaseStrings.string("showcase.verify.reply"))),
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
                title: DebugShowcaseStrings.string("showcase.session.l2"),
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
                title: DebugShowcaseStrings.string("showcase.history.second"),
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
                    .init(content: DebugShowcaseStrings.string("showcase.plan.first"), status: .completed),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.second"), status: .completed),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.third"), status: .inProgress),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.fourth"), status: .skipped),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.fifth"), status: .pending),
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
        case .l2, .modelPopover, .historyPopover, .settings, .settingsWorkspaces, .settingsTools, .settingsRouting, .settingsRoutingVerify, .stats, .statsUsage, .statsQuality, .statsRhythm, .statsRuns, .newSessionSheet, .userInput:
            store.selectSession("sess-l2")
            if scene == .l2, let session = store.activeSession {
                session.applyEvent(.planUpdated(turnId: 1, explanation: nil, entries: [
                    .init(content: DebugShowcaseStrings.string("showcase.plan.first"), status: .completed),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.second"), status: .completed),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.third"), status: .inProgress),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.fourth"), status: .skipped),
                    .init(content: DebugShowcaseStrings.string("showcase.plan.fifth"), status: .pending)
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
            skipAutoVerify: false,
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
            .init(id: "analysis", candidates: [codeCandidate, writingCandidate], description: nil),
            .init(id: "verify", candidates: [writingCandidate, codeCandidate], description: nil),
            .init(
                id: "verify_light",
                candidates: [writingCandidate, defaultCandidate],
                description: DebugShowcaseStrings.string("showcase.route.verify_light_desc")
            ),
        ]
        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        let codexThoughts: [ThoughtLevelOptionInfo] = [
            ThoughtLevelOptionInfo(id: "low", name: DebugShowcaseStrings.string("showcase.effort.low"), description: nil),
            ThoughtLevelOptionInfo(id: "medium", name: DebugShowcaseStrings.string("showcase.effort.medium"), description: nil),
            ThoughtLevelOptionInfo(id: "high", name: DebugShowcaseStrings.string("showcase.effort.high"), description: nil),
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
            expandedCatalogEngines: expandCatalog ? ["codex"] : [],
            connectionProbeStateByEngineId: expandCatalog
                ? [
                    "codex": .succeeded(
                        ProtocolProbeInfo(
                            protocol: .codex,
                            serverName: "codex-app-server",
                            serverVersion: "0.25.0",
                            serverTitle: "Codex",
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
                            authMethods: []
                        )
                    ),
                ]
                : [:]
        )
        let targetProfile = selectedProfileName ?? "code"
        store.selectedProfileId = store.profiles.first { $0.name == targetProfile }?.id
        return store
    }

    private static func makeShowcaseStatsReport() -> (report: StatsReportInfo, workspaces: [String], hosts: [String]) {
        let workspaces = ["example-app", "example-docs", "example-sdk"]
        let hosts = ["workstation-a", "workstation-b", "build-node"]

        struct ModelProfile {
            let name: String
            let family: String
            let engine: String
            let cacheReadRatio: Double
            let inputRatio: Double
            let cacheWriteRatio: Double
            let reasoningOfOutput: Double
        }

        let catalog: [ModelProfile] = [
            // 0: alpha-pro
            .init(name: "alpha-pro", family: "Alpha", engine: "tool-a", cacheReadRatio: 0.905, inputRatio: 0.055, cacheWriteRatio: 0.025, reasoningOfOutput: 0.34),
            // 1: beta-sonnet
            .init(name: "beta-sonnet", family: "Beta", engine: "tool-b", cacheReadRatio: 0.885, inputRatio: 0.068, cacheWriteRatio: 0.030, reasoningOfOutput: 0.30),
            // 2: gamma-fast
            .init(name: "gamma-fast", family: "Gamma", engine: "tool-c", cacheReadRatio: 0.820, inputRatio: 0.115, cacheWriteRatio: 0.040, reasoningOfOutput: 0.28),
            // 3: beta-opus
            .init(name: "beta-opus", family: "Beta", engine: "tool-b", cacheReadRatio: 0.870, inputRatio: 0.075, cacheWriteRatio: 0.035, reasoningOfOutput: 0.42),
            // 4: alpha-mini (trial: < 5 runs)
            .init(name: "alpha-mini", family: "Alpha", engine: "tool-a", cacheReadRatio: 0.845, inputRatio: 0.095, cacheWriteRatio: 0.035, reasoningOfOutput: 0.25),
        ]

        struct SeedSpec {
            let dayOffset: Int
            let hour: Int
            let minute: Int
            let workspaceIdx: Int
            let hostIdx: Int
            let taskId: String
            let briefVersion: String?
            let event: EventKindInfo
            let role: RoleInfo
            let reason: ReasonCodeInfo?
            let modelIdx: Int
            let profile: String?
            let duration: UInt64
            let tokensK: UInt64
            let costUsd: Double
            let estimated: Bool
            let summary: String?
        }

        // Single source of truth: 49 dispatched runs and 4 interactive turns across 11 days, 3 workspaces, 3 hosts, 3 families, 5 models.
        // Every verification run pairs with a prior L3 delivery (same workspace, taskId, briefVersion) using a different family.
        let specs: [SeedSpec] = [
            // Day 0
            .init(dayOffset: 0, hour: 9, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-101", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 310, tokensK: 82_000, costUsd: 26.4, estimated: false, summary: "Implemented state synchronization and unit coverage for workspace routing."),
            .init(dayOffset: 0, hour: 10, minute: 40, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-101", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 195, tokensK: 48_000, costUsd: 14.2, estimated: false, summary: "Independent check passed across all 12 assertions."),
            .init(dayOffset: 0, hour: 14, minute: 20, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-204", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 142, tokensK: 28_000, costUsd: 4.8, estimated: true, summary: "Updated bilingual command reference tables."),
            .init(dayOffset: 0, hour: 15, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-204", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 130, tokensK: 26_000, costUsd: 7.4, estimated: false, summary: "Confirmed bilingual command shortcuts and markdown table alignment."),

            // Day 1
            .init(dayOffset: 1, hour: 11, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v1", event: .gapBlocked, role: .l3, reason: .specGap, modelIdx: 0, profile: "code", duration: 185, tokensK: 34_000, costUsd: 10.5, estimated: false, summary: "Requested clarification on empty-state fallback metrics."),
            .init(dayOffset: 1, hour: 15, minute: 35, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 360, tokensK: 96_000, costUsd: 31.2, estimated: false, summary: "Completed two-column layout and native sidebar metrics."),
            .init(dayOffset: 1, hour: 16, minute: 50, workspaceIdx: 0, hostIdx: 1, taskId: "UI-305", briefVersion: "v2", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 1, profile: "verify", duration: 215, tokensK: 52_000, costUsd: 15.8, estimated: false, summary: "Detected clipped label width at minimum window width."),
            .init(dayOffset: 1, hour: 21, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v3", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 295, tokensK: 74_000, costUsd: 24.1, estimated: false, summary: "Adjusted column proportions and added width regression tests."),
            .init(dayOffset: 1, hour: 22, minute: 45, workspaceIdx: 0, hostIdx: 0, taskId: "UI-305", briefVersion: "v3", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 180, tokensK: 42_000, costUsd: 12.6, estimated: false, summary: "Verified layout bounds and high-contrast borders."),

            // Day 2
            .init(dayOffset: 2, hour: 9, minute: 30, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-112", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 540, tokensK: 135_000, costUsd: 54.0, estimated: false, summary: "Refactored transport framing with bounded retries."),
            .init(dayOffset: 2, hour: 13, minute: 15, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-112", briefVersion: "v1", event: .needsHuman, role: .verify, reason: .humanGate, modelIdx: 0, profile: "verify", duration: 260, tokensK: 61_000, costUsd: 19.4, estimated: false, summary: "Automated checks passed; device latency check pending sign-off."),
            .init(dayOffset: 2, hour: 22, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-209", briefVersion: "v1", event: .handoffDelivered, role: .l2Handoff, reason: .ok, modelIdx: 1, profile: "general", duration: 210, tokensK: 46_000, costUsd: 13.5, estimated: false, summary: "Synchronized changelog entries across release tracks."),

            // Day 3
            .init(dayOffset: 3, hour: 10, minute: 5, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-108", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 245, tokensK: 68_000, costUsd: 21.0, estimated: false, summary: "Added local timezone trend bucketing with DST safety."),
            .init(dayOffset: 3, hour: 11, minute: 40, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-108", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 190, tokensK: 49_000, costUsd: 15.1, estimated: false, summary: "All timezone and streak boundary tests passed."),
            .init(dayOffset: 3, hour: 19, minute: 40, workspaceIdx: 0, hostIdx: 1, taskId: "UI-310", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 124, tokensK: 29_000, costUsd: 5.8, estimated: false, summary: "Added compact number formatting for token badge labels."),
            .init(dayOffset: 3, hour: 23, minute: 15, workspaceIdx: 0, hostIdx: 1, taskId: "UI-310", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 148, tokensK: 34_000, costUsd: 9.8, estimated: false, summary: "Confirmed formatting thresholds across thousand, million, and billion scales."),

            // Day 4
            .init(dayOffset: 4, hour: 1, minute: 20, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-115", briefVersion: "v1", event: .failed, role: .l3, reason: .envIssue, modelIdx: 2, profile: "fast", duration: 72, tokensK: 14_000, costUsd: 2.6, estimated: true, summary: "Transient sandbox timeout during integration harness startup."),
            .init(dayOffset: 4, hour: 11, minute: 30, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-115", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 220, tokensK: 64_000, costUsd: 19.2, estimated: false, summary: "Stabilized integration socket teardown and retry backoff."),
            .init(dayOffset: 4, hour: 15, minute: 5, workspaceIdx: 2, hostIdx: 1, taskId: "SDK-115", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 175, tokensK: 43_000, costUsd: 13.8, estimated: false, summary: "Clean pass with zero lingering child processes."),

            // Day 5
            .init(dayOffset: 5, hour: 10, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 138, tokensK: 31_000, costUsd: 6.4, estimated: false, summary: "Polished dark-mode chart gridlines and capsule indicators."),
            .init(dayOffset: 5, hour: 14, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 1, profile: "verify", duration: 165, tokensK: 39_000, costUsd: 11.4, estimated: false, summary: "Detected missing minimum arc angle on sub-1% donut sectors."),
            .init(dayOffset: 5, hour: 18, minute: 20, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 4, profile: "fast", duration: 130, tokensK: 30_000, costUsd: 6.1, estimated: false, summary: "Enforced minimum visual sector arc while preserving exact legend shares."),
            .init(dayOffset: 5, hour: 20, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "UI-312", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 152, tokensK: 36_000, costUsd: 10.6, estimated: false, summary: "All five donut sectors rendered cleanly in light and dark palettes."),

            // Day 6
            .init(dayOffset: 6, hour: 10, minute: 40, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 158, tokensK: 35_000, costUsd: 5.9, estimated: true, summary: "Documented export schema for JSON, CSV, and Markdown."),
            .init(dayOffset: 6, hour: 13, minute: 15, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .techBug, modelIdx: 0, profile: "verify", duration: 188, tokensK: 44_000, costUsd: 14.0, estimated: false, summary: "Corrected column header ordering in CSV sample."),
            .init(dayOffset: 6, hour: 16, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v2", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 146, tokensK: 33_000, costUsd: 5.5, estimated: true, summary: "Aligned CSV header columns with exporter output order."),
            .init(dayOffset: 6, hour: 21, minute: 45, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-214", briefVersion: "v2", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 164, tokensK: 38_000, costUsd: 12.1, estimated: false, summary: "Verified CSV header parity across sample fixtures."),

            // Day 7
            .init(dayOffset: 7, hour: 9, minute: 30, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-119", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 380, tokensK: 108_000, costUsd: 35.4, estimated: false, summary: "Implemented four-quadrant efficiency aggregation over L3 receipts."),
            .init(dayOffset: 7, hour: 11, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-119", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 205, tokensK: 54_000, costUsd: 16.4, estimated: false, summary: "Confirmed deterministic median lines and quadrant labels."),
            .init(dayOffset: 7, hour: 14, minute: 15, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-219", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 2, profile: "fast", duration: 148, tokensK: 32_000, costUsd: 5.3, estimated: true, summary: "Added workspace routing examples for multi-repo setups."),
            .init(dayOffset: 7, hour: 16, minute: 10, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-219", briefVersion: "v1", event: .verifyRework, role: .verify, reason: .specGap, modelIdx: 1, profile: "verify", duration: 156, tokensK: 37_000, costUsd: 10.9, estimated: false, summary: "Clarified optional fallback order for verify profiles."),
            .init(dayOffset: 7, hour: 17, minute: 20, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-121", briefVersion: "v1", event: .externalBlocked, role: .l3, reason: .externalDep, modelIdx: 2, profile: "general", duration: 96, tokensK: 19_000, costUsd: 3.4, estimated: true, summary: "Waiting on upstream package mirror update."),

            // Day 8
            .init(dayOffset: 8, hour: 10, minute: 15, workspaceIdx: 0, hostIdx: 0, taskId: "UI-318", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 232, tokensK: 72_000, costUsd: 22.8, estimated: false, summary: "Added menu bar Statistics command group with five module shortcuts."),
            .init(dayOffset: 8, hour: 13, minute: 40, workspaceIdx: 0, hostIdx: 1, taskId: "UI-318", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 178, tokensK: 47_000, costUsd: 14.9, estimated: false, summary: "Verified single-window reuse and shortcut bindings."),
            .init(dayOffset: 8, hour: 17, minute: 10, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-123", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 505, tokensK: 124_000, costUsd: 49.5, estimated: false, summary: "Hardened incremental ledger deduplication across synced hosts."),
            .init(dayOffset: 8, hour: 19, minute: 25, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-123", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 0, profile: "verify", duration: 212, tokensK: 53_000, costUsd: 16.8, estimated: false, summary: "Verified deterministic event ordering across multi-host shards."),
            .init(dayOffset: 8, hour: 22, minute: 35, workspaceIdx: 0, hostIdx: 0, taskId: "UI-319", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 3, profile: "deep", duration: 485, tokensK: 118_000, costUsd: 48.2, estimated: false, summary: "Built activity rhythm charts for hourly and weekday buckets."),

            // Day 9
            .init(dayOffset: 9, hour: 2, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "UI-319", briefVersion: "v1", event: .needsHuman, role: .verify, reason: .humanGate, modelIdx: 0, profile: "verify", duration: 240, tokensK: 58_000, costUsd: 18.6, estimated: false, summary: "Automated checks green; visual inspection pending on Retina display."),
            .init(dayOffset: 9, hour: 11, minute: 20, workspaceIdx: 1, hostIdx: 1, taskId: "DOCS-221", briefVersion: "v1", event: .handoffDelivered, role: .l2Handoff, reason: .ok, modelIdx: 1, profile: "general", duration: 190, tokensK: 41_000, costUsd: 12.1, estimated: false, summary: "Synced localization catalog across desktop modules."),
            .init(dayOffset: 9, hour: 14, minute: 10, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-124", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 215, tokensK: 62_000, costUsd: 18.8, estimated: false, summary: "Isolated model efficiency metrics by family and L3 role."),
            .init(dayOffset: 9, hour: 16, minute: 25, workspaceIdx: 0, hostIdx: 0, taskId: "CORE-124", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 2, profile: "verify", duration: 144, tokensK: 31_000, costUsd: 5.2, estimated: true, summary: "Confirmed cross-family isolation and verify-only omission."),
            .init(dayOffset: 9, hour: 19, minute: 55, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-125", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 335, tokensK: 89_000, costUsd: 29.1, estimated: false, summary: "Hardened export streaming and UTF-8 escaping."),

            // Day 10
            .init(dayOffset: 10, hour: 8, minute: 50, workspaceIdx: 2, hostIdx: 2, taskId: "SDK-125", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 1, profile: "verify", duration: 196, tokensK: 51_000, costUsd: 15.2, estimated: false, summary: "Verified JSON, CSV, and Markdown parity."),
            .init(dayOffset: 10, hour: 10, minute: 45, workspaceIdx: 0, hostIdx: 1, taskId: "CORE-128", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 1, profile: "code", duration: 228, tokensK: 66_000, costUsd: 20.4, estimated: false, summary: "Reconciled KPI rework totals with unlinked verification receipts."),
            .init(dayOffset: 10, hour: 12, minute: 30, workspaceIdx: 0, hostIdx: 1, taskId: "CORE-128", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 230, tokensK: 56_000, costUsd: 23.6, estimated: false, summary: "Confirmed tech rework counts match rate across partial attribution."),
            .init(dayOffset: 10, hour: 14, minute: 15, workspaceIdx: 1, hostIdx: 0, taskId: "DOCS-226", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 325, tokensK: 84_000, costUsd: 27.6, estimated: false, summary: "Published bilingual copy lint checklist for desktop charts."),
            .init(dayOffset: 10, hour: 15, minute: 50, workspaceIdx: 1, hostIdx: 0, taskId: "DOCS-226", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 248, tokensK: 60_000, costUsd: 25.2, estimated: false, summary: "Copy lint gate passed with zero dead keys and full parity."),
            .init(dayOffset: 10, hour: 17, minute: 30, workspaceIdx: 0, hostIdx: 0, taskId: "UI-322", briefVersion: "v1", event: .delivered, role: .l3, reason: .ok, modelIdx: 0, profile: "code", duration: 348, tokensK: 94_000, costUsd: 30.8, estimated: false, summary: "Added status filters and keyword search to the runs table."),
            .init(dayOffset: 10, hour: 20, minute: 50, workspaceIdx: 0, hostIdx: 0, taskId: "UI-322", briefVersion: "v1", event: .verifyPassed, role: .verify, reason: .ok, modelIdx: 3, profile: "verify", duration: 265, tokensK: 66_000, costUsd: 28.4, estimated: false, summary: "Verified reverse chronological ordering and row expansion."),

            // Interactive turns
            .init(dayOffset: 2, hour: 10, minute: 8, workspaceIdx: 0, hostIdx: 0, taskId: "sess_71f8d4c9a6b0e2f583c1a7d94b2e650c", briefVersion: nil, event: .interactiveTurn, role: .l1, reason: nil, modelIdx: 0, profile: nil, duration: 41, tokensK: 218, costUsd: 0.17, estimated: false, summary: nil),
            .init(dayOffset: 7, hour: 15, minute: 40, workspaceIdx: 1, hostIdx: 1, taskId: "sess_d3a6ce20f7498b21503ea9847d6bc15f", briefVersion: nil, event: .interactiveTurn, role: .l2Interactive, reason: nil, modelIdx: 4, profile: nil, duration: 12, tokensK: 34, costUsd: 0.02, estimated: false, summary: nil),
            .init(dayOffset: 10, hour: 19, minute: 14, workspaceIdx: 1, hostIdx: 1, taskId: "sess_d3a6ce20f7498b21503ea9847d6bc15f", briefVersion: nil, event: .interactiveTurn, role: .l2Interactive, reason: nil, modelIdx: 4, profile: nil, duration: 23, tokensK: 84, costUsd: 0.05, estimated: false, summary: nil),
            .init(dayOffset: 10, hour: 21, minute: 5, workspaceIdx: 0, hostIdx: 0, taskId: "sess_71f8d4c9a6b0e2f583c1a7d94b2e650c", briefVersion: nil, event: .interactiveTurn, role: .l1, reason: nil, modelIdx: 0, profile: nil, duration: 62, tokensK: 305, costUsd: 0.22, estimated: false, summary: nil),
        ]

        var utcCal = Calendar(identifier: .gregorian)
        utcCal.timeZone = TimeZone(secondsFromGMT: 0) ?? .gmt
        let baseDate = utcCal.date(from: DateComponents(year: 2026, month: 12, day: 10, hour: 0, minute: 0)) ?? Date()

        let showcaseRuns: [StatsRunInfo] = specs.enumerated().map { idx, spec in
            let date = utcCal.date(byAdding: .day, value: spec.dayOffset, to: baseDate)
                .flatMap { utcCal.date(byAdding: .hour, value: spec.hour, to: $0) }
                .flatMap { utcCal.date(byAdding: .minute, value: spec.minute, to: $0) }
                ?? baseDate
            let profile = catalog[spec.modelIdx]
            let totalTok = spec.tokensK * 1_000
            let cacheRead = UInt64(Double(totalTok) * profile.cacheReadRatio)
            let input = UInt64(Double(totalTok) * profile.inputRatio)
            let cacheWrite = UInt64(Double(totalTok) * profile.cacheWriteRatio)
            let output = totalTok - cacheRead - input - cacheWrite
            let reasoning = UInt64(Double(output) * profile.reasoningOfOutput)
            return StatsRunInfo(
                workspace: workspaces[spec.workspaceIdx],
                host: hosts[spec.hostIdx],
                taskId: spec.taskId,
                jobId: spec.event == .interactiveTurn ? nil : "sample-job-\(idx + 1)",
                briefVersion: spec.briefVersion,
                eventId: "sample-event-\(idx + 1)",
                ts: date.ISO8601Format(),
                latestEvent: spec.event,
                role: spec.role,
                engine: profile.engine,
                model: profile.name,
                modelFamily: profile.family,
                profile: spec.profile,
                durationSec: spec.duration,
                reasonCode: spec.reason,
                usage: LedgerUsageInfo(
                    inputTokens: input,
                    outputTokens: output,
                    cacheReadTokens: cacheRead,
                    cacheWriteTokens: cacheWrite,
                    reasoningTokens: reasoning,
                    costUsd: spec.costUsd,
                    costEstimated: spec.estimated
                ),
                summary: spec.summary
            )
        }.sorted { ($0.ts, $0.eventId) < ($1.ts, $1.eventId) }

        // Derive every aggregate strictly from `showcaseRuns` using the exact same formulas as `anulus-core/src/stats.rs`.
        func summarize(_ subset: [StatsRunInfo]) -> StatsMetricsInfo {
            var totalRuns: UInt64 = 0
            var deliveries: UInt64 = 0
            var verifyPassed: UInt64 = 0
            var verifyRework: UInt64 = 0
            var techReworks: UInt64 = 0
            var failures: UInt64 = 0
            var envIssues: UInt64 = 0
            var reasonCodes: [String: UInt64] = [:]
            func reasonWireName(_ code: ReasonCodeInfo) -> String {
                switch code {
                case .ok: return "ok"
                case .techBug: return "tech_bug"
                case .specGap: return "spec_gap"
                case .whitelistGap: return "whitelist_gap"
                case .envIssue: return "env_issue"
                case .humanGate: return "human_gate"
                case .externalDep: return "external_dep"
                case .scopeConflict: return "scope_conflict"
                }
            }
            var durations: [UInt64] = []
            var inputSum: UInt64 = 0
            var outputSum: UInt64 = 0
            var cacheReadSum: UInt64 = 0
            var cacheWriteSum: UInt64 = 0
            var reasoningSum: UInt64 = 0
            var reportedInputSum: UInt64 = 0
            var actualUsd = 0.0
            var estimatedUsd = 0.0
            var actualSamples: UInt64 = 0
            var estimatedSamples: UInt64 = 0

            for run in subset {
                if run.latestEvent != .interactiveTurn {
                    totalRuns += 1
                    switch run.latestEvent {
                    case .delivered, .handoffDelivered:
                        deliveries += 1
                    case .verifyPassed, .needsHuman:
                        verifyPassed += 1
                    case .verifyRework:
                        verifyRework += 1
                        if run.reasonCode == .techBug {
                            techReworks += 1
                        }
                    case .failed, .externalBlocked, .aborted, .handoffEscalated:
                        failures += 1
                    default:
                        break
                    }
                    if let reason = run.reasonCode {
                        reasonCodes[reasonWireName(reason), default: 0] += 1
                        if reason == .envIssue {
                            envIssues += 1
                        }
                    }
                }
                if let dur = run.durationSec {
                    durations.append(dur)
                }
                if let usage = run.usage {
                    let input = usage.inputTokens ?? 0
                    let cacheWrite = usage.cacheWriteTokens ?? 0
                    inputSum += input
                    outputSum += usage.outputTokens ?? 0
                    cacheWriteSum += cacheWrite
                    reasoningSum += usage.reasoningTokens ?? 0
                    if let cacheRead = usage.cacheReadTokens {
                        cacheReadSum += cacheRead
                        reportedInputSum += input + cacheRead + cacheWrite
                    }
                    if let cost = usage.costUsd, cost.isFinite, cost >= 0 {
                        if usage.costEstimated {
                            estimatedUsd += cost
                            estimatedSamples += 1
                        } else {
                            actualUsd += cost
                            actualSamples += 1
                        }
                    }
                }
            }

            let decided = verifyPassed + verifyRework
            let reworkRate = decided > 0 ? Double(verifyRework) / Double(decided) : nil
            let techBugRate = decided > 0 ? Double(techReworks) / Double(decided) : nil
            let cacheHitRate = reportedInputSum > 0 ? Double(cacheReadSum) / Double(reportedInputSum) : nil

            var meanDur: Double?
            var medianDur: Double?
            var p90Dur: UInt64?
            if !durations.isEmpty {
                durations.sort()
                let count = durations.count
                let totalDur = durations.reduce(UInt64(0), +)
                meanDur = Double(totalDur) / Double(count)
                medianDur = (Double(durations[(count - 1) / 2]) + Double(durations[count / 2])) / 2.0
                p90Dur = durations[count - count / 10 - 1]
            }

            return StatsMetricsInfo(
                totalRuns: totalRuns,
                deliveries: deliveries,
                verifyPassed: verifyPassed,
                verifyRework: verifyRework,
                reworkRate: reworkRate,
                techBugReworkRate: techBugRate,
                reasonCodes: reasonCodes,
                failures: failures,
                envIssues: envIssues,
                meanDurationSec: meanDur,
                medianDurationSec: medianDur,
                p90DurationSec: p90Dur,
                tokens: StatsTokenTotalsInfo(
                    input: String(inputSum),
                    output: String(outputSum),
                    cacheRead: String(cacheReadSum),
                    cacheWrite: String(cacheWriteSum),
                    reasoning: String(reasoningSum)
                ),
                cacheHitRate: cacheHitRate,
                cost: StatsCostTotalsInfo(
                    actualUsd: actualUsd,
                    estimatedUsd: estimatedUsd,
                    actualSamples: actualSamples,
                    estimatedSamples: estimatedSamples
                )
            )
        }

        let trialMinSamples = 5

        func buildModels(_ subset: [StatsRunInfo]) -> [StatsModelStatsInfo] {
            var grouped: [String?: [StatsRunInfo]] = [:]
            for run in subset {
                grouped[run.model, default: []].append(run)
            }
            return grouped.map { name, rows in
                let metrics = summarize(rows)
                return StatsModelStatsInfo(
                    name: name,
                    isTrial: name != nil && metrics.totalRuns < trialMinSamples,
                    metrics: metrics
                )
            }.sorted { lhs, rhs in
                if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                    return lhs.metrics.totalRuns > rhs.metrics.totalRuns
                }
                return (lhs.name ?? "") < (rhs.name ?? "")
            }
        }

        func buildGroups(_ subset: [StatsRunInfo], key: (StatsRunInfo) -> String?) -> [StatsGroupStatsInfo] {
            var grouped: [String?: [StatsRunInfo]] = [:]
            for run in subset {
                grouped[key(run), default: []].append(run)
            }
            return grouped.map { name, rows in
                StatsGroupStatsInfo(name: name, metrics: summarize(rows))
            }.sorted { lhs, rhs in
                if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                    return lhs.metrics.totalRuns > rhs.metrics.totalRuns
                }
                return (lhs.name ?? "") < (rhs.name ?? "")
            }
        }

        var familyBuckets: [String: [StatsRunInfo]] = [:]
        for run in showcaseRuns {
            familyBuckets[run.modelFamily ?? "unknown", default: []].append(run)
        }
        let byModelFamily: [StatsFamilyStatsInfo] = familyBuckets.map { name, rows in
            StatsFamilyStatsInfo(
                name: name,
                metrics: summarize(rows),
                models: buildModels(rows)
            )
        }.sorted { lhs, rhs in
            if lhs.metrics.totalRuns != rhs.metrics.totalRuns {
                return lhs.metrics.totalRuns > rhs.metrics.totalRuns
            }
            return lhs.name < rhs.name
        }

        struct DeliveryKey: Hashable {
            let workspace: String
            let taskId: String
            let briefVersion: String?
        }
        struct AttributionKey: Hashable {
            let family: String
            let model: String?
        }

        var deliveriesByTask: [DeliveryKey: StatsRunInfo] = [:]
        for run in showcaseRuns where run.latestEvent == .delivered {
            deliveriesByTask[DeliveryKey(workspace: run.workspace, taskId: run.taskId, briefVersion: run.briefVersion)] = run
        }

        var attributionCounts: [AttributionKey: (passed: UInt64, rework: UInt64, techBug: UInt64)] = [:]
        for run in showcaseRuns {
            guard run.latestEvent == .verifyPassed || run.latestEvent == .needsHuman || run.latestEvent == .verifyRework else {
                continue
            }
            let dKey = DeliveryKey(workspace: run.workspace, taskId: run.taskId, briefVersion: run.briefVersion)
            guard let parent = deliveriesByTask[dKey] else { continue }
            let aKey = AttributionKey(family: parent.modelFamily ?? "unknown", model: parent.model)
            var entry = attributionCounts[aKey] ?? (0, 0, 0)
            if run.latestEvent == .verifyPassed || run.latestEvent == .needsHuman {
                entry.passed += 1
            } else {
                entry.rework += 1
                if run.reasonCode == .techBug {
                    entry.techBug += 1
                }
            }
            attributionCounts[aKey] = entry
        }

        let l3AttributedQuality: [StatsAttributedQualityInfo] = attributionCounts.map { key, counts in
            let decided = Double(counts.passed + counts.rework)
            return StatsAttributedQualityInfo(
                modelFamily: key.family,
                model: key.model,
                verifyPassed: counts.passed,
                verifyRework: counts.rework,
                techBug: counts.techBug,
                reworkRate: decided > 0 ? Double(counts.rework) / decided : 0,
                techBugReworkRate: decided > 0 ? Double(counts.techBug) / decided : 0
            )
        }.sorted { lhs, rhs in
            let lhsSamples = lhs.verifyPassed + lhs.verifyRework
            let rhsSamples = rhs.verifyPassed + rhs.verifyRework
            if lhsSamples != rhsSamples {
                return lhsSamples > rhsSamples
            }
            return (lhs.model ?? lhs.modelFamily) < (rhs.model ?? rhs.modelFamily)
        }

        let report = StatsReportInfo(
            overall: summarize(showcaseRuns),
            byModelFamily: byModelFamily,
            byModel: buildModels(showcaseRuns),
            byEngine: buildGroups(showcaseRuns) { $0.engine },
            byProfile: buildGroups(showcaseRuns) { $0.profile },
            byWorkspace: buildGroups(showcaseRuns) { $0.workspace },
            runs: showcaseRuns,
            l3AttributedQuality: l3AttributedQuality
        )
        return (report, workspaces, hosts)
    }

    private static func makeShowcaseStatsStore(section: StatsSection = .overview) -> StatsStore {
        let (report, baseWorkspaces, baseHosts) = makeShowcaseStatsReport()
        let env = ProcessInfo.processInfo.environment
        var workspaces = baseWorkspaces
        var hosts = baseHosts

        let selectedWorkspace = env["ANULUS_INSPECT_STATS_WORKSPACE"]?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        if let selectedWorkspace, !workspaces.contains(selectedWorkspace) {
            workspaces.append(selectedWorkspace)
            workspaces.sort()
        }

        let selectedHost = env["ANULUS_INSPECT_STATS_HOST"]?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .nilIfEmpty
        if let selectedHost, !hosts.contains(selectedHost) {
            hosts.append(selectedHost)
            hosts.sort()
        }

        let selectedRange: StatsTimeRange = switch env["ANULUS_INSPECT_STATS_RANGE"]?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        {
        case "7d": .last7Days
        case "15d": .last15Days
        case "30d": .last30Days
        default: .all
        }

        let store = StatsStore(host: nil, knownWorkspaces: workspaces)
        store.selectedSection = section
        store.selectedTimeRange = selectedRange
        store.selectedWorkspace = selectedWorkspace
        store.selectedHost = selectedHost
        store.seedOfflineShowcase(report: report, workspaces: workspaces, hosts: hosts)
        if section == .runs {
            if env["ANULUS_INSPECT_STATS_RUN_FILTER"] == StatsRunStatusFilter.interactive.rawValue {
                store.runsStatusFilter = .interactive
            } else if let sampleEvent = report.runs.last(where: { $0.latestEvent != .interactiveTurn })?.eventId {
                store.expandedRunEventIds.insert(sampleEvent)
            }
        }
        return store
    }
}

private extension String {
    var nilIfEmpty: String? {
        isEmpty ? nil : self
    }
}
#endif
