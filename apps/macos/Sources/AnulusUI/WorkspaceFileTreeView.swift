import AppKit
import SwiftUI

/// Lazily loaded tree node backed by real filesystem directories with canonical symlink-cycle protection.
@MainActor
public final class WorkspaceFileTreeNode: NSObject {
    public let entry: FileDirectoryEntry
    public let remoteRelPath: String?
    public let canonicalRealPath: String
    public let ancestorRealPaths: Set<String>
    public let isSymlinkCycle: Bool
    public private(set) var childrenLoaded: Bool = false
    public private(set) var children: [WorkspaceFileTreeNode] = []

    public var isExpandableDirectory: Bool {
        entry.isDirectory && !isSymlinkCycle
    }

    public init(entry: FileDirectoryEntry, ancestorRealPaths: Set<String>, remoteRelPath: String? = nil) {
        self.entry = entry
        self.remoteRelPath = remoteRelPath
        let resolved = remoteRelPath ?? entry.url.resolvingSymlinksInPath().standardizedFileURL.path
        self.canonicalRealPath = resolved
        self.ancestorRealPaths = ancestorRealPaths
        self.isSymlinkCycle = remoteRelPath == nil && entry.isDirectory && ancestorRealPaths.contains(resolved)
        super.init()
    }

    public func applyRemoteChildren(_ entries: [FileDirectoryEntry]) {
        childrenLoaded = true
        children = entries.map { child in
            let rel = FileInspectorStore.remoteRelPath(from: child.url)
            return WorkspaceFileTreeNode(entry: child, ancestorRealPaths: ancestorRealPaths, remoteRelPath: rel)
        }
    }

    public func loadChildrenIfNeeded() {
        guard !childrenLoaded else { return }
        guard remoteRelPath == nil else {
            return
        }
        childrenLoaded = true
        guard isExpandableDirectory else {
            children = []
            return
        }
        let nextAncestors = ancestorRealPaths.union([canonicalRealPath])
        let entries = FileInspectorStore.listDirectoryEntries(at: entry.url)
        children = entries.map { child in
            WorkspaceFileTreeNode(entry: child, ancestorRealPaths: nextAncestors)
        }
    }

    public func reloadChildren() {
        childrenLoaded = false
        loadChildrenIfNeeded()
    }
}

/// Action handlers wired into `WorkspaceFileTreeView`'s single-click and native `NSMenu` flows.
@MainActor
public struct WorkspaceFileTreeActions {
    public var canInsertPath: Bool
    public var isRemote: Bool
    public var onOpenFile: (URL) -> Void
    public var onInsertPath: (URL) -> Void
    public var onCopyRelativePath: (URL) -> Void
    public var onOpenExternal: (URL) -> Void
    public var onRevealInFinder: (URL) -> Void

    public init(
        canInsertPath: Bool = true,
        isRemote: Bool = false,
        onOpenFile: @escaping (URL) -> Void,
        onInsertPath: @escaping (URL) -> Void = { _ in },
        onCopyRelativePath: @escaping (URL) -> Void = { _ in },
        onOpenExternal: @escaping (URL) -> Void = { _ in },
        onRevealInFinder: @escaping (URL) -> Void = { url in
            NSWorkspace.shared.activateFileViewerSelecting([url])
        }
    ) {
        self.canInsertPath = canInsertPath
        self.isRemote = isRemote
        self.onOpenFile = onOpenFile
        self.onInsertPath = onInsertPath
        self.onCopyRelativePath = onCopyRelativePath
        self.onOpenExternal = onOpenExternal
        self.onRevealInFinder = onRevealInFinder
    }
}

/// Native AppKit `NSOutlineView` + `NSScrollView` bridge for the right-pane workspace file tree.
/// Keeps `automaticallyAdjustsContentInsets = true` so rows glide smoothly beneath the toolbar's
/// native `NSScrollPocket` soft blur.
public struct WorkspaceFileTreeView: NSViewRepresentable {
    @Bindable var inspector: FileInspectorStore
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let topInset: CGFloat
    let actions: WorkspaceFileTreeActions
    var onScrollOffsetChange: ((CGFloat) -> Void)?

    public init(
        inspector: FileInspectorStore,
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool,
        topInset: CGFloat = 24,
        actions: WorkspaceFileTreeActions,
        onScrollOffsetChange: ((CGFloat) -> Void)? = nil
    ) {
        self.inspector = inspector
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.reduceTransparency = reduceTransparency
        self.topInset = topInset
        self.actions = actions
        self.onScrollOffsetChange = onScrollOffsetChange
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(inspector: inspector, actions: actions)
    }

