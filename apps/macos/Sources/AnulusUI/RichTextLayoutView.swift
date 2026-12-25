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

public extension NSAttributedString.Key {
    /// Marks inline code spans for custom continuous 4.5pt rounded-pill drawing in `RichInlinePillLayoutManager`.
    static let anulusInlineCodePill = NSAttributedString.Key("AnulusInlineCodePill")
    /// Marks blockquote paragraphs with their 1-based bar depth for continuous left-bar drawing.
    static let anulusQuoteDepth = NSAttributedString.Key("AnulusQuoteDepth")
}

/// Shared native color palette for Core Text rich text, callouts, tables, syntax tokens, and Mermaid overlays.
/// Syntax tokens and inline-code pills use three-state (Light / Dark / Increased Contrast) calibrated OKLCH hues.
public struct MarkdownVisualPalette: Sendable {
    public let bodyText: NSColor
    public let headingText: NSColor
    public let quoteText: NSColor
    public let mutedText: NSColor
    public let linkText: NSColor
    public let inlineCodeText: NSColor
    public let inlineCodeBackground: NSColor
    public let inlineCodeBorder: NSColor
    public let inlineCodeBorderWidth: CGFloat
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
                bodyText: increasedContrast
                    ? ColorMath.oklch(l: 0.96, c: 0.006, h: 255)
                    : ColorMath.oklch(l: 0.92, c: 0.008, h: 255),
                headingText: ColorMath.oklch(l: increasedContrast ? 0.99 : 0.96, c: 0.006, h: 255),
                quoteText: ColorMath.oklch(l: increasedContrast ? 0.80 : 0.72, c: 0.012, h: 255),
                mutedText: ColorMath.oklch(l: increasedContrast ? 0.74 : 0.65, c: 0.012, h: 255),
                linkText: ColorMath.oklch(l: increasedContrast ? 0.84 : 0.76, c: 0.115, h: 252),
                inlineCodeText: increasedContrast
                    ? ColorMath.oklch(l: 0.94, c: 0.024, h: 48)
                    : ColorMath.oklch(l: 0.89, c: 0.032, h: 48),
                inlineCodeBackground: increasedContrast
                    ? ColorMath.oklch(l: 0.295, c: 0.012, h: 260, alpha: 0.96)
                    : ColorMath.oklch(l: 0.265, c: 0.010, h: 260, alpha: 0.92),
                inlineCodeBorder: increasedContrast
                    ? ColorMath.oklch(l: 0.58, c: 0.016, h: 260, alpha: 0.90)
                    : ColorMath.oklch(l: 0.39, c: 0.014, h: 260, alpha: 0.72),
                inlineCodeBorderWidth: increasedContrast ? 0.75 : 0.5,
                taskCheckedText: ColorMath.oklch(l: increasedContrast ? 0.82 : 0.75, c: 0.115, h: 154),
                taskUncheckedText: ColorMath.oklch(l: increasedContrast ? 0.72 : 0.63, c: 0.012, h: 255),
                syntaxKeyword: increasedContrast
                    ? ColorMath.oklch(l: 0.87, c: 0.105, h: 286)
                    : ColorMath.oklch(l: 0.80, c: 0.105, h: 286),
                syntaxString: increasedContrast
                    ? ColorMath.oklch(l: 0.87, c: 0.100, h: 154)
                    : ColorMath.oklch(l: 0.80, c: 0.095, h: 154),
                syntaxComment: increasedContrast
                    ? ColorMath.oklch(l: 0.75, c: 0.012, h: 260)
                    : ColorMath.oklch(l: 0.66, c: 0.014, h: 260),
                syntaxNumber: increasedContrast
                    ? ColorMath.oklch(l: 0.87, c: 0.105, h: 18)
                    : ColorMath.oklch(l: 0.79, c: 0.108, h: 18),
                syntaxHeading: increasedContrast
                    ? ColorMath.oklch(l: 0.87, c: 0.100, h: 252)
                    : ColorMath.oklch(l: 0.80, c: 0.100, h: 252),
                diagramHoverFill: CGColor(srgbRed: 0.45, green: 0.68, blue: 0.96, alpha: increasedContrast ? 0.22 : 0.14),
                diagramHoverBorder: CGColor(srgbRed: 0.56, green: 0.76, blue: 0.98, alpha: increasedContrast ? 0.92 : 0.78)
            )
        }
        return MarkdownVisualPalette(
            bodyText: increasedContrast
                ? ColorMath.oklch(l: 0.16, c: 0.010, h: 255)
                : ColorMath.oklch(l: 0.24, c: 0.012, h: 255),
            headingText: ColorMath.oklch(l: increasedContrast ? 0.13 : 0.19, c: 0.012, h: 255),
            quoteText: ColorMath.oklch(l: increasedContrast ? 0.34 : 0.43, c: 0.014, h: 255),
            mutedText: ColorMath.oklch(l: increasedContrast ? 0.38 : 0.48, c: 0.014, h: 255),
            linkText: ColorMath.oklch(l: increasedContrast ? 0.34 : 0.44, c: 0.135, h: 252),
            inlineCodeText: increasedContrast
                ? ColorMath.oklch(l: 0.25, c: 0.068, h: 36)
                : ColorMath.oklch(l: 0.34, c: 0.064, h: 36),
            inlineCodeBackground: increasedContrast
                ? ColorMath.oklch(l: 0.928, c: 0.009, h: 255, alpha: 0.96)
                : ColorMath.oklch(l: 0.954, c: 0.006, h: 255, alpha: 0.94),
            inlineCodeBorder: increasedContrast
                ? ColorMath.oklch(l: 0.58, c: 0.014, h: 255, alpha: 0.85)
                : ColorMath.oklch(l: 0.855, c: 0.010, h: 255, alpha: 0.80),
            inlineCodeBorderWidth: increasedContrast ? 0.75 : 0.5,
            taskCheckedText: ColorMath.oklch(l: increasedContrast ? 0.34 : 0.44, c: 0.105, h: 154),
            taskUncheckedText: ColorMath.oklch(l: increasedContrast ? 0.40 : 0.50, c: 0.014, h: 255),
            syntaxKeyword: increasedContrast
                ? ColorMath.oklch(l: 0.31, c: 0.125, h: 286)
                : ColorMath.oklch(l: 0.43, c: 0.122, h: 286),
            syntaxString: increasedContrast
                ? ColorMath.oklch(l: 0.31, c: 0.095, h: 154)
                : ColorMath.oklch(l: 0.43, c: 0.098, h: 154),
            syntaxComment: increasedContrast
                ? ColorMath.oklch(l: 0.43, c: 0.012, h: 255)
                : ColorMath.oklch(l: 0.53, c: 0.014, h: 255),
            syntaxNumber: increasedContrast
                ? ColorMath.oklch(l: 0.32, c: 0.115, h: 18)
                : ColorMath.oklch(l: 0.44, c: 0.118, h: 18),
            syntaxHeading: increasedContrast
                ? ColorMath.oklch(l: 0.31, c: 0.118, h: 252)
                : ColorMath.oklch(l: 0.43, c: 0.115, h: 252),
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

    public nonisolated static func calloutAccent(
        for kind: CalloutKind,
        dark: Bool,
        increasedContrast: Bool = false
    ) -> Color {
        if increasedContrast {
            switch kind {
            case .note:
                return dark
                    ? Color(red: 0.620, green: 0.810, blue: 1.000)
                    : Color(red: 0.050, green: 0.270, blue: 0.620)
            case .tip:
                return dark
                    ? Color(red: 0.440, green: 0.880, blue: 0.620)
                    : Color(red: 0.060, green: 0.380, blue: 0.190)
            case .important:
                return dark
                    ? Color(red: 0.840, green: 0.700, blue: 1.000)
                    : Color(red: 0.340, green: 0.130, blue: 0.580)
            case .warning:
                return dark
                    ? Color(red: 0.980, green: 0.770, blue: 0.380)
                    : Color(red: 0.560, green: 0.310, blue: 0.020)
            case .caution:
                return dark
                    ? Color(red: 1.000, green: 0.560, blue: 0.530)
                    : Color(red: 0.620, green: 0.100, blue: 0.080)
            }
        }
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

        let spansAreSorted = isNonDecreasing(block.spans, key: \.start)
        let linksAreSorted = isNonDecreasing(block.links, key: \.start)
        let metasAreSorted = isNonDecreasing(metas, key: \.start)

        // Preserve original relative order when sorting is needed for out-of-order inputs.
        let orderedSpans: [(order: Int, span: InlineSpanInfo)] = {
            if spansAreSorted {
                return block.spans.enumerated().map { ($0.offset, $0.element) }
            }
            return block.spans.enumerated().map { ($0.offset, $0.element) }.sorted {
                if $0.span.start != $1.span.start { return $0.span.start < $1.span.start }
                return $0.order < $1.order
            }
        }()
        let orderedLinks: [(order: Int, link: LinkSpanInfo)] = {
            if linksAreSorted {
                return block.links.enumerated().map { ($0.offset, $0.element) }
            }
            return block.links.enumerated().map { ($0.offset, $0.element) }.sorted {
                if $0.link.start != $1.link.start { return $0.link.start < $1.link.start }
                return $0.order < $1.order
            }
        }()
        let orderedMetas: [(order: Int, meta: ParagraphInfo)] = {
            if metasAreSorted {
                return metas.enumerated().map { ($0.offset, $0.element) }
            }
            return metas.enumerated().map { ($0.offset, $0.element) }.sorted {
                if $0.meta.start != $1.meta.start { return $0.meta.start < $1.meta.start }
                return $0.order < $1.order
            }
        }()

        var spanCursor = 0
        var activeSpans: [(order: Int, span: InlineSpanInfo)] = []
        var linkCursor = 0
        var activeLinks: [(order: Int, link: LinkSpanInfo)] = []

        var slots: [RichParagraphSlice?] = Array(repeating: nil, count: metas.count)

        for (metaOrder, meta) in orderedMetas {
            let pStart = min(Int(meta.start), totalScalars)
            let pEnd = min(Int(meta.end), totalScalars)
            guard pStart < pEnd else { continue }

            activeSpans.removeAll { Int($0.span.end) <= pStart }
            while spanCursor < orderedSpans.count && Int(orderedSpans[spanCursor].span.start) < pEnd {
                let candidate = orderedSpans[spanCursor]
                spanCursor += 1
                if Int(candidate.span.end) > pStart {
                    activeSpans.append(candidate)
                }
            }

            activeLinks.removeAll { Int($0.link.end) <= pStart }
            while linkCursor < orderedLinks.count && Int(orderedLinks[linkCursor].link.start) < pEnd {
                let candidate = orderedLinks[linkCursor]
                linkCursor += 1
                if Int(candidate.link.end) > pStart {
                    activeLinks.append(candidate)
                }
            }

            let paraText = mapper.substring(of: block.text, scalarStart: pStart, scalarEnd: pEnd)
            let localSpansSource = spansAreSorted
                ? activeSpans
                : activeSpans.sorted { $0.order < $1.order }
            let localSpans: [InlineSpanInfo] = localSpansSource.map { entry in
                let s = Int(entry.span.start)
                let e = Int(entry.span.end)
                return InlineSpanInfo(
                    start: UInt64(max(0, s - pStart)),
                    end: UInt64(min(pEnd, e) - pStart),
                    kind: entry.span.kind
                )
            }
            let localLinksSource = linksAreSorted
                ? activeLinks
                : activeLinks.sorted { $0.order < $1.order }
            let localLinks: [LinkSpanInfo] = localLinksSource.map { entry in
                let s = Int(entry.link.start)
                let e = Int(entry.link.end)
                return LinkSpanInfo(
                    start: UInt64(max(0, s - pStart)),
                    end: UInt64(min(pEnd, e) - pStart),
                    destination: entry.link.destination,
                    target: entry.link.target
                )
            }
            slots[metaOrder] = RichParagraphSlice(
                text: paraText,
                spans: localSpans,
                links: localLinks,
                indentLevel: meta.indentLevel,
                headingLevel: meta.headingLevel,
                isQuote: meta.isQuote,
                isListItem: meta.isListItem
            )
        }
        return slots.compactMap { $0 }
    }

    private nonisolated static func isNonDecreasing<T>(_ items: [T], key: (T) -> UInt64) -> Bool {
        guard items.count > 1 else { return true }
        var prev = key(items[0])
        for idx in 1..<items.count {
            let cur = key(items[idx])
            if cur < prev { return false }
            prev = cur
        }
        return true
    }

    /// Lightweight SwiftUI `AttributedString` builder used by virtualized large tables (`rows.count > 50`)
    /// to avoid mounting thousands of AppKit `NSTextView` instances while preserving styling and links.
    public nonisolated static func swiftUIAttributedString(
        for block: RichTextBlockInfo,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        forceBold: Bool = false
    ) -> (attributedString: AttributedString, links: [LinkSpanInfo]) {
        guard !block.text.isEmpty else { return (AttributedString(), []) }
        let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
        let baseFontSize: CGFloat = compact ? 13.5 : 14.0
        var attributed = AttributedString(block.text)
        attributed.font = .system(size: baseFontSize, weight: forceBold ? .semibold : .regular)
        attributed.foregroundColor = Color(nsColor: palette.bodyText)

        let scalars = block.text.unicodeScalars
        var scalarIndices: [String.UnicodeScalarView.Index] = []
        scalarIndices.reserveCapacity(scalars.count + 1)
        var cursor = scalars.startIndex
        while cursor < scalars.endIndex {
            scalarIndices.append(cursor)
            cursor = scalars.index(after: cursor)
        }
        scalarIndices.append(scalars.endIndex)
        let scalarCount = scalarIndices.count - 1

        func attrRange(start: UInt64, end: UInt64) -> Range<AttributedString.Index>? {
            let s = min(max(0, Int(start)), scalarCount)
            let e = min(max(s, Int(end)), scalarCount)
            guard s < e,
                  let aStart = AttributedString.Index(scalarIndices[s], within: attributed),
                  let aEnd = AttributedString.Index(scalarIndices[e], within: attributed) else {
                return nil
            }
            return aStart..<aEnd
        }

        for span in block.spans {
            guard let range = attrRange(start: span.start, end: span.end) else { continue }
            switch span.kind {
            case let .heading(level):
                let size = headingSize(level: level, compact: compact)
                attributed[range].font = .system(size: size, weight: level <= 2 ? .bold : .semibold)
                attributed[range].foregroundColor = Color(nsColor: palette.headingText)
            case .bold:
                attributed[range].inlinePresentationIntent = .stronglyEmphasized
            case .italic:
                attributed[range].inlinePresentationIntent = .emphasized
            case .strikethrough:
                attributed[range].strikethroughStyle = .single
                attributed[range].foregroundColor = Color(nsColor: palette.mutedText)
            case .inlineCode:
                attributed[range].font = .system(size: max(11.5, baseFontSize - 1.5), design: .monospaced)
                attributed[range].foregroundColor = Color(nsColor: palette.inlineCodeText)
                attributed[range].backgroundColor = Color(nsColor: palette.inlineCodeBackground)
            case .link:
                attributed[range].foregroundColor = Color(nsColor: palette.linkText)
                attributed[range].underlineStyle = .single
            case .quote:
                attributed[range].foregroundColor = Color(nsColor: palette.quoteText)
            case .muted:
                attributed[range].foregroundColor = Color(nsColor: palette.mutedText)
            case .taskChecked:
                attributed[range].foregroundColor = Color(nsColor: palette.taskCheckedText)
            case .taskUnchecked:
                attributed[range].foregroundColor = Color(nsColor: palette.taskUncheckedText)
            }
        }

        for (index, link) in block.links.enumerated() {
            guard let range = attrRange(start: link.start, end: link.end),
                  let url = URL(string: "\(linkScheme)://idx/\(index)") else { continue }
            attributed[range].link = url
            attributed[range].foregroundColor = Color(nsColor: palette.linkText)
            attributed[range].underlineStyle = .single
        }

        return (attributed, block.links)
    }

    public nonisolated static func attributedString(
        for slice: RichParagraphSlice,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false
    ) -> NSAttributedString {
        buildAttributedSlice(
            slice,
            compact: compact,
            dark: dark,
            increasedContrast: increasedContrast,
            alignment: alignment,
            forceBold: forceBold,
            linkIndexOffset: 0
        )
    }

    public nonisolated static func attributedString(
        for block: RichTextBlockInfo,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false
    ) -> (attributedString: NSAttributedString, links: [LinkSpanInfo]) {
        let slices = slices(from: block)
        guard !slices.isEmpty else {
            return (NSAttributedString(), [])
        }
        let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
        let merged = NSMutableAttributedString()
        var flattenedLinks: [LinkSpanInfo] = []
        var scalarCursor = 0

        for (index, slice) in slices.enumerated() {
            let isFirst = index == 0
            let isLast = index + 1 == slices.count
            let quoteIndent: UInt8? = slice.isQuote ? (slice.indentLevel > 0 ? slice.indentLevel - 1 : 0) : nil
            let prevQuoteIndent: UInt8? = index > 0 && slices[index - 1].isQuote
                ? (slices[index - 1].indentLevel > 0 ? slices[index - 1].indentLevel - 1 : 0)
                : nil
            let nextQuoteIndent: UInt8? = index + 1 < slices.count && slices[index + 1].isQuote
                ? (slices[index + 1].indentLevel > 0 ? slices[index + 1].indentLevel - 1 : 0)
                : nil

            let spacing: (top: CGFloat, bottom: CGFloat)
            let indent: CGFloat
            let quoteDepth: Int?
            if let currentQuote = quoteIndent {
                let startsGroup = prevQuoteIndent != currentQuote
                let endsGroup = nextQuoteIndent != currentQuote
                spacing = (
                    top: startsGroup ? (isFirst ? 0 : (compact ? 4 : 6)) : 0,
                    bottom: endsGroup ? (isLast ? 0 : (compact ? 4 : 6)) : (compact ? 3 : 5)
                )
                indent = CGFloat(currentQuote) * 14.0 + 12.0
                quoteDepth = Int(currentQuote) + 1
            } else {
                spacing = verticalMargins(for: slice, isFirst: isFirst, isLast: isLast, compact: compact)
                indent = CGFloat(slice.indentLevel) * 16.0
                quoteDepth = nil
            }

            let paragraphStyle = NSMutableParagraphStyle()
            paragraphStyle.alignment = alignment
            paragraphStyle.lineSpacing = slice.headingLevel != nil ? 3.0 : (compact ? 4.5 : 5.5)
            paragraphStyle.lineBreakMode = .byWordWrapping
            paragraphStyle.paragraphSpacingBefore = spacing.top
            paragraphStyle.paragraphSpacing = spacing.bottom
            paragraphStyle.firstLineHeadIndent = indent
            paragraphStyle.headIndent = indent

            let sliceAttr = NSMutableAttributedString(
                attributedString: buildAttributedSlice(
                    slice,
                    compact: compact,
                    dark: dark,
                    increasedContrast: increasedContrast,
                    alignment: alignment,
                    forceBold: forceBold,
                    linkIndexOffset: flattenedLinks.count
                )
            )
            let sliceRange = NSRange(location: 0, length: sliceAttr.length)
            sliceAttr.addAttribute(.paragraphStyle, value: paragraphStyle, range: sliceRange)
            if let quoteDepth {
                sliceAttr.addAttribute(.anulusQuoteDepth, value: quoteDepth, range: sliceRange)
            }
            merged.append(sliceAttr)

            for link in slice.links {
                flattenedLinks.append(LinkSpanInfo(
                    start: UInt64(scalarCursor) + link.start,
                    end: UInt64(scalarCursor) + link.end,
                    destination: link.destination,
                    target: link.target
                ))
            }
            scalarCursor += slice.text.unicodeScalars.count

            if !isLast {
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
                var newlineAttrs: [NSAttributedString.Key: Any] = [
                    .font: NSFont.systemFont(ofSize: baseFontSize, weight: baseWeight),
                    .foregroundColor: slice.headingLevel != nil
                        ? palette.headingText
                        : (slice.isQuote ? palette.quoteText : palette.bodyText),
                    .paragraphStyle: paragraphStyle,
                ]
                if let quoteDepth {
                    newlineAttrs[.anulusQuoteDepth] = quoteDepth
                }
                merged.append(NSAttributedString(string: "\n", attributes: newlineAttrs))
                scalarCursor += 1
            }
        }

        return (merged, flattenedLinks)
    }

    public nonisolated static func verticalMargins(
        for slice: RichParagraphSlice,
        isFirst: Bool,
        isLast: Bool,
        compact: Bool
    ) -> (top: CGFloat, bottom: CGFloat) {
        var top: CGFloat
        var bottom: CGFloat
        if let heading = slice.headingLevel {
            let idx = min(max(Int(heading), 1), 6) - 1
            let table: [(CGFloat, CGFloat)] = compact
                ? [(10, 5), (8, 4), (6, 3), (5, 3), (4, 2), (3, 2)]
                : [(14, 7), (12, 6), (9, 4.5), (7, 3.5), (5.5, 3), (4.5, 2.5)]
            (top, bottom) = table[idx]
        } else if slice.isListItem {
            (top, bottom) = compact ? (1.5, 3.5) : (2, 4.5)
        } else {
            (top, bottom) = compact ? (2.5, 6) : (3.5, 8)
        }
        if isFirst { top = 0 }
        if isLast { bottom = 0 }
        return (top, bottom)
    }

    private nonisolated static func buildAttributedSlice(
        _ slice: RichParagraphSlice,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment,
        forceBold: Bool,
        linkIndexOffset: Int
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
        paragraphStyle.lineSpacing = slice.headingLevel != nil ? 3.0 : (compact ? 4.5 : 5.5)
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
                attributed.addAttribute(.anulusInlineCodePill, value: true, range: range)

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
            if let url = URL(string: "\(linkScheme)://idx/\(linkIndexOffset + index)") {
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
            let sizes: [CGFloat] = [18.0, 16.0, 14.5, 13.5, 13.0, 12.5]
            return sizes[clamped - 1]
        }
        let sizes: [CGFloat] = [22.0, 18.5, 16.0, 14.5, 13.5, 13.0]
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
        let layoutManager = RichInlinePillLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 480, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = false
        layoutManager.addTextContainer(container)
        context.coordinator.textStorage.addLayoutManager(layoutManager)

        let textView = RichParagraphTextView.makeReadOnly(textContainer: container, delegate: context.coordinator)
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
            if let pillLayout = textView.layoutManager as? RichInlinePillLayoutManager {
                pillLayout.darkTheme = parent.dark
                pillLayout.increasedContrast = parent.increasedContrast
            }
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
            textView.invalidateHeightCache()
            textView.invalidateIntrinsicContentSize()
        }

        public func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
            RichTextLinkHandler.handle(
                link: link,
                links: parent.slice.links,
                onOpenLink: parent.onOpenLink,
                onOpenExternalURL: parent.onOpenExternalURL
            )
        }
    }
}

