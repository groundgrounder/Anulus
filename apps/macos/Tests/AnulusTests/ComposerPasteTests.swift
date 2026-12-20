import AppKit
import Foundation
import Testing
@testable import AnulusUI

@MainActor
@Suite("Composer paste")
struct ComposerPasteTests {
    @Test("Finder paths take precedence over clipboard text and share drag quoting")
    func finderPaths() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let first = URL(fileURLWithPath: "/tmp/first document.txt")
        let second = URL(fileURLWithPath: "/tmp/second.txt")
        #expect(board.writeObjects([first as NSURL, second as NSURL]))
        let paths = "\"/tmp/first document.txt\" /tmp/second.txt"
        #expect(ComposerPasteboard.filePaths(board) == paths)
        #expect(ComposerPasteboard.read(board, temporaryDirectory: FileManager.default.temporaryDirectory) == .paths(paths))

        board.clearContents()
        let item = NSPasteboardItem()
        item.setString(first.absoluteString, forType: .fileURL)
        item.setString("first document.txt", forType: .string)
        #expect(board.writeObjects([item]))
        let view = ComposerNSTextView(frame: .zero)
        view.string = "See"
        view.setSelectedRange(NSRange(location: 3, length: 0))
        #expect(view.insertPaste(from: board, temporaryDirectory: FileManager.default.temporaryDirectory))
        #expect(view.string == "See \"/tmp/first document.txt\"")
    }

    @Test("PNG and TIFF screenshots become private PNG files")
    func imagePaste() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "anulus-paste-\(UUID())")
        defer { try? FileManager.default.removeItem(at: root) }
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let bitmap = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: 2, pixelsHigh: 3, bitsPerSample: 8,
            samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
        ))
        bitmap.bitmapData?[0] = 255
        bitmap.bitmapData?[3] = 255
        for (type, format) in [(NSPasteboard.PasteboardType.png, NSBitmapImageRep.FileType.png), (.tiff, .tiff)] {
            board.clearContents()
            let data = try #require(bitmap.representation(using: format, properties: [:]))
            #expect(board.setData(data, forType: type))
            let view = ComposerNSTextView(frame: .zero)
            #expect(view.insertPaste(from: board, temporaryDirectory: root))
            let url = URL(fileURLWithPath: view.string)
            #expect(url.deletingLastPathComponent().lastPathComponent == "anulus-pasted-images")
            #expect(url.lastPathComponent.hasPrefix("pasted-"))
            #expect(url.pathExtension == "png")
            let saved = try Data(contentsOf: url)
            #expect(Array(saved.prefix(8)) == [137, 80, 78, 71, 13, 10, 26, 10])
            let actual = try #require(NSBitmapImageRep(data: saved))
            #expect(actual.pixelsWide == 2 && actual.pixelsHigh == 3)
            let attributes = try FileManager.default.attributesOfItem(atPath: url.path)
            #expect(attributes[.posixPermissions] as? Int == 0o600)
        }
    }

    @Test("Clipboard plain text wins over images and rich text")
    func plainTextPaste() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let rich = NSAttributedString(string: "plain prompt", attributes: [.font: NSFont.boldSystemFont(ofSize: 24)])
        let rtf = try rich.data(
            from: NSRange(location: 0, length: rich.length), documentAttributes: [.documentType: NSAttributedString.DocumentType.rtf]
        )
        let boardItem = NSPasteboardItem()
        boardItem.setString(rich.string, forType: .string)
        boardItem.setData(rtf, forType: .rtf)
        boardItem.setData(Data(), forType: .png)
        #expect(board.writeObjects([boardItem]))
        let view = ComposerNSTextView(frame: .zero)
        view.font = NSFont.systemFont(ofSize: 12)
        #expect(view.insertPaste(from: board, temporaryDirectory: FileManager.default.temporaryDirectory))
        #expect(view.string == rich.string)
        let pastedFont = view.attributedString().attribute(.font, at: 0, effectiveRange: nil) as? NSFont
        #expect(pastedFont?.pointSize == 12)

        board.clearContents()
        #expect(board.setData(rtf, forType: .rtf))
        let richOnly = ComposerNSTextView(frame: .zero)
        #expect(richOnly.insertPaste(from: board, temporaryDirectory: FileManager.default.temporaryDirectory))
        #expect(richOnly.string == rich.string)
    }
}
