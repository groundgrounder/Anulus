import AnulusCore
import AppKit
import Foundation
import ImageIO

public enum InspectorViewMode: Equatable, Sendable {
    case files
    case preview
    case source
}

public struct FileDirectoryEntry: Identifiable, Equatable, Sendable {
    public var id: String { url.path }
    public let url: URL
    public let name: String
    public let isDirectory: Bool
    public let sizeBytes: Int64

    public init(url: URL, name: String, isDirectory: Bool, sizeBytes: Int64) {
        self.url = url
        self.name = name
        self.isDirectory = isDirectory
        self.sizeBytes = sizeBytes
    }
}

/// Disk fingerprint combining modification time, byte size, and FNV-1a 64-bit content hash.
public struct FileDiskFingerprint: Equatable, Sendable {
    public let modificationDate: Date?
    public let sizeBytes: Int64
    public let contentHash: UInt64

    public init(modificationDate: Date?, sizeBytes: Int64, contentHash: UInt64) {
        self.modificationDate = modificationDate
        self.sizeBytes = sizeBytes
        self.contentHash = contentHash
    }

    public nonisolated static func compute(data: Data, modificationDate: Date?) -> FileDiskFingerprint {
        var hash: UInt64 = 0xcbf29ce484222325
        for byte in data {
            hash ^= UInt64(byte)
            hash = hash &* 0x100000001b3
        }
        return FileDiskFingerprint(
            modificationDate: modificationDate,
            sizeBytes: Int64(data.count),
            contentHash: hash
        )
    }
}

public enum ExternalFileChangeResult: Equatable, Sendable {
    case unchanged
    case silentlyReloaded
    case conflictDetected
    case unavailable
}

public enum PendingInspectorAction: Equatable, Sendable {
    case navigateBack
    case openFile(url: URL, line: Int?, preferredMode: InspectorViewMode?)
    case browseWorkspace(path: String, displayName: String, switchToFiles: Bool)
}

public struct FileImageMetadata: Equatable, Sendable {
    public let byteSize: Int64
    public let pixelWidth: Int
    public let pixelHeight: Int
    public let formatLabel: String
    public let isSVG: Bool
}

public enum FileNonTextReason: Equatable, Sendable {
    case binary
    case tooLargeText
    case tooLargeImage
    case brokenImage
}

public struct FileNonTextInfo: Equatable, Sendable {
    public let byteSize: Int64
    public let formatLabel: String
    public let reason: FileNonTextReason
}

public enum FileDocumentContent: Equatable, Sendable {
    case text
    case image(FileImageMetadata)
    case nonText(FileNonTextInfo)
}

/// Snapshot of an inspected file. Text documents include a baseline for external-change detection.
public struct FileDocumentSnapshot: Equatable, Sendable {
    public let url: URL
    public let displayName: String
    public let text: String
    public let lines: [String]
    public let language: String?
    public let highlightedLine: Int?
    public let isMarkdown: Bool
    public let isMermaid: Bool
    public let fingerprint: FileDiskFingerprint?
    public let content: FileDocumentContent

    public init(
        url: URL,
        displayName: String,
        text: String,
        lines: [String],
        language: String?,
        highlightedLine: Int?,
        isMarkdown: Bool,
        isMermaid: Bool = false,
        fingerprint: FileDiskFingerprint? = nil,
        content: FileDocumentContent = .text
    ) {
        self.url = url
        self.displayName = displayName
        self.text = text
        self.lines = lines
        self.language = language
        self.highlightedLine = highlightedLine
        self.isMarkdown = isMarkdown
        self.isMermaid = isMermaid
        self.fingerprint = fingerprint
        self.content = content
    }
}

@Observable
@MainActor
public final class FileInspectorStore {
    public nonisolated static let maxFileSizeBytes: Int64 = 2 * 1024 * 1024
    public nonisolated static let maxImageFileSizeBytes: Int64 = 25 * 1024 * 1024
    private nonisolated static let imageExtensions: Set<String> = [
        "png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "heic", "heif", "tif", "tiff", "svg",
    ]
    public nonisolated static let skippedDirectoryNames: Set<String> = [".git", ".DS_Store", "target", ".build"]

    public var mode: InspectorViewMode = .files
    public private(set) var isRemotePeer: Bool = false
    public private(set) var remoteSessionId: String? = nil
    public private(set) var remoteFileTruncated: Bool = false
    public var rootURL: URL?
    public var rootDisplayName: String = ""
    public var currentDirectoryURL: URL?
    public var entries: [FileDirectoryEntry] = []
    public var expandedDirectoryPaths: Set<String> = []
    public var treeReloadToken: Int = 0
    @ObservationIgnored private var remoteHost: (any AnulusHostHandleProtocol)?
    @ObservationIgnored private var remoteChildrenCache: [String: [FileDirectoryEntry]] = [:]
    @ObservationIgnored private var remoteLoadingPaths: Set<String> = []
    @ObservationIgnored private var remoteRequestGeneration: UInt64 = 0
    public var document: FileDocumentSnapshot? {
        didSet {
            baselineUTF8Count = document?.text.utf8.count ?? 0
            refreshDerivedDraftState(recountLines: false)
        }
    }
    public private(set) var previewImage: NSImage?
    public var draftText: String = "" {
        didSet {
            draftRevision &+= 1
            let precomputed = pendingEditorLineCount
            pendingEditorLineCount = nil
            if let precomputed {
                if draftLineCount != precomputed {
                    draftLineCount = precomputed
                }
                refreshDerivedDraftState(recountLines: false)
            } else {
                refreshDerivedDraftState(recountLines: true)
            }
        }
    }
    public private(set) var draftRevision: UInt64 = 0
    public private(set) var isDirty: Bool = false
    public private(set) var draftLineCount: Int = 1
    public var isInspectorVisible: Bool = true
    public var isHostWindowVisible: Bool = true
    public var isComposingText = false
    private var isSaving = false
    private var documentOpenRequest = UUID()
    private var diskCheckRequest = UUID()
    @ObservationIgnored private var passiveCheck: Task<ExternalFileChangeResult, Never>?
    @ObservationIgnored private var directoryRefreshTask: Task<Void, Never>?
    @ObservationIgnored private var directoryRefreshGeneration: UInt64 = 0
    @ObservationIgnored private var baselineUTF8Count: Int = 0
    @ObservationIgnored private var pendingEditorLineCount: Int?
    public var errorMessage: String? {
        didSet {
            refreshDerivedDraftState(recountLines: false)
        }
    }
    public var saveErrorMessage: String?
    public var externalConflictText: String?
    public var externalConflictFingerprint: FileDiskFingerprint?
    public var pendingUnsavedAction: PendingInspectorAction?
    public var scrollRequestCounter: Int = 0
    public var documentLoadToken: UUID = UUID()
    public var onSaved: (() -> Void)?