private enum RichTextLinkHandler {
    @MainActor
    static func handle(
        link: Any,
        links: [LinkSpanInfo],
        onOpenLink: (String) -> Void,
        onOpenExternalURL: ((URL) -> Void)?
    ) -> Bool {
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
           index >= 0, index < links.count {
            let linkSpan = links[index]
            switch RichTextAttributedBuilder.resolveClickAction(for: linkSpan) {
            case let .externalURL(external):
                if let handler = onOpenExternalURL {
                    handler(external)
                } else {
                    NSWorkspace.shared.open(external)
                }
            case let .localDestination(destination):
                onOpenLink(destination)
            }
            return true
        }
        if let external = RichTextAttributedBuilder.validatedExternalURL(url.absoluteString) {
            if let handler = onOpenExternalURL {
                handler(external)
            } else {
                NSWorkspace.shared.open(external)
            }
            return true
        }
        return false
    }
}

/// Custom `NSLayoutManager` drawing continuous 4.5pt rounded pills for inline code spans
/// and continuous 2pt rounded vertical bars for blockquote runs.
public final class RichInlinePillLayoutManager: NSLayoutManager {
    public nonisolated static let inlineCodeCornerRadius: CGFloat = ChromeMetrics.inlineCodeCornerRadius
    public nonisolated static let horizontalPadding: CGFloat = 2.75
    public nonisolated static let verticalPadding: CGFloat = 1.25
    public nonisolated static let quoteBarWidth: CGFloat = 2.0
    public nonisolated static let quoteBarCornerRadius: CGFloat = 1.0
    public nonisolated static let quoteIndentStep: CGFloat = 14.0

