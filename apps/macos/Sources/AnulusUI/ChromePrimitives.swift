import AppKit
import Charts
import SwiftUI

/// Shared full-height Liquid Glass sidebar scroll shell used by Settings and Statistics windows.
struct GlassSidebarShell<Content: View>: View {
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 3, content: content)
                .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 12)
        }
        .scrollIndicators(.automatic)
        .scrollEdgeEffectStyle(.soft, for: .vertical)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background {
            if increasedContrast || reduceTransparency {
                ChromePalette.sidebarSurface(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency).ignoresSafeArea()
            }
        }
    }
}

/// Shared 8 pt continuous-corner neutral sidebar navigation row matching the primary workspace sidebar.
struct GlassSidebarNavRow: View {
    let title: String
    let icon: String
    let selected: Bool
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    let accessibilityIdentifier: String
    let action: () -> Void
    @State private var hovered = false

    nonisolated static let foregroundColor: Color = .primary

    nonisolated static func resolvedFill(
        selected: Bool, hovered: Bool, dark: Bool, increasedContrast: Bool, reduceTransparency: Bool
    ) -> Color {
        if selected { return ChromePalette.rowSelected(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) }
        return hovered ? ChromePalette.rowHover(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency) : .clear
    }

    nonisolated static func resolvedBorder(
        selected: Bool, dark: Bool, increasedContrast: Bool, reduceTransparency: Bool
    ) -> Color {
        guard selected && (increasedContrast || reduceTransparency) else { return .clear }
        return ChromePalette.selectionBorder(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
    }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
        let fill = Self.resolvedFill(selected: selected, hovered: hovered, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
        let border = Self.resolvedBorder(selected: selected, dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.system(size: 13, weight: selected ? .semibold : .regular))
                .foregroundStyle(Self.foregroundColor)
                .frame(maxWidth: .infinity, minHeight: ChromeMetrics.sidebarRowHeight, alignment: .leading)
                .padding(.horizontal, ChromeMetrics.sidebarRowHorizontalPadding)
                .background(shape.fill(fill))
                .overlay { if selected && (increasedContrast || reduceTransparency) { shape.strokeBorder(border, lineWidth: 1.0) } }
                .contentShape(shape)
        }
        .buttonStyle(.plain).focusEffectDisabled().onHover { hovered = $0 }
        .accessibilityAddTraits(selected ? .isSelected : []).accessibilityIdentifier(accessibilityIdentifier)
    }
}

/// Shared inline status banner supporting error/warning tones and card/bar layouts.
struct InlineStatusBanner<Actions: View>: View {
    enum Tone: Equatable, Sendable {
        case error, warning
        func tint(dark: Bool) -> Color { self == .error ? ChromePalette.danger(dark: dark) : ChromePalette.amber(dark: dark) }
    }
    enum Style: Equatable, Sendable { case card, bar }

    let tone: Tone
    let style: Style
    let message: String
    var symbolName = "exclamationmark.triangle"
    var horizontalPadding: CGFloat? = nil
    var verticalPadding: CGFloat = 8
    var dismissButtonSize: CGFloat = 22
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool
    var accessibilityIdentifier: String? = nil
    var onDismiss: (() -> Void)? = nil
    @ViewBuilder let actions: () -> Actions

    init(
        tone: Tone, style: Style, message: String, symbolName: String = "exclamationmark.triangle",
        horizontalPadding: CGFloat? = nil, verticalPadding: CGFloat = 8, dismissButtonSize: CGFloat = 22,
        dark: Bool, increasedContrast: Bool, reduceTransparency: Bool,
        accessibilityIdentifier: String? = nil, onDismiss: (() -> Void)? = nil,
        @ViewBuilder actions: @escaping () -> Actions
    ) {
        self.tone = tone; self.style = style; self.message = message; self.symbolName = symbolName
        self.horizontalPadding = horizontalPadding; self.verticalPadding = verticalPadding
        self.dismissButtonSize = dismissButtonSize; self.dark = dark
        self.increasedContrast = increasedContrast; self.reduceTransparency = reduceTransparency
        self.accessibilityIdentifier = accessibilityIdentifier; self.onDismiss = onDismiss; self.actions = actions
    }

