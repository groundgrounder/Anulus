import AppKit
import Foundation
import Testing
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
}
