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

    public init(store: AppStore, onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.store = store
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
                            store.openWorkspaceLink(
                                dest,
                                relativeTo: store.inspector.document?.url.deletingLastPathComponent().path
                            )
                        },
                        onCopiedCode: { store.showToast(L10n.string("toast.copied")) }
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

            if let toast = store.toastMessage {
                Text(toast)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 6)
                    .background {
                        if increasedContrast {
                            Capsule()
                                .fill(ChromePalette.glassFallbackFill(dark: dark, increasedContrast: true))
                                .overlay(
                                    Capsule()
                                        .strokeBorder(
                                            ChromePalette.glassFallbackBorder(dark: dark, increasedContrast: true),
                                            lineWidth: 1
                                        )
                                )
                        } else {
                            Color.clear.glassEffect(.regular, in: .capsule)
                        }
                    }
                    .padding(.bottom, 22)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
                    .allowsHitTesting(false)
            }
            if InspectionWindowPolicy.isBackground, let panel = store.activePanelSheet {
                ZStack {
                    Color.black.opacity(dark ? 0.36 : 0.20)
                        .ignoresSafeArea()
                    panelSheetContent(panel)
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
        .sheet(
            isPresented: Binding(
                get: { store.newSessionDraft != nil },
                set: { presented in
                    if !presented { store.newSessionDraft = nil }
                }
            )
        ) {
            if let draftBinding = Binding($store.newSessionDraft) {
                NewSessionSheetView(
                    draft: draftBinding,
                    choices: store.choices,
                    onCancel: { store.newSessionDraft = nil },
                    onCreate: { store.submitNewSession() }
                )
            }
        }
        .sheet(
            item: Binding(
                get: { InspectionWindowPolicy.isBackground ? nil : store.activePanelSheet },
                set: { next in
                    if next == nil {
                        store.dismissActivePanelSheet()
                    }
                }
            ),
            onDismiss: {
                store.dismissActivePanelSheet()
            }
        ) { panel in
            panelSheetContent(panel)
        }
    }

    @ViewBuilder
    private func panelSheetContent(_ panel: ActivePanelSheet) -> some View {
        switch panel {
        case .settings:
            if let settingsStore = store.activeSettingsStore {
                SettingsView(
                    model: settingsStore,
                    autoLoad: store.activePanelAutoLoads,
                    onCancel: { store.dismissActivePanelSheet() },
                    onSaved: { choices, externalEditor in
                        store.applySavedSettings(choices: choices, externalEditor: externalEditor)
                    }
                )
            }
        case .stats:
            if let statsStore = store.activeStatsStore {
                StatsView(
                    model: statsStore,
                    autoLoad: store.activePanelAutoLoads,
                    onClose: { store.dismissActivePanelSheet() },
                    onExported: { message in store.showToast(message) }
                )
            }
        case .diagnostics:
            DiagnosticsView(
                store: store,
                onClose: { store.dismissActivePanelSheet() }
            )
        }
    }
}
