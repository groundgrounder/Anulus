import AnulusCore
import Foundation

public enum AppColorSchemePreference: String, Equatable, Sendable, CaseIterable {
    case system
    case light
    case dark
}

public enum SnapshotScenePreset: String, Equatable, Sendable {
    case l2
    case verify
    case modelPopover = "model-popover"
    case historyPopover = "history-popover"
    case editorConflict = "editor-conflict"
    case settings
    case stats
}

/// Parsed command-line and environment startup options.
public struct LaunchOptions: Equatable, Sendable {
    public var configPath: String
    public var dataDir: String
    public var homeDir: String
    public var colorScheme: AppColorSchemePreference
    public var language: String?
    public var snapshotOutputPath: String?
    public var inspectScene: SnapshotScenePreset?
    public var windowSize: CGSize?

    public init(
        configPath: String,
        dataDir: String,
        homeDir: String,
        colorScheme: AppColorSchemePreference = .system,
        language: String? = nil,
        snapshotOutputPath: String? = nil,
        inspectScene: SnapshotScenePreset? = nil,
        windowSize: CGSize? = nil
    ) {
        self.configPath = configPath
        self.dataDir = dataDir
        self.homeDir = homeDir
        self.colorScheme = colorScheme
        self.language = language
        self.snapshotOutputPath = snapshotOutputPath
        self.inspectScene = inspectScene
        self.windowSize = windowSize
    }

    public static func parse(
        arguments: [String] = ProcessInfo.processInfo.arguments,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        homeDir: String = NSHomeDirectory()
    ) -> LaunchOptions {
        var cliConfig: String?
        var colorScheme: AppColorSchemePreference = .system
        var language: String?
        var snapshotPath: String?
        var inspectScene: SnapshotScenePreset?
        var windowSize: CGSize?

        var index = 1
        while index < arguments.count {
            let arg = arguments[index]
            if arg == "--config", index + 1 < arguments.count {
                cliConfig = arguments[index + 1]
                index += 2
                continue
            } else if arg.hasPrefix("--config=") {
                cliConfig = String(arg.dropFirst("--config=".count))
            } else if arg == "--color-scheme", index + 1 < arguments.count {
                colorScheme = parseColorScheme(arguments[index + 1])
                index += 2
                continue
            } else if arg.hasPrefix("--color-scheme=") {
                colorScheme = parseColorScheme(String(arg.dropFirst("--color-scheme=".count)))
            } else if arg == "--language", index + 1 < arguments.count {
                language = arguments[index + 1]
                index += 2
                continue
            } else if arg.hasPrefix("--language=") {
                language = String(arg.dropFirst("--language=".count))
            } else if arg == "--snapshot", index + 1 < arguments.count {
                snapshotPath = arguments[index + 1]
                index += 2
                continue
            } else if arg.hasPrefix("--snapshot=") {
                snapshotPath = String(arg.dropFirst("--snapshot=".count))
            } else if arg == "--inspect-scene", index + 1 < arguments.count {
                inspectScene = SnapshotScenePreset(rawValue: arguments[index + 1].lowercased())
                index += 2
                continue
            } else if arg.hasPrefix("--inspect-scene=") {
                inspectScene = SnapshotScenePreset(
                    rawValue: String(arg.dropFirst("--inspect-scene=".count)).lowercased()
                )
            } else if arg.hasPrefix("--inspect-window-size=") {
                let raw = String(arg.dropFirst("--inspect-window-size=".count))
                let parts = raw.split(separator: "x")
                if parts.count == 2, let w = Double(parts[0]), let h = Double(parts[1]), w >= 600, h >= 400 {
                    windowSize = CGSize(width: w, height: h)
                }
            }
            index += 1
        }

        let resolvedConfig = resolveConfigPath(
            cliConfig: cliConfig,
            environment: environment,
            homeDir: homeDir
        )
        let resolvedDataDir = resolveDataDir(
            environment: environment,
            homeDir: homeDir
        )
        return LaunchOptions(
            configPath: resolvedConfig,
            dataDir: resolvedDataDir,
            homeDir: homeDir,
            colorScheme: colorScheme,
            language: language,
            snapshotOutputPath: snapshotPath,
            inspectScene: inspectScene,
            windowSize: windowSize
        )
    }

