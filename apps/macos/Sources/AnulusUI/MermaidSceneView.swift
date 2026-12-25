import AnulusCore
import AppKit
import CoreGraphics
import CoreText
import SwiftUI

extension ScenePoint {
    var cgPoint: CGPoint { CGPoint(x: x, y: y) }
}

extension SceneRect {
    var cgRect: CGRect { CGRect(x: x, y: y, width: width, height: height) }
}

extension SceneColor {
    var cgColor: CGColor { CGColor(srgbRed: r, green: g, blue: b, alpha: a) }
}

/// Precomputed immutable geometry for a `ScenePrimitive`.
public struct MermaidPrimitiveDrawing: @unchecked Sendable {
    public let bounds: CGRect
    public let paths: [CGPath]
}

/// Thread-safe precomputed Core Graphics / Core Text representation of a Rust `SceneData`.
public final class PreparedMermaidScene: @unchecked Sendable {
    public let scene: SceneData
    public let drawings: [MermaidPrimitiveDrawing?]
    public let textLines: [(SceneText, CTLine)]
    public let containerRects: [CGRect]

    public nonisolated init(scene: SceneData) {
        self.scene = scene
        self.drawings = scene.primitives.map(MermaidSceneRenderer.prepareDrawing)
        self.textLines = scene.primitives.compactMap { primitive in
            guard case let .text(span) = primitive, !span.text.isEmpty else { return nil }
            return (span, MermaidSceneRenderer.makeTextLine(for: span))
        }
        self.containerRects = scene.primitives.compactMap { primitive in
            guard case let .graphShape(rect, shape, _, _, _, _, _) = primitive, shape == .container else {
                return nil
            }
            return rect.cgRect
        }
    }

    /// Prefers specific non-container hit targets over enclosing subgraph containers.
    public nonisolated func topHit(at point: CGPoint, includeContainer: Bool = true) -> SceneHit? {
        var containerMatch: SceneHit?
        for hit in scene.hitRegions where hit.rect.cgRect.contains(point) {
            if !containerRects.contains(hit.rect.cgRect) {
                return hit
            }
            if containerMatch == nil {
                containerMatch = hit
            }
        }
        return includeContainer ? containerMatch : nil
    }
}

private final class MermaidFontCache: @unchecked Sendable {
    static let shared = MermaidFontCache()
    private static let capacity = 256

    struct Key: Hashable {
        let family: String
        let weight: UInt16
        let sizeTenths: Int
    }

    private let lock = NSLock()
    private var entries: [Key: CTFont] = [:]

    func font(for key: Key, build: () -> CTFont) -> CTFont {
        lock.lock()
        if let cached = entries[key] {
            lock.unlock()
            return cached
        }
        lock.unlock()

        let created = build()
        lock.lock()
        if entries.count >= Self.capacity {
            entries.removeAll(keepingCapacity: true)
        }
        entries[key] = created
        lock.unlock()
        return created
    }
}

private final class PreparedMermaidSceneCache: @unchecked Sendable {
    static let shared = PreparedMermaidSceneCache()
    private static let capacity = 24

    private let lock = NSLock()
    private var entries: [(scene: SceneData, prepared: PreparedMermaidScene)] = []

    func lookup(_ scene: SceneData) -> PreparedMermaidScene? {
        lock.lock()
        defer { lock.unlock() }
        guard let idx = entries.firstIndex(where: { $0.scene == scene }) else {
            return nil
        }
        let hit = entries.remove(at: idx)
        entries.append(hit)
        return hit.prepared
    }

    func store(_ prepared: PreparedMermaidScene) {
        lock.lock()
        defer { lock.unlock() }
        entries.removeAll { $0.scene == prepared.scene }
        entries.append((scene: prepared.scene, prepared: prepared))
        while entries.count > Self.capacity {
            entries.removeFirst()
        }
    }
}

