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

    /// Per-segment horizontal padding for macOS toolbar capsule segments so text never truncates.
    nonisolated static let regularSegmentPadding: CGFloat = 22
    nonisolated static let compactSegmentPadding: CGFloat = 18
    nonisolated static let minimumSafeSegmentPadding: CGFloat = 15
    nonisolated static let outerChromePadding: CGFloat = 4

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
        segmentDistribution = .fit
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

    static func measuredTextWidth(_ text: String, font: NSFont) -> CGFloat {
        ceil((text as NSString).size(withAttributes: [.font: font]).width)
    }

    /// Computes and applies per-segment widths based on real font metrics so every segment
    /// renders its full label without ellipsis, returning the resulting total control width.
    @discardableResult
    func fitSegmentsToLabels(compact: Bool, maxTotalWidth: CGFloat? = nil) -> CGFloat {
        let targetFont = NSFont.systemFont(ofSize: compact ? 11.0 : 12.0, weight: .regular)
        if font != targetFont {
            font = targetFont
        }
        let basePadding = compact ? Self.compactSegmentPadding : Self.regularSegmentPadding
        var textWidths: [CGFloat] = []
        textWidths.reserveCapacity(segmentCount)
        for idx in 0..<segmentCount {
            let text = label(forSegment: idx) ?? ""
            textWidths.append(Self.measuredTextWidth(text, font: targetFont))
        }
        var segmentWidths = textWidths.map { $0 + basePadding }
        var total = segmentWidths.reduce(0, +) + Self.outerChromePadding

        // Measure natural auto-fit width on macOS first; if it fits inside maxTotalWidth, use it
        // so segments have native Liquid Glass breathing room. Otherwise proportionally scale
        // per-segment padding down to the safe minimum while keeping all toolbar items visible.
        for idx in 0..<segmentCount {
            setWidth(0, forSegment: idx)
        }
        let naturalFittingWidth = ceil(fittingSize.width)

        let resolvedWidth: CGFloat
        if let maxTotalWidth, max(total, naturalFittingWidth) > maxTotalWidth, segmentCount > 0 {
            let minWidths = textWidths.map { $0 + Self.minimumSafeSegmentPadding }
            let minTotal = minWidths.reduce(0, +) + Self.outerChromePadding
            if maxTotalWidth <= minTotal {
                segmentWidths = minWidths
                total = minTotal
            } else {
                let targetSum = maxTotalWidth - Self.outerChromePadding
                let textSum = textWidths.reduce(0, +)
                let perSegPad = floor(max(Self.minimumSafeSegmentPadding, (targetSum - textSum) / CGFloat(segmentCount)))
                segmentWidths = textWidths.map { $0 + perSegPad }
                total = segmentWidths.reduce(0, +) + Self.outerChromePadding
            }
            // Give the two end segments balanced inner inset against the Liquid Glass outer capsule
            // while keeping the exact total width budget intact.
            if segmentWidths.count >= 2 {
                segmentDistribution = .fillProportionally
                for idx in 0..<segmentCount {
                    setWidth(0, forSegment: idx)
                }
            } else {
                for (idx, segW) in segmentWidths.enumerated() {
                    setWidth(segW, forSegment: idx)
                }
            }
            resolvedWidth = ceil(min(total, maxTotalWidth))
        } else {
            segmentDistribution = .fit
            let targetWidth = max(total, naturalFittingWidth)
            let extraPerSeg = segmentCount > 0
                ? floor(max(targetWidth - total, 0) / CGFloat(segmentCount))
                : 0
            segmentWidths = segmentWidths.map { $0 + extraPerSeg }
            for (idx, segW) in segmentWidths.enumerated() {
                setWidth(segW, forSegment: idx)
            }
            resolvedWidth = ceil(targetWidth)
        }

        if abs(resolvedWidth - (widthConstraint?.constant ?? -1)) >= 0.5 {
            widthConstraint?.constant = resolvedWidth
            invalidateIntrinsicContentSize()
        }
        return resolvedWidth
    }
}

