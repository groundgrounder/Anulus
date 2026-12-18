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
}

/// Extension slot for rich Core Text / Core Graphics reading preview (completed in the next milestone).
public struct FileDocumentSnapshot: Equatable, Sendable {
    public let url: URL
    public let displayName: String
    public let text: String
    public let lines: [String]
    public let language: String?
    public let highlightedLine: Int?
    public let isMarkdown: Bool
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
    public var errorMessage: String?
    public var scrollRequestCounter: Int = 0

    public init() {}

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

    public func browseWorkspace(path: String, displayName: String, switchToFiles: Bool = true) {
        let url = URL(fileURLWithPath: path, isDirectory: true).standardizedFileURL
        rootURL = url
        rootDisplayName = displayName
        currentDirectoryURL = url
        errorMessage = nil
        if switchToFiles {
            mode = .files
            document = nil
        }
        reloadDirectoryEntries()
    }

    public func navigateBack() {
        if mode != .files {
            mode = .files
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
            errorMessage = nil
            reloadDirectoryEntries()
        } else {
            openFile(at: entry.url, line: nil, preferredMode: nil)
        }
    }

    public func togglePreviewAndSource() {
        guard document != nil else { return }
        mode = (mode == .source) ? .preview : .source
    }

    /// Resolves a clicked path or URI via `AnulusCore.resolveLinkTarget` and opens local files in the inspector.
    @discardableResult
    public func openLink(
        destination: String,
        baseDir: String?,
        homeDir: String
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
                rootURL = url
                rootDisplayName = url.lastPathComponent
                currentDirectoryURL = url
                mode = .files
                reloadDirectoryEntries()
                return true
            }
            let targetLine = line.map { Int($0) }
            let preferred: InspectorViewMode? = targetLine != nil ? .source : nil
            openFile(at: url, line: targetLine, preferredMode: preferred)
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
        let isMarkdown = ext == "md" || ext == "markdown" || ext == "mmd" || ext == "mermaid"
        let displayName = stdURL.lastPathComponent

        do {
            let attrs = try fm.attributesOfItem(atPath: stdURL.path)
            let size = (attrs[.size] as? NSNumber)?.int64Value ?? 0
            if size > Self.maxFileSizeBytes {
                document = FileDocumentSnapshot(
                    url: stdURL,
                    displayName: displayName,
                    text: "",
                    lines: [],
                    language: Self.syntaxLanguage(forExtension: ext),
                    highlightedLine: nil,
                    isMarkdown: isMarkdown
                )
                errorMessage = L10n.string("inspector.file_too_large")
                mode = preferredMode ?? (isMarkdown ? .preview : .source)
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
                    isMarkdown: false
                )
                errorMessage = L10n.string("inspector.file_read_error")
                mode = .source
                return
            }
            let lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            let clampedLine: Int? = line.flatMap { value in
                guard !lines.isEmpty else { return nil }
                return min(max(1, value), lines.count)
            }
            document = FileDocumentSnapshot(
                url: stdURL,
                displayName: displayName,
                text: text,
                lines: lines,
                language: Self.syntaxLanguage(forExtension: ext),
                highlightedLine: clampedLine,
                isMarkdown: isMarkdown
            )
            errorMessage = nil
            mode = preferredMode ?? (isMarkdown ? .preview : .source)
            scrollRequestCounter += 1
        } catch {
            document = FileDocumentSnapshot(
                url: stdURL,
                displayName: displayName,
                text: "",
                lines: [],
                language: nil,
                highlightedLine: nil,
                isMarkdown: isMarkdown
            )
            errorMessage = L10n.string("inspector.file_read_error")
            mode = preferredMode ?? .source
        }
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
        case "js", "mjs", "cjs": return "javascript"
        case "ts", "tsx": return "typescript"
        case "json", "jsonl": return "json"
        case "toml": return "toml"
        case "yaml", "yml": return "yaml"
        case "sh", "bash", "zsh": return "bash"
        case "md", "markdown": return "markdown"
        case "c", "h": return "c"
        case "cpp", "cc", "hpp": return "cpp"
        case "go": return "go"
        case "html", "htm", "xml": return "html"
        case "css": return "css"
        default: return nil
        }
    }
}