    public func makeNSView(context: Context) -> WorkspaceFileTreeScrollView {
        let outline = WorkspaceFileOutlineView()
        let column = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("workspace-file-column"))
        column.minWidth = 0
        outline.addTableColumn(column)
        outline.outlineTableColumn = column
        outline.headerView = nil
        outline.rowHeight = ChromeMetrics.sidebarRowHeight
        outline.intercellSpacing = NSSize(width: 0, height: 2)
        outline.indentationPerLevel = 14
        outline.style = .plain
        outline.selectionHighlightStyle = .regular
        outline.backgroundColor = .clear
        outline.allowsEmptySelection = true
        outline.autoresizesOutlineColumn = false
        outline.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        outline.focusRingType = .none
        outline.delegate = context.coordinator
        outline.dataSource = context.coordinator
        outline.target = context.coordinator
        outline.action = #selector(Coordinator.handleSingleClick(_:))
        outline.setAccessibilityIdentifier("workspace-file-outline")
        outline.setAccessibilityLabel(L10n.string("inspector.tree.accessibility_label"))

        let scroll = WorkspaceFileTreeScrollView()
        scroll.documentView = outline
        scroll.drawsBackground = false
        scroll.contentView.drawsBackground = false
        scroll.borderType = .noBorder
        scroll.focusRingType = .none
        scroll.hasVerticalScroller = true
        scroll.hasHorizontalScroller = false
        scroll.autohidesScrollers = true
        scroll.automaticallyAdjustsContentInsets = true
        scroll.additionalSafeAreaInsets = NSEdgeInsets(top: topInset, left: 8, bottom: 10, right: 8)
        scroll.onScrollOffsetChange = onScrollOffsetChange
        scroll.installScrollObserver()

