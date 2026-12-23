import AnulusCore
import AppKit
import SwiftUI

/// Plain monospaced AppKit text editor with smart quotes/dashes disabled so TOML and env keys stay exact.
public struct PlainMonospacedEditor: NSViewRepresentable {
    @Binding var text: String
    let accessibilityLabel: String

    public init(text: Binding<String>, accessibilityLabel: String) {
        self._text = text
        self.accessibilityLabel = accessibilityLabel
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    public func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.borderType = .noBorder
        scrollView.drawsBackground = false
        scrollView.focusRingType = .none

        let textView = NSTextView()
        textView.delegate = context.coordinator
        textView.focusRingType = .none
        textView.isEditable = true
        textView.isSelectable = true
        textView.isRichText = false
        textView.allowsUndo = true
        textView.drawsBackground = false
        textView.isAutomaticQuoteSubstitutionEnabled = false
        textView.isAutomaticDashSubstitutionEnabled = false
        textView.isAutomaticTextReplacementEnabled = false
        textView.isAutomaticSpellingCorrectionEnabled = false
        textView.isContinuousSpellCheckingEnabled = false
        textView.font = NSFont.monospacedSystemFont(ofSize: 11.5, weight: .regular)
        textView.textColor = NSColor.labelColor
        textView.textContainerInset = NSSize(width: 6, height: 6)
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = true
        textView.autoresizingMask = [.width]
        textView.textContainer?.widthTracksTextView = true
        textView.textContainer?.containerSize = NSSize(width: 0, height: CGFloat.greatestFiniteMagnitude)
        textView.string = text
        textView.setAccessibilityLabel(accessibilityLabel)

        scrollView.documentView = textView
        context.coordinator.textView = textView
        return scrollView
    }

    public func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        guard let textView = context.coordinator.textView else { return }
        if !textView.hasMarkedText() && textView.string != text {
            textView.string = text
        }
    }

    @MainActor
    public final class Coordinator: NSObject, NSTextViewDelegate {
        let editorUndoManager = UndoManager()

        public func undoManager(for view: NSTextView) -> UndoManager? {
            editorUndoManager
        }

        var parent: PlainMonospacedEditor
        weak var textView: NSTextView?

        init(parent: PlainMonospacedEditor) {
            self.parent = parent
        }

        public func textDidChange(_ notification: Notification) {
            guard let textView, !textView.hasMarkedText() else { return }
            parent.text = textView.string
        }
    }
}

extension SettingsTab {
    public var title: String {
        switch self {
        case .general: L10n.string("settings.tab.general")
        case .workspaces: L10n.string("settings.tab.workspaces")
        case .tools: L10n.string("settings.tab.tools")
        case .routing: L10n.string("settings.tab.routing")
        }
    }

    var icon: String {
        switch self {
        case .general: "gearshape"
        case .workspaces: "folder"
        case .tools: "wrench.and.screwdriver"
        case .routing: "arrow.triangle.branch"
        }
    }
}

/// Full-height Liquid Glass sidebar navigation for the independent Settings window.
struct SettingsSidebarView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var model: SettingsStore

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var prefersOpaqueSurface: Bool { increasedContrast || reduceTransparency }

    var body: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 3) {
                ForEach(SettingsTab.allCases) { tab in
                    SettingsNavTabRow(
                        title: tab.title,
                        icon: tab.icon,
                        selected: model.activeTab == tab,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency,
                        accessibilityIdentifier: "settings-navigation-\(tab.rawValue)"
                    ) {
                        model.activeTab = tab
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.top, 8)
            .padding(.bottom, 12)
        }
        .scrollIndicators(.automatic)
        .scrollEdgeEffectStyle(.soft, for: .vertical)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background {
            if prefersOpaqueSurface {
                ChromePalette.sidebarSurface(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
                .ignoresSafeArea()
            }
        }
    }
}