/// Pure Core Graphics + Core Text renderer covering all 6 `ScenePrimitive` and 22 `SceneShape` variants.
public enum MermaidSceneRenderer {
    public nonisolated static func makeFont(for span: SceneText) -> CTFont {
        let size = max(1.0, span.fontSize.isFinite ? span.fontSize : 13.0)
        let family = span.fontFamily.trimmingCharacters(in: .whitespacesAndNewlines)
        let key = MermaidFontCache.Key(
            family: family,
            weight: span.fontWeight,
            sizeTenths: Int((size * 10.0).rounded())
        )
        return MermaidFontCache.shared.font(for: key) {
            let baseFont: CTFont
            if family.isEmpty || family == "System Font" || family == ".AppleSystemUIFont" || family == "sans-serif" {
                baseFont = CTFontCreateUIFontForLanguage(.system, size, nil)
                    ?? CTFontCreateWithName("HelveticaNeue" as CFString, size, nil)
            } else if family == "PingFang SC" {
                let suffix = span.fontWeight >= 550 ? "Semibold" : (span.fontWeight >= 450 ? "Medium" : "Regular")
                baseFont = CTFontCreateWithName("PingFangSC-\(suffix)" as CFString, size, nil)
            } else {
                baseFont = CTFontCreateWithName(family as CFString, size, nil)
            }

            // Apply OpenType wght/opsz variation and PingFang SC fallback to match Rust fontdb/rustybuzz layout metrics.
            let variations: [NSNumber: NSNumber] = [
                0x77676874: NSNumber(value: span.fontWeight),
                0x6f70737a: NSNumber(value: size),
            ]
            let descriptor = CTFontDescriptorCreateWithAttributes([
                kCTFontVariationAttribute: variations,
                kCTFontOpticalSizeAttribute: 0,
                kCTFontCascadeListAttribute: [
                    CTFontDescriptorCreateWithNameAndSize("PingFang SC" as CFString, size),
                ],
            ] as CFDictionary)
            return CTFontCreateCopyWithAttributes(baseFont, size, nil, descriptor)
        }
    }

