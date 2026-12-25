import AnulusCore
import AppKit
import CoreGraphics
import CoreText
import Foundation
import SwiftUI
import Testing
import os
@testable import AnulusUI

@Suite("Wave 2 Convergence Regressions (M-03, M-04, M-06, M-07, M-10, M-11, M-12, M-13, M-15)")
@MainActor
struct Wave2ConvergenceTests {
    // MARK: - 1. M-03: StatsStore Derived Caches & Search Index

    @Test("M-03: StatsStore caches module snapshots and search index across UI toggles and refreshes cleanly on report/filter updates")
    func statsStoreDerivedCachesAndSearchIndex() async throws {
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        let baseReport = Self.makeStatsReport(runCount: 60, tagPrefix: "alpha")
        let store = StatsStore(host: nil)
        store.report = baseReport
        let initialGeneration = store.reportGeneration
        let tz = TimeZone(identifier: "Asia/Shanghai") ?? .current

        // Populate all derived module caches once.
        let overview1 = try #require(store.overviewSnapshot())
        let usage1 = try #require(store.usageSnapshot(timeZone: tz))
        let donut1 = try #require(store.breakdownDonutSnapshot(for: .modelFamily, timeZone: tz))
        let quality1 = try #require(store.qualitySnapshot())
        let rhythm1 = try #require(store.rhythmSnapshot(timeZone: tz))
        let filtered1 = store.filteredRunsSnapshot()

        #expect(overview1.roleSlices.reduce(0) { $0 + $1.runCount } == 60)
        #expect(overview1.executionSummary.totalCount > 0)
        #expect(filtered1.count == 60)
        #expect(store.overviewComputationCount == 1)
        #expect(store.usageComputationCount == 1)
        #expect(store.breakdownDonutComputationCount == 1)
        #expect(store.qualityComputationCount == 1)
        #expect(store.rhythmComputationCount == 1)
        #expect(store.runsIndexBuildCount == 1)
        #expect(store.runsFilterComputationCount == 1)

        // UI-only toggles (expanding rows/families, switching trendMetric or section) must hit caches with zero recomputation.
        store.toggleRunExpanded("evt-0")
        store.toggleRunExpanded("evt-1")
        store.toggleRunExpanded("evt-0")
        store.toggleFamilyExpanded("family-a")
        store.trendMetric = .cost
        store.trendMetric = .tokens
        store.selectedSection = .runs
        store.selectedSection = .overview

        #expect(store.overviewSnapshot() == overview1)
        #expect(store.usageSnapshot(timeZone: tz) == usage1)
        #expect(store.breakdownDonutSnapshot(for: .modelFamily, timeZone: tz) == donut1)
        #expect(store.qualitySnapshot() == quality1)
        #expect(store.rhythmSnapshot(timeZone: tz) == rhythm1)
        #expect(store.filteredRunsSnapshot() == filtered1)

        #expect(store.overviewComputationCount == 1)
        #expect(store.usageComputationCount == 1)
        #expect(store.breakdownDonutComputationCount == 1)
        #expect(store.qualityComputationCount == 1)
        #expect(store.rhythmComputationCount == 1)
        #expect(store.runsIndexBuildCount == 1)
        #expect(store.runsFilterComputationCount == 1)

        // Changing status/search filters reuses the pre-built search index and deduplicates normalized queries.
        store.runsStatusFilter = .passed
        let passedOnly = store.filteredRunsSnapshot()
        #expect(!passedOnly.isEmpty)
        #expect(passedOnly.allSatisfy { $0.latestEvent == .verifyPassed || $0.latestEvent == .delivered })
        #expect(store.runsIndexBuildCount == 1)
        #expect(store.runsFilterComputationCount == 2)

        store.runsSearchText = "  ALPHA-04  "
        let matched1 = store.filteredRunsSnapshot()
        #expect(matched1.count == 1)
        #expect(matched1.first?.taskId == "ALPHA-04")
        #expect(store.runsIndexBuildCount == 1)
        #expect(store.runsFilterComputationCount == 3)

        // Equivalent normalized query must hit cachedFilteredRuns.
        store.runsSearchText = "alpha-04"
        let matched2 = store.filteredRunsSnapshot()
        #expect(matched2 == matched1)
        #expect(store.runsFilterComputationCount == 3)

        // Updating the report bumps reportGeneration and refreshes all derived snapshots accurately.
        let updatedReport = Self.makeStatsReport(runCount: 24, tagPrefix: "beta")
        store.runsStatusFilter = .all
        store.runsSearchText = ""
        store.report = updatedReport
        #expect(store.reportGeneration == initialGeneration &+ 1)

        let overview2 = try #require(store.overviewSnapshot())
        let filtered2 = store.filteredRunsSnapshot()
        #expect(overview2.roleSlices.reduce(0) { $0 + $1.runCount } == 24)
        #expect(filtered2.count == 24)
        #expect(filtered2.first?.taskId.hasPrefix("BETA-") == true)
        #expect(store.parsedTimestamp(forEventId: "evt-0") != nil)
        #expect(store.overviewComputationCount == 2)
        #expect(store.runsIndexBuildCount == 2)

        // Reload via host precomputes overview and runsIndex off the main thread so initial reads are instant cache hits.
        let stubHost = StatsReloadStubHost(report: updatedReport)
        let reloadedStore = StatsStore(host: stubHost)
        await reloadedStore.reload()
        #expect(reloadedStore.overviewSnapshot()?.roleSlices.reduce(0) { $0 + $1.runCount } == 24)
        #expect(reloadedStore.runsSearchIndex()?.sortedEntries.count == 24)
        #expect(reloadedStore.overviewComputationCount == 0)
        #expect(reloadedStore.runsIndexBuildCount == 0)
    }

    // MARK: - 2. M-04: LineOffsetIndex Binary Search, Incremental Edits & FileInspectorStore Cache

