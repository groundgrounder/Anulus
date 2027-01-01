import AnulusCore
import AppKit
import SwiftUI

/// Shared key-window activity state driving uniform inactive dimming inside custom `NSToolbarItem` views.
@Observable
@MainActor
public final class ToolbarWindowActivityState {
    public var isWindowActive: Bool = true
    public var appIsActive: Bool = true
    #if DEBUG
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
    #else
    public init(
        isWindowActive: Bool = true,
        appIsActive: Bool = true
    ) {
        self.isWindowActive = isWindowActive
        self.appIsActive = appIsActive
    }

    public var effectiveWindowActive: Bool {
        isWindowActive
    }
    #endif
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
/// publishing SwiftUI sizing constraints or overflowing divider seams during narrow resizes.
@MainActor
final class ToolbarTitleContainerView<Content: View>: NSView {
    let hostingView: NSHostingView<Content>
    private var preferredWidthConstraint: NSLayoutConstraint?
    private var maxWidthConstraint: NSLayoutConstraint?
    private var preferredContentWidth: CGFloat = 140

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
        self.hostingView.sizingOptions = []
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

struct InspectorToolbarFileTitleView: View {
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.controlActiveState) private var controlActiveState
    @Bindable var store: AppStore
    @Bindable var activity: ToolbarWindowActivityState

    private var increasedContrast: Bool {
        #if DEBUG
        systemContrast == .increased || store.inspectIncreasedContrastOverride
        #else
        systemContrast == .increased
        #endif
    }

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
public final class MainToolbarController: NSObject, NSToolbarDelegate {
    public enum ItemID {
        public static let sidebarToggle = NSToolbarItem.Identifier("anulus.toolbar.sidebarToggle")
        public static let returnParent = NSToolbarItem.Identifier("anulus.toolbar.returnParent")
        public static let inspectorToggle = NSToolbarItem.Identifier("anulus.toolbar.inspectorToggle")
        public static let inspectorBack = NSToolbarItem.Identifier("anulus.toolbar.inspectorBack")
        public static let inspectorModeToggle = NSToolbarItem.Identifier("anulus.toolbar.inspectorModeToggle")
        public static let inspectorFileTitle = NSToolbarItem.Identifier("anulus.toolbar.inspectorFileTitle")
        public static let inspectorRevealFinder = NSToolbarItem.Identifier("anulus.toolbar.inspectorRevealFinder")
        public static let inspectorExternalOpen = NSToolbarItem.Identifier("anulus.toolbar.inspectorExternalOpen")
        public static let inspectorMoreActions = NSToolbarItem.Identifier("anulus.toolbar.inspectorMoreActions")
    }

    public nonisolated static let inspectorCompactEnterWidth: CGFloat = 288
    public nonisolated static let inspectorCompactExitWidth: CGFloat = 304
    public nonisolated static let inspectorTitleShowMinBudget: CGFloat = 56
    public nonisolated static let inspectorTitleHideMinBudget: CGFloat = 48

    public let toolbar: NSToolbar
    public let activityState = ToolbarWindowActivityState()
    public private(set) var isInspectorActionsCompact: Bool = false
    public private(set) var isInspectorFileTitleVisible: Bool = false

    private let store: AppStore
    private weak var splitController: MainSplitViewController?
    private weak var attachedWindow: NSWindow?

    private(set) var sidebarToggleItem: NSToolbarItem?
    private(set) var sidebarToggleButton: ToolbarActionButton?
    private(set) var returnParentItem: NSToolbarItem?
    private(set) var returnParentButton: ToolbarActionButton?
    private(set) var inspectorToggleItem: NSToolbarItem?
    private(set) var inspectorToggleButton: ToolbarActionButton?
    private(set) var inspectorBackItem: NSToolbarItem?
    private(set) var inspectorBackButton: ToolbarActionButton?
    private(set) var inspectorModeToggleItem: NSToolbarItem?
    private(set) var inspectorModeToggleButton: ToolbarActionButton?
    private(set) var inspectorFileTitleItem: NSToolbarItem?
    private(set) var inspectorFileTitleContainer: ToolbarTitleContainerView<InspectorToolbarFileTitleView>?
    private(set) var inspectorRevealFinderItem: NSToolbarItem?
    private(set) var inspectorRevealFinderButton: ToolbarActionButton?
    private(set) var inspectorExternalOpenItem: NSToolbarItem?
    private(set) var inspectorExternalOpenButton: ToolbarActionButton?
    private(set) var inspectorMoreActionsItem: NSMenuToolbarItem?
    private var inspectorMoreRevealMenuItem: NSMenuItem?
    private var inspectorMoreExternalMenuItem: NSMenuItem?