/// Native toolbar pop-up button refusing first responder and truncating long option titles cleanly
/// on a single line without wrapping.
///
/// On macOS 27.3 unified toolbars, `NSPopUpButton` renders its face through a Liquid Glass view
/// whose 36 pt height wraps overflowing titles onto two lines even when `usesSingleLineMode`,
/// `wraps = false`, and `.byTruncatingTail` are set. Keeping full original titles in the `NSMenu`
/// while displaying a width-fitted single-line item via `NSPopUpButtonCell.usesItemFromMenu = false`
/// preserves native Liquid Glass chrome, full menu labels, checkmarks, and strict 1-line truncation.
@MainActor
final class ToolbarPopUpButton: NSPopUpButton {
    override var acceptsFirstResponder: Bool { false }
    private var widthConstraint: NSLayoutConstraint?
    private var preferredFont: NSFont = NSFont.systemFont(ofSize: 12, weight: .regular)
    private var lastDisplayKey: DisplayKey?

    private struct DisplayKey: Equatable {
        let rawTitle: String
        let widthBucket: Int
        let boundsWidthBucket: Int
        let fontSizeTenths: Int
        let inWindow: Bool
    }

    /// Horizontal chrome budget (leading/trailing bezel inset + pull-up/down indicator arrows).
    nonisolated static let regularChromePadding: CGFloat = 36
    nonisolated static let compactChromePadding: CGFloat = 34
    /// Minimum horizontal chrome reserved for capsule inset and chevron when fitting a single-line face title.
    nonisolated static let minimumDisplayChromeInset: CGFloat = 28

    private static let singleLineParagraphStyle: NSParagraphStyle = {
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = .byTruncatingTail
        style.alignment = .natural
        return style
    }()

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
        font = preferredFont
        lineBreakMode = .byTruncatingTail
        usesSingleLineMode = true
        refusesFirstResponder = true
        focusRingType = .none
        autoenablesItems = false
        translatesAutoresizingMaskIntoConstraints = false
        if let popupCell = cell as? NSPopUpButtonCell {
            popupCell.lineBreakMode = .byTruncatingTail
            popupCell.usesSingleLineMode = true
            popupCell.wraps = false
            popupCell.truncatesLastVisibleLine = true
            popupCell.usesItemFromMenu = false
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

    static func requiredSingleLineWidth(for title: String, font: NSFont, compact: Bool) -> CGFloat {
        let textWidth = ceil((title as NSString).size(withAttributes: [.font: font]).width)
        return textWidth + (compact ? compactChromePadding : regularChromePadding)
    }

    static func singleLineHeight(for font: NSFont) -> CGFloat {
        ceil(font.ascender - font.descender + font.leading)
    }

    func makeSingleLineMenuItem(title: String, representedObject: String) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.representedObject = representedObject
        applySingleLineTitle(to: item, font: preferredFont)
        return item
    }

    private func applySingleLineTitle(to item: NSMenuItem, font: NSFont) {
        item.attributedTitle = NSAttributedString(
            string: item.title,
            attributes: [
                .font: font,
                .paragraphStyle: Self.singleLineParagraphStyle,
            ]
        )
    }

    private func applyDisplayItem(title: String, font: NSFont, to cell: NSPopUpButtonCell) {
        let displayItem = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        displayItem.attributedTitle = NSAttributedString(
            string: title,
            attributes: [
                .font: font,
                .paragraphStyle: Self.singleLineParagraphStyle,
            ]
        )
        cell.usesItemFromMenu = false
        cell.lineBreakMode = .byTruncatingTail
        cell.usesSingleLineMode = true
        cell.wraps = false
        cell.truncatesLastVisibleLine = true
        cell.menuItem = displayItem
    }