    public nonisolated static func makeTextLine(for span: SceneText) -> CTLine {
        let font = makeFont(for: span)
        var attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): span.color.cgColor,
        ]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: span.text, attributes: attributes))
        let measured = CTLineGetTypographicBounds(line, nil, nil, nil)
        if measured > 0, span.width > 0, abs(measured - span.width) > 0.01 {
            let scaleX = span.width / measured
            let scaleY = span.fontFamily == "Apple Color Emoji" ? scaleX : 1.0
            var matrix = CGAffineTransform(scaleX: scaleX, y: scaleY)
            let scaledFont = CTFontCreateCopyWithAttributes(font, max(1.0, span.fontSize), &matrix, nil)
            attributes[NSAttributedString.Key(kCTFontAttributeName as String)] = scaledFont
            return CTLineCreateWithAttributedString(NSAttributedString(string: span.text, attributes: attributes))
        }
        return line
    }

    public nonisolated static func prepareDrawing(_ primitive: ScenePrimitive) -> MermaidPrimitiveDrawing? {
        switch primitive {
        case let .roundedRect(rect, radius, _):
            let cg = rect.cgRect
            return MermaidPrimitiveDrawing(bounds: cg, paths: [safeRoundedRect(cg, radius: radius)])

        case let .graphShape(rect, shape, outline, details, _, _, strokeWidth):
            let cg = rect.cgRect
            let bodyPaths: [CGPath]
            if outline.count == 2 {
                bodyPaths = [polylinePath(outline, closed: false)]
            } else if outline.count >= 3 {
                bodyPaths = [polylinePath(outline, closed: true)]
            } else {
                bodyPaths = fallbackPaths(for: shape, in: cg)
            }
            let detailPaths = details.filter { $0.count >= 2 }.map { polylinePath($0, closed: false) }
            let pad = max(2.0, strokeWidth)
            return MermaidPrimitiveDrawing(
                bounds: cg.insetBy(dx: -pad, dy: -pad),
                paths: bodyPaths + detailPaths
            )

        case let .graphPath(_, cornerRadius, points, _, _, _, _, _, _, width):
            guard let first = points.first, points.count >= 2 else { return nil }
            var minX = first.x, maxX = first.x, minY = first.y, maxY = first.y
            for pt in points {
                minX = min(minX, pt.x)
                maxX = max(maxX, pt.x)
                minY = min(minY, pt.y)
                maxY = max(maxY, pt.y)
            }
            let pad = max(12.0, width * 2)
            let bounds = CGRect(x: minX, y: minY, width: maxX - minX, height: maxY - minY)
                .insetBy(dx: -pad, dy: -pad)
            return MermaidPrimitiveDrawing(
                bounds: bounds,
                paths: [roundedPolylinePath(points, radius: cornerRadius)]
            )

        case .line, .labelBackground, .text:
            return nil
        }
    }

    public nonisolated static func draw(
        _ prepared: PreparedMermaidScene,
        in context: CGContext,
        hoverRect: CGRect? = nil,
        dark: Bool = false,
        increasedContrast: Bool = false
    ) {
        context.saveGState()
        let clip = context.boundingBoxOfClipPath
        let hasClip = !clip.isNull && !clip.isEmpty

        for (index, primitive) in prepared.scene.primitives.enumerated() {
            switch primitive {
            case let .roundedRect(_, _, color):
                guard let drawing = prepared.drawings[index],
                      (!hasClip || drawing.bounds.intersects(clip)),
                      let path = drawing.paths.first else { continue }
                context.setFillColor(color.cgColor)
                context.addPath(path)
                context.fillPath()

            case let .line(from, to, width, color):
                let bounds = CGRect(
                    x: min(from.x, to.x),
                    y: min(from.y, to.y),
                    width: abs(to.x - from.x),
                    height: abs(to.y - from.y)
                ).insetBy(dx: -max(1.0, width), dy: -max(1.0, width))
                guard !hasClip || bounds.intersects(clip) else { continue }
                context.setStrokeColor(color.cgColor)
                context.setLineWidth(width)
                context.setLineDash(phase: 0, lengths: [])
                context.move(to: from.cgPoint)
                context.addLine(to: to.cgPoint)
                context.strokePath()

            case let .graphShape(_, shape, outline, details, fill, stroke, strokeWidth):
                guard let drawing = prepared.drawings[index],
                      (!hasClip || drawing.bounds.intersects(clip)) else { continue }
                context.setLineDash(phase: 0, lengths: [])
                context.setLineWidth(strokeWidth)
                context.setLineJoin(.round)
                context.setLineCap(.round)

                let detailCount = details.filter { $0.count >= 2 }.count
                let bodyCount = max(0, drawing.paths.count - detailCount)
                let bodyPaths = drawing.paths.prefix(bodyCount)
                let detailPaths = drawing.paths.suffix(detailCount)

                if outline.count == 2 {
                    if stroke.a > 0, strokeWidth > 0, let linePath = bodyPaths.first {
                        context.setStrokeColor(stroke.cgColor)
                        context.addPath(linePath)
                        context.strokePath()
                    }
                } else if shape != .text {
                    let drawsFill = fill.a > 0
                    let drawsStroke = stroke.a > 0 && strokeWidth > 0
                    for (bodyIdx, bodyPath) in bodyPaths.enumerated() {
                        context.setFillColor(fill.cgColor)
                        context.setStrokeColor(stroke.cgColor)
                        context.addPath(bodyPath)
                        if bodyIdx == 0 {
                            if drawsFill && drawsStroke {
                                context.drawPath(using: .fillStroke)
                            } else if drawsFill {
                                context.fillPath()
                            } else if drawsStroke {
                                context.strokePath()
                            } else {
                                context.beginPath()
                            }
                        } else if drawsStroke {
                            context.strokePath()
                        } else {
                            context.beginPath()
                        }
                    }
                }

                if stroke.a > 0, strokeWidth > 0 {
                    context.setStrokeColor(stroke.cgColor)
                    for detailPath in detailPaths {
                        context.addPath(detailPath)
                        context.strokePath()
                    }
                }

            case let .labelBackground(_, rect, color):
                let cg = rect.cgRect
                guard !hasClip || cg.intersects(clip) else { continue }
                context.setFillColor(color.cgColor)
                context.addPath(safeRoundedRect(cg, radius: 4))
                context.fillPath()

            case let .graphPath(_, _, points, _, _, line, start, end, color, width):
                guard let drawing = prepared.drawings[index],
                      (!hasClip || drawing.bounds.intersects(clip)),
                      let path = drawing.paths.first else { continue }
                let effectiveWidth = line == .thick ? max(width, 2.5) : width
                context.setStrokeColor(color.cgColor)
                context.setFillColor(color.cgColor)
                context.setLineWidth(effectiveWidth)
                context.setLineJoin(.round)
                context.setLineCap(.round)
                context.setLineDash(phase: 0, lengths: line == .dotted ? [4, 4] : [])
                context.addPath(path)
                context.strokePath()
                context.setLineDash(phase: 0, lengths: [])
                drawMarker(start, points: points, atStart: true, in: context)
                drawMarker(end, points: points, atStart: false, in: context)

            case .text:
                break
            }
        }

        if let hoverRect, (!hasClip || hoverRect.intersects(clip)) {
            let palette = MarkdownVisualPalette.forTheme(dark: dark, increasedContrast: increasedContrast)
            let path = safeRoundedRect(hoverRect, radius: 7)
            context.setFillColor(palette.diagramHoverFill)
            context.addPath(path)
            context.fillPath()
            context.setStrokeColor(palette.diagramHoverBorder)
            context.setLineWidth(1.5)
            context.addPath(path)
            context.strokePath()
        }

        // Core Text rendering in flipped (top-left origin) canvas coordinates.
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        for (span, line) in prepared.textLines {
            let textBounds = CGRect(
                x: span.baseline.x - 2,
                y: span.baseline.y - span.fontSize * 1.5,
                width: max(span.width, 1) + 4,
                height: span.fontSize * 2.2
            )
            guard !hasClip || textBounds.intersects(clip) else { continue }
            context.textPosition = CGPoint(x: span.baseline.x, y: span.baseline.y)
            CTLineDraw(line, context)
        }

        context.restoreGState()
    }

    /// Renders a prepared scene into an offscreen Core Graphics bitmap (used for headless verification).
    public nonisolated static func renderOffscreenBitmap(
        _ prepared: PreparedMermaidScene,
        scale: CGFloat = 2.0,
        dark: Bool = false
    ) -> CGImage? {
        let w = max(1, Int(ceil(prepared.scene.width * scale)))
        let h = max(1, Int(ceil(prepared.scene.height * scale)))
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        guard let ctx = CGContext(
            data: nil,
            width: w,
            height: h,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            return nil
        }
        ctx.translateBy(x: 0, y: CGFloat(h))
        ctx.scaleBy(x: scale, y: -scale)
        draw(prepared, in: ctx, dark: dark)
        return ctx.makeImage()
    }

    // MARK: - Geometry Helpers

    private nonisolated static func safeRoundedRect(_ rect: CGRect, radius: Double) -> CGPath {
        guard rect.width > 0, rect.height > 0, rect.width.isFinite, rect.height.isFinite else {
            return CGMutablePath()
        }
        let clamped = max(0, min(radius.isFinite ? radius : 0, rect.width / 2, rect.height / 2))
        return CGPath(roundedRect: rect, cornerWidth: clamped, cornerHeight: clamped, transform: nil)
    }

    private nonisolated static func polylinePath(_ points: [ScenePoint], closed: Bool) -> CGPath {
        let path = CGMutablePath()
        guard let first = points.first else { return path }
        path.move(to: first.cgPoint)
        for pt in points.dropFirst() {
            path.addLine(to: pt.cgPoint)
        }
        if closed {
            path.closeSubpath()
        }
        return path
    }

    private nonisolated static func roundedPolylinePath(_ points: [ScenePoint], radius: Double) -> CGPath {
        let path = CGMutablePath()
        guard let first = points.first else { return path }
        path.move(to: first.cgPoint)
        if points.count > 2 {
            for i in 1..<(points.count - 1) {
                let a = points[i - 1]
                let b = points[i]
                let c = points[i + 1]
                let incoming = hypot(b.x - a.x, b.y - a.y)
                let outgoing = hypot(c.x - b.x, c.y - b.y)
                let r = min(radius, incoming / 2, outgoing / 2)
                if r > 0.001, incoming > 0, outgoing > 0 {
                    let p1 = CGPoint(x: b.x + (a.x - b.x) * r / incoming, y: b.y + (a.y - b.y) * r / incoming)
                    let p2 = CGPoint(x: b.x + (c.x - b.x) * r / outgoing, y: b.y + (c.y - b.y) * r / outgoing)
                    path.addLine(to: p1)
                    path.addQuadCurve(to: p2, control: b.cgPoint)
                } else {
                    path.addLine(to: b.cgPoint)
                }
            }
        }
        if let last = points.last {
            path.addLine(to: last.cgPoint)
        }
        return path
    }

    /// Geometry fallbacks for all 22 `SceneShape` variants whenever `outline` is omitted.
    private nonisolated static func fallbackPaths(for shape: SceneShape, in rect: CGRect) -> [CGPath] {
        guard rect.width > 0, rect.height > 0 else { return [] }
        switch shape {
        case .rectangle, .container, .comment:
            return [safeRoundedRect(rect, radius: min(8, rect.height / 2))]
        case .rounded:
            return [safeRoundedRect(rect, radius: min(10, rect.height / 2))]
        case .stadium, .delay:
            return [safeRoundedRect(rect, radius: min(rect.width, rect.height) / 2)]
        case .circle:
            return [CGPath(ellipseIn: rect, transform: nil)]
        case .doubleCircle:
            let outer = CGPath(ellipseIn: rect, transform: nil)
            let inset = min(4, min(rect.width, rect.height) * 0.16)
            let inner = CGPath(ellipseIn: rect.insetBy(dx: inset, dy: inset), transform: nil)
            return [outer, inner]
        case .subroutine:
            let outer = safeRoundedRect(rect, radius: 4)
            let inset = min(8, rect.width * 0.14)
            let left = CGMutablePath()
            left.move(to: CGPoint(x: rect.minX + inset, y: rect.minY))
            left.addLine(to: CGPoint(x: rect.minX + inset, y: rect.maxY))
            let right = CGMutablePath()
            right.move(to: CGPoint(x: rect.maxX - inset, y: rect.minY))
            right.addLine(to: CGPoint(x: rect.maxX - inset, y: rect.maxY))
            return [outer, left, right]
        case .diamond:
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.midX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.midY))
            path.addLine(to: CGPoint(x: rect.midX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.midY))
            path.closeSubpath()
            return [path]
        case .hexagon:
            let dx = min(rect.height * 0.35, rect.width * 0.22)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX + dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.midY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX + dx, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.midY))
            path.closeSubpath()
            return [path]
        case .asymmetric:
            let dx = min(rect.height * 0.35, rect.width * 0.2)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.midY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX + dx * 0.7, y: rect.midY))
            path.closeSubpath()
            return [path]
        case .parallelogram:
            let dx = min(rect.height * 0.3, rect.width * 0.2)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX + dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.closeSubpath()
            return [path]
        case .parallelogramReverse:
            let dx = min(rect.height * 0.3, rect.width * 0.2)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX + dx, y: rect.maxY))
            path.closeSubpath()
            return [path]
        case .trapezoid:
            let dx = min(rect.height * 0.3, rect.width * 0.2)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX + dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.closeSubpath()
            return [path]
        case .trapezoidReverse:
            let dx = min(rect.height * 0.3, rect.width * 0.2)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX - dx, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX + dx, y: rect.maxY))
            path.closeSubpath()
            return [path]
        case .cylinder:
            let ry = min(rect.height * 0.18, 10)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY + ry))
            path.addQuadCurve(to: CGPoint(x: rect.maxX, y: rect.minY + ry), control: CGPoint(x: rect.midX, y: rect.minY - ry * 0.6))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - ry))
            path.addQuadCurve(to: CGPoint(x: rect.minX, y: rect.maxY - ry), control: CGPoint(x: rect.midX, y: rect.maxY + ry * 0.6))
            path.closeSubpath()
            let rim = CGMutablePath()
            rim.move(to: CGPoint(x: rect.minX, y: rect.minY + ry))
            rim.addQuadCurve(to: CGPoint(x: rect.maxX, y: rect.minY + ry), control: CGPoint(x: rect.midX, y: rect.minY + ry * 2.2))
            return [path, rim]
        case .document:
            let wave = min(rect.height * 0.16, 10)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY - wave))
            path.addCurve(
                to: CGPoint(x: rect.minX, y: rect.maxY - wave * 0.4),
                control1: CGPoint(x: rect.minX + rect.width * 0.66, y: rect.maxY - wave * 2.0),
                control2: CGPoint(x: rect.minX + rect.width * 0.33, y: rect.maxY + wave * 1.2)
            )
            path.closeSubpath()
            return [path]
        case .cloud:
            return [safeRoundedRect(rect, radius: min(rect.width, rect.height) * 0.38)]
        case .notchedRectangle:
            let notch = min(rect.width * 0.14, rect.height * 0.28, 10)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX + notch, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.minY + notch))
            path.closeSubpath()
            return [path]
        case .manualInput:
            let drop = min(rect.height * 0.25, 10)
            let path = CGMutablePath()
            path.move(to: CGPoint(x: rect.minX, y: rect.minY + drop))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.minY))
            path.addLine(to: CGPoint(x: rect.maxX, y: rect.maxY))
            path.addLine(to: CGPoint(x: rect.minX, y: rect.maxY))
            path.closeSubpath()
            return [path]
        case .text:
            return []
        }
    }

    private nonisolated static func drawMarker(
        _ kind: SceneMarker,
        points: [ScenePoint],
        atStart: Bool,
        in context: CGContext
    ) {
        guard kind != .none, points.count >= 2 else { return }
        let tip = atStart ? points[0] : points[points.count - 1]
        let next = atStart ? points[1] : points[points.count - 2]
        let length = hypot(tip.x - next.x, tip.y - next.y)
        guard length > 0.001 else { return }
        let ux = (tip.x - next.x) / length
        let uy = (tip.y - next.y) / length

        switch kind {
        case .none:
            break
        case .arrow:
            context.move(to: tip.cgPoint)
            context.addLine(to: CGPoint(x: tip.x - ux * 9 - uy * 4, y: tip.y - uy * 9 + ux * 4))
            context.addLine(to: CGPoint(x: tip.x - ux * 9 + uy * 4, y: tip.y - uy * 9 - ux * 4))
            context.closePath()
            context.fillPath()
        case .circle:
            let center = CGPoint(x: tip.x - ux * 4.25, y: tip.y - uy * 4.25)
            context.setLineWidth(1.5)
            context.addEllipse(in: CGRect(x: center.x - 3.5, y: center.y - 3.5, width: 7, height: 7))
            context.drawPath(using: .fillStroke)
        case .cross:
            let cx = tip.x - ux * 5
            let cy = tip.y - uy * 5
            context.setLineWidth(1.5)
            for sign in [-1.0, 1.0] {
                context.move(to: CGPoint(x: cx - ux * 3 - uy * 3 * sign, y: cy - uy * 3 + ux * 3 * sign))
                context.addLine(to: CGPoint(x: cx + ux * 3 + uy * 3 * sign, y: cy + uy * 3 - ux * 3 * sign))
            }
            context.strokePath()
        }
    }
}