    public var darkTheme: Bool = false
    public var increasedContrast: Bool = false

    public func quoteBarRects(forGlyphRange glyphsToShow: NSRange, at origin: NSPoint) -> [NSRect] {
        guard let storage = textStorage, storage.length > 0 else { return [] }
        let visibleCharRange = characterRange(forGlyphRange: glyphsToShow, actualGlyphRange: nil)
        guard visibleCharRange.length > 0 else { return [] }

        var rects: [NSRect] = []
        var visitedRanges: [NSRange] = []

        storage.enumerateAttribute(.anulusQuoteDepth, in: visibleCharRange, options: []) { value, range, _ in
            guard let depth = value as? Int, depth > 0, range.length > 0 else { return }
            var runStart = range.location
            var runEnd = NSMaxRange(range)
            while runStart > 0 {
                var effective = NSRange()
                let prev = storage.attribute(.anulusQuoteDepth, at: runStart - 1, effectiveRange: &effective) as? Int
                guard prev == depth else { break }
                runStart = effective.location
            }
            while runEnd < storage.length {
                var effective = NSRange()
                let next = storage.attribute(.anulusQuoteDepth, at: runEnd, effectiveRange: &effective) as? Int
                guard next == depth else { break }
                runEnd = NSMaxRange(effective)
            }
            let fullRange = NSRange(location: runStart, length: runEnd - runStart)
            if visitedRanges.contains(where: { NSEqualRanges($0, fullRange) }) {
                return
            }
            visitedRanges.append(fullRange)

            let fullGlyphRange = self.glyphRange(forCharacterRange: fullRange, actualCharacterRange: nil)
            guard fullGlyphRange.location != NSNotFound, fullGlyphRange.length > 0 else { return }

            var topY: CGFloat?
            var bottomY: CGFloat?
            self.enumerateLineFragments(forGlyphRange: fullGlyphRange) { lineRect, _, _, lineGlyphRange, _ in
                let intersection = NSIntersectionRange(fullGlyphRange, lineGlyphRange)
                guard intersection.length > 0 else { return }
                let charIntersection = self.characterRange(forGlyphRange: intersection, actualGlyphRange: nil)
                let trimmed = Self.trimmingTrailingNewlines(in: storage, range: charIntersection)
                let metricCharRange = trimmed.length > 0 ? trimmed : charIntersection
                var maxAscender: CGFloat = 0
                var maxDescender: CGFloat = 0
                storage.enumerateAttribute(.font, in: metricCharRange, options: []) { fontVal, _, _ in
                    let font = (fontVal as? NSFont) ?? NSFont.systemFont(ofSize: 13.5)
                    maxAscender = max(maxAscender, font.ascender)
                    maxDescender = max(maxDescender, abs(font.descender))
                }
                let glyphLoc = self.location(forGlyphAt: intersection.location)
                let baselineY = origin.y + lineRect.minY + glyphLoc.y
                let lineTop = baselineY - maxAscender
                let lineBottom = baselineY + maxDescender
                topY = topY.map { min($0, lineTop) } ?? lineTop
                bottomY = bottomY.map { max($0, lineBottom) } ?? lineBottom
            }
            guard let top = topY, let bottom = bottomY, bottom > top else { return }
            let barX = origin.x + CGFloat(depth - 1) * Self.quoteIndentStep
            rects.append(NSRect(x: barX, y: top, width: Self.quoteBarWidth, height: bottom - top))
        }
        return rects
    }

