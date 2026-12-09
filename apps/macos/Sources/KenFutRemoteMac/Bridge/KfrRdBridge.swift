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

    var label: String {
        let name = alias.flatMap { $0.isEmpty ? nil : $0 } ?? id
        return favorite == true ? "★ \(name)" : name
    }
}

struct KfrRdEvent: Decodable, Sendable {
    let type: Kind
    let sessionHandle: UInt64?
    let onlineState: KfrRdOnlineState?
    let state: String?
    let routeTag: String?
    let displays: [RemoteDisplayDescriptor]?
    let activeIndex: UInt32?
    let shape: String?
    let text: String?
    let percent: Int?

    enum CodingKeys: String, CodingKey {
        case type, state, displays, shape, text, percent
        case sessionHandle = "session_handle"
        case onlineState = "online_state"
        case routeTag = "route_tag"
        case activeIndex = "active_index"
    }

    enum Kind: String, Decodable, Sendable {
        case onlineState = "online_state"
        case peersChanged = "peers_changed"
        case sessionState = "session_state"
        case routeChanged = "route_changed"
        case displays
        case cursor
        case clipboard
        case fileProgress = "file_progress"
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
        case .sas:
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
    private let sendSessionFiles: SendJSON
    private let events = EventObservers()

    static let libraryName = "libkfr_rd_bridge.dylib"

    static func load() throws -> KfrRdBridge {
        let bundle = Bundle.main
        let directory = bundle.bundleURL.pathExtension == "app"
            ? bundle.privateFrameworksURL
            : bundle.executableURL?.deletingLastPathComponent()
        guard let libraryPath = ProcessInfo.processInfo.environment["KFR_RD_BRIDGE_DYLIB_PATH"] ??
            ProcessInfo.processInfo.environment["KFR_RD_BRIDGE_PATH"] ??
            directory?.appendingPathComponent(libraryName).path else { throw KfrRdBridgeError.libraryUnavailable }
        let config = URL.applicationSupportDirectory.appendingPathComponent("KenFutRemote", isDirectory: true)
        return try KfrRdBridge(libraryPath: libraryPath, configDirectory: config.path)
    }

    init(libraryPath: String, configDirectory: String) throws {
        guard let handle = dlopen(libraryPath, RTLD_NOW | RTLD_LOCAL) else {
            throw KfrRdBridgeError.libraryUnavailable
        }
        func symbol<T>(_ name: String, _: T.Type) throws -> T {
            guard let address = dlsym(handle, "kfr_rd_" + name) else {
                throw KfrRdBridgeError.missingSymbol("kfr_rd_" + name)
            }
            return unsafeBitCast(address, to: T.self)
        }
        do {
            let version = try symbol("abi_version", Version.self)()
            guard version == 1 else { throw KfrRdBridgeError.unsupportedVersion(version) }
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
            sendSessionFiles = try symbol("session_send_files_json", SendJSON.self)
            guard !configDirectory.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
            try Self.check(initialize(configDirectory), "初始化 RustDesk")
            library = handle
            shutdown = nativeShutdown
        } catch {
            dlclose(handle)
            throw error
        }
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

    func observeEvents(_ observer: @escaping @Sendable (KfrRdEvent) -> Void) -> UUID { events.add(observer) }

    func removeEventObserver(_ id: UUID) { events.remove(id) }

    func serverConfig() throws -> RustDeskServerConfig {
        try call("get_server_config")
    }

    func saveServerConfig(_ config: RustDeskServerConfig) throws -> RustDeskServerConfig {
        try call("set_server_config", json: Self.json(config))
    }

    func localIdentity() throws -> KfrRdLocalIdentity { try call("get_local_identity") }

    func call<T: Decodable>(_ method: String, json: String = "{}") throws -> T {
        guard !method.utf8.contains(0), !json.utf8.contains(0) else { throw KfrRdBridgeError.invalidText }
        let operation = switch method {
        case "get_server_config": "读取服务器配置"
        case "set_server_config": "保存服务器配置"
        case "get_local_identity": "读取本机 ID"
        case "refresh_one_time_password": "刷新一次性密码"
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
    func sendFiles(_ session: UInt64, _ paths: [String]) throws {
        try Self.check(sendSessionFiles(session, Self.json(paths)), "发送文件")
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
            if T.self == RustDeskServerConfig.self { decoder.keyDecodingStrategy = .useDefaultKeys }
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
    private var bridge: KfrRdBridge?

    func connection() throws -> KfrRdBridge {
        if let bridge { return bridge }
        let loaded = try KfrRdBridge.load()
        bridge = loaded
        return loaded
    }

    func serverConfig() throws -> RustDeskServerConfig { try connection().serverConfig() }

    func saveServerConfig(_ config: RustDeskServerConfig) throws -> RustDeskServerConfig {
        try connection().saveServerConfig(config)
    }

    func localIdentity(rotatePassword: Bool) throws -> KfrRdLocalIdentity {
        let bridge = try connection()
        guard rotatePassword else { return try bridge.localIdentity() }
        let refreshed: KfrRdPassword = try bridge.call("refresh_one_time_password")
        let identity = try bridge.localIdentity()
        return KfrRdLocalIdentity(deviceId: identity.deviceId,
            oneTimePassword: refreshed.oneTimePassword, onlineState: identity.onlineState)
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
