import AnulusCore
import AppKit
import CoreGraphics
import Foundation
import SwiftUI
import Synchronization
import Testing
import Vision
@testable import AnulusUI

@Suite("Topbar Symmetry, Markdown/Mermaid Engine, Editor Conflict, Settings & Stats")
@MainActor
struct MarkdownEditorSettingsStatsTests {
    @Test("Open Markdown segments defer parsing until sealed and link ranges expose their destinations")
    func streamingMarkdownAndLinkTooltips() async throws {
        let source = "Notes\n\n```mermaid\nflowchart LR\n A --> B"
        let live = MarkdownSurfaceView(
            source: source, dark: false, increasedContrast: false, compact: true,
            isStreaming: true, onOpenLink: { _ in }, onCopiedCode: {}
        )
        let sealed = MarkdownSurfaceView(
            source: source, dark: false, increasedContrast: false, compact: true,
            isStreaming: false, onOpenLink: { _ in }, onCopiedCode: {}
        )
        #expect(live.preparationKey == nil)
        #expect(sealed.preparationKey != nil)
        let slice = RichParagraphSlice(
            text: "A HTML B Web", spans: [], links: [
                .init(start: 2, end: 6, destination: "doc.html", target: .localPath(path: "docs/doc.html", line: 4, col: nil)),
                .init(start: 9, end: 12, destination: "https://example.com", target: .externalUri(uri: "https://example.com"))
            ], indentLevel: 0, headingLevel: nil, isQuote: false, isListItem: false
        )
        let attributed = RichTextAttributedBuilder.attributedString(
            for: slice, compact: true, dark: false, increasedContrast: false
        )
        #expect(attributed.attribute(.toolTip, at: 0, effectiveRange: nil) == nil)
        #expect(attributed.attribute(.toolTip, at: 2, effectiveRange: nil) as? String == "docs/doc.html:4")
        #expect(attributed.attribute(.toolTip, at: 9, effectiveRange: nil) as? String == "https://example.com")
        #expect(RichTextAttributedBuilder.resolveClickAction(for: slice.links[0]) == .localDestination("docs/doc.html:4"))
    }

    // MARK: - 1. V1-ui Native AppKit Toolbar, Plan A Stats Button, Inactive Dimming & Context Menu Termination

    @Test("Pure AppKit toolbar keeps mirrored sidebar toggles, Finder reveal button, native visible window title, uniform inactive dimming, and context menu termination")
    func topBarSymmetryAndContextMenuTermination() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let runningMain = makeSampleSession(id: "sess-main", role: .l2Interactive, workspace: "ws-a", state: .running)
        let runningChild = makeSampleSession(
            id: "sess-child",
            role: .l3,
            workspace: "ws-a/code",
            parentId: "sess-main",
            taskId: "T-01",
            state: .running
        )
        let exitedVerify = makeSampleSession(
            id: "sess-exited",
            role: .verify,
            workspace: "ws-a/code",
            parentId: "sess-main",
            batchId: "batch-1",
            taskId: "T-02",
            state: .exited,
            exit: SessionExitInfo(exitCode: 0, signal: nil)
        )
        let activeVerify = makeSampleSession(
            id: "sess-verify-live",
            role: .verify,
            workspace: "ws-a/code",
            parentId: "sess-main",
            batchId: "batch-1",
            taskId: "T-02",
            state: .awaitingApproval
        )

        let overview = HostOverviewInfo(
            workspaces: [
                WorkspaceOverviewInfo(id: "ws-a", path: "/tmp/ws-a", role: .l2Interactive, parent: nil),
                WorkspaceOverviewInfo(id: "ws-a/code", path: "/tmp/ws-a-code", role: .l3, parent: "ws-a"),
            ],
            tasks: [],
            sessions: [runningMain, runningChild, activeVerify, exitedVerify],
            pendingDispatches: [],
            batches: [
                BatchOverviewInfo(
                    batchId: "batch-1",
                    parentSessionId: "sess-main",
                    workspace: "ws-a",
                    taskId: "T-02",
                    completed: 1,
                    total: 2
                ),
            ],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        // Check sidebar termination eligibility on main, flat L3 child, and L3 semantic batch children.
        let sections = SidebarProjection.buildSections(from: overview)
        let l2Node = try #require(sections.first(where: { $0.role == .l2Interactive })?.workspaces.first?.sessions.first)
        #expect(l2Node.canTerminate)
        #expect(l2Node.directChildren.isEmpty)
        #expect(l2Node.batches.isEmpty)
        let l3Workspace = try #require(sections.first(where: { $0.role == .l3 })?.workspaces.first)
        #expect(l3Workspace.sessions.first?.id == "sess-child")
        #expect(l3Workspace.sessions.first?.canTerminate == true)
        let batchChildren = l3Workspace.batches.first?.children ?? []
        #expect(batchChildren.first(where: { $0.id == "sess-verify-live" })?.canTerminate == true)
        #expect(batchChildren.first(where: { $0.id == "sess-exited" })?.canTerminate == false)

        let appStore = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        let stubHost = KillTrackingStubHost(initialOverview: overview)
        appStore.attachOpenedHost(
            stubHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: overview
        )
        defer { appStore.shutdown() }
        appStore.selectSession("sess-main")
        appStore.rightInspectorVisible = true

        let tempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-toolbar-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let sampleFile = tempDir.appending(path: "notes.md")
        try "# Notes\n\nBody.\n".write(to: sampleFile, atomically: true, encoding: .utf8)

        let customWindow = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 780),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        let controller = mountMainWindowController(
            store: appStore,
            size: NSSize(width: 1280, height: 780),
            customWindow: customWindow
        )
        defer { controller.teardown() }
        await pumpTestWindow(customWindow)
        await pumpTestWindow(customWindow)

        let splitController = controller.splitController
        let toolbar = try #require(customWindow.toolbar)
        #expect(customWindow.contentViewController === splitController)
        #expect(toolbar.delegate === splitController.toolbarController)
        #expect(customWindow.titleVisibility == .visible)
        #expect(customWindow.title == SidebarProjection.sessionDisplayName(runningMain, isChild: false))
        #expect(customWindow.subtitle == L10n.string("status.running"))
        #expect(customWindow.titlebarAppearsTransparent == false)
        #expect(customWindow.titlebarSeparatorStyle == .none)
        #expect(customWindow.toolbarStyle == .unified)

        // Native titlebar background view remains visible so NSScrollPocket soft blur stays active.
        if let titlebarBg = findViewByClassName(containing: "NSTitlebarBackgroundView", in: customWindow.contentView?.superview) {
            #expect(!titlebarBg.isHidden)
        }

        // Permanent sidebar and inspector tracking separators stay mounted across all state changes.
        func assertPermanentTrackingSeparators() throws {
            let sidebarSep = try #require(toolbar.items.first { $0.itemIdentifier == .sidebarTrackingSeparator } as? NSTrackingSeparatorToolbarItem)
            let inspectorSep = try #require(toolbar.items.first { $0.itemIdentifier == .inspectorTrackingSeparator } as? NSTrackingSeparatorToolbarItem)
            #expect(sidebarSep.dividerIndex == 0)
            #expect(inspectorSep.dividerIndex == 1)
        }
        try assertPermanentTrackingSeparators()

        // Zero legacy NSVisualEffectView backdrops inside our three hosted pane views.
        for paneRoot in [
            splitController.sidebarHostingController.view,
            splitController.centerHostingController.view,
            splitController.inspectorHostingController.view,
        ] {
            #expect(collectAppKitViews(NSVisualEffectView.self, in: paneRoot).isEmpty)
        }

        // All standalone toolbar action buttons use bordered 36x36pt toolbar bezel, isNavigational == false, and refuse first responder.
        let actionIDs: [NSToolbarItem.Identifier] = [
            MainToolbarController.ItemID.sidebarToggle,
            MainToolbarController.ItemID.returnParent,
            MainToolbarController.ItemID.inspectorToggle,
            MainToolbarController.ItemID.inspectorBack,
            MainToolbarController.ItemID.inspectorModeToggle,
            MainToolbarController.ItemID.inspectorRevealFinder,
            MainToolbarController.ItemID.inspectorExternalOpen,
        ]
        for id in actionIDs {
            let item = try #require(toolbar.items.first { $0.itemIdentifier == id })
            #expect(item.isBordered)
            #expect(!item.isNavigational)
            let button = try #require(item.view as? NSButton)
            #expect(button.bezelStyle == .toolbar)
            #expect(button.isBordered)
            #expect(button.refusesFirstResponder)
            #expect(!button.acceptsFirstResponder)
            #expect(button.image?.isTemplate == true)
        }

        // Toolbar never mounts a chart.bar stats button or custom centerTitle item;
        // sidebar.left sits at left-pane trailing edge and mirrors sidebar.right at right-pane leading edge.
        let allIDs = toolbar.items.map(\.itemIdentifier)
        #expect(!allIDs.contains { $0.rawValue == "anulus.toolbar.centerTitle" })
        #expect(!toolbar.items.contains { $0.view?.accessibilityIdentifier() == "toolbar-stats-button" })
        let leftFlexIdx = try #require(allIDs.firstIndex(of: .flexibleSpace))
        let toggleIdx = try #require(allIDs.firstIndex(of: MainToolbarController.ItemID.sidebarToggle))
        let sidebarSepIdx = try #require(allIDs.firstIndex(of: .sidebarTrackingSeparator))
        let inspectorSepIdx = try #require(allIDs.firstIndex(of: .inspectorTrackingSeparator))
        let inspectorToggleIdx = try #require(allIDs.firstIndex(of: MainToolbarController.ItemID.inspectorToggle))
        #expect(leftFlexIdx < toggleIdx)
        #expect(toggleIdx + 1 == sidebarSepIdx)
        #expect(inspectorToggleIdx == inspectorSepIdx + 1)

