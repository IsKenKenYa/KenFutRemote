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
}
