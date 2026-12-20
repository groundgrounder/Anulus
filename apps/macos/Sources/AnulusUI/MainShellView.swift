import AnulusCore
import AppKit
import SwiftUI

/// Full-height three-pane macOS window shell: edge-to-edge resizable left sidebar,
/// center cardless protocol conversation canvas, and right single-file inspector.
public struct MainShellView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Bindable var store: AppStore
    var onWindowAvailable: ((NSWindow) -> Void)?
    private let usesInlineSheets: Bool

    public init(store: AppStore, onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.init(store: store, usesInlineSheets: InspectionWindowPolicy.isBackground, onWindowAvailable: onWindowAvailable)
    }

    init(store: AppStore, usesInlineSheets: Bool, onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.store = store
        self.usesInlineSheets = usesInlineSheets
        self.onWindowAvailable = onWindowAvailable
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }

    public var body: some View {
        ZStack(alignment: .bottom) {
            HStack(spacing: 0) {
                if store.leftSidebarVisible {
                    SidebarView(store: store)
                        .frame(width: store.leftSidebarWidth)
                        .background {
                            EdgePaneBackdrop(side: .leading, dark: dark, increasedContrast: increasedContrast)
                                .ignoresSafeArea(edges: .top)
                        }
                        .overlay(alignment: .trailing) {
                            PaneResizeHandle(
                                sign: 1,
                                width: $store.leftSidebarWidth,
                                visible: $store.leftSidebarVisible,
                                defaultWidth: ChromeMetrics.defaultLeftWidth
                            )
                            .offset(x: 4)
                        }
                        .zIndex(2)
                }

                CenterPaneView(store: store)
                    .frame(minWidth: 440, maxWidth: .infinity, maxHeight: .infinity)
                    .zIndex(1)

                if store.rightInspectorVisible {
                    RightPaneView(
                        inspector: store.inspector,
                        onExternalOpen: { store.openCurrentFileExternally() },
                        onCollapseInspector: { store.rightInspectorVisible = false },
                        onOpenLink: { dest in
                            let baseDir = store.inspector.document?.url.deletingLastPathComponent().path
                            Task { await store.openWorkspaceLink(dest, relativeTo: baseDir) }
                        }
                    )
                    .frame(width: store.rightInspectorWidth)
                    .background {
                        EdgePaneBackdrop(side: .trailing, dark: dark, increasedContrast: increasedContrast)
                            .ignoresSafeArea(edges: .top)
                    }
                    .overlay(alignment: .leading) {
                        PaneResizeHandle(
                            sign: -1,
                            width: $store.rightInspectorWidth,
                            visible: $store.rightInspectorVisible,
                            defaultWidth: ChromeMetrics.defaultRightWidth
                        )
                        .offset(x: -4)
                    }
                    .zIndex(2)
                }
            }
            .frame(minWidth: 960, minHeight: 620)
            .ignoresSafeArea(edges: .top)

            if usesInlineSheets, let sheet = store.activeSheet {
                ZStack {
                    Color.black.opacity(dark ? 0.36 : 0.20)
                        .ignoresSafeArea()
                    sheetContent(sheet)
                        .background(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .fill(Color(nsColor: .windowBackgroundColor))
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .strokeBorder(
                                    ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast),
                                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                                )
                        )
                        .shadow(color: Color.black.opacity(dark ? 0.45 : 0.22), radius: 28, x: 0, y: 12)
                }
                .zIndex(20)
            }
        }
        .preferredColorScheme(store.preferredSwiftUIColorScheme)
        .background(InspectionWindowProbe(onWindowAvailable: onWindowAvailable))
        .background(ChromeFocusGuardAnchor(mode: .mainWindow, sweepTrigger: store.activeSessionId))
        .sheet(item: nativeSheet, onDismiss: store.sheetDidDismiss) { sheet in
            sheetContent(sheet)
                .background(ChromeFocusGuardAnchor(mode: .sheet))
                .onAppear { store.sheetDidAppear(id: sheet.id) }
        }
    }

    private var nativeSheet: Binding<AppSheet?> {
        let presentedID = store.activeSheet?.id
        return Binding(
            get: { usesInlineSheets ? nil : store.activeSheet },
            set: { next in
                if next == nil, let presentedID { store.dismissSheet(id: presentedID) }
            }
        )
    }

    @ViewBuilder
    private func sheetContent(_ sheet: AppSheet) -> some View {
        switch sheet.content {
        case let .newSession(draft):
            NewSessionSheetView(
                initialDraft: draft,
                engines: store.choices.engines,
                onCancel: { store.dismissSheet(id: sheet.id) },
                onCreate: { draft in
                    guard store.activeSheet?.id == sheet.id else { return }
                    store.submitNewSession(draft)
                }
            )
        case let .settings(settingsStore, autoLoad):
            SettingsView(
                model: settingsStore,
                autoLoad: autoLoad,
                onCancel: { store.dismissSheet(id: sheet.id) },
                onSaved: { choices, externalEditor in
                    store.applySavedSettings(choices: choices, externalEditor: externalEditor, from: settingsStore)
                }
            )
        case let .stats(statsStore, autoLoad):
            StatsView(
                model: statsStore,
                autoLoad: autoLoad,
                onClose: { store.dismissSheet(id: sheet.id) }
            )
        case .diagnostics:
            DiagnosticsView(
                store: store,
                onClose: { store.dismissSheet(id: sheet.id) }
            )
        }
    }
}
