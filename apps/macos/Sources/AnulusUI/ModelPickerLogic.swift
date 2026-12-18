import AnulusCore
import Foundation

/// Projected row in the unified model & thought picker popover.
public struct ModelDisplayItem: Identifiable, Equatable, Sendable {
    public let id: String
    public let displayName: String
    public let providerTag: String?
    public let isSelected: Bool

    public init(id: String, displayName: String, providerTag: String?, isSelected: Bool) {
        self.id = id
        self.displayName = displayName
        self.providerTag = providerTag
        self.isSelected = isSelected
    }
}

/// Pure logic for model display resolution, same-name provider disambiguation, and search filtering.
public enum ModelPickerLogic {
    public nonisolated static func optionDisplay(name: String, id: String) -> String {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? id : trimmed
    }

    public nonisolated static func providerPrefix(modelId: String) -> String? {
        guard let slash = modelId.firstIndex(of: "/") else { return nil }
        let prefix = String(modelId[..<slash]).trimmingCharacters(in: .whitespacesAndNewlines)
        return prefix.isEmpty ? nil : prefix
    }

    public nonisolated static func buildItems(
        controls: SessionControlsInfo,
        query: String = ""
    ) -> [ModelDisplayItem] {
        var displayCounts: [String: Int] = [:]
        displayCounts.reserveCapacity(controls.models.count)
        for option in controls.models {
            let label = optionDisplay(name: option.name, id: option.id)
            displayCounts[label, default: 0] += 1
        }

        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        var items: [ModelDisplayItem] = []
        items.reserveCapacity(controls.models.count)

        for option in controls.models {
            let label = optionDisplay(name: option.name, id: option.id)
            let isDuplicate = (displayCounts[label] ?? 0) >= 2
            let provider = isDuplicate ? providerPrefix(modelId: option.id) : nil
            if !needle.isEmpty {
                let hitName = label.lowercased().contains(needle)
                let hitId = option.id.lowercased().contains(needle)
                let hitProvider = provider?.lowercased().contains(needle) == true
                if !hitName && !hitId && !hitProvider {
                    continue
                }
            }
            items.append(
                ModelDisplayItem(
                    id: option.id,
                    displayName: label,
                    providerTag: provider,
                    isSelected: controls.currentModelId == option.id
                )
            )
        }
        return items
    }

    public static func currentModelDisplay(
        controls: SessionControlsInfo,
        fallbackModel: String?
    ) -> String {
        if let currentId = controls.currentModelId?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !currentId.isEmpty {
            if let option = controls.models.first(where: { $0.id == currentId }) {
                return optionDisplay(name: option.name, id: option.id)
            }
            return currentId
        }
        if let fallback = fallbackModel?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !fallback.isEmpty {
            return fallback
        }
        return L10n.string("chat.model.placeholder")
    }

    public nonisolated static func currentThoughtDisplay(controls: SessionControlsInfo) -> String? {
        guard !controls.thoughtLevels.isEmpty else { return nil }
        if let currentId = controls.currentThoughtLevelId?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !currentId.isEmpty {
            if let level = controls.thoughtLevels.first(where: { $0.id == currentId }) {
                return optionDisplay(name: level.name, id: level.id)
            }
            return currentId
        }
        return controls.thoughtLevels.first.map { optionDisplay(name: $0.name, id: $0.id) }
    }
}
