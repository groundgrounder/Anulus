import AppKit
import SwiftUI

/// Single-axis horizontal `NSScrollView` designed to sit inside a vertical `ScrollView`.
///
/// Only horizontal gestures that can actually move this view are consumed; vertical scrolling,
/// narrow-content events, horizontal edge overscrolls with vertical intent, and orphan momentum
/// frames are forwarded straight to `nextResponder` so the enclosing vertical scroll view never
/// stalls when the pointer passes over wide code blocks, tables, diagrams, or source previews.
@MainActor
public final class HorizontalPassthroughNSScrollView: NSScrollView {
    private enum ScrollRoute {
        case undecided
        case outer
        case inner
    }

    static let axisLockThreshold: CGFloat = 2.0
    static let momentumContinuityWindow: TimeInterval = 0.25
    private static let sizeEpsilon: CGFloat = 0.5
    private static let edgeEpsilon: CGFloat = 0.5

    var expandsWidth: Bool = false {
        didSet {
            guard expandsWidth != oldValue else { return }
            updateDocumentGeometry()
        }
    }

    var onNaturalSizeChange: ((CGSize) -> Void)?

    private let flippedContainer = FlippedDocumentView()
    private var hostedView: NSView?
    private var lastNaturalSize: CGSize = .zero
    private var lastSyncedBoundsWidth: CGFloat = -1

    private var activePhaseRoute: ScrollRoute = .undecided
    private var bufferedEvents: [NSEvent] = []
    private var bufferedDeltaX: CGFloat = 0
    private var bufferedDeltaY: CGFloat = 0
    private var bufferedStartsWithMayBegin = false
    private var lastInnerPhaseEndedAt: TimeInterval?
    private var activeMomentumRoute: ScrollRoute?