        context.coordinator.outlineView = outline
        context.coordinator.update(
            outline: outline,
            rootURL: inspector.rootURL,
            reloadToken: inspector.treeReloadToken,
            expandedPaths: inspector.expandedDirectoryPaths,
            selectedPath: inspector.document?.url.resolvingSymlinksInPath().standardizedFileURL.path,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            actions: actions
        )
        scroll.syncOutlineWidth()
        return scroll
    }

    public func updateNSView(_ scroll: WorkspaceFileTreeScrollView, context: Context) {
        scroll.onScrollOffsetChange = onScrollOffsetChange
        let desired = NSEdgeInsets(top: topInset, left: 8, bottom: 10, right: 8)
        if abs(scroll.additionalSafeAreaInsets.top - desired.top) > 0.25
            || abs(scroll.additionalSafeAreaInsets.left - desired.left) > 0.25
            || abs(scroll.additionalSafeAreaInsets.bottom - desired.bottom) > 0.25
            || abs(scroll.additionalSafeAreaInsets.right - desired.right) > 0.25 {
            scroll.additionalSafeAreaInsets = desired
        }
        guard let outline = scroll.documentView as? WorkspaceFileOutlineView else { return }
        context.coordinator.inspector = inspector
        context.coordinator.update(
            outline: outline,
            rootURL: inspector.rootURL,
            reloadToken: inspector.treeReloadToken,
            expandedPaths: inspector.expandedDirectoryPaths,
            selectedPath: inspector.document?.url.resolvingSymlinksInPath().standardizedFileURL.path,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            actions: actions
        )
        scroll.syncOutlineWidth()
    }

    // MARK: - Coordinator

    @MainActor
    public final class Coordinator: NSObject, NSOutlineViewDataSource, NSOutlineViewDelegate {
        var inspector: FileInspectorStore
        var actions: WorkspaceFileTreeActions
        weak var outlineView: WorkspaceFileOutlineView?

        public private(set) var roots: [WorkspaceFileTreeNode] = []
        private var loadedRootPath: String?
        private var lastReloadToken: Int = -1
        private var lastSelectedPath: String?
        private var dark: Bool = false
        private var increasedContrast: Bool = false
        private var reduceTransparency: Bool = false
        private var isUpdating = false

        init(inspector: FileInspectorStore, actions: WorkspaceFileTreeActions) {
            self.inspector = inspector
            self.actions = actions
        }

        func update(
            outline: NSOutlineView,
            rootURL: URL?,
            reloadToken: Int,
            expandedPaths: Set<String>,
            selectedPath: String?,
            dark: Bool,
            increasedContrast: Bool,
            reduceTransparency: Bool,
            actions: WorkspaceFileTreeActions
        ) {
            self.actions = actions
            let themeChanged = self.dark != dark
                || self.increasedContrast != increasedContrast
                || self.reduceTransparency != reduceTransparency
            self.dark = dark
            self.increasedContrast = increasedContrast
            self.reduceTransparency = reduceTransparency

            let normalizedRoot = rootURL?.standardizedFileURL.path
            let rootChanged = loadedRootPath != normalizedRoot
            let needsReload = rootChanged || lastReloadToken != reloadToken

            isUpdating = true
            defer { isUpdating = false }

            if needsReload {
                loadedRootPath = normalizedRoot
                lastReloadToken = reloadToken
                if inspector.isRemotePeer {
                    roots = inspector.entries.map { entry in
                        let rel = FileInspectorStore.remoteRelPath(from: entry.url)
                        let node = WorkspaceFileTreeNode(entry: entry, ancestorRealPaths: [], remoteRelPath: rel)
                        hydrateCachedRemoteChildren(node)
                        return node
                    }
                } else if let rootURL {
                    let rootReal = rootURL.resolvingSymlinksInPath().standardizedFileURL.path
                    let ancestors: Set<String> = [rootReal]
                    let rootEntries: [FileDirectoryEntry]
                    if let currentDirPath = inspector.currentDirectoryURL?.standardizedFileURL.path,
                       currentDirPath == normalizedRoot {
                        rootEntries = inspector.entries
                    } else {
                        rootEntries = FileInspectorStore.listDirectoryEntries(at: rootURL)
                    }
                    roots = rootEntries.map { WorkspaceFileTreeNode(entry: $0, ancestorRealPaths: ancestors) }
                } else {
                    roots = []
                }
                outline.reloadData()
                restoreExpandedDirectories(expandedPaths, in: outline)
            } else if !expandedPaths.isEmpty {
                restoreExpandedDirectories(expandedPaths, in: outline)
            }

            if lastSelectedPath != selectedPath || needsReload {
                lastSelectedPath = selectedPath
                if let selectedPath, let match = findVisibleNode(matchingRealPath: selectedPath) {
                    let row = outline.row(forItem: match)
                    if row >= 0 {
                        outline.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
                    }
                } else if selectedPath == nil {
                    outline.deselectAll(nil)
                }
            }

            if themeChanged || needsReload {
                outline.enumerateAvailableRowViews { rowView, _ in
                    if let treeRow = rowView as? WorkspaceFileTreeRowView {
                        treeRow.applyTheme(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        )
                    }
                }
            }
        }

        private func hydrateCachedRemoteChildren(_ node: WorkspaceFileTreeNode) {
            guard let rel = node.remoteRelPath, node.entry.isDirectory else { return }
            if let cached = inspector.cachedRemoteChildren(for: rel) {
                node.applyRemoteChildren(cached)
                for child in node.children {
                    hydrateCachedRemoteChildren(child)
                }
            }
        }

        private func restoreExpandedDirectories(_ expandedPaths: Set<String>, in outline: NSOutlineView) {
            guard !expandedPaths.isEmpty else { return }
            let sortedPaths = expandedPaths.sorted { lhs, rhs in
                let lDepth = lhs.split(separator: "/").count
                let rDepth = rhs.split(separator: "/").count
                if lDepth != rDepth { return lDepth < rDepth }
                return lhs < rhs
            }
            for targetPath in sortedPaths {
                if let node = findNode(matchingStandardPath: targetPath, in: roots),
                   node.isExpandableDirectory,
                   !outline.isItemExpanded(node) {
                    if let rel = node.remoteRelPath {
                        if let cached = inspector.cachedRemoteChildren(for: rel) {
                            node.applyRemoteChildren(cached)
                        } else {
                            inspector.loadRemoteSubdirectoryIfNeeded(relPath: rel)
                        }
                    } else {
                        node.loadChildrenIfNeeded()
                    }
                    outline.expandItem(node)
                }
            }
        }

        private func findNode(matchingStandardPath path: String, in list: [WorkspaceFileTreeNode]) -> WorkspaceFileTreeNode? {
            for node in list {
                let stdPath = node.entry.url.standardizedFileURL.path
                if stdPath == path {
                    return node
                }
                if node.isExpandableDirectory && path.hasPrefix(stdPath + "/") {
                    node.loadChildrenIfNeeded()
                    if let found = findNode(matchingStandardPath: path, in: node.children) {
                        return found
                    }
                }
            }
            return nil
        }

        private func findVisibleNode(matchingRealPath realPath: String) -> WorkspaceFileTreeNode? {
            func search(_ list: [WorkspaceFileTreeNode]) -> WorkspaceFileTreeNode? {
                for node in list {
                    if node.canonicalRealPath == realPath {
                        return node
                    }
                    if node.childrenLoaded, let found = search(node.children) {
                        return found
                    }
                }
                return nil
            }
            return search(roots)
        }

        // MARK: - NSOutlineViewDataSource

        public func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
            guard let node = item as? WorkspaceFileTreeNode else {
                return roots.count
            }
            if let rel = node.remoteRelPath {
                if let cached = inspector.cachedRemoteChildren(for: rel) {
                    if !node.childrenLoaded {
                        node.applyRemoteChildren(cached)
                    }
                } else {
                    inspector.loadRemoteSubdirectoryIfNeeded(relPath: rel)
                }
                return node.children.count
            }
            node.loadChildrenIfNeeded()
            return node.children.count
        }

        public func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
            guard let node = item as? WorkspaceFileTreeNode else {
                return roots[index]
            }
            if node.remoteRelPath == nil {
                node.loadChildrenIfNeeded()
            }
            return node.children[index]
        }

        public func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
            (item as? WorkspaceFileTreeNode)?.isExpandableDirectory ?? false
        }

        // MARK: - NSOutlineViewDelegate

        public func outlineView(_ outlineView: NSOutlineView, rowViewForItem item: Any) -> NSTableRowView? {
            let row = WorkspaceFileTreeRowView()
            row.applyTheme(
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency
            )
            return row
        }

        public func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
            guard let node = item as? WorkspaceFileTreeNode else { return nil }
            let id = NSUserInterfaceItemIdentifier("workspace-file-cell")
            let cell = (outlineView.makeView(withIdentifier: id, owner: self) as? WorkspaceFileTreeCellView)
                ?? WorkspaceFileTreeCellView(identifier: id)
            let row = outlineView.row(forItem: item)
            let selected = row >= 0 && outlineView.isRowSelected(row)
            cell.configure(node: node, selected: selected, hovered: false)
            return cell
        }

        public func outlineViewItemDidExpand(_ notification: Notification) {
            guard !isUpdating,
                  let node = notification.userInfo?["NSObject"] as? WorkspaceFileTreeNode else { return }
            inspector.setDirectoryExpanded(node.entry.url.path, expanded: true)
            if let rel = node.remoteRelPath {
                inspector.loadRemoteSubdirectoryIfNeeded(relPath: rel)
            }
        }

        public func outlineViewItemDidCollapse(_ notification: Notification) {
            guard !isUpdating,
                  let node = notification.userInfo?["NSObject"] as? WorkspaceFileTreeNode else { return }
            inspector.setDirectoryExpanded(node.entry.url.path, expanded: false)
        }

        // MARK: - Single Click & Keyboard Activation

        @objc func handleSingleClick(_ sender: Any?) {
            guard !isUpdating, let outline = sender as? NSOutlineView else { return }
            let row = outline.clickedRow
            activateRow(row, in: outline)
        }

        func activateRow(_ row: Int, in outline: NSOutlineView) {
            guard row >= 0, let node = outline.item(atRow: row) as? WorkspaceFileTreeNode else { return }
            if node.entry.isDirectory {
                guard node.isExpandableDirectory else { return }
                if outline.isItemExpanded(node) {
                    outline.collapseItem(node)
                } else {
                    node.loadChildrenIfNeeded()
                    outline.expandItem(node)
                }
            } else {
                actions.onOpenFile(node.entry.url)
            }
        }

        // MARK: - Single-Pass Native Context Menu

        public func contextMenu(for event: NSEvent, in outline: NSOutlineView) -> NSMenu? {
            let location = outline.convert(event.locationInWindow, from: nil)
            let row = outline.row(at: location)
            return contextMenu(forRow: row, in: outline)
        }

        public func contextMenu(forRow row: Int, in outline: NSOutlineView) -> NSMenu? {
            guard row >= 0, let node = outline.item(atRow: row) as? WorkspaceFileTreeNode else {
                return nil
            }
            if outline.selectedRow != row {
                let prev = isUpdating
                isUpdating = true
                outline.selectRowIndexes(IndexSet(integer: row), byExtendingSelection: false)
                isUpdating = prev
            }

            let menu = NSMenu()
            menu.autoenablesItems = false

            // Group 1: Open file / Expand or Collapse folder
            if node.entry.isDirectory {
                let isExpanded = outline.isItemExpanded(node)
                let title = isExpanded
                    ? L10n.string("inspector.menu.collapse_folder")
                    : L10n.string("inspector.menu.expand_folder")
                let symbol = isExpanded ? "chevron.down.circle" : "chevron.right.circle"
                let toggleItem = makeMenuItem(
                    title: title,
                    symbolName: symbol,
                    action: #selector(handleMenuToggleFolder(_:)),
                    representedObject: node,
                    enabled: node.isExpandableDirectory
                )
                toggleItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-toggle-folder")
                menu.addItem(toggleItem)
            } else {
                let openItem = makeMenuItem(
                    title: L10n.string("inspector.menu.open_file"),
                    symbolName: "doc.text",
                    action: #selector(handleMenuOpenFile(_:)),
                    representedObject: node,
                    enabled: true
                )
                openItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-open-file")
                menu.addItem(openItem)
            }

            menu.addItem(.separator())

            // Group 2: Path actions
            if !actions.isRemote && actions.canInsertPath {
                let insertItem = makeMenuItem(
                    title: L10n.string("inspector.menu.insert_path"),
                    symbolName: "text.insert",
                    action: #selector(handleMenuInsertPath(_:)),
                    representedObject: node,
                    enabled: true
                )
                insertItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-insert-path")
                menu.addItem(insertItem)
            }

            let copyRelItem = makeMenuItem(
                title: L10n.string("inspector.menu.copy_relative_path"),
                symbolName: "doc.on.doc",
                action: #selector(handleMenuCopyRelativePath(_:)),
                representedObject: node,
                enabled: true
            )
            copyRelItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-copy-relative-path")
            menu.addItem(copyRelItem)

            if !actions.isRemote {
                menu.addItem(.separator())

                // Group 3: External open & Finder
                let externalItem = makeMenuItem(
                    title: L10n.string("inspector.menu.open_external"),
                    symbolName: "arrow.up.forward.square",
                    action: #selector(handleMenuOpenExternal(_:)),
                    representedObject: node,
                    enabled: true
                )
                externalItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-open-external")
                menu.addItem(externalItem)

                let revealItem = makeMenuItem(
                    title: L10n.string("inspector.menu.reveal_in_finder"),
                    symbolName: "folder",
                    action: #selector(handleMenuRevealInFinder(_:)),
                    representedObject: node,
                    enabled: true
                )
                revealItem.identifier = NSUserInterfaceItemIdentifier("tree-menu-reveal-in-finder")
                menu.addItem(revealItem)
            }

            return menu
        }

        private func makeMenuItem(
            title: String,
            symbolName: String,
            action: Selector,
            representedObject: Any?,
            enabled: Bool
        ) -> NSMenuItem {
            let item = NSMenuItem(title: title, action: action, keyEquivalent: "")
            item.target = self
            item.representedObject = representedObject
            item.isEnabled = enabled
            let symbol = NSImage(systemSymbolName: symbolName, accessibilityDescription: nil)
            symbol?.isTemplate = true
            item.image = symbol
            return item
        }

        @objc private func handleMenuOpenFile(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode else { return }
            actions.onOpenFile(node.entry.url)
        }

        @objc private func handleMenuToggleFolder(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode,
                  let outline = outlineView,
                  node.isExpandableDirectory else { return }
            if outline.isItemExpanded(node) {
                outline.collapseItem(node)
            } else {
                node.loadChildrenIfNeeded()
                outline.expandItem(node)
            }
        }

        @objc private func handleMenuInsertPath(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode else { return }
            actions.onInsertPath(node.entry.url)
        }

        @objc private func handleMenuCopyRelativePath(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode else { return }
            actions.onCopyRelativePath(node.entry.url)
        }

        @objc private func handleMenuOpenExternal(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode else { return }
            actions.onOpenExternal(node.entry.url)
        }

        @objc private func handleMenuRevealInFinder(_ item: NSMenuItem) {
            guard let node = item.representedObject as? WorkspaceFileTreeNode else { return }
            actions.onRevealInFinder(node.entry.url)
        }
    }
}

