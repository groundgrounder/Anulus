import AnulusCore
import AppKit
import CoreText
import SwiftUI

/// Fast, exact Unicode-scalar-to-UTF-16 mapper so Rust `char`-indexed spans never drift
/// across CJK characters, Emoji surrogate pairs, or combining sequences.
public struct ScalarUTF16Mapper: Sendable {
    private let utf16Offsets: [Int]

    public nonisolated init(_ text: String) {
        var offsets: [Int] = []
        offsets.reserveCapacity(text.unicodeScalars.count + 1)
        var cursor = 0
        for scalar in text.unicodeScalars {
            offsets.append(cursor)
            cursor += scalar.utf16.count
        }
        offsets.append(cursor)
        self.utf16Offsets = offsets
    }

    public nonisolated var scalarCount: Int {
        max(0, utf16Offsets.count - 1)
    }

    public nonisolated var utf16Length: Int {
        utf16Offsets.last ?? 0
    }

    public nonisolated func nsRange(scalarStart: Int, scalarEnd: Int) -> NSRange? {
        let count = scalarCount
        let start = min(max(0, scalarStart), count)
        let end = min(max(start, scalarEnd), count)
        guard start < end else { return nil }
        let uStart = utf16Offsets[start]
        let uEnd = utf16Offsets[end]
        guard uStart < uEnd else { return nil }
        return NSRange(location: uStart, length: uEnd - uStart)
    }

    public nonisolated func substring(of text: String, scalarStart: Int, scalarEnd: Int) -> String {
        guard let range = nsRange(scalarStart: scalarStart, scalarEnd: scalarEnd) else { return "" }
        return (text as NSString).substring(with: range)
    }
}

/// Shared native color palette for Core Text rich text, callouts, tables, syntax tokens, and Mermaid overlays.
public struct MarkdownVisualPalette: Sendable {
    public let bodyText: NSColor
    public let headingText: NSColor
    public let quoteText: NSColor
    public let mutedText: NSColor
    public let linkText: NSColor
    public let inlineCodeText: NSColor
    public let inlineCodeBackground: NSColor
    public let taskCheckedText: NSColor
    public let taskUncheckedText: NSColor

    public let syntaxKeyword: NSColor
    public let syntaxString: NSColor
    public let syntaxComment: NSColor
    public let syntaxNumber: NSColor
    public let syntaxHeading: NSColor

    public let diagramHoverFill: CGColor
    public let diagramHoverBorder: CGColor

