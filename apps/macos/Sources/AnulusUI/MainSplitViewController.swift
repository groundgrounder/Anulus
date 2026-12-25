import AnulusCore
import AppKit
import SwiftUI

private struct SidebarPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        #if DEBUG
        SidebarView(store: store)
            .preferredColorScheme(store.preferredSwiftUIColorScheme)
            .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
        #else
        SidebarView(store: store)
            .preferredColorScheme(store.preferredSwiftUIColorScheme)
        #endif
    }
}

private struct CenterPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        #if DEBUG
        CenterPaneView(store: store)
            .preferredColorScheme(store.preferredSwiftUIColorScheme)
            .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
        #else
        CenterPaneView(store: store)
            .preferredColorScheme(store.preferredSwiftUIColorScheme)
        #endif
    }
}

private struct RightPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        let base = RightPaneView(
            inspector: store.inspector,
            canInsertPathIntoComposer: store.canInsertPathIntoActiveComposer,
            onExternalOpen: { store.openCurrentFileExternally() },
            onExternalOpenURL: { url in store.openFileExternally(at: url) },
            onInsertPath: { url in store.insertFilePathIntoActiveComposer(url) },
            onCopyRelativePath: { url in store.copyRelativePathToPasteboard(url) },
            onRevealInFinder: { url in store.revealFileInFinder(url) },
            onCollapseInspector: { store.rightInspectorVisible = false },
            onOpenLink: { dest in
                let baseDir = store.inspector.document?.url.deletingLastPathComponent().path
                Task { await store.openWorkspaceLink(dest, relativeTo: baseDir) }
            }
        )
        .preferredColorScheme(store.preferredSwiftUIColorScheme)
        #if DEBUG
        base
            .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
        #else
        base
        #endif
    }
}

/// Pure AppKit `NSSplitViewController` directly owned as `window.contentViewController`.
/// Drives programmatic split and toolbar updates asynchronously through `ObservationBridge`
/// and commits user divider drags once on mouse-up.
@MainActor
public final class MainSplitViewController: NSSplitViewController {
    public let store: AppStore
    public let trackingSplitView: TrackingSplitView
    public private(set) lazy var toolbarController = MainToolbarController(
        store: store,
        splitController: self
    )

    public let sidebarHostingController: NSHostingController<AnyView>
    public let centerHostingController: NSHostingController<AnyView>
    public let inspectorHostingController: NSHostingController<AnyView>

    public let sidebarItem: NSSplitViewItem
    public let centerItem: NSSplitViewItem
    public let inspectorItem: NSSplitViewItem

    #if DEBUG
    public private(set) var isProgrammaticDragSimulationActive = false
    #endif

    private struct Placement: Equatable {
        let width: CGFloat
        let left: CGFloat
        let right: CGFloat
        let leftCollapsed: Bool
        let rightCollapsed: Bool
    }

    private var placement: Placement?
    private var applyingState = false
    private var activeDragDividerIndex: Int?

    public var isInteractiveDragInFlight: Bool {
        #if DEBUG
        activeDragDividerIndex != nil
            || trackingSplitView.isInteractiveDragInFlight
            || isProgrammaticDragSimulationActive
        #else
        activeDragDividerIndex != nil
            || trackingSplitView.isInteractiveDragInFlight
        #endif
    }

    public var requiredMinWidth: CGFloat {
        let divider = splitView.dividerThickness
        let leftPart = store.leftSidebarVisible ? (ChromeMetrics.leftMinWidth + divider) : 0
        let rightPart = store.rightInspectorVisible ? (ChromeMetrics.rightMinWidth + divider) : 0
        return leftPart + ChromeMetrics.centerMinWidth + rightPart
    }

    private lazy var bridge = ObservationBridge(
        read: { [weak self] in
            guard let self else { return }
            _ = store.leftSidebarVisible
            _ = store.rightInspectorVisible
            _ = store.leftSidebarWidth
            _ = store.rightInspectorWidth
            toolbarController.observeContent()
        },
        sync: { [weak self] in
            guard let self, isViewLoaded, view.window != nil else { return }
            applyState()
            syncToolbarNow()
        }
    )