    public override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        configure()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        configure()
    }

    private func configure() {
        drawsBackground = false
        backgroundColor = .clear
        borderType = .noBorder
        hasVerticalScroller = false
        verticalScrollElasticity = .none
        horizontalScrollElasticity = .automatic
        hasHorizontalScroller = true
        autohidesScrollers = true
        automaticallyAdjustsContentInsets = false
        contentInsets = NSEdgeInsetsZero

        contentView.drawsBackground = false

        flippedContainer.wantsLayer = false
        documentView = flippedContainer
    }

    /// Installs or replaces the hosted AppKit view placed inside the flipped document container.
    public func setHostedView(_ view: NSView) {
        guard hostedView !== view else { return }
        hostedView?.removeFromSuperview()
        hostedView = view
        view.translatesAutoresizingMaskIntoConstraints = true
        view.autoresizingMask = []
        flippedContainer.addSubview(view)
        lastNaturalSize = .zero
        lastSyncedBoundsWidth = -1
        updateDocumentGeometry()
    }

    public var canScrollHorizontally: Bool {
        guard let documentView else { return false }
        let visibleWidth = contentView.bounds.width
        guard visibleWidth > 0 else { return false }
        return documentView.bounds.width > visibleWidth + Self.edgeEpsilon
    }

    var maxScrollX: CGFloat {
        guard let documentView else { return 0 }
        return max(0, documentView.bounds.width - contentView.bounds.width)
    }

    public var naturalContentSize: CGSize {
        measureNaturalSize()
    }

    public override var intrinsicContentSize: NSSize {
        let natural = measureNaturalSize()
        let width = expandsWidth ? NSView.noIntrinsicMetric : natural.width
        return NSSize(width: width, height: natural.height + legacyScrollerHeight(forContentWidth: natural.width))
    }

    public override func layout() {
        super.layout()
        let currentWidth = contentView.bounds.width
        if abs(currentWidth - lastSyncedBoundsWidth) > Self.sizeEpsilon {
            updateDocumentGeometry()
        }
    }

    func measureNaturalSize() -> CGSize {
        guard let hostedView else { return .zero }
        let measured = hostedView.fittingSize
        let width = measured.width.isFinite ? max(0, ceil(measured.width)) : 0
        let height = measured.height.isFinite ? max(0, ceil(measured.height)) : 0
        return CGSize(width: width, height: height)
    }

    func preferredSize(for proposal: ProposedViewSize) -> CGSize {
        let natural = measureNaturalSize()
        let proposedWidth = proposal.width

        let width: CGFloat
        if let proposedWidth {
            if proposedWidth <= 0 {
                width = 0
            } else if !proposedWidth.isFinite {
                width = natural.width
            } else if expandsWidth {
                width = proposedWidth
            } else {
                width = min(natural.width, proposedWidth)
            }
        } else {
            width = natural.width
        }

        let extraHeight = legacyScrollerHeight(
            forContentWidth: natural.width,
            containerWidth: width > 0 ? width : nil
        )
        return CGSize(width: width, height: natural.height + extraHeight)
    }

    func notifyContentSizeMightHaveChanged() {
        let natural = measureNaturalSize()
        let changed = abs(natural.width - lastNaturalSize.width) > Self.sizeEpsilon
            || abs(natural.height - lastNaturalSize.height) > Self.sizeEpsilon
        if changed {
            updateDocumentGeometry(premeasured: natural)
            invalidateIntrinsicContentSize()
            onNaturalSizeChange?(natural)
        }
    }

    func updateDocumentGeometry(premeasured: CGSize? = nil) {
        let natural = premeasured ?? measureNaturalSize()
        lastNaturalSize = natural

        let containerWidth = contentView.bounds.width > 0 ? contentView.bounds.width : bounds.width
        lastSyncedBoundsWidth = contentView.bounds.width

        let docWidth = expandsWidth ? max(natural.width, containerWidth) : natural.width
        let docHeight = natural.height
        let targetDocSize = CGSize(width: docWidth, height: docHeight)

        if abs(flippedContainer.frame.width - targetDocSize.width) > Self.sizeEpsilon
            || abs(flippedContainer.frame.height - targetDocSize.height) > Self.sizeEpsilon
            || flippedContainer.frame.origin != .zero
        {
            flippedContainer.frame = NSRect(origin: .zero, size: targetDocSize)
        }

        if let hostedView {
            let hostedWidth = expandsWidth ? docWidth : natural.width
            let targetHostedFrame = NSRect(x: 0, y: 0, width: hostedWidth, height: docHeight)
            if abs(hostedView.frame.width - targetHostedFrame.width) > Self.sizeEpsilon
                || abs(hostedView.frame.height - targetHostedFrame.height) > Self.sizeEpsilon
                || hostedView.frame.origin != .zero
            {
                hostedView.frame = targetHostedFrame
            }
        }

        clampScrollOriginIfNeeded()
        reflectScrolledClipView(contentView)
    }

    private func clampScrollOriginIfNeeded() {
        let maxX = maxScrollX
        let origin = contentView.bounds.origin
        let clampedX = min(max(0, origin.x), maxX)
        if abs(clampedX - origin.x) > Self.edgeEpsilon || abs(origin.y) > Self.edgeEpsilon {
            contentView.scroll(to: NSPoint(x: clampedX, y: 0))
        }
    }

    private func legacyScrollerHeight(forContentWidth contentWidth: CGFloat, containerWidth: CGFloat? = nil) -> CGFloat {
        guard hasHorizontalScroller, scrollerStyle == .legacy else { return 0 }
        let available = containerWidth ?? contentView.bounds.width
        guard available > 0, contentWidth > available + Self.edgeEpsilon else { return 0 }
        return NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)
    }

    // MARK: - Single-Axis Scroll Wheel Routing

    public override func scrollWheel(with event: NSEvent) {
        let phase = event.phase
        let momentum = event.momentumPhase

        if !momentum.isEmpty {
            handleMomentumScroll(event, momentum: momentum)
            return
        }

        if !phase.isEmpty {
            handlePhaseScroll(event, phase: phase)
            return
        }

        handleDiscreteScroll(event)
    }

    private func handleDiscreteScroll(_ event: NSEvent) {
        resetPhaseStateForNonPhaseEvent()
        lastInnerPhaseEndedAt = nil
        activeMomentumRoute = nil

        guard canScrollHorizontally else {
            forwardToOuter(event)
            return
        }

        let (dx, dy) = effectiveDeltas(for: event)
        if abs(dx) < 0.0001 && abs(dy) < 0.0001 {
            forwardToOuter(event)
            return
        }

        // Vertical-dominant or equal-delta wheel events always pass through.
        if abs(dy) >= abs(dx) {
            forwardToOuter(event)
            return
        }

        if isHorizontalAtEdge(forDeltaX: dx) {
            forwardToOuter(event)
            return
        }

        super.scrollWheel(with: event)
    }

    private func handlePhaseScroll(_ event: NSEvent, phase: NSEvent.Phase) {
        // Clear any previous momentum tracking as soon as a new contact begins.
        if phase.contains(.mayBegin) || phase.contains(.began) {
            activeMomentumRoute = nil
            lastInnerPhaseEndedAt = nil

            if phase.contains(.began) && activePhaseRoute != .undecided {
                resetBufferedState()
            } else if phase.contains(.began) && !bufferedStartsWithMayBegin && !bufferedEvents.isEmpty {
                flushBuffered(to: .outer)
            } else if phase.contains(.mayBegin) && !bufferedEvents.isEmpty {
                flushBuffered(to: .outer)
            }
        }

        let isTerminal = phase.contains(.ended) || phase.contains(.cancelled)

        // Keep an already-locked route paired until its terminal phase even if scrollability changed.
        switch activePhaseRoute {
        case .inner:
            deliverToInner(event)
            if isTerminal {
                if phase.contains(.ended) {
                    lastInnerPhaseEndedAt = event.timestamp
                } else {
                    lastInnerPhaseEndedAt = nil
                }
                resetBufferedState()
            }
            return

        case .outer:
            forwardToOuter(event)
            if isTerminal {
                resetBufferedState()
            }
            return

        case .undecided:
            break
        }

        // Narrow content with no active inner lock passes straight through.
        guard canScrollHorizontally else {
            flushBuffered(to: .outer)
            forwardToOuter(event)
            if isTerminal {
                resetBufferedState()
            } else {
                activePhaseRoute = .outer
            }
            return
        }

        let (dx, dy) = effectiveDeltas(for: event)
        if phase.contains(.mayBegin) {
            bufferedStartsWithMayBegin = true
        }
        bufferedEvents.append(event)
        bufferedDeltaX += dx
        bufferedDeltaY += dy

        if isTerminal {
            flushBuffered(to: .outer)
            resetBufferedState()
            return
        }

        let magnitude = hypot(bufferedDeltaX, bufferedDeltaY)
        guard magnitude >= Self.axisLockThreshold else {
            return
        }

        if abs(bufferedDeltaY) >= abs(bufferedDeltaX) || isHorizontalAtEdge(forDeltaX: bufferedDeltaX) {
            activePhaseRoute = .outer
            flushBuffered(to: .outer)
        } else {
            activePhaseRoute = .inner
            flushBuffered(to: .inner)
        }
    }

    private func handleMomentumScroll(_ event: NSEvent, momentum: NSEvent.Phase) {
        let isTerminal = momentum.contains(.ended) || momentum.contains(.cancelled)

        if let route = activeMomentumRoute {
            switch route {
            case .inner:
                deliverToInner(event)
            case .outer, .undecided:
                forwardToOuter(event)
            }
            if isTerminal {
                activeMomentumRoute = nil
            }
            return
        }

        // Only adopt momentum that begins within the continuity window of a just-ended inner phase.
        if momentum.contains(.began),
           let endedAt = lastInnerPhaseEndedAt,
           event.timestamp >= endedAt,
           event.timestamp - endedAt <= Self.momentumContinuityWindow
        {
            lastInnerPhaseEndedAt = nil
            activeMomentumRoute = isTerminal ? nil : .inner
            deliverToInner(event)
            return
        }

        // All orphan momentum frames pass straight through without consuming outer velocity.
        forwardToOuter(event)
    }

    private func deliverToInner(_ event: NSEvent) {
        super.scrollWheel(with: event)
    }

    private func forwardToOuter(_ event: NSEvent) {
        nextResponder?.scrollWheel(with: event)
    }

    private func flushBuffered(to route: ScrollRoute) {
        let events = bufferedEvents
        bufferedEvents.removeAll(keepingCapacity: true)
        bufferedDeltaX = 0
        bufferedDeltaY = 0
        bufferedStartsWithMayBegin = false

        for event in events {
            switch route {
            case .inner:
                deliverToInner(event)
            case .outer, .undecided:
                forwardToOuter(event)
            }
        }
    }

    private func resetBufferedState() {
        activePhaseRoute = .undecided
        bufferedEvents.removeAll(keepingCapacity: true)
        bufferedDeltaX = 0
        bufferedDeltaY = 0
        bufferedStartsWithMayBegin = false
    }

    private func resetPhaseStateForNonPhaseEvent() {
        if !bufferedEvents.isEmpty {
            flushBuffered(to: .outer)
        }
        activePhaseRoute = .undecided
    }

    private func isShiftVerticalWheel(_ event: NSEvent) -> Bool {
        event.phase.isEmpty
            && event.momentumPhase.isEmpty
            && event.modifierFlags.contains(.shift)
            && abs(event.scrollingDeltaX) < 0.0001
            && abs(event.scrollingDeltaY) > 0.0001
    }

    private func effectiveDeltas(for event: NSEvent) -> (dx: CGFloat, dy: CGFloat) {
        if isShiftVerticalWheel(event) {
            return (dx: event.scrollingDeltaY, dy: 0)
        }
        return (dx: event.scrollingDeltaX, dy: event.scrollingDeltaY)
    }

    private func isHorizontalAtEdge(forDeltaX dx: CGFloat) -> Bool {
        guard canScrollHorizontally else { return true }
        let currentX = contentView.bounds.origin.x
        let maxX = maxScrollX
        if dx > 0 {
            return currentX <= Self.edgeEpsilon
        } else if dx < 0 {
            return currentX >= maxX - Self.edgeEpsilon
        }
        return false
    }
}

