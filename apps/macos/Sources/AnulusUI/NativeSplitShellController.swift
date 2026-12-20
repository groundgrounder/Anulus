import AnulusCore
import AppKit
import SwiftUI

/// Tracks interactive divider drags explicitly from divider `mouseDown` through mouse-up.
/// Never infers a drag from `NSApp.currentEvent?.type == .leftMouseUp` alone so stale mouse-up
/// events from menus or open panels cannot corrupt split widths.
@MainActor
public final class TrackingSplitView: NSSplitView {
    public private(set) var isInteractiveDragInFlight = false
    var onInteractiveDragBegan: (() -> Void)?
    var onInteractiveDragEnded: (() -> Void)?

    public override func mouseDown(with event: NSEvent) {
        let localPoint = convert(event.locationInWindow, from: nil)
        guard isPointNearDivider(localPoint) else {
            super.mouseDown(with: event)
            return
        }
        isInteractiveDragInFlight = true
        onInteractiveDragBegan?()
        defer {
            isInteractiveDragInFlight = false
            onInteractiveDragEnded?()
        }
        super.mouseDown(with: event)
    }

    func isPointNearDivider(_ point: NSPoint, tolerance: CGFloat = 10) -> Bool {
        let visibleViews = arrangedSubviews.filter { !$0.isHidden && $0.frame.width > 0.5 && $0.frame.height > 0.5 }
        guard visibleViews.count >= 2 else { return false }
        for index in 0..<(visibleViews.count - 1) {
            let leading = visibleViews[index]
            let trailing = visibleViews[index + 1]
            if isVertical {
                let seam = (leading.frame.maxX + trailing.frame.minX) * 0.5
                if abs(point.x - seam) <= tolerance {
                    return true
                }
            } else {
                let seam = (leading.frame.maxY + trailing.frame.minY) * 0.5
                if abs(point.y - seam) <= tolerance {
                    return true
                }
            }
        }
        return false
    }
}

/// Shared key-window activity state driving uniform inactive dimming inside custom `NSToolbarItem` views.
@Observable
@MainActor
public final class ToolbarWindowActivityState {
    public var isWindowActive: Bool = true
    public var appIsActive: Bool = true
    public var forceInactiveOverride: Bool = false

    public init(
        isWindowActive: Bool = true,
        appIsActive: Bool = true,
        forceInactiveOverride: Bool = false
    ) {
        self.isWindowActive = isWindowActive
        self.appIsActive = appIsActive
        self.forceInactiveOverride = forceInactiveOverride
    }

    public var effectiveWindowActive: Bool {
        !forceInactiveOverride && isWindowActive
    }
}

/// Native bordered toolbar action button refusing first responder so cold launches never show
/// unintended focus rings on toolbar controls.
@MainActor
final class ToolbarActionButton: NSButton {
    override var acceptsFirstResponder: Bool { false }

    init(
        symbolName: String,
        label: String,
        accessibilityID: String,
        target: AnyObject?,
        action: Selector?
    ) {
        super.init(
            frame: NSRect(
                x: 0,
                y: 0,
                width: ChromeMetrics.toolbarButtonSize,
                height: ChromeMetrics.toolbarButtonSize
            )
        )
        bezelStyle = .toolbar
        isBordered = true
        imagePosition = .imageOnly
        imageScaling = .scaleProportionallyDown
        setButtonType(.momentaryPushIn)
        refusesFirstResponder = true
        focusRingType = .none
        translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            widthAnchor.constraint(equalToConstant: ChromeMetrics.toolbarButtonSize),
            heightAnchor.constraint(equalToConstant: ChromeMetrics.toolbarButtonSize),
        ])
        self.target = target
        self.action = action
        update(symbolName: symbolName, label: label, accessibilityID: accessibilityID)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    func update(symbolName: String, label: String, accessibilityID: String) {
        let symbol = NSImage(systemSymbolName: symbolName, accessibilityDescription: label)
        symbol?.isTemplate = true
        image = symbol
        toolTip = label
        setAccessibilityLabel(label)
        setAccessibilityIdentifier(accessibilityID)
    }
}

/// Width-budgeted AppKit container hosting a borderless SwiftUI toolbar title view without
/// overflowing divider seams during narrow resizes.
@MainActor
final class ToolbarTitleContainerView<Content: View>: NSView {
    let hostingView: NSHostingView<Content>
    private var preferredWidthConstraint: NSLayoutConstraint?
    private var maxWidthConstraint: NSLayoutConstraint?

    var maxAllowedWidth: CGFloat = 280 {
        didSet {
            let clamped = max(44, maxAllowedWidth.rounded(.down))
            if abs(clamped - (maxWidthConstraint?.constant ?? -1)) >= 1 {
                maxWidthConstraint?.constant = clamped
                refreshPreferredWidth()
            }
        }
    }

