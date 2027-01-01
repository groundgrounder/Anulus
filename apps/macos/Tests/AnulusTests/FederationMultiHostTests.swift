import AnulusCore
import AppKit
import SwiftUI
import Testing
@testable import AnulusUI

private final class FederationStubHost: BaseStubHostHandle, @unchecked Sendable {
    private let lock = NSLock()
    let stubRemote: Bool
    let stubPeerId: String?
    let stubPeers: [PeerEntryInfo]
    var closedCount = 0
    var shutdownCount = 0
    var listedRelPaths: [String] = []
    var readRelPaths: [String] = []
    private var clients: [PairedClientInfo] = []
    private var nextClientSeq = 1
    let stubOverview: HostOverviewInfo

    init(
        isRemote: Bool,
        peerId: String?,
        peers: [PeerEntryInfo],
        overview: HostOverviewInfo,
        clients: [PairedClientInfo] = []
    ) {
        self.stubRemote = isRemote
        self.stubPeerId = peerId
        self.stubPeers = peers
        self.stubOverview = overview
        self.clients = clients
        super.init()
    }

    required init(unsafeFromHandle handle: UInt64) {
        self.stubRemote = false
        self.stubPeerId = nil
        self.stubPeers = []
        self.stubOverview = AppStore.emptyOverview
        super.init(unsafeFromHandle: handle)
    }

    override func isRemotePeer() -> Bool { stubRemote }
    override func isSharedDaemon() -> Bool { stubRemote }
    override func remotePeerId() -> String? { stubPeerId }
    override func configuredPeers() -> [PeerEntryInfo] { stubPeers }
    override func overview() throws -> HostOverviewInfo { stubOverview }
    override func choices() throws -> HostChoicesInfo { HostChoicesInfo(profiles: ["general"], engines: ["mock"]) }

    override func closeHost() {
        lock.withLock { closedCount += 1 }
    }

    override func shutdownSharedDaemon() throws {
        lock.withLock { shutdownCount += 1 }
    }

    override func listSessionDir(sessionId: String, relPath: String, maxEntries: UInt32) throws -> RemoteDirListingInfo {
        lock.withLock { listedRelPaths.append(relPath) }
        if relPath == "." || relPath.isEmpty {
            return RemoteDirListingInfo(
                sessionId: sessionId,
                relPath: ".",
                entries: [
                    RemoteDirEntryInfo(name: "docs", relPath: "docs", kind: .directory, sizeBytes: 0, readOnly: true),
                    RemoteDirEntryInfo(name: "README.md", relPath: "README.md", kind: .file, sizeBytes: 32, readOnly: true),
                    RemoteDirEntryInfo(name: "blob.bin", relPath: "blob.bin", kind: .file, sizeBytes: 4, readOnly: true),
                ],
                truncated: false
            )
        }
        if relPath == "docs" {
            return RemoteDirListingInfo(
                sessionId: sessionId,
                relPath: "docs",
                entries: [
                    RemoteDirEntryInfo(name: "guide.md", relPath: "docs/guide.md", kind: .file, sizeBytes: 24, readOnly: true),
                ],
                truncated: false
            )
        }
        return RemoteDirListingInfo(sessionId: sessionId, relPath: relPath, entries: [], truncated: false)
    }

    override func readSessionFile(sessionId: String, relPath: String, maxBytes: UInt64) throws -> RemoteFileContentInfo {
        lock.withLock { readRelPaths.append(relPath) }
        if relPath == "blob.bin" {
            return RemoteFileContentInfo(
                sessionId: sessionId,
                relPath: relPath,
                content: nil,
                isBinary: true,
                truncated: false,
                totalBytes: 4
            )
        }
        return RemoteFileContentInfo(
            sessionId: sessionId,
            relPath: relPath,
            content: "# Remote \(relPath)\nhello\n",
            isBinary: false,
            truncated: relPath == "README.md",
            totalBytes: 24
        )
    }

    override func pairRemoteClient(label: String) throws -> PairingBundleInfo {
        if stubRemote {
            throw AnulusFfiError.Invalid(message: "local host only")
        }
        return lock.withLock {
            let cid = "cli_\(nextClientSeq)"
            nextClientSeq += 1
            clients.append(PairedClientInfo(clientId: cid, label: label, createdAt: "2027-01-01T00:00:00Z", revoked: false))
            return PairingBundleInfo(
                hostId: "mac-local",
                address: "100.64.0.10:7432",
                certFingerprint: String(repeating: "a", count: 64),
                clientId: cid,
                token: "one-time-token-\(cid)"
            )
        }
    }