    public init() {}

    public var isTextDocument: Bool {
        errorMessage == nil && document?.content == .text
    }

    public var shouldPollExternalChanges: Bool {
        !isRemotePeer && isTextDocument && isInspectorVisible && isHostWindowVisible
    }

    public var canTogglePreviewAndSource: Bool {
        guard !isRemotePeer, let document, errorMessage == nil else { return false }
        return isTextDocument || Self.isSVG(document.url)
    }

    public var isEditableDocument: Bool { !isRemotePeer && isTextDocument }

    public var hasUnsavedEdits: Bool { isEditableDocument && (isDirty || isComposingText) }

    public var hasExternalConflict: Bool {
        !isRemotePeer && externalConflictText != nil
    }

    public var canSave: Bool {
        isEditableDocument && !isSaving && !isComposingText && (isDirty || hasExternalConflict)
    }

    @discardableResult
    public func updateDraftTextFromEditor(_ newText: String, lineCount: Int) -> UInt64 {
        pendingEditorLineCount = max(1, lineCount)
        draftText = newText
        return draftRevision
    }

    private func refreshDerivedDraftState(recountLines: Bool) {
        if recountLines {
            let nextCount = Self.countDraftLines(in: draftText)
            if draftLineCount != nextCount {
                draftLineCount = nextCount
            }
        }
        let nextDirty: Bool
        if isTextDocument, let document {
            if draftText.utf8.count != baselineUTF8Count {
                nextDirty = true
            } else {
                nextDirty = !draftText.utf8.elementsEqual(document.text.utf8)
            }
        } else {
            nextDirty = false
        }
        if isDirty != nextDirty {
            isDirty = nextDirty
        }
    }

    private nonisolated static func countDraftLines(in text: String) -> Int {
        var count = 1
        for byte in text.utf8 where byte == 0x0A {
            count += 1
        }
        return count
    }

    public func teardown() {
        passiveCheck?.cancel()
        passiveCheck = nil
        directoryRefreshGeneration &+= 1
        remoteRequestGeneration &+= 1
        directoryRefreshTask?.cancel()
        directoryRefreshTask = nil
        remoteChildrenCache.removeAll()
        remoteLoadingPaths.removeAll()
        documentOpenRequest = UUID()
        diskCheckRequest = UUID()
    }

    public nonisolated static func remoteURL(relPath: String) -> URL {
        let trimmed = relPath.trimmingCharacters(in: .whitespacesAndNewlines)
        let stripped = trimmed == "." ? "" : trimmed.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if stripped.isEmpty {
            return URL(string: "anulus-remote://session/")!
        }
        let encoded = stripped
            .split(separator: "/")
            .map { segment in
                segment.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? String(segment)
            }
            .joined(separator: "/")
        return URL(string: "anulus-remote://session/\(encoded)")!
    }

    public nonisolated static func remoteRelPath(from url: URL) -> String? {
        guard url.scheme == "anulus-remote" else { return nil }
        let path = url.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        return path.isEmpty ? "." : path
    }

    public func configureRemoteHost(_ host: (any AnulusHostHandleProtocol)?, sessionId: String?) {
        remoteRequestGeneration &+= 1
        remoteHost = host
        isRemotePeer = host != nil
        remoteSessionId = sessionId
        remoteFileTruncated = false
        remoteChildrenCache.removeAll()
        remoteLoadingPaths.removeAll()
        expandedDirectoryPaths.removeAll()
        entries = []
        rootURL = sessionId != nil ? Self.remoteURL(relPath: ".") : nil
        currentDirectoryURL = rootURL
        mode = .files
        clearDocumentState()
        errorMessage = nil
        treeReloadToken += 1
    }

    public func setRemoteSession(_ sessionId: String?, displayPath: String?, displayName: String? = nil) {
        guard isRemotePeer else { return }
        if remoteSessionId != sessionId {
            remoteRequestGeneration &+= 1
            remoteChildrenCache.removeAll()
            remoteLoadingPaths.removeAll()
            expandedDirectoryPaths.removeAll()
            entries = []
            clearDocumentState()
            mode = .files
        }
        remoteSessionId = sessionId
        remoteFileTruncated = false
        if let sessionId, !sessionId.isEmpty {
            rootURL = Self.remoteURL(relPath: ".")
            currentDirectoryURL = rootURL
            rootDisplayName = displayName ?? displayPath.flatMap { URL(fileURLWithPath: $0).lastPathComponent } ?? ""
        } else {
            rootURL = nil
            currentDirectoryURL = nil
            rootDisplayName = ""
        }
        errorMessage = nil
        treeReloadToken += 1
    }

    public func cachedRemoteChildren(for relPath: String) -> [FileDirectoryEntry]? {
        remoteChildrenCache[relPath]
    }

