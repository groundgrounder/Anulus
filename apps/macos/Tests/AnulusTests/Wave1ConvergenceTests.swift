import AnulusCore
import AppKit
import Foundation
import Testing
import os
@testable import AnulusUI

@Suite("Wave 1 Convergence Regressions (M-01, M-02, M-05, M-08, M-09)")
@MainActor
struct Wave1ConvergenceTests {
    // MARK: - M-02: ChromeFocusGuard & WorkspaceFileOutlineView

    @Test("M-02: ChromeFocusGuard preserves WorkspaceFileOutlineView focus across RunLoop ticks and snapshots keyboard navigation synchronously")
    func chromeFocusGuardPreservesOutlineViewAndSnapshotsKeyboardNavigation() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 640, height: 420),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }

        let root = NSView(frame: NSRect(x: 0, y: 0, width: 640, height: 420))
        let scrollView = NSScrollView(frame: NSRect(x: 0, y: 0, width: 260, height: 320))
        let outlineView = WorkspaceFileOutlineView(frame: scrollView.bounds)
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("name"))
        outlineView.addTableColumn(column)
        outlineView.outlineTableColumn = column
        scrollView.documentView = outlineView

        let tableView = NSTableView(frame: NSRect(x: 280, y: 0, width: 140, height: 120))
        let browser = NSBrowser(frame: NSRect(x: 280, y: 140, width: 140, height: 120))
        let button = NSButton(title: "Chrome", target: nil, action: nil)
        button.frame = NSRect(x: 440, y: 20, width: 100, height: 32)

        for view in [scrollView, tableView, browser, button] {
            root.addSubview(view)
        }
        window.contentView = root
        TestWindowSupport.present(window)

        var simulatedEvent: NSEvent?
        let focusGuard = ChromeFocusGuard(window: window, mode: .mainWindow) { simulatedEvent }
        defer { _ = focusGuard }

        // Navigable collection views must never be classified as guarded chrome controls.
        #expect(!focusGuard.isGuardedNonTextControl(outlineView))
        #expect(!focusGuard.isGuardedChromeControl(outlineView, of: window))
        #expect(!focusGuard.isGuardedNonTextControl(tableView))
        #expect(!focusGuard.isGuardedNonTextControl(browser))
        #expect(focusGuard.isGuardedNonTextControl(button))

        // Focusing WorkspaceFileOutlineView via pointer click (no keyboard event) must remain firstResponder across RunLoop ticks.
        simulatedEvent = nil
        #expect(window.makeFirstResponder(outlineView))
        try await Task.sleep(for: .milliseconds(50))
        #expect(window.firstResponder === outlineView)

        // Clicking a chrome NSButton still drops focus back to the previous non-chrome responder (outlineView).
        simulatedEvent = nil
        #expect(window.makeFirstResponder(button))
        try await Task.sleep(for: .milliseconds(50))
        #expect(window.firstResponder === outlineView)

        // Synchronous event snapshot: keyboard navigation followed immediately by .mouseMoved
        // before the next RunLoop tick must still preserve focus on the button.
        let navKeys: [(UInt16, NSEvent.ModifierFlags, String)] = [
            (48, [], "\t"),
            (123, [], ""),
            (124, [], ""),
            (125, [], ""),
            (126, [], ""),
            (49, [], " "),
            (36, [], "\r"),
            (3, [.control], "f"),
        ]
        for (keyCode, modifiers, chars) in navKeys {
            _ = window.makeFirstResponder(nil)
            try await Task.sleep(for: .milliseconds(15))
            simulatedEvent = NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber,
                context: nil,
                characters: chars,
                charactersIgnoringModifiers: chars,
                isARepeat: false,
                keyCode: keyCode
            )
            #expect(window.makeFirstResponder(button))
            // Overwrite currentEvent with .mouseMoved before the async tick runs.
            simulatedEvent = NSEvent.mouseEvent(
                with: .mouseMoved,
                location: NSPoint(x: 10, y: 10),
                modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: window.windowNumber,
                context: nil,
                eventNumber: 0,
                clickCount: 0,
                pressure: 0
            )
            try await Task.sleep(for: .milliseconds(45))
            #expect(
                window.firstResponder === button,
                "Expected keyCode \(keyCode) (modifiers: \(modifiers.rawValue)) to retain focus despite subsequent .mouseMoved"
            )
        }
    }

    // MARK: - M-05: Narrow Inspector Toolbar Overflow & Hysteresis

    @Test("M-05: Right toolbar converges into native overflow menu at 240pt with hysteresis and >= 8pt seam clearance across 240<->340pt")
    func rightInspectorToolbarNarrowOverflowHysteresisAndSeamClearance() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "zh-Hans")
        defer { L10n.resetConfigurationForTesting() }

        let tempRoot = FileManager.default.temporaryDirectory
            .appending(path: "anulus-toolbar-m05-\(UUID().uuidString)", directoryHint: .isDirectory)
        let subDir = tempRoot.appending(path: "docs", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: subDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempRoot) }

        let markdownFile = subDir.appending(path: "architecture-guide.md")
        try "# Guide\n\nNarrow inspector overflow check.\n".write(
            to: markdownFile,
            atomically: true,
            encoding: .utf8
        )

        let suite = "anulus.toolbar.m05.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let app = AppStore(
            launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"),
            userDefaults: defaults
        )
        defer { app.shutdown() }
        app.isLoading = false

        var revealedURLs: [URL] = []
        app.revealInFinderHandler = { url in
            revealedURLs.append(url)
        }

        app.inspector.browseWorkspace(path: tempRoot.path, displayName: "workspace-app", switchToFiles: false)
        await app.inspector.openFile(at: markdownFile, line: nil, preferredMode: .preview)

        let controller = mountMainWindowController(store: app, size: NSSize(width: 1360, height: 840))
        let window = try #require(controller.window)
        defer { controller.teardown() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let split = controller.splitController
        let toolbar = split.toolbarController

        // All 5 file actions active (toggle, back, mode, reveal, external) at default 368pt -> expanded mode.
        #expect(app.inspector.showsBackButton)
        #expect(app.inspector.canTogglePreviewAndSource)
        #expect(app.inspector.toolbarDocumentTitle == "architecture-guide.md")
        #expect(!toolbar.isInspectorActionsCompact)
        #expect(toolbar.inspectorRevealFinderItem?.isHidden == false)
        #expect(toolbar.inspectorExternalOpenItem?.isHidden == false)
        #expect(toolbar.inspectorMoreActionsItem?.isHidden == true)
        #expect(toolbar.inspectorFileTitleItem?.isHidden == false)

        // Reserved width in compact mode must stay strictly within rightMinWidth (240pt).
        let compactReserved = MainToolbarController.inspectorToolbarReservedWidth(
            showsBack: true,
            showsModeToggle: true,
            hasOpenDocument: true,
            hasRevealTarget: true,
            compactActions: true
        )
        #expect(compactReserved <= ChromeMetrics.rightMinWidth)

        // Drive inspector to 240pt minimum width -> compact overflow menu replaces reveal + external.
        split.splitView.setPosition(
            1360 - ChromeMetrics.rightMinWidth - split.splitView.dividerThickness,
            ofDividerAt: 1
        )
        toolbar.syncItems(inspectorWidth: ChromeMetrics.rightMinWidth)
        await pumpTestWindow(window)

        #expect(toolbar.isInspectorActionsCompact)
        #expect(toolbar.inspectorRevealFinderItem?.isHidden == true)
        #expect(toolbar.inspectorExternalOpenItem?.isHidden == true)
        #expect(toolbar.inspectorMoreActionsItem?.isHidden == false)
        #expect(toolbar.inspectorFileTitleItem?.isHidden == true)

        let moreItem = try #require(toolbar.inspectorMoreActionsItem)
        #expect(moreItem.isBordered)
        #expect(!moreItem.isNavigational)
        #expect(moreItem.menu.items.count == 2)
        #expect(moreItem.menu.items[0].title == L10n.string("inspector.menu.reveal_in_finder"))
        #expect(moreItem.menu.items[1].title == L10n.string("inspector.menu.open_external"))

        // Triggering the overflow menu's Reveal action executes the existing reveal handler.
        let revealMenuItem = moreItem.menu.items[0]
        if let action = revealMenuItem.action {
            _ = NSApp.sendAction(action, to: revealMenuItem.target, from: revealMenuItem)
        }
        #expect(revealedURLs.last?.standardizedFileURL == markdownFile.standardizedFileURL)

        // Verify mounted controls stay inside the 240pt inspector bounds with zero overflow.
        let inspectorRect = split.splitView.arrangedSubviews[2].convert(
            split.splitView.arrangedSubviews[2].bounds,
            to: nil
        )
        let visibleButtons: [NSView] = [
            toolbar.inspectorToggleButton,
            toolbar.inspectorBackButton,
            toolbar.inspectorModeToggleButton,
        ].compactMap { $0 }
        for btn in visibleButtons {
            let rect = btn.convert(btn.bounds, to: nil)
            if rect.width > 0 {
                #expect(rect.minX >= inspectorRect.minX - 1)
                #expect(rect.maxX <= inspectorRect.maxX + 1)
            }
        }

        // Hysteresis check across 240 <-> 340pt: enter compact below 288pt, exit only at >= 304pt.
        let compactSweep: [(CGFloat, Bool)] = [
            (340, false),
            (304, false),
            (296, false),
            (288, false),
            (287, true),
            (240, true),
            (287, true),
            (288, true),
            (296, true),
            (303, true),
            (304, false),
            (296, false),
            (288, false),
            (287, true),
            (340, false),
        ]
        for (width, expectedCompact) in compactSweep {
            toolbar.syncItems(inspectorWidth: width)
            #expect(
                toolbar.isInspectorActionsCompact == expectedCompact,
                "Expected compact=\(expectedCompact) at width \(width)pt"
            )
            #expect(toolbar.inspectorMoreActionsItem?.isHidden == !expectedCompact)
            #expect(toolbar.inspectorRevealFinderItem?.isHidden == expectedCompact)
            #expect(toolbar.inspectorExternalOpenItem?.isHidden == expectedCompact)
        }

        // File title visibility hysteresis (show >= 56pt budget, hide < 48pt budget) with >= 8pt seam clearance.
        let fullReserved = MainToolbarController.inspectorToolbarReservedWidth(
            showsBack: true,
            showsModeToggle: true,
            hasOpenDocument: true,
            hasRevealTarget: true,
            compactActions: false
        )
        let titleSweep: [(CGFloat, Bool)] = [
            (fullReserved + 60, true),  // budget 60 >= 56 -> show
            (fullReserved + 52, true),  // budget 52 >= 48 -> stay shown
            (fullReserved + 48, true),  // budget 48 >= 48 -> stay shown
            (fullReserved + 47, false), // budget 47 < 48 -> hide
            (fullReserved + 48, false), // budget 48 < 56 -> stay hidden (hysteresis)
            (fullReserved + 55, false), // budget 55 < 56 -> stay hidden (hysteresis)
            (fullReserved + 56, true),  // budget 56 >= 56 -> show again
        ]
        for (width, expectedVisible) in titleSweep {
            toolbar.syncItems(inspectorWidth: width)
            #expect(
                toolbar.isInspectorFileTitleVisible == expectedVisible,
                "Expected fileTitleVisible=\(expectedVisible) at width \(width)pt (budget \(width - fullReserved)pt)"
            )
            #expect(toolbar.inspectorFileTitleItem?.isHidden == !expectedVisible)
        }

        // Verify actual mounted title view maintains >= 8pt seam clearance at wide width.
        split.splitView.setPosition(1360 - 368 - split.splitView.dividerThickness, ofDividerAt: 1)
        toolbar.syncItems(inspectorWidth: 368)
        await pumpTestWindow(window)
        if let titleView = toolbar.inspectorFileTitleHostingView,
           toolbar.inspectorFileTitleItem?.isHidden == false {
            let inspFrame = split.splitView.arrangedSubviews[2].convert(
                split.splitView.arrangedSubviews[2].bounds,
                to: nil
            )
            let titleRect = titleView.convert(titleView.bounds, to: nil)
            if titleRect.width > 0 {
                #expect(titleRect.minX >= inspFrame.minX + ChromeMetrics.toolbarMinSeamClearance - 1)
                #expect(titleRect.maxX <= inspFrame.maxX - ChromeMetrics.toolbarMinSeamClearance + 1)
            }
        }
    }

    // MARK: - M-08: Teardown & Shutdown FFI Drain Ordering

    @Test("M-08: SessionStore.teardown and AppStore.shutdown wait for async nextEvents and in-flight FFI tasks before closeStream and closeHost")
    func sessionTeardownAndAppShutdownDrainSlowPollAndInFlightFFITasks() async throws {
        let testStart = ContinuousClock.now
        // 1. Suspended nextEvents must exit strictly before closeStream() and closeHost().
        let events = OSAllocatedUnfairLock(initialState: [String]())
        let pollEntered = OSAllocatedUnfairLock(initialState: false)
        let stream = SlowPollStubStream(delayMs: 15, onEnter: {
            events.withLock { $0.append("poll_enter") }
            pollEntered.withLock { $0 = true }
        }, onExit: {
            events.withLock { $0.append("poll_exit") }
        }, onClose: {
            events.withLock { $0.append("close_stream") }
        })

        let host = DrainOrderStubHost(
            stream: stream,
            opDelayMs: 15,
            events: events
        )
        let sessionOverview = makeDrainSession(id: "sess-drain-1")
        let overview = HostOverviewInfo(
            workspaces: [WorkspaceOverviewInfo(id: "ws-drain", path: "/tmp", role: .l2Interactive, parent: nil)],
            tasks: [],
            sessions: [sessionOverview],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )

        let app = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"))
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["general"], engines: ["mock"]), initialOverview: overview)
        app.selectSession("sess-drain-1")

        // Wait until nextEvents is suspended on its async gate.
        let pollDeadline = ContinuousClock.now + .seconds(5)
        while !pollEntered.withLock({ $0 }) && ContinuousClock.now < pollDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(pollEntered.withLock { $0 })

        // Fire all 4 tracked AppStore host operations concurrently while nextEvents is waiting.
        app.killSession("sess-drain-1")
        app.confirmDispatch(jobId: "job-1", allow: true)
        app.signOffTask(workspace: "ws-drain", taskId: "T-1")
        app.dismissReceipt("rcpt-1")
        await drainMainDispatchQueue()

        // Wait until at least 1 detached host op enters its gate (fits 3-vCPU runners).
        let hostOpsDeadline = ContinuousClock.now + .seconds(5)
        while !(pollEntered.withLock { $0 } && host.currentEnteredCount >= 1)
            && ContinuousClock.now < hostOpsDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(pollEntered.withLock { $0 })
        #expect(host.currentEnteredCount >= 1)

        // Initiate shutdown while nextEvents + detached FFI host ops are in flight,
        // then supply enough tokens for all 4 ops to cross the gate without blocking.
        let shutdownTask = app.shutdown()
        stream.releaseGate()
        host.releaseGate(count: 4)
        await shutdownTask.value

        let recorded = events.withLock { $0 }
        let pollExitIdx = try #require(recorded.firstIndex(of: "poll_exit"))
        let closeStreamIdx = try #require(recorded.firstIndex(of: "close_stream"))
        let closeHostIdx = try #require(recorded.firstIndex(of: "close_host"))

        #expect(pollExitIdx < closeStreamIdx, "nextEvents must exit before closeStream: \(recorded)")
        #expect(pollExitIdx < closeHostIdx, "nextEvents must exit before closeHost: \(recorded)")
        #expect(closeStreamIdx < closeHostIdx, "closeStream must finish before closeHost: \(recorded)")

        for op in ["kill_exit", "confirm_exit", "signoff_exit", "dismiss_exit"] {
            let opIdx = try #require(recorded.firstIndex(of: op), "Missing \(op) in \(recorded)")
            #expect(opIdx < closeHostIdx, "\(op) must finish before closeHost: \(recorded)")
        }

        // 2. SessionStore control tasks (cancelActiveTurn, withdrawQueuedTurn, decideApproval,
        // submitUserInput, declineUserInput) must drain inside teardown() and never mutate state after teardown.
        let ctrlEvents = OSAllocatedUnfairLock(initialState: [String]())
        let ctrlHost = ControlDrainStubHost(delayMs: 15, events: ctrlEvents)
        let ctrlOverview = makeDrainSession(id: "sess-ctrl-1", state: .running)
        let session = SessionStore(overview: ctrlOverview, host: ctrlHost)
        session.applyEvent(.turnStarted(turnId: 1))
        session.applyEvent(.approvalRequested(request: ApprovalRequestInfo(
            id: 42,
            turnId: 1,
            itemId: nil,
            title: "Run check",
            options: [ApprovalOptionInfo(kind: .allowOnce, label: "Allow")]
        )))
        session.applyEvent(.userInputRequested(request: UserInputRequestInfo(
            id: 77,
            turnId: 1,
            itemId: nil,
            title: "Confirm",
            fields: [
                UserInputFieldInfo(
                    id: "ok",
                    header: "OK",
                    label: "Proceed?",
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
            ]
        )))
        session.applyEvent(.userInputRequested(request: UserInputRequestInfo(
            id: 78,
            turnId: 1,
            itemId: nil,
            title: "Decline target",
            fields: []
        )))

        session.cancelActiveTurn()
        session.withdrawQueuedTurn(queuedId: 9)
        session.decideApproval(approvalId: 42, decision: .allowOnce)
        session.submitUserInput(requestId: 77)
        session.declineUserInput(requestId: 78)
        await drainMainDispatchQueue()

        // Only 1 control task needs a cooperative thread before the gate is released.
        let ctrlDeadline = ContinuousClock.now + .seconds(5)
        while ctrlHost.currentEnteredCount < 1 && ContinuousClock.now < ctrlDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(ctrlHost.currentEnteredCount >= 1)

        // teardown() sets isTornDown synchronously before releasing the gate, so every
        // queued control mutation is guaranteed to observe the teardown flag.
        let teardownTask = session.teardown()
        ctrlHost.releaseGate(count: 5)
        await teardownTask?.value
        ctrlEvents.withLock { $0.append("teardown_done") }

        let ctrlLog = ctrlEvents.withLock { $0 }
        let doneIdx = try #require(ctrlLog.firstIndex(of: "teardown_done"))
        for op in ["cancel_exit", "withdraw_exit", "approval_exit", "submit_input_exit", "decline_input_exit"] {
            let opIdx = try #require(ctrlLog.firstIndex(of: op), "Missing \(op) in \(ctrlLog)")
            #expect(opIdx < doneIdx, "\(op) must finish before teardown returns: \(ctrlLog)")
        }
        // Returning stub failures after teardown must not mutate errorBanner.
        #expect(session.errorBanner == nil)

        // Proves neither segment hit the 5s semaphore timeout fallback.
        #expect(ContinuousClock.now - testStart < .seconds(2))
    }

    @Test("16 concurrent idle SessionStore streams waiting in nextEvents do not starve the Swift cooperative pool")
    func sixteenConcurrentIdleStreamsDoNotStarveCooperativePool() async throws {
        let count = 16
        let enteredCount = OSAllocatedUnfairLock(initialState: 0)
        let exitedCount = OSAllocatedUnfairLock(initialState: 0)
        let closedCount = OSAllocatedUnfairLock(initialState: 0)

        var streams: [String: SlowPollStubStream] = [:]
        var sessions: [SessionStore] = []
        for idx in 0..<count {
            let sid = "sess-idle-\(idx)"
            streams[sid] = SlowPollStubStream(
                delayMs: 0,
                onEnter: { enteredCount.withLock { $0 += 1 } },
                onExit: { exitedCount.withLock { $0 += 1 } },
                onClose: { closedCount.withLock { $0 += 1 } }
            )
        }
        let host = MultiStreamStubHost(streams: streams)
        for idx in 0..<count {
            let sid = "sess-idle-\(idx)"
            let store = SessionStore(overview: makeDrainSession(id: sid), host: host)
            store.attachIfNeeded()
            sessions.append(store)
        }

        let enterDeadline = ContinuousClock.now + .seconds(5)
        while enteredCount.withLock({ $0 }) < count && ContinuousClock.now < enterDeadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(enteredCount.withLock { $0 } == count)
        #expect(exitedCount.withLock { $0 } == 0)

        let probeStart = ContinuousClock.now
        let completedProbes = await withTaskGroup(of: Int.self, returning: Int.self) { group in
            for idx in 0..<8 {
                group.addTask {
                    await Task.detached(priority: .userInitiated) {
                        idx + 1
                    }.value
                }
            }
            var total = 0
            for await val in group { total += val }
            return total
        }
        let probeElapsed = ContinuousClock.now - probeStart
        #expect(completedProbes == 36)
        #expect(probeElapsed < .milliseconds(250), "Cooperative pool starved: \(probeElapsed)")

        let drains = sessions.compactMap { $0.teardown() }
        for drain in drains { await drain.value }
        #expect(exitedCount.withLock { $0 } == count)
        #expect(closedCount.withLock { $0 } == count)
    }

    // MARK: - M-09: SecretRedactor & DiagnosticsFormatter

    @Test("M-09: ErrorLocalizer.sanitizeDetail and DiagnosticsFormatter.summary redact quoted secrets, Basic/Proxy-Authorization, URL params, and bare keys")
    func secretRedactorAndDiagnosticsFormatterCoverage() {
        let samples: [(input: String, leaked: [String])] = [
            (#"login failed password="hunter2""#, ["hunter2"]),
            (#"auth error api_key='sk-test-1234567890abcdef'"#, ["sk-test-1234567890abcdef"]),
            (#"payload {"secret": "tok", "ok": true}"#, ["\"tok\"", "tok"]),
            ("Authorization: Basic dXNlcjpwYXNz", ["dXNlcjpwYXNz"]),
            ("Proxy-Authorization: Bearer xyz", ["xyz"]),
            ("Proxy-Authorization: Basic dXNlcjpwYXNz", ["dXNlcjpwYXNz"]),
            ("token=plain_tok_123 passwd='my_pass_99'", ["plain_tok_123", "my_pass_99"]),
            ("x-api-key: key_abc_123 x-auth-token: tok_xyz_456", ["key_abc_123", "tok_xyz_456"]),
            ("GET https://api.example.com/v1?token=qtok1&api_key=qkey2&page=3", ["qtok1", "qkey2"]),
            ("upstream sk-proj_1234567890abcdef failed", ["sk-proj_1234567890abcdef"]),
            ("google key AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe denied", ["AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe"]),
        ]

        for sample in samples {
            let sanitized = ErrorLocalizer.sanitizeDetail(sample.input) ?? ""
            #expect(sanitized.contains("[REDACTED]"), "Expected [REDACTED] in: \(sanitized)")
            for secret in sample.leaked {
                #expect(!sanitized.contains(secret), "Secret '\(secret)' leaked in sanitizeDetail: \(sanitized)")
            }

            let diagSummary = DiagnosticsFormatter.summary(from: ["runtime.detail": sample.input])
            #expect(diagSummary.contains("[REDACTED]"), "Expected [REDACTED] in diagnostics: \(diagSummary)")
            for secret in sample.leaked {
                #expect(!diagSummary.contains(secret), "Secret '\(secret)' leaked in DiagnosticsFormatter: \(diagSummary)")
            }
        }

        // Preserve harmless query parameters and non-secret diagnostic tokens/values.
        let urlRedacted = ErrorLocalizer.sanitizeDetail(
            "GET https://api.example.com/v1?token=qtok1&api_key=qkey2&page=3"
        ) ?? ""
        #expect(urlRedacted.contains("page=3"))
        #expect(!urlRedacted.contains("qtok1"))
        #expect(!urlRedacted.contains("qkey2"))

        // Sensitive diagnostic keys redact even plain values while normal keys stay verbatim.
        let diagWithSensitiveKey = DiagnosticsFormatter.summary(from: [
            "api_key": "raw-unprefixed-secret",
            "config.mode": "valid",
            "mcp.status": "ready",
            "usage.note": "max_tokens: 4096",
        ])
        #expect(diagWithSensitiveKey.contains("api_key: [REDACTED]"))
        #expect(!diagWithSensitiveKey.contains("raw-unprefixed-secret"))
        #expect(diagWithSensitiveKey.contains("config.mode: valid"))
        #expect(diagWithSensitiveKey.contains("mcp.status: ready"))
        #expect(diagWithSensitiveKey.contains("usage.note: max_tokens: 4096"))
    }

    // MARK: - M-01: Catalog & DebugShowcase Separation

    @Test("M-01: Localizable.xcstrings excludes showcase.* keys and DebugShowcase.json carries all 49 bilingual entries")
    func productionCatalogExcludesShowcaseKeys() throws {
        let repoRoot = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { url, _ in
            url.deletingLastPathComponent()
        }
        let catalogURL = repoRoot.appending(path: "apps/macos/Localizable.xcstrings")
        let catalogObj = try #require(
            try JSONSerialization.jsonObject(with: Data(contentsOf: catalogURL)) as? [String: Any]
        )
        let strings = try #require(catalogObj["strings"] as? [String: Any])
        #expect(!strings.keys.contains(where: { $0.hasPrefix("showcase.") }))
        #expect(strings["inspector.more_actions"] != nil)

        let debugURL = repoRoot.appending(path: "apps/macos/DebugShowcase.json")
        let debugMap = try JSONDecoder().decode([String: [String: String]].self, from: Data(contentsOf: debugURL))
        #expect(debugMap.count == 49)
        for (key, langs) in debugMap {
            #expect(key.hasPrefix("showcase."))
            #expect(langs["en"]?.isEmpty == false)
            #expect(langs["zh-Hans"]?.isEmpty == false)
        }
    }

    // MARK: - Helpers

    private func makeDrainSession(id: String, state: SessionStateInfo = .ready) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: "Drain Test",
            title: "Drain Test",
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "ws-drain",
            cwd: "/tmp",
            engine: "mock",
            model: "mock-model",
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
                state: state,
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
                activeTurn: state == .running ? 1 : nil,
                capabilities: nil,
                engineSessionId: nil,
                exit: nil
            )
        )
    }
}