/// Native macOS non-modal Settings detail canvas paired with a native AppKit split sidebar,
/// unified titlebar showing the active tab title, and detail-scoped Save/Cancel footer bar.
public struct SettingsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var systemContrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var model: SettingsStore
    let autoLoad: Bool
    let onCancel: () -> Void
    let onSaved: (HostChoicesInfo, [String]?) -> Void
    let onReloadConfig: (() -> Void)?

    @State private var catalogHeaderHovered = false
    @State private var advancedHeaderHovered = false

    public init(
        model: SettingsStore,
        autoLoad: Bool = true,
        onCancel: @escaping () -> Void,
        onSaved: @escaping (HostChoicesInfo, [String]?) -> Void,
        onReloadConfig: (() -> Void)? = nil
    ) {
        self.model = model
        self.autoLoad = autoLoad
        self.onCancel = onCancel
        self.onSaved = onSaved
        self.onReloadConfig = onReloadConfig
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { systemContrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var hairline: CGFloat {
        ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
    }

    private var cardFill: Color {
        ChromePalette.settingsCardFill(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    private var cardBorder: Color {
        ChromePalette.settingsCardBorder(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    public var body: some View {
        VStack(spacing: 0) {
            if model.externalConfigChanged {
                externalConfigChangedBanner
            }
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .disabled(model.isSaving)
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                .frame(height: hairline)
            footerBar
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            if autoLoad {
                await model.load()
            }
        }
    }

    private var externalConfigChangedBanner: some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(ChromePalette.amber(dark: dark))
            Text(L10n.string("settings.external_change.message"))
                .font(.system(size: 12))
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let onReloadConfig {
                Button(L10n.string("menu.reload_config")) {
                    onReloadConfig()
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
                .accessibilityIdentifier("settings-external-config-reload")
            }
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 10)
        .background(ChromePalette.amber(dark: dark).opacity(dark ? 0.16 : 0.10))
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(ChromePalette.amber(dark: dark).opacity(dark ? 0.34 : 0.24))
                .frame(height: hairline)
        }
        .accessibilityIdentifier("settings-external-config-banner")
    }

    @ViewBuilder
    private var content: some View {
        if model.isLoading {
            VStack(spacing: 10) {
                ProgressView()
                Text(L10n.string("common.loading"))
                    .font(.system(size: 12.5))
                    .foregroundStyle(.secondary)
            }
        } else {
            switch model.activeTab {
            case .general: generalTabView
            case .workspaces: workspacesTabView
            case .tools: toolsMasterDetailView
            case .routing: routingTabView
            }
        }
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            if model.isSaving {
                ProgressView().controlSize(.small)
                Text(L10n.string("settings.saving"))
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
            } else if let err = model.unavailableMessage ?? model.errorMessage {
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(ChromePalette.danger(dark: dark))
                    Text(err)
                        .font(.system(size: 12))
                        .foregroundStyle(ChromePalette.danger(dark: dark))
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityIdentifier("settings-error-banner")
            }

            Spacer(minLength: 8)

            Button(L10n.string("action.cancel")) {
                onCancel()
            }
            .keyboardShortcut(.cancelAction)

            Button(L10n.string("action.save")) {
                Task {
                    if let saved = await model.save() {
                        onSaved(saved.choices, saved.externalEditor)
                    }
                }
            }
            .buttonStyle(.borderedProminent)
            .keyboardShortcut(.return, modifiers: .command)
            .disabled(!model.canSave)
            .accessibilityIdentifier("settings-save-button")
        }
        .padding(.horizontal, 18)
        .padding(.vertical, 12)
    }

    // MARK: - General Tab

    private var generalTabView: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 14) {
                sectionCard(title: L10n.string("settings.general.policy")) {
                    VStack(spacing: 0) {
                        HStack {
                            Text(L10n.string("settings.general.confirm_dispatch"))
                                .font(.system(size: 13))
                                .foregroundStyle(.primary)
                            Spacer()
                            Toggle("", isOn: $model.confirmBeforeDispatch)
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .accessibilityLabel(L10n.string("settings.general.confirm_dispatch"))
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)

                        cardRowDivider

                        HStack {
                            Text(L10n.string("settings.general.skip_auto_verify"))
                                .font(.system(size: 13))
                                .foregroundStyle(.primary)
                            Spacer()
                            Toggle("", isOn: $model.skipAutoVerify)
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .accessibilityLabel(L10n.string("settings.general.skip_auto_verify"))
                                .accessibilityIdentifier("settings-skip-auto-verify-toggle")
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)

                        cardRowDivider

                        HStack {
                            Text(L10n.string("settings.general.strict_direct"))
                                .font(.system(size: 13))
                                .foregroundStyle(.primary)
                            Spacer()
                            Toggle("", isOn: $model.strictDirect)
                                .labelsHidden()
                                .toggleStyle(.switch)
                                .accessibilityLabel(L10n.string("settings.general.strict_direct"))
                        }
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                    }
                }

                sectionCard(title: L10n.string("settings.general.external_editor")) {
                    VStack(alignment: .leading, spacing: 6) {
                        TextField(
                            "",
                            text: $model.externalEditorText,
                            prompt: Text(L10n.string("settings.general.external_editor_placeholder"))
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 12, design: .monospaced))
                        .accessibilityLabel(L10n.string("settings.general.external_editor"))

                        if let editorError = model.externalEditorValidationError {
                            HStack(spacing: 5) {
                                Image(systemName: "exclamationmark.triangle")
                                    .font(.system(size: 11))
                                Text(editorError)
                                    .font(.system(size: 11.5))
                            }
                            .foregroundStyle(ChromePalette.danger(dark: dark))
                        } else {
                            Text(L10n.string("settings.general.external_editor_hint"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(.tertiary)
                        }
                    }
                    .padding(14)
                }

                sectionCard(title: L10n.string("settings.general.proxy_toml")) {
                    VStack(alignment: .leading, spacing: 6) {
                        PlainMonospacedEditor(
                            text: $model.proxyToml,
                            accessibilityLabel: L10n.string("settings.general.proxy_toml")
                        )
                        .frame(height: 156)
                        .background(
                            RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                .fill(ChromePalette.canvasBackground(dark: dark))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                .strokeBorder(cardBorder, lineWidth: hairline)
                        )

                        Text(L10n.string("settings.general.proxy_hint"))
                            .font(.system(size: 11.5))
                            .foregroundStyle(.tertiary)
                    }
                    .padding(14)
                }
            }
            .padding(18)
        }
        .scrollEdgeEffectStyle(.soft, for: .vertical)
    }

    // MARK: - Workspaces Tab

    private var workspacesTabView: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 14) {
                workspaceGroup(title: L10n.string("sidebar.tier.l1")) {
                    workspaceRow(id: $model.level1Workspace.workspaceId, path: $model.level1Workspace.path) {
                        model.setLevel1WorkspacePath($0)
                    }
                }
                workspaceGroup(title: L10n.string("sidebar.tier.l2"), onAdd: { model.addLevel2Workspace() }) {
                    if model.level2Workspaces.isEmpty { emptyWorkspaces }
                    ForEach($model.level2Workspaces) { $item in
                        let rowId = item.id
                        workspaceRow(
                            id: Binding(
                                get: { model.level2Workspaces.first { $0.id == rowId }?.workspaceId ?? "" },
                                set: { value in model.updateLevel2Workspace(id: rowId) { $0.workspaceId = value } }
                            ),
                            path: $item.path,
                            onRemove: { model.removeLevel2Workspace(id: rowId) },
                            onChoose: { model.setLevel2WorkspacePath($0, id: rowId) }
                        )
                    }
                }
                workspaceGroup(title: L10n.string("sidebar.tier.l3"), hasParent: true, onAdd: { model.addLevel3Workspace() }) {
                    if model.level3Workspaces.isEmpty { emptyWorkspaces }
                    ForEach($model.level3Workspaces) { $item in
                        let rowId = item.id
                        workspaceRow(
                            id: $item.workspaceId, path: $item.path, parent: $item.level2Id,
                            onRemove: { model.removeLevel3Workspace(id: rowId) },
                            onChoose: { model.setLevel3WorkspacePath($0, id: rowId) }
                        )
                    }
                }
                Text(L10n.string("settings.workspace.path_hint"))
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
            }
            .padding(18)
        }
        .scrollEdgeEffectStyle(.soft, for: .vertical)
    }

    private var emptyWorkspaces: some View {
        Text(L10n.string("settings.workspace.empty"))
            .font(.system(size: 12))
            .foregroundStyle(.secondary)
            .padding(10)
    }

    private func workspaceGroup<Content: View>(
        title: String,
        hasParent: Bool = false,
        onAdd: (() -> Void)? = nil,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(title)
                    .font(.system(size: 12, weight: .semibold))
                    .accessibilityAddTraits(.isHeader)
                Spacer()
                if let onAdd {
                    Button(L10n.string("settings.workspace.add"), systemImage: "plus", action: onAdd)
                        .buttonStyle(.borderless)
                        .controlSize(.small)
                }
            }
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 8) {
                    Text(L10n.string("settings.workspace.id_column")).frame(width: 192, alignment: .leading)
                    if hasParent {
                        Text(L10n.string("settings.workspace.level2_label")).frame(width: 152, alignment: .leading)
                    }
                    Text(L10n.string("settings.workspace.path_column")).frame(maxWidth: .infinity, alignment: .leading)
                    Color.clear.frame(width: 64, height: 1).accessibilityHidden(true)
                }
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 7)
                Divider()
                content()
            }
            .background(cardFill, in: RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
                    .strokeBorder(cardBorder, lineWidth: hairline)
            )
            .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
        }
    }

    private func workspaceRow(
        id: Binding<String>,
        path: Binding<String>,
        parent: Binding<String>? = nil,
        onRemove: (() -> Void)? = nil,
        onChoose: @escaping (String) -> Void
    ) -> some View {
        HStack(spacing: 8) {
            TextField(
                L10n.string("settings.workspace.id_column"),
                text: id,
                prompt: Text(L10n.string("settings.workspace.id_placeholder"))
            )
            .frame(width: 192)
            .help(id.wrappedValue)
            if let parent {
                let choices = model.availableLevel2WorkspaceIds
                Picker(L10n.string("settings.workspace.level2_label"), selection: parent) {
                    Text(L10n.string("settings.workspace.level2_none")).tag("")
                    ForEach(choices, id: \.self) { Text($0).tag($0) }
                    if !parent.wrappedValue.isEmpty, !choices.contains(parent.wrappedValue) {
                        Text(parent.wrappedValue).tag(parent.wrappedValue)
                    }
                }
                .labelsHidden()
                .frame(width: 152)
                .help(parent.wrappedValue)
            }
            TextField(
                L10n.string("settings.workspace.path_column"),
                text: path,
                prompt: Text(L10n.string("settings.workspace.path_placeholder"))
            )
            iconButton("folder", title: L10n.string("settings.workspace.browse")) {
                chooseWorkspaceDirectory(initialPath: path.wrappedValue, onSelected: onChoose)
            }
            if let onRemove {
                iconButton("minus.circle", title: L10n.string("settings.workspace.remove"), action: onRemove)
            } else {
                Color.clear.frame(width: 28, height: 1).accessibilityHidden(true)
            }
        }
        .textFieldStyle(.roundedBorder)
        .font(.system(size: 12, design: .monospaced))
        .padding(.horizontal, 10)
        .padding(.vertical, 4)
    }

    private func iconButton(_ icon: String, title: String, action: @escaping () -> Void) -> some View {
        SettingsHoverIconButton(
            icon: icon,
            title: title,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            action: action
        )
    }

    // MARK: - Routing Tab

    private var routingTabView: some View {
        HStack(alignment: .top, spacing: 14) {
            ScrollViewReader { scroll in
                ScrollView {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(RoutingSection.allCases, id: \.self) { section in
                            HStack(spacing: 0) {
                                Text(section.title)
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(.secondary)
                                    .padding(.leading, 7)
                                    .accessibilityAddTraits(.isHeader)
                                Spacer(minLength: 2)
                                iconButton("plus", title: L10n.string("settings.route.add_profile")) {
                                    model.addProfile(in: section)
                                }
                            }
                            ForEach(model.profiles.filter { $0.section == section }) { profile in
                                routeProfileRow(profile).id(profile.id)
                            }
                        }
                    }
                    .padding(7)
                }
                .scrollEdgeEffectStyle(.soft, for: .vertical)
                .onChange(of: model.selectedProfileId, initial: true) {
                    if let id = model.selectedProfileId { scroll.scrollTo(id) }
                }
            }
            .frame(width: 174)
            .frame(maxHeight: .infinity)
            .background(cardFill, in: RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
                    .strokeBorder(cardBorder, lineWidth: hairline)
            )
            .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
            .padding(.vertical, 16)

            ScrollView {
                if let index = model.selectedProfileIndex {
                    routeDetail($model.profiles[index])
                        .id(model.profiles[index].id)
                        .padding(.vertical, 16)
                }
            }
            .scrollEdgeEffectStyle(.soft, for: .vertical)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(.horizontal, 16)
    }

    private func routeProfileRow(_ profile: RouteProfileDraft) -> some View {
        let selected = model.selectedProfileId == profile.id
        return SettingsHoverRowButton(
            selected: selected,
            cornerRadius: ChromeMetrics.rowRadius,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            action: { model.selectedProfileId = profile.id }
        ) {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(profile.name)
                        .font(.system(size: 12, weight: selected ? .semibold : .medium, design: .monospaced))
                        .foregroundStyle(selected ? Color.accentColor : .primary)
                        .lineLimit(1)
                    if let description = profile.displayDescription {
                        Text(description)
                            .font(.system(size: 10.5))
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                    }
                }
                Spacer(minLength: 0)
                Text(profile.candidates.count, format: .number)
                    .font(.system(size: 11).monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .frame(minHeight: 32)
        }
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func routeDetail(_ profile: Binding<RouteProfileDraft>) -> some View {
        let current = profile.wrappedValue
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                if current.isRequired {
                    Text(current.name)
                        .font(.system(size: 15, weight: .semibold, design: .monospaced))
                        .accessibilityAddTraits(.isHeader)
                } else {
                    TextField(L10n.string("settings.route.profile_id"), text: profile.name)
                        .textFieldStyle(.roundedBorder)
                    iconButton("minus.circle", title: L10n.string("settings.route.remove_profile")) {
                        model.deleteProfile(current.id)
                    }
                }
                Spacer(minLength: 4)
                Button(L10n.string("settings.route.add_candidate"), systemImage: "plus") {
                    model.addCandidate(to: current.id)
                }
                .controlSize(.small)
                .disabled(model.drafts.isEmpty)
            }

            if !current.isRequired {
                Text(L10n.string("settings.route.custom_hint"))
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Text(L10n.string("settings.route.description_label"))
                        .font(.system(size: 12))
                        .foregroundStyle(.secondary)
                        .fixedSize()
                    TextField(
                        "",
                        text: Binding(
                            get: { profile.customDescription.wrappedValue },
                            set: { newValue in
                                let singleLine = newValue
                                    .replacingOccurrences(of: "\r\n", with: " ")
                                    .replacingOccurrences(of: "\n", with: " ")
                                    .replacingOccurrences(of: "\r", with: " ")
                                profile.customDescription.wrappedValue = singleLine
                                model.errorMessage = nil
                            }
                        ),
                        prompt: Text(current.defaultDescription ?? L10n.string("settings.route.description_placeholder"))
                    )
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12))
                    .accessibilityLabel(L10n.string("settings.route.description_label"))
                    .accessibilityIdentifier("settings-route-description")
                }
                if let descError = current.descriptionValidationError {
                    Text(descError)
                        .font(.system(size: 11))
                        .foregroundStyle(ChromePalette.danger(dark: dark))
                }
            }
            if current.candidates.isEmpty {
                Text(L10n.string("settings.route.unconfigured"))
                    .font(.system(size: 12))
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                    .background(cardFill, in: RoundedRectangle(cornerRadius: 9))
            } else {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 6) {
                        Text(L10n.string("settings.tab.tools")).frame(width: 96, alignment: .leading)
                        Text(L10n.string("new_session.model")).frame(maxWidth: .infinity, alignment: .leading)
                        Text(L10n.string("settings.route.thought")).frame(width: 116, alignment: .leading)
                        Color.clear.frame(width: 76, height: 1).accessibilityHidden(true)
                    }
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .padding(8)
                    ForEach(profile.candidates) { candidate in
                        Divider()
                        routeCandidateRow(candidate, in: current)
                    }
                }
                .background(cardFill, in: RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
                        .strokeBorder(cardBorder, lineWidth: hairline)
                )
                .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
            }
            Text(current.section.selectionHint)
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .accessibilityIdentifier(
                    current.section == .verification
                        ? "settings-route-verification-hint"
                        : "settings-route-execution-hint"
                )
        }
        .padding(.vertical, 2)
    }

    private func routeCandidateRow(_ candidate: Binding<RouteCandidateDraft>, in profile: RouteProfileDraft) -> some View {
        let id = candidate.wrappedValue.id
        let cachedModels = model.cachedModels(forToolId: candidate.wrappedValue.toolId)
        let cachedThoughts = model.cachedThoughtLevels(
            forToolId: candidate.wrappedValue.toolId,
            modelId: candidate.wrappedValue.model
        )
        return HStack(spacing: 6) {
            Picker(L10n.string("new_session.engine"), selection: candidate.toolId) {
                if candidate.wrappedValue.toolId == nil {
                    Text(L10n.string("new_session.no_tools")).tag(nil as UUID?)
                }
                ForEach(model.drafts) { engine in Text(engine.displayId).tag(Optional(engine.id)) }
            }
            .labelsHidden()
            .frame(width: 96)

            HStack(spacing: 3) {
                TextField(
                    L10n.string("new_session.model"),
                    text: candidate.model,
                    prompt: Text(L10n.string("settings.route.default_value"))
                )
                routeQuickPickerMenu(
                    title: L10n.string("settings.route.pick_model"),
                    accessibilityIdentifier: "route-model-picker-\(id.uuidString)"
                ) {
                    Button(L10n.string("settings.route.default_blank")) {
                        candidate.model.wrappedValue = ""
                    }
                    Divider()
                    if cachedModels.isEmpty {
                        Button(L10n.string("settings.route.no_cached_catalog")) {}
                            .disabled(true)
                    } else {
                        ForEach(cachedModels, id: \.id) { option in
                            Button {
                                candidate.model.wrappedValue = option.id
                            } label: {
                                if !option.name.isEmpty && option.name != option.id {
                                    Text("\(option.name) · \(option.id)")
                                } else {
                                    Text(option.id)
                                }
                            }
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity)

            HStack(spacing: 3) {
                TextField(
                    L10n.string("settings.route.thought"),
                    text: candidate.thoughtLevel,
                    prompt: Text(L10n.string("settings.route.default_value"))
                )
                routeQuickPickerMenu(
                    title: L10n.string("settings.route.pick_thought"),
                    accessibilityIdentifier: "route-thought-picker-\(id.uuidString)"
                ) {
                    Button(L10n.string("settings.route.default_blank")) {
                        candidate.thoughtLevel.wrappedValue = ""
                    }
                    Divider()
                    if cachedThoughts.isEmpty {
                        Button(L10n.string("settings.route.no_cached_catalog")) {}
                            .disabled(true)
                    } else {
                        ForEach(cachedThoughts, id: \.id) { level in
                            Button {
                                candidate.thoughtLevel.wrappedValue = level.id
                            } label: {
                                if !level.name.isEmpty && level.name != level.id {
                                    Text("\(level.name) (\(level.id))")
                                } else {
                                    Text(level.id)
                                }
                            }
                        }
                    }
                }
            }
            .frame(width: 116)

            HStack(spacing: 2) {
                SettingsHoverIconButton(
                    icon: "chevron.up",
                    title: L10n.string("settings.route.move_up"),
                    size: 24,
                    iconSize: 11.5,
                    disabled: id == profile.candidates.first?.id,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    model.moveCandidate(id, in: profile.id, by: -1)
                }
                SettingsHoverIconButton(
                    icon: "chevron.down",
                    title: L10n.string("settings.route.move_down"),
                    size: 24,
                    iconSize: 11.5,
                    disabled: id == profile.candidates.last?.id,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    model.moveCandidate(id, in: profile.id, by: 1)
                }
                SettingsHoverIconButton(
                    icon: "minus.circle",
                    title: L10n.string("settings.route.remove_candidate"),
                    size: 24,
                    iconSize: 12,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    model.deleteCandidate(id, from: profile.id)
                }
            }
            .frame(width: 76)
        }
        .textFieldStyle(.roundedBorder)
        .font(.system(size: 12, design: .monospaced))
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
    }

    private func routeQuickPickerMenu<Content: View>(
        title: String,
        accessibilityIdentifier: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        Menu {
            content()
        } label: {
            Image(systemName: "chevron.down")
                .font(.system(size: 9, weight: .semibold))
                .foregroundStyle(.secondary)
                .frame(width: 12, height: 14)
        }
        .menuStyle(.borderedButton)
        .menuIndicator(.hidden)
        .controlSize(.small)
        .fixedSize()
        .help(title)
        .accessibilityLabel(title)
        .accessibilityIdentifier(accessibilityIdentifier)
    }

    // MARK: - Tools Tab (Master-Detail)

    private var toolsMasterDetailView: some View {
        HStack(alignment: .top, spacing: 14) {
            masterSidebar
                .frame(width: 182)
                .frame(maxHeight: .infinity)
                .padding(.vertical, 16)

            detailPane
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(.horizontal, 16)
    }

    private var masterSidebar: some View {
        let shape = RoundedRectangle(cornerRadius: 11, style: .continuous)
        return VStack(spacing: 0) {
            ScrollViewReader { scroll in
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 2) {
                        masterSectionHeader(L10n.string("settings.tools.configured"))
                        if model.drafts.isEmpty {
                            Text(L10n.string("settings.tools.empty"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(.tertiary)
                                .padding(.horizontal, 9)
                                .padding(.vertical, 6)
                        } else {
                            ForEach(model.drafts) { draft in
                                masterToolRow(draft).id(draft.id)
                            }
                        }

                        Rectangle()
                            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                            .frame(height: hairline)
                            .padding(.horizontal, 4)
                            .padding(.vertical, 8)

                        masterSectionHeader(L10n.string("settings.tools.discovered"))
                        if model.isScanningDiscovered && model.unconfiguredDiscoveredAgents.isEmpty {
                            HStack(spacing: 6) {
                                ProgressView().controlSize(.mini)
                                Text(L10n.string("settings.tools.scanning"))
                                    .font(.system(size: 11.5))
                                    .foregroundStyle(.tertiary)
                            }
                            .padding(.horizontal, 9)
                            .padding(.vertical, 6)
                        } else if model.unconfiguredDiscoveredAgents.isEmpty {
                            Text(L10n.string("settings.tools.discovered_empty"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(.tertiary)
                                .padding(.horizontal, 9)
                                .padding(.vertical, 6)
                        } else {
                            ForEach(model.unconfiguredDiscoveredAgents, id: \.id) { agent in
                                discoveredToolRow(agent)
                            }
                        }
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 10)
                }
                .scrollEdgeEffectStyle(.soft, for: .vertical)
                .onChange(of: model.selectedDraftId, initial: true) {
                    if let id = model.selectedDraftId { scroll.scrollTo(id) }
                }
            }

            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: hairline)

            masterBottomBar
        }
        .background(shape.fill(cardFill))
        .clipShape(shape)
        .overlay(shape.strokeBorder(cardBorder, lineWidth: hairline))
    }

    private func masterSectionHeader(_ title: String) -> some View {
        Text(title)
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(.tertiary)
            .padding(.horizontal, 8)
            .padding(.top, 4)
            .padding(.bottom, 3)
    }

    private func masterToolRow(_ draft: EngineDraftItem) -> some View {
        let selected = model.selectedDraftId == draft.id
        let hasIssue = SettingsValidation.hasIdConflict(for: draft.id, in: model.drafts)
            || draft.program.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty

        return SettingsHoverRowButton(
            selected: selected,
            cornerRadius: ChromeMetrics.rowRadius,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            action: { model.selectDraft(draft.id) }
        ) {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(draft.displayId)
                        .font(.system(size: 12.5, weight: selected ? .semibold : .medium))
                        .foregroundStyle(selected ? Color.accentColor : .primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Text(draft.subtitle)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(selected ? Color.accentColor.opacity(0.76) : .secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 4)
                if hasIssue {
                    Image(systemName: "exclamationmark.circle")
                        .font(.system(size: 11.5))
                        .foregroundStyle(ChromePalette.amber(dark: dark))
                }
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityLabel(draft.displayId)
    }

    private func discoveredToolRow(_ agent: DiscoveredAgentInfo) -> some View {
        SettingsHoverRowButton(
            selected: false,
            cornerRadius: ChromeMetrics.rowRadius,
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency,
            action: { _ = model.addDiscoveredAgent(agent) }
        ) {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 1.5) {
                    Text(agent.displayName)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Text(agent.command)
                        .font(.system(size: 10.5, design: .monospaced))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 4)
                Text(L10n.string("settings.tools.add"))
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.accentColor)
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 6)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .help(agent.resolvedPath)
        .accessibilityLabel(L10n.format("settings.tools.add_named", agent.displayName))
    }

    @ViewBuilder
    private func addToolMenuItems() -> some View {
        ForEach(model.protocolPresets, id: \.id) { preset in
            Button(preset.displayName) {
                _ = model.addPresetTool(preset)
            }
        }
        if !model.protocolPresets.isEmpty {
            Divider()
        }
        Button(L10n.string("settings.tools.add_custom_menu")) {
            _ = model.addCustomTool()
        }
    }

    private var masterBottomBar: some View {
        HStack(spacing: 4) {
            Menu {
                addToolMenuItems()
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.secondary)
                    .frame(width: 24, height: 24)
                    .contentShape(Rectangle())
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(L10n.string("settings.tools.add_tool"))
            .accessibilityLabel(L10n.string("settings.tools.add_tool"))
            .accessibilityIdentifier("settings-tools-add-menu")

            SettingsHoverIconButton(
                icon: "minus",
                title: L10n.string("settings.tools.remove"),
                size: 24,
                iconSize: 12,
                disabled: model.selectedDraftId == nil,
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency
            ) {
                model.deleteSelectedTool()
            }

            Spacer(minLength: 4)

            if model.isScanningDiscovered {
                ProgressView()
                    .controlSize(.mini)
                    .frame(width: 24, height: 24)
            } else {
                SettingsHoverIconButton(
                    icon: "arrow.clockwise",
                    title: L10n.string("settings.tools.rescan"),
                    size: 24,
                    iconSize: 11.5,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ) {
                    model.rescanDiscoveredAgents()
                }
            }
        }
        .padding(.horizontal, 8)
        .frame(height: 34)
    }

    @ViewBuilder
    private var detailPane: some View {
        if let draft = model.selectedDraft {
            ScrollViewReader { scroll in
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 12) {
                        Text(draft.displayId)
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(.primary)
                            .padding(.horizontal, 2)

                        toolCoreFormCard(draft)
                        toolConnectionCard(draft)
                        toolCatalogCard(draft)
                        let references = model.profilesReferencingTool(draft.id)
                        if !references.isEmpty {
                            VStack(alignment: .leading, spacing: 4) {
                                Text(L10n.string("settings.tool.route_references"))
                                    .font(.system(size: 11, weight: .medium))
                                    .foregroundStyle(.secondary)
                                Text(references.formatted(.list(type: .and)))
                                    .font(.system(size: 11.5, design: .monospaced))
                            }
                            .padding(.horizontal, 2)
                        }
                        toolAdvancedCard(draft).id("tool-advanced")
                    }
                    .padding(.vertical, 16)
                }
                .scrollEdgeEffectStyle(.soft, for: .vertical)
                .onChange(of: model.errorMessage, initial: true) {
                    if model.errorMessage != nil, model.advancedExpanded {
                        scroll.scrollTo("tool-advanced", anchor: .top)
                    }
                }
            }
        } else {
            VStack(spacing: 10) {
                Image(systemName: "wrench.and.screwdriver")
                    .font(.system(size: 24, weight: .light))
                    .foregroundStyle(.tertiary)
                Text(L10n.string("settings.tools.empty"))
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(.secondary)
                Menu {
                    addToolMenuItems()
                } label: {
                    Label(L10n.string("settings.tools.add_tool"), systemImage: "plus")
                }
                .controlSize(.small)
                .fixedSize()
                .accessibilityIdentifier("settings-tools-empty-add-menu")
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func toolCoreFormCard(_ draft: EngineDraftItem) -> some View {
        let idBinding = Binding<String>(
            get: { model.selectedDraft?.engineId ?? "" },
            set: { val in model.updateSelectedDraft { $0.engineId = val } }
        )
        let protocolBinding = Binding<ProtocolKindInfo>(
            get: { model.selectedDraft?.protocolKind ?? .acp },
            set: { val in model.updateSelectedDraft { $0.protocolKind = val } }
        )
        let permissionBinding = Binding<PermissionPickerChoice>(
            get: { PermissionPickerChoice(from: model.selectedDraft?.permissionMode) },
            set: { choice in model.updateSelectedDraft { $0.permissionMode = choice.mode } }
        )
        let programBinding = Binding<String>(
            get: { model.selectedDraft?.program ?? "" },
            set: { val in model.updateSelectedDraft { $0.program = val } }
        )
        let argsBinding = Binding<String>(
            get: { model.selectedDraft?.argsText ?? "" },
            set: { val in model.updateSelectedDraft { $0.argsText = val } }
        )

        return VStack(spacing: 0) {
            formRow(label: L10n.string("settings.tool.id"), alignTop: model.selectedDraftIdError != nil) {
                VStack(alignment: .leading, spacing: 4) {
                    TextField("", text: idBinding, prompt: Text(L10n.string("settings.tool.id_placeholder")))
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 12, design: .monospaced))
                        .accessibilityLabel(L10n.string("settings.tool.id"))
                    if let idError = model.selectedDraftIdError {
                        Text(idError)
                            .font(.system(size: 11))
                            .foregroundStyle(ChromePalette.danger(dark: dark))
                    }
                }
            }

            cardRowDivider

            formRow(label: L10n.string("settings.tool.protocol")) {
                Picker(L10n.string("settings.tool.protocol"), selection: protocolBinding) {
                    Text(L10n.string("settings.protocol.acp")).tag(ProtocolKindInfo.acp)
                    Text(L10n.string("settings.protocol.codex")).tag(ProtocolKindInfo.codex)
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .fixedSize()
                .accessibilityLabel(L10n.string("settings.tool.protocol"))
            }

            cardRowDivider

            formRow(label: L10n.string("settings.tool.permission")) {
                Picker(L10n.string("settings.tool.permission"), selection: permissionBinding) {
                    ForEach(PermissionPickerChoice.availableChoices(for: draft.protocolKind), id: \.self) { choice in
                        Text(choice.localizedLabel).tag(choice)
                    }
                }
                .labelsHidden()
                .accessibilityLabel(L10n.string("settings.tool.permission"))
            }

            cardRowDivider

            formRow(label: L10n.string("settings.tool.command"), alignTop: true) {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        TextField("", text: programBinding, prompt: Text(L10n.string("settings.tool.command_placeholder")))
                            .textFieldStyle(.roundedBorder)
                            .font(.system(size: 12, design: .monospaced))
                            .accessibilityLabel(L10n.string("settings.tool.command"))
                        Button(L10n.string("settings.tool.browse")) {
                            chooseExecutableCommand()
                        }
                        .controlSize(.regular)
                    }
                    commandProbeView
                }
            }

            cardRowDivider

            formRow(label: L10n.string("settings.tool.args"), alignTop: model.selectedDraftArgsError != nil) {
                VStack(alignment: .leading, spacing: 4) {
                    TextField(
                        "",
                        text: argsBinding,
                        prompt: Text(L10n.string("settings.tool.args_placeholder"))
                    )
                    .textFieldStyle(.roundedBorder)
                    .font(.system(size: 12, design: .monospaced))
                    .accessibilityLabel(L10n.string("settings.tool.args"))
                    if let argsError = model.selectedDraftArgsError {
                        Text(argsError)
                            .font(.system(size: 11))
                            .foregroundStyle(ChromePalette.danger(dark: dark))
                    }
                }
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .fill(cardFill)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .strokeBorder(cardBorder, lineWidth: hairline)
        )
    }

    @ViewBuilder
    private var commandProbeView: some View {
        switch model.commandProbeState {
        case .idle, .empty:
            EmptyView()
        case .probing:
            HStack(spacing: 5) {
                ProgressView().controlSize(.mini)
                Text(L10n.string("settings.probe.checking"))
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
            }
        case let .found(path):
            HStack(spacing: 5) {
                Image(systemName: "checkmark.circle.fill")
                    .font(.system(size: 11))
                    .foregroundStyle(ChromePalette.success(dark: dark))
                Text(path)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .help(path)
            .accessibilityIdentifier("settings-probe-found")
        case .notFound:
            HStack(spacing: 5) {
                Image(systemName: "exclamationmark.triangle")
                    .font(.system(size: 11))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
                Text(L10n.string("settings.probe.not_found"))
                    .font(.system(size: 11))
                    .foregroundStyle(ChromePalette.amber(dark: dark))
            }
            .accessibilityIdentifier("settings-probe-not-found")
        }
    }

    private func toolConnectionCard(_ draft: EngineDraftItem) -> some View {
        let state = model.connectionProbeState(for: draft.id)
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)

        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(L10n.string("settings.tool.connection.title"))
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(.primary)
                    if case .probing = state {
                        HStack(spacing: 5) {
                            ProgressView()
                                .controlSize(.mini)
                            Text(L10n.string("settings.tool.connection.probing"))
                                .font(.system(size: 11))
                                .foregroundStyle(.secondary)
                        }
                    } else if case .idle = state {
                        Text(L10n.string("settings.tool.connection.idle_hint"))
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                if case .probing = state {
                    Button(L10n.string("action.cancel")) {
                        model.cancelToolConnectionTest(for: draft.id)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityIdentifier("settings-tool-connection-cancel")
                } else {
                    Button(L10n.string("settings.tool.connection.test")) {
                        model.testToolConnection(for: draft.id)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .accessibilityIdentifier("settings-tool-connection-test")
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)

            switch state {
            case .idle, .probing:
                EmptyView()
            case let .succeeded(info):
                cardRowDivider
                let caps = Self.connectionCapabilityLabels(for: info.capabilities)
                HStack(spacing: 8) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 12))
                        .foregroundStyle(ChromePalette.success(dark: dark))
                    Text(Self.connectionServerDisplayText(for: info))
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    if !caps.isEmpty {
                        HStack(spacing: 5) {
                            ForEach(caps, id: \.self) { label in
                                Text(label)
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(.secondary)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 1.5)
                                    .background(
                                        Capsule().fill(
                                            ChromePalette.badgeFill(
                                                dark: dark,
                                                increasedContrast: increasedContrast,
                                                reduceTransparency: reduceTransparency
                                            )
                                        )
                                    )
                            }
                        }
                    }
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .accessibilityIdentifier("settings-tool-connection-succeeded")
            case let .failed(message):
                cardRowDivider
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(ChromePalette.amber(dark: dark))
                    Text(message)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(ChromePalette.amber(dark: dark).opacity(dark ? 0.12 : 0.07))
                .accessibilityIdentifier("settings-tool-connection-failed")
            }
        }
        .background(shape.fill(cardFill))
        .clipShape(shape)
        .overlay(shape.strokeBorder(cardBorder, lineWidth: hairline))
        .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
    }

    static func connectionServerDisplayText(for info: ProtocolProbeInfo) -> String {
        let baseName = [info.serverTitle, info.serverName]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
            ?? (info.protocol == .codex
                ? L10n.string("settings.protocol.codex")
                : L10n.string("settings.protocol.acp"))
        if let version = info.serverVersion?.trimmingCharacters(in: .whitespacesAndNewlines),
           !version.isEmpty {
            return "\(baseName) \(version)"
        }
        return baseName
    }

    static func connectionCapabilityLabels(for capabilities: CapabilitiesInfo) -> [String] {
        var labels: [String] = []
        if capabilities.loadSession || capabilities.resumeSession {
            labels.append(L10n.string("settings.tool.connection.cap_resume"))
        }
        if capabilities.mcpStdio {
            labels.append(L10n.string("settings.tool.connection.cap_mcp"))
        }
        if capabilities.interactiveApproval {
            labels.append(L10n.string("settings.tool.connection.cap_approval"))
        }
        if capabilities.readOnly {
            labels.append(L10n.string("settings.tool.connection.cap_read_only"))
        }
        return labels
    }

    private func toolCatalogCard(_ draft: EngineDraftItem) -> some View {
        let engineKey = draft.engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        let entry = model.catalogEntry(forEngineId: engineKey)
        let expanded = model.isCatalogExpanded(forEngineId: engineKey)
        let isProbing = model.isProbingCatalog(forEngineId: engineKey)
        let probeError = model.catalogError(forEngineId: engineKey)
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)

        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Button {
                    withAnimation(.easeInOut(duration: 0.14)) {
                        model.toggleCatalogExpanded(forEngineId: engineKey)
                    }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .frame(width: 10)
                        Text(L10n.string("settings.tool.catalog.title"))
                            .font(.system(size: 12.5, weight: .medium))
                            .foregroundStyle(.primary)
                        Text(catalogSummaryText(for: entry))
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                        Spacer(minLength: 4)
                    }
                    .padding(.vertical, 10)
                    .padding(.leading, 14)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .onHover { catalogHeaderHovered = $0 }
                .accessibilityIdentifier("settings-tool-catalog-toggle")

                if isProbing {
                    Button {} label: {
                        HStack(spacing: 5) {
                            ProgressView()
                                .controlSize(.mini)
                            Text(L10n.string("settings.tool.catalog.probing"))
                        }
                        .font(.system(size: 11.5, weight: .medium))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(true)
                    .padding(.trailing, 12)
                    .accessibilityIdentifier("settings-tool-catalog-probe")
                } else {
                    Button(L10n.string("settings.tool.catalog.probe")) {
                        model.probeCatalog(forEngineId: engineKey)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(engineKey.isEmpty)
                    .padding(.trailing, 12)
                    .accessibilityIdentifier("settings-tool-catalog-probe")
                }
            }
            .background(
                catalogHeaderHovered
                    ? ChromePalette.rowHover(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    )
                    : .clear
            )

            if let probeError {
                cardRowDivider
                HStack(spacing: 6) {
                    Image(systemName: "exclamationmark.triangle")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(ChromePalette.amber(dark: dark))
                    Text(probeError)
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button {
                        model.dismissCatalogError(forEngineId: engineKey)
                    } label: {
                        Image(systemName: "xmark")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .frame(width: 18, height: 18)
                    }
                    .buttonStyle(.plain)
                    .help(L10n.string("action.dismiss"))
                    .accessibilityLabel(L10n.string("action.dismiss"))
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(ChromePalette.amber(dark: dark).opacity(dark ? 0.12 : 0.07))
                .accessibilityIdentifier("settings-tool-catalog-error")
            }

            if expanded {
                cardRowDivider
                if let entry, !entry.models.isEmpty {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(entry.models.enumerated()), id: \.element.id) { idx, option in
                            if idx > 0 {
                                cardRowDivider
                            }
                            let levels = option.thoughtLevels.isEmpty ? entry.thoughtLevels : option.thoughtLevels
                            catalogModelRow(option, thoughtLevels: levels)
                        }
                    }
                    .accessibilityIdentifier("settings-tool-catalog-list")
                } else {
                    Text(L10n.string("settings.tool.catalog.empty_hint"))
                        .font(.system(size: 11.5))
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 10)
                        .accessibilityIdentifier("settings-tool-catalog-empty")
                }
            }
        }
        .background(shape.fill(cardFill))
        .clipShape(shape)
        .overlay(shape.strokeBorder(cardBorder, lineWidth: hairline))
        .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
    }

    private func catalogSummaryText(for entry: EngineCatalogEntryInfo?) -> String {
        guard let entry else {
            return L10n.string("settings.tool.catalog.not_cached")
        }
        let count = Int64(entry.models.count)
        if entry.updatedAtMs > 0 {
            let relative = SidebarProjection.formatRelativeHistoryTime(updatedAtMs: entry.updatedAtMs)
            return L10n.format("settings.tool.catalog.summary", count, relative)
        }
        return L10n.format("settings.tool.catalog.model_count", count)
    }

    private func catalogModelRow(
        _ option: ModelOptionInfo,
        thoughtLevels: [ThoughtLevelOptionInfo]
    ) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                Text(option.name.isEmpty ? option.id : option.name)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.primary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                if !option.name.isEmpty && option.name != option.id {
                    Text(option.id)
                        .font(.system(size: 11, design: .monospaced))
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
                Spacer(minLength: 4)
            }
            if !thoughtLevels.isEmpty {
                HStack(spacing: 5) {
                    ForEach(thoughtLevels, id: \.id) { level in
                        let isDefault = option.defaultThoughtLevelId == level.id
                        Text(level.name.isEmpty ? level.id : level.name)
                            .font(.system(size: 10, weight: isDefault ? .semibold : .medium))
                            .foregroundStyle(isDefault ? Color.accentColor : .secondary)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(
                                Capsule().fill(
                                    isDefault
                                        ? Color.accentColor.opacity(increasedContrast ? 0.22 : 0.13)
                                        : ChromePalette.badgeFill(
                                            dark: dark,
                                            increasedContrast: increasedContrast,
                                            reduceTransparency: reduceTransparency
                                        )
                                )
                            )
                            .help(level.id)
                    }
                    Spacer(minLength: 0)
                }
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
    }

    private func toolAdvancedCard(_ draft: EngineDraftItem) -> some View {
        let envUnsetBinding = Binding<String>(
            get: { model.drafts.first(where: { $0.id == draft.id })?.envUnsetText ?? "" },
            set: { val in
                guard model.selectedDraftId == draft.id else { return }
                model.updateSelectedDraft { $0.envUnsetText = val }
            }
        )
        let protoROBinding = Binding<String>(
            get: { model.selectedDraft?.protocolReadOnlyArgsText ?? "" },
            set: { val in model.updateSelectedDraft { $0.protocolReadOnlyArgsText = val } }
        )
        let legacyROBinding = Binding<String>(
            get: { model.selectedDraft?.readOnlyArgsText ?? "" },
            set: { val in model.updateSelectedDraft { $0.readOnlyArgsText = val } }
        )

        return VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeInOut(duration: 0.14)) {
                    model.advancedExpanded.toggle()
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: model.advancedExpanded ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(.tertiary)
                        .frame(width: 10)
                    Text(L10n.string("settings.tool.advanced"))
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(.primary)
                    Spacer()
                    if !draft.envEntries.isEmpty {
                        Text(L10n.format("settings.tool.env_count", Int64(draft.envEntries.count)))
                            .font(.system(size: 11))
                            .foregroundStyle(.tertiary)
                    }
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(
                    advancedHeaderHovered
                        ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                        : .clear
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .onHover { advancedHeaderHovered = $0 }

            if model.advancedExpanded {
                cardRowDivider

                VStack(alignment: .leading, spacing: 10) {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text(L10n.string("settings.tool.env_add"))
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(.secondary)
                            Spacer()
                            Button(L10n.string("settings.tool.env_add_row")) {
                                model.addEnvEntryToSelected()
                            }
                            .buttonStyle(.borderless)
                            .font(.system(size: 11.5, weight: .medium))
                            .foregroundStyle(Color.accentColor)
                        }

                        if draft.envEntries.isEmpty {
                            Text(L10n.string("settings.tool.env_empty"))
                                .font(.system(size: 11.5))
                                .foregroundStyle(.tertiary)
                        } else {
                            ForEach(draft.envEntries) { entry in
                                HStack(spacing: 6) {
                                    TextField(
                                        "",
                                        text: Binding(
                                            get: {
                                                model.selectedDraft?.envEntries.first(where: { $0.id == entry.id })?.key ?? ""
                                            },
                                            set: { newKey in
                                                model.updateSelectedDraft { item in
                                                    if let idx = item.envEntries.firstIndex(where: { $0.id == entry.id }) {
                                                        item.envEntries[idx].key = newKey
                                                    }
                                                }
                                            }
                                        ),
                                        prompt: Text(L10n.string("settings.tool.env_key_placeholder"))
                                    )
                                    .textFieldStyle(.roundedBorder)
                                    .font(.system(size: 11.5, design: .monospaced))
                                    .frame(width: 150)

                                    TextField(
                                        "",
                                        text: Binding(
                                            get: {
                                                model.selectedDraft?.envEntries.first(where: { $0.id == entry.id })?.value ?? ""
                                            },
                                            set: { newVal in
                                                model.updateSelectedDraft { item in
                                                    if let idx = item.envEntries.firstIndex(where: { $0.id == entry.id }) {
                                                        item.envEntries[idx].value = newVal
                                                    }
                                                }
                                            }
                                        ),
                                        prompt: Text(L10n.string("settings.tool.env_value_placeholder"))
                                    )
                                    .textFieldStyle(.roundedBorder)
                                    .font(.system(size: 11.5, design: .monospaced))

                                    Button {
                                        model.removeEnvEntryFromSelected(entryId: entry.id)
                                    } label: {
                                        Image(systemName: "minus.circle")
                                            .font(.system(size: 12))
                                            .foregroundStyle(.secondary)
                                    }
                                    .buttonStyle(.plain)
                                    .help(L10n.string("settings.tools.remove"))
                                    .accessibilityLabel(L10n.string("settings.tools.remove"))
                                }
                            }
                        }
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text(L10n.string("settings.tool.env_unset"))
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(.secondary)
                        PlainMonospacedEditor(
                            text: envUnsetBinding,
                            accessibilityLabel: L10n.string("settings.tool.env_unset")
                        )
                        .id(draft.id)
                        .frame(height: 62)
                        .background(
                            RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                .fill(ChromePalette.canvasBackground(dark: dark))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                                .strokeBorder(cardBorder, lineWidth: hairline)
                        )
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text(L10n.string("settings.tool.protocol_readonly_args"))
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(.secondary)
                        TextField(
                            "",
                            text: protoROBinding,
                            prompt: Text(L10n.string("settings.tool.args_placeholder"))
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11.5, design: .monospaced))
                    }

                    VStack(alignment: .leading, spacing: 5) {
                        Text(L10n.string("settings.tool.readonly_args"))
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(.secondary)
                        TextField(
                            "",
                            text: legacyROBinding,
                            prompt: Text(L10n.string("settings.tool.args_placeholder"))
                        )
                        .textFieldStyle(.roundedBorder)
                        .font(.system(size: 11.5, design: .monospaced))
                    }

                    if let roErr = model.selectedDraftReadOnlyArgsError {
                        Text(roErr)
                            .font(.system(size: 11))
                            .foregroundStyle(ChromePalette.danger(dark: dark))
                    }
                }
                .padding(14)
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .fill(cardFill)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 11, style: .continuous)
                .strokeBorder(cardBorder, lineWidth: hairline)
        )
    }

    // MARK: - Helpers

    private func sectionCard<Content: View>(title: String, @ViewBuilder content: () -> Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
        return VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 4)

            content()
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(shape.fill(cardFill))
                .clipShape(shape)
                .overlay(shape.strokeBorder(cardBorder, lineWidth: hairline))
                .shadow(color: Color.black.opacity(dark ? 0 : 0.03), radius: 1.5, x: 0, y: 0.5)
        }
    }

    private func formRow<Content: View>(
        label: String,
        alignTop: Bool = false,
        @ViewBuilder content: () -> Content
    ) -> some View {
        HStack(alignment: alignTop ? .top : .center, spacing: 12) {
            Text(label)
                .font(.system(size: 12.5, weight: .regular))
                .foregroundStyle(.primary)
                .frame(width: 108, alignment: .leading)
                .padding(.top, alignTop ? 4 : 0)
            content()
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
    }

    private var cardRowDivider: some View {
        Rectangle()
            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
            .frame(height: hairline)
            .padding(.leading, 14)
    }

    private func chooseWorkspaceDirectory(initialPath: String, onSelected: (String) -> Void) {
        let panel = NSOpenPanel()
        panel.title = L10n.string("settings.workspace.browse_title")
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        let trimmed = initialPath.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
            let expanded = LaunchOptions.expandTilde(trimmed, homeDir: model.homeDir)
            if FileManager.default.fileExists(atPath: expanded) {
                panel.directoryURL = URL(fileURLWithPath: expanded, isDirectory: true)
            }
        }
        if panel.runModal() == .OK, let url = panel.url {
            onSelected(url.path)
        }
    }

    private func chooseExecutableCommand() {
        let panel = NSOpenPanel()
        panel.title = L10n.string("settings.tool.browse_title")
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            model.updateSelectedDraft { $0.program = url.path }
        }
    }
}

