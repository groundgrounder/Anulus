import AnulusCore
import AppKit
import Darwin
import SwiftUI
import Foundation
import Testing
import os
@testable import AnulusUI

@Suite("Window Policy, Startup Config & Layout")
@MainActor
struct WindowPolicyAndLayoutTests {
    @Test("InspectionWindowPolicy resolves interactive, background, and foreground matrix")
    func inspectionPolicyMatrix() {
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: [:], isTestHost: false) == .interactive)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: [:], isTestHost: true) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--snapshot=/tmp/out.png"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-scene=l2"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--snapshot=/tmp/out.png", "--inspect-foreground"], environment: [:], isTestHost: true) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-foreground", "--inspect-background"], environment: [:], isTestHost: false) == .background)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus", "--inspect-background", "--inspect-foreground"], environment: [:], isTestHost: false) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: ["ANULUS_INSPECT_FOREGROUND": "1"], isTestHost: true) == .foreground)
        #expect(InspectionWindowPolicy.resolve(arguments: ["Anulus"], environment: ["ANULUS_INSPECT_BACKGROUND": "true"], isTestHost: false) == .background)

        #expect(InspectionWindowPolicy.activationPolicy(for: .background) == .accessory)
        #expect(InspectionWindowPolicy.activationPolicy(for: .interactive) == .regular)
        #expect(InspectionWindowPolicy.activationPolicy(for: .foreground) == .regular)

        #expect(InspectionWindowPolicy.sidebarEffectState(for: .background) == .active)
        #expect(InspectionWindowPolicy.sidebarEffectState(for: .interactive) == .followsWindowActiveState)
        #expect(InspectionWindowPolicy.sidebarEffectState(for: .foreground) == .followsWindowActiveState)
    }

    @Test("NonIntrusiveTestWindow stays below normal level and never takes focus")
    func nonIntrusiveTestWindowLayering() {
        let window = NonIntrusiveTestWindow(
            contentRect: NSRect(x: 0, y: 0, width: 960, height: 640),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        defer { window.close() }

        window.makeKeyAndOrderFront(nil)
        #expect(NSApplication.shared.activationPolicy() == .prohibited)
        #expect(window.level == TestWindowSupport.backgroundWindowLevel)
        #expect(window.level.rawValue < NSWindow.Level.normal.rawValue)
        #expect(window.collectionBehavior.contains(.ignoresCycle))
        #expect(!window.collectionBehavior.contains(.moveToActiveSpace))
        #expect(window.ignoresMouseEvents)
    }

    @Test("LaunchOptions resolves config, data dir, color scheme, and snapshot precedence")
    func launchOptionsPrecedence() {
        let home = "/sample-home"
        let defaultOpts = LaunchOptions.parse(arguments: ["Anulus"], environment: [:], homeDir: home)
        #expect(defaultOpts.configPath == "/sample-home/.config/anulus/config.toml")
        #expect(defaultOpts.dataDir == "/sample-home/Library/Application Support/Anulus")
        #expect(defaultOpts.colorScheme == .system)

        let xdgOpts = LaunchOptions.parse(
            arguments: ["Anulus"],
            environment: ["XDG_CONFIG_HOME": "/sample-xdg"],
            homeDir: home
        )
        #expect(xdgOpts.configPath == "/sample-xdg/anulus/config.toml")

        let envOpts = LaunchOptions.parse(
            arguments: ["Anulus"],
            environment: [
                "XDG_CONFIG_HOME": "/sample-xdg",
                "ANULUS_CONFIG": "~/custom.toml",
                "ANULUS_DATA_DIR": "/tmp/anulus-data",
            ],
            homeDir: home
        )
        #expect(envOpts.configPath == "/sample-home/custom.toml")
        #expect(envOpts.dataDir == "/tmp/anulus-data")

        let cliOpts = LaunchOptions.parse(
            arguments: [
                "Anulus",
                "--config", "/override/config.toml",
                "--color-scheme", "dark",
                "--language=zh-Hans",
                "--snapshot=/tmp/out.png",
                "--inspect-scene=verify",
                "--inspect-window-size=1280x800",
            ],
            environment: ["ANULUS_CONFIG": "/ignored.toml"],
            homeDir: home
        )
        #expect(cliOpts.configPath == "/override/config.toml")
        #expect(cliOpts.colorScheme == .dark)
        #expect(cliOpts.language == "zh-Hans")
        #expect(cliOpts.snapshotOutputPath == "/tmp/out.png")
        #expect(cliOpts.inspectScene == .verify)
        #expect(cliOpts.windowSize == CGSize(width: 1280, height: 800))

        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=editor-conflict"], environment: [:], homeDir: home).inspectScene
                == .editorConflict
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=settings"], environment: [:], homeDir: home).inspectScene
                == .settings
        )
        #expect(
            LaunchOptions.parse(arguments: ["Anulus", "--inspect-scene=stats"], environment: [:], homeDir: home).inspectScene
                == .stats
        )
    }

    @Test("LoginShellEnvironment parses sentinel block ignoring noisy shell output")
    func loginShellOutputParsing() {
        let noisy = """
        Welcome banner
        PATH=/wrong/banner/path
        __ANULUS_LOGIN_ENV_BEGIN__
        PATH=/opt/homebrew/bin:/usr/local/bin:/usr/bin
        __ANULUS_LOGIN_ENV_END__
        trailing message
        """
        #expect(LoginShellEnvironment.parseProbeOutput(noisy) == "/opt/homebrew/bin:/usr/local/bin:/usr/bin")
        #expect(LoginShellEnvironment.parseProbeOutput("no markers here") == nil)
    }

    @Test("SidebarResizePolicy clamps, warns near collapse, and restores prior width on collapse")
    func sidebarResizePolicyBehavior() {
        let normal = SidebarResizePolicy.evaluate(startWidth: 270, signedDelta: 40)
        #expect(normal == .resize(width: 310, approachingCollapse: false))

        let clampedMax = SidebarResizePolicy.evaluate(startWidth: 460, signedDelta: 100)
        #expect(clampedMax == .resize(width: 480, approachingCollapse: false))

        let warning = SidebarResizePolicy.evaluate(startWidth: 270, signedDelta: -120)
        #expect(warning == .resize(width: 200, approachingCollapse: true))

        let collapsed = SidebarResizePolicy.evaluate(startWidth: 270, signedDelta: -160)
        #expect(collapsed == .collapse(restoredWidth: 270))
    }

    @Test("WindowCloseGuard only prompts confirmation when host reports running work")
    func closeGuardContract() {
        #expect(WindowCloseGuard.requiresConfirmation(hasRunningWork: true))
        #expect(!WindowCloseGuard.requiresConfirmation(hasRunningWork: false))
    }
    @Test("Spaced inspection arguments keep automation in the background")
    func spacedInspectionArguments() {
        for (flag, value) in [("--inspect-scene", "l2"), ("--inspect-popover", "history"), ("--inspect-window-size", "1280x800")] {
            #expect(InspectionWindowPolicy.resolve(
                arguments: ["Anulus", flag, value], environment: [:], isTestHost: false
            ) == .background)
        }
        let options = LaunchOptions.parse(
            arguments: ["Anulus", "--inspect-scene", "verify", "--inspect-window-size", "1280x800"],
            environment: [:]
        )
        #expect(options.inspectScene == .verify)
        #expect(options.windowSize == CGSize(width: 1280, height: 800))
    }

    @Test("Runtime paths resolve tilde and symlinks while rejecting executable directories")
    func runtimeLocatorResolvesAbsolutePaths() async throws {
        let root = URL(fileURLWithPath: (FileManager.default.temporaryDirectory.path as NSString).resolvingSymlinksInPath)
            .appending(path: "anulus-locator-\(UUID())")
        let checkout = root.appending(path: "repo")
        let bin = checkout.appending(path: "target/release")
        let skills = checkout.appending(path: "workflow/skills")
        try FileManager.default.createDirectory(at: bin, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: skills, withIntermediateDirectories: true)
        let cli = bin.appending(path: "anulus")
        try Data("#!/bin/sh\nexit 0\n".utf8).write(to: cli)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: cli.path)
        let app = bin.appending(path: "AnulusUI")
        try Data().write(to: app)
        let link = root.appending(path: "symlink")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: app)

        let explicit = try #require(RuntimeLocator.resolveMcpProgram(
            environment: ["ANULUS_CLI": "~/repo/target/release/anulus"],
            bundleURL: nil, executableURL: nil, homeDir: root.path
        ))
        #expect(explicit.hasPrefix("/"))
        #expect(try inode(of: explicit) == inode(of: cli.path))
        #expect(RuntimeLocator.resolveMcpProgram(
            environment: ["ANULUS_CLI": "~/repo/target/release"],
            bundleURL: nil, executableURL: nil, homeDir: root.path
        ) == nil)
        let throughLink = try #require(RuntimeLocator.resolveMcpProgram(
            environment: [:], bundleURL: nil, executableURL: link
        ))
        #expect(throughLink == explicit)
        #expect(RuntimeLocator.resolveSkillsRoot(
            environment: [:], bundleURL: nil, executableURL: link, homeDir: root.path
        ) == skills.resolvingSymlinksInPath().path)
        #expect(RuntimeLocator.resolveSkillsRoot(
            environment: ["ANULUS_SKILLS": "local-skills"], bundleURL: nil, executableURL: nil
        ) == URL(fileURLWithPath: "local-skills").standardizedFileURL.path)
        #expect(LaunchOptions.resolveDataDir(environment: ["ANULUS_DATA_DIR": "data-path"], homeDir: root.path)
                == URL(fileURLWithPath: "data-path").standardizedFileURL.path)

        let editor = bin.appending(path: "sample-editor")
        let output = root.appending(path: "editor.log")
        try Data("#!/bin/sh\nprintf '%s\\n%s' \"$PATH\" \"$2\" > \"$1\"\n".utf8).write(to: editor)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: editor.path)
        let source = root.appending(path: "source.txt")
        try Data("file".utf8).write(to: source)
        let inspector = FileInspectorStore()
        await inspector.openFile(at: source, line: nil, preferredMode: .source)
        #expect(!inspector.openCurrentExternally(externalEditor: ["missing-sample-editor"], pathEnv: bin.path))
        #expect(inspector.openCurrentExternally(externalEditor: ["sample-editor", output.path], pathEnv: bin.path))
        for _ in 0..<60 {
            if (try? String(contentsOf: output, encoding: .utf8))?.hasSuffix(source.path) == true { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let captured = try String(contentsOf: output, encoding: .utf8)
        #expect(captured.hasPrefix(bin.path + ":"))
        #expect(captured.hasSuffix("\n" + source.path))
        try FileManager.default.removeItem(at: output)
        #expect(inspector.openCurrentExternally(
            externalEditor: ["~/repo/target/release/sample-editor", output.path], pathEnv: bin.path, homeDir: root.path
        ))
        for _ in 0..<60 {
            if (try? String(contentsOf: output, encoding: .utf8))?.hasSuffix(source.path) == true { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let fromTilde = try String(contentsOf: output, encoding: .utf8)
        #expect(fromTilde.hasPrefix(bin.path + ":"))
        #expect(fromTilde.hasSuffix("\n" + source.path))
    }

    private func inode(of path: String) throws -> NSNumber? {
        try FileManager.default.attributesOfItem(atPath: path)[.systemFileNumber] as? NSNumber
    }

    @Test("Login PATH supports fish and non-POSIX fallback and retries after process-group timeouts")
    func loginShellProbeAndTimeoutRecovery() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-login-test-\(UUID())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let fish = root.appending(path: "fish")
        let fishFixture = """
        #!/bin/sh
        test "$1" = "-lc" || exit 1
        case "$2" in *'"$PATH"'*) ;; *) exit 2;; esac
        if read stray; then exit 3; fi
        export PATH="/test/fish:/usr/bin"
        exec /bin/sh -c "$2"
        """
        try Data(fishFixture.utf8).write(to: fish)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: fish.path)
        let zsh = root.appending(path: "zsh")
        let pidFile = root.appending(path: "child.pid")
        let zshFixture = """
        #!/bin/sh
        if test -f "$PROBE_PID_FILE"; then
          export PATH="/test/retry:/usr/bin"
          exec /bin/sh -c "$2"
        fi
        /bin/sleep 30 &
        printf '%s\\n' "$!" > "$PROBE_PID_FILE.tmp"
        mv "$PROBE_PID_FILE.tmp" "$PROBE_PID_FILE"
        trap 'wait; exit 0' TERM
        wait
        """
        try Data(zshFixture.utf8).write(to: zsh)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: zsh.path)

        let fishPath = await Task.detached(priority: .userInitiated) {
            LoginShellEnvironment.probePathSync(environment: ["SHELL": fish.path])
        }.value
        #expect(fishPath == "/test/fish:/usr/bin")
        let fallback = await Task.detached(priority: .userInitiated) {
            LoginShellEnvironment.probePathSync(environment: [
                "SHELL": "/bin/tcsh", "ZDOTDIR": root.path, "PATH": "/usr/bin:/bin"
            ])
        }.value
        #expect(fallback?.contains("/usr/bin") == true)

        let cache = LoginShellEnvironment.Cache {
            LoginShellEnvironment.probeSync(environment: ["SHELL": zsh.path, "PROBE_PID_FILE": pidFile.path])
        }
        let started = ContinuousClock.now
        #expect(await cache.snapshot().path == nil)
        #expect(ContinuousClock.now - started < .seconds(6))
        let pid = try #require(Int32(String(contentsOf: pidFile, encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)))
        #expect(kill(pid, 0) == -1)
        #expect(await cache.snapshot().path == "/test/retry:/usr/bin")
        try FileManager.default.removeItem(at: zsh)
        #expect(await cache.snapshot().path == "/test/retry:/usr/bin")
    }

    @Test("Cold-start and settings errors localize precisely in both languages")
    func startupSettingsAndLocalizedErrors() async throws {
        let settings = SettingsStore(host: nil)
        #expect(!settings.canSave)
        #expect(await settings.save() == nil)
        #expect(settings.errorMessage == settings.unavailableMessage)
        #expect(settings.errorMessage?.isEmpty == false)

        let file = FileManager.default.temporaryDirectory.appending(path: "anulus-errors-\(UUID())")
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: file) }
        let config = file.appending(path: "config.toml")
        let options = LaunchOptions(configPath: config.path, dataDir: file.path, homeDir: file.path)
        let messages: [(String, String)] = [
            ("invalid host_id, mcp_program, skills_root or data_dir", "error.startup_config"),
            ("engine sample is no longer configured", "error.history_missing_engine"),
            ("engine sample is not configured", "error.history_missing_engine"),
            ("invalid protocol input: message exceeds 128 KiB limit", "error.message_too_long"),
            ("full inbox", "error.queue_full")
        ]
        for language in ["en", "zh-Hans"] {
            L10n.configure(language: language)
            for (input, key) in messages {
                let result = ErrorLocalizer.localizeRawHostError(input)
                #expect(result.message == L10n.string(key))
                #expect(result.message != key)
                #expect(!result.retryable)
            }
            #expect(SettingsValidation.localizeRawSettingsMessage("configuration file changed on disk")
                    == L10n.string("settings.error.disk_conflict"))
            #expect(SettingsValidation.localizeRawSettingsMessage("invalid proxy_toml") == L10n.string("settings.error.proxy_toml"))
        }
        L10n.resetConfigurationForTesting()

        let app = AppStore(launchOptions: options)
        await app.start()
        #expect(app.configLoadError == L10n.string("error.startup_config"))
        try Data("[broken".utf8).write(to: config)
        await app.start()
        #expect(app.configLoadError == L10n.string("error.startup_config"))
        await app.shutdown().value
    }

    @Test("Shutdown waits for a stale startup handle without publishing or closing it on the main thread")
    func shutdownRejectsLateStartup() async throws {
        let app = AppStore()
        let released = DispatchSemaphore(value: 0)
        defer { released.signal() }
        let host = LifecycleStubHost()
        app.hostOpener = { _, _ in
            host.markStartupEntered()
            _ = released.wait(timeout: .now() + 10)
            var overview = AppStore.emptyOverview
            overview.workspaces = [WorkspaceOverviewInfo(id: "workspace", path: "/tmp", role: .l2Interactive, parent: nil)]
            return (host, HostChoicesInfo(profiles: ["sample"], engines: []), overview, nil)
        }
        let start = Task { await app.start() }
        let deadline = ContinuousClock.now + .seconds(10)
        while !host.startupEntered && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(15))
        }
        try #require(host.startupEntered)
        let stop = app.shutdown()
        #expect(!app.isLoading)
        #expect(app.activeSessionId == nil)
        #expect(app.overview.sessions.isEmpty)
        released.signal()
        await stop.value
        await start.value
        #expect(host.closeCount == 1)
        #expect(!host.closedOnMain)
        #expect(app.overview.workspaces.isEmpty)
        #expect(app.choices.profiles.isEmpty)
        await app.start()
        #expect(host.closeCount == 1)
    }

    @Test("Configuration reload can be cancelled while work or file edits are present")
    func reloadConfirmationPreservesStateOnCancel() async throws {
        let host = LifecycleStubHost()
        host.running = true
        let app = AppStore()
        var overview = AppStore.emptyOverview
        overview.workspaces = [WorkspaceOverviewInfo(id: "workspace", path: "/tmp", role: .l2Interactive, parent: nil)]
        app.attachOpenedHost(host, choices: HostChoicesInfo(profiles: ["sample"], engines: []), initialOverview: overview)
        var confirmations: [Bool] = []
        await app.reloadConfiguration { unsaved in
            confirmations.append(unsaved)
            return false
        }
        #expect(confirmations == [false])
        #expect(host.closeCount == 0)
        #expect(app.overview.workspaces == overview.workspaces)
        #expect(app.choices.profiles == ["sample"])

        host.running = false
        let url = FileManager.default.temporaryDirectory.appending(path: "anulus-reload-\(UUID())")
        try Data("original".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        await app.inspector.openFile(at: url, line: nil, preferredMode: .source)
        app.inspector.draftText = "unsaved"
        await app.reloadConfiguration { unsaved in
            confirmations.append(unsaved)
            return false
        }
        #expect(confirmations == [false, true])
        #expect(app.inspector.draftText == "unsaved")
        #expect(host.closeCount == 0)
        await app.shutdown().value
    }

    @Test("Startup and reload each send a fresh proxy snapshot to the opened host")
    func startupAndReloadSendProxyEnvironment() async throws {
        let first = LifecycleStubHost()
        let second = LifecycleStubHost()
        let app = AppStore()
        let inputs = OSAllocatedUnfairLock(initialState: [
            LoginShellEnvironment.Snapshot(path: "/first/bin", proxyEnvironment: ["HTTP_PROXY": "http://first.invalid"]),
            LoginShellEnvironment.Snapshot(path: "/second/bin", proxyEnvironment: ["HTTP_PROXY": "http://second.invalid"]),
        ])
        app.loginEnvironment = { inputs.withLock { $0.removeFirst() } }
        app.resolveInheritedProxy = { $0 }
        app.hostOpener = { _, path in
            let host = path.hasPrefix("/first/bin:") ? first : second
            return (host, HostChoicesInfo(profiles: [], engines: []), AppStore.emptyOverview, nil)
        }
        await app.start()
        #expect(first.proxyUpdates == [["HTTP_PROXY": "http://first.invalid"]])
        await app.reloadConfiguration { _ in false }
        #expect(first.closeCount == 1)
        #expect(second.proxyUpdates == [["HTTP_PROXY": "http://second.invalid"]])
        await app.shutdown().value
    }

    @Test("Window delegate forwards AppKit callbacks after installing close protection")
    func windowDelegateForwardsOriginalCallbacks() async throws {
        let window = mountTestWindow(EmptyView())
        defer { window.close() }
        let original = ResizeTrackingDelegate()
        window.delegate = original
        let delegate = AnulusAppDelegate()
        delegate.registerMainWindow(window)
        delegate.registerMainWindow(window)
        #expect(window.delegate === delegate)
        let selector = #selector(NSWindowDelegate.windowWillResize(_:to:))
        #expect(window.delegate?.responds(to: selector) == true)
        let result = window.delegate?.windowWillResize?(window, to: NSSize(width: 1090, height: 700))
        #expect(result == NSSize(width: 1200, height: 740))
        #expect(original.resizeCount > 0)
    }
}

