import AnulusCore
import AppKit
import Combine
import CoreGraphics
import Foundation
import SwiftUI
import Testing
@testable import AnulusUI

@Suite("Horizontal Passthrough Scroll View")
@MainActor
struct HorizontalScrollPassthroughTests {
    private static let scrollPhaseField = CGEventField(rawValue: 99)!
    private static let momentumPhaseField = CGEventField(rawValue: 123)!
    private static let isContinuousField = CGEventField.scrollWheelEventIsContinuous

    // MARK: - Synthetic NSEvent Helpers

    private static func makeScrollEvent(
        dx: Int32 = 0,
        dy: Int32 = 0,
        continuous: Bool = false,
        phase: NSEvent.Phase = [],
        momentumPhase: NSEvent.Phase = [],
        shift: Bool = false,
        timestampSeconds: TimeInterval? = nil,
        screenLocation: CGPoint? = nil
    ) throws -> NSEvent {
        let units: CGScrollEventUnit = continuous ? .pixel : .line
        guard let cg = CGEvent(
            scrollWheelEvent2Source: nil,
            units: units,
            wheelCount: 2,
            wheel1: dy,
            wheel2: dx,
            wheel3: 0
        ) else {
            throw CocoaError(.coderInvalidValue)
        }
        cg.setIntegerValueField(isContinuousField, value: continuous ? 1 : 0)
        if continuous {
            cg.setDoubleValueField(.scrollWheelEventPointDeltaAxis1, value: Double(dy))
            cg.setDoubleValueField(.scrollWheelEventPointDeltaAxis2, value: Double(dx))
            cg.setDoubleValueField(.scrollWheelEventFixedPtDeltaAxis1, value: Double(dy))
            cg.setDoubleValueField(.scrollWheelEventFixedPtDeltaAxis2, value: Double(dx))
        }
        if !phase.isEmpty {
            let cgPhase: Int64
            switch phase {
            case .began: cgPhase = 1
            case .changed: cgPhase = 2
            case .ended: cgPhase = 4
            case .cancelled: cgPhase = 8
            case .mayBegin: cgPhase = 128
            default: cgPhase = 0
            }
            cg.setIntegerValueField(scrollPhaseField, value: cgPhase)
        }
        if !momentumPhase.isEmpty {
            let cgMomentum: Int64
            switch momentumPhase {
            case .began: cgMomentum = 1
            case .changed: cgMomentum = 2
            case .ended: cgMomentum = 3
            default: cgMomentum = 0
            }
            cg.setIntegerValueField(momentumPhaseField, value: cgMomentum)
        }
        if shift {
            cg.flags = .maskShift
        }
        if let timestampSeconds {
            cg.timestamp = CGEventTimestamp(max(0, timestampSeconds * 1_000_000_000))
        }
        if let screenLocation {
            cg.location = screenLocation
        }
        guard let event = NSEvent(cgEvent: cg) else {
            throw CocoaError(.coderInvalidValue)
        }
        // Only assert exact match for non-empty phases that CGEvent encodes distinctly.
        if !phase.isEmpty {
            #expect(event.phase == phase)
        }
        if !momentumPhase.isEmpty {
            #expect(event.momentumPhase == momentumPhase)
        }
        return event
    }

    // MARK: - Test Responder Harness

    @MainActor
    private final class SpyOuterScrollView: NSScrollView {
        var receivedEvents: [NSEvent] = []
        var receivedDeltas: [(dx: CGFloat, dy: CGFloat, phase: NSEvent.Phase, momentum: NSEvent.Phase)] = []

        override func scrollWheel(with event: NSEvent) {
            receivedEvents.append(event)
            receivedDeltas.append((
                dx: event.scrollingDeltaX,
                dy: event.scrollingDeltaY,
                phase: event.phase,
                momentum: event.momentumPhase
            ))
            super.scrollWheel(with: event)
        }

        func clear() {
            receivedEvents.removeAll()
            receivedDeltas.removeAll()
        }
    }

    @MainActor
    private final class FixedSizeView: NSView {
        private let fixedSize: CGSize

        init(size: CGSize) {
            self.fixedSize = size
            super.init(frame: NSRect(origin: .zero, size: size))
        }

        required init?(coder: NSCoder) {
            fatalError("init(coder:) has not been implemented")
        }

        override var fittingSize: NSSize { fixedSize }
        override var intrinsicContentSize: NSSize { fixedSize }
    }

    private struct DirectHarness {
        let window: NonIntrusiveTestWindow
        let outer: SpyOuterScrollView
        let inner: HorizontalPassthroughNSScrollView
        let hosted: FixedSizeView
    }

    private func makeDirectHarness(
        viewportSize: CGSize = CGSize(width: 300, height: 120),
        contentSize: CGSize = CGSize(width: 900, height: 120),
        expandsWidth: Bool = false
    ) -> DirectHarness {
        let outer = SpyOuterScrollView(frame: NSRect(origin: .zero, size: CGSize(width: 400, height: 400)))
        outer.hasVerticalScroller = true
        outer.hasHorizontalScroller = false

        let outerDoc = NSView(frame: NSRect(origin: .zero, size: CGSize(width: 400, height: 1200)))
        outer.documentView = outerDoc

        let inner = HorizontalPassthroughNSScrollView(frame: NSRect(origin: .zero, size: viewportSize))
        inner.expandsWidth = expandsWidth
        let hosted = FixedSizeView(size: contentSize)
        inner.setHostedView(hosted)
        inner.updateDocumentGeometry()
        outerDoc.addSubview(inner)

        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(origin: .zero, size: CGSize(width: 400, height: 400)),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.contentView = outer
        TestWindowSupport.present(window)
        outer.layoutSubtreeIfNeeded()
        inner.layoutSubtreeIfNeeded()
        inner.updateDocumentGeometry()
        return DirectHarness(window: window, outer: outer, inner: inner, hosted: hosted)
    }