private final class SlowPollStubStream: SessionEventStream, @unchecked Sendable {
    private struct GateState {
        var polled = false
        var released = false
        var closed = false
        var waiter: CheckedContinuation<Void, Never>?
    }

    private let delayMs: UInt32
    private let onEnter: @Sendable () -> Void
    private let onExit: @Sendable () -> Void
    private let onClose: @Sendable () -> Void
    private let state = OSAllocatedUnfairLock(initialState: GateState())

    init(
        delayMs: UInt32,
        onEnter: @escaping @Sendable () -> Void,
        onExit: @escaping @Sendable () -> Void,
        onClose: @escaping @Sendable () -> Void
    ) {
        self.delayMs = delayMs
        self.onEnter = onEnter
        self.onExit = onExit
        self.onClose = onClose
        super.init(noHandle: .init())
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(delayMs:...) for SlowPollStubStream")
    }

    func releaseGate(count: Int = 1) {
        _ = count
        let waiter = state.withLock { s -> CheckedContinuation<Void, Never>? in
            s.released = true
            let w = s.waiter
            s.waiter = nil
            return w
        }
        waiter?.resume()
    }

    override func initialEvents() -> [HostSessionEventInfo] { [] }

    override func cancelWait() {
        releaseGate()
    }

    override func nextEvents() async -> SessionEventBatch {
        let shouldWait = state.withLock { s -> Bool in
            if s.polled { return false }
            s.polled = true
            return true
        }
        guard shouldWait else {
            return SessionEventBatch(events: [], disconnected: true)
        }
        onEnter()
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            let resumeImmediately = state.withLock { s -> Bool in
                if s.released { return true }
                s.waiter = continuation
                return false
            }
            if resumeImmediately {
                continuation.resume()
            }
        }
        if delayMs > 0 {
            try? await Task.sleep(for: .milliseconds(Int(delayMs)))
        }
        onExit()
        return SessionEventBatch(events: [], disconnected: true)
    }

    override func pollEvents(timeoutMs: UInt32) -> SessionEventBatch {
        SessionEventBatch(events: [], disconnected: true)
    }

    override func closeStream() {
        let shouldLog = state.withLock { s -> Bool in
            if s.closed { return false }
            s.closed = true
            return true
        }
        if shouldLog {
            onClose()
        }
    }
}