    public private(set) var sidebarTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?
    public private(set) var inspectorTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?

    private nonisolated(unsafe) var windowObservers: [NSObjectProtocol] = []

    init(store: AppStore, splitController: MainSplitViewController) {
        self.store = store
        self.splitController = splitController
        self.toolbar = NSToolbar(identifier: "AnulusMainToolbar.\(UUID().uuidString)")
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

    func observeContent() {
        _ = store.activeSessionId
        _ = store.activeSessionOverview
        _ = store.inspector.mode
        _ = store.inspector.document?.url
        _ = store.inspector.currentDirectoryURL
        _ = store.inspector.rootURL
        _ = store.inspector.isDirty
        _ = store.inspector.showsBackButton
        _ = store.inspector.canTogglePreviewAndSource
        _ = store.isRemotePeer
        _ = store.inspector.isRemotePeer
        #if DEBUG
        _ = store.inspectIncreasedContrastOverride
        _ = store.inspectReduceTransparencyOverride
        _ = store.inspectForceInactiveToolbar
        #endif
        _ = store.colorSchemePreference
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
        #if DEBUG
        activityState.forceInactiveOverride = store.inspectForceInactiveToolbar
        #endif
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
            .flexibleSpace,
            ItemID.sidebarToggle,
            .sidebarTrackingSeparator,
            .flexibleSpace,
            ItemID.returnParent,
            .inspectorTrackingSeparator,
            ItemID.inspectorToggle,
            .space,
            ItemID.inspectorBack,
            .space,
            ItemID.inspectorModeToggle,
            ItemID.inspectorFileTitle,
            .flexibleSpace,
            ItemID.inspectorRevealFinder,
            .space,
            ItemID.inspectorExternalOpen,
            ItemID.inspectorMoreActions,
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
            item.isNavigational = false
            item.view = container
            item.label = L10n.string("inspector.files.title")
            item.paletteLabel = item.label
            inspectorFileTitleContainer = container
            inspectorFileTitleItem = item
            return item

        case ItemID.inspectorRevealFinder:
            let label = L10n.string("inspector.menu.reveal_in_finder")
            let button = ToolbarActionButton(
                symbolName: "folder",
                label: label,
                accessibilityID: "inspector-reveal-finder",
                target: self,
                action: #selector(handleInspectorRevealFinder(_:))
            )
            let item = makeActionItem(identifier: itemIdentifier, button: button, label: label)
            inspectorRevealFinderButton = button
            inspectorRevealFinderItem = item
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

        case ItemID.inspectorMoreActions:
            let label = L10n.string("inspector.more_actions")
            let item = NSMenuToolbarItem(itemIdentifier: itemIdentifier)
            item.isBordered = true
            item.isNavigational = false
            item.autovalidates = false
            item.showsIndicator = false
            let symbol = NSImage(systemSymbolName: "ellipsis.circle", accessibilityDescription: label)
            symbol?.isTemplate = true
            item.image = symbol
            item.label = label
            item.paletteLabel = label
            item.toolTip = label
            let menu = NSMenu(title: label)
            menu.autoenablesItems = false

            let revealItem = NSMenuItem(
                title: L10n.string("inspector.menu.reveal_in_finder"),
                action: #selector(handleInspectorRevealFinder(_:)),
                keyEquivalent: ""
            )
            revealItem.target = self
            revealItem.image = NSImage(
                systemSymbolName: "folder",
                accessibilityDescription: L10n.string("inspector.menu.reveal_in_finder")
            )
            menu.addItem(revealItem)

            let externalItem = NSMenuItem(
                title: L10n.string("inspector.menu.open_external"),
                action: #selector(handleInspectorExternalOpen(_:)),
                keyEquivalent: ""
            )
            externalItem.target = self
            externalItem.image = NSImage(
                systemSymbolName: "arrow.up.forward.square",
                accessibilityDescription: L10n.string("inspector.menu.open_external")
            )
            menu.addItem(externalItem)

            item.menu = menu
            item.isHidden = true
            inspectorMoreRevealMenuItem = revealItem
            inspectorMoreExternalMenuItem = externalItem
            inspectorMoreActionsItem = item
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
        item.isNavigational = false
        item.view = button
        item.label = label
        item.paletteLabel = label
        item.toolTip = label
        return item
    }

    // MARK: - State & Width Budget Synchronization

    public func syncItems(inspectorWidth: CGFloat) {
        refreshWindowActivity()

        let leftVisible = store.leftSidebarVisible
        let rightVisible = store.rightInspectorVisible
        let isChildSession = store.activeSessionOverview?.parentSessionId != nil
        let isRemote = store.isRemotePeer || store.inspector.isRemotePeer
        let hasOpenDocument = rightVisible && store.inspector.toolbarDocumentTitle != nil
        let showsModeToggle = hasOpenDocument && store.inspector.canTogglePreviewAndSource
        let showsBack = rightVisible && store.inspector.showsBackButton
        let hasRevealTarget = rightVisible && !isRemote && store.currentInspectorRevealURL != nil
        let hasExternalOpen = hasOpenDocument && !isRemote

        let sidebarLabel = leftVisible ? L10n.string("sidebar.collapse") : L10n.string("sidebar.expand")
        sidebarToggleButton?.update(symbolName: "sidebar.left", label: sidebarLabel, accessibilityID: "sidebar-toggle-button")
        sidebarToggleItem?.label = sidebarLabel
        sidebarToggleItem?.toolTip = sidebarLabel
        sidebarToggleItem?.isHidden = false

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
        inspectorModeToggleItem?.isHidden = !showsModeToggle

        let canCompactTrailingActions = rightVisible && hasOpenDocument && (hasRevealTarget || hasExternalOpen)
        if !canCompactTrailingActions {
            isInspectorActionsCompact = false
        } else if isInspectorActionsCompact {
            if inspectorWidth >= Self.inspectorCompactExitWidth {
                isInspectorActionsCompact = false
            }
        } else if inspectorWidth < Self.inspectorCompactEnterWidth {
            isInspectorActionsCompact = true
        }
        let showMoreActions = isInspectorActionsCompact && canCompactTrailingActions
        let showSeparateReveal = hasRevealTarget && !showMoreActions
        let showSeparateExternal = hasExternalOpen && !showMoreActions

        let revealLabel = L10n.string("inspector.menu.reveal_in_finder")
        inspectorRevealFinderButton?.update(
            symbolName: "folder",
            label: revealLabel,
            accessibilityID: "inspector-reveal-finder"
        )
        inspectorRevealFinderItem?.label = revealLabel
        inspectorRevealFinderItem?.toolTip = revealLabel
        inspectorRevealFinderItem?.isHidden = !showSeparateReveal

        let externalLabel = L10n.string("inspector.external_open")
        inspectorExternalOpenButton?.update(
            symbolName: "arrow.up.forward.square",
            label: externalLabel,
            accessibilityID: "inspector-external-open"
        )
        inspectorExternalOpenItem?.label = externalLabel
        inspectorExternalOpenItem?.toolTip = externalLabel
        inspectorExternalOpenItem?.isHidden = !showSeparateExternal

        let moreLabel = L10n.string("inspector.more_actions")
        let moreSymbol = NSImage(systemSymbolName: "ellipsis.circle", accessibilityDescription: moreLabel)
        moreSymbol?.isTemplate = true
        inspectorMoreActionsItem?.image = moreSymbol
        inspectorMoreActionsItem?.label = moreLabel
        inspectorMoreActionsItem?.paletteLabel = moreLabel
        inspectorMoreActionsItem?.toolTip = moreLabel
        inspectorMoreActionsItem?.isHidden = !showMoreActions
        inspectorMoreRevealMenuItem?.title = revealLabel
        inspectorMoreRevealMenuItem?.isEnabled = hasRevealTarget
        inspectorMoreRevealMenuItem?.isHidden = !hasRevealTarget
        inspectorMoreExternalMenuItem?.title = L10n.string("inspector.menu.open_external")
        inspectorMoreExternalMenuItem?.isEnabled = hasExternalOpen
        inspectorMoreExternalMenuItem?.isHidden = !hasExternalOpen

        // Hide spacer items alongside hidden inspector controls so buttons never merge into shared
        // pills and collapsed panes leave zero ghost gaps.
        let spaceItems = toolbar.items.filter { $0.itemIdentifier == .space }
        if spaceItems.count >= 3 {
            spaceItems[0].isHidden = !(rightVisible && (showsBack || hasOpenDocument))
            spaceItems[1].isHidden = !(showsBack && showsModeToggle)
            spaceItems[2].isHidden = !(showSeparateReveal && showSeparateExternal)
        }

        let flexItems = toolbar.items.filter { $0.itemIdentifier == .flexibleSpace }
        if flexItems.count >= 3 {
            flexItems[0].isHidden = !leftVisible
            flexItems[1].isHidden = false
            flexItems[2].isHidden = !rightVisible
        }

        updateTitleWidthBudgets(
            inspectorWidth: inspectorWidth,
            showsBack: showsBack,
            hasOpenDocument: hasOpenDocument,
            hasRevealTarget: hasRevealTarget,
            hasExternalOpen: hasExternalOpen,
            compactActions: showMoreActions
        )
    }

    public nonisolated static func inspectorToolbarReservedWidth(
        showsBack: Bool,
        showsModeToggle: Bool,
        hasOpenDocument: Bool,
        hasRevealTarget: Bool,
        compactActions: Bool,
        hasExternalOpen: Bool = true
    ) -> CGFloat {
        let trailingButtons = compactActions
            ? ((hasRevealTarget || hasExternalOpen) ? 1 : 0)
            : ((hasRevealTarget ? 1 : 0) + (hasExternalOpen ? 1 : 0))
        let buttonCount = 1 + (showsBack ? 1 : 0) + (showsModeToggle ? 1 : 0) + trailingButtons
        let spaceCount = ((showsBack || hasOpenDocument) ? 1 : 0)
            + ((showsBack && showsModeToggle) ? 1 : 0)
            + ((!compactActions && hasRevealTarget && hasExternalOpen) ? 1 : 0)
        let buttonsWidth = CGFloat(buttonCount) * ChromeMetrics.toolbarButtonSize
        let spacesWidth = CGFloat(spaceCount) * 16
        let seamAndMargins = ChromeMetrics.toolbarMinSeamClearance * 2 + 28
        return buttonsWidth + spacesWidth + seamAndMargins
    }

    public func updateTitleWidthBudgets(
        inspectorWidth: CGFloat,
        showsBack: Bool,
        hasOpenDocument: Bool,
        hasRevealTarget: Bool = false,
        hasExternalOpen: Bool = true,
        compactActions: Bool = false
    ) {
        if hasOpenDocument, let docTitle = store.inspector.toolbarDocumentTitle {
            // Reserve space for the active inspector controls, toolbar margins, and seam clearance.
            let showsModeToggle = store.inspector.canTogglePreviewAndSource
            let reserved = Self.inspectorToolbarReservedWidth(
                showsBack: showsBack,
                showsModeToggle: showsModeToggle,
                hasOpenDocument: hasOpenDocument,
                hasRevealTarget: hasRevealTarget,
                compactActions: compactActions,
                hasExternalOpen: hasExternalOpen
            )
            let titleBudget = inspectorWidth - reserved
            if isInspectorFileTitleVisible {
                if titleBudget < Self.inspectorTitleHideMinBudget {
                    isInspectorFileTitleVisible = false
                }
            } else if titleBudget >= Self.inspectorTitleShowMinBudget {
                isInspectorFileTitleVisible = true
            }
            if isInspectorFileTitleVisible {
                let docTextWidth = (docTitle as NSString).size(
                    withAttributes: [.font: NSFont.systemFont(ofSize: 12.5, weight: .semibold)]
                ).width
                let dirtyExtra: CGFloat = store.inspector.isDirty ? 12 : 0
                inspectorFileTitleContainer?.updateWidth(
                    preferred: docTextWidth + dirtyExtra + 10,
                    maxAllowed: max(44, titleBudget)
                )
                inspectorFileTitleItem?.isHidden = false
            } else {
                inspectorFileTitleContainer?.updateWidth(preferred: 44, maxAllowed: 44)
                inspectorFileTitleItem?.isHidden = true
            }
        } else {
            isInspectorFileTitleVisible = false
            inspectorFileTitleContainer?.updateWidth(preferred: 44, maxAllowed: 44)
            inspectorFileTitleItem?.isHidden = true
        }
    }

    public var inspectorFileTitleHostingView: NSView? {
        inspectorFileTitleContainer?.hostingView
    }

    // MARK: - Actions

    @objc private func handleToggleSidebar(_ sender: Any?) {
        store.leftSidebarVisible.toggle()
        splitController?.requestSync()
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
            self?.splitController?.requestSync()
        }
    }

    @objc private func handleInspectorRevealFinder(_ sender: Any?) {
        store.revealCurrentInspectorTargetInFinder()
    }

    @objc private func handleInspectorExternalOpen(_ sender: Any?) {
        store.openCurrentFileExternally()
    }

    @objc private func handleToggleInspector(_ sender: Any?) {
        store.rightInspectorVisible.toggle()
        splitController?.requestSync()
    }
}