    private static func trimmingTrailingNewlines(in storage: NSTextStorage, range: NSRange) -> NSRange {
        let string = storage.string as NSString
        var length = range.length
        while length > 0 {
            let ch = string.character(at: range.location + length - 1)
            if ch == 0x0A || ch == 0x0D {
                length -= 1
            } else {
                break
            }
        }
        return NSRange(location: range.location, length: length)
    }

    public func inlineCodePillRects(forGlyphRange glyphsToShow: NSRange, at origin: NSPoint) -> [NSRect] {
        guard let storage = textStorage, storage.length > 0 else { return [] }
        let charRange = characterRange(forGlyphRange: glyphsToShow, actualGlyphRange: nil)
        guard charRange.length > 0 else { return [] }
        var rects: [NSRect] = []

        storage.enumerateAttribute(.anulusInlineCodePill, in: charRange, options: []) { value, range, _ in
            guard (value as? Bool) == true, range.length > 0 else { return }
            let glyphRange = self.glyphRange(forCharacterRange: range, actualCharacterRange: nil)
            guard glyphRange.location != NSNotFound, glyphRange.length > 0 else { return }
            let font = (storage.attribute(.font, at: range.location, effectiveRange: nil) as? NSFont)
                ?? NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)
            let ascent = font.ascender
            let descent = abs(font.descender)

            self.enumerateLineFragments(forGlyphRange: glyphRange) { lineRect, _, container, lineGlyphRange, _ in
                let intersection = NSIntersectionRange(glyphRange, lineGlyphRange)
                guard intersection.length > 0 else { return }
                let rawRect = self.boundingRect(forGlyphRange: intersection, in: container)
                guard rawRect.width > 0.5 else { return }
                let glyphLoc = self.location(forGlyphAt: intersection.location)
                let baselineY = origin.y + lineRect.minY + glyphLoc.y
                let pillTop = baselineY - ascent - Self.verticalPadding
                let pillBottom = baselineY + descent + Self.verticalPadding
                let pill = NSRect(
                    x: origin.x + rawRect.minX - Self.horizontalPadding,
                    y: pillTop,
                    width: rawRect.width + Self.horizontalPadding * 2,
                    height: max(12, pillBottom - pillTop)
                )
                rects.append(pill)
            }
        }
        return rects
    }

    public override func drawBackground(forGlyphRange glyphsToShow: NSRange, at origin: NSPoint) {
        super.drawBackground(forGlyphRange: glyphsToShow, at: origin)
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }

        let quoteRects = quoteBarRects(forGlyphRange: glyphsToShow, at: origin)
        if !quoteRects.isEmpty {
            let guideColor = NSColor(ChromePalette.guideLine(dark: darkTheme, increasedContrast: increasedContrast))
            ctx.saveGState()
            ctx.setFillColor(guideColor.cgColor)
            for rect in quoteRects {
                let clamped = min(Self.quoteBarCornerRadius, rect.width / 2, rect.height / 2)
                let path = CGPath(roundedRect: rect, cornerWidth: clamped, cornerHeight: clamped, transform: nil)
                ctx.addPath(path)
                ctx.fillPath()
            }
            ctx.restoreGState()
        }

        let rects = inlineCodePillRects(forGlyphRange: glyphsToShow, at: origin)
        guard !rects.isEmpty else { return }
        let palette = MarkdownVisualPalette.forTheme(dark: darkTheme, increasedContrast: increasedContrast)
        let radius = Self.inlineCodeCornerRadius

        ctx.saveGState()
        for rect in rects {
            let clamped = min(radius, rect.width / 2, rect.height / 2)
            let path = CGPath(roundedRect: rect, cornerWidth: clamped, cornerHeight: clamped, transform: nil)
            ctx.setFillColor(palette.inlineCodeBackground.cgColor)
            ctx.addPath(path)
            ctx.fillPath()

            let strokeRect = rect.insetBy(dx: palette.inlineCodeBorderWidth / 2, dy: palette.inlineCodeBorderWidth / 2)
            if strokeRect.width > 1, strokeRect.height > 1 {
                let strokeRadius = min(clamped, strokeRect.width / 2, strokeRect.height / 2)
                let strokePath = CGPath(
                    roundedRect: strokeRect,
                    cornerWidth: strokeRadius,
                    cornerHeight: strokeRadius,
                    transform: nil
                )
                ctx.setStrokeColor(palette.inlineCodeBorder.cgColor)
                ctx.setLineWidth(palette.inlineCodeBorderWidth)
                ctx.addPath(strokePath)
                ctx.strokePath()
            }
        }
        ctx.restoreGState()
    }
}