    public nonisolated static func forTheme(dark: Bool, increasedContrast: Bool) -> MarkdownVisualPalette {
        if dark {
            return MarkdownVisualPalette(
                bodyText: NSColor(srgbRed: 0.922, green: 0.933, blue: 0.953, alpha: 1.0),
                headingText: NSColor(srgbRed: 0.969, green: 0.976, blue: 0.992, alpha: 1.0),
                quoteText: NSColor(srgbRed: 0.690, green: 0.725, blue: 0.780, alpha: 1.0),
                mutedText: NSColor(srgbRed: 0.620, green: 0.659, blue: 0.718, alpha: 1.0),
                linkText: NSColor(srgbRed: 0.494, green: 0.714, blue: 0.980, alpha: 1.0),
                inlineCodeText: NSColor(srgbRed: 0.925, green: 0.725, blue: 0.525, alpha: 1.0),
                inlineCodeBackground: NSColor(srgbRed: 1.0, green: 1.0, blue: 1.0, alpha: increasedContrast ? 0.14 : 0.085),
                taskCheckedText: NSColor(srgbRed: 0.435, green: 0.816, blue: 0.596, alpha: 1.0),
                taskUncheckedText: NSColor(srgbRed: 0.600, green: 0.640, blue: 0.700, alpha: 1.0),
                syntaxKeyword: NSColor(srgbRed: 0.824, green: 0.580, blue: 0.969, alpha: 1.0),
                syntaxString: NSColor(srgbRed: 0.518, green: 0.839, blue: 0.592, alpha: 1.0),
                syntaxComment: NSColor(srgbRed: 0.545, green: 0.588, blue: 0.655, alpha: 1.0),
                syntaxNumber: NSColor(srgbRed: 0.941, green: 0.694, blue: 0.439, alpha: 1.0),
                syntaxHeading: NSColor(srgbRed: 0.490, green: 0.706, blue: 1.000, alpha: 1.0),
                diagramHoverFill: CGColor(srgbRed: 0.45, green: 0.68, blue: 0.96, alpha: increasedContrast ? 0.22 : 0.14),
                diagramHoverBorder: CGColor(srgbRed: 0.56, green: 0.76, blue: 0.98, alpha: increasedContrast ? 0.92 : 0.78)
            )
        }
        return MarkdownVisualPalette(
            bodyText: NSColor(srgbRed: 0.110, green: 0.129, blue: 0.161, alpha: 1.0),
            headingText: NSColor(srgbRed: 0.075, green: 0.094, blue: 0.125, alpha: 1.0),
            quoteText: NSColor(srgbRed: 0.337, green: 0.376, blue: 0.427, alpha: 1.0),
            mutedText: NSColor(srgbRed: 0.388, green: 0.427, blue: 0.478, alpha: 1.0),
            linkText: NSColor(srgbRed: 0.086, green: 0.365, blue: 0.741, alpha: 1.0),
            inlineCodeText: NSColor(srgbRed: 0.545, green: 0.243, blue: 0.090, alpha: 1.0),
            inlineCodeBackground: NSColor(srgbRed: 0.059, green: 0.090, blue: 0.165, alpha: increasedContrast ? 0.10 : 0.055),
            taskCheckedText: NSColor(srgbRed: 0.118, green: 0.478, blue: 0.298, alpha: 1.0),
            taskUncheckedText: NSColor(srgbRed: 0.430, green: 0.465, blue: 0.515, alpha: 1.0),
            syntaxKeyword: NSColor(srgbRed: 0.545, green: 0.192, blue: 0.722, alpha: 1.0),
            syntaxString: NSColor(srgbRed: 0.137, green: 0.478, blue: 0.231, alpha: 1.0),
            syntaxComment: NSColor(srgbRed: 0.435, green: 0.475, blue: 0.535, alpha: 1.0),
            syntaxNumber: NSColor(srgbRed: 0.690, green: 0.353, blue: 0.063, alpha: 1.0),
            syntaxHeading: NSColor(srgbRed: 0.114, green: 0.341, blue: 0.722, alpha: 1.0),
            diagramHoverFill: CGColor(srgbRed: 0.14, green: 0.44, blue: 0.80, alpha: increasedContrast ? 0.16 : 0.10),
            diagramHoverBorder: CGColor(srgbRed: 0.14, green: 0.44, blue: 0.80, alpha: increasedContrast ? 0.88 : 0.72)
        )
    }

    public nonisolated func nsColor(for token: SyntaxTokenKind) -> NSColor {
        switch token {
        case .keyword: return syntaxKeyword
        case .string: return syntaxString
        case .comment: return syntaxComment
        case .number: return syntaxNumber
        case .heading: return syntaxHeading
        }
    }

    public nonisolated func swiftUIColor(for token: SyntaxTokenKind) -> Color {
        Color(nsColor: nsColor(for: token))
    }

    public nonisolated static func calloutAccent(for kind: CalloutKind, dark: Bool) -> Color {
        switch kind {
        case .note:
            return dark
                ? Color(red: 0.459, green: 0.698, blue: 0.980)
                : Color(red: 0.118, green: 0.427, blue: 0.816)
        case .tip:
            return ChromePalette.success(dark: dark)
        case .important:
            return dark
                ? Color(red: 0.745, green: 0.569, blue: 0.969)
                : Color(red: 0.471, green: 0.239, blue: 0.745)
        case .warning:
            return ChromePalette.amber(dark: dark)
        case .caution:
            return ChromePalette.danger(dark: dark)
        }
    }

    public nonisolated static func calloutIcon(for kind: CalloutKind) -> String {
        switch kind {
        case .note: return "info.circle"
        case .tip: return "lightbulb"
        case .important: return "exclamationmark.bubble"
        case .warning: return "exclamationmark.triangle"
        case .caution: return "flame"
        }
    }

