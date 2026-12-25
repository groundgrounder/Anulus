import AppKit
import SwiftUI

/// Native macOS 26/27 visual design metrics shared across the three-pane workspace.
public enum ChromeMetrics {
    public nonisolated static let minWindowWidth: CGFloat = 960
    public nonisolated static let minWindowHeight: CGFloat = 620
    public nonisolated static let defaultLeftWidth: CGFloat = 270
    public nonisolated static let leftMinWidth: CGFloat = 200
    public nonisolated static let leftMaxWidth: CGFloat = 480
    public nonisolated static let centerMinWidth: CGFloat = 440
    public nonisolated static let defaultRightWidth: CGFloat = 368
    public nonisolated static let rightMinWidth: CGFloat = 240
    public nonisolated static let rightMaxWidth: CGFloat = 520
    public nonisolated static let toolbarButtonSize: CGFloat = 36
    public nonisolated static let toolbarMinSeamClearance: CGFloat = 8
    public nonisolated static let sidebarRowHeight: CGFloat = 30
    public nonisolated static let sidebarRowHorizontalPadding: CGFloat = 9
    public nonisolated static let inlineActionButtonSize: CGFloat = 26
    public nonisolated static let inlineActionIconSize: CGFloat = 14
    public nonisolated static let rowRadius: CGFloat = 8
    public nonisolated static let compactRadius: CGFloat = 7
    public nonisolated static let controlRadius: CGFloat = 6
    public nonisolated static let badgeRadius: CGFloat = 5
    public nonisolated static let subtleCardRadius: CGFloat = 9
    public nonisolated static let cardRadius: CGFloat = 10
    public nonisolated static let codeBlockRadius: CGFloat = 10
    public nonisolated static let panelRadius: CGFloat = 12
    public nonisolated static let codeLineSpacing: CGFloat = 4.5
    public nonisolated static let inlineCodeCornerRadius: CGFloat = 4.5
    public nonisolated static let settingsCardRadius: CGFloat = 11
    public nonisolated static let chatColumnMaxWidth: CGFloat = 720