/// Window-scoped coordinator ensuring at most one read-only `RichParagraphTextView` holds a selection per `NSWindow`.
@MainActor
public final class ReadOnlySelectionCoordinator {
    public static let shared = ReadOnlySelectionCoordinator()

    private final class WeakTextView {
        weak var value: RichParagraphTextView?
        init(_ value: RichParagraphTextView) {
            self.value = value
        }
    }

    private var activeByWindow: [ObjectIdentifier: WeakTextView] = [:]

    public func claim(_ textView: RichParagraphTextView) {
        guard let window = textView.window else { return }
        pruneDeadEntries()
        let windowID = ObjectIdentifier(window)
        if let previous = activeByWindow[windowID]?.value, previous !== textView {
            previous.clearSelectionWithoutNotification()
        }
        activeByWindow[windowID] = WeakTextView(textView)
    }

    public func releaseIfCurrent(_ textView: RichParagraphTextView, in window: NSWindow? = nil) {
        guard let targetWindow = window ?? textView.window else {
            pruneDeadEntries()
            return
        }
        let windowID = ObjectIdentifier(targetWindow)
        if let current = activeByWindow[windowID]?.value {
            if current === textView {
                activeByWindow.removeValue(forKey: windowID)
            }
        } else {
            activeByWindow.removeValue(forKey: windowID)
        }
    }