        // Center toolbar never exposes a stop-session button.
        #expect(!toolbar.items.contains { $0.view?.accessibilityIdentifier() == "topbar-stop-session" })
        let returnItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.returnParent })
        #expect(returnItem.isHidden)

        // Intercept Reveal in Finder so toolbar button actions stay side-effect-free in unit tests.
        var revealedURLs: [URL] = []
        appStore.revealInFinderHandler = { url in
            revealedURLs.append(url)
        }

        // Browse (.files) mode hides file actions & title while keeping [sidebar.right] and [folder].
        appStore.inspector.browseWorkspace(path: tempDir.path, displayName: "dev", switchToFiles: true)
        await pumpTestWindow(customWindow)
        #expect(appStore.inspector.toolbarDocumentTitle == nil)
        let fileTitleItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.inspectorFileTitle })
        let modeToggleItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.inspectorModeToggle })
        let revealFinderItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.inspectorRevealFinder })
        let externalOpenItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.inspectorExternalOpen })
        let inspectorToggleItem = try #require(toolbar.items.first { $0.itemIdentifier == MainToolbarController.ItemID.inspectorToggle })
        #expect(fileTitleItem.isHidden)
        #expect(modeToggleItem.isHidden)
        #expect(externalOpenItem.isHidden)
        #expect(!inspectorToggleItem.isHidden)
        #expect(!revealFinderItem.isHidden)

        let revealButton = try #require(splitController.toolbarController.inspectorRevealFinderButton)
        #expect(revealButton.accessibilityIdentifier() == "inspector-reveal-finder")
        #expect(revealButton.sendAction(revealButton.action, to: revealButton.target))
        #expect(revealedURLs.last?.standardizedFileURL == tempDir.standardizedFileURL)

        // Open file mode keeps [sidebar.right] [space] [back] [space] [mode] [title] <flex> [reveal] [space] [external].
        await appStore.inspector.openFile(at: sampleFile, line: nil, preferredMode: .preview)
        await pumpTestWindow(customWindow)
        #expect(appStore.inspector.toolbarDocumentTitle == "notes.md")
        #expect(!modeToggleItem.isHidden)
        #expect(!revealFinderItem.isHidden)
        #expect(!externalOpenItem.isHidden)
        #expect(!fileTitleItem.isHidden)
        let itemIDs = toolbar.items.map(\.itemIdentifier)
        let inspectorSepIndex = try #require(itemIDs.firstIndex(of: .inspectorTrackingSeparator))
        let inspectorToggleIndex = try #require(itemIDs.firstIndex(of: MainToolbarController.ItemID.inspectorToggle))
        let backIndex = try #require(itemIDs.firstIndex(of: MainToolbarController.ItemID.inspectorBack))
        let modeIndex = try #require(itemIDs.firstIndex(of: MainToolbarController.ItemID.inspectorModeToggle))
        let revealIndex = try #require(itemIDs.firstIndex(of: MainToolbarController.ItemID.inspectorRevealFinder))
        let externalIndex = try #require(itemIDs.firstIndex(of: MainToolbarController.ItemID.inspectorExternalOpen))
        let inspectorFlexIndex = try #require(itemIDs.lastIndex(of: .flexibleSpace))
        #expect(inspectorToggleIndex == inspectorSepIndex + 1)
        #expect(itemIDs[inspectorToggleIndex + 1] == .space)
        #expect(backIndex > inspectorToggleIndex && itemIDs[backIndex + 1] == .space)
        #expect(modeIndex > backIndex && modeIndex < inspectorFlexIndex)
        #expect(revealIndex > inspectorFlexIndex && revealIndex < externalIndex)
        #expect(itemIDs[revealIndex + 1] == .space)
        #expect(modeToggleItem !== externalOpenItem)

        #expect(revealButton.sendAction(revealButton.action, to: revealButton.target))
        #expect(revealedURLs.last?.standardizedFileURL == sampleFile.standardizedFileURL)

        let png = tempDir.appending(path: "preview.PNG")
        try Self.pngFixture().write(to: png)
        let svg = tempDir.appending(path: "diagram.svg")
        try Self.svgFixture.write(to: svg)
        let binary = tempDir.appending(path: "payload.bin")
        try Data([0]).write(to: binary)
        for (url, showsModeToggle) in [(png, false), (svg, true), (binary, false), (sampleFile, true)] {
            await appStore.inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
            await pumpTestWindow(customWindow)
            #expect(modeToggleItem.isHidden == !showsModeToggle)
            #expect(toolbar.items[backIndex + 1].isHidden == !showsModeToggle)
            #expect(!toolbar.items[backIndex].isHidden)
            #expect(!revealFinderItem.isHidden)
            #expect(!externalOpenItem.isHidden)
        }

        // Collapse right inspector: tracking separators remain permanent, all inspector actions & right flexibleSpace hide, sidebar.right stays visible.
        appStore.rightInspectorVisible = false
        await pumpTestWindow(customWindow)
        try assertPermanentTrackingSeparators()
        #expect(splitController.inspectorItem.isCollapsed)
        #expect(modeToggleItem.isHidden)
        #expect(revealFinderItem.isHidden)
        #expect(externalOpenItem.isHidden)
        #expect(toolbar.items[inspectorFlexIndex].isHidden)
        #expect(!inspectorToggleItem.isHidden)

        // Collapse left sidebar: left flexibleSpace hides so sidebar.left sits cleanly beside traffic lights.
        appStore.leftSidebarVisible = false
        await pumpTestWindow(customWindow)
        #expect(splitController.sidebarItem.isCollapsed)
        #expect(toolbar.items[leftFlexIdx].isHidden)
        appStore.leftSidebarVisible = true
        await pumpTestWindow(customWindow)
        #expect(!toolbar.items[leftFlexIdx].isHidden)

        // Single MainWindowController focus guard invariant across activation, session switch, and pane toggles.
        #expect(!controller.focusGuard.isInToolbarOrTitlebar(customWindow.firstResponder, of: customWindow))

        // Selecting a child session surfaces only return-to-parent in center toolbar (still no stop button)
        // and updates native window.title / window.subtitle.
        appStore.rightInspectorVisible = true
        appStore.selectSession("sess-child")
        await pumpTestWindow(customWindow)
        #expect(!returnItem.isHidden)
        #expect(customWindow.title == SidebarProjection.sessionDisplayName(runningChild, isChild: true))
        #expect(customWindow.subtitle == L10n.string("status.running"))
        #expect(!controller.focusGuard.isInToolbarOrTitlebar(customWindow.firstResponder, of: customWindow))

        // Uniform inactive-window dimming on custom right-pane inspectorFileTitleHostingView
        // (with bitmap pixel falsification: removing dimming fails this check).
        #expect(!fileTitleItem.isHidden)
        let inspectorTitleView = try #require(splitController.toolbarController.inspectorFileTitleHostingView)
        func meanInkAlpha(of view: NSView) -> Double {
            view.layoutSubtreeIfNeeded()
            let bounds = view.bounds
            guard bounds.width >= 4, bounds.height >= 4,
                  let rep = view.bitmapImageRepForCachingDisplay(in: bounds) else {
                return 0
            }
            view.cacheDisplay(in: bounds, to: rep)
            var sum: Double = 0
            var count = 0
            for y in 0..<rep.pixelsHigh {
                for x in 0..<rep.pixelsWide {
                    if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) {
                        let a = Double(c.alphaComponent)
                        if a > 0.02 {
                            sum += a
                            count += 1
                        }
                    }
                }
            }
            return count > 0 ? (sum / Double(count)) : 0
        }

        customWindow.simulatesKeyWindow = true
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: customWindow)
        await pumpTestWindow(customWindow)
        #expect(splitController.toolbarController.activityState.isWindowActive)
        let activeAlpha = meanInkAlpha(of: inspectorTitleView)

        customWindow.simulatesKeyWindow = false
        NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: customWindow)
        await pumpTestWindow(customWindow)
        #expect(!splitController.toolbarController.activityState.isWindowActive)
        let inactiveAlpha = meanInkAlpha(of: inspectorTitleView)

        #expect(activeAlpha > 0.20)
        #expect(inactiveAlpha > 0.04)
        #expect(inactiveAlpha < activeAlpha * 0.65)

        customWindow.simulatesKeyWindow = true
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: customWindow)
        await pumpTestWindow(customWindow)
        let restoredAlpha = meanInkAlpha(of: inspectorTitleView)
        #expect(restoredAlpha >= activeAlpha * 0.90)

        // Exercise a host refresh before triggering sidebar context menu termination.
        await appStore.refreshOverview()

        // Triggering sidebar context menu termination calls host.killSession(sessionId:).
        appStore.killSession("sess-main")
        try await waitUntilAsync(timeout: .seconds(3)) {
            stubHost.killedSessionIds.contains("sess-main")
        }
        #expect(stubHost.killedSessionIds == ["sess-main"])
    }

    // MARK: - 2. Shared MarkdownSurface & 22-Type Mermaid Rendering Engine

    @Test("Shared Markdown pipeline prepares all block types, preserves Unicode scalar safety, and wires link/copy callbacks")
    func markdownAllBlocksRichTextAndLinkCopyCallbacks() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let tempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-md-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let targetNote = tempDir.appending(path: "notes.md")
        try "# Line One\nTarget line two\nLine three\n".write(to: targetNote, atomically: true, encoding: .utf8)

        let markdown = """
        ---
        stage: v0.3.0
        owner: desktop
        ---

        # Heading 1

        ## Heading 2

        ### Heading 3

        #### Heading 4

        ##### Heading 5

        ###### Heading 6

        Regular **bold** *italic* ~~strike~~ `inline_code` [Local Note](notes.md:2) and [External](https://example.com/docs).

        > Quoted observation with Unicode 中文与 🚀.

        - Bullet item
          - Nested bullet
        - [x] Completed task
        - [ ] Open task

        > [!NOTE]
        > Note callout body.

        > [!TIP]
        > Tip callout body.

        > [!IMPORTANT]
        > Important callout body.

        > [!WARNING]
        > Warning callout body.

        > [!CAUTION]
        > Caution callout body.

        ```rust
        // 中文注释 🚀
        pub fn greet(name: &str) -> String {
            format!("你好 {}", name)
        }
        ```

        | Left | Center | Right |
        | :--- | :---: | ---: |
        | alpha | middle | 100 |
        | beta | value | 200 |

        ---

        ```mermaid
        flowchart LR
          A[输入] --> B[渲染]
        ```
        """

        let pipeline = MarkdownRenderPipeline.shared
        pipeline.clearCache()

        let prepared = await pipeline.prepare(
            source: markdown,
            mmd: false,
            dark: false,
            contentWidth: 640,
            compact: false,
            baseDir: tempDir.path
        )
        #expect(!prepared.blocks.isEmpty)

        let sawFrontmatter = prepared.frontmatter.contains { $0.key == "stage" && $0.value == "v0.3.0" }
        var sawRichText = false
        var calloutKinds: Set<CalloutKind> = []
        var sawCodeWithTokens = false
        var sawTableWithAlignments = false
        var sawRule = false
        var sawDiagramReady = false
        var foundLocalLink: String?
        var foundExternalLink: URL?

        for block in prepared.blocks {
            switch block {
            case let .richText(rich):
                sawRichText = true
                let slices = RichTextAttributedBuilder.slices(from: rich)
                #expect(!slices.isEmpty)
                for slice in slices {
                    let attr = RichTextAttributedBuilder.attributedString(
                        for: slice,
                        compact: false,
                        dark: false,
                        increasedContrast: false
                    )
                    #expect(attr.length > 0)
                }
                for link in rich.links {
                    switch RichTextAttributedBuilder.resolveClickAction(for: link) {
                    case let .localDestination(dest):
                        if dest.contains("notes.md:2") {
                            foundLocalLink = dest
                        }
                    case let .externalURL(url):
                        if url.absoluteString == "https://example.com/docs" {
                            foundExternalLink = url
                        }
                    }
                }
            case let .callout(kind, _, body):
                calloutKinds.insert(kind)
                let slices = RichTextAttributedBuilder.slices(from: body)
                #expect(!slices.isEmpty)
            case let .code(_, code, _, syntaxTokens):
                let mapper = ScalarUTF16Mapper(code)
                for token in syntaxTokens {
                    let range = try #require(mapper.nsRange(scalarStart: Int(token.start), scalarEnd: Int(token.end)))
                    #expect(range.location >= 0)
                    #expect(range.location + range.length <= (code as NSString).length)
                }
                if !syntaxTokens.isEmpty {
                    sawCodeWithTokens = true
                }
            case let .table(alignments, _, rows):
                sawTableWithAlignments = alignments == [.left, .center, .right] && rows.count == 2
            case .rule:
                sawRule = true
            case let .diagram(_, _, _, rendering):
                if case let .scene(data) = rendering {
                    sawDiagramReady = data.width > 0 && data.height > 0
                }
            }
        }

        #expect(sawFrontmatter)
        #expect(sawRichText)
        #expect(calloutKinds == Set([.note, .tip, .important, .warning, .caution]))
        #expect(sawCodeWithTokens)
        #expect(sawTableWithAlignments)
        #expect(sawRule)
        #expect(sawDiagramReady)
        #expect(foundLocalLink != nil)
        #expect(foundExternalLink?.absoluteString == "https://example.com/docs")

        // Verify hot LRU cache returns cached result and theme toggle produces a separate entry.
        let cached = pipeline.cachedSync(
            source: markdown,
            mmd: false,
            dark: false,
            contentWidth: 640,
            compact: false,
            baseDir: tempDir.path
        )
        #expect(cached == prepared)
        #expect(
            pipeline.cachedSync(
                source: markdown,
                mmd: false,
                dark: true,
                contentWidth: 640,
                compact: false,
                baseDir: tempDir.path
            ) == nil
        )
        let darkPrepared = await pipeline.prepare(
            source: markdown,
            mmd: false,
            dark: true,
            contentWidth: 640,
            compact: false,
            baseDir: tempDir.path
        )
        #expect(darkPrepared.blocks.count == prepared.blocks.count)

        // Verify standalone .mmd document mode (`mmd: true`).
        let mmdPrepared = await pipeline.prepare(
            source: "mindmap\n  root((Anulus))\n    Timeline\n    Inspector\n",
            mmd: true,
            dark: false,
            contentWidth: 520,
            compact: false,
            baseDir: tempDir.path
        )
        #expect(mmdPrepared.blocks.count == 1)
        if case let .diagram(_, _, _, rendering) = mmdPrepared.blocks.first,
           case let .scene(data) = rendering {
            #expect(!data.primitives.isEmpty)
        } else {
            Issue.record("Expected standalone .mmd to produce ready diagram block")
        }

        // Verify onOpenLink callback jumps FileInspectorStore to the target line and onCopiedCode triggers callback.
        let inspector = FileInspectorStore()
        var openedLinks: [String] = []
        var copiedCount = 0
        let onOpenLink: (String) async -> Void = { dest in
            openedLinks.append(dest)
            _ = await inspector.openLink(destination: dest, baseDir: tempDir.path, homeDir: tempDir.path)
        }
        let onCopiedCode: () -> Void = { copiedCount += 1 }
        let localTarget = try #require(foundLocalLink)
        await onOpenLink(localTarget)
        onCopiedCode()
        #expect(openedLinks == [localTarget])
        #expect(inspector.document?.displayName == "notes.md")
        #expect(inspector.document?.highlightedLine == 2)
        #expect(copiedCount == 1)
    }

    @Test("All 22 Mermaid diagram types render cleanly in Light & Dark themes, support node collapse, and localize syntax failures")
    func mermaidAll22DiagramTypesLightDarkCollapseAndFallback() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let pipeline = MarkdownRenderPipeline.shared
        let all22Samples: [(kind: String, source: String)] = [
            ("mindmap", "mindmap\n  root((系统))\n    解析\n      词法\n      语法\n    渲染\n"),
            ("flowchart", "flowchart TD\n  A[输入] --> B{校验}\n  B -->|通过| C[输出]\n"),
            ("sequence", "sequenceDiagram\n  Alice->>Bob: 发起请求\n  Bob-->>Alice: 返回结果\n"),
            ("state", "stateDiagram-v2\n  [*] --> 待命\n  待命 --> 运行\n  运行 --> [*]\n"),
            ("class", "classDiagram\n  class Engine {\n    +render()\n  }\n  class Scene\n  Engine --> Scene\n"),
            ("er", "erDiagram\n  WORKSPACE ||--o{ SESSION : contains\n"),
            ("pie", "pie title 分布\n  \"阅读\" : 60\n  \"编辑\" : 40\n"),
            ("timeline", "timeline\n  title 里程碑\n  2026 Q1 : 基座\n  2026 Q2 : 预览\n"),
            ("quadrant", "quadrantChart\n  title 优先级\n  x-axis 低成本 --> 高成本\n  y-axis 低收益 --> 高收益\n  核心能力: [0.25, 0.85]\n"),
            ("gantt", "gantt\n  title 计划\n  section 阶段\n  设计 :a1, 2026-01-01, 2d\n  实现 :after a1, 3d\n"),
            ("gitGraph", "gitGraph\n  commit id: \"init\"\n  branch feat\n  commit id: \"preview\"\n  checkout main\n  merge feat\n"),
            ("xychart", "xychart-beta\n  x-axis [A, B, C]\n  bar [10, 25, 18]\n"),
            ("journey", "journey\n  title Demo\n  section S1\n    任务甲: 5: 用户\n    任务乙: 4: 系统\n"),
            ("kanban", "kanban\n  todo[待办]\n    task1[构建预览]\n  done[已完成]\n    task2[矢量引擎]\n"),
            ("radar", "radar-beta\n  axis a, b, c\n  curve s1{1, 2, 3}\n"),
            ("sankey", "sankey-beta\nA,B,10\nB,C,6\n"),
            ("treemap", "treemap-beta\n  \"Root\"\n    \"LeafA\": 12\n    \"LeafB\": 8\n"),
            ("packet", "packet-beta\n  0-15: \"Port\"\n  16-31: \"Length\"\n"),
            ("block", "block-beta\n  columns 2\n  a[\"A\"] b[\"B\"]\n"),
            ("requirement", "requirementDiagram\n  requirement r1 {\n    id: R1\n    text: \"Render natively\"\n  }\n"),
            ("architecture", "architecture-beta\n  service api(server)[API]\n"),
            ("c4", "C4Context\n  Person(u, \"User\")\n"),
        ]
        #expect(all22Samples.count == 22)

        for sample in all22Samples {
            for isDark in [false, true] {
                let rendered = await pipeline.renderMermaid(
                    source: sample.source,
                    width: 560,
                    dark: isDark,
                    collapsed: []
                )
                guard case let .scene(sceneData) = rendered else {
                    Issue.record("Mermaid kind '\(sample.kind)' failed in dark=\(isDark): \(rendered)")
                    continue
                }
                #expect(sceneData.width > 0, "Zero width for \(sample.kind)")
                #expect(sceneData.height > 0, "Zero height for \(sample.kind)")
                #expect(!sceneData.primitives.isEmpty, "Empty primitives for \(sample.kind)")

                let prepared = PreparedMermaidScene(scene: sceneData)
                let bitmap = MermaidSceneRenderer.renderOffscreenBitmap(prepared, scale: 2.0, dark: isDark)
                #expect(bitmap != nil, "Offscreen bitmap nil for \(sample.kind) dark=\(isDark)")
                if let bitmap {
                    #expect(bitmap.width > 0 && bitmap.height > 0)
                }
            }
        }

        // Verify interactive node collapse/expand re-layout on mindmap.
        let mindmapSource = """
        mindmap
          root((工作区))
            前端
              视图
              主题
            后端
              协议
              存储
        """
        let expandedResult = await pipeline.renderMermaid(
            source: mindmapSource,
            width: 560,
            dark: false,
            collapsed: []
        )
        guard case let .scene(expandedScene) = expandedResult else {
            Issue.record("Expected expanded mindmap to render")
            return
        }
        let collapsibleHit = try #require(expandedScene.hitRegions.first { $0.canCollapse && !$0.collapsed })
        let collapsedResult = await pipeline.renderMermaid(
            source: mindmapSource,
            width: 560,
            dark: false,
            collapsed: [collapsibleHit.nodeId]
        )
        guard case let .scene(collapsedScene) = collapsedResult else {
            Issue.record("Expected collapsed mindmap to render")
            return
        }
        #expect(collapsedScene.hitRegions.contains { $0.nodeId == collapsibleHit.nodeId && $0.collapsed })
        #expect(MermaidSceneRenderer.renderOffscreenBitmap(PreparedMermaidScene(scene: collapsedScene)) != nil)

        // Verify syntax error & unsupported diagram fallback localization (zh-Hans and en).
        let syntaxFail = await pipeline.renderMermaid(
            source: "flowchart TD\n  A -->\n",
            width: 480,
            dark: false,
            collapsed: []
        )
        guard case let .failure(syntaxErr) = syntaxFail else {
            Issue.record("Expected broken flowchart to return failure")
            return
        }
        let localizedSyntaxZh = MermaidErrorLocalizer.localize(syntaxErr)
        #expect(!localizedSyntaxZh.isEmpty)
        #expect(!localizedSyntaxZh.contains("DiagramError"))

        let unsupportedFail = await pipeline.renderMermaid(
            source: "unknownDiagram\n  A -> B\n",
            width: 480,
            dark: false,
            collapsed: []
        )
        guard case let .failure(unsupportedErr) = unsupportedFail else {
            Issue.record("Expected unknown diagram to return failure")
            return
        }
        let localizedUnsupportedZh = MermaidErrorLocalizer.localize(unsupportedErr)
        #expect(!localizedUnsupportedZh.isEmpty)
        L10n.configure(language: "en")
        let localizedUnsupportedEn = MermaidErrorLocalizer.localize(unsupportedErr)
        #expect(!localizedUnsupportedEn.isEmpty)
    }

    @Test("Resetting Mermaid collapse cancels an in-flight render and ignores its late result")
    func mermaidResetIgnoresLateCollapsedRendering() async throws {
        let source = "flowchart TD\n  A --> B\n  B --> C\n"
        let pipeline = MarkdownRenderPipeline.shared
        let collapsedA = await pipeline.renderMermaid(source: source, width: 480, dark: false, collapsed: ["A"])
        let collapsedB = await pipeline.renderMermaid(source: source, width: 480, dark: false, collapsed: ["B"])
        try #require(collapsedA != collapsedB)

        for collapseAgain in [false, true] {
            let gate = BackgroundCallGate()
            defer { gate.release() }
            let state = MermaidRelayoutState()
            state.toggleCollapse("A")
            state.rerender { nodes in
                #expect(nodes == ["A"])
                await Task.detached { gate.waitForRelease() }.value
                return collapsedA
            }
            let oldRender = try #require(state.relayoutTask)
            try await waitUntilAsync(timeout: .seconds(8)) { gate.hasStarted }

            state.reset()
            #expect(oldRender.isCancelled)
            #expect(state.collapsedNodes.isEmpty)
            #expect(state.overriddenRendering == nil)

            if collapseAgain {
                state.toggleCollapse("B")
                state.rerender { nodes in
                    #expect(nodes == ["B"])
                    return collapsedB
                }
                await state.relayoutTask?.value
            }
            gate.release()
            await oldRender.value
            #expect(state.overriddenRendering == (collapseAgain ? collapsedB : nil))
        }
    }

    // MARK: - 3. Right-Pane Lightweight Source Editor & Conflict Detection

    @Test("Right-pane preview stays blank after clearing an unsaved draft")
    func rightPanePreviewsEmptyUnsavedDraft() async throws {
        let folder = FileManager.default.temporaryDirectory
            .appending(path: "anulus-empty-preview-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }

        let original = "flowchart TD\n  A --> B\n"
        for fileName in ["sample.md", "sample.mmd", "sample.txt"] {
            let file = folder.appending(path: fileName)
            try original.write(to: file, atomically: true, encoding: .utf8)
            let inspector = FileInspectorStore()
            await inspector.openFile(at: file, line: nil, preferredMode: .source)
            let pane = RightPaneView(inspector: inspector, onExternalOpen: {})
            #expect(pane.previewText == original)

            inspector.draftText = ""
            await inspector.togglePreviewAndSource()

            #expect(inspector.mode == .preview)
            #expect(inspector.isDirty)
            #expect(pane.previewText.isEmpty)
            #expect(try String(contentsOf: file, encoding: .utf8) == original)
        }
    }

    @Test("Source editor supports atomic save, Cmd+S shortcut, silent clean reload, dirty conflict dual resolution, unsaved guard, and 2 MB limit")
    func sourceEditorAtomicSaveCmdSExternalReloadConflictAndGuards() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let tempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-editor-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let sourceFile = tempDir.appending(path: "sample.rs")
        let initialText = "fn one() {}\nfn two() {}\nfn three() {}\n"
        try initialText.write(to: sourceFile, atomically: true, encoding: .utf8)

        let hugeFile = tempDir.appending(path: "huge.txt")
        try Data(repeating: 0x42, count: Int(FileInspectorStore.maxFileSizeBytes) + 128).write(to: hugeFile)

        let binaryFile = tempDir.appending(path: "binary.bin")
        try Data([0xFF, 0xFE, 0x00, 0x80]).write(to: binaryFile)

        let inspector = FileInspectorStore()
        var savedCount = 0
        inspector.onSaved = { savedCount += 1 }
        inspector.browseWorkspace(path: tempDir.path, displayName: "editor-ws")
        await inspector.openFile(at: sourceFile, line: 2, preferredMode: .source)

        #expect(inspector.mode == .source)
        #expect(inspector.document?.highlightedLine == 2)
        #expect(!inspector.isDirty)
        #expect(!inspector.hasExternalConflict)

        // Mount SourceEditorTextView in background window and test Cmd+S key equivalent triggering atomic save.
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 480),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }

        let editorBinding = Binding<String>(
            get: { inspector.draftText },
            set: { inspector.draftText = $0 }
        )
        let editorRoot = SourceEditorTextView(
            text: editorBinding,
            language: "rust",
            highlightedLine: inspector.document?.highlightedLine,
            documentLoadToken: inspector.documentLoadToken,
            scrollRequestCounter: 0,
            dark: false,
            increasedContrast: false,
            onSave: { Task { await inspector.saveCurrentDocument() } }
        )
        let hosting = NSHostingView(rootView: editorRoot)
        hosting.frame = NSRect(x: 0, y: 0, width: 640, height: 480)
        window.contentView = hosting
        TestWindowSupport.present(window)
        hosting.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(60))

        func findSourceTextView(in view: NSView?) -> SourceEditorNSTextView? {
            guard let view else { return nil }
            if let tv = view as? SourceEditorNSTextView { return tv }
            for sub in view.subviews {
                if let found = findSourceTextView(in: sub) { return found }
            }
            return nil
        }

        let editorView = try #require(findSourceTextView(in: window.contentView))
        _ = window.makeFirstResponder(editorView)
        let editedText = "fn one_saved() {}\nfn two() {}\nfn three() {}\n"
        editorView.insertText(editedText, replacementRange: NSRange(location: 0, length: (editorView.string as NSString).length))
        #expect(inspector.draftText == editedText)
        #expect(inspector.isDirty)
        #expect(inspector.canSave)

        let cmdSEvent = try #require(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [.command],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber,
                context: nil,
                characters: "s",
                charactersIgnoringModifiers: "s",
                isARepeat: false,
                keyCode: 1
            )
        )
        #expect(editorView.performKeyEquivalent(with: cmdSEvent))
        try await waitUntilAsync(timeout: .seconds(3)) { savedCount == 1 }
        #expect(!inspector.isDirty)
        #expect(savedCount == 1)
        let diskSaved = try String(contentsOf: sourceFile, encoding: .utf8)
        #expect(diskSaved == editedText)

        // 1. External modification while clean -> silent reload without conflict banner.
        let externalCleanText = "fn external_v1() {}\nfn two() {}\n"
        try externalCleanText.write(to: sourceFile, atomically: true, encoding: .utf8)
        let cleanResult = await inspector.checkForExternalChanges()
        #expect(cleanResult == .silentlyReloaded)
        #expect(inspector.draftText == externalCleanText)
        #expect(inspector.document?.text == externalCleanText)
        #expect(!inspector.isDirty)
        #expect(!inspector.hasExternalConflict)

        // 2. External modification while dirty -> conflict banner + Path A (reload from disk).
        inspector.draftText = "fn local_unsaved_a() {}\n"
        #expect(inspector.isDirty)
        let externalDirtyA = "fn external_v2() {}\n"
        try externalDirtyA.write(to: sourceFile, atomically: true, encoding: .utf8)
        let conflictResult = await inspector.checkForExternalChanges()
        #expect(conflictResult == .conflictDetected)
        #expect(inspector.hasExternalConflict)
        #expect(try String(contentsOf: sourceFile, encoding: .utf8) == externalDirtyA)

        await inspector.reloadFromDisk()
        #expect(inspector.draftText == externalDirtyA)
        #expect(inspector.document?.text == externalDirtyA)
        #expect(!inspector.isDirty)
        #expect(!inspector.hasExternalConflict)

        // 3. External modification while dirty -> pre-save conflict gate + Path B (overwrite save).
        let localDraftB = "fn local_overwrite_b() {}\n"
        inspector.draftText = localDraftB
        let externalDirtyB = "fn external_v3() {}\n"
        try externalDirtyB.write(to: sourceFile, atomically: true, encoding: .utf8)

        let normalSaveSucceeded = await inspector.saveCurrentDocument(forceOverwrite: false)
        #expect(!normalSaveSucceeded)
        #expect(inspector.hasExternalConflict)
        #expect(try String(contentsOf: sourceFile, encoding: .utf8) == externalDirtyB)

        let overwriteSucceeded = await inspector.overwriteSave()
        #expect(overwriteSucceeded)
        #expect(!inspector.hasExternalConflict)
        #expect(!inspector.isDirty)
        #expect(try String(contentsOf: sourceFile, encoding: .utf8) == localDraftB)

        // 4. Unsaved changes guard & WindowCloseGuard integration.
        inspector.draftText = "fn unsaved_guard() {}\n"
        #expect(WindowCloseGuard.requiresConfirmation(hasRunningWork: false, hasUnsavedFile: inspector.isDirty))
        #expect(!WindowCloseGuard.requiresConfirmation(hasRunningWork: false, hasUnsavedFile: false))

        inspector.requestNavigateBack()
        #expect(inspector.pendingUnsavedAction == .navigateBack)
        #expect(inspector.mode == .source)
        inspector.cancelPendingAction()
        #expect(inspector.pendingUnsavedAction == nil)

        inspector.requestNavigateBack()
        await inspector.resolvePendingAction(saveFirst: false)
        #expect(inspector.mode == .files)
        #expect(!inspector.isDirty)

        for (url, reason) in [(hugeFile, FileNonTextReason.tooLargeText), (binaryFile, .binary)] {
            await inspector.openFile(at: url, line: nil, preferredMode: .source)
            try assertNonText(inspector, reason: reason)
            #expect(!inspector.canTogglePreviewAndSource)
        }
    }

    @Test("Native PNG, WebP, and SVG use image metadata and skip editor operations")
    func inspectorNativeImages() async throws {
        let directory = try makeInspectorFixtureDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let webp = try #require(Data(base64Encoded: "UklGRigAAABXRUJQVlA4TBsAAAAvAQAAAA9wLzwFaRuwWEO7c8fj+Y/soAIR/Q8A"))
        let fixtures = [
            ("PNG", try Self.pngFixture(), 3, 2),
            ("webp", webp, 2, 1),
            ("svg", Self.svgFixture, 32, 16),
        ]
        let inspector = FileInspectorStore()
        for (ext, data, width, height) in fixtures {
            let url = directory.appending(path: "image.\(ext)")
            try data.write(to: url)
            await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
            let document = try #require(inspector.document)
            let isSVG = ext == "svg"
            #expect(document.content == .image(FileImageMetadata(
                byteSize: Int64(data.count), pixelWidth: width, pixelHeight: height,
                formatLabel: ext.uppercased(), isSVG: isSVG
            )))
            #expect(inspector.errorMessage == nil)
            #expect(inspector.mode == .preview)
            #expect(inspector.previewImage != nil)
            #expect(inspector.canTogglePreviewAndSource == isSVG)
            #expect(!inspector.isTextDocument && !inspector.isEditableDocument)
            inspector.draftText = "ignored"
            #expect(!inspector.isDirty && !inspector.canSave)
            #expect(await inspector.checkForExternalChanges() == .unavailable)
            #expect(!(await inspector.overwriteSave()))
            #expect(try Data(contentsOf: url) == data)
        }
        inspector.navigateBack()
        #expect(inspector.mode == .files && inspector.previewImage == nil)
    }

    @Test("Non-text cards distinguish decode failure, size limits, and NUL bytes from I/O errors")
    func inspectorClassifiesNonText() async throws {
        let directory = try makeInspectorFixtureDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let png = directory.appending(path: "image.png")
        let pngData = try Self.pngFixture()
        try pngData.write(to: png)
        let inspector = FileInspectorStore()
        await inspector.openFile(at: png, line: 2, preferredMode: .source)
        #expect(inspector.previewImage != nil && inspector.mode == .preview)

        let badData = Data([0, 1, 2, 3])
        try badData.write(to: png)
        await inspector.requestOpenFile(at: png, line: nil, preferredMode: nil)
        try assertNonText(inspector, reason: .brokenImage, size: Int64(badData.count))

        let oversized = FileInspectorStore.maxImageFileSizeBytes + 1
        let file = try FileHandle(forWritingTo: png)
        try file.truncate(atOffset: UInt64(oversized))
        try file.close()
        await inspector.requestOpenFile(at: png, line: nil, preferredMode: nil)
        try assertNonText(inspector, reason: .tooLargeImage, size: oversized)

        let binary = directory.appending(path: "data")
        try Data("text\0with NUL".utf8).write(to: binary)
        await inspector.requestOpenFile(at: binary, line: nil, preferredMode: nil)
        try assertNonText(inspector, reason: .binary, size: 13)
        #expect(inspector.document?.content == .nonText(FileNonTextInfo(
            byteSize: 13, formatLabel: L10n.string("inspector.file_type"), reason: .binary
        )))

        let missing = directory.appending(path: "missing.png")
        for url in [missing, directory] {
            await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
            #expect(inspector.errorMessage == L10n.string("inspector.file_read_error"))
            #expect(inspector.previewImage == nil && !inspector.canTogglePreviewAndSource)
        }
    }

    @Test("SVG source and image modes round-trip, including oversized source cards")
    func inspectorSVGRoundTrip() async throws {
        let directory = try makeInspectorFixtureDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appending(path: "diagram.svg")
        try Self.svgFixture.write(to: url)
        let inspector = FileInspectorStore()
        await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
        #expect(inspector.mode == .preview && inspector.previewImage != nil)

        await inspector.togglePreviewAndSource()
        #expect(inspector.mode == .source && inspector.isEditableDocument)
        #expect(inspector.previewImage == nil)
        let edited = String(decoding: Self.svgFixture, as: UTF8.self) + "\n<!-- edited -->"
        inspector.draftText = edited
        await inspector.togglePreviewAndSource()
        #expect(inspector.pendingUnsavedAction == .openFile(url: url.standardizedFileURL, line: nil, preferredMode: .preview))
        #expect(inspector.isDirty && inspector.draftText == edited)
        await inspector.resolvePendingAction(saveFirst: true)
        #expect(inspector.mode == .preview && inspector.previewImage != nil && !inspector.isDirty)
        #expect(try String(contentsOf: url, encoding: .utf8) == edited)

        await inspector.requestOpenFile(at: url, line: 2, preferredMode: .preview)
        #expect(inspector.mode == .source && inspector.isTextDocument)
        #expect(inspector.document?.highlightedLine == 2)
        #expect(inspector.previewImage == nil)
        await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
        #expect(inspector.mode == .preview && inspector.previewImage != nil)

        var largeSVG = Self.svgFixture
        largeSVG.append(Data("\n<!--".utf8))
        largeSVG.append(Data(repeating: 0x20, count: Int(FileInspectorStore.maxFileSizeBytes)))
        largeSVG.append(Data("-->".utf8))
        try largeSVG.write(to: url, options: .atomic)
        await inspector.requestOpenFile(at: url, line: 2, preferredMode: nil)
        try assertNonText(inspector, reason: .tooLargeText, size: Int64(largeSVG.count))
        #expect(inspector.mode == .source && inspector.canTogglePreviewAndSource)
        await inspector.togglePreviewAndSource()
        #expect(inspector.mode == .preview && inspector.previewImage != nil)
        await inspector.togglePreviewAndSource()
        try assertNonText(inspector, reason: .tooLargeText)
        await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
        #expect(inspector.mode == .preview && inspector.previewImage != nil)
        #expect(inspector.errorMessage == nil)
    }

    @Test("Right pane shows image and card actions in offscreen light and dark captures")
    func inspectorRetinaCaptures() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }
        let directory = try makeInspectorFixtureDirectory()
        defer { try? FileManager.default.removeItem(at: directory) }
        let samples = directory.appending(path: "samples", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: samples, withIntermediateDirectories: false)
        let png = samples.appending(path: "ridge.png")
        let binary = samples.appending(path: "payload.bin")
        try Data(repeating: 0, count: 12 * 1024).write(to: binary)

        let width = 640
        let height = 360
        let context = try #require(CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        let gradient = try #require(CGGradient(
            colorsSpace: CGColorSpaceCreateDeviceRGB(),
            colors: [
                CGColor(red: 0.05, green: 0.72, blue: 0.95, alpha: 1),
                CGColor(red: 0.08, green: 0.18, blue: 0.55, alpha: 1),
            ] as CFArray,
            locations: [0, 1]
        ))
        context.drawLinearGradient(
            gradient,
            start: CGPoint(x: 0, y: height),
            end: CGPoint(x: 0, y: 0),
            options: []
        )
        context.setFillColor(CGColor(red: 0.10, green: 0.24, blue: 0.36, alpha: 1))
        context.beginPath()
        context.move(to: CGPoint(x: 0, y: 0))
        context.addLine(to: CGPoint(x: 155, y: 235))
        context.addLine(to: CGPoint(x: 320, y: 105))
        context.addLine(to: CGPoint(x: 470, y: 285))
        context.addLine(to: CGPoint(x: width, y: 85))
        context.addLine(to: CGPoint(x: width, y: 0))
        context.closePath()
        context.fillPath()
        context.setFillColor(CGColor(red: 0.35, green: 0.72, blue: 0.85, alpha: 1))
        context.beginPath()
        context.move(to: CGPoint(x: 155, y: 235))
        context.addLine(to: CGPoint(x: 190, y: 205))
        context.addLine(to: CGPoint(x: 220, y: 230))
        context.addLine(to: CGPoint(x: 260, y: 180))
        context.addLine(to: CGPoint(x: 320, y: 105))
        context.closePath()
        context.fillPath()
        let pixels = try #require(context.makeImage())
        let pngData = try #require(NSBitmapImageRep(cgImage: pixels).representation(using: .png, properties: [:]))
        try pngData.write(to: png)

        let inspector = FileInspectorStore()
        inspector.browseWorkspace(path: directory.path, displayName: "Preview samples")
        let pane = RightPaneView(inspector: inspector, onExternalOpen: {}, onRevealInFinder: { _ in })
        let size = NSSize(width: 430, height: 460)
        let window = mountTestWindow(pane, size: size)
        defer { window.close() }

        let outputPath = ProcessInfo.processInfo.environment["ANULUS_INSPECTOR_EVIDENCE_DIR"]
        let appearances: [(String, NSAppearance.Name)] = [("light", .aqua), ("dark", .darkAqua)]
        for (name, url) in [("image-preview", png), ("non-text-card", binary)] {
            await inspector.requestOpenFile(at: url, line: nil, preferredMode: nil)
            for (appearance, appearanceName) in appearances {
                window.appearance = NSAppearance(named: appearanceName)
                _ = window.makeFirstResponder(nil)
                await pumpTestWindow(window)
                let content = try #require(window.contentView)
                #expect(collectAppKitViews(SourceEditorNSTextView.self, in: content).isEmpty)
                #expect(!window.isKeyWindow)

                let bounds = content.bounds
                let bitmap = try #require(NSBitmapImageRep(
                    bitmapDataPlanes: nil, pixelsWide: Int(bounds.width * 2), pixelsHigh: Int(bounds.height * 2),
                    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                    bytesPerRow: 0, bitsPerPixel: 0
                ))
                bitmap.size = bounds.size
                content.cacheDisplay(in: bounds, to: bitmap)
                let capture = try #require(bitmap.cgImage)
                #expect(capture.width == 860 && capture.height == 920)
                if let outputPath {
                    let output = URL(fileURLWithPath: outputPath, isDirectory: true)
                    let data = try #require(bitmap.representation(using: .png, properties: [:]))
                    try data.write(to: output.appending(path: "\(name)-\(appearance)@2x.png"), options: .atomic)
                }

                // Check the visible output since SwiftUI buttons can be virtual accessibility elements.
                // Exercise both Vision OCR and the accessibility fallback used on headless virtualized hosts.
                for preferAccessibilityFallback in [false, true] {
                    let pathLabel = preferAccessibilityFallback ? "accessibility fallback" : "Vision OCR"
                    let entries = try recognizeWindowText(
                        capture,
                        in: window,
                        recognitionLanguages: ["en-US"],
                        preferAccessibilityFallback: preferAccessibilityFallback
                    )
                    let recognized = entries.map(\.text).joined(separator: " ")
                    if url == png {
                        #expect(recognized.contains("PNG"), "\(pathLabel) missing PNG for \(name)-\(appearance)")
                        #expect(recognized.contains("640"), "\(pathLabel) missing 640 for \(name)-\(appearance)")
                    } else {
                        #expect(recognized.contains("payload.bin"), "\(pathLabel) missing payload.bin for \(name)-\(appearance)")
                        #expect(
                            recognized.contains(L10n.string("inspector.external_open")),
                            "\(pathLabel) missing external open for \(name)-\(appearance)"
                        )
                        #expect(
                            recognized.contains(L10n.string("inspector.menu.reveal_in_finder")),
                            "\(pathLabel) missing reveal in Finder for \(name)-\(appearance)"
                        )
                    }
                }
            }
        }
    }

    private static func pngFixture() throws -> Data {
        try #require(Data(base64Encoded: "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAYAAACddGYaAAAAFUlEQVR4nGP4z1D+H4YZGFb9b4BhALaEDdvKd/jpAAAAAElFTkSuQmCC"))
    }

    private static let svgFixture = Data("""
        <svg xmlns="http://www.w3.org/2000/svg" width="32" height="16" viewBox="0 0 32 16">
          <rect width="32" height="16" fill="#2796bd"/>
        </svg>
        """.utf8)

    private func makeInspectorFixtureDirectory() throws -> URL {
        let directory = FileManager.default.temporaryDirectory.appending(path: "anulus-inspector-\(UUID())")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        return directory
    }

    private func assertNonText(
        _ inspector: FileInspectorStore, reason: FileNonTextReason, size: Int64? = nil
    ) throws {
        let doc = try #require(inspector.document)
        guard case let .nonText(info) = doc.content else {
            Issue.record("Expected a non-text card for \(doc.displayName)")
            return
        }
        #expect(info.reason == reason)
        if let size { #expect(info.byteSize == size) }
        #expect(inspector.errorMessage == nil && inspector.previewImage == nil)
        #expect(!inspector.isTextDocument && !inspector.isEditableDocument)
        #expect(!inspector.isDirty && !inspector.canSave)
    }

    // MARK: - 4. Master-Detail Settings (Real Host, Discovery, Probe, Validation, Round-Trip & Redaction)

    @Test("Master-Detail settings load, deduplicate discovered tools, probe executables, validate quotes/IDs, preserve advanced fields, and redact errors")
    func settingsMasterDetailDiscoveryValidationRoundTripAndRedaction() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let fixture = try SettingsAndStatsHostFixture()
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

        let settingsStore = SettingsStore(host: host, pathEnv: fixture.pathEnv)
        defer { settingsStore.teardown() }

        await settingsStore.load()
        #expect(settingsStore.errorMessage == nil)
        #expect(settingsStore.drafts.count == 2)
        #expect(settingsStore.confirmBeforeDispatch == false)
        #expect(settingsStore.skipAutoVerify == false)
        #expect(settingsStore.strictDirect == false)
        #expect(settingsStore.externalEditorText.contains("zed"))

        // Discovery deduplication by ID, command, basename, and resolved path.
        let binPath = fixture.root.appending(path: "bin/example-agent").path
        let syntheticDiscovered: [DiscoveredAgentInfo] = [
            DiscoveredAgentInfo(
                id: "sample",
                displayName: "Duplicate by ID",
                command: "other-cmd",
                resolvedPath: "/opt/bin/other-cmd",
                protocol: .acp,
                adapter: .configured,
                defaultArgs: []
            ),
            DiscoveredAgentInfo(
                id: "alias-agent",
                displayName: "Duplicate by Command",
                command: "example-agent",
                resolvedPath: binPath,
                protocol: .acp,
                adapter: .configured,
                defaultArgs: []
            ),
            DiscoveredAgentInfo(
                id: "gemini",
                displayName: "Gemini CLI",
                command: "gemini",
                resolvedPath: "/opt/homebrew/bin/gemini",
                protocol: .acp,
                adapter: .configured,
                defaultArgs: ["--experimental-acp"]
            ),
        ]
        let filtered = SettingsValidation.filterUnconfiguredDiscovered(
            syntheticDiscovered,
            configured: settingsStore.drafts,
            probe: { cmd in
                probeCommandExecutable(command: cmd, pathEnv: fixture.pathEnv)
            }
        )
        #expect(filtered.map(\.id) == ["gemini"])

        // Unique ID collision avoidance.
        #expect(SettingsValidation.uniqueEngineId(base: "codex-tool", existing: settingsStore.drafts) == "codex-tool-2")
        #expect(SettingsValidation.uniqueEngineId(base: "fresh", existing: settingsStore.drafts) == "fresh")

        // Live executable probe: found executable vs missing binary.
        let foundProbe = probeCommandExecutable(command: "example-agent", pathEnv: fixture.pathEnv)
        #expect(foundProbe.executable)
        let canonicalBinPath = URL(fileURLWithPath: binPath).resolvingSymlinksInPath().path
        let canonicalResolved = foundProbe.resolvedPath.map { URL(fileURLWithPath: $0).resolvingSymlinksInPath().path }
        #expect(canonicalResolved == canonicalBinPath)
        let missingProbe = probeCommandExecutable(command: "anulus-nonexistent-binary-xyz", pathEnv: fixture.pathEnv)
        #expect(!missingProbe.executable)

        // Validation: unbalanced external editor quotes.
        let bytesBeforeInvalid = try Data(contentsOf: fixture.config)
        settingsStore.externalEditorText = "zed --wait \"unclosed"
        let badEditorSave = await settingsStore.save()
        #expect(badEditorSave == nil)
        #expect(settingsStore.errorMessage == L10n.string("settings.error.editor_quotes"))
        #expect(try Data(contentsOf: fixture.config) == bytesBeforeInvalid)
        settingsStore.externalEditorText = "zed --wait"

        // Validation: invalid ID & duplicate ID.
        #expect(!SettingsValidation.isValidEngineId(""))
        #expect(!SettingsValidation.isValidEngineId(".."))
        #expect(!SettingsValidation.isValidEngineId("bad/id"))
        #expect(SettingsValidation.isValidEngineId("tool_1.a-b"))
        #expect(!SettingsValidation.isValidEnvKey("ANULUS_SESSION_TOKEN"))
        #expect(SettingsValidation.isValidEnvKey("CUSTOM_FLAG"))

        let dupId = settingsStore.addCustomTool()
        settingsStore.updateSelectedDraft { draft in
            draft.engineId = "sample"
            draft.program = "example-agent"
        }
        #expect(SettingsValidation.hasIdConflict(for: dupId, in: settingsStore.drafts))
        #expect(await settingsStore.save() == nil)
        #expect(settingsStore.errorMessage == L10n.string("settings.error.engine_duplicate"))

        // Validation: unbalanced argument quotes.
        settingsStore.updateSelectedDraft { draft in
            draft.engineId = "extra-cli"
            draft.argsText = "--flag \"unterminated"
        }
        #expect(await settingsStore.save() == nil)
        #expect(settingsStore.errorMessage == L10n.string("settings.error.engine_args"))

        // Validation: reserved ANULUS_* env key.
        settingsStore.updateSelectedDraft { draft in
            draft.argsText = "--acp"
            draft.envEntries = [EnvEntryDraft(key: "ANULUS_SESSION_TOKEN", value: "forbidden")]
        }
        #expect(await settingsStore.save() == nil)
        #expect(settingsStore.errorMessage == L10n.string("settings.error.engine_env"))

        // Secret redaction on FFI save error (NUL byte in secret env value must never echo back).
        let secretCandidate = "top-secret-candidate-value-9942"
        settingsStore.updateSelectedDraft { draft in
            draft.envEntries = [EnvEntryDraft(key: "EXAMPLE_SECRET_KEY", value: "\(secretCandidate)\0")]
        }
        #expect(await settingsStore.save() == nil)
        let saveErr = try #require(settingsStore.errorMessage)
        #expect(!saveErr.contains(secretCandidate))
        #expect(!saveErr.contains(SettingsAndStatsHostFixture.engineSecret))
        #expect(!saveErr.contains(SettingsAndStatsHostFixture.proxySecret))
        #expect(!saveErr.contains("ANULUS_SESSION_TOKEN"))

        let syntheticRedacted = SettingsValidation.localizeSaveError(
            AnulusFfiError.Invalid(message: "proxy \(SettingsAndStatsHostFixture.proxySecret) parse failure")
        )
        #expect(!syntheticRedacted.contains(SettingsAndStatsHostFixture.proxySecret))

        // Valid atomic save: updates choices and preserves all unexposed advanced fields across round-trip.
        settingsStore.updateSelectedDraft { draft in
            draft.envEntries = [EnvEntryDraft(key: "DEMO_MODE", value: "1")]
        }
        settingsStore.confirmBeforeDispatch = true
        settingsStore.skipAutoVerify = true
        settingsStore.strictDirect = true
        let saved = try #require(await settingsStore.save())
        #expect(saved.choices.engines.contains("extra-cli"))
        appStore.applySavedSettings(choices: saved.choices, externalEditor: saved.externalEditor)
        #expect(appStore.choices.engines.contains("extra-cli"))

        let reloadedSettings = try host.runtimeSettings()
        #expect(reloadedSettings.confirmBeforeDispatch)
        #expect(reloadedSettings.skipAutoVerify)
        #expect(reloadedSettings.strictDirect)
        #expect(reloadedSettings.externalEditor == ["zed", "--wait"])

        let reloadedEngines = try host.configuredEngines()
        let inferred = try #require(reloadedEngines.first { $0.id == "codex-tool" })
        #expect(inferred.protocol == .codex)
        #expect(inferred.codexSandbox == "workspace-write")
        #expect(inferred.codexApprovalPolicy == "on-request")
        let preservedSample = try #require(reloadedEngines.first { $0.id == "sample" })
        #expect(preservedSample.adapter == .configured)
        #expect(preservedSample.homeMode == .isolated)
        #expect(preservedSample.enforceLandlock == false)
        #expect(preservedSample.modelArg == "--model")
        #expect(preservedSample.defaultFamily == "sample-family")
        #expect(preservedSample.protocolModelArg == "--proto-model")
        #expect(preservedSample.readOnlyArgs == ["--legacy-ro"])
        #expect(preservedSample.protocolReadOnlyArgs == ["--ro"])
        #expect(preservedSample.protocolEnv["EXAMPLE_API_KEY"] == SettingsAndStatsHostFixture.engineSecret)
        #expect(preservedSample.protocolEnvUnset == ["OLD_VAR"])

        let preservedCodex = try #require(reloadedEngines.first { $0.id == "codex-tool" })
        #expect(preservedCodex.codexSandbox == "workspace-write")
        #expect(preservedCodex.codexApprovalPolicy == "on-request")
    }

    @Test("Late command probes cannot replace the state of an edited, switched, added or deleted tool")
    func settingsIgnoreLateCommandProbes() async throws {
        enum Change: CaseIterable {
            case edit, select, addDiscovered, deleteLast, deleteWithRemaining
        }
        let fastPath = "/fixtures/fast-tool"
        let discovered = DiscoveredAgentInfo(
            id: "discovered", displayName: "Discovered Tool", command: "discovered-tool",
            resolvedPath: "/fixtures/discovered-tool", protocol: .acp, adapter: .configured, defaultArgs: []
        )

        for change in Change.allCases {
            let gate = BackgroundCallGate()
            defer { gate.release() }
            let store = SettingsStore(host: nil, probeProvider: { command, _ in
                if command == "slow-tool" {
                    gate.waitForRelease()
                    return CommandProbeInfo(executable: true, resolvedPath: "/fixtures/slow-tool")
                }
                return CommandProbeInfo(executable: true, resolvedPath: fastPath)
            })
            defer { store.teardown() }
            var slow = EngineDraftItem.custom(assignedId: "slow")
            slow.program = "slow-tool"
            var fast = EngineDraftItem.custom(assignedId: "fast")
            fast.program = "fast-tool"
            store.drafts = change == .select || change == .deleteWithRemaining ? [slow, fast] : [slow]
            store.selectDraft(slow.id)
            let oldProbe = try #require(store.probeTask)
            try await waitUntilAsync(timeout: .seconds(8)) { gate.hasStarted }

            let expected: CommandProbeState
            switch change {
            case .edit:
                store.updateSelectedDraft { $0.program = "fast-tool" }
                expected = .found(fastPath)
            case .select:
                store.selectDraft(fast.id)
                expected = .found(fastPath)
            case .addDiscovered:
                store.addDiscoveredAgent(discovered)
                expected = .found(discovered.resolvedPath)
            case .deleteLast:
                store.deleteSelectedTool()
                expected = .idle
            case .deleteWithRemaining:
                store.deleteSelectedTool()
                expected = .found(fastPath)
            }
            #expect(oldProbe.isCancelled)
            await store.probeTask?.value
            #expect(store.commandProbeState == expected)
            gate.release()
            await oldProbe.value
            #expect(store.commandProbeState == expected)
        }
    }

    @Test("Discovery deduplication reads the executable cache without probing on the main thread")
    func settingsDiscoveryUsesCachedCommandPaths() async throws {
        let gate = BackgroundCallGate()
        defer { gate.release() }
        let agent = DiscoveredAgentInfo(
            id: "discovered", displayName: "Discovered Tool", command: "discovered-tool",
            resolvedPath: "/fixtures/discovered-tool", protocol: .acp, adapter: .configured, defaultArgs: []
        )
        let store = SettingsStore(host: nil, probeProvider: { _, _ in
            if Thread.isMainThread {
                Issue.record("Reading the discovered list must not probe executables synchronously")
            } else {
                gate.waitForRelease()
            }
            return CommandProbeInfo(executable: true, resolvedPath: agent.resolvedPath)
        })
        var configured = EngineDraftItem.custom(assignedId: "configured")
        configured.program = "alias-tool"
        store.drafts = [configured]
        store.discoveredAgents = [agent]
        store.selectDraft(configured.id)
        let probe = try #require(store.probeTask)
        try await waitUntilAsync(timeout: .seconds(8)) { gate.hasStarted }
        #expect(store.unconfiguredDiscoveredAgents == [agent])
        gate.release()
        await probe.value
        #expect(store.unconfiguredDiscoveredAgents.isEmpty)
    }

    // MARK: - 5. Statistics Filtering, 3-Format Decoupled Export & Diagnostics

    @Test("Only the latest statistics request can publish its result or end loading")
    func statsIgnoreOutOfOrderReloads() async throws {
        let fixture = try SettingsAndStatsHostFixture()
        try fixture.seedLedgerRuns()
        let host = try fixture.open()
        defer { host.closeHost() }
        let previousReport = try host.statsReport(workspace: SettingsAndStatsHostFixture.workspaceAlpha, hostFilter: nil)
        let currentReport = try host.statsReport(workspace: nil, hostFilter: "host-mac-b")
        try #require(previousReport != currentReport)

        for oldRequestFails in [false, true] {
            let oldGate = BackgroundCallGate()
            let newGate = BackgroundCallGate()
            defer {
                oldGate.release()
                newGate.release()
            }
            let stub = StatsReloadStubHost { filter in
                switch (filter.workspace, filter.hostFilter, filter.startRfc3339) {
                case (SettingsAndStatsHostFixture.workspaceAlpha, nil, "2026-12-13T00:00:00Z"):
                    oldGate.waitForRelease()
                    if oldRequestFails { throw AnulusFfiError.Closed }
                    return previousReport
                case (nil, "host-mac-b", "2026-12-05T00:00:00Z"):
                    newGate.waitForRelease()
                    return currentReport
                default:
                    Issue.record("Unexpected statistics filters")
                    throw AnulusFfiError.Closed
                }
            }
            let store = StatsStore(host: stub, now: { Date(timeIntervalSince1970: 1_797_724_800) })
            store.selectedTimeRange = .last7Days
            store.selectedWorkspace = SettingsAndStatsHostFixture.workspaceAlpha
            let old = Task { await store.reload() }
            try await waitUntilAsync(timeout: .seconds(3)) { oldGate.hasStarted }
            store.selectedWorkspace = nil
            store.selectedHost = "host-mac-b"
            store.selectedTimeRange = .last15Days
            let latest = Task { await store.reload() }
            try await waitUntilAsync(timeout: .seconds(3)) { newGate.hasStarted }

            if oldRequestFails {
                oldGate.release()
                await old.value
                #expect(store.isLoading)
                #expect(store.errorMessage == nil)
            }
            newGate.release()
            await latest.value
            oldGate.release()
            await old.value
            #expect(store.report == currentReport)
            #expect(store.reportTimeRange == .last15Days)
            #expect(store.errorMessage == nil)
            #expect(!store.isLoading)
        }
    }

    @Test("Statistics uses the same UTC bounds for loading and export")
    func statsTimeRangesShareBoundsWithExport() async throws {
        let fixture = try SettingsAndStatsHostFixture()
        try fixture.seedLedgerRuns()
        let host = try fixture.open()
        defer { host.closeHost() }
        let report = try host.statsReport(workspace: nil, hostFilter: nil)
        let loaded = Mutex<[StatsFilterInput]>([])
        let exported = Mutex<[StatsFilterInput]>([])
        let stub = StatsReloadStubHost(
            loadReport: { filter in
                loaded.withLock { $0.append(filter) }
                return report
            },
            exportReport: { filter in
                exported.withLock { $0.append(filter) }
                return "fixture"
            }
        )
        let fixedDate = try Date("2026-12-20T03:02:01Z", strategy: .iso8601)
        var now = fixedDate
        let store = StatsStore(host: stub, now: { now })
        #expect(store.selectedTimeRange == .all)
        store.selectedWorkspace = "ws-alpha"
        store.selectedHost = "host-mac-b"

        for (range, start) in [
            (StatsTimeRange.last7Days, "2026-12-13T03:02:01Z"),
            (.last15Days, "2026-12-05T03:02:01Z"),
            (.last30Days, "2026-11-20T03:02:01Z"),
            (.all, nil),
        ] {
            now = fixedDate
            store.selectedTimeRange = range
            await store.reload()
            now.addTimeInterval(600)
            let expected = StatsFilterInput(
                workspace: "ws-alpha", hostFilter: "host-mac-b", startRfc3339: start, endRfc3339: nil
            )
            #expect(loaded.withLock { $0.last } == expected)
            for format in [StatsFormat.json, .csv, .markdown] {
                #expect(try await store.generateExportContent(format: format) == "fixture")
                #expect(exported.withLock { $0.last } == expected)
            }
        }
    }

    @Test("Statistics formatting keeps compact units and distinguishes unavailable metrics")
    func statsFormatterBoundaries() {
        #expect(StatsFormatter.compactTokens(9_320_000_000) == "9.32B")
        #expect(StatsFormatter.compactTokens(142_500_000) == "142.5M")
        #expect(StatsFormatter.compactTokens(38_400) == "38.4K")
        #expect(StatsFormatter.compactTokens(950) == "950")
        #expect(StatsFormatter.compactTokens(999_999) == "1M")
        #expect(StatsFormatter.formatDuration(45) == "45s")
        #expect(StatsFormatter.formatDuration(59.8) == "1m 0s")
        #expect(StatsFormatter.formatDuration(372) == "6m 12s")
        #expect(StatsFormatter.formatDurationInt(3_900) == "1h 05m")
        #expect(StatsFormatter.formatDuration(nil) == "—")
        #expect(StatsFormatter.firstPassRate(passed: 0, rework: 0) == nil)
        #expect(StatsFormatter.firstPassRate(passed: 0, rework: 5) == 0)
        #expect(StatsFormatter.firstPassRate(passed: 7, rework: 3) == 0.7)
        #expect(StatsFormatter.formatUSD(nil) == "—")
        #expect(StatsFormatter.formatUSD(0) == "$0")
        #expect(StatsFormatter.formatUSD(0.0025) == "$0.0025")
        #expect(StatsFormatter.formatUSD(3_264) == "$3,264")
        #expect(StatsFormatter.costPerMillion(cost: 0, tokens: 1_000_000) == nil)
        #expect(StatsFormatter.costPerMillion(cost: 2, tokens: 0) == nil)
        #expect(StatsFormatter.costPerMillion(cost: 2, tokens: 4_000_000) == 0.5)
        let tokens = StatsTokenTotalsInfo(input: "100", output: "20", cacheRead: "40", cacheWrite: "5", reasoning: "15")
        #expect(StatsFormatter.totalTokens(tokens) == 165)
    }

    @Test("Recent runs show the newest 25 ledger entries first")
    func recentStatsRunsAreNewestFirst() async throws {
        let fixture = try SettingsAndStatsHostFixture()
        let runs = fixture.root.appending(path: "\(SettingsAndStatsHostFixture.workspaceAlpha)/runs")
        try FileManager.default.createDirectory(at: runs, withIntermediateDirectories: true)
        let rows = (0..<30).reversed().map { index in
            let timestamp = String(format: "2026-12-19T03:00:%02dZ", index)
            return #"{"ts":"\#(timestamp)","event_id":"ev-\#(index)","host":"host-mac-a","task_id":"TASK-\#(index)","role":"L3","event":"delivered","brief_version":"v2"}"#
        }
        try (rows.joined(separator: "\n") + "\n").write(
            to: runs.appending(path: "host-mac-a.jsonl"), atomically: true, encoding: .utf8
        )
        let host = try fixture.open()
        defer { host.closeHost() }
        let store = StatsStore(host: host)
        await store.reload()
        #expect(store.recentRuns.map(\.taskId) == (5..<30).reversed().map { "TASK-\($0)" })
        #expect(store.recentRuns.first?.briefVersion == "v2")
    }

    @Test("StatsStore loads multi-dimensional metrics, filters by workspace/host, exports JSON/CSV/Markdown, and DiagnosticsFormatter summarizes cleanly")
    func statsFilteringThreeFormatExportAndDiagnostics() async throws {
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let fixture = try SettingsAndStatsHostFixture()
        try fixture.seedLedgerRuns()
        let host = try fixture.open()
        defer { host.closeHost() }

        let statsStore = StatsStore(
            host: host,
            knownWorkspaces: [SettingsAndStatsHostFixture.workspaceAlpha, "known-empty"],
            now: { Date(timeIntervalSince1970: 1_798_588_800) }
        )
        await statsStore.reload()
        #expect(statsStore.errorMessage == nil)
        let fullReport = try #require(statsStore.report)
        #expect(fullReport.overall.totalRuns >= 2)
        #expect(!fullReport.byModelFamily.isEmpty)
        #expect(!fullReport.byEngine.isEmpty)
        #expect(!fullReport.byWorkspace.isEmpty)
        #expect(statsStore.availableWorkspaces.contains(SettingsAndStatsHostFixture.workspaceAlpha))
        #expect(statsStore.availableWorkspaces.contains(SettingsAndStatsHostFixture.workspaceBeta))
        #expect(statsStore.availableHosts.contains("host-mac-a"))
        #expect(statsStore.availableHosts.contains("host-mac-b"))

        // Filter by workspace.
        statsStore.selectedWorkspace = SettingsAndStatsHostFixture.workspaceAlpha
        await statsStore.reload()
        let wsReport = try #require(statsStore.report)
        #expect(!wsReport.runs.isEmpty)
        #expect(wsReport.runs.allSatisfy { $0.workspace == SettingsAndStatsHostFixture.workspaceAlpha })

        // Filter by host.
        statsStore.selectedWorkspace = nil
        statsStore.selectedHost = "host-mac-b"
        await statsStore.reload()
        let hostReport = try #require(statsStore.report)
        #expect(!hostReport.runs.isEmpty)
        #expect(hostReport.runs.allSatisfy { $0.host == "host-mac-b" })
        statsStore.selectedTimeRange = .last7Days
        await statsStore.reload()
        #expect(statsStore.report?.runs.isEmpty == true)
        #expect(statsStore.availableWorkspaces == ["known-empty", "ws-alpha", "ws-beta"])
        #expect(statsStore.availableHosts == ["host-mac-a", "host-mac-b"])

        // Decoupled 3-format export + atomic file write verification.
        statsStore.selectedTimeRange = .all
        statsStore.selectedHost = nil
        let exportDir = fixture.root.appending(path: "exports", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: exportDir, withIntermediateDirectories: true)

        let jsonText = try await statsStore.generateExportContent(format: .json)
        let jsonURL = exportDir.appending(path: StatsFormatter.defaultExportFilename(for: .json))
        try statsStore.writeExport(jsonText, to: jsonURL)
        let parsedJson = try JSONSerialization.jsonObject(with: Data(contentsOf: jsonURL)) as? [String: Any]
        #expect(parsedJson?["overall"] != nil)

        let csvText = try await statsStore.generateExportContent(format: .csv)
        let csvURL = exportDir.appending(path: StatsFormatter.defaultExportFilename(for: .csv))
        try statsStore.writeExport(csvText, to: csvURL)
        #expect(try String(contentsOf: csvURL, encoding: .utf8).hasPrefix("view,group,"))

        let mdText = try await statsStore.generateExportContent(format: .markdown)
        let mdURL = exportDir.appending(path: StatsFormatter.defaultExportFilename(for: .markdown))
        try statsStore.writeExport(mdText, to: mdURL)
        let mdSaved = try String(contentsOf: mdURL, encoding: .utf8)
        #expect(mdSaved.contains("#"))
        #expect(mdSaved.contains("|"))

        // Diagnostics summary (empty and populated).
        let emptyDiag = DiagnosticsFormatter.summary(from: [:])
        #expect(emptyDiag == L10n.string("diagnostics.empty"))

        let populatedDiag = DiagnosticsFormatter.summary(from: ["mcp.status": "ready", "config.mode": "valid"])
        #expect(populatedDiag == "config.mode: valid\nmcp.status: ready")
    }

    // MARK: - Helpers

    @Test("Native unsaved-file alert saves and discards the action captured on presentation")
    func nativeUnsavedInspectorAlertActions() async throws {
        let temp = FileManager.default.temporaryDirectory.appending(path: "anulus-alert-\(UUID())")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let file = temp.appending(path: "sample.txt")
        try Data("original\n".utf8).write(to: file)

        let inspector = FileInspectorStore()
        await inspector.openFile(at: file, line: nil, preferredMode: .source)
        let window = mountTestWindow(RightPaneView(inspector: inspector, onExternalOpen: {}))
        defer { window.close() }
        await pumpTestWindow(window)

        for (label, save) in [(L10n.string("action.save"), true), (L10n.string("action.discard"), false)] {
            inspector.draftText = save ? "saved\n" : "discarded\n"
            inspector.requestNavigateBack()
            let sheet = try await waitForNativeSheet(in: window)
            let button = try #require(findAppKitView(NSButton.self, in: sheet.contentView) { $0.title == label })
            #expect(button.sendAction(button.action, to: button.target))
            try await waitUntilAsync(timeout: .seconds(3)) { inspector.mode == .files && window.attachedSheet == nil }
            #expect(inspector.pendingUnsavedAction == nil)
            #expect(try Data(contentsOf: file) == Data("saved\n".utf8))
            await inspector.openFile(at: file, line: nil, preferredMode: .source)
        }
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
    }

    @Test("Unverifiable external files block ordinary saving and preserve the draft")
    func inspectorUnverifiableBaselineNeverOverwrites() async throws {
        let temp = FileManager.default.temporaryDirectory.appending(path: "anulus-save-\(UUID())")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let file = temp.appending(path: "sample.txt")
        let app = AppStore()
        app.rightInspectorVisible = false
        let inspector = app.inspector
        let large = Data(repeating: 0x41, count: Int(FileInspectorStore.maxFileSizeBytes) + 1)
        for external in [large, Data([0xFF, 0xFE]), nil] {
            try Data("original".utf8).write(to: file)
            await inspector.openFile(at: file, line: nil, preferredMode: .preview)
            inspector.draftText = "my local edits"
            if let external {
                try external.write(to: file, options: .atomic)
            } else {
                try FileManager.default.removeItem(at: file)
            }
            #expect(await inspector.checkForExternalChanges() == .unavailable)
            await app.saveInspectedFile()
            #expect(inspector.isDirty)
            #expect(inspector.draftText == "my local edits")
            #expect(inspector.saveErrorMessage == L10n.string("inspector.save_baseline_unavailable"))
            #expect(app.rightInspectorVisible)
            #expect((try? Data(contentsOf: file)) == external)
            app.rightInspectorVisible = false
            #expect(await inspector.overwriteSave())
            #expect(try Data(contentsOf: file) == Data("my local edits".utf8))
        }
    }

    @Test("Marked text protects a CRLF draft and external reload rotates the undo baseline")
    func inspectorMarkedTextAndCRLFRoundTrip() async throws {
        let temp = FileManager.default.temporaryDirectory.appending(path: "anulus-ime-\(UUID())")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let file = temp.appending(path: "sample.txt")
        let initial = "first\r\nsecond\r\nthird\r\n"
        try Data(initial.utf8).write(to: file)
        let inspector = FileInspectorStore()
        await inspector.openFile(at: file, line: 3, preferredMode: .source)
        #expect(inspector.document?.highlightedLine == 3)
        #expect(inspector.document?.lines == ["first", "second", "third", ""])
        #expect(inspector.draftLineCount == 4)
        let token = inspector.documentLoadToken
        let window = mountTestWindow(RightPaneView(inspector: inspector, onExternalOpen: {}))
        defer { window.close() }
        await pumpTestWindow(window)
        let source = try #require(findAppKitView(SourceEditorNSTextView.self, in: window.contentView))
        _ = window.makeFirstResponder(source)
        source.setMarkedText("拼", selectedRange: NSRange(location: 1, length: 0), replacementRange: NSRange(location: 0, length: 0))
        #expect(source.hasMarkedText())
        #expect(inspector.isComposingText)
        #expect(!inspector.isDirty)

        let external = "external\r\nsecond\r\nthird\r\n"
        try Data(external.utf8).write(to: file, options: .atomic)
        #expect(await inspector.checkForExternalChanges() == .conflictDetected)
        #expect(await inspector.checkForExternalChanges() == .conflictDetected)
        #expect(inspector.documentLoadToken == token)
        #expect(inspector.draftText == initial)
        #expect(source.hasMarkedText())

        source.unmarkText()
        #expect(!inspector.isComposingText)
        await inspector.reloadFromDisk()
        await pumpTestWindow(window)
        let cleanToken = inspector.documentLoadToken
        let replacesExternal = "changed\r\nsecond\r\nthird\r\n"
        try Data(replacesExternal.utf8).write(to: file, options: .atomic)
        let deadline = ContinuousClock.now + .seconds(4)
        while inspector.documentLoadToken == cleanToken && ContinuousClock.now < deadline {
            await inspector.checkForExternalChanges()
            await pumpTestWindow(window)
        }
        #expect(inspector.documentLoadToken != cleanToken)
        await pumpTestWindow(window)
        #expect(source.string == replacesExternal)
        #expect(source.undoManager?.canUndo == false)
        inspector.draftText = replacesExternal.replacingOccurrences(of: "third", with: "third edited")
        #expect(await inspector.saveCurrentDocument())
        #expect(try Data(contentsOf: file) == Data("changed\r\nsecond\r\nthird edited\r\n".utf8))
    }

    @Test("Composer, source editor, and settings keep independent undo managers")
    func editorUndoManagersAreIndependent() async throws {
        let temp = FileManager.default.temporaryDirectory.appending(path: "anulus-undo-\(UUID())")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let file = temp.appending(path: "sample.txt")
        try Data("source".utf8).write(to: file)

        let app = AppStore()
        app.isLoading = false
        var overview = AppStore.emptyOverview
        overview.sessions = [
            makeSampleSession(id: "a", role: .l2Interactive, workspace: "a", state: .ready),
            makeSampleSession(id: "b", role: .l2Interactive, workspace: "a", state: .ready)
        ]
        app.applyOverview(overview)
        await app.inspector.openFile(at: file, line: nil, preferredMode: .source)
        let controller = mountMainWindowController(store: app, size: NSSize(width: 1180, height: 740))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        let settingsEditorWindow = mountTestWindow(
            PlainMonospacedEditor(text: .constant("settings"), accessibilityLabel: "Settings editor")
                .frame(height: 40),
            size: NSSize(width: 400, height: 120)
        )
        defer { settingsEditorWindow.close() }
        await pumpTestWindow(window)
        await pumpTestWindow(settingsEditorWindow)
        let composer = try #require(findAppKitView(ComposerNSTextView.self, in: window.contentView))
        let editor = try #require(findAppKitView(SourceEditorNSTextView.self, in: window.contentView))
        let settings = try #require(findAppKitView(NSTextView.self, in: settingsEditorWindow.contentView) {
            $0.accessibilityLabel() == "Settings editor"
        })
        let composerUndo = try #require(composer.undoManager)
        let editorUndo = try #require(editor.undoManager)
        let settingsUndo = try #require(settings.undoManager)
        #expect(composerUndo !== editorUndo)
        #expect(settingsUndo !== composerUndo && settingsUndo !== editorUndo)
        #expect(editorUndo !== window.undoManager)

        _ = window.makeFirstResponder(editor)
        editor.insertText(" edited", replacementRange: NSRange(location: 6, length: 0))
        await pumpTestWindow(window)
        #expect(editorUndo.canUndo)
        _ = window.makeFirstResponder(composer)
        composer.insertText("message", replacementRange: NSRange(location: 0, length: 0))
        await pumpTestWindow(window)
        #expect(composerUndo.canUndo)
        app.selectSession("b")
        await pumpTestWindow(window)
        #expect(editorUndo.canUndo)
        editorUndo.undo()
        #expect(editor.string == "source")
        #expect(app.sessionStores["a"]?.composerText == "message")
    }

    @Test("Independent settings and stats windows coexist without modal sheets and a slow save cannot close a replacement settings store")
    func nativePanelSwitchAndLateSettingsSave() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let gate = BackgroundCallGate()
        defer { gate.release() }
        let host = SettingsSaveStubHost(gate: gate)
        let app = AppStore()
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: [], engines: []), initialOverview: AppStore.emptyOverview)
        defer { app.shutdown() }
        let controller = mountMainWindowController(store: app)
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)

        let stats = StatsStore(host: nil)
        stats.errorMessage = "Retained"
        app.openStatsWindow(seeded: stats)
        let statsWin = try #require(app.statsWindow)
        #expect(statsWin !== window)
        #expect(window.attachedSheet == nil)
        #expect(app.activeStatsStore === stats)

        // Opening Settings presents an independent non-modal NSWindow without closing Stats window.
        let settings = SettingsStore(host: host)
        app.openSettingsWindow(seeded: settings)
        let settingsWin = try #require(app.settingsWindow)
        #expect(settingsWin !== window)
        #expect(settingsWin !== statsWin)
        #expect(window.attachedSheet == nil)
        #expect(app.activeStatsStore === stats)
        #expect(stats.errorMessage == "Retained")
        #expect(app.activeSettingsStore === settings)

        // Repeating openSettingsWindow reuses the exact same NSWindow instance.
        app.openSettingsWindow()
        #expect(app.settingsWindow === settingsWin)
        #expect(app.activeSettingsStore === settings)

        let save = Task {
            guard let result = await settings.save() else { return }
            app.applySavedSettings(choices: result.choices, externalEditor: result.externalEditor, from: settings)
        }
        try await waitUntilAsync(timeout: .seconds(8)) { gate.hasStarted }
        app.closeSettingsWindow()
        #expect(settings.isSaving)

        let replacement = SettingsStore(host: host)
        app.openSettingsWindow(seeded: replacement)
        #expect(app.settingsWindow === settingsWin)
        #expect(app.activeSettingsStore === replacement)

        gate.release()
        await save.value
        #expect(app.activeSettingsStore === replacement)
        #expect(app.settingsWindow?.isVisible == true)
        #expect(app.choices.profiles == ["updated"])
        #expect(app.globalErrorBanner == nil)
        #expect(await settings.save() == nil)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
    }

    @Test("A3: OKLCH 3-state syntax contrast, 4.5pt inline code pills, 4.5pt editor line spacing, PlanChecklistBar success tint, and clarified Stats column")
    func a3OklchInlinePillsCodeSpacingPlanSuccessAndStatsLabels() async throws {
        TestWindowSupport.ensureBackgroundHost()
        defer { L10n.resetConfigurationForTesting() }

        // 1. OKLCH 3-state palette maintains readable WCAG contrast on Light / Dark / Increased Contrast.
        let lightCanvas = NSColor(srgbRed: 1, green: 1, blue: 1, alpha: 1)
        let darkCanvas = NSColor(srgbRed: 0.125, green: 0.129, blue: 0.141, alpha: 1)
        let lightPalette = MarkdownVisualPalette.forTheme(dark: false, increasedContrast: false)
        let lightHC = MarkdownVisualPalette.forTheme(dark: false, increasedContrast: true)
        let darkPalette = MarkdownVisualPalette.forTheme(dark: true, increasedContrast: false)
        let darkHC = MarkdownVisualPalette.forTheme(dark: true, increasedContrast: true)

        for token in [SyntaxTokenKind.keyword, .string, .number, .heading] {
            #expect(ColorMath.contrastRatio(foreground: lightPalette.nsColor(for: token), over: lightCanvas) >= 4.5)
            #expect(ColorMath.contrastRatio(foreground: lightHC.nsColor(for: token), over: lightCanvas) >= 7.0)
            #expect(ColorMath.contrastRatio(foreground: darkPalette.nsColor(for: token), over: darkCanvas) >= 5.5)
            #expect(ColorMath.contrastRatio(foreground: darkHC.nsColor(for: token), over: darkCanvas) >= 7.5)
        }
        #expect(ColorMath.contrastRatio(foreground: lightPalette.inlineCodeText, over: lightPalette.inlineCodeBackground) >= 6.0)
        #expect(ColorMath.contrastRatio(foreground: darkPalette.inlineCodeText, over: darkPalette.inlineCodeBackground) >= 7.0)

        // 2. Core Text inline code uses custom pill attribute (no sharp TextKit backgroundColor) and 4.5pt radius.
        let md = "Run `cargo test --workspace` and inspect `Theme.swift`."
        let doc = await MarkdownRenderPipeline.shared.prepare(
            source: md, mmd: false, dark: false, contentWidth: 480, compact: true, baseDir: nil
        )
        guard case let .richText(block) = doc.blocks.first else {
            Issue.record("Expected richText block")
            return
        }
        let slice = try #require(RichTextAttributedBuilder.slices(from: block).first)
        let attributed = RichTextAttributedBuilder.attributedString(
            for: slice, compact: true, dark: false, increasedContrast: false
        )
        var pillRangeCount = 0
        var hasSharpBgOnPill = false
        attributed.enumerateAttribute(
            .anulusInlineCodePill,
            in: NSRange(location: 0, length: attributed.length),
            options: []
        ) { value, range, _ in
            if (value as? Bool) == true {
                pillRangeCount += 1
                if attributed.attribute(.backgroundColor, at: range.location, effectiveRange: nil) != nil {
                    hasSharpBgOnPill = true
                }
            }
        }
        #expect(pillRangeCount == 2)
        #expect(!hasSharpBgOnPill)
        #expect(RichInlinePillLayoutManager.inlineCodeCornerRadius == 4.5)

        let storage = NSTextStorage(attributedString: attributed)
        let lm = RichInlinePillLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 480, height: 400))
        lm.addTextContainer(container)
        storage.addLayoutManager(lm)
        lm.ensureLayout(for: container)
        let glyphRange = lm.glyphRange(for: container)
        let rects = lm.inlineCodePillRects(forGlyphRange: glyphRange, at: NSPoint(x: 3, y: 1.5))
        #expect(rects.count == 2)
        #expect(rects.allSatisfy { $0.width > 20 && $0.height >= 12 })

        // 3. SourceEditorTextView applies 4.5pt code line spacing across default, typing, and storage styles.
        #expect(ChromeMetrics.codeLineSpacing == 4.5)
        let sampleCode = "fn alpha() {\n    let x = 42;\n}\n"
        var bindingText = sampleCode
        let editorView = SourceEditorTextView(
            text: Binding(get: { bindingText }, set: { bindingText = $0 }),
            language: "rust",
            highlightedLine: nil,
            documentLoadToken: UUID(),
            scrollRequestCounter: 0,
            dark: false,
            increasedContrast: false,
            onSave: {}
        )
        let editorWin = mountTestWindow(editorView, size: NSSize(width: 520, height: 320))
        defer { editorWin.close() }
        await pumpTestWindow(editorWin)
        let tv = try #require(findAppKitView(SourceEditorNSTextView.self, in: editorWin.contentView))
        #expect(tv.defaultParagraphStyle?.lineSpacing == 4.5)
        let typingPara = tv.typingAttributes[.paragraphStyle] as? NSParagraphStyle
        #expect(typingPara?.lineSpacing == 4.5)
        let storagePara = tv.textStorage?.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        #expect(storagePara?.lineSpacing == 4.5)

        // 4. PlanChecklistBar completed step uses ChromePalette.success in both light and dark.
        #expect(PlanChecklistBar.stepColor(.completed, dark: false) == ChromePalette.success(dark: false))
        #expect(PlanChecklistBar.stepColor(.completed, dark: true) == ChromePalette.success(dark: true))

        // 5. Stats breakdown rework column clarifies verifier (VERIFY) role vs L3 attribution in both languages,
        // and needs_human history runs display green Auto-passed / 自验通过.
        L10n.configure(language: "zh-Hans")
        #expect(L10n.string("stats.metric.rework_rate") == "验收打回率")
        let zhTooltip = L10n.string("stats.metric.verify_rework_tooltip")
        #expect(zhTooltip.contains("VERIFY"))
        #expect(zhTooltip.contains("L3"))
        #expect(StatsFormatter.localizedEvent(.needsHuman) == "自验通过")

        L10n.configure(language: "en")
        #expect(L10n.string("stats.metric.rework_rate") == "Verify Rework")
        let enTooltip = L10n.string("stats.metric.verify_rework_tooltip")
        #expect(enTooltip.contains("VERIFY"))
        #expect(enTooltip.contains("L3"))
        #expect(StatsFormatter.localizedEvent(.needsHuman) == "Auto-passed")
        #expect(StatsView.eventColor(.needsHuman, dark: false) == ChromePalette.success(dark: false))
        #expect(StatsView.eventColor(.needsHuman, dark: true) == ChromePalette.success(dark: true))
    }

    @Test("A2/A3: Run Statistics opens via independent Statistics menu (Opt+Cmd+1..5), reuses single window across 5 modules, follows appearance, and tears down cleanly")
    func a3IndependentStatsWindowLifecycleMenuAndLayout() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let fixture = try SettingsAndStatsHostFixture()
        try fixture.seedLedgerRuns()
        let realHost = try fixture.open()
        let sampleReport = try realHost.statsReport(workspace: nil, hostFilter: nil)
        realHost.closeHost()

        let reloadCount = Mutex<Int>(0)
        let stubHost = StatsReloadStubHost { _ in
            reloadCount.withLock { $0 += 1 }
            return sampleReport
        }

        let app = AppStore()
        app.attachOpenedHost(
            stubHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["sample"]),
            initialOverview: AppStore.emptyOverview
        )
        defer { app.shutdown() }

        let mainController = mountMainWindowController(store: app)
        let mainWindow = try #require(mainController.window)
        defer { mainController.teardown() }
        await pumpTestWindow(mainWindow)

        app.openStatsWindow(section: .overview)
        let statsWindow = try #require(app.statsWindow)
        #expect(statsWindow !== mainWindow)
        #expect(mainWindow.attachedSheet == nil)
        #expect(statsWindow.accessibilityIdentifier() == "anulus-stats-window")
        #expect(statsWindow.styleMask.contains([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]))
        #expect(!statsWindow.isReleasedWhenClosed)
        #expect(statsWindow.minSize.width == StatsWindowController.minimumSize.width)
        #expect(statsWindow.minSize.height <= StatsWindowController.minimumSize.height)
        #expect(statsWindow.minSize.height >= StatsWindowController.minimumSize.height - 80)
        let expectedDefaultSize: NSSize
        if let visible = statsWindow.screen?.visibleFrame ?? NSScreen.main?.visibleFrame {
            let maxContent = statsWindow.contentRect(forFrameRect: visible).size
            expectedDefaultSize = NSSize(
                width: min(StatsWindowController.defaultSize.width, maxContent.width),
                height: min(StatsWindowController.defaultSize.height, maxContent.height)
            )
        } else {
            expectedDefaultSize = StatsWindowController.defaultSize
        }
        #expect(statsWindow.contentRect(forFrameRect: statsWindow.frame).size == expectedDefaultSize)
        #expect(StatsWindowController.defaultSize == NSSize(width: 1040, height: 720))
        #expect(StatsWindowController.minimumSize == NSSize(width: 840, height: 560))
        #expect(statsWindow.level == InspectionWindowPolicy.backgroundWindowLevel)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
        #expect(app.activeStatsStore?.selectedSection == .overview)

        try await waitUntilAsync(timeout: .seconds(5)) {
            reloadCount.withLock { $0 } >= 1 && app.activeStatsStore?.report != nil
        }
        await pumpTestWindow(statsWindow)
        #expect(!(statsWindow.firstResponder is NSButton))

        // Re-opening with a new target section reuses the exact NSWindow, switches section, and refreshes.
        let countBeforeRefocus = reloadCount.withLock { $0 }
        app.openStatsWindow(section: .usage)
        #expect(app.statsWindow === statsWindow)
        #expect(app.activeStatsStore?.selectedSection == .usage)
        try await waitUntilAsync(timeout: .seconds(5)) {
            reloadCount.withLock { $0 } > countBeforeRefocus
        }
        await pumpTestWindow(statsWindow)
        #expect(!(statsWindow.firstResponder is NSButton))

        // Switching through all remaining modules reuses the exact NSWindow and updates selectedSection.
        for section in [StatsSection.quality, .rhythm, .runs, .overview] {
            app.openStatsWindow(section: section)
            #expect(app.statsWindow === statsWindow)
            #expect(app.activeStatsStore?.selectedSection == section)
        }

        // Appearance changes propagate to the independent stats window.
        app.setColorScheme(.dark)
        #expect(statsWindow.appearance?.name == .darkAqua)
        app.setColorScheme(.light)
        #expect(statsWindow.appearance?.name == .aqua)

        // Cmd+W / performClose closes window and releases activeStore; shutdown tears down window completely.
        statsWindow.performClose(nil)
        #expect(app.activeStatsStore == nil)
        app.openStatsWindow(section: .quality)
        #expect(app.activeStatsStore?.selectedSection == .quality)
        await app.shutdown().value
        #expect(app.statsWindow == nil)
        #expect(app.activeStatsStore == nil)

        // Verify independent Statistics menu placement & Opt+Cmd+1..5 shortcuts in AnulusCommands,
        // removal from Window menu, and Charts-based five-module StatsView.
        let sourcesDir = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appending(path: "Sources/AnulusUI")
        let commandsSource = try String(contentsOf: sourcesDir.appending(path: "AnulusCommands.swift"), encoding: .utf8)
        #expect(commandsSource.contains("CommandMenu(L10n.string(\"menu.stats\"))"))
        #expect(!commandsSource.contains("CommandGroup(before: .windowList)"))
        #expect(!commandsSource.contains(".keyboardShortcut(\"0\", modifiers: [.option, .command])"))
        for (idx, sectionName) in [(1, ".overview"), (2, ".usage"), (3, ".quality"), (4, ".rhythm"), (5, ".runs")] {
            #expect(commandsSource.contains("store.openStatsWindow(section: \(sectionName))"))
            #expect(commandsSource.contains(".keyboardShortcut(\"\(idx)\", modifiers: [.option, .command])"))
        }
        #expect(!commandsSource.contains("openStatsSheet"))

        let statsViewSource = try String(contentsOf: sourcesDir.appending(path: "StatsView.swift"), encoding: .utf8)
        #expect(statsViewSource.contains("import Charts"))
        #expect(!statsViewSource.contains(".frame(width: 920, height: 680)"))
        #expect(!statsViewSource.contains(".frame(width: 402"))
        #expect(statsViewSource.contains("stats.event.needs_human_tooltip"))

        // Verify all 5 stats snapshot scenes parse cleanly via LaunchOptions.
        for (raw, expected) in [
            ("stats", SnapshotScenePreset.stats),
            ("stats-usage", .statsUsage),
            ("stats-quality", .statsQuality),
            ("stats-rhythm", .statsRhythm),
            ("stats-runs", .statsRuns),
        ] {
            let parsed = LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=\(raw)"], environment: [:])
            #expect(parsed.inspectScene == expected)
        }
    }

    @Test("A1/A2: Stats pure-icon 3-button toolbar, sectioned filter menu, prominent active state, single-reload reset, window.subtitle, and narrow 840x560 fit")
    func a2StatsToolbarBidirectionalSyncAndNarrow840Fit() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport()
        let recordedFilters = Mutex<[StatsFilterInput]>([])
        let stubHost = StatsReloadStubHost { filter in
            recordedFilters.withLock { $0.append(filter) }
            return showcase.report
        }

        let store = StatsStore(host: stubHost, knownWorkspaces: showcase.workspaces)
        store.availableHosts = showcase.hosts
        let controller = StatsWindowController()
        defer { controller.teardown() }

        controller.present(store: store, autoLoad: true, colorScheme: .light)
        let window = try #require(controller.window)
        let split = try #require(controller.splitController)
        let toolbarCtrl = try #require(controller.toolbarController)
        let focusGuard = try #require(controller.focusGuard)
        let toolbar = try #require(window.toolbar)

        try await waitUntilAsync(timeout: .seconds(5)) {
            !recordedFilters.withLock { $0 }.isEmpty && store.report != nil && !store.isLoading
        }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        // A1: Exact toolbar item membership — strictly 3 pure-icon buttons with zero text capsules.
        let expectedIDs: [NSToolbarItem.Identifier] = [
            .sidebarTrackingSeparator,
            .flexibleSpace,
            StatsToolbarController.ItemID.filterMenu,
            StatsToolbarController.ItemID.refresh,
            StatsToolbarController.ItemID.exportMenu,
        ]
        #expect(toolbar.items.map(\.itemIdentifier) == expectedIDs)
        #expect(toolbar.displayMode == .iconOnly)

        let filterMenuItem = try #require(toolbarCtrl.filterMenuItem)
        let refreshButton = try #require(toolbarCtrl.refreshButton)
        let refreshItem = try #require(toolbarCtrl.refreshItem)
        let exportMenuItem = try #require(toolbarCtrl.exportMenuItem)

        #expect(filterMenuItem.isBordered && !filterMenuItem.isNavigational && !filterMenuItem.showsIndicator)
        #expect(filterMenuItem.image?.isTemplate == true)
        #expect(refreshItem.isBordered && !refreshItem.isNavigational)
        #expect(refreshButton.bezelStyle == .toolbar && refreshButton.isBordered)
        #expect(refreshButton.imagePosition == .imageOnly)
        #expect(refreshButton.refusesFirstResponder && !refreshButton.acceptsFirstResponder)
        #expect(exportMenuItem.isBordered && !exportMenuItem.isNavigational && !exportMenuItem.showsIndicator)
        #expect(exportMenuItem.image?.isTemplate == true)

        // Zero NSSegmentedControl or NSPopUpButton text capsule controls mounted in the toolbar.
        for item in toolbar.items {
            #expect(!(item.view is NSSegmentedControl))
            #expect(!(item.view is NSPopUpButton))
        }
        let segmentedControls = collectAppKitViews(NSSegmentedControl.self, in: window.contentView?.superview)
        #expect(segmentedControls.isEmpty)
        let titlebarPopUpsWithText = collectAppKitViews(NSPopUpButton.self, in: window.contentView?.superview) { popup in
            !(popup.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        #expect(titlebarPopUpsWithText.isEmpty)
        #expect(!focusGuard.isGuardedChromeControl(window.firstResponder, of: window))
        #expect(!focusGuard.isInToolbarOrTitlebar(window.firstResponder, of: window))

        // Helper to locate filter menu entries cleanly.
        func filterItems() -> [NSMenuItem] { filterMenuItem.menu.items }
        func sectionHeaders() -> [NSMenuItem] { filterItems().filter(\.isSectionHeader) }
        func resetMenuItem() throws -> NSMenuItem {
            try #require(filterItems().last { !$0.isSeparatorItem && !$0.isSectionHeader })
        }

        // A2: Default all-time state — window.subtitle, plain style, section headers, checkmarks, disabled reset.
        #expect(window.title == StatsSection.overview.title)
        #expect(window.subtitle == "全部")
        #expect(StatsWindowController.filterSubtitle(for: store) == "全部")
        #expect(!toolbarCtrl.hasActiveFilters)
        #expect(filterMenuItem.style == .plain)
        #expect(filterMenuItem.toolTip == L10n.string("stats.filter.menu"))
        #expect(filterItems().allSatisfy { !$0.hasSubmenu })
        #expect(sectionHeaders().map(\.title) == ["时间窗", "工作区", "主机"])
        let rangeItemsZh = filterItems().filter { $0.representedObject is StatsTimeRange }
        #expect(rangeItemsZh.map(\.title) == ["近 7 天", "近 15 天", "近 30 天", "全部"])
        #expect(rangeItemsZh.filter { $0.state == .on }.map(\.title) == ["全部"])
        #expect(try resetMenuItem().title == "重置筛选")
        #expect(try !resetMenuItem().isEnabled)

        // 1. Selecting time range from filter menu updates store, checkmarks, subtitle, prominent style, and reloads.
        let beforeRangeCount = recordedFilters.withLock { $0 }.count
        let item7d = try #require(filterItems().first { ($0.representedObject as? StatsTimeRange) == .last7Days })
        let rangeAction = try #require(item7d.action)
        #expect(NSApp.sendAction(rangeAction, to: item7d.target, from: item7d))
        #expect(store.selectedTimeRange == .last7Days)
        #expect(window.subtitle == "近 7 天")
        #expect(toolbarCtrl.hasActiveFilters)
        #expect(filterMenuItem.style == .prominent)
        #expect(filterMenuItem.toolTip?.contains("近 7 天") == true)
        #expect(try resetMenuItem().isEnabled)
        #expect(filterItems().first { ($0.representedObject as? StatsTimeRange) == .last7Days }?.state == .on)
        #expect(filterItems().first { ($0.representedObject as? StatsTimeRange) == .all }?.state == .off)
        try await waitUntilAsync(timeout: .seconds(5)) {
            recordedFilters.withLock { $0 }.count == beforeRangeCount + 1
        }
        #expect(recordedFilters.withLock { $0 }.last?.startRfc3339 != nil)

        // Programmatic store mutation syncs back to filter menu checkmarks & window.subtitle.
        store.selectedTimeRange = .last30Days
        await pumpTestWindow(window)
        #expect(window.subtitle == "近 30 天")
        #expect(filterItems().first { ($0.representedObject as? StatsTimeRange) == .last30Days }?.state == .on)

        // 2. Selecting workspace updates store, subtitle concatenation, checkmarks, and triggers reload.
        let beforeWsCount = recordedFilters.withLock { $0 }.count
        let wsItem = try #require(filterItems().first {
            ($0.representedObject as? String) == "example-app" && $0.title == "example-app"
        })
        #expect(NSApp.sendAction(try #require(wsItem.action), to: wsItem.target, from: wsItem))
        #expect(store.selectedWorkspace == "example-app")
        #expect(window.subtitle == "近 30 天 · example-app")
        #expect(filterMenuItem.style == .prominent)
        #expect(filterMenuItem.toolTip?.contains("近 30 天 · example-app") == true)
        #expect(filterItems().first { $0.title == "example-app" }?.state == .on)
        #expect(filterItems().first { $0.title == "全部工作区" }?.state == .off)
        try await waitUntilAsync(timeout: .seconds(5)) {
            recordedFilters.withLock { $0 }.count == beforeWsCount + 1
        }
        #expect(recordedFilters.withLock { $0 }.last?.workspace == "example-app")

        // 3. Selecting host updates store, 3-part subtitle, checkmarks, and triggers reload.
        let beforeHostCount = recordedFilters.withLock { $0 }.count
        let hostItem = try #require(filterItems().first {
            ($0.representedObject as? String) == "workstation-b" && $0.title == "workstation-b"
        })
        #expect(NSApp.sendAction(try #require(hostItem.action), to: hostItem.target, from: hostItem))
        #expect(store.selectedHost == "workstation-b")
        #expect(window.subtitle == "近 30 天 · example-app · workstation-b")
        #expect(filterMenuItem.style == .prominent)
        #expect(filterItems().first { $0.title == "workstation-b" }?.state == .on)
        #expect(filterItems().first { $0.title == "全部主机" }?.state == .off)
        try await waitUntilAsync(timeout: .seconds(5)) {
            recordedFilters.withLock { $0 }.count == beforeHostCount + 1
        }
        #expect(recordedFilters.withLock { $0 }.last?.hostFilter == "workstation-b")

        // 4. Reset Filters restores all 3 dimensions at once and triggers exactly 1 reload().
        let beforeResetCount = recordedFilters.withLock { $0 }.count
        let resetItem = try resetMenuItem()
        #expect(resetItem.isEnabled)
        #expect(NSApp.sendAction(try #require(resetItem.action), to: resetItem.target, from: resetItem))
        #expect(store.selectedTimeRange == .all)
        #expect(store.selectedWorkspace == nil)
        #expect(store.selectedHost == nil)
        #expect(window.subtitle == "全部")
        #expect(!toolbarCtrl.hasActiveFilters)
        #expect(filterMenuItem.style == .plain)
        #expect(filterMenuItem.toolTip == L10n.string("stats.filter.menu"))
        #expect(try !resetMenuItem().isEnabled)
        try await waitUntilAsync(timeout: .seconds(5)) {
            recordedFilters.withLock { $0 }.count >= beforeResetCount + 1 && !store.isLoading
        }
        try await Task.sleep(for: .milliseconds(80))
        #expect(recordedFilters.withLock { $0 }.count == beforeResetCount + 1)
        let resetFilter = try #require(recordedFilters.withLock { $0 }.last)
        #expect(resetFilter.workspace == nil)
        #expect(resetFilter.hostFilter == nil)
        #expect(resetFilter.startRfc3339 == nil)
        #expect(!focusGuard.isGuardedChromeControl(window.firstResponder, of: window))

        // 5. Refresh disables while loading; Export disables when loading or report == nil, and supports JSON/CSV/Markdown.
        store.isLoading = true
        await pumpTestWindow(window)
        #expect(!refreshButton.isEnabled)
        #expect(refreshItem.isEnabled == false)
        #expect(!exportMenuItem.isEnabled)

        store.isLoading = false
        let savedReport = store.report
        store.report = nil
        await pumpTestWindow(window)
        #expect(refreshButton.isEnabled)
        #expect(!exportMenuItem.isEnabled)

        store.report = savedReport
        await pumpTestWindow(window)
        #expect(exportMenuItem.isEnabled)

        var exportedFormats: [StatsFormat] = []
        toolbarCtrl.exportActionHandler = { format, _ in
            exportedFormats.append(format)
        }
        #expect(exportMenuItem.menu.items.count == 3)
        for item in exportMenuItem.menu.items {
            if let action = item.action {
                _ = NSApp.sendAction(action, to: item.target, from: item)
            }
        }
        #expect(exportedFormats == [.json, .csv, .markdown])

        // 6. Verify 1040x720 and 840x560 layout invariants in both zh-Hans and en (including ultra-long
        // workspace/host names): all 3 pure-icon buttons stay in toolbar.visibleItems, sit right of
        // the sidebar seam inside window bounds without overlap, and never trap focus.
        let longWorkspace = "extremely-long-custom-workspace-name-for-narrow-toolbar-verification"
        let longHost = "continuous-integration-build-host-for-macos-statistics-verification"
        let sizes: [(String, NSSize)] = [
            ("default-1040x720", StatsWindowController.defaultSize),
            ("narrow-840x560", StatsWindowController.minimumSize),
        ]

        func toolbarButtonRectsInWindow() -> [NSRect] {
            let toolbarViewers = collectAppKitViews(NSView.self, in: window.contentView?.superview) { view in
                let name = NSStringFromClass(type(of: view))
                guard name.contains("NSToolbarItemViewer"), !view.isHidden else { return false }
                let rect = view.convert(view.bounds, to: nil)
                return rect.width >= 24 && rect.width <= 64 && rect.height >= 24
            }
            return toolbarViewers
                .map { $0.convert($0.bounds, to: nil) }
                .sorted { $0.minX < $1.minX }
        }

        for lang in ["zh-Hans", "en"] {
            L10n.configure(language: lang)
            defer { L10n.configure(language: "zh-Hans") }

            // Check English / Chinese full time-range labels & filterSubtitle contract.
            store.selectedTimeRange = .all
            store.selectedWorkspace = nil
            store.selectedHost = nil
            toolbarCtrl.syncItems()
            window.title = StatsSection.overview.title
            window.subtitle = StatsWindowController.filterSubtitle(for: store)

            if lang == "en" {
                #expect(sectionHeaders().map(\.title) == ["Time Range", "Workspace", "Host"])
                #expect(
                    filterItems().filter { $0.representedObject is StatsTimeRange }.map(\.title)
                        == ["7 Days", "15 Days", "30 Days", "All Time"]
                )
                #expect(try resetMenuItem().title == "Reset Filters")
                #expect(window.subtitle == "All Time")
            } else {
                #expect(window.subtitle == "全部")
            }

            for (sizeLabel, size) in sizes {
                for filtered in [false, true] {
                    store.selectedTimeRange = filtered ? .last7Days : .all
                    store.selectedWorkspace = filtered ? longWorkspace : nil
                    store.selectedHost = filtered ? longHost : nil
                    window.setContentSize(size)
                    window.title = StatsSection.overview.title
                    window.subtitle = StatsWindowController.filterSubtitle(for: store)
                    toolbarCtrl.syncItems()
                    window.layoutIfNeeded()
                    window.displayIfNeeded()

                    if filtered {
                        let expectedRange = lang == "en" ? "7 Days" : "近 7 天"
                        #expect(window.subtitle == "\(expectedRange) · \(longWorkspace) · \(longHost)")
                        #expect(filterMenuItem.style == .prominent)
                    } else {
                        #expect(filterMenuItem.style == .plain)
                    }

                    let visibleIDs = Set(toolbar.visibleItems?.map(\.itemIdentifier) ?? [])
                    #expect(visibleIDs.contains(StatsToolbarController.ItemID.filterMenu), "filterMenu overflowed in \(lang) \(sizeLabel)")
                    #expect(visibleIDs.contains(StatsToolbarController.ItemID.refresh), "refresh overflowed in \(lang) \(sizeLabel)")
                    #expect(visibleIDs.contains(StatsToolbarController.ItemID.exportMenu), "exportMenu overflowed in \(lang) \(sizeLabel)")

                    let sidebarMaxX = split.splitView.arrangedSubviews[0].convert(
                        split.splitView.arrangedSubviews[0].bounds, to: nil
                    ).maxX
                    let windowMaxX = window.frame.width
                    let refreshRect = refreshButton.convert(refreshButton.bounds, to: nil)
                    #expect(refreshRect.minX >= sidebarMaxX - 1, "refresh crosses sidebar seam in \(lang) \(sizeLabel)")
                    #expect(refreshRect.maxX <= windowMaxX + 1, "refresh overflows window in \(lang) \(sizeLabel)")

                    let viewerRects = toolbarButtonRectsInWindow().filter { $0.minX >= sidebarMaxX - 1 }
                    #expect(viewerRects.count == 3, "Expected 3 visible pure-icon toolbar buttons right of sidebar in \(lang) \(sizeLabel), got \(viewerRects)")
                    for rect in viewerRects {
                        #expect(rect.minX >= sidebarMaxX - 1, "Button crosses sidebar seam in \(lang) \(sizeLabel): \(rect)")
                        #expect(rect.maxX <= windowMaxX + 1, "Button overflows window in \(lang) \(sizeLabel): \(rect)")
                    }
                    for idx in 1..<viewerRects.count {
                        #expect(
                            viewerRects[idx - 1].maxX <= viewerRects[idx].minX + 1,
                            "Toolbar button overlap in \(lang) \(sizeLabel): \(viewerRects[idx - 1]) vs \(viewerRects[idx])"
                        )
                    }
                    #expect(!focusGuard.isGuardedChromeControl(window.firstResponder, of: window))
                }
            }
        }
    }

    @Test("A3: Stats Plan A renders borderless KPI strip, zero pill badges, semantic tones, smart 4th slot, and unified non-wrapping Role Share")
    func a3StatsPlanABorderlessKpiSmartCostAndRoleShare() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let tokens = StatsTokenTotalsInfo(
            input: "1200000",
            output: "400000",
            cacheRead: "8000000",
            cacheWrite: "400000",
            reasoning: "100000"
        )
        let paidMetrics = StatsMetricsInfo(
            totalRuns: 24,
            deliveries: 12,
            verifyPassed: 9,
            verifyRework: 1,
            reworkRate: 0.10,
            techBugReworkRate: 0.05,
            reasonCodes: [:],
            failures: 1,
            envIssues: 0,
            meanDurationSec: 210,
            medianDurationSec: 185,
            p90DurationSec: 360,
            tokens: tokens,
            cacheHitRate: 0.833,
            cost: StatsCostTotalsInfo(actualUsd: 18.5, estimatedUsd: 0, actualSamples: 24, estimatedSamples: 0)
        )
        let paidItems = StatsView.overviewKpiItems(for: paidMetrics)
        #expect(paidItems.count == 4)
        #expect(paidItems[0].title == "执行")
        #expect(paidItems[0].value == "24")
        #expect(paidItems[0].detail == "交付 12 · 失败 1")
        #expect(paidItems[0].tone == .primary)
        #expect(paidItems[1].tone == .success) // 90% >= 80%
        #expect(paidItems[1].detail == "通过 9 · 返工 1")
        #expect(paidItems[2].detail == "缓存命中 83.3%")
        #expect(!paidItems[2].detail.contains("入 "))
        #expect(!paidItems[2].detail.contains("出 "))
        #expect(paidItems[3].title == L10n.string("stats.kpi.equivalent_cost"))
        #expect(paidItems[3].value == StatsFormatter.formatUSD(18.5))
        #expect(paidItems[3].detail.hasPrefix("均 $"))
        #expect(paidItems[3].detail.hasSuffix("/M"))
        #expect(!paidItems[3].detail.contains("中位"))
        #expect(paidItems[3].tooltip != nil)

        // When cost == nil, 4th slot switches to Median Duration + P90 (no orphan dash).
        let noCostMetrics = StatsMetricsInfo(
            totalRuns: 10,
            deliveries: 5,
            verifyPassed: 3,
            verifyRework: 2,
            reworkRate: 0.40,
            techBugReworkRate: 0.20,
            reasonCodes: [:],
            failures: 0,
            envIssues: 0,
            meanDurationSec: 160,
            medianDurationSec: 145,
            p90DurationSec: 290,
            tokens: tokens,
            cacheHitRate: nil,
            cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 0, estimatedSamples: 0)
        )
        let noCostZh = StatsView.overviewKpiItems(for: noCostMetrics)
        #expect(noCostZh[1].tone == .amber) // 60% < 80%
        #expect(noCostZh[2].detail == "缓存命中 —")
        #expect(noCostZh[3].title == "中位耗时")
        #expect(noCostZh[3].value == StatsFormatter.formatDuration(145))
        #expect(noCostZh[3].value != "—")
        #expect(noCostZh[3].detail == "P90 \(StatsFormatter.formatDurationInt(290))")

        L10n.configure(language: "en")
        let noCostEn = StatsView.overviewKpiItems(for: noCostMetrics)
        L10n.configure(language: "zh-Hans")
        #expect(noCostEn[0].title == "Executions")
        #expect(noCostEn[0].detail == "Delivered 5 · Failed 0")
        #expect(noCostEn[1].detail == "Passed 3 · Rework 2")
        #expect(noCostEn[2].detail == "Cache hit —")
        #expect(noCostEn[3].title == "Median Duration")
        #expect(noCostEn[3].detail.hasPrefix("P90 "))

        // When actualSamples > 0 with $0 actual cost and positive tokens, 4th slot reports $0
        // and unit cost "均 $0/M" without mixing median duration (while keeping StatsFormatter.costPerMillion intact).
        let zeroPaidMetrics = StatsMetricsInfo(
            totalRuns: 1,
            deliveries: 1,
            verifyPassed: 1,
            verifyRework: 0,
            reworkRate: 0,
            techBugReworkRate: 0,
            reasonCodes: [:],
            failures: 0,
            envIssues: 0,
            meanDurationSec: 145,
            medianDurationSec: 145,
            p90DurationSec: 290,
            tokens: tokens,
            cacheHitRate: 0.8,
            cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 1, estimatedSamples: 0)
        )
        let zeroPaidZh = StatsView.overviewKpiItems(for: zeroPaidMetrics)
        #expect(zeroPaidZh[3].title == "等效费用")
        #expect(zeroPaidZh[3].value == "$0")
        #expect(zeroPaidZh[3].detail == "均 $0/M")

        L10n.configure(language: "en")
        let zeroPaidEn = StatsView.overviewKpiItems(for: zeroPaidMetrics)
        L10n.configure(language: "zh-Hans")
        #expect(zeroPaidEn[3].title == "Equivalent Cost")
        #expect(zeroPaidEn[3].value == "$0")
        #expect(zeroPaidEn[3].detail == "Avg $0/M")

        // When actualSamples > 0 with $0 actual cost and zero tokens, displays "均 —" / "Avg —".
        let zeroTokens = StatsTokenTotalsInfo(input: "0", output: "0", cacheRead: "0", cacheWrite: "0", reasoning: "0")
        let zeroTokenPaidMetrics = StatsMetricsInfo(
            totalRuns: 1,
            deliveries: 1,
            verifyPassed: 1,
            verifyRework: 0,
            reworkRate: 0,
            techBugReworkRate: 0,
            reasonCodes: [:],
            failures: 0,
            envIssues: 0,
            meanDurationSec: 145,
            medianDurationSec: 145,
            p90DurationSec: 290,
            tokens: zeroTokens,
            cacheHitRate: nil,
            cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 1, estimatedSamples: 0)
        )
        let zeroTokenPaidZh = StatsView.overviewKpiItems(for: zeroTokenPaidMetrics)
        #expect(zeroTokenPaidZh[3].title == "等效费用")
        #expect(zeroTokenPaidZh[3].value == "$0")
        #expect(zeroTokenPaidZh[3].detail == "均 —")
        L10n.configure(language: "en")
        let zeroTokenPaidEn = StatsView.overviewKpiItems(for: zeroTokenPaidMetrics)
        L10n.configure(language: "zh-Hans")
        #expect(zeroTokenPaidEn[3].detail == "Avg —")
        #expect(StatsFormatter.costPerMillion(cost: 0, tokens: 1_000_000) == nil)

        // Quality KPI threshold tones: First-Start >= 85% green / < 85% amber; Tech Rework < 15% green / >= 15% amber; nil -> secondary.
        let healthyQuality = StatsQualitySummary(
            deliveredCount: 17, gapBlockedCount: 3, briefFirstStartRate: 0.85,
            verifyPassedCount: 15, verifyReworkCount: 2, verifyInterceptRate: 0.12,
            techBugCount: 2, specReworkCount: 0, techBugReworkRate: 0.14
        )
        let healthyItems = StatsView.qualityKpiItems(for: healthyQuality)
        #expect(healthyItems[0].tone == .success)
        #expect(healthyItems[1].tone == .primary)
        #expect(healthyItems[2].tone == .success)

        let warningQuality = StatsQualitySummary(
            deliveredCount: 21, gapBlockedCount: 4, briefFirstStartRate: 0.84,
            verifyPassedCount: 16, verifyReworkCount: 4, verifyInterceptRate: 0.20,
            techBugCount: 3, specReworkCount: 1, techBugReworkRate: 0.15
        )
        let warningItems = StatsView.qualityKpiItems(for: warningQuality)
        #expect(warningItems[0].tone == .amber)
        #expect(warningItems[2].tone == .amber)

        let emptyQuality = StatsQualitySummary(
            deliveredCount: 0, gapBlockedCount: 0, briefFirstStartRate: nil,
            verifyPassedCount: 0, verifyReworkCount: 0, verifyInterceptRate: nil,
            techBugCount: 0, specReworkCount: 0, techBugReworkRate: nil
        )
        let emptyQualityItems = StatsView.qualityKpiItems(for: emptyQuality)
        #expect(emptyQualityItems[0].tone == .secondary)
        #expect(emptyQualityItems[2].tone == .secondary)

        // Source-level verification: borderless KPI strip, zero pill badges, zero headerBar/.regularMaterial, unified Role Share.
        let sourcesDir = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appending(path: "Sources/AnulusUI")
        let statsViewSource = try String(contentsOf: sourcesDir.appending(path: "StatsView.swift"), encoding: .utf8)
        #expect(statsViewSource.contains("kpiStrip("))
        #expect(!statsViewSource.contains("func kpiCard("))
        #expect(!statsViewSource.contains("stats.quality.steady"))
        #expect(!statsViewSource.contains("stats.quality.review"))
        #expect(!statsViewSource.contains("stats.kpi.cache_hit"))
        #expect(!statsViewSource.contains("stats.kpi.cost_per_million"))
        #expect(!statsViewSource.contains("stats.role.detail"))
        #expect(!statsViewSource.contains("private var headerBar"))
        #expect(!statsViewSource.contains(".regularMaterial"))
        #expect(!statsViewSource.contains("stats.column.run_share"))
        #expect(!statsViewSource.contains("stats.role.handoff"))
        #expect(statsViewSource.contains("stats.column.token_share"))
        #expect(!statsViewSource.contains("stats.token.cache_write"))
        #expect(!statsViewSource.contains("case .cacheWrite"))
        #expect(!statsViewSource.contains("stats.token.cache_read"))
        #expect(statsViewSource.contains("stats.token.cache"))
        #expect(!statsViewSource.contains("stats.kpi.runs"))
        #expect(!statsViewSource.contains("stats.kpi.run_counts"))
        #expect(!statsViewSource.contains("stats.kpi.token_counts"))
        #expect(!statsViewSource.contains("stats.kpi.cost_detail"))
        #expect(!statsViewSource.contains("stats.kpi.duration"))
        #expect(statsViewSource.contains("stats.kpi.executions"))
        #expect(statsViewSource.contains("stats.kpi.token_cache_hit"))
        #expect(statsViewSource.contains("breakdownTokenShareCard("))
        #expect(statsViewSource.contains("breakdownRunShareCard("))
        #expect(statsViewSource.contains("stats.section.run_share"))
        #expect(!statsViewSource.contains("breakdownDonutCard("))
        #expect(!statsViewSource.contains("BreakdownBarItem"))
        #expect(statsViewSource.contains("LazyVStack(spacing: 0)"))
        #expect(statsViewSource.contains("ForEach(filtered, id: \\.eventId)"))
        #expect(!statsViewSource.contains("ISO8601FormatStyle"))
        let analyticsSource = try String(contentsOf: sourcesDir.appending(path: "StatsAnalytics.swift"), encoding: .utf8)
        let filteredStart = try #require(analyticsSource.range(of: "public nonisolated static func filteredRuns"))
        let filteredBody = String(analyticsSource[filteredStart.lowerBound...])
        let sortStart = try #require(filteredBody.range(of: "keyed.sort {"))
        let sortBody = String(filteredBody[sortStart.lowerBound...])
        #expect(!sortBody.contains("parseTimestamp"))
        let catalogSource = try String(contentsOf: sourcesDir.deletingLastPathComponent().deletingLastPathComponent().appending(path: "Localizable.xcstrings"), encoding: .utf8)
        #expect(!catalogSource.contains("stats.token.cache_read"))
        #expect(!catalogSource.contains("stats.kpi.run_counts"))
        #expect(!catalogSource.contains("stats.kpi.token_counts"))
        let roleShareStart = try #require(statsViewSource.range(of: "private func roleShareCard"))
        let roleShareTail = statsViewSource[roleShareStart.lowerBound...]
        let nextFunction = try #require(roleShareTail.dropFirst().range(of: "private func "))
        let roleShareBody = String(roleShareTail[..<nextFunction.lowerBound])
        #expect(roleShareBody.contains("StatsDonutCard("))
        #expect(!roleShareBody.contains("ProgressView"))
        #expect(!roleShareBody.contains("stats.column.token_share"))
        let primitivesSource = try String(contentsOf: sourcesDir.appending(path: "ChromePrimitives.swift"), encoding: .utf8)
        let donutStart = try #require(primitivesSource.range(of: "struct StatsDonutCard"))
        let donutBody = String(primitivesSource[donutStart.lowerBound...])
        #expect(donutBody.contains("SectorMark("))
        #expect(!donutBody.contains("ProgressView"))

        // Mount Overview with zero handoff runs at narrow 840x560 width to verify Role Share renders cleanly.
        let zeroHandoffRuns = ShowcaseTestSupport.makeShowcaseStatsReport().report.runs.filter {
            $0.latestEvent != .handoffDelivered && $0.latestEvent != .handoffEscalated && $0.latestEvent != .handoffStarted
        }
        let zeroHandoffReport = StatsReportInfo(
            overall: noCostMetrics,
            byModelFamily: [],
            byModel: [],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: zeroHandoffRuns,
            l3AttributedQuality: []
        )
        let statsStore = StatsStore(host: nil)
        statsStore.seedOfflineShowcase(report: zeroHandoffReport, workspaces: ["example-app"], hosts: ["workstation-a"])
        let statsController = StatsWindowController()
        defer { statsController.teardown() }
        statsController.present(store: statsStore, autoLoad: false, colorScheme: .light)
        let statsWin = try #require(statsController.window)
        statsWin.setContentSize(StatsWindowController.minimumSize)
        await pumpTestWindow(statsWin)
        await pumpTestWindow(statsWin)
        let zeroHandoffRoles = StatsAnalytics.roleBreakdown(from: zeroHandoffRuns)
        #expect(zeroHandoffRoles.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(zeroHandoffRoles.first(where: { $0.role == .l2 })?.runCount == 2)
        let noL2Runs = zeroHandoffRuns.filter { $0.latestEvent != .interactiveTurn }
        let noL2Roles = StatsAnalytics.roleBreakdown(from: noL2Runs)
        #expect(noL2Roles.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(noL2Roles.first(where: { $0.role == .l2 })?.runCount == 0)
        #expect(noL2Roles.first(where: { $0.role == .l2 })?.tokens == 0)
        #expect(noL2Roles.first(where: { $0.role == .l2 })?.tokenShare == 0)
    }

    @Test("statsOverview: executions KPI counts only L3 runs excluding verify, handoff, and interactive turns")
    func statsOverviewFirstPassDetailUsesIntegerTechBugCount() throws {
        defer { L10n.resetConfigurationForTesting() }
        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport().report
        let expectedExec = StatsAnalytics.l3ExecutionSummary(from: showcase.runs, fallback: showcase.overall)
        let l3Runs = showcase.runs.filter { $0.role == .l3 }
        #expect(expectedExec.totalCount == UInt64(l3Runs.count))
        #expect(expectedExec.totalCount < showcase.overall.totalRuns)
        #expect(expectedExec.deliveredCount == UInt64(l3Runs.filter { $0.latestEvent == .delivered }.count))
        #expect(expectedExec.failedCount == UInt64(l3Runs.filter {
            $0.latestEvent == .failed || $0.latestEvent == .aborted || $0.latestEvent == .externalBlocked
        }.count))

        for (language, expectedExecTitle, expectedExecDetail, expectedPassDetail) in [
            ("zh-Hans", "执行", "交付 \(expectedExec.deliveredCount) · 失败 \(expectedExec.failedCount)", "通过 18 · 返工 4"),
            ("en", "Executions", "Delivered \(expectedExec.deliveredCount) · Failed \(expectedExec.failedCount)", "Passed 18 · Rework 4"),
        ] {
            L10n.configure(language: language)
            let items = StatsView.overviewKpiItems(for: showcase.overall, runs: showcase.runs)
            let executions = try #require(items.first { $0.id == "overview-runs" })
            #expect(executions.title == expectedExecTitle)
            #expect(executions.value == StatsFormatter.groupedInteger(expectedExec.totalCount))
            #expect(executions.detail == expectedExecDetail)
            let firstPass = try #require(items.first { $0.id == "overview-first-pass" })
            #expect(firstPass.detail == expectedPassDetail)
            #expect(!firstPass.detail.contains("技术返工"))
            #expect(!firstPass.detail.contains("Tech"))
        }
    }

    @Test("statsOverview: overview KPI falls back cleanly when runs are empty")
    func statsOverviewFirstPassDerivesTechBugCountFromMetrics() throws {
        defer { L10n.resetConfigurationForTesting() }
        L10n.configure(language: "zh-Hans")
        let tokens = StatsTokenTotalsInfo(input: "0", output: "0", cacheRead: "0", cacheWrite: "0", reasoning: "0")
        let metrics = StatsMetricsInfo(
            totalRuns: 13,
            deliveries: 9,
            verifyPassed: 10,
            verifyRework: 3,
            reworkRate: 3.0 / 13.0,
            techBugReworkRate: 0.15,
            reasonCodes: ["tech_bug": 2],
            failures: 2,
            envIssues: 1,
            meanDurationSec: nil,
            medianDurationSec: nil,
            p90DurationSec: nil,
            tokens: tokens,
            cacheHitRate: nil,
            cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 0, estimatedSamples: 0)
        )
        let zhItems = StatsView.overviewKpiItems(for: metrics)
        #expect(zhItems[0].title == "执行")
        #expect(zhItems[0].value == "13")
        #expect(zhItems[0].detail == "交付 9 · 失败 2")
        #expect(zhItems[1].detail == "通过 10 · 返工 3")
        #expect(zhItems[2].detail == "缓存命中 —")

        L10n.configure(language: "en")
        let enItems = StatsView.overviewKpiItems(for: metrics)
        #expect(enItems[0].title == "Executions")
        #expect(enItems[0].detail == "Delivered 9 · Failed 2")
        #expect(enItems[1].detail == "Passed 10 · Rework 3")
        #expect(enItems[2].detail == "Cache hit —")
    }

    @Test("statsUsage: breakdown donut groups tail beyond top 5 into Other with 100% conservation and labels unrouted interactive profiles")
    func breakdownDonutAndInteractiveProfileLabel() throws {
        defer { L10n.resetConfigurationForTesting() }
        let items: [(id: String, label: String, tokens: Double, isTrial: Bool)] = [
            ("g1", "alpha", 500, false),
            ("g2", "beta", 250, false),
            ("g3", "gamma", 100, false),
            ("g4", "delta", 75, true),
            ("g5", "epsilon", 40, false),
            ("g6", "zeta", 25, false),
            ("g7", "eta", 10, false),
            ("g0", "zero", 0, false),
        ]
        let slices = StatsAnalytics.breakdownDonutSlices(from: items, otherLabel: "其他")
        #expect(slices.count == 6)
        #expect(slices.prefix(5).map(\.label) == ["alpha", "beta", "gamma", "delta", "epsilon"])
        #expect(slices[5].isOther == true)
        #expect(slices[5].label == "其他")
        #expect(slices[5].tokens == 35)
        let totalShare = slices.reduce(0.0) { $0 + $1.share }
        #expect(abs(totalShare - 1.0) < 0.000001)
        #expect(slices.reduce(0.0) { $0 + $1.tokens } == 1_000)

        let shortSlices = StatsAnalytics.breakdownDonutSlices(from: Array(items.prefix(3)), otherLabel: "其他")
        #expect(shortSlices.count == 3)
        #expect(shortSlices.allSatisfy { !$0.isOther })

        let interactiveRun = StatsRunInfo(
            workspace: "ws", host: "h1", taskId: "sess_1", jobId: nil, briefVersion: nil,
            eventId: "i1", ts: "2026-12-22T10:00:00Z", latestEvent: .interactiveTurn, role: .l1,
            engine: "codex", model: nil, modelFamily: nil, profile: nil, durationSec: 12,
            reasonCode: nil, usage: nil, summary: nil
        )
        let routedRun = StatsRunInfo(
            workspace: "ws", host: "h1", taskId: "T1", jobId: "j1", briefVersion: "v1",
            eventId: "r1", ts: "2026-12-22T10:05:00Z", latestEvent: .delivered, role: .l3,
            engine: "codex", model: "gpt-5", modelFamily: "gpt", profile: nil, durationSec: 30,
            reasonCode: .ok, usage: nil, summary: nil
        )
        #expect(StatsAnalytics.hasUnroutedInteractiveRuns(in: [interactiveRun]) == true)
        #expect(StatsAnalytics.hasUnroutedInteractiveRuns(in: [routedRun]) == false)

        L10n.configure(language: "zh-Hans")
        #expect(StatsFormatter.displayProfileName(nil, hasUnroutedInteractive: true) == "手动交互")
        #expect(StatsFormatter.displayProfileName(nil, hasUnroutedInteractive: false) == "未知")
        #expect(StatsFormatter.displayProfileName("code", hasUnroutedInteractive: true) == "code")

        L10n.configure(language: "en")
        #expect(StatsFormatter.displayProfileName(nil, hasUnroutedInteractive: true) == "Interactive")
        #expect(StatsFormatter.displayProfileName(nil, hasUnroutedInteractive: false) == "Unknown")
    }

    @Test("statsUsage: run share donut sorts by runs, filters zero runs, and merges the tail beyond five with share conservation")
    func breakdownRunDonutSlicesOrderingAndConservation() {
        let items: [(id: String, label: String, runs: UInt64, tokens: Double)] = [
            ("g1", "alpha", 10, 100),
            ("g2", "beta", 8, 300),
            ("g6", "zeta", 6, 200),
            ("g8", "zz-id", 6, 200),
            ("g3", "gamma", 4, 500),
            ("g4", "delta", 2, 80),
            ("g5", "epsilon", 2, 50),
            ("g7", "eta", 1, 1_000),
            ("g0", "zero", 0, 9_999),
        ]
        let slices = StatsAnalytics.breakdownRunDonutSlices(from: items, otherLabel: "其他")
        #expect(slices.map(\.label) == ["alpha", "beta", "zeta", "zz-id", "gamma", "其他"])
        #expect(slices.map(\.runs) == [10, 8, 6, 6, 4, 5])
        #expect(slices.map(\.isOther) == [false, false, false, false, false, true])
        #expect(slices.allSatisfy { $0.runs > 0 })
        let totalShare = slices.reduce(0.0) { $0 + $1.share }
        #expect(abs(totalShare - 1.0) < 0.000001)
        #expect(slices.reduce(UInt64(0)) { $0 + $1.runs } == 39)

        let allSlices = StatsAnalytics.breakdownRunDonutSlices(
            from: items,
            otherLabel: "其他",
            maxPrimarySlices: 10
        )
        #expect(allSlices.map(\.id) == ["g1", "g2", "g6", "g8", "g3", "g4", "g5", "g7"])
        #expect(allSlices.allSatisfy { !$0.isOther })

        let tied: [(id: String, label: String, runs: UInt64, tokens: Double)] = [
            ("b", "b", 2, 10),
            ("a", "a", 2, 10),
            ("c", "c", 2, 50),
        ]
        let tiedSlices = StatsAnalytics.breakdownRunDonutSlices(
            from: tied,
            otherLabel: "其他",
            maxPrimarySlices: 10
        )
        #expect(tiedSlices.map(\.id) == ["c", "a", "b"])

        let zeroOnly: [(id: String, label: String, runs: UInt64, tokens: Double)] = [
            ("z", "zero", 0, 100),
        ]
        #expect(StatsAnalytics.breakdownRunDonutSlices(from: zeroOnly, otherLabel: "其他").isEmpty)
    }

    @Test("statsUsage: breakdown table sort helpers order families, child models, models, and groups by tokens, runs, then name")
    func breakdownSortingHelpers() throws {
        func makeMetrics(tokens: UInt64, runs: UInt64) -> StatsMetricsInfo {
            StatsMetricsInfo(
                totalRuns: runs,
                deliveries: 0,
                verifyPassed: 0,
                verifyRework: 0,
                reworkRate: nil,
                techBugReworkRate: nil,
                reasonCodes: [:],
                failures: 0,
                envIssues: 0,
                meanDurationSec: nil,
                medianDurationSec: nil,
                p90DurationSec: nil,
                tokens: StatsTokenTotalsInfo(
                    input: String(tokens),
                    output: "0",
                    cacheRead: "0",
                    cacheWrite: "0",
                    reasoning: "0"
                ),
                cacheHitRate: nil,
                cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 0, estimatedSamples: 0)
            )
        }

        let families = StatsAnalytics.sortedBreakdownFamilies([
            StatsFamilyStatsInfo(
                name: "beta",
                metrics: makeMetrics(tokens: 100, runs: 5),
                models: []
            ),
            StatsFamilyStatsInfo(
                name: "zeta",
                metrics: makeMetrics(tokens: 100, runs: 8),
                models: []
            ),
            StatsFamilyStatsInfo(
                name: "omega",
                metrics: makeMetrics(tokens: 300, runs: 1),
                models: []
            ),
            StatsFamilyStatsInfo(
                name: "alpha",
                metrics: makeMetrics(tokens: 100, runs: 8),
                models: [
                    StatsModelStatsInfo(name: "z", isTrial: false, metrics: makeMetrics(tokens: 100, runs: 1)),
                    StatsModelStatsInfo(name: "a", isTrial: false, metrics: makeMetrics(tokens: 100, runs: 3)),
                    StatsModelStatsInfo(name: "b", isTrial: true, metrics: makeMetrics(tokens: 100, runs: 3)),
                    StatsModelStatsInfo(name: "high", isTrial: false, metrics: makeMetrics(tokens: 200, runs: 1)),
                ]
            ),
        ])
        #expect(families.map(\.name) == ["omega", "alpha", "zeta", "beta"])
        let alphaFamily = try #require(families.first { $0.name == "alpha" })
        #expect(alphaFamily.models.map(\.name) == ["high", "a", "b", "z"])

        let models = StatsAnalytics.sortedBreakdownModels([
            StatsModelStatsInfo(name: "b", isTrial: false, metrics: makeMetrics(tokens: 100, runs: 4)),
            StatsModelStatsInfo(name: "a", isTrial: false, metrics: makeMetrics(tokens: 100, runs: 4)),
            StatsModelStatsInfo(name: "big", isTrial: false, metrics: makeMetrics(tokens: 200, runs: 1)),
            StatsModelStatsInfo(name: "more-runs", isTrial: false, metrics: makeMetrics(tokens: 100, runs: 9)),
        ])
        #expect(models.map(\.name) == ["big", "more-runs", "a", "b"])

        let groups = StatsAnalytics.sortedBreakdownGroups([
            StatsGroupStatsInfo(name: "b", metrics: makeMetrics(tokens: 100, runs: 4)),
            StatsGroupStatsInfo(name: "a", metrics: makeMetrics(tokens: 100, runs: 4)),
            StatsGroupStatsInfo(name: nil, metrics: makeMetrics(tokens: 100, runs: 4)),
            StatsGroupStatsInfo(name: "big", metrics: makeMetrics(tokens: 200, runs: 1)),
        ])
        let expectedGroupNames: [String?] = ["big", nil, "a", "b"]
        #expect(groups.map(\.name) == expectedGroupNames)
    }

    @Test("statsUsage: dual donut layout mounts at standard and minimum window sizes in both languages")
    func statsUsageDualDonutMountsAtBothWindowSizes() async throws {
        TestWindowSupport.ensureBackgroundHost()
        defer { L10n.resetConfigurationForTesting() }
        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport()
        let defaultSize = StatsWindowController.defaultSize
        let minimumSize = StatsWindowController.minimumSize

        for (language, expected) in [("zh-Hans", "运行占比"), ("en", "Run Share")] {
            L10n.configure(language: language)
            #expect(L10n.string("stats.section.run_share") == expected)
        }

        @MainActor
        func captureUsage(
            language: String,
            colorScheme: AppColorSchemePreference,
            size: NSSize
        ) async throws -> Data {
            L10n.configure(language: language)
            let store = StatsStore(host: nil, knownWorkspaces: showcase.workspaces)
            store.seedOfflineShowcase(
                report: showcase.report,
                workspaces: showcase.workspaces,
                hosts: showcase.hosts
            )
            store.selectedSection = .usage
            let controller = StatsWindowController()
            defer { controller.teardown() }
            controller.present(store: store, autoLoad: false, colorScheme: colorScheme)
            let window = try #require(controller.window)
            window.setContentSize(size)
            await pumpTestWindow(window)
            await pumpTestWindow(window)
            window.makeFirstResponder(nil)
            await pumpTestWindow(window)
            let view = try #require(window.contentView)
            let bounds = view.bounds
            let bitmap = try #require(NSBitmapImageRep(
                bitmapDataPlanes: nil,
                pixelsWide: Int(bounds.width * 2),
                pixelsHigh: Int(bounds.height * 2),
                bitsPerSample: 8,
                samplesPerPixel: 4,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: .deviceRGB,
                bytesPerRow: 0,
                bitsPerPixel: 0
            ))
            bitmap.size = bounds.size
            view.cacheDisplay(in: bounds, to: bitmap)
            return try #require(bitmap.representation(using: .png, properties: [:]))
        }

        for language in ["zh-Hans", "en"] {
            for size in [defaultSize, minimumSize] {
                let data = try await captureUsage(language: language, colorScheme: .light, size: size)
                #expect(data.count > 4_096)
            }
        }

        if let evidenceDir = ProcessInfo.processInfo.environment["ANULUS_EVIDENCE_DIR"] {
            let output = URL(fileURLWithPath: evidenceDir, isDirectory: true)
            try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
            let files: [(String, AppColorSchemePreference)] = [
                ("stats-usage-light@2x.png", .light),
                ("stats-usage-dark@2x.png", .dark),
            ]
            for (filename, colorScheme) in files {
                let data = try await captureUsage(language: "zh-Hans", colorScheme: colorScheme, size: defaultSize)
                #expect(data.count > 4_096)
                try data.write(to: output.appending(path: filename), options: .atomic)
            }
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/shasum")
            process.arguments = ["-a", "256"] + files.map { $0.0 }
            process.currentDirectoryURL = output
            let pipe = Pipe()
            process.standardOutput = pipe
            try process.run()
            let digestData = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            #expect(process.terminationStatus == 0)
            let manifest = String(decoding: digestData, as: UTF8.self)
            try manifest.write(to: output.appending(path: "evidence.sha256"), atomically: true, encoding: .utf8)
        }
    }

    @Test("filteredRuns: fast RFC3339 parser handles boundaries and sorts 1,000 runs accurately without comparator parsing")
    func filteredRunsThousandSamplePerfAndCorrectness() throws {
        // Verify fast RFC3339 parser edge cases against ISO8601FormatStyle.
        let validSamples = [
            "2026-12-22T10:20:30Z",
            "2026-12-22T10:20:30.123456Z",
            "2024-02-29T23:59:59+08:00",
            "2026-01-01T00:00:00-05:30",
        ]
        for sample in validSamples {
            let expected = try Date.ISO8601FormatStyle(includingFractionalSeconds: sample.contains(".")).parse(sample)
            let actual = try #require(StatsAnalytics.parseTimestamp(sample))
            #expect(abs(actual.timeIntervalSince1970 - expected.timeIntervalSince1970) < 0.001)
        }
        #expect(StatsAnalytics.parseTimestamp("2026-02-29T00:00:00Z") == nil)
        #expect(StatsAnalytics.parseTimestamp("not-a-timestamp") == nil)

        var runs: [StatsRunInfo] = []
        runs.reserveCapacity(1_000)
        for i in 0..<1_000 {
            let day = 1 + (i % 28)
            let hour = i % 24
            let minute = (i * 7) % 60
            let second = (i * 13) % 60
            let ts = String(format: "2026-11-%02dT%02d:%02d:%02dZ", day, hour, minute, second)
            runs.append(StatsRunInfo(
                workspace: "ws-\(i % 3)",
                host: "host-\(i % 2)",
                taskId: "TASK-\(i)",
                jobId: "job-\(i)",
                briefVersion: "v1",
                eventId: String(format: "evt-%04d", i),
                ts: ts,
                latestEvent: i % 5 == 0 ? .interactiveTurn : .delivered,
                role: i % 5 == 0 ? .l2Interactive : .l3,
                engine: "codex",
                model: "gpt-5",
                modelFamily: "gpt",
                profile: i % 5 == 0 ? nil : "code",
                durationSec: UInt64(30 + (i % 90)),
                reasonCode: i % 5 == 0 ? nil : .ok,
                usage: nil,
                summary: nil
            ))
        }

        let start = CFAbsoluteTimeGetCurrent()
        let sorted = StatsAnalytics.filteredRuns(from: runs, status: .all, searchText: "")
        let elapsedMs = (CFAbsoluteTimeGetCurrent() - start) * 1_000
        #expect(sorted.count == 1_000)
        for (a, b) in zip(sorted, sorted.dropFirst()) {
            let ta = try #require(StatsAnalytics.parseTimestamp(a.ts))
            let tb = try #require(StatsAnalytics.parseTimestamp(b.ts))
            #expect(ta >= tb)
            if ta == tb {
                #expect(a.eventId >= b.eventId)
            }
        }
        #expect(elapsedMs < 250, "Expected 1,000-row filteredRuns under 250ms, got \(elapsedMs)ms")
    }

    @Test("The four role rows and interactive filter fit both stats window sizes in English and Chinese")
    func interactiveStatsFitBothWindowSizes() async throws {
        defer { L10n.resetConfigurationForTesting() }
        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport()
        let evidenceDir = ProcessInfo.processInfo.environment["ANULUS_STATS_EVIDENCE_DIR"]
        for (language, recognitionLanguage) in [("en", "en-US"), ("zh-Hans", "zh-Hans")] {
            L10n.configure(language: language)
            let store = StatsStore(host: nil, knownWorkspaces: showcase.workspaces)
            store.seedOfflineShowcase(report: showcase.report, workspaces: showcase.workspaces, hosts: showcase.hosts)
            let controller = StatsWindowController()
            defer { controller.teardown() }
            controller.present(store: store, autoLoad: false, colorScheme: .light)
            let window = try #require(controller.window)

            func renderedText(
                useLanguageCorrection: Bool = false,
                customWords: [String] = [],
                preferAccessibilityFallback: Bool = false
            ) throws -> [RecognizedTextEntry] {
                let view = try #require(window.contentView)
                let bitmap = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
                view.cacheDisplay(in: view.bounds, to: bitmap)
                let capture = try #require(bitmap.cgImage)
                return try recognizeWindowText(
                    capture,
                    in: window,
                    recognitionLanguages: [recognitionLanguage],
                    useLanguageCorrection: useLanguageCorrection,
                    customWords: customWords,
                    preferAccessibilityFallback: preferAccessibilityFallback
                )
            }

            for size in [StatsWindowController.defaultSize, StatsWindowController.minimumSize] {
                window.setContentSize(size)
                store.selectedSection = .overview
                await pumpTestWindow(window)
                let roleLabels = [
                    L10n.string("stats.role.l1"), L10n.string("stats.role.l2"), L10n.string("stats.role.l3"),
                    L10n.string("stats.role.verify"),
                ]
                window.makeFirstResponder(nil)
                await pumpTestWindow(window)
                func assertOverview(_ overview: [RecognizedTextEntry], pathLabel: String) throws {
                    let roleRows = try roleLabels.map { label in
                        return try #require(overview.first { item in
                            let normalized = item.text
                                .replacingOccurrences(of: "З", with: "3")
                                .replacingOccurrences(of: "з", with: "3")
                            let matchesLabel = normalized == label
                                || normalized.hasSuffix(label)
                                || normalized.contains(label + " ")
                                || normalized.contains(" " + label + " ")
                            return item.bounds.minX > 0.55 && matchesLabel
                        }, "Missing role '\(label)' (\(language) \(size), \(pathLabel))")
                    }
                    for (top, bottom) in zip(roleRows, roleRows.dropFirst()) {
                        #expect(
                            top.bounds.minY > bottom.bounds.maxY,
                            "Role rows out of order (\(language) \(size), \(pathLabel))"
                        )
                    }
                    let overviewText = overview.map(\.text).joined(separator: " ")
                    #expect(!overviewText.contains("Run Share") && !overviewText.contains("运行占比"))
                    #expect(!overviewText.contains("Handoff") && !overviewText.contains("跨区协作"))
                    #expect(!overviewText.contains("缓存写入") && !overviewText.contains("Cache Write"))
                }
                try assertOverview(
                    try renderedText(useLanguageCorrection: true, customWords: roleLabels),
                    pathLabel: "Vision OCR"
                )
                try assertOverview(
                    try renderedText(useLanguageCorrection: true, customWords: roleLabels, preferAccessibilityFallback: true),
                    pathLabel: "accessibility fallback"
                )

                if let evidenceDir {
                    let widthLabel = size == StatsWindowController.defaultSize ? "wide" : "narrow"
                    let languageLabel = language == "zh-Hans" ? "zh" : "en"
                    if languageLabel == "zh" || (widthLabel == "wide" && languageLabel == "en") {
                        let view = try #require(window.contentView)
                        let bounds = view.bounds
                        let bitmap = try #require(NSBitmapImageRep(
                            bitmapDataPlanes: nil, pixelsWide: Int(bounds.width * 2), pixelsHigh: Int(bounds.height * 2),
                            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
                        ))
                        bitmap.size = bounds.size
                        view.cacheDisplay(in: bounds, to: bitmap)
                        let data = try #require(bitmap.representation(using: .png, properties: [:]))
                        let output = URL(fileURLWithPath: evidenceDir, isDirectory: true)
                        try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
                        try data.write(
                            to: output.appending(path: "stats-overview-light-\(widthLabel)-\(languageLabel)@2x.png"),
                            options: .atomic
                        )
                    }
                }

                store.selectedSection = .runs
                store.runsStatusFilter = .interactive
                store.runsSearchText = "sess_"
                window.makeFirstResponder(nil)
                await pumpTestWindow(window)
                func assertRuns(_ runs: [RecognizedTextEntry], pathLabel: String) throws {
                    let filterLabel = L10n.string("stats.runs.filter.interactive")
                    let filter = try #require(
                        runs.first { $0.text.contains(filterLabel) },
                        "Missing runs filter (\(language) \(size), \(pathLabel))"
                    )
                    let query = try #require(
                        runs.first { $0.text.contains("sess_") && $0.bounds.minX > 0.4 && $0.bounds.minY > 0.8 },
                        "Missing runs query (\(language) \(size), \(pathLabel))"
                    )
                    let countText = L10n.format("stats.runs.count", "4")
                    let count = try #require(
                        runs.first {
                            $0.text.replacingOccurrences(of: " ", with: "")
                                == countText.replacingOccurrences(of: " ", with: "")
                        },
                        "Missing runs count (\(language) \(size), \(pathLabel))"
                    )
                    #expect(
                        filter.bounds.maxX < query.bounds.minX && query.bounds.maxX < count.bounds.minX,
                        "Runs toolbar horizontal order (\(language) \(size), \(pathLabel))"
                    )
                    #expect(count.bounds.maxX < 0.985, "Runs count clipped (\(language) \(size), \(pathLabel))")
                    #expect(
                        abs(filter.bounds.midY - count.bounds.midY) < 0.02,
                        "Runs toolbar vertical alignment (\(language) \(size), \(pathLabel))"
                    )
                }
                try assertRuns(try renderedText(), pathLabel: "Vision OCR")
                try assertRuns(try renderedText(preferAccessibilityFallback: true), pathLabel: "accessibility fallback")
            }

            if language == "zh-Hans", let evidenceDir {
                let darkStore = StatsStore(host: nil, knownWorkspaces: showcase.workspaces)
                darkStore.seedOfflineShowcase(report: showcase.report, workspaces: showcase.workspaces, hosts: showcase.hosts)
                let darkController = StatsWindowController()
                defer { darkController.teardown() }
                darkController.present(store: darkStore, autoLoad: false, colorScheme: .dark)
                let darkWindow = try #require(darkController.window)
                darkWindow.setContentSize(StatsWindowController.defaultSize)
                darkStore.selectedSection = .overview
                await pumpTestWindow(darkWindow)
                await pumpTestWindow(darkWindow)
                darkWindow.makeFirstResponder(nil)
                await pumpTestWindow(darkWindow)
                let view = try #require(darkWindow.contentView)
                let bounds = view.bounds
                let bitmap = try #require(NSBitmapImageRep(
                    bitmapDataPlanes: nil, pixelsWide: Int(bounds.width * 2), pixelsHigh: Int(bounds.height * 2),
                    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
                ))
                bitmap.size = bounds.size
                view.cacheDisplay(in: bounds, to: bitmap)
                let data = try #require(bitmap.representation(using: .png, properties: [:]))
                let output = URL(fileURLWithPath: evidenceDir, isDirectory: true)
                try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
                try data.write(
                    to: output.appending(path: "stats-overview-dark-wide-zh@2x.png"),
                    options: .atomic
                )
            }
        }

        if let evidenceDir {
            let output = URL(fileURLWithPath: evidenceDir, isDirectory: true)
            let evidenceFiles = [
                "stats-overview-light-wide-zh@2x.png",
                "stats-overview-dark-wide-zh@2x.png",
                "stats-overview-light-narrow-zh@2x.png",
                "stats-overview-light-wide-en@2x.png",
            ]
            for name in evidenceFiles {
                #expect(FileManager.default.fileExists(atPath: output.appending(path: name).path))
            }
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/shasum")
            process.arguments = ["-a", "256"] + evidenceFiles
            process.currentDirectoryURL = output
            let pipe = Pipe()
            process.standardOutput = pipe
            try process.run()
            let digestData = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            #expect(process.terminationStatus == 0)
            let manifest = String(decoding: digestData, as: UTF8.self)
            try manifest.write(to: output.appending(path: "evidence.sha256"), atomically: true, encoding: .utf8)
        }
    }

    @Test("Efficiency chart places faster durations to the right and zero at the right edge")
    func efficiencyChartReversesDuration() {
        let fastDuration = 90.0
        let slowDuration = 300.0
        let medianDuration = (fastDuration + slowDuration) / 2
        let domainMax = StatsView.efficiencyChartDomainMax(for: [fastDuration, slowDuration])
        let fastX = StatsView.efficiencyPlottedX(durationSec: fastDuration, domainMax: domainMax)
        let slowX = StatsView.efficiencyPlottedX(durationSec: slowDuration, domainMax: domainMax)
        let referenceX = StatsView.efficiencyPlottedX(durationSec: medianDuration, domainMax: domainMax)

        #expect(domainMax > slowDuration)
        #expect(fastX > referenceX)
        #expect(referenceX > slowX)
        #expect(referenceX == (fastX + slowX) / 2)
        #expect(StatsView.efficiencyPlottedX(durationSec: 0, domainMax: domainMax) == domainMax)
        #expect(StatsView.efficiencyPlottedX(durationSec: domainMax, domainMax: domainMax) == 0)
    }

    @Test("Efficiency quadrant labels use the approved Chinese and English copy")
    func efficiencyQuadrantLabels() {
        defer { L10n.resetConfigurationForTesting() }

        L10n.configure(language: "zh-Hans")
        #expect(L10n.string("stats.quadrant.fast_reliable") == "稳且快")
        #expect(L10n.string("stats.quadrant.slow_reliable") == "稳但偏慢")
        #expect(L10n.string("stats.quadrant.fast_risky") == "快但易返工")
        #expect(L10n.string("stats.quadrant.slow_risky") == "偏慢易返工")

        L10n.configure(language: "en")
        #expect(L10n.string("stats.quadrant.fast_reliable") == "Fast, Reliable")
        #expect(L10n.string("stats.quadrant.slow_reliable") == "Slow, Reliable")
        #expect(L10n.string("stats.quadrant.fast_risky") == "Fast, High Rework")
        #expect(L10n.string("stats.quadrant.slow_risky") == "Slow, High Rework")
    }

    @Test("A3: StatsAnalytics computes all five module aggregations accurately across timezones, streaks, night window, quadrants, filtering, and empty boundaries")
    func a3StatsAnalyticsComprehensiveCoverage() throws {
        let shanghai = try #require(TimeZone(identifier: "Asia/Shanghai"))
        let utc = TimeZone(secondsFromGMT: 0) ?? .gmt

        func makeRun(
            id: String,
            ts: String,
            workspace: String = "ws-a",
            host: String = "host-1",
            taskId: String = "T-1",
            briefVersion: String? = "v1",
            event: EventKindInfo = .delivered,
            reason: ReasonCodeInfo? = .ok,
            engine: String? = "codex",
            model: String? = "m-alpha",
            family: String? = "Alpha",
            profile: String? = "code",
            duration: UInt64? = 120,
            input: UInt64 = 1_000,
            output: UInt64 = 500,
            cacheRead: UInt64 = 8_000,
            cacheWrite: UInt64 = 500,
            reasoning: UInt64 = 100,
            costUsd: Double? = 1.5,
            estimated: Bool = false,
            summary: String? = nil
        ) -> StatsRunInfo {
            StatsRunInfo(
                workspace: workspace,
                host: host,
                taskId: taskId,
                jobId: "job-\(id)",
                briefVersion: briefVersion,
                eventId: id,
                ts: ts,
                latestEvent: event,
                role: .l3,
                engine: engine,
                model: model,
                modelFamily: family,
                profile: profile,
                durationSec: duration,
                reasonCode: reason,
                usage: LedgerUsageInfo(
                    inputTokens: input,
                    outputTokens: output,
                    cacheReadTokens: cacheRead,
                    cacheWriteTokens: cacheWrite,
                    reasoningTokens: reasoning,
                    costUsd: costUsd,
                    costEstimated: estimated
                ),
                summary: summary
            )
        }

        // 1. Empty boundaries
        let emptyTokens = StatsTokenTotalsInfo(input: "0", output: "0", cacheRead: "0", cacheWrite: "0", reasoning: "0")
        let emptyComp = StatsAnalytics.tokenComposition(from: emptyTokens)
        #expect(emptyComp.count == 4)
        #expect(emptyComp.map(\.kind) == [.input, .cache, .output, .reasoning])
        #expect(emptyComp.allSatisfy { $0.tokens == 0 && $0.share == 0 })
        let emptyRoles = StatsAnalytics.roleBreakdown(from: [])
        #expect(StatsRoleKind.allCases == [.l1, .l2, .l3, .verify])
        #expect(emptyRoles.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(emptyRoles.allSatisfy { $0.runCount == 0 && $0.tokens == 0 && $0.tokenShare == 0 })
        #expect(StatsAnalytics.outcomeBreakdown(from: []).allSatisfy { $0.count == 0 && $0.share == 0 })
        #expect(StatsAnalytics.usageTrend(from: [], timeZone: shanghai).points.isEmpty)
        let emptyRhythm = StatsAnalytics.rhythmSummary(from: [], timeZone: shanghai)
        #expect(emptyRhythm.hourly.count == 24)
        #expect(emptyRhythm.weekdays.count == 7)
        #expect(emptyRhythm.periods.count == 4)
        #expect(emptyRhythm.activeDays == 0)
        #expect(emptyRhythm.longestStreakDays == 0)
        #expect(emptyRhythm.peakDay == nil)
        #expect(emptyRhythm.nightShare == nil)
        #expect(StatsAnalytics.hostDistribution(from: []).isEmpty)
        let emptyReport = StatsReportInfo(
            overall: StatsMetricsInfo(
                totalRuns: 0, deliveries: 0, verifyPassed: 0, verifyRework: 0,
                reworkRate: nil, techBugReworkRate: nil, reasonCodes: [:],
                failures: 0, envIssues: 0, meanDurationSec: nil, medianDurationSec: nil, p90DurationSec: nil,
                tokens: emptyTokens, cacheHitRate: nil,
                cost: StatsCostTotalsInfo(actualUsd: 0, estimatedUsd: 0, actualSamples: 0, estimatedSamples: 0)
            ),
            byModelFamily: [], byModel: [], byEngine: [], byProfile: [], byWorkspace: [], runs: [], l3AttributedQuality: []
        )
        let emptyQuality = StatsAnalytics.qualitySummary(from: emptyReport)
        #expect(emptyQuality.briefFirstStartRate == nil)
        #expect(emptyQuality.verifyInterceptRate == nil)
        #expect(emptyQuality.techBugReworkRate == nil)
        #expect(StatsAnalytics.efficiencyMatrix(from: emptyReport).points.isEmpty)

        // 2. Token composition (4 non-overlapping slices; cacheWrite folds into cache, input stays pure totals.input, and sum equals StatsFormatter.totalTokens)
        let tokens = StatsTokenTotalsInfo(input: "100", output: "100", cacheRead: "700", cacheWrite: "100", reasoning: "50")
        let comp = StatsAnalytics.tokenComposition(from: tokens)
        #expect(comp.count == 4)
        #expect(comp.map(\.kind) == [.input, .cache, .output, .reasoning])
        #expect(abs(comp.reduce(0.0) { $0 + $1.tokens } - StatsFormatter.totalTokens(tokens)) < 0.0001)
        #expect(abs(comp[0].tokens - 100.0) < 0.0001)
        #expect(abs(comp[1].tokens - 800.0) < 0.0001)
        #expect(abs(comp[2].tokens - 50.0) < 0.0001)
        #expect(abs(comp[3].tokens - 50.0) < 0.0001)
        #expect(abs(comp[0].share - 0.10) < 0.0001)
        #expect(abs(comp[1].share - 0.80) < 0.0001)
        #expect(abs(comp[2].share - 0.05) < 0.0001)
        #expect(abs(comp[3].share - 0.05) < 0.0001)
        #expect(abs(comp.reduce(0.0) { $0 + $1.share } - 1.0) < 0.0001)

        // 3. Role share, verification outcomes, cross-year streak & night boundary (19:00-04:59 in Asia/Shanghai UTC+8)
        // Asia/Shanghai local times:
        // - 2026-12-30T10:30:00Z -> 2026-12-30 18:30 (evening, daytime - NOT night)
        // - 2026-12-30T11:00:00Z -> 2026-12-30 19:00 (evening, NIGHT boundary inclusive)
        // - 2026-12-31T20:59:00Z -> 2027-01-01 04:59 (lateNight, NIGHT boundary inclusive, cross-year day 2027-01-01!)
        // - 2026-12-31T02:00:00Z -> 2026-12-31 10:00 (morning, daytime, bridges Dec 30 -> Dec 31 -> Jan 1 streak = 3)
        // - 2027-01-01T00:00:00Z -> 2027-01-01 08:00 (morning, daytime, NOT night)
        // - 2027-01-03T06:00:00Z -> 2027-01-03 14:00 (afternoon, daytime, gap on Jan 2 breaks streak)
        // - 2026-12-31T21:00:00Z -> 2027-01-01 05:00 (lateNight, NOT night boundary exclusive!)
        let runs: [StatsRunInfo] = [
            makeRun(id: "e1", ts: "2026-12-30T10:30:00Z", workspace: "ws-a", host: "mac-a", taskId: "CORE-1", event: .delivered, model: "m-fast-good", duration: 100, input: 1000, output: 500, cacheRead: 8000, cacheWrite: 500, costUsd: 2.0, summary: "Delivered parser"),
            makeRun(id: "e2", ts: "2026-12-30T11:00:00Z", workspace: "ws-a", host: "mac-a", taskId: "CORE-1", event: .verifyPassed, model: "m-verify", duration: 80, input: 500, output: 500, cacheRead: 3000, cacheWrite: 0, costUsd: 1.0, summary: "Verified parser"),
            makeRun(id: "e3", ts: "2026-12-31T02:00:00Z", workspace: "ws-b", host: "mac-b", taskId: "UI-2", event: .needsHuman, model: "m-verify", duration: 90, input: 500, output: 500, cacheRead: 3000, cacheWrite: 0, costUsd: 1.0, summary: "Needs visual check"),
            makeRun(id: "e4", ts: "2026-12-31T20:59:00Z", workspace: "ws-a", host: "mac-a", taskId: "UI-3", event: .verifyRework, reason: .techBug, model: "m-verify", duration: 150, input: 500, output: 500, cacheRead: 3000, cacheWrite: 0, costUsd: 1.5, summary: "Crash on empty input"),
            makeRun(id: "e5", ts: "2026-12-31T21:00:00Z", workspace: "ws-a", host: "mac-a", taskId: "UI-4", event: .verifyRework, reason: .specGap, model: "m-verify", duration: 110, input: 500, output: 500, cacheRead: 3000, cacheWrite: 0, costUsd: 1.0, summary: "Missing header spec"),
            makeRun(id: "e6", ts: "2027-01-01T00:00:00Z", workspace: "ws-b", host: "mac-b", taskId: "DOCS-5", event: .gapBlocked, reason: .whitelistGap, model: "m-slow-bad", duration: 300, input: 2000, output: 1000, cacheRead: 5000, cacheWrite: 0, costUsd: 3.0, summary: "Whitelist gap reported"),
            makeRun(id: "e7", ts: "2027-01-03T06:00:00Z", workspace: "ws-b", host: "mac-b", taskId: "HAND-6", event: .handoffDelivered, model: "m-fast-good", duration: 120, input: 1000, output: 1000, cacheRead: 2000, cacheWrite: 0, costUsd: 1.5, summary: "Cross-workspace handoff"),
            makeRun(id: "e8", ts: "2027-01-03T06:30:00Z", workspace: "ws-a", host: "mac-a", taskId: "FAIL-7", event: .failed, reason: .envIssue, model: "m-fast-bad", duration: 90, input: 1000, output: 0, cacheRead: 1000, cacheWrite: 0, costUsd: 0.5, summary: "Environment timeout"),
        ]

        let roles = StatsAnalytics.roleBreakdown(from: runs)
        #expect(roles.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(roles.first(where: { $0.role == .l2 })?.runCount == 1)
        #expect(StatsAnalytics.roleKind(for: .handoffDelivered) == .l2)
        #expect(roles.first(where: { $0.role == .l3 })?.runCount == 3)
        #expect(roles.first(where: { $0.role == .verify })?.runCount == 4)
        #expect(abs(roles.reduce(0.0) { $0 + $1.tokens } - runs.reduce(0.0) { $0 + StatsAnalytics.runTokens($1) }) < 0.0001)
        #expect(abs(roles.reduce(0.0) { $0 + $1.tokenShare } - 1.0) < 0.0001)

        let outcomes = StatsAnalytics.outcomeBreakdown(from: runs)
        #expect(outcomes.first(where: { $0.kind == .passed })?.count == 2) // verifyPassed + needsHuman
        #expect(outcomes.first(where: { $0.kind == .techRework })?.count == 1)
        #expect(outcomes.first(where: { $0.kind == .specRework })?.count == 1)
        #expect(outcomes.first(where: { $0.kind == .gapBlocked })?.count == 1)
        #expect(outcomes.first(where: { $0.kind == .blockedOrFailed })?.count == 1)

        let rhythm = StatsAnalytics.rhythmSummary(from: runs, timeZone: shanghai)
        #expect(rhythm.activeDays == 4) // Dec 30, Dec 31, Jan 1, Jan 3
        #expect(rhythm.longestStreakDays == 3) // Dec 30 -> Dec 31 -> Jan 1
        #expect(rhythm.peakDay?.dateKey == "2027-01-01") // 3 runs on Jan 1 (04:59, 05:00, 08:00)
        #expect(rhythm.peakDay?.runCount == 3)
        #expect(rhythm.nightRunCount == 2) // 19:00 and 04:59 only (18:30 and 05:00 excluded!)
        #expect(abs((rhythm.nightShare ?? 0) - 0.25) < 0.0001)
        #expect(rhythm.hourly[19].runCount == 1 && rhythm.hourly[19].isNight)
        #expect(rhythm.hourly[4].runCount == 1 && rhythm.hourly[4].isNight)
        #expect(rhythm.hourly[5].runCount == 1 && !rhythm.hourly[5].isNight)
        #expect(rhythm.hourly[18].runCount == 1 && !rhythm.hourly[18].isNight)

        // 4. Daily vs Weekly trend switch
        let shortTrend = StatsAnalytics.usageTrend(from: runs, timeZone: shanghai)
        #expect(shortTrend.granularity == .day)
        #expect(shortTrend.points.count == 5) // Dec 30, Dec 31, Jan 1, Jan 2 (0), Jan 3
        #expect(shortTrend.points[3].runCount == 0)

        let longSpanRuns = [
            makeRun(id: "long-1", ts: "2026-10-01T12:00:00Z"),
            makeRun(id: "long-2", ts: "2026-12-20T12:00:00Z"),
        ]
        let weeklyTrend = StatsAnalytics.usageTrend(from: longSpanRuns, timeZone: utc)
        #expect(weeklyTrend.granularity == .week)
        #expect(weeklyTrend.points.count >= 10)

        // 5. Host distribution
        let hosts = StatsAnalytics.hostDistribution(from: runs)
        #expect(hosts.map(\.host) == ["mac-a", "mac-b"])
        #expect(hosts[0].runCount == 5)
        #expect(hosts[1].runCount == 3)
        #expect(abs(hosts[0].runShare - (5.0 / 8.0)) < 0.0001)

        // 6. Quality summary (briefFirstStartRate, verifyInterceptRate) & Four-Quadrant Efficiency Matrix
        // Each attributed (modelFamily, model) cohort aggregates strictly from its own `.delivered` L3 runs.
        let cohortRuns: [StatsRunInfo] = runs + [
            makeRun(id: "q1", ts: "2026-12-30T10:35:00Z", event: .delivered, model: "m-fast-good", family: "A", duration: 100, input: 100_000, output: 100_000, cacheRead: 1_800_000, cacheWrite: 0, costUsd: 4.0),
            makeRun(id: "q2", ts: "2026-12-30T10:40:00Z", event: .delivered, model: "m-slow-good", family: "B", duration: 400, input: 300_000, output: 100_000, cacheRead: 1_600_000, cacheWrite: 0, costUsd: 8.0),
            makeRun(id: "q3", ts: "2026-12-30T10:45:00Z", event: .delivered, model: "m-fast-bad", family: "C", duration: 90, input: 400_000, output: 0, cacheRead: 600_000, cacheWrite: 0, costUsd: 1.0),
            makeRun(id: "q4", ts: "2026-12-30T10:50:00Z", event: .delivered, model: "m-slow-bad", family: "D", duration: 300, input: 300_000, output: 0, cacheRead: 700_000, cacheWrite: 0, costUsd: 5.0),
        ]
        func sampleMetrics(median: Double, tokens: UInt64, cost: Double, cacheHit: Double) -> StatsMetricsInfo {
            StatsMetricsInfo(
                totalRuns: 10, deliveries: 5, verifyPassed: 4, verifyRework: 1,
                reworkRate: 0.2, techBugReworkRate: 0.1, reasonCodes: [:],
                failures: 0, envIssues: 0, meanDurationSec: median, medianDurationSec: median, p90DurationSec: UInt64(median * 2),
                tokens: StatsTokenTotalsInfo(input: String(tokens), output: "0", cacheRead: "0", cacheWrite: "0", reasoning: "0"),
                cacheHitRate: cacheHit,
                cost: StatsCostTotalsInfo(actualUsd: cost, estimatedUsd: 0, actualSamples: 10, estimatedSamples: 0)
            )
        }
        let qualityReport = StatsReportInfo(
            overall: StatsMetricsInfo(
                totalRuns: UInt64(cohortRuns.count), deliveries: 3, verifyPassed: 2, verifyRework: 2,
                reworkRate: 0.5, techBugReworkRate: 0.25, reasonCodes: [:],
                failures: 2, envIssues: 2, meanDurationSec: 150, medianDurationSec: 120, p90DurationSec: 300,
                tokens: tokens, cacheHitRate: 0.8,
                cost: StatsCostTotalsInfo(actualUsd: 29.5, estimatedUsd: 0, actualSamples: UInt64(cohortRuns.count), estimatedSamples: 0)
            ),
            byModelFamily: [],
            byModel: [
                StatsModelStatsInfo(name: "m-fast-good", isTrial: false, metrics: sampleMetrics(median: 999, tokens: 1, cost: 999, cacheHit: 0.01)),
                StatsModelStatsInfo(name: "m-slow-good", isTrial: false, metrics: sampleMetrics(median: 999, tokens: 1, cost: 999, cacheHit: 0.01)),
                StatsModelStatsInfo(name: "m-fast-bad", isTrial: true, metrics: sampleMetrics(median: 999, tokens: 1, cost: 999, cacheHit: 0.01)),
                StatsModelStatsInfo(name: "m-slow-bad", isTrial: false, metrics: sampleMetrics(median: 999, tokens: 1, cost: 999, cacheHit: 0.01)),
            ],
            byEngine: [], byProfile: [], byWorkspace: [],
            runs: cohortRuns,
            l3AttributedQuality: [
                StatsAttributedQualityInfo(modelFamily: "A", model: "m-fast-good", verifyPassed: 9, verifyRework: 1, techBug: 0, reworkRate: 0.1, techBugReworkRate: 0.0),
                StatsAttributedQualityInfo(modelFamily: "B", model: "m-slow-good", verifyPassed: 8, verifyRework: 2, techBug: 1, reworkRate: 0.2, techBugReworkRate: 0.1),
                StatsAttributedQualityInfo(modelFamily: "C", model: "m-fast-bad", verifyPassed: 5, verifyRework: 5, techBug: 4, reworkRate: 0.5, techBugReworkRate: 0.4),
                StatsAttributedQualityInfo(modelFamily: "D", model: "m-slow-bad", verifyPassed: 4, verifyRework: 6, techBug: 5, reworkRate: 0.6, techBugReworkRate: 0.5),
            ]
        )
        let qSummary = StatsAnalytics.qualitySummary(from: qualityReport)
        // delivered = 5 (e1, q1, q2, q3, q4), gapBlocked = 1 (e6) -> briefFirstStartRate = 5/6
        #expect(abs((qSummary.briefFirstStartRate ?? -1) - (5.0 / 6.0)) < 0.0001)
        // verifyPassed = 2, verifyRework = 2 -> verifyInterceptRate = 0.5
        #expect(abs((qSummary.verifyInterceptRate ?? -1) - 0.5) < 0.0001)
        // techBug = 1 (e4), specRework = 1 (e5), matches overall.techBugReworkRate = 0.25
        #expect(qSummary.techBugCount == 1)
        #expect(qSummary.specReworkCount == 1)
        #expect(qSummary.techBugCount + qSummary.specReworkCount == qSummary.verifyReworkCount)

        let matrix = StatsAnalytics.efficiencyMatrix(from: qualityReport)
        #expect(matrix.points.count == 4)
        // Durations strictly from (family, model) L3 runs: A=100, B=400, C=90, D=300 (ignoring byModel=999)
        // Sorted durations: [90, 100, 300, 400] -> median = 200; pass rates: [0.4, 0.5, 0.8, 0.9] -> median = 0.65
        #expect(abs((matrix.medianDurationReference ?? 0) - 200.0) < 0.0001)
        #expect(abs((matrix.medianFirstPassReference ?? 0) - 0.65) < 0.0001)
        let byName = Dictionary(uniqueKeysWithValues: matrix.points.compactMap { p in p.model.map { ($0, p) } })
        #expect(matrix.quadrant(for: try #require(byName["m-fast-good"])) == .fastReliable)
        #expect(matrix.quadrant(for: try #require(byName["m-slow-good"])) == .slowReliable)
        #expect(matrix.quadrant(for: try #require(byName["m-fast-bad"])) == .fastRisky)
        #expect(matrix.quadrant(for: try #require(byName["m-slow-bad"])) == .slowRisky)
        #expect(abs((byName["m-fast-good"]?.costPerMillionUsd ?? 0) - 2.0) < 0.0001)
        #expect(abs((byName["m-fast-good"]?.cacheHitRate ?? 0) - (1_800_000.0 / 1_900_000.0)) < 0.0001)
        #expect(byName["m-fast-bad"]?.isTrial == true)

        // 7. Runs filtering: reverse chronological order, status filter, keyword search
        let allFiltered = StatsAnalytics.filteredRuns(from: runs, status: .all, searchText: "")
        #expect(allFiltered.first?.eventId == "e8")
        #expect(allFiltered.last?.eventId == "e1")
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .passed, searchText: "").map(\.eventId) == ["e7", "e3", "e2", "e1"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .rework, searchText: "").map(\.eventId) == ["e5", "e4"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .blocked, searchText: "").map(\.eventId) == ["e6"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .failed, searchText: "").map(\.eventId) == ["e8"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .all, searchText: "CRASH").map(\.eventId) == ["e4"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .all, searchText: "mac-b").map(\.eventId) == ["e7", "e6", "e3"])
        #expect(StatsAnalytics.filteredRuns(from: runs, status: .all, searchText: "nonexistent-xyz").isEmpty)
    }

    @Test("A3 regression: midnight DST bucketing, unlinked tech-bug KPI parity, L3-only efficiency isolation, and non-overlapping token composition")
    func a3StatsAnalyticsDstQualityAndFamilyIsolationRegressions() throws {
        func makeRun(
            _ id: String,
            _ ts: String,
            host: String = "sample-host",
            event: EventKindInfo = .delivered,
            role: RoleInfo = .l3,
            reason: ReasonCodeInfo? = .ok,
            model: String? = "shared",
            family: String? = "A",
            profile: String? = "sample",
            duration: UInt64? = 100,
            input: UInt64 = 100,
            cacheRead: UInt64? = 0,
            cost: Double? = 1.0
        ) -> StatsRunInfo {
            StatsRunInfo(
                workspace: "sample",
                host: host,
                taskId: "T",
                jobId: id,
                briefVersion: "v1",
                eventId: id,
                ts: ts,
                latestEvent: event,
                role: role,
                engine: "sample",
                model: model,
                modelFamily: family,
                profile: profile,
                durationSec: duration,
                reasonCode: reason,
                usage: LedgerUsageInfo(
                    inputTokens: input,
                    outputTokens: 0,
                    cacheReadTokens: cacheRead,
                    cacheWriteTokens: 0,
                    reasoningTokens: 0,
                    costUsd: cost,
                    costEstimated: false
                ),
                summary: nil
            )
        }

        func makeMetrics(
            count: UInt64,
            tokens: UInt64 = 100,
            cache: UInt64 = 0,
            cost: Double = 1.0,
            pass: UInt64 = 0,
            rework: UInt64 = 0,
            techRate: Double? = nil,
            duration: Double? = nil
        ) -> StatsMetricsInfo {
            StatsMetricsInfo(
                totalRuns: count,
                deliveries: 0,
                verifyPassed: pass,
                verifyRework: rework,
                reworkRate: nil,
                techBugReworkRate: techRate,
                reasonCodes: [:],
                failures: 0,
                envIssues: 0,
                meanDurationSec: nil,
                medianDurationSec: duration,
                p90DurationSec: nil,
                tokens: StatsTokenTotalsInfo(
                    input: String(tokens),
                    output: "0",
                    cacheRead: String(cache),
                    cacheWrite: "0",
                    reasoning: "0"
                ),
                cacheHitRate: (tokens + cache) > 0 ? Double(cache) / Double(tokens + cache) : nil,
                cost: StatsCostTotalsInfo(
                    actualUsd: cost,
                    estimatedUsd: 0,
                    actualSamples: count,
                    estimatedSamples: 0
                )
            )
        }

        func makeAttributed(_ family: String, pass: UInt64, rework: UInt64, tech: UInt64) -> StatsAttributedQualityInfo {
            let total = Double(pass + rework)
            return StatsAttributedQualityInfo(
                modelFamily: family,
                model: "shared",
                verifyPassed: pass,
                verifyRework: rework,
                techBug: tech,
                reworkRate: Double(rework) / total,
                techBugReworkRate: Double(tech) / total
            )
        }

        // 1. Midnight DST spring-forward in America/Sao_Paulo (2018-11-04 00:00 -> 01:00) must keep all 3 daily buckets.
        let saoPaulo = try #require(TimeZone(identifier: "America/Sao_Paulo"))
        let dstRuns = [
            makeRun("r0", "2018-11-03T15:00:00Z"),
            makeRun("r1", "2018-11-04T15:00:00Z"),
            makeRun("r2", "2018-11-05T15:00:00Z"),
        ]
        let dstTrend = StatsAnalytics.usageTrend(from: dstRuns, timeZone: saoPaulo)
        #expect(dstTrend.granularity == .day)
        #expect(dstTrend.points.map(\.runCount) == [1, 1, 1])
        #expect(abs(dstTrend.points.map(\.tokens).reduce(0, +) - 300.0) < 0.0001)
        #expect(abs(dstTrend.points.map(\.costUsd).reduce(0, +) - 3.0) < 0.0001)

        // Starting directly on the 23-hour DST day must also retain the following day's bucket.
        let dstStartTrend = StatsAnalytics.usageTrend(from: Array(dstRuns.dropFirst()), timeZone: saoPaulo)
        #expect(dstStartTrend.points.map(\.runCount) == [1, 1])
        #expect(abs(dstStartTrend.points.map(\.costUsd).reduce(0, +) - 2.0) < 0.0001)

        // 2. Partial L3 attribution with 2 tech_bug reworks must report tech=2, spec=0, rate=100%.
        let eventDate = "2026-12-20T12:00:00Z"
        let partialTechReport = StatsReportInfo(
            overall: makeMetrics(count: 2, rework: 2, techRate: 1.0),
            byModelFamily: [],
            byModel: [],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [
                makeRun("linked", eventDate, event: .verifyRework, reason: .techBug),
                makeRun("unlinked", eventDate, event: .verifyRework, reason: .techBug),
            ],
            l3AttributedQuality: [makeAttributed("A", pass: 0, rework: 1, tech: 1)]
        )
        let partialQuality = StatsAnalytics.qualitySummary(from: partialTechReport)
        #expect(partialQuality.techBugCount == 2)
        #expect(partialQuality.specReworkCount == 0)
        #expect(partialQuality.techBugCount + partialQuality.specReworkCount == partialQuality.verifyReworkCount)
        #expect(partialQuality.techBugReworkRate == 1.0)

        // Empty runs fallback derives tech/spec rework breakdown from overall.verifyRework and techBugReworkRate.
        let summaryOnlyReport = StatsReportInfo(
            overall: makeMetrics(count: 10, pass: 8, rework: 2, techRate: 0.1),
            byModelFamily: [],
            byModel: [],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [],
            l3AttributedQuality: []
        )
        let summaryOnlyQuality = StatsAnalytics.qualitySummary(from: summaryOnlyReport)
        #expect(summaryOnlyQuality.techBugCount == 1)
        #expect(summaryOnlyQuality.specReworkCount == 1)
        #expect(summaryOnlyQuality.techBugReworkRate == 0.1)

        // 3. Cross-family same-name model cohorts and VERIFY-only filtered views must stay strictly isolated.
        let verifyOnlyReport = StatsReportInfo(
            overall: makeMetrics(count: 1, pass: 1),
            byModelFamily: [],
            byModel: [StatsModelStatsInfo(name: "shared", isTrial: false, metrics: makeMetrics(count: 1, pass: 1, duration: 900))],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [makeRun("verify", eventDate, event: .verifyPassed, duration: 900)],
            l3AttributedQuality: [makeAttributed("A", pass: 1, rework: 0, tech: 0)]
        )
        let verifyOnlyMatrix = StatsAnalytics.efficiencyMatrix(from: verifyOnlyReport)
        #expect(verifyOnlyMatrix.points.count == 1)
        #expect(verifyOnlyMatrix.points[0].medianDurationSec == nil)
        #expect(verifyOnlyMatrix.points[0].cacheHitRate == nil)
        #expect(verifyOnlyMatrix.points[0].costPerMillionUsd == nil)
        #expect(verifyOnlyMatrix.plottedPoints.isEmpty)

        let cohortReport = StatsReportInfo(
            overall: makeMetrics(count: 3),
            byModelFamily: [],
            byModel: [StatsModelStatsInfo(name: "shared", isTrial: false, metrics: makeMetrics(count: 3, tokens: 300, cache: 900, cost: 22.0, duration: 300))],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [
                makeRun("a", eventDate, family: "A", duration: 100, input: 100, cacheRead: 0, cost: 1.0),
                makeRun("b", eventDate, family: "B", duration: 300, input: 200, cacheRead: 0, cost: 4.0),
                makeRun("verify", eventDate, event: .verifyPassed, family: "A", duration: 900, input: 100, cacheRead: 900, cost: 20.0),
            ],
            l3AttributedQuality: [
                makeAttributed("A", pass: 1, rework: 0, tech: 0),
                makeAttributed("B", pass: 0, rework: 1, tech: 0),
            ]
        )
        let cohortMatrix = StatsAnalytics.efficiencyMatrix(from: cohortReport)
        let pointA = try #require(cohortMatrix.points.first { $0.modelFamily == "A" })
        let pointB = try #require(cohortMatrix.points.first { $0.modelFamily == "B" })
        #expect(pointA.medianDurationSec == 100.0)
        #expect(pointB.medianDurationSec == 300.0)
        #expect(pointA.cacheHitRate == 0.0)
        #expect(pointB.cacheHitRate == 0.0)
        #expect(abs((pointA.costPerMillionUsd ?? 0) - 10_000.0) < 0.001)
        #expect(abs((pointB.costPerMillionUsd ?? 0) - 20_000.0) < 0.001)

        // 4. Failed VERIFY run (same family/model, profile="general") must never leak into L3 efficiency metrics
        // under either all-host or verify-host-only filtering.
        let l3DeliveredRun = makeRun(
            "l3-delivery",
            eventDate,
            host: "l3-host",
            event: .delivered,
            reason: .ok,
            model: "shared",
            family: "A",
            profile: "general",
            duration: 100,
            input: 100,
            cacheRead: 0,
            cost: 1.0
        )
        let verifyPassRun = makeRun(
            "verify-pass",
            eventDate,
            host: "verify-host",
            event: .verifyPassed,
            reason: .ok,
            model: "shared",
            family: "A",
            profile: "general",
            duration: 250,
            input: 0,
            cacheRead: nil,
            cost: nil
        )
        let verifyFailedRun = makeRun(
            "verify-fail",
            eventDate,
            host: "verify-host",
            event: .failed,
            reason: .envIssue,
            model: "shared",
            family: "A",
            profile: "general",
            duration: 900,
            input: 100,
            cacheRead: 900,
            cost: 20.0
        )
        let allHostsFailedVerifyReport = StatsReportInfo(
            overall: makeMetrics(count: 3, tokens: 200, cache: 900, cost: 21.0, pass: 1, duration: 250),
            byModelFamily: [],
            byModel: [],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [l3DeliveredRun, verifyPassRun, verifyFailedRun],
            l3AttributedQuality: [makeAttributed("A", pass: 1, rework: 0, tech: 0)]
        )
        let allHostsFailedVerifyMatrix = StatsAnalytics.efficiencyMatrix(from: allHostsFailedVerifyReport)
        #expect(allHostsFailedVerifyMatrix.points.count == 1)
        #expect(allHostsFailedVerifyMatrix.plottedPoints.count == 1)
        #expect(allHostsFailedVerifyMatrix.points[0].medianDurationSec == 100.0)
        #expect(allHostsFailedVerifyMatrix.points[0].cacheHitRate == 0.0)
        #expect(abs((allHostsFailedVerifyMatrix.points[0].costPerMillionUsd ?? 0) - 10_000.0) < 0.001)

        let verifyHostOnlyFailedReport = StatsReportInfo(
            overall: makeMetrics(count: 2, tokens: 100, cache: 900, cost: 20.0, pass: 1, duration: 575),
            byModelFamily: [],
            byModel: [],
            byEngine: [],
            byProfile: [],
            byWorkspace: [],
            runs: [verifyPassRun, verifyFailedRun],
            l3AttributedQuality: [makeAttributed("A", pass: 1, rework: 0, tech: 0)]
        )
        let verifyHostOnlyFailedMatrix = StatsAnalytics.efficiencyMatrix(from: verifyHostOnlyFailedReport)
        #expect(verifyHostOnlyFailedMatrix.points.count == 1)
        #expect(verifyHostOnlyFailedMatrix.plottedPoints.isEmpty)
        #expect(verifyHostOnlyFailedMatrix.points[0].medianDurationSec == nil)
        #expect(verifyHostOnlyFailedMatrix.points[0].cacheHitRate == nil)
        #expect(verifyHostOnlyFailedMatrix.points[0].costPerMillionUsd == nil)

        // Role breakdown classifies failed/aborted runs with a verify* profile into .verify while keeping general compatible.
        let verifyProfileFailed = makeRun("vf", eventDate, event: .failed, reason: .envIssue, profile: "verify_light")
        let generalProfileFailed = makeRun("gf", eventDate, event: .failed, reason: .envIssue, profile: "general")
        let verifyRoleAborted = makeRun("va", eventDate, event: .aborted, role: .verify)
        let handoffRoleFailed = makeRun("hf", eventDate, event: .failed, role: .l2Handoff)
        let roleSlices = StatsAnalytics.roleBreakdown(from: [
            verifyProfileFailed, generalProfileFailed, verifyRoleAborted, handoffRoleFailed,
        ])
        #expect(roleSlices.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(roleSlices.first(where: { $0.role == .verify })?.runCount == 2)
        #expect(roleSlices.first(where: { $0.role == .l3 })?.runCount == 1)
        #expect(roleSlices.first(where: { $0.role == .l2 })?.runCount == 1)
        #expect(StatsAnalytics.roleKind(for: handoffRoleFailed) == .l2)

        // 5. Token composition splits non-reasoning text output (output - reasoning) from reasoning without double counting,
        // matches StatsFormatter.totalTokens exactly when reasoning <= output, and clamps to 0 when reasoning > output.
        let normalTotals = StatsTokenTotalsInfo(
            input: "1000",
            output: "400",
            cacheRead: "5000",
            cacheWrite: "600",
            reasoning: "150"
        )
        let normalSlices = StatsAnalytics.tokenComposition(from: normalTotals)
        let normalSum = normalSlices.reduce(0.0) { $0 + $1.tokens }
        #expect(normalSlices.map(\.kind) == [.input, .cache, .output, .reasoning])
        #expect(abs((normalSlices.first { $0.kind == .input }?.tokens ?? -1) - 1_000.0) < 0.0001)
        #expect(abs((normalSlices.first { $0.kind == .cache }?.tokens ?? -1) - 5_600.0) < 0.0001)
        #expect(abs(normalSum - StatsFormatter.totalTokens(normalTotals)) < 0.0001)
        #expect(abs(normalSum - 7_000.0) < 0.0001)
        #expect(abs((normalSlices.first { $0.kind == .output }?.tokens ?? -1) - 250.0) < 0.0001)
        #expect(abs((normalSlices.first { $0.kind == .reasoning }?.tokens ?? -1) - 150.0) < 0.0001)
        #expect(abs(normalSlices.reduce(0.0) { $0 + $1.share } - 1.0) < 0.0001)

        let clampedTotals = StatsTokenTotalsInfo(
            input: "100",
            output: "30",
            cacheRead: "200",
            cacheWrite: "50",
            reasoning: "80"
        )
        let clampedSlices = StatsAnalytics.tokenComposition(from: clampedTotals)
        #expect(clampedSlices.map(\.kind) == [.input, .cache, .output, .reasoning])
        #expect(abs((clampedSlices.first { $0.kind == .input }?.tokens ?? -1) - 100.0) < 0.0001)
        #expect(abs((clampedSlices.first { $0.kind == .cache }?.tokens ?? -1) - 250.0) < 0.0001)
        #expect(abs((clampedSlices.first { $0.kind == .output }?.tokens ?? -1) - 0.0) < 0.0001)
        #expect(abs((clampedSlices.first { $0.kind == .reasoning }?.tokens ?? -1) - 80.0) < 0.0001)
        #expect(abs(clampedSlices.reduce(0.0) { $0 + $1.tokens } - 430.0) < 0.0001)
        #expect(abs(clampedSlices.reduce(0.0) { $0 + $1.share } - 1.0) < 0.0001)

        // 6. Showcase stats report derives every dimension from a single runs source of truth and matches ring denominator.
        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport().report
        let dispatched = showcase.runs.filter { $0.latestEvent != .interactiveTurn }
        let runTotal = UInt64(dispatched.count)
        #expect(runTotal == 49)
        #expect(showcase.runs.count == 53)
        #expect(showcase.overall.totalRuns == runTotal)
        #expect(showcase.byModelFamily.reduce(UInt64(0)) { $0 + $1.metrics.totalRuns } == runTotal)
        #expect(showcase.byModel.reduce(UInt64(0)) { $0 + $1.metrics.totalRuns } == runTotal)
        #expect(showcase.byEngine.reduce(UInt64(0)) { $0 + $1.metrics.totalRuns } == runTotal)
        #expect(showcase.byProfile.reduce(UInt64(0)) { $0 + $1.metrics.totalRuns } == runTotal)
        #expect(showcase.byWorkspace.reduce(UInt64(0)) { $0 + $1.metrics.totalRuns } == runTotal)
        let showcaseRoles = StatsAnalytics.roleBreakdown(from: showcase.runs)
        #expect(showcaseRoles.map(\.role) == [.l1, .l2, .l3, .verify])
        #expect(showcaseRoles[0].runCount == 2 && showcaseRoles[0].tokens > 0)
        #expect(showcaseRoles[1].runCount == 4 && showcaseRoles[1].tokens > 0)
        #expect(showcaseRoles.reduce(0) { $0 + $1.runCount } == showcase.runs.count)
        #expect(abs(showcaseRoles.reduce(0.0) { $0 + $1.tokenShare } - 1.0) < 0.0001)
        #expect(StatsAnalytics.outcomeBreakdown(from: showcase.runs) == StatsAnalytics.outcomeBreakdown(from: dispatched))
        let dispatchReport = StatsReportInfo(
            overall: showcase.overall, byModelFamily: showcase.byModelFamily, byModel: showcase.byModel,
            byEngine: showcase.byEngine, byProfile: showcase.byProfile, byWorkspace: showcase.byWorkspace,
            runs: dispatched, l3AttributedQuality: showcase.l3AttributedQuality
        )
        #expect(StatsAnalytics.qualitySummary(from: showcase) == StatsAnalytics.qualitySummary(from: dispatchReport))
        #expect(StatsAnalytics.efficiencyMatrix(from: showcase) == StatsAnalytics.efficiencyMatrix(from: dispatchReport))
        let interactive = StatsAnalytics.filteredRuns(from: showcase.runs, status: .interactive, searchText: "")
        #expect(interactive.count == 4)
        #expect(interactive.allSatisfy { $0.latestEvent == .interactiveTurn && $0.jobId == nil })
        #expect(StatsRunStatusFilter.allCases.filter {
            StatsAnalytics.matchesStatusFilter(.interactiveTurn, filter: $0)
        } == [.all, .interactive])
        #expect(showcase.byModel.first { $0.name == "alpha-mini" }?.isTrial == true)
        #expect(showcase.l3AttributedQuality.reduce(UInt64(0)) { $0 + $1.verifyPassed } == showcase.overall.verifyPassed)
        #expect(showcase.l3AttributedQuality.reduce(UInt64(0)) { $0 + $1.verifyRework } == showcase.overall.verifyRework)
        let showcaseQuality = StatsAnalytics.qualitySummary(from: showcase)
        #expect(showcaseQuality.techBugCount + showcaseQuality.specReworkCount == showcase.overall.verifyRework)
        #expect(showcaseQuality.techBugCount == showcase.l3AttributedQuality.reduce(UInt64(0)) { $0 + $1.techBug })
        let showcaseComposition = StatsAnalytics.tokenComposition(from: showcase.overall.tokens)
        #expect(showcaseComposition.map(\.kind) == [.input, .cache, .output, .reasoning])
        #expect(showcaseComposition.allSatisfy { $0.tokens > 0 })
        #expect(abs(showcaseComposition.reduce(0.0) { $0 + $1.tokens } - StatsFormatter.totalTokens(showcase.overall.tokens)) < 0.0001)
        #expect(showcaseComposition.reduce(0.0) { $0 + $1.tokens } == 2_733_641_000.0)
        #expect(showcaseRoles.reduce(0.0) { $0 + $1.tokens } == StatsFormatter.totalTokens(showcase.overall.tokens))
        let output = showcase.runs.reduce(UInt64(0)) { $0 + ($1.usage?.outputTokens ?? 0) }
        let reasoning = showcase.runs.reduce(UInt64(0)) { $0 + ($1.usage?.reasoningTokens ?? 0) }
        #expect(showcaseComposition.first { $0.kind == .output }?.tokens == Double(output - reasoning))
        #expect(showcaseComposition.first { $0.kind == .reasoning }?.tokens == Double(reasoning))
        #expect(StatsFormatter.formatPercent(showcaseComposition.first { $0.kind == .cache }?.share) == "91.4%")
        #expect(StatsAnalytics.efficiencyMatrix(from: showcase).plottedPoints.count == 5)
    }

    @Test("A4: Settings loads passive cached catalog with zero auto-probe, probes on demand safely, and feeds Routing quick pickers")
    func a4SettingsModelCatalogCacheOnDemandProbeAndRoutingQuickPicker() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let nowMs = Int64(Date().timeIntervalSince1970 * 1000)
        let engineThoughts = [
            ThoughtLevelOptionInfo(id: "low", name: "低", description: nil),
            ThoughtLevelOptionInfo(id: "medium", name: "中", description: nil),
            ThoughtLevelOptionInfo(id: "high", name: "高", description: nil),
        ]
        let proThoughts = engineThoughts + [
            ThoughtLevelOptionInfo(id: "xhigh", name: "极高", description: nil),
        ]
        let initialCodexEntry = EngineCatalogEntryInfo(
            engine: "codex",
            models: [
                ModelOptionInfo(
                    id: "gpt-5.4",
                    name: "GPT-5.4",
                    description: nil,
                    thoughtLevels: proThoughts,
                    defaultThoughtLevelId: "high"
                ),
                ModelOptionInfo(
                    id: "gpt-5.3-codex",
                    name: "GPT-5.3 Codex",
                    description: nil,
                    thoughtLevels: [],
                    defaultThoughtLevelId: nil
                ),
            ],
            thoughtLevels: engineThoughts,
            updatedAtMs: nowMs - 120_000
        )
        let refreshedCodexEntry = EngineCatalogEntryInfo(
            engine: "codex",
            models: initialCodexEntry.models + [
                ModelOptionInfo(
                    id: "gpt-5.4-mini",
                    name: "GPT-5.4 Mini",
                    description: nil,
                    thoughtLevels: Array(engineThoughts.prefix(2)),
                    defaultThoughtLevelId: "medium"
                ),
            ],
            thoughtLevels: engineThoughts,
            updatedAtMs: nowMs
        )

        final class CatalogStubHost: BaseStubHostHandle, @unchecked Sendable {
            let cachedCount = Mutex<Int>(0)
            let probedEngines = Mutex<[String]>([])
            let engines: [EngineConfigEntryInfo]
            let profiles: [ProfileConfigEntryInfo]

            init(engines: [EngineConfigEntryInfo], profiles: [ProfileConfigEntryInfo]) {
                self.engines = engines
                self.profiles = profiles
                super.init()
            }

            required init(unsafeFromHandle handle: UInt64) {
                fatalError("Use init(engines:profiles:)")
            }

            override func configuredEngines() throws -> [EngineConfigEntryInfo] { engines }
            override func configuredProfiles() throws -> [ProfileConfigEntryInfo] { profiles }
        }

        let codexConfig = EngineConfigEntryInfo(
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
            protocolEnv: [:],
            protocolEnvUnset: [],
            protocolPermissionMode: .interactive,
            codexSandbox: nil,
            codexApprovalPolicy: nil
        )
        let claudeConfig = EngineConfigEntryInfo(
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
            protocolReadOnlyArgs: [],
            protocolModelArg: nil,
            protocolEnv: [:],
            protocolEnvUnset: [],
            protocolPermissionMode: .interactive,
            codexSandbox: nil,
            codexApprovalPolicy: nil
        )
        let stubHost = CatalogStubHost(
            engines: [codexConfig, claudeConfig],
            profiles: [
                ProfileConfigEntryInfo(
                    id: "code",
                    candidates: [
                        ProfileCandidateConfigInfo(engine: "codex", model: "gpt-5.4", modelFamily: "gpt", thoughtLevel: "high"),
                        ProfileCandidateConfigInfo(engine: "claude", model: nil, modelFamily: nil, thoughtLevel: nil),
                    ],
                    description: nil
                ),
            ]
        )
        stubHost.setCachedEngineCatalogHandler {
            stubHost.cachedCount.withLock { $0 += 1 }
            return [initialCodexEntry]
        }
        let probeGate = BackgroundCallGate()
        defer { probeGate.release() }
        let probeMode = Mutex<Int>(0) // 0 = blocked success, 1 = secret-bearing failure
        stubHost.setProbeEngineCatalogHandler { engine in
            stubHost.probedEngines.withLock { $0.append(engine) }
            if probeMode.withLock({ $0 }) == 0 {
                probeGate.waitForRelease()
                return refreshedCodexEntry
            }
            throw AnulusFfiError.Operation(message: "probe crashed Bearer super-secret-probe-999")
        }

        let store = SettingsStore(
            host: stubHost,
            discoverProvider: { _ in [] },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/codex") }
        )
        defer { store.teardown() }

        // 1. Opening Settings loads cached catalog passively and NEVER auto-probes.
        await store.load()
        #expect(stubHost.cachedCount.withLock { $0 } == 1)
        #expect(stubHost.probedEngines.withLock { $0 }.isEmpty)
        #expect(store.catalogEntry(forEngineId: "codex")?.models.count == 2)
        #expect(store.catalogEntry(forEngineId: "claude") == nil)
        #expect(!store.isCatalogExpanded(forEngineId: "codex"))
        #expect(store.persistedEngineIds == Set(["codex", "claude"]))

        // 2. Unsaved new draft and unsaved renamed draft block probe locally with inline hint & zero RPC.
        let newToolId = store.addCustomTool()
        let newDraft = try #require(store.drafts.first { $0.id == newToolId })
        #expect(store.probeCatalog(forEngineId: newDraft.engineId) == nil)
        #expect(store.catalogError(forEngineId: newDraft.engineId) == L10n.string("settings.tool.catalog.save_first"))
        #expect(stubHost.probedEngines.withLock { $0 }.isEmpty)
        store.deleteSelectedTool()

        let codexDraftId = try #require(store.drafts.first { $0.engineId == "codex" }?.id)
        store.selectDraft(codexDraftId)
        store.updateSelectedDraft { $0.engineId = "codex-renamed" }
        #expect(store.probeCatalog(forEngineId: "codex-renamed") == nil)
        #expect(store.catalogError(forEngineId: "codex-renamed") == L10n.string("settings.tool.catalog.save_first"))
        #expect(stubHost.probedEngines.withLock { $0 }.isEmpty)
        store.updateSelectedDraft { $0.engineId = "codex" }

        // 3. Explicit probe shows loading state, deduplicates concurrent calls, refreshes cache & auto-expands on success.
        let probeTask = try #require(store.probeCatalog(forEngineId: "codex"))
        #expect(store.isProbingCatalog(forEngineId: "codex"))
        try await waitUntilAsync(timeout: .seconds(5)) { probeGate.hasStarted }
        _ = store.probeCatalog(forEngineId: "codex") // ignored while in flight
        #expect(stubHost.probedEngines.withLock { $0 } == ["codex"])
        probeGate.release()
        await probeTask.value
        #expect(!store.isProbingCatalog(forEngineId: "codex"))
        #expect(store.catalogEntry(forEngineId: "codex")?.models.count == 3)
        #expect(store.catalogError(forEngineId: "codex") == nil)
        #expect(store.isCatalogExpanded(forEngineId: "codex"))

        // 4. Probe failure preserves existing cached catalog, redacts secrets, and can be dismissed.
        probeMode.withLock { $0 = 1 }
        let failTask = try #require(store.probeCatalog(forEngineId: "codex"))
        await failTask.value
        #expect(store.catalogEntry(forEngineId: "codex")?.models.count == 3)
        let probeErr = try #require(store.catalogError(forEngineId: "codex"))
        #expect(!probeErr.isEmpty)
        #expect(!probeErr.contains("super-secret-probe-999"))
        store.dismissCatalogError(forEngineId: "codex")
        #expect(store.catalogError(forEngineId: "codex") == nil)

        // 5. Routing tab quick-picker queries resolve per-tool models and per-model vs engine-fallback thought levels.
        let claudeDraftId = try #require(store.drafts.first { $0.engineId == "claude" }?.id)
        #expect(store.cachedModels(forToolId: codexDraftId).map(\.id) == ["gpt-5.4", "gpt-5.3-codex", "gpt-5.4-mini"])
        #expect(store.cachedModels(forToolId: claudeDraftId).isEmpty)
        #expect(store.cachedThoughtLevels(forToolId: codexDraftId, modelId: "gpt-5.4").map(\.id) == ["low", "medium", "high", "xhigh"])
        #expect(store.cachedThoughtLevels(forToolId: codexDraftId, modelId: "gpt-5.4-mini").map(\.id) == ["low", "medium"])
        #expect(store.cachedThoughtLevels(forToolId: codexDraftId, modelId: "gpt-5.3-codex").map(\.id) == ["low", "medium", "high"])
        #expect(store.cachedThoughtLevels(forToolId: codexDraftId, modelId: "").map(\.id) == ["low", "medium", "high"])
        #expect(store.cachedThoughtLevels(forToolId: claudeDraftId, modelId: nil).isEmpty)

        // 6. Verify SettingsView mounts Tools catalog card & Routing free-text + quick-picker UI cleanly in SettingsWindowController.
        let settingsController = SettingsWindowController()
        defer { settingsController.teardown() }
        store.activeTab = .tools
        settingsController.present(
            store: store,
            autoLoad: false,
            colorScheme: .light,
            onReloadConfig: {},
            onSaved: { _, _, _ in }
        )
        let settingsWin = try #require(settingsController.window)
        await pumpTestWindow(settingsWin)
        await pumpTestWindow(settingsWin)
        #expect(settingsWin.contentView?.bounds.width == 860)
        #expect(!(settingsWin.firstResponder is NSButton))

        store.activeTab = .routing
        store.selectedProfileId = store.profiles.first { $0.name == "code" }?.id
        await pumpTestWindow(settingsWin)
        await pumpTestWindow(settingsWin)
        // "code" has 2 candidates, preserving all 4 free-text Model & Thought Level inputs alongside quick-picker menus.
        let routingFields = collectAppKitViews(NSTextField.self, in: settingsWin.contentView).filter(\.isEditable)
        #expect(routingFields.count >= 4)

        // 7. Save refreshes persistedEngineIds so newly added tools become probeable, and teardown cancels in-flight probes.
        let addedId = store.addCustomTool()
        store.updateSelectedDraft { draft in
            draft.engineId = "fresh-tool"
            draft.program = "fresh-cli"
        }
        #expect(!store.persistedEngineIds.contains("fresh-tool"))
        #expect(store.probeCatalog(forEngineId: "fresh-tool") == nil)
        let savedResult = await store.save()
        #expect(savedResult != nil)
        #expect(store.persistedEngineIds.contains("fresh-tool"))
        #expect(store.catalogError(forEngineId: "fresh-tool") == nil)
        _ = addedId

        let cancelGate = BackgroundCallGate()
        defer { cancelGate.release() }
        stubHost.setProbeEngineCatalogHandler { _ in
            cancelGate.waitForRelease()
            return refreshedCodexEntry
        }
        let inFlight = try #require(store.probeCatalog(forEngineId: "fresh-tool"))
        try await waitUntilAsync(timeout: .seconds(5)) { cancelGate.hasStarted }
        #expect(store.isProbingCatalog(forEngineId: "fresh-tool"))
        store.teardown()
        #expect(inFlight.isCancelled)
        #expect(!store.isProbingCatalog(forEngineId: "fresh-tool"))
        cancelGate.release()
        await inFlight.value

        let settingsViewSource = try String(
            contentsOf: URL(fileURLWithPath: #filePath)
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .appending(path: "Sources/AnulusUI/SettingsView.swift"),
            encoding: .utf8
        )
        #expect(settingsViewSource.contains("settings-tool-catalog-toggle"))
        #expect(settingsViewSource.contains("settings-tool-catalog-probe"))
        #expect(settingsViewSource.contains("route-model-picker-"))
        #expect(settingsViewSource.contains("route-thought-picker-"))
    }

    @Test("Routing tab supports optional route descriptions, validation, built-in fallback, and distinct execution vs verification hints")
    func routingDescriptionsRoundTripValidationAndSectionHints() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        #expect(
            LaunchOptions.parse(
                arguments: ["Anulus", "--inspect-scene=settings-routing-verify"],
                environment: [:],
                homeDir: "/tmp"
            ).inspectScene == .settingsRoutingVerify
        )

        let fixture = try SettingsAndStatsHostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }

        let store = SettingsStore(
            host: host,
            pathEnv: fixture.pathEnv,
            discoverProvider: { _ in [] },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/example-agent") }
        )
        defer { store.teardown() }

        await store.load()
        let generalIndex = try #require(store.profiles.firstIndex { $0.name == "general" })
        #expect(store.profiles[generalIndex].customDescription.isEmpty)
        #expect(store.profiles[generalIndex].defaultDescription == L10n.string("settings.route.desc.general"))
        #expect(store.profiles[generalIndex].displayDescription == L10n.string("settings.route.desc.general"))

        // Add custom verification route `verify_light` and verify displayDescription behavior.
        store.addProfile(in: .verification)
        let customIndex = try #require(store.selectedProfileIndex)
        store.profiles[customIndex].name = "verify_light"
        #expect(store.profiles[customIndex].section == .verification)
        #expect(store.profiles[customIndex].defaultDescription == nil)
        #expect(store.profiles[customIndex].displayDescription == nil)

        // Validation: reject newlines and >280 Unicode scalar descriptions without touching disk.
        let beforeInvalid = try Data(contentsOf: fixture.config)
        store.profiles[customIndex].customDescription = "第一行\n第二行"
        #expect(store.profiles[customIndex].descriptionValidationError == L10n.string("settings.error.route_description"))
        #expect(await store.save() == nil)
        #expect(store.errorMessage == L10n.string("settings.error.route_description"))
        #expect(try Data(contentsOf: fixture.config) == beforeInvalid)

        store.profiles[customIndex].customDescription = String(repeating: "测", count: 281)
        #expect(await store.save() == nil)
        #expect(store.errorMessage == L10n.string("settings.error.route_description"))
        #expect(try Data(contentsOf: fixture.config) == beforeInvalid)

        // Exact 280 chars & trimmed single-line custom descriptions save cleanly and round-trip.
        store.profiles[generalIndex].customDescription = "  日常开发与联调  "
        store.profiles[customIndex].customDescription = "  小范围改动的轻量快速异构验收  "
        #expect(store.profiles[generalIndex].displayDescription == "日常开发与联调")
        #expect(store.profiles[customIndex].displayDescription == "小范围改动的轻量快速异构验收")
        let saved = try #require(await store.save())
        #expect(saved.choices.profiles.contains("verify_light"))

        let persistedProfiles = try host.configuredProfiles()
        #expect(persistedProfiles.first { $0.id == "general" }?.description == "日常开发与联调")
        #expect(persistedProfiles.first { $0.id == "verify_light" }?.description == "小范围改动的轻量快速异构验收")
        #expect(try String(contentsOf: fixture.config, encoding: .utf8).contains("[profile_descriptions]"))

        // Reload in a fresh SettingsStore and verify loaded descriptions & distinct execution/verification UI hints.
        let reloaded = SettingsStore(
            host: host,
            pathEnv: fixture.pathEnv,
            discoverProvider: { _ in [] },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/example-agent") }
        )
        defer { reloaded.teardown() }
        await reloaded.load()
        let reloadedGeneral = try #require(reloaded.profiles.first { $0.name == "general" })
        let reloadedVerify = try #require(reloaded.profiles.first { $0.name == "verify_light" })
        #expect(reloadedGeneral.customDescription == "日常开发与联调")
        #expect(reloadedGeneral.displayDescription == "日常开发与联调")
        #expect(reloadedVerify.customDescription == "小范围改动的轻量快速异构验收")
        #expect(reloadedVerify.displayDescription == "小范围改动的轻量快速异构验收")

        // Verify distinct execution vs verification selection hints in both zh-Hans and en.
        #expect(reloadedGeneral.section == .execution)
        #expect(reloadedVerify.section == .verification)
        #expect(reloadedGeneral.section.selectionHint == "默认选用首位有效候选；留空时使用工具默认值。")
        #expect(reloadedVerify.section.selectionHint == "按顺序选择首个与执行模型不同家族的候选；留空时使用工具默认值。")
        L10n.configure(language: "en")
        #expect(reloadedGeneral.section.selectionHint != reloadedVerify.section.selectionHint)
        L10n.configure(language: "zh-Hans")

        // Mount SettingsView on Routing tab and verify description fields, placeholders, and zero button focus ring.
        let controller = SettingsWindowController()
        defer { controller.teardown() }
        reloaded.activeTab = .routing
        reloaded.selectedProfileId = reloadedGeneral.id
        controller.present(
            store: reloaded,
            autoLoad: false,
            colorScheme: .light,
            onReloadConfig: {},
            onSaved: { _, _, _ in }
        )
        let win = try #require(controller.window)
        await pumpTestWindow(win)
        await pumpTestWindow(win)
        #expect(!(win.firstResponder is NSButton))
        let execFields = collectAppKitViews(NSTextField.self, in: win.contentView).filter(\.isEditable)
        #expect(execFields.contains {
            $0.stringValue == "日常开发与联调"
                && $0.placeholderString == L10n.string("settings.route.desc.general")
        })

        reloaded.selectedProfileId = reloadedVerify.id
        await pumpTestWindow(win)
        await pumpTestWindow(win)
        let verifyFields = collectAppKitViews(NSTextField.self, in: win.contentView).filter(\.isEditable)
        #expect(verifyFields.contains {
            $0.stringValue == "小范围改动的轻量快速异构验收"
                && $0.placeholderString == L10n.string("settings.route.description_placeholder")
        })

        let settingsViewSource = try String(
            contentsOf: URL(fileURLWithPath: #filePath)
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .appending(path: "Sources/AnulusUI/SettingsView.swift"),
            encoding: .utf8
        )
        #expect(settingsViewSource.contains("profile.displayDescription"))
        #expect(settingsViewSource.contains("current.section.selectionHint"))
        #expect(settingsViewSource.contains("settings-route-description"))
        #expect(settingsViewSource.contains("settings-route-execution-hint"))
        #expect(settingsViewSource.contains("settings-route-verification-hint"))

        // Clearing custom descriptions falls back to built-in default and removes [profile_descriptions] on save.
        let gIdx = try #require(reloaded.profiles.firstIndex { $0.name == "general" })
        let vIdx = try #require(reloaded.profiles.firstIndex { $0.name == "verify_light" })
        reloaded.profiles[gIdx].customDescription = "   "
        reloaded.profiles[vIdx].customDescription = ""
        #expect(reloaded.profiles[gIdx].displayDescription == L10n.string("settings.route.desc.general"))
        #expect(reloaded.profiles[vIdx].displayDescription == nil)
        #expect(await reloaded.save() != nil)
        #expect(try host.configuredProfiles().allSatisfy { $0.description == nil })
        #expect(!(try String(contentsOf: fixture.config, encoding: .utf8)).contains("[profile_descriptions]"))
    }

    @Test("Routing tab enforces required-only lock, Linux-aligned sorting, deletion cleanup, analysis/deep alias, and exact bilingual default descriptions")
    func routingRequiredLockSortingDeletionAndBilingualDefaults() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let expectedZh: [String: String] = [
            "fast": "边界清晰的局部小改（1–4 文件）、文案配置调整与定向小返工",
            "general": "日常默认主力：常规开发、UI/多模态任务、跨领域事务与兜底",
            "code": "高难度代码实现：复杂跨模块开发、重度重构、疑难调试与完整回归",
            "writing": "长文起草、方案文档、编辑与文风润色",
            "analysis": "高难度只读分析与审计：复杂架构设计与疑难根因定位（不用于写代码）",
            "verify": "独立异构只读验收",
        ]
        let expectedEn: [String: String] = [
            "fast": "Small scoped changes: localized edits (1-4 files), copy/config tweaks, and targeted reworks",
            "general": "Default everyday route: routine development, UI/multimodal tasks, cross-domain work, and fallback",
            "code": "Complex code implementation: multi-module features, heavy refactoring, hard debugging, and full regressions",
            "writing": "Long-form drafting, documentation, editing, and prose polish",
            "analysis": "Deep read-only analysis and auditing: complex architecture and hard root-cause diagnosis (not for coding)",
            "verify": "Independent heterogeneous read-only verification",
        ]
        for (id, text) in expectedZh {
            #expect(L10n.string("settings.route.desc.\(id)") == text)
        }
        L10n.configure(language: "en")
        for (id, text) in expectedEn {
            #expect(L10n.string("settings.route.desc.\(id)") == text)
        }
        L10n.configure(language: "zh-Hans")

        let fixture = try SettingsAndStatsHostFixture()
        let engineId: String
        do {
            let initialHost = try fixture.open()
            defer { initialHost.closeHost() }

            // First verify unconfigured recommended profiles are not fabricated on load.
            let initialStore = SettingsStore(
                host: initialHost,
                pathEnv: fixture.pathEnv,
                discoverProvider: { _ in [] },
                probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/example-agent") }
            )
            defer { initialStore.teardown() }
            await initialStore.load()
            for absent in ["fast", "code", "writing", "analysis", "deep"] {
                #expect(!initialStore.profiles.contains { $0.name == absent })
            }
            engineId = try #require(initialStore.drafts.first?.engineId)
        }

        // Seed all recommended profiles, legacy deep, and custom execution/verification routes.
        let baseConfig = try String(contentsOf: fixture.config, encoding: .utf8)
        let proxySplit = baseConfig.components(separatedBy: "\n[proxy]\n")
        let beforeProfiles = (proxySplit.first ?? baseConfig).components(separatedBy: "[profiles]").first ?? baseConfig
        let proxySection = proxySplit.count > 1 ? "\n\n[proxy]\n" + proxySplit[1] : ""
        let updatedConfig = beforeProfiles + """
        [profiles]
        general = [{engine = "\(engineId)"}]
        fast = [{engine = "\(engineId)"}]
        code = [{engine = "\(engineId)"}]
        writing = [{engine = "\(engineId)"}]
        analysis = [{engine = "\(engineId)"}]
        deep = [{engine = "\(engineId)"}]
        cheap = [{engine = "\(engineId)"}]
        custom_a = [{engine = "\(engineId)"}]
        verify = [{engine = "\(engineId)"}]
        verify_zeta = [{engine = "\(engineId)"}]
        verify_alpha = [{engine = "\(engineId)"}]

        [profile_descriptions]
        fast = "custom fast"
        analysis = "custom analysis"
        deep = "custom legacy deep"
        """ + proxySection
        try Data(updatedConfig.utf8).write(to: fixture.config)

        let host = try fixture.open()
        defer { host.closeHost() }

        let store = SettingsStore(
            host: host,
            pathEnv: fixture.pathEnv,
            discoverProvider: { _ in [] },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/example-agent") }
        )
        defer { store.teardown() }
        await store.load()

        // Sort order matches Linux RouteProfileDraft::from_profiles exactly.
        #expect(store.profiles.map(\.name) == [
            "general",
            "fast",
            "code",
            "writing",
            "analysis",
            "cheap",
            "custom_a",
            "deep",
            "verify",
            "verify_alpha",
            "verify_zeta",
        ])

        // Only general and verify are required and protected from deletion.
        #expect(store.profiles.filter(\.isRequired).map(\.name) == ["general", "verify"])
        for requiredName in ["general", "verify"] {
            let requiredId = try #require(store.profiles.first { $0.name == requiredName }?.id)
            store.deleteProfile(requiredId)
        }
        #expect(store.profiles.filter(\.isRequired).map(\.name) == ["general", "verify"])

        // Both analysis and legacy deep resolve to settings.route.desc.analysis.
        let analysisIdx = try #require(store.profiles.firstIndex { $0.name == "analysis" })
        let deepIdx = try #require(store.profiles.firstIndex { $0.name == "deep" })
        #expect(store.profiles[analysisIdx].defaultDescription == expectedZh["analysis"])
        #expect(store.profiles[deepIdx].defaultDescription == expectedZh["analysis"])

        // Mount SettingsView and confirm renaming a custom route to "analysis"/"deep" updates placeholder live.
        let controller = SettingsWindowController()
        defer { controller.teardown() }
        let customIdx = try #require(store.profiles.firstIndex { $0.name == "custom_a" })
        store.activeTab = .routing
        store.selectedProfileId = store.profiles[customIdx].id
        controller.present(
            store: store,
            autoLoad: false,
            colorScheme: .light,
            onReloadConfig: {},
            onSaved: { _, _, _ in }
        )
        let win = try #require(controller.window)
        await pumpTestWindow(win)
        await pumpTestWindow(win)

        store.profiles[customIdx].name = "analysis_tmp"
        await pumpTestWindow(win)
        #expect(store.profiles[customIdx].defaultDescription == nil)
        #expect(collectAppKitViews(NSTextField.self, in: win.contentView).contains {
            $0.isEditable && $0.placeholderString == L10n.string("settings.route.description_placeholder")
        })

        store.profiles[customIdx].name = "analysis"
        await pumpTestWindow(win)
        await pumpTestWindow(win)
        #expect(store.profiles[customIdx].defaultDescription == expectedZh["analysis"])
        #expect(store.profiles[customIdx].displayDescription == expectedZh["analysis"])
        #expect(collectAppKitViews(NSTextField.self, in: win.contentView).contains {
            $0.isEditable && $0.placeholderString == expectedZh["analysis"]
        })

        store.profiles[customIdx].name = "deep"
        await pumpTestWindow(win)
        #expect(store.profiles[customIdx].defaultDescription == expectedZh["analysis"])
        store.profiles[customIdx].name = "custom_a"
        await pumpTestWindow(win)
        #expect(store.profiles[customIdx].defaultDescription == nil)

        // Delete all non-required recommended + legacy deep routes, save, reload, and verify complete removal.
        for removable in ["fast", "code", "writing", "analysis", "deep"] {
            let id = try #require(store.profiles.first { $0.name == removable }?.id)
            store.deleteProfile(id)
        }
        #expect(await store.save() != nil)

        let rawAfterSave = try String(contentsOf: fixture.config, encoding: .utf8)
        for removable in ["fast", "code", "writing", "analysis", "deep"] {
            #expect(!rawAfterSave.contains("\n\(removable) ="))
        }
        #expect(!rawAfterSave.contains("[profile_descriptions]"))

        let reloaded = SettingsStore(
            host: host,
            pathEnv: fixture.pathEnv,
            discoverProvider: { _ in [] },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/bin/example-agent") }
        )
        defer { reloaded.teardown() }
        await reloaded.load()
        #expect(reloaded.profiles.map(\.name) == [
            "general",
            "cheap",
            "custom_a",
            "verify",
            "verify_alpha",
            "verify_zeta",
        ])
    }

    @Test("A4: Independent non-modal Settings window, zero focus ring, and external config.toml detection")
    func a4IndependentSettingsWindowAndExternalConfigDetection() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let fixture = try SettingsAndStatsHostFixture()
        let mockScript = fixture.root.appending(path: "mock_acp.py")
        let mockPython = """
        import json, sys
        for raw in sys.stdin:
            frame = json.loads(raw)
            method = frame.get("method")
            if method == "initialize":
                print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}},
                }}), flush=True)
            elif method == "session/new":
                print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": {
                    "sessionId": "live-acp-1",
                }}), flush=True)
            elif method == "session/close":
                print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": {}}), flush=True)
                break
        """
        try Data(mockPython.utf8).write(to: mockScript)
        let configWithLiveEngine = try String(contentsOf: fixture.config, encoding: .utf8) + """

        [engines.live-acp]
        program = "python3"
        protocol = "acp"
        protocol_args = ["-u", "\(mockScript.path)"]
        enforce_landlock = false
        """
        try Data(configWithLiveEngine.utf8).write(to: fixture.config, options: .atomic)

        let options = LaunchOptions(
            configPath: fixture.config.path,
            dataDir: fixture.dataDir.path,
            homeDir: fixture.root.path
        )
        let app = AppStore(launchOptions: options)
        let openCount = Mutex<Int>(0)
        let openedHandle = Mutex<AnulusHostHandle?>(nil)
        app.hostOpener = { _, _ in
            openCount.withLock { $0 += 1 }
            let handle = try fixture.open()
            openedHandle.withLock { $0 = handle }
            let choices = try handle.choices()
            let overview = try handle.overview()
            let editor = (try? handle.runtimeSettings())?.externalEditor
            return (handle, choices, overview, editor)
        }
        await app.start()
        defer { app.shutdown() }
        #expect(openCount.withLock { $0 } == 1)

        let mainController = mountMainWindowController(store: app)
        let mainWindow = try #require(mainController.window)
        defer { mainController.teardown() }
        await pumpTestWindow(mainWindow)

        // Open independent Settings window (not a sheet attached to mainWindow).
        await app.openSettingsWindowAndPrepare()
        let settingsWindow = try #require(app.settingsWindow)
        #expect(settingsWindow !== mainWindow)
        #expect(mainWindow.attachedSheet == nil)
        #expect(settingsWindow.level == InspectionWindowPolicy.backgroundWindowLevel)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
        await pumpTestWindow(settingsWindow)
        // ChromeFocusGuard ensures General tab has zero focus ring on open.
        #expect(!(settingsWindow.firstResponder is NSButton))
        let initialStore = try #require(app.activeSettingsStore)
        #expect(initialStore.confirmBeforeDispatch == false)
        #expect(initialStore.skipAutoVerify == false)
        #expect(initialStore.externalEditorText == "zed --wait")
        #expect(!initialStore.externalConfigChanged)

        // Re-opening Settings focuses and reuses the same NSWindow.
        await app.openSettingsWindowAndPrepare()
        #expect(app.settingsWindow === settingsWindow)

        // Case 1: External edit to config.toml with 0 active sessions hot-reloads in place (no host restart).
        app.closeSettingsWindow()
        let updatedToml1 = try String(contentsOf: fixture.config, encoding: .utf8)
            .replacingOccurrences(of: "confirm_before_dispatch = false", with: "confirm_before_dispatch = true\nskip_auto_verify = true")
            .replacingOccurrences(of: #"external_editor = ["zed", "--wait"]"#, with: #"external_editor = ["code", "--wait"]"#)
        try Data(updatedToml1.utf8).write(to: fixture.config, options: .atomic)

        await app.openSettingsWindowAndPrepare()
        #expect(openCount.withLock { $0 } == 1)
        let reloadedStore = try #require(app.activeSettingsStore)
        #expect(reloadedStore.confirmBeforeDispatch == true)
        #expect(reloadedStore.skipAutoVerify == true)
        #expect(reloadedStore.externalEditorText == "code --wait")
        #expect(!reloadedStore.externalConfigChanged)

        // Open a real live session in ws-alpha.
        let handle = try #require(openedHandle.withLock { $0 })
        let liveSessionId = try handle.openSession(request: SessionRequestInput(
            role: .l2Interactive,
            workspace: SettingsAndStatsHostFixture.workspaceAlpha,
            profile: "general",
            stackOverride: [StackCandidateInput(engine: "live-acp", model: nil, modelFamily: nil)],
            modelOverride: nil,
            proxyOverride: .forceDisable,
            label: "live-reload-check",
            permissionMode: nil
        ))
        let deadline = ContinuousClock.now + .seconds(8)
        while ContinuousClock.now < deadline {
            if (try? handle.sessionProtocol(sessionId: liveSessionId))?.state == .ready {
                break
            }
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect((try handle.sessionProtocol(sessionId: liveSessionId))?.state == .ready)
        await app.refreshOverview()
        #expect(await app.hasActiveSessionsForConfigReload())

        // Case 2: External non-workspace edit while a session is active hot-reloads automatically without restart.
        app.closeSettingsWindow()
        let updatedToml2 = updatedToml1
            .replacingOccurrences(of: #"external_editor = ["code", "--wait"]"#, with: #"external_editor = ["hx"]"#)
        try Data(updatedToml2.utf8).write(to: fixture.config, options: .atomic)

        await app.openSettingsWindowAndPrepare()
        #expect(openCount.withLock { $0 } == 1)
        #expect(app.overview.sessions.contains { $0.sessionId == liveSessionId })
        #expect((try handle.sessionProtocol(sessionId: liveSessionId))?.state == .ready)
        #expect(app.globalErrorBanner == nil)
        let hotReloadedStore = try #require(app.activeSettingsStore)
        #expect(!hotReloadedStore.externalConfigChanged)
        #expect(hotReloadedStore.externalEditorText == "hx")

        // Case 3: External edit modifying an active workspace fails hot-reload, keeps session & old config, and shows banner.
        app.closeSettingsWindow()
        let movedActiveToml = updatedToml2.replacingOccurrences(
            of: "id = \"\(SettingsAndStatsHostFixture.workspaceAlpha)\"\npath = \"\(SettingsAndStatsHostFixture.workspaceAlpha)\"",
            with: "id = \"\(SettingsAndStatsHostFixture.workspaceAlpha)\"\npath = \"moved-alpha\""
        )
        try Data(movedActiveToml.utf8).write(to: fixture.config, options: .atomic)

        await app.openSettingsWindowAndPrepare()
        #expect(openCount.withLock { $0 } == 1)
        #expect(app.overview.sessions.contains { $0.sessionId == liveSessionId })
        #expect((try handle.sessionProtocol(sessionId: liveSessionId))?.state == .ready)
        let warnedStore = try #require(app.activeSettingsStore)
        #expect(warnedStore.externalConfigChanged == true)
        #expect(warnedStore.externalEditorText == "hx")
        #expect(app.globalErrorBanner?.message == L10n.string("error.reload_active_workspace"))

        // Case 4: Manual reload with invalid TOML keeps session alive and old config intact.
        try Data("confirm_before_dispatch = [broken".utf8).write(to: fixture.config, options: .atomic)
        await app.reloadConfiguration()
        #expect(openCount.withLock { $0 } == 1)
        #expect((try handle.sessionProtocol(sessionId: liveSessionId))?.state == .ready)
        #expect(app.globalErrorBanner != nil)
        #expect((try handle.runtimeSettings()).externalEditor == ["hx"])
    }

    private func makeSampleSession(
        id: String,
        role: RoleInfo,
        workspace: String,
        parentId: String? = nil,
        batchId: String? = nil,
        taskId: String? = nil,
        state: SessionStateInfo = .ready,
        exit: SessionExitInfo? = nil
    ) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: id,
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
            waitingReply: false,
            protocol: ProtocolSessionOverviewInfo(
                protocol: .acp,
                state: state,
                pendingApprovals: state == .awaitingApproval ? [1] : [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: role == .verify ? .readOnly : .write,
                permissionLocked: false,
                canSwitchPermissionLive: role != .verify,
                controls: SessionControlsInfo(
                    models: [],
                    thoughtLevels: [],
                    currentModelId: nil,
                    currentThoughtLevelId: nil,
                    modelConfigId: nil,
                    thoughtLevelConfigId: nil
                ),
                activeTurn: state == .running ? 1 : nil,
                capabilities: nil,
                engineSessionId: nil,
                exit: exit
            )
        )
    }
    @Test("13 single-source presets, passive zero-probe isolation, connection test lifecycle, anti-staleness, and auth_required localization")
    func settingsPresetsAndConnectionTestLifecycle() async throws {
        TestWindowSupport.ensureBackgroundHost()
        defer { L10n.resetConfigurationForTesting() }

        final class ProbeStubHost: BaseStubHostHandle, @unchecked Sendable {
            let probeCalls = Mutex<[(engine: EngineConfigEntryInfo, proxyToml: String?, strictDirect: Bool?, hasCancel: Bool)]>([])
            var handler: (@Sendable (EngineConfigEntryInfo, String?, Bool?, ProtocolProbeCancellation?) throws -> ProtocolProbeInfo)?

            override init() {
                super.init()
                setProbeProtocolEngineHandler { [weak self] engine, proxyToml, strictDirect, _, cancellation in
                    guard let self else { throw AnulusFfiError.Closed }
                    self.probeCalls.withLock {
                        $0.append((engine, proxyToml, strictDirect, cancellation != nil))
                    }
                    guard let handler = self.handler else {
                        throw AnulusFfiError.Operation(message: "unconfigured")
                    }
                    return try handler(engine, proxyToml, strictDirect, cancellation)
                }
            }

            required init(unsafeFromHandle handle: UInt64) {
                fatalError("Use init()")
            }
        }

        let stubHost = ProbeStubHost()
        let store = SettingsStore(
            host: stubHost,
            discoverProvider: { _ in
                [
                    DiscoveredAgentInfo(
                        id: "kiro",
                        displayName: "Kiro CLI",
                        command: "kiro-cli",
                        resolvedPath: "/usr/local/bin/kiro-cli",
                        protocol: .acp,
                        adapter: .configured,
                        defaultArgs: ["acp"]
                    ),
                ]
            },
            probeProvider: { _, _ in CommandProbeInfo(executable: true, resolvedPath: "/usr/local/bin/sample") }
        )
        defer { store.teardown() }

        // 1. Single-source 13 presets from Rust, zero hardcoding, zero auto-probe on passive actions.
        #expect(store.protocolPresets.count == 13)
        let codexPreset = try #require(store.protocolPresets.first { $0.id == "codex" })
        #expect(codexPreset.protocol == .codex)
        #expect(codexPreset.defaultArgs == ["app-server", "--stdio"])
        let claudePreset = try #require(store.protocolPresets.first { $0.id == "claude-code" })
        #expect(claudePreset.command == "claude-agent-acp")
        let kiroPreset = try #require(store.protocolPresets.first { $0.id == "kiro" })
        #expect(kiroPreset.command == "kiro-cli")

        await store.load()
        let firstCodexId = store.addPresetTool(codexPreset)
        let secondCodexId = store.addPresetTool(codexPreset)
        #expect(firstCodexId != secondCodexId)
        let firstDraft = try #require(store.drafts.first { $0.id == firstCodexId })
        let secondDraft = try #require(store.drafts.first { $0.id == secondCodexId })
        #expect(firstDraft.engineId == "codex")
        #expect(secondDraft.engineId == "codex-2")
        #expect(firstDraft.program == "codex")
        #expect(firstDraft.protocolKind == .codex)
        #expect(firstDraft.base.adapter == .codex)
        #expect(firstDraft.argsText == "app-server --stdio")

        _ = store.addCustomTool()
        store.selectDraft(firstCodexId)
        store.updateSelectedDraft { $0.argsText = "app-server --stdio" }
        _ = store.addDiscoveredAgent(
            DiscoveredAgentInfo(
                id: "kiro",
                displayName: "Kiro CLI",
                command: "kiro-cli",
                resolvedPath: "/usr/local/bin/kiro-cli",
                protocol: .acp,
                adapter: .configured,
                defaultArgs: ["acp"]
            )
        )
        store.rescanDiscoveredAgents()
        #expect(stubHost.probeCalls.withLock { $0 }.isEmpty)

        // 2. Local validation blocks illegal drafts without launching any process.
        store.selectDraft(firstCodexId)
        store.updateSelectedDraft { $0.program = "   " }
        #expect(store.testToolConnection(for: firstCodexId) == nil)
        if case let .failed(message) = store.connectionProbeState(for: firstCodexId) {
            #expect(!message.isEmpty)
        } else {
            Issue.record("Expected failed state for empty command")
        }
        store.updateSelectedDraft { $0.program = "codex"; $0.engineId = "bad id" }
        #expect(store.testToolConnection(for: firstCodexId) == nil)
        store.updateSelectedDraft { $0.engineId = "codex"; $0.argsText = "\"unterminated" }
        #expect(store.testToolConnection(for: firstCodexId) == nil)
        store.updateSelectedDraft { $0.argsText = "app-server --stdio"; $0.envEntries = [EnvEntryDraft(key: "ANULUS_BAD", value: "1")] }
        #expect(store.testToolConnection(for: firstCodexId) == nil)
        #expect(stubHost.probeCalls.withLock { $0 }.isEmpty)

        // 3. Valid unsaved draft passes proxyToml & strictDirect snapshots and shows server info + capabilities.
        store.updateSelectedDraft { $0.envEntries = [] }
        store.proxyToml = "[profiles.test.env]\nhttp_proxy = \"http://127.0.0.1:7890\""
        store.strictDirect = true
        let sampleInfo = ProtocolProbeInfo(
            protocol: .codex,
            serverName: "codex-app-server",
            serverVersion: "0.25.0",
            serverTitle: "Codex",
            capabilities: CapabilitiesInfo(
                loadSession: true,
                resumeSession: false,
                closeSession: false,
                mcpStdio: true,
                mcpHttp: false,
                mcpSse: false,
                interactiveApproval: false,
                readOnly: true
            ),
            authMethods: []
        )
        stubHost.handler = { _, _, _, _ in sampleInfo }
        let okTask = try #require(store.testToolConnection(for: firstCodexId))
        await okTask.value
        #expect(store.connectionProbeState(for: firstCodexId) == .succeeded(sampleInfo))
        let lastCall = try #require(stubHost.probeCalls.withLock { $0.last })
        #expect(lastCall.engine.id == "codex")
        #expect(lastCall.proxyToml == store.proxyToml)
        #expect(lastCall.strictDirect == true)
        #expect(lastCall.hasCancel)

        // 4. Editing connection fields or proxy immediately invalidates stale result.
        store.updateSelectedDraft { $0.argsText = "app-server" }
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)
        await store.testToolConnection(for: firstCodexId)?.value
        #expect(store.connectionProbeState(for: firstCodexId) == .succeeded(sampleInfo))
        store.proxyToml = ""
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)
        await store.testToolConnection(for: firstCodexId)?.value
        #expect(store.connectionProbeState(for: firstCodexId) == .succeeded(sampleInfo))
        store.strictDirect = false
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)

        // 5. auth_required error localization in both languages, never leaking secret values.
        for language in ["en", "zh-Hans"] {
            L10n.configure(language: language)
            let expectedAuth = L10n.string("error.auth_required")
            #expect(expectedAuth != "error.auth_required")
            let protoErr = ErrorLocalizer.localizeProtocolError(code: "ProtocolError", detail: "auth_required")
            #expect(protoErr.message == expectedAuth)
            #expect(!protoErr.retryable)
            let rawErr = ErrorLocalizer.localizeRawHostError("auth_required")
            #expect(rawErr.message == expectedAuth)
            #expect(!rawErr.retryable)

            stubHost.handler = { _, _, _, _ in
                throw AnulusFfiError.Operation(message: "auth_required secret-token-xyz")
            }
            await store.testToolConnection(for: firstCodexId)?.value
            if case let .failed(msg) = store.connectionProbeState(for: firstCodexId) {
                #expect(msg == expectedAuth)
                #expect(!msg.contains("secret-token-xyz"))
            } else {
                Issue.record("Expected auth_required failure in \(language)")
            }

            stubHost.handler = { _, _, _, _ in
                throw AnulusFfiError.Operation(message: "boom secret-token-xyz")
            }
            await store.testToolConnection(for: firstCodexId)?.value
            if case let .failed(msg) = store.connectionProbeState(for: firstCodexId) {
                #expect(!msg.contains("secret-token-xyz"))
            } else {
                Issue.record("Expected generic failure in \(language)")
            }
        }

        // 6. Explicit cancel & switching tools prevent stale writeback.
        let cancelGate = BackgroundCallGate()
        defer { cancelGate.release() }
        stubHost.handler = { _, _, _, _ in
            cancelGate.waitForRelease()
            return sampleInfo
        }
        let cancelledTask = try #require(store.testToolConnection(for: firstCodexId))
        try await waitUntilAsync(timeout: .seconds(3)) { cancelGate.hasStarted }
        #expect(store.connectionProbeState(for: firstCodexId) == .probing)
        store.cancelToolConnectionTest(for: firstCodexId)
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)
        cancelGate.release()
        await cancelledTask.value
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)

        let switchGate = BackgroundCallGate()
        defer { switchGate.release() }
        stubHost.handler = { _, _, _, _ in
            switchGate.waitForRelease()
            return sampleInfo
        }
        let switchTask = try #require(store.testToolConnection(for: firstCodexId))
        try await waitUntilAsync(timeout: .seconds(3)) { switchGate.hasStarted }
        store.selectDraft(secondCodexId)
        switchGate.release()
        await switchTask.value
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)
        #expect(store.connectionProbeState(for: secondCodexId) == .idle)

        // Deleting a tool clears its connection probe state.
        store.selectDraft(firstCodexId)
        store.deleteSelectedTool()
        #expect(store.connectionProbeState(for: firstCodexId) == .idle)

        // Verify all 13 presets use clean display names without redundant protocol suffixes.
        for preset in store.protocolPresets {
            #expect(!preset.displayName.contains("(ACP)"))
            #expect(!preset.displayName.contains("(Codex)"))
        }

        // Mount SettingsView inside SettingsWindowController to verify real AppKit controls render cleanly.
        L10n.configure(language: "zh-Hans")
        let settingsController = SettingsWindowController()
        defer { settingsController.teardown() }
        store.activeTab = .tools
        settingsController.present(
            store: store,
            autoLoad: false,
            colorScheme: .light,
            onReloadConfig: {},
            onSaved: { _, _, _ in }
        )
        let settingsWin = try #require(settingsController.window)
        await pumpTestWindow(settingsWin)
        await pumpTestWindow(settingsWin)
        // Verify server name/version fallback & strict true-only capability labels.
        #expect(SettingsView.connectionServerDisplayText(for: sampleInfo) == "Codex 0.25.0")
        let fallbackInfo = ProtocolProbeInfo(
            protocol: .acp,
            serverName: nil,
            serverVersion: nil,
            serverTitle: "  ",
            capabilities: CapabilitiesInfo(
                loadSession: false,
                resumeSession: false,
                closeSession: true,
                mcpStdio: false,
                mcpHttp: true,
                mcpSse: true,
                interactiveApproval: false,
                readOnly: false
            ),
            authMethods: []
        )
        #expect(SettingsView.connectionServerDisplayText(for: fallbackInfo) == L10n.string("settings.protocol.acp"))
        #expect(SettingsView.connectionCapabilityLabels(for: fallbackInfo.capabilities).isEmpty)
        #expect(
            SettingsView.connectionCapabilityLabels(for: sampleInfo.capabilities)
                == [
                    L10n.string("settings.tool.connection.cap_resume"),
                    L10n.string("settings.tool.connection.cap_mcp"),
                    L10n.string("settings.tool.connection.cap_read_only"),
                ]
        )

        let popups = collectAppKitViews(NSPopUpButton.self, in: settingsWin.contentView)
        #expect(!popups.isEmpty)
        store.connectionProbeStateByDraftId[secondCodexId] = .succeeded(sampleInfo)
        await pumpTestWindow(settingsWin)
        store.connectionProbeStateByDraftId[secondCodexId] = .failed(L10n.string("error.auth_required"))
        await pumpTestWindow(settingsWin)
    }

    // MARK: - 10. ANL-MAC-10 Single-Container Cross-Paragraph Selection & Window Selection Exclusivity

    @Test("RichTextAttributedBuilder merges whole block with continuous spacing, quote depth, pills, and offset-safe links")
    func richTextWholeBlockBuilderAndLayoutManager() throws {
        let heading = "标题 H2"
        let p1 = "第一段包含 `code_a` 与 [本地文档](docs/a.md:10) 以及中文 🚀。"
        let p2 = "第二段包含 **加粗** 与 [外部站点](https://example.com/guide)。"
        let listItem = "• 缩进列表项"
        let q1 = "连续引用第一行含 `quote_fn()`"
        let q2 = "连续引用第二行"
        let qNested = "嵌套引用层级二"

        let paragraphs = [heading, p1, p2, listItem, q1, q2, qNested]
        let fullText = paragraphs.joined(separator: "\n")

        var scalarPos = 0
        var metas: [ParagraphInfo] = []
        var spans: [InlineSpanInfo] = []
        var links: [LinkSpanInfo] = []

        func addRange(in para: String, needle: String, offset: Int) -> (UInt64, UInt64)? {
            guard let r = para.range(of: needle) else { return nil }
            let start = offset + para[..<r.lowerBound].unicodeScalars.count
            let end = start + needle.unicodeScalars.count
            return (UInt64(start), UInt64(end))
        }

        for (idx, para) in paragraphs.enumerated() {
            let start = scalarPos
            let end = start + para.unicodeScalars.count
            let headingLevel: UInt8? = idx == 0 ? 2 : nil
            let isList = idx == 3
            let isQuote = idx >= 4
            let indent: UInt8 = idx == 3 ? 1 : (idx == 6 ? 2 : (isQuote ? 1 : 0))
            metas.append(ParagraphInfo(
                start: UInt64(start),
                end: UInt64(end),
                indentLevel: indent,
                headingLevel: headingLevel,
                isQuote: isQuote,
                isListItem: isList
            ))
            if idx == 1 {
                if let (s, e) = addRange(in: para, needle: "code_a", offset: start) {
                    spans.append(InlineSpanInfo(start: s, end: e, kind: .inlineCode))
                }
                if let (s, e) = addRange(in: para, needle: "本地文档", offset: start) {
                    links.append(LinkSpanInfo(
                        start: s,
                        end: e,
                        destination: "docs/a.md:10",
                        target: .localPath(path: "docs/a.md", line: 10, col: nil)
                    ))
                }
            } else if idx == 2 {
                if let (s, e) = addRange(in: para, needle: "加粗", offset: start) {
                    spans.append(InlineSpanInfo(start: s, end: e, kind: .bold))
                }
                if let (s, e) = addRange(in: para, needle: "外部站点", offset: start) {
                    links.append(LinkSpanInfo(
                        start: s,
                        end: e,
                        destination: "https://example.com/guide",
                        target: .externalUri(uri: "https://example.com/guide")
                    ))
                }
            } else if idx == 4 {
                if let (s, e) = addRange(in: para, needle: "quote_fn()", offset: start) {
                    spans.append(InlineSpanInfo(start: s, end: e, kind: .inlineCode))
                }
            }
            scalarPos = end + 1 // "\n"
        }

        let block = RichTextBlockInfo(text: fullText, spans: spans, links: links, paragraphs: metas)
        let built = RichTextAttributedBuilder.attributedString(
            for: block,
            compact: false,
            dark: false,
            increasedContrast: false
        )

        #expect(built.attributedString.string == fullText)
        #expect(built.links.count == 2)

        // Verify cross-paragraph flattened links & tooltips resolve with zero offset drift.
        let nsString = built.attributedString.string as NSString
        let mapper = ScalarUTF16Mapper(built.attributedString.string)
        for (idx, link) in built.links.enumerated() {
            let range = try #require(mapper.nsRange(scalarStart: Int(link.start), scalarEnd: Int(link.end)))
            let url = try #require(built.attributedString.attribute(.link, at: range.location, effectiveRange: nil) as? URL)
            #expect(url.scheme == RichTextAttributedBuilder.linkScheme)
            #expect(Int(url.lastPathComponent) == idx)
            let tooltip = built.attributedString.attribute(.toolTip, at: range.location, effectiveRange: nil) as? String
            if idx == 0 {
                #expect(nsString.substring(with: range) == "本地文档")
                #expect(tooltip == "docs/a.md:10")
                #expect(RichTextAttributedBuilder.resolveClickAction(for: link) == .localDestination("docs/a.md:10"))
            } else {
                #expect(nsString.substring(with: range) == "外部站点")
                #expect(tooltip == "https://example.com/guide")
                #expect(RichTextAttributedBuilder.resolveClickAction(for: link) == .externalURL(URL(string: "https://example.com/guide")!))
            }
        }

        // Verify paragraph spacing, indents, and quote depth attributes.
        let hRange = nsString.range(of: heading)
        let p1Range = nsString.range(of: p1)
        let listRange = nsString.range(of: listItem)
        let q1Range = nsString.range(of: q1)
        let q2Range = nsString.range(of: q2)
        let qNestedRange = nsString.range(of: qNested)

        let hStyle = try #require(built.attributedString.attribute(.paragraphStyle, at: hRange.location, effectiveRange: nil) as? NSParagraphStyle)
        let p1Style = try #require(built.attributedString.attribute(.paragraphStyle, at: p1Range.location, effectiveRange: nil) as? NSParagraphStyle)
        let listStyle = try #require(built.attributedString.attribute(.paragraphStyle, at: listRange.location, effectiveRange: nil) as? NSParagraphStyle)
        let q1Style = try #require(built.attributedString.attribute(.paragraphStyle, at: q1Range.location, effectiveRange: nil) as? NSParagraphStyle)
        let q2Style = try #require(built.attributedString.attribute(.paragraphStyle, at: q2Range.location, effectiveRange: nil) as? NSParagraphStyle)
        let qNestedStyle = try #require(built.attributedString.attribute(.paragraphStyle, at: qNestedRange.location, effectiveRange: nil) as? NSParagraphStyle)

        #expect(hStyle.paragraphSpacingBefore == 0)
        #expect(hStyle.paragraphSpacing == 6)
        #expect(p1Style.paragraphSpacingBefore == 3.5)
        #expect(p1Style.paragraphSpacing == 8)
        #expect(listStyle.firstLineHeadIndent == 16)
        #expect(listStyle.headIndent == 16)
        #expect(q1Style.firstLineHeadIndent == 12)
        #expect(q1Style.paragraphSpacing == 5)
        #expect(q2Style.paragraphSpacingBefore == 0)
        #expect(qNestedStyle.firstLineHeadIndent == 26)
        #expect(qNestedStyle.paragraphSpacing == 0)

        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: hRange.location, effectiveRange: nil) == nil)
        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: p1Range.location, effectiveRange: nil) == nil)
        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: listRange.location, effectiveRange: nil) == nil)
        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: q1Range.location, effectiveRange: nil) as? Int == 1)
        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: q2Range.location, effectiveRange: nil) as? Int == 1)
        #expect(built.attributedString.attribute(.anulusQuoteDepth, at: qNestedRange.location, effectiveRange: nil) as? Int == 2)

        // Verify inline code pills and quote bars coexist and draw cleanly without crashing.
        var pillCount = 0
        var hasSharpBg = false
        built.attributedString.enumerateAttribute(
            .anulusInlineCodePill,
            in: NSRange(location: 0, length: built.attributedString.length),
            options: []
        ) { value, range, _ in
            if (value as? Bool) == true {
                pillCount += 1
                if built.attributedString.attribute(.backgroundColor, at: range.location, effectiveRange: nil) != nil {
                    hasSharpBg = true
                }
            }
        }
        #expect(pillCount == 2)
        #expect(!hasSharpBg)

        let storage = NSTextStorage(attributedString: built.attributedString)
        let lm = RichInlinePillLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 460, height: 800))
        container.lineFragmentPadding = 0
        lm.addTextContainer(container)
        storage.addLayoutManager(lm)
        lm.ensureLayout(for: container)

        let glyphRange = lm.glyphRange(for: container)
        let origin = NSPoint(x: 3, y: 1.5)
        let pillRects = lm.inlineCodePillRects(forGlyphRange: glyphRange, at: origin)
        let quoteRects = lm.quoteBarRects(forGlyphRange: glyphRange, at: origin)
        #expect(pillRects.count == 2)
        #expect(quoteRects.count == 2)
        let depth1Bar = try #require(quoteRects.first { abs($0.minX - origin.x) < 0.5 })
        let depth2Bar = try #require(quoteRects.first { abs($0.minX - (origin.x + 14.0)) < 0.5 })
        #expect(depth1Bar.width == 2.0)
        #expect(depth1Bar.height > depth2Bar.height)
        #expect(depth2Bar.minY > depth1Bar.maxY)

        // Render drawBackground directly into a bitmap context to verify zero crashes and drawn pixels.
        let canvasSize = NSSize(width: 480, height: 320)
        let rep = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: Int(canvasSize.width * 2),
            pixelsHigh: Int(canvasSize.height * 2),
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ))
        rep.size = canvasSize
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        lm.drawBackground(forGlyphRange: glyphRange, at: origin)
        lm.drawGlyphs(forGlyphRange: glyphRange, at: origin)
        NSGraphicsContext.restoreGraphicsState()
        var nonEmptyPixels = 0
        for y in stride(from: 0, to: rep.pixelsHigh, by: 2) {
            for x in stride(from: 0, to: rep.pixelsWide, by: 2) {
                if let c = rep.colorAt(x: x, y: y), c.alphaComponent > 0.05 {
                    nonEmptyPixels += 1
                }
            }
        }
        #expect(nonEmptyPixels > 100)
    }

    @Test("RichTextBlockView mounts a single NSTextView supporting cross-paragraph selection, reflow, and optional 2x evidence snapshots")
    func richTextBlockSingleContainerAndEvidence() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let markdown = """
        ## 跨段文本选择验收

        第一段介绍单容器 `RichTextBlockView` 如何将连续段落合并到同一视图，并支持点击 [设计文档](docs/design.md:42) 与中文混排 🚀。

        第二段继续说明 **加粗**、*斜体* 与 [外部参考](https://example.com/spec) 如何在跨段拖选后通过 `⌘C` 完整复制。

        - 列表项一：保持既有缩进与行距
          - 嵌套子项：包含 `firstLineHeadIndent`
        - 列表项二：链接索引无偏移

        > 引用第一行：左侧 2pt 圆角竖条复用 `ChromePalette.guideLine` 绘制。
        > 引用第二行：与上一行无缝衔接，可与正文连续拖选。
        """
        let prepared = await MarkdownRenderPipeline.shared.prepare(
            source: markdown,
            mmd: false,
            dark: false,
            contentWidth: 540,
            compact: false,
            baseDir: nil
        )
        let richBlock: RichTextBlockInfo = try #require(prepared.blocks.compactMap { block in
            if case let .richText(info) = block { return info }
            return nil
        }.first)

        var openedLocal: [String] = []
        var openedExternal: [URL] = []

        func makeHostView(dark: Bool) -> some View {
            VStack(alignment: .leading, spacing: 0) {
                RichTextBlockView(
                    block: richBlock,
                    compact: false,
                    dark: dark,
                    increasedContrast: false,
                    onOpenLink: { openedLocal.append($0) },
                    onOpenExternalURL: { openedExternal.append($0) }
                )
            }
            .padding(20)
            .frame(width: 580, alignment: .leading)
            .background(Color(nsColor: dark ? NSColor(srgbRed: 0.118, green: 0.122, blue: 0.133, alpha: 1) : NSColor(srgbRed: 0.976, green: 0.980, blue: 0.988, alpha: 1)))
            .environment(\.colorScheme, dark ? .dark : .light)
        }

        let lightWindow = mountTestWindow(makeHostView(dark: false), size: NSSize(width: 580, height: 340))
        defer { lightWindow.close() }
        lightWindow.simulatesKeyWindow = true
        await pumpTestWindow(lightWindow)
        await pumpTestWindow(lightWindow)

        let textViews = collectAppKitViews(RichParagraphTextView.self, in: lightWindow.contentView)
        #expect(textViews.count == 1)
        let tv = try #require(textViews.first)
        #expect(tv.focusRingType == .none)
        #expect(lightWindow.firstResponder !== tv)

        // Verify width reflow increases height smoothly when constrained narrower.
        let wideHeight = tv.measureHeight(forWidth: 540)
        let narrowHeight = tv.measureHeight(forWidth: 260)
        #expect(narrowHeight > wideHeight)
        _ = tv.measureHeight(forWidth: 540)

        // Verify continuous cross-paragraph selection from paragraph 1 into paragraph 2 and quote.
        let fullNS = tv.string as NSString
        let startIdx = fullNS.range(of: "单容器").location
        let endMarker = fullNS.range(of: "无缝衔接")
        #expect(startIdx != NSNotFound)
        #expect(endMarker.location != NSNotFound)
        let crossRange = NSRange(location: startIdx, length: NSMaxRange(endMarker) - startIdx)

        #expect(lightWindow.makeFirstResponder(tv))
        tv.setSelectedRange(crossRange)
        let selectedText = fullNS.substring(with: tv.selectedRange())
        #expect(tv.selectedRange() == crossRange)
        #expect(selectedText.contains("第一段") == false)
        #expect(selectedText.contains("单容器"))
        #expect(selectedText.contains("\n"))
        #expect(selectedText.contains("第二段"))
        #expect(selectedText.contains("无缝衔接"))

        // Verify delegate link click resolution across paragraphs.
        var clickedCount = 0
        tv.textStorage?.enumerateAttribute(.link, in: NSRange(location: 0, length: fullNS.length), options: []) { value, range, _ in
            guard let url = value as? URL else { return }
            clickedCount += 1
            let handled = tv.delegate?.textView?(tv, clickedOnLink: url, at: range.location) ?? false
            #expect(handled)
        }
        #expect(clickedCount == 2)
        #expect(openedLocal.contains("./docs/design.md:42") || openedLocal.contains("docs/design.md:42"))
        #expect(openedExternal.contains(URL(string: "https://example.com/spec")!))

        if let evidenceDir = ProcessInfo.processInfo.environment["ANULUS_MARKDOWN_EVIDENCE_DIR"] {
            let outputDir = URL(fileURLWithPath: evidenceDir, isDirectory: true)
            try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true)

            func capture2x(_ view: NSView, filename: String) throws {
                view.layoutSubtreeIfNeeded()
                let bounds = view.bounds
                let bitmap = try #require(NSBitmapImageRep(
                    bitmapDataPlanes: nil,
                    pixelsWide: Int(bounds.width * 2),
                    pixelsHigh: Int(bounds.height * 2),
                    bitsPerSample: 8,
                    samplesPerPixel: 4,
                    hasAlpha: true,
                    isPlanar: false,
                    colorSpaceName: .deviceRGB,
                    bytesPerRow: 0,
                    bitsPerPixel: 0
                ))
                bitmap.size = bounds.size
                view.cacheDisplay(in: bounds, to: bitmap)
                let data = try #require(bitmap.representation(using: .png, properties: [:]))
                try data.write(to: outputDir.appending(path: filename), options: .atomic)
            }

            let lightHeight = max(240, ceil(wideHeight + 48))
            lightWindow.setContentSize(NSSize(width: 580, height: lightHeight))
            await pumpTestWindow(lightWindow)
            let lightContent = try #require(lightWindow.contentView)
            try capture2x(lightContent, filename: "markdown-single-container-light.png")

            let darkWindow = mountTestWindow(makeHostView(dark: true), size: NSSize(width: 580, height: lightHeight))
            defer { darkWindow.close() }
            darkWindow.appearance = NSAppearance(named: .darkAqua)
            darkWindow.simulatesKeyWindow = true
            await pumpTestWindow(darkWindow)
            await pumpTestWindow(darkWindow)
            let darkTV = try #require(findAppKitView(RichParagraphTextView.self, in: darkWindow.contentView))
            #expect(darkWindow.makeFirstResponder(darkTV))
            darkTV.setSelectedRange(crossRange)
            await pumpTestWindow(darkWindow)
            let darkContent = try #require(darkWindow.contentView)
            try capture2x(darkContent, filename: "markdown-single-container-dark.png")
        }
    }

    @Test("Same-window read-only selection coordinator enforces exclusivity while preserving inactive-window selections")
    func readOnlySelectionExclusivityAndWindowDeactivation() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let window1 = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 320),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        defer { window1.close() }
        window1.simulatesKeyWindow = true

        let containerView = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 320))
        let tvA = RichParagraphTextView(frame: NSRect(x: 16, y: 200, width: 600, height: 80))
        tvA.isEditable = false
        tvA.isSelectable = true
        tvA.string = "Alpha paragraph for selection exclusivity testing."

        let tvB = RichParagraphTextView(frame: NSRect(x: 16, y: 100, width: 600, height: 80))
        tvB.isEditable = false
        tvB.isSelectable = true
        tvB.string = "Beta paragraph inside the same window."

        let otherControl = NSTextField(frame: NSRect(x: 16, y: 20, width: 300, height: 28))
        containerView.addSubview(tvA)
        containerView.addSubview(tvB)
        containerView.addSubview(otherControl)
        window1.contentView = containerView
        TestWindowSupport.present(window1)

        // Separate window should keep its own independent selection.
        let window2 = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 180),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        defer { window2.close() }
        window2.simulatesKeyWindow = true
        let tvOtherWin = RichParagraphTextView(frame: NSRect(x: 16, y: 20, width: 380, height: 80))
        tvOtherWin.isEditable = false
        tvOtherWin.isSelectable = true
        tvOtherWin.string = "Separate window selectable paragraph."
        window2.contentView = tvOtherWin
        TestWindowSupport.present(window2)

        tvOtherWin.setSelectedRange(NSRange(location: 0, length: 8))
        #expect(tvOtherWin.selectedRange().length == 8)

        // 1. Selecting A then selecting B via setSelectedRange clears A.
        #expect(window1.makeFirstResponder(tvA))
        tvA.setSelectedRange(NSRange(location: 0, length: 10))
        #expect(tvA.selectedRange() == NSRange(location: 0, length: 10))
        #expect(tvOtherWin.selectedRange().length == 8)

        tvB.setSelectedRange(NSRange(location: 5, length: 9))
        #expect(tvA.selectedRange().length == 0)
        #expect(tvB.selectedRange() == NSRange(location: 5, length: 9))
        #expect(tvOtherWin.selectedRange().length == 8)

        // 2. Focusing A clears B (first ensure B actually holds first responder so focus transitions to A).
        #expect(window1.makeFirstResponder(tvB))
        tvB.setSelectedRange(NSRange(location: 5, length: 9))
        #expect(tvB.selectedRange() == NSRange(location: 5, length: 9))
        #expect(window1.makeFirstResponder(tvA))
        #expect(tvB.selectedRange().length == 0)
        tvA.setSelectedRange(NSRange(location: 2, length: 6))
        #expect(tvA.selectedRange().length == 6)

        // 3. Resigning first responder to another control in the same key window clears A.
        #expect(window1.makeFirstResponder(otherControl))
        #expect(tvA.selectedRange().length == 0)

        // 4. When the window is NOT key (app switched / deactivated), resigning preserves selection.
        #expect(window1.makeFirstResponder(tvB))
        tvB.setSelectedRange(NSRange(location: 0, length: 12))
        window1.simulatesKeyWindow = false
        #expect(window1.makeFirstResponder(nil))
        #expect(tvB.selectedRange() == NSRange(location: 0, length: 12))
        #expect(tvOtherWin.selectedRange().length == 8)
    }
}

