import AppKit
import Testing
@testable import KenFutRemoteMac

struct MacClipboardSyncTests {
    @Test
    func restartingPollingUsesTheCurrentClipboardAsBaseline() async {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let sync = MacClipboardSyncController(pasteboardName: pasteboard.name)
        await sync.beginPolling()

        pasteboard.clearContents()
        #expect(pasteboard.setString("copied while disabled", forType: .string))
        await sync.beginPolling()
        #expect(await sync.pollLocalText() == nil)

        pasteboard.clearContents()
        #expect(pasteboard.setString("copied after enabling", forType: .string))
        #expect(await sync.pollLocalText() == "copied after enabling")
    }

    @Test
    func remoteWritesAreNotEchoedAndLocalCopiesAreSentOnce() async {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let sync = MacClipboardSyncController(pasteboardName: pasteboard.name)
        await sync.beginPolling()

        await sync.applyRemoteText("远端文本")
        #expect(pasteboard.string(forType: .string) == "远端文本")
        #expect(await sync.pollLocalText() == nil)

        pasteboard.clearContents()
        #expect(pasteboard.setString("本地文本", forType: .string))
        #expect(await sync.pollLocalText() == "本地文本")
        #expect(await sync.pollLocalText() == nil)
    }

    @Test
    func copyingTheSameTextAgainAfterARemoteWriteStillSendsIt() async {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let sync = MacClipboardSyncController(pasteboardName: pasteboard.name)
        await sync.beginPolling()

        await sync.applyRemoteText("same text")
        #expect(await sync.pollLocalText() == nil)

        pasteboard.clearContents()
        #expect(pasteboard.setString("same text", forType: .string))
        #expect(await sync.pollLocalText() == "same text")

        await sync.applyRemoteText("different text")
        await sync.applyRemoteText("same text")
        #expect(pasteboard.string(forType: .string) == "same text")
        #expect(await sync.pollLocalText() == nil)
    }

    @Test
    func remoteImageWritesAreNotEchoedAndLocalImagesConvertToPng() async throws {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        let sync = MacClipboardSyncController(pasteboardName: pasteboard.name)
        await sync.beginPolling()

        let bitmap = try #require(NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: 2,
            pixelsHigh: 2,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ))
        bitmap.setColor(.systemBlue, atX: 0, y: 0)
        let pngData = try #require(bitmap.representation(using: .png, properties: [:]))
        let tiffData = try #require(bitmap.tiffRepresentation)

        // 远端图片写入本地剪贴板后不应回声发送。
        await sync.applyRemoteImage(pngData)
        #expect(pasteboard.data(forType: .png) == pngData)
        #expect(await sync.pollLocalContent() == nil)

        // 本地复制 PNG 图片应仅上报一次。
        pasteboard.clearContents()
        #expect(pasteboard.setData(pngData, forType: .png))
        #expect(await sync.pollLocalContent() == .image(pngData))
        #expect(await sync.pollLocalContent() == nil)

        // 本地复制 TIFF 图片时自动转为 PNG 上报。
        pasteboard.clearContents()
        #expect(pasteboard.setData(tiffData, forType: .tiff))
        let polled = await sync.pollLocalContent()
        guard case .image(let convertedPng) = polled else {
            Issue.record("预期收到转换为 PNG 的图片内容")
            return
        }
        #expect(convertedPng.starts(with: [0x89, 0x50, 0x4E, 0x47]))
        #expect(await sync.pollLocalContent() == nil)

        // 超出 6 MiB 限制的图片应被跳过。
        let oversized = Data(repeating: 0xAA, count: MacClipboardSyncController.maxImageBytes + 1)
        pasteboard.clearContents()
        #expect(pasteboard.setData(oversized, forType: .png))
        #expect(await sync.pollLocalContent() == nil)
    }
}
