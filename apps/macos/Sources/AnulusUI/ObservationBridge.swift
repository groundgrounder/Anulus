import Foundation
import Observation

/// Batched asynchronous `withObservationTracking` bridge for AppKit controllers.
/// Re-subscribes only after observed `@Observable` properties change, avoiding
/// synchronous layout re-entrancy.
@MainActor
final class ObservationBridge {
    private let read: @MainActor () -> Void
    private let sync: @MainActor () -> Void
    private var needsSync = false
    private var observing = false

    init(read: @escaping @MainActor () -> Void, sync: @escaping @MainActor () -> Void) {
        self.read = read
        self.sync = sync
    }

    func request() {
        guard !needsSync else { return }
        needsSync = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.needsSync = false
            if !self.observing {
                self.observing = true
                withObservationTracking {
                    self.read()
                } onChange: { [weak self] in
                    DispatchQueue.main.async { [weak self] in
                        self?.observing = false
                        self?.request()
                    }
                }
            }
            self.sync()
        }
    }
}