    private func pruneDeadEntries() {
        activeByWindow = activeByWindow.filter { $0.value.value != nil }
    }
}

/// Embedded read-only Core Text / TextKit text view that passes scroll events to enclosing `ScrollView`
/// and coordinates single-selection exclusivity within its hosting `NSWindow`.
public final class RichParagraphTextView: NSTextView {
    /// Shared inset used by read-only text views and static single-line width measurement.
    public nonisolated static let readOnlyContainerInset = NSSize(width: 3, height: 1.5)
    /// Extra horizontal margin covering inline-code pill overhang and rounding.
    private nonisolated static let naturalWidthTrailingMargin: CGFloat = 4

    private var isClearingSelection = false
    private var isMeasuringHeight = false
    private var contentGeneration: UInt64 = 0
    private var cachedHeightMeasurement: (clampedWidth: CGFloat, generation: UInt64, height: CGFloat)?
    internal private(set) var heightLayoutComputationCount: Int = 0
    private nonisolated(unsafe) var storageEditingObserver: NSObjectProtocol?

    deinit {
        if let storageEditingObserver {
            NotificationCenter.default.removeObserver(storageEditingObserver)
        }
    }

    static func makeReadOnly(
        textContainer: NSTextContainer,
        delegate: NSTextViewDelegate
    ) -> RichParagraphTextView {
        let textView = RichParagraphTextView(frame: .zero, textContainer: textContainer)
        textView.delegate = delegate
        textView.isEditable = false
        textView.isSelectable = true
        textView.isRichText = true
        textView.drawsBackground = false
        textView.isHorizontallyResizable = false
        textView.isVerticallyResizable = false
        textView.textContainerInset = readOnlyContainerInset
        textView.focusRingType = .none
        textView.importsGraphics = false
        textView.allowsUndo = false
        textView.isAutomaticLinkDetectionEnabled = false
        textView.isAutomaticDataDetectionEnabled = false
        textView.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        textView.setContentHuggingPriority(.required, for: .vertical)
        textView.installStorageObserver()
        return textView
    }

