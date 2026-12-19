import Foundation

/// Runtime localization bridge backed by `apps/macos/Localizable.xcstrings`.
///
/// Inside a bundled `.app`, macOS compiles the string catalog into `.lproj` tables inside
/// `Bundle.main`. When running directly from a SwiftPM executable or test binary, this bridge
/// transparently falls back to reading `Localizable.xcstrings` so both `en` and `zh-Hans`
/// localizations work identically without duplicating string files.
public enum L10n {
    private struct CatalogDocument: Decodable {
        struct Entry: Decodable {
            struct Localization: Decodable {
                struct Unit: Decodable {
                    let value: String?
                }
                let stringUnit: Unit?
            }
            let localizations: [String: Localization]?
        }
        let strings: [String: Entry]
    }

    private final class State: @unchecked Sendable {
        let lock = NSLock()
        var preferredLanguageOverride: String?
        var customBundle: Bundle?
        var cachedCatalog: [String: [String: String]]?
        var catalogLoaded = false
        var catalogPathOverride: String?
    }

    private static let state = State()

    public static func configure(
        language: String? = nil,
        bundle: Bundle? = nil,
        catalogPath: String? = nil
    ) {
        state.lock.lock()
        defer { state.lock.unlock() }
        if let language {
            state.preferredLanguageOverride = normalizeLanguage(language)
        }
        if let bundle {
            state.customBundle = bundle
        }
        if let catalogPath {
            state.catalogPathOverride = catalogPath
            state.cachedCatalog = nil
            state.catalogLoaded = false
        }
    }

    public static func resetConfigurationForTesting() {
        state.lock.lock()
        defer { state.lock.unlock() }
        state.preferredLanguageOverride = nil
        state.customBundle = nil
        state.catalogPathOverride = nil
        state.cachedCatalog = nil
        state.catalogLoaded = false
    }

    public static var activeLanguage: String {
        state.lock.lock()
        let override = state.preferredLanguageOverride
        state.lock.unlock()
        if let override {
            return override
        }
        if let env = ProcessInfo.processInfo.environment["ANULUS_LANGUAGE"], !env.isEmpty {
            return normalizeLanguage(env)
        }
        for preferred in Locale.preferredLanguages {
            let lowered = preferred.lowercased()
            if lowered.hasPrefix("zh") {
                return "zh-Hans"
            }
            if lowered.hasPrefix("en") {
                return "en"
            }
        }
        return "en"
    }

    public static func string(_ key: String) -> String {
        let language = activeLanguage
        if let fromBundle = bundleLookup(key: key, language: language) {
            return fromBundle
        }
        if let fromCatalog = catalogLookup(key: key, language: language) {
            return fromCatalog
        }
        return key
    }

    public static func format(_ key: String, _ arguments: CVarArg...) -> String {
        let template = string(key)
        guard !arguments.isEmpty else { return template }
        let locale = Locale(identifier: activeLanguage == "zh-Hans" ? "zh_Hans" : "en_US")
        return String(format: template, locale: locale, arguments: arguments)
    }

    private static func normalizeLanguage(_ raw: String) -> String {
        let lowered = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if lowered.hasPrefix("zh") {
            return "zh-Hans"
        }
        return "en"
    }

    private static func bundleLookup(key: String, language: String) -> String? {
        state.lock.lock()
        let bundle = state.customBundle ?? Bundle.main
        state.lock.unlock()

        for candidate in language == "en" ? ["en"] : [language, "en"] {
            guard let path = bundle.path(forResource: candidate, ofType: "lproj"),
                  let langBundle = Bundle(path: path) else { continue }
            let sentinel = "\u{001F}__ANULUS_MISSING__\u{001F}"
            let resolved = langBundle.localizedString(forKey: key, value: sentinel, table: nil)
            if resolved != sentinel {
                return resolved
            }
        }
        return nil
    }

    private static func catalogLookup(key: String, language: String) -> String? {
        let table = loadedCatalog()
        guard let entry = table[key] else { return nil }
        return entry[language] ?? entry["en"]
    }

    private static func loadedCatalog() -> [String: [String: String]] {
        state.lock.lock()
        if state.catalogLoaded, let cached = state.cachedCatalog {
            state.lock.unlock()
            return cached
        }
        let overridePath = state.catalogPathOverride
        state.lock.unlock()

        let resolved = discoverCatalogURL(overridePath: overridePath)
            .flatMap { try? Data(contentsOf: $0) }
            .flatMap { try? JSONDecoder().decode(CatalogDocument.self, from: $0) }
            .map { doc -> [String: [String: String]] in
                var map: [String: [String: String]] = [:]
                for (key, entry) in doc.strings {
                    var langMap: [String: String] = [:]
                    if let locs = entry.localizations {
                        for (lang, loc) in locs {
                            if let value = loc.stringUnit?.value {
                                langMap[lang] = value
                            }
                        }
                    }
                    map[key] = langMap
                }
                return map
            } ?? [:]

        state.lock.lock()
        state.cachedCatalog = resolved
        state.catalogLoaded = true
        state.lock.unlock()
        return resolved
    }

    private static func discoverCatalogURL(overridePath: String?) -> URL? {
        let fm = FileManager.default
        if let overridePath, !overridePath.isEmpty, fm.fileExists(atPath: overridePath) {
            return URL(fileURLWithPath: overridePath)
        }
        if let envPath = ProcessInfo.processInfo.environment["ANULUS_L10N_PATH"],
           !envPath.isEmpty,
           fm.fileExists(atPath: envPath) {
            return URL(fileURLWithPath: envPath)
        }
        var candidates: [URL] = []
        #if DEBUG
        let sourceDir = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent() // AnulusUI
            .deletingLastPathComponent() // Sources
            .deletingLastPathComponent() // macos
        candidates.append(sourceDir.appending(path: "Localizable.xcstrings"))
        #endif

        let cwd = URL(fileURLWithPath: fm.currentDirectoryPath)
        candidates.append(cwd.appending(path: "apps/macos/Localizable.xcstrings"))
        candidates.append(cwd.appending(path: "Localizable.xcstrings"))

        if let execURL = Bundle.main.executableURL {
            var dir = execURL.deletingLastPathComponent()
            for _ in 0..<6 {
                candidates.append(dir.appending(path: "Localizable.xcstrings"))
                candidates.append(dir.appending(path: "apps/macos/Localizable.xcstrings"))
                dir.deleteLastPathComponent()
            }
        }
        for url in candidates where fm.fileExists(atPath: url.path) {
            return url
        }
        return nil
    }
}