    override func listPairedClients() throws -> [PairedClientInfo] {
        if stubRemote {
            throw AnulusFfiError.Invalid(message: "local host only")
        }
        return lock.withLock { clients }
    }

    override func revokePairedClient(clientId: String) throws -> Bool {
        if stubRemote {
            throw AnulusFfiError.Invalid(message: "local host only")
        }
        return lock.withLock {
            guard let idx = clients.firstIndex(where: { $0.clientId == clientId }) else { return false }
            let old = clients[idx]
            clients[idx] = PairedClientInfo(clientId: old.clientId, label: old.label, createdAt: old.createdAt, revoked: true)
            return true
        }
    }
}

@MainActor
private func makeRemoteOverview(sessionId: String = "remote-s1") -> HostOverviewInfo {
    HostOverviewInfo(
        workspaces: [
            WorkspaceOverviewInfo(id: "worker", path: "/srv/worker", role: .l3, parent: nil),
        ],
        tasks: [],
        sessions: [
            SessionOverviewInfo(
                sessionId: sessionId,
                label: "Remote Worker",
                title: "Remote Task",
                briefVersion: nil,
                role: .l3,
                workspace: "worker",
                cwd: "/srv/worker",
                engine: "mock",
                model: "mock-1",
                requestedModel: nil,
                jobId: nil,
                taskId: nil,
                governanceWorkspace: nil,
                parentSessionId: nil,
                parentJobId: nil,
                handoffOrigin: nil,
                batchId: nil,
                waitingReply: false,
                protocol: ProtocolSessionOverviewInfo(
                    protocol: .acp,
                    state: .ready,
                    pendingApprovals: [],
                    pendingInboxCount: 0,
                    queuedUserTurns: [],
                    permissionMode: .interactive,
                    accessMode: .readOnly,
                    permissionLocked: false,
                    canSwitchPermissionLive: true,
                    controls: SessionControlsInfo(
                        models: [],
                        thoughtLevels: [],
                        currentModelId: nil,
                        currentThoughtLevelId: nil,
                        modelConfigId: nil,
                        thoughtLevelConfigId: nil
                    ),
                    activeTurn: nil,
                    capabilities: nil,
                    engineSessionId: nil,
                    exit: nil
                )
            ),
        ],
        pendingDispatches: [],
        batches: [],
        locks: [],
        undeliveredReceipts: [],
        diagnostics: [:]
    )
}

@MainActor
private func enhancedAccessibilityIdentifiers(in root: NSView?) -> Set<String> {
    let app = NSApplication.shared
    let previous = app.value(forKey: "accessibilityEnhancedUserInterface") as? Bool
    if previous != true {
        app.setValue(true, forKey: "accessibilityEnhancedUserInterface")
    }
    defer {
        if previous != true {
            app.setValue(previous ?? false, forKey: "accessibilityEnhancedUserInterface")
        }
    }
    return collectAccessibilityIdentifiers(in: root)
}

@Suite(.serialized)
struct FederationMultiHostTests {
    @Test @MainActor
    func hostSwitcherHiddenWithoutPeersAndVisibleWithPeers() async {
        let storeNoPeers = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/no-peers.toml", dataDir: "/tmp", homeDir: "/tmp"))
        let localEmpty = FederationStubHost(isRemote: false, peerId: nil, peers: [], overview: makeRemoteOverview(sessionId: "s-local"))
        storeNoPeers.attachOpenedHost(localEmpty, choices: HostChoicesInfo(profiles: [], engines: []), initialOverview: localEmpty.stubOverview)
        let winEmpty = mountMainWindowController(store: storeNoPeers)
        defer {
            winEmpty.teardown()
            _ = storeNoPeers.shutdown()
        }
        if let window = winEmpty.window {
            await pumpTestWindow(window)
            let ids = enhancedAccessibilityIdentifiers(in: window.contentView)
            #expect(!ids.contains("sidebar-host-switcher"))
        }

        let peers = [PeerEntryInfo(peerId: "nixos", transport: "ssh", target: "nixos")]
        let storeWithPeers = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/with-peers.toml", dataDir: "/tmp", homeDir: "/tmp"))
        let localWithPeers = FederationStubHost(isRemote: false, peerId: nil, peers: peers, overview: makeRemoteOverview(sessionId: "s-local"))
        storeWithPeers.attachOpenedHost(localWithPeers, choices: HostChoicesInfo(profiles: [], engines: []), initialOverview: localWithPeers.stubOverview)
        let winPeers = mountMainWindowController(store: storeWithPeers)
        defer {
            winPeers.teardown()
            _ = storeWithPeers.shutdown()
        }
        if let window = winPeers.window {
            await pumpTestWindow(window)
            let ids = enhancedAccessibilityIdentifiers(in: window.contentView)
            #expect(ids.contains("sidebar-host-switcher"))
        }
    }

