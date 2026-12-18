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
        .sheet(item: $store.activePlaceholderPanel) { panel in
            PlaceholderPanelSheetView(panel: panel, store: store)
        }
    }
}

/// Clean placeholder sheets for Stats / Settings / Diagnostics slots (reserved for next phase).
private struct PlaceholderPanelSheetView: View {
    let panel: PlaceholderPanelKind
    let store: AppStore

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(title)
                    .font(.system(size: 15, weight: .semibold))
                Spacer()
                Button(L10n.string("action.close")) {
                    store.activePlaceholderPanel = nil
                }
                .keyboardShortcut(.cancelAction)
            }

            Divider()

            Text(description)
                .font(.system(size: 13))
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)

            if panel == .settings {
                VStack(alignment: .leading, spacing: 6) {
                    Text(L10n.string("placeholder.config_path"))
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.tertiary)
                    Text(store.launchOptions.configPath)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(.primary)
                        .textSelection(.enabled)
                }
            } else if panel == .diagnostics {
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(store.overview.diagnostics.keys.sorted(), id: \.self) { key in
                            HStack(alignment: .top, spacing: 8) {
                                Text(key)
                                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                                    .foregroundStyle(.secondary)
                                Text(store.overview.diagnostics[key] ?? "")
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .foregroundStyle(.primary)
                                    .textSelection(.enabled)
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 160)
            }

            Spacer(minLength: 4)

            HStack {
                Spacer()
                Button(L10n.string("action.ok")) {
                    store.activePlaceholderPanel = nil
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
            }
        }
        .padding(18)
        .frame(width: 420)
    }

    private var title: String {
        switch panel {
        case .stats: return L10n.string("sidebar.stats")
        case .settings: return L10n.string("sidebar.settings")
        case .diagnostics: return L10n.string("diagnostics.title")
        }
    }

    private var description: String {
        switch panel {
        case .stats: return L10n.string("placeholder.stats.body")
        case .settings: return L10n.string("placeholder.settings.body")
        case .diagnostics: return L10n.string("diagnostics.message")
        }
    }
}