    public static func calloutDefaultTitle(for kind: CalloutKind) -> String {
        switch kind {
        case .note: return L10n.string("markdown.callout.note")
        case .tip: return L10n.string("markdown.callout.tip")
        case .important: return L10n.string("markdown.callout.important")
        case .warning: return L10n.string("markdown.callout.warning")
        case .caution: return L10n.string("markdown.callout.caution")
        }
    }
}

/// Paragraph slice extracted from `RichTextBlockInfo` with paragraph-local scalar offsets.
public struct RichParagraphSlice: Equatable, Sendable {
    public let text: String
    public let spans: [InlineSpanInfo]
    public let links: [LinkSpanInfo]
    public let indentLevel: UInt8
    public let headingLevel: UInt8?
    public let isQuote: Bool
    public let isListItem: Bool
}

/// Builds `NSAttributedString` and paragraph slices from `AnulusCore.RichTextBlockInfo`.
public enum RichTextAttributedBuilder {
    public nonisolated static let linkScheme = "anulus-rich-link"

    public nonisolated static func slices(from block: RichTextBlockInfo) -> [RichParagraphSlice] {
        let mapper = ScalarUTF16Mapper(block.text)
        let totalScalars = mapper.scalarCount
        guard totalScalars > 0 else { return [] }

        let metas: [ParagraphInfo] = block.paragraphs.isEmpty
            ? [ParagraphInfo(
                start: 0,
                end: UInt64(totalScalars),
                indentLevel: 0,
                headingLevel: nil,
                isQuote: false,
                isListItem: false
            )]
            : block.paragraphs

        var out: [RichParagraphSlice] = []
        out.reserveCapacity(metas.count)
        for meta in metas {
            let pStart = min(Int(meta.start), totalScalars)
            let pEnd = min(Int(meta.end), totalScalars)
            guard pStart < pEnd else { continue }
            let paraText = mapper.substring(of: block.text, scalarStart: pStart, scalarEnd: pEnd)
            let localSpans: [InlineSpanInfo] = block.spans.compactMap { span in
                let s = Int(span.start)
                let e = Int(span.end)
                guard e > pStart, s < pEnd else { return nil }
                return InlineSpanInfo(
                    start: UInt64(max(0, s - pStart)),
                    end: UInt64(min(pEnd, e) - pStart),
                    kind: span.kind
                )
            }
            let localLinks: [LinkSpanInfo] = block.links.compactMap { link in
                let s = Int(link.start)
                let e = Int(link.end)
                guard e > pStart, s < pEnd else { return nil }
                return LinkSpanInfo(
                    start: UInt64(max(0, s - pStart)),
                    end: UInt64(min(pEnd, e) - pStart),
                    destination: link.destination,
                    target: link.target
                )
            }
            out.append(RichParagraphSlice(
                text: paraText,
                spans: localSpans,
                links: localLinks,
                indentLevel: meta.indentLevel,
                headingLevel: meta.headingLevel,
                isQuote: meta.isQuote,
                isListItem: meta.isListItem
            ))
        }
        return out
    }