    @Test @MainActor
    func switchHostAndRemoteReadOnlyInspectorHideWriteControls() async {
        let peers = [PeerEntryInfo(peerId: "nixos", transport: "tls", target: "100.64.0.2:7432")]
        let localHost = FederationStubHost(isRemote: false, peerId: nil, peers: peers, overview: AppStore.emptyOverview)
        let remoteHost = FederationStubHost(isRemote: true, peerId: "nixos", peers: peers, overview: makeRemoteOverview())

        let store = AppStore(launchOptions: LaunchOptions(configPath: "/tmp/fed.toml", dataDir: "/tmp", homeDir: "/tmp"))
        store.peerHostOpener = { _, _, peerId in
            if peerId == "nixos" {
                return (remoteHost, HostChoicesInfo(profiles: ["general"], engines: ["mock"]), remoteHost.stubOverview, nil)
            }
            return (localHost, HostChoicesInfo(profiles: ["general"], engines: ["mock"]), localHost.stubOverview, nil)
        }
        store.attachOpenedHost(localHost, choices: HostChoicesInfo(profiles: [], engines: []), initialOverview: AppStore.emptyOverview)

        let controller = mountMainWindowController(store: store)
        defer {
            controller.teardown()
            _ = store.shutdown()
        }
        guard let window = controller.window else {
            Issue.record("missing main window")
            return
        }

        await store.switchHost(to: "nixos")
        #expect(localHost.closedCount == 1)
        #expect(localHost.shutdownCount == 0)
        #expect(store.isRemotePeer)
        #expect(store.activePeerId == "nixos")
        await pumpTestWindow(window)
        #expect(window.subtitle.contains("@nixos"))

        // Remote root directory and subdirectory load via host RPC without touching local disk.
        await store.inspector.loadRemoteDirectoryAsync(relPath: ".")
        #expect(store.inspector.entries.map(\.name).contains("docs"))
        #expect(store.inspector.entries.map(\.name).contains("README.md"))
        #expect(remoteHost.listedRelPaths.contains("."))

        store.inspector.loadRemoteSubdirectoryIfNeeded(relPath: "docs")
        await drainMainDispatchQueue(hops: 6)
        #expect(store.inspector.cachedRemoteChildren(for: "docs")?.map(\.name) == ["guide.md"])

        // Open remote Markdown file: preview stays read-only, edit/reveal/external controls vanish.
        await store.inspector.openRemoteFile(relPath: "README.md")
        #expect(store.inspector.mode == .preview)
        #expect(store.inspector.remoteFileTruncated)
        #expect(!store.inspector.canTogglePreviewAndSource)
        #expect(!store.inspector.isEditableDocument)
        #expect(!store.inspector.canSave)
        #expect(store.currentInspectorRevealURL == nil)

        controller.splitController.toolbarController.syncItems(inspectorWidth: 380)
        let toolbar = controller.splitController.toolbarController
        #expect(toolbar.inspectorFileTitleItem?.isHidden == false)
        #expect(toolbar.inspectorModeToggleItem?.isHidden == true)
        #expect(toolbar.inspectorRevealFinderItem?.isHidden == true)
        #expect(toolbar.inspectorExternalOpenItem?.isHidden == true)

        // Attempting to toggle source mode or open externally stays blocked.
        await store.inspector.togglePreviewAndSource()
        #expect(store.inspector.mode == .preview)
        store.openCurrentFileExternally()
        let saved = await store.inspector.saveCurrentDocument()
        #expect(!saved)

        // Remote context menu omits insert/external/reveal actions while keeping open/copy relative path.
        let coord = WorkspaceFileTreeView.Coordinator(
            inspector: store.inspector,
            actions: WorkspaceFileTreeActions(canInsertPath: true, isRemote: true, onOpenFile: { _ in })
        )
        let outline = WorkspaceFileOutlineView()
        let col = NSTableColumn(identifier: NSUserInterfaceItemIdentifier("workspace-file-column"))
        outline.addTableColumn(col)
        outline.outlineTableColumn = col
        outline.dataSource = coord
        outline.delegate = coord
        coord.update(
            outline: outline,
            rootURL: store.inspector.rootURL,
            reloadToken: store.inspector.treeReloadToken,
            expandedPaths: [],
            selectedPath: nil,
            dark: false,
            increasedContrast: false,
            reduceTransparency: false,
            actions: WorkspaceFileTreeActions(canInsertPath: true, isRemote: true, onOpenFile: { _ in })
        )
        let readmeRow = (0..<outline.numberOfRows).first { row in
            (outline.item(atRow: row) as? WorkspaceFileTreeNode)?.entry.name == "README.md"
        }
        #expect(readmeRow != nil)
        if let readmeRow, let menu = coord.contextMenu(forRow: readmeRow, in: outline) {
            let menuIds = Set(menu.items.compactMap { $0.identifier?.rawValue })
            #expect(menuIds.contains("tree-menu-open-file"))
            #expect(menuIds.contains("tree-menu-copy-relative-path"))
            #expect(!menuIds.contains("tree-menu-insert-path"))
            #expect(!menuIds.contains("tree-menu-open-external"))
            #expect(!menuIds.contains("tree-menu-reveal-in-finder"))
        } else {
            Issue.record("expected context menu for remote file row")
        }

        // Remote binary file shows non-text card with no external/reveal dead buttons.
        await store.inspector.openRemoteFile(relPath: "blob.bin")
        #expect(store.inspector.document?.content == .nonText(FileNonTextInfo(byteSize: 4, formatLabel: "BIN", reason: .binary)))
        await pumpTestWindow(window)
        let ids = enhancedAccessibilityIdentifiers(in: window.contentView)
        #expect(!ids.contains("inspector-card-external-open"))
        #expect(!ids.contains("inspector-card-reveal-finder"))
        #expect(!ids.contains("inspector-save-button"))
    }

