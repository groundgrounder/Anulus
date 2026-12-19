import Darwin
import Foundation

/// Reads the login shell PATH for applications launched from Finder or Dock.
public enum LoginShellEnvironment {
    private static let beginMarker = "__ANULUS_LOGIN_ENV_BEGIN__"
    private static let endMarker = "__ANULUS_LOGIN_ENV_END__"

    actor Cache {
        private var resolved: String?
        private var inFlight: Task<String?, Never>?
        private let probe: @Sendable () -> String?

        init(probe: @escaping @Sendable () -> String?) {
            self.probe = probe
        }

        func path() async -> String? {
            if let resolved { return resolved }
            if let inFlight { return await inFlight.value }
            let task = Task.detached(priority: .utility, operation: probe)
            inFlight = task
            let path = await task.value
            resolved = path
            inFlight = nil
            return path
        }
    }

    private static let cache = Cache { probePathSync() }

    public static func resolvedPath() async -> String? {
        await cache.path()
    }

    public nonisolated static func parseProbeOutput(_ text: String) -> String? {
        guard let begin = text.range(of: beginMarker, options: .backwards) else { return nil }
        let afterBegin = text[begin.upperBound...]
        let body = afterBegin.range(of: endMarker).map { afterBegin[..<$0.lowerBound] } ?? afterBegin
        for line in body.split(whereSeparator: \.isNewline) {
            guard line.hasPrefix("PATH="), let path = validatedPath(String(line.dropFirst(5))) else { continue }
            return path
        }
        return nil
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

        let configured = environment["SHELL"] ?? "/bin/zsh"
        let basename = URL(fileURLWithPath: configured).lastPathComponent
        let shell: String
        let command: String
        switch basename {
        case "fish":
            shell = configured
            command = "printf '\\n\(beginMarker)\\nPATH='; /usr/bin/printenv PATH; printf '\\n\(endMarker)\\n'"
        case "sh", "bash", "zsh", "ksh", "dash":
            shell = configured
            command = "printf '\\n\(beginMarker)\\nPATH=%s\\n\(endMarker)\\n' \"${PATH:-}\""
        default:
            shell = "/bin/zsh"
            command = "printf '\\n\(beginMarker)\\nPATH=%s\\n\(endMarker)\\n' \"${PATH:-}\""
        }
        guard shell.hasPrefix("/") else { return nil }

        let outputURL = FileManager.default.temporaryDirectory
            .appending(path: "anulus-login-env-\(UUID().uuidString)")
        guard FileManager.default.createFile(
            atPath: outputURL.path, contents: nil, attributes: [.posixPermissions: 0o600]
        ) else { return nil }
        defer { try? FileManager.default.removeItem(at: outputURL) }
        guard let output = try? FileHandle(forUpdating: outputURL) else { return nil }
        defer { try? output.close() }

        // Set the process group before exec so timeouts also stop profile subprocesses.
        var actions: posix_spawn_file_actions_t?
        var attributes: posix_spawnattr_t?
        guard posix_spawn_file_actions_init(&actions) == 0 else { return nil }
        defer { posix_spawn_file_actions_destroy(&actions) }
        guard posix_spawnattr_init(&attributes) == 0 else { return nil }
        defer { posix_spawnattr_destroy(&attributes) }
        guard posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_SETPGROUP)) == 0,
              posix_spawnattr_setpgroup(&attributes, 0) == 0,
              posix_spawn_file_actions_addopen(&actions, STDIN_FILENO, "/dev/null", O_RDONLY, 0) == 0,
              posix_spawn_file_actions_adddup2(&actions, output.fileDescriptor, STDOUT_FILENO) == 0,
              posix_spawn_file_actions_addopen(&actions, STDERR_FILENO, "/dev/null", O_WRONLY, 0) == 0 else {
            return nil
        }

        var arguments = [shell, "-lc", command].map { strdup($0) } + [nil]
        var environmentPointers = environment.map { strdup("\($0.key)=\($0.value)") } + [nil]
        defer {
            arguments.forEach { free($0) }
            environmentPointers.forEach { free($0) }
        }
        var pid: pid_t = 0
        guard posix_spawn(&pid, shell, &actions, &attributes, &arguments, &environmentPointers) == 0 else {
            return nil
        }

        let deadline = ContinuousClock.now + .milliseconds(1500)
        var status: Int32 = 0
        while ContinuousClock.now < deadline {
            switch waitpid(pid, &status, WNOHANG) {
            case pid:
                guard status == 0, let size = try? output.seekToEnd() else { return nil }
                try? output.seek(toOffset: size - min(size, 64 * 1024))
                guard let data = try? output.read(upToCount: 64 * 1024) else { return nil }
                return parseProbeOutput(String(decoding: data, as: UTF8.self))
            case -1 where errno != EINTR:
                return nil
            default:
                Thread.sleep(forTimeInterval: 0.01)
            }
        }
        kill(-pid, SIGTERM)
        Thread.sleep(forTimeInterval: 0.2)
        kill(-pid, SIGKILL)
        while waitpid(pid, &status, 0) == -1 && errno == EINTR {}
        return nil
    }
}
