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

    private func decode(_ json: String) throws -> KfrRdEvent {
        try JSONDecoder().decode(KfrRdEvent.self, from: Data(json.utf8))
    }
}
