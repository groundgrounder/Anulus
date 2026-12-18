import AppKit
import SwiftUI

/// Native macOS 26/27 visual design metrics shared across the three-pane workspace.
public enum ChromeMetrics {
    public nonisolated static let topBarHeight: CGFloat = 52
    public nonisolated static let glassCircleSize: CGFloat = 34
    public nonisolated static let glassCapsuleButtonSize: CGFloat = 28
    public nonisolated static let rowRadius: CGFloat = 8
    public nonisolated static let compactRadius: CGFloat = 7
    public nonisolated static let controlRadius: CGFloat = 6
    public nonisolated static let popoverRadius: CGFloat = 13
    public nonisolated static let codeBlockRadius: CGFloat = 10
    public nonisolated static let chatColumnMaxWidth: CGFloat = 720
    public nonisolated static let defaultLeftWidth: CGFloat = 270
    public nonisolated static let defaultRightWidth: CGFloat = 368

    public nonisolated static func hairlineWidth(increasedContrast: Bool) -> CGFloat {
        increasedContrast ? 1.0 : 0.5
    }

    public nonisolated static func paneSeamWidth(dark: Bool, increasedContrast: Bool) -> CGFloat {
        (dark || increasedContrast) ? 1.0 : 0.5
    }
}

/// Three-state (Light / Dark / Increased Contrast) palette calibrated to the approved macOS v3 baseline.
public enum ChromePalette {
    public nonisolated static func canvasBackground(dark: Bool) -> Color {
        dark
            ? Color(nsColor: NSColor(srgbRed: 0.118, green: 0.118, blue: 0.122, alpha: 1.0))
            : Color.white
    }

    public nonisolated static func sidebarSurface(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color(nsColor: increasedContrast
                ? NSColor(srgbRed: 0.157, green: 0.169, blue: 0.196, alpha: 1.0)
                : NSColor(srgbRed: 0.137, green: 0.145, blue: 0.165, alpha: 1.0))
        }
        return Color(nsColor: increasedContrast
            ? NSColor(srgbRed: 0.933, green: 0.941, blue: 0.961, alpha: 1.0)
            : NSColor(srgbRed: 0.957, green: 0.961, blue: 0.973, alpha: 1.0))
    }

    public nonisolated static func inspectorSurface(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color(nsColor: increasedContrast
                ? NSColor(srgbRed: 0.141, green: 0.149, blue: 0.173, alpha: 1.0)
                : NSColor(srgbRed: 0.118, green: 0.125, blue: 0.141, alpha: 1.0))
        }
        return Color(nsColor: increasedContrast
            ? NSColor(srgbRed: 0.945, green: 0.953, blue: 0.969, alpha: 1.0)
            : NSColor(srgbRed: 0.969, green: 0.973, blue: 0.980, alpha: 1.0))
    }

    public nonisolated static func paneSeam(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color(nsColor: increasedContrast
                ? NSColor(srgbRed: 0.36, green: 0.37, blue: 0.40, alpha: 1.0)
                : NSColor(srgbRed: 0.027, green: 0.027, blue: 0.035, alpha: 0.92))
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.28 : 0.10)
    }

    public nonisolated static func hairline(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.30 : 0.10)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.28 : 0.10)
    }

    public nonisolated static func subtleDivider(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.24 : 0.075)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.22 : 0.07)
    }

    public nonisolated static func guideLine(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.30 : 0.14)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.28 : 0.13)
    }

    public nonisolated static func rowHover(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.13 : 0.065)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.10 : 0.05)
    }

    public nonisolated static func rowSelected(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.22 : 0.125)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.17 : 0.085)
    }

    public nonisolated static func badgeFill(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.16 : 0.085)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.12 : 0.06)
    }

    public nonisolated static func codeSurface(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.09 : 0.042)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.07 : 0.032)
    }

    public nonisolated static func codeBorder(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.28 : 0.09)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.26 : 0.085)
    }

    public nonisolated static func inputSlot(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.13 : 0.075)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.09 : 0.045)
    }

    public nonisolated static func amber(dark: Bool) -> Color {
        dark
            ? Color(red: 0.902, green: 0.659, blue: 0.267)
            : Color(red: 0.788, green: 0.478, blue: 0.086)
    }

    public nonisolated static func danger(dark: Bool) -> Color {
        dark
            ? Color(red: 0.941, green: 0.427, blue: 0.388)
            : Color(red: 0.788, green: 0.212, blue: 0.169)
    }

    public nonisolated static func success(dark: Bool) -> Color {
        dark
            ? Color(red: 0.290, green: 0.769, blue: 0.486)
            : Color(red: 0.165, green: 0.541, blue: 0.322)
    }

    public nonisolated static func glassFallbackFill(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color(red: 0.18, green: 0.19, blue: 0.22)
                .opacity(increasedContrast ? 0.96 : 0.80)
        }
        return Color.white.opacity(increasedContrast ? 0.98 : 0.82)
    }

    public nonisolated static func glassFallbackBorder(dark: Bool, increasedContrast: Bool) -> Color {
        if dark {
            return Color.white.opacity(increasedContrast ? 0.40 : 0.15)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.32 : 0.10)
    }
}