    private func installStorageObserver() {
        guard storageEditingObserver == nil, let storage = textStorage else { return }
        storageEditingObserver = NotificationCenter.default.addObserver(
            forName: NSTextStorage.didProcessEditingNotification,
            object: storage,
            queue: nil
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.invalidateHeightCache()
            }
        }
    }

    func invalidateHeightCache() {
        contentGeneration &+= 1
        cachedHeightMeasurement = nil
    }

    fileprivate func clearSelectionWithoutNotification() {
        guard !isClearingSelection, selectedRange().length > 0 else { return }
        isClearingSelection = true
        defer { isClearingSelection = false }
        setSelectedRange(NSRange(location: 0, length: 0))
    }

    public override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted {
            ReadOnlySelectionCoordinator.shared.claim(self)
        }
        return accepted
    }

    public override func resignFirstResponder() -> Bool {
        let resigned = super.resignFirstResponder()
        if resigned, let window, window.isKeyWindow {
            clearSelectionWithoutNotification()
            ReadOnlySelectionCoordinator.shared.releaseIfCurrent(self, in: window)
        }
        return resigned
    }

    public override func mouseDown(with event: NSEvent) {
        ReadOnlySelectionCoordinator.shared.claim(self)
        super.mouseDown(with: event)
    }

    public override func setSelectedRange(
        _ charRange: NSRange,
        affinity: NSSelectionAffinity,
        stillSelecting stillSelectingFlag: Bool
    ) {
        super.setSelectedRange(charRange, affinity: affinity, stillSelecting: stillSelectingFlag)
        guard !isClearingSelection else { return }
        if charRange.length > 0 {
            ReadOnlySelectionCoordinator.shared.claim(self)
        } else {
            ReadOnlySelectionCoordinator.shared.releaseIfCurrent(self)
        }
    }

    public override func viewWillMove(toWindow newWindow: NSWindow?) {
        if let oldWindow = window, oldWindow !== newWindow {
            ReadOnlySelectionCoordinator.shared.releaseIfCurrent(self, in: oldWindow)
        }
        super.viewWillMove(toWindow: newWindow)
    }

    public override func scrollWheel(with event: NSEvent) {
        nextResponder?.scrollWheel(with: event)
    }

    public func naturalSingleLineWidth() -> CGFloat {
        guard let storage = textStorage, storage.length > 0 else { return 0 }
        return Self.naturalSingleLineWidth(for: storage, containerInset: textContainerInset)
    }

    /// Measures a single-line natural width using the same attributed builder, inset,
    /// and trailing margin as mounted `RichParagraphTextView` instances.
    public nonisolated static func naturalSingleLineWidth(
        for attributed: NSAttributedString,
        containerInset: NSSize = readOnlyContainerInset
    ) -> CGFloat {
        guard attributed.length > 0 else { return 0 }
        let framesetter = CTFramesetterCreateWithAttributedString(attributed)
        let suggested = CTFramesetterSuggestFrameSizeWithConstraints(
            framesetter,
            CFRange(location: 0, length: 0),
            nil,
            CGSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude),
            nil
        )
        return ceil(suggested.width) + containerInset.width * 2 + naturalWidthTrailingMargin
    }

    public nonisolated static func naturalSingleLineWidth(
        for block: RichTextBlockInfo,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false
    ) -> CGFloat {
        let built = RichTextAttributedBuilder.attributedString(
            for: block,
            compact: compact,
            dark: dark,
            increasedContrast: increasedContrast,
            alignment: alignment,
            forceBold: forceBold
        )
        return naturalSingleLineWidth(for: built.attributedString)
    }

    public func measureHeight(forWidth width: CGFloat) -> CGFloat {
        guard let container = textContainer, let layoutManager else { return 18 }
        let insetW = textContainerInset.width * 2
        let insetH = textContainerInset.height * 2
        let clamped = max(24, width - insetW)
        let targetSize = NSSize(width: clamped, height: CGFloat.greatestFiniteMagnitude)
        let containerMatches = abs(container.containerSize.width - clamped) <= 0.25
            && container.containerSize.height >= 1_000_000

        if let cached = cachedHeightMeasurement,
           cached.generation == contentGeneration,
           abs(cached.clampedWidth - clamped) <= 0.25 {
            if !containerMatches {
                isMeasuringHeight = true
                defer { isMeasuringHeight = false }
                container.containerSize = targetSize
                layoutManager.textContainerChangedGeometry(container)
            }
            return cached.height
        }

        isMeasuringHeight = true
        defer { isMeasuringHeight = false }
        if !containerMatches {
            container.containerSize = targetSize
            layoutManager.textContainerChangedGeometry(container)
        }
        layoutManager.ensureLayout(for: container)
        heightLayoutComputationCount += 1
        let used = layoutManager.usedRect(for: container)
        let measured = max(16, ceil(used.height + insetH))
        cachedHeightMeasurement = (clampedWidth: clamped, generation: contentGeneration, height: measured)
        return measured
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        guard !isMeasuringHeight else { return }
        if let container = textContainer, newSize.width > 1 {
            let targetWidth = max(24, newSize.width - textContainerInset.width * 2)
            let target = NSSize(width: targetWidth, height: CGFloat.greatestFiniteMagnitude)
            if abs(container.containerSize.width - target.width) > 0.25 {
                container.containerSize = target
            }
        }
    }
}