    init(rootView: Content, initialMaxWidth: CGFloat) {
        self.hostingView = NSHostingView(rootView: rootView)
        let safeInitial = max(44, initialMaxWidth)
        self.maxAllowedWidth = safeInitial
        super.init(frame: NSRect(x: 0, y: 0, width: safeInitial, height: 32))
        translatesAutoresizingMaskIntoConstraints = false
        hostingView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(hostingView)
        let maxConstraint = widthAnchor.constraint(lessThanOrEqualToConstant: safeInitial)
        maxConstraint.priority = .required
        self.maxWidthConstraint = maxConstraint
        let prefConstraint = widthAnchor.constraint(equalToConstant: safeInitial)
        prefConstraint.priority = .defaultHigh
        self.preferredWidthConstraint = prefConstraint
        NSLayoutConstraint.activate([
            hostingView.leadingAnchor.constraint(equalTo: leadingAnchor),
            hostingView.trailingAnchor.constraint(equalTo: trailingAnchor),
            hostingView.topAnchor.constraint(equalTo: topAnchor),
            hostingView.bottomAnchor.constraint(equalTo: bottomAnchor),
            widthAnchor.constraint(greaterThanOrEqualToConstant: 44),
            heightAnchor.constraint(equalToConstant: 32),
            maxConstraint,
            prefConstraint,
        ])
        setContentHuggingPriority(.defaultHigh, for: .horizontal)
        setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        refreshPreferredWidth()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private var preferredContentWidth: CGFloat = 140

    func updateWidth(preferred: CGFloat, maxAllowed: CGFloat) {
        preferredContentWidth = max(44, preferred.rounded(.up))
        let clampedMax = max(44, maxAllowed.rounded(.down))
        maxAllowedWidth = clampedMax
        if abs(clampedMax - (maxWidthConstraint?.constant ?? -1)) >= 1 {
            maxWidthConstraint?.constant = clampedMax
        }
        refreshPreferredWidth()
    }

    func refreshPreferredWidth() {
        let measured = max(preferredContentWidth, hostingView.fittingSize.width.rounded(.up))
        let upper = max(44, maxAllowedWidth.rounded(.down))
        let target = min(max(44, measured), upper)
        if abs(target - (preferredWidthConstraint?.constant ?? -1)) >= 1 {
            preferredWidthConstraint?.constant = target
            invalidateIntrinsicContentSize()
            needsLayout = true
        }
    }

    override var intrinsicContentSize: NSSize {
        let measured = max(preferredContentWidth, hostingView.fittingSize.width.rounded(.up))
        let upper = max(44, maxAllowedWidth.rounded(.down))
        let width = min(max(44, measured), upper)
        return NSSize(width: width, height: 32)
    }
}

private struct CenterToolbarTitleView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.controlActiveState) private var controlActiveState
    @Bindable var store: AppStore
    @Bindable var activity: ToolbarWindowActivityState

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || store.inspectIncreasedContrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || store.inspectReduceTransparencyOverride }

    private var visuallyActive: Bool {
        ToolbarDimmingPolicy.isVisuallyActive(
            controlActiveState: controlActiveState,
            windowIsKey: activity.effectiveWindowActive,
            appIsActive: activity.appIsActive
        )
    }

    private var contentOpacity: Double {
        ToolbarDimmingPolicy.contentOpacity(
            isActive: visuallyActive,
            increasedContrast: increasedContrast
        )
    }

    var body: some View {
        HStack(spacing: 7) {
            if let sessionOverview = store.activeSessionOverview {
                Text(
                    SidebarProjection.sessionDisplayName(
                        sessionOverview,
                        isChild: sessionOverview.parentSessionId != nil
                    )
                )
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(.primary)
                .lineLimit(1)
                .truncationMode(.tail)
                .layoutPriority(1)

                if let badge = activeHeaderStatus(for: sessionOverview) {
                    HStack(spacing: 5) {
                        Circle()
                            .fill(badge.color)
                            .frame(width: 6, height: 6)
                        Text(badge.label)
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(
                        Capsule()
                            .fill(
                                ChromePalette.badgeFill(
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                )
                            )
                    )
                    .overlay {
                        if increasedContrast || reduceTransparency {
                            Capsule()
                                .strokeBorder(
                                    ChromePalette.glassFallbackBorder(
                                        dark: dark,
                                        increasedContrast: increasedContrast,
                                        reduceTransparency: reduceTransparency
                                    ),
                                    lineWidth: 1.0
                                )
                        }
                    }
                    .fixedSize(horizontal: true, vertical: false)
                    .help(badge.tooltip)
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel(badge.tooltip)
                }
            } else {
                Text(L10n.string("app.title"))
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
            }
        }
        .opacity(contentOpacity)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityIdentifier("toolbar-center-title")
    }

    private struct HeaderStatusBadge {
        let label: String
        let tooltip: String
        let color: Color
    }

    private func activeHeaderStatus(for overview: SessionOverviewInfo) -> HeaderStatusBadge? {
        if overview.role == .verify {
            return nil
        }
        let state = SidebarProjection.visualState(for: overview)
        switch state {
        case .running:
            return HeaderStatusBadge(
                label: L10n.string("status.running"),
                tooltip: L10n.string("status.session_running_tooltip"),
                color: Color.accentColor
            )
        case .attention(.approval):
            return HeaderStatusBadge(
                label: L10n.string("status.approval"),
                tooltip: L10n.string("status.approval"),
                color: ChromePalette.amber(dark: dark)
            )
        case .attention(.waitingReply):
            return HeaderStatusBadge(
                label: L10n.string("status.waiting_reply"),
                tooltip: L10n.string("status.waiting_reply"),
                color: ChromePalette.amber(dark: dark)
            )
        case .ready, .exited:
            return nil
        }
    }
}