public enum PermissionPickerChoice: String, Hashable, Sendable {
    case interactive
    case autoApprove

    public init(from mode: PermissionModeInfo?) {
        switch mode {
        case nil, .interactive: self = .interactive
        case .autoApprove: self = .autoApprove
        }
    }

    public var mode: PermissionModeInfo {
        switch self {
        case .interactive: return .interactive
        case .autoApprove: return .autoApprove
        }
    }

    public var localizedLabel: String {
        switch self {
        case .interactive: return L10n.string("settings.tool.ask_each_time")
        case .autoApprove: return L10n.string("permission.auto")
        }
    }

    public static func availableChoices(for _: ProtocolKindInfo) -> [PermissionPickerChoice] {
        [.interactive, .autoApprove]
    }
}

private struct SettingsNavTabRow: View {
    let title: String
    let icon: String
    let selected: Bool
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let accessibilityIdentifier: String
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
        let fill: Color = {
            if selected {
                return Color.accentColor.opacity(increasedContrast ? 0.24 : (dark ? 0.20 : 0.13))
            }
            if hovered {
                return ChromePalette.rowHover(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
            }
            return .clear
        }()

        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.system(size: 13, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? Color.accentColor : Color.primary)
                .frame(maxWidth: .infinity, minHeight: ChromeMetrics.sidebarRowHeight, alignment: .leading)
                .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
                .background(shape.fill(fill))
                .overlay {
                    if selected && (increasedContrast || reduceTransparency) {
                        shape.strokeBorder(Color.accentColor.opacity(0.65), lineWidth: 1.0)
                    }
                }
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovered = $0 }
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityIdentifier(accessibilityIdentifier)
    }
}

