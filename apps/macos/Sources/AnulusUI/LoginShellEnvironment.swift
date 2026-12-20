import Darwin
import Foundation

/// Reads PATH and proxy settings for applications launched from Finder or Dock.
public enum LoginShellEnvironment {
    private static let beginMarker = "__ANULUS_LOGIN_ENV_BEGIN__"
    private static let endMarker = "__ANULUS_LOGIN_ENV_END__"

    struct Snapshot: Equatable, Sendable {
        var path: String?
        var proxyEnvironment: [String: String] = [:]
    }

    actor Cache {
        private var resolved: Snapshot?
        private var inFlight: Task<Snapshot, Never>?
        private let probe: @Sendable () -> Snapshot

        init(probe: @escaping @Sendable () -> Snapshot) {
            self.probe = probe
        }

        func snapshot(refresh: Bool = false) async -> Snapshot {
            if let inFlight { return await inFlight.value }
            if !refresh, let resolved { return resolved }
            let task = Task.detached(priority: .userInitiated, operation: probe)
            inFlight = task
            let snapshot = await task.value
            resolved = snapshot.path == nil ? nil : snapshot
            inFlight = nil
            return snapshot
        }
    }

    private static let cache = Cache { probeSync() }

    public static func resolvedPath() async -> String? {
        await resolvedSnapshot().path
    }

    static func resolvedSnapshot(refresh: Bool = false) async -> Snapshot {
        await cache.snapshot(refresh: refresh)
    }

    public nonisolated static func parseProbeOutput(_ text: String) -> String? {
        parseSnapshot(text).path
    }

    nonisolated static func parseSnapshot(_ text: String) -> Snapshot {
        var snapshot = Snapshot()
        guard let begin = text.range(of: beginMarker, options: .backwards) else { return snapshot }
        let afterBegin = text[begin.upperBound...]
        let body = afterBegin.range(of: endMarker).map { afterBegin[..<$0.lowerBound] } ?? afterBegin
        let fields = body.contains("\0")
            ? body.split(separator: "\0")
            : body.split(whereSeparator: \.isNewline)
        for line in fields {
            guard let equals = line.firstIndex(of: "=") else { continue }
            let key = String(line[..<equals])
            let value = String(line[line.index(after: equals)...])
            if key == "PATH" {
                snapshot.path = snapshot.path ?? validatedPath(value)
            } else if SystemProxyResolver.proxyKeys.contains(key),
                      let value = SystemProxyResolver.cleanValue(value) {
                snapshot.proxyEnvironment[key] = value
            }
        }
        return snapshot
    }

    private nonisolated static func validatedPath(_ raw: String) -> String? {
        let path = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !path.isEmpty, !path.contains("\0"), !path.contains("\r"), !path.contains("\n") else { return nil }
        return path
    }

    public nonisolated static func probePathSync(
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> String? {
        if let injected = environment["ANULUS_LOGIN_PATH_OVERRIDE"] {
            return validatedPath(injected)
        }

        return probeSync(environment: environment).path
    }

    nonisolated static func shellExecutable(_ configured: String?) -> String {
        guard let path = configured?.trimmingCharacters(in: .whitespacesAndNewlines),
              path.hasPrefix("/"),
              ["fish", "sh", "bash", "zsh", "ksh", "dash"].contains(URL(fileURLWithPath: path).lastPathComponent)
        else { return "/bin/zsh" }
        return path
    }

    nonisolated static func probeSync(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        timeout: Duration = .milliseconds(2500)
    ) -> Snapshot {
        let shell = shellExecutable(environment["SHELL"])
        let fish = URL(fileURLWithPath: shell).lastPathComponent == "fish"
        let keys = ["PATH"] + SystemProxyResolver.proxyKeys
        let fields = keys.map { key in
            let expansion = fish ? "$\(key)" : "${\(key):-}"
            return "printf '\(key)=%s\\000' \"\(expansion)\""
        }.joined(separator: "; ")
        let command = "printf '\\n\(beginMarker)\\000'; \(fields); printf '\(endMarker)\\n'"
        var snapshot = readProbe(shell: shell, command: command, environment: environment, timeout: timeout)
        if let injected = environment["ANULUS_LOGIN_PATH_OVERRIDE"] {
            snapshot.path = validatedPath(injected)
        }
        return snapshot
    }

    private nonisolated static func readProbe(
        shell: String, command: String, environment: [String: String],
        timeout: Duration = .milliseconds(2500)
    ) -> Snapshot {
        let outputURL = FileManager.default.temporaryDirectory
            .appending(path: "anulus-login-env-\(UUID().uuidString)")
        guard FileManager.default.createFile(
            atPath: outputURL.path, contents: nil, attributes: [.posixPermissions: 0o600]
        ) else { return Snapshot() }
        defer { try? FileManager.default.removeItem(at: outputURL) }
        guard let output = try? FileHandle(forUpdating: outputURL) else { return Snapshot() }
        defer { try? output.close() }

        // Set the process group before exec so timeouts also stop profile subprocesses.
        var actions: posix_spawn_file_actions_t?
        var attributes: posix_spawnattr_t?
        guard posix_spawn_file_actions_init(&actions) == 0 else { return Snapshot() }
        defer { posix_spawn_file_actions_destroy(&actions) }
        guard posix_spawnattr_init(&attributes) == 0 else { return Snapshot() }
        defer { posix_spawnattr_destroy(&attributes) }
        guard posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_SETPGROUP)) == 0,
              posix_spawnattr_setpgroup(&attributes, 0) == 0,
              posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0) == 0,
              posix_spawn_file_actions_adddup2(&actions, output.fileDescriptor, STDOUT_FILENO) == 0,
              posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null", O_WRONLY, 0) == 0 else {
            return Snapshot()
        }

        var arguments = [shell, "-lc", command].map { strdup($0) } + [nil]
        var environmentPointers = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            arguments.forEach { free($0) }
            environmentPointers.forEach { free($0) }
        }
        var pid: pid_t = 0
        guard posix_spawn(&pid, shell, &actions, &attributes, &arguments, &environmentPointers) == 0 else {
            return Snapshot()
        }

        let deadline = ContinuousClock.now + timeout
        var status: Int32 = 0
        while ContinuousClock.now < deadline {
            switch waitpid(pid, &status, WNOHANG) {
            case pid:
                guard status == 0, let size = try? output.seekToEnd() else { return Snapshot() }
                try? output.seek(toOffset: size - min(size, 64 * 1024))
                guard let data = try? output.read(upToCount: 64 * 1024) else { return Snapshot() }
                return parseSnapshot(String(decoding: data, as: UTF8.self))
            case -1 where errno != EINTR:
                return Snapshot()
            default:
                Thread.sleep(forTimeInterval: 0.01)
            }
        }
        kill(-pid, SIGTERM)
        Thread.sleep(forTimeInterval: 0.2)
        kill(-pid, SIGKILL)
        while waitpid(pid, &status, 0) == -1 && errno == EINTR {}
        return Snapshot()
    }
}