/// Humanized localization for Mermaid diagram parse/layout errors.
public enum MermaidErrorLocalizer {
    public static func localize(_ error: DiagramFailureInfo) -> String {
        switch error {
        case .Syntax:
            return L10n.string("diagram.error.syntax")
        case .Unsupported, .UnsupportedConstruct:
            return L10n.string("diagram.error.unsupported")
        case .NotATree, .MissingBlock, .Engine:
            return L10n.string("diagram.error.render")
        }
    }
}

/// Native AppKit Core Graphics canvas displaying a `PreparedMermaidScene` with hit-testing,
/// hover highlight, hand cursor affordance, node collapse toggling, and link navigation.
public struct MermaidInteractiveCanvasView: NSViewRepresentable {
    let prepared: PreparedMermaidScene
    let dark: Bool
    let increasedContrast: Bool
    let onToggleCollapse: (String) -> Void
    let onOpenLink: (String) -> Void

    public init(
        prepared: PreparedMermaidScene,
        dark: Bool,
        increasedContrast: Bool,
        onToggleCollapse: @escaping (String) -> Void,
        onOpenLink: @escaping (String) -> Void
    ) {
        self.prepared = prepared
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onToggleCollapse = onToggleCollapse
        self.onOpenLink = onOpenLink
    }