    public nonisolated static func hairlineWidth(
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> CGFloat {
        (increasedContrast || reduceTransparency) ? 1.0 : 0.5
    }

    public nonisolated static func paneSeamWidth(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> CGFloat {
        (dark || increasedContrast || reduceTransparency) ? 1.0 : 0.5
    }
}

/// Shared accessibility fallback state covering both Increased Contrast and Reduce Transparency.
public struct ChromeSurfaceFallback: Equatable, Sendable {
    public let increasedContrast: Bool
    public let reduceTransparency: Bool

    public nonisolated init(increasedContrast: Bool = false, reduceTransparency: Bool = false) {
        self.increasedContrast = increasedContrast
        self.reduceTransparency = reduceTransparency
    }

    public nonisolated var prefersOpaqueSurface: Bool {
        increasedContrast || reduceTransparency
    }

    public nonisolated var borderWidth: CGFloat {
        prefersOpaqueSurface ? 1.0 : 0.5
    }
}

private struct AnulusIncreasedContrastOverrideKey: EnvironmentKey {
    static let defaultValue = false
}

private struct AnulusReduceTransparencyOverrideKey: EnvironmentKey {
    static let defaultValue = false
}

public extension EnvironmentValues {
    var anulusIncreasedContrastOverride: Bool {
        get { self[AnulusIncreasedContrastOverrideKey.self] }
        set { self[AnulusIncreasedContrastOverrideKey.self] = newValue }
    }

    var anulusReduceTransparencyOverride: Bool {
        get { self[AnulusReduceTransparencyOverrideKey.self] }
        set { self[AnulusReduceTransparencyOverrideKey.self] = newValue }
    }
}

/// Semantic icon tint tiers for right-inspector directory entries.
public enum InspectorFileIconTone: Equatable, Sendable {
    case accent
    case primary
    case secondary
}

/// Deterministic split-pane width clamping and narrow-window convergence policy.
public enum SplitShellWidthPolicy {
    public struct ResolvedWidths: Equatable, Sendable {
        public let leftWidth: CGFloat
        public let centerWidth: CGFloat
        public let rightWidth: CGFloat

        public nonisolated init(leftWidth: CGFloat, centerWidth: CGFloat, rightWidth: CGFloat) {
            self.leftWidth = leftWidth
            self.centerWidth = centerWidth
            self.rightWidth = rightWidth
        }
    }

    public nonisolated static func clampLeft(_ width: CGFloat) -> CGFloat {
        guard width.isFinite else { return ChromeMetrics.defaultLeftWidth }
        return min(max(width, ChromeMetrics.leftMinWidth), ChromeMetrics.leftMaxWidth)
    }

    public nonisolated static func clampRight(_ width: CGFloat) -> CGFloat {
        guard width.isFinite else { return ChromeMetrics.defaultRightWidth }
        return min(max(width, ChromeMetrics.rightMinWidth), ChromeMetrics.rightMaxWidth)
    }

    public nonisolated static func shouldApplyInitialWidths(containerWidth: CGFloat) -> Bool {
        containerWidth.isFinite && containerWidth >= ChromeMetrics.minWindowWidth
    }

    public nonisolated static func resolve(
        containerWidth: CGFloat,
        desiredLeft: CGFloat,
        desiredRight: CGFloat,
        leftVisible: Bool,
        rightVisible: Bool,
        dividerThickness: CGFloat = 1
    ) -> ResolvedWidths {
        let clampedLeft = clampLeft(desiredLeft)
        let clampedRight = clampRight(desiredRight)
        let dividerCount = (leftVisible ? 1 : 0) + (rightVisible ? 1 : 0)
        let totalDividerWidth = CGFloat(dividerCount) * max(0, dividerThickness)
        let availableForSidebars = max(0, containerWidth - ChromeMetrics.centerMinWidth - totalDividerWidth)

        let left: CGFloat
        let right: CGFloat
        switch (leftVisible, rightVisible) {
        case (true, true):
            let desiredTotal = clampedLeft + clampedRight
            if desiredTotal <= availableForSidebars {
                left = clampedLeft
                right = clampedRight
            } else {
                let overflow = desiredTotal - availableForSidebars
                let leftSlack = max(0, clampedLeft - ChromeMetrics.leftMinWidth)
                let rightSlack = max(0, clampedRight - ChromeMetrics.rightMinWidth)
                let totalSlack = leftSlack + rightSlack
                if totalSlack > 0 {
                    let leftReduction = (overflow * (leftSlack / totalSlack)).rounded()
                    let fittedLeft = max(ChromeMetrics.leftMinWidth, clampedLeft - leftReduction)
                    let remainingOverflow = max(0, overflow - (clampedLeft - fittedLeft))
                    let fittedRight = max(ChromeMetrics.rightMinWidth, clampedRight - remainingOverflow)
                    left = fittedLeft
                    right = fittedRight
                } else {
                    left = ChromeMetrics.leftMinWidth
                    right = ChromeMetrics.rightMinWidth
                }
            }
        case (true, false):
            left = min(clampedLeft, max(ChromeMetrics.leftMinWidth, availableForSidebars))
            right = 0
        case (false, true):
            left = 0
            right = min(clampedRight, max(ChromeMetrics.rightMinWidth, availableForSidebars))
        case (false, false):
            left = 0
            right = 0
        }

        let center = max(
            ChromeMetrics.centerMinWidth,
            containerWidth - left - right - totalDividerWidth
        )
        return ResolvedWidths(leftWidth: left, centerWidth: center, rightWidth: right)
    }
}

/// Dual-driven inactive-window dimming policy matching native macOS 27 toolbar items.
public enum ToolbarDimmingPolicy {
    public nonisolated static func isVisuallyActive(
        controlActiveState: ControlActiveState,
        windowIsKey: Bool,
        appIsActive: Bool = true
    ) -> Bool {
        if !windowIsKey { return false }
        return appIsActive ? (controlActiveState != .inactive) : true
    }

    public nonisolated static func contentOpacity(
        isActive: Bool,
        increasedContrast: Bool
    ) -> Double {
        if isActive { return 1.0 }
        return increasedContrast ? 0.62 : 0.44
    }
}

/// Three-state (Light / Dark / Increased Contrast & Reduce Transparency) palette.
public enum ChromePalette {
    public nonisolated static func fileIconTone(
        isDirectory: Bool,
        selected: Bool,
        hovered: Bool
    ) -> InspectorFileIconTone {
        if isDirectory { return .accent }
        return (selected || hovered) ? .primary : .secondary
    }

    public nonisolated static func canvasBackground(dark: Bool) -> Color {
        dark
            ? Color(nsColor: NSColor(srgbRed: 0.118, green: 0.118, blue: 0.122, alpha: 1.0))
            : Color.white
    }

    public nonisolated static func sidebarSurface(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let opaque = increasedContrast || reduceTransparency
        if dark {
            return Color(nsColor: opaque
                ? NSColor(srgbRed: 0.157, green: 0.169, blue: 0.196, alpha: 1.0)
                : NSColor(srgbRed: 0.137, green: 0.145, blue: 0.165, alpha: 1.0))
        }
        return Color(nsColor: opaque
            ? NSColor(srgbRed: 0.933, green: 0.941, blue: 0.961, alpha: 1.0)
            : NSColor(srgbRed: 0.957, green: 0.961, blue: 0.973, alpha: 1.0))
    }

    public nonisolated static func inspectorSurface(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let opaque = increasedContrast || reduceTransparency
        if dark {
            return Color(nsColor: opaque
                ? NSColor(srgbRed: 0.141, green: 0.149, blue: 0.173, alpha: 1.0)
                : NSColor(srgbRed: 0.118, green: 0.125, blue: 0.141, alpha: 1.0))
        }
        return Color(nsColor: opaque
            ? NSColor(srgbRed: 0.945, green: 0.953, blue: 0.969, alpha: 1.0)
            : NSColor(srgbRed: 0.969, green: 0.973, blue: 0.980, alpha: 1.0))
    }

    public nonisolated static func paneSeam(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color(nsColor: reinforced
                ? NSColor(srgbRed: 0.36, green: 0.37, blue: 0.40, alpha: 1.0)
                : NSColor(srgbRed: 0.027, green: 0.027, blue: 0.035, alpha: 0.92))
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.28 : 0.10)
    }

    public nonisolated static func hairline(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.30 : 0.10)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.28 : 0.10)
    }

    public nonisolated static func subtleDivider(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.24 : 0.075)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.22 : 0.07)
    }

    public nonisolated static func guideLine(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.30 : 0.14)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.28 : 0.13)
    }

    public nonisolated static func rowHover(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.13 : 0.065)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.10 : 0.05)
    }

    public nonisolated static func rowSelected(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.22 : 0.125)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.17 : 0.085)
    }

    public nonisolated static func selectionBorder(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        guard increasedContrast || reduceTransparency else { return .clear }
        if dark {
            return Color.white.opacity(increasedContrast ? 0.50 : 0.32)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.42 : 0.26)
    }

    public nonisolated static func badgeFill(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let opaque = increasedContrast || reduceTransparency
        if dark {
            return opaque
                ? Color(nsColor: NSColor(srgbRed: 0.22, green: 0.23, blue: 0.26, alpha: 1.0))
                : Color.white.opacity(0.085)
        }
        return opaque
            ? Color(nsColor: NSColor(srgbRed: 0.90, green: 0.915, blue: 0.94, alpha: 1.0))
            : Color(red: 0.059, green: 0.090, blue: 0.165).opacity(0.06)
    }

    public nonisolated static func codeSurface(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        if reduceTransparency {
            if dark {
                return Color(nsColor: NSColor(
                    srgbRed: increasedContrast ? 0.19 : 0.17,
                    green: increasedContrast ? 0.196 : 0.175,
                    blue: increasedContrast ? 0.215 : 0.19,
                    alpha: 1.0
                ))
            }
            return Color(nsColor: NSColor(
                srgbRed: increasedContrast ? 0.92 : 0.945,
                green: increasedContrast ? 0.928 : 0.951,
                blue: increasedContrast ? 0.944 : 0.962,
                alpha: 1.0
            ))
        }
        if dark {
            return Color.white.opacity(increasedContrast ? 0.09 : 0.042)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(increasedContrast ? 0.07 : 0.032)
    }

    public nonisolated static func subtleFill(
        dark: Bool,
        increasedContrast: Bool = false,
        reduceTransparency: Bool = false
    ) -> Color {
        if reduceTransparency {
            return codeSurface(dark: dark, increasedContrast: increasedContrast, reduceTransparency: true)
        }
        return dark
            ? Color.white.opacity(increasedContrast ? 0.08 : 0.04)
            : Color.black.opacity(increasedContrast ? 0.045 : 0.022)
    }

    public nonisolated static func inlineCodeFill(
        dark: Bool,
        increasedContrast: Bool = false,
        reduceTransparency: Bool = false
    ) -> Color {
        if reduceTransparency {
            return badgeFill(dark: dark, increasedContrast: increasedContrast, reduceTransparency: true)
        }
        return dark
            ? Color.white.opacity(increasedContrast ? 0.11 : 0.06)
            : Color.black.opacity(increasedContrast ? 0.08 : 0.045)
    }

    public nonisolated static func codeBorder(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.28 : 0.09)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.26 : 0.085)
    }

    public nonisolated static func inputSlot(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        if reduceTransparency {
            if dark {
                return Color(nsColor: NSColor(
                    srgbRed: increasedContrast ? 0.22 : 0.195,
                    green: increasedContrast ? 0.226 : 0.20,
                    blue: increasedContrast ? 0.246 : 0.218,
                    alpha: 1.0
                ))
            }
            return Color(nsColor: NSColor(
                srgbRed: increasedContrast ? 0.905 : 0.935,
                green: increasedContrast ? 0.914 : 0.942,
                blue: increasedContrast ? 0.932 : 0.954,
                alpha: 1.0
            ))
        }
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

    public nonisolated static func glassFallbackFill(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let opaque = increasedContrast || reduceTransparency
        if dark {
            return opaque
                ? Color(nsColor: NSColor(srgbRed: 0.18, green: 0.19, blue: 0.22, alpha: 1.0))
                : Color(red: 0.18, green: 0.19, blue: 0.22).opacity(0.80)
        }
        return opaque
            ? Color(nsColor: NSColor(srgbRed: 0.98, green: 0.984, blue: 0.99, alpha: 1.0))
            : Color.white.opacity(0.82)
    }

    public nonisolated static func nsRowHover(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> NSColor {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return NSColor(srgbRed: 1, green: 1, blue: 1, alpha: reinforced ? 0.13 : 0.065)
        }
        return NSColor(srgbRed: 0.059, green: 0.090, blue: 0.165, alpha: reinforced ? 0.10 : 0.05)
    }

    public nonisolated static func nsRowSelected(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> NSColor {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return NSColor(srgbRed: 1, green: 1, blue: 1, alpha: reinforced ? 0.22 : 0.125)
        }
        return NSColor(srgbRed: 0.059, green: 0.090, blue: 0.165, alpha: reinforced ? 0.17 : 0.085)
    }

    public nonisolated static func nsSelectionBorder(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> NSColor {
        guard increasedContrast || reduceTransparency else { return .clear }
        if dark {
            return NSColor(srgbRed: 1, green: 1, blue: 1, alpha: increasedContrast ? 0.50 : 0.32)
        }
        return NSColor(srgbRed: 0.059, green: 0.090, blue: 0.165, alpha: increasedContrast ? 0.42 : 0.26)
    }

    public nonisolated static func settingsCardFill(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        if reduceTransparency {
            if dark {
                return Color(nsColor: NSColor(
                    srgbRed: increasedContrast ? 0.195 : 0.175,
                    green: increasedContrast ? 0.202 : 0.180,
                    blue: increasedContrast ? 0.222 : 0.196,
                    alpha: 1.0
                ))
            }
            return Color(nsColor: .controlBackgroundColor)
        }
        if dark {
            return Color.white.opacity(increasedContrast ? 0.095 : 0.055)
        }
        return Color(nsColor: .controlBackgroundColor)
    }

    public nonisolated static func settingsCardBorder(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.28 : 0.10)
        }
        return Color.black.opacity(reinforced ? 0.26 : 0.08)
    }

    public nonisolated static func glassFallbackBorder(
        dark: Bool,
        increasedContrast: Bool,
        reduceTransparency: Bool = false
    ) -> Color {
        let reinforced = increasedContrast || reduceTransparency
        if dark {
            return Color.white.opacity(reinforced ? 0.40 : 0.15)
        }
        return Color(red: 0.059, green: 0.090, blue: 0.165)
            .opacity(reinforced ? 0.32 : 0.10)
    }
}