private struct InspectorToolbarFileTitleView: View {
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.controlActiveState) private var controlActiveState
    @Bindable var store: AppStore
    @Bindable var activity: ToolbarWindowActivityState

    private var increasedContrast: Bool { systemContrast == .increased || store.inspectIncreasedContrastOverride }

    private var visuallyActive: Bool {
        ToolbarDimmingPolicy.isVisuallyActive(
            controlActiveState: controlActiveState,
            windowIsKey: activity.effectiveWindowActive,
            appIsActive: activity.appIsActive
        )
    }

    private var contentOpacity: Double {
        ToolbarDimmingPolicy.contentOpacity(
            isActive: visuallyActive,
            increasedContrast: increasedContrast
        )
    }

    var body: some View {
        Group {
            if let title = store.inspector.toolbarDocumentTitle {
                HStack(spacing: 5) {
                    if store.inspector.isDirty {
                        Circle()
                            .fill(Color.accentColor)
                            .frame(width: 6.5, height: 6.5)
                            .accessibilityLabel(L10n.string("inspector.unsaved_badge"))
                    }
                    Text(title)
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .layoutPriority(1)
                }
                .opacity(contentOpacity)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityIdentifier("toolbar-inspector-file-title")
            }
        }
    }
}

/// Single AppKit `NSToolbarDelegate` owning `window.toolbar` with permanent tracking separators.
@MainActor
public final class NativeShellToolbarController: NSObject, NSToolbarDelegate {
    public enum ItemID {
        public static let sidebarToggle = NSToolbarItem.Identifier("anulus.toolbar.sidebarToggle")
        public static let centerTitle = NSToolbarItem.Identifier("anulus.toolbar.centerTitle")
        public static let returnParent = NSToolbarItem.Identifier("anulus.toolbar.returnParent")
        public static let inspectorBack = NSToolbarItem.Identifier("anulus.toolbar.inspectorBack")
        public static let inspectorModeToggle = NSToolbarItem.Identifier("anulus.toolbar.inspectorModeToggle")
        public static let inspectorFileTitle = NSToolbarItem.Identifier("anulus.toolbar.inspectorFileTitle")
        public static let inspectorExternalOpen = NSToolbarItem.Identifier("anulus.toolbar.inspectorExternalOpen")
        public static let inspectorToggle = NSToolbarItem.Identifier("anulus.toolbar.inspectorToggle")
    }

    public let toolbar: NSToolbar
    public let activityState = ToolbarWindowActivityState()

    private let store: AppStore
    private weak var splitController: NativeSplitShellController?
    private weak var attachedWindow: NSWindow?

    private var sidebarToggleItem: NSToolbarItem?
    private var sidebarToggleButton: ToolbarActionButton?
    private var centerTitleItem: NSToolbarItem?
    private var centerTitleContainer: ToolbarTitleContainerView<CenterToolbarTitleView>?
    private var returnParentItem: NSToolbarItem?
    private var returnParentButton: ToolbarActionButton?
    private var inspectorBackItem: NSToolbarItem?
    private var inspectorBackButton: ToolbarActionButton?
    private var inspectorModeToggleItem: NSToolbarItem?
    private var inspectorModeToggleButton: ToolbarActionButton?
    private var inspectorFileTitleItem: NSToolbarItem?
    private var inspectorFileTitleContainer: ToolbarTitleContainerView<InspectorToolbarFileTitleView>?
    private var inspectorExternalOpenItem: NSToolbarItem?
    private var inspectorExternalOpenButton: ToolbarActionButton?
    private var inspectorToggleItem: NSToolbarItem?
    private var inspectorToggleButton: ToolbarActionButton?

    public private(set) var sidebarTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?
    public private(set) var inspectorTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?

    private nonisolated(unsafe) var windowObservers: [NSObjectProtocol] = []

    init(store: AppStore, splitController: NativeSplitShellController) {
        self.store = store
        self.splitController = splitController
        self.toolbar = NSToolbar(identifier: "AnulusMainToolbar")
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
    }

