import AnulusCore
import AppKit
import SwiftUI

/// Full-height native three-pane macOS 27 window shell backed by `NSSplitViewController`
/// and a single AppKit `NSToolbarDelegate` owner.
public struct MainShellView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Bindable var store: AppStore
    var onWindowAvailable: ((NSWindow) -> Void)?
    private let usesInlineSheets: Bool

    public init(store: AppStore, onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.init(
            store: store,
            usesInlineSheets: InspectionWindowPolicy.isBackground,
            onWindowAvailable: onWindowAvailable
        )
    }

    init(store: AppStore, usesInlineSheets: Bool, onWindowAvailable: ((NSWindow) -> Void)? = nil) {
        self.store = store
        self.usesInlineSheets = usesInlineSheets
        self.onWindowAvailable = onWindowAvailable
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || store.inspectIncreasedContrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || store.inspectReduceTransparencyOverride }

    private var toolbarSnapshot: ShellToolbarSnapshot {
        ShellToolbarSnapshot(
            leftSidebarVisible: store.leftSidebarVisible,
            rightInspectorVisible: store.rightInspectorVisible,
            activeSessionId: store.activeSessionId,
            isChildSession: store.activeSessionOverview?.parentSessionId != nil,
            activeSessionState: store.activeSessionOverview?.protocol.state,
            inspectorMode: store.inspector.mode,
            inspectorDocumentPath: store.inspector.document?.url.path,
            inspectorDirty: store.inspector.isDirty,
            inspectorShowsBack: store.inspector.showsBackButton,
            inspectIncreasedContrast: store.inspectIncreasedContrastOverride,
            inspectReduceTransparency: store.inspectReduceTransparencyOverride,
            inspectForceInactive: store.inspectForceInactiveToolbar,
            colorSchemePreference: store.colorSchemePreference
        )
    }

    private var focusSweepTrigger: String {
        "\(store.activeSessionId ?? "")|\(store.leftSidebarVisible)|\(store.rightInspectorVisible)"
    }

    public var body: some View {
        let fallback = ChromeSurfaceFallback(
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
        ZStack(alignment: .bottom) {
            NativeSplitShellRepresentable(store: store, snapshot: toolbarSnapshot)
                .frame(minWidth: ChromeMetrics.minWindowWidth, minHeight: ChromeMetrics.minWindowHeight)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .ignoresSafeArea(edges: .top)

            if usesInlineSheets, let sheet = store.activeSheet {
                ZStack {
                    Color.black.opacity(fallback.prefersOpaqueSurface ? (dark ? 0.56 : 0.34) : (dark ? 0.36 : 0.20))
                        .ignoresSafeArea()
                    sheetContent(sheet)
                        .background(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .fill(
                                    fallback.prefersOpaqueSurface
                                        ? ChromePalette.glassFallbackFill(
                                            dark: dark,
                                            increasedContrast: increasedContrast,
                                            reduceTransparency: reduceTransparency
                                        )
                                        : Color(nsColor: .windowBackgroundColor)
                                )
                        )
                        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 14, style: .continuous)
                                .strokeBorder(
                                    ChromePalette.subtleDivider(
                                        dark: dark,
                                        increasedContrast: increasedContrast,
                                        reduceTransparency: reduceTransparency
                                    ),
                                    lineWidth: fallback.borderWidth
                                )
                        )
                        .shadow(color: Color.black.opacity(dark ? 0.45 : 0.22), radius: 28, x: 0, y: 12)
                }
                .zIndex(20)
            }
        }
        .preferredColorScheme(store.preferredSwiftUIColorScheme)
        .background(InspectionWindowProbe(onWindowAvailable: onWindowAvailable))
        .background(ChromeFocusGuardAnchor(mode: .mainWindow, sweepTrigger: focusSweepTrigger))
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
