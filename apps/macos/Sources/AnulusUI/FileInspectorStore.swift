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
    public static let maxFileSizeBytes: Int64 = 2 * 1024 * 1024

    public var mode: InspectorViewMode = .files
    public var rootURL: URL?
    public var rootDisplayName: String = ""
    public var currentDirectoryURL: URL?
    public var entries: [FileDirectoryEntry] = []
    public var document: FileDocumentSnapshot?
    public var draftText: String = ""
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
        return draftText != document.text
    }

    public var hasExternalConflict: Bool {
        externalConflictText != nil
    }

    public var canSave: Bool {
        isEditableDocument && (isDirty || hasExternalConflict)
    }

    public var draftLineCount: Int {
        guard !draftText.isEmpty else { return 1 }
        return draftText.split(separator: "\n", omittingEmptySubsequences: false).count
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
        if mode != .files && isDirty {
            pendingUnsavedAction = .navigateBack
            return
        }
        navigateBack()
    }

    public func requestOpenEntry(_ entry: FileDirectoryEntry) {
        if !entry.isDirectory, isDirty, document?.url.standardizedFileURL != entry.url.standardizedFileURL {
            pendingUnsavedAction = .openEntry(entry)
            return
        }
        openEntry(entry)
    }

    public func requestOpenFile(at url: URL, line: Int?, preferredMode: InspectorViewMode?) {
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
            _ = checkForExternalChanges()
            return
        }
        if isDirty {
            pendingUnsavedAction = .openFile(url: stdURL, line: line, preferredMode: preferredMode)
            return
        }
        openFile(at: stdURL, line: line, preferredMode: preferredMode)
    }

    public func requestBrowseWorkspace(path: String, displayName: String, switchToFiles: Bool = true) {
        if switchToFiles && isDirty {
            pendingUnsavedAction = .browseWorkspace(path: path, displayName: displayName, switchToFiles: switchToFiles)
            return
        }
        browseWorkspace(path: path, displayName: displayName, switchToFiles: switchToFiles)
    }

    public func resolvePendingAction(saveFirst: Bool) {
        guard let action = pendingUnsavedAction else { return }
        if saveFirst {
            guard saveCurrentDocument(forceOverwrite: false) else {
                // Save was blocked (e.g. disk conflict or I/O error): keep current document open.
                pendingUnsavedAction = nil
                return
            }
        }
        pendingUnsavedAction = nil
        switch action {
        case .navigateBack:
            navigateBack()
        case let .openEntry(entry):
            openEntry(entry)
        case let .openFile(url, line, preferredMode):
            openFile(at: url, line: line, preferredMode: preferredMode)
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
        rootURL = url
        rootDisplayName = displayName
        currentDirectoryURL = url
        errorMessage = nil
        if switchToFiles {
            mode = .files
            clearDocumentState()
        }
        reloadDirectoryEntries()
    }

    public func navigateBack() {
        if mode != .files {
            mode = .files
            clearDocumentState()
            errorMessage = nil
            reloadDirectoryEntries()
            return
        }
        guard let current = currentDirectoryURL, let root = rootURL else { return }
        let stdCurrent = current.standardizedFileURL
        let stdRoot = root.standardizedFileURL
        guard stdCurrent.path != stdRoot.path else { return }
        let parent = stdCurrent.deletingLastPathComponent()
        currentDirectoryURL = parent.path.hasPrefix(stdRoot.path) ? parent : stdRoot
        reloadDirectoryEntries()
    }

    public func openEntry(_ entry: FileDirectoryEntry) {
        if entry.isDirectory {
            currentDirectoryURL = entry.url
            mode = .files
            clearDocumentState()
            errorMessage = nil
            reloadDirectoryEntries()
        } else {
            openFile(at: entry.url, line: nil, preferredMode: nil)
        }
    }

    public func togglePreviewAndSource() {
        guard document != nil else { return }
        _ = checkForExternalChanges()
        mode = (mode == .source) ? .preview : .source
    }

    /// Resolves a clicked path or URI via `AnulusCore.resolveLinkTarget` and opens local files in the inspector.
    @discardableResult
    public func openLink(
        destination: String,
        baseDir: String?,
        homeDir: String,
        respectUnsavedGuard: Bool = false
    ) -> Bool {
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
                requestOpenFile(at: url, line: targetLine, preferredMode: preferred)
            } else {
                openFile(at: url, line: targetLine, preferredMode: preferred)
            }
            return true
        }
    }

    public func openFile(
        at url: URL,
        line: Int?,
        preferredMode: InspectorViewMode?
    ) {
        let stdURL = url.standardizedFileURL
        let fm = FileManager.default
        if rootURL == nil {
            rootURL = stdURL.deletingLastPathComponent()
            rootDisplayName = stdURL.deletingLastPathComponent().lastPathComponent
            currentDirectoryURL = rootURL
        }
        let ext = stdURL.pathExtension.lowercased()
        let isMermaid = ext == "mmd" || ext == "mermaid"
        let isMarkdown = ext == "md" || ext == "markdown" || isMermaid
        let displayName = stdURL.lastPathComponent

        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil

        do {
            let attrs = try fm.attributesOfItem(atPath: stdURL.path)
            let size = (attrs[.size] as? NSNumber)?.int64Value ?? 0
            let mtime = attrs[.modificationDate] as? Date
            if size > Self.maxFileSizeBytes {
                document = FileDocumentSnapshot(
                    url: stdURL,
                    displayName: displayName,
                    text: "",
                    lines: [],
                    language: Self.syntaxLanguage(forExtension: ext),
                    highlightedLine: nil,
                    isMarkdown: isMarkdown,
                    isMermaid: isMermaid,
                    fingerprint: nil
                )
                draftText = ""
                errorMessage = L10n.string("inspector.file_too_large")
                mode = preferredMode ?? (isMarkdown ? .preview : .source)
                documentLoadToken = UUID()
                return
            }
            let data = try Data(contentsOf: stdURL)
            guard let text = String(data: data, encoding: .utf8) else {
                document = FileDocumentSnapshot(
                    url: stdURL,
                    displayName: displayName,
                    text: "",
                    lines: [],
                    language: nil,
                    highlightedLine: nil,
                    isMarkdown: false,
                    isMermaid: false,
                    fingerprint: nil
                )
                draftText = ""
                errorMessage = L10n.string("inspector.file_read_error")
                mode = .source
                documentLoadToken = UUID()
                return
            }
            let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            let clampedLine: Int? = line.flatMap { value in
                guard !lines.isEmpty else { return nil }
                return min(max(1, value), lines.count)
            }
            let fingerprint = FileDiskFingerprint.compute(data: data, modificationDate: mtime)
            document = FileDocumentSnapshot(
                url: stdURL,
                displayName: displayName,
                text: text,
                lines: lines,
                language: Self.syntaxLanguage(forExtension: ext),
                highlightedLine: clampedLine,
                isMarkdown: isMarkdown,
                isMermaid: isMermaid,
                fingerprint: fingerprint
            )
            draftText = text
            errorMessage = nil
            mode = preferredMode ?? (isMarkdown ? .preview : .source)
            documentLoadToken = UUID()
            scrollRequestCounter += 1
        } catch {
            document = FileDocumentSnapshot(
                url: stdURL,
                displayName: displayName,
                text: "",
                lines: [],
                language: nil,
                highlightedLine: nil,
                isMarkdown: isMarkdown,
                isMermaid: isMermaid,
                fingerprint: nil
            )
            draftText = ""
            errorMessage = L10n.string("inspector.file_read_error")
            mode = preferredMode ?? .source
            documentLoadToken = UUID()
        }
    }

    // MARK: - Atomic Save & External Modification Conflict Detection

    /// Atomically saves `draftText` to disk, updating the disk fingerprint and preview snapshot.
    /// When `forceOverwrite` is `false`, detects external disk changes first and surfaces an inline conflict banner.
    @discardableResult
    public func saveCurrentDocument(forceOverwrite: Bool = false) -> Bool {
        guard let doc = document, errorMessage == nil else { return false }
        if !forceOverwrite {
            let check = checkForExternalChanges()
            if check == .conflictDetected {
                return false
            }
        }
        let data = Data(draftText.utf8)
        do {
            try data.write(to: doc.url, options: .atomic)
            let attrs = try? FileManager.default.attributesOfItem(atPath: doc.url.path)
            let mtime = attrs?[.modificationDate] as? Date
            let newFingerprint = FileDiskFingerprint.compute(data: data, modificationDate: mtime)
            let lines = draftText.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            let clampedLine = doc.highlightedLine.map { min(max(1, $0), max(1, lines.count)) }
            document = FileDocumentSnapshot(
                url: doc.url,
                displayName: doc.displayName,
                text: draftText,
                lines: lines,
                language: doc.language,
                highlightedLine: clampedLine,
                isMarkdown: doc.isMarkdown,
                isMermaid: doc.isMermaid,
                fingerprint: newFingerprint
            )
            externalConflictText = nil
            externalConflictFingerprint = nil
            saveErrorMessage = nil
            onSaved?()
            return true
        } catch {
            saveErrorMessage = L10n.string("inspector.file_save_error")
            return false
        }
    }

    /// Compares on-disk fingerprint against the loaded baseline.
    /// Clean local state reloads silently; dirty local state surfaces a non-destructive conflict banner.
    @discardableResult
    public func checkForExternalChanges() -> ExternalFileChangeResult {
        guard let doc = document, errorMessage == nil else { return .unavailable }
        let fm = FileManager.default
        guard let attrs = try? fm.attributesOfItem(atPath: doc.url.path) else {
            return .unavailable
        }
        let size = (attrs[.size] as? NSNumber)?.int64Value ?? 0
        let mtime = attrs[.modificationDate] as? Date
        if size > Self.maxFileSizeBytes {
            return .unavailable
        }
        // Fast-path: identical mtime and size with an established fingerprint.
        if let baseline = doc.fingerprint,
           let mtime, let baseMtime = baseline.modificationDate,
           abs(mtime.timeIntervalSince(baseMtime)) < 0.0001,
           size == baseline.sizeBytes,
           !hasExternalConflict {
            return .unchanged
        }
        guard let data = try? Data(contentsOf: doc.url),
              let diskText = String(data: data, encoding: .utf8) else {
            return .unavailable
        }
        let diskFingerprint = FileDiskFingerprint.compute(data: data, modificationDate: mtime)
        if let baseline = doc.fingerprint,
           diskFingerprint.contentHash == baseline.contentHash,
           diskText == doc.text {
            externalConflictText = nil
            externalConflictFingerprint = nil
            return .unchanged
        }

        if isDirty {
            externalConflictText = diskText
            externalConflictFingerprint = diskFingerprint
            return .conflictDetected
        }

        let lines = diskText.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        let clampedLine = doc.highlightedLine.map { min(max(1, $0), max(1, lines.count)) }
        document = FileDocumentSnapshot(
            url: doc.url,
            displayName: doc.displayName,
            text: diskText,
            lines: lines,
            language: doc.language,
            highlightedLine: clampedLine,
            isMarkdown: doc.isMarkdown,
            isMermaid: doc.isMermaid,
            fingerprint: diskFingerprint
        )
        draftText = diskText
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        return .silentlyReloaded
    }

    /// Discards local unsaved edits and reloads the latest disk version cleanly.
    public func reloadFromDisk() {
        guard let doc = document else { return }
        let keepMode = mode
        let keepLine = doc.highlightedLine
        openFile(at: doc.url, line: keepLine, preferredMode: keepMode)
    }

    /// Forces saving local edits over the externally modified disk version.
    @discardableResult
    public func overwriteSave() -> Bool {
        saveCurrentDocument(forceOverwrite: true)
    }

    public func dismissSaveError() {
        saveErrorMessage = nil
    }

    private func clearDocumentState() {
        document = nil
        draftText = ""
        externalConflictText = nil
        externalConflictFingerprint = nil
        saveErrorMessage = nil
        pendingUnsavedAction = nil
    }

    @discardableResult
    public func openCurrentExternally(externalEditor: [String]?) -> Bool {
        guard let url = document?.url else { return false }
        if let command = externalEditor, let program = command.first, !program.isEmpty {
            let process = Process()
            if program.hasPrefix("/") {
                process.executableURL = URL(fileURLWithPath: program)
                process.arguments = Array(command.dropFirst()) + [url.path]
            } else {
                process.executableURL = URL(fileURLWithPath: "/usr/bin/env")
                process.arguments = command + [url.path]
            }
            do {
                try process.run()
                return true
            } catch {
                return false
            }
        }
        return NSWorkspace.shared.open(url)
    }

    public func reloadDirectoryEntries() {
        guard let dir = currentDirectoryURL else {
            entries = []
            return
        }
        let fm = FileManager.default
        guard let items = try? fm.contentsOfDirectory(
            at: dir,
            includingPropertiesForKeys: [.isDirectoryKey, .fileSizeKey],
            options: [.skipsPackageDescendants]
        ) else {
            entries = []
            return
        }
        var result: [FileDirectoryEntry] = []
        for item in items {
            let name = item.lastPathComponent
            if name == ".git" || name == ".DS_Store" || name == "target" || name == ".build" {
                continue
            }
            let values = try? item.resourceValues(forKeys: [.isDirectoryKey, .fileSizeKey])
            let isDir = values?.isDirectory == true
            let size = Int64(values?.fileSize ?? 0)
            result.append(FileDirectoryEntry(url: item, name: name, isDirectory: isDir, sizeBytes: size))
        }
        result.sort { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory {
                return lhs.isDirectory
            }
            return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
        }
        entries = result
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