private struct SettingsHoverRowButton<Content: View>: View {
    let selected: Bool
    let cornerRadius: CGFloat
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let action: () -> Void
    @ViewBuilder let content: () -> Content
    @State private var hovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        let fill: Color = {
            if selected {
                return ChromePalette.rowSelected(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
            }
            if hovered {
                return ChromePalette.rowHover(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                )
            }
            return .clear
        }()

        Button(action: action) {
            content()
                .background(shape.fill(fill))
                .overlay {
                    if selected && (increasedContrast || reduceTransparency) {
                        shape.strokeBorder(
                            ChromePalette.selectionBorder(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ),
                            lineWidth: 1.0
                        )
                    }
                }
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .focusEffectDisabled()
        .onHover { hovered = $0 }
    }
}

private struct SettingsHoverIconButton: View {
    let icon: String
    let title: String
    var size: CGFloat = 26
    var iconSize: CGFloat = 13
    var disabled: Bool = false
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: iconSize, weight: .medium))
                .foregroundStyle(disabled ? .tertiary : (hovered ? .primary : .secondary))
                .frame(width: size, height: size)
                .background(
                    shape.fill(
                        hovered && !disabled
                            ? ChromePalette.rowHover(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            )
                            : .clear
                    )
                )
                .contentShape(shape)
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .help(title)
        .accessibilityLabel(title)
    }
}
