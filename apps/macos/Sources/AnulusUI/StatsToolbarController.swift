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

/// Single AppKit `NSToolbarDelegate` owning the Statistics window's unified pure-icon toolbar
/// (Filter menu, Refresh, and Export menu) synchronized with `StatsStore`.
@MainActor
public final class StatsToolbarController: NSObject, NSToolbarDelegate, NSToolbarItemValidation {
    public enum ItemID {
        public static let filterMenu = NSToolbarItem.Identifier("anulus.stats.toolbar.filterMenu")
        public static let refresh = NSToolbarItem.Identifier("anulus.stats.toolbar.refresh")
        public static let exportMenu = NSToolbarItem.Identifier("anulus.stats.toolbar.exportMenu")
    }

    public let toolbar: NSToolbar
    private let state: StatsWindowState
    private weak var splitController: StatsSplitViewController?
    private weak var attachedWindow: NSWindow?

    public private(set) var sidebarTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?
    public private(set) var filterMenuItem: NSMenuToolbarItem?
    public private(set) var refreshItem: NSToolbarItem?
    public private(set) var refreshButton: NSButton?
    public private(set) var exportMenuItem: NSMenuToolbarItem?

    private var filterMenu: NSMenu?
    private var exportMenu: NSMenu?
    private var jsonMenuItem: NSMenuItem?
    private var csvMenuItem: NSMenuItem?
    private var markdownMenuItem: NSMenuItem?

    /// Optional test seam to observe export triggers without opening modal `NSSavePanel`.
    public var exportActionHandler: ((StatsFormat, StatsStore) -> Void)?

    public static func hasActiveFilters(for store: StatsStore?) -> Bool {
        guard let store else { return false }
        return store.selectedTimeRange != .all
            || store.selectedWorkspace != nil
            || store.selectedHost != nil
    }

    public var hasActiveFilters: Bool {
        Self.hasActiveFilters(for: state.store)
    }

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
        syncItems()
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
            .flexibleSpace,
            ItemID.filterMenu,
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