    @Test("M-04: LineOffsetIndex matches linear scan across 20,000+ UTF-8/Emoji lines, patches edits incrementally, and FileInspectorStore caches draftLineCount/isDirty")
    func lineOffsetIndexBinaryLookupAndInspectorCaches() async throws {
        // Construct 20,400 lines mixing ASCII, CJK, surrogate-pair emojis, empty lines, and CRLF.
        var builder: [String] = []
        builder.reserveCapacity(20_400)
        for idx in 0..<20_400 {
            switch idx % 5 {
            case 0:
                builder.append("line \(idx): let value = \"中文测试 \(idx)\"")
            case 1:
                builder.append("emoji \(idx) 🚀👨‍👩‍👧‍👦🎉 end")
            case 2:
                builder.append("")
            case 3:
                builder.append("crlf \(idx) 🌈\r")
            default:
                builder.append("ascii-row-\(idx)")
            }
        }
        let text = builder.joined(separator: "\n")
        let nsText = text as NSString
        let index = LineOffsetIndex(text)

        #expect(index.lineCount == 20_400)
        let expectedLFLineCount = text.utf8.reduce(1) { $0 + ($1 == 0x0A ? 1 : 0) }
        #expect(index.lfLineCount == expectedLFLineCount)

        // Reference linear line-number resolver using NSString.lineRange(for:).
        func linearLineNumber(in ns: NSString, at utf16Offset: Int) -> Int {
            let clamped = min(max(0, utf16Offset), ns.length)
            var line = 1
            var pos = 0
            while pos < clamped {
                let range = ns.lineRange(for: NSRange(location: pos, length: 0))
                let end = NSMaxRange(range)
                if clamped < end {
                    return line
                }
                if end == clamped {
                    if end > pos {
                        let last = ns.character(at: end - 1)
                        if last == 0x000A || last == 0x000D || last == 0x2028 || last == 0x2029 {
                            return line + 1
                        }
                    }
                    return line
                }
                line += 1
                pos = end
            }
            return line
        }

        // Verify start, end, line boundaries, surrogate-pair interiors, and evenly spaced offsets across 20,400 lines.
        var probeOffsets: [Int] = [0, 1, 2, nsText.length - 1, nsText.length]
        for line in [1, 2, 3, 4, 5, 100, 1000, 5000, 10_000, 15_000, 20_398, 20_399, 20_400] {
            let range = try #require(index.utf16Range(forLine: line))
            probeOffsets.append(range.location)
            if range.length > 1 {
                probeOffsets.append(range.location + 1)
                probeOffsets.append(range.location + range.length / 2)
                probeOffsets.append(NSMaxRange(range) - 1)
            }
            probeOffsets.append(NSMaxRange(range))
        }
        let step = max(1, nsText.length / 80)
        for off in stride(from: 0, through: nsText.length, by: step) {
            probeOffsets.append(off)
        }
        for offset in probeOffsets {
            #expect(
                index.lineNumber(forUTF16Offset: offset) == linearLineNumber(in: nsText, at: offset),
                "Mismatch at UTF-16 offset \(offset)"
            )
        }

        // Incremental applyEdit verification across multi-line insert, delete, CRLF splice, and emoji replacement.
        let mutable = NSMutableString(string: "first line\nsecond 🚀 line\r\nthird 中文\nfourth\n")
        var liveIndex = LineOffsetIndex(nsString: mutable)
        let edits: [(NSRange, String)] = [
            (NSRange(location: 6, length: 4), "inserted\nmulti 🎉\nblock"),
            (NSRange(location: 0, length: 0), "prefix\n"),
            (NSRange(location: 14, length: 12), ""),
            (NSRange(location: mutable.length - 1, length: 0), "tail\r\nmore\n"),
            (NSRange(location: 5, length: 3), "\r"),
        ]
        for (range, replacement) in edits {
            let safeLoc = min(range.location, mutable.length)
            let safeLen = min(range.length, mutable.length - safeLoc)
            let clamped = NSRange(location: safeLoc, length: safeLen)
            let oldLen = mutable.length
            mutable.replaceCharacters(in: clamped, with: replacement)
            let delta = mutable.length - oldLen
            let editedRange = NSRange(location: clamped.location, length: (replacement as NSString).length)
            liveIndex.applyEdit(in: mutable, editedRange: editedRange, changeInLength: delta)

            let rebuilt = LineOffsetIndex(nsString: mutable)
            #expect(liveIndex == rebuilt)
            #expect(liveIndex.lfLineCount == rebuilt.lfLineCount)
        }

        // Highlight degradation classifier thresholds (> 512 KB and > 16 KiB single line).
        #expect(SourceEditorTextView.highlightMode(for: "let x = 1\nlet y = 2\n") == .full)
        let largeMultiLine = String(repeating: "let row = 42\n", count: 45_000)
        #expect(largeMultiLine.utf8.count > SourceEditorTextView.fullHighlightMaxBytes)
        #expect(SourceEditorTextView.highlightMode(for: largeMultiLine) == .visibleWindow)
        let hugeSingleLine = String(repeating: "a", count: SourceEditorTextView.maxSingleLineBytes + 128)
        #expect(SourceEditorTextView.highlightMode(for: hugeSingleLine) == .skipLongLine)

        // FileInspectorStore cached draftLineCount, isDirty, draftRevision, and teardown().
        let tempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-wave2-m04-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let fileURL = tempDir.appending(path: "sample.swift")
        let initialText = "line 1\nline 2 🚀\nline 3 中文\n"
        try initialText.write(to: fileURL, atomically: true, encoding: .utf8)

        let inspector = FileInspectorStore()
        await inspector.openFile(at: fileURL, line: nil, preferredMode: .source)
        #expect(!inspector.isDirty)
        #expect(inspector.draftLineCount == 4)
        let rev0 = inspector.draftRevision

        inspector.updateDraftTextFromEditor(initialText + "line 4\nline 5", lineCount: 5)
        #expect(inspector.isDirty)
        #expect(inspector.draftLineCount == 5)
        #expect(inspector.draftRevision == rev0 &+ 1)

        // Reverting back to exact original text clears isDirty and restores line count.
        inspector.updateDraftTextFromEditor(initialText, lineCount: 4)
        #expect(!inspector.isDirty)
        #expect(inspector.draftLineCount == 4)

