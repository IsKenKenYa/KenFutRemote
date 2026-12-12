import Darwin
import Foundation
import os

enum KfrRdBridgeError: LocalizedError, Equatable {
    case libraryUnavailable
    case missingSymbol(String)
    case unsupportedVersion(UInt32)
    case nativeError(String, Int32)
    case invalidResponse(String)
    case rejected(String)
    case invalidServerConfig
    case invalidText
    case connectionFailed

    var errorDescription: String? {
        switch self {
        case .libraryUnavailable: "无法加载 RustDesk 连接组件，请检查应用安装。"
        case .missingSymbol(let symbol): "RustDesk 连接组件缺少 \(symbol)，请安装匹配版本。"
        case .unsupportedVersion(let version): "RustDesk 连接组件版本为 \(version)，请安装 ABI 1 版本。"
        case .nativeError(let operation, let code): "\(operation)失败（\(code)），请检查设置或连接后重试。"
        case .invalidResponse(let operation): "\(operation)失败，请检查 RustDesk 连接组件与服务器设置。"
        case .rejected(let operation): "\(operation)未完成，请检查服务器配置或权限后重试。"
        case .invalidServerConfig: "配置格式不正确，请检查 ID 服务器及其余三项。"
        case .invalidText: "输入含有无效字符，请检查后重试。"
        case .connectionFailed: "无法创建远程会话，请检查设备 ID、密码和服务器设置。"
        }
    }
}

struct KfrRdLocalIdentity: Decodable, Sendable {
    let deviceId: String
    let oneTimePassword: String
    let onlineState: KfrRdOnlineState
    let accountUsername: String?
    let formattedId: String?

    var displayDeviceId: String { formattedId ?? kfrFormatDeviceId(deviceId) }
}

enum KfrRdOnlineState: Decodable, Sendable {
    case label(String)
    case value(Int)
    case reachable(Bool)

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if let label = try? value.decode(String.self) { self = .label(label) }
        else if let number = try? value.decode(Int.self) { self = .value(number) }
        else { self = .reachable(try value.decode(Bool.self)) }
    }
}

struct KfrRdPassword: Decodable, Sendable {
    let oneTimePassword: String
}

struct KfrRdSessionStats: Decodable, Sendable {
    let fps: Double
    let rttMs: Double
    let routeTag: String
    let codec: String
    let width: UInt32
    let height: UInt32
    let bitrateKbps: Double
    let transportTier: String?
    let fecRecoveryRate: Double?
    let targetBitrateMbps: Double?
    let actualBitrateMbps: Double?
    let displayRefreshHz: UInt32?
    let effectiveCeilingMbps: UInt32?
    let ceilingReason: String?

    private enum CodingKeys: String, CodingKey {
        case fps, codec, width, height
        case rttMs = "rtt_ms", routeTag = "route_tag", bitrateKbps = "bitrate_kbps"
        case transportTier = "transport_tier", fecRecoveryRate = "fec_recovery_rate"
        case targetBitrateMbps = "target_bitrate_mbps", actualBitrateMbps = "actual_bitrate_mbps"
        case displayRefreshHz = "display_refresh_hz"
        case effectiveCeilingMbps = "effective_ceiling_mbps", ceilingReason = "ceiling_reason"
    }
}

enum KfrRdSessionMode: Int32, CaseIterable, Sendable {
    case control = 0, viewOnly, fileTransfer, terminal, portForward
}

struct KfrRdTarget: Equatable, Sendable {
    let password: String
    let mode: KfrRdSessionMode
}

struct KfrRdPeerList: Decodable, Sendable {
    let peers: [KfrRdPeer]
}

struct KfrRdPeer: Decodable, Sendable {
    let id: String
    let alias: String?
    let platform: String?
    let online: Bool?
    let favorite: Bool?
    let formattedId: String?
    let displayName: String?

    var label: String {
        let name = displayName ?? alias.map(kfrTrimDeviceLabel).flatMap { $0.isEmpty ? nil : $0 }
            ?? formattedId ?? kfrFormatDeviceId(id)
        return favorite == true ? "★ \(name)" : name
    }
}

enum KfrRdVideoFrameKind: Int32, CaseIterable, Sendable {
    case h264 = 0, h265, pixelBuffer, d3d11SharedHandle
}

