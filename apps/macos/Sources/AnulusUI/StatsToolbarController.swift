import AnulusCore
import AppKit
import SwiftUI

/// Shared reactive state observed by the Statistics window's sidebar, detail pane, and AppKit toolbar.
@Observable
@MainActor
final class StatsWindowState {
    var store: StatsStore?
    var colorScheme: AppColorSchemePreference = .system
    var increasedContrastOverride: Bool = false
    var reduceTransparencyOverride: Bool = false

    var preferredSwiftUIColorScheme: ColorScheme? {
        switch colorScheme {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

private struct StatsSidebarPaneHost: View {
    @Bindable var state: StatsWindowState

    var body: some View {
        Group {
            if let store = state.store {
                StatsSidebarView(model: store)
            } else {
                Color.clear
            }
        }
        .preferredColorScheme(state.preferredSwiftUIColorScheme)
        .environment(\.anulusIncreasedContrastOverride, state.increasedContrastOverride)
        .environment(\.anulusReduceTransparencyOverride, state.reduceTransparencyOverride)
    }
}

private struct StatsDetailPaneHost: View {
    @Bindable var state: StatsWindowState

    var body: some View {
        Group {
            if let store = state.store {
                StatsView(model: store, autoLoad: false)
            } else {
                Color(nsColor: .windowBackgroundColor)
            }
        }
        .preferredColorScheme(state.preferredSwiftUIColorScheme)
        .environment(\.anulusIncreasedContrastOverride, state.increasedContrastOverride)
        .environment(\.anulusReduceTransparencyOverride, state.reduceTransparencyOverride)
    }
}

/// Pure AppKit `NSSplitViewController` directly owned as `window.contentViewController`
/// for the independent Run Statistics window.
@MainActor
public final class StatsSplitViewController: NSSplitViewController {
    public nonisolated static let sidebarWidth: CGFloat = 168

    let state: StatsWindowState
    public let sidebarHostingController: NSHostingController<AnyView>
    public let detailHostingController: NSHostingController<AnyView>
    public let sidebarItem: NSSplitViewItem
    public let detailItem: NSSplitViewItem
    public private(set) lazy var toolbarController = StatsToolbarController(
        state: state,
        splitController: self
    )

    init(state: StatsWindowState) {
        self.state = state
        self.sidebarHostingController = NSHostingController(
            rootView: AnyView(StatsSidebarPaneHost(state: state))
        )
        self.detailHostingController = NSHostingController(
            rootView: AnyView(StatsDetailPaneHost(state: state))
        )
        self.sidebarHostingController.sizingOptions = []
        self.detailHostingController.sizingOptions = []

        self.sidebarItem = NSSplitViewItem(sidebarWithViewController: sidebarHostingController)
        self.detailItem = NSSplitViewItem(viewController: detailHostingController)

        super.init(nibName: nil, bundle: nil)

        splitView.isVertical = true
        splitView.dividerStyle = .thin
        splitView.autosaveName = nil

        configureSplitItems()
        addSplitViewItem(sidebarItem)
        addSplitViewItem(detailItem)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    private func configureSplitItems() {
        sidebarItem.minimumThickness = Self.sidebarWidth
        sidebarItem.maximumThickness = Self.sidebarWidth
        sidebarItem.canCollapse = false
        sidebarItem.canCollapseFromWindowResize = false
        sidebarItem.allowsFullHeightLayout = true
        sidebarItem.automaticallyAdjustsSafeAreaInsets = true
        sidebarItem.titlebarSeparatorStyle = .none
        sidebarItem.holdingPriority = .defaultHigh

        detailItem.minimumThickness = 500
        detailItem.canCollapse = false
        detailItem.allowsFullHeightLayout = false
        detailItem.automaticallyAdjustsSafeAreaInsets = true
        detailItem.titlebarSeparatorStyle = .none
        detailItem.holdingPriority = .defaultLow
    }

    public override func viewDidLoad() {
        super.viewDidLoad()
        splitView.autosaveName = nil
    }

    public override func splitView(
        _ splitView: NSSplitView,
        canCollapseSubview subview: NSView
    ) -> Bool {
        false
    }

    public override func splitView(
        _ splitView: NSSplitView,
        constrainSplitPosition proposedPosition: CGFloat,
        ofSubviewAt dividerIndex: Int
    ) -> CGFloat {
        Self.sidebarWidth
    }
}

/// Native toolbar segmented control refusing first responder so opening or switching sections
/// never traps a focus ring in the titlebar.
@MainActor
final class ToolbarSegmentedControl: NSSegmentedControl {
    override var acceptsFirstResponder: Bool { false }
    private var widthConstraint: NSLayoutConstraint?

    init(
        labels: [String],
        initialWidth: CGFloat,
        accessibilityLabel: String,
        accessibilityID: String,
        target: AnyObject?,
        action: Selector?
    ) {
        super.init(frame: NSRect(x: 0, y: 0, width: initialWidth, height: ChromeMetrics.toolbarButtonSize))
        segmentCount = labels.count
        trackingMode = .selectOne
        segmentStyle = .automatic
        segmentDistribution = .fillProportionally
        controlSize = .regular
        font = NSFont.systemFont(ofSize: 12, weight: .regular)
        refusesFirstResponder = true
        focusRingType = .none
        translatesAutoresizingMaskIntoConstraints = false
        let widthConstraint = widthAnchor.constraint(equalToConstant: initialWidth)
        widthConstraint.isActive = true
        self.widthConstraint = widthConstraint
        applyLabels(labels)
        self.target = target
        self.action = action
        setAccessibilityLabel(accessibilityLabel)
        setAccessibilityIdentifier(accessibilityID)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    func applyLabels(_ labels: [String]) {
        if segmentCount != labels.count {
            segmentCount = labels.count
        }
        for (idx, title) in labels.enumerated() where label(forSegment: idx) != title {
            setLabel(title, forSegment: idx)
        }
    }

    func updateWidth(_ width: CGFloat, compact: Bool = false) {
        let targetFont = NSFont.systemFont(ofSize: compact ? 11.0 : 12.0, weight: .regular)
        if font != targetFont {
            font = targetFont
        }
        let clamped = width.rounded(.down)
        if abs(clamped - (widthConstraint?.constant ?? -1)) >= 1 {
            widthConstraint?.constant = clamped
            invalidateIntrinsicContentSize()
        }
    }
}

/// Native toolbar pop-up button refusing first responder and truncating long option titles cleanly.
@MainActor
final class ToolbarPopUpButton: NSPopUpButton {
    override var acceptsFirstResponder: Bool { false }
    private var widthConstraint: NSLayoutConstraint?

    init(
        initialWidth: CGFloat,
        accessibilityLabel: String,
        accessibilityID: String,
        target: AnyObject?,
        action: Selector?
    ) {
        super.init(frame: NSRect(x: 0, y: 0, width: initialWidth, height: ChromeMetrics.toolbarButtonSize), pullsDown: false)
        bezelStyle = .toolbar
        isBordered = true
        controlSize = .regular
        font = NSFont.systemFont(ofSize: 12, weight: .regular)
        refusesFirstResponder = true
        focusRingType = .none
        autoenablesItems = false
        translatesAutoresizingMaskIntoConstraints = false
        if let popupCell = cell as? NSPopUpButtonCell {
            popupCell.lineBreakMode = .byTruncatingTail
            popupCell.usesSingleLineMode = true
            popupCell.wraps = false
            popupCell.truncatesLastVisibleLine = true
        }
        let widthConstraint = widthAnchor.constraint(equalToConstant: initialWidth)
        widthConstraint.isActive = true
        self.widthConstraint = widthConstraint
        self.target = target
        self.action = action
        setAccessibilityLabel(accessibilityLabel)
        setAccessibilityIdentifier(accessibilityID)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    func updateWidth(_ width: CGFloat, compact: Bool = false) {
        let targetFont = NSFont.systemFont(ofSize: compact ? 11.0 : 12.0, weight: .regular)
        if font != targetFont {
            font = targetFont
        }
        let clamped = width.rounded(.down)
        if abs(clamped - (widthConstraint?.constant ?? -1)) >= 1 {
            widthConstraint?.constant = clamped
            invalidateIntrinsicContentSize()
        }
    }
}

/// Single AppKit `NSToolbarDelegate` owning the Statistics window's unified toolbar
/// and synchronizing time range, workspace/host filters, reload, and export menu with `StatsStore`.
@MainActor
public final class StatsToolbarController: NSObject, NSToolbarDelegate, NSToolbarItemValidation {
    public enum ItemID {
        public static let timeRange = NSToolbarItem.Identifier("anulus.stats.toolbar.timeRange")
        public static let workspaceFilter = NSToolbarItem.Identifier("anulus.stats.toolbar.workspaceFilter")
        public static let hostFilter = NSToolbarItem.Identifier("anulus.stats.toolbar.hostFilter")
        public static let refresh = NSToolbarItem.Identifier("anulus.stats.toolbar.refresh")
        public static let exportMenu = NSToolbarItem.Identifier("anulus.stats.toolbar.exportMenu")
    }

    public let toolbar: NSToolbar
    private let state: StatsWindowState
    private weak var splitController: StatsSplitViewController?
    private weak var attachedWindow: NSWindow?

    public private(set) var sidebarTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?
    public private(set) var timeRangeItem: NSToolbarItem?
    public private(set) var timeRangeControl: NSSegmentedControl?
    public private(set) var workspaceFilterItem: NSToolbarItem?
    public private(set) var workspacePopUp: NSPopUpButton?
    public private(set) var hostFilterItem: NSToolbarItem?
    public private(set) var hostPopUp: NSPopUpButton?
    public private(set) var refreshItem: NSToolbarItem?
    public private(set) var refreshButton: NSButton?
    public private(set) var exportMenuItem: NSMenuToolbarItem?

    private var exportMenu: NSMenu?
    private var jsonMenuItem: NSMenuItem?
    private var csvMenuItem: NSMenuItem?
    private var markdownMenuItem: NSMenuItem?

    private var lastWorkspaceOptions: [String] = []
    private var lastWorkspaceAllLabel: String = ""
    private var lastHostOptions: [String] = []
    private var lastHostAllLabel: String = ""

    /// Optional test seam to observe export triggers without opening modal `NSSavePanel`.
    public var exportActionHandler: ((StatsFormat, StatsStore) -> Void)?

    init(state: StatsWindowState, splitController: StatsSplitViewController) {
        self.state = state
        self.splitController = splitController
        self.toolbar = NSToolbar(identifier: "AnulusStatsToolbar.\(UUID().uuidString)")
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
    }

    public func attach(to window: NSWindow) {
        attachedWindow = window
        if window.toolbar !== toolbar {
            window.toolbar = toolbar
        }
        updateAdaptiveWidths(forWindowWidth: window.frame.width)
        syncItems()
    }

    public func updateAdaptiveWidths(forWindowWidth windowWidth: CGFloat) {
        let width = windowWidth > 0 ? windowWidth : StatsWindowController.defaultSize.width
        let t = min(max((width - StatsWindowController.minimumSize.width) / 100.0, 0), 1)
        let compact = width < 920
        let segW = 212 + (236 - 212) * t
        let wsW = 92 + (118 - 92) * t
        let hostW = 76 + (100 - 76) * t
        (timeRangeControl as? ToolbarSegmentedControl)?.updateWidth(segW, compact: compact)
        (workspacePopUp as? ToolbarPopUpButton)?.updateWidth(wsW, compact: compact)
        (hostPopUp as? ToolbarPopUpButton)?.updateWidth(hostW, compact: compact)
    }

    func observeContent() {
        guard let store = state.store else { return }
        _ = store.selectedSection
        _ = store.selectedTimeRange
        _ = store.selectedWorkspace
        _ = store.selectedHost
        _ = store.availableWorkspaces
        _ = store.availableHosts
        _ = store.isLoading
        _ = store.report != nil
    }

    // MARK: - NSToolbarDelegate

    public func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [
            .sidebarTrackingSeparator,
            ItemID.timeRange,
            .flexibleSpace,
            ItemID.workspaceFilter,
            ItemID.hostFilter,
            ItemID.refresh,
            ItemID.exportMenu,
        ]
    }

    public func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarDefaultItemIdentifiers(toolbar)
    }

    public func toolbar(
        _ toolbar: NSToolbar,
        itemForItemIdentifier itemIdentifier: NSToolbarItem.Identifier,
        willBeInsertedIntoToolbar flag: Bool
    ) -> NSToolbarItem? {
        switch itemIdentifier {
        case .sidebarTrackingSeparator:
            guard let splitView = splitController?.splitView else { return nil }
            let item = NSTrackingSeparatorToolbarItem(
                identifier: .sidebarTrackingSeparator,
                splitView: splitView,
                dividerIndex: 0
            )
            sidebarTrackingSeparatorItem = item
            return item

        case ItemID.timeRange:
            let labels = StatsTimeRange.allCases.map(\.title)
            let control = ToolbarSegmentedControl(
                labels: labels,
                initialWidth: 234,
                accessibilityLabel: L10n.string("stats.range.label"),
                accessibilityID: "stats-toolbar-time-range",
                target: self,
                action: #selector(handleTimeRangeChanged(_:))
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = false
            item.isNavigational = false
            item.autovalidates = false
            item.view = control
            item.label = L10n.string("stats.range.label")
            item.paletteLabel = item.label
            item.toolTip = item.label
            timeRangeControl = control
            timeRangeItem = item
            syncTimeRange()
            return item

        case ItemID.workspaceFilter:
            let popup = ToolbarPopUpButton(
                initialWidth: 118,
                accessibilityLabel: L10n.string("stats.filter.workspace"),
                accessibilityID: "stats-toolbar-workspace-filter",
                target: self,
                action: #selector(handleWorkspaceChanged(_:))
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = false
            item.isNavigational = false
            item.autovalidates = false
            item.view = popup
            item.label = L10n.string("stats.filter.workspace")
            item.paletteLabel = item.label
            item.toolTip = item.label
            workspacePopUp = popup
            workspaceFilterItem = item
            syncWorkspaceFilter()
            return item

        case ItemID.hostFilter:
            let popup = ToolbarPopUpButton(
                initialWidth: 100,
                accessibilityLabel: L10n.string("stats.filter.host"),
                accessibilityID: "stats-toolbar-host-filter",
                target: self,
                action: #selector(handleHostChanged(_:))
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = false
            item.isNavigational = false
            item.autovalidates = false
            item.view = popup
            item.label = L10n.string("stats.filter.host")
            item.paletteLabel = item.label
            item.toolTip = item.label
            hostPopUp = popup
            hostFilterItem = item
            syncHostFilter()
            return item

        case ItemID.refresh:
            let label = L10n.string("action.reload")
            let button = ToolbarActionButton(
                symbolName: "arrow.clockwise",
                label: label,
                accessibilityID: "stats-toolbar-refresh",
                target: self,
                action: #selector(handleRefresh(_:))
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = true
            item.isNavigational = false
            item.autovalidates = false
            item.view = button
            item.label = label
            item.paletteLabel = label
            item.toolTip = label
            refreshButton = button
            refreshItem = item
            syncActionButtons()
            return item

        case ItemID.exportMenu:
            let label = L10n.string("stats.export.menu")
            let item = NSMenuToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = true
            item.isNavigational = false
            item.autovalidates = false
            item.showsIndicator = true
            let symbol = NSImage(systemSymbolName: "square.and.arrow.up", accessibilityDescription: label)
            symbol?.isTemplate = true
            item.image = symbol
            item.label = label
            item.paletteLabel = label
            item.toolTip = label
            item.menu = makeExportMenu()
            exportMenuItem = item
            syncActionButtons()
            return item

        default:
            return nil
        }
    }

    public func validateToolbarItem(_ item: NSToolbarItem) -> Bool {
        switch item.itemIdentifier {
        case ItemID.refresh:
            return !(state.store?.isLoading ?? true)
        case ItemID.exportMenu:
            guard let store = state.store else { return false }
            return store.report != nil && !store.isLoading
        default:
            return true
        }
    }

    // MARK: - Synchronization

    public func syncItems() {
        if let attachedWindow {
            updateAdaptiveWidths(forWindowWidth: attachedWindow.frame.width)
        }
        syncTimeRange()
        syncWorkspaceFilter()
        syncHostFilter()
        syncActionButtons()
    }

    private func syncTimeRange() {
        guard let control = timeRangeControl else { return }
        let ranges = StatsTimeRange.allCases
        let titles = ranges.map(\.title)
        if let toolbarSegmented = control as? ToolbarSegmentedControl {
            toolbarSegmented.applyLabels(titles)
        } else {
            if control.segmentCount != ranges.count {
                control.segmentCount = ranges.count
            }
            for (idx, title) in titles.enumerated() where control.label(forSegment: idx) != title {
                control.setLabel(title, forSegment: idx)
            }
        }
        let targetRange = state.store?.selectedTimeRange ?? .all
        if let idx = ranges.firstIndex(of: targetRange), control.selectedSegment != idx {
            control.selectedSegment = idx
        }
        let label = L10n.string("stats.range.label")
        timeRangeItem?.label = label
        timeRangeItem?.toolTip = label
        control.setAccessibilityLabel(label)
    }

    private func syncWorkspaceFilter() {
        guard let popup = workspacePopUp else { return }
        let allLabel = L10n.string("stats.filter.all_workspaces")
        var options = state.store?.availableWorkspaces ?? []
        if let selected = state.store?.selectedWorkspace, !selected.isEmpty, !options.contains(selected) {
            options.append(selected)
            options.sort()
        }
        if options != lastWorkspaceOptions || allLabel != lastWorkspaceAllLabel || popup.numberOfItems == 0 {
            lastWorkspaceOptions = options
            lastWorkspaceAllLabel = allLabel
            popup.removeAllItems()
            let allItem = NSMenuItem(title: allLabel, action: nil, keyEquivalent: "")
            allItem.representedObject = ""
            popup.menu?.addItem(allItem)
            for ws in options {
                let item = NSMenuItem(title: ws, action: nil, keyEquivalent: "")
                item.representedObject = ws
                popup.menu?.addItem(item)
            }
        }
        let targetValue = state.store?.selectedWorkspace ?? ""
        if let matchIndex = popup.itemArray.firstIndex(where: { ($0.representedObject as? String) == targetValue }),
           popup.indexOfSelectedItem != matchIndex {
            popup.selectItem(at: matchIndex)
        }
        let label = L10n.string("stats.filter.workspace")
        workspaceFilterItem?.label = label
        workspaceFilterItem?.toolTip = label
        popup.setAccessibilityLabel(label)
    }

    private func syncHostFilter() {
        guard let popup = hostPopUp else { return }
        let allLabel = L10n.string("stats.filter.all_hosts")
        var options = state.store?.availableHosts ?? []
        if let selected = state.store?.selectedHost, !selected.isEmpty, !options.contains(selected) {
            options.append(selected)
            options.sort()
        }
        if options != lastHostOptions || allLabel != lastHostAllLabel || popup.numberOfItems == 0 {
            lastHostOptions = options
            lastHostAllLabel = allLabel
            popup.removeAllItems()
            let allItem = NSMenuItem(title: allLabel, action: nil, keyEquivalent: "")
            allItem.representedObject = ""
            popup.menu?.addItem(allItem)
            for host in options {
                let item = NSMenuItem(title: host, action: nil, keyEquivalent: "")
                item.representedObject = host
                popup.menu?.addItem(item)
            }
        }
        let targetValue = state.store?.selectedHost ?? ""
        if let matchIndex = popup.itemArray.firstIndex(where: { ($0.representedObject as? String) == targetValue }),
           popup.indexOfSelectedItem != matchIndex {
            popup.selectItem(at: matchIndex)
        }
        let label = L10n.string("stats.filter.host")
        hostFilterItem?.label = label
        hostFilterItem?.toolTip = label
        popup.setAccessibilityLabel(label)
    }

    private func syncActionButtons() {
        let isLoading = state.store?.isLoading ?? false
        let hasReport = state.store?.report != nil

        let reloadLabel = L10n.string("action.reload")
        refreshButton?.toolTip = reloadLabel
        refreshButton?.setAccessibilityLabel(reloadLabel)
        refreshButton?.isEnabled = !isLoading
        refreshItem?.label = reloadLabel
        refreshItem?.toolTip = reloadLabel
        refreshItem?.isEnabled = !isLoading

        let exportLabel = L10n.string("stats.export.menu")
        let canExport = hasReport && !isLoading
        exportMenuItem?.label = exportLabel
        exportMenuItem?.toolTip = exportLabel
        exportMenuItem?.isEnabled = canExport
        jsonMenuItem?.title = L10n.string("stats.export.json")
        jsonMenuItem?.isEnabled = canExport
        csvMenuItem?.title = L10n.string("stats.export.csv")
        csvMenuItem?.isEnabled = canExport
        markdownMenuItem?.title = L10n.string("stats.export.markdown")
        markdownMenuItem?.isEnabled = canExport
    }

    private func makeExportMenu() -> NSMenu {
        let menu = NSMenu(title: L10n.string("stats.export.menu"))
        menu.autoenablesItems = false

        let jsonItem = NSMenuItem(
            title: L10n.string("stats.export.json"),
            action: #selector(handleExportJSON(_:)),
            keyEquivalent: ""
        )
        jsonItem.target = self
        menu.addItem(jsonItem)

        let csvItem = NSMenuItem(
            title: L10n.string("stats.export.csv"),
            action: #selector(handleExportCSV(_:)),
            keyEquivalent: ""
        )
        csvItem.target = self
        menu.addItem(csvItem)

        let mdItem = NSMenuItem(
            title: L10n.string("stats.export.markdown"),
            action: #selector(handleExportMarkdown(_:)),
            keyEquivalent: ""
        )
        mdItem.target = self
        menu.addItem(mdItem)

        self.exportMenu = menu
        self.jsonMenuItem = jsonItem
        self.csvMenuItem = csvItem
        self.markdownMenuItem = mdItem
        return menu
    }

    // MARK: - Actions

    @objc private func handleTimeRangeChanged(_ sender: NSSegmentedControl) {
        let ranges = StatsTimeRange.allCases
        guard let store = state.store,
              sender.selectedSegment >= 0,
              sender.selectedSegment < ranges.count else {
            return
        }
        let chosen = ranges[sender.selectedSegment]
        guard store.selectedTimeRange != chosen else { return }
        store.selectedTimeRange = chosen
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleWorkspaceChanged(_ sender: NSPopUpButton) {
        guard let store = state.store else { return }
        let raw = (sender.selectedItem?.representedObject as? String) ?? ""
        let next: String? = raw.isEmpty ? nil : raw
        guard store.selectedWorkspace != next else { return }
        store.selectedWorkspace = next
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleHostChanged(_ sender: NSPopUpButton) {
        guard let store = state.store else { return }
        let raw = (sender.selectedItem?.representedObject as? String) ?? ""
        let next: String? = raw.isEmpty ? nil : raw
        guard store.selectedHost != next else { return }
        store.selectedHost = next
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleRefresh(_ sender: Any?) {
        guard let store = state.store, !store.isLoading else { return }
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleExportJSON(_ sender: Any?) {
        triggerExport(.json)
    }

    @objc private func handleExportCSV(_ sender: Any?) {
        triggerExport(.csv)
    }

    @objc private func handleExportMarkdown(_ sender: Any?) {
        triggerExport(.markdown)
    }

    private func triggerExport(_ format: StatsFormat) {
        guard let store = state.store, store.report != nil, !store.isLoading else { return }
        if let exportActionHandler {
            exportActionHandler(format, store)
            return
        }
        let panel = NSSavePanel()
        panel.title = L10n.string("stats.export.title")
        panel.nameFieldStringValue = StatsFormatter.defaultExportFilename(for: format)
        guard panel.runModal() == .OK, let destination = panel.url else { return }
        Task { [weak store] in
            _ = await store?.exportReport(format: format, to: destination)
        }
    }
}
