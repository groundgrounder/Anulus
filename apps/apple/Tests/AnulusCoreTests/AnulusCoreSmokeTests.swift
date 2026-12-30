import AnulusCore
import Foundation
import Testing

@Suite
struct AnulusCoreSmokeTests {
    @Test
    func localUtilities() throws {
        #expect(defaultHostId().range(of: #"^[A-Za-z0-9._-]+$"#, options: .regularExpression) != nil)
        let path = effectiveAgentPath(
            loginPath: "/login:/usr/bin",
            currentPath: "/current:/login",
            homeDir: "/sample"
        )
        #expect(path.components(separatedBy: ":").prefix(17) == [
            "/login", "/usr/bin", "/current", "/sample/.local/bin", "/sample/.cargo/bin",
            "/sample/.npm-global/bin", "/sample/.bun/bin", "/sample/.opencode/bin", "/sample/.volta/bin",
            "/sample/.claude/local", "/sample/.hermes/bin", "/sample/.mise/shims", "/sample/.asdf/shims",
            "/sample/.fnm/aliases/default/bin", "/sample/.pnpm", "/sample/Library/pnpm", "/opt/homebrew/bin",
        ])

        let fixture = try TemporaryDirectory()
        let sentinel = fixture.root.appending(path: "ran")
        let executable = fixture.root.appending(path: "agy")
        try Data("#!/bin/sh\ntouch '\(sentinel.path)'\n".utf8).write(to: executable)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: executable.path)
        try Data().write(to: fixture.root.appending(path: "codex"))
        let discovered = discoverProtocolAgentsFfi(pathEnv: fixture.root.path)
        #expect(discovered.map(\.id) == ["agy"])
        let discovery = try #require(discovered.first?.resolvedPath)
        let probe = try #require(probeCommandExecutable(command: "agy", pathEnv: fixture.root.path).resolvedPath)
        #expect(URL(fileURLWithPath: discovery).resolvingSymlinksInPath().path == executable.resolvingSymlinksInPath().path)
        #expect(probe == discovery)
        #expect(probeCommandExecutable(command: executable.path, pathEnv: "").executable)
        #expect(!probeCommandExecutable(command: "codex", pathEnv: fixture.root.path).executable)
        #expect(!FileManager.default.fileExists(atPath: sentinel.path))

        let args = ["plain", "with spaces", "", "line\n'quote'"]
        #expect(try parseShellArguments(raw: formatShellArguments(args: args)) == args)
        #expect(throws: AnulusFfiError.self) { try parseShellArguments(raw: "'") }

        let v1 = #"{"entries":[{"kind":"user","text":"hello"},{"kind":"assistant","text":"world","thoughts":[],"tools":[],"approvals":[],"status":"completed","usage":{"input":2,"output":3,"total":5}}],"version":1}"#
        let parsed = parseTranscriptJson(raw: v1)
        #expect(parsed.count == 2)
        #expect(parseTranscriptJson(raw: encodeTranscriptJson(entries: parsed)) == parsed)
        let replay = ReplayedEntryInfo(kind: .userMessage, id: "1", text: "prior question", toolKind: nil, title: nil, status: nil, content: [], subagent: nil)
        #expect(parseTranscriptJson(raw: transcriptFromReplayedEntries(entries: [replay])) == [.user(text: "prior question")])
        #expect(resolveLinkTarget(destination: "file:///sample/test%20file.rs#L4", baseDir: nil, homeDir: "/sample")
            == .localPath(path: "/sample/test file.rs", line: 4, col: nil))
        #expect(resolveLinkTarget(destination: "src/main.rs:3:2", baseDir: "/sample", homeDir: "/sample")
            == .localPath(path: "/sample/src/main.rs", line: 3, col: 2))
        #expect(highlightSyntax(language: "rust", source: "let n = 12").map(\.kind) == [.keyword, .number])
    }

    @Test
    func inheritedProxyAppliesOnlyToInheritingSessionsAndCanBeCleared() throws {
        let fixture = try HostFixture(proxyRuleEnabled: false)
        let host = try fixture.open()
        defer { host.closeHost() }
        let fallback = ["HTTP_PROXY": HostFixture.fallbackProxy, "NO_PROXY": "fallback-only.invalid"]
        try host.setInheritedProxyEnv(env: fallback)
        for invalid in [["PATH": "/tmp"], ["ANULUS_SECRET": "hidden"], ["HTTPS_PROXY": "bad\0value"]] {
            #expect(throws: AnulusFfiError.self) { try host.setInheritedProxyEnv(env: invalid) }
        }

        let inherited = try fixture.engineProxy(host: host)
        #expect(inherited.proxy == HostFixture.fallbackProxy)
        #expect(inherited.fallbackBypass)

        let isolated: [(ProxyOverrideInput, String?)] = [
            (.forceDisable, nil), (.forceEnable(profile: "fixture"), HostFixture.proxyURL),
        ]
        for (override, expected) in isolated {
            let environment = try fixture.engineProxy(host: host, proxyOverride: override)
            #expect(environment.proxy == expected)
            #expect(!environment.fallbackBypass)
        }

        try host.setInheritedProxyEnv(env: [:])
        let cleared = try fixture.engineProxy(host: host)
        #expect(cleared.proxy == ProcessInfo.processInfo.environment["HTTP_PROXY"])
        #expect(!cleared.fallbackBypass)

        let strictFixture = try HostFixture(strictDirect: true, proxyRuleEnabled: false)
        let strictHost = try strictFixture.open()
        defer { strictHost.closeHost() }
        try strictHost.setInheritedProxyEnv(env: fallback)
        let direct = try strictFixture.engineProxy(host: strictHost)
        #expect(direct.proxy == nil)
        #expect(!direct.fallbackBypass)
    }

    @Test
    func exposesRedactedSubagentAndPlanMetadata() throws {
        let fixture = try HostFixture(proxyRuleEnabled: false)
        let host = try fixture.open()
        defer { host.closeHost() }
        try host.setInheritedProxyEnv(env: ["HTTP_PROXY": HostFixture.fallbackProxy])
        let session = try host.resumeSession(request: fixture.request, externalSessionId: "prior-session")
        let stream = try host.subscribeSessionEvents(sessionId: session)
        try fixture.waitForState(.ready, host: host, session: session)
        let expected = SubagentInfo(
            action: "run", role: "reviewer", agentType: "Review", agentId: "agent-[redacted]",
            prompt: "Review [redacted] via [redacted]", agentStatus: "completed"
        )
        #expect(try host.sessionReplayedEntries(sessionId: session).contains {
            $0.title == "Subagent · reviewer" && $0.subagent == expected
        })
        try host.submitTurn(sessionId: session, text: "FFI_METADATA")
        let events = try eventsThroughFinish(stream)
        #expect(events.contains {
            if case let .toolUpdated(update) = $0 {
                update.title == "Subagent · reviewer" && update.subagent == expected
            } else { false }
        })
        #expect(events.contains {
            if case let .planUpdated(turnId, explanation, entries) = $0 {
                turnId > 0 && explanation == "Review [redacted]" && entries == [
                    PlanEntryInfo(content: "Check route [redacted]", status: .inProgress),
                    PlanEntryInfo(content: "Read report", status: .completed),
                ]
            } else { false }
        })
    }

    @Test
    func managesProtocolSessionsAndSettings() throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }
        #expect(try host.choices().engines == ["sample"])
        #expect(try host.overview().workspaces.map(\.id).contains(HostFixture.workspace))
        #expect(try validateConfigFile(configPath: fixture.config.path, homeDir: fixture.root.path).engineCount == 1)
        let address = try host.busAddress()
        let session = try host.openSession(request: fixture.request)
        let stream = try host.subscribeSessionEvents(sessionId: session)
        _ = stream.initialEvents()
        #expect(stream.initialEvents().isEmpty)

        try fixture.waitForState(.ready, host: host, session: session)
        #expect(host.hasActiveSessions())
        #expect(!host.hasRunningWork())
        try host.submitTurn(sessionId: session, text: "FFI_CHUNKS")
        let chunks = try eventsThroughFinish(stream)
        #expect(chunks.contains {
            if case .textDelta(_, _, "first fragment, second fragment") = $0 { true } else { false }
        })
        #expect(chunks.contains {
            if case .thoughtDelta(_, _, "first thought, second thought") = $0 { true } else { false }
        })
        try host.submitTurn(sessionId: session, text: "FFI_SECRETS")
        let privacyEvents = try eventsThroughFinish(stream)
        let credentials = try Data(contentsOf: fixture.root.appending(path: "credentials/\(session).cred"))
        let identity = try #require(JSONSerialization.jsonObject(with: credentials) as? [String: String])
        let token = try #require(identity["ANULUS_SESSION_TOKEN"])
        let split = token.index(token.startIndex, offsetBy: token.count / 2)
        let secrets = [token, HostFixture.engineValue, HostFixture.proxyURL, "fixture-proxy-secret", "fixture-proxy-user"]
        let tokenParts = [String(token[..<split]), String(token[split...])]
        func isRedacted(_ text: String) -> Bool {
            (secrets + tokenParts).allSatisfy { !text.contains($0) }
        }
        let runtimeText = String(describing: privacyEvents)
        #expect(isRedacted(runtimeText))
        let reply = privacyEvents.compactMap { event -> String? in
            if case let .textDelta(_, _, text) = event { text } else { nil }
        }.joined()
        #expect(reply.contains("token: [redacted]"))
        #expect(reply.contains("Step 1: info is true"))
        let thought = privacyEvents.compactMap { event -> String? in
            if case let .thoughtDelta(_, _, text) = event { text } else { nil }
        }.joined()
        #expect(thought == "environment: [redacted]")
        let overview = try host.overview()
        #expect(privacyEvents.contains {
            if case let .toolUpdated(tool) = $0 { tool.content == ["[redacted]"] } else { false }
        })
        try host.submitTurn(sessionId: session, text: "FFI_ERROR")
        let errors = try eventsThroughFinish(stream)
        let detail = errors.compactMap { event -> String? in
            if case let .error(_, _, _, detail) = event { detail } else { nil }
        }.first
        let quota = try #require(detail)
        #expect(quota.contains("Quota exhausted: [redacted]"))
        #expect(isRedacted(quota))
        #expect(!quota.contains(HostFixture.workspace))
        let liveSession = try #require(overview.sessions.first { $0.sessionId == session })
        #expect(liveSession.title == "FFI_CHUNKS")
        #expect(liveSession.briefVersion == nil)
        _ = try host.updateSessionTitle(sessionId: session, title: "Swift title \(token)")
        #expect(try host.overview().sessions.first { $0.sessionId == session }?.title == "Swift title [redacted]")
        #expect(liveSession.workspace == HostFixture.workspace)
        let liveDirectory = URL(fileURLWithPath: liveSession.cwd).resolvingSymlinksInPath()
        let expectedDirectory = fixture.root.appending(path: HostFixture.workspace).resolvingSymlinksInPath()
        #expect(liveDirectory.path == expectedDirectory.path)
        #expect(liveSession.protocol.controls.currentModelId == "[redacted]")
        #expect(isRedacted(String(describing: overview)))
        let snapshot = try host.subscribeSessionEvents(sessionId: session).initialEvents()
        #expect(isRedacted(String(describing: snapshot)))
        let secretTranscript = encodeTranscriptJson(entries: [
            .user(text: "turn 1"),
            .user(text: "turn 2"),
            .user(text: "swift-secret-turn-marker \(secrets.joined(separator: " "))"),
        ])
        try host.saveSessionTranscript(sessionId: session, json: secretTranscript)
        let loadedTranscript = try host.loadSessionTranscript(sessionId: session)
        let scrubbedTranscript = try #require(loadedTranscript)
        #expect(scrubbedTranscript.contains("swift-secret-turn-marker"))
        #expect(isRedacted(scrubbedTranscript))
        #expect(scrubbedTranscript.contains("[redacted]"))
        try fixture.waitForState(.ready, host: host, session: session)
        try host.submitTurn(sessionId: session, text: #"MCP ["anulus_status",{}]"#)
        let mcp = try eventsThroughFinish(stream)
        #expect(mcp.contains {
            if case let .textDelta(_, _, text) = $0 { text.contains("RESULT") && text.contains(#""ok": true"#) } else { false }
        })

        #expect(try host.sessionControls(sessionId: session)?.currentModelId == "[redacted]")
        try host.setSessionModel(sessionId: session, modelId: "sample-pro")
        try host.setSessionThoughtLevel(sessionId: session, levelId: "high")
        try host.setSessionPermissionMode(sessionId: session, mode: .autoApprove)
        let controls = try host.sessionControls(sessionId: session)
        #expect(controls?.currentModelId == "sample-pro")
        #expect(controls?.currentThoughtLevelId == "high")
        #expect(try host.sessionProtocol(sessionId: session)?.permissionMode == .autoApprove)

        try host.submitTurn(sessionId: session, text: "DEMO_HOLD")
        try fixture.waitForState(.running, host: host, session: session)
        try host.submitTurn(sessionId: session, text: "withdraw this queued turn")
        let queued = try #require(host.sessionProtocol(sessionId: session)?.queuedUserTurns.first)
        #expect(try host.cancelQueuedTurn(sessionId: session, queuedId: queued.id) == queued.text)
        try host.cancelTurn(sessionId: session)
        _ = try eventsThroughFinish(stream)
        try fixture.waitForState(.ready, host: host, session: session)

        let staleTranscript = encodeTranscriptJson(entries: [.user(text: "stale v1 dialogue")])
        #expect(try !host.saveSessionTranscriptBounded(sessionId: session, json: staleTranscript))
        try host.saveSessionTranscript(sessionId: session, json: staleTranscript)
        let flushed = try #require(try host.loadSessionTranscript(sessionId: session))
        #expect(flushed.contains("FFI_CHUNKS"))
        #expect(flushed.contains("DEMO_HOLD"))
        #expect(!flushed.contains("stale v1 dialogue"))

        let entries: [TranscriptEntryInfo] = [
            .user(text: "FFI_CHUNKS"),
            .user(text: "FFI_SECRETS"),
            .user(text: "FFI_ERROR"),
            .user(text: "MCP"),
            .user(text: "saved v1 dialogue"),
        ]
        let transcript = encodeTranscriptJson(entries: entries)
        let largeTranscript = encodeTranscriptJson(entries: [
            .user(text: String(repeating: "large", count: 1_700_000)),
            .user(text: "pad 2"),
            .user(text: "pad 3"),
            .user(text: "pad 4"),
            .user(text: "latest \(token)"),
        ])
        #expect(try host.saveSessionTranscriptBounded(sessionId: session, json: largeTranscript))
        let boundedTranscript = try host.loadSessionTranscript(sessionId: session)
        let bounded = try #require(boundedTranscript)
        #expect(bounded.utf8.count <= 8 * 1024 * 1024)
        #expect(transcriptIsTruncated(raw: bounded))
        #expect(parseTranscriptJson(raw: bounded) == [
            .user(text: "pad 2"),
            .user(text: "pad 3"),
            .user(text: "pad 4"),
            .user(text: "latest [redacted]"),
        ])
        #expect(try !host.saveSessionTranscriptBounded(sessionId: session, json: transcript))
        try host.saveSessionTranscript(sessionId: session, json: transcript)
        _ = try host.updateSessionTitle(sessionId: session, title: "Saved in Swift")
        stream.closeStream()
        host.closeHost()
        host.closeHost()
        #expect(!FileManager.default.fileExists(atPath: String(address.dropFirst("unix://".count))))

        let reopened = try fixture.open()
        defer { reopened.closeHost() }
        let history = try reopened.listSessionHistory(workspace: HostFixture.workspace)
        #expect(history.contains {
            $0.sessionId == session && $0.workspace == HostFixture.workspace && $0.title == "Saved in Swift" && $0.hasTranscript
        })
        #expect(try reopened.loadSessionTranscript(sessionId: session) == transcript)
        #expect(try reopened.resumeHistorySession(historySessionId: session, request: fixture.request) == session)
        try fixture.waitForState(.ready, host: reopened, session: session)
        #expect(try reopened.sessionReplayedEntries(sessionId: session).contains { $0.text == "Prior answer" })

        let settings = try reopened.runtimeSettings()
        #expect(!settings.skipAutoVerify)
        var engines = try reopened.configuredEngines()
        #expect(engines.first?.protocolEnv["EXAMPLE_API_KEY"] == HostFixture.engineValue)
        #expect(settings.proxyToml.contains(HostFixture.proxyURL))
        let update = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: true,
            skipAutoVerify: true,
            strictDirect: settings.strictDirect,
            proxyToml: settings.proxyToml,
            externalEditor: ["example-editor", "--wait"]
        )
        #expect(try reopened.saveSettingsAndEngines(settings: update, engines: engines).engines == ["sample"])
        #expect(try reopened.configuredEngines() == engines)
        let saved = try reopened.runtimeSettings()
        #expect(saved.confirmBeforeDispatch)
        #expect(saved.skipAutoVerify)
        #expect(saved.proxyToml == settings.proxyToml)
        #expect(saved.externalEditor == ["example-editor", "--wait"])
        let savedBytes = try Data(contentsOf: fixture.config)
        #expect(throws: AnulusFfiError.self) { try reopened.saveSettingsAndEngines(settings: update, engines: []) }
        engines[0].protocolEnv["EXAMPLE_API_KEY"] = "candidate-fixture-secret\0"
        do {
            _ = try reopened.saveSettingsAndEngines(settings: update, engines: engines)
            Issue.record("invalid engine environment was accepted")
        } catch let failure as AnulusFfiError {
            let redacted = !String(describing: failure).contains("candidate-fixture-secret")
            #expect(redacted)
        }
        #expect(try Data(contentsOf: fixture.config) == savedBytes)

        _ = try reopened.recordHumanEvent(workspace: HostFixture.workspace, taskId: "SAMPLE", kind: .manualOverride, reportPath: nil, artifactVersion: nil, summary: "Swift receipt")
        let row = #"{"ts":"2026-01-01T00:00:00Z","event_id":"sample-run","host":"swift-test","task_id":"SAMPLE","role":"L3","event":"delivered","summary":"Swift receipt"}"#
        try Data((row + "\n").utf8).write(to: fixture.root.appending(path: "\(HostFixture.workspace)/runs/sample.jsonl"))
        let report = try reopened.statsReport(workspace: HostFixture.workspace, hostFilter: "swift-test")
        #expect(report.runs.contains { $0.taskId == "SAMPLE" && $0.summary == "Swift receipt" })
        #expect(try reopened.exportStats(format: .json, workspace: nil, hostFilter: nil).contains(#""overall""#))
        #expect(try reopened.exportStats(format: .csv, workspace: nil, hostFilter: nil).hasPrefix("view,group,"))
        #expect(try reopened.exportStats(format: .markdown, workspace: nil, hostFilter: nil).hasPrefix("# "))
    }

    @Test
    func probesAndPersistsRedactedEngineCatalog() throws {
        let fixture = try HostFixture()
        let probePeer = fixture.root.appending(path: "mock_probe.py")
        let script = """
        import json, sys
        for line in sys.stdin:
            if not line.strip():
                continue
            req = json.loads(line)
            method = req.get("method")
            if method == "initialize":
                print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"close": {}}}}}), flush=True)
            elif method == "session/new":
                assert req["params"]["mcpServers"] == []
                print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {
                    "sessionId": "probe-1",
                    "models": {"currentModelId": "sample-v2"},
                    "configOptions": [
                        {"id": "model", "category": "model", "currentValue": "sample-v2", "options": [
                            {"value": "sample-v2", "name": "sample-v2"},
                            {"value": "sample-pro", "name": "sample-pro"}
                        ]},
                        {"id": "thought_level", "category": "thought_level", "currentValue": "medium", "options": [
                            {"value": "medium", "name": "medium"},
                            {"value": "high", "name": "high"}
                        ]}
                    ]
                }}), flush=True)
            elif method == "session/close":
                print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {}}), flush=True)
        """
        try Data(script.utf8).write(to: probePeer)
        let extra = """

        [engines.probe]
        program = "example-agent"
        protocol = "acp"
        protocol_args = ["-u", "\(probePeer.path)"]
        enforce_landlock = false

        [engines.probe.protocol_env]
        EXAMPLE_API_KEY = "\(HostFixture.engineValue)"
        EXAMPLE_MODEL_TOKEN = "sample-v2"
        """
        let configText = try String(contentsOf: fixture.config, encoding: .utf8) + extra
        try Data(configText.utf8).write(to: fixture.config)

        let host = try fixture.open()
        defer { host.closeHost() }

        #expect(try host.cachedEngineCatalog().isEmpty)
        #expect(throws: AnulusFfiError.self) {
            try host.probeEngineCatalog(engine: "missing")
        }

        let probed = try host.probeEngineCatalog(engine: "probe")
        #expect(probed.engine == "probe")
        #expect(probed.updatedAtMs > 0)
        #expect(probed.models.contains { $0.id == "[redacted]" && $0.name == "[redacted]" })
        #expect(probed.models.contains { $0.id == "sample-pro" && $0.name == "sample-pro" })
        #expect(!probed.thoughtLevels.isEmpty)
        let description = String(describing: probed)
        for secret in [HostFixture.engineValue, HostFixture.proxyURL, "fixture-proxy-secret", "sample-v2"] {
            #expect(!description.contains(secret))
        }
        #expect(try host.listSessionHistory(workspace: nil).isEmpty)
        #expect(try host.cachedEngineCatalog() == [probed])
        host.closeHost()

        let reopened = try fixture.open()
        defer { reopened.closeHost() }
        #expect(try reopened.cachedEngineCatalog() == [probed])
    }

    @Test
    func exposesRedactedUndeliveredReceiptAndDismissesIt() throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }
        let receipt = [
            "receipt_id": "receipt-apple",
            "workspace": HostFixture.workspace,
            "caller_session_id": "session-apple",
            "job_id": "job-apple",
            "batch_id": NSNull(),
            "role": "L3",
            "task_id": "TASK-APPLE",
            "brief_version": "v1",
            "status": "delivered",
            "reason_code": "spec_gap",
            "engine": HostFixture.engineValue,
            "model": "offline-model",
            "report_path": "/tmp/apple-receipt.md",
            "artifact_version": "artifact-apple",
            "execution_cwd": "/tmp/apple-workspace",
            "summary": "summary \(HostFixture.engineValue)",
            "envelope": "envelope \(HostFixture.engineValue)",
            "created_at": "2026-12-20T00:00:00Z",
        ] as [String: Any]
        let data = try JSONSerialization.data(withJSONObject: [receipt])
        try data.write(to: fixture.root.appending(path: "data/undelivered_receipts.json"))

        let overview = try host.overview()
        let pending = try #require(overview.undeliveredReceipts.first)
        #expect(pending.receiptId == "receipt-apple")
        #expect(pending.role == .l3)
        #expect(pending.reasonCode == "spec_gap")
        #expect(pending.summary == "summary [redacted]")
        #expect(pending.envelope == "envelope [redacted]")
        #expect(!String(describing: pending).contains(HostFixture.engineValue))

        try host.dismissUndeliveredReceipt(receiptId: pending.receiptId)
        #expect(try host.overview().undeliveredReceipts.isEmpty)
        #expect(throws: AnulusFfiError.self) {
            try host.dismissUndeliveredReceipt(receiptId: pending.receiptId)
        }
        #expect(throws: AnulusFfiError.self) {
            try host.dismissUndeliveredReceipt(receiptId: "receipt-unknown")
        }
    }

    @Test
    func readsInteractiveTurnRolesAndUsageThroughSwiftBinding() throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }

        let runs = fixture.root.appending(path: "\(HostFixture.workspace)/runs")
        try FileManager.default.createDirectory(at: runs, withIntermediateDirectories: true)
        let rows = ["L1", "L2_INTERACTIVE"].enumerated().map { index, role in
            #"{"ts":"2026-01-01T00:00:0\#(index)Z","event_id":"turn-\#(index)","host":"swift-test","task_id":"sess-fixture","role":"\#(role)","event":"interactive_turn","duration_sec":4,"usage":{"input_tokens":20,"cache_read_tokens":0}}"#
        }
        try (rows.joined(separator: "\n") + "\n").write(
            to: runs.appending(path: "interactive.jsonl"), atomically: true, encoding: .utf8
        )
        let report = try host.statsReport(workspace: HostFixture.workspace, hostFilter: "swift-test")
        #expect(report.runs.map(\.role) == [.l1, .l2Interactive])
        #expect(report.runs.map(\.latestEvent) == [.interactiveTurn, .interactiveTurn])
        #expect(report.runs.map { $0.usage?.cacheReadTokens } == [0, 0])
        #expect(report.overall.tokens.input == "40")
        #expect(report.overall.meanDurationSec == 4)
        #expect(report.overall.totalRuns == 0)
        let csv = try host.exportStats(format: .csv, workspace: HostFixture.workspace, hostFilter: "swift-test")
        #expect(csv.contains("interactive_turn,L2_INTERACTIVE"))
    }

    @Test
    func filtersStatisticsAndScrubsBriefVersionThroughSwiftBinding() throws {
        let fixture = try HostFixture()
        let hiddenVersion = "v123456789"
        let config = try String(contentsOf: fixture.config, encoding: .utf8)
            .replacingOccurrences(of: "sample-v2", with: hiddenVersion)
        try config.write(to: fixture.config, atomically: true, encoding: .utf8)
        let host = try fixture.open()
        defer { host.closeHost() }

        let runs = fixture.root.appending(path: "\(HostFixture.workspace)/runs")
        try FileManager.default.createDirectory(at: runs, withIntermediateDirectories: true)
        let rows = ["v1", "v2", hiddenVersion, "v4"].enumerated().map { index, version in
            #"{"ts":"2026-01-01T00:00:0\#(index)Z","event_id":"sample-\#(index)","host":"swift-test","task_id":"TASK-\#(index)","role":"L3","event":"delivered","brief_version":"\#(version)","usage":{"input_tokens":150,"cache_read_tokens":850,"cost_estimated":false}}"#
        }
        try (rows.joined(separator: "\n") + "\n").write(
            to: runs.appending(path: "imported-example.jsonl"), atomically: true, encoding: .utf8
        )
        let filter = StatsFilterInput(
            workspace: HostFixture.workspace, hostFilter: "swift-test",
            startRfc3339: "2026-01-01T01:00:01+01:00", endRfc3339: "2026-01-01T00:00:03Z"
        )
        let report = try host.statsReportFiltered(filter: filter)
        #expect(report.runs.map(\.taskId) == ["TASK-1", "TASK-2"])
        #expect(report.runs.map(\.briefVersion) == ["v2", nil])
        #expect(report.overall.cacheHitRate == 0.85)
        let exported = try host.exportStatsFiltered(format: .json, filter: filter)
        #expect(exported.contains("TASK-1") && exported.contains("TASK-2"))
        #expect(!exported.contains("TASK-0") && !exported.contains("TASK-3") && !exported.contains(hiddenVersion))

        var unbounded = filter
        unbounded.startRfc3339 = " \t"
        unbounded.endRfc3339 = ""
        #expect(try host.statsReportFiltered(filter: unbounded) == host.statsReport(
            workspace: HostFixture.workspace, hostFilter: "swift-test"
        ))
        #expect(try host.exportStatsFiltered(format: .csv, filter: unbounded) == host.exportStats(
            format: .csv, workspace: HostFixture.workspace, hostFilter: "swift-test"
        ))

        for (start, end) in [
            (HostFixture.engineValue, filter.endRfc3339),
            (filter.startRfc3339, HostFixture.engineValue),
            (filter.endRfc3339, filter.endRfc3339),
            ("2026-01-01T00:00:04Z", filter.endRfc3339),
        ] {
            var invalid = filter
            invalid.startRfc3339 = start
            invalid.endRfc3339 = end
            for invoke: () throws -> Void in [
                { _ = try host.statsReportFiltered(filter: invalid) },
                { _ = try host.exportStatsFiltered(format: .json, filter: invalid) },
            ] {
                do {
                    try invoke()
                    Issue.record("Invalid statistics bounds were accepted")
                } catch let AnulusFfiError.Invalid(message) {
                    #expect(!message.contains(HostFixture.engineValue))
                }
            }
        }
    }

    @Test
    func savesFullSettingsAndProfileCandidates() throws {
        let fixture = try HostFixture()
        let initial = try String(contentsOf: fixture.config, encoding: .utf8)
            .replacingOccurrences(of: "[profiles]", with: """
                [engines.old]
                program = "example-agent"
                protocol = "acp"

                [profiles]
                old = [{engine = "old"}]
                """)
        try ("evidence_root = 'artifacts'\n" + initial).write(to: fixture.config, atomically: true, encoding: .utf8)
        let host = try fixture.open()
        defer { host.closeHost() }

        let settings = try host.runtimeSettings()
        let update = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: !settings.confirmBeforeDispatch,
            skipAutoVerify: !settings.skipAutoVerify,
            strictDirect: settings.strictDirect,
            proxyToml: settings.proxyToml,
            externalEditor: ["example-editor"]
        )
        var workspaces = try host.configuredWorkspaces()
        workspaces.level2.append(WorkspaceConfigEntryInfo(id: "new-area", path: "~/new-area"))
        var engines = try host.configuredEngines().filter { $0.id != "old" }
        var extraEngine = try #require(engines.first)
        extraEngine.id = "extra"
        engines.append(extraEngine)

        let candidate = ProfileCandidateConfigInfo(
            engine: "sample", model: "sample-pro", modelFamily: "sample-family", thoughtLevel: "high"
        )
        let routes = [
            ProfileConfigEntryInfo(id: "code", candidates: [candidate], description: "  Swift implementation route  "),
            ProfileConfigEntryInfo(id: "general", candidates: [candidate], description: nil),
        ]
        let expectedRoutes = [
            ProfileConfigEntryInfo(id: "code", candidates: [candidate], description: "Swift implementation route"),
            ProfileConfigEntryInfo(id: "general", candidates: [candidate], description: nil),
        ]
        let externalEdit = try String(contentsOf: fixture.config, encoding: .utf8)
            .replacingOccurrences(of: "[profiles]", with: """
                [profiles]
                deep = [{engine = "sample"}]
                """)
        try externalEdit.write(to: fixture.config, atomically: true, encoding: .utf8)
        let choices = try host.saveFullSettings(settings: update, workspaces: workspaces, engines: engines, profiles: routes)
        #expect(choices.profiles == ["code", "deep", "general"])
        #expect(choices.engines == ["extra", "sample"])
        let savedProfiles = try host.configuredProfiles()
        #expect(savedProfiles.filter { $0.id != "deep" } == expectedRoutes)
        #expect(try host.configuredWorkspaces() == workspaces)
        #expect(try host.runtimeSettings().confirmBeforeDispatch == update.confirmBeforeDispatch)
        let persistedText = try String(contentsOf: fixture.config, encoding: .utf8)
        #expect(persistedText.contains(#"evidence_root = "artifacts""#))
        #expect(persistedText.contains("[profile_descriptions]"))
        let invalidCases = [
            ProfileConfigEntryInfo(id: "bad/id", candidates: [], description: nil),
            ProfileConfigEntryInfo(id: "code", candidates: [candidate], description: "line1\nline2"),
            ProfileConfigEntryInfo(id: "code", candidates: [candidate], description: String(repeating: "x", count: 281)),
        ]
        let saved = try Data(contentsOf: fixture.config)
        for invalid in invalidCases {
            #expect(throws: AnulusFfiError.self) {
                try host.saveFullSettings(settings: update, workspaces: workspaces, engines: engines, profiles: [invalid])
            }
            #expect(try Data(contentsOf: fixture.config) == saved)
            #expect(try host.configuredProfiles() == savedProfiles)
        }
        #expect(try host.saveAllSettings(settings: update, workspaces: workspaces, engines: engines) == choices)
        #expect(try host.configuredProfiles() == savedProfiles)

        // Clearing descriptions removes the [profile_descriptions] table cleanly.
        let clearedProfiles = savedProfiles.map {
            ProfileConfigEntryInfo(id: $0.id, candidates: $0.candidates, description: nil)
        }
        _ = try host.saveFullSettings(settings: update, workspaces: workspaces, engines: engines, profiles: clearedProfiles)
        #expect(try host.configuredProfiles().allSatisfy { $0.description == nil })
        #expect(!(try String(contentsOf: fixture.config, encoding: .utf8)).contains("[profile_descriptions]"))
        // Restore savedProfiles for the remaining assertions below.
        _ = try host.saveFullSettings(settings: update, workspaces: workspaces, engines: engines, profiles: savedProfiles)

        let session = try host.openSession(request: fixture.request)
        try fixture.waitForState(.ready, host: host, session: session)
        var moved = workspaces
        let active = try #require(moved.level2.firstIndex { $0.id == HostFixture.workspace })
        moved.level2[active].path = "~/moved"
        let beforeMove = try Data(contentsOf: fixture.config)
        #expect(throws: AnulusFfiError.self) {
            try host.saveFullSettings(settings: update, workspaces: moved, engines: engines, profiles: savedProfiles)
        }
        #expect(try host.configuredWorkspaces() == workspaces)
        #expect(try Data(contentsOf: fixture.config) == beforeMove)

        let conflict = try String(contentsOf: fixture.config, encoding: .utf8)
            .replacingOccurrences(of: #"thought_level = "high""#, with: #"thought_level = "low""#)
        try conflict.write(to: fixture.config, atomically: true, encoding: .utf8)
        var editedProfiles = savedProfiles
        let code = try #require(editedProfiles.firstIndex { $0.id == "code" })
        editedProfiles[code].candidates[0].thoughtLevel = "medium"
        #expect(throws: AnulusFfiError.self) {
            try host.saveFullSettings(settings: update, workspaces: workspaces, engines: engines, profiles: editedProfiles)
        }
        #expect(try host.configuredProfiles() == savedProfiles)
        #expect(try String(contentsOf: fixture.config, encoding: .utf8) == conflict)
    }

    @Test
    func dispatchUsesLivePermissionAndReportsTheBriefVersion() throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }
        let project = fixture.root.appending(path: HostFixture.workspace)
        try FileManager.default.createDirectory(at: project.appending(path: "prompts"), withIntermediateDirectories: true)
        for index in 0..<3 {
            try FileManager.default.createDirectory(
                at: fixture.root.appending(path: "checkout/case-\(index)"), withIntermediateDirectories: true
            )
        }
        let brief = "# Fixture\n\nScope: checkout.\nA1: verify permission inheritance.\n"
        try Data(brief.utf8).write(to: project.appending(path: "prompts/SAMPLE-v1.md"))
        let session = try host.openSession(request: fixture.request)
        let stream = try host.subscribeSessionEvents(sessionId: session)
        try fixture.waitForState(.ready, host: host, session: session)
        let old = try host.runtimeSettings()
        let settings = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: true, skipAutoVerify: old.skipAutoVerify, strictDirect: old.strictDirect,
            proxyToml: old.proxyToml, externalEditor: nil
        )
        var workspaces = try host.configuredWorkspaces()
        workspaces.level3 = [ExecutionWorkspaceConfigEntryInfo(id: "checkout", path: "~/checkout", level2: HostFixture.workspace)]
        var engines = try host.configuredEngines()
        var verifier = try #require(engines.first)
        verifier.id = "verifier"
        verifier.defaultFamily = "verifier-family"
        engines.append(verifier)
        var profiles = try host.configuredProfiles()
        profiles.removeAll { $0.id == "verify" }
        profiles.append(ProfileConfigEntryInfo(id: "verify", candidates: [
            ProfileCandidateConfigInfo(engine: "verifier", model: nil, modelFamily: nil, thoughtLevel: nil),
        ], description: nil))
        _ = try host.saveFullSettings(settings: settings, workspaces: workspaces, engines: engines, profiles: profiles)
        try FileManager.default.createDirectory(at: project.appending(path: "reports"), withIntermediateDirectories: true)

        func submitMcp(_ name: String, _ arguments: [String: Any], in sessionId: String) throws {
            let encoded = try JSONSerialization.data(withJSONObject: [name, arguments])
            try host.submitTurn(sessionId: sessionId, text: "MCP " + String(decoding: encoded, as: UTF8.self))
        }

        func dispatch(_ arguments: [String: Any]) throws -> SessionOverviewInfo {
            try submitMcp("anulus_dispatch", arguments, in: session)
            let deadline = ContinuousClock.now + .seconds(8)
            var response = ""
            repeat {
                response = try eventsThroughFinish(stream).compactMap { event -> String? in
                    if case let .textDelta(_, _, text) = event { text } else { nil }
                }.joined()
            } while !response.contains("RESULT ") && ContinuousClock.now < deadline
            let pending = try host.overview().pendingDispatches
            let job = try #require(pending.first, "Dispatch response: \(response)")
            _ = try host.confirmDispatch(jobId: job.jobId, allow: true)
            let sessions = try host.overview().sessions
            return try #require(sessions.first { $0.jobId == job.jobId })
        }

        func finishStartTurn(in sessionId: String) throws {
            let command = fixture.root.appending(path: "credentials/\(sessionId).command")
            try Data("FINISH".utf8).write(to: command, options: .atomic)
            let deadline = ContinuousClock.now + .seconds(8)
            while FileManager.default.fileExists(atPath: command.path) && ContinuousClock.now < deadline {
                Thread.sleep(forTimeInterval: 0.01)
            }
            try #require(!FileManager.default.fileExists(atPath: command.path))
            try fixture.waitForState(.ready, host: host, session: sessionId)
        }

        let cases: [(PermissionModeInfo, String, AccessModeInfo)] = [
            (.autoApprove, "write", .write),
            (.interactive, "write", .write),
            (.autoApprove, "read_only", .readOnly),
        ]
        for (index, (mode, access, expectedAccess)) in cases.enumerated() {
            try host.setSessionPermissionMode(sessionId: session, mode: mode)
            let task = "SAMPLE"
            let report = "reports/SAMPLE-\(index).md"
            let arguments: [String: Any] = [
                "role": "L3", "task_id": task, "brief_version": "v1",
                "execution_cwd": fixture.root.appending(path: "checkout/case-\(index)").path,
                "access_mode": access, "batch_id": "test-batch", "report_path": report,
                "auto_verify": false,
            ]
            let child = try dispatch(arguments)
            #expect(child.briefVersion == "v1")
            #expect(child.protocol.permissionMode == mode)
            #expect(child.protocol.accessMode == expectedAccess)
            #expect(!child.protocol.permissionLocked)
            if expectedAccess == .readOnly {
                try finishStartTurn(in: child.sessionId)
                for next in [PermissionModeInfo.interactive, .autoApprove] {
                    try host.setSessionPermissionMode(sessionId: child.sessionId, mode: next)
                    let current = try #require(try host.sessionProtocol(sessionId: child.sessionId))
                    #expect(current.permissionMode == next)
                    #expect(current.accessMode == .readOnly)
                }
            }
        }

        try Data(brief.utf8).write(to: project.appending(path: "prompts/REVIEW-v1.md"))
        let reviewCheckout = fixture.root.appending(path: "checkout/review")
        try FileManager.default.createDirectory(at: reviewCheckout, withIntermediateDirectories: true)
        let delivered = try dispatch([
            "role": "L3", "task_id": "REVIEW", "brief_version": "v1",
            "execution_cwd": reviewCheckout.path,
            "auto_verify": false,
        ])
        let deliveredId = try #require(delivered.jobId)
        let childStream = try host.subscribeSessionEvents(sessionId: delivered.sessionId)
        try finishStartTurn(in: delivered.sessionId)
        try Data("# Sample delivery\n".utf8).write(to: project.appending(path: "reports/REVIEW-v1.md"))
        try submitMcp("anulus_report_outcome", [
            "job_id": deliveredId, "status": "delivered", "reason_code": "ok",
            "artifact_version": "sample", "summary": "Sample delivery",
        ], in: delivered.sessionId)
        let outcomeDeadline = ContinuousClock.now + .seconds(8)
        var receivedOutcome = false
        repeat {
            receivedOutcome = try eventsThroughFinish(childStream).contains {
                if case let .textDelta(_, _, text) = $0 { text.contains("RESULT ") } else { false }
            }
        } while !receivedOutcome && ContinuousClock.now < outcomeDeadline
        try #require(receivedOutcome)
        try fixture.waitForState(.exited, host: host, session: delivered.sessionId)
        let checked = try dispatch([
            "role": "VERIFY", "task_id": "REVIEW", "brief_version": "v1",
            "execution_cwd": delivered.cwd, "parent_job_id": deliveredId, "profile": "verify",
        ])
        #expect(checked.role == .verify)
        #expect(checked.protocol.accessMode == .readOnly)
        #expect(checked.protocol.permissionMode == .autoApprove)
        #expect(!checked.protocol.permissionLocked)
    }

    @Test
    func atomicallySavesWorkspaceTopologyWithRuntimeAndEngineSettings() throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }
        let config = try host.configuredWorkspaces()
        #expect(config.level1.path == "~/root")
        #expect(config.level2.first?.path == "~/\(HostFixture.workspace)")
        let session = try host.openSession(request: fixture.request)
        try fixture.waitForState(.ready, host: host, session: session)
        let settings = try host.runtimeSettings()
        let update = RuntimeSettingsUpdateInput(
            confirmBeforeDispatch: true, skipAutoVerify: settings.skipAutoVerify, strictDirect: settings.strictDirect,
            proxyToml: settings.proxyToml, externalEditor: ["example-editor"]
        )
        var engines = try host.configuredEngines()
        engines[0].defaultFamily = "updated-family"
        let original = try Data(contentsOf: fixture.config)
        var invalid = config
        invalid.level2.removeAll()
        #expect(throws: AnulusFfiError.self) {
            try host.saveAllSettings(settings: update, workspaces: invalid, engines: engines)
        }
        #expect(try Data(contentsOf: fixture.config) == original)
        #expect(try host.configuredWorkspaces() == config)

        var proposed = config
        proposed.level1.path = "~/governance"
        proposed.level2.append(WorkspaceConfigEntryInfo(id: "extra", path: "~/extra"))
        proposed.level3.append(ExecutionWorkspaceConfigEntryInfo(id: "checkout", path: "~/checkout", level2: "extra"))
        #expect(try host.saveAllSettings(settings: update, workspaces: proposed, engines: engines).engines == ["sample"])
        #expect(try host.configuredWorkspaces() == proposed)
        #expect(try host.runtimeSettings().confirmBeforeDispatch)
        #expect(try host.configuredEngines().first?.defaultFamily == "updated-family")
        #expect(try host.overview().workspaces.contains { $0.id == "checkout" && $0.parent == "extra" })
        proposed.level3.removeAll()
        proposed.level2.removeAll { $0.id == "extra" }
        _ = try host.saveAllSettings(settings: update, workspaces: proposed, engines: engines)
        #expect(try host.configuredWorkspaces() == proposed)
        #expect(try !host.overview().workspaces.contains { $0.id == "checkout" || $0.id == "extra" })
    }

    @Test
    func preparesMarkdownAndTypedMermaidScenes() throws {
        let source = """
        ---
        title: A document
        ---
        # Heading

        Inspect src/main.rs:4:2 and preserve $math$ as text.

        > [!NOTE] Example
        > Body.

        ```rust
        let answer = 42;
        ```

        | Header | Value |
        | --- | ---: |
        | item | 1 |

        ---

        ```mermaid
        flowchart TD
          Root --> Branch
          Branch --> Leaf1
          Branch --> Leaf2
        ```

        ```mermaid
        flowchart TD
          A -->
        ```
        """
        let engine = try MarkdownEngineHandle()
        let prepared = engine.prepareMarkdown(source: source, mmd: false, dark: false, contentWidth: 700, compact: false, baseDir: "/sample")
        #expect(prepared.frontmatter.map(\.key) == ["title"])
        #expect(prepared.blocks.contains {
            if case let .richText(block) = $0 {
                block.text.contains("$math$") && block.links.contains { $0.destination == "src/main.rs:4:2" }
            } else { false }
        })
        #expect(prepared.blocks.contains {
            if case let .callout(kind, title, body) = $0 { kind == .note && title == "Example" && body.text.contains("Body.") } else { false }
        })
        #expect(prepared.blocks.contains {
            if case let .code(language, _, closed, tokens) = $0 { language == "rust" && closed && tokens.contains { $0.kind == .number } } else { false }
        })
        #expect(prepared.blocks.contains {
            if case let .table(alignments, headers, rows) = $0 { alignments == [.left, .right] && headers.count == 2 && rows.count == 1 } else { false }
        })
        #expect(prepared.blocks.contains { if case .rule = $0 { true } else { false } })
        #expect(prepared.blocks.contains { if case .diagram(_, _, _, .failure) = $0 { true } else { false } })
        let diagrams = prepared.blocks.compactMap { block -> (String, SceneData)? in
            if case let .diagram(_, source, _, .scene(data)) = block { (source, data) } else { nil }
        }
        let (diagram, light) = try #require(diagrams.first)
        #expect(!light.primitives.isEmpty)
        let dark = try engine.renderMermaidDiagram(source: diagram, width: 500, dark: true, collapsed: [])
        #expect(dark.primitives != light.primitives)
        let hit = try #require(light.hitRegions.first { $0.canCollapse })
        let folded = try engine.renderMermaidDiagram(source: diagram, width: 500, dark: true, collapsed: [hit.nodeId])
        #expect(folded.hitRegions.contains { $0.nodeId == hit.nodeId && $0.collapsed })
    }
}

