import AnulusCore
import AppKit
import Foundation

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
    case openEntry(FileDirectoryEntry)
    case openFile(url: URL, line: Int?, preferredMode: InspectorViewMode?)
    case browseWorkspace(path: String, displayName: String, switchToFiles: Bool)
}

/// Snapshot of an inspected file with baseline disk fingerprint for external-change detection.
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

    public init(
        url: URL,
        displayName: String,
        text: String,
        lines: [String],
        language: String?,
        highlightedLine: Int?,
        isMarkdown: Bool,
        isMermaid: Bool = false,
        fingerprint: FileDiskFingerprint? = nil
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
    }
}

@Observable
@MainActor
public final class FileInspectorStore {
    public nonisolated static let maxFileSizeBytes: Int64 = 2 * 1024 * 1024
    public nonisolated static let skippedDirectoryNames: Set<String> = [".git", ".DS_Store", "target", ".build"]

    public var mode: InspectorViewMode = .files
    public var rootURL: URL?
    public var rootDisplayName: String = ""
    public var currentDirectoryURL: URL?
    public var entries: [FileDirectoryEntry] = []
    public var expandedDirectoryPaths: Set<String> = []
    public var treeReloadToken: Int = 0
    public var document: FileDocumentSnapshot?
    public var draftText: String = ""
    public var isComposingText = false
    private var isSaving = false
    private var documentOpenRequest = UUID()
    private var diskCheckRequest = UUID()
    private var passiveCheck: Task<ExternalFileChangeResult, Never>?
    public var errorMessage: String?
    public var saveErrorMessage: String?
    public var externalConflictText: String?
    public var externalConflictFingerprint: FileDiskFingerprint?
    public var pendingUnsavedAction: PendingInspectorAction?
    public var scrollRequestCounter: Int = 0
    public var documentLoadToken: UUID = UUID()
    public var onSaved: (() -> Void)?

    public init() {}

    public var isEditableDocument: Bool {
        document != nil && errorMessage == nil
    }

    public var isDirty: Bool {
        guard let document, errorMessage == nil else { return false }
        return !draftText.utf8.elementsEqual(document.text.utf8)
    }

    public var hasUnsavedEdits: Bool { isDirty || isComposingText }

    public var hasExternalConflict: Bool {
        externalConflictText != nil
    }

    public var canSave: Bool {
        isEditableDocument && !isSaving && !isComposingText && (isDirty || hasExternalConflict)
    }

    public var draftLineCount: Int {
        draftText.utf8.reduce(1) { count, byte in count + (byte == 0x0A ? 1 : 0) }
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

    public func requestOpenEntry(_ entry: FileDirectoryEntry) async {
        if hasUnsavedEdits {
            pendingUnsavedAction = .openEntry(entry)
            return
        }
        await openEntry(entry)
    }

    public func requestOpenFile(at url: URL, line: Int?, preferredMode: InspectorViewMode?) async {
        let stdURL = url.standardizedFileURL
        if let current = document, current.url.standardizedFileURL == stdURL, errorMessage == nil {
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
                mode = preferredMode ?? .source
                scrollRequestCounter += 1
            } else if let preferredMode {
                mode = preferredMode
            }
            _ = await checkForExternalChanges()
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
        case let .openEntry(entry):
            await openEntry(entry)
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
        let normalized = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL.path
        if expanded {
            expandedDirectoryPaths.insert(normalized)
        } else {
            expandedDirectoryPaths.remove(normalized)
        }
    }

    public func expandDirectoryForShowcase(_ url: URL) {
        setDirectoryExpanded(url.path, expanded: true)
        treeReloadToken += 1
    }

    public func relativePath(for url: URL) -> String {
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
            errorMessage = nil
            reloadDirectoryEntries()
            return
        }
        documentOpenRequest = UUID()
        guard let current = currentDirectoryURL, let root = rootURL else { return }
        let stdCurrent = current.standardizedFileURL
        let stdRoot = root.standardizedFileURL
        guard stdCurrent.path != stdRoot.path else { return }
        let parent = stdCurrent.deletingLastPathComponent()
        currentDirectoryURL = parent.path.hasPrefix(stdRoot.path) ? parent : stdRoot
        reloadDirectoryEntries()
    }

    public func openEntry(_ entry: FileDirectoryEntry) async {
        if entry.isDirectory {
            currentDirectoryURL = entry.url
            mode = .files
            clearDocumentState()
            errorMessage = nil
            reloadDirectoryEntries()
        } else {
            await openFile(at: entry.url, line: nil, preferredMode: nil)
        }
    }