extension StreamInputEvent {
    func rustDeskJSON() throws -> String {
        let payload: [String: Any]
        switch self {
        case .move(let x, let y):
            payload = ["type": "mouse_move", "x": x, "y": y]
        case .button(let button, let pressed):
            payload = ["type": "mouse_button", "button": button, "pressed": pressed]
        case .wheel(let x, let y):
            payload = ["type": "mouse_wheel", "x": x, "y": y]
        case .key(let code, let pressed, let modifiers):
            payload = ["type": "key", "scancode": code, "pressed": pressed, "modifiers": modifiers]
        case .text(let text):
            guard !text.isEmpty, text.utf8.count <= Self.maxTextBytes else {
                throw KfrRdBridgeError.invalidText
            }
            payload = ["type": "text", "text": text]
        case .moveRelative, .releaseAll, .sas:
            throw KfrRdBridgeError.invalidText
        }
        guard JSONSerialization.isValidJSONObject(payload) else { throw KfrRdBridgeError.invalidText }
        return String(decoding: try JSONSerialization.data(withJSONObject: payload), as: UTF8.self)
    }
}

final class KfrRdBridge: @unchecked Sendable {
    typealias EventCallback = @convention(c) (UnsafePointer<CChar>?, UnsafeMutableRawPointer?) -> Void
    typealias VideoCallback = @convention(c) (
        UInt64, Int32, UnsafePointer<UInt8>?, UInt, UInt32, UInt32, UInt64, UInt64, UnsafeMutableRawPointer?
    ) -> Void
    private typealias Version = @convention(c) () -> UInt32
    private typealias Initialize = @convention(c) (UnsafePointer<CChar>) -> Int32
    private typealias Shutdown = @convention(c) () -> Void
    private typealias FreeString = @convention(c) (UnsafeMutablePointer<CChar>) -> Void
    private typealias Rpc = @convention(c) (UnsafePointer<CChar>, UnsafePointer<CChar>) -> UnsafeMutablePointer<CChar>?
    private typealias SetEvent = @convention(c) (EventCallback?, UnsafeMutableRawPointer?) -> Void
    private typealias Connect = @convention(c) (UnsafePointer<CChar>, UnsafePointer<CChar>, Int32) -> UInt64
    private typealias Disconnect = @convention(c) (UInt64) -> Void
    private typealias Stats = @convention(c) (UInt64) -> UnsafeMutablePointer<CChar>?
    private typealias SetVideo = @convention(c) (UInt64, VideoCallback?, UnsafeMutableRawPointer?) -> Void
    private typealias UnsignedControl = @convention(c) (UInt64, UInt32) -> Int32
    private typealias SignedControl = @convention(c) (UInt64, Int32) -> Int32
    private typealias SessionCommand = @convention(c) (UInt64) -> Int32
    private typealias SendJSON = @convention(c) (UInt64, UnsafePointer<CChar>) -> Int32
    // Swift 的 C 函数类型无法直接引用 Swift 声明的结构体指针。
    private typealias SendInputEvents = @convention(c) (UInt64, UnsafeRawPointer?, Int) -> Int32
    private typealias Incoming = @convention(c) (UInt32) -> Int32
    private typealias SubmitTwoFactor = @convention(c) (UInt64, UnsafePointer<CChar>, Int32) -> Int32
    private typealias FileCall = @convention(c) (
        UInt64, UnsafePointer<CChar>, UnsafePointer<CChar>
    ) -> UnsafeMutablePointer<CChar>?
    private typealias TerminalCall = @convention(c) (UInt64, UnsafePointer<CChar>, UnsafePointer<CChar>) -> Int32

    private let library: UnsafeMutableRawPointer
    private let shutdown: Shutdown
    private let freeString: FreeString
    private let rpc: Rpc
    private let setEvent: SetEvent
    private let connectSession: Connect
    private let disconnectSession: Disconnect
    private let sessionStats: Stats
    private let setVideo: SetVideo
    private let setSessionFps: UnsignedControl
    private let switchSessionDisplay: UnsignedControl
    private let setSessionPrivacy: SignedControl
    private let setSessionMute: SignedControl
    private let sendSessionSas: SessionCommand
    private let sendSessionInput: SendJSON
    private let sendSessionInputEvents: SendInputEvents?
    private let acceptIncoming: Incoming?
    private let rejectIncoming: Incoming?
    private let disconnectIncoming: Incoming?
    private let submitSessionTwoFactor: SubmitTwoFactor?
    private let callSessionFile: FileCall?
    private let callSessionTerminal: TerminalCall?
    private let events = EventObservers()
    let abiVersion: UInt32