    public func makeNSView(context: Context) -> MermaidCanvasNSView {
        let view = MermaidCanvasNSView()
        view.update(
            prepared: prepared,
            dark: dark,
            increasedContrast: increasedContrast,
            onToggleCollapse: onToggleCollapse,
            onOpenLink: onOpenLink
        )
        return view
    }

    public func updateNSView(_ nsView: MermaidCanvasNSView, context: Context) {
        nsView.update(
            prepared: prepared,
            dark: dark,
            increasedContrast: increasedContrast,
            onToggleCollapse: onToggleCollapse,
            onOpenLink: onOpenLink
        )
    }

    public func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView: MermaidCanvasNSView,
        context: Context
    ) -> CGSize? {
        CGSize(
            width: max(120, ceil(prepared.scene.width)),
            height: max(48, ceil(prepared.scene.height))
        )
    }
}

public final class MermaidCanvasNSView: NSView {
    private var prepared: PreparedMermaidScene?
    private var dark: Bool = false
    private var increasedContrast: Bool = false
    private var hoveredHit: SceneHit?
    private var mouseDownPoint: CGPoint?
    private var trackingArea: NSTrackingArea?
    private var onToggleCollapse: ((String) -> Void)?
    private var onOpenLink: ((String) -> Void)?

    public override var isFlipped: Bool { true }

