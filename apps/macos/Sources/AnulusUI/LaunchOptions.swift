import AnulusCore
import Foundation

public enum AppColorSchemePreference: String, Equatable, Sendable, CaseIterable {
    case system
    case light
    case dark
}

#if DEBUG
public enum SnapshotScenePreset: String, Equatable, Sendable {
    case l2
    case verify
    case modelPopover = "model-popover"
    case historyPopover = "history-popover"
    case editorConflict = "editor-conflict"
    case settings
    case settingsWorkspaces = "settings-workspaces"
    case settingsTools = "settings-tools"
    case settingsRouting = "settings-routing"
    case settingsRoutingVerify = "settings-routing-verify"
    case stats
    case statsUsage = "stats-usage"
    case statsQuality = "stats-quality"
    case statsRhythm = "stats-rhythm"
    case statsRuns = "stats-runs"
    case shellBrowse = "shell-browse"
    case shellScrolled = "shell-scrolled"
    case shellIncreasedContrast = "shell-increased-contrast"
    case shellNarrow = "shell-narrow"
    case shellInactive = "shell-inactive"
    case shellDiagnostics = "shell-diagnostics"
    case fileTreeMarkdown = "filetree-markdown"
    case newSessionSheet = "new-session-sheet"
    case userInput = "user-input"
}
#endif

/// Parsed command-line and environment startup options.
public struct LaunchOptions: Equatable, Sendable {
    public var configPath: String
    public var dataDir: String
    public var homeDir: String
    public var colorScheme: AppColorSchemePreference
    public var language: String?
    #if DEBUG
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
    #else
    public init(
        configPath: String,
        dataDir: String,
        homeDir: String,
        colorScheme: AppColorSchemePreference = .system,
        language: String? = nil
    ) {
        self.configPath = configPath
        self.dataDir = dataDir
        self.homeDir = homeDir
        self.colorScheme = colorScheme
        self.language = language
    }
    #endif

    public static func parse(
        arguments: [String] = ProcessInfo.processInfo.arguments,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        homeDir: String = NSHomeDirectory()
    ) -> LaunchOptions {
        var cliConfig: String?
        var colorScheme: AppColorSchemePreference = .system
        var language: String?
        #if DEBUG
        var snapshotPath: String?
        var inspectScene: SnapshotScenePreset?
        var windowSize: CGSize?
        #endif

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
            } else {
                #if DEBUG
                if arg == "--snapshot", index + 1 < arguments.count {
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
                } else if arg == "--inspect-window-size", index + 1 < arguments.count {
                    windowSize = parseWindowSize(arguments[index + 1])
                    index += 2
                    continue
                } else if arg.hasPrefix("--inspect-window-size=") {
                    windowSize = parseWindowSize(String(arg.dropFirst("--inspect-window-size=".count)))
                }
                #endif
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
        #if DEBUG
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
        #else
        return LaunchOptions(
            configPath: resolvedConfig,
            dataDir: resolvedDataDir,
            homeDir: homeDir,
            colorScheme: colorScheme,
            language: language
        )
        #endif
    }

    #if DEBUG
    private static func parseWindowSize(_ raw: String) -> CGSize? {
        let parts = raw.split(separator: "x")
        guard parts.count == 2, let width = Double(parts[0]), let height = Double(parts[1]),
              width.isFinite, height.isFinite, width >= 600, height >= 400 else { return nil }
        return CGSize(width: width, height: height)
    }
    #endif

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
            return absolutePath(envData, homeDir: homeDir)
        }
        return URL(fileURLWithPath: homeDir)
            .appending(path: "Library/Application Support/Anulus").path
    }

    static func absolutePath(_ path: String, homeDir: String) -> String {
        URL(fileURLWithPath: expandTilde(path, homeDir: homeDir)).standardizedFileURL.path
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

    /// Abbreviates a leading `homeDir` prefix (or its symlink-resolved path) to `~` / `~/...`.
    public static func abbreviateHome(_ path: String, homeDir: String) -> String {
        var trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "" }
        while trimmed.count > 1 && trimmed.hasSuffix("/") {
            trimmed.removeLast()
        }
        let homeTrimmed = homeDir.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !homeTrimmed.isEmpty else { return trimmed }

        var candidates: [String] = [homeTrimmed]
        let canonicalHome = URL(fileURLWithPath: homeTrimmed).resolvingSymlinksInPath().path
        if canonicalHome != homeTrimmed {
            candidates.append(canonicalHome)
        }
        for candidate in candidates {
            var clean = candidate
            while clean.count > 1 && clean.hasSuffix("/") {
                clean.removeLast()
            }
            if clean == "/" { continue }
            if trimmed == clean {
                return "~"
            }
            let prefix = clean + "/"
            if trimmed.hasPrefix(prefix) {
                return "~/" + String(trimmed.dropFirst(prefix.count))
            }
        }
        return trimmed
    }
}

