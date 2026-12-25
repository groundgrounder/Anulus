import AnulusCore
import AppKit
import Foundation
import Observation
import SwiftUI
import Testing
@testable import AnulusUI

@Observable
private final class ThreadSafeObservableBox: @unchecked Sendable {
    var value: Int = 0
}

@Suite("Wave 3 Convergence Regressions (M-14, M-16, M-17, M-18, M-19)")
@MainActor
struct Wave3ConvergenceTests {
    // MARK: - 1. M-14: Shared Chrome Primitives & Neutral 8 pt Sidebar Selection

    @Test("M-14: GlassSidebarNavRow uses neutral 8 pt selection capsules and opaque borders under accessibility modes")
    func glassSidebarNavRowNeutralSelectionAndFallbackBorders() {
        for dark in [false, true] {
            for increasedContrast in [false, true] {
                for reduceTransparency in [false, true] {
                    let selectedFill = GlassSidebarNavRow.resolvedFill(
                        selected: true,
                        hovered: false,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                    #expect(selectedFill == ChromePalette.rowSelected(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    ))
                    #expect(selectedFill != Color.accentColor)

                    let hoveredFill = GlassSidebarNavRow.resolvedFill(
                        selected: false,
                        hovered: true,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                    #expect(hoveredFill == ChromePalette.rowHover(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    ))

                    let idleFill = GlassSidebarNavRow.resolvedFill(
                        selected: false,
                        hovered: false,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                    #expect(idleFill == .clear)

                    let border = GlassSidebarNavRow.resolvedBorder(
                        selected: true,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                    if increasedContrast || reduceTransparency {
                        #expect(border == ChromePalette.selectionBorder(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        #expect(border != .clear)
                    } else {
                        #expect(border == .clear)
                    }
                }
            }
        }
        #expect(GlassSidebarNavRow.foregroundColor == .primary)
    }

    @Test("M-14: Shared primitives mount cleanly and preserve expected accessibility identifiers")
    func sharedPrimitivesMountAndExposeAccessibilityIdentifiers() async throws {
        L10n.configure(language: "en")
        defer { L10n.resetConfigurationForTesting() }

        struct PrimitiveHarness: View {
            @State var query = "alpha"
            var body: some View {
                VStack(spacing: 10) {
                    GlassSidebarShell(dark: false, increasedContrast: true, reduceTransparency: true) {
                        GlassSidebarNavRow(
                            title: "Overview",
                            icon: "square.grid.2x2",
                            selected: true,
                            dark: false,
                            increasedContrast: true,
                            reduceTransparency: true,
                            accessibilityIdentifier: "test-nav-overview",
                            action: {}
                        )
                        GlassSidebarNavRow(
                            title: "Usage",
                            icon: "chart.bar",
                            selected: false,
                            dark: false,
                            increasedContrast: true,
                            reduceTransparency: true,
                            accessibilityIdentifier: "test-nav-usage",
                            action: {}
                        )
                    }
                    .frame(height: 84)

                    InlineStatusBanner(
                        tone: .error,
                        style: .card,
                        message: "Sample error.",
                        dark: false,
                        increasedContrast: false,
                        reduceTransparency: true,
                        accessibilityIdentifier: "test-banner-error",
                        onDismiss: {}
                    )

                    InlineStatusBanner(
                        tone: .warning,
                        style: .bar,
                        message: "Sample warning.",
                        dark: true,
                        increasedContrast: true,
                        reduceTransparency: false,
                        accessibilityIdentifier: "test-banner-warning"
                    )

                    CompactSearchField(
                        placeholder: "Filter",
                        text: $query,
                        accessibilityIdentifier: "test-search-field",
                        dark: false,
                        increasedContrast: false,
                        reduceTransparency: false
                    )

                    CodeCardHeaderBar(
                        title: "Mermaid · flowchart",
                        copyTooltip: "Copy source",
                        copyAccessibilityIdentifier: "test-code-copy",
                        dark: false,
                        increasedContrast: false,
                        onCopy: {}
                    )

                    StatsDonutCard(
                        title: "Token share",
                        valueLabel: "Tokens",
                        slices: [
                            StatsDonutSlice(
                                id: "l3",
                                label: "Level 3",
                                value: 1200,
                                valueText: "1.2K",
                                share: 0.75,
                                shareText: "75%",
                                color: .accentColor,
                                accessibilityIdentifier: "test-donut-row-l3"
                            ),
                            StatsDonutSlice(
                                id: "verify",
                                label: "Verify",
                                value: 400,
                                valueText: "400",
                                share: 0.25,
                                shareText: "25%",
                                color: ChromePalette.success(dark: false),
                                accessibilityIdentifier: "test-donut-row-verify"
                            ),
                        ],
                        compact: false,
                        donutSize: 120,
                        dark: false,
                        increasedContrast: false,
                        reduceTransparency: true
                    )

                    Button("Allow") {}
                        .buttonStyle(CompactActionButtonStyle(
                            prominent: true,
                            dark: false,
                            increasedContrast: false,
                            reduceTransparency: false
                        ))
                }
                .padding(12)
            }
        }

        TestWindowSupport.ensureBackgroundHost()
        let window = mountTestWindow(PrimitiveHarness(), size: NSSize(width: 720, height: 640))
        defer { window.close() }
        await pumpTestWindow(window)
        await pumpTestWindow(window)

        let axById = Self.collectAccessibilityElementsByIdentifier(from: window.contentView)
        #expect(axById["test-nav-overview"] != nil)
        #expect(axById["test-nav-usage"] != nil)
        #expect(axById["test-banner-error"] != nil)
        #expect(axById["test-banner-warning"] != nil)
        #expect(axById["test-search-field"] != nil)
        #expect(axById["test-code-copy"] != nil)
        #expect(axById["test-donut-row-l3"] != nil)
        #expect(axById["test-donut-row-verify"] != nil)

        let selectedButton = try #require(axById["test-nav-overview"])
        let unselectedButton = try #require(axById["test-nav-usage"])
        #expect(Self.isElementSelected(selectedButton))
        #expect(!Self.isElementSelected(unselectedButton))

        // Verify empty donut card mounts cleanly without crashing.
        let emptyWindow = mountTestWindow(
            StatsDonutCard(
                title: "Empty",
                valueLabel: "Tokens",
                slices: [],
                compact: true,
                donutSize: 104,
                dark: true,
                increasedContrast: true,
                reduceTransparency: true
            ),
            size: NSSize(width: 360, height: 220)
        )
        defer { emptyWindow.close() }
        emptyWindow.contentView?.layoutSubtreeIfNeeded()
    }

    @Test("M-14: ChromePalette subtleFill and inlineCodeFill honor opaque fallbacks under Reduce Transparency")
    func chromePaletteSubtleAndInlineCodeFallbacks() {
        for dark in [false, true] {
            let subtleRT = ChromePalette.subtleFill(dark: dark, increasedContrast: false, reduceTransparency: true)
            #expect(subtleRT == ChromePalette.codeSurface(dark: dark, increasedContrast: false, reduceTransparency: true))

            let inlineRT = ChromePalette.inlineCodeFill(dark: dark, increasedContrast: true, reduceTransparency: true)
            #expect(inlineRT == ChromePalette.badgeFill(dark: dark, increasedContrast: true, reduceTransparency: true))
        }

        let built = LinkifiedTextView.buildAttributed(
            text: "Run `anulus check` now",
            dark: false,
            increasedContrast: true,
            reduceTransparency: true
        )
        let runs = built.runs.filter { $0.backgroundColor != nil }
        #expect(runs.count == 1)
        #expect(runs.first?.backgroundColor == ChromePalette.inlineCodeFill(
            dark: false,
            increasedContrast: true,
            reduceTransparency: true
        ))
    }

    // MARK: - 2. M-18: Single-Sourced Utility Helper Equivalences

    @Test("M-18: Consolidated home abbreviation, byte size, and composer path helpers remain identical to canonical sources")
    func consolidatedUtilityHelpersMatchCanonicalImplementations() {
        let home = "/sample/alice"
        let paths = [
            "",
            "   ",
            home,
            home + "/",
            home + "/Projects/Anulus",
            home + "2/other",
            "/opt/tools/bin",
        ]
        for path in paths {
            #expect(SettingsValidation.abbreviateHomePath(path, homeDir: home) == LaunchOptions.abbreviateHome(path, homeDir: home))
        }

        let sizes: [Int64] = [0, 1, 512, 1024, 1536, 1024 * 1024, 3 * 1024 * 1024 / 2, 2 * 1024 * 1024 * 1024]
        for size in sizes {
            #expect(SidebarProjection.formatFileSize(size) == FileInspectorStore.formatByteSize(size))
        }

        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let sampleURLs = [
            URL(fileURLWithPath: "/tmp/plain.swift"),
            URL(fileURLWithPath: "/tmp/dir with spaces/file name.md"),
            URL(fileURLWithPath: "/tmp/quote\"dir/note.txt"),
        ]
        pasteboard.clearContents()
        pasteboard.writeObjects(sampleURLs as [NSURL])
        let formatted = ComposerPasteboard.filePaths(pasteboard)
        let expected = sampleURLs.map { FileInspectorStore.formatPathForComposer($0.path) }.joined(separator: " ")
        #expect(formatted == expected)
    }

    // MARK: - 3. M-19: ObservationBridge Cross-Thread Safety

    @Test("M-19: ObservationBridge dispatches background @Observable mutations asynchronously onto MainActor without crashing")
    func observationBridgeHandlesBackgroundThreadMutation() async throws {
        let box = ThreadSafeObservableBox()
        var syncValues: [Int] = []
        let bridge = ObservationBridge(
            read: {
                _ = box.value
            },
            sync: {
                syncValues.append(box.value)
            }
        )

        bridge.request()
        try await Task.sleep(for: .milliseconds(30))
        #expect(syncValues == [0])

        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.global(qos: .userInitiated).async {
                box.value = 42
                continuation.resume()
            }
        }

        for _ in 0..<40 where !syncValues.contains(42) {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(syncValues.contains(42))

        // Mutate a second time from a background thread to confirm observation re-subscribed cleanly.
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.global(qos: .utility).async {
                box.value = 99
                continuation.resume()
            }
        }

        for _ in 0..<40 where !syncValues.contains(99) {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(syncValues.contains(99))
    }

    // MARK: - 4. M-19: ChromeFocusGuard.Mode.stats & Dynamic About Version

    @Test("M-19: ChromeFocusGuard.Mode.stats drops chrome focus to nil and StatsWindowController uses .stats")
    func chromeFocusGuardStatsModeAndControllerBinding() async throws {
        TestWindowSupport.ensureBackgroundHost()
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 520, height: 320),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }

        let root = NSView(frame: NSRect(x: 0, y: 0, width: 520, height: 320))
        let textField = NSTextField(frame: NSRect(x: 20, y: 20, width: 200, height: 24))
        let chromeButton = NSButton(title: "Reload", target: nil, action: nil)
        chromeButton.frame = NSRect(x: 240, y: 20, width: 100, height: 28)
        root.addSubview(textField)
        root.addSubview(chromeButton)
        window.contentView = root
        TestWindowSupport.present(window)

        let guardObj = ChromeFocusGuard(window: window, mode: .stats) { nil }
        defer { _ = guardObj }

        #expect(guardObj.mode == .stats)
        #expect(window.makeFirstResponder(textField))
        #expect(window.firstResponder === textField || (window.firstResponder as? NSView)?.isDescendant(of: textField) == true)

        #expect(window.makeFirstResponder(chromeButton))
        try await Task.sleep(for: .milliseconds(50))
        // Unlike .mainWindow (which restores textField), .stats drops chrome focus back to nil.
        #expect(window.firstResponder !== chromeButton)
        #expect(window.firstResponder !== textField)
        #expect(window.firstResponder === window || window.firstResponder == nil)

        // Confirm StatsWindowController wires ChromeFocusGuard with mode == .stats.
        let statsController = StatsWindowController()
        let statsStore = StatsStore(host: nil)
        let customWindow = NonIntrusiveTestWindow(
            contentRect: NSRect(origin: .zero, size: StatsWindowController.defaultSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        defer { statsController.teardown() }
        statsController.present(
            store: statsStore,
            autoLoad: false,
            colorScheme: .system,
            customWindow: customWindow
        )
        #expect(statsController.focusGuard?.mode == .stats)
    }

    @Test("M-19: AnulusAppDelegate.resolveApplicationVersion reads CFBundleShortVersionString dynamically with fallback")
    func dynamicAboutApplicationVersion() throws {
        let tempRoot = FileManager.default.temporaryDirectory
            .appendingPathComponent("anulus-bundle-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: tempRoot) }

        func makeBundle(name: String, infoPlist: [String: Any]) throws -> Bundle {
            let bundleURL = tempRoot.appendingPathComponent("\(name).bundle", isDirectory: true)
            let contentsURL = bundleURL.appendingPathComponent("Contents", isDirectory: true)
            try FileManager.default.createDirectory(at: contentsURL, withIntermediateDirectories: true)
            let data = try PropertyListSerialization.data(fromPropertyList: infoPlist, format: .xml, options: 0)
            try data.write(to: contentsURL.appendingPathComponent("Info.plist"))
            return try #require(Bundle(url: bundleURL))
        }

        let versioned = try makeBundle(name: "Versioned", infoPlist: [
            "CFBundleIdentifier": "org.anulus.test.versioned",
            "CFBundleShortVersionString": "1.2.3",
        ])
        #expect(AnulusAppDelegate.resolveApplicationVersion(bundle: versioned) == "1.2.3")

        let blank = try makeBundle(name: "Blank", infoPlist: [
            "CFBundleIdentifier": "org.anulus.test.blank",
            "CFBundleShortVersionString": "   ",
        ])
        #expect(AnulusAppDelegate.resolveApplicationVersion(bundle: blank) == "0.4.0")

        let missing = try makeBundle(name: "Missing", infoPlist: [
            "CFBundleIdentifier": "org.anulus.test.missing",
        ])
        #expect(AnulusAppDelegate.resolveApplicationVersion(bundle: missing) == "0.4.0")
    }

    // MARK: - Accessibility Tree Helpers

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
            guard visited.insert(ObjectIdentifier(object)).inserted else { return }
            if object.responds(to: idSelector),
               let id = object.perform(idSelector)?.takeUnretainedValue() as? String,
               !id.isEmpty {
                result[id] = object
            }
            if object.responds(to: childrenSelector),
               let children = object.perform(childrenSelector)?.takeUnretainedValue() as? [AnyObject] {
                for child in children { walk(child) }
            }
            if object.responds(to: navChildrenSelector),
               let children = object.perform(navChildrenSelector)?.takeUnretainedValue() as? [AnyObject] {
                for child in children { walk(child) }
            }
            if let view = object as? NSView {
                for subview in view.subviews { walk(subview) }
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
}