        // teardown() cancels passive polling without wiping unsaved user draft.
        inspector.updateDraftTextFromEditor(initialText + "// unsaved", lineCount: 4)
        inspector.teardown()
        #expect(inspector.isDirty)
        #expect(inspector.draftText.hasSuffix("// unsaved"))
    }

    // MARK: - 3. M-06: Wide Table Virtualization, Double-Pointer Slices & Cached Measurement

    @Test("M-06: 300x5 table virtualizes without RichParagraphTextView explosion, slices(from:) matches naive reference, measureHeight caches, and HorizontalPassthroughScrollView skips redundant layout measures")
    func wideTableVirtualizationSlicesAndMeasurementCaches() async throws {
        TestWindowSupport.ensureBackgroundHost()

        // 1. 300 x 5 wide table mounted in a real background window must instantiate << 1500 RichParagraphTextViews (0 via lightweight SwiftUI Text).
        let headers: [RichTextBlockInfo] = (0..<5).map { col in
            RichTextBlockInfo(text: "Col \(col)", spans: [], links: [], paragraphs: [])
        }
        let rows: [[RichTextBlockInfo]] = (0..<300).map { row in
            (0..<5).map { col in
                let label = row == 120 && col == 1
                    ? String(repeating: "ultra-wide-cell-beyond-80-sample-", count: 12)
                    : "R\(row)-C\(col) 数据"
                return RichTextBlockInfo(
                    text: label,
                    spans: col == 0 ? [InlineSpanInfo(start: 0, end: UInt64(label.unicodeScalars.count), kind: .inlineCode)] : [],
                    links: [],
                    paragraphs: []
                )
            }
        }
        let alignments: [TableAlignmentInfo] = [.left, .center, .right, .left, .right]

        let tableView = ScrollView(.vertical) {
            MarkdownTableView(
                alignments: alignments,
                headers: headers,
                rows: rows,
                dark: false,
                increasedContrast: false,
                onOpenLink: { _ in }
            )
            .padding(12)
        }
        .frame(width: 820, height: 560)

        let window = mountTestWindow(tableView, size: NSSize(width: 820, height: 560))
        defer { window.close() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let richTextViews = collectAppKitViews(RichParagraphTextView.self, in: window.contentView)
        #expect(richTextViews.count < 100, "Expected bounded RichParagraphTextView count for 300x5 table, got \(richTextViews.count)")
        #expect(richTextViews.isEmpty)

        // Column widths are cached and capped to the first 80 rows (row 120 wide text must not inflate column 1).
        let widthsFull = MarkdownTableView.columnWidths(
            headers: headers,
            rows: rows,
            alignments: alignments,
            dark: false,
            increasedContrast: false
        )
        let widthsFirst80 = MarkdownTableView.columnWidths(
            headers: headers,
            rows: Array(rows.prefix(80)),
            alignments: alignments,
            dark: false,
            increasedContrast: false
        )
        #expect(widthsFull == widthsFirst80)
        #expect(widthsFull.count == 5)

        // 2. HorizontalPassthroughNSScrollView.layout() does not re-measure when width & contentVersion are unchanged.
        let scrollViews = collectAppKitViews(HorizontalPassthroughNSScrollView.self, in: window.contentView)
        let scrollView = try #require(scrollViews.first)
        let initialMeasureCount = scrollView.naturalSizeMeasureCount
        scrollView.layout()
        scrollView.layout()
        #expect(scrollView.naturalSizeMeasureCount == initialMeasureCount)

        // Changing width triggers a single fresh measurement.
        scrollView.setFrameSize(NSSize(width: scrollView.bounds.width + 48, height: scrollView.bounds.height))
        scrollView.layout()
        #expect(scrollView.naturalSizeMeasureCount == initialMeasureCount + 1)

        // 3. Double-pointer RichTextAttributedBuilder.slices(from:) matches naive O(P * (S + L)) reference exactly.
        let sampleText = "Heading 中文\nBody **bold** `code` 🚀 link\n> Quote line\n- List item end"
        let scalarCount = UInt64(sampleText.unicodeScalars.count)
        let p0End: UInt64 = 10
        let p1Start: UInt64 = 11
        let p1End: UInt64 = 39
        let p2Start: UInt64 = 40
        let p2End: UInt64 = 52
        let p3Start: UInt64 = 53
        let p3End: UInt64 = scalarCount
        let block = RichTextBlockInfo(
            text: sampleText,
            spans: [
                // Deliberately out of order, nested, and cross-paragraph spans.
                InlineSpanInfo(start: 35, end: 58, kind: .italic),
                InlineSpanInfo(start: 0, end: p0End, kind: .heading(level: 2)),
                InlineSpanInfo(start: 16, end: 24, kind: .bold),
                InlineSpanInfo(start: 18, end: 22, kind: .inlineCode),
                InlineSpanInfo(start: 5, end: 50, kind: .strikethrough),
                InlineSpanInfo(start: p3Start + 2, end: p3End, kind: .muted),
            ],
            links: [
                LinkSpanInfo(start: 42, end: 47, destination: "docs/a.md", target: .localPath(path: "docs/a.md", line: nil, col: nil)),
                LinkSpanInfo(start: 33, end: 39, destination: "https://example.com", target: .externalUri(uri: "https://example.com")),
            ],
            paragraphs: [
                ParagraphInfo(start: 0, end: p0End, indentLevel: 0, headingLevel: 2, isQuote: false, isListItem: false),
                ParagraphInfo(start: p1Start, end: p1End, indentLevel: 0, headingLevel: nil, isQuote: false, isListItem: false),
                ParagraphInfo(start: p2Start, end: p2End, indentLevel: 1, headingLevel: nil, isQuote: true, isListItem: false),
                ParagraphInfo(start: p3Start, end: p3End, indentLevel: 1, headingLevel: nil, isQuote: false, isListItem: true),
            ]
        )
        let fastSlices = RichTextAttributedBuilder.slices(from: block)
        let naiveSlices = Self.naiveSlices(from: block)
        #expect(fastSlices.count == naiveSlices.count)
        for (lhs, rhs) in zip(fastSlices, naiveSlices) {
            #expect(lhs.text == rhs.text)
            #expect(lhs.indentLevel == rhs.indentLevel)
            #expect(lhs.headingLevel == rhs.headingLevel)
            #expect(lhs.isQuote == rhs.isQuote)
            #expect(lhs.isListItem == rhs.isListItem)
            #expect(Set(lhs.spans) == Set(rhs.spans))
            #expect(Set(lhs.links) == Set(rhs.links))
        }

        // 4. RichParagraphTextView.measureHeight(forWidth:) hits cache on same width, recalculates on width change, and keeps container width.
        let storage = NSTextStorage()
        let layoutManager = RichInlinePillLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 260, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = false
        layoutManager.addTextContainer(container)
        storage.addLayoutManager(layoutManager)
        final class DummyTextViewDelegate: NSObject, NSTextViewDelegate {}
        let dummyDelegate = DummyTextViewDelegate()
        let paragraphView = RichParagraphTextView.makeReadOnly(textContainer: container, delegate: dummyDelegate)
        let longSlice = RichParagraphSlice(
            text: String(repeating: "SwiftUI CoreText layout verification text ", count: 8),
            spans: [],
            links: [],
            indentLevel: 0,
            headingLevel: nil,
            isQuote: false,
            isListItem: false
        )
        let attributed = RichTextAttributedBuilder.attributedString(
            for: longSlice,
            compact: false,
            dark: false,
            increasedContrast: false
        )
        storage.setAttributedString(attributed)
        paragraphView.invalidateHeightCache()

        let insetW = paragraphView.textContainerInset.width * 2
        let h240First = paragraphView.measureHeight(forWidth: 240)
        #expect(paragraphView.heightLayoutComputationCount == 1)
        let h240Second = paragraphView.measureHeight(forWidth: 240)
        #expect(h240Second == h240First)
        #expect(paragraphView.heightLayoutComputationCount == 1)
        #expect(abs((paragraphView.textContainer?.containerSize.width ?? 0) - (240 - insetW)) < 0.5)

        let h120 = paragraphView.measureHeight(forWidth: 120)
        #expect(h120 > h240First)
        #expect(paragraphView.heightLayoutComputationCount == 2)
        #expect(abs((paragraphView.textContainer?.containerSize.width ?? 0) - (120 - insetW)) < 0.5)

        let hSingleLine = paragraphView.measureHeight(forWidth: 10_000)
        #expect(hSingleLine < h240First)
        #expect(paragraphView.heightLayoutComputationCount == 3)
    }

    // MARK: - 4. M-07 & M-12: MarkdownRenderPipeline Retry/Single-Flight, Width-Independent Cache Key & Mermaid Prep

    @Test("M-07/M-12: MarkdownRenderPipeline retries after init error, serializes concurrent cold start, ignores width for plain Markdown, and prepares Mermaid off body")
    func markdownEngineRetryConcurrencyAndCacheKeys() async throws {
        // 1. Transient first-init failure returns fallback without permanently poisoning future retries.
        let attemptCount = OSAllocatedUnfairLock(initialState: 0)
        struct TransientInitError: Error {}

        let retryPipeline = MarkdownRenderPipeline(engineFactory: {
            let attempt = attemptCount.withLock { value -> Int in
                value += 1
                return value
            }
            if attempt == 1 {
                throw TransientInitError()
            }
            return try MarkdownEngineHandle()
        })

        let firstResult = await retryPipeline.prepare(
            source: "# Recovered Heading\n\nSome **bold** copy",
            mmd: false,
            dark: false,
            contentWidth: 520,
            compact: false,
            baseDir: nil
        )
        #expect(attemptCount.withLock { $0 } == 1)
        #expect(retryPipeline.cachedEntryCount == 0)
        if case let .richText(rawBlock) = firstResult.blocks.first {
            #expect(rawBlock.text.contains("**bold**"))
        } else {
            Issue.record("Expected fallback plain richText block on init failure")
        }

        // Attempt 2 retries initialization, succeeds, and produces parsed Markdown blocks.
        let secondResult = await retryPipeline.prepare(
            source: "# Recovered Heading\n\nSome **bold** copy",
            mmd: false,
            dark: false,
            contentWidth: 520,
            compact: false,
            baseDir: nil
        )
        #expect(attemptCount.withLock { $0 } == 2)
        #expect(retryPipeline.cachedEntryCount == 1)
        if case let .richText(parsedBlock) = secondResult.blocks.first {
            #expect(!parsedBlock.text.contains("**bold**"))
            #expect(!parsedBlock.spans.isEmpty)
        } else {
            Issue.record("Expected parsed Markdown richText block after retry")
        }

        // 2. Concurrent cold-start callers serialize engine creation and execute engineFactory strictly once.
        let concurrentCalls = OSAllocatedUnfairLock(initialState: 0)
        let concurrentPipeline = MarkdownRenderPipeline(engineFactory: {
            concurrentCalls.withLock { $0 += 1 }
            usleep(40_000)
            return try MarkdownEngineHandle()
        })

        await withTaskGroup(of: Int.self) { group in
            for idx in 0..<8 {
                group.addTask {
                    let result = await concurrentPipeline.prepare(
                        source: "Paragraph \(idx) with `code`",
                        mmd: false,
                        dark: false,
                        contentWidth: 480,
                        compact: false,
                        baseDir: nil
                    )
                    return result.blocks.count
                }
            }
            for await blockCount in group {
                #expect(blockCount >= 1)
            }
        }
        #expect(concurrentCalls.withLock { $0 } == 1)

        // 3. Plain non-Mermaid Markdown cache key ignores window width; Mermaid Markdown preserves widthBucket.
        let plainNarrow = MarkdownCacheKey(
            source: "## Plain Title\n\nHello **world**.",
            mmd: false,
            dark: false,
            contentWidth: 420,
            compact: false,
            baseDir: "/tmp"
        )
        let plainWide = MarkdownCacheKey(
            source: "## Plain Title\n\nHello **world**.",
            mmd: false,
            dark: false,
            contentWidth: 780,
            compact: false,
            baseDir: "/tmp"
        )
        #expect(plainNarrow == plainWide)
        #expect(plainNarrow.widthBucket == 0)

        let mermaidSource = "```mermaid\nflowchart LR\nA --> B\n```"
        let mermaidNarrow = MarkdownCacheKey(
            source: mermaidSource,
            mmd: false,
            dark: false,
            contentWidth: 420,
            compact: false,
            baseDir: "/tmp"
        )
        let mermaidWide = MarkdownCacheKey(
            source: mermaidSource,
            mmd: false,
            dark: false,
            contentWidth: 780,
            compact: false,
            baseDir: "/tmp"
        )
        #expect(mermaidNarrow != mermaidWide)
        #expect(mermaidNarrow.widthBucket != 0)
        #expect(mermaidWide.widthBucket != mermaidNarrow.widthBucket)

        // 4. Thread-safe Mermaid font cache & async MermaidDiagramCardView mounting.
        let sampleSpan = SceneText(
            text: "Node A",
            baseline: ScenePoint(x: 10, y: 12),
            width: 60,
            fontSize: 13,
            fontWeight: 500,
            fontFamily: "System Font",
            color: SceneColor(r: 0.1, g: 0.1, b: 0.1, a: 1.0)
        )
        await withTaskGroup(of: CGFloat.self) { group in
            for _ in 0..<8 {
                group.addTask {
                    CTFontGetSize(MermaidSceneRenderer.makeFont(for: sampleSpan))
                }
            }
            for await size in group {
                #expect(abs(size - 13.0) < 0.01)
            }
        }

        let mermaidRendering = await MarkdownRenderPipeline.shared.renderMermaid(
            source: "flowchart LR\nA[Start] --> B[Done]",
            width: 480,
            dark: false,
            collapsed: []
        )
        let cardWindow = mountTestWindow(
            MermaidDiagramCardView(
                source: "flowchart LR\nA[Start] --> B[Done]",
                initialRendering: mermaidRendering,
                availableWidth: 480,
                dark: false,
                increasedContrast: false,
                onOpenLink: { _ in },
                onCopiedCode: {}
            )
            .padding(12),
            size: NSSize(width: 540, height: 280)
        )
        defer { cardWindow.close() }
        try await Task.sleep(for: .milliseconds(80))
        await pumpTestWindow(cardWindow)
        if case .scene = mermaidRendering {
            let canvases = collectAppKitViews(NSView.self, in: cardWindow.contentView)
            #expect(!canvases.isEmpty)
        }
    }

    // MARK: - 5. M-10, M-11 (Swift) & M-13: Batch Coalescing, Generation Guards, Idle Backoff & Shell Reuse

    @Test("M-10/M-11/M-13: pollEvents coalesces soft scroll per batch, history/settings enforce generation guards, menu-bar idle backs off, and sessions reuse cached shell env")
    func streamingCoalescingGenerationGuardsAndIdleBackoff() async throws {
        // 1. Single batch of 20 textDelta events increments softScrollToBottomCounter strictly once,
        // and pre-formats tool JSON output off the main thread.
        let session = SessionStore(overview: Self.makeSessionOverview(id: "sess-batch", state: .running), host: nil)
        let beforeScroll = session.softScrollToBottomCounter
        var rawEvents: [HostSessionEventInfo] = [.turnStarted(turnId: 1)]
        for idx in 0..<20 {
            rawEvents.append(.textDelta(turnId: 1, itemId: 1, text: "chunk-\(idx) "))
        }
        rawEvents.append(.toolUpdated(update: ToolUpdateInfo(
            turnId: 1,
            itemId: 2,
            kind: "read",
            title: "Inspect",
            status: "completed",
            structuredContent: [#"{"alpha":1,"beta":[2,3]}"#],
            content: [],
            subagent: nil
        )))
        let preparedBatch = await Task.detached(priority: .userInitiated) {
            SessionStore.prepareEventBatch(rawEvents)
        }.value
        session.applyPreparedEventBatch(preparedBatch)

        #expect(session.softScrollToBottomCounter == beforeScroll + 1)
        if case let .assistant(turn) = session.timeline.last {
            let fullText = turn.blocks.compactMap { block -> String? in
                if case let .text(segment) = block { return segment.text }
                return nil
            }.joined()
            #expect(fullText.contains("chunk-0") && fullText.contains("chunk-19"))
            let toolOutput = turn.blocks.compactMap { block -> String? in
                guard case let .traceGroup(group) = block else { return nil }
                return group.steps.compactMap { step -> String? in
                    if case let .tool(tool) = step { return tool.output }
                    return nil
                }.first
            }.first
            #expect(toolOutput?.contains("\n") == true)
        } else {
            Issue.record("Expected assistant turn after batch")
        }

        // 2. AppStore.openHistoryPopover drops slow stale request when reopened for another workspace.
        let historyHost = HistoryRaceStubHost()
        let app = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"))
        defer { app.shutdown() }
        app.attachOpenedHost(
            historyHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["mock"]),
            initialOverview: AppStore.emptyOverview
        )

        app.openHistoryPopover(for: "ws-slow")
        try await Task.sleep(for: .milliseconds(15))
        app.openHistoryPopover(for: "ws-fast")

        let historyDeadline = ContinuousClock.now + .seconds(3)
        while app.loadingHistory && ContinuousClock.now < historyDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        // Wait past ws-slow's 140ms completion to verify stale response does not overwrite ws-fast.
        try await Task.sleep(for: .milliseconds(180))
        #expect(app.historyWorkspaceId == "ws-fast")
        #expect(app.historyEntries.map(\.sessionId) == ["hist-fast"])

        // 3. SettingsStore.load() retains only latest generation under out-of-order completion and drops post-teardown loads.
        let settingsHost = SettingsRaceStubHost()
        let settings = SettingsStore(host: settingsHost)
        let slowLoad = Task { await settings.load() }
        try await Task.sleep(for: .milliseconds(20))
        let fastLoad = Task { await settings.load() }
        await slowLoad.value
        await fastLoad.value
        try await Task.sleep(for: .milliseconds(180))
        #expect(settings.externalEditorText == "fresh-editor")

        settingsHost.configureNextDelayMs(120, editor: "post-teardown-editor")
        let tornLoad = Task { await settings.load() }
        try await Task.sleep(for: .milliseconds(15))
        settings.teardown()
        await tornLoad.value
        try await Task.sleep(for: .milliseconds(150))
        #expect(settings.externalEditorText == "fresh-editor")

        // 4. Menu-bar idle backoff in AppStore & FileInspectorStore external-check gating.
        let pollTempDir = FileManager.default.temporaryDirectory
            .appending(path: "anulus-wave2-poll-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: pollTempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: pollTempDir) }
        let pollFile = pollTempDir.appending(path: "note.txt")
        try "hello\n".write(to: pollFile, atomically: true, encoding: .utf8)
        await app.inspector.openFile(at: pollFile, line: nil, preferredMode: .source)

        #expect(app.isMainWindowVisible)
        #expect(app.activeRunningSessionCount == 0)
        #expect(app.effectiveOverviewPollInterval == AppStore.activeOverviewPollInterval)
        #expect(app.inspector.shouldPollExternalChanges)

        app.setMainWindowHiddenToMenuBar(true)
        #expect(app.effectiveOverviewPollInterval == AppStore.idleBackgroundOverviewPollInterval)
        #expect(!app.inspector.shouldPollExternalChanges)

        // Active running session while hidden immediately restores 350ms active polling.
        app.overview = HostOverviewInfo(
            workspaces: [],
            tasks: [],
            sessions: [Self.makeSessionOverview(id: "sess-active", state: .running)],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        #expect(app.activeRunningSessionCount == 1)
        #expect(app.effectiveOverviewPollInterval == AppStore.activeOverviewPollInterval)

        // Clearing active sessions while hidden returns to 2.5s backoff.
        app.overview = AppStore.emptyOverview
        #expect(app.effectiveOverviewPollInterval == AppStore.idleBackgroundOverviewPollInterval)

        // Showing window restores 350ms polling and inspector polling; collapsing inspector pauses inspector polling.
        app.setMainWindowHiddenToMenuBar(false)
        #expect(app.effectiveOverviewPollInterval == AppStore.activeOverviewPollInterval)
        #expect(app.inspector.shouldPollExternalChanges)
        app.rightInspectorVisible = false
        #expect(!app.inspector.shouldPollExternalChanges)
        app.rightInspectorVisible = true
        #expect(app.inspector.shouldPollExternalChanges)

        // 5. LoginShellEnvironment refresh policy: session open/restart reuse cache (refresh: false); reload forces refresh (refresh: true).
        let refreshLog = OSAllocatedUnfairLock(initialState: [Bool]())
        let ws1 = WorkspaceOverviewInfo(id: "ws-1", path: "/tmp", role: .l2Interactive, parent: nil)
        let initialEnvOverview = HostOverviewInfo(
            workspaces: [ws1],
            tasks: [],
            sessions: [Self.makeSessionOverview(id: "sess-r", state: .exited)],
            pendingDispatches: [],
            batches: [],
            locks: [],
            undeliveredReceipts: [],
            diagnostics: [:]
        )
        let sessionHost = ShellRefreshPolicyStubHost(overview: initialEnvOverview)
        let envApp = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"))
        defer { envApp.shutdown() }
        envApp.loginEnvironmentLoader = { refresh in
            refreshLog.withLock { $0.append(refresh) }
            return LoginShellEnvironment.Snapshot(path: "/usr/bin:/bin", proxyEnvironment: [:])
        }
        envApp.attachOpenedHost(
            sessionHost,
            choices: HostChoicesInfo(profiles: ["general"], engines: ["mock"]),
            initialOverview: initialEnvOverview
        )
        envApp.presentNewSessionSheet(for: ws1)
        envApp.submitNewSession()
        let openDeadline = ContinuousClock.now + .seconds(3)
        while refreshLog.withLock({ $0.count }) < 1 && ContinuousClock.now < openDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        envApp.selectSession("sess-r")
        envApp.activeSession?.triggerRetry()
        let retryDeadline = ContinuousClock.now + .seconds(3)
        while refreshLog.withLock({ $0.count }) < 2 && ContinuousClock.now < retryDeadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        await envApp.reloadConfiguration()
        let recordedRefreshFlags = refreshLog.withLock { $0 }
        #expect(recordedRefreshFlags == [false, false, true])

        // 6. ChatEscapeRouter deterministically cleans up monitor & observers in deinit.
        weak var weakRouter: ChatEscapeRouter?
        do {
            let anchorWindow = NonIntrusiveTestWindow(
                contentRect: NSRect(x: 0, y: 0, width: 320, height: 200),
                styleMask: [.titled],
                backing: .buffered,
                defer: false
            )
            let anchor = NSView(frame: NSRect(x: 0, y: 0, width: 320, height: 200))
            anchorWindow.contentView = anchor
            let router = ChatEscapeRouter()
            weakRouter = router
            router.configure(store: envApp)
            router.install(in: anchor)
            anchorWindow.close()
        }
        #expect(weakRouter == nil)
    }

    // MARK: - 6. M-15: Accessibility Selected Traits, Card-Top Scroll Target, Callout High Contrast & Reduce Transparency

    @Test("M-15: UserInputCardView exposes .isSelected traits, new requests scroll to card top, callouts support high contrast, and surfaces fall back opaque under Reduce Transparency")
    func accessibilityTraitsCardScrollAndReduceTransparencyFallbacks() async throws {
        TestWindowSupport.ensureBackgroundHost()
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        // 1. UserInputCardView exposes .isSelected accessibility state for single-select, multi-select, and boolean buttons.
        let request = UserInputRequestInfo(
            id: 901,
            turnId: 3,
            itemId: nil,
            title: "Architecture Choices",
            fields: [
                UserInputFieldInfo(
                    id: "single",
                    header: "Mode",
                    label: "Select mode",
                    description: nil,
                    kind: .singleSelect,
                    required: true,
                    allowOther: false,
                    isSecret: false,
                    options: [
                        UserInputOptionInfo(value: "a", label: "Option A", description: nil),
                        UserInputOptionInfo(value: "b", label: "Option B", description: nil),
                    ],
                    defaultValues: [],
                    defaultBool: nil,
                    minItems: nil,
                    maxItems: nil
                ),
                UserInputFieldInfo(
                    id: "multi",
                    header: "Flags",
                    label: "Select flags",
                    description: nil,
                    kind: .multiSelect,
                    required: true,
                    allowOther: false,
                    isSecret: false,
                    options: [
                        UserInputOptionInfo(value: "x", label: "Flag X", description: nil),
                        UserInputOptionInfo(value: "y", label: "Flag Y", description: nil),
                    ],
                    defaultValues: [],
                    defaultBool: nil,
                    minItems: nil,
                    maxItems: nil
                ),
                UserInputFieldInfo(
                    id: "confirm",
                    header: "Confirm",
                    label: "Proceed?",
                    description: nil,
                    kind: .boolean,
                    required: true,
                    allowOther: false,
                    isSecret: false,
                    options: [],
                    defaultValues: [],
                    defaultBool: nil,
                    minItems: nil,
                    maxItems: nil
                ),
            ]
        )
        let draft = UserInputFormDraft(fields: [
            "single": UserInputFieldDraft(selectedSingleIndex: 0),
            "multi": UserInputFieldDraft(selectedMultiIndices: [1]),
            "confirm": UserInputFieldDraft(boolValue: true),
        ])
        let cardModel = UserInputRowModel(request: request)
        let cardWindow = mountTestWindow(
            UserInputCardView(
                item: cardModel,
                draft: draft,
                dark: false,
                increasedContrast: false,
                onUpdateDraft: { _, _ in },
                onSubmit: {},
                onSkip: {}
            )
            .padding(16),
            size: NSSize(width: 560, height: 480)
        )
        defer { cardWindow.close() }
        await pumpTestWindow(cardWindow)
        await pumpTestWindow(cardWindow)

        let axById = Self.collectAccessibilityElementsByIdentifier(from: cardWindow.contentView)
        let singleSelected = try #require(axById["user-input-option-single-0"])
        let singleUnselected = try #require(axById["user-input-option-single-1"])
        let multiUnselected = try #require(axById["user-input-option-multi-0"])
        let multiSelected = try #require(axById["user-input-option-multi-1"])
        let boolYes = try #require(axById["user-input-bool-yes-confirm"])
        let boolNo = try #require(axById["user-input-bool-no-confirm"])

        #expect(Self.isElementSelected(singleSelected))
        #expect(!Self.isElementSelected(singleUnselected))
        #expect(!Self.isElementSelected(multiUnselected))
        #expect(Self.isElementSelected(multiSelected))
        #expect(Self.isElementSelected(boolYes))
        #expect(!Self.isElementSelected(boolNo))

        // 2. New userInputRequested records card-top scroll target and clears on resolve; TimelineBottomTracking pauses stick-to-bottom.
        let session = SessionStore(overview: Self.makeSessionOverview(id: "sess-ui-scroll", state: .running), host: nil)
        let softBefore = session.softScrollToBottomCounter
        session.applyEventBatch([
            .turnStarted(turnId: 3),
            .textDelta(turnId: 3, itemId: 1, text: "Please review these questions:"),
            .userInputRequested(request: request),
        ])
        let target = try #require(session.pendingUserInputScrollTarget)
        #expect(target.requestId == 901)
        #expect(target.scrollAnchorId == "anulus-user-input-top-901")
        #expect(session.softScrollToBottomCounter == softBefore)

        var tracking = TimelineBottomTracking()
        #expect(tracking.stickToBottom)
        tracking.pauseStickToBottomForFocusedCard()
        #expect(!tracking.stickToBottom)

        session.applyEvent(.userInputResolved(id: 901, disposition: .submitted))
        #expect(session.pendingUserInputScrollTarget == nil)

        // 3. Callout high-contrast accents diverge from standard accents across all 5 kinds in Light and Dark modes.
        for dark in [false, true] {
            for kind in [CalloutKind.note, .tip, .important, .warning, .caution] {
                let normal = MarkdownVisualPalette.calloutAccent(for: kind, dark: dark, increasedContrast: false)
                let high = MarkdownVisualPalette.calloutAccent(for: kind, dark: dark, increasedContrast: true)
                #expect(
                    Self.rgbaComponents(normal) != Self.rgbaComponents(high),
                    "Expected high-contrast callout accent to differ for \(kind) dark=\(dark)"
                )
            }
        }

        // 4. Reduce Transparency opaque fallback colors across ChromePalette and views (ModelThoughtPopover, Diagnostics, History, Stats, CenterPane).
        for dark in [false, true] {
            let opaqueSurfaces: [(String, Color)] = [
                ("glassFallbackFill", ChromePalette.glassFallbackFill(dark: dark, increasedContrast: false, reduceTransparency: true)),
                ("codeSurface", ChromePalette.codeSurface(dark: dark, increasedContrast: false, reduceTransparency: true)),
                ("inputSlot", ChromePalette.inputSlot(dark: dark, increasedContrast: false, reduceTransparency: true)),
                ("settingsCardFill", ChromePalette.settingsCardFill(dark: dark, increasedContrast: false, reduceTransparency: true)),
                ("sidebarSurface", ChromePalette.sidebarSurface(dark: dark, increasedContrast: false, reduceTransparency: true)),
                ("modelThoughtPopover", try #require(ModelThoughtPopoverView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: true))),
                ("diagnosticsView", try #require(DiagnosticsView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: true))),
                ("workspaceHistoryPopover", try #require(WorkspaceHistoryPopoverView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: true))),
            ]
            for (name, color) in opaqueSurfaces {
                let alpha = Self.rgbaComponents(color).alpha
                #expect(alpha >= 0.99, "Expected opaque alpha >= 0.99 for \(name) dark=\(dark), got \(alpha)")
            }

            // Standard mode returns nil for translucent popover/sheet overlays so system material stays active.
            #expect(ModelThoughtPopoverView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: false) == nil)
            #expect(DiagnosticsView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: false) == nil)
            #expect(WorkspaceHistoryPopoverView.resolvedSurfaceFill(dark: dark, increasedContrast: false, reduceTransparency: false) == nil)
        }

        // Mount ModelThoughtPopoverView, DiagnosticsView, StatsView, and CenterPaneView under Reduce Transparency.
        let controls = SessionControlsInfo(
            models: [ModelOptionInfo(id: "m1", name: "Model One", description: nil, thoughtLevels: [], defaultThoughtLevelId: nil)],
            thoughtLevels: [ThoughtLevelOptionInfo(id: "high", name: "High", description: nil)],
            currentModelId: "m1",
            currentThoughtLevelId: "high",
            modelConfigId: nil,
            thoughtLevelConfigId: nil
        )
        let app = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/c.toml", dataDir: "/tmp/d", homeDir: "/tmp"))
        defer { app.shutdown() }
        app.isLoading = false
        let statsStore = StatsStore(host: nil)
        statsStore.report = Self.makeStatsReport(runCount: 6, tagPrefix: "rt")

        let composite = VStack(spacing: 8) {
            ModelThoughtPopoverView(controls: controls, onSelectModel: { _ in }, onSelectThoughtLevel: { _ in })
            DiagnosticsView(store: app, onClose: {})
            StatsView(model: statsStore, autoLoad: false).frame(height: 220)
            CenterPaneView(store: app).frame(height: 220)
        }
        .environment(\.anulusReduceTransparencyOverride, true)

        let rtWindow = mountTestWindow(composite, size: NSSize(width: 720, height: 860))
        defer { rtWindow.close() }
        await pumpTestWindow(rtWindow)
        #expect(rtWindow.contentView?.bounds.width == 720)
    }

    // MARK: - Helpers

    private static func rgbaComponents(_ color: Color) -> (r: CGFloat, g: CGFloat, b: CGFloat, alpha: CGFloat) {
        let nsColor = NSColor(color)
        let srgb = nsColor.usingColorSpace(.sRGB) ?? nsColor
        return (srgb.redComponent, srgb.greenComponent, srgb.blueComponent, srgb.alphaComponent)
    }

    private static func collectAccessibilityElementsByIdentifier(from root: NSView?) -> [String: AnyObject] {
        guard let root else { return [:] }
        let app = NSApplication.shared
        let previousEnhanced = app.value(forKey: "accessibilityEnhancedUserInterface") as? Bool
        if previousEnhanced != true {
            app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
        }
        defer {
            if previousEnhanced != true {
                app.setValue(previousEnhanced ?? false, forKey: "accessibilityEnhancedUserInterface")
            }
        }
        root.layoutSubtreeIfNeeded()
        root.window?.layoutIfNeeded()
        root.window?.displayIfNeeded()

        var result: [String: AnyObject] = [:]
        var visited = Set<ObjectIdentifier>()
        let idSelector = #selector(NSAccessibilityProtocol.accessibilityIdentifier)
        let childrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildren)
        let navChildrenSelector = #selector(NSAccessibilityProtocol.accessibilityChildrenInNavigationOrder)

        func walk(_ object: AnyObject) {
            let oid = ObjectIdentifier(object)
            guard visited.insert(oid).inserted else { return }
            if object.responds(to: idSelector),
               let id = object.perform(idSelector)?.takeUnretainedValue() as? String,
               !id.isEmpty {
                result[id] = object
            }
            if object.responds(to: childrenSelector),
               let children = object.perform(childrenSelector)?.takeUnretainedValue() as? [AnyObject] {
                for child in children {
                    walk(child)
                }
            }
            if object.responds(to: navChildrenSelector),
               let children = object.perform(navChildrenSelector)?.takeUnretainedValue() as? [AnyObject] {
                for child in children {
                    walk(child)
                }
            }
            if let view = object as? NSView {
                for subview in view.subviews {
                    walk(subview)
                }
            }
        }
        walk(root)
        return result
    }

    private static func isElementSelected(_ element: AnyObject) -> Bool {
        if let nsObj = element as? NSObject {
            if nsObj.responds(to: #selector(NSAccessibilityProtocol.isAccessibilitySelected)),
               let num = nsObj.value(forKey: "accessibilitySelected") as? NSNumber {
                return num.boolValue
            }
            if let num = nsObj.value(forKey: "accessibilityValue") as? NSNumber {
                return num.boolValue
            }
        }
        return false
    }

    private static func naiveSlices(from block: RichTextBlockInfo) -> [RichParagraphSlice] {
        let scalars = Array(block.text.unicodeScalars)
        let total = scalars.count
        let paragraphs: [ParagraphInfo] = block.paragraphs.isEmpty
            ? [ParagraphInfo(start: 0, end: UInt64(total), indentLevel: 0, headingLevel: nil, isQuote: false, isListItem: false)]
            : block.paragraphs

        return paragraphs.map { para in
            let pStart = min(max(0, Int(para.start)), total)
            let pEnd = min(max(pStart, Int(para.end)), total)
            let subText = String(String.UnicodeScalarView(scalars[pStart..<pEnd]))

            let localSpans: [InlineSpanInfo] = block.spans.compactMap { span in
                let s = max(Int(span.start), pStart)
                let e = min(Int(span.end), pEnd)
                guard s < e else { return nil }
                return InlineSpanInfo(start: UInt64(s - pStart), end: UInt64(e - pStart), kind: span.kind)
            }
            let localLinks: [LinkSpanInfo] = block.links.compactMap { link in
                let s = max(Int(link.start), pStart)
                let e = min(Int(link.end), pEnd)
                guard s < e else { return nil }
                return LinkSpanInfo(
                    start: UInt64(s - pStart),
                    end: UInt64(e - pStart),
                    destination: link.destination,
                    target: link.target
                )
            }
            return RichParagraphSlice(
                text: subText,
                spans: localSpans,
                links: localLinks,
                indentLevel: para.indentLevel,
                headingLevel: para.headingLevel,
                isQuote: para.isQuote,
                isListItem: para.isListItem
            )
        }
    }

    private static func makeSessionOverview(id: String, state: SessionStateInfo) -> SessionOverviewInfo {
        SessionOverviewInfo(
            sessionId: id,
            label: "Wave2",
            title: "Wave2",
            briefVersion: nil,
            role: .l2Interactive,
            workspace: "ws-1",
            cwd: "/tmp",
            engine: "mock",
            model: "mock-v1",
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
                exit: state == .exited ? SessionExitInfo(exitCode: 0, signal: nil) : nil
            )
        )
    }

    private static func makeStatsReport(runCount: Int, tagPrefix: String) -> StatsReportInfo {
        let baseEpoch: TimeInterval = 1_766_000_000
        let iso = ISO8601DateFormatter()
        iso.formatOptions = [.withInternetDateTime]

        let runs: [StatsRunInfo] = (0..<runCount).map { idx in
            let ts = iso.string(from: Date(timeIntervalSince1970: baseEpoch + Double(idx * 3600)))
            let event: EventKindInfo = switch idx % 4 {
            case 0: .verifyPassed
            case 1: .verifyRework
            case 2: .delivered
            default: .interactiveTurn
            }
            let usage = LedgerUsageInfo(
                inputTokens: UInt64(1000 + idx * 10),
                outputTokens: UInt64(400 + idx * 5),
                cacheReadTokens: UInt64(200 + idx * 3),
                cacheWriteTokens: 50,
                reasoningTokens: 100,
                costUsd: 0.12,
                costEstimated: false
            )
            return StatsRunInfo(
                workspace: idx % 2 == 0 ? "ws-alpha" : "ws-beta",
                host: "host-a",
                taskId: "\(tagPrefix.uppercased())-\(String(format: "%02d", idx))",
                jobId: "job-\(idx)",
                briefVersion: "v1",
                eventId: "evt-\(idx)",
                ts: ts,
                latestEvent: event,
                role: event == .interactiveTurn ? .l2Interactive : .l3,
                engine: "mock",
                model: idx % 2 == 0 ? "model-a" : "model-b",
                modelFamily: idx % 2 == 0 ? "family-a" : "family-b",
                profile: "general",
                durationSec: 45,
                reasonCode: event == .verifyRework ? .techBug : .ok,
                usage: usage,
                summary: "Run \(tagPrefix)-\(idx) summary"
            )
        }

        let metrics = StatsMetricsInfo(
            totalRuns: UInt64(runCount),
            deliveries: UInt64(runCount / 2),
            verifyPassed: UInt64(runs.filter { $0.latestEvent == .verifyPassed }.count),
            verifyRework: UInt64(runs.filter { $0.latestEvent == .verifyRework }.count),
            reworkRate: 0.33,
            techBugReworkRate: 0.33,
            reasonCodes: ["tech_bug": UInt64(runs.filter { $0.latestEvent == .verifyRework }.count)],
            failures: 0,
            envIssues: 0,
            meanDurationSec: 45,
            medianDurationSec: 45,
            p90DurationSec: 60,
            tokens: StatsTokenTotalsInfo(input: "60000", output: "24000", cacheRead: "12000", cacheWrite: "3000", reasoning: "6000"),
            cacheHitRate: 0.2,
            cost: StatsCostTotalsInfo(actualUsd: 7.2, estimatedUsd: 0, actualSamples: UInt64(runCount), estimatedSamples: 0)
        )

        return StatsReportInfo(
            overall: metrics,
            byModelFamily: [
                StatsFamilyStatsInfo(
                    name: "family-a",
                    metrics: metrics,
                    models: [StatsModelStatsInfo(name: "model-a", isTrial: false, metrics: metrics)]
                ),
            ],
            byModel: [StatsModelStatsInfo(name: "model-a", isTrial: false, metrics: metrics)],
            byEngine: [StatsGroupStatsInfo(name: "mock", metrics: metrics)],
            byProfile: [StatsGroupStatsInfo(name: "general", metrics: metrics)],
            byWorkspace: [StatsGroupStatsInfo(name: "ws-alpha", metrics: metrics)],
            runs: runs,
            l3AttributedQuality: []
        )
    }
}

// MARK: - Stub Hosts

private final class StatsReloadStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let report: StatsReportInfo

    init(report: StatsReportInfo) {
        self.report = report
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(report:)")
    }

    override func statsReportFiltered(filter: StatsFilterInput) throws -> StatsReportInfo {
        report
    }
}

private final class HistoryRaceStubHost: BaseStubHostHandle, @unchecked Sendable {
    override func listSessionHistory(workspace: String?) throws -> [SessionHistoryEntryInfo] {
        if workspace == "ws-slow" {
            usleep(140_000)
            return [
                SessionHistoryEntryInfo(
                    format: 1,
                    sessionId: "hist-slow",
                    workspace: "ws-slow",
                    role: .l2Interactive,
                    engine: "mock",
                    adapter: .acp,
                    externalSessionId: nil,
                    label: nil,
                    title: "Slow Stale",
                    model: "mock-v1",
                    createdAtMs: 1_000,
                    updatedAtMs: 1_000,
                    status: .exited,
                    hasTranscript: false
                ),
            ]
        }
        usleep(10_000)
        return [
            SessionHistoryEntryInfo(
                format: 1,
                sessionId: "hist-fast",
                workspace: "ws-fast",
                role: .l2Interactive,
                engine: "mock",
                adapter: .acp,
                externalSessionId: nil,
                label: nil,
                title: "Fast Fresh",
                model: "mock-v1",
                createdAtMs: 2_000,
                updatedAtMs: 2_000,
                status: .exited,
                hasTranscript: false
            ),
        ]
    }
}

private final class SettingsRaceStubHost: BaseStubHostHandle, @unchecked Sendable {
    private struct State {
        var callCount: Int = 0
        var customDelayMs: UInt32?
        var customEditor: String?
    }
    private let state = OSAllocatedUnfairLock(initialState: State())

    func configureNextDelayMs(_ delayMs: UInt32, editor: String) {
        state.withLock {
            $0.customDelayMs = delayMs
            $0.customEditor = editor
        }
    }

    override func runtimeSettings() throws -> RuntimeSettingsInfo {
        let (delayMs, editor): (UInt32, String) = state.withLock { s in
            if let customDelay = s.customDelayMs, let customEditor = s.customEditor {
                s.customDelayMs = nil
                s.customEditor = nil
                return (customDelay, customEditor)
            }
            s.callCount += 1
            return s.callCount == 1 ? (140, "stale-editor") : (10, "fresh-editor")
        }
        usleep(delayMs * 1_000)
        return RuntimeSettingsInfo(
            confirmBeforeDispatch: false,
            skipAutoVerify: false,
            strictDirect: false,
            proxyToml: "",
            externalEditor: [editor]
        )
    }
}

private final class ShellRefreshPolicyStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let currentOverview: HostOverviewInfo

    init(overview: HostOverviewInfo) {
        self.currentOverview = overview
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init(overview:)")
    }

    override func overview() throws -> HostOverviewInfo {
        currentOverview
    }

    override func openSession(request: SessionRequestInput) throws -> String {
        "sess-opened-\(UUID().uuidString)"
    }
}