    var body: some View {
        let tint = tone.tint(dark: dark)
        let hairline = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
        let fillOpacity = tone == .error ? (dark ? 0.16 : 0.08) : (dark ? 0.16 : 0.10)
        let borderOpacity = tone == .error ? (dark ? 0.30 : 0.20) : (dark ? 0.34 : 0.24)
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.rowRadius, style: .continuous)
        let row = HStack(alignment: .center, spacing: 8) {
            Image(systemName: symbolName).font(.system(size: style == .card ? 12.5 : 12, weight: .medium)).foregroundStyle(tint)
            Text(message).font(.system(size: 12)).foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity, alignment: .leading)
            actions()
            if let onDismiss {
                Button(action: onDismiss) {
                    Image(systemName: "xmark").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(.secondary)
                        .frame(width: dismissButtonSize, height: dismissButtonSize)
                }
                .buttonStyle(.plain).help(L10n.string("action.dismiss")).accessibilityLabel(L10n.string("action.dismiss"))
            }
        }
        .padding(.horizontal, horizontalPadding ?? (style == .card ? 11 : 18))
        .padding(.vertical, verticalPadding)
        .background {
            if style == .card {
                shape.fill(reduceTransparency
                    ? ChromePalette.glassFallbackFill(dark: dark, increasedContrast: increasedContrast, reduceTransparency: true)
                    : ChromePalette.canvasBackground(dark: dark))
                    .overlay(shape.fill(tint.opacity(fillOpacity)))
            } else {
                Rectangle().fill(tint.opacity(fillOpacity))
            }
        }
        .overlay(alignment: .bottom) {
            if style == .bar {
                Rectangle()
                    .fill(tone == .warning
                        ? tint.opacity(borderOpacity)
                        : ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                    .frame(height: hairline)
            }
        }
        .overlay { if style == .card { shape.strokeBorder(tint.opacity(borderOpacity), lineWidth: hairline) } }
        if let accessibilityIdentifier { row.accessibilityIdentifier(accessibilityIdentifier) } else { row }
    }
}

extension InlineStatusBanner where Actions == EmptyView {
    init(
        tone: Tone, style: Style, message: String, symbolName: String = "exclamationmark.triangle",
        horizontalPadding: CGFloat? = nil, verticalPadding: CGFloat = 8, dismissButtonSize: CGFloat = 22,
        dark: Bool, increasedContrast: Bool, reduceTransparency: Bool,
        accessibilityIdentifier: String? = nil, onDismiss: (() -> Void)? = nil
    ) {
        self.init(
            tone: tone, style: style, message: message, symbolName: symbolName,
            horizontalPadding: horizontalPadding, verticalPadding: verticalPadding, dismissButtonSize: dismissButtonSize,
            dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency,
            accessibilityIdentifier: accessibilityIdentifier, onDismiss: onDismiss, actions: { EmptyView() }
        )
    }
}

/// Shared compact search field with clear button and accessibility surface fallbacks.
struct CompactSearchField: View {
    let placeholder: String
    @Binding var text: String
    var height: CGFloat? = 28
    var cornerRadius: CGFloat = ChromeMetrics.compactRadius
    var disableFocusRing = false
    var focus: FocusState<Bool>.Binding? = nil
    let accessibilityIdentifier: String
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
        let hairline = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(.system(size: 11, weight: .medium)).foregroundStyle(.tertiary)
            textField.textFieldStyle(.plain).font(.system(size: 12)).accessibilityIdentifier(accessibilityIdentifier)
            if !text.isEmpty {
                Button { text = "" } label: {
                    Image(systemName: "xmark.circle.fill").font(.system(size: 11)).foregroundStyle(.secondary)
                }
                .buttonStyle(.plain).help(L10n.string("action.clear")).accessibilityLabel(L10n.string("action.clear"))
            }
        }
        .padding(.horizontal, 8).padding(.vertical, height == nil ? 5 : 0).frame(height: height)
        .background(shape.fill(ChromePalette.inputSlot(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)))
        .overlay(shape.strokeBorder(ChromePalette.hairline(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency), lineWidth: hairline))
    }

    @ViewBuilder private var textField: some View {
        let base = TextField(placeholder, text: $text)
        switch (disableFocusRing, focus) {
        case (true, let focus?): base.focusEffectDisabled().focused(focus)
        case (true, nil): base.focusEffectDisabled()
        case (false, let focus?): base.focused(focus)
        case (false, nil): base
        }
    }
}