/// OKLCH-to-sRGB color synthesis and WCAG 2.1 contrast utilities shared by Markdown/code palettes.
public enum ColorMath {
    public nonisolated static let lightCanvasBackground = NSColor(srgbRed: 1.0, green: 1.0, blue: 1.0, alpha: 1.0)
    public nonisolated static let darkCanvasBackground = NSColor(srgbRed: 0.118, green: 0.118, blue: 0.122, alpha: 1.0)

    /// Converts perceptual OKLCH `(l in 0...1, c >= 0, h in degrees)` to calibrated sRGB `NSColor`.
    public nonisolated static func oklch(l: Double, c: Double, h: Double, alpha: Double = 1.0) -> NSColor {
        let rad = h * Double.pi / 180.0
        let a = c * cos(rad)
        let b = c * sin(rad)

        let l_ = l + 0.3963377774 * a + 0.2158037573 * b
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b

        let l3 = l_ * l_ * l_
        let m3 = m_ * m_ * m_
        let s3 = s_ * s_ * s_

        let rLin = +4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3
        let gLin = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3
        let bLin = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3

        func encode(_ linear: Double) -> CGFloat {
            let clamped = min(max(linear, 0.0), 1.0)
            if clamped <= 0.0031308 {
                return CGFloat(12.92 * clamped)
            }
            return CGFloat(1.055 * pow(clamped, 1.0 / 2.4) - 0.055)
        }

        return NSColor(
            srgbRed: encode(rLin),
            green: encode(gLin),
            blue: encode(bLin),
            alpha: CGFloat(min(max(alpha, 0.0), 1.0))
        )
    }