    public init(store: AppStore) {
        self.store = store
        self.trackingSplitView = TrackingSplitView()
        self.sidebarHostingController = NSHostingController(rootView: AnyView(SidebarPaneHost(store: store)))
        self.centerHostingController = NSHostingController(rootView: AnyView(CenterPaneHost(store: store)))
        self.inspectorHostingController = NSHostingController(rootView: AnyView(RightPaneHost(store: store)))

        self.sidebarHostingController.sizingOptions = []
        self.centerHostingController.sizingOptions = []
        self.inspectorHostingController.sizingOptions = []

        self.sidebarItem = NSSplitViewItem(sidebarWithViewController: sidebarHostingController)
        self.centerItem = NSSplitViewItem(viewController: centerHostingController)
        self.inspectorItem = NSSplitViewItem(inspectorWithViewController: inspectorHostingController)

        super.init(nibName: nil, bundle: nil)

        trackingSplitView.isVertical = true
        trackingSplitView.dividerStyle = .thin
        trackingSplitView.autosaveName = nil
        trackingSplitView.onDividerDragStateChanged = { [weak self] dragging, index in
            self?.handleDividerDragStateChanged(dragging: dragging, index: index)
        }
        self.splitView = trackingSplitView

        configureSplitItems()
        addSplitViewItem(sidebarItem)
        addSplitViewItem(centerItem)
        addSplitViewItem(inspectorItem)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is unavailable")
    }

    private func configureSplitItems() {
        sidebarItem.minimumThickness = ChromeMetrics.leftMinWidth
        sidebarItem.maximumThickness = ChromeMetrics.leftMaxWidth
        sidebarItem.canCollapse = true
        sidebarItem.canCollapseFromWindowResize = false
        sidebarItem.allowsFullHeightLayout = true
        sidebarItem.automaticallyAdjustsSafeAreaInsets = true
        sidebarItem.titlebarSeparatorStyle = .none
        sidebarItem.holdingPriority = .defaultLow + 10
        sidebarItem.isCollapsed = !store.leftSidebarVisible

        // Detail pane keeps allowsFullHeightLayout = false; permanent active-window
        // NSScrollPocket soft blur without hover is guaranteed by the main window's
        // native window.titleVisibility = .visible.
        centerItem.minimumThickness = ChromeMetrics.centerMinWidth
        centerItem.canCollapse = false
        centerItem.allowsFullHeightLayout = false
        centerItem.automaticallyAdjustsSafeAreaInsets = true
        centerItem.titlebarSeparatorStyle = .none
        centerItem.holdingPriority = .defaultLow

        inspectorItem.minimumThickness = ChromeMetrics.rightMinWidth
        inspectorItem.maximumThickness = ChromeMetrics.rightMaxWidth
        inspectorItem.canCollapse = true
        inspectorItem.canCollapseFromWindowResize = false
        inspectorItem.allowsFullHeightLayout = true
        inspectorItem.automaticallyAdjustsSafeAreaInsets = true
        inspectorItem.titlebarSeparatorStyle = .none
        inspectorItem.holdingPriority = .defaultLow + 10
        inspectorItem.isCollapsed = !store.rightInspectorVisible
    }

    public func requestSync() {
        bridge.request()
    }

    public override func viewDidLoad() {
        super.viewDidLoad()
        splitView.autosaveName = nil
    }

    public override func viewDidAppear() {
        super.viewDidAppear()
        requestSync()
    }

    public override func viewDidLayout() {
        super.viewDidLayout()
        if splitView.bounds.width >= requiredMinWidth,
           placement?.width != splitView.bounds.width {
            requestSync()
        }
    }

    public override func toggleSidebar(_ sender: Any?) {
        store.leftSidebarVisible.toggle()
        requestSync()
    }