private final class TemporaryDirectory {
    let root: URL

    init() throws {
        root = FileManager.default.temporaryDirectory
            .appending(path: "anulus-ffi-test-\(UUID().uuidString)", directoryHint: .isDirectory)
            .resolvingSymlinksInPath()
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    }

    deinit { try? FileManager.default.removeItem(at: root) }
}

private struct HostFixture {
    struct EngineProxy: Decodable {
        let proxy: String?
        let fallbackBypass: Bool
    }

    static let engineValue = "fixture-engine-value"
    static let proxyURL = "http://fixture-proxy-user:fixture-proxy-secret@127.0.0.1:9"
    static let fallbackProxy = "http://fallback-user:fallback-password@127.0.0.1:9"
    static let workspace = "area1-info-true"

    let directory: TemporaryDirectory
    let repository = (0..<5).reduce(URL(fileURLWithPath: #filePath)) { path, _ in path.deletingLastPathComponent() }
    var root: URL { directory.root }
    var config: URL { root.appending(path: "config.toml") }
    var request: SessionRequestInput {
        SessionRequestInput(
            role: .l2Interactive, workspace: Self.workspace, profile: "general",
            stackOverride: [], modelOverride: nil, proxyOverride: .followRules,
            label: nil, permissionMode: nil
        )
    }

    init(strictDirect: Bool = false, proxyRuleEnabled: Bool = true) throws {
        directory = try TemporaryDirectory()
        for path in ["root", Self.workspace, "skills", "bin", "credentials"] {
            try FileManager.default.createDirectory(at: root.appending(path: path), withIntermediateDirectories: false)
        }
        let mock = root.appending(path: "mock_protocol_engine.py")
        let mockSource = try String(
            contentsOf: repository.appending(path: "crates/anulus-cli/tests/fixtures/mock_protocol_engine.py"),
            encoding: .utf8
        )
        try mockSource.replacingOccurrences(of: "EXAMPLE_ENGINE_VALUE", with: "EXAMPLE_API_KEY")
            .write(to: mock, atomically: true, encoding: .utf8)
        let runner = root.appending(path: "bin/example-agent")
        try Data("#!/bin/sh\nexec python3 \"$@\"\n".utf8).write(to: runner)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: runner.path)
        let source = """
        [level1]
        id = "root"
        path = "~/root"

        [[level2]]
        id = "\(Self.workspace)"
        path = "~/\(Self.workspace)"

        [engines.sample]
        program = "example-agent"
        adapter = "generic"
        home_mode = "isolated"
        protocol = "acp"
        protocol_args = ["-u", "\(mock.path)", "acp", "desktop", "--ffi", "--cred-dir", "\(root.appending(path: "credentials").path)"]
        read_only_args = ["--legacy-read"]
        protocol_read_only_args = ["--readonly"]
        protocol_env_unset = ["EXAMPLE_UNUSED"]
        model_arg = "--model"
        protocol_model_arg = "--model"
        default_family = "sample-family"
        enforce_landlock = false
        protocol_permission_mode = "interactive"

        [engines.sample.protocol_env]
        EXAMPLE_API_KEY = "\(Self.engineValue)"
        EXAMPLE_MODEL_TOKEN = "sample-v2"
        NO_COLOR = "1"
        RUST_LOG = "info"
        CI = "true"

        [profiles]
        general = [{engine = "sample"}]

        [proxy]
        strict_direct = \(strictDirect)
        default_profile = "fixture"

        [proxy.profiles.fixture.env]
        HTTP_PROXY = "\(Self.proxyURL)"

        [[proxy.rules]]
        engines = ["sample"]
        profile = "fixture"
        enabled = \(proxyRuleEnabled)
        """
        try Data(source.utf8).write(to: config)
    }

    func engineProxy(
        host: AnulusHostHandle, proxyOverride: ProxyOverrideInput = .followRules
    ) throws -> EngineProxy {
        var request = self.request
        request.proxyOverride = proxyOverride
        let session = try host.openSession(request: request)
        try waitForState(.ready, host: host, session: session)
        let data = try Data(contentsOf: root.appending(path: "credentials/\(session).ready"))
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(EngineProxy.self, from: data)
    }

    func open() throws -> AnulusHostHandle {
        try AnulusHostHandle.open(
            configPath: config.path, homeDir: root.path, hostId: "swift-test",
            mcpProgram: repository.appending(path: "target/release/anulus").path,
            skillsRoot: root.appending(path: "skills").path,
            dataDir: root.appending(path: "data").path,
            pathEnv: effectiveAgentPath(
                loginPath: root.appending(path: "bin").path,
                currentPath: ProcessInfo.processInfo.environment["PATH"],
                homeDir: root.path
            )
        )
    }

    func waitForState(_ state: SessionStateInfo, host: AnulusHostHandle, session: String) throws {
        let deadline = ContinuousClock.now + .seconds(8)
        while ContinuousClock.now < deadline {
            let protocolState = try host.sessionProtocol(sessionId: session)?.state
            if protocolState == state { return }
            if protocolState == .exited { break }
            Thread.sleep(forTimeInterval: 0.01)
        }
        throw SmokeFailure.state
    }
}

private enum SmokeFailure: Error { case state, turn }

private func eventsThroughFinish(_ stream: SessionEventStream) throws -> [HostSessionEventInfo] {
    let deadline = ContinuousClock.now + .seconds(8)
    var events: [HostSessionEventInfo] = []
    while ContinuousClock.now < deadline {
        let batch = stream.pollEvents(timeoutMs: 100)
        events.append(contentsOf: batch.events)
        if events.contains(where: { if case .turnFinished = $0 { true } else { false } }) { return events }
        if batch.disconnected { break }
    }
    throw SmokeFailure.turn
}

extension AnulusCoreSmokeTests {
    @Test
    func supportsIncrementalOverviewDismissAndAsyncEventStream() async throws {
        let fixture = try HostFixture()
        let host = try fixture.open()
        defer { host.closeHost() }

        let first = try host.overviewIfChanged(sinceRevision: nil)
        #expect(first.overview != nil)
        let unchanged = try host.overviewIfChanged(sinceRevision: first.revision)
        #expect(unchanged.revision == first.revision)
        #expect(unchanged.overview == nil)

        let session = try host.openSession(request: fixture.request)
        try fixture.waitForState(.ready, host: host, session: session)
        let changed = try host.overviewIfChanged(sinceRevision: first.revision)
        #expect(changed.revision > first.revision)
        #expect(changed.overview != nil)
        #expect(throws: AnulusFfiError.self) {
            try host.dismissExitedSession(sessionId: session)
        }

        let stream = try host.subscribeSessionEvents(sessionId: session)
        _ = stream.initialEvents()
        let waiter = Task { await stream.nextEvents() }
        try await Task.sleep(for: .milliseconds(15))
        stream.cancelWait()
        let cancelled = await waiter.value
        #expect(cancelled.disconnected)
        stream.closeStream()

        try host.killSession(sessionId: session)
        try fixture.waitForState(.exited, host: host, session: session)
        #expect(try !(host.overview().sessions.contains { $0.sessionId == session }))
        let history = try host.listSessionHistory(workspace: HostFixture.workspace)
        let entry = try #require(history.first { $0.sessionId == session })
        #expect(entry.jobId == nil)
        #expect(entry.taskId == nil)
        #expect(entry.briefVersion == nil)
        #expect(entry.status == .exited)
    }
}