    static let libraryName = "libkfr_rd_bridge.dylib"

    static func load(hostObserver: @escaping @Sendable (KfrRdEvent) -> Void) throws -> KfrRdBridge {
        let bundle = Bundle.main
        let directory = bundle.bundleURL.pathExtension == "app"
            ? bundle.privateFrameworksURL
            : bundle.executableURL?.deletingLastPathComponent()
        guard let libraryPath = ProcessInfo.processInfo.environment["KFR_RD_BRIDGE_DYLIB_PATH"] ??
            ProcessInfo.processInfo.environment["KFR_RD_BRIDGE_PATH"] ??
            directory?.appendingPathComponent(libraryName).path else { throw KfrRdBridgeError.libraryUnavailable }
        let config = URL.applicationSupportDirectory.appendingPathComponent("KenFutRemote", isDirectory: true)
        return try KfrRdBridge(libraryPath: libraryPath, configDirectory: config.path, hostObserver: hostObserver)
    }

    init(libraryPath: String, configDirectory: String, hostObserver: (@Sendable (KfrRdEvent) -> Void)? = nil) throws {
        guard let handle = dlopen(libraryPath, RTLD_NOW | RTLD_LOCAL) else {
            throw KfrRdBridgeError.libraryUnavailable
        }
        func optionalSymbol<T>(_ name: String, _: T.Type) -> T? {
            dlsym(handle, "kfr_rd_" + name).map { unsafeBitCast($0, to: T.self) }
        }
        func symbol<T>(_ name: String, _ type: T.Type) throws -> T {
            guard let function = optionalSymbol(name, type) else {
                throw KfrRdBridgeError.missingSymbol("kfr_rd_" + name)
            }
            return function
        }
        do {
            let version = try symbol("abi_version", Version.self)()
            guard version == 1 else { throw KfrRdBridgeError.unsupportedVersion(version) }
            abiVersion = version
            let initialize = try symbol("init", Initialize.self)
            let nativeShutdown = try symbol("shutdown", Shutdown.self)
            freeString = try symbol("free_string", FreeString.self)
            rpc = try symbol("rpc_call", Rpc.self)
            setEvent = try symbol("set_event_callback", SetEvent.self)
            connectSession = try symbol("session_connect", Connect.self)
            disconnectSession = try symbol("session_disconnect", Disconnect.self)
            sessionStats = try symbol("session_stats_json", Stats.self)
            setVideo = try symbol("session_set_video_callback", SetVideo.self)
            setSessionFps = try symbol("session_set_fps", UnsignedControl.self)
            switchSessionDisplay = try symbol("session_switch_display", UnsignedControl.self)
            setSessionPrivacy = try symbol("session_set_privacy_mode", SignedControl.self)
            setSessionMute = try symbol("session_set_audio_mute", SignedControl.self)
            sendSessionSas = try symbol("session_send_sas", SessionCommand.self)
            sendSessionInput = try symbol("session_send_input_json", SendJSON.self)
            acceptIncoming = optionalSymbol("incoming_accept", Incoming.self)
            rejectIncoming = optionalSymbol("incoming_reject", Incoming.self)
            disconnectIncoming = optionalSymbol("incoming_disconnect", Incoming.self)
            submitSessionTwoFactor = optionalSymbol("session_submit_2fa", SubmitTwoFactor.self)
            callSessionFile = optionalSymbol("session_fs_call", FileCall.self)
            callSessionTerminal = optionalSymbol("session_terminal_call", TerminalCall.self)
            sendSessionInputEvents = optionalSymbol("session_send_input_events", SendInputEvents.self)
            guard !configDirectory.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
            try Self.check(initialize(configDirectory), "初始化 RustDesk")
            library = handle
            shutdown = nativeShutdown
        } catch {
            dlclose(handle)
            throw error
        }
        if let hostObserver { _ = events.add(hostObserver) }
        setEvent({ pointer, context in
            guard let pointer, let context, let json = String(validatingCString: pointer) else { return }
            let observers = Unmanaged<EventObservers>.fromOpaque(context).takeUnretainedValue()
            observers.deliver(json)
        }, Unmanaged.passUnretained(events).toOpaque())
    }