    public override func toggleInspector(_ sender: Any?) {
        store.rightInspectorVisible.toggle()
        requestSync()
    }

    // MARK: - Divider Drag Lifecycle

    #if DEBUG
    public func beginSimulatedInteractiveDrag() {
        isProgrammaticDragSimulationActive = true
    }

    public func endSimulatedInteractiveDrag() {
        guard isProgrammaticDragSimulationActive else { return }
        isProgrammaticDragSimulationActive = false
        commitLiveDraggedPaneWidths(dividerIndex: nil)
    }
    #endif

    private func handleDividerDragStateChanged(dragging: Bool, index: Int?) {
        if dragging {
            guard !applyingState,
                  isViewLoaded,
                  view.window != nil,
                  splitView.arrangedSubviews.count == 3,
                  splitView.bounds.width >= requiredMinWidth else {
                return
            }
            activeDragDividerIndex = index
            return
        }
        guard let active = activeDragDividerIndex else { return }
        activeDragDividerIndex = nil
        commitLiveDraggedPaneWidths(dividerIndex: active)
    }

    private func commitLiveDraggedPaneWidths(dividerIndex: Int?) {
        defer {
            placement = nil
            requestSync()
        }
        guard splitView.arrangedSubviews.count == 3 else { return }
        var leftToPersist: CGFloat?
        var rightToPersist: CGFloat?

        if dividerIndex == nil || dividerIndex == 0 {
            if sidebarItem.isCollapsed {
                if store.leftSidebarVisible {
                    store.leftSidebarVisible = false
                }
            } else {
                let width = splitView.arrangedSubviews[0].frame.width
                if width >= ChromeMetrics.leftMinWidth - 0.5 {
                    leftToPersist = SplitShellWidthPolicy.clampLeft(width)
                }
                if !store.leftSidebarVisible {
                    store.leftSidebarVisible = true
                }
            }
        }

        if dividerIndex == nil || dividerIndex == 1 {
            if inspectorItem.isCollapsed {
                if store.rightInspectorVisible {
                    store.rightInspectorVisible = false
                }
            } else {
                let width = splitView.arrangedSubviews[2].frame.width
                if width >= ChromeMetrics.rightMinWidth - 0.5 {
                    rightToPersist = SplitShellWidthPolicy.clampRight(width)
                }
                if !store.rightInspectorVisible {
                    store.rightInspectorVisible = true
                }
            }
        }

        if leftToPersist != nil || rightToPersist != nil {
            store.persistSidebarWidths(left: leftToPersist, right: rightToPersist)
        }
    }

    // MARK: - NSSplitViewDelegate

    public override func splitView(
        _ splitView: NSSplitView,
        constrainSplitPosition proposedPosition: CGFloat,
        ofSubviewAt dividerIndex: Int
    ) -> CGFloat {
        let totalWidth = splitView.bounds.width
        guard totalWidth >= requiredMinWidth else { return proposedPosition }
        let divider = splitView.dividerThickness

        if dividerIndex == 0 {
            let rightOccupied: CGFloat = inspectorItem.isCollapsed
                ? 0
                : (splitView.arrangedSubviews.count == 3
                    ? max(ChromeMetrics.rightMinWidth, splitView.arrangedSubviews[2].frame.width) + divider
                    : ChromeMetrics.rightMinWidth + divider)
            let upper = min(
                ChromeMetrics.leftMaxWidth,
                max(ChromeMetrics.leftMinWidth, totalWidth - rightOccupied - ChromeMetrics.centerMinWidth - divider)
            )
            return min(max(proposedPosition, ChromeMetrics.leftMinWidth), upper)
        } else {
            let proposedRight = totalWidth - proposedPosition - divider
            let leftOccupied: CGFloat = sidebarItem.isCollapsed
                ? 0
                : (splitView.arrangedSubviews.count == 3
                    ? max(ChromeMetrics.leftMinWidth, splitView.arrangedSubviews[0].frame.width) + divider
                    : ChromeMetrics.leftMinWidth + divider)
            let maxRight = min(
                ChromeMetrics.rightMaxWidth,
                max(ChromeMetrics.rightMinWidth, totalWidth - leftOccupied - ChromeMetrics.centerMinWidth - divider)
            )
            let clampedRight = min(max(proposedRight, ChromeMetrics.rightMinWidth), maxRight)
            return totalWidth - clampedRight - divider
        }
    }

