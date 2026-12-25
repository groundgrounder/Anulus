import AnulusCore
import SwiftUI

/// Unified Model + Thought Level Popover with live search filtering and provider disambiguation.
public struct ModelThoughtPopoverView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride

    let controls: SessionControlsInfo
    let onSelectModel: (String) -> Void
    let onSelectThoughtLevel: (String) -> Void

    @State private var searchQuery: String = ""
    @FocusState private var searchFocused: Bool

    public init(
        controls: SessionControlsInfo,
        onSelectModel: @escaping (String) -> Void,
        onSelectThoughtLevel: @escaping (String) -> Void
    ) {
        self.controls = controls
        self.onSelectModel = onSelectModel
        self.onSelectThoughtLevel = onSelectThoughtLevel
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }

    public nonisolated static func resolvedSurfaceFill(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool
    ) -> Color? {
        guard increasedContrast || reduceTransparency else { return nil }
        return ChromePalette.glassFallbackFill(
            dark: dark,
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )
    }

    public var body: some View {
        let filteredModels = ModelPickerLogic.buildItems(controls: controls, query: searchQuery)
        let showSearch = controls.models.count >= 2
        let hairline = ChromeMetrics.hairlineWidth(
            increasedContrast: increasedContrast,
            reduceTransparency: reduceTransparency
        )

        VStack(alignment: .leading, spacing: 6) {
            if showSearch {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 11, weight: .medium))
                        .foregroundStyle(.tertiary)
                    TextField(L10n.string("chat.model.search_placeholder"), text: $searchQuery)
                        .textFieldStyle(.plain)
                        .focusEffectDisabled()
                        .font(.system(size: 12))
                        .focused($searchFocused)
                        .accessibilityIdentifier("model-picker-search")
                    if !searchQuery.isEmpty {
                        Button {
                            searchQuery = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .font(.system(size: 11))
                                .foregroundStyle(.tertiary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(L10n.string("action.clear"))
                    }
                }
                .padding(.horizontal, 8)
                .frame(height: 28)
                .background(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .fill(ChromePalette.inputSlot(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                )
                .overlay(
                    RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                        .strokeBorder(
                            ChromePalette.hairline(
                                dark: dark,
                                increasedContrast: increasedContrast,
                                reduceTransparency: reduceTransparency
                            ),
                            lineWidth: hairline
                        )
                )
            }

            if !controls.models.isEmpty {
                sectionHeader(L10n.string("chat.model.section"))

                if filteredModels.isEmpty {
                    Text(L10n.string("chat.model.no_match"))
                        .font(.system(size: 11.5))
                        .foregroundStyle(.tertiary)
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 12)
                } else {
                    ScrollView(.vertical) {
                        LazyVStack(alignment: .leading, spacing: 1) {
                            ForEach(filteredModels) { item in
                                PopoverCheckRow(
                                    title: item.displayName,
                                    tag: item.providerTag,
                                    selected: item.isSelected,
                                    tooltip: item.id,
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                ) {
                                    onSelectModel(item.id)
                                }
                            }
                        }
                    }
                    .frame(maxHeight: 210)
                }
            }

            if !controls.thoughtLevels.isEmpty {
                if !controls.models.isEmpty {
                    Rectangle()
                        .fill(ChromePalette.hairline(
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ))
                        .frame(height: hairline)
                        .padding(.horizontal, 4)
                        .padding(.vertical, 2)
                }

                sectionHeader(L10n.string("chat.thought.section"))

                VStack(alignment: .leading, spacing: 1) {
                    ForEach(controls.thoughtLevels, id: \.id) { level in
                        let display = ModelPickerLogic.optionDisplay(name: level.name, id: level.id)
                        let selected = controls.currentThoughtLevelId == level.id
                        PopoverCheckRow(
                            title: display,
                            tag: nil,
                            selected: selected,
                            tooltip: level.description ?? display,
                            dark: dark,
                            increasedContrast: increasedContrast,
                            reduceTransparency: reduceTransparency
                        ) {
                            onSelectThoughtLevel(level.id)
                        }
                    }
                }
            }
        }
        .padding(8)
        .frame(width: 282)
        .background {
            if let fill = Self.resolvedSurfaceFill(
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency
            ) {
                fill.ignoresSafeArea()
            }
        }
        .onAppear {
            if controls.models.count >= 10 {
                searchFocused = true
            }
        }
    }

    private func sectionHeader(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 10.5, weight: .semibold))
            .foregroundStyle(.tertiary)
            .padding(.horizontal, 8)
            .padding(.top, 2)
    }
}

private struct PopoverCheckRow: View {
    let title: String
    let tag: String?
    let selected: Bool
    let tooltip: String
    var disabled: Bool = false
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let action: () -> Void

    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 7) {
                Image(systemName: "checkmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(Color.accentColor)
                    .frame(width: 12)
                    .opacity(selected ? 1 : 0)

                Text(title)
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(disabled ? .tertiary : .primary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 4)

                if let tag, !tag.isEmpty {
                    Text(tag)
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 1.5)
                        .background(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(ChromePalette.badgeFill(
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                ))
                        )
                        .fixedSize()
                }
            }
            .padding(.horizontal, 8)
            .frame(minHeight: 28)
            .background(
                RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous)
                    .fill(hovered && !disabled ? ChromePalette.rowHover(
                        dark: dark,
                        increasedContrast: increasedContrast,
                        reduceTransparency: reduceTransparency
                    ) : .clear)
            )
            .contentShape(RoundedRectangle(cornerRadius: ChromeMetrics.compactRadius, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .help(tooltip)
    }
}