    public func loadRemoteSubdirectoryIfNeeded(relPath: String) {
        guard isRemotePeer,
              let host = remoteHost,
              let sessionId = remoteSessionId,
              remoteChildrenCache[relPath] == nil,
              !remoteLoadingPaths.contains(relPath) else { return }
        remoteLoadingPaths.insert(relPath)
        let gen = remoteRequestGeneration
        Task { @MainActor [weak self] in
            let fetched = await Task.detached(priority: .utility) {
                Result { try host.listSessionDir(sessionId: sessionId, relPath: relPath, maxEntries: 1000) }
            }.value
            guard let self, self.remoteRequestGeneration == gen, self.remoteSessionId == sessionId else { return }
            self.remoteLoadingPaths.remove(relPath)
            if case let .success(listing) = fetched {
                self.remoteChildrenCache[relPath] = Self.mapRemoteEntries(listing.entries)
                self.treeReloadToken += 1
            }
        }
    }

    public func loadRemoteDirectoryAsync(relPath: String = ".") async {
        guard isRemotePeer, let host = remoteHost, let sessionId = remoteSessionId else {
            entries = []
            treeReloadToken += 1
            return
        }
        let gen = remoteRequestGeneration
        let fetched = await Task.detached(priority: .utility) {
            Result { try host.listSessionDir(sessionId: sessionId, relPath: relPath, maxEntries: 1000) }
        }.value
        guard remoteRequestGeneration == gen, remoteSessionId == sessionId else { return }
        switch fetched {
        case let .success(listing):
            let mapped = Self.mapRemoteEntries(listing.entries)
            remoteChildrenCache[relPath] = mapped
            if relPath == "." {
                entries = mapped
                errorMessage = nil
            }
            treeReloadToken += 1
        case .failure:
            if relPath == "." {
                entries = []
                errorMessage = L10n.string("inspector.file_read_error")
            }
            treeReloadToken += 1
        }
    }

    public func openRemoteFile(relPath: String, line: Int? = nil) async {
        guard isRemotePeer, let host = remoteHost, let sessionId = remoteSessionId else { return }
        let request = UUID()
        documentOpenRequest = request
        let normalized = relPath.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        let targetURL = Self.remoteURL(relPath: normalized)
        let ext = targetURL.pathExtension.lowercased()
        let isMermaid = ext == "mmd" || ext == "mermaid"
        let isMarkdown = ext == "md" || ext == "markdown" || isMermaid
        let maxBytes = UInt64(Self.maxFileSizeBytes)
        let fetched = await Task.detached(priority: .userInitiated) {
            Result { try host.readSessionFile(sessionId: sessionId, relPath: normalized, maxBytes: maxBytes) }
        }.value
        guard documentOpenRequest == request else { return }
        previewImage = nil
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        isComposingText = false
        switch fetched {
        case let .success(file):
            remoteFileTruncated = file.truncated
            errorMessage = nil
            if file.isBinary {
                let format = ext.isEmpty ? L10n.string("inspector.file_type") : ext.uppercased()
                document = FileDocumentSnapshot(
                    url: targetURL,
                    displayName: targetURL.lastPathComponent,
                    text: "",
                    lines: [],
                    language: nil,
                    highlightedLine: nil,
                    isMarkdown: false,
                    isMermaid: false,
                    fingerprint: nil,
                    content: .nonText(FileNonTextInfo(byteSize: Int64(file.totalBytes), formatLabel: format, reason: .binary))
                )
                draftText = ""
            } else {
                let text = file.content ?? ""
                let loadedLines = Self.lines(in: text)
                document = FileDocumentSnapshot(
                    url: targetURL,
                    displayName: targetURL.lastPathComponent,
                    text: text,
                    lines: loadedLines,
                    language: Self.syntaxLanguage(forExtension: ext),
                    highlightedLine: line.flatMap { loadedLines.isEmpty ? nil : min(max(1, $0), loadedLines.count) },
                    isMarkdown: isMarkdown,
                    isMermaid: isMermaid,
                    fingerprint: nil,
                    content: .text
                )
                pendingEditorLineCount = max(1, loadedLines.count)
                draftText = text
            }
        case .failure:
            remoteFileTruncated = false
            document = nil
            draftText = ""
            errorMessage = L10n.string("inspector.file_read_error")
        }
        mode = .preview
        documentLoadToken = UUID()
        scrollRequestCounter += 1
    }

    private nonisolated static func mapRemoteEntries(_ entries: [RemoteDirEntryInfo]) -> [FileDirectoryEntry] {
        let filtered = entries.filter { !skippedDirectoryNames.contains($0.name) }
        return filtered.map { item in
            FileDirectoryEntry(
                url: remoteURL(relPath: item.relPath),
                name: item.name,
                isDirectory: item.kind == .directory,
                sizeBytes: Int64(item.sizeBytes)
            )
        }.sorted { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory { return lhs.isDirectory }
            return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
        }
    }

    public var headerTitle: String {
        if mode != .files, let document {
            return document.displayName
        }
        if let current = currentDirectoryURL, let root = rootURL, current.path != root.path {
            return current.lastPathComponent
        }
        if !rootDisplayName.isEmpty {
            return rootDisplayName
        }
        return L10n.string("inspector.files.title")
    }

    /// Toolbar title shown beside inspector file controls only when a concrete file is open.
    /// Returns `nil` in `.files` directory browsing mode so the workspace title is never duplicated.
    public var toolbarDocumentTitle: String? {
        guard mode != .files else { return nil }
        return document?.displayName
    }

    public var relativeDirectoryPath: String {
        if isRemotePeer {
            return rootDisplayName.isEmpty ? "" : "\(rootDisplayName)/"
        }
        guard let rootURL else { return "" }
        let base = rootDisplayName.isEmpty ? rootURL.lastPathComponent : rootDisplayName
        guard let currentDirectoryURL, currentDirectoryURL.path != rootURL.path else {
            return "\(base)/"
        }
        let prefix = rootURL.path.hasSuffix("/") ? rootURL.path : rootURL.path + "/"
        if currentDirectoryURL.path.hasPrefix(prefix) {
            let rel = String(currentDirectoryURL.path.dropFirst(prefix.count))
            return "\(base)/\(rel)/"
        }
        return "\(currentDirectoryURL.lastPathComponent)/"
    }

