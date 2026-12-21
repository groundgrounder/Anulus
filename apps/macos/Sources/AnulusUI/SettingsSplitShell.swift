import AnulusCore
import AppKit
import SwiftUI

/// Shared reactive state observed by the Settings window's sidebar, detail pane, and AppKit toolbar.
@Observable
@MainActor
final class SettingsWindowState {
    var store: SettingsStore?
    var colorScheme: AppColorSchemePreference = .system
    var increasedContrastOverride: Bool = false
    var reduceTransparencyOverride: Bool = false
    @ObservationIgnored var onCancel: ((SettingsStore) -> Void)?
    @ObservationIgnored var onSaved: ((HostChoicesInfo, [String]?, SettingsStore) -> Void)?
    @ObservationIgnored var onReloadConfig: (() -> Void)?

    var preferredSwiftUIColorScheme: ColorScheme? {
        switch colorScheme {
        case .system: return nil
        case .light: return .light
        case .dark: return .dark
        }
    }
}

private struct SettingsSidebarPaneHost: View {
    @Bindable var state: SettingsWindowState

    var body: some View {
        Group {
            if let store = state.store {
                SettingsSidebarView(model: store)
            } else {
                Color.clear
            }
        }
        .preferredColorScheme(state.preferredSwiftUIColorScheme)
        .environment(\.anulusIncreasedContrastOverride, state.increasedContrastOverride)
        .environment(\.anulusReduceTransparencyOverride, state.reduceTransparencyOverride)
    }
}

private struct SettingsDetailPaneHost: View {
    @Bindable var state: SettingsWindowState

    var body: some View {
        Group {
            if let store = state.store {
                SettingsView(
                    model: store,
                    autoLoad: false,
                    onCancel: { [weak state, weak store] in
                        guard let store else { return }
                        state?.onCancel?(store)
                    },
                    onSaved: { [weak state, weak store] choices, externalEditor in
                        guard let store else { return }
                        state?.onSaved?(choices, externalEditor, store)
                    },
                    onReloadConfig: { [weak state] in
                        state?.onReloadConfig?()
                    }
                )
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
/// for the independent Settings window.
@MainActor
public final class SettingsSplitViewController: NSSplitViewController {
    public nonisolated static let sidebarWidth: CGFloat = 160

    let state: SettingsWindowState
    public let sidebarHostingController: NSHostingController<AnyView>
    public let detailHostingController: NSHostingController<AnyView>
    public let sidebarItem: NSSplitViewItem
    public let detailItem: NSSplitViewItem
    public private(set) lazy var toolbarController = SettingsToolbarController(splitController: self)

    init(state: SettingsWindowState) {
        self.state = state
        self.sidebarHostingController = NSHostingController(
            rootView: AnyView(SettingsSidebarPaneHost(state: state))
        )
        self.detailHostingController = NSHostingController(
            rootView: AnyView(SettingsDetailPaneHost(state: state))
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

/// Single AppKit `NSToolbarDelegate` owning the Settings window's unified toolbar with a
/// permanent `.sidebarTrackingSeparator` so native `window.title` aligns to the detail pane.
@MainActor
public final class SettingsToolbarController: NSObject, NSToolbarDelegate {
    public let toolbar: NSToolbar
    private weak var splitController: SettingsSplitViewController?
    public private(set) var sidebarTrackingSeparatorItem: NSTrackingSeparatorToolbarItem?

    init(splitController: SettingsSplitViewController) {
        self.splitController = splitController
        self.toolbar = NSToolbar(identifier: "AnulusSettingsToolbar.\(UUID().uuidString)")
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = false
        toolbar.autosavesConfiguration = false
    }

    public func attach(to window: NSWindow) {
        if window.toolbar !== toolbar {
            window.toolbar = toolbar
        }
    }

    public func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.sidebarTrackingSeparator]
    }

    public func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [.sidebarTrackingSeparator]
    }

    public func toolbar(
        _ toolbar: NSToolbar,
        itemForItemIdentifier itemIdentifier: NSToolbarItem.Identifier,
        willBeInsertedIntoToolbar flag: Bool
    ) -> NSToolbarItem? {
        guard itemIdentifier == .sidebarTrackingSeparator,
              let splitView = splitController?.splitView else {
            return nil
        }
        let item = NSTrackingSeparatorToolbarItem(
            identifier: .sidebarTrackingSeparator,
            splitView: splitView,
            dividerIndex: 0
        )
        sidebarTrackingSeparatorItem = item
        return item
    }
}
