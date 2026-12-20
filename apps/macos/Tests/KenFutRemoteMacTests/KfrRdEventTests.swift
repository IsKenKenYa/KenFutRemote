import Foundation
import Testing
@testable import KenFutRemoteMac

struct KfrRdEventTests {
    @Test func incomingConnectionCarriesAuthorizationAndIdentity() throws {
        let event = try decode(#"{"type":"incoming_request","conn_id":42,"peer_id":"123","name":"测试设备","ip":"127.0.0.1","authorized":false}"#)
        guard case .incomingRequest(let peer) = event.payload else {
            Issue.record("未收到连接请求")
            return
        }
        #expect(peer.connectionId == 42)
        #expect(peer.peerId == "123")
        #expect(peer.name == "测试设备")
        #expect(peer.ip == "127.0.0.1")
        #expect(peer.authorized == false)
        let connected = try decode(#"{"type":"incoming_connected","conn_id":42,"peer_id":"123","name":"测试设备","ip":"127.0.0.1"}"#)
        guard case .incomingConnected(let controller) = connected.payload else {
            Issue.record("未收到连接确认")
            return
        }
        #expect(controller.id == peer.id)
        #expect(try decode(#"{"type":"incoming_closed","conn_id":42,"peer_id":"123"}"#).type == .incomingClosed)
    }

    @Test func authenticationEventsUseNativeHandle() throws {
        let required = try decode(#"{"type":"session_2fa_required","handle":123,"title":"验证","text":"输入验证码"}"#)
        #expect(required.sessionHandle == 123)
        guard case .authentication(let challenge) = required.payload else {
            Issue.record("未收到验证请求")
            return
        }
        #expect(challenge.title == "验证")
        #expect(challenge.text == "输入验证码")
        #expect(challenge.isTwoFactor)

        let retry = try decode(#"{"type":"session_password_required","handle":456,"title":"验证","text":"请重试","is_retry":true}"#)
        guard case .authentication(let challenge) = retry.payload else {
            Issue.record("未收到密码请求")
            return
        }
        #expect(challenge.isRetry)
        #expect(!challenge.isTwoFactor)
        #expect(try decode(#"{"type":"session_state","session_handle":456,"state":"connected"}"#).sessionHandle == 456)
        #expect(throws: DecodingError.self) {
            try decode(#"{"type":"session_2fa_required","title":"验证","text":"输入验证码"}"#)
        }
    }

    @Test func fileAndTerminalEventsKeepTheirSessionAndJobIdentifiers() throws {
        let list = try decode(#"{"type":"fs_dir_list","handle":8,"path":"/","entries":[{"name":"example.txt","path":"/example.txt","is_dir":false,"size":4,"modified":0}]}"#)
        guard case .directory(let directory) = list.payload else {
            Issue.record("未收到远端目录")
            return
        }
        #expect(list.sessionHandle == 8)
        #expect(directory.entries.first?.path == "/example.txt")
        #expect(directory.entries.first?.size == 4)

        let progress = try decode(#"{"type":"fs_job_progress","handle":8,"job_id":9,"file_num":1,"speed":2.5,"finished_size":4,"total_size":4,"done":true,"error":null}"#)
        guard case .fileJob(let job) = progress.payload else {
            Issue.record("未收到传输进度")
            return
        }
        #expect(job.jobId == 9)
        #expect(job.done)
        let override = try decode(#"{"type":"fs_override_confirm","handle":8,"job_id":9,"path":"/example.txt","file_num":1,"is_upload":true}"#)
        guard case .fileOverride(let replacement) = override.payload else {
            Issue.record("未收到覆盖请求")
            return
        }
        #expect(replacement.jobId == job.jobId)
        #expect(replacement.fileNum == job.fileNum)
        #expect(replacement.isUpload == true)

        let terminal = try decode(#"{"type":"terminal_output","handle":10,"terminal_id":11,"data_base64":"YWJj","closed":false}"#)
        guard case .terminal(let output) = terminal.payload else {
            Issue.record("未收到终端输出")
            return
        }
        #expect(terminal.sessionHandle == 10)
        #expect(output.terminalId == 11)
        #expect(output.data == Data("abc".utf8))
        #expect(throws: DecodingError.self) {
            try decode(#"{"type":"terminal_output","handle":10,"terminal_id":11,"data_base64":"?","closed":false}"#)
        }
    }

    @Test func displaysEventDecodesRefreshRateHzAndVirtualFlag() throws {
        let event = try decode(#"{"type":"displays","session_handle":37,"active_index":0,"displays":[{"index":0,"name":"Virtual 4K","width":3840,"height":2160,"refresh_hz":144,"refresh_rate_hz":144,"is_virtual":true,"is_primary":true}]}"#)
        #expect(event.type == .displays)
        #expect(event.sessionHandle == 37)
        #expect(event.activeIndex == 0)
        let display = try #require(event.displays?.first)
        #expect(display.refreshRateHz == 144)
        #expect(display.refresh_hz == 144)
        #expect(display.isVirtual == true)
        #expect(display.is_primary == true)

        // Legacy payload without refresh_rate_hz or is_virtual still decodes cleanly.
        let legacy = try decode(#"{"type":"displays","session_handle":37,"active_index":0,"displays":[{"index":0,"name":"Main","width":1920,"height":1080,"refresh_hz":60,"is_primary":true}]}"#)
        let legacyDisplay = try #require(legacy.displays?.first)
        #expect(legacyDisplay.refreshRateHz == 60)
        #expect(legacyDisplay.isVirtual == false)
    }

    @Test @MainActor func cursorShapeEventDecodesAndCachesHardwareCursor() throws {
        let rgba = Data(repeating: 0xFF, count: 4 * 4 * 4)
        let b64 = rgba.base64EncodedString()
        let json = #"{"type":"cursor_shape","session_handle":37,"cursor_id":23,"hotx":1,"hoty":2,"width":4,"height":4,"colors_base64":"\#(b64)"}"#
        let event = try decode(json)
        #expect(event.type == .cursorShape)
        #expect(event.sessionHandle == 37)
        guard case .cursorShape(let shape) = event.payload else {
            Issue.record("未收到 cursor_shape 事件负载")
            return
        }
        #expect(shape.cursorId == 23)
        #expect(shape.hotx == 1)
        #expect(shape.hoty == 2)
        #expect(shape.width == 4)
        #expect(shape.height == 4)

        let cache = MacHardwareCursorCache(maxEntries: 2)
        let first = try #require(cache.cursor(for: shape))
        #expect(first.hotSpot == NSPoint(x: 1, y: 2))
        let second = try #require(cache.cursor(for: shape))
        #expect(first === second)
        #expect(cache.cachedCursor(id: 23) === first)

        // Truncated pixel data must fail cleanly without crashing.
        let invalid = KfrRdCursorShape(cursorId: 99, hotx: 0, hoty: 0, width: 16, height: 16, colorsBase64: b64)
        #expect(cache.cursor(for: invalid) == nil)
        #expect(cache.cachedCursor(id: 99) == nil)
    }

    @Test func streamPresetAndCodecWireValuesAndLoadWarnings() throws {
        #expect(StreamPreset.allCases.map(\.rawValue) == ["balanced_60", "smooth_144", "ultra_240"])
        #expect(PreferredVideoCodec.allCases.map(\.rawValue) == ["auto", "h265", "h264", "av1"])

        let physicalDisplay = RemoteDisplayDescriptor(
            index: 0, name: "Physical", width: 2560, height: 1440,
            refresh_hz: 144, refreshRateHz: 144, isVirtual: false, is_primary: true
        )
        let virtualDisplay = RemoteDisplayDescriptor(
            index: 1, name: "Virtual", width: 2560, height: 1440,
            refresh_hz: 60, refreshRateHz: 60, isVirtual: true, is_primary: false
        )

        #expect(StreamPreset.highLoadWarning(preset: .balanced60, activeDisplay: physicalDisplay, localPhysicalHz: 120) == nil)
        #expect(StreamPreset.highLoadWarning(preset: .smooth144, activeDisplay: physicalDisplay, localPhysicalHz: 120) == nil)
        #expect(StreamPreset.highLoadWarning(preset: .ultra240, activeDisplay: physicalDisplay, localPhysicalHz: 120) != nil)
        #expect(StreamPreset.highLoadWarning(preset: .smooth144, activeDisplay: virtualDisplay, localPhysicalHz: 60) != nil)
        #expect(StreamPreset.highLoadWarning(preset: .balanced60, activeDisplay: virtualDisplay, localPhysicalHz: 60) == nil)

        let bootstrapJSON = #"{"id_server":"id.example.test:21116","relay_server":"relay.example.test:21117","api_server":"https://api.example.test","key":"TEST_KEY=","allow_register":false,"server_version":"1.2.0"}"#
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let reply = try decoder.decode(KfrRdBootstrapServerResponse.self, from: Data(bootstrapJSON.utf8))
        #expect(reply.idServer == "id.example.test:21116")
        #expect(reply.relayServer == "relay.example.test:21117")
        #expect(reply.apiServer == "https://api.example.test")
        #expect(reply.key == "TEST_KEY=")
        #expect(reply.allowRegister == false)
        #expect(reply.serverVersion == "1.2.0")
        #expect(reply.serverConfig.idServer == "id.example.test:21116")
    }

    @Test func newBridgeEventsDecodeWithoutThrowing() throws {
        let img = try decode(#"{"type":"clipboard_image","session_handle":9,"png_base64":"iVBORw0KGgo="}"#)
        #expect(img.type == .clipboardImage)
        #expect(img.sessionHandle == 9)
        #expect(img.pngBase64 == "iVBORw0KGgo=")

        let privacy = try decode(#"{"type":"privacy_mode","session_handle":9}"#)
        #expect(privacy.type == .privacyMode)
        #expect(privacy.sessionHandle == 9)

        let perm = try decode(#"{"type":"permission_changed","session_handle":9,"name":"clipboard","enabled":false}"#)
        #expect(perm.type == .permissionChanged)
        #expect(perm.name == "clipboard")
        #expect(perm.enabled == false)

        let blockInput = try decode(#"{"type":"block_input_state","session_handle":9,"enabled":true}"#)
        #expect(blockInput.type == .blockInputState)
        #expect(blockInput.enabled == true)

        let adapt = try decode(#"{"type":"adapt_size","session_handle":9}"#)
        #expect(adapt.type == .adaptSize)
        #expect(adapt.sessionHandle == 9)
    }

    private func decode(_ json: String) throws -> KfrRdEvent {
        try JSONDecoder().decode(KfrRdEvent.self, from: Data(json.utf8))
    }
}