private final class MultiStreamStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let streams: [String: SessionEventStream]

    init(streams: [String: SessionEventStream]) {
        self.streams = streams
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(streams:...) for MultiStreamStubHost")
    }

    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        guard let stream = streams[sessionId] else {
            throw AnulusFfiError.Invalid(message: "missing stub stream")
        }
        return stream
    }
}

private final class DrainOrderStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let stream: SessionEventStream
    private let opDelayMs: UInt32
    private let events: OSAllocatedUnfairLock<[String]>
    private let enteredCount = OSAllocatedUnfairLock(initialState: 0)
    private let gate = DispatchSemaphore(value: 0)

    init(
        stream: SessionEventStream,
        opDelayMs: UInt32,
        events: OSAllocatedUnfairLock<[String]>
    ) {
        self.stream = stream
        self.opDelayMs = opDelayMs
        self.events = events
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(stream:...) for DrainOrderStubHost")
    }

    var currentEnteredCount: Int {
        enteredCount.withLock { $0 }
    }

    private func recordEnter() {
        enteredCount.withLock { $0 += 1 }
    }

    func releaseGate(count: Int = 4) {
        for _ in 0..<count { gate.signal() }
    }

    override func subscribeSessionEvents(sessionId: String) throws -> SessionEventStream {
        stream
    }

    override func killSession(sessionId: String) throws {
        recordEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(opDelayMs * 1_000)
        events.withLock { $0.append("kill_exit") }
    }

    override func confirmDispatch(jobId: String, allow: Bool) throws -> String {
        recordEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(opDelayMs * 1_000)
        events.withLock { $0.append("confirm_exit") }
        return "ok"
    }

    override func recordHumanEvent(
        workspace: String,
        taskId: String,
        kind: EventKindInfo,
        reportPath: String?,
        artifactVersion: String?,
        summary: String
    ) throws -> String {
        recordEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(opDelayMs * 1_000)
        events.withLock { $0.append("signoff_exit") }
        return "evt-1"
    }

    override func dismissUndeliveredReceipt(receiptId: String) throws {
        recordEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(opDelayMs * 1_000)
        events.withLock { $0.append("dismiss_exit") }
    }

    override func closeHost() {
        events.withLock { $0.append("close_host") }
    }
}