    public override func splitViewDidResizeSubviews(_ notification: Notification) {
        super.splitViewDidResizeSubviews(notification)
        if !applyingState {
            requestSync()
        }
    }

    // MARK: - Asynchronous Model Synchronization

    private func applyState() {
        guard !applyingState, !isInteractiveDragInFlight, splitViewItems.count == 3 else { return }
        let totalWidth = splitView.bounds.width
        guard totalWidth >= requiredMinWidth else {
            placement = nil
            return
        }

        let divider = splitView.dividerThickness
        let wantLeftCollapsed = !store.leftSidebarVisible
        let wantRightCollapsed = !store.rightInspectorVisible
        let resolved = SplitShellWidthPolicy.resolve(
            containerWidth: totalWidth,
            desiredLeft: store.leftSidebarWidth,
            desiredRight: store.rightInspectorWidth,
            leftVisible: !wantLeftCollapsed,
            rightVisible: !wantRightCollapsed,
            dividerThickness: divider
        )
        let leftTarget = resolved.leftWidth
        let rightTarget = resolved.rightWidth

        let collapseChanged = sidebarItem.isCollapsed != wantLeftCollapsed
            || inspectorItem.isCollapsed != wantRightCollapsed
        let views = splitView.arrangedSubviews
        let currentLeft = views.count == 3 && !sidebarItem.isCollapsed ? views[0].frame.width : 0
        let currentRight = views.count == 3 && !inspectorItem.isCollapsed ? views[2].frame.width : 0
        let leftDelta = !wantLeftCollapsed && abs(currentLeft - leftTarget) > 0.5
        let rightDelta = !wantRightCollapsed && abs(currentRight - rightTarget) > 0.5

        let next = Placement(
            width: totalWidth,
            left: leftTarget,
            right: rightTarget,
            leftCollapsed: wantLeftCollapsed,
            rightCollapsed: wantRightCollapsed
        )
        guard placement != next || collapseChanged else { return }
        placement = next
        guard collapseChanged || leftDelta || rightDelta else { return }

        applyingState = true
        defer { applyingState = false }

        if sidebarItem.isCollapsed != wantLeftCollapsed {
            sidebarItem.isCollapsed = wantLeftCollapsed
        }
        if inspectorItem.isCollapsed != wantRightCollapsed {
            inspectorItem.isCollapsed = wantRightCollapsed
        }

        let applyLeft = { [self] in
            if !wantLeftCollapsed && (collapseChanged || leftDelta) {
                splitView.setPosition(leftTarget, ofDividerAt: 0)
            }
        }
        let applyRight = { [self] in
            if !wantRightCollapsed && (collapseChanged || rightDelta) {
                let rightPos = max(
                    leftTarget + ChromeMetrics.centerMinWidth + divider,
                    totalWidth - rightTarget - divider
                )
                splitView.setPosition(rightPos, ofDividerAt: 1)
            }
        }

        // Shrink before expanding so the detail column stays >= ChromeMetrics.centerMinWidth
        // across every intermediate layout frame.
        if leftTarget < currentLeft {
            applyLeft()
            applyRight()
        } else {
            applyRight()
            applyLeft()
        }
    }

    public func syncToolbarNow() {
        let views = splitView.arrangedSubviews
        let rightW = (views.count == 3 && !inspectorItem.isCollapsed) ? views[2].frame.width : 0
        let inspectorWidth = inspectorItem.isCollapsed ? 0 : (rightW > 0 ? rightW : store.rightInspectorWidth)
        toolbarController.syncItems(inspectorWidth: inspectorWidth)
    }
}