// MARK: - ScrollView, OutlineView, CellView, RowView

@MainActor
public final class WorkspaceFileTreeScrollView: NSScrollView {
    private var lastTopInset: CGFloat = 0
    private var lastReportedScrollOffset: CGFloat = -1
    private var syncingOutlineWidth = false
    private nonisolated(unsafe) var boundsObserver: NSObjectProtocol?
    var onScrollOffsetChange: ((CGFloat) -> Void)?

    public var availableDocumentWidth: CGFloat {
        let left = max(contentInsets.left, additionalSafeAreaInsets.left)
        let right = max(contentInsets.right, additionalSafeAreaInsets.right)
        return max(0, contentView.bounds.width - left - right)
    }

    deinit {
        if let boundsObserver {
            NotificationCenter.default.removeObserver(boundsObserver)
        }
    }

    func installScrollObserver() {
        guard boundsObserver == nil else { return }
        contentView.postsBoundsChangedNotifications = true
        boundsObserver = NotificationCenter.default.addObserver(
            forName: NSView.boundsDidChangeNotification,
            object: contentView,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reportScrollOffset()
            }
        }
        reportScrollOffset()
    }

    func reportScrollOffset() {
        let offset = max(0, contentView.bounds.origin.y + contentInsets.top)
        guard abs(offset - lastReportedScrollOffset) > 0.25 else { return }
        lastReportedScrollOffset = offset
        onScrollOffsetChange?(offset)
    }

    public func syncOutlineWidth() {
        guard !syncingOutlineWidth, let outline = documentView as? WorkspaceFileOutlineView else { return }
        let targetWidth = availableDocumentWidth
        guard targetWidth > 0 else { return }
        syncingOutlineWidth = true
        defer { syncingOutlineWidth = false }

        if let column = outline.outlineTableColumn ?? outline.tableColumns.first {
            if column.minWidth > 0 { column.minWidth = 0 }
            if abs(column.maxWidth - targetWidth) > 0.25 { column.maxWidth = targetWidth }
            if abs(column.width - targetWidth) > 0.25 { column.width = targetWidth }
        }
        if abs(outline.frame.origin.x) > 0.25 {
            outline.setFrameOrigin(NSPoint(x: 0, y: outline.frame.origin.y))
        }
        if abs(outline.frame.width - targetWidth) > 0.25 {
            outline.setFrameSize(NSSize(width: targetWidth, height: outline.frame.height))
        }
        let desiredOriginX = -contentInsets.left
        if abs(contentView.bounds.origin.x - desiredOriginX) > 0.25 {
            contentView.scroll(to: NSPoint(x: desiredOriginX, y: contentView.bounds.origin.y))
            reflectScrolledClipView(contentView)
        }
        outline.enumerateAvailableRowViews { rowView, _ in
            if abs(rowView.frame.origin.x) > 0.25 || abs(rowView.frame.width - targetWidth) > 0.25 {
                rowView.frame = NSRect(x: 0, y: rowView.frame.origin.y, width: targetWidth, height: rowView.frame.height)
                rowView.needsDisplay = true
            }
        }
    }

    public override func tile() {
        super.tile()
        let currentTopInset = contentInsets.top
        if abs(currentTopInset - lastTopInset) > 0.25 {
            let wasAtTop = abs(contentView.bounds.origin.y + lastTopInset) <= 1.0
            lastTopInset = currentTopInset
            if wasAtTop {
                contentView.scroll(to: NSPoint(x: -contentInsets.left, y: -currentTopInset))
                reflectScrolledClipView(contentView)
            }
        }
        syncOutlineWidth()
        reportScrollOffset()
    }

    public override func layout() {
        super.layout()
        syncOutlineWidth()
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        syncOutlineWidth()
    }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        syncOutlineWidth()
        if window != nil {
            DispatchQueue.main.async { [weak self] in
                self?.syncOutlineWidth()
            }
        }
    }
}

