import AnulusCore
import AppKit
import Darwin
import SwiftUI
import Foundation
import Testing
import os
@testable import AnulusUI

@Suite("Window Policy, Startup Config & Layout")
@MainActor
struct WindowPolicyAndLayoutTests {
    @Test("InspectionWindowPolicy resolves interactive, background, and foreground matrix")
    func inspectionPolicyMatrix() {
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: [:], isTestHost: false) == .interactive)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: [:], isTestHost: true) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--snapshot=/tmp/out.png"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-scene=l2"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--snapshot=/tmp/out.png", "--inspect-foreground"], environment: [:], isTestHost: true) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-foreground", "--inspect-background"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-background", "--inspect-foreground"], environment: [:], isTestHost: false) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: ["ANULUS_INSPECT_FOREGROUND": "1"], isTestHost: true) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: ["ANULUS_INSPECT_BACKGROUND": "true"], isTestHost: false) == .background)

        #expect(InspectionWindowPolicy.activationPolicy(for: .background) == .accessory)
        #expect(InspectionWindowPolicy.activationPolicy(for: .interactive) == .regular)
        #expect(InspectionWindowPolicy.activationPolicy(for: .foreground) == .regular)
    }

    @Test("NonIntrusiveTestWindow stays below normal level and never takes focus")
    func nonIntrusiveTestWindowLayering() {
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 960, height: 640),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }

        window.makeKeyAndOrderFront(nil)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
        #expect(window.level == TestWindowSupport.backgroundWindowLevel)
        #expect(window.level.rawValue < NSWindow.Level.normal.rawValue)
        #expect(window.collectionBehavior.contains(.ignoresCycle))
        #expect(!window.collectionBehavior.contains(.moveToActiveSpace))
        #expect(window.ignoresMouseEvents)
    }

    @Test("LaunchOptions resolves config, data dir, color scheme, and snapshot precedence")
    func launchOptionsPrecedence() {
        let home = "/sample-home"
        let defaultOpts = LaunchOptions.parse(arguments: ["Anulus"], environment: [:], homeDir: home)
        #expect(defaultOpts.configPath == "/sample-home/.config/anulus/config.toml")
        #expect(defaultOpts.dataDir == "/sample-home/Library/Application Support/Anulus")
        #expect(defaultOpts.colorScheme == .system)

        let xdgOpts = LaunchOptions.parse(
            arguments: ["Anulus"],
            environment: ["XDG_CONFIG_HOME": "/sample-xdg"],
            homeDir: home
        )
        #expect(xdgOpts.configPath == "/sample-xdg/anulus/config.toml")

        let envOpts = LaunchOptions.parse(
            arguments: ["Anulus"],
            environment: [
                "XDG_CONFIG_HOME": "/sample-xdg",
                "ANULUS_CONFIG": "~/custom.toml",
                "ANULUS_DATA_DIR": "/tmp/anulus-data",
            ],
            homeDir: home
        )
        #expect(envOpts.configPath == "/sample-home/custom.toml")
        #expect(envOpts.dataDir == "/tmp/anulus-data")

        let cliOpts = LaunchOptions.parse(
            arguments: [
                "Anulus",
                "--config", "/override/config.toml",
                "--color-scheme", "dark",
                "--language=zh-Hans",
                "--snapshot=/tmp/out.png",
                "--inspect-scene=verify",
                "--inspect-window-size=1280x800",
            ],
            environment: ["ANULUS_CONFIG": "/ignored.toml"],
            homeDir: home
        )
        #expect(cliOpts.configPath == "/override/config.toml")
        #expect(cliOpts.colorScheme == .dark)
        #expect(cliOpts.language == "zh-Hans")
        #expect(cliOpts.snapshotOutputPath == "/tmp/out.png")
        #expect(cliOpts.inspectScene == .verify)
        #expect(cliOpts.windowSize == CGSize(width: 1280, height: 800))

        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=editor-conflict"], environment: [:], homeDir: home).inspectScene
                == .editorConflict
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=settings"], environment: [:], homeDir: home).inspectScene
                == .settings
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=settings-tools"], environment: [:], homeDir: home).inspectScene
                == .settingsTools
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=settings-routing"], environment: [:], homeDir: home).inspectScene
                == .settingsRouting
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-browse"], environment: [:], homeDir: home).inspectScene
                == .shellBrowse
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=stats"], environment: [:], homeDir: home).inspectScene
                == .stats
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-scrolled"], environment: [:], homeDir: home).inspectScene
                == .shellScrolled
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-increased-contrast"], environment: [:], homeDir: home).inspectScene
                == .shellIncreasedContrast
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-narrow"], environment: [:], homeDir: home).inspectScene
                == .shellNarrow
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-inactive"], environment: [:], homeDir: home).inspectScene
                == .shellInactive
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=shell-diagnostics"], environment: [:], homeDir: home).inspectScene
                == .shellDiagnostics
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=filetree-markdown"], environment: [:], homeDir: home).inspectScene
                == .fileTreeMarkdown
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=new-session-sheet"], environment: [:], homeDir: home).inspectScene
                == .newSessionSheet
        )
    }

    @Test("LoginShellEnvironment parses sentinel block ignoring noisy shell output")
    func loginShellOutputParsing() {
        let noisy = """
        Welcome banner
        PATH=/wrong/banner/path
        __ANULUS_LOGIN_ENV_BEGIN__
        PATH=/opt/homebrew/bin:/usr/local/bin:/usr/bin
        __ANULUS_LOGIN_ENV_END__
        trailing message
        """
        #expect(LoginShellEnvironment.parseProbeOutput(noisy) == "/opt/homebrew/bin:/usr/local/bin:/usr/bin")
        #expect(LoginShellEnvironment.parseProbeOutput("no markers here") == nil)
    }

    @Test("SplitShellWidthPolicy clamps bounds, gates initial layout at 960pt, and converges narrow windows without clipping")
    func splitShellWidthPolicyBehavior() {
        #expect(SplitShellWidthPolicy.clampLeft(120) == ChromeMetrics.leftMinWidth)
        #expect(SplitShellWidthPolicy.clampLeft(620) == ChromeMetrics.leftMaxWidth)
        #expect(SplitShellWidthPolicy.clampRight(180) == ChromeMetrics.rightMinWidth)
        #expect(SplitShellWidthPolicy.clampRight(700) == ChromeMetrics.rightMaxWidth)

        #expect(!SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: 640))
        #expect(!SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: 959))
        #expect(SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: 960))

        let wide = SplitShellWidthPolicy.resolve(
            containerWidth: 1360,
            desiredLeft: ChromeMetrics.defaultLeftWidth,
            desiredRight: ChromeMetrics.defaultRightWidth,
            leftVisible: true,
            rightVisible: true,
            dividerThickness: 1
        )
        #expect(wide.leftWidth == 270)
        #expect(wide.rightWidth == 368)
        #expect(wide.centerWidth == 720)

        let narrow = SplitShellWidthPolicy.resolve(
            containerWidth: 960,
            desiredLeft: ChromeMetrics.defaultLeftWidth,
            desiredRight: ChromeMetrics.defaultRightWidth,
            leftVisible: true,
            rightVisible: true,
            dividerThickness: 1
        )
        #expect(narrow.leftWidth >= ChromeMetrics.leftMinWidth)
        #expect(narrow.rightWidth >= ChromeMetrics.rightMinWidth)
        #expect(narrow.centerWidth >= ChromeMetrics.centerMinWidth)
        #expect(narrow.leftWidth + narrow.centerWidth + narrow.rightWidth + 2 <= 960.5)
    }

    @Test("A2-A4: Pure AppKit MainWindowController owns MainSplitViewController, native visible titlebar, non-full-height detail, exact divider hit-test, mirrored toolbar, and narrow 960pt fit")
    func nativeSplitShellLifecycleAndInvariants() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let suite = "anulus.split-shell.test.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let tempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-shell-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let sampleDoc = tempDir.appending(path: "architecture-overview-document.md")
        try (1...60).map { "Line \($0): Architecture overview detail paragraph for scroll pocket verification." }
            .joined(separator: "\n\n")
            .write(to: sampleDoc, atomically: true, encoding: .utf8)

        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
            userDefaults: defaults
        )
        defer { app.shutdown() }
        app.isLoading = false
        app.inspector.browseWorkspace(path: tempDir.path, displayName: "workspace-app", switchToFiles: false)
        await app.inspector.openFile(at: sampleDoc, line: nil, preferredMode: .preview)

        let windowController = mountMainWindowController(store: app, size: NSSize(width: 1360, height: 840))
        let window = try #require(windowController.window)
        defer { windowController.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        // Pure AppKit ownership: window.contentViewController IS MainSplitViewController and window.delegate IS MainWindowController.
        #expect(window.contentViewController is MainSplitViewController)
        #expect(window.contentViewController === windowController.splitController)
        #expect(window.delegate === windowController)
        #expect(window.titleVisibility == .visible)
        #expect(window.title == L10n.string("app.title"))
        #expect(window.subtitle.isEmpty)
        #expect(window.titlebarAppearsTransparent == false)
        #expect(window.titlebarSeparatorStyle == .none)
        #expect(window.toolbarStyle == .unified)
        #expect(window.styleMask.contains(.fullSizeContentView))

        // Unified toolbar height compensation keeps effective minSize anchored at 960x620.
        windowController.updateMinimumFrameSize()
        #expect(window.minSize.width == ChromeMetrics.minWindowWidth)
        #expect(window.minSize.height <= ChromeMetrics.minWindowHeight)
        #expect(window.minSize.height >= ChromeMetrics.minWindowHeight - 80)

        let splitController = try #require(findSplitShellController(in: window))
        #expect(splitController.splitViewItems.count == 3)
        #expect(splitController.sidebarItem.behavior == .sidebar)
        #expect(splitController.sidebarItem.minimumThickness == 200)
        #expect(splitController.sidebarItem.maximumThickness == 480)
        #expect(splitController.sidebarItem.canCollapse)
        #expect(!splitController.sidebarItem.canCollapseFromWindowResize)
        #expect(splitController.sidebarItem.allowsFullHeightLayout)
        #expect(splitController.sidebarItem.automaticallyAdjustsSafeAreaInsets)
        #expect(splitController.sidebarItem.titlebarSeparatorStyle == .none)

        // Center detail pane MUST keep allowsFullHeightLayout == false so native NSScrollPocket stays active without hover.
        #expect(splitController.centerItem.minimumThickness == 440)
        #expect(!splitController.centerItem.canCollapse)
        #expect(splitController.centerItem.holdingPriority == .defaultLow)
        #expect(!splitController.centerItem.allowsFullHeightLayout)
        #expect(splitController.centerItem.automaticallyAdjustsSafeAreaInsets)
        #expect(splitController.centerItem.titlebarSeparatorStyle == .none)

        #expect(splitController.inspectorItem.behavior == .inspector)
        #expect(splitController.inspectorItem.minimumThickness == 240)
        #expect(splitController.inspectorItem.maximumThickness == 520)
        #expect(splitController.inspectorItem.canCollapse)
        #expect(!splitController.inspectorItem.canCollapseFromWindowResize)
        #expect(splitController.inspectorItem.allowsFullHeightLayout)
        #expect(splitController.inspectorItem.automaticallyAdjustsSafeAreaInsets)
        #expect(splitController.inspectorItem.titlebarSeparatorStyle == .none)

        // All 3 embedded NSHostingControllers and inspector toolbar title hosting view disable SwiftUI constraint publishing.
        #expect(splitController.sidebarHostingController.sizingOptions == [])
        #expect(splitController.centerHostingController.sizingOptions == [])
        #expect(splitController.inspectorHostingController.sizingOptions == [])

        let inspectorTitleContainer = try #require(splitController.toolbarController.inspectorFileTitleContainer)
        #expect(inspectorTitleContainer.hostingView.sizingOptions == [])
        #expect(splitController.toolbarController.inspectorFileTitleItem?.isBordered == false)
        #expect(splitController.toolbarController.inspectorFileTitleItem?.isNavigational == false)
        #expect(
            window.toolbar?.items.contains { $0.itemIdentifier.rawValue == "anulus.toolbar.centerTitle" } == false
        )

        // Native AppKit titlebar NSTextField stays clear of the left divider seam and right inspector seam.
        let initialSidebarMaxX = splitController.splitView.arrangedSubviews[0].convert(
            splitController.splitView.arrangedSubviews[0].bounds, to: nil
        ).maxX
        let initialInspectorMinX = splitController.splitView.arrangedSubviews[2].convert(
            splitController.splitView.arrangedSubviews[2].bounds, to: nil
        ).minX
        let nativeTitleField = try #require(findNativeTitlebarTextField(in: window, matching: window.title))
        let nativeTitleRect = nativeTitleField.convert(nativeTitleField.bounds, to: nil)
        let titleLeadingGap = nativeTitleRect.minX - initialSidebarMaxX
        #expect(
            titleLeadingGap >= 10,
            "Expected native titlebar NSTextField to keep clear leading margin from left divider, measured \(titleLeadingGap)pt"
        )
        #expect(nativeTitleRect.maxX <= initialInspectorMinX + 1)

        // Native titlebar background & scroll pocket remain active without hover.
        if let titlebarBg = findViewByClassName(containing: "NSTitlebarBackgroundView", in: window.contentView?.superview) {
            #expect(!titlebarBg.isHidden)
        }
        let scrollPockets = collectAppKitViews(NSView.self, in: window.contentView?.superview) { view in
            NSStringFromClass(type(of: view)).contains("NSScrollPocket")
        }
        #expect(!scrollPockets.isEmpty)
        #expect(scrollPockets.contains { !$0.isHidden })

        // Cold start keeps first responder outside toolbar/titlebar.
        #expect(!windowController.focusGuard.isInToolbarOrTitlebar(window.firstResponder, of: window))

        // TrackingSplitView right divider hit-test tracks inspector minX even when full-height inspector overlays detail.
        let splitView = splitController.trackingSplitView
        let inspectorEdgeInSplit = splitView.arrangedSubviews[2].frame.minX
        #expect(splitView.dividerIndex(at: NSPoint(x: inspectorEdgeInSplit, y: splitView.bounds.midY)) == 1)

        // Explicit synthetic overlay check: detail view spans full width [0, 1200], inspector overlays [900, 1200].
        let overlaySplit = TrackingSplitView(frame: NSRect(x: 0, y: 0, width: 1200, height: 700))
        let overlayVC = NSSplitViewController()
        overlaySplit.isVertical = true
        overlaySplit.dividerStyle = .thin
        overlayVC.splitView = overlaySplit
        let vcLeft = NSViewController(); vcLeft.view = NSView(frame: NSRect(x: 0, y: 0, width: 240, height: 700))
        let vcCenter = NSViewController(); vcCenter.view = NSView(frame: NSRect(x: 0, y: 0, width: 1200, height: 700))
        let vcRight = NSViewController(); vcRight.view = NSView(frame: NSRect(x: 900, y: 0, width: 300, height: 700))
        overlayVC.addSplitViewItem(NSSplitViewItem(sidebarWithViewController: vcLeft))
        overlayVC.addSplitViewItem(NSSplitViewItem(viewController: vcCenter))
        overlayVC.addSplitViewItem(NSSplitViewItem(inspectorWithViewController: vcRight))
        _ = overlayVC.view
        overlaySplit.layoutSubtreeIfNeeded()
        #expect(overlaySplit.arrangedSubviews.count == 3)
        overlaySplit.arrangedSubviews[0].frame = NSRect(x: 0, y: 0, width: 240, height: 700)
        overlaySplit.arrangedSubviews[1].frame = NSRect(x: 0, y: 0, width: 1200, height: 700)
        overlaySplit.arrangedSubviews[2].frame = NSRect(x: 900, y: 0, width: 300, height: 700)
        #expect(overlaySplit.dividerIndex(at: NSPoint(x: 900, y: 350)) == 1)
        #expect(overlaySplit.dividerIndex(at: NSPoint(x: 1050, y: 350)) == nil)

        // Zero legacy NSVisualEffectView backdrops and zero bare zero-radius NSGlassEffectView inside hosted panes.
        let hostedPaneRoots = [
            splitController.sidebarHostingController.view,
            splitController.centerHostingController.view,
            splitController.inspectorHostingController.view,
        ]
        for paneRoot in hostedPaneRoots {
            #expect(collectAppKitViews(NSVisualEffectView.self, in: paneRoot).isEmpty)
            let bareZeroRadiusGlass = collectAppKitViews(NSView.self, in: paneRoot) { view in
                NSStringFromClass(type(of: view)).contains("NSGlassEffectView")
                    && (view.layer?.cornerRadius ?? -1) == 0
            }
            #expect(bareZeroRadiusGlass.isEmpty)
        }

        // Non-drag resize notifications must never corrupt widths to minThickness.
        #expect(!splitController.isInteractiveDragInFlight)
        let initialSavedLeft = app.leftSidebarWidth
        let initialSavedRight = app.rightInspectorWidth
        splitController.splitView.setPosition(200, ofDividerAt: 0)
        splitController.splitViewDidResizeSubviews(Notification(name: NSSplitView.didResizeSubviewsNotification, object: splitController.splitView))
        #expect(app.leftSidebarWidth == initialSavedLeft)
        #expect(app.rightInspectorWidth == initialSavedRight)
        #expect(defaults.object(forKey: "anulus.layout.leftSidebarWidth") == nil)

        // Genuine interactive divider drag updates and persists across restart without touching minimumThickness.
        splitController.beginSimulatedInteractiveDrag()
        splitController.splitView.setPosition(324, ofDividerAt: 0)
        splitController.splitView.setPosition(1360 - 412 - splitController.splitView.dividerThickness, ofDividerAt: 1)
        await pumpTestWindow(window)
        app.activeSessionId = nil
        await pumpTestWindow(window)
        splitController.endSimulatedInteractiveDrag()
        await pumpTestWindow(window)

        #expect(abs(app.leftSidebarWidth - 324) <= 2)
        #expect(abs(app.rightInspectorWidth - 412) <= 2)
        #expect(splitController.sidebarItem.minimumThickness == 200)
        #expect(splitController.inspectorItem.minimumThickness == 240)

        let restartedStore = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
            userDefaults: defaults
        )
        defer { restartedStore.shutdown() }
        #expect(abs(restartedStore.leftSidebarWidth - app.leftSidebarWidth) <= 0.5)
        #expect(abs(restartedStore.rightInspectorWidth - app.rightInspectorWidth) <= 0.5)

        // Continuous minWidth <-> maxWidth stepping + mirrored sidebar/inspector toggle button alignment & equal 36x36 proportions.
        let leftSteps: [CGFloat] = [200, 260, 360, 480, 310, 200]
        let rightSteps: [CGFloat] = [240, 280, 380, 520, 320, 240]
        let sidebarToggleButton = try #require(splitController.toolbarController.sidebarToggleButton)
        let inspectorToggleButton = try #require(splitController.toolbarController.inspectorToggleButton)
        let revealFinderButton = try #require(splitController.toolbarController.inspectorRevealFinderButton)
        for (l, r) in zip(leftSteps, rightSteps) {
            let maxLeft = min(l, 1360 - ChromeMetrics.centerMinWidth - r - 2)
            splitController.splitView.setPosition(max(200, maxLeft), ofDividerAt: 0)
            splitController.splitView.setPosition(1360 - r - splitController.splitView.dividerThickness, ofDividerAt: 1)
            await pumpTestWindow(window)

            let sidebarMaxX = splitController.splitView.arrangedSubviews[0].convert(
                splitController.splitView.arrangedSubviews[0].bounds, to: nil
            ).maxX
            let inspectorMinX = splitController.splitView.arrangedSubviews[2].convert(
                splitController.splitView.arrangedSubviews[2].bounds, to: nil
            ).minX
            let toggleRect = sidebarToggleButton.convert(sidebarToggleButton.bounds, to: nil)
            let inspectorToggleRect = inspectorToggleButton.convert(inspectorToggleButton.bounds, to: nil)
            let revealRect = revealFinderButton.convert(revealFinderButton.bounds, to: nil)
            if toggleRect.width > 0 && inspectorToggleRect.width > 0 {
                // Both sidebar toggle buttons retain identical 36x36pt proportions with zero pill shrinkage.
                #expect(abs(toggleRect.width - ChromeMetrics.toolbarButtonSize) <= 1.0)
                #expect(abs(toggleRect.height - ChromeMetrics.toolbarButtonSize) <= 1.0)
                #expect(abs(toggleRect.width - inspectorToggleRect.width) <= 0.5)
                #expect(abs(toggleRect.height - inspectorToggleRect.height) <= 0.5)
                // sidebar.left sits inside the left pane next to the divider; sidebar.right mirrors it inside the right pane.
                #expect(sidebarMaxX - toggleRect.maxX >= 4)
                #expect(inspectorToggleRect.minX >= inspectorMinX - 1)
                if let zoomButton = window.standardWindowButton(.zoomButton) {
                    let zoomRect = zoomButton.convert(zoomButton.bounds, to: nil)
                    #expect(toggleRect.minX - zoomRect.maxX >= ChromeMetrics.toolbarMinSeamClearance - 1)
                }
                if splitController.toolbarController.inspectorRevealFinderItem?.isHidden == false,
                   revealFinderButton.window != nil,
                   revealRect.width > 0 {
                    #expect(revealRect.minX > inspectorToggleRect.maxX)
                } else if splitController.toolbarController.isInspectorActionsCompact {
                    #expect(splitController.toolbarController.inspectorMoreActionsItem?.isHidden == false)
                }
            }
            if let titleField = findNativeTitlebarTextField(in: window, matching: window.title) {
                let rect = titleField.convert(titleField.bounds, to: nil)
                if rect.width > 0 {
                    #expect(rect.minX >= sidebarMaxX + 10)
                    #expect(rect.maxX <= inspectorMinX + 1)
                }
            }
            if let fileTitleView = splitController.toolbarController.inspectorFileTitleHostingView,
               let item = window.toolbar?.items.first(where: { $0.itemIdentifier == MainToolbarController.ItemID.inspectorFileTitle }),
               !item.isHidden {
                let rect = fileTitleView.convert(fileTitleView.bounds, to: nil)
                #expect(rect.minX >= inspectorMinX + ChromeMetrics.toolbarMinSeamClearance - 1)
            }
        }

        // Bidirectional collapse/reopen cycles stay synchronized, keep both toggle buttons visible,
        // keep native titlebar NSTextField clear of the collapsed sidebar toggle, and never trap toolbar focus.
        for _ in 0..<2 {
            app.leftSidebarVisible = false
            app.rightInspectorVisible = false
            await pumpTestWindow(window)
            #expect(splitController.sidebarItem.isCollapsed)
            #expect(splitController.inspectorItem.isCollapsed)
            #expect(splitController.toolbarController.sidebarToggleItem?.isHidden == false)
            #expect(splitController.toolbarController.inspectorToggleItem?.isHidden == false)
            #expect(splitController.toolbarController.inspectorRevealFinderItem?.isHidden == true)
            #expect(!windowController.focusGuard.isInToolbarOrTitlebar(window.firstResponder, of: window))

            if let collapsedTitleField = findNativeTitlebarTextField(in: window, matching: window.title) {
                let collapsedTitleRect = collapsedTitleField.convert(collapsedTitleField.bounds, to: nil)
                let collapsedToggleRect = sidebarToggleButton.convert(sidebarToggleButton.bounds, to: nil)
                let collapsedInspectorToggleRect = inspectorToggleButton.convert(inspectorToggleButton.bounds, to: nil)
                if collapsedTitleRect.width > 0 && collapsedToggleRect.width > 0 {
                    #expect(collapsedTitleRect.minX >= collapsedToggleRect.maxX + 4)
                    #expect(collapsedTitleRect.maxX <= collapsedInspectorToggleRect.minX + 1)
                }
            }

            app.leftSidebarVisible = true
            app.rightInspectorVisible = true
            await pumpTestWindow(window)
            #expect(!splitController.sidebarItem.isCollapsed)
            #expect(!splitController.inspectorItem.isCollapsed)
            #expect(splitController.toolbarController.inspectorRevealFinderItem?.isHidden == false)
            #expect(!windowController.focusGuard.isInToolbarOrTitlebar(window.firstResponder, of: window))
        }

        // Narrow 960x620 window with 200pt left sidebar converges dynamically with zero horizontal clipping.
        let narrowApp = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
            userDefaults: defaults
        )
        defer { narrowApp.shutdown() }
        narrowApp.isLoading = false
        narrowApp.leftSidebarWidth = ChromeMetrics.leftMinWidth
        let narrowController = mountMainWindowController(
            store: narrowApp,
            size: NSSize(width: ChromeMetrics.minWindowWidth, height: ChromeMetrics.minWindowHeight)
        )
        let narrowWindow = try #require(narrowController.window)
        defer { narrowController.teardown() }
        await pumpTestWindow(narrowWindow)
        await pumpTestWindow(narrowWindow)

        let narrowSplit = narrowController.splitController
        let splitW = narrowSplit.splitView.bounds.width
        let narrowLeftW = narrowSplit.splitView.arrangedSubviews[0].frame.width
        let narrowCenterView = narrowSplit.centerHostingController.view
        let effectiveCenterW = narrowCenterView.frame.width
            - narrowCenterView.safeAreaInsets.left
            - narrowCenterView.safeAreaInsets.right
        let narrowRightW = narrowSplit.splitView.arrangedSubviews[2].frame.width
        let sidebarWindowFrame = narrowSplit.splitView.arrangedSubviews[0].convert(
            narrowSplit.splitView.arrangedSubviews[0].bounds, to: nil
        )
        let inspectorWindowFrame = narrowSplit.splitView.arrangedSubviews[2].convert(
            narrowSplit.splitView.arrangedSubviews[2].bounds, to: nil
        )
        #expect(splitW <= 961)
        #expect(narrowLeftW >= ChromeMetrics.leftMinWidth - 1)
        #expect(effectiveCenterW >= ChromeMetrics.centerMinWidth - 2)
        #expect(narrowRightW >= ChromeMetrics.rightMinWidth - 1)
        #expect(sidebarWindowFrame.minX >= -1)
        #expect(inspectorWindowFrame.maxX <= splitW + 1)
        #expect(narrowLeftW + narrowRightW <= splitW - ChromeMetrics.centerMinWidth + 2)

        if let narrowToggleBtn = narrowSplit.toolbarController.sidebarToggleButton {
            let narrowToggleRect = narrowToggleBtn.convert(narrowToggleBtn.bounds, to: nil)
            if narrowToggleRect.width > 0 {
                #expect(sidebarWindowFrame.maxX - narrowToggleRect.maxX >= 4)
            }
        }
        #expect(narrowWindow.titleVisibility == .visible)
        if let narrowTitleField = findNativeTitlebarTextField(in: narrowWindow, matching: narrowWindow.title) {
            let narrowTitleRect = narrowTitleField.convert(narrowTitleField.bounds, to: nil)
            if narrowTitleRect.width > 0 {
                #expect(narrowTitleRect.minX >= sidebarWindowFrame.maxX + 8)
                #expect(narrowTitleRect.maxX <= inspectorWindowFrame.minX + 1)
            }
        }

        // Increased Contrast and accessibilityReduceTransparency both resolve to opaque 1pt fallbacks.
        for (contrast, reduce) in [(true, false), (false, true), (true, true)] {
            let fallback = ChromeSurfaceFallback(increasedContrast: contrast, reduceTransparency: reduce)
            #expect(fallback.prefersOpaqueSurface)
            #expect(fallback.borderWidth == 1.0)
            #expect(ChromeMetrics.hairlineWidth(increasedContrast: contrast, reduceTransparency: reduce) == 1.0)
            for dark in [false, true] {
                let fillColor = NSColor(ChromePalette.glassFallbackFill(dark: dark, increasedContrast: contrast, reduceTransparency: reduce))
                    .usingColorSpace(.sRGB)
                #expect((fillColor?.alphaComponent ?? 0) >= 0.99)
                let selBorder = NSColor(ChromePalette.selectionBorder(dark: dark, increasedContrast: contrast, reduceTransparency: reduce))
                    .usingColorSpace(.sRGB)
                #expect((selBorder?.alphaComponent ?? 0) > 0.2)
            }
        }
    }

    @Test("A5: Anulus.icon uses mutually exclusive fill-specializations, system-dark backdrop, and 3 closed-fill glass IconGroups")
    func anulusIconMultilayerLiquidGlassStructure() throws {
        let repoRoot = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { url, _ in
            url.deletingLastPathComponent()
        }
        let iconDir = repoRoot.appending(path: "apps/macos/Resources/AppIcon/Anulus.icon")
        let assetsDir = iconDir.appending(path: "Assets")
        #expect(!FileManager.default.fileExists(atPath: assetsDir.appending(path: "1-background.svg").path))

        let jsonData = try Data(contentsOf: iconDir.appending(path: "icon.json"))
        let root = try #require(try JSONSerialization.jsonObject(with: jsonData) as? [String: Any])

        // Apple Icon Composer/ictool ignores fill-specializations whenever "fill" coexists on the same object.
        #expect(root["fill"] == nil)
        let topSpecializations = try #require(root["fill-specializations"] as? [[String: Any]])
        let topDefaultEntries = topSpecializations.filter { $0["appearance"] == nil }
        #expect(topDefaultEntries.count == 1)
        let topDefaultEntry = try #require(topDefaultEntries.first)
        let fill = try #require(topDefaultEntry["value"] as? [String: Any])
        let stops = try #require(fill["linear-gradient"] as? [String])
        #expect(stops.count == 2)
        let orientation = try #require(fill["orientation"] as? [String: [String: Double]])
        #expect(orientation["start"]?["x"] == 0.5 && orientation["start"]?["y"] == 0.0)
        #expect(orientation["stop"]?["x"] == 0.5 && orientation["stop"]?["y"] == 1.0)
        #expect(topSpecializations.filter { ($0["appearance"] as? String) == "dark" && ($0["value"] as? String) == "system-dark" }.count == 1)

        let groups = try #require(root["groups"] as? [[String: Any]])
        #expect(groups.compactMap { $0["name"] as? String } == ["Beacon", "Core", "Rings"])
        for group in groups {
            #expect(group["specular"] as? Bool == true)
            let translucency = try #require(group["translucency"] as? [String: Any])
            #expect(translucency["enabled"] as? Bool == true)
            #expect(group["shadow"] is [String: Any])
            let layers = try #require(group["layers"] as? [[String: Any]])
            #expect(!layers.isEmpty)
            for layer in layers {
                #expect(layer["glass"] as? Bool == true)
                #expect(layer["fill"] == nil)
                let specs = try #require(layer["fill-specializations"] as? [[String: Any]])
                #expect(specs.filter { $0["appearance"] == nil && $0["value"] is [String: Any] }.count == 1)
                #expect(specs.filter { ($0["appearance"] as? String) == "dark" && $0["value"] is [String: Any] }.count == 1)
                let imageName = try #require(layer["image-name"] as? String)
                let svgURL = assetsDir.appending(path: imageName)
                #expect(FileManager.default.fileExists(atPath: svgURL.path))
                let svg = try String(contentsOf: svgURL, encoding: .utf8)
                #expect(!svg.contains("<rect"))
                #expect(!svg.contains("fill=\"none\""))
                #expect(!svg.contains("stroke="))
            }
        }
    }

    @Test("WindowCloseGuard only prompts confirmation when host reports running work")
    func closeGuardContract() {
        #expect(WindowCloseGuard.requiresConfirmation(hasRunningWork: true))
        #expect(!WindowCloseGuard.requiresConfirmation(hasRunningWork: false))
    }
    @Test("Spaced inspection arguments keep automation in the background")
    func spacedInspectionArguments() {
        for (flag, value) in [("--inspect-scene", "l2"), ("--inspect-popover", "history"), ("--inspect-window-size", "1280x800")] {
            #expect(InspectionWindowPolicy.resolve(
                arguments: ["Anulus", flag, value], environment: [:], isTestHost: false
            ) == .background)
        }
        let options = LaunchOptions.parse(
            arguments: ["Anulus", "--inspect-scene", "verify", "--inspect-window-size", "1280x800"],
            environment: [:]
        )
        #expect(options.inspectScene == .verify)
        #expect(options.windowSize == CGSize(width: 1280, height: 800))
    }

    @Test("Runtime paths resolve tilde and symlinks while rejecting executable directories")
    func runtimeLocatorResolvesAbsolutePaths() async throws {
        let root = URL(fileURLWithPath: (FileManager.default.temporaryDirectory.path as NSString).resolvingSymlinksInPath)
            .appending(path: "anulus-locator-\(UUID())")
        let checkout = root.appending(path: "repo")
        let bin = checkout.appending(path: "target/release")
        let skills = checkout.appending(path: "workflow/skills")
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: skills, withIntermediateDirectories: true)
        let cli = bin.appending(path: "anulus")
        try Data("#!/bin/sh\nexit 0\n".utf8).write(to: cli)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: cli.path)
        let app = bin.appending(path: "AnulusUI")
        try Data().write(to: app)
        let link = root.appending(path: "symlink")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: app)

        let explicit = try #require(RuntimeLocator.resolveMcpProgram(
            environment: ["ANULUS_CLI": "~/repo/target/release/anulus"],
            bundleURL: nil, executableURL: nil, homeDir: root.path
        ))
        #expect(explicit.hasPrefix("/"))
        #expect(try inode(of: explicit) == inode(of: cli.path))
        #expect(RuntimeLocator.resolveMcpProgram(
            environment: ["ANULUS_CLI": "~/repo/target/release"],
            bundleURL: nil, executableURL: nil, homeDir: root.path
        ) == nil)
        let throughLink = try #require(RuntimeLocator.resolveMcpProgram(
            environment: [:], bundleURL: nil, executableURL: link
        ))
        #expect(throughLink == explicit)
        #expect(RuntimeLocator.resolveSkillsRoot(
            environment: [:], bundleURL: nil, executableURL: link, homeDir: root.path
        ) == skills.resolvingSymlinksInPath().path)
        #expect(RuntimeLocator.resolveSkillsRoot(
            environment: ["ANULUS_SKILLS": "local-skills"], bundleURL: nil, executableURL: nil
        ) == URL(fileURLWithPath: "local-skills").standardizedFileURL.path)
        #expect(LaunchOptions.resolveDataDir(environment: ["ANULUS_DATA_DIR": "data-path"], homeDir: root.path)
                == URL(fileURLWithPath: "data-path").standardizedFileURL.path)

        let editor = bin.appending(path: "sample-editor")
        let output = root.appending(path: "editor.log")
        try Data("#!/bin/sh\nprintf '%s\\n%s' \"$PATH\" \"$2\" > \"$1\"\n".utf8).write(to: editor)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: editor.path)
        let source = root.appending(path: "source.txt")
        try Data("file".utf8).write(to: source)
        let inspector = FileInspectorStore()
        await inspector.openFile(at: source, line: nil, preferredMode: .source)
        #expect(!inspector.openCurrentExternally(externalEditor: ["missing-sample-editor"], pathEnv: bin.path))
        #expect(inspector.openCurrentExternally(externalEditor: ["sample-editor", output.path], pathEnv: bin.path))
        for _ in 0..<60 {
            if (try? String(contentsOf: output, encoding: .utf8))?.hasSuffix(source.path) == true { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let captured = try String(contentsOf: output, encoding: .utf8)
        #expect(captured.hasPrefix(bin.path + ":"))
        #expect(captured.hasSuffix("\n" + source.path))
        try FileManager.default.removeItem(at: output)
        #expect(inspector.openCurrentExternally(
            externalEditor: ["~/repo/target/release/sample-editor", output.path], pathEnv: bin.path, homeDir: root.path
        ))
        for _ in 0..<60 {
            if (try? String(contentsOf: output, encoding: .utf8))?.hasSuffix(source.path) == true { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let fromTilde = try String(contentsOf: output, encoding: .utf8)
        #expect(fromTilde.hasPrefix(bin.path + ":"))
        #expect(fromTilde.hasSuffix("\n" + source.path))
    }

    private func inode(of path: String) throws -> NSNumber? {
        try FileManager.default.attributesOfItem(atPath: path)[.systemFileNumber] as? NSNumber
    }

    @Test("Login PATH supports fish and non-POSIX fallback and retries after process-group timeouts")
    func loginShellProbeAndTimeoutRecovery() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-login-test-\(UUID())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let fish = root.appending(path: "fish")
        let fishFixture = """
        #!/bin/sh
        test "$1" = "-lc" || exit 1
        case "$2" in *'"$PATH"'*) ;; *) exit 2;; esac
        if read stray; then exit 3; fi
        export PATH="/test/fish:/usr/bin"
        exec /bin/sh -c "$2"
        """
        try Data(fishFixture.utf8).write(to: fish)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: fish.path)
        let zsh = root.appending(path: "zsh")
        let pidFile = root.appending(path: "child.pid")
        let zshFixture = """
        #!/bin/sh
        if test -f "$PROBE_PID_FILE"; then
          export PATH="/test/retry:/usr/bin"
          exec /bin/sh -c "$2"
        fi
        /bin/sleep 30 &
        printf '%s\\n' "$!" > "$PROBE_PID_FILE.tmp"
        mv "$PROBE_PID_FILE.tmp" "$PROBE_PID_FILE"
        trap 'wait; exit 0' TERM
        wait
        """
        try Data(zshFixture.utf8).write(to: zsh)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: zsh.path)

        let fishPath = await Task.detached(priority: .userInitiated) {
            LoginShellEnvironment.probePathSync(environment: ["SHELL": fish.path])
        }.value
        #expect(fishPath == "/test/fish:/usr/bin")
        let fallback = await Task.detached(priority: .userInitiated) {
            LoginShellEnvironment.probePathSync(environment: [
                "SHELL": "/bin/tcsh", "ZDOTDIR": root.path, "PATH": "/usr/bin:/bin"
            ])
        }.value
        #expect(fallback?.contains("/usr/bin") == true)

        let cache = LoginShellEnvironment.Cache {
            LoginShellEnvironment.probeSync(environment: ["SHELL": zsh.path, "PROBE_PID_FILE": pidFile.path])
        }
        let started = ContinuousClock.now
        #expect(await cache.snapshot().path == nil)
        #expect(ContinuousClock.now - started < .seconds(6))
        let pid = try #require(Int32(String(contentsOf: pidFile, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)))
        #expect(kill(pid, 0) == -1)
        #expect(await cache.snapshot().path == "/test/retry:/usr/bin")
        try FileManager.default.removeItem(at: zsh)
        #expect(await cache.snapshot().path == "/test/retry:/usr/bin")
    }

    @Test("Cold-start and settings errors localize precisely in both languages")
    func startupSettingsAndLocalizedErrors() async throws {
        let settings = SettingsStore(host: nil)
        #expect(!settings.canSave)
        #expect(await settings.save() == nil)
        #expect(settings.errorMessage == settings.unavailableMessage)
        #expect(settings.errorMessage?.isEmpty == false)

        let file = FileManager.default.temporaryDirectory.appending(path: "anulus-errors-\(UUID())")
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: file) }
        let config = file.appending(path: "config.toml")
        let options = LaunchOptions(configPath: config.path, dataDir: file.path, homeDir: file.path)
        let messages: [(String, String)] = [
            ("invalid host_id, mcp_program, skills_root or data_dir", "error.startup_config"),
            ("engine sample is no longer configured", "error.history_missing_engine"),
            ("engine sample is not configured", "error.history_missing_engine"),
            ("invalid protocol input: message exceeds 128 KiB limit", "error.message_too_long"),
            ("full inbox", "error.queue_full")
        ]
        for language in ["en", "zh-Hans"] {
            L10n.configure(language: language)
            for (input, key) in messages {
                let result = ErrorLocalizer.localizeRawHostError(input)
                #expect(result.message == L10n.string(key))
                #expect(result.message != key)
                #expect(!result.retryable)
            }
            #expect(SettingsValidation.localizeRawSettingsMessage("configuration file changed on disk")
                    == L10n.string("settings.error.disk_conflict"))
            #expect(SettingsValidation.localizeRawSettingsMessage("invalid proxy_toml") == L10n.string("settings.error.proxy_toml"))
        }
        L10n.resetConfigurationForTesting()

        let app = AppStore(launchOptions: options)
        await app.start()
        #expect(app.needsFirstLaunchSetup)
        #expect(app.configLoadError == nil)
        try Data("[broken".utf8).write(to: config)
        await app.start()
        #expect(!app.needsFirstLaunchSetup)
        #expect(app.configLoadError == L10n.string("error.startup_config"))
        await app.shutdown().value
    }

    @Test("ANL-INIT-01C: abbreviateHome and first-launch setup validation handle missing, empty, invalid, and symlink paths")
    func firstLaunchAbbreviateHomeAndValidation() async throws {
        defer { L10n.resetConfigurationForTesting() }
        L10n.configure(language: "zh-Hans")

        #expect(LaunchOptions.abbreviateHome("/sandbox/alice", homeDir: "/sandbox/alice") == "~")
        #expect(LaunchOptions.abbreviateHome("/sandbox/alice/", homeDir: "/sandbox/alice/") == "~")
        #expect(LaunchOptions.abbreviateHome("/sandbox/alice/.config/anulus/config.toml", homeDir: "/sandbox/alice/") == "~/.config/anulus/config.toml")
        #expect(LaunchOptions.abbreviateHome("/sandbox/alice2/work", homeDir: "/sandbox/alice") == "/sandbox/alice2/work")
        #expect(LaunchOptions.abbreviateHome("   ", homeDir: "/sandbox/alice") == "")
        #expect(LaunchOptions.abbreviateHome("/opt/anulus", homeDir: "/sandbox/alice") == "/opt/anulus")

        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-init-val-\(UUID())")
        let home = root.appending(path: "home")
        let dataDir = root.appending(path: "data")
        let config = home.appending(path: ".config/anulus/config.toml")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let resolvedHome = home.resolvingSymlinksInPath().path
        let rawConfigInResolvedHome = resolvedHome + "/.config/anulus/config.toml"
        #expect(LaunchOptions.abbreviateHome(rawConfigInResolvedHome, homeDir: home.path) == "~/.config/anulus/config.toml")

        let options = LaunchOptions(configPath: config.path, dataDir: dataDir.path, homeDir: home.path)
        let app = AppStore(launchOptions: options)
        await app.start()
        #expect(app.needsFirstLaunchSetup)
        #expect(app.configLoadError == nil)
        #expect(app.firstLaunchWorkspacePath == "~/anulus-workspace")

        // Empty / whitespace path displays inline error without writing config.
        await app.initializeMinimalConfiguration(level1Path: "   \t  ")
        #expect(app.needsFirstLaunchSetup)
        #expect(app.firstLaunchError == L10n.string("setup.error.generic"))
        #expect(!FileManager.default.fileExists(atPath: config.path))

        // Invalid path (parent is a regular file) keeps setup screen and displays inline error.
        let blockingFile = root.appending(path: "not-a-directory")
        try Data("x".utf8).write(to: blockingFile)
        await app.initializeMinimalConfiguration(level1Path: blockingFile.appending(path: "workspace").path)
        #expect(app.needsFirstLaunchSetup)
        #expect(app.firstLaunchError == L10n.string("setup.error.generic"))
        #expect(!FileManager.default.fileExists(atPath: config.path))

        // Editing the mounted TextField clears the inline error.
        let window = mountTestWindow(
            CenterPaneView(store: app)
                .environment(\.colorScheme, .light),
            size: NSSize(width: 900, height: 640)
        )
        defer { window.close() }
        await pumpTestWindow(window)
        if let field = collectAppKitViews(NSTextField.self, in: window.contentView)
            .first(where: { $0.isEditable }) {
            field.stringValue = "~/my-workspace"
            NotificationCenter.default.post(name: NSControl.textDidChangeNotification, object: field)
            await pumpTestWindow(window)
            #expect(app.firstLaunchError == nil)
        }
        await app.shutdown().value

        // Broken symlink must NOT enter first-launch setup; it must surface config error.
        let symlinkConfig = root.appending(path: "broken-link.toml")
        try FileManager.default.createSymbolicLink(
            atPath: symlinkConfig.path,
            withDestinationPath: root.appending(path: "does-not-exist.toml").path
        )
        let symlinkApp = AppStore(
            launchOptions: LaunchOptions(configPath: symlinkConfig.path, dataDir: dataDir.path, homeDir: home.path)
        )
        await symlinkApp.start()
        #expect(!symlinkApp.needsFirstLaunchSetup)
        #expect(symlinkApp.configLoadError == L10n.string("error.startup_config"))
        await symlinkApp.shutdown().value
    }

    @Test("ANL-INIT-01C: pre-existing config is never overwritten and reload recovers after repair")
    func firstLaunchExistingConfigNeverOverwrittenAndReloadRecovers() async throws {
        defer { L10n.resetConfigurationForTesting() }
        L10n.configure(language: "zh-Hans")

        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-init-exists-\(UUID())")
        let home = root.appending(path: "home")
        let dataDir = root.appending(path: "data")
        let workspace = root.appending(path: "workspace")
        let config = home.appending(path: ".config/anulus/config.toml")
        let tempValidConfig = root.appending(path: "valid-config.toml")
        try FileManager.default.createDirectory(at: config.deletingLastPathComponent(), withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: workspace, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let options = LaunchOptions(configPath: config.path, dataDir: dataDir.path, homeDir: home.path)
        let app = AppStore(launchOptions: options)
        let fallbackBinDir = try ensureMcpFallbackBinDir(in: root, homeDir: home.path)
        if let fallbackBinDir {
            app.loginEnvironment = { LoginShellEnvironment.Snapshot(path: fallbackBinDir.path, proxyEnvironment: [:]) }
        }
        await app.start()
        #expect(app.needsFirstLaunchSetup)
        #expect(app.configLoadError == nil)

        // Externally write broken TOML after entering setup.
        let originalBytes = Data("[broken\n".utf8)
        try originalBytes.write(to: config)

        await app.initializeMinimalConfiguration(level1Path: workspace.path)
        let afterBytes = try Data(contentsOf: config)
        #expect(afterBytes == originalBytes)
        #expect(!app.needsFirstLaunchSetup)
        #expect(app.firstLaunchError == nil)
        #expect(app.configLoadError == L10n.string("setup.error.already_exists"))

        // Repair the config file and reload; host should start cleanly.
        try initializeMinimalConfig(
            configPath: tempValidConfig.path,
            homeDir: home.path,
            level1Id: "root",
            level1Path: workspace.path
        )
        try Data(contentsOf: tempValidConfig).write(to: config, options: .atomic)
        await app.reloadConfiguration()
        #expect(!app.needsFirstLaunchSetup)
        #expect(app.configLoadError == nil)
        #expect(app.overview.workspaces.contains(where: { $0.id == "root" }))
        await app.shutdown().value
    }

    @Test("ANL-INIT-01C: end-to-end setup creates minimal config, starts host, and opens Settings Tools tab")
    func firstLaunchEndToEndInitializesStartsAndOpensToolsTab() async throws {
        defer { L10n.resetConfigurationForTesting() }
        L10n.configure(language: "zh-Hans")

        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-init-e2e-\(UUID())")
        let home = root.appending(path: "home")
        let dataDir = root.appending(path: "data")
        let workspace = root.appending(path: "workspace")
        let config = home.appending(path: ".config/anulus/config.toml")
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: dataDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let options = LaunchOptions(configPath: config.path, dataDir: dataDir.path, homeDir: home.path)
        let app = AppStore(launchOptions: options)
        let fallbackBinDir = try ensureMcpFallbackBinDir(in: root, homeDir: home.path)
        if let fallbackBinDir {
            app.loginEnvironment = { LoginShellEnvironment.Snapshot(path: fallbackBinDir.path, proxyEnvironment: [:]) }
        }
        await app.start()
        #expect(app.needsFirstLaunchSetup)
        #expect(app.configLoadError == nil)
        #expect(!FileManager.default.fileExists(atPath: config.path))

        await app.initializeMinimalConfiguration(level1Path: workspace.path)
        let toml = try String(contentsOf: config, encoding: .utf8)
        #expect(toml.contains("home_mode = \"native\""))
        #expect(toml.contains("[level1]"))
        #expect(toml.contains("id = \"root\""))
        var isDir: ObjCBool = false
        #expect(FileManager.default.fileExists(atPath: workspace.path, isDirectory: &isDir) && isDir.boolValue)

        #expect(!app.needsFirstLaunchSetup)
        #expect(app.firstLaunchError == nil)
        #expect(app.configLoadError == nil)
        #expect(app.overview.workspaces.contains(where: { $0.id == "root" }))
        #expect(app.settingsWindow != nil)
        #expect(app.settingsWindowController.isVisible)
        #expect(app.activeSettingsStore?.activeTab == .tools)

        // Switching an already-open Settings window back to .general and re-opening with initialTab: .tools syncs activeTab.
        app.activeSettingsStore?.activeTab = .general
        #expect(app.activeSettingsStore?.activeTab == .general)
        await app.openSettingsWindowAndPrepare(initialTab: .tools)
        #expect(app.activeSettingsStore?.activeTab == .tools)
        await app.shutdown().value
    }

    @Test("ANL-INIT-01C: first-launch setup renders cleanly in light and dark modes with 2x Retina captures")
    func firstLaunchSetupVisualCaptureLightAndDark() async throws {
        defer { L10n.resetConfigurationForTesting() }

        let size = NSSize(width: 960, height: 640)
        let cases: [(filename: String, language: String, scheme: AppColorSchemePreference)] = [
            ("first-launch-light@2x.png", "zh-Hans", .light),
            ("first-launch-dark@2x.png", "zh-Hans", .dark),
            ("first-launch-en-light@2x.png", "en", .light),
        ]

        let evidenceDir = ProcessInfo.processInfo.environment["ANULUS_EVIDENCE_DIR"]
            .flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0, isDirectory: true) }
        if let evidenceDir {
            try FileManager.default.createDirectory(at: evidenceDir, withIntermediateDirectories: true)
        }

        for entry in cases {
            L10n.configure(language: entry.language)
            let sampleHome = "/sandbox/example"
            let options = LaunchOptions(
                configPath: "\(sampleHome)/.config/anulus/config.toml",
                dataDir: "\(sampleHome)/Library/Application Support/Anulus",
                homeDir: sampleHome,
                colorScheme: entry.scheme,
                language: entry.language
            )
            let app = AppStore(launchOptions: options)
            app.isLoading = false
            app.needsFirstLaunchSetup = true
            app.configLoadError = nil
            app.firstLaunchWorkspacePath = "~/anulus-workspace"

            let window = mountTestWindow(
                CenterPaneView(store: app)
                    .frame(width: size.width, height: size.height)
                    .environment(\.colorScheme, entry.scheme == .dark ? .dark : .light),
                size: size
            )
            defer {
                window.close()
                app.shutdown()
            }
            window.appearance = NSAppearance(named: entry.scheme == .dark ? .darkAqua : .aqua)
            window.setContentSize(size)
            await pumpTestWindow(window)
            await pumpTestWindow(window)

            let view = try #require(window.contentView)
            let bounds = NSRect(origin: .zero, size: size)
            #expect(
                window.contentLayoutRect.size == size,
                "Unexpected content layout size for \(entry.filename): \(window.contentLayoutRect.size)"
            )
            #expect(
                view.bounds.width == size.width && view.bounds.height >= size.height && view.bounds.height <= size.height + 64,
                "Unexpected content view bounds for \(entry.filename): \(view.bounds.size)"
            )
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
            let cgImage = try #require(bitmap.cgImage)
            #expect(cgImage.width == Int(size.width * 2) && cgImage.height == Int(size.height * 2))
            assertRenderedBitmapNonBlank(cgImage)
            let pngData = try #require(bitmap.representation(using: .png, properties: [:]))
            #expect(pngData.count > 4_096)

            let recognized = try recognizeWindowText(
                cgImage,
                in: window,
                recognitionLanguages: entry.language == "zh-Hans" ? ["zh-Hans", "en-US"] : ["en-US"]
            )
            let joined = recognized.map(\.text).joined(separator: " ")
            #expect(
                joined.contains(L10n.string("setup.welcome.title")),
                "Missing welcome title in \(entry.filename): \(joined)"
            )
            #expect(
                joined.contains(L10n.string("setup.start")),
                "Missing start button in \(entry.filename): \(joined)"
            )

            if let evidenceDir {
                try pngData.write(to: evidenceDir.appending(path: entry.filename), options: .atomic)
            }
        }

        if let evidenceDir {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/shasum")
            process.arguments = ["-a", "256"] + cases.map(\.filename)
            process.currentDirectoryURL = evidenceDir
            let pipe = Pipe()
            process.standardOutput = pipe
            try process.run()
            let digestData = pipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            #expect(process.terminationStatus == 0)
            let manifest = String(decoding: digestData, as: UTF8.self)
            try manifest.write(to: evidenceDir.appending(path: "evidence.sha256"), atomically: true, encoding: .utf8)
        }
    }

    private func ensureMcpFallbackBinDir(in root: URL, homeDir: String) throws -> URL? {
        if RuntimeLocator.resolveMcpProgram(homeDir: homeDir) != nil {
            return nil
        }
        let binDir = root.appending(path: "bin")
        try FileManager.default.createDirectory(at: binDir, withIntermediateDirectories: true)
        let helper = binDir.appending(path: "anulus")
        try Data("#!/bin/sh\nexit 0\n".utf8).write(to: helper)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: helper.path)
        return binDir
    }

    @Test("Shutdown waits for a stale startup handle without publishing or closing it on the main thread")
    func shutdownRejectsLateStartup() async throws {
        let app = AppStore()
        let released = DispatchSemaphore(value: 0)
        defer { released.signal() }
        let host = LifecycleStubHost()
        app.hostOpener = { _, _ in
            host.markStartupEntered()
            _ = released.wait(timeout: .now() + 10)
            var overview = AppStore.emptyOverview
            overview.workspaces = [WorkspaceOverviewInfo(id: "workspace", path: "/tmp", role: .l2Interactive, parent: nil)]
            return (host, HostChoicesInfo(profiles: ["sample"], engines: []), overview, nil)
        }
        let start = Task { await app.start() }
        let deadline = ContinuousClock.now + .seconds(10)
        while !host.startupEntered && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(15))
        }
        try #require(host.startupEntered)
        let stop = app.shutdown()
        #expect(!app.isLoading)
        #expect(app.activeSessionId == nil)
        #expect(app.overview.sessions.isEmpty)
        released.signal()
        await stop.value
        await start.value
        #expect(host.closeCount == 1)
        #expect(!host.closedOnMain)
        #expect(app.overview.workspaces.isEmpty)
        #expect(app.choices.profiles.isEmpty)
        await app.start()
        #expect(host.closeCount == 1)
    }

    @Test("Configuration reload hot-reloads in place without closing host, interrupting work, or losing edits")
    func reloadHotReloadsWithoutInterruptingWorkOrEdits() async throws {
        let host = LifecycleStubHost()
        host.running = true
        host.nextReloadChoices = HostChoicesInfo(profiles: ["reloaded"], engines: ["mock"])
        let app = AppStore()
        app.loginEnvironment = {
            LoginShellEnvironment.Snapshot(path: "/reload/bin", proxyEnvironment: ["HTTP_PROXY": "http://reloaded.invalid"])
        }
        app.resolveInheritedProxy = { $0 }
        var overview = AppStore.emptyOverview
        overview.workspaces = [WorkspaceOverviewInfo(id: "workspace", path: "/tmp", role: .l2Interactive, parent: nil)]
        host.overviewValue = overview
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["sample"], engines: []), initialOverview: overview)
        app.globalErrorBanner = LocalizedSessionError(message: "stale", retryable: true)

        let url = FileManager.default.temporaryDirectory.appending(path: "anulus-reload-\(UUID())")
        try Data("original".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        await app.inspector.openFile(at: url, line: nil, preferredMode: .source)
        app.inspector.draftText = "unsaved"

        await app.reloadConfiguration()
        #expect(host.closeCount == 0)
        #expect(host.reloadCount == 1)
        #expect(host.proxyUpdates == [["HTTP_PROXY": "http://reloaded.invalid"]])
        #expect(app.inspector.draftText == "unsaved")
        #expect(app.overview.workspaces == overview.workspaces)
        #expect(app.choices.profiles == ["reloaded"])
        #expect(app.globalErrorBanner == nil)

        // When reload fails because an active workspace changed, state stays intact and banner shows localized error.
        host.reloadError = AnulusFfiError.Invalid(
            message: "workspace workspace has an active session, job, or directory lock and cannot be changed"
        )
        await app.reloadConfiguration()
        #expect(host.closeCount == 0)
        #expect(host.reloadCount == 2)
        #expect(app.inspector.draftText == "unsaved")
        #expect(app.choices.profiles == ["reloaded"])
        #expect(app.globalErrorBanner?.message == L10n.string("error.reload_active_workspace"))
        await app.shutdown().value
    }

    @Test("Startup and reload each send a fresh proxy snapshot without restarting the opened host")
    func startupAndReloadSendProxyEnvironment() async throws {
        let first = LifecycleStubHost()
        let app = AppStore()
        let inputs = OSAllocatedUnfairLock(initialState: [
            LoginShellEnvironment.Snapshot(path: "/first/bin", proxyEnvironment: ["HTTP_PROXY": "http://first.invalid"]),
            LoginShellEnvironment.Snapshot(path: "/second/bin", proxyEnvironment: ["HTTP_PROXY": "http://second.invalid"]),
        ])
        app.loginEnvironment = { inputs.withLock { $0.removeFirst() } }
        app.resolveInheritedProxy = { $0 }
        app.hostOpener = { _, _ in
            (first, HostChoicesInfo(profiles: [], engines: []), AppStore.emptyOverview, nil)
        }
        await app.start()
        #expect(first.proxyUpdates == [["HTTP_PROXY": "http://first.invalid"]])
        await app.reloadConfiguration()
        #expect(first.closeCount == 0)
        #expect(first.reloadCount == 1)
        #expect(first.proxyUpdates == [
            ["HTTP_PROXY": "http://first.invalid"],
            ["HTTP_PROXY": "http://second.invalid"],
        ])
        await app.shutdown().value
    }

    @Test("MainWindowController directly owns NSWindowDelegate and hides to menu bar without delegate hijacking")
    func mainWindowControllerDirectDelegateWithoutHijacking() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let app = AppStore()
        defer { app.shutdown() }
        let statusBar = StatusBarController(allowSystemStatusItem: false, applyActivationPolicy: { _ in })
        let delegate = AnulusAppDelegate(statusBarController: statusBar)
        delegate.bindStore(app)
        let controller = try #require(delegate.ensureMainWindowController())
        let window = try #require(controller.window)
        defer { controller.teardown() }

        #expect(window.delegate === controller)
        #expect(!(delegate as AnyObject is NSWindowDelegate))
        #expect(!controller.windowShouldClose(window))
        #expect(statusBar.state.isHiddenToMenuBar)
        #expect(statusBar.state.activationPolicy == .accessory)
    }

    @Test("Native new-session and diagnostics sheets retain explicit heights, visible forms, and no initial focus ring")
    func nativeSheetsPreserveHeightAndVisibleForm() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let app = AppStore()
        defer { app.shutdown() }
        app.isLoading = false
        let workspace = WorkspaceOverviewInfo(id: "workspace-app", path: "/tmp", role: .l2Interactive, parent: nil)
        var overview = AppStore.emptyOverview
        overview.workspaces = [workspace]
        overview.diagnostics = [
            "config.watch": "Fallback polling active",
            "mcp.transport": "Retrying local helper socket",
        ]
        app.choices = HostChoicesInfo(profiles: ["general"], engines: ["codex", "claude"])
        app.applyOverview(overview)

        let controller = mountMainWindowController(store: app, size: NSSize(width: 1200, height: 760))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)

        // 1. New Session native AppKit sheet.
        app.presentNewSessionSheet(for: workspace)
        let newSessionSheet = try await waitForNativeSheet(in: window)
        await pumpTestWindow(newSessionSheet)
        await pumpTestWindow(window)

        let hosting = try #require(newSessionSheet.contentViewController as? NSHostingController<AnyView>)
        #expect(hosting.sizingOptions == [])
        #expect(newSessionSheet.contentLayoutRect.width >= 420)
        #expect(newSessionSheet.contentLayoutRect.height >= 320)

        let contentView = try #require(newSessionSheet.contentView)
        contentView.layoutSubtreeIfNeeded()
        newSessionSheet.layoutIfNeeded()
        let formScrollView = try #require(findAppKitView(NSScrollView.self, in: contentView))
        let formRect = formScrollView.convert(formScrollView.bounds, to: nil)
        #expect(formRect.height >= 180, "Expected grouped form height >= 180pt, measured \(formRect.height)pt")
        if let documentView = formScrollView.documentView {
            #expect(
                documentView.bounds.height <= formScrollView.bounds.height + 1.0,
                "Expected grouped form to fit without scrolling: doc=\(documentView.bounds.height)pt scroll=\(formScrollView.bounds.height)pt"
            )
        }

        // Collect unique rendered button rects outside the grouped form (close in header; cancel & create in footer).
        var uniqueButtonRects: [NSRect] = []
        for view in contentView.subviews where !view.isHidden && view.alphaValue > 0.01 {
            if formScrollView.isDescendant(of: view) || view.isDescendant(of: formScrollView) {
                continue
            }
            let rect = view.convert(view.bounds, to: nil)
            guard rect.width > 0, rect.height > 0 else { continue }
            if !uniqueButtonRects.contains(where: { $0.equalTo(rect) }) {
                uniqueButtonRects.append(rect)
            }
        }
        let headerButtons = uniqueButtonRects.filter { $0.minY >= formRect.maxY - 1 }
        let footerButtons = uniqueButtonRects.filter { $0.maxY <= formRect.minY + 1 }
            .sorted { $0.minX < $1.minX }
        #expect(headerButtons.count == 1, "Expected 1 header close button, found \(headerButtons)")
        #expect(footerButtons.count == 2, "Expected 2 footer action buttons (cancel/create), found \(footerButtons)")
        if let closeRect = headerButtons.first, footerButtons.count == 2 {
            let cancelRect = footerButtons[0]
            let createRect = footerButtons[1]
            #expect(!cancelRect.intersects(createRect))
            #expect(!closeRect.intersects(cancelRect))
            #expect(!closeRect.intersects(createRect))
            #expect(!closeRect.intersects(formRect))
            #expect(!cancelRect.intersects(formRect))
            #expect(!createRect.intersects(formRect))
        }

        // Initial focus stays cleared (no focus ring on chrome controls or inputs).
        #expect(
            newSessionSheet.firstResponder == nil || newSessionSheet.firstResponder === newSessionSheet,
            "Unexpected initial firstResponder on newSessionSheet: \(String(describing: newSessionSheet.firstResponder))"
        )

        if let id = app.activeSheet?.id {
            app.dismissSheet(id: id)
        }
        try await waitForSheetDismissal(in: window, store: app)

        // 2. Diagnostics native AppKit sheet.
        app.openDiagnosticsSheet()
        let diagnosticsSheet = try await waitForNativeSheet(in: window)
        await pumpTestWindow(diagnosticsSheet)
        await pumpTestWindow(window)

        let diagHosting = try #require(diagnosticsSheet.contentViewController as? NSHostingController<AnyView>)
        #expect(diagHosting.sizingOptions == [])
        #expect(diagnosticsSheet.contentLayoutRect.width >= 540)
        #expect(diagnosticsSheet.contentLayoutRect.height >= 400)
        #expect(
            diagnosticsSheet.firstResponder == nil || diagnosticsSheet.firstResponder === diagnosticsSheet,
            "Unexpected initial firstResponder on diagnosticsSheet: \(String(describing: diagnosticsSheet.firstResponder))"
        )

        if let diagID = app.activeSheet?.id {
            app.dismissSheet(id: diagID)
        }
        try await waitForSheetDismissal(in: window, store: app)
    }

    @Test("Native window.title and window.subtitle synchronize across session states, roles, child sessions, and sidebar collapse")
    func nativeWindowTitleSubtitleSynchronization() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        func makeSession(
            id: String,
            label: String?,
            role: RoleInfo,
            parentId: String? = nil,
            taskId: String? = nil,
            state: SessionStateInfo,
            pendingApprovals: [UInt64] = [],
            waitingReply: Bool = false,
            exit: SessionExitInfo? = nil
        ) -> SessionOverviewInfo {
            SessionOverviewInfo(
                sessionId: id,
                label: label,
                title: nil,
                briefVersion: nil,
                role: role,
                workspace: "workspace-app",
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
                batchId: nil,
                waitingReply: waitingReply,
                protocol: ProtocolSessionOverviewInfo(
                    protocol: .acp,
                    state: state,
                    pendingApprovals: pendingApprovals,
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

        let runningMain = makeSession(id: "s-run", label: "主开发会话", role: .l2Interactive, state: .running)
        let approvalMain = makeSession(
            id: "s-approval",
            label: "审批确认会话",
            role: .l2Interactive,
            state: .awaitingApproval,
            pendingApprovals: [42]
        )
        let waitingMain = makeSession(
            id: "s-wait",
            label: "等待回复会话",
            role: .l2Interactive,
            state: .ready,
            waitingReply: true
        )
        let readyMain = makeSession(id: "s-ready", label: "空闲就绪会话", role: .l2Interactive, state: .ready)
        let exitedMain = makeSession(
            id: "s-exit",
            label: "已退出会话",
            role: .l2Interactive,
            state: .exited,
            exit: SessionExitInfo(exitCode: 0, signal: nil)
        )
        let verifyRunning = makeSession(
            id: "s-verify",
            label: nil,
            role: .verify,
            parentId: "s-run",
            taskId: "T-88",
            state: .awaitingApproval,
            pendingApprovals: [7]
        )
        let childRunning = makeSession(
            id: "s-child",
            label: nil,
            role: .l3,
            parentId: "s-run",
            taskId: "ANL-MAC-06C-Long-Title-Check",
            state: .running
        )

        var overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "workspace-app", path: "/tmp/ws", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [runningMain, approvalMain, waitingMain, readyMain, exitedMain, verifyRunning, childRunning],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        defer { app.shutdown() }
        app.isLoading = false

        let controller = mountMainWindowController(store: app, size: NSSize(width: 1280, height: 780))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)

        // No active session falls back to app.title with empty subtitle.
        #expect(window.titleVisibility == .visible)
        #expect(window.title == L10n.string("app.title"))
        #expect(window.subtitle.isEmpty)

        app.applyOverview(overview)
        await pumpTestWindow(window)

        // Running / approval / waitingReply / ready / exited / verify / child transitions.
        app.selectSession("s-run")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(runningMain, isChild: false))
        #expect(window.subtitle == L10n.string("status.running"))

        app.selectSession("s-approval")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(approvalMain, isChild: false))
        #expect(window.subtitle == L10n.string("status.approval"))

        app.selectSession("s-wait")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(waitingMain, isChild: false))
        #expect(window.subtitle == L10n.string("status.waiting_reply"))

        app.selectSession("s-ready")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(readyMain, isChild: false))
        #expect(window.subtitle.isEmpty)

        app.selectSession("s-exit")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(exitedMain, isChild: false))
        #expect(window.subtitle.isEmpty)

        app.selectSession("s-verify")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(verifyRunning, isChild: true))
        #expect(window.subtitle.isEmpty)

        // Child session shows return-to-parent button; native titlebar NSTextField must stay clear of it
        // in both expanded and left-collapsed layouts.
        app.selectSession("s-child")
        await pumpTestWindow(window)
        #expect(window.title == SidebarProjection.sessionDisplayName(childRunning, isChild: true))
        #expect(window.subtitle == L10n.string("status.running"))
        let returnButton = try #require(controller.splitController.toolbarController.returnParentButton)
        #expect(controller.splitController.toolbarController.returnParentItem?.isHidden == false)
        let titleFieldExpanded = try #require(findNativeTitlebarTextField(in: window, matching: window.title))
        let titleRectExpanded = titleFieldExpanded.convert(titleFieldExpanded.bounds, to: nil)
        let returnRectExpanded = returnButton.convert(returnButton.bounds, to: nil)
        let sidebarMaxX = controller.splitController.splitView.arrangedSubviews[0].convert(
            controller.splitController.splitView.arrangedSubviews[0].bounds, to: nil
        ).maxX
        #expect(titleRectExpanded.minX >= sidebarMaxX + 10)
        #expect(titleRectExpanded.maxX <= returnRectExpanded.minX + 1)

        app.leftSidebarVisible = false
        await pumpTestWindow(window)
        let sidebarToggle = try #require(controller.splitController.toolbarController.sidebarToggleButton)
        let titleFieldCollapsed = try #require(findNativeTitlebarTextField(in: window, matching: window.title))
        let titleRectCollapsed = titleFieldCollapsed.convert(titleFieldCollapsed.bounds, to: nil)
        let toggleRectCollapsed = sidebarToggle.convert(sidebarToggle.bounds, to: nil)
        let returnRectCollapsed = returnButton.convert(returnButton.bounds, to: nil)
        #expect(titleRectCollapsed.minX >= toggleRectCollapsed.maxX + 4)
        #expect(titleRectCollapsed.maxX <= returnRectCollapsed.minX + 1)

        // Live state update on the already-active session propagates to window.subtitle via ObservationBridge.
        let childCompleted = makeSession(
            id: "s-child",
            label: nil,
            role: .l3,
            parentId: "s-run",
            taskId: "ANL-MAC-06C-Long-Title-Check",
            state: .ready
        )
        overview.sessions = overview.sessions.map { $0.sessionId == "s-child" ? childCompleted : $0 }
        app.applyOverview(overview)
        await pumpTestWindow(window)
        #expect(window.subtitle.isEmpty)
    }

    @Test("A2: Active key window NSScrollPocket retains permanent non-hover soft blur when center pane is scrolled")
    func activeKeyWindowScrollPocketRetainsNonHoverSoftBlur() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let sessionInfo = SessionOverviewInfo(
            sessionId: "sess-pocket",
            label: "柔雾回归验证",
            title: nil,
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "workspace-app",
            cwd: "/tmp/ws",
            engine: "sample",
            model: "sample-v2",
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
                protocol: .acp,
                state: .running,
                pendingApprovals: [],
                pendingInboxCount: 0,
                queuedUserTurns: [],
                permissionMode: .interactive,
                accessMode: .write,
                permissionLocked: false,
                canSwitchPermissionLive: true,
                controls: SessionControlsInfo(
                    models: [],
                    thoughtLevels: [],
                    currentModelId: nil,
                    currentThoughtLevelId: nil,
                    modelConfigId: nil,
                    thoughtLevelConfigId: nil
                ),
                activeTurn: 1,
                capabilities: nil,
                engineSessionId: nil,
                exit: nil
            )
        )

        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "workspace-app", path: "/tmp/ws", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessionInfo],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp")
        )
        defer { app.shutdown() }
        app.isLoading = false
        app.applyOverview(overview)
        app.selectSession("sess-pocket")

        let sessionStore = try #require(app.activeSession)
        for turn in 1...24 {
            let turnID = UInt64(turn)
            sessionStore.applyEvent(.turnSubmitted(
                turnId: turnID,
                text: "Turn \(turn): Verify top scroll pocket soft blur remains permanently active under the titlebar without pointer hover.",
                origin: .user
            ))
            sessionStore.applyEvent(.turnStarted(turnId: turnID))
            sessionStore.applyEvent(.textDelta(
                turnId: turnID,
                itemId: turnID * 10,
                text: "Detailed response block \(turn).\n\nParagraph content ensuring the center pane ScrollView overflows vertically so scrolled messages pass beneath the unified titlebar pocket."
            ))
            sessionStore.applyEvent(.turnFinished(
                turnId: turnID,
                status: .completed,
                usage: nil,
                resolvedModel: "sample-v2"
            ))
        }

        let keyWindow = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 760),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        keyWindow.simulatesKeyWindow = true

        let controller = mountMainWindowController(
            store: app,
            size: NSSize(width: 1280, height: 760),
            customWindow: keyWindow
        )
        defer { controller.teardown() }
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: keyWindow)
        await pumpTestWindow(keyWindow)
        await pumpTestWindow(keyWindow)

        #expect(keyWindow.isKeyWindow)
        #expect(keyWindow.titleVisibility == .visible)
        #expect(keyWindow.titlebarAppearsTransparent == false)
        #expect(!controller.splitController.centerItem.allowsFullHeightLayout)
        for requested in [NSSize(width: 1360, height: 840), NSSize(width: 1040, height: 720)] {
            let rect = NSRect(origin: .zero, size: requested)
            #expect(keyWindow.constrainFrameRect(rect, to: keyWindow.screen ?? NSScreen.main) == rect)
        }

        // Scroll the center pane ScrollView into the middle so content is scrolled beneath the titlebar.
        let centerPaneView = controller.splitController.centerHostingController.view
        let centerScrollViews = collectAppKitViews(NSScrollView.self, in: centerPaneView)
            .filter { ($0.documentView?.bounds.height ?? 0) > $0.contentView.bounds.height + 100 }
        let primaryScrollView = try #require(
            centerScrollViews.max(by: {
                ($0.bounds.width * $0.bounds.height) < ($1.bounds.width * $1.bounds.height)
            })
        )
        let docHeight = primaryScrollView.documentView?.bounds.height ?? 0
        let visibleHeight = primaryScrollView.contentView.bounds.height
        #expect(docHeight > visibleHeight + 100)
        let scrollOffset: CGFloat = primaryScrollView.documentView?.isFlipped == true
            ? min(260, max(120, docHeight - visibleHeight - 60))
            : max(0, docHeight - visibleHeight - 260)
        primaryScrollView.contentView.scroll(to: NSPoint(x: 0, y: scrollOffset))
        primaryScrollView.reflectScrolledClipView(primaryScrollView.contentView)
        keyWindow.contentView?.layoutSubtreeIfNeeded()
        keyWindow.displayIfNeeded()
        await pumpTestWindow(keyWindow)
        keyWindow.displayIfNeeded()
        await pumpTestWindow(keyWindow)

        // Locate NSScrollPocket views overlapping the center pane and inspect their CABackdropLayer subtree.
        let sidebarMaxX = controller.splitController.splitView.arrangedSubviews[0].convert(
            controller.splitController.splitView.arrangedSubviews[0].bounds, to: nil
        ).maxX
        let inspectorMinX = controller.splitController.splitView.arrangedSubviews[2].convert(
            controller.splitController.splitView.arrangedSubviews[2].bounds, to: nil
        ).minX

        let centerPockets = collectAppKitViews(NSView.self, in: keyWindow.contentView?.superview) { view in
            guard NSStringFromClass(type(of: view)).contains("NSScrollPocket"),
                  !view.isHidden else {
                return false
            }
            let rect = view.convert(view.bounds, to: nil)
            return rect.width > 40 && rect.midX > sidebarMaxX && rect.midX < inspectorMinX
        }
        #expect(!centerPockets.isEmpty, "Expected visible center-pane NSScrollPocket")

        if shouldRequireLiveGpuBackdropBlur {
            let activeBackdropLayers = centerPockets.flatMap { pocket in
                collectActiveBlurBackdropLayers(in: pocket.layer)
            }
            #expect(
                !activeBackdropLayers.isEmpty,
                "Expected active key window center NSScrollPocket to retain non-zero CABackdropLayer opacity and blur filter without pointer hover"
            )
        }
    }

    @Test("A1: Stats and Settings windows use pure AppKit NSSplitViewController, unified tracking toolbar, responsive titles, zero focus rings, and permanent active NSScrollPocket soft blur")
    func statsAndSettingsNativeSplitShellAndActiveScrollPocketBlur() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        // 1. Run Statistics window native shell + active key window NSScrollPocket soft blur.
        let showcase = ShowcaseTestSupport.makeShowcaseStatsReport()
        let statsStore = StatsStore(host: nil)
        statsStore.seedOfflineShowcase(
            report: showcase.report,
            workspaces: showcase.workspaces,
            hosts: showcase.hosts
        )
        let statsKeyWindow = NonIntrusiveTestWindow(
            contentRect: NSRect(origin: .zero, size: StatsWindowController.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        statsKeyWindow.simulatesKeyWindow = true

        let statsController = StatsWindowController()
        defer { statsController.teardown() }
        statsController.present(
            store: statsStore,
            autoLoad: false,
            colorScheme: .light,
            customWindow: statsKeyWindow
        )
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: statsKeyWindow)
        await pumpTestWindow(statsKeyWindow)
        await pumpTestWindow(statsKeyWindow)

        let statsSplit = try #require(statsController.splitController)
        let statsToolbar = try #require(statsKeyWindow.toolbar)
        let statsFocusGuard = try #require(statsController.focusGuard)

        #expect(statsKeyWindow.contentViewController === statsSplit)
        #expect(statsKeyWindow.styleMask.contains([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]))
        #expect(statsKeyWindow.titlebarAppearsTransparent == false)
        #expect(statsKeyWindow.titlebarSeparatorStyle == .none)
        #expect(statsKeyWindow.toolbarStyle == .unified)
        #expect(statsKeyWindow.titleVisibility == .visible)
        #expect(statsToolbar.delegate === statsController.toolbarController)
        let statsSep = try #require(
            statsToolbar.items.first { $0.itemIdentifier == .sidebarTrackingSeparator } as? NSTrackingSeparatorToolbarItem
        )
        #expect(statsSep.dividerIndex == 0)

        #expect(statsSplit.sidebarItem.behavior == .sidebar)
        #expect(statsSplit.sidebarItem.minimumThickness == 168)
        #expect(statsSplit.sidebarItem.maximumThickness == 168)
        #expect(!statsSplit.sidebarItem.canCollapse)
        #expect(statsSplit.sidebarItem.allowsFullHeightLayout)
        #expect(statsSplit.sidebarItem.automaticallyAdjustsSafeAreaInsets)
        #expect(!statsSplit.detailItem.allowsFullHeightLayout)
        #expect(statsSplit.detailItem.automaticallyAdjustsSafeAreaInsets)
        #expect(statsSplit.sidebarHostingController.sizingOptions == [])
        #expect(statsSplit.detailHostingController.sizingOptions == [])
        #expect(collectAppKitViews(NSVisualEffectView.self, in: statsSplit.sidebarHostingController.view).isEmpty)
        #expect(collectAppKitViews(NSVisualEffectView.self, in: statsSplit.detailHostingController.view).isEmpty)

        // Responsive window.title, window.subtitle & zero focus ring across all 5 modules.
        for section in StatsSection.allCases {
            statsStore.selectedSection = section
            await pumpTestWindow(statsKeyWindow)
            #expect(statsKeyWindow.title == section.title)
            #expect(statsKeyWindow.subtitle == StatsWindowController.filterSubtitle(for: statsStore))
            #expect(!statsFocusGuard.isGuardedChromeControl(statsKeyWindow.firstResponder, of: statsKeyWindow))
        }

        // Scroll detail pane at minimum height (560pt) and assert active key window NSScrollPocket soft blur without hover.
        statsStore.selectedSection = .runs
        statsKeyWindow.setContentSize(StatsWindowController.minimumSize)
        await pumpTestWindow(statsKeyWindow)
        await pumpTestWindow(statsKeyWindow)

        let statsDetailScrollViews = collectAppKitViews(NSScrollView.self, in: statsSplit.detailHostingController.view)
            .filter { ($0.documentView?.bounds.height ?? 0) > $0.contentView.bounds.height + 40 }
        let statsScroll = try #require(
            statsDetailScrollViews.max(by: {
                ($0.bounds.width * $0.bounds.height) < ($1.bounds.width * $1.bounds.height)
            })
        )
        let statsDocH = statsScroll.documentView?.bounds.height ?? 0
        let statsVisH = statsScroll.contentView.bounds.height
        let statsTargetY: CGFloat = statsScroll.documentView?.isFlipped == true
            ? min(220, max(80, statsDocH - statsVisH - 20))
            : max(0, statsDocH - statsVisH - 220)
        statsScroll.contentView.scroll(to: NSPoint(x: 0, y: statsTargetY))
        statsScroll.reflectScrolledClipView(statsScroll.contentView)
        statsKeyWindow.contentView?.layoutSubtreeIfNeeded()
        statsKeyWindow.displayIfNeeded()
        await pumpTestWindow(statsKeyWindow)
        statsKeyWindow.displayIfNeeded()
        await pumpTestWindow(statsKeyWindow)

        let statsSidebarMaxX = statsSplit.splitView.arrangedSubviews[0].convert(
            statsSplit.splitView.arrangedSubviews[0].bounds, to: nil
        ).maxX
        let statsDetailPockets = collectAppKitViews(NSView.self, in: statsKeyWindow.contentView?.superview) { view in
            guard NSStringFromClass(type(of: view)).contains("NSScrollPocket"), !view.isHidden else { return false }
            let rect = view.convert(view.bounds, to: nil)
            return rect.width > 40 && rect.midX > statsSidebarMaxX
        }
        #expect(!statsDetailPockets.isEmpty, "Expected visible detail-pane NSScrollPocket in Stats window")
        if shouldRequireLiveGpuBackdropBlur {
            let statsActiveBlurLayers = statsDetailPockets.flatMap { collectActiveBlurBackdropLayers(in: $0.layer) }
            #expect(
                !statsActiveBlurLayers.isEmpty,
                "Expected active key Stats window NSScrollPocket to retain non-zero CABackdropLayer opacity and blur filter without hover"
            )
        }

        // 2. Settings window native shell + active key window NSScrollPocket soft blur.
        let settingsStore = SettingsStore(host: nil, pathEnv: nil)
        settingsStore.seedOfflineShowcase(
            tab: .general,
            settings: RuntimeSettingsInfo(
                confirmBeforeDispatch: true,
                skipAutoVerify: false,
                strictDirect: false,
                proxyToml: (1...18).map { "# line \($0)" }.joined(separator: "\n"),
                externalEditor: ["zed", "--wait"]
            ),
            workspaces: WorkspacesConfigInfo(
                level1: WorkspaceConfigEntryInfo(id: "global", path: "~/global"),
                level2: [WorkspaceConfigEntryInfo(id: "ws-app", path: "~/ws-app")],
                level3: [ExecutionWorkspaceConfigEntryInfo(id: "ws-app/code", path: "~/ws-app-code", level2: "ws-app")]
            ),
            engines: [],
            profiles: [
                ProfileConfigEntryInfo(id: "general", candidates: [], description: nil),
            ],
            discovered: [],
            probeState: .idle
        )
        let settingsKeyWindow = NonIntrusiveTestWindow(
            contentRect: NSRect(origin: .zero, size: SettingsWindowController.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        settingsKeyWindow.simulatesKeyWindow = true

        let settingsController = SettingsWindowController()
        defer { settingsController.teardown() }
        settingsController.present(
            store: settingsStore,
            autoLoad: false,
            colorScheme: .light,
            customWindow: settingsKeyWindow,
            onReloadConfig: {},
            onSaved: { _, _, _ in }
        )
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: settingsKeyWindow)
        await pumpTestWindow(settingsKeyWindow)
        await pumpTestWindow(settingsKeyWindow)

        let settingsSplit = try #require(settingsController.splitController)
        let settingsToolbar = try #require(settingsKeyWindow.toolbar)
        let settingsFocusGuard = try #require(settingsController.focusGuard)

        #expect(settingsKeyWindow.contentViewController === settingsSplit)
        #expect(settingsKeyWindow.styleMask.contains([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]))
        #expect(settingsKeyWindow.titlebarAppearsTransparent == false)
        #expect(settingsKeyWindow.titlebarSeparatorStyle == .none)
        #expect(settingsKeyWindow.toolbarStyle == .unified)
        #expect(settingsKeyWindow.titleVisibility == .visible)
        #expect(settingsKeyWindow.minSize.width == SettingsWindowController.minimumSize.width)
        #expect(settingsKeyWindow.minSize.height <= SettingsWindowController.minimumSize.height)
        #expect(settingsKeyWindow.minSize.height >= SettingsWindowController.minimumSize.height - 80)

        let settingsSep = try #require(
            settingsToolbar.items.first { $0.itemIdentifier == .sidebarTrackingSeparator } as? NSTrackingSeparatorToolbarItem
        )
        #expect(settingsSep.dividerIndex == 0)

        #expect(settingsSplit.sidebarItem.behavior == .sidebar)
        #expect(settingsSplit.sidebarItem.minimumThickness == 160)
        #expect(settingsSplit.sidebarItem.maximumThickness == 160)
        #expect(!settingsSplit.sidebarItem.canCollapse)
        #expect(settingsSplit.sidebarItem.allowsFullHeightLayout)
        #expect(settingsSplit.sidebarItem.automaticallyAdjustsSafeAreaInsets)
        #expect(!settingsSplit.detailItem.allowsFullHeightLayout)
        #expect(settingsSplit.detailItem.automaticallyAdjustsSafeAreaInsets)
        #expect(settingsSplit.sidebarHostingController.sizingOptions == [])
        #expect(settingsSplit.detailHostingController.sizingOptions == [])
        #expect(collectAppKitViews(NSVisualEffectView.self, in: settingsSplit.sidebarHostingController.view).isEmpty)
        #expect(collectAppKitViews(NSVisualEffectView.self, in: settingsSplit.detailHostingController.view).isEmpty)
        #expect(settingsStore.skipAutoVerify == false)
        let generalSwitches = collectAppKitViews(NSSwitch.self, in: settingsSplit.detailHostingController.view)
        #expect(
            generalSwitches.count == 3,
            "Expected 3 policy switches (confirm dispatch, skip auto-verify, strict direct) in Settings General tab, found \(generalSwitches.count)"
        )

        // Responsive window.title & zero focus ring across all 4 Settings tabs.
        for tab in SettingsTab.allCases {
            settingsStore.activeTab = tab
            await pumpTestWindow(settingsKeyWindow)
            #expect(settingsKeyWindow.title == tab.title)
            #expect(!settingsFocusGuard.isGuardedChromeControl(settingsKeyWindow.firstResponder, of: settingsKeyWindow))
        }

        // Accessibility high-contrast and reduce-transparency override propagation.
        settingsController.applyAppearance(.dark, increasedContrastOverride: true, reduceTransparencyOverride: true)
        #expect(settingsController.increasedContrastOverride)
        #expect(settingsController.reduceTransparencyOverride)
        #expect(settingsKeyWindow.appearance == NSAppearance(named: .accessibilityHighContrastDarkAqua))
        settingsController.applyAppearance(.light, increasedContrastOverride: false, reduceTransparencyOverride: false)
        #expect(!settingsController.increasedContrastOverride)
        #expect(!settingsController.reduceTransparencyOverride)
        #expect(settingsKeyWindow.appearance?.name == .aqua)

        // Scroll General tab at minimum height (520pt) and assert active key window NSScrollPocket soft blur without hover.
        settingsStore.activeTab = .general
        settingsKeyWindow.setContentSize(SettingsWindowController.minimumSize)
        await pumpTestWindow(settingsKeyWindow)
        await pumpTestWindow(settingsKeyWindow)

        let settingsScrollViews = collectAppKitViews(NSScrollView.self, in: settingsSplit.detailHostingController.view)
            .filter { ($0.documentView?.bounds.height ?? 0) > $0.contentView.bounds.height + 20 }
        let settingsScroll = try #require(
            settingsScrollViews.max(by: {
                ($0.bounds.width * $0.bounds.height) < ($1.bounds.width * $1.bounds.height)
            })
        )
        let setDocH = settingsScroll.documentView?.bounds.height ?? 0
        let setVisH = settingsScroll.contentView.bounds.height
        let setTargetY: CGFloat = settingsScroll.documentView?.isFlipped == true
            ? min(160, max(40, setDocH - setVisH - 10))
            : max(0, setDocH - setVisH - 160)
        settingsScroll.contentView.scroll(to: NSPoint(x: 0, y: setTargetY))
        settingsScroll.reflectScrolledClipView(settingsScroll.contentView)
        settingsKeyWindow.contentView?.layoutSubtreeIfNeeded()
        settingsKeyWindow.displayIfNeeded()
        await pumpTestWindow(settingsKeyWindow)
        settingsKeyWindow.displayIfNeeded()
        await pumpTestWindow(settingsKeyWindow)

        let settingsSidebarMaxX = settingsSplit.splitView.arrangedSubviews[0].convert(
            settingsSplit.splitView.arrangedSubviews[0].bounds, to: nil
        ).maxX
        let settingsDetailPockets = collectAppKitViews(NSView.self, in: settingsKeyWindow.contentView?.superview) { view in
            guard NSStringFromClass(type(of: view)).contains("NSScrollPocket"), !view.isHidden else { return false }
            let rect = view.convert(view.bounds, to: nil)
            return rect.width > 40 && rect.midX > settingsSidebarMaxX
        }
        #expect(!settingsDetailPockets.isEmpty, "Expected visible detail-pane NSScrollPocket in Settings window")
        if shouldRequireLiveGpuBackdropBlur {
            let settingsActiveBlurLayers = settingsDetailPockets.flatMap { collectActiveBlurBackdropLayers(in: $0.layer) }
            #expect(
                !settingsActiveBlurLayers.isEmpty,
                "Expected active key Settings window NSScrollPocket to retain non-zero CABackdropLayer opacity and blur filter without hover"
            )
        }
    }

    private var shouldRequireLiveGpuBackdropBlur: Bool {
        ProcessInfo.processInfo.environment["CI"] == nil
            && !NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency
    }

    private func findNativeTitlebarTextField(in window: NSWindow, matching text: String) -> NSTextField? {
        guard let root = window.contentView?.superview else { return nil }
        let titlebarContainer = findViewByClassName(containing: "NSTitlebarContainerView", in: root) ?? root
        return collectAppKitViews(NSTextField.self, in: titlebarContainer) { field in
            !field.isHidden && field.alphaValue > 0.01 && field.stringValue == text
        }.first
    }

    private func collectActiveBlurBackdropLayers(in root: CALayer?) -> [CALayer] {
        guard let root else { return [] }
        var matches: [CALayer] = []

        func walk(_ layer: CALayer, effectiveOpacity: Float) {
            guard !layer.isHidden else { return }
            let combinedOpacity = effectiveOpacity * layer.opacity
            if combinedOpacity <= 0.01 { return }

            let className = NSStringFromClass(type(of: layer))
            if className.contains("CABackdropLayer"), let filters = layer.filters, !filters.isEmpty {
                let hasPositiveBlur = filters.contains { filter in
                    let obj = filter as AnyObject
                    let description = String(describing: obj).lowercased()
                    guard description.contains("blur") else { return false }
                    if let radius = obj.value(forKey: "inputRadius") as? NSNumber {
                        return radius.doubleValue > 0.01
                    }
                    return true
                }
                if hasPositiveBlur {
                    matches.append(layer)
                }
            }
            for sublayer in layer.sublayers ?? [] {
                walk(sublayer, effectiveOpacity: combinedOpacity)
            }
        }

        walk(root, effectiveOpacity: 1.0)
        return matches
    }

    private func waitForSheetDismissal(in window: NSWindow, store: AppStore) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while ContinuousClock.now < deadline {
            if window.attachedSheet == nil && store.activeSheet == nil && store.dismissingSheet == nil {
                return
            }
            try await Task.sleep(for: .milliseconds(15))
        }
        Issue.record("Timed out waiting for sheet dismissal")
    }
}