    public nonisolated static func attributedString(
        for slice: RichParagraphSlice,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false
    ) -> NSAttributedString {
        let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
        let baseFontSize: CGFloat = {
            if let heading = slice.headingLevel {
                return headingSize(level: heading, compact: compact)
            }
            return compact ? 13.5 : 14.0
        }()
        let baseWeight: NSFont.Weight = {
            if let heading = slice.headingLevel {
                return heading <= 2 ? .bold : .semibold
            }
            return forceBold ? .semibold : .regular
        }()
        let baseFont = NSFont.systemFont(ofSize: baseFontSize, weight: baseWeight)
        let baseColor: NSColor = {
            if slice.headingLevel != nil { return palette.headingText }
            if slice.isQuote { return palette.quoteText }
            return palette.bodyText
        }()

        let paragraphStyle = NSMutableParagraphStyle()
        paragraphStyle.alignment = alignment
        paragraphStyle.lineSpacing = slice.headingLevel != nil ? 2.5 : (compact ? 4.0 : 5.0)
        paragraphStyle.lineBreakMode = .byWordWrapping

        let attributed = NSMutableAttributedString(
            string: slice.text,
            attributes: [
                .font: baseFont,
                .foregroundColor: baseColor,
                .paragraphStyle: paragraphStyle,
            ]
        )

        let mapper = ScalarUTF16Mapper(slice.text)
        let fontManager = NSFontManager.shared

        for span in slice.spans {
            guard let range = mapper.nsRange(scalarStart: Int(span.start), scalarEnd: Int(span.end)) else {
                continue
            }
            switch span.kind {
            case let .heading(level):
                let size = headingSize(level: level, compact: compact)
                let font = NSFont.systemFont(ofSize: size, weight: level <= 2 ? .bold : .semibold)
                attributed.addAttribute(.font, value: font, range: range)
                attributed.addAttribute(.foregroundColor, value: palette.headingText, range: range)

            case .bold:
                attributed.enumerateAttribute(.font, in: range) { value, subRange, _ in
                    let current = (value as? NSFont) ?? baseFont
                    let converted = fontManager.convert(current, toHaveTrait: .boldFontMask)
                    attributed.addAttribute(.font, value: converted, range: subRange)
                }

            case .italic:
                attributed.enumerateAttribute(.font, in: range) { value, subRange, _ in
                    let current = (value as? NSFont) ?? baseFont
                    let converted = fontManager.convert(current, toHaveTrait: .italicFontMask)
                    attributed.addAttribute(.font, value: converted, range: subRange)
                }

            case .strikethrough:
                attributed.addAttribute(.strikethroughStyle, value: NSUnderlineStyle.single.rawValue, range: range)
                attributed.addAttribute(.foregroundColor, value: palette.mutedText, range: range)

            case .inlineCode:
                let mono = NSFont.monospacedSystemFont(ofSize: max(11.5, baseFontSize - 1.5), weight: .regular)
                attributed.addAttribute(.font, value: mono, range: range)
                attributed.addAttribute(.foregroundColor, value: palette.inlineCodeText, range: range)
                attributed.addAttribute(.backgroundColor, value: palette.inlineCodeBackground, range: range)

            case .link:
                attributed.addAttribute(.foregroundColor, value: palette.linkText, range: range)
                attributed.addAttribute(
                    .underlineStyle,
                    value: NSUnderlineStyle.single.rawValue,
                    range: range
                )
                attributed.addAttribute(
                    .underlineColor,
                    value: palette.linkText.withAlphaComponent(0.35),
                    range: range
                )

            case .quote:
                attributed.addAttribute(.foregroundColor, value: palette.quoteText, range: range)

            case .muted:
                attributed.addAttribute(.foregroundColor, value: palette.mutedText, range: range)

            case .taskChecked:
                attributed.addAttribute(.foregroundColor, value: palette.taskCheckedText, range: range)

            case .taskUnchecked:
                attributed.addAttribute(.foregroundColor, value: palette.taskUncheckedText, range: range)
            }
        }

        for (index, link) in slice.links.enumerated() {
            guard let range = mapper.nsRange(scalarStart: Int(link.start), scalarEnd: Int(link.end)) else {
                continue
            }
            if let url = URL(string: "\(linkScheme)://idx/\(index)") {
                attributed.addAttribute(.link, value: url, range: range)
                let tooltip: String
                switch resolveClickAction(for: link) {
                case let .externalURL(target): tooltip = target.absoluteString
                case let .localDestination(path): tooltip = path
                }
                attributed.addAttribute(.toolTip, value: tooltip, range: range)
                attributed.addAttribute(.foregroundColor, value: palette.linkText, range: range)
                attributed.addAttribute(.underlineStyle, value: NSUnderlineStyle.single.rawValue, range: range)
                attributed.addAttribute(
                    .underlineColor,
                    value: palette.linkText.withAlphaComponent(0.35),
                    range: range
                )
                attributed.addAttribute(.cursor, value: NSCursor.pointingHand, range: range)
            }
        }

        return attributed
    }

    public nonisolated static func headingSize(level: UInt8, compact: Bool) -> CGFloat {
        let clamped = min(max(Int(level), 1), 6)
        if compact {
            let sizes: [CGFloat] = [17.0, 15.5, 14.5, 13.5, 13.0, 12.5]
            return sizes[clamped - 1]
        }
        let sizes: [CGFloat] = [20.0, 17.5, 15.5, 14.5, 13.5, 13.0]
        return sizes[clamped - 1]
    }