    private func fittedSingleLineTitle(
        _ source: String,
        in probeBounds: NSRect,
        font: NSFont,
        cell: NSPopUpButtonCell
    ) -> String {
        guard !source.isEmpty else { return "" }
        let maxTextWidth = max(probeBounds.width - Self.minimumDisplayChromeInset, 12)
        let singleLineMaxHeight = Self.singleLineHeight(for: font) * 1.45
        // AppKit's toolbar NSPopUpButtonCell consults controlView.bounds when computing titleRect;
        // only trust live titleRect probing once bounds have caught up to probeBounds.
        let canProbeLiveTitleRect = bounds.width > 0 && abs(bounds.width - probeBounds.width) < 1.0

        func fits(_ candidate: String) -> Bool {
            let textWidth = ceil((candidate as NSString).size(withAttributes: [.font: font]).width)
            guard textWidth <= maxTextWidth else { return false }
            guard canProbeLiveTitleRect else { return true }
            applyDisplayItem(title: candidate, font: font, to: cell)
            let titleRect = cell.titleRect(forBounds: bounds)
            return titleRect.height <= singleLineMaxHeight
        }

        if fits(source) {
            return source
        }

        let chars = Array(source)
        var low = 0
        var high = max(chars.count - 1, 0)
        var best = "…"
        while low <= high {
            let mid = (low + high) / 2
            var end = mid
            while end > 0 && chars[end - 1].isWhitespace {
                end -= 1
            }
            let candidate = String(chars.prefix(end)) + "…"
            if fits(candidate) {
                best = candidate
                low = mid + 1
            } else {
                high = mid - 1
            }
        }
        return best
    }

    private func enforceSingleLineOnTextFieldSubviews(in root: NSView? = nil) {
        let container = root ?? self
        for subview in container.subviews {
            if let textField = subview as? NSTextField {
                textField.maximumNumberOfLines = 1
                textField.usesSingleLineMode = true
                textField.lineBreakMode = .byTruncatingTail
                textField.cell?.wraps = false
                textField.cell?.truncatesLastVisibleLine = true
            }
            enforceSingleLineOnTextFieldSubviews(in: subview)
        }
    }

    func refreshSingleLineDisplayTitle(targetWidth: CGFloat? = nil, force: Bool = false) {
        let displayFont = preferredFont
        if font != displayFont {
            font = displayFont
        }
        let rawTitle = selectedItem?.title ?? ""
        let expectedToolTip = rawTitle.isEmpty ? nil : rawTitle
        if toolTip != expectedToolTip {
            toolTip = expectedToolTip
        }

        let effectiveWidth: CGFloat
        if let targetWidth, targetWidth > 0 {
            effectiveWidth = ceil(targetWidth)
        } else if bounds.width > 0 {
            effectiveWidth = ceil(bounds.width)
        } else if let constraintWidth = widthConstraint?.constant, constraintWidth > 0 {
            effectiveWidth = ceil(constraintWidth)
        } else {
            effectiveWidth = 100
        }

        let key = DisplayKey(
            rawTitle: rawTitle,
            widthBucket: Int(effectiveWidth.rounded()),
            boundsWidthBucket: Int(bounds.width.rounded()),
            fontSizeTenths: Int((displayFont.pointSize * 10).rounded()),
            inWindow: window != nil
        )
        if !force, lastDisplayKey == key {
            return
        }

        guard let popupCell = cell as? NSPopUpButtonCell else { return }
        let singleLineSource = rawTitle
            .replacingOccurrences(of: "\r\n", with: " ")
            .replacingOccurrences(of: "\n", with: " ")
            .replacingOccurrences(of: "\r", with: " ")
        let probeBounds = NSRect(
            x: 0,
            y: 0,
            width: effectiveWidth,
            height: max(bounds.height, ChromeMetrics.toolbarButtonSize)
        )
        let fitted = fittedSingleLineTitle(
            singleLineSource,
            in: probeBounds,
            font: displayFont,
            cell: popupCell
        )
        applyDisplayItem(title: fitted, font: displayFont, to: popupCell)
        enforceSingleLineOnTextFieldSubviews()
        lastDisplayKey = key
    }

    func updateWidth(_ width: CGFloat, compact: Bool = false) {
        let targetFont = NSFont.systemFont(ofSize: compact ? 11.0 : 12.0, weight: .regular)
        let fontChanged = preferredFont != targetFont || font != targetFont
        preferredFont = targetFont
        if fontChanged {
            font = targetFont
            for item in itemArray {
                applySingleLineTitle(to: item, font: targetFont)
            }
        }
        let clamped = ceil(width)
        if abs(clamped - (widthConstraint?.constant ?? -1)) >= 0.5 {
            widthConstraint?.constant = clamped
            invalidateIntrinsicContentSize()
        }
        refreshSingleLineDisplayTitle(targetWidth: clamped, force: fontChanged)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        refreshSingleLineDisplayTitle(force: true)
    }