private final class LifecycleStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var closed = 0
    private var reloads = 0
    private var proxies: [[String: String]] = []
    private var _overview: HostOverviewInfo = AppStore.emptyOverview
    private var _reloadChoices: HostChoicesInfo = HostChoicesInfo(profiles: [], engines: [])
    private var _reloadError: Error?
    var proxyUpdates: [[String: String]] { lock.withLock { proxies } }
    var reloadCount: Int { lock.withLock { reloads } }
    var overviewValue: HostOverviewInfo {
        get { lock.withLock { _overview } }
        set { lock.withLock { _overview = newValue } }
    }
    var nextReloadChoices: HostChoicesInfo {
        get { lock.withLock { _reloadChoices } }
        set { lock.withLock { _reloadChoices = newValue } }
    }
    var reloadError: Error? {
        get { lock.withLock { _reloadError } }
        set { lock.withLock { _reloadError = newValue } }
    }

    override func setInheritedProxyEnv(env: [String: String]) throws {
        lock.withLock { proxies.append(env) }
    }

    override func reloadConfig() throws -> HostChoicesInfo {
        let error: Error? = lock.withLock {
            reloads += 1
            return _reloadError
        }
        if let error { throw error }
        return lock.withLock { _reloadChoices }
    }

    private var mainThread = false
    private var hasWork = false
    private var enteredStartup = false

    var startupEntered: Bool { lock.withLock { enteredStartup } }
    func markStartupEntered() { lock.withLock { enteredStartup = true } }

    override init() { super.init() }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init() for this stub")
    }

    var closeCount: Int { lock.withLock { closed } }
    var closedOnMain: Bool { lock.withLock { mainThread } }
    var running: Bool {
        get { lock.withLock { hasWork } }
        set { lock.withLock { hasWork = newValue } }
    }

    override func hasRunningWork() -> Bool { running }
    override func overview() throws -> HostOverviewInfo { lock.withLock { _overview } }
    override func closeHost() {
        lock.withLock {
            closed += 1
            mainThread = Thread.isMainThread
        }
    }
}