        case ItemID.filterMenu:
            let label = L10n.string("stats.filter.menu")
            let item = NSMenuToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = true
            item.isNavigational = false
            item.autovalidates = false
            item.showsIndicator = false
            let symbol = NSImage(systemSymbolName: "line.3.horizontal.decrease", accessibilityDescription: label)
            symbol?.isTemplate = true
            item.image = symbol
            item.label = label
            item.paletteLabel = label
            item.toolTip = label
            let menu = NSMenu(title: label)
            menu.autoenablesItems = false
            item.menu = menu
            filterMenu = menu
            filterMenuItem = item
            syncFilterMenu()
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
            item.showsIndicator = false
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
        syncFilterMenu()
        syncActionButtons()
    }

    private func syncFilterMenu() {
        guard let item = filterMenuItem else { return }
        let store = state.store
        let active = Self.hasActiveFilters(for: store)
        let baseLabel = L10n.string("stats.filter.menu")

        item.label = baseLabel
        item.paletteLabel = baseLabel
        item.toolTip = active
            ? "\(baseLabel) · \(StatsWindowController.filterSubtitle(for: store))"
            : baseLabel
        item.style = active ? .prominent : .plain

        if item.image?.accessibilityDescription != baseLabel {
            let symbol = NSImage(systemSymbolName: "line.3.horizontal.decrease", accessibilityDescription: baseLabel)
            symbol?.isTemplate = true
            item.image = symbol
        }

        let menu = filterMenu ?? item.menu
        filterMenu = menu
        populateFilterMenu(menu, store: store, hasActiveFilters: active)
    }

    private func populateFilterMenu(
        _ menu: NSMenu,
        store: StatsStore?,
        hasActiveFilters: Bool
    ) {
        menu.removeAllItems()
        menu.title = L10n.string("stats.filter.menu")
        menu.autoenablesItems = false

        let selectedRange = store?.selectedTimeRange ?? .all
        let selectedWorkspace = store?.selectedWorkspace
        let selectedHost = store?.selectedHost

        // 1. Time Range section
        menu.addItem(NSMenuItem.sectionHeader(title: L10n.string("stats.range.label")))
        for range in StatsTimeRange.allCases {
            let entry = NSMenuItem(
                title: range.title,
                action: #selector(handleSelectTimeRange(_:)),
                keyEquivalent: ""
            )
            entry.target = self
            entry.representedObject = range
            entry.state = selectedRange == range ? .on : .off
            menu.addItem(entry)
        }

        // 2. Workspace section
        menu.addItem(.separator())
        menu.addItem(NSMenuItem.sectionHeader(title: L10n.string("stats.filter.workspace")))
        var workspaces = store?.availableWorkspaces ?? []
        if let selectedWorkspace, !selectedWorkspace.isEmpty, !workspaces.contains(selectedWorkspace) {
            workspaces.append(selectedWorkspace)
            workspaces.sort()
        }
        let allWorkspacesItem = NSMenuItem(
            title: L10n.string("stats.filter.all_workspaces"),
            action: #selector(handleSelectWorkspace(_:)),
            keyEquivalent: ""
        )
        allWorkspacesItem.target = self
        allWorkspacesItem.representedObject = ""
        allWorkspacesItem.state = selectedWorkspace == nil ? .on : .off
        menu.addItem(allWorkspacesItem)
        for ws in workspaces {
            let entry = NSMenuItem(
                title: ws,
                action: #selector(handleSelectWorkspace(_:)),
                keyEquivalent: ""
            )
            entry.target = self
            entry.representedObject = ws
            entry.state = selectedWorkspace == ws ? .on : .off
            menu.addItem(entry)
        }

        // 3. Host section
        menu.addItem(.separator())
        menu.addItem(NSMenuItem.sectionHeader(title: L10n.string("stats.filter.host")))
        var hosts = store?.availableHosts ?? []
        if let selectedHost, !selectedHost.isEmpty, !hosts.contains(selectedHost) {
            hosts.append(selectedHost)
            hosts.sort()
        }
        let allHostsItem = NSMenuItem(
            title: L10n.string("stats.filter.all_hosts"),
            action: #selector(handleSelectHost(_:)),
            keyEquivalent: ""
        )
        allHostsItem.target = self
        allHostsItem.representedObject = ""
        allHostsItem.state = selectedHost == nil ? .on : .off
        menu.addItem(allHostsItem)
        for host in hosts {
            let entry = NSMenuItem(
                title: host,
                action: #selector(handleSelectHost(_:)),
                keyEquivalent: ""
            )
            entry.target = self
            entry.representedObject = host
            entry.state = selectedHost == host ? .on : .off
            menu.addItem(entry)
        }

        // 4. Reset Filters footer
        menu.addItem(.separator())
        let resetItem = NSMenuItem(
            title: L10n.string("stats.filter.reset"),
            action: #selector(handleResetFilters(_:)),
            keyEquivalent: ""
        )
        resetItem.target = self
        resetItem.isEnabled = hasActiveFilters
        menu.addItem(resetItem)
    }

    private func syncActionButtons() {
        let isLoading = state.store?.isLoading ?? false
        let hasReport = state.store?.report != nil

        let reloadLabel = L10n.string("action.reload")
        refreshButton?.toolTip = reloadLabel
        refreshButton?.setAccessibilityLabel(reloadLabel)
        refreshButton?.isEnabled = !isLoading
        refreshItem?.label = reloadLabel
        refreshItem?.paletteLabel = reloadLabel
        refreshItem?.toolTip = reloadLabel
        refreshItem?.isEnabled = !isLoading

        let exportLabel = L10n.string("stats.export.menu")
        let canExport = hasReport && !isLoading
        exportMenuItem?.label = exportLabel
        exportMenuItem?.paletteLabel = exportLabel
        exportMenuItem?.toolTip = exportLabel
        exportMenuItem?.isEnabled = canExport
        if exportMenuItem?.image?.accessibilityDescription != exportLabel {
            let symbol = NSImage(systemSymbolName: "square.and.arrow.up", accessibilityDescription: exportLabel)
            symbol?.isTemplate = true
            exportMenuItem?.image = symbol
        }
        exportMenu?.title = exportLabel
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

    private func applyImmediateFilterSync(for store: StatsStore) {
        if let attachedWindow {
            let nextSubtitle = StatsWindowController.filterSubtitle(for: store)
            if attachedWindow.subtitle != nextSubtitle {
                attachedWindow.subtitle = nextSubtitle
            }
        }
        syncFilterMenu()
    }

    // MARK: - Actions

    @objc private func handleSelectTimeRange(_ sender: NSMenuItem) {
        guard let store = state.store,
              let chosen = sender.representedObject as? StatsTimeRange,
              store.selectedTimeRange != chosen else {
            return
        }
        store.selectedTimeRange = chosen
        applyImmediateFilterSync(for: store)
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleSelectWorkspace(_ sender: NSMenuItem) {
        guard let store = state.store else { return }
        let raw = (sender.representedObject as? String) ?? ""
        let next: String? = raw.isEmpty ? nil : raw
        guard store.selectedWorkspace != next else { return }
        store.selectedWorkspace = next
        applyImmediateFilterSync(for: store)
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleSelectHost(_ sender: NSMenuItem) {
        guard let store = state.store else { return }
        let raw = (sender.representedObject as? String) ?? ""
        let next: String? = raw.isEmpty ? nil : raw
        guard store.selectedHost != next else { return }
        store.selectedHost = next
        applyImmediateFilterSync(for: store)
        Task { [weak store] in
            await store?.reload()
        }
    }

    @objc private func handleResetFilters(_ sender: Any?) {
        guard let store = state.store, Self.hasActiveFilters(for: store) else { return }
        store.selectedTimeRange = .all
        store.selectedWorkspace = nil
        store.selectedHost = nil
        applyImmediateFilterSync(for: store)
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