/// Resizable sidebar clamp & collapse policy (pure testable geometry).
public enum SidebarResizePolicy {
    public nonisolated static let minWidth: CGFloat = 200
    public nonisolated static let maxWidth: CGFloat = 480
    public nonisolated static let collapseThreshold: CGFloat = 128
    public nonisolated static let warningThreshold: CGFloat = 165

    public enum Step: Equatable, Sendable {
        case resize(width: CGFloat, approachingCollapse: Bool)
        case collapse(restoredWidth: CGFloat)
    }

    public nonisolated static func evaluate(
        startWidth: CGFloat,
        signedDelta: CGFloat,
        minWidth: CGFloat = Self.minWidth,
        maxWidth: CGFloat = Self.maxWidth
    ) -> Step {
        let raw = startWidth + signedDelta
        if raw < collapseThreshold {
            let restored = min(max(startWidth, minWidth), maxWidth)
            return .collapse(restoredWidth: restored)
        }
        let clamped = min(max(raw, minWidth), maxWidth)
        return .resize(width: clamped, approachingCollapse: raw < warningThreshold)
    }
}

/// Native Finder-style `.sidebar` visual effect backdrop.
public struct SidebarVisualEffectView: NSViewRepresentable {
    public var material: NSVisualEffectView.Material = .sidebar
    public var blendingMode: NSVisualEffectView.BlendingMode = .behindWindow
    public var state: NSVisualEffectView.State = InspectionWindowPolicy.defaultSidebarEffectState

    public init(
        material: NSVisualEffectView.Material = .sidebar,
        blendingMode: NSVisualEffectView.BlendingMode = .behindWindow,
        state: NSVisualEffectView.State = InspectionWindowPolicy.defaultSidebarEffectState
    ) {
        self.material = material
        self.blendingMode = blendingMode
        self.state = state
    }

    public func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = material
        view.blendingMode = blendingMode
        view.state = state
        return view
    }

    public func updateNSView(_ nsView: NSVisualEffectView, context: Context) {
        if nsView.material != material { nsView.material = material }
        if nsView.blendingMode != blendingMode { nsView.blendingMode = blendingMode }
        if nsView.state != state { nsView.state = state }
    }
}

/// Full-height edge-to-edge sidebar/inspector backdrop with crisp 0.5pt/1.0pt seam.
public struct EdgePaneBackdrop: View {
    public enum EdgeSide {
        case leading
        case trailing
    }

    let side: EdgeSide
    let dark: Bool
    let increasedContrast: Bool

    public init(side: EdgeSide, dark: Bool, increasedContrast: Bool) {
        self.side = side
        self.dark = dark
        self.increasedContrast = increasedContrast
    }

    public var body: some View {
        Group {
            if increasedContrast {
                side == .leading
                    ? ChromePalette.sidebarSurface(dark: dark, increasedContrast: true)
                    : ChromePalette.inspectorSurface(dark: dark, increasedContrast: true)
            } else {
                SidebarVisualEffectView()
                    .overlay(
                        (side == .leading
                            ? ChromePalette.sidebarSurface(dark: dark, increasedContrast: false)
                            : ChromePalette.inspectorSurface(dark: dark, increasedContrast: false))
                            .opacity(dark ? 0.55 : 0.45)
                    )
            }
        }
        .overlay(alignment: side == .leading ? .trailing : .leading) {
            Rectangle()
                .fill(ChromePalette.paneSeam(dark: dark, increasedContrast: increasedContrast))
                .frame(width: ChromeMetrics.paneSeamWidth(dark: dark, increasedContrast: increasedContrast))
        }
    }
}