    override func layout() {
        refreshSingleLineDisplayTitle()
        super.layout()
        enforceSingleLineOnTextFieldSubviews()
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        refreshSingleLineDisplayTitle(targetWidth: newSize.width)
    }

    override func select(_ item: NSMenuItem?) {
        super.select(item)
        refreshSingleLineDisplayTitle()
    }

    override func selectItem(at index: Int) {
        super.selectItem(at: index)
        refreshSingleLineDisplayTitle()
    }

    override func selectItem(withTitle title: String) {
        super.selectItem(withTitle: title)
        refreshSingleLineDisplayTitle()
    }

    override func selectItem(withTag tag: Int) -> Bool {
        let result = super.selectItem(withTag: tag)
        refreshSingleLineDisplayTitle()
        return result
    }

    override func removeAllItems() {
        super.removeAllItems()
        lastDisplayKey = nil
    }

    override func sendAction(_ action: Selector?, to target: Any?) -> Bool {
        refreshSingleLineDisplayTitle()
        return super.sendAction(action, to: target)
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
        syncItems()
    }

    public func updateAdaptiveWidths(forWindowWidth windowWidth: CGFloat) {
        let width = windowWidth > 0 ? windowWidth : StatsWindowController.defaultSize.width
        let compact = width < 920
        let targetFont = NSFont.systemFont(ofSize: compact ? 11.0 : 12.0, weight: .regular)
        let detailWidth = max(width - StatsSplitViewController.sidebarWidth, 500)

        let titleText = attachedWindow?.title.isEmpty == false
            ? (attachedWindow?.title ?? StatsSection.overview.title)
            : StatsSection.overview.title
        let titleFont = NSFont.titleBarFont(ofSize: 0)
        let measuredTitleW = ceil((titleText as NSString).size(withAttributes: [.font: titleFont]).width)
        // macOS unified toolbars with `.sidebarTrackingSeparator` reserve at least ~166 pt for
        // `NSToolbarTitleView`, plus ~126 pt for refresh, export menu, and Liquid Glass spacing.
        let titleReserve = max(measuredTitleW + 34, 166)
        let fixedTrailingReserve: CGFloat = 126
        let controlsBudget = max(detailWidth - titleReserve - fixedTrailingReserve, 360)

        let allWsLabel = L10n.string("stats.filter.all_workspaces")
        let allHostLabel = L10n.string("stats.filter.all_hosts")
        let defaultWsW = ToolbarPopUpButton.requiredSingleLineWidth(for: allWsLabel, font: targetFont, compact: compact)
        let defaultHostW = ToolbarPopUpButton.requiredSingleLineWidth(for: allHostLabel, font: targetFont, compact: compact)
        let minWsW = compact ? defaultWsW : max(defaultWsW, 118)
        let minHostW = compact ? defaultHostW : max(defaultHostW, 100)

        let maxSegBudget = max(controlsBudget - minWsW - minHostW, 120)
        let segW = (timeRangeControl as? ToolbarSegmentedControl)?.fitSegmentsToLabels(
            compact: compact,
            maxTotalWidth: maxSegBudget
        ) ?? 236

        let selectedWsTitle = workspacePopUp?.selectedItem?.title ?? allWsLabel
        let selectedHostTitle = hostPopUp?.selectedItem?.title ?? allHostLabel
        let desiredWsW = min(
            max(minWsW, ToolbarPopUpButton.requiredSingleLineWidth(for: selectedWsTitle, font: targetFont, compact: compact)),
            compact ? 148 : 176
        )
        let desiredHostW = min(
            max(minHostW, ToolbarPopUpButton.requiredSingleLineWidth(for: selectedHostTitle, font: targetFont, compact: compact)),
            compact ? 124 : 148
        )

        var wsW = minWsW
        var hostW = minHostW
        let surplus = max(controlsBudget - segW - minWsW - minHostW, 0)
        let wsExtraNeed = max(desiredWsW - minWsW, 0)
        let hostExtraNeed = max(desiredHostW - minHostW, 0)
        let totalExtraNeed = wsExtraNeed + hostExtraNeed
        if surplus > 0 && totalExtraNeed > 0 {
            if totalExtraNeed <= surplus {
                wsW += wsExtraNeed
                hostW += hostExtraNeed
            } else {
                let wsShare = floor(surplus * (wsExtraNeed / totalExtraNeed))
                wsW += wsShare
                hostW += surplus - wsShare
            }
        }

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
        syncTimeRange()
        syncWorkspaceFilter()
        syncHostFilter()
        syncActionButtons()
        if let attachedWindow {
            updateAdaptiveWidths(forWindowWidth: attachedWindow.frame.width)
        }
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
            if let toolbarPopUp = popup as? ToolbarPopUpButton {
                popup.menu?.addItem(toolbarPopUp.makeSingleLineMenuItem(title: allLabel, representedObject: ""))
                for ws in options {
                    popup.menu?.addItem(toolbarPopUp.makeSingleLineMenuItem(title: ws, representedObject: ws))
                }
            } else {
                let allItem = NSMenuItem(title: allLabel, action: nil, keyEquivalent: "")
                allItem.representedObject = ""
                popup.menu?.addItem(allItem)
                for ws in options {
                    let item = NSMenuItem(title: ws, action: nil, keyEquivalent: "")
                    item.representedObject = ws
                    popup.menu?.addItem(item)
                }
            }
        }
        let targetValue = state.store?.selectedWorkspace ?? ""
        if let matchIndex = popup.itemArray.firstIndex(where: { ($0.representedObject as? String) == targetValue }),
           popup.indexOfSelectedItem != matchIndex {
            popup.selectItem(at: matchIndex)
        }
        (popup as? ToolbarPopUpButton)?.refreshSingleLineDisplayTitle()
        let fullTitle = popup.selectedItem?.title ?? allLabel
        let label = L10n.string("stats.filter.workspace")
        workspaceFilterItem?.label = label
        workspaceFilterItem?.toolTip = fullTitle
        popup.toolTip = fullTitle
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
            if let toolbarPopUp = popup as? ToolbarPopUpButton {
                popup.menu?.addItem(toolbarPopUp.makeSingleLineMenuItem(title: allLabel, representedObject: ""))
                for host in options {
                    popup.menu?.addItem(toolbarPopUp.makeSingleLineMenuItem(title: host, representedObject: host))
                }
            } else {
                let allItem = NSMenuItem(title: allLabel, action: nil, keyEquivalent: "")
                allItem.representedObject = ""
                popup.menu?.addItem(allItem)
                for host in options {
                    let item = NSMenuItem(title: host, action: nil, keyEquivalent: "")
                    item.representedObject = host
                    popup.menu?.addItem(item)
                }
            }
        }
        let targetValue = state.store?.selectedHost ?? ""
        if let matchIndex = popup.itemArray.firstIndex(where: { ($0.representedObject as? String) == targetValue }),
           popup.indexOfSelectedItem != matchIndex {
            popup.selectItem(at: matchIndex)
        }
        (popup as? ToolbarPopUpButton)?.refreshSingleLineDisplayTitle()
        let fullTitle = popup.selectedItem?.title ?? allLabel
        let label = L10n.string("stats.filter.host")
        hostFilterItem?.label = label
        hostFilterItem?.toolTip = fullTitle
        popup.toolTip = fullTitle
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
        (sender as? ToolbarPopUpButton)?.refreshSingleLineDisplayTitle()
        if let fullTitle = sender.selectedItem?.title {
            workspaceFilterItem?.toolTip = fullTitle
            sender.toolTip = fullTitle
        }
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
        (sender as? ToolbarPopUpButton)?.refreshSingleLineDisplayTitle()
        if let fullTitle = sender.selectedItem?.title {
            hostFilterItem?.toolTip = fullTitle
            sender.toolTip = fullTitle
        }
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