private final class LifecycleStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    private var closed = 0
    private var proxies: [[String: String]] = []
    var proxyUpdates: [[String: String]] { lock.withLock { proxies } }

    override func setInheritedProxyEnv(env: [String: String]) throws {
        lock.withLock { proxies.append(env) }
    }

    private var mainThread = false
    private var hasWork = false
    private var enteredStartup = false

    var startupEntered: Bool { lock.withLock { enteredStartup } }
    func markStartupEntered() { lock.withLock { enteredStartup = true } }

    override init() { super.init() }

    required init(unsafeFromHandle handle: UInt64) {
        fatalError("Use init() for this stub")
    }

    var closeCount: Int { lock.withLock { closed } }
    var closedOnMain: Bool { lock.withLock { mainThread } }
    var running: Bool {
        get { lock.withLock { hasWork } }
        set { lock.withLock { hasWork = newValue } }
    }

    override func hasRunningWork() -> Bool { running }
    override func overview() throws -> HostOverviewInfo { AppStore.emptyOverview }
    override func closeHost() {
        lock.withLock {
            closed += 1
            mainThread = Thread.isMainThread
        }
    }
}

@MainActor
private final class ResizeTrackingDelegate: NSObject, NSWindowDelegate {
    private(set) var resizeCount = 0

    func windowWillResize(_ sender: NSWindow, to frameSize: NSSize) -> NSSize {
        resizeCount += 1
        return NSSize(width: 1200, height: 740)
    }
}