@MainActor
public final class WorkspaceFileOutlineView: NSOutlineView {
    public override func setFrameSize(_ newSize: NSSize) {
        var adjusted = newSize
        if let scroll = enclosingScrollView as? WorkspaceFileTreeScrollView {
            let targetWidth = scroll.availableDocumentWidth
            if targetWidth > 0 {
                adjusted.width = targetWidth
            }
        }
        super.setFrameSize(adjusted)
    }

    public override func tile() {
        super.tile()
        (enclosingScrollView as? WorkspaceFileTreeScrollView)?.syncOutlineWidth()
    }

    public override func resize(withOldSuperviewSize oldSize: NSSize) {
        super.resize(withOldSuperviewSize: oldSize)
        (enclosingScrollView as? WorkspaceFileTreeScrollView)?.syncOutlineWidth()
    }

    public override func reloadData() {
        super.reloadData()
        (enclosingScrollView as? WorkspaceFileTreeScrollView)?.syncOutlineWidth()
    }

    public override func expandItem(_ item: Any?, expandChildren: Bool) {
        super.expandItem(item, expandChildren: expandChildren)
        (enclosingScrollView as? WorkspaceFileTreeScrollView)?.syncOutlineWidth()
    }

    public override func collapseItem(_ item: Any?, collapseChildren: Bool) {
        super.collapseItem(item, collapseChildren: collapseChildren)
        (enclosingScrollView as? WorkspaceFileTreeScrollView)?.syncOutlineWidth()
    }