    deinit {
        setEvent(nil, nil)
        shutdown()
        dlclose(library)
    }

    func eventStream(matching filter: @escaping @Sendable (KfrRdEvent) -> Bool) -> AsyncStream<KfrRdEvent> {
        AsyncStream { continuation in
            let observer = events.add { event in
                if filter(event) { continuation.yield(event) }
            }
            continuation.onTermination = { [weak self] _ in self?.events.remove(observer) }
        }
    }

    func serverConfig() throws -> RustDeskServerConfig {
        try call("get_server_config")
    }

    func saveServerConfig(_ config: RustDeskServerConfig) throws -> RustDeskServerConfig {
        try call("set_server_config", json: Self.json(config))
    }

    func bootstrapServer(_ serverUrl: String) throws -> KfrRdBootstrapServerResponse {
        try call("bootstrap_server", json: Self.bootstrapParametersJSON(serverUrl))
    }

    static func bootstrapParametersJSON(_ serverUrl: String) throws -> String {
        let trimmed = serverUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        struct Parameters: Encodable { let server_url: String }
        return try json(Parameters(server_url: trimmed))
    }

    func setStreamPreset(
        _ preset: StreamPreset,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdStreamPresetReply {
        if let peerId, peerId.utf8.contains(0) { throw KfrRdBridgeError.invalidText }
        struct Parameters: Encodable {
            let preset: String
            let peer_id: String?
            let session_handle: UInt64?
        }
        let params = Parameters(preset: preset.rawValue, peer_id: peerId, session_handle: sessionHandle)
        let reply: KfrRdStreamPresetReply = try call("set_stream_preset", json: Self.json(params))
        guard reply.ok else { throw KfrRdBridgeError.rejected("切换串流档位") }
        return reply
    }

    func setPreferredCodec(
        _ codec: PreferredVideoCodec,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdPreferredCodecReply {
        if let peerId, peerId.utf8.contains(0) { throw KfrRdBridgeError.invalidText }
        struct Parameters: Encodable {
            let codec: String
            let peer_id: String?
            let session_handle: UInt64?
        }
        let params = Parameters(codec: codec.rawValue, peer_id: peerId, session_handle: sessionHandle)
        let reply: KfrRdPreferredCodecReply = try call("set_preferred_codec", json: Self.json(params))
        guard reply.ok else { throw KfrRdBridgeError.rejected("设置优先编码器") }
        return reply
    }

    func localIdentity() throws -> KfrRdLocalIdentity { try call("get_local_identity") }

    func permanentPasswordStatus() throws -> KfrRdPermanentPasswordStatus {
        try call("get_permanent_password_status")
    }

    func getRemoteAssistEnabled() throws -> Bool {
        struct Reply: Decodable { let enabled: Bool }
        let result: Reply = try call("get_remote_assist_enabled")
        return result.enabled
    }

    func setRemoteAssistEnabled(_ enabled: Bool) throws -> Bool {
        struct Parameters: Encodable { let enabled: Bool }
        struct Reply: Decodable {
            let ok: Bool
            let enabled: Bool
        }
        let result: Reply = try call("set_remote_assist_enabled", json: Self.json(Parameters(enabled: enabled)))
        guard result.ok else { throw KfrRdBridgeError.rejected("更新远程协助设置") }
        return result.enabled
    }

    func clearPermanentPassword() throws {
        struct Reply: Decodable {
            let ok: Bool
            let hasPassword: Bool
        }
        let result: Reply = try call("clear_permanent_password")
        guard result.ok, !result.hasPassword else { throw KfrRdBridgeError.rejected("清除固定密码") }
    }

    func setApproveMode(_ method: KfrRdVerificationMethod) throws {
        struct Parameters: Encodable { let verification_method: KfrRdVerificationMethod }
        struct Reply: Decodable {
            let ok: Bool
            let verificationMethod: KfrRdVerificationMethod
        }
        let json = try Self.json(Parameters(verification_method: method))
        let result: Reply = try call("set_approve_mode", json: json)
        guard result.ok, result.verificationMethod == method else {
            throw KfrRdBridgeError.rejected("更新密码验证方式")
        }
    }

    func listAudioDevices() throws -> KfrRdAudioDeviceList {
        try call("list_audio_devices")
    }

    func setAudioDevice(_ deviceId: String) throws -> String {
        struct Parameters: Encodable { let device_id: String }
        struct Reply: Decodable {
            let ok: Bool
            let selected: String
        }
        let result: Reply = try call("set_audio_device", json: Self.json(Parameters(device_id: deviceId)))
        guard result.ok else { throw KfrRdBridgeError.rejected("选择音频设备") }
        return result.selected
    }

    func setPermanentPassword(_ password: String, verificationMethod: KfrRdVerificationMethod) throws {
        guard !password.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        struct Parameters: Encodable {
            let password: String
            let verification_method: KfrRdVerificationMethod
        }
        let json = try Self.json(Parameters(password: password, verification_method: verificationMethod))
        let result: KfrRdAcknowledgment = try call("set_permanent_password", json: json)
        guard result.ok else { throw KfrRdBridgeError.rejected("保存固定密码") }
    }

    func setAllowSameAccount(_ enabled: Bool) throws {
        struct Parameters: Encodable { let enabled: Bool }
        let json = try Self.json(Parameters(enabled: enabled))
        let result: KfrRdAcknowledgment = try call("set_allow_same_account", json: json)
        guard result.ok else { throw KfrRdBridgeError.rejected("保存同账号免密设置") }
    }

    func setClipboard(_ sessionHandle: UInt64, text: String) throws {
        struct Parameters: Encodable {
            let session_handle: UInt64
            let text: String
        }
        let json = try Self.json(Parameters(session_handle: sessionHandle, text: text))
        let result: KfrRdAcknowledgment = try call("set_clipboard", json: json)
        guard result.ok else { throw KfrRdBridgeError.rejected("同步剪贴板") }
    }

    func call<T: Decodable>(_ method: String, json: String = "{}") throws -> T {
        guard !method.utf8.contains(0), !json.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        let operation = switch method {
        case "get_server_config": "读取服务器配置"
        case "set_server_config": "保存服务器配置"
        case "bootstrap_server": "同步服务器配置"
        case "set_stream_preset": "切换串流档位"
        case "set_preferred_codec": "设置优先编码器"
        case "set_clipboard": "同步剪贴板"
        case "get_local_identity": "读取本机 ID"
        case "refresh_one_time_password": "刷新一次性密码"
        case "get_permanent_password_status": "读取固定密码设置"
        case "set_permanent_password": "保存固定密码"
        case "clear_permanent_password": "清除固定密码"
        case "set_approve_mode": "更新密码验证方式"
        case "get_remote_assist_enabled": "读取远程协助设置"
        case "set_remote_assist_enabled": "更新远程协助设置"
        case "get_auto_lock_on_disconnect": "读取断开连接时自动锁屏设置"
        case "set_auto_lock_on_disconnect": "更新断开连接时自动锁屏设置"
        case "list_audio_devices": "读取音频设备列表"
        case "set_audio_device": "选择音频设备"
        case "list_peers": "读取设备列表"
        case "set_peer_alias": "修改设备别名"
        case "set_peer_favorite": "更新收藏"
        case "remove_peer": "移除设备"
        case "api_login": "登录 RustDesk"
        case "api_logout": "退出登录"
        default: "执行 RustDesk 操作"
        }
        return try decode(rpc(method, json), operation: operation)
    }

    func connect(peerId: String, password: String, mode: KfrRdSessionMode) throws -> UInt64 {
        guard !peerId.utf8.contains(0), !password.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        let session = connectSession(peerId, password, mode.rawValue)
        guard session != 0 else { throw KfrRdBridgeError.connectionFailed }
        return session
    }

    func disconnect(_ session: UInt64) { disconnectSession(session) }

    func stats(_ session: UInt64) throws -> KfrRdSessionStats {
        try decode(sessionStats(session), operation: "读取会话统计")
    }

    func setVideoCallback(_ session: UInt64, _ callback: VideoCallback?, context: UnsafeMutableRawPointer?) {
        setVideo(session, callback, context)
    }

    func setFps(_ session: UInt64, _ fps: UInt32) throws {
        try Self.check(setSessionFps(session, fps), "调整帧率")
    }
    func switchDisplay(_ session: UInt64, _ display: UInt32) throws {
        try Self.check(switchSessionDisplay(session, display), "切换显示器")
    }
    func setPrivacyMode(_ session: UInt64, _ enabled: Bool) throws {
        try Self.check(setSessionPrivacy(session, enabled ? 1 : 0), "切换隐私模式")
    }
    func setAudioMute(_ session: UInt64, _ muted: Bool) throws {
        try Self.check(setSessionMute(session, muted ? 1 : 0), "调整声音")
    }
    func sendSas(_ session: UInt64) throws {
        try Self.check(sendSessionSas(session), "发送安全按键")
    }
    func sendInput(_ session: UInt64, _ json: String) throws {
        guard !json.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        try Self.check(sendSessionInput(session, json), "发送输入")
    }

    func sendInputEvents(_ session: UInt64, _ events: [KfrRdInputEvent]) throws {
        guard !events.isEmpty else { return }
        if let sendSessionInputEvents {
            let status = events.withUnsafeBufferPointer {
                sendSessionInputEvents(session, $0.baseAddress.map(UnsafeRawPointer.init), $0.count)
            }
            try Self.check(status, "发送输入")
            return
        }
        for event in events {
            if let legacy = try event.legacyEvent() {
                try sendInput(session, legacy.rustDeskJSON())
            }
        }
    }

    var supportsBinaryInput: Bool { sendSessionInputEvents != nil }

    func incoming(_ action: KfrRdIncomingAction, connectionId: UInt32) throws {
        let function = switch action {
        case .accept: acceptIncoming
        case .reject: rejectIncoming
        case .disconnect: disconnectIncoming
        }
        guard let function else { throw KfrRdBridgeError.missingSymbol("kfr_rd_incoming_\(action.rawValue)") }
        try Self.check(function(connectionId), action.label)
    }

    func submitTwoFactor(_ session: UInt64, code: String, trustDevice: Bool) throws {
        guard code.utf8.count == 6, code.utf8.allSatisfy({ (48...57).contains($0) }) else {
            throw KfrRdBridgeError.invalidText
        }
        guard let submitSessionTwoFactor else { throw KfrRdBridgeError.missingSymbol("kfr_rd_session_submit_2fa") }
        try Self.check(submitSessionTwoFactor(session, code, trustDevice ? 1 : 0), "提交两步验证码")
    }

    var supportsFileTransfer: Bool { callSessionFile != nil }
    var supportsTerminal: Bool { callSessionTerminal != nil }

    func fileCall<T: Encodable>(_ session: UInt64, operation: KfrRdFileOperation, parameters: T) throws -> KfrRdFileReply {
        guard let callSessionFile else { throw KfrRdBridgeError.missingSymbol("kfr_rd_session_fs_call") }
        let json = try Self.json(parameters)
        return try decode(callSessionFile(session, operation.rawValue, json), operation: operation.label)
    }

    func terminalCall<T: Encodable>(_ session: UInt64, operation: KfrRdTerminalOperation, parameters: T) throws {
        guard let callSessionTerminal else { throw KfrRdBridgeError.missingSymbol("kfr_rd_session_terminal_call") }
        try Self.check(callSessionTerminal(session, operation.rawValue, Self.json(parameters)), operation.label)
    }

    static func json<T: Encodable>(_ value: T) throws -> String {
        String(decoding: try JSONEncoder().encode(value), as: UTF8.self)
    }

    private static func check(_ status: Int32, _ operation: String) throws {
        guard status == 0 else { throw KfrRdBridgeError.nativeError(operation, status) }
    }

    private func decode<T: Decodable>(_ pointer: UnsafeMutablePointer<CChar>?, operation: String) throws -> T {
        guard let pointer else { throw KfrRdBridgeError.invalidResponse(operation) }
        defer { freeString(pointer) }
        guard let json = String(validatingCString: UnsafePointer(pointer)) else {
            throw KfrRdBridgeError.invalidResponse(operation)
        }
        let data = Data(json.utf8)
        let response = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        if let response, response["ok"] as? Bool == false ||
            response["error"].map({ !($0 is NSNull) }) == true {
            throw KfrRdBridgeError.rejected(operation)
        }
        do {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            if T.self == RustDeskServerConfig.self || T.self == KfrRdSessionStats.self {
                decoder.keyDecodingStrategy = .useDefaultKeys
            }
            return try decoder.decode(T.self, from: data)
        } catch {
            throw KfrRdBridgeError.invalidResponse(operation)
        }
    }

    private final class EventObservers: Sendable {
        typealias Observer = @Sendable (KfrRdEvent) -> Void
        private let observers = OSAllocatedUnfairLock(initialState: [UUID: Observer]())
        private let logger = Logger(subsystem: "com.iskenkenya.kfremote", category: "RustDesk")

        func add(_ observer: @escaping Observer) -> UUID {
            let id = UUID()
            observers.withLock { $0[id] = observer }
            return id
        }

        func remove(_ id: UUID) { observers.withLock { $0[id] = nil } }

        func deliver(_ json: String) {
            do {
                let event = try JSONDecoder().decode(KfrRdEvent.self, from: Data(json.utf8))
                for observer in observers.withLock({ Array($0.values) }) {
                    observer(event)
                }
            } catch {
                logger.debug("无法读取 RustDesk 事件。")
            }
        }
    }
}

actor KfrRdService {
    private struct ActiveSession: Sendable {
        let bridge: KfrRdBridge
        let video: KfrRdMacVideo?
        let inputQueue = DispatchQueue(label: "com.iskenkenya.kfremote.stream-input", qos: .userInteractive)

        func close(_ handle: UInt64) {
            inputQueue.sync {
                if video != nil { bridge.setVideoCallback(handle, nil, context: nil) }
                bridge.disconnect(handle)
            }
            video?.invalidate()
        }
    }

    private struct SessionRegistry {
        var sessions: [UInt64: ActiveSession] = [:]
        var isExiting = false
    }

    private var bridge: KfrRdBridge?
    private nonisolated let activeSessions = OSAllocatedUnfairLock(initialState: SessionRegistry())
    private nonisolated let openingSessions = DispatchGroup()
    nonisolated let sessionTeardownQueue = DispatchQueue(label: "com.iskenkenya.kfremote.session-teardown",
                                                         qos: .userInitiated)
    nonisolated let hostEvents: AsyncStream<KfrRdEvent>
    private let hostEventsContinuation: AsyncStream<KfrRdEvent>.Continuation

    init() {
        (hostEvents, hostEventsContinuation) = AsyncStream.makeStream()
    }

    func connection() throws -> KfrRdBridge {
        if let bridge { return bridge }
        let continuation = hostEventsContinuation
        let loaded = try KfrRdBridge.load { event in
            switch event.type {
            case .incomingRequest, .incomingConnected, .incomingClosed, .onlineState, .peersChanged:
                continuation.yield(event)
            default:
                break
            }
        }
        bridge = loaded
        return loaded
    }

    func serverConfig() throws -> RustDeskServerConfig { try connection().serverConfig() }

    func saveServerConfig(_ config: RustDeskServerConfig) throws -> RustDeskServerConfig {
        try connection().saveServerConfig(config)
    }

    func bootstrapServer(_ serverUrl: String) throws -> KfrRdBootstrapServerResponse {
        try connection().bootstrapServer(serverUrl)
    }

    func setStreamPreset(
        _ preset: StreamPreset,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdStreamPresetReply {
        try connection().setStreamPreset(preset, peerId: peerId, sessionHandle: sessionHandle)
    }

    func setPreferredCodec(
        _ codec: PreferredVideoCodec,
        peerId: String? = nil,
        sessionHandle: UInt64? = nil
    ) throws -> KfrRdPreferredCodecReply {
        try connection().setPreferredCodec(codec, peerId: peerId, sessionHandle: sessionHandle)
    }

    func permanentPasswordStatus() throws -> KfrRdPermanentPasswordStatus {
        try connection().permanentPasswordStatus()
    }

    func setPermanentPassword(_ password: String, verificationMethod: KfrRdVerificationMethod) throws {
        try connection().setPermanentPassword(password, verificationMethod: verificationMethod)
    }

    func setAllowSameAccount(_ enabled: Bool) throws {
        try connection().setAllowSameAccount(enabled)
    }

    func perform<T: Sendable>(_ command: @Sendable (KfrRdBridge) throws -> T) throws -> T {
        try command(connection())
    }

    func openSession(peerId: String, password: String, mode: KfrRdSessionMode, video: KfrRdMacVideo? = nil) throws -> KfrRdSessionLink {
        try Task.checkCancellation()
        try activeSessions.withLock { registry in
            guard !registry.isExiting else { throw CancellationError() }
            openingSessions.enter()
        }
        defer { openingSessions.leave() }
        let bridge = try connection()
        let events = bridge.eventStream { $0.sessionHandle != nil }
        let handle = try bridge.connect(peerId: peerId, password: password, mode: mode)
        video?.attach(bridge: bridge, session: handle)
        let active = ActiveSession(bridge: bridge, video: video)
        activeSessions.withLock { $0.sessions[handle] = active }
        return KfrRdSessionLink(handle: handle, bridge: bridge, inputQueue: active.inputQueue, events: events,
            supportsFileTransfer: bridge.supportsFileTransfer, supportsTerminal: bridge.supportsTerminal)
    }

    nonisolated func closeSession(_ handle: UInt64) async {
        await withCheckedContinuation { continuation in
            sessionTeardownQueue.async {
                self.closeSessionSync(handle)
                continuation.resume()
            }
        }
    }

    nonisolated func closeSessionSync(_ handle: UInt64) {
        dispatchPrecondition(condition: .onQueue(sessionTeardownQueue))
        activeSessions.withLock { $0.sessions.removeValue(forKey: handle) }?.close(handle)
    }

    nonisolated func closeAllSessionsSync() {
        dispatchPrecondition(condition: .onQueue(sessionTeardownQueue))
        activeSessions.withLock { $0.isExiting = true }
        openingSessions.wait()
        let sessions = activeSessions.withLock { registry in
            let sessions = registry.sessions
            registry.sessions.removeAll()
            return sessions
        }
        for (handle, session) in sessions { session.close(handle) }
    }

    func localIdentity(rotatePassword: Bool) throws -> KfrRdLocalIdentity {
        let bridge = try connection()
        guard rotatePassword else { return try bridge.localIdentity() }
        let refreshed: KfrRdPassword = try bridge.call("refresh_one_time_password")
        let identity = try bridge.localIdentity()
        return KfrRdLocalIdentity(
            deviceId: identity.deviceId,
            oneTimePassword: refreshed.oneTimePassword,
            onlineState: identity.onlineState,
            accountUsername: identity.accountUsername,
            formattedId: identity.formattedId
        )
    }

    func listPeers() throws -> [KfrRdPeer] {
        let result: KfrRdPeerList = try connection().call("list_peers")
        return result.peers
    }

    func changePeer(_ method: String, id: String, alias: String? = nil, favorite: Bool? = nil) throws {
        struct Parameters: Encodable {
            let id: String
            let alias: String?
            let favorite: Bool?
        }
        let request = Parameters(id: id, alias: alias, favorite: favorite)
        let _: KfrRdEmptyResponse = try connection().call(method, json: KfrRdBridge.json(request))
    }

    func login(username: String, password: String, totpCode: String?) throws {
        struct Login: Encodable {
            let username: String
            let password: String
            let totp_code: String?
        }
        struct Response: Decodable {
            let accessToken: String
        }
        let wire = try KfrRdBridge.json(Login(username: username, password: password, totp_code: totpCode))
        let response: Response = try connection().call("api_login", json: wire)
        guard !response.accessToken.isEmpty else { throw KfrRdBridgeError.invalidResponse("登录 RustDesk") }
    }

    func logout() throws {
        let _: KfrRdEmptyResponse = try connection().call("api_logout")
    }
}

private struct KfrRdEmptyResponse: Decodable {}

struct KfrRdSessionLink: Sendable {
    let handle: UInt64
    let bridge: KfrRdBridge
    let inputQueue: DispatchQueue
    let events: AsyncStream<KfrRdEvent>
    let supportsFileTransfer: Bool
    let supportsTerminal: Bool
}
