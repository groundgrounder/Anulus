import AppKit
import SwiftUI

/// Pure formatter for runtime diagnostic summary export/clipboard copy.
public enum DiagnosticsFormatter {
    public nonisolated static func sanitizedValue(forKey key: String, value: String) -> String {
        if SecretRedactor.isSensitiveKey(key),
           !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return "[REDACTED]"
        }
        return SecretRedactor.redact(value)
    }

    public static func summary(from diagnostics: [String: String]) -> String {
        guard !diagnostics.isEmpty else {
            return L10n.string("diagnostics.empty")
        }
        return diagnostics.keys.sorted().map { key in
            "\(key): \(sanitizedValue(forKey: key, value: diagnostics[key] ?? ""))"
        }.joined(separator: "\n")
    }
}

/// Completed runtime diagnostics sheet with refresh, copy-summary action, and clean empty state.
public struct DiagnosticsView: View {
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.anulusIncreasedContrastOverride) private var contrastOverride
    @Environment(\.anulusReduceTransparencyOverride) private var reduceTransparencyOverride
    @Bindable var store: AppStore
    let onClose: () -> Void

    @State private var refreshing = false
    @State private var copiedSummary = false

    public init(store: AppStore, onClose: @escaping () -> Void) {
        self.store = store
        self.onClose = onClose
    }

    private var dark: Bool { colorScheme == .dark }
    private var increasedContrast: Bool { contrast == .increased || contrastOverride }
    private var reduceTransparency: Bool { systemReduceTransparency || reduceTransparencyOverride }
    private var hairline: CGFloat {
        ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast, reduceTransparency: reduceTransparency)
    }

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
        let diagnostics = store.overview.diagnostics

        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Text(L10n.string("diagnostics.title"))
                    .font(.system(size: 14.5, weight: .semibold))
                Spacer()
                Button {
                    Task {
                        refreshing = true
                        await store.refreshOverview()
                        refreshing = false
                    }
                } label: {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 12, weight: .medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(refreshing)
                .help(L10n.string("action.reload"))
                .accessibilityLabel(L10n.string("action.reload"))

                Button {
                    let summary = DiagnosticsFormatter.summary(from: diagnostics)
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(summary, forType: .string)
                    copiedSummary = true
                    Task {
                        try? await Task.sleep(for: .milliseconds(1200))
                        copiedSummary = false
                    }
                } label: {
                    HStack(spacing: 4) {
                        if copiedSummary {
                            Image(systemName: "checkmark")
                                .font(.system(size: 10.5, weight: .semibold))
                        }
                        Text(L10n.string("diagnostics.copy_summary"))
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(diagnostics.isEmpty)

                Button(L10n.string("action.close")) {
                    onClose()
                }
                .keyboardShortcut(.cancelAction)
                .controlSize(.small)
            }
            .padding(.horizontal, 18)
            .frame(height: 50)

            Rectangle()
                .fill(ChromePalette.subtleDivider(
                    dark: dark,
                    increasedContrast: increasedContrast,
                    reduceTransparency: reduceTransparency
                ))
                .frame(height: hairline)

            if diagnostics.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "checkmark.circle")
                        .font(.system(size: 26, weight: .light))
                        .foregroundStyle(ChromePalette.success(dark: dark))
                    Text(L10n.string("diagnostics.empty"))
                        .font(.system(size: 13))
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView(.vertical) {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(L10n.string("diagnostics.message"))
                            .font(.system(size: 12.5))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)

                        VStack(alignment: .leading, spacing: 0) {
                            let keys = diagnostics.keys.sorted()
                            ForEach(Array(keys.enumerated()), id: \.element) { idx, key in
                                if idx > 0 {
                                    Rectangle()
                                        .fill(ChromePalette.subtleDivider(
                                            dark: dark,
                                            increasedContrast: increasedContrast,
                                            reduceTransparency: reduceTransparency
                                        ))
                                        .frame(height: hairline)
                                }
                                HStack(alignment: .top, spacing: 10) {
                                    Text(key)
                                        .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                                        .foregroundStyle(.secondary)
                                        .frame(minWidth: 110, alignment: .leading)
                                    Text(DiagnosticsFormatter.sanitizedValue(
                                        forKey: key,
                                        value: diagnostics[key] ?? ""
                                    ))
                                        .font(.system(size: 11.5, design: .monospaced))
                                        .foregroundStyle(.primary)
                                        .textSelection(.enabled)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 8)
                            }
                        }
                        .background(
                            RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                                .fill(ChromePalette.codeSurface(
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    reduceTransparency: reduceTransparency
                                ))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: ChromeMetrics.cardRadius, style: .continuous)
                                .strokeBorder(
                                    ChromePalette.codeBorder(
                                        dark: dark,
                                        increasedContrast: increasedContrast,
                                        reduceTransparency: reduceTransparency
                                    ),
                                    lineWidth: hairline
                                )
                        )
                    }
                    .padding(18)
                }
            }
        }
        .frame(width: 560, height: 420)
        .background {
            if let fill = Self.resolvedSurfaceFill(
                dark: dark,
                increasedContrast: increasedContrast,
                reduceTransparency: reduceTransparency
            ) {
                fill.ignoresSafeArea()
            }
        }
    }
}