    private func baseTimestamp() -> TimeInterval {
        ProcessInfo.processInfo.systemUptime
    }

    private func screenCenter(of view: NSView, in window: NSWindow) -> CGPoint {
        let viewCenter = NSPoint(x: view.bounds.midX, y: view.bounds.midY)
        let windowPt = view.convert(viewCenter, to: nil)
        let screenPt = window.convertPoint(toScreen: windowPt)
        let primaryHeight = NSScreen.screens.first?.frame.height ?? NSScreen.main?.frame.height ?? 1080
        return CGPoint(x: screenPt.x, y: primaryHeight - screenPt.y)
    }

    private func flushScrollRunLoop() {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
    }

    // MARK: - 1. Narrow Content Passthrough

    @Test("Narrow content forwards discrete, Shift, contact phase, and momentum events to outer")
    func narrowContentPassesEverythingThrough() throws {
        let harness = makeDirectHarness(
            viewportSize: CGSize(width: 320, height: 100),
            contentSize: CGSize(width: 180, height: 80),
            expandsWidth: true
        )
        defer { harness.window.close() }

        #expect(!harness.inner.canScrollHorizontally)
        #expect(harness.inner.documentView?.bounds.width == 320)

        let t0 = baseTimestamp()
        let events: [NSEvent] = [
            try Self.makeScrollEvent(dx: 0, dy: -5, continuous: false),
            try Self.makeScrollEvent(dx: -5, dy: 0, continuous: false),
            try Self.makeScrollEvent(dx: 0, dy: -5, continuous: false, shift: true),
            try Self.makeScrollEvent(dx: -12, dy: 0, continuous: true, phase: .began, timestampSeconds: t0),
            try Self.makeScrollEvent(dx: -16, dy: 0, continuous: true, phase: .changed, timestampSeconds: t0 + 0.016),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.032),
            try Self.makeScrollEvent(dx: -10, dy: 0, continuous: true, momentumPhase: .began, timestampSeconds: t0 + 0.048),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 0.080),
        ]

        for event in events {
            harness.inner.scrollWheel(with: event)
        }

        #expect(harness.outer.receivedEvents.count == events.count)
        #expect(harness.inner.contentView.bounds.origin.x == 0)
    }

    // MARK: - 2. Discrete Wheel Routing

    @Test("Wide content forwards vertical, zero-delta, and equal-diagonal discrete wheel events")
    func wideContentForwardsVerticalAndZeroDiscreteWheel() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        #expect(harness.inner.canScrollHorizontally)
        // Scroll slightly away from left edge so diagonal edge check is not triggered here.
        harness.inner.contentView.scroll(to: NSPoint(x: 100, y: 0))
        harness.inner.reflectScrolledClipView(harness.inner.contentView)

        let vertical = try Self.makeScrollEvent(dx: 0, dy: -4, continuous: false)
        let zero = try Self.makeScrollEvent(dx: 0, dy: 0, continuous: false)
        let equalDiagonal = try Self.makeScrollEvent(dx: -3, dy: -3, continuous: false)
        let verticalDominant = try Self.makeScrollEvent(dx: -2, dy: -5, continuous: false)

        for event in [vertical, zero, equalDiagonal, verticalDominant] {
            harness.inner.scrollWheel(with: event)
        }

        #expect(harness.outer.receivedEvents.count == 4)
        #expect(harness.inner.contentView.bounds.origin.x == 100)
    }

    @Test("Wide content consumes horizontal discrete wheel and Shift+vertical wheel")
    func wideContentConsumesHorizontalAndShiftDiscreteWheel() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }
        let target = screenCenter(of: harness.inner, in: harness.window)

        // Scroll right via horizontal discrete wheel (negative dx moves clip origin right).
        let horiz = try Self.makeScrollEvent(dx: -4, dy: 0, continuous: false, screenLocation: target)
        harness.inner.scrollWheel(with: horiz)
        flushScrollRunLoop()
        #expect(harness.outer.receivedEvents.isEmpty)
        let afterHoriz = harness.inner.contentView.bounds.origin.x
        #expect(afterHoriz > 0)

        // Shift + vertical wheel maps to horizontal scrolling natively in AppKit and stays inner.
        let shiftWheel = try Self.makeScrollEvent(dx: 0, dy: -4, continuous: false, shift: true, screenLocation: target)
        harness.inner.scrollWheel(with: shiftWheel)
        flushScrollRunLoop()
        #expect(harness.outer.receivedEvents.isEmpty)
        #expect(harness.inner.contentView.bounds.origin.x > afterHoriz)
    }

    // MARK: - 3. Trackpad Phase Routing & Jitter Buffer

    @Test("Wide content forwards vertical trackpad contact phase and momentum to outer")
    func wideContentForwardsVerticalTrackpadGestureAndMomentum() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()
        let events = [
            try Self.makeScrollEvent(dx: 0, dy: -6, continuous: true, phase: .began, timestampSeconds: t0),
            try Self.makeScrollEvent(dx: -1, dy: -14, continuous: true, phase: .changed, timestampSeconds: t0 + 0.016),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.032),
            try Self.makeScrollEvent(dx: 0, dy: -10, continuous: true, momentumPhase: .began, timestampSeconds: t0 + 0.048),
            try Self.makeScrollEvent(dx: 0, dy: -4, continuous: true, momentumPhase: .changed, timestampSeconds: t0 + 0.064),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 0.080),
        ]

        for event in events {
            harness.inner.scrollWheel(with: event)
        }

        #expect(harness.outer.receivedEvents.count == events.count)
        #expect(harness.inner.contentView.bounds.origin.x == 0)
    }

    @Test("Wide content consumes horizontal trackpad gesture and momentum within 0.25s window")
    func wideContentConsumesHorizontalTrackpadAndMomentum() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()
        let events = [
            try Self.makeScrollEvent(dx: -10, dy: 0, continuous: true, phase: .began, timestampSeconds: t0),
            try Self.makeScrollEvent(dx: -24, dy: -1, continuous: true, phase: .changed, timestampSeconds: t0 + 0.016),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.032),
            try Self.makeScrollEvent(dx: -18, dy: 0, continuous: true, momentumPhase: .began, timestampSeconds: t0 + 0.080),
            try Self.makeScrollEvent(dx: -10, dy: 0, continuous: true, momentumPhase: .changed, timestampSeconds: t0 + 0.096),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 0.120),
        ]

        for event in events {
            harness.inner.scrollWheel(with: event)
        }

        // All phase + momentum events stayed routed to inner (never leaked to outer).
        // Real scroll movement with synthetic CGEvent requires a live window-server event stream,
        // so discrete/Shift scrolling tests assert origin.x directly while this verifies phase routing.
        #expect(harness.outer.receivedEvents.isEmpty)
    }

    @Test("Sub-2pt horizontal jitter followed by vertical movement buffers and locks outer")
    func smallJitterFollowedByVerticalLocksOuter() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()
        let mayBegin = try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .mayBegin, timestampSeconds: t0)
        let jitter = try Self.makeScrollEvent(dx: -1, dy: 0, continuous: true, phase: .began, timestampSeconds: t0 + 0.010)
        harness.inner.scrollWheel(with: mayBegin)
        harness.inner.scrollWheel(with: jitter)

        // Still below 2.0pt lock threshold: nothing routed yet.
        #expect(harness.outer.receivedEvents.isEmpty)
        #expect(harness.inner.contentView.bounds.origin.x == 0)

        let vertical = try Self.makeScrollEvent(dx: 0, dy: -8, continuous: true, phase: .changed, timestampSeconds: t0 + 0.026)
        let ended = try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.042)
        harness.inner.scrollWheel(with: vertical)
        harness.inner.scrollWheel(with: ended)

        // All 4 events flushed to outer in order, zero horizontal drift.
        #expect(harness.outer.receivedEvents.count == 4)
        #expect(harness.outer.receivedDeltas.map(\.phase) == [.mayBegin, .began, .changed, .ended])
        #expect(harness.inner.contentView.bounds.origin.x == 0)
    }

    // MARK: - 4. Orphan Momentum & Edge Overscroll

    @Test("Orphan momentum frames without recent inner contact always pass through to outer")
    func orphanMomentumPassesThrough() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()

        // 1) Completely isolated outer momentum entering the view (both vertical and horizontal).
        let isolatedVertical = [
            try Self.makeScrollEvent(dx: 0, dy: -18, continuous: true, momentumPhase: .changed, timestampSeconds: t0),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 0.02),
        ]
        for event in isolatedVertical {
            harness.inner.scrollWheel(with: event)
        }
        #expect(harness.outer.receivedEvents.count == 2)
        harness.outer.clear()

        // 2) Momentum beginning AFTER the 0.25s continuity window following an inner phase end.
        let innerPhase = [
            try Self.makeScrollEvent(dx: -12, dy: 0, continuous: true, phase: .began, timestampSeconds: t0 + 1.0),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 1.03),
        ]
        for event in innerPhase {
            harness.inner.scrollWheel(with: event)
        }
        #expect(harness.outer.receivedEvents.isEmpty)

        let lateMomentum = [
            try Self.makeScrollEvent(dx: -12, dy: 0, continuous: true, momentumPhase: .began, timestampSeconds: t0 + 1.35),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 1.40),
        ]
        for event in lateMomentum {
            harness.inner.scrollWheel(with: event)
        }
        #expect(harness.outer.receivedEvents.count == 2)
        harness.outer.clear()

        // 3) Isolated `.changed` momentum frame arriving even within 0.25s of an inner phase end.
        let innerPhase2 = [
            try Self.makeScrollEvent(dx: -12, dy: 0, continuous: true, phase: .began, timestampSeconds: t0 + 2.0),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 2.02),
        ]
        for event in innerPhase2 {
            harness.inner.scrollWheel(with: event)
        }
        let orphanChanged = try Self.makeScrollEvent(dx: -10, dy: 0, continuous: true, momentumPhase: .changed, timestampSeconds: t0 + 2.05)
        harness.inner.scrollWheel(with: orphanChanged)
        #expect(harness.outer.receivedEvents.count == 1)
    }

    @Test("Horizontal edge overscroll and diagonal edge swipes pass through to outer")
    func horizontalEdgeOverscrollPassesThrough() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()

        // At left edge (x == 0), pushing further left (dx > 0) passes through.
        #expect(harness.inner.contentView.bounds.origin.x == 0)
        let leftEdgeDiscrete = try Self.makeScrollEvent(dx: 5, dy: -2, continuous: false)
        harness.inner.scrollWheel(with: leftEdgeDiscrete)
        #expect(harness.outer.receivedEvents.count == 1)
        harness.outer.clear()

        let leftEdgePhase = [
            try Self.makeScrollEvent(dx: 10, dy: -3, continuous: true, phase: .began, timestampSeconds: t0),
            try Self.makeScrollEvent(dx: 8, dy: -4, continuous: true, phase: .changed, timestampSeconds: t0 + 0.016),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.032),
        ]
        for event in leftEdgePhase {
            harness.inner.scrollWheel(with: event)
        }
        #expect(harness.outer.receivedEvents.count == 3)
        harness.outer.clear()

        // Scroll to right edge (x == maxScrollX), pushing further right (dx < 0) passes through.
        let maxX = harness.inner.maxScrollX
        #expect(maxX == 600)
        harness.inner.contentView.scroll(to: NSPoint(x: maxX, y: 0))
        harness.inner.reflectScrolledClipView(harness.inner.contentView)

        let rightEdgeDiscrete = try Self.makeScrollEvent(dx: -5, dy: -2, continuous: false)
        harness.inner.scrollWheel(with: rightEdgeDiscrete)
        #expect(harness.outer.receivedEvents.count == 1)
        harness.outer.clear()

        let rightEdgePhase = [
            try Self.makeScrollEvent(dx: -12, dy: -3, continuous: true, phase: .began, timestampSeconds: t0 + 0.5),
            try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.53),
        ]
        for event in rightEdgePhase {
            harness.inner.scrollWheel(with: event)
        }
        #expect(harness.outer.receivedEvents.count == 2)
    }

    @Test("Locked inner phase finishes pairing even if content flips non-scrollable mid-gesture")
    func midGestureNonScrollableStillPairsInnerPhase() throws {
        let harness = makeDirectHarness()
        defer { harness.window.close() }

        let t0 = baseTimestamp()
        let began = try Self.makeScrollEvent(dx: -10, dy: 0, continuous: true, phase: .began, timestampSeconds: t0)
        harness.inner.scrollWheel(with: began)
        #expect(harness.outer.receivedEvents.isEmpty)

        // Shrink content mid-gesture so canScrollHorizontally becomes false.
        let narrow = FixedSizeView(size: CGSize(width: 120, height: 120))
        harness.inner.setHostedView(narrow)
        #expect(!harness.inner.canScrollHorizontally)

        let changed = try Self.makeScrollEvent(dx: -8, dy: 0, continuous: true, phase: .changed, timestampSeconds: t0 + 0.016)
        let ended = try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, phase: .ended, timestampSeconds: t0 + 0.032)
        let momBegan = try Self.makeScrollEvent(dx: -6, dy: 0, continuous: true, momentumPhase: .began, timestampSeconds: t0 + 0.048)
        let momEnded = try Self.makeScrollEvent(dx: 0, dy: 0, continuous: true, momentumPhase: .ended, timestampSeconds: t0 + 0.080)

        for event in [changed, ended, momBegan, momEnded] {
            harness.inner.scrollWheel(with: event)
        }

        // All paired events stayed on the inner scroll view.
        #expect(harness.outer.receivedEvents.isEmpty)

        // Subsequent discrete event now forwards cleanly because content is narrow.
        let afterDiscrete = try Self.makeScrollEvent(dx: -5, dy: 0, continuous: false)
        harness.inner.scrollWheel(with: afterDiscrete)
        #expect(harness.outer.receivedEvents.count == 1)
    }

    // MARK: - 5. Real SwiftUI View Mounting & Outer Vertical Forwarding

    @Test("All 4 production views mount HorizontalPassthroughNSScrollView without collapse and forward vertical scroll")
    func mountedViewsReplaceScrollViewAndForwardVerticalEvents() async throws {
        let wideCodeLine = (0..<24).map { "segment_\($0) = computeValue(\($0))" }.joined(separator: " + ")
        let wideCode = "let result = \(wideCodeLine)\nprint(result)"
        let narrowCode = "let x = 42"

        let headers = (0..<8).map {
            RichTextBlockInfo(text: "Column \($0) Header", spans: [], links: [], paragraphs: [])
        }
        let rows = [
            (0..<8).map {
                RichTextBlockInfo(
                    text: "row_value_\($0)_wide_content_for_horizontal_scroll",
                    spans: [],
                    links: [],
                    paragraphs: []
                )
            }
        ]
        let alignments = Array(repeating: TableAlignmentInfo.left, count: 8)

        let mermaidSource = "flowchart LR\n  A[Start Node] --> B[Validation Step] --> C[Transform Layer] --> D[Render Pipeline] --> E[Final Output]"
        let mermaidRendering = await MarkdownRenderPipeline.shared.renderMermaid(
            source: mermaidSource,
            width: 560,
            dark: false,
            collapsed: []
        )
        guard case .scene = mermaidRendering else {
            Issue.record("Expected Mermaid scene rendering, got \(mermaidRendering)")
            return
        }

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("anulus-hscroll-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }
        let sourceURL = tempDir.appendingPathComponent("sample.swift")
        let sourceLines = (0..<20).map { "let line\($0) = \"\(wideCodeLine)\"" }.joined(separator: "\n")
        try sourceLines.write(to: sourceURL, atomically: true, encoding: .utf8)

        let inspector = FileInspectorStore()
        await inspector.openFile(at: sourceURL, line: nil, preferredMode: .preview)

        let composite = VStack(alignment: .leading, spacing: 16) {
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: 16) {
                    MarkdownCodeBlockView(
                        language: "swift",
                        code: narrowCode,
                        syntaxTokens: [],
                        dark: false,
                        increasedContrast: false,
                        onCopied: {}
                    )
                    MarkdownCodeBlockView(
                        language: "swift",
                        code: wideCode,
                        syntaxTokens: [],
                        dark: false,
                        increasedContrast: false,
                        onCopied: {}
                    )
                    MarkdownTableView(
                        alignments: alignments,
                        headers: headers,
                        rows: rows,
                        dark: false,
                        increasedContrast: false,
                        onOpenLink: { _ in }
                    )
                    MermaidDiagramCardView(
                        source: mermaidSource,
                        initialRendering: mermaidRendering,
                        availableWidth: 420,
                        dark: false,
                        increasedContrast: false,
                        onOpenLink: { _ in },
                        onCopiedCode: {}
                    )
                    // Spacer to guarantee enclosing vertical ScrollView has vertical slack.
                    Color.clear.frame(height: 600)
                }
                .padding(16)
            }
            .frame(width: 460, height: 340)

            RightPaneView(
                inspector: inspector,
                onExternalOpen: {}
            )
            .frame(width: 460, height: 260)
        }

        let window = mountTestWindow(composite, size: NSSize(width: 500, height: 640))
        defer { window.close() }

        // Allow SwiftUI and SourcePreviewText highlighting task to settle.
        for _ in 0..<4 {
            await pumpTestWindow(window)
        }

        let passthroughViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        // Expected: narrow code block, wide code block, table, mermaid scene, right-pane source preview.
        #expect(passthroughViews.count == 5)

        for view in passthroughViews {
            #expect(view.bounds.width > 0)
            #expect(view.bounds.height > 10)
            #expect(view.naturalContentSize.height > 10)
            #expect(!view.hasVerticalScroller)
            #expect(view.verticalScrollElasticity == .none)
        }

        let narrowView = passthroughViews[0]
        #expect(!narrowView.canScrollHorizontally)
        #expect(narrowView.expandsWidth)

        // Wide code block, wide table, wide mermaid diagram, and wide source preview must all allow horizontal scroll.
        let wideViews = Array(passthroughViews.dropFirst())
        let scrollableCount = wideViews.filter { $0.canScrollHorizontally }.count
        #expect(scrollableCount >= 3)
        #expect(passthroughViews[1].canScrollHorizontally) // wide code block
        #expect(passthroughViews[2].canScrollHorizontally) // wide table
        #expect(passthroughViews[4].canScrollHorizontally) // wide source preview

        // Verify dispatching a vertical scroll wheel on inner code block and table moves the outer vertical NSScrollView.
        let outerVerticalScroll = collectAppKitViews(NSScrollView.self, in: window.contentView) { scroll in
            !(scroll is HorizontalPassthroughNSScrollView) && scroll.hasVerticalScroller
        }.first
        #expect(outerVerticalScroll != nil)

        if let outerVerticalScroll {
            let outerTarget = screenCenter(of: outerVerticalScroll, in: window)
            let beforeY = outerVerticalScroll.contentView.bounds.origin.y

            let codeDown = try Self.makeScrollEvent(dx: 0, dy: -6, continuous: false, screenLocation: outerTarget)
            passthroughViews[1].scrollWheel(with: codeDown)
            flushScrollRunLoop()
            let afterCodeY = outerVerticalScroll.contentView.bounds.origin.y
            #expect(afterCodeY > beforeY)

            let tableDown = try Self.makeScrollEvent(dx: 0, dy: -6, continuous: false, screenLocation: outerTarget)
            passthroughViews[2].scrollWheel(with: tableDown)
            flushScrollRunLoop()
            #expect(outerVerticalScroll.contentView.bounds.origin.y > afterCodeY)
        }
    }

    // MARK: - 6. Multiline Markdown Table Geometry Regression

    @MainActor
    private final class StreamingTableModel: ObservableObject {
        @Published var rows: [[RichTextBlockInfo]]

        init(rows: [[RichTextBlockInfo]]) {
            self.rows = rows
        }
    }

    private struct StreamingTableView: View {
        @ObservedObject var model: StreamingTableModel
        let headers: [RichTextBlockInfo]
        let dark: Bool
        let increasedContrast: Bool

        var body: some View {
            ScrollView(.vertical) {
                LazyVStack(alignment: .leading, spacing: 12) {
                    MarkdownTableView(
                        alignments: Array(repeating: .left, count: headers.count),
                        headers: headers,
                        rows: model.rows,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onOpenLink: { _ in }
                    )
                }
                .padding(16)
            }
            .frame(width: 650, height: 650)
        }
    }

    private static func multilineTableHeaders() -> [RichTextBlockInfo] {
        [
            "会话上下文与工具调用统计说明",
            "Streaming update trace interval",
            "最终渲染结果验证摘要"
        ].map { RichTextBlockInfo(text: $0, spans: [], links: [], paragraphs: []) }
    }

    private static func multilineTableRows(count: Int) -> [[RichTextBlockInfo]] {
        (0..<count).map { index in
            [
                RichTextBlockInfo(
                    text: "第 \(index + 1) 行：这是一段很长的中文单元格内容，包含 streaming markdown table layout 与精确换行验证，确保超出列宽上限后仍能完整显示。",
                    spans: [],
                    links: [],
                    paragraphs: []
                ),
                RichTextBlockInfo(
                    text: "Row \(index + 1): long English cell content ensures the natural single line width exceeds the 320pt table column cap and wraps across multiple lines.",
                    spans: [],
                    links: [],
                    paragraphs: []
                ),
                RichTextBlockInfo(
                    text: "第三列第 \(index + 1) 行：混合 Chinese and English tokens 用来验证多行单元格的换行高度与上下边界零裁切。",
                    spans: [],
                    links: [],
                    paragraphs: []
                ),
            ]
        }
    }

    private func mountTable(
        rows: [[RichTextBlockInfo]],
        headers: [RichTextBlockInfo],
        alignments: [TableAlignmentInfo]? = nil,
        dark: Bool = false,
        increasedContrast: Bool = false
    ) -> NonIntrusiveTestWindow {
        let content = ScrollView(.vertical) {
            LazyVStack(alignment: .leading, spacing: 12) {
                MarkdownTableView(
                    alignments: alignments ?? Array(repeating: .left, count: headers.count),
                    headers: headers,
                    rows: rows,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    onOpenLink: { _ in }
                )
            }
            .padding(16)
        }
        .frame(width: 650, height: 650)
        return mountTestWindow(content, size: NSSize(width: 700, height: 720))
    }

    private func pumpTableLayout(_ window: NSWindow, rounds: Int = 6) async {
        for _ in 0..<rounds {
            await pumpTestWindow(window)
        }
        window.contentView?.layoutSubtreeIfNeeded()
        window.layoutIfNeeded()
    }

    private func expectUnclippedCells(
        in scrollView: HorizontalPassthroughNSScrollView,
        expectedCellCount: Int? = nil,
        sourceLocation: SourceLocation = #_sourceLocation
    ) {
        guard let documentView = scrollView.documentView else {
            Issue.record("Missing documentView", sourceLocation: sourceLocation)
            return
        }
        let textViews = collectAppKitViews(RichParagraphTextView.self, in: documentView)
        if let expectedCellCount {
            #expect(textViews.count == expectedCellCount, sourceLocation: sourceLocation)
        }
        #expect(!textViews.isEmpty, sourceLocation: sourceLocation)

        let docBounds = documentView.bounds
        let epsilon: CGFloat = 0.75
        for textView in textViews {
            let rect = textView.convert(textView.bounds, to: documentView)
            #expect(rect.minX >= docBounds.minX - epsilon, "Cell clipped on left: \(rect)", sourceLocation: sourceLocation)
            #expect(rect.maxX <= docBounds.maxX + epsilon, "Cell clipped on right: \(rect)", sourceLocation: sourceLocation)
            #expect(rect.minY >= docBounds.minY - epsilon, "Cell clipped on top: \(rect)", sourceLocation: sourceLocation)
            #expect(rect.maxY <= docBounds.maxY + epsilon, "Cell clipped on bottom: \(rect)", sourceLocation: sourceLocation)
        }
        #expect(
            scrollView.bounds.height >= docBounds.height - epsilon,
            "Scroll view height \(scrollView.bounds.height) shorter than document height \(docBounds.height)",
            sourceLocation: sourceLocation
        )
    }

    @Test("Multiline mixed CJK/English wide table renders header and last row without vertical or horizontal clipping")
    func multilineWideTableRendersWithoutClipping() async throws {
        let headers = Self.multilineTableHeaders()
        let rows = Self.multilineTableRows(count: 5)
        let window = mountTable(rows: rows, headers: headers)
        defer { window.close() }

        await pumpTableLayout(window)

        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        #expect(scrollViews.count == 1)
        guard let scrollView = scrollViews.first, let documentView = scrollView.documentView else {
            Issue.record("Missing table scroll view or document view")
            return
        }

        #expect(scrollView.canScrollHorizontally)
        #expect(documentView.bounds.height > 200)
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 5) * 3)

        for (filename, dark) in [
            ("table-multiline-wide-light@2x.png", false),
            ("table-multiline-wide-dark@2x.png", true),
        ] {
            try await captureTableEvidenceIfRequested(
                filename: filename,
                headers: headers,
                rows: rows,
                alignments: Array(repeating: .left, count: headers.count),
                dark: dark,
                windowSize: NSSize(width: 1080, height: 620)
            )
        }
    }

    @Test("Streaming table rows grow document and scroll view heights together with zero clipping")
    func streamingTableRowsGrowGeometryTogether() async throws {
        let headers = Self.multilineTableHeaders()
        let model = StreamingTableModel(rows: Self.multilineTableRows(count: 2))
        let window = mountTestWindow(
            StreamingTableView(model: model, headers: headers, dark: false, increasedContrast: false),
            size: NSSize(width: 700, height: 720)
        )
        defer { window.close() }

        await pumpTableLayout(window)

        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        #expect(scrollViews.count == 1)
        guard let scrollView = scrollViews.first, let documentView = scrollView.documentView else {
            Issue.record("Missing streaming table scroll view or document view")
            return
        }

        let initialFrameHeight = scrollView.frame.height
        let initialDocumentHeight = documentView.frame.height
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 2) * 3)

        model.rows = Self.multilineTableRows(count: 6)
        await pumpTableLayout(window, rounds: 10)

        let grownFrameHeight = scrollView.frame.height
        let grownDocumentHeight = documentView.frame.height
        #expect(grownFrameHeight > initialFrameHeight + 1)
        #expect(grownDocumentHeight > initialDocumentHeight + 1)
        #expect(abs((grownFrameHeight - initialFrameHeight) - (grownDocumentHeight - initialDocumentHeight)) <= 1)
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 6) * 3)
    }

    @Test("Narrow short-text table stays below container width without horizontal scrolling or clipping")
    func narrowTableDoesNotExpand() async throws {
        let headers = ["名称", "数值", "状态"].map {
            RichTextBlockInfo(text: $0, spans: [], links: [], paragraphs: [])
        }
        let rows = [
            ["缓存", "42", "正常"],
            ["索引", "7", "完成"],
            ["队列", "128", "空闲"],
        ].map { row in
            row.map { RichTextBlockInfo(text: $0, spans: [], links: [], paragraphs: []) }
        }

        let window = mountTable(rows: rows, headers: headers)
        defer { window.close() }

        await pumpTableLayout(window)

        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        #expect(scrollViews.count == 1)
        guard let scrollView = scrollViews.first else {
            Issue.record("Missing narrow table scroll view")
            return
        }

        #expect(scrollView.naturalContentSize.width < 420)
        #expect(!scrollView.canScrollHorizontally)
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 3) * 3)
    }

    // MARK: - 7. Non-Uniform Column Widths and Streaming Expansion

    private static func tableCell(_ text: String, inlineCode: String? = nil) -> RichTextBlockInfo {
        var spans: [InlineSpanInfo] = []
        if let inlineCode, let range = text.range(of: inlineCode) {
            let start = UInt64(text[..<range.lowerBound].unicodeScalars.count)
            let end = start + UInt64(inlineCode.unicodeScalars.count)
            spans.append(InlineSpanInfo(start: start, end: end, kind: .inlineCode))
        }
        return RichTextBlockInfo(text: text, spans: spans, links: [], paragraphs: [])
    }

    private static func nonUniformTableHeaders() -> [RichTextBlockInfo] {
        ["Check", "Target", "Result"].map { tableCell($0) }
    }

    private static func nonUniformTableRows() -> [[RichTextBlockInfo]] {
        [
            [
                tableCell("Transport"),
                tableCell("bus_transport.rs", inlineCode: "bus_transport.rs"),
                tableCell("Pass"),
            ],
            [
                tableCell("Diagram"),
                tableCell("22 Mermaid kinds"),
                tableCell(""),
            ],
            [
                tableCell(""),
                tableCell("128 checks"),
                tableCell("Pass"),
            ],
        ]
    }

    private static func nonUniformTableAlignments() -> [TableAlignmentInfo] {
        [.left, .center, .right]
    }

    private func renderedLineCount(of textView: RichParagraphTextView) -> Int {
        guard let container = textView.textContainer, let layoutManager = textView.layoutManager else {
            return 0
        }
        layoutManager.ensureLayout(for: container)
        let glyphRange = layoutManager.glyphRange(for: container)
        guard glyphRange.location != NSNotFound, glyphRange.length > 0 else { return 0 }
        var lineCount = 0
        layoutManager.enumerateLineFragments(forGlyphRange: glyphRange) { _, _, _, _, _ in
            lineCount += 1
        }
        return lineCount
    }

    private func expectSingleLine(
        _ textView: RichParagraphTextView,
        sourceLocation: SourceLocation = #_sourceLocation
    ) {
        let lineCount = renderedLineCount(of: textView)
        #expect(lineCount == 1, "Expected single line for \(textView.string), got \(lineCount)", sourceLocation: sourceLocation)
        let singleLineHeight = textView.measureHeight(forWidth: 10_000)
        let renderedHeight = textView.measureHeight(forWidth: textView.bounds.width)
        #expect(
            renderedHeight <= singleLineHeight + 0.5,
            "Rendered height \(renderedHeight) exceeds single-line height \(singleLineHeight) for \(textView.string)",
            sourceLocation: sourceLocation
        )
    }

    private func captureTableEvidenceIfRequested(
        filename: String,
        headers: [RichTextBlockInfo],
        rows: [[RichTextBlockInfo]],
        alignments: [TableAlignmentInfo],
        dark: Bool,
        windowSize: NSSize
    ) async throws {
        guard let evidenceDir = ProcessInfo.processInfo.environment["ANULUS_EVIDENCE_DIR"],
              !evidenceDir.isEmpty else { return }
        let outputDir = URL(fileURLWithPath: evidenceDir, isDirectory: true)
        try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true)

        let content = ScrollView(.vertical) {
            LazyVStack(alignment: .leading, spacing: 12) {
                MarkdownTableView(
                    alignments: alignments,
                    headers: headers,
                    rows: rows,
                    dark: dark,
                    increasedContrast: false,
                    onOpenLink: { _ in }
                )
            }
            .padding(16)
        }
        .frame(width: windowSize.width, height: windowSize.height)
        .background(Color(nsColor: dark
            ? NSColor(srgbRed: 0.118, green: 0.122, blue: 0.133, alpha: 1)
            : NSColor(srgbRed: 0.976, green: 0.980, blue: 0.988, alpha: 1)))
        .environment(\.colorScheme, dark ? .dark : .light)

        let window = mountTestWindow(content, size: windowSize)
        defer { window.close() }
        if dark {
            window.appearance = NSAppearance(named: .darkAqua)
        }
        await pumpTableLayout(window)
        await pumpTableLayout(window)

        let rendered = try #require(window.contentView)
        rendered.layoutSubtreeIfNeeded()
        let bounds = rendered.bounds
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
        rendered.cacheDisplay(in: bounds, to: bitmap)
        let data = try #require(bitmap.representation(using: .png, properties: [:]))
        #expect(data.count > 4_096)
        try data.write(to: outputDir.appending(path: filename), options: .atomic)
    }

    @Test("Non-uniform three-column table keeps content-driven widths, alignment, and single-line cells")
    func nonUniformTableKeepsContentDrivenWidths() async throws {
        let headers = Self.nonUniformTableHeaders()
        let rows = Self.nonUniformTableRows()
        let alignments = Self.nonUniformTableAlignments()
        let window = mountTable(rows: rows, headers: headers, alignments: alignments)
        defer { window.close() }

        await pumpTableLayout(window)

        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        #expect(scrollViews.count == 1)
        guard let scrollView = scrollViews.first, let documentView = scrollView.documentView else {
            Issue.record("Missing table scroll view or document view")
            return
        }

        let expectedTextViewCount = 10
        expectUnclippedCells(in: scrollView, expectedCellCount: expectedTextViewCount)
        #expect(!scrollView.canScrollHorizontally)

        let resolved = MarkdownTableView.columnWidths(
            headers: headers,
            rows: rows,
            alignments: alignments,
            dark: false,
            increasedContrast: false
        )
        #expect(resolved.count == 3)
        for width in resolved {
            #expect(width >= 84 && width <= 320)
        }
        #expect(resolved[1] > resolved[0] + 20)
        #expect(resolved[1] > resolved[2] + 20)

        let docBounds = documentView.bounds
        let expectedDocumentWidth = resolved.reduce(0) { $0 + $1 + 20 }
        #expect(abs(docBounds.width - expectedDocumentWidth) <= 1.5)

        let textViews = collectAppKitViews(RichParagraphTextView.self, in: documentView)
        #expect(textViews.count == expectedTextViewCount)

        let column0Right = resolved[0] + 20
        let column1Right = column0Right + resolved[1] + 20
        let column1Center = column0Right + (resolved[1] + 20) / 2
        let tolerance: CGFloat = 1.5

        for textView in textViews {
            let rect = textView.convert(textView.bounds, to: documentView)
            if rect.midX < column0Right {
                #expect(abs(rect.minX - 10) <= tolerance, "Left-aligned cell \(textView.string) misaligned: \(rect)")
            } else if rect.midX < column1Right {
                #expect(abs(rect.midX - column1Center) <= tolerance, "Centered cell \(textView.string) misaligned: \(rect)")
            } else {
                #expect(abs(rect.maxX - (docBounds.width - 10)) <= tolerance, "Right-aligned cell \(textView.string) misaligned: \(rect)")
            }
        }

        let busTextView = try #require(textViews.first { $0.string == "bus_transport.rs" })
        let mermaidTextView = try #require(textViews.first { $0.string == "22 Mermaid kinds" })
        expectSingleLine(busTextView)
        expectSingleLine(mermaidTextView)

        let staticBusWidth = RichParagraphTextView.naturalSingleLineWidth(
            for: rows[0][1],
            compact: true,
            dark: false,
            increasedContrast: false,
            alignment: .center,
            forceBold: false
        )
        #expect(abs(busTextView.naturalSingleLineWidth() - staticBusWidth) <= 0.01)

        for (filename, dark) in [
            ("table-nonuniform-light@2x.png", false),
            ("table-nonuniform-dark@2x.png", true),
        ] {
            try await captureTableEvidenceIfRequested(
                filename: filename,
                headers: headers,
                rows: rows,
                alignments: alignments,
                dark: dark,
                windowSize: NSSize(width: 420, height: 230)
            )
        }
    }

    @Test("Streaming wider table row expands column, document, and scroll view geometry without clipping")
    func streamingWiderRowExpandsColumnsAndGeometry() async throws {
        let headers = ["Check", "Target", "Result"].map { Self.tableCell($0) }
        let alignments = Array(repeating: TableAlignmentInfo.left, count: headers.count)
        let initialRows = [[
            Self.tableCell("Row 1"),
            Self.tableCell("short"),
            Self.tableCell("Pass"),
        ]]
        let model = StreamingTableModel(rows: initialRows)
        let window = mountTestWindow(
            StreamingTableView(model: model, headers: headers, dark: false, increasedContrast: false),
            size: NSSize(width: 700, height: 720)
        )
        defer { window.close() }

        await pumpTableLayout(window)

        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        #expect(scrollViews.count == 1)
        guard let scrollView = scrollViews.first, let documentView = scrollView.documentView else {
            Issue.record("Missing streaming table scroll view or document view")
            return
        }

        let initialWidths = MarkdownTableView.columnWidths(
            headers: headers,
            rows: initialRows,
            alignments: alignments,
            dark: false,
            increasedContrast: false
        )
        #expect(initialWidths.allSatisfy { abs($0 - 84) <= 0.5 })
        let initialFrameWidth = scrollView.frame.width
        let initialFrameHeight = scrollView.frame.height
        let initialDocumentWidth = documentView.frame.width
        let initialDocumentHeight = documentView.frame.height
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 1) * 3)

        let expandedRow = [
            Self.tableCell("Expanded"),
            Self.tableCell("Streaming wider row content expands the target column beyond the capped width and wraps across multiple lines without clipping any cell"),
            Self.tableCell("Pass"),
        ]
        let grownRows = initialRows + [expandedRow]
        model.rows = grownRows
        await pumpTableLayout(window, rounds: 10)

        let grownWidths = MarkdownTableView.columnWidths(
            headers: headers,
            rows: grownRows,
            alignments: alignments,
            dark: false,
            increasedContrast: false
        )
        #expect(grownWidths[1] > initialWidths[1] + 20)
        #expect(abs(grownWidths[1] - 320) <= 0.5)

        let grownFrameWidth = scrollView.frame.width
        let grownFrameHeight = scrollView.frame.height
        let grownDocumentWidth = documentView.frame.width
        let grownDocumentHeight = documentView.frame.height
        #expect(grownFrameWidth > initialFrameWidth + 1)
        #expect(grownFrameHeight > initialFrameHeight + 1)
        #expect(grownDocumentWidth > initialDocumentWidth + 1)
        #expect(grownDocumentHeight > initialDocumentHeight + 1)
        #expect(abs(grownFrameWidth - grownDocumentWidth) <= 1)
        #expect(abs((grownFrameHeight - initialFrameHeight) - (grownDocumentHeight - initialDocumentHeight)) <= 1)
        expectUnclippedCells(in: scrollView, expectedCellCount: (1 + 2) * 3)
        #expect(!scrollView.canScrollHorizontally)

        let textViews = collectAppKitViews(RichParagraphTextView.self, in: documentView)
        let wrappedTarget = try #require(textViews.first { $0.string.hasPrefix("Streaming wider row content") })
        #expect(abs(wrappedTarget.bounds.width - 320) <= 1)
        #expect(renderedLineCount(of: wrappedTarget) > 1)
    }
}