/// Renders an entire `RichTextBlockInfo` inside a single read-only selectable `RichParagraphTextView`
/// with continuous cross-paragraph selection, blockquote left bars, nested list indentation, and inline code pills.
public struct RichTextBlockView: View {
    let block: RichTextBlockInfo
    let compact: Bool
    let dark: Bool
    let increasedContrast: Bool
    var alignment: NSTextAlignment = .natural
    var forceBold: Bool = false
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?
    var fitContentWidth: Bool = false
    var maxNaturalWidth: CGFloat?

    public init(
        block: RichTextBlockInfo,
        compact: Bool,
        dark: Bool,
        increasedContrast: Bool,
        alignment: NSTextAlignment = .natural,
        forceBold: Bool = false,
        onOpenLink: @escaping (String) -> Void,
        onOpenExternalURL: ((URL) -> Void)? = nil,
        fitContentWidth: Bool = false,
        maxNaturalWidth: CGFloat? = nil
    ) {
        self.block = block
        self.compact = compact
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.alignment = alignment
        self.forceBold = forceBold
        self.onOpenLink = onOpenLink
        self.onOpenExternalURL = onOpenExternalURL
        self.fitContentWidth = fitContentWidth
        self.maxNaturalWidth = maxNaturalWidth
    }

    @ViewBuilder
    private var blockContent: some View {
        RichTextBlockRepresentable(
            block: block,
            compact: compact,
            dark: dark,
            increasedContrast: increasedContrast,
            alignment: alignment,
            forceBold: forceBold,
            onOpenLink: onOpenLink,
            onOpenExternalURL: onOpenExternalURL,
            fitContentWidth: fitContentWidth,
            maxNaturalWidth: maxNaturalWidth
        )
    }

    public var body: some View {
        if !block.text.isEmpty {
            if fitContentWidth {
                blockContent
            } else {
                blockContent.frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

private struct RichTextBlockRepresentable: NSViewRepresentable {
    let block: RichTextBlockInfo
    let compact: Bool
    let dark: Bool
    let increasedContrast: Bool
    var alignment: NSTextAlignment = .natural
    var forceBold: Bool = false
    let onOpenLink: (String) -> Void
    var onOpenExternalURL: ((URL) -> Void)?
    var fitContentWidth: Bool = false
    var maxNaturalWidth: CGFloat?

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self)
    }

    func makeNSView(context: Context) -> RichParagraphTextView {
        let layoutManager = RichInlinePillLayoutManager()
        let container = NSTextContainer(size: NSSize(width: 480, height: CGFloat.greatestFiniteMagnitude))
        container.lineFragmentPadding = 0
        container.widthTracksTextView = false
        layoutManager.addTextContainer(container)
        context.coordinator.textStorage.addLayoutManager(layoutManager)

        let textView = RichParagraphTextView.makeReadOnly(textContainer: container, delegate: context.coordinator)
        context.coordinator.applyContent(to: textView)
        return textView
    }

    func updateNSView(_ textView: RichParagraphTextView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.applyContent(to: textView)
    }

    func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView textView: RichParagraphTextView,
        context: Context
    ) -> CGSize? {
        context.coordinator.parent = self
        context.coordinator.applyContent(to: textView)
        let targetWidth: CGFloat
        if fitContentWidth {
            let natural = textView.naturalSingleLineWidth()
            let cappedNatural = maxNaturalWidth.map { min(natural, $0) } ?? natural
            if let proposed = proposal.width, proposed.isFinite, proposed > 1 {
                targetWidth = min(proposed, cappedNatural)
            } else {
                targetWidth = cappedNatural
            }
        } else if let proposed = proposal.width, proposed.isFinite, proposed > 1 {
            targetWidth = proposed
        } else {
            let natural = textView.naturalSingleLineWidth()
            targetWidth = max(40, natural)
        }
        let height = textView.measureHeight(forWidth: targetWidth)
        return CGSize(width: targetWidth, height: max(16, ceil(height)))
    }

    @MainActor
    final class Coordinator: NSObject, NSTextViewDelegate {
        let textStorage = NSTextStorage()
        var parent: RichTextBlockRepresentable
        private var lastRenderKey: RenderKey?
        private var flattenedLinks: [LinkSpanInfo] = []

        private struct RenderKey: Equatable {
            let block: RichTextBlockInfo
            let compact: Bool
            let dark: Bool
            let increasedContrast: Bool
            let alignment: NSTextAlignment
            let forceBold: Bool
        }

        init(parent: RichTextBlockRepresentable) {
            self.parent = parent
        }

        func applyContent(to textView: RichParagraphTextView) {
            let key = RenderKey(
                block: parent.block,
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
            if let pillLayout = textView.layoutManager as? RichInlinePillLayoutManager {
                pillLayout.darkTheme = parent.dark
                pillLayout.increasedContrast = parent.increasedContrast
            }
            textView.linkTextAttributes = [
                .foregroundColor: palette.linkText,
                .underlineStyle: NSUnderlineStyle.single.rawValue,
                .underlineColor: palette.linkText.withAlphaComponent(0.35),
                .cursor: NSCursor.pointingHand,
            ]
            let built = RichTextAttributedBuilder.attributedString(
                for: parent.block,
                compact: parent.compact,
                dark: parent.dark,
                increasedContrast: parent.increasedContrast,
                alignment: parent.alignment,
                forceBold: parent.forceBold
            )
            flattenedLinks = built.links
            textView.textStorage?.setAttributedString(built.attributedString)
            textView.invalidateHeightCache()
            textView.invalidateIntrinsicContentSize()
        }

        func textView(_ textView: NSTextView, clickedOnLink link: Any, at charIndex: Int) -> Bool {
            RichTextLinkHandler.handle(
                link: link,
                links: flattenedLinks,
                onOpenLink: parent.onOpenLink,
                onOpenExternalURL: parent.onOpenExternalURL
            )
        }
    }
}