@MainActor
private func waitUntilAsync(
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
    Issue.record("Timed out waiting for async condition", sourceLocation: sourceLocation)
    throw CancellationError()
}

private final class KillTrackingStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private let initialOverview: HostOverviewInfo
    private var _killed: [String] = []

    init(initialOverview: HostOverviewInfo) {
        self.initialOverview = initialOverview
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(initialOverview:) for this stub")
    }

    var killedSessionIds: [String] {
        lock.withLock { _killed }
    }

    override func overview() throws -> HostOverviewInfo {
        initialOverview
    }

    override func hasRunningWork() -> Bool { false }
    override func closeHost() {}
    override func loadSessionTranscript(sessionId: String) throws -> String? { nil }
    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        throw AnulusFfiError.Operation(message: "stub")
    }
    override func sessionReplayedEntries(sessionId: String) throws -> [ReplayedEntryInfo] { [] }
    override func saveSessionTranscript(sessionId: String, json: String) throws {}
    override func killSession(sessionId: String) throws {
        lock.withLock { _killed.append(sessionId) }
    }
}

private final class BackgroundCallGate: @unchecked Sendable {
    private let lock = NSLock()
    private let completion = DispatchSemaphore(value: 0)
    private var started = false

    var hasStarted: Bool { lock.withLock { started } }