    /// Resolves a clicked `LinkSpanInfo` into either an external URL or a local target string.
    public nonisolated static func resolveClickAction(for link: LinkSpanInfo) -> RichLinkAction {
        if let target = link.target {
            switch target {
            case let .externalUri(uri):
                if let url = validatedExternalURL(uri) {
                    return .externalURL(url)
                }
                return .localDestination(link.destination)
            case let .localPath(path, line, _):
                if let line {
                    return .localDestination("\(path):\(line)")
                }
                return .localDestination(path)
            }
        }
        if let url = validatedExternalURL(link.destination) {
            return .externalURL(url)
        }
        return .localDestination(link.destination)
    }

    public nonisolated static func validatedExternalURL(_ raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              !trimmed.contains(where: { $0.isNewline || $0 == "\0" }),
              let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https" || scheme == "mailto" else {
            return nil
        }
        return url
    }
}

public enum RichLinkAction: Equatable, Sendable {
    case externalURL(URL)
    case localDestination(String)
}

/// Non-editable, selectable, scroll-passthrough AppKit/Core Text view for a single rich paragraph.
public struct RichTextParagraphView: NSViewRepresentable {
    let slice: RichParagraphSlice
    let compact: Bool
    let dark: Bool
    let increasedContrast: Bool
    var alignment: NSTextAlignment = .natural
    var forceBold: Bool = false
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?

    public init(
        slice: RichParagraphSlice,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false,
        onOpenLink: @escaping (String) -> Void,
        onOpenExternalURL: ((URL) -> Void)? = nil
    ) {
        self.slice = slice
        self.compact = compact
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.alignment = alignment
        self.forceBold = forceBold
        self.onOpenLink = onOpenLink
        self.onOpenExternalURL = onOpenExternalURL
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    public func makeNSView(context: Context) -> RichParagraphTextView {
        let storage = context.coordinator.textStorage
        let layoutManager = NSLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 480, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = false
        layoutManager.addTextContainer(container)
        storage.addLayoutManager(layoutManager)

        let textView = RichParagraphTextView(frame: .zero, textContainer: container)
        textView.delegate = context.coordinator
        textView.isEditable = false
        textView.isSelectable = true
        textView.isRichText = true
        textView.drawsBackground = false
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = false
        textView.textContainerInset = .zero
        textView.importsGraphics = false
        textView.allowsUndo = false
        textView.isAutomaticLinkDetectionEnabled = false
        textView.isAutomaticDataDetectionEnabled = false
        textView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        textView.setContentHuggingPriority(.required, for: .vertical)

        context.coordinator.applyContent(to: textView)
        return textView
    }

    public func updateNSView(_ textView: RichParagraphTextView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.applyContent(to: textView)
    }

    public func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView textView: RichParagraphTextView,
        context: Context
    ) -> CGSize? {
        context.coordinator.parent = self
        context.coordinator.applyContent(to: textView)
        let targetWidth: CGFloat
        if let proposed = proposal.width, proposed.isFinite, proposed > 1 {
            targetWidth = proposed
        } else {
            let natural = textView.naturalSingleLineWidth()
            targetWidth = max(40, natural)
        }
        let height = textView.measureHeight(forWidth: targetWidth)
        return CGSize(width: targetWidth, height: max(16, ceil(height)))
    }

    @MainActor
    public final class Coordinator: NSObject, NSTextViewDelegate {
        let textStorage = NSTextStorage()
        var parent: RichTextParagraphView
        private var lastRenderKey: RenderKey?

        private struct RenderKey: Equatable {
            let slice: RichParagraphSlice
            let compact: Bool
            let dark: Bool
            let increasedContrast: Bool
            let alignment: NSTextAlignment
            let forceBold: Bool
        }

        init(parent: RichTextParagraphView) {
            self.parent = parent
        }