    private static func parseColorScheme(_ raw: String) -> AppColorSchemePreference {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "light":
            return .light
        case "dark":
            return .dark
        default:
            return .system
        }
    }

    /// Precedence: `--config` > `ANULUS_CONFIG` > `$XDG_CONFIG_HOME/anulus/config.toml` > `~/.config/anulus/config.toml`.
    public static func resolveConfigPath(
        cliConfig: String?,
        environment: [String: String],
        homeDir: String
    ) -> String {
        if let cliConfig, !cliConfig.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return expandTilde(cliConfig, homeDir: homeDir)
        }
        if let envConfig = environment["ANULUS_CONFIG"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !envConfig.isEmpty {
            return expandTilde(envConfig, homeDir: homeDir)
        }
        if let xdg = environment["XDG_CONFIG_HOME"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !xdg.isEmpty {
            return URL(fileURLWithPath: expandTilde(xdg, homeDir: homeDir))
                .appending(path: "anulus/config.toml").path
        }
        return URL(fileURLWithPath: homeDir)
            .appending(path: ".config/anulus/config.toml").path
    }

    /// Precedence: `ANULUS_DATA_DIR` > `~/Library/Application Support/Anulus`.
    public static func resolveDataDir(
        environment: [String: String],
        homeDir: String
    ) -> String {
        if let envData = environment["ANULUS_DATA_DIR"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !envData.isEmpty {
            return expandTilde(envData, homeDir: homeDir)
        }
        return URL(fileURLWithPath: homeDir)
            .appending(path: "Library/Application Support/Anulus").path
    }

    public static func expandTilde(_ path: String, homeDir: String) -> String {
        if path == "~" {
            return homeDir
        }
        if path.hasPrefix("~/") {
            let suffix = String(path.dropFirst(2))
            return URL(fileURLWithPath: homeDir).appending(path: suffix).path
        }
        return path
    }
}

/// Locates `anulus` MCP helper executable and `workflow/skills` root across bundle, repo, and PATH layouts.
public enum RuntimeLocator {
    /// Precedence: `ANULUS_CLI` > `Contents/Helpers/anulus` > sibling `anulus` > `target/release/anulus` > `PATH`.
    public static func resolveMcpProgram(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        bundleURL: URL? = Bundle.main.bundleURL,
        executableURL: URL? = Bundle.main.executableURL,
        pathEnv: String? = nil
    ) -> String {
        let fm = FileManager.default
        if let envCli = environment["ANULUS_CLI"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !envCli.isEmpty {
            return envCli
        }
        if let bundleURL {
            let helper = bundleURL.appending(path: "Contents/Helpers/anulus")
            if fm.isExecutableFile(atPath: helper.path) {
                return helper.path
            }
        }
        if let executableURL {
            let sibling = executableURL.deletingLastPathComponent().appending(path: "anulus")
            if fm.isExecutableFile(atPath: sibling.path) {
                return sibling.path
            }
            var ancestor = executableURL.deletingLastPathComponent()
            for _ in 0..<6 {
                let releaseBin = ancestor.appending(path: "target/release/anulus")
                if fm.isExecutableFile(atPath: releaseBin.path) {
                    return releaseBin.path
                }
                ancestor.deleteLastPathComponent()
            }
        }
        let cwdRelease = URL(fileURLWithPath: fm.currentDirectoryPath)
            .appending(path: "target/release/anulus")
        if fm.isExecutableFile(atPath: cwdRelease.path) {
            return cwdRelease.path
        }
        let probed = probeCommandExecutable(command: "anulus", pathEnv: pathEnv)
        if let resolved = probed.resolvedPath {
            return resolved
        }
        return "anulus"
    }

    /// Precedence: `ANULUS_SKILLS` > `Contents/Resources/workflow/skills` > repo `workflow/skills` > `~/.config/anulus/skills`.
    public static func resolveSkillsRoot(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        bundleURL: URL? = Bundle.main.bundleURL,
        executableURL: URL? = Bundle.main.executableURL,
        homeDir: String = NSHomeDirectory()
    ) -> String {
        let fm = FileManager.default
        if let envSkills = environment["ANULUS_SKILLS"]?
            .trimmingCharacters(in: .whitespacesAndNewlines),
           !envSkills.isEmpty {
            return LaunchOptions.expandTilde(envSkills, homeDir: homeDir)
        }
        if let bundleURL {
            let bundled = bundleURL.appending(path: "Contents/Resources/workflow/skills")
            if isDirectory(bundled.path, fm: fm) {
                return bundled.path
            }
        }
        if let executableURL {
            var ancestor = executableURL.deletingLastPathComponent()
            for _ in 0..<6 {
                let candidate = ancestor.appending(path: "workflow/skills")
                if isDirectory(candidate.path, fm: fm) {
                    return candidate.path
                }
                ancestor.deleteLastPathComponent()
            }
        }
        let cwdCandidate = URL(fileURLWithPath: fm.currentDirectoryPath)
            .appending(path: "workflow/skills")
        if isDirectory(cwdCandidate.path, fm: fm) {
            return cwdCandidate.path
        }
        return URL(fileURLWithPath: homeDir)
            .appending(path: ".config/anulus/skills").path
    }

    private static func isDirectory(_ path: String, fm: FileManager) -> Bool {
        var isDir: ObjCBool = false
        return fm.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
    }
}