/// Equal-proportion pure-icon 34pt Liquid Glass circular button for top bars.
public struct GlassCircleButton: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast

    let systemImage: String
    let label: String
    var iconSize: CGFloat = 13.5
    var active: Bool = false
    var destructiveHover: Bool = false
    var accessibilityID: String?
    let action: () -> Void

    @State private var hovered = false

    public init(
        systemImage: String,
        label: String,
        iconSize: CGFloat = 13.5,
        active: Bool = false,
        destructiveHover: Bool = false,
        accessibilityID: String? = nil,
        action: @escaping () -> Void
    ) {
        self.systemImage = systemImage
        self.label = label
        self.iconSize = iconSize
        self.active = active
        self.destructiveHover = destructiveHover
        self.accessibilityID = accessibilityID
        self.action = action
    }

    public var body: some View {
        let dark = colorScheme == .dark
        let increased = contrast == .increased
        let diameter = ChromeMetrics.glassCircleSize
        let foreground: Color = {
            if destructiveHover && hovered {
                return ChromePalette.danger(dark: dark)
            }
            if active || hovered {
                return .primary
            }
            return .secondary
        }()

        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: iconSize, weight: .medium))
                .foregroundStyle(foreground)
                .frame(width: diameter, height: diameter)
                .background {
                    if destructiveHover && hovered {
                        Circle()
                            .fill(ChromePalette.danger(dark: dark).opacity(dark ? 0.18 : 0.11))
                    } else if active {
                        Circle()
                            .fill(ChromePalette.rowSelected(dark: dark, increasedContrast: increased))
                            .padding(2.5)
                    } else if hovered {
                        Circle()
                            .fill(ChromePalette.rowHover(dark: dark, increasedContrast: increased))
                            .padding(2.5)
                    }
                }
                .background {
                    if increased {
                        Circle()
                            .fill(ChromePalette.glassFallbackFill(dark: dark, increasedContrast: true))
                            .overlay {
                                Circle()
                                    .strokeBorder(
                                        ChromePalette.glassFallbackBorder(dark: dark, increasedContrast: true),
                                        lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: true)
                                    )
                            }
                    } else {
                        Color.clear
                            .glassEffect(.regular, in: .circle)
                    }
                }
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .frame(width: diameter, height: diameter)
        .onHover { hovered = $0 }
        .help(label)
        .accessibilityLabel(label)
        .accessibilityIdentifier(accessibilityID ?? "")
        .animation(.easeOut(duration: 0.12), value: hovered)
        .animation(.easeOut(duration: 0.12), value: active)
    }
}

/// Unified pure-icon Liquid Glass capsule (e.g. right inspector `pencil`/`book` + external open).
public struct GlassCapsuleContainer<Content: View>: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @ViewBuilder let content: () -> Content

    public init(@ViewBuilder content: @escaping () -> Content) {
        self.content = content
    }

    public var body: some View {
        let dark = colorScheme == .dark
        let increased = contrast == .increased
        HStack(spacing: 2) {
            content()
        }
        .padding(3)
        .frame(height: ChromeMetrics.glassCircleSize)
        .background {
            if increased {
                Capsule()
                    .fill(ChromePalette.glassFallbackFill(dark: dark, increasedContrast: true))
                    .overlay {
                        Capsule()
                            .strokeBorder(
                                ChromePalette.glassFallbackBorder(dark: dark, increasedContrast: true),
                                lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: true)
                            )
                    }
            } else {
                Color.clear
                    .glassEffect(.regular, in: .capsule)
            }
        }
    }
}