    @Test @MainActor
    func settingsPairingFlowInLocalModeAndHiddenInRemoteMode() async throws {
        let localHost = FederationStubHost(isRemote: false, peerId: nil, peers: [], overview: AppStore.emptyOverview)
        let localSettings = SettingsStore(host: localHost, isRemotePeer: false)
        await localSettings.loadPairedClients()
        #expect(localSettings.pairedClients.isEmpty)

        // Empty label triggers inline validation without creating a client.
        await localSettings.pairClient()
        #expect(localSettings.pairingError != nil)
        #expect(localSettings.lastPairingBundle == nil)

        localSettings.pairingLabel = "pixel-9"
        await localSettings.pairClient()
        let bundle = try #require(localSettings.lastPairingBundle)
        #expect(bundle.hostId == "mac-local")
        #expect(bundle.address == "100.64.0.10:7432")
        #expect(localSettings.pairedClients.count == 1)
        #expect(localSettings.pairedClients[0].label == "pixel-9")
        #expect(!localSettings.pairedClients[0].revoked)

        let localWindow = mountTestWindow(SettingsView(model: localSettings, autoLoad: false, onCancel: {}, onSaved: { _, _ in }))
        defer { localWindow.close() }
        await pumpTestWindow(localWindow)
        let localIds = enhancedAccessibilityIdentifiers(in: localWindow.contentView)
        #expect(localIds.contains("settings-pairing-section"))
        #expect(localIds.contains("settings-pairing-bundle-card"))
        #expect(localIds.contains("settings-pairing-revoke-\(bundle.clientId)"))
        await localSettings.revokeClient(bundle.clientId)
        #expect(localSettings.lastPairingBundle == nil)
        #expect(localSettings.pairedClients[0].revoked)
        await pumpTestWindow(localWindow)
        let afterRevokeIds = enhancedAccessibilityIdentifiers(in: localWindow.contentView)
        #expect(!afterRevokeIds.contains("settings-pairing-revoke-\(bundle.clientId)"))

        // Remote mode hides the entire pairing card.
        let remoteHost = FederationStubHost(isRemote: true, peerId: "nixos", peers: [], overview: AppStore.emptyOverview)
        let remoteSettings = SettingsStore(host: remoteHost, isRemotePeer: true)
        let remoteWindow = mountTestWindow(SettingsView(model: remoteSettings, autoLoad: false, onCancel: {}, onSaved: { _, _ in }))
        defer { remoteWindow.close() }
        await pumpTestWindow(remoteWindow)
        let remoteIds = enhancedAccessibilityIdentifiers(in: remoteWindow.contentView)
        #expect(!remoteIds.contains("settings-pairing-section"))
    }
}