    public override func menu(for event: NSEvent) -> NSMenu? {
        (delegate as? WorkspaceFileTreeView.Coordinator)?.contextMenu(for: event, in: self)
            ?? super.menu(for: event)
    }

    public override func keyDown(with event: NSEvent) {
        let isReturn = event.keyCode == 36 || event.keyCode == 76
        if isReturn, selectedRow >= 0, let coordinator = delegate as? WorkspaceFileTreeView.Coordinator {
            coordinator.activateRow(selectedRow, in: self)
            return
        }
        super.keyDown(with: event)
    }
}

@MainActor
public final class WorkspaceFileTreeCellView: NSTableCellView {
    public let iconView = NSImageView()
    public let nameField = NSTextField(labelWithString: "")
    public let sizeField = NSTextField(labelWithString: "")
    private(set) var isDirectoryEntry: Bool = false

    init(identifier: NSUserInterfaceItemIdentifier) {
        super.init(frame: .zero)
        self.identifier = identifier

        iconView.translatesAutoresizingMaskIntoConstraints = false
        iconView.imageScaling = .scaleProportionallyDown

        nameField.translatesAutoresizingMaskIntoConstraints = false
        nameField.font = .systemFont(ofSize: 13, weight: .regular)
        nameField.textColor = .labelColor
        nameField.lineBreakMode = .byTruncatingTail
        nameField.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        nameField.setContentHuggingPriority(.defaultLow, for: .horizontal)

        sizeField.translatesAutoresizingMaskIntoConstraints = false
        sizeField.font = .monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        sizeField.textColor = .tertiaryLabelColor
        sizeField.alignment = .right
        sizeField.setContentCompressionResistancePriority(.required, for: .horizontal)
        sizeField.setContentHuggingPriority(.required, for: .horizontal)

        addSubview(iconView)
        addSubview(nameField)
        addSubview(sizeField)
        self.imageView = iconView
        self.textField = nameField

        NSLayoutConstraint.activate([
            iconView.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 4),
            iconView.centerYAnchor.constraint(equalTo: centerYAnchor),
            iconView.widthAnchor.constraint(equalToConstant: 15),
            iconView.heightAnchor.constraint(equalToConstant: 15),

            nameField.leadingAnchor.constraint(equalTo: iconView.trailingAnchor, constant: 7),
            nameField.centerYAnchor.constraint(equalTo: centerYAnchor),
            nameField.trailingAnchor.constraint(lessThanOrEqualTo: sizeField.leadingAnchor, constant: -6),

            sizeField.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -ChromeMetrics.sidebarRowHorizontalPadding),
            sizeField.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func configure(node: WorkspaceFileTreeNode, selected: Bool, hovered: Bool) {
        isDirectoryEntry = node.entry.isDirectory
        nameField.stringValue = node.entry.name
        let symbolName: String
        if node.entry.isDirectory {
            symbolName = "folder"
        } else {
            symbolName = FileInspectorStore.isImagePath(node.entry.url) ? "photo" : "doc.text"
        }
        let symbolConfig = NSImage.SymbolConfiguration(pointSize: 13.5, weight: .regular)
        let image = NSImage(systemSymbolName: symbolName, accessibilityDescription: nil)?
            .withSymbolConfiguration(symbolConfig)
        image?.isTemplate = true
        iconView.image = image

        if node.entry.isDirectory {
            sizeField.stringValue = ""
            sizeField.isHidden = true
        } else {
            sizeField.stringValue = SidebarProjection.formatFileSize(node.entry.sizeBytes)
            sizeField.isHidden = false
        }
        toolTip = node.entry.url.path
        updateTone(selected: selected, hovered: hovered)
    }

    func updateTone(selected: Bool, hovered: Bool) {
        nameField.font = .systemFont(ofSize: 13, weight: selected ? .medium : .regular)
        nameField.textColor = .labelColor
        switch ChromePalette.fileIconTone(isDirectory: isDirectoryEntry, selected: selected, hovered: hovered) {
        case .accent:
            iconView.contentTintColor = .controlAccentColor
        case .primary:
            iconView.contentTintColor = .labelColor
        case .secondary:
            iconView.contentTintColor = .secondaryLabelColor
        }
    }
}

@MainActor
public final class WorkspaceFileTreeRowView: NSTableRowView {
    private var trackingArea: NSTrackingArea?
    private var dark: Bool = false
    private var increasedContrast: Bool = false
    private var reduceTransparency: Bool = false