/// Pure-icon button nested inside `GlassCapsuleContainer`.
public struct GlassCapsuleIconButton: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast

    let systemImage: String
    let label: String
    var active: Bool = false
    var disabled: Bool = false
    var accessibilityID: String?
    let action: () -> Void

    @State private var hovered = false

    public init(
        systemImage: String,
        label: String,
        active: Bool = false,
        disabled: Bool = false,
        accessibilityID: String? = nil,
        action: @escaping () -> Void
    ) {
        self.systemImage = systemImage
        self.label = label
        self.active = active
        self.disabled = disabled
        self.accessibilityID = accessibilityID
        self.action = action
    }

    public var body: some View {
        let dark = colorScheme == .dark
        let increased = contrast == .increased
        let size = ChromeMetrics.glassCapsuleButtonSize
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(disabled ? .tertiary : ((hovered || active) ? .primary : .secondary))
                .frame(width: size, height: size)
                .background {
                    if active {
                        Circle()
                            .fill(ChromePalette.rowSelected(dark: dark, increasedContrast: increased))
                    } else if hovered && !disabled {
                        Circle()
                            .fill(ChromePalette.rowHover(dark: dark, increasedContrast: increased))
                    }
                }
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hovered = $0 }
        .help(label)
        .accessibilityLabel(label)
        .accessibilityIdentifier(accessibilityID ?? "")
    }
}

/// Interactive resize handle placed along the pane seam.
public struct PaneResizeHandle: View {
    let sign: CGFloat
    @Binding var width: CGFloat
    @Binding var visible: Bool
    let defaultWidth: CGFloat

    @State private var startWidth: CGFloat?
    @State private var hovering = false
    @State private var approachingCollapse = false
    @State private var collapsedInGesture = false

    public init(
        sign: CGFloat,
        width: Binding<CGFloat>,
        visible: Binding<Bool>,
        defaultWidth: CGFloat
    ) {
        self.sign = sign
        self._width = width
        self._visible = visible
        self.defaultWidth = defaultWidth
    }

    public var body: some View {
        ZStack {
            Rectangle().fill(.clear)
            if approachingCollapse || hovering || startWidth != nil {
                Rectangle()
                    .fill(approachingCollapse ? Color.orange.opacity(0.8) : Color.accentColor.opacity(0.6))
                    .frame(width: 2)
                    .allowsHitTesting(false)
            }
        }
        .frame(width: 8)
        .contentShape(Rectangle())
        .pointerStyle(.columnResize)
        .onHover { hovering = $0 }
        .gesture(
            DragGesture(minimumDistance: 1, coordinateSpace: .global)
                .onChanged { value in
                    guard !collapsedInGesture else { return }
                    let base = startWidth ?? width
                    startWidth = base
                    let step = SidebarResizePolicy.evaluate(
                        startWidth: base,
                        signedDelta: sign * value.translation.width
                    )
                    switch step {
                    case let .resize(nextWidth, approaching):
                        width = nextWidth
                        approachingCollapse = approaching
                    case let .collapse(restoredWidth):
                        width = restoredWidth
                        visible = false
                        collapsedInGesture = true
                        approachingCollapse = false
                    }
                }
                .onEnded { _ in
                    startWidth = nil
                    approachingCollapse = false
                    collapsedInGesture = false
                }
        )
        .accessibilityHidden(true)
    }
}

/// Soft translucent scrim fading behind floating topbar controls over scrollable content.
public struct SoftTopScrim: View {
    let surfaceColor: Color
    let increasedContrast: Bool

    public init(surfaceColor: Color, increasedContrast: Bool) {
        self.surfaceColor = surfaceColor
        self.increasedContrast = increasedContrast
    }

    public var body: some View {
        ZStack {
            if increasedContrast {
                surfaceColor
            } else {
                Rectangle()
                    .fill(.ultraThinMaterial)
                    .mask {
                        LinearGradient(
                            stops: [
                                .init(color: .black, location: 0.0),
                                .init(color: .black, location: 0.72),
                                .init(color: .clear, location: 1.0),
                            ],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    }
                LinearGradient(
                    stops: [
                        .init(color: surfaceColor.opacity(0.92), location: 0.0),
                        .init(color: surfaceColor.opacity(0.78), location: 0.68),
                        .init(color: surfaceColor.opacity(0.0), location: 1.0),
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
            }
        }
        .allowsHitTesting(false)
    }
}