/// Shared header bar for fenced code cards and Mermaid diagram cards.
struct CodeCardHeaderBar<Trailing: View>: View {
    let title: String
    let copyTooltip: String
    let copyAccessibilityIdentifier: String
    let dark: Bool
    let increasedContrast: Bool
    let onCopy: () -> Void
    @ViewBuilder let trailing: () -> Trailing

    init(
        title: String, copyTooltip: String, copyAccessibilityIdentifier: String,
        dark: Bool, increasedContrast: Bool, onCopy: @escaping () -> Void,
        @ViewBuilder trailing: @escaping () -> Trailing
    ) {
        self.title = title; self.copyTooltip = copyTooltip
        self.copyAccessibilityIdentifier = copyAccessibilityIdentifier
        self.dark = dark; self.increasedContrast = increasedContrast
        self.onCopy = onCopy; self.trailing = trailing
    }

    var body: some View {
        HStack(spacing: 8) {
            Text(title).font(.system(size: 11, weight: .medium, design: .monospaced)).foregroundStyle(.tertiary).lineLimit(1)
            Spacer(minLength: 4)
            trailing()
            CodeCardCopyButton(tooltip: copyTooltip, accessibilityIdentifier: copyAccessibilityIdentifier, dark: dark, increasedContrast: increasedContrast, onCopy: onCopy)
        }
        .padding(.leading, 12).padding(.trailing, 6).frame(height: 29)
        .overlay(alignment: .bottom) {
            Rectangle().fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }
}

extension CodeCardHeaderBar where Trailing == EmptyView {
    init(
        title: String, copyTooltip: String, copyAccessibilityIdentifier: String,
        dark: Bool, increasedContrast: Bool, onCopy: @escaping () -> Void
    ) {
        self.init(
            title: title, copyTooltip: copyTooltip, copyAccessibilityIdentifier: copyAccessibilityIdentifier,
            dark: dark, increasedContrast: increasedContrast, onCopy: onCopy, trailing: { EmptyView() }
        )
    }
}

/// Display slice consumed by `StatsDonutCard`.
struct StatsDonutSlice: Identifiable, Sendable {
    let id: String
    let label: String
    let value: Double
    let valueText: String
    let share: Double
    let shareText: String
    let color: Color
    var accessibilityIdentifier: String? = nil
}

/// Shared responsive donut chart + right legend card used across all four Statistics donut panels.
struct StatsDonutCard: View {
    let title: String
    let valueLabel: String
    let slices: [StatsDonutSlice]
    let compact: Bool
    let donutSize: CGFloat
    let dark: Bool
    let increasedContrast: Bool
    let reduceTransparency: Bool