    public var isHovered: Bool = false {
        didSet {
            if isHovered != oldValue {
                syncCellTone()
                needsDisplay = true
            }
        }
    }

    public override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }

    public override var isSelected: Bool {
        didSet {
            if isSelected != oldValue {
                syncCellTone()
                needsDisplay = true
            }
        }
    }

    func applyTheme(dark: Bool, increasedContrast: Bool, reduceTransparency: Bool) {
        let changed = self.dark != dark
            || self.increasedContrast != increasedContrast
            || self.reduceTransparency != reduceTransparency
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.reduceTransparency = reduceTransparency
        if changed {
            needsDisplay = true
        }
    }

    public override func didAddSubview(_ subview: NSView) {
        super.didAddSubview(subview)
        syncCellTone()
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    public override func mouseEntered(with event: NSEvent) {
        super.mouseEntered(with: event)
        isHovered = true
    }

    public override func mouseExited(with event: NSEvent) {
        super.mouseExited(with: event)
        isHovered = false
    }

    private func syncCellTone() {
        for subview in subviews {
            if let cell = subview as? WorkspaceFileTreeCellView {
                cell.updateTone(selected: isSelected, hovered: isHovered)
            }
        }
    }

    private func resolvedAppearanceFlags() -> (dark: Bool, increasedContrast: Bool, reduceTransparency: Bool) {
        let best = effectiveAppearance.bestMatch(from: [
            .accessibilityHighContrastDarkAqua,
            .accessibilityHighContrastAqua,
            .darkAqua,
            .aqua,
        ])
        let effHC = increasedContrast
            || best == .accessibilityHighContrastDarkAqua
            || best == .accessibilityHighContrastAqua
            || NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast
        let effRT = reduceTransparency || NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency
        return (dark, effHC, effRT)
    }

    public override func drawBackground(in dirtyRect: NSRect) {
        guard !isSelected, isHovered else { return }
        let (effDark, effHC, effRT) = resolvedAppearanceFlags()
        let rect = bounds.insetBy(dx: 1, dy: 0.5)
        guard rect.width > 0, rect.height > 0 else { return }
        let radius = min(ChromeMetrics.rowRadius, rect.height / 2)
        let path = NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius)
        ChromePalette.nsRowHover(dark: effDark, increasedContrast: effHC, reduceTransparency: effRT).setFill()
        path.fill()
    }

    public override func drawSelection(in dirtyRect: NSRect) {
        guard selectionHighlightStyle != .none else { return }
        let (effDark, effHC, effRT) = resolvedAppearanceFlags()
        let rect = bounds.insetBy(dx: 1, dy: 0.5)
        guard rect.width > 0, rect.height > 0 else { return }
        let radius = min(ChromeMetrics.rowRadius, rect.height / 2)
        let path = NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius)
        ChromePalette.nsRowSelected(dark: effDark, increasedContrast: effHC, reduceTransparency: effRT).setFill()
        path.fill()
        if effHC || effRT {
            ChromePalette.nsSelectionBorder(dark: effDark, increasedContrast: effHC, reduceTransparency: effRT).setStroke()
            path.lineWidth = 1.0
            path.stroke()
        }
    }
}
