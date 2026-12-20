import Foundation

/// User-confirmed model and thought-level selections persisted per engine ID.
public struct PersistedEngineControls: Codable, Equatable, Sendable {
    public var modelId: String?
    public var thoughtLevelId: String?

    public init(modelId: String? = nil, thoughtLevelId: String? = nil) {
        self.modelId = modelId
        self.thoughtLevelId = thoughtLevelId
    }
}

/// Persists manual model and thought-level choices in an injectable `UserDefaults`.
public final class EngineControlPreferences: @unchecked Sendable {
    public static let defaultsKey = "anulus.engineControlPreferences.v1"
    private static let sessionDefaultsKey = "anulus.sessionControlPreferences.v1"
    private static let sessionLimit = 200

    private struct SessionPreference: Codable {
        let sessionId: String
        let controls: PersistedEngineControls
    }

    private let defaults: UserDefaults
    private let lock = NSLock()

    public init(userDefaults: UserDefaults = .standard) {
        self.defaults = userDefaults
    }

    public func preference(for engineId: String) -> PersistedEngineControls? {
        let key = engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty else { return nil }
        return lock.withLock {
            loadAllUnlocked()[key]
        }
    }

    public func sessionPreference(for sessionId: String) -> PersistedEngineControls? {
        lock.withLock {
            loadSessionsUnlocked().first { $0.sessionId == sessionId }?.controls
        }
    }

    public func saveSessionPreference(_ controls: PersistedEngineControls, for sessionId: String) {
        guard !sessionId.isEmpty else { return }
        lock.withLock {
            var entries = loadSessionsUnlocked()
            entries.removeAll { $0.sessionId == sessionId }
            entries.insert(SessionPreference(sessionId: sessionId, controls: controls), at: 0)
            if entries.count > Self.sessionLimit {
                entries.removeLast(entries.count - Self.sessionLimit)
            }
            if let data = try? JSONEncoder().encode(entries) {
                defaults.set(data, forKey: Self.sessionDefaultsKey)
            }
        }
    }

    public func saveModel(
        _ modelId: String,
        thoughtLevelId: String? = nil,
        clearThoughtIfUnsupported: Bool = false,
        for engineId: String
    ) {
        let key = engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedModel = modelId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty, !trimmedModel.isEmpty else { return }
        lock.withLock {
            var all = loadAllUnlocked()
            var entry = all[key] ?? PersistedEngineControls()
            entry.modelId = trimmedModel
            if let thought = thoughtLevelId?.trimmingCharacters(in: .whitespacesAndNewlines), !thought.isEmpty {
                entry.thoughtLevelId = thought
            } else if clearThoughtIfUnsupported {
                entry.thoughtLevelId = nil
            }
            all[key] = entry
            persistAllUnlocked(all)
        }
    }

    public func saveThoughtLevel(
        _ levelId: String,
        modelId: String? = nil,
        for engineId: String
    ) {
        let key = engineId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedLevel = levelId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !key.isEmpty, !trimmedLevel.isEmpty else { return }
        lock.withLock {
            var all = loadAllUnlocked()
            var entry = all[key] ?? PersistedEngineControls()
            if let model = modelId?.trimmingCharacters(in: .whitespacesAndNewlines), !model.isEmpty {
                entry.modelId = model
            }
            entry.thoughtLevelId = trimmedLevel
            all[key] = entry
            persistAllUnlocked(all)
        }
    }

    private func loadAllUnlocked() -> [String: PersistedEngineControls] {
        guard let data = defaults.data(forKey: Self.defaultsKey),
              let decoded = try? JSONDecoder().decode([String: PersistedEngineControls].self, from: data) else {
            return [:]
        }
        return decoded
    }

    private func loadSessionsUnlocked() -> [SessionPreference] {
        guard let data = defaults.data(forKey: Self.sessionDefaultsKey),
              let entries = try? JSONDecoder().decode([SessionPreference].self, from: data) else { return [] }
        return entries
    }

    private func persistAllUnlocked(_ all: [String: PersistedEngineControls]) {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        if let data = try? encoder.encode(all) {
            defaults.set(data, forKey: Self.defaultsKey)
        }
    }
}
