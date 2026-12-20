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

private extension SettingsTab {
    var title: String {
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

/// Native macOS Master-Detail Settings window replacing the earlier placeholder sheet.
public struct SettingsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Bindable var model: SettingsStore
    let autoLoad: Bool
    let onCancel: () -> Void
    let onSaved: (HostChoicesInfo, [String]?) -> Void

    public init(
        model: SettingsStore,
        autoLoad: Bool = true,
        onCancel: @escaping () -> Void,
        onSaved: @escaping (HostChoicesInfo, [String]?) -> Void
    ) {
        self.model = model
        self.autoLoad = autoLoad
        self.onCancel = onCancel
        self.onSaved = onSaved
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased }
    private var hairline: CGFloat { ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast) }

    private var cardFill: Color {
        dark
            ? Color.white.opacity(increasedContrast ? 0.08 : 0.045)
            : Color.black.opacity(increasedContrast ? 0.045 : 0.024)
    }

    private var cardBorder: Color {
        ChromePalette.codeBorder(dark: dark, increasedContrast: increasedContrast)
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                navigation
                Divider()
                VStack(spacing: 0) {
                    Text(model.activeTab.title)
                        .font(.system(size: 19, weight: .semibold))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 18)
                        .padding(.vertical, 13)
                        .accessibilityAddTraits(.isHeader)
                    Divider()
                    content
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .disabled(model.isSaving)
                }
            }
            Divider()
            footerBar
        }
        .frame(width: 854, height: 568)
        .background(ChromeFocusGuardAnchor(mode: .sheet, sweepTrigger: model.activeTab))
        .task {
            if autoLoad {
                await model.load()
            }
        }
        .onDisappear {
            model.teardown()
        }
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

    private var navigation: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(L10n.string("sidebar.settings"))
                .font(.system(size: 13, weight: .semibold))
                .padding(.horizontal, 9)
                .padding(.bottom, 10)
            ForEach(SettingsTab.allCases) { tab in
                Button {
                    model.activeTab = tab
                } label: {
                    Label(tab.title, systemImage: tab.icon)
                        .font(.system(size: 12.5, weight: model.activeTab == tab ? .semibold : .regular))
                        .frame(maxWidth: .infinity, minHeight: 31, alignment: .leading)
                        .padding(.horizontal, 9)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(model.activeTab == tab ? Color.accentColor : Color.primary)
                .background {
                    if model.activeTab == tab {
                        RoundedRectangle(cornerRadius: 8)
                            .fill(Color.accentColor.opacity(increasedContrast ? 0.23 : 0.12))
                    }
                }
                .accessibilityAddTraits(model.activeTab == tab ? .isSelected : [])
                .accessibilityIdentifier("settings-navigation-\(tab.rawValue)")
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 9)
        .padding(.top, 17)
        .frame(width: 140)
        .background {
            if increasedContrast || reduceTransparency {
                Color(nsColor: .windowBackgroundColor)
            } else {
                Rectangle().fill(.regularMaterial)
            }
        }
        .overlay(alignment: .trailing) {
            if increasedContrast {
                Rectangle().fill(cardBorder).frame(width: 1)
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
            .background(cardFill, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(cardBorder, lineWidth: hairline))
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
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 13, weight: .medium))
                .frame(width: 28, height: 26)
                .contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .help(title)
        .accessibilityLabel(title)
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
                .onChange(of: model.selectedProfileId, initial: true) {
                    if let id = model.selectedProfileId { scroll.scrollTo(id) }
                }
            }
            .frame(width: 174)
            .frame(maxHeight: .infinity)
            .background(cardFill, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(cardBorder, lineWidth: hairline))

            ScrollView {
                if let index = model.selectedProfileIndex {
                    routeDetail($model.profiles[index])
                        .id(model.profiles[index].id)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(16)
    }

    private func routeProfileRow(_ profile: RouteProfileDraft) -> some View {
        let selected = model.selectedProfileId == profile.id
        return Button {
            model.selectedProfileId = profile.id
        } label: {
            HStack(spacing: 6) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(profile.name)
                        .font(.system(size: 12, weight: selected ? .semibold : .medium, design: .monospaced))
                        .lineLimit(1)
                    if let description = profile.description {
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
            .padding(.horizontal, 7)
            .padding(.vertical, 5)
            .frame(minHeight: 32)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .background(Color.accentColor.opacity(selected ? 0.15 : 0), in: RoundedRectangle(cornerRadius: 7))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private func routeDetail(_ profile: Binding<RouteProfileDraft>) -> some View {
        let current = profile.wrappedValue
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 6) {
                if current.isBuiltIn {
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

            if !current.isBuiltIn {
                Text(L10n.string("settings.route.custom_hint"))
                    .font(.system(size: 11))
                    .foregroundStyle(.secondary)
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
                        Text(L10n.string("settings.tab.tools")).frame(width: 100, alignment: .leading)
                        Text(L10n.string("new_session.model")).frame(maxWidth: .infinity, alignment: .leading)
                        Text(L10n.string("settings.route.thought")).frame(width: 94, alignment: .leading)
                        Color.clear.frame(width: 96, height: 1).accessibilityHidden(true)
                    }
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(.secondary)
                    .padding(8)
                    ForEach(profile.candidates) { candidate in
                        Divider()
                        routeCandidateRow(candidate, in: current)
                    }
                }
                .background(cardFill, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(cardBorder, lineWidth: hairline))
            }
            Text(L10n.string("settings.route.order_hint"))
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
        }
        .padding(.vertical, 2)
    }

    private func routeCandidateRow(_ candidate: Binding<RouteCandidateDraft>, in profile: RouteProfileDraft) -> some View {
        let id = candidate.wrappedValue.id
        return HStack(spacing: 6) {
            Picker(L10n.string("new_session.engine"), selection: candidate.toolId) {
                if candidate.wrappedValue.toolId == nil {
                    Text(L10n.string("new_session.no_tools")).tag(nil as UUID?)
                }
                ForEach(model.drafts) { engine in Text(engine.displayId).tag(Optional(engine.id)) }
            }
            .labelsHidden()
            .frame(width: 100)
            TextField(
                L10n.string("new_session.model"),
                text: candidate.model,
                prompt: Text(L10n.string("settings.route.default_value"))
            )
            TextField(
                L10n.string("settings.route.thought"),
                text: candidate.thoughtLevel,
                prompt: Text(L10n.string("settings.route.default_value"))
            )
            .frame(width: 94)
            iconButton("chevron.up", title: L10n.string("settings.route.move_up")) {
                model.moveCandidate(id, in: profile.id, by: -1)
            }
            .disabled(id == profile.candidates.first?.id)
            iconButton("chevron.down", title: L10n.string("settings.route.move_down")) {
                model.moveCandidate(id, in: profile.id, by: 1)
            }
            .disabled(id == profile.candidates.last?.id)
            iconButton("minus.circle", title: L10n.string("settings.route.remove_candidate")) {
                model.deleteCandidate(id, from: profile.id)
            }
        }
        .textFieldStyle(.roundedBorder)
        .font(.system(size: 12, design: .monospaced))
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
    }

    // MARK: - Tools Tab (Master-Detail)

    private var toolsMasterDetailView: some View {
        HStack(alignment: .top, spacing: 14) {
            masterSidebar
                .frame(width: 182)
                .frame(maxHeight: .infinity)

            detailPane
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(16)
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

        return Button {
            model.selectDraft(draft.id)
        } label: {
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
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
                    .fill(selected ? ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(draft.displayId)
    }

    private func discoveredToolRow(_ agent: DiscoveredAgentInfo) -> some View {
        Button {
            _ = model.addDiscoveredAgent(agent)
        } label: {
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
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .help(agent.resolvedPath)
        .accessibilityLabel(L10n.format("settings.tools.add_named", agent.displayName))
    }

    private var masterBottomBar: some View {
        HStack(spacing: 4) {
            Button {
                _ = model.addCustomTool()
            } label: {
                Image(systemName: "plus")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(.secondary)
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(.plain)
            .help(L10n.string("settings.tools.add_custom"))
            .accessibilityLabel(L10n.string("settings.tools.add_custom"))

            Button {
                model.deleteSelectedTool()
            } label: {
                Image(systemName: "minus")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(model.selectedDraftId == nil ? .tertiary : .secondary)
                    .frame(width: 24, height: 24)
            }
            .buttonStyle(.plain)
            .disabled(model.selectedDraftId == nil)
            .help(L10n.string("settings.tools.remove"))
            .accessibilityLabel(L10n.string("settings.tools.remove"))

            Spacer(minLength: 4)

            if model.isScanningDiscovered {
                ProgressView()
                    .controlSize(.mini)
                    .frame(width: 24, height: 24)
            } else {
                Button {
                    model.rescanDiscoveredAgents()
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(.secondary)
                        .frame(width: 24, height: 24)
                }
                .buttonStyle(.plain)
                .help(L10n.string("settings.tools.rescan"))
                .accessibilityLabel(L10n.string("settings.tools.rescan"))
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
                }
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
                Button(L10n.string("settings.tools.add_custom")) {
                    _ = model.addCustomTool()
                }
                .controlSize(.small)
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
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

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
        VStack(alignment: .leading, spacing: 6) {
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 4)

            content()
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .fill(cardFill)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .strokeBorder(cardBorder, lineWidth: hairline)
                )
        }
    }

    private func formRow<Content: View>(
        label: String,
        alignTop: Bool = false,
        @ViewBuilder content: () -> Content
    ) -> some View {
        HStack(alignment: alignTop ? .top : .center, spacing: 12) {
            Text(label)
                .font(.system(size: 12.5))
                .foregroundStyle(.secondary)
                .frame(width: 92, alignment: .trailing)
                .padding(.top, alignTop ? 4 : 0)
            content()
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
    }

    private var cardRowDivider: some View {
        Rectangle()
            .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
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