    public func togglePreviewAndSource() async {
        guard document != nil else { return }
        let url = document?.url
        let next: InspectorViewMode = mode == .source ? .preview : .source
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
        let stdURL = url.standardizedFileURL
        let request = UUID()
        documentOpenRequest = request
        let previousDraft = draftText
        let wasComposing = isComposingText
        let result = await Task.detached(priority: .userInitiated) { Self.readDisk(stdURL) }.value
        guard documentOpenRequest == request else { return }
        if !draftText.utf8.elementsEqual(previousDraft.utf8) || (isComposingText && !wasComposing) {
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
        let text: String
        let lines: [String]
        let fingerprint: FileDiskFingerprint?
        switch result {
        case let .file(loaded, loadedLines, loadedFingerprint):
            (text, lines, fingerprint) = (loaded, loadedLines, loadedFingerprint)
            errorMessage = nil
        case .tooLarge:
            (text, lines, fingerprint) = ("", [], nil)
            errorMessage = L10n.string("inspector.file_too_large")
        case .unavailable, .matches:
            (text, lines, fingerprint) = ("", [], nil)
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
            fingerprint: fingerprint
        )
        draftText = text
        isComposingText = false
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        mode = preferredMode ?? (isMarkdown && errorMessage == nil ? .preview : .source)
        documentLoadToken = UUID()
        scrollRequestCounter += 1
    }

    // MARK: - Atomic Save & External Modification Conflict Detection

    @discardableResult
    public func saveCurrentDocument(forceOverwrite: Bool = false) async -> Bool {
        guard let doc = document, errorMessage == nil, !isSaving, !isComposingText else { return false }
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
        guard !isSaving else { return .unchanged }
        if let passiveCheck { return await passiveCheck.value }
        let pass = Task { await checkForExternalChanges(forceRead: false) }
        passiveCheck = pass
        let result = await pass.value
        passiveCheck = nil
        return result
    }

    private func checkForExternalChanges(forceRead: Bool) async -> ExternalFileChangeResult {
        guard let doc = document, errorMessage == nil else { return .unavailable }
        let token = documentLoadToken
        let request = UUID()
        diskCheckRequest = request
        let conflict = externalConflictFingerprint
        let known = forceRead ? nil : (conflict ?? doc.fingerprint)
        let result = await Task.detached(priority: .utility) { Self.readDisk(doc.url, matching: known) }.value
        guard documentLoadToken == token, diskCheckRequest == request, let current = document else {
            return .unavailable
        }

        switch result {
        case .matches:
            return conflict == nil ? .unchanged : .conflictDetected
        case .tooLarge, .unavailable:
            externalConflictText = nil
            externalConflictFingerprint = nil
            return .unavailable
        case let .file(diskText, lines, fingerprint):
            if let baseline = doc.fingerprint,
               fingerprint.contentHash == baseline.contentHash,
               diskText.utf8.elementsEqual(doc.text.utf8) {
                if fingerprint != baseline || hasExternalConflict {
                    updateBaseline(current, text: diskText, lines: lines, fingerprint: fingerprint)
                }
                return .unchanged
            }
            if hasUnsavedEdits {
                externalConflictText = diskText
                externalConflictFingerprint = fingerprint
                return .conflictDetected
            }
            updateBaseline(current, text: diskText, lines: lines, fingerprint: fingerprint)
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
        case file(String, [String], FileDiskFingerprint)
        case tooLarge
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

    private nonisolated static func readDisk(_ url: URL, matching known: FileDiskFingerprint? = nil) -> DiskRead {
        let resolved = url.resolvingSymlinksInPath()
        guard let before = diskMetadata(resolved) else { return .unavailable }
        guard before.size <= maxFileSizeBytes else { return .tooLarge }
        if let known, matches(known, metadata: before) {
            return .matches
        }
        do {
            let handle = try FileHandle(forReadingFrom: resolved)
            defer { try? handle.close() }
            let data = try handle.read(upToCount: Int(maxFileSizeBytes) + 1) ?? Data()
            guard data.count <= maxFileSizeBytes else { return .tooLarge }
            guard let after = diskMetadata(resolved), before == after,
                  data.count == after.size,
                  let text = String(data: data, encoding: .utf8) else { return .unavailable }
            return .file(text, lines(in: text), FileDiskFingerprint.compute(data: data, modificationDate: after.date))
        } catch {
            return .unavailable
        }
    }

    public func dismissSaveError() {
        saveErrorMessage = nil
    }

    private func clearDocumentState() {
        documentOpenRequest = UUID()
        documentLoadToken = UUID()
        isComposingText = false
        document = nil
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