    var body: some View {
        let nonZero = slices.filter { $0.value > 0 }
        let minVisualShare = nonZero.count > 1 ? min(0.03, 0.5 / Double(nonZero.count)) : 1.0
        let angularInset: CGFloat = nonZero.count > 1 ? 1.0 : 0
        let hairline = ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(.system(size: 12, weight: .semibold)).accessibilityAddTraits(.isHeader).lineLimit(1)
            if nonZero.isEmpty {
                Text(L10n.string("stats.empty")).font(.system(size: 12)).foregroundStyle(.secondary).frame(maxWidth: .infinity, minHeight: 132)
            } else {
                HStack(alignment: .center, spacing: compact ? 10 : 14) {
                    Chart(nonZero) { slice in
                        SectorMark(angle: .value(valueLabel, max(slice.share, minVisualShare)), innerRadius: .ratio(0.62), angularInset: angularInset)
                            .cornerRadius(2).foregroundStyle(slice.color)
                    }
                    .chartLegend(.hidden).frame(width: donutSize, height: donutSize)
                    VStack(alignment: .leading, spacing: 8) { ForEach(slices) { slice in legendRow(slice) } }
                        .frame(maxWidth: .infinity)
                }
                .frame(minHeight: 158)
            }
        }
        .padding(14).frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.settingsCardRadius, style: .continuous)
                .fill(ChromePalette.settingsCardFill(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency))
                .strokeBorder(ChromePalette.settingsCardBorder(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency), lineWidth: hairline)
        )
    }

    @ViewBuilder private func legendRow(_ slice: StatsDonutSlice) -> some View {
        let base = HStack(spacing: 0) {
            HStack(spacing: 5) {
                Circle().fill(slice.color).frame(width: 7, height: 7)
                Text(slice.label).font(.system(size: compact ? 11 : 11.5)).foregroundStyle(.primary)
                    .lineLimit(1).truncationMode(.tail).layoutPriority(1)
            }
            Spacer(minLength: 4)
            HStack(spacing: compact ? 4 : 6) {
                Text(slice.valueText).font(.system(size: compact ? 11 : 11.5, weight: .medium)).monospacedDigit()
                    .lineLimit(1).fixedSize(horizontal: true, vertical: false)
                Text(slice.shareText).font(.system(size: compact ? 10.5 : 11)).foregroundStyle(.secondary).monospacedDigit()
                    .lineLimit(1).fixedSize(horizontal: true, vertical: false).frame(width: compact ? 36 : 40, alignment: .trailing)
            }
        }
        if let id = slice.accessibilityIdentifier {
            base.accessibilityElement(children: .combine).accessibilityLabel(slice.label).accessibilityValue(slice.shareText).accessibilityIdentifier(id)
        } else { base }
    }
}

/// Shared compact action button style used by sidebar strips and inline user-input cards.
struct CompactActionButtonStyle: ButtonStyle {
    let prominent: Bool
    var disabled = false
    var horizontalPadding: CGFloat = 9
    var height: CGFloat = 23
    let dark: Bool
    let increasedContrast: Bool
    var reduceTransparency = false

    func makeBody(configuration: Configuration) -> some View {
        let shape = RoundedRectangle(cornerRadius: ChromeMetrics.controlRadius, style: .continuous)
        configuration.label
            .font(.system(size: 11.5, weight: .medium))
            .foregroundStyle(prominent ? Color.white : Color.primary)
            .padding(.horizontal, horizontalPadding).frame(height: height)
            .background(shape.fill(prominent
                ? Color.accentColor.opacity(configuration.isPressed ? 0.85 : 1.0)
                : ChromePalette.glassFallbackFill(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)))
            .overlay {
                if !prominent {
                    shape.strokeBorder(
                        ChromePalette.glassFallbackBorder(dark: dark, increasedContrast: increasedContrast, reduceTransparency: reduceTransparency),
                        lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
                    )
                }
            }
            .opacity(disabled ? 0.55 : 1.0).contentShape(shape)
    }
}

/// Shared AppKit window chrome setup, appearance synchronization, and unified-toolbar min-size compensation.
@MainActor
enum WindowChromeSupport {
    static func configureStandardWindow(_ window: NSWindow, identifier: String) {
        window.styleMask.insert([.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView])
        window.isReleasedWhenClosed = false
        window.isRestorable = false
        window.titleVisibility = .visible
        window.titlebarAppearsTransparent = false
        window.titlebarSeparatorStyle = .none
        window.toolbarStyle = .unified
        window.isMovableByWindowBackground = false
        window.initialFirstResponder = nil
        window.identifier = NSUserInterfaceItemIdentifier(identifier)
        window.setAccessibilityIdentifier(identifier)
    }

    static func applyAppearance(
        _ preference: AppColorSchemePreference, to window: NSWindow, increasedContrastOverride: Bool = false
    ) {
        if increasedContrastOverride {
            window.appearance = NSAppearance(named: preference == .dark ? .accessibilityHighContrastDarkAqua : .accessibilityHighContrastAqua)
            return
        }
        window.appearance = switch preference {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }

    static func updateMinimumFrameSize(_ target: NSSize, on window: NSWindow) {
        guard window.minSize != target else { return }
        window.minSize = target
        // Unified toolbars can add bar height into minSize on read-back; compensate by the delta.
        let extraHeight = window.minSize.height - target.height
        if extraHeight > 0 { window.minSize = NSSize(width: target.width, height: target.height - extraHeight) }
    }
}