        func applyContent(to textView: RichParagraphTextView) {
            let key = RenderKey(
                slice: parent.slice,
                compact: parent.compact,
                dark: parent.dark,
                increasedContrast: parent.increasedContrast,
                alignment: parent.alignment,
                forceBold: parent.forceBold
            )
            guard key != lastRenderKey else { return }
            lastRenderKey = key

            let palette = MarkdownVisualPalette.forTheme(
                dark: parent.dark,
                increasedContrast: parent.increasedContrast
            )
            textView.linkTextAttributes = [
                .foregroundColor: palette.linkText,
                .underlineStyle: NSUnderlineStyle.single.rawValue,
                .underlineColor: palette.linkText.withAlphaComponent(0.35),
                .cursor: NSCursor.pointingHand,
            ]
            let attributed = RichTextAttributedBuilder.attributedString(
                for: parent.slice,
                compact: parent.compact,
                dark: parent.dark,
                increasedContrast: parent.increasedContrast,
                alignment: parent.alignment,
                forceBold: parent.forceBold
            )
            textView.textStorage?.setAttributedString(attributed)
            textView.invalidateIntrinsicContentSize()
        }

        public func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
            let url: URL?
            if let asURL = link as? URL {
                url = asURL
            } else if let asString = link as? String {
                url = URL(string: asString)
            } else {
                url = nil
            }
            guard let url else { return false }
            if url.scheme == RichTextAttributedBuilder.linkScheme,
               let index = Int(url.lastPathComponent),
               index >= 0, index < parent.slice.links.count {
                let linkSpan = parent.slice.links[index]
                switch RichTextAttributedBuilder.resolveClickAction(for: linkSpan) {
                case let .externalURL(external):
                    if let handler = parent.onOpenExternalURL {
                        handler(external)
                    } else {
                        NSWorkspace.shared.open(external)
                    }
                case let .localDestination(destination):
                    parent.onOpenLink(destination)
                }
                return true
            }
            if let external = RichTextAttributedBuilder.validatedExternalURL(url.absoluteString) {
                if let handler = parent.onOpenExternalURL {
                    handler(external)
                } else {
                    NSWorkspace.shared.open(external)
                }
                return true
            }
            return false
        }
    }
}

/// Embedded read-only Core Text / TextKit text view that passes scroll events to enclosing `ScrollView`.
public final class RichParagraphTextView: NSTextView {
    public override func scrollWheel(with event: NSEvent) {
        nextResponder?.scrollWheel(with: event)
    }

    public func naturalSingleLineWidth() -> CGFloat {
        guard let storage = textStorage, storage.length > 0 else { return 0 }
        let framesetter = CTFramesetterCreateWithAttributedString(storage)
        let suggested = CTFramesetterSuggestFrameSizeWithConstraints(
            framesetter,
            CFRange(location: 0, length: 0),
            nil,
            CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude),
            nil
        )
        return ceil(suggested.width) + 2
    }

    public func measureHeight(forWidth width: CGFloat) -> CGFloat {
        guard let container = textContainer, let layoutManager else { return 18 }
        let clamped = max(24, width)
        if abs(container.containerSize.width - clamped) > 0.25 {
            container.containerSize = NSSize(width: clamped, height: CGFloat.greatestFiniteMagnitude)
        }
        layoutManager.ensureLayout(for: container)
        let used = layoutManager.usedRect(for: container)
        return max(16, ceil(used.height))
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        if let container = textContainer, newSize.width > 1 {
            let target = NSSize(width: newSize.width, height: CGFloat.greatestFiniteMagnitude)
            if abs(container.containerSize.width - target.width) > 0.25 {
                container.containerSize = target
            }
        }
    }
}

/// Renders an entire `RichTextBlockInfo` with blockquote grouping, nested list indentation, and native selection.
public struct RichTextBlockView: View {
    let block: RichTextBlockInfo
    let compact: Bool
    let dark: Bool
    let increasedContrast: Bool
    var alignment: NSTextAlignment = .natural
    var forceBold: Bool = false
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?

    public init(
        block: RichTextBlockInfo,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false,
        onOpenLink: @escaping (String) -> Void,
        onOpenExternalURL: ((URL) -> Void)? = nil
    ) {
        self.block = block
        self.compact = compact
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.alignment = alignment
        self.forceBold = forceBold
        self.onOpenLink = onOpenLink
        self.onOpenExternalURL = onOpenExternalURL
    }

