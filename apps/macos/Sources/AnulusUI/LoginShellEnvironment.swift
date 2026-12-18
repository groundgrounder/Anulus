import Darwin
import Foundation

/// One-shot asynchronous read-only probe of the user's login shell `PATH`.
///
/// Apps launched from Finder or Dock receive a minimal `launchd` `PATH`. Probing
/// `$SHELL -lc` once in a detached background task (bounded at 1.5s, writing to a
/// temporary file instead of a pipe to avoid EOF hangs from backgrounded profile jobs)
/// merges the user's CLI paths without ever blocking the main thread.
public enum LoginShellEnvironment {
    private nonisolated static let beginMarker = "__ANULUS_LOGIN_ENV_BEGIN__"
    private nonisolated static let endMarker = "__ANULUS_LOGIN_ENV_END__"
    private nonisolated static let probeCommand =
        "printf '\\n__ANULUS_LOGIN_ENV_BEGIN__\\nPATH=%s\\n__ANULUS_LOGIN_ENV_END__\\n' \"${PATH:-}\""

    private actor Cache {
        private var resolved: String??

        func path() async -> String? {
            if let resolved {
                return resolved
            }
            let probed = await Task.detached(priority: .utility) {
                LoginShellEnvironment.probePathSync()
            }.value
            resolved = probed
            return probed
        }
    }

    private static let cache = Cache()

    public static func resolvedPath() async -> String? {
        await cache.path()
    }

    public nonisolated static func parseProbeOutput(_ text: String) -> String? {
        guard let beginRange = text.range(of: beginMarker, options: .backwards) else {
            return nil
        }
        let afterBegin = text[beginRange.upperBound...]
        let body: Substring
        if let endRange = afterBegin.range(of: endMarker) {
            body = afterBegin[..<endRange.lowerBound]
        } else {
            body = afterBegin
        }
        for rawLine in body.split(whereSeparator: \.isNewline) {
            let line = rawLine.hasSuffix("\r") ? String(rawLine.dropLast()) : String(rawLine)
            guard let eq = line.firstIndex(of: "=") else { continue }
            let key = String(line[..<eq]).trimmingCharacters(in: .whitespaces)
            guard key == "PATH" else { continue }
            let value = String(line[line.index(after: eq)...])
                .trimmingCharacters(in: .whitespacesAndNewlines)
            guard !value.isEmpty,
                  !value.contains("\0"),
                  !value.contains("\r"),
                  !value.contains("\n") else { continue }
            return value
        }
        return nil
    }

    public nonisolated static func probePathSync(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> String? {
        if let injected = environment["ANULUS_LOGIN_PATH_OVERRIDE"] {
            let trimmed = injected.trimmingCharacters(in: .whitespacesAndNewlines)
            return trimmed.isEmpty ? nil : trimmed
        }
        let shell = environment["SHELL"].flatMap { $0.isEmpty ? nil : $0 } ?? "/bin/zsh"
        guard FileManager.default.isExecutableFile(atPath: shell) else { return nil }

        let outputURL = FileManager.default.temporaryDirectory
            .appending(path: "anulus-login-env-\(UUID().uuidString)")
        guard FileManager.default.createFile(atPath: outputURL.path, contents: nil),
              let handle = try? FileHandle(forWritingTo: outputURL) else {
            return nil
        }
        defer { try? FileManager.default.removeItem(at: outputURL) }

        let process = Process()
        process.executableURL = URL(fileURLWithPath: shell)
        process.arguments = ["-lc", probeCommand]
        process.environment = environment
        process.standardOutput = handle
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            try? handle.close()
            return nil
        }

        let deadline = Date().addingTimeInterval(1.5)
        while process.isRunning, Date() < deadline {
            Thread.sleep(forTimeInterval: 0.01)
        }
        if process.isRunning {
            process.terminate()
            let grace = Date().addingTimeInterval(0.2)
            while process.isRunning, Date() < grace {
                Thread.sleep(forTimeInterval: 0.01)
            }
            if process.isRunning {
                kill(process.processIdentifier, SIGKILL)
            }
        }
        process.waitUntilExit()
        try? handle.close()
        guard process.terminationStatus == 0,
              let data = try? Data(contentsOf: outputURL) else {
            return nil
        }
        let tail = data.suffix(64 * 1024)
        let text = String(decoding: tail, as: UTF8.self)
        return parseProbeOutput(text)
    }
}