    public override var intrinsicContentSize: NSSize {
        guard let scene = prepared?.scene else { return NSSize(width: 240, height: 64) }
        return NSSize(width: max(120, ceil(scene.width)), height: max(48, ceil(scene.height)))
    }

    public func update(
        prepared: PreparedMermaidScene,
        dark: Bool,
        increasedContrast: Bool,
        onToggleCollapse: @escaping (String) -> Void,
        onOpenLink: @escaping (String) -> Void
    ) {
        let changed = self.prepared?.scene != prepared.scene
            || self.dark != dark
            || self.increasedContrast != increasedContrast
        self.prepared = prepared
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onToggleCollapse = onToggleCollapse
        self.onOpenLink = onOpenLink
        if changed {
            hoveredHit = nil
            toolTip = nil
            invalidateIntrinsicContentSize()
            needsDisplay = true
        }
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    public override func draw(_ dirtyRect: NSRect) {
        guard let prepared, let context = NSGraphicsContext.current?.cgContext else { return }
        MermaidSceneRenderer.draw(
            prepared,
            in: context,
            hoverRect: hoveredHit?.rect.cgRect,
            dark: dark,
            increasedContrast: increasedContrast
        )
    }

    public override func mouseMoved(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        updateHover(at: pt)
    }

    public override func mouseExited(with event: NSEvent) {
        if hoveredHit != nil {
            hoveredHit = nil
            toolTip = nil
            NSCursor.arrow.set()
            needsDisplay = true
        }
    }

    public override func mouseDown(with event: NSEvent) {
        mouseDownPoint = convert(event.locationInWindow, from: nil)
    }

    public override func mouseUp(with event: NSEvent) {
        let pt = convert(event.locationInWindow, from: nil)
        defer { mouseDownPoint = nil }
        if let down = mouseDownPoint, hypot(pt.x - down.x, pt.y - down.y) > 5 {
            return
        }
        guard let hit = prepared?.topHit(at: pt) else { return }
        if hit.canCollapse {
            onToggleCollapse?(hit.nodeId)
        } else if let link = hit.linkTarget, !link.isEmpty {
            onOpenLink?(link)
        }
    }

    public override func scrollWheel(with event: NSEvent) {
        nextResponder?.scrollWheel(with: event)
    }

    private func updateHover(at point: CGPoint) {
        guard let prepared else { return }
        let interactiveHit = prepared.topHit(at: point).flatMap { hit -> SceneHit? in
            if hit.canCollapse || (hit.linkTarget?.isEmpty == false) {
                return hit
            }
            return nil
        }
        if interactiveHit != hoveredHit {
            hoveredHit = interactiveHit
            if let interactiveHit {
                NSCursor.pointingHand.set()
                if interactiveHit.canCollapse {
                    toolTip = interactiveHit.collapsed
                        ? L10n.string("diagram.tooltip.expand")
                        : L10n.string("diagram.tooltip.collapse")
                } else {
                    toolTip = L10n.string("diagram.tooltip.open_link")
                }
            } else {
                NSCursor.arrow.set()
                toolTip = nil
            }
            needsDisplay = true
        }
    }
}

@Observable
@MainActor
final class MermaidRelayoutState {
    private(set) var collapsedNodes: Set<String> = []
    private(set) var overriddenRendering: DiagramRenderingInfo?
    @ObservationIgnored private(set) var relayoutTask: Task<Void, Never>?
    @ObservationIgnored private var relayoutGeneration: UInt64 = 0