    private enum GroupedItem: Identifiable {
        case paragraph(id: Int, slice: RichParagraphSlice)
        case quoteGroup(id: Int, indentLevel: UInt8, slices: [RichParagraphSlice])

        var id: Int {
            switch self {
            case let .paragraph(id, _): return id
            case let .quoteGroup(id, _, _): return id
            }
        }
    }

    public var body: some View {
        let groups = groupedItems(from: RichTextAttributedBuilder.slices(from: block))
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(groups.enumerated()), id: \.element.id) { index, item in
                let isFirst = index == 0
                let isLast = index + 1 == groups.count
                switch item {
                case let .paragraph(_, slice):
                    let spacing = verticalMargins(for: slice, isFirst: isFirst, isLast: isLast)
                    RichTextParagraphView(
                        slice: slice,
                        compact: compact,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        alignment: alignment,
                        forceBold: forceBold,
                        onOpenLink: onOpenLink,
                        onOpenExternalURL: onOpenExternalURL
                    )
                    .padding(.leading, CGFloat(slice.indentLevel) * 16)
                    .padding(.top, spacing.top)
                    .padding(.bottom, spacing.bottom)

                case let .quoteGroup(_, indentLevel, slices):
                    HStack(alignment: .top, spacing: 10) {
                        RoundedRectangle(cornerRadius: 1, style: .continuous)
                            .fill(ChromePalette.guideLine(dark: dark, increasedContrast: increasedContrast))
                            .frame(width: 2)
                        VStack(alignment: .leading, spacing: compact ? 3 : 5) {
                            ForEach(Array(slices.enumerated()), id: \.offset) { _, slice in
                                RichTextParagraphView(
                                    slice: slice,
                                    compact: compact,
                                    dark: dark,
                                    increasedContrast: increasedContrast,
                                    alignment: alignment,
                                    forceBold: forceBold,
                                    onOpenLink: onOpenLink,
                                    onOpenExternalURL: onOpenExternalURL
                                )
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .padding(.leading, CGFloat(indentLevel) * 14)
                    .padding(.top, isFirst ? 0 : (compact ? 4 : 6))
                    .padding(.bottom, isLast ? 0 : (compact ? 4 : 6))
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func groupedItems(from slices: [RichParagraphSlice]) -> [GroupedItem] {
        var result: [GroupedItem] = []
        var quoteBuffer: [RichParagraphSlice] = []
        var quoteIndent: UInt8 = 0
        var nextId = 0

        func flushQuotes() {
            guard !quoteBuffer.isEmpty else { return }
            result.append(.quoteGroup(id: nextId, indentLevel: quoteIndent, slices: quoteBuffer))
            nextId += 1
            quoteBuffer.removeAll()
        }

        for slice in slices {
            if slice.isQuote {
                let effectiveIndent = slice.indentLevel > 0 ? slice.indentLevel - 1 : 0
                if !quoteBuffer.isEmpty && quoteIndent != effectiveIndent {
                    flushQuotes()
                }
                quoteIndent = effectiveIndent
                quoteBuffer.append(slice)
            } else {
                flushQuotes()
                result.append(.paragraph(id: nextId, slice: slice))
                nextId += 1
            }
        }
        flushQuotes()
        return result
    }

    private func verticalMargins(
        for slice: RichParagraphSlice,
        isFirst: Bool,
        isLast: Bool
    ) -> (top: CGFloat, bottom: CGFloat) {
        var top: CGFloat
        var bottom: CGFloat
        if let heading = slice.headingLevel {
            let idx = min(max(Int(heading), 1), 6) - 1
            let table: [(CGFloat, CGFloat)] = compact
                ? [(8, 4), (7, 3), (5, 3), (4, 2), (3, 2), (2, 2)]
                : [(12, 6), (10, 5), (8, 4), (6, 3), (5, 2), (4, 2)]
            (top, bottom) = table[idx]
        } else if slice.isListItem {
            (top, bottom) = compact ? (1, 3) : (2, 4)
        } else {
            (top, bottom) = compact ? (2, 5) : (3, 7)
        }
        if isFirst { top = 0 }
        if isLast { bottom = 0 }
        return (top, bottom)
    }
}
