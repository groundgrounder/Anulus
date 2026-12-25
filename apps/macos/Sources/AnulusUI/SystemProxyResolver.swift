import CFNetwork
import Foundation

enum SystemProxyResolver {
    private static let proxyNames = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "FTP_PROXY", "NO_PROXY"]
    static let proxyKeys = proxyNames.flatMap { [$0, $0.lowercased()] }

    private final class ProxySettingsCache: @unchecked Sendable {
        static let shared = ProxySettingsCache()
        private static let ttl: Duration = .seconds(5)
        private let lock = NSLock()
        private var cachedSettings: [String: Any]?
        private var cachedAt: ContinuousClock.Instant?

        func currentSettings(bypassCache: Bool) -> [String: Any] {
            let now = ContinuousClock.now
            if !bypassCache {
                lock.lock()
                if let cachedSettings, let cachedAt, now - cachedAt < Self.ttl {
                    lock.unlock()
                    return cachedSettings
                }
                lock.unlock()
            }
            let fresh = (CFNetworkCopySystemProxySettings()?.takeRetainedValue() as? [String: Any]) ?? [:]
            lock.lock()
            cachedSettings = fresh
            cachedAt = now
            lock.unlock()
            return fresh
        }
    }

    nonisolated static func resolve(login: [String: String], bypassCache: Bool = false) -> [String: String] {
        let settings = ProxySettingsCache.shared.currentSettings(bypassCache: bypassCache)
        return resolve(system: settings, process: ProcessInfo.processInfo.environment, login: login)
    }

    static func resolve(
        system: [String: Any], process: [String: String], login: [String: String]
    ) -> [String: String] {
        let socks = endpoint("SOCKS", scheme: "socks5", settings: system)
        let systemValues = [
            "HTTP_PROXY": endpoint("HTTP", scheme: "http", settings: system) ?? socks,
            "HTTPS_PROXY": endpoint("HTTPS", scheme: "http", settings: system) ?? socks,
            "ALL_PROXY": socks,
        ].compactMapValues { $0 }
        var result: [String: String] = [:]
        for upper in proxyNames.dropLast() {
            let lower = upper.lowercased()
            let value = systemValues[upper]
                ?? cleanValue(process[lower]) ?? cleanValue(process[upper])
                ?? cleanValue(login[lower]) ?? cleanValue(login[upper])
            result[upper] = value
            result[lower] = value
        }

        let exceptions = (system["ExceptionsList"] as? [Any])?.compactMap { $0 as? String } ?? []
        let entries = exceptions
            + [process["NO_PROXY"], process["no_proxy"], login["NO_PROXY"], login["no_proxy"]].compactMap { $0 }
            + ["127.0.0.1", "localhost", "::1"]
        var seen: Set<String> = []
        let bypass = entries.flatMap { $0.components(separatedBy: ",") }
            .compactMap(cleanValue)
            .filter { seen.insert($0.lowercased()).inserted }
            .joined(separator: ",")
        result["NO_PROXY"] = bypass
        result["no_proxy"] = bypass
        return result
    }

    static func cleanValue(_ raw: String?) -> String? {
        guard let raw, !raw.contains("\0"), !raw.contains(where: \.isNewline) else { return nil }
        let value = raw.trimmingCharacters(in: .whitespaces)
        return value.isEmpty ? nil : value
    }

    private static func endpoint(_ name: String, scheme: String, settings: [String: Any]) -> String? {
        guard (settings["\(name)Enable"] as? NSNumber)?.boolValue == true,
              let host = cleanValue(settings["\(name)Proxy"] as? String),
              !host.contains(where: \.isWhitespace),
              let port = settings["\(name)Port"] as? Int,
              (1...65535).contains(port) else { return nil }
        var url = URLComponents()
        url.scheme = scheme
        url.host = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
        url.port = port
        return url.url?.absoluteString
    }
}
