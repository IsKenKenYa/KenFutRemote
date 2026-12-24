import Darwin
import Foundation
import os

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
        shutdownNative()
        dlclose(library)
    }

    func shutdownNative() {
        setEvent(nil, nil)
        shutdown()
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

    private struct EnginePreference: Codable {
        let engine: PreferredStreamEngine
    }

    func getPreferredEngine() throws -> PreferredStreamEngine {
        let result: EnginePreference = try call("get_preferred_engine")
        return result.engine
    }

    func setPreferredEngine(_ engine: PreferredStreamEngine) throws -> PreferredStreamEngine {
        let result: EnginePreference = try call("set_preferred_engine", json: Self.json(EnginePreference(engine: engine)))
        return result.engine
    }

    func getAssemblyStatus() throws -> AssemblyStatus {
        try call("get_assembly_status")
    }

    func diagnoseNetwork() throws -> NetworkDiagnosisReport {
        try call("diagnose_network")
    }

    func setApolloHostEnabled(_ enabled: Bool) throws -> AssemblyStatus.Sidecar {
        struct Request: Encodable { let enabled: Bool }
        struct Reply: Decodable { let apollo: AssemblyStatus.Sidecar }
        let result: Reply = try call("set_apollo_host_enabled", json: Self.json(Request(enabled: enabled)))
        return result.apollo
    }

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

    func setClipboardImage(_ sessionHandle: UInt64, pngData: Data) throws {
        guard !pngData.isEmpty else { throw KfrRdBridgeError.invalidText }
        struct Parameters: Encodable {
            let session_handle: UInt64
            let png_base64: String
        }
        let json = try Self.json(Parameters(session_handle: sessionHandle, png_base64: pngData.base64EncodedString()))
        let result: KfrRdAcknowledgment = try call("set_clipboard_image", json: json)
        guard result.ok else { throw KfrRdBridgeError.rejected("同步剪贴板图片") }
    }

    func sendWakeOnLan(mac: String, broadcastIp: String? = nil, port: UInt16 = 9) throws {
        guard let normalizedMac = WakeOnLanAddress.normalize(mac) else {
            throw KfrRdBridgeError.invalidText
        }
        let cleanedBroadcast = broadcastIp?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let cleanedBroadcast, cleanedBroadcast.utf8.contains(0) {
            throw KfrRdBridgeError.invalidText
        }
        struct Parameters: Encodable {
            let mac: String
            let broadcast_ip: String?
            let port: UInt16
        }
        let params = Parameters(
            mac: normalizedMac,
            broadcast_ip: cleanedBroadcast?.isEmpty == true ? nil : cleanedBroadcast,
            port: port == 0 ? 9 : port
        )
        let result: KfrRdAcknowledgment = try call("send_wol", json: Self.json(params))
        guard result.ok else { throw KfrRdBridgeError.rejected("发送远程唤醒信号") }
    }

    func sendGamepadEvent(
        _ sessionHandle: UInt64,
        controllerNumber: UInt8,
        activeMask: UInt16,
        buttonFlags: UInt32,
        leftTrigger: UInt8,
        rightTrigger: UInt8,
        leftX: Int16,
        leftY: Int16,
        rightX: Int16,
        rightY: Int16
    ) throws {
        struct Parameters: Encodable {
            let session_handle: UInt64
            let controller_number: UInt8
            let active_gamepad_mask: UInt16
            let button_flags: UInt32
            let left_trigger: UInt8
            let right_trigger: UInt8
            let left_stick_x: Int16
            let left_stick_y: Int16
            let right_stick_x: Int16
            let right_stick_y: Int16
        }
        let params = Parameters(
            session_handle: sessionHandle,
            controller_number: controllerNumber,
            active_gamepad_mask: activeMask,
            button_flags: buttonFlags,
            left_trigger: leftTrigger,
            right_trigger: rightTrigger,
            left_stick_x: leftX,
            left_stick_y: leftY,
            right_stick_x: rightX,
            right_stick_y: rightY
        )
        let result: KfrRdAcknowledgment = try call("send_gamepad_event", json: Self.json(params))
        guard result.ok else { throw KfrRdBridgeError.rejected("发送手柄输入") }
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
        case "set_clipboard_image": "同步剪贴板图片"
        case "send_wol": "发送远程唤醒信号"
        case "send_gamepad_event": "发送手柄输入"
        case "get_local_identity": "读取本机 ID"
        case "refresh_one_time_password": "刷新一次性密码"
        case "get_permanent_password_status": "读取固定密码设置"
        case "set_permanent_password": "保存固定密码"
        case "clear_permanent_password": "清除固定密码"
        case "set_approve_mode": "更新密码验证方式"
        case "get_remote_assist_enabled": "读取远程协助设置"
        case "set_remote_assist_enabled": "更新远程协助设置"
        case "get_preferred_engine": "读取优先引擎"
        case "set_preferred_engine": "更新优先引擎"
        case "get_assembly_status": "读取连接引擎状态"
        case "diagnose_network": "执行网络与链路体检"
        case "install_assembly_components": "下载并初始化组件"
        case "set_apollo_host_enabled": "更新高清串流宿主"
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
        return try decode(rpc(method, json), operation: operation,
                          assemblyInstall: method == "install_assembly_components")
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

    private func decode<T: Decodable>(_ pointer: UnsafeMutablePointer<CChar>?, operation: String,
                                      assemblyInstall: Bool = false) throws -> T {
        guard let pointer else { throw KfrRdBridgeError.invalidResponse(operation) }
        defer { freeString(pointer) }
        guard let json = String(validatingCString: UnsafePointer(pointer)) else {
            throw KfrRdBridgeError.invalidResponse(operation)
        }
        let data = Data(json.utf8)
        let response = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        if let response, response["ok"] as? Bool == false ||
            response["error"].map({ !($0 is NSNull) }) == true {
            if assemblyInstall {
                if let message = response["error"] as? String,
                   message != "Unknown RPC method", message != "Bridge operation failed" {
                    throw KfrRdBridgeError.assemblyInstallFailed(message)
                }
                throw KfrRdBridgeError.assemblyInstallFailed("组件初始化未完成，请检查应用版本后重试。")
            }
            throw KfrRdBridgeError.rejected(operation)
        }
        do {
            let decoder = JSONDecoder()
            decoder.keyDecodingStrategy = .convertFromSnakeCase
            if T.self == RustDeskServerConfig.self
                || T.self == KfrRdSessionStats.self
                || T.self == NetworkDiagnosisReport.self {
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
