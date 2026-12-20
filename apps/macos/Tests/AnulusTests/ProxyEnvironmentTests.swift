import Foundation
import Testing
@testable import AnulusUI

@MainActor
@Suite("Proxy environment")
struct ProxyEnvironmentTests {
    @Test("Proxy resolution honors source priority, SOCKS fallback, and bypass entries")
    func proxyResolution() {
        let resolved = SystemProxyResolver.resolve(
            system: [
                "HTTPEnable": 1, "HTTPProxy": "system.invalid", "HTTPPort": 8080,
                "HTTPSEnable": 1, "HTTPSProxy": "2001:db8::1", "HTTPSPort": 8081,
                "SOCKSEnable": true, "SOCKSProxy": "socks.invalid", "SOCKSPort": 1080,
                "ExceptionsList": ["*.local", "127.0.0.1"],
            ],
            process: ["http_proxy": "http://process.invalid", "FTP_PROXY": "http://process-ftp.invalid",
                      "NO_PROXY": "localhost,example.invalid", "PATH": "/usr/bin"],
            login: ["HTTP_PROXY": "http://login.invalid", "ftp_proxy": "http://login-ftp.invalid",
                    "no_proxy": "EXAMPLE.INVALID,login.invalid", "SECRET": "fixture"]
        )
        #expect(resolved["HTTP_PROXY"] == "http://system.invalid:8080")
        #expect(resolved["http_proxy"] == resolved["HTTP_PROXY"])
        #expect(resolved["HTTPS_PROXY"] == "http://[2001:db8::1]:8081")
        #expect(resolved["ALL_PROXY"] == "socks5://socks.invalid:1080")
        #expect(resolved["FTP_PROXY"] == "http://process-ftp.invalid")
        #expect(resolved["NO_PROXY"] == "*.local,127.0.0.1,localhost,example.invalid,login.invalid,::1")
        #expect(resolved["no_proxy"] == resolved["NO_PROXY"])
        #expect(Set(resolved.keys) == Set(SystemProxyResolver.proxyKeys))

        let fallback = SystemProxyResolver.resolve(
            system: ["HTTPEnable": 0, "HTTPProxy": "ignored.invalid", "HTTPPort": 8000],
            process: ["HTTP_PROXY": " \n", "https_proxy": "http://process.invalid"],
            login: ["http_proxy": "http://login.invalid", "HTTPS_PROXY": "http://other.invalid"]
        )
        #expect(fallback["HTTP_PROXY"] == "http://login.invalid")
        #expect(fallback["HTTPS_PROXY"] == "http://process.invalid")
        #expect(fallback["NO_PROXY"] == "127.0.0.1,localhost,::1")
        #expect(fallback["ALL_PROXY"] == nil)

        let socks = SystemProxyResolver.resolve(
            system: ["SOCKSEnable": 1, "SOCKSProxy": "socks.invalid", "SOCKSPort": 1080],
            process: ["HTTP_PROXY": "http://process.invalid"], login: [:]
        )
        #expect(socks["HTTP_PROXY"] == socks["HTTPS_PROXY"])
        #expect(socks["HTTPS_PROXY"] == "socks5://socks.invalid:1080")
    }

    @Test("A login shell probe reads both PATH and allowlisted proxy variables")
    func loginProbe() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-shell-\(UUID())", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let profile = root.appending(path: ".zprofile")
        try """
        PATH=/usr/bin:/bin:/opt/example
        HTTP_PROXY=http://shell.invalid:8080
        https_proxy=http://shell.invalid:8081
        all_proxy=socks5://shell.invalid:1080
        FTP_PROXY=http://shell.invalid:8082
        no_proxy=local.invalid
        SECRET=test-only
        printf 'profile output\\n'
        """.write(to: profile, atomically: true, encoding: .utf8)
        #expect(LoginShellEnvironment.shellExecutable("") == "/bin/zsh")
        #expect(LoginShellEnvironment.shellExecutable(" \n ") == "/bin/zsh")
        let snapshot = await Task.detached {
            LoginShellEnvironment.probeSync(environment: ["SHELL": " ", "ZDOTDIR": root.path])
        }.value
        #expect(snapshot.path == "/usr/bin:/bin:/opt/example")
        #expect(snapshot.proxyEnvironment == [
            "HTTP_PROXY": "http://shell.invalid:8080", "https_proxy": "http://shell.invalid:8081",
            "all_proxy": "socks5://shell.invalid:1080", "FTP_PROXY": "http://shell.invalid:8082",
            "no_proxy": "local.invalid",
        ])
    }
}