    func waitForRelease() {
        lock.withLock { started = true }
        completion.wait()
    }

    func release() {
        completion.signal()
    }
}

private final class SettingsSaveStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let gate: BackgroundCallGate

    init(gate: BackgroundCallGate) {
        self.gate = gate
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(gate:) for this stub")
    }

    override func overview() throws -> HostOverviewInfo { AppStore.emptyOverview }
    override func closeHost() {}

    override func saveSettingsAndEngines(
        settings: RuntimeSettingsUpdateInput, engines: [EngineConfigEntryInfo]
    ) throws -> HostChoicesInfo {
        gate.waitForRelease()
        return HostChoicesInfo(profiles: ["updated"], engines: ["sample"])
    }

    override func saveFullSettings(
        settings: RuntimeSettingsUpdateInput,
        workspaces: WorkspacesConfigInfo,
        engines: [EngineConfigEntryInfo],
        profiles: [ProfileConfigEntryInfo]
    ) throws -> HostChoicesInfo {
        gate.waitForRelease()
        return HostChoicesInfo(profiles: ["updated"], engines: ["sample"])
    }
}

private final class StatsReloadStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let loadReport: @Sendable (StatsFilterInput) throws -> StatsReportInfo
    private let exportReport: @Sendable (StatsFilterInput) throws -> String

    init(
        loadReport: @escaping @Sendable (StatsFilterInput) throws -> StatsReportInfo,
        exportReport: @escaping @Sendable (StatsFilterInput) throws -> String = { _ in "" }
    ) {
        self.loadReport = loadReport
        self.exportReport = exportReport
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(loadReport:) for this stub")
    }

    override func statsReportFiltered(filter: StatsFilterInput) throws -> StatsReportInfo {
        try loadReport(filter)
    }

    override func exportStatsFiltered(format: StatsFormat, filter: StatsFilterInput) throws -> String {
        try exportReport(filter)
    }
}