    public var showsBackButton: Bool {
        if mode != .files {
            return true
        }
        if let current = currentDirectoryURL, let root = rootURL {
            return current.standardizedFileURL.path != root.standardizedFileURL.path
        }
        return false
    }

    // MARK: - Guarded Navigation (Protects Unsaved Edits)

    public func requestNavigateBack() {
        if mode != .files && hasUnsavedEdits {
            pendingUnsavedAction = .navigateBack
            return
        }
        navigateBack()
    }

    public func requestOpenFile(at url: URL, line: Int?, preferredMode: InspectorViewMode?) async {
        if isRemotePeer {
            if let rel = Self.remoteRelPath(from: url) {
                await openRemoteFile(relPath: rel, line: line)
            }
            return
        }
        let stdURL = url.standardizedFileURL
        let svgMode = Self.svgMode(for: stdURL, line: line, preferredMode: preferredMode)
        if let current = document, current.url == stdURL, isTextDocument, svgMode != .preview {
            documentOpenRequest = UUID()
            if let line {
                let clamped = min(max(1, line), max(1, draftLineCount))
                document = FileDocumentSnapshot(
                    url: current.url,
                    displayName: current.displayName,
                    text: current.text,
                    lines: current.lines,
                    language: current.language,
                    highlightedLine: clamped,
                    isMarkdown: current.isMarkdown,
                    isMermaid: current.isMermaid,
                    fingerprint: current.fingerprint
                )
                mode = svgMode ?? preferredMode ?? .source
                scrollRequestCounter += 1
            } else if let preferredMode {
                mode = preferredMode
            }
            _ = await checkForExternalChanges()
            return
        }
        if svgMode == .preview, let current = document, current.url == stdURL,
           case .image = current.content, errorMessage == nil {
            documentOpenRequest = UUID()
            return
        }
        if hasUnsavedEdits {
            pendingUnsavedAction = .openFile(url: stdURL, line: line, preferredMode: preferredMode)
            return
        }
        await openFile(at: stdURL, line: line, preferredMode: preferredMode)
    }

    public func requestBrowseWorkspace(path: String, displayName: String, switchToFiles: Bool = true) {
        if switchToFiles && hasUnsavedEdits {
            pendingUnsavedAction = .browseWorkspace(path: path, displayName: displayName, switchToFiles: switchToFiles)
            return
        }
        browseWorkspace(path: path, displayName: displayName, switchToFiles: switchToFiles)
    }

    public func resolvePendingAction(saveFirst: Bool) async {
        guard let action = pendingUnsavedAction else { return }
        await resolvePendingAction(action, saveFirst: saveFirst)
    }

    public func resolvePendingAction(_ action: PendingInspectorAction, saveFirst: Bool) async {
        pendingUnsavedAction = nil
        let token = documentLoadToken
        if saveFirst {
            guard await saveCurrentDocument(), documentLoadToken == token, !hasUnsavedEdits else { return }
        }
        switch action {
        case .navigateBack:
            navigateBack()
        case let .openFile(url, line, preferredMode):
            await openFile(at: url, line: line, preferredMode: preferredMode)
        case let .browseWorkspace(path, displayName, switchToFiles):
            browseWorkspace(path: path, displayName: displayName, switchToFiles: switchToFiles)
        }
    }

    public func cancelPendingAction() {
        pendingUnsavedAction = nil
    }

    // MARK: - Direct Navigation & File I/O

    public func browseWorkspace(path: String, displayName: String, switchToFiles: Bool = true) {
        if isRemotePeer {
            rootDisplayName = displayName
            if switchToFiles {
                mode = .files
                clearDocumentState()
            }
            Task { @MainActor [weak self] in
                await self?.loadRemoteDirectoryAsync(relPath: ".")
            }
            return
        }
        let url = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
        let rootChanged = rootURL?.standardizedFileURL.path != url.path
        rootURL = url
        rootDisplayName = displayName
        currentDirectoryURL = url
        errorMessage = nil
        if rootChanged {
            expandedDirectoryPaths.removeAll()
        }
        if switchToFiles {
            mode = .files
            clearDocumentState()
        }
        reloadDirectoryEntries()
    }

    public func setDirectoryExpanded(_ path: String, expanded: Bool) {
        if isRemotePeer {
            if expanded {
                expandedDirectoryPaths.insert(path)
                if let url = URL(string: "anulus-remote://session" + (path.hasPrefix("/") ? path : "/" + path)),
                   let rel = Self.remoteRelPath(from: url) {
                    loadRemoteSubdirectoryIfNeeded(relPath: rel)
                }
            } else {
                expandedDirectoryPaths.remove(path)
            }
            return
        }
        let normalized = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.path
        if expanded {
            expandedDirectoryPaths.insert(normalized)
        } else {
            expandedDirectoryPaths.remove(normalized)
        }
    }

    #if DEBUG
    public func expandDirectoryForShowcase(_ url: URL) {
        setDirectoryExpanded(url.path, expanded: true)
        treeReloadToken += 1
    }
    #endif

    public func relativePath(for url: URL) -> String {
        if let rel = Self.remoteRelPath(from: url) {
            return rel
        }
        let target = url.standardizedFileURL.path
        if let rootURL {
            let rootPath = rootURL.standardizedFileURL.path
            let prefix = rootPath.hasSuffix("/") ? rootPath : rootPath + "/"
            if target.hasPrefix(prefix) {
                return String(target.dropFirst(prefix.count))
            }
            let resolvedRoot = rootURL.resolvingSymlinksInPath().standardizedFileURL.path
            let resolvedTarget = url.resolvingSymlinksInPath().standardizedFileURL.path
            let resolvedPrefix = resolvedRoot.hasSuffix("/") ? resolvedRoot : resolvedRoot + "/"
            if resolvedTarget.hasPrefix(resolvedPrefix) {
                return String(resolvedTarget.dropFirst(resolvedPrefix.count))
            }
        }
        return url.lastPathComponent
    }