    func toggleCollapse(_ nodeId: String) {
        if collapsedNodes.remove(nodeId) == nil {
            collapsedNodes.insert(nodeId)
        }
    }

    func reset() {
        cancelRelayout()
        collapsedNodes.removeAll()
        overriddenRendering = nil
    }

    func cancelRelayout() {
        relayoutTask?.cancel()
        relayoutTask = nil
        relayoutGeneration &+= 1
    }

    func rerender(_ render: @escaping ([String]) async -> DiagramRenderingInfo) {
        cancelRelayout()
        guard !collapsedNodes.isEmpty else {
            overriddenRendering = nil
            return
        }
        let generation = relayoutGeneration
        let collapsed = collapsedNodes.sorted()
        relayoutTask = Task { [weak self] in
            guard !Task.isCancelled else { return }
            let result = await render(collapsed)
            guard let self, !Task.isCancelled,
                  self.relayoutGeneration == generation,
                  !self.collapsedNodes.isEmpty else { return }
            self.overriddenRendering = result
            self.relayoutTask = nil
        }
    }
}

/// Interactive Mermaid diagram card supporting node collapse/expand, horizontal overflow scrolling,
/// source copy, and humanized syntax-error fallback.
public struct MermaidDiagramCardView: View {
    let source: String
    let initialRendering: DiagramRenderingInfo
    let availableWidth: CGFloat
    let dark: Bool
    let increasedContrast: Bool
    let onOpenLink: (String) -> Void
    let onCopiedCode: () -> Void

    @State private var relayout = MermaidRelayoutState()
    @State private var preparedCache: PreparedMermaidScene?
    @State private var lastPreparedScene: SceneData?
    @State private var failureSyntaxCache: (source: String, tokens: [SyntaxTokenInfo])?

    public init(
        source: String,
        initialRendering: DiagramRenderingInfo,
        availableWidth: CGFloat,
        dark: Bool,
        increasedContrast: Bool,
        onOpenLink: @escaping (String) -> Void,
        onCopiedCode: @escaping () -> Void
    ) {
        self.source = source
        self.initialRendering = initialRendering
        self.availableWidth = availableWidth
        self.dark = dark
        self.increasedContrast = increasedContrast
        self.onOpenLink = onOpenLink
        self.onCopiedCode = onCopiedCode
    }

    private var activeRendering: DiagramRenderingInfo {
        relayout.overriddenRendering ?? initialRendering
    }

    private var activeSceneData: SceneData? {
        if case let .scene(data) = activeRendering {
            return data
        }
        return nil
    }

    private var failureHighlightSource: String? {
        if case .failure = activeRendering {
            return source
        }
        return nil
    }