private final class FlippedDocumentView: NSView {
    override var isFlipped: Bool { true }
}

fileprivate final class ObservingHostingView<Content: View>: NSHostingView<Content> {
    var onIntrinsicSizeInvalidated: (() -> Void)?

    override func invalidateIntrinsicContentSize() {
        super.invalidateIntrinsicContentSize()
        onIntrinsicSizeInvalidated?()
    }
}

/// SwiftUI wrapper around `HorizontalPassthroughNSScrollView` for horizontally scrollable content
/// embedded inside a vertical `ScrollView`.
public struct HorizontalPassthroughScrollView<Content: View>: NSViewRepresentable {
    public let showsIndicators: Bool
    public let expandsWidth: Bool
    private let content: Content

    public init(
        showsIndicators: Bool = true,
        expandsWidth: Bool = false,
        @ViewBuilder content: () -> Content
    ) {
        self.showsIndicators = showsIndicators
        self.expandsWidth = expandsWidth
        self.content = content()
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> HorizontalPassthroughNSScrollView {
        let scrollView = HorizontalPassthroughNSScrollView(frame: .zero)
        scrollView.hasHorizontalScroller = showsIndicators
        scrollView.expandsWidth = expandsWidth

        let hostingView = ObservingHostingView(rootView: content)
        hostingView.sizingOptions = [.intrinsicContentSize]
        hostingView.onIntrinsicSizeInvalidated = { [weak scrollView] in
            MainActor.assumeIsolated {
                scrollView?.notifyContentSizeMightHaveChanged()
            }
        }
        context.coordinator.hostingView = hostingView
        scrollView.setHostedView(hostingView)
        return scrollView
    }

    public func updateNSView(_ nsView: HorizontalPassthroughNSScrollView, context: Context) {
        if nsView.hasHorizontalScroller != showsIndicators {
            nsView.hasHorizontalScroller = showsIndicators
        }
        if nsView.expandsWidth != expandsWidth {
            nsView.expandsWidth = expandsWidth
        }
        if let hostingView = context.coordinator.hostingView {
            hostingView.rootView = content
            nsView.notifyContentSizeMightHaveChanged()
        }
    }

    public func sizeThatFits(
        _ proposal: ProposedViewSize,
        nsView: HorizontalPassthroughNSScrollView,
        context: Context
    ) -> CGSize? {
        nsView.preferredSize(for: proposal)
    }

    @MainActor
    public final class Coordinator {
        fileprivate var hostingView: ObservingHostingView<Content>?
    }
}