    /// Formats a path with the same safe quoting and escaping used by composer drag/paste.
    public nonisolated static func formatPathForComposer(_ path: String) -> String {
        guard path.contains(where: \.isWhitespace) || path.contains("\"") || path.contains("\\") else {
            return path
        }
        let escaped = path.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: "\"", with: "\\\"")
        return "\"\(escaped)\""
    }

    public func navigateBack() {
        if mode != .files {
            mode = .files
            clearDocumentState()
            remoteFileTruncated = false
            errorMessage = nil
            if isRemotePeer {
                Task { @MainActor [weak self] in
                    await self?.loadRemoteDirectoryAsync(relPath: ".")
                }
            } else {
                reloadDirectoryEntries()
            }
            return
        }
        if isRemotePeer { return }
        documentOpenRequest = UUID()
        guard let current = currentDirectoryURL, let root = rootURL else { return }
        let stdCurrent = current.standardizedFileURL
        let stdRoot = root.standardizedFileURL
        guard stdCurrent.path != stdRoot.path else { return }
        let parent = stdCurrent.deletingLastPathComponent()
        currentDirectoryURL = parent.path.hasPrefix(stdRoot.path) ? parent : stdRoot
        reloadDirectoryEntries()
    }

    public func togglePreviewAndSource() async {
        guard canTogglePreviewAndSource, let url = document?.url else { return }
        let next: InspectorViewMode = mode == .source ? .preview : .source
        if Self.isSVG(url) {
            await requestOpenFile(at: url, line: nil, preferredMode: next)
            return
        }
        _ = await checkForExternalChanges()
        guard document?.url == url else { return }
        mode = next
    }

    /// Resolves a clicked path or URI via `AnulusCore.resolveLinkTarget` and opens local files in the inspector.
    @discardableResult
    public func openLink(
        destination: String,
        baseDir: String?,
        homeDir: String,
        respectUnsavedGuard: Bool = false
    ) async -> Bool {
        guard let resolved = resolveLinkTarget(
            destination: destination,
            baseDir: baseDir,
            homeDir: homeDir
        ) else {
            return false
        }
        switch resolved {
        case let .externalUri(uri):
            if let url = URL(string: uri) {
                NSWorkspace.shared.open(url)
                return true
            }
            return false
        case let .localPath(path, line, _):
            let url = URL(fileURLWithPath: path).standardizedFileURL
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
                if respectUnsavedGuard {
                    requestBrowseWorkspace(path: url.path, displayName: url.lastPathComponent, switchToFiles: true)
                } else {
                    browseWorkspace(path: url.path, displayName: url.lastPathComponent, switchToFiles: true)
                }
                return true
            }
            let targetLine = line.map { Int($0) }
            let preferred: InspectorViewMode? = targetLine != nil ? .source : nil
            if respectUnsavedGuard {
                await requestOpenFile(at: url, line: targetLine, preferredMode: preferred)
            } else {
                await openFile(at: url, line: targetLine, preferredMode: preferred)
            }
            return true
        }
    }

    public func openFile(
        at url: URL,
        line: Int?,
        preferredMode: InspectorViewMode?
    ) async {
        if isRemotePeer {
            if let rel = Self.remoteRelPath(from: url) {
                await openRemoteFile(relPath: rel, line: line)
            }
            return
        }
        let stdURL = url.standardizedFileURL
        let svgMode = Self.svgMode(for: stdURL, line: line, preferredMode: preferredMode)
        let loadsImage = Self.isImagePath(stdURL) && svgMode != .source
        let request = UUID()
        documentOpenRequest = request
        let previousRevision = draftRevision
        let wasComposing = isComposingText
        let result = await Task.detached(priority: .userInitiated) {
            Self.readDisk(stdURL, loadsImage: loadsImage)
        }.value
        guard documentOpenRequest == request else { return }
        if draftRevision != previousRevision || (isComposingText && !wasComposing) {
            pendingUnsavedAction = .openFile(url: stdURL, line: line, preferredMode: preferredMode)
            return
        }
        if rootURL == nil {
            rootURL = stdURL.deletingLastPathComponent()
            rootDisplayName = stdURL.deletingLastPathComponent().lastPathComponent
            currentDirectoryURL = rootURL
        }
        let ext = stdURL.pathExtension.lowercased()
        let isMermaid = ext == "mmd" || ext == "mermaid"
        let isMarkdown = ext == "md" || ext == "markdown" || isMermaid
        var text = ""
        var lines: [String] = []
        var fingerprint: FileDiskFingerprint?
        let content: FileDocumentContent
        previewImage = nil
        errorMessage = nil
        switch result {
        case let .file(loaded, loadedLines, loadedFingerprint),
             let .sameContentMetadataUpdated(loaded, loadedLines, loadedFingerprint):
            (text, lines, fingerprint) = (loaded, loadedLines, loadedFingerprint)
            content = .text
        case let .image(metadata, image):
            previewImage = image
            content = .image(metadata)
        case let .nonText(size, reason):
            let format = ext.isEmpty ? L10n.string("inspector.file_type") : ext.uppercased()
            content = .nonText(FileNonTextInfo(byteSize: size, formatLabel: format, reason: reason))
        case .unavailable, .matches:
            content = .text
            errorMessage = L10n.string("inspector.file_read_error")
        }
        document = FileDocumentSnapshot(
            url: stdURL,
            displayName: stdURL.lastPathComponent,
            text: text,
            lines: lines,
            language: Self.syntaxLanguage(forExtension: ext),
            highlightedLine: line.flatMap { lines.isEmpty ? nil : min(max(1, $0), lines.count) },
            isMarkdown: isMarkdown,
            isMermaid: isMermaid,
            fingerprint: fingerprint,
            content: content
        )
        pendingEditorLineCount = max(1, lines.count)
        draftText = text
        isComposingText = false
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        mode = svgMode ?? (loadsImage && errorMessage == nil
            ? .preview
            : preferredMode ?? (isMarkdown && errorMessage == nil ? .preview : .source))
        documentLoadToken = UUID()
        scrollRequestCounter += 1
    }

    // MARK: - Atomic Save & External Modification Conflict Detection

    @discardableResult
    public func saveCurrentDocument(forceOverwrite: Bool = false) async -> Bool {
        guard isEditableDocument, let doc = document, !isSaving, !isComposingText else { return false }
        isSaving = true
        defer { isSaving = false }
        let token = documentLoadToken

        if !forceOverwrite {
            _ = await passiveCheck?.value
            guard document?.url == doc.url, !isComposingText else { return false }
            let result = await checkForExternalChanges(forceRead: true)
            switch result {
            case .unchanged, .silentlyReloaded:
                break
            case .conflictDetected:
                return false
            case .unavailable:
                if documentLoadToken == token {
                    saveErrorMessage = L10n.string("inspector.save_baseline_unavailable")
                }
                return false
            }
        }

        guard let confirmed = document, confirmed.url == doc.url, !isComposingText,
              documentLoadToken == token || (!forceOverwrite && !isDirty) else { return false }
        let saveToken = documentLoadToken
        let text = draftText
        let result = await Task.detached(priority: .userInitiated) {
            // The full read above approves the baseline. Recheck metadata just before replacing it.
            if !forceOverwrite {
                guard let baseline = confirmed.fingerprint,
                      let metadata = Self.diskMetadata(confirmed.url),
                      Self.matches(baseline, metadata: metadata) else { return DiskWrite.changed }
            }
            let data = Data(text.utf8)
            do {
                try data.write(to: confirmed.url, options: .atomic)
                let mtime = Self.diskMetadata(confirmed.url)?.date
                return DiskWrite.saved(Self.lines(in: text), FileDiskFingerprint.compute(data: data, modificationDate: mtime))
            } catch {
                return DiskWrite.failed
            }
        }.value

        guard documentLoadToken == saveToken, let current = document else { return false }
        switch result {
        case let .saved(lines, fingerprint):
            updateBaseline(current, text: text, lines: lines, fingerprint: fingerprint)
            saveErrorMessage = nil
            onSaved?()
            return true
        case .changed:
            let check = await checkForExternalChanges(forceRead: true)
            if documentLoadToken == saveToken && check != .conflictDetected {
                saveErrorMessage = L10n.string("inspector.save_baseline_unavailable")
            }
            return false
        case .failed:
            saveErrorMessage = L10n.string("inspector.file_save_error")
            return false
        }
    }

    /// Clean local state reloads silently. A draft or marked text stays in the editor.
    @discardableResult
    public func checkForExternalChanges() async -> ExternalFileChangeResult {
        guard isTextDocument else { return .unavailable }
        guard !isSaving else { return .unchanged }
        if let passiveCheck { return await passiveCheck.value }
        let pass = Task { await checkForExternalChanges(forceRead: false) }
        passiveCheck = pass
        let result = await pass.value
        passiveCheck = nil
        return result
    }

    private func checkForExternalChanges(forceRead: Bool) async -> ExternalFileChangeResult {
        guard isTextDocument, let doc = document else { return .unavailable }
        let token = documentLoadToken
        let request = UUID()
        diskCheckRequest = request
        let conflict = externalConflictFingerprint
        let known = forceRead ? nil : (conflict ?? doc.fingerprint)
        let baseline = doc.fingerprint
        let baselineText = doc.text
        let result = await Task.detached(priority: .utility) {
            Self.readDisk(
                doc.url,
                matching: known,
                baselineFingerprint: baseline,
                baselineText: baselineText
            )
        }.value
        guard documentLoadToken == token, diskCheckRequest == request, let current = document else {
            return .unavailable
        }

        switch result {
        case .matches:
            return conflict == nil ? .unchanged : .conflictDetected
        case let .sameContentMetadataUpdated(diskText, lines, fingerprint):
            if fingerprint != baseline || hasExternalConflict {
                updateBaseline(current, text: diskText, lines: lines, fingerprint: fingerprint)
            }
            return .unchanged
        case .image, .nonText, .unavailable:
            externalConflictText = nil
            externalConflictFingerprint = nil
            return .unavailable
        case let .file(diskText, lines, fingerprint):
            if hasUnsavedEdits {
                externalConflictText = diskText
                externalConflictFingerprint = fingerprint
                return .conflictDetected
            }
            updateBaseline(current, text: diskText, lines: lines, fingerprint: fingerprint)
            pendingEditorLineCount = max(1, lines.count)
            draftText = diskText
            saveErrorMessage = nil
            documentLoadToken = UUID()
            return .silentlyReloaded
        }
    }

    public func reloadFromDisk() async {
        guard let doc = document else { return }
        await openFile(at: doc.url, line: doc.highlightedLine, preferredMode: mode)
    }

    @discardableResult
    public func overwriteSave() async -> Bool {
        await saveCurrentDocument(forceOverwrite: true)
    }

    private func updateBaseline(
        _ doc: FileDocumentSnapshot,
        text: String,
        lines: [String],
        fingerprint: FileDiskFingerprint
    ) {
        document = FileDocumentSnapshot(
            url: doc.url,
            displayName: doc.displayName,
            text: text,
            lines: lines,
            language: doc.language,
            highlightedLine: doc.highlightedLine.map { min(max(1, $0), max(1, lines.count)) },
            isMarkdown: doc.isMarkdown,
            isMermaid: doc.isMermaid,
            fingerprint: fingerprint
        )
        externalConflictText = nil
        externalConflictFingerprint = nil
    }

    private enum DiskRead: Sendable {
        case matches
        case sameContentMetadataUpdated(String, [String], FileDiskFingerprint)
        case file(String, [String], FileDiskFingerprint)
        case image(FileImageMetadata, NSImage)
        case nonText(Int64, FileNonTextReason)
        case unavailable
    }

    private enum DiskWrite: Sendable {
        case saved([String], FileDiskFingerprint)
        case changed
        case failed
    }

    private nonisolated static func lines(in text: String) -> [String] {
        text.utf8.split(separator: 0x0A, omittingEmptySubsequences: false).map { line in
            let content = line.last == 0x0D ? line.dropLast() : line[...]
            return String(decoding: content, as: UTF8.self)
        }
    }

    private nonisolated static func diskMetadata(_ url: URL) -> (date: Date, size: Int64)? {
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: url.resolvingSymlinksInPath().path),
              attributes[.type] as? FileAttributeType == .typeRegular,
              let date = attributes[.modificationDate] as? Date,
              let size = attributes[.size] as? NSNumber else { return nil }
        return (date, size.int64Value)
    }

    private nonisolated static func matches(
        _ fingerprint: FileDiskFingerprint,
        metadata: (date: Date, size: Int64)
    ) -> Bool {
        fingerprint.modificationDate == metadata.date && fingerprint.sizeBytes == metadata.size
    }

    private nonisolated static func readDisk(
        _ url: URL,
        loadsImage: Bool = false,
        matching known: FileDiskFingerprint? = nil,
        baselineFingerprint: FileDiskFingerprint? = nil,
        baselineText: String? = nil
    ) -> DiskRead {
        let resolved = url.resolvingSymlinksInPath()
        guard let before = diskMetadata(resolved) else { return .unavailable }
        if let known, matches(known, metadata: before) {
            return .matches
        }
        let limit = loadsImage ? maxImageFileSizeBytes : maxFileSizeBytes
        let tooLarge: FileNonTextReason = loadsImage ? .tooLargeImage : .tooLargeText
        do {
            let handle = try FileHandle(forReadingFrom: resolved)
            defer { try? handle.close() }
            guard before.size <= limit else { return .nonText(before.size, tooLarge) }
            let data = try handle.read(upToCount: Int(limit) + 1) ?? Data()
            guard let after = diskMetadata(resolved) else { return .unavailable }
            guard after.size <= limit, data.count <= limit else {
                return .nonText(max(after.size, Int64(data.count)), tooLarge)
            }
            guard before == after, data.count == after.size else { return .unavailable }
            if loadsImage {
                return decodeImage(data, at: url)
            }
            guard !data.contains(0), let text = String(data: data, encoding: .utf8) else {
                return .nonText(after.size, .binary)
            }
            let computed = FileDiskFingerprint.compute(data: data, modificationDate: after.date)
            if let baselineFingerprint,
               let baselineText,
               computed.contentHash == baselineFingerprint.contentHash,
               text.utf8.elementsEqual(baselineText.utf8) {
                return .sameContentMetadataUpdated(text, lines(in: text), computed)
            }
            return .file(text, lines(in: text), computed)
        } catch {
            return .unavailable
        }
    }

    private nonisolated static func decodeImage(_ data: Data, at url: URL) -> DiskRead {
        let byteSize = Int64(data.count)
        let svg = isSVG(url)
        guard let image = NSImage(data: data), image.isValid else { return .nonText(byteSize, .brokenImage) }

        let dimensions: (width: Int, height: Int)
        if svg {
            let size = image.size
            guard let width = Int(exactly: size.width.rounded(.up)), width > 0,
                  let height = Int(exactly: size.height.rounded(.up)), height > 0 else {
                return .nonText(byteSize, .brokenImage)
            }
            dimensions = (width, height)
        } else {
            guard let pixels = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
                return .nonText(byteSize, .brokenImage)
            }
            let properties = CGImageSourceCreateWithData(data as CFData, nil)
                .flatMap { CGImageSourceCopyPropertiesAtIndex($0, 0, nil) as? [CFString: Any] }
            dimensions = (
                properties?[kCGImagePropertyPixelWidth] as? Int ?? pixels.width,
                properties?[kCGImagePropertyPixelHeight] as? Int ?? pixels.height
            )
        }
        return .image(FileImageMetadata(
            byteSize: byteSize,
            pixelWidth: dimensions.width,
            pixelHeight: dimensions.height,
            formatLabel: url.pathExtension.uppercased(),
            isSVG: svg
        ), image)
    }

    public nonisolated static func isImagePath(_ url: URL) -> Bool {
        imageExtensions.contains(url.pathExtension.lowercased())
    }

    private nonisolated static func isSVG(_ url: URL) -> Bool {
        url.pathExtension.lowercased() == "svg"
    }

    private nonisolated static func svgMode(for url: URL, line: Int?, preferredMode: InspectorViewMode?) -> InspectorViewMode? {
        guard isSVG(url) else { return nil }
        return line != nil || preferredMode == .source ? .source : .preview
    }

    public nonisolated static func formatByteSize(_ byteSize: Int64) -> String {
        let units = ["B", "KB", "MB", "GB"]
        var amount = Double(byteSize)
        var unit = 0
        while amount >= 1024 && unit < units.count - 1 {
            amount /= 1024
            unit += 1
        }
        return "\(amount.formatted(.number.precision(.fractionLength(0...1)))) \(units[unit])"
    }

    public func dismissSaveError() {
        saveErrorMessage = nil
    }

    private func clearDocumentState() {
        documentOpenRequest = UUID()
        documentLoadToken = UUID()
        isComposingText = false
        document = nil
        previewImage = nil
        draftText = ""
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        pendingUnsavedAction = nil
    }

    @discardableResult
    public func openCurrentExternally(
        externalEditor: [String]?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory()
    ) -> Bool {
        guard let url = document?.url else { return false }
        if !isTextDocument, errorMessage == nil { return NSWorkspace.shared.open(url) }
        return openEntryExternally(at: url, externalEditor: externalEditor, pathEnv: pathEnv, homeDir: homeDir)
    }

    @discardableResult
    public func openEntryExternally(
        at url: URL,
        externalEditor: [String]?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory()
    ) -> Bool {
        guard let command = externalEditor else { return NSWorkspace.shared.open(url) }
        return Self.launchExternalEditor(at: url, command: command, pathEnv: pathEnv, homeDir: homeDir)
    }

    /// Probes the configured external editor executable and spawns the process off `@MainActor`.
    @discardableResult
    public func openEntryExternallyAsync(
        at url: URL,
        externalEditor: [String]?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory()
    ) async -> Bool {
        guard let command = externalEditor else { return NSWorkspace.shared.open(url) }
        return await Task.detached(priority: .userInitiated) {
            Self.launchExternalEditor(at: url, command: command, pathEnv: pathEnv, homeDir: homeDir)
        }.value
    }

    @discardableResult
    public func openCurrentExternallyAsync(
        externalEditor: [String]?,
        pathEnv: String? = nil,
        homeDir: String = NSHomeDirectory()
    ) async -> Bool {
        guard let url = document?.url else { return false }
        if !isTextDocument, errorMessage == nil { return NSWorkspace.shared.open(url) }
        return await openEntryExternallyAsync(at: url, externalEditor: externalEditor, pathEnv: pathEnv, homeDir: homeDir)
    }

    public nonisolated static func launchExternalEditor(
        at url: URL,
        command: [String],
        pathEnv: String?,
        homeDir: String
    ) -> Bool {
        guard let program = command.first, !program.isEmpty else { return false }

        var environment = ProcessInfo.processInfo.environment
        let path = effectiveAgentPath(loginPath: pathEnv, currentPath: environment["PATH"], homeDir: homeDir)
        let expanded = LaunchOptions.expandTilde(program, homeDir: homeDir)
        let executable = expanded.contains("/") ? LaunchOptions.absolutePath(expanded, homeDir: homeDir) : expanded
        guard let resolved = probeCommandExecutable(command: executable, pathEnv: path).resolvedPath else { return false }
        environment["PATH"] = path
        let process = Process()
        process.executableURL = URL(fileURLWithPath: resolved)
        process.arguments = Array(command.dropFirst()) + [url.path]
        process.environment = environment
        do {
            try process.run()
            return true
        } catch {
            return false
        }
    }

    public func reloadDirectoryEntriesAsync() async {
        if isRemotePeer {
            await loadRemoteDirectoryAsync(relPath: ".")
            return
        }
        directoryRefreshGeneration &+= 1
        let generation = directoryRefreshGeneration
        directoryRefreshTask?.cancel()
        directoryRefreshTask = nil
        guard let dir = currentDirectoryURL else {
            entries = []
            treeReloadToken += 1
            return
        }
        let targetPath = dir.standardizedFileURL.path
        let task = Task { @MainActor [weak self] in
            let loaded = await Task.detached(priority: .utility) {
                Self.listDirectoryEntries(at: dir)
            }.value
            guard let self,
                  !Task.isCancelled,
                  self.directoryRefreshGeneration == generation,
                  self.currentDirectoryURL?.standardizedFileURL.path == targetPath else { return }
            self.entries = loaded
            self.treeReloadToken += 1
            self.directoryRefreshTask = nil
        }
        directoryRefreshTask = task
        await task.value
    }

    public nonisolated static func listDirectoryEntries(at dir: URL) -> [FileDirectoryEntry] {
        let fm = FileManager.default
        guard let items = try? fm.contentsOfDirectory(
            at: dir,
            includingPropertiesForKeys: [.isDirectoryKey, .fileSizeKey, .isSymbolicLinkKey],
            options: [.skipsPackageDescendants]
        ) else {
            return []
        }
        var result: [FileDirectoryEntry] = []
        result.reserveCapacity(items.count)
        for item in items {
            let name = item.lastPathComponent
            if skippedDirectoryNames.contains(name) {
                continue
            }
            let values = try? item.resourceValues(forKeys: [.isDirectoryKey, .fileSizeKey, .isSymbolicLinkKey])
            var isDir = values?.isDirectory == true
            if !isDir && values?.isSymbolicLink == true {
                var targetIsDir: ObjCBool = false
                if fm.fileExists(atPath: item.path, isDirectory: &targetIsDir) {
                    isDir = targetIsDir.boolValue
                }
            }
            let size = Int64(values?.fileSize ?? 0)
            result.append(FileDirectoryEntry(url: item.standardizedFileURL, name: name, isDirectory: isDir, sizeBytes: size))
        }
        result.sort { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory {
                return lhs.isDirectory
            }
            let order = lhs.name.localizedCaseInsensitiveCompare(rhs.name)
            if order != .orderedSame {
                return order == .orderedAscending
            }
            return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
        }
        return result
    }

    public func reloadDirectoryEntries() {
        if isRemotePeer {
            Task { @MainActor [weak self] in
                await self?.loadRemoteDirectoryAsync(relPath: ".")
            }
            return
        }
        guard let dir = currentDirectoryURL else {
            entries = []
            treeReloadToken += 1
            return
        }
        entries = Self.listDirectoryEntries(at: dir)
        treeReloadToken += 1
    }

    public nonisolated static func syntaxLanguage(forExtension ext: String) -> String? {
        switch ext.lowercased() {
        case "rs": return "rust"
        case "swift": return "swift"
        case "py": return "python"
        case "js", "mjs", "cjs", "jsx": return "javascript"
        case "ts", "tsx": return "typescript"
        case "json", "jsonl", "jsonc": return "json"
        case "toml": return "toml"
        case "yaml", "yml": return "yaml"
        case "sh", "bash", "zsh": return "bash"
        case "md", "markdown": return "markdown"
        case "mmd", "mermaid": return "mermaid"
        case "sql": return "sql"
        case "nix": return "nix"
        case "c", "h": return "c"
        case "cpp", "cc", "cxx", "hpp": return "cpp"
        case "go": return "go"
        case "html", "htm", "xml", "svg": return "html"
        case "css", "scss": return "css"
        default: return nil
        }
    }
}