    public nonisolated static func srgbComponents(of color: NSColor) -> (r: Double, g: Double, b: Double, a: Double) {
        let resolved = color.usingColorSpace(.sRGB) ?? color
        return (
            Double(resolved.redComponent),
            Double(resolved.greenComponent),
            Double(resolved.blueComponent),
            Double(resolved.alphaComponent)
        )
    }

    public nonisolated static func composite(_ foreground: NSColor, over background: NSColor) -> NSColor {
        let fg = srgbComponents(of: foreground)
        let bg = srgbComponents(of: background)
        let alpha = min(max(fg.a, 0.0), 1.0)
        let inv = 1.0 - alpha
        return NSColor(
            srgbRed: CGFloat(fg.r * alpha + bg.r * inv),
            green: CGFloat(fg.g * alpha + bg.g * inv),
            blue: CGFloat(fg.b * alpha + bg.b * inv),
            alpha: 1.0
        )
    }

    public nonisolated static func relativeLuminance(of color: NSColor) -> Double {
        let c = srgbComponents(of: color)
        func linearize(_ channel: Double) -> Double {
            channel <= 0.04045 ? (channel / 12.92) : pow((channel + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * linearize(c.r) + 0.7152 * linearize(c.g) + 0.0722 * linearize(c.b)
    }

    public nonisolated static func contrastRatio(foreground: NSColor, over background: NSColor) -> Double {
        let solid = composite(foreground, over: background)
        let l1 = relativeLuminance(of: solid)
        let l2 = relativeLuminance(of: background)
        return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)
    }
}