    private func cachedPreparedScene(for data: SceneData) -> PreparedMermaidScene? {
        if let preparedCache, lastPreparedScene == data {
            return preparedCache
        }
        return PreparedMermaidSceneCache.shared.lookup(data)
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            headerBar

            switch activeRendering {
            case let .scene(data):
                let targetWidth = max(120, ceil(data.width))
                let targetHeight = max(48, ceil(data.height))
                HorizontalPassthroughScrollView(
                    showsIndicators: data.width > max(200, availableWidth - 20),
                    expandsWidth: false
                ) {
                    Group {
                        if let prepared = cachedPreparedScene(for: data) {
                            MermaidInteractiveCanvasView(
                                prepared: prepared,
                                dark: dark,
                                increasedContrast: increasedContrast,
                                onToggleCollapse: { nodeId in
                                    toggleNodeCollapse(nodeId)
                                },
                                onOpenLink: onOpenLink
                            )
                        } else {
                            Color.clear
                        }
                    }
                    .frame(width: targetWidth, height: targetHeight)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 10)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

            case let .failure(error):
                let tokens = failureSyntaxCache?.source == source ? (failureSyntaxCache?.tokens ?? []) : []
                VStack(alignment: .leading, spacing: 8) {
                    HStack(alignment: .top, spacing: 7) {
                        Image(systemName: "exclamationmark.triangle")
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(ChromePalette.amber(dark: dark))
                            .padding(.top, 1)
                        Text(MermaidErrorLocalizer.localize(error))
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.horizontal, 12)
                    .padding(.top, 10)

                    MarkdownCodeBlockView(
                        language: "mermaid",
                        code: source,
                        syntaxTokens: tokens,
                        dark: dark,
                        increasedContrast: increasedContrast,
                        onCopied: onCopiedCode
                    )
                    .padding(.horizontal, 10)
                    .padding(.bottom, 10)
                }
            }
        }
        .background(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .fill(ChromePalette.codeSurface(dark: dark, increasedContrast: increasedContrast))
        )
        .overlay(
            RoundedRectangle(cornerRadius: ChromeMetrics.codeBlockRadius, style: .continuous)
                .strokeBorder(
                    ChromePalette.codeBorder(dark: dark, increasedContrast: increasedContrast),
                    lineWidth: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast)
                )
        )
        .task(id: activeSceneData) {
            guard let data = activeSceneData else { return }
            if let cached = cachedPreparedScene(for: data) {
                lastPreparedScene = data
                preparedCache = cached
                return
            }
            let built = await Task.detached(priority: .userInitiated) {
                PreparedMermaidScene(scene: data)
            }.value
            guard !Task.isCancelled else { return }
            PreparedMermaidSceneCache.shared.store(built)
            lastPreparedScene = data
            preparedCache = built
        }
        .task(id: failureHighlightSource) {
            guard let failedSource = failureHighlightSource else { return }
            if failureSyntaxCache?.source == failedSource { return }
            let tokens = await Task.detached(priority: .utility) {
                highlightSyntax(language: "mermaid", source: failedSource)
            }.value
            guard !Task.isCancelled else { return }
            failureSyntaxCache = (source: failedSource, tokens: tokens)
        }
        .onChange(of: source) { _, _ in
            relayout.reset()
        }
        .onChange(of: dark) { _, _ in
            rerenderWithCollapsedState()
        }
        .onDisappear {
            relayout.cancelRelayout()
        }
    }

    private var headerBar: some View {
        let kindLabel: String = {
            if case let .scene(data) = activeRendering, !data.metrics.diagramKind.isEmpty {
                return "mermaid · \(data.metrics.diagramKind)"
            }
            return "mermaid"
        }()

        return HStack(spacing: 8) {
            Text(kindLabel)
                .font(.system(size: 11, weight: .medium, design: .monospaced))
                .foregroundStyle(.tertiary)
                .lineLimit(1)

            Spacer(minLength: 4)

            if !relayout.collapsedNodes.isEmpty {
                Button(L10n.string("diagram.reset_collapsed")) {
                    relayout.reset()
                }
                .buttonStyle(.plain)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(Color.accentColor)
            }

            CodeCardCopyButton(
                tooltip: L10n.string("diagram.copy_source"),
                accessibilityIdentifier: "mermaid-copy-button",
                dark: dark,
                increasedContrast: increasedContrast
            ) {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(source, forType: .string)
                onCopiedCode()
            }
        }
        .padding(.leading, 12)
        .padding(.trailing, 6)
        .frame(height: 29)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(ChromePalette.subtleDivider(dark: dark, increasedContrast: increasedContrast))
                .frame(height: ChromeMetrics.hairlineWidth(increasedContrast: increasedContrast))
        }
    }

    private func toggleNodeCollapse(_ nodeId: String) {
        relayout.toggleCollapse(nodeId)
        rerenderWithCollapsedState()
    }

    private func rerenderWithCollapsedState() {
        let src = source
        let width = max(200.0, Double(availableWidth) - 24.0)
        let isDark = dark
        relayout.rerender { collapsed in
            await MarkdownRenderPipeline.shared.renderMermaid(
                source: src,
                width: width,
                dark: isDark,
                collapsed: collapsed
            )
        }
    }
}