private final class SettingsAndStatsHostFixture: @unchecked Sendable {
    static let engineSecret = "fixture-settings-secret-6612"
    static let proxySecret = "fixture-proxy-secret-8844"
    static let workspaceAlpha = "ws-alpha"
    static let workspaceBeta = "ws-beta"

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
            .appending(path: "anulus-settings-stats-\(UUID().uuidString)", directoryHint: .isDirectory)
            .resolvingSymlinksInPath()
        dataDir = root.appending(path: "data", directoryHint: .isDirectory)
        config = root.appending(path: "config.toml")

        for rel in ["root", Self.workspaceAlpha, Self.workspaceBeta, "skills", "bin", "data"] {
            try FileManager.default.createDirectory(
                at: root.appending(path: rel),
                withIntermediateDirectories: true
            )
        }

        let runner = root.appending(path: "bin/example-agent")
        try Data("#!/bin/sh\nexit 0\n".utf8).write(to: runner)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: runner.path)

        pathEnv = effectiveAgentPath(
            loginPath: root.appending(path: "bin").path,
            currentPath: ProcessInfo.processInfo.environment["PATH"],
            homeDir: root.path
        )

        let toml = """
        confirm_before_dispatch = false
        external_editor = ["zed", "--wait"]

        [level1]
        id = "root"
        path = "root"

        [[level2]]
        id = "\(Self.workspaceAlpha)"
        path = "\(Self.workspaceAlpha)"

        [[level2]]
        id = "\(Self.workspaceBeta)"
        path = "\(Self.workspaceBeta)"

        [engines.sample]
        program = "example-agent"
        adapter = "generic"
        home_mode = "isolated"
        protocol = "acp"
        protocol_args = ["--acp"]
        read_only_args = ["--legacy-ro"]
        protocol_read_only_args = ["--ro"]
        model_arg = "--model"
        protocol_model_arg = "--proto-model"
        default_family = "sample-family"
        enforce_landlock = false
        protocol_permission_mode = "interactive"
        protocol_env_unset = ["OLD_VAR"]

        [engines.sample.protocol_env]
        EXAMPLE_API_KEY = "\(Self.engineSecret)"

        [engines.codex-tool]
        program = "bin/codex"
        protocol_args = ["app-server"]
        protocol_permission_mode = "interactive"
        codex_sandbox = "workspace-write"
        codex_approval_policy = "on-request"

        [profiles]
        general = [{engine = "sample"}]

        [proxy]
        strict_direct = false
        default_profile = "fixture"

        [proxy.profiles.fixture.env]
        HTTP_PROXY = "http://user:\(Self.proxySecret)@127.0.0.1:9"

        [[proxy.rules]]
        engines = ["sample"]
        profile = "fixture"
        """
        try Data(toml.utf8).write(to: config)
    }

    func seedLedgerRuns() throws {
        let alphaRunsDir = root.appending(path: "\(Self.workspaceAlpha)/runs", directoryHint: .isDirectory)
        let betaRunsDir = root.appending(path: "\(Self.workspaceBeta)/runs", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: alphaRunsDir, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: betaRunsDir, withIntermediateDirectories: true)

        let alphaLines = [
            #"{"ts":"2026-12-19T03:00:00Z","event_id":"ev-a1","host":"host-mac-a","task_id":"TASK-A1","job_id":"job-a1","role":"L3","event":"delivered","engine":"sample","model":"claude-sonnet-4","model_family":"claude","profile":"general","duration_sec":32,"usage":{"input_tokens":4000,"output_tokens":900,"cost_usd":0.04,"cost_estimated":false},"summary":"Delivered alpha"}"#,
            #"{"ts":"2026-12-19T03:02:00Z","event_id":"ev-a2","host":"host-mac-a","task_id":"TASK-A1","job_id":"job-a2","role":"VERIFY","event":"verify_passed","engine":"sample","model":"claude-sonnet-4","model_family":"claude","profile":"general","duration_sec":18,"reason_code":"ok","summary":"Passed alpha"}"#,
        ].joined(separator: "\n") + "\n"
        try Data(alphaLines.utf8).write(to: alphaRunsDir.appending(path: "runs.jsonl"))

        let betaLines = [
            #"{"ts":"2026-12-19T03:10:00Z","event_id":"ev-b1","host":"host-mac-b","task_id":"TASK-B1","job_id":"job-b1","role":"L3","event":"delivered","engine":"codex-tool","model":"gpt-5.4","model_family":"gpt","profile":"general","duration_sec":48,"usage":{"input_tokens":5200,"output_tokens":1100,"cost_usd":0.05,"cost_estimated":false},"summary":"Delivered beta"}"#,
            #"{"ts":"2026-12-19T03:12:00Z","event_id":"ev-b2","host":"host-mac-b","task_id":"TASK-B1","job_id":"job-b2","role":"VERIFY","event":"verify_rework","engine":"codex-tool","model":"gpt-5.4","model_family":"gpt","profile":"general","duration_sec":25,"reason_code":"tech_bug","summary":"Needs fix"}"#,
        ].joined(separator: "\n") + "\n"
        try Data(betaLines.utf8).write(to: betaRunsDir.appending(path: "runs.jsonl"))
    }

    func open() throws -> AnulusHostHandle {
        try AnulusHostHandle.open(
            configPath: config.path,
            homeDir: root.path,
            hostId: "host-mac-a",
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