private final class ControlDrainStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let delayMs: UInt32
    private let events: OSAllocatedUnfairLock<[String]>
    private let enteredCount = OSAllocatedUnfairLock(initialState: 0)
    private let gate = DispatchSemaphore(value: 0)

    init(delayMs: UInt32, events: OSAllocatedUnfairLock<[String]>) {
        self.delayMs = delayMs
        self.events = events
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(delayMs:...) for ControlDrainStubHost")
    }

    var currentEnteredCount: Int {
        enteredCount.withLock { $0 }
    }

    func releaseGate(count: Int = 5) {
        for _ in 0..<count { gate.signal() }
    }

    private func markEnter() {
        enteredCount.withLock { $0 += 1 }
    }

    override func cancelTurn(sessionId: String) throws {
        markEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(delayMs * 1_000)
        events.withLock { $0.append("cancel_exit") }
        throw AnulusFfiError.Operation(message: "stub failure")
    }

    override func cancelQueuedTurn(sessionId: String, queuedId: UInt64) throws -> String? {
        markEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(delayMs * 1_000)
        events.withLock { $0.append("withdraw_exit") }
        throw AnulusFfiError.Operation(message: "stub failure")
    }

    override func decideApproval(sessionId: String, approvalId: UInt64, decision: ApprovalDecisionInput) throws {
        markEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(delayMs * 1_000)
        events.withLock { $0.append("approval_exit") }
        throw AnulusFfiError.Operation(message: "stub failure")
    }

    override func respondUserInput(sessionId: String, id: UInt64, answers: [UserInputAnswerInput]?) throws {
        markEnter()
        _ = gate.wait(timeout: .now() + .seconds(5))
        usleep(delayMs * 1_000)
        events.withLock { $0.append(answers != nil ? "submit_input_exit" : "decline_input_exit") }
        throw AnulusFfiError.Operation(message: "stub failure")
    }
}