    deinit {
        for observer in windowObservers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    public func attach(to window: NSWindow) {
        if attachedWindow !== window {
            for observer in windowObservers {
                NotificationCenter.default.removeObserver(observer)
            }
            windowObservers.removeAll()
            attachedWindow = window
            let nc = NotificationCenter.default
            windowObservers.append(
                nc.addObserver(
                    forName: NSWindow.didBecomeKeyNotification,
                    object: window,
                    queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.refreshWindowActivity() }
                }
            )
            windowObservers.append(
                nc.addObserver(
                    forName: NSWindow.didResignKeyNotification,
                    object: window,
                    queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.refreshWindowActivity() }
                }
            )
            windowObservers.append(
                nc.addObserver(
                    forName: NSApplication.didBecomeActiveNotification,
                    object: nil,
                    queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.refreshWindowActivity() }
                }
            )
            windowObservers.append(
                nc.addObserver(
                    forName: NSApplication.didResignActiveNotification,
                    object: nil,
                    queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.refreshWindowActivity() }
                }
            )
        }
        if window.toolbar !== toolbar {
            window.toolbar = toolbar
        }
        refreshWindowActivity()
    }

    public func refreshWindowActivity() {
        activityState.forceInactiveOverride = store.inspectForceInactiveToolbar
        activityState.appIsActive = NSApp?.isActive ?? false
        if let attachedWindow {
            activityState.isWindowActive = attachedWindow.isKeyWindow
        } else {
            activityState.isWindowActive = false
        }
    }

    // MARK: - NSToolbarDelegate

    public func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [
            ItemID.sidebarToggle,
            .sidebarTrackingSeparator,
            ItemID.centerTitle,
            .flexibleSpace,
            ItemID.returnParent,
            .inspectorTrackingSeparator,
            ItemID.inspectorBack,
            .space,
            ItemID.inspectorModeToggle,
            ItemID.inspectorFileTitle,
            .flexibleSpace,
            ItemID.inspectorExternalOpen,
            .space,
            ItemID.inspectorToggle,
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

        case .inspectorTrackingSeparator:
            guard let splitView = splitController?.splitView else { return nil }
            let item = NSTrackingSeparatorToolbarItem(
                identifier: .inspectorTrackingSeparator,
                splitView: splitView,
                dividerIndex: 1
            )
            inspectorTrackingSeparatorItem = item
            return item

        case ItemID.sidebarToggle:
            let label = store.leftSidebarVisible
                ? L10n.string("sidebar.collapse")
                : L10n.string("sidebar.expand")
            let button = ToolbarActionButton(
                symbolName: "sidebar.left",
                label: label,
                accessibilityID: "sidebar-toggle-button",
                target: self,
                action: #selector(handleToggleSidebar(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            sidebarToggleButton = button
            sidebarToggleItem = item
            return item

        case ItemID.centerTitle:
            let container = ToolbarTitleContainerView(
                rootView: CenterToolbarTitleView(store: store, activity: activityState),
                initialMaxWidth: 320
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = false
            item.view = container
            item.label = L10n.string("app.title")
            centerTitleContainer = container
            centerTitleItem = item
            return item

        case ItemID.returnParent:
            let label = L10n.string("action.return_parent")
            let button = ToolbarActionButton(
                symbolName: "arrow.uturn.backward",
                label: label,
                accessibilityID: "topbar-return-parent",
                target: self,
                action: #selector(handleReturnParent(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            returnParentButton = button
            returnParentItem = item
            return item

        case ItemID.inspectorBack:
            let label = L10n.string("inspector.back_folder")
            let button = ToolbarActionButton(
                symbolName: "chevron.left",
                label: label,
                accessibilityID: "inspector-back-button",
                target: self,
                action: #selector(handleInspectorBack(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            inspectorBackButton = button
            inspectorBackItem = item
            return item

        case ItemID.inspectorModeToggle:
            let isSource = store.inspector.mode == .source
            let label = isSource
                ? L10n.string("inspector.read_preview")
                : L10n.string("inspector.edit_source")
            let button = ToolbarActionButton(
                symbolName: isSource ? "book" : "pencil",
                label: label,
                accessibilityID: "inspector-mode-toggle",
                target: self,
                action: #selector(handleInspectorModeToggle(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            inspectorModeToggleButton = button
            inspectorModeToggleItem = item
            return item

        case ItemID.inspectorFileTitle:
            let container = ToolbarTitleContainerView(
                rootView: InspectorToolbarFileTitleView(store: store, activity: activityState),
                initialMaxWidth: 140
            )
            let item = NSToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = false
            item.view = container
            item.label = L10n.string("inspector.files.title")
            inspectorFileTitleContainer = container
            inspectorFileTitleItem = item
            return item

        case ItemID.inspectorExternalOpen:
            let label = L10n.string("inspector.external_open")
            let button = ToolbarActionButton(
                symbolName: "arrow.up.forward.square",
                label: label,
                accessibilityID: "inspector-external-open",
                target: self,
                action: #selector(handleInspectorExternalOpen(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            inspectorExternalOpenButton = button
            inspectorExternalOpenItem = item
            return item

        case ItemID.inspectorToggle:
            let label = store.rightInspectorVisible
                ? L10n.string("inspector.collapse")
                : L10n.string("inspector.expand")
            let button = ToolbarActionButton(
                symbolName: "sidebar.right",
                label: label,
                accessibilityID: "inspector-toggle-button",
                target: self,
                action: #selector(handleToggleInspector(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            inspectorToggleButton = button
            inspectorToggleItem = item
            return item

        default:
            return nil
        }
    }

    private func makeActionItem(
        identifier: NSToolbarItem.Identifier,
        button: ToolbarActionButton,
        label: String
    ) -> NSToolbarItem {
        let item = NSToolbarItem(itemIdentifier: identifier)
        item.isBordered = true
        item.view = button
        item.label = label
        item.paletteLabel = label
        item.toolTip = label
        return item
    }

    // MARK: - State & Width Budget Synchronization

    public func syncItems(centerWidth: CGFloat, inspectorWidth: CGFloat) {
        refreshWindowActivity()

        let leftVisible = store.leftSidebarVisible
        let rightVisible = store.rightInspectorVisible
        let isChildSession = store.activeSessionOverview?.parentSessionId != nil
        let hasOpenDocument = rightVisible && store.inspector.toolbarDocumentTitle != nil
        let showsBack = rightVisible && store.inspector.showsBackButton

        let sidebarLabel = leftVisible ? L10n.string("sidebar.collapse") : L10n.string("sidebar.expand")
        sidebarToggleButton?.update(symbolName: "sidebar.left", label: sidebarLabel, accessibilityID: "sidebar-toggle-button")
        sidebarToggleItem?.label = sidebarLabel
        sidebarToggleItem?.toolTip = sidebarLabel

        let inspectorLabel = rightVisible ? L10n.string("inspector.collapse") : L10n.string("inspector.expand")
        inspectorToggleButton?.update(symbolName: "sidebar.right", label: inspectorLabel, accessibilityID: "inspector-toggle-button")
        inspectorToggleItem?.label = inspectorLabel
        inspectorToggleItem?.toolTip = inspectorLabel
        inspectorToggleItem?.isHidden = false

        let returnLabel = L10n.string("action.return_parent")
        returnParentButton?.update(symbolName: "arrow.uturn.backward", label: returnLabel, accessibilityID: "topbar-return-parent")
        returnParentItem?.label = returnLabel
        returnParentItem?.toolTip = returnLabel
        returnParentItem?.isHidden = !isChildSession

        let backLabel = L10n.string("inspector.back_folder")
        inspectorBackButton?.update(symbolName: "chevron.left", label: backLabel, accessibilityID: "inspector-back-button")
        inspectorBackItem?.label = backLabel
        inspectorBackItem?.toolTip = backLabel
        inspectorBackItem?.isHidden = !showsBack

        let isSource = store.inspector.mode == .source
        let modeLabel = isSource ? L10n.string("inspector.read_preview") : L10n.string("inspector.edit_source")
        inspectorModeToggleButton?.update(
            symbolName: isSource ? "book" : "pencil",
            label: modeLabel,
            accessibilityID: "inspector-mode-toggle"
        )
        inspectorModeToggleItem?.label = modeLabel
        inspectorModeToggleItem?.toolTip = modeLabel
        inspectorModeToggleItem?.isHidden = !hasOpenDocument

        let externalLabel = L10n.string("inspector.external_open")
        inspectorExternalOpenButton?.update(
            symbolName: "arrow.up.forward.square",
            label: externalLabel,
            accessibilityID: "inspector-external-open"
        )
        inspectorExternalOpenItem?.label = externalLabel
        inspectorExternalOpenItem?.toolTip = externalLabel
        inspectorExternalOpenItem?.isHidden = !hasOpenDocument

        // Update spacer items cleanly so hidden buttons do not occupy ghost space.
        let spaceItems = toolbar.items.filter { $0.itemIdentifier == .space }
        if spaceItems.count >= 2 {
            spaceItems[0].isHidden = !(showsBack && hasOpenDocument)
            spaceItems[1].isHidden = !hasOpenDocument
        }

        updateTitleWidthBudgets(
            centerWidth: centerWidth,
            inspectorWidth: inspectorWidth,
            showsReturnParent: isChildSession,
            showsBack: showsBack,
            hasOpenDocument: hasOpenDocument
        )
    }

    public func updateTitleWidthBudgets(
        centerWidth: CGFloat,
        inspectorWidth: CGFloat,
        showsReturnParent: Bool,
        showsBack: Bool,
        hasOpenDocument: Bool
    ) {
        let effectiveCenter = max(ChromeMetrics.centerMinWidth, centerWidth)
        let centerReserved: CGFloat = (showsReturnParent ? 68 : 24) + 28
        let centerTitleString: String = {
            if let overview = store.activeSessionOverview {
                return SidebarProjection.sessionDisplayName(
                    overview,
                    isChild: overview.parentSessionId != nil
                )
            }
            return L10n.string("app.title")
        }()
        let centerTextWidth = (centerTitleString as NSString).size(
            withAttributes: [.font: NSFont.systemFont(ofSize: 13.5, weight: .semibold)]
        ).width
        let centerPreferred = centerTextWidth + 84
        centerTitleContainer?.updateWidth(
            preferred: centerPreferred,
            maxAllowed: max(140, effectiveCenter - centerReserved)
        )

        if hasOpenDocument, let docTitle = store.inspector.toolbarDocumentTitle {
            // Fixed chrome inside inspector toolbar: back (36) + space + mode (36) + external (36) + space + toggle (36) + margins + >= 8pt seam clearance.
            var reserved: CGFloat = ChromeMetrics.toolbarButtonSize * 3 + 56
            if showsBack {
                reserved += ChromeMetrics.toolbarButtonSize + 18
            }
            let titleBudget = inspectorWidth - reserved
            if titleBudget >= 48 {
                let docTextWidth = (docTitle as NSString).size(
                    withAttributes: [.font: NSFont.systemFont(ofSize: 12.5, weight: .semibold)]
                ).width
                let dirtyExtra: CGFloat = store.inspector.isDirty ? 12 : 0
                inspectorFileTitleContainer?.updateWidth(
                    preferred: docTextWidth + dirtyExtra + 10,
                    maxAllowed: titleBudget
                )
                inspectorFileTitleItem?.isHidden = false
            } else {
                inspectorFileTitleContainer?.updateWidth(preferred: 44, maxAllowed: 44)
                inspectorFileTitleItem?.isHidden = true
            }
        } else {
            inspectorFileTitleContainer?.updateWidth(preferred: 44, maxAllowed: 44)
            inspectorFileTitleItem?.isHidden = true
        }
    }

    public var centerTitleHostingView: NSView? {
        centerTitleContainer?.hostingView
    }

    public var inspectorFileTitleHostingView: NSView? {
        inspectorFileTitleContainer?.hostingView
    }

    // MARK: - Actions

    @objc private func handleToggleSidebar(_ sender: Any?) {
        store.leftSidebarVisible.toggle()
        splitController?.syncCollapseStateFromStore(animated: true)
    }

    @objc private func handleReturnParent(_ sender: Any?) {
        store.returnToParentSession()
    }

    @objc private func handleInspectorBack(_ sender: Any?) {
        store.inspector.requestNavigateBack()
    }

    @objc private func handleInspectorModeToggle(_ sender: Any?) {
        Task { @MainActor [weak self] in
            await self?.store.inspector.togglePreviewAndSource()
            self?.splitController?.syncToolbarNow()
        }
    }

    @objc private func handleInspectorExternalOpen(_ sender: Any?) {
        store.openCurrentFileExternally()
    }

    @objc private func handleToggleInspector(_ sender: Any?) {
        store.rightInspectorVisible.toggle()
        splitController?.syncCollapseStateFromStore(animated: true)
    }
}

/// Snapshot of store state relevant to the split shell and toolbar to trigger targeted updates.
struct ShellToolbarSnapshot: Equatable {
    let leftSidebarVisible: Bool
    let rightInspectorVisible: Bool
    let activeSessionId: String?
    let isChildSession: Bool
    let activeSessionState: SessionStateInfo?
    let inspectorMode: InspectorViewMode
    let inspectorDocumentPath: String?
    let inspectorDirty: Bool
    let inspectorShowsBack: Bool
    let inspectIncreasedContrast: Bool
    let inspectReduceTransparency: Bool
    let inspectForceInactive: Bool
    let colorSchemePreference: AppColorSchemePreference
}

private struct SidebarPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        SidebarView(store: store)
            .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
    }
}

private struct CenterPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        CenterPaneView(store: store)
            .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
            .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
    }
}

private struct RightPaneHost: View {
    @Bindable var store: AppStore

    var body: some View {
        RightPaneView(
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
        .environment(\.anulusIncreasedContrastOverride, store.inspectIncreasedContrastOverride)
        .environment(\.anulusReduceTransparencyOverride, store.inspectReduceTransparencyOverride)
    }
}

/// Native macOS 27 AppKit `NSSplitViewController` owning the three-pane layout,
/// tracking separators, single `NSToolbarDelegate`, and drag-safe width persistence.
@MainActor
public final class NativeSplitShellController: NSSplitViewController {
    public let store: AppStore
    public let trackingSplitView: TrackingSplitView
    public private(set) lazy var toolbarController = NativeShellToolbarController(
        store: store,
        splitController: self
    )

    public let sidebarHostingController: NSHostingController<AnyView>
    public let centerHostingController: NSHostingController<AnyView>
    public let inspectorHostingController: NSHostingController<AnyView>

    public let sidebarItem: NSSplitViewItem
    public let centerItem: NSSplitViewItem
    public let inspectorItem: NSSplitViewItem

    public private(set) var hasAppliedInitialWidths = false
    public private(set) var isProgrammaticDragSimulationActive = false

    private weak var attachedWindow: NSWindow?
    private var isSyncingFromAppKit = false
    private var pendingDraggedLeftWidth: CGFloat?
    private var pendingDraggedRightWidth: CGFloat?
    private var lastSnapshot: ShellToolbarSnapshot?

    public var isInteractiveDragInFlight: Bool {
        trackingSplitView.isInteractiveDragInFlight || isProgrammaticDragSimulationActive
    }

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
        trackingSplitView.onInteractiveDragBegan = { [weak self] in
            self?.handleInteractiveDragBegan()
        }
        trackingSplitView.onInteractiveDragEnded = { [weak self] in
            self?.handleInteractiveDragEnded()
        }
        self.splitView = trackingSplitView

        configureSplitItems()
        addSplitViewItem(sidebarItem)
        addSplitViewItem(centerItem)
        addSplitViewItem(inspectorItem)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    private func configureSplitItems() {
        sidebarItem.minimumThickness = ChromeMetrics.leftMinWidth
        sidebarItem.maximumThickness = ChromeMetrics.leftMaxWidth
        sidebarItem.canCollapse = true
        sidebarItem.allowsFullHeightLayout = true
        sidebarItem.automaticallyAdjustsSafeAreaInsets = true
        sidebarItem.titlebarSeparatorStyle = .none
        sidebarItem.holdingPriority = NSLayoutConstraint.Priority(260)
        sidebarItem.isCollapsed = !store.leftSidebarVisible

        centerItem.minimumThickness = ChromeMetrics.centerMinWidth
        centerItem.canCollapse = false
        centerItem.allowsFullHeightLayout = true
        centerItem.automaticallyAdjustsSafeAreaInsets = true
        centerItem.titlebarSeparatorStyle = .none
        centerItem.holdingPriority = .defaultLow

        inspectorItem.minimumThickness = ChromeMetrics.rightMinWidth
        inspectorItem.maximumThickness = ChromeMetrics.rightMaxWidth
        inspectorItem.canCollapse = true
        inspectorItem.allowsFullHeightLayout = true
        inspectorItem.automaticallyAdjustsSafeAreaInsets = true
        inspectorItem.titlebarSeparatorStyle = .none
        inspectorItem.holdingPriority = NSLayoutConstraint.Priority(260)
        inspectorItem.isCollapsed = !store.rightInspectorVisible
    }

    public override func viewDidLoad() {
        super.viewDidLoad()
        splitView.autosaveName = nil
    }

    public override func viewWillAppear() {
        super.viewWillAppear()
        attachWindowIfNeeded()
    }

    public override func viewDidAppear() {
        super.viewDidAppear()
        attachWindowIfNeeded()
        applyInitialWidthsIfSettled()
        syncToolbarNow()
    }

    public override func viewDidLayout() {
        super.viewDidLayout()
        attachWindowIfNeeded()
        applyInitialWidthsIfSettled()
        convergeNarrowWidthsIfNeeded()
        syncToolbarBudgetsFromLiveLayout()
    }

    public override func toggleSidebar(_ sender: Any?) {
        store.leftSidebarVisible.toggle()
        syncCollapseStateFromStore(animated: true)
    }

    public override func toggleInspector(_ sender: Any?) {
        store.rightInspectorVisible.toggle()
        syncCollapseStateFromStore(animated: true)
    }

    // MARK: - Window & Toolbar Attachment

    public func attachWindowIfNeeded() {
        guard let window = view.window else { return }
        if attachedWindow !== window {
            attachedWindow = window
            configureWindowChrome(window)
            toolbarController.attach(to: window)
        } else if window.toolbar !== toolbarController.toolbar {
            toolbarController.attach(to: window)
        }
    }

    private func configureWindowChrome(_ window: NSWindow) {
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = false
        window.titlebarSeparatorStyle = .none
        window.toolbarStyle = .unified
        window.styleMask.insert(.fullSizeContentView)
        window.isMovableByWindowBackground = false
        window.initialFirstResponder = nil
        window.minSize = NSSize(
            width: ChromeMetrics.minWindowWidth,
            height: ChromeMetrics.minWindowHeight
        )
        DispatchQueue.main.async { [weak window] in
            guard let window else { return }
            if let responder = window.firstResponder as? NSView,
               !(responder is NSTextView || responder is NSTextField) {
                window.makeFirstResponder(nil)
            }
        }
    }

    // MARK: - Width Initialization, Narrow Convergence & Drag Lifecycle

    public func applyInitialWidthsIfSettled() {
        guard !hasAppliedInitialWidths, !isInteractiveDragInFlight else { return }
        let totalWidth = splitView.bounds.width
        guard SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: totalWidth) else { return }
        hasAppliedInitialWidths = true
        applyResolvedWidths(forContainerWidth: totalWidth)
    }

    private func convergeNarrowWidthsIfNeeded() {
        guard hasAppliedInitialWidths, !isInteractiveDragInFlight else { return }
        let totalWidth = splitView.bounds.width
        guard SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: totalWidth) else { return }
        let leftVisible = !sidebarItem.isCollapsed
        let rightVisible = !inspectorItem.isCollapsed
        let currentLeft = leftVisible ? sidebarHostingController.view.frame.width : 0
        let currentRight = rightVisible ? inspectorHostingController.view.frame.width : 0
        let dividerCount = (leftVisible ? 1 : 0) + (rightVisible ? 1 : 0)
        let totalDividers = CGFloat(dividerCount) * splitView.dividerThickness
        let centerWidth = totalWidth - currentLeft - currentRight - totalDividers
        let exceedsContainer = (currentLeft + currentRight + ChromeMetrics.centerMinWidth + totalDividers) > totalWidth + 1
        if exceedsContainer || centerWidth < ChromeMetrics.centerMinWidth - 1 {
            applyResolvedWidths(forContainerWidth: totalWidth)
        }
    }

    private func applyResolvedWidths(forContainerWidth totalWidth: CGFloat) {
        let leftVisible = !sidebarItem.isCollapsed
        let rightVisible = !inspectorItem.isCollapsed
        let resolved = SplitShellWidthPolicy.resolve(
            containerWidth: totalWidth,
            desiredLeft: store.leftSidebarWidth,
            desiredRight: store.rightInspectorWidth,
            leftVisible: leftVisible,
            rightVisible: rightVisible,
            dividerThickness: splitView.dividerThickness
        )
        if leftVisible {
            splitView.setPosition(resolved.leftWidth, ofDividerAt: 0)
        }
        if rightVisible {
            let rightDividerPosition = max(
                resolved.leftWidth + ChromeMetrics.centerMinWidth + splitView.dividerThickness,
                totalWidth - resolved.rightWidth - splitView.dividerThickness
            )
            splitView.setPosition(rightDividerPosition, ofDividerAt: 1)
        }
    }

    public func beginSimulatedInteractiveDrag() {
        isProgrammaticDragSimulationActive = true
        handleInteractiveDragBegan()
    }

    public func endSimulatedInteractiveDrag() {
        guard isProgrammaticDragSimulationActive else { return }
        isProgrammaticDragSimulationActive = false
        handleInteractiveDragEnded()
    }

    private func handleInteractiveDragBegan() {
        pendingDraggedLeftWidth = nil
        pendingDraggedRightWidth = nil
    }

    private func handleInteractiveDragEnded() {
        captureLiveDragWidths()
        let leftToPersist = sidebarItem.isCollapsed ? nil : pendingDraggedLeftWidth
        let rightToPersist = inspectorItem.isCollapsed ? nil : pendingDraggedRightWidth
        pendingDraggedLeftWidth = nil
        pendingDraggedRightWidth = nil
        if leftToPersist != nil || rightToPersist != nil {
            store.persistSidebarWidths(left: leftToPersist, right: rightToPersist)
        }
        syncToolbarBudgetsFromLiveLayout()
    }

    private func captureLiveDragWidths() {
        isSyncingFromAppKit = true
        defer { isSyncingFromAppKit = false }

        if sidebarItem.isCollapsed {
            if store.leftSidebarVisible {
                store.leftSidebarVisible = false
            }
        } else {
            let liveLeft = sidebarHostingController.view.frame.width
            if liveLeft >= ChromeMetrics.leftMinWidth - 0.5 {
                let clamped = SplitShellWidthPolicy.clampLeft(liveLeft)
                pendingDraggedLeftWidth = clamped
                if abs(store.leftSidebarWidth - clamped) >= 0.5 {
                    store.leftSidebarWidth = clamped
                }
            }
            if !store.leftSidebarVisible {
                store.leftSidebarVisible = true
            }
        }

        if inspectorItem.isCollapsed {
            if store.rightInspectorVisible {
                store.rightInspectorVisible = false
            }
        } else {
            let liveRight = inspectorHostingController.view.frame.width
            if liveRight >= ChromeMetrics.rightMinWidth - 0.5 {
                let clamped = SplitShellWidthPolicy.clampRight(liveRight)
                pendingDraggedRightWidth = clamped
                if abs(store.rightInspectorWidth - clamped) >= 0.5 {
                    store.rightInspectorWidth = clamped
                }
            }
            if !store.rightInspectorVisible {
                store.rightInspectorVisible = true
            }
        }
    }

    // MARK: - NSSplitViewDelegate

    public override func splitViewDidResizeSubviews(_ notification: Notification) {
        super.splitViewDidResizeSubviews(notification)
        if isInteractiveDragInFlight {
            captureLiveDragWidths()
        } else {
            applyInitialWidthsIfSettled()
        }
        syncToolbarBudgetsFromLiveLayout()
    }

    // MARK: - Store Synchronization

    func applyUpdate(snapshot: ShellToolbarSnapshot) {
        guard !isInteractiveDragInFlight else {
            // Never fight an active divider drag with setPosition or collapse updates.
            return
        }
        attachWindowIfNeeded()
        applyInitialWidthsIfSettled()
        if !isSyncingFromAppKit {
            syncCollapseStateFromStore(animated: false)
        }
        if lastSnapshot != snapshot {
            lastSnapshot = snapshot
            syncToolbarNow()
        }
    }

    public func syncCollapseStateFromStore(animated: Bool) {
        guard !isInteractiveDragInFlight else { return }
        let wantLeftCollapsed = !store.leftSidebarVisible
        let wantRightCollapsed = !store.rightInspectorVisible
        var changed = false

        if sidebarItem.isCollapsed != wantLeftCollapsed {
            changed = true
            if animated {
                sidebarItem.animator().isCollapsed = wantLeftCollapsed
            } else {
                sidebarItem.isCollapsed = wantLeftCollapsed
            }
        }
        if inspectorItem.isCollapsed != wantRightCollapsed {
            changed = true
            if animated {
                inspectorItem.animator().isCollapsed = wantRightCollapsed
            } else {
                inspectorItem.isCollapsed = wantRightCollapsed
            }
        }

        if changed {
            if hasAppliedInitialWidths && (!wantLeftCollapsed || !wantRightCollapsed) {
                let totalWidth = splitView.bounds.width
                if SplitShellWidthPolicy.shouldApplyInitialWidths(containerWidth: totalWidth) {
                    applyResolvedWidths(forContainerWidth: totalWidth)
                }
            }
            syncToolbarNow()
        }
    }

    public func syncToolbarNow() {
        let centerWidth = centerHostingController.view.frame.width > 0
            ? centerHostingController.view.frame.width
            : ChromeMetrics.centerMinWidth
        let inspectorWidth = inspectorItem.isCollapsed
            ? 0
            : (inspectorHostingController.view.frame.width > 0
                ? inspectorHostingController.view.frame.width
                : store.rightInspectorWidth)
        toolbarController.syncItems(centerWidth: centerWidth, inspectorWidth: inspectorWidth)
    }

    private func syncToolbarBudgetsFromLiveLayout() {
        let centerWidth = centerHostingController.view.frame.width > 0
            ? centerHostingController.view.frame.width
            : ChromeMetrics.centerMinWidth
        let inspectorWidth = inspectorItem.isCollapsed
            ? 0
            : inspectorHostingController.view.frame.width
        toolbarController.updateTitleWidthBudgets(
            centerWidth: centerWidth,
            inspectorWidth: inspectorWidth,
            showsReturnParent: store.activeSessionOverview?.parentSessionId != nil,
            showsBack: !inspectorItem.isCollapsed && store.inspector.showsBackButton,
            hasOpenDocument: !inspectorItem.isCollapsed && store.inspector.toolbarDocumentTitle != nil
        )
    }
}

/// SwiftUI bridge mounting `NativeSplitShellController` while preserving proposed full window
/// dimensions during live divider drags via `sizeThatFits`.
struct NativeSplitShellRepresentable: NSViewControllerRepresentable {
    let store: AppStore
    let snapshot: ShellToolbarSnapshot

    func makeNSViewController(context: Context) -> NativeSplitShellController {
        NativeSplitShellController(store: store)
    }

    func updateNSViewController(_ controller: NativeSplitShellController, context: Context) {
        controller.applyUpdate(snapshot: snapshot)
    }

    func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsViewController: NativeSplitShellController,
        context: Context
    ) -> CGSize? {
        proposal.replacingUnspecifiedDimensions(
            by: CGSize(
                width: ChromeMetrics.minWindowWidth,
                height: ChromeMetrics.minWindowHeight
            )
        )
    }
}