/// Locates `anulus` MCP helper executable and `workflow/skills` root across bundle, repo, and PATH layouts.
public enum RuntimeLocator {
    /// Precedence: `ANULUS_CLI` > bundled helper > sibling > repository release > PATH.
    public static func resolveMcpProgram(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        bundleURL: URL? = Bundle.main.bundleURL,
        executableURL: URL? = Bundle.main.executableURL,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory()
    ) -> String? {
        if let envCli = environment["ANULUS_CLI"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           !envCli.isEmpty {
            return probeCommandExecutable(command: LaunchOptions.absolutePath(envCli, homeDir: homeDir), pathEnv: pathEnv).resolvedPath
        }
        let fm = FileManager.default
        var candidates: [URL] = []
        if let bundleURL { candidates.append(bundleURL.appending(path: "Contents/Helpers/anulus")) }
        if let executableURL {
            let directory = executableURL.resolvingSymlinksInPath().deletingLastPathComponent()
            candidates.append(directory.appending(path: "anulus"))
            candidates += ancestors(startingAt: directory).map { $0.appending(path: "target/release/anulus") }
        }
        let current = URL(fileURLWithPath: fm.currentDirectoryPath)
        candidates += ancestors(startingAt: current).map { $0.appending(path: "target/release/anulus") }
        return candidates.lazy.compactMap {
            probeCommandExecutable(command: $0.path, pathEnv: pathEnv).resolvedPath
        }.first ?? probeCommandExecutable(command: "anulus", pathEnv: pathEnv).resolvedPath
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
            return LaunchOptions.absolutePath(envSkills, homeDir: homeDir)
        }
        if let bundleURL {
            let bundled = bundleURL.appending(path: "Contents/Resources/workflow/skills")
            if isDirectory(bundled.path, fm: fm) {
                return bundled.path
            }
        }
        if let executableURL {
            let directory = executableURL.resolvingSymlinksInPath().deletingLastPathComponent()
            for ancestor in ancestors(startingAt: directory) {
                let candidate = ancestor.appending(path: "workflow/skills")
                if isDirectory(candidate.path, fm: fm) { return candidate.path }
            }
        }
        for ancestor in ancestors(startingAt: URL(fileURLWithPath: fm.currentDirectoryPath)) {
            let candidate = ancestor.appending(path: "workflow/skills")
            if isDirectory(candidate.path, fm: fm) { return candidate.path }
        }
        return URL(fileURLWithPath: homeDir)
            .appending(path: ".config/anulus/skills").path
    }

    private static func ancestors(startingAt directory: URL) -> [URL] {
        var result = [directory]
        var ancestor = directory
        while ancestor.path != "/" {
            let parent = ancestor.deletingLastPathComponent()
            if parent.path.isEmpty || parent.path == ancestor.path { break }
            result.append(parent)
            ancestor = parent
        }
        return result
    }

    private static func isDirectory(_ path: String, fm: FileManager) -> Bool {
        var isDir: ObjCBool = false
        return fm.fileExists(atPath: path, isDirectory: &isDir) && isDir.boolValue
    }
}
