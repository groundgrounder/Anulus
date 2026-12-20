import AppKit

/// Tracks interactive divider drags explicitly from divider `mouseDown` through mouse-up.
/// Uses the inspector's leading edge for full-height inspectors that overlay the detail pane,
/// and never infers drags from unrelated `.leftMouseUp` events.
@MainActor
public final class TrackingSplitView: NSSplitView {
    public private(set) var activeDragDividerIndex: Int?
    public var isInteractiveDragInFlight: Bool { activeDragDividerIndex != nil }
    var onDividerDragStateChanged: ((Bool, Int?) -> Void)?

    public func dividerIndex(at point: NSPoint) -> Int? {
        guard bounds.contains(point), arrangedSubviews.count > 1 else { return nil }
        let items = (delegate as? NSSplitViewController)?.splitViewItems
        for index in 0..<(arrangedSubviews.count - 1) {
            let before = arrangedSubviews[index]
            let after = arrangedSubviews[index + 1]
            guard !isSubviewCollapsed(before), !isSubviewCollapsed(after) else { continue }
            let isInspector = items?.indices.contains(index + 1) == true
                && items?[index + 1].behavior == .inspector
            let seam: NSRect
            if isVertical {
                // Full-height inspectors can overlay a full-width detail view, so the trailing
                // divider tracks the inspector's leading edge rather than `before.frame.maxX`.
                let edge = isInspector ? after.frame.minX : before.frame.maxX
                seam = NSRect(x: edge, y: bounds.minY, width: dividerThickness, height: bounds.height)
            } else {
                let edge = before.frame.maxY
                seam = NSRect(x: bounds.minX, y: edge, width: bounds.width, height: dividerThickness)
            }
            let proposed = isVertical ? seam.insetBy(dx: -3, dy: 0) : seam.insetBy(dx: 0, dy: -3)
            let hit = delegate?.splitView?(
                self,
                effectiveRect: proposed,
                forDrawnRect: seam,
                ofDividerAt: index
            ) ?? proposed
            if hit.contains(point) {
                return index
            }
        }
        return nil
    }

    public override func mouseDown(with event: NSEvent) {
        trackMouseDown(with: event) { super.mouseDown(with: event) }
    }

    func trackMouseDown(with event: NSEvent, tracking: () -> Void) {
        guard event.type == .leftMouseDown,
              event.window === window,
              let index = dividerIndex(at: convert(event.locationInWindow, from: nil)) else {
            tracking()
            return
        }
        activeDragDividerIndex = index
        onDividerDragStateChanged?(true, index)
        defer {
            activeDragDividerIndex = nil
            onDividerDragStateChanged?(false, nil)
        }
        tracking()
    }
}
