import Foundation
import Testing
@testable import KenFutRemoteMac

struct StreamDragDropTests {
    @Test
    func testDownloadsPathUsesRemoteHomeAndRemotePathSeparator() throws {
        let mac = try StreamDropDestination(home: "/Users/remote", platform: .macos)
        #expect(try mac.file(named: "图片 1.png") == "/Users/remote/Downloads/图片 1.png")

        let windows = try StreamDropDestination(home: #"D:\Users\Remote User\"#, platform: .windows)
        #expect(try windows.file(named: "clip.mov") == #"D:\Users\Remote User\Downloads\clip.mov"#)
        #expect(throws: StreamDropError.self) { try windows.file(named: "C:clip.mov") }
        #expect(throws: StreamDropError.self) { try windows.file(named: "clip.mov.") }
        #expect(throws: StreamDropError.self) { try windows.file(named: "NUL.txt") }
        #expect(throws: StreamDropError.self) { try mac.file(named: "../clip.mov") }
        #expect(throws: StreamDropError.self) { try mac.file(named: "") }
        #expect(throws: StreamDropError.self) { try StreamDropDestination(home: "Users/remote", platform: .macos) }
    }

    @Test
    func testWindowsHomeResolutionIgnoresTheEchoedCommand() {
        let echoed = #"C:\>echo marker=%USERPROFILE%:end"#
        #expect(SidecarClientBridge.windowsHome(in: echoed[...], marker: "marker=", endMarker: ":end") == nil)
        let result = "\u{1B}[0mmarker=D:\\Users\\远程用户:end\u{1B}[?25h"
        #expect(SidecarClientBridge.windowsHome(in: result[...], marker: "marker=", endMarker: ":end")
                == #"D:\Users\远程用户"#)
    }

    @Test
    func testProgressUsesObservedBytesAndWaitsForUploadAcknowledgment() {
        var progress = StreamDropProgress(fileName: "clip.mov")
        #expect(progress.phase == .preparing)

        progress.start(totalBytes: 8_000_000)
        progress.observe(bytes: 2_000_000)
        #expect(progress.phase == .uploading(25))
        progress.observe(bytes: 1_000_000)
        #expect(progress.phase == .uploading(25))
        progress.observe(bytes: 8_000_000)
        #expect(progress.phase == .uploading(99))
        progress.awaitConfirmation()
        #expect(progress.phase == .awaitingConfirmation(99))
        progress.complete()
        #expect(progress.phase == .completed)
        progress.observe(bytes: 4_000_000)
        #expect(progress.phase == .completed)
    }

    @Test
    func testFailureRemainsVisibleAfterLateProgress() {
        var progress = StreamDropProgress(fileName: "clip.mov")
        progress.start(totalBytes: 0)
        progress.fail("文件传输权限已撤销")
        progress.observe(bytes: 800)
        #expect(progress.phase == .failed("文件传输权限已撤销"))
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["KFR_CORE_DYLIB_PATH"] != nil))
    func testAuthenticatedSidecarUploadsBeyondClipboardLimitAndHonorsRevocation() async throws {
        let rust = RustCoreDynamicClient()
        try #require(rust.isLoaded)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("kfr-drop-\(UUID())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("file.bin")
        let payload = Data(repeating: 0x5A, count: 5 * 1024 * 1024)
        try payload.write(to: source)

        let host = KfrUnifiedCoreBridge(rustCore: rust, dataDirOverride: root.appendingPathComponent("host").path)
        let client = KfrUnifiedCoreBridge(rustCore: rust, dataDirOverride: root.appendingPathComponent("client").path)
        let started = host.startHost(
            bindAddr: "127.0.0.1:0", displayName: "Drop Test", tempPasscode: "123456",
            nativeWidth: 1920, nativeHeight: 1080, maxFps: 60, codecsMask: 1,
            permissions: HostPermission.allBits, staticFps: 5, onInput: nil, onSession: nil, userCtx: nil
        )
        let handle = try #require(started.handle)
        defer { host.stopHost(hostHandle: handle) }
        try #require(host.setHostAssistConfig(
            hostHandle: handle, allowRemoteAssist: true, allowUnattendedPaired: true,
            policyCode: 0, tempPasscode: "123456", customPasscode: ""
        ))
        let endpoint = try #require(host.hostStatus(hostHandle: handle)).bind_addr
        let session = await client.directConnect(
            endpointAddr: endpoint, passcode: "123456", pairPermanently: false,
            clientDisplayName: "Drop Client"
        )
        try #require(session.accepted)
        let context = SidecarSessionContext(
            endpoint: endpoint, spkiSha256Hex: session.spki_sha256_hex,
            sessionId: try #require(session.session_id)
        )
        let bridge = SidecarClientBridge(rustCore: rust)
        let destination = try StreamDropDestination(home: root.appendingPathComponent("remote-home").path, platform: .macos)
        let remote = try destination.file(named: source.lastPathComponent)
        #expect(try bridge.uploadFile(ctx: context, localPath: source.path, remotePath: remote).get() == UInt64(payload.count))
        #expect(try Data(contentsOf: URL(fileURLWithPath: remote)) == payload)

        try #require(host.setHostPermissions(hostHandle: handle, permissions: HostPermission.view.rawValue) != nil)
        let denied = try destination.file(named: "denied.bin")
        #expect(throws: (any Error).self) {
            try bridge.uploadFile(ctx: context, localPath: source.path, remotePath: denied).get()
        }
        #expect(!FileManager.default.fileExists(atPath: denied))
    }
}
