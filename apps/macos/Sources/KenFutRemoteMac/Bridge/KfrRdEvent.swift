import Foundation

struct KfrRdEvent: Decodable, Sendable {
    enum Kind: String, Decodable, Sendable {
        case onlineState = "online_state"
        case peersChanged = "peers_changed"
        case sessionState = "session_state"
        case routeChanged = "route_changed"
        case displays, cursor, clipboard, quality
        case cursorShape = "cursor_shape"
        case cursorVisibility = "cursor_visibility"
        case fileProgress = "file_progress"
        case assemblyInstallProgress = "assembly_install_progress"
        case incomingRequest = "incoming_request"
        case incomingConnected = "incoming_connected"
        case incomingClosed = "incoming_closed"
        case sessionTwoFactorRequired = "session_2fa_required"
        case sessionPasswordRequired = "session_password_required"
        case fsDirList = "fs_dir_list"
        case fsJobProgress = "fs_job_progress"
        case fsOverrideConfirm = "fs_override_confirm"
        case terminalOutput = "terminal_output"
        case clipboardImage = "clipboard_image"
        case privacyMode = "privacy_mode"
        case permissionChanged = "permission_changed"
        case blockInputState = "block_input_state"
        case adaptSize = "adapt_size"
    }

    enum Payload: Sendable {
        case incomingRequest(KfrRdIncomingPeer)
        case incomingConnected(KfrRdIncomingPeer)
        case incomingClosed(KfrRdIncomingClosure)
        case authentication(KfrRdAuthenticationChallenge)
        case directory(KfrRdDirectory)
        case fileJob(KfrRdFileJob)
        case fileOverride(KfrRdFileOverride)
        case terminal(KfrRdTerminalOutput)
        case cursorShape(KfrRdCursorShape)
        case quality(KfrRdSessionStats)
        case assemblyInstallProgress(AssemblyInstallProgress)
    }

    let type: Kind
    let sessionHandle: UInt64?
    let onlineState: KfrRdOnlineState?
    let state: String?
    let reconnectAttempt: Int?
    let reconnectMaxAttempts: Int?
    let reconnectReason: String?
    let routeTag: String?
    let engineFallbackReason: String?
    let displays: [RemoteDisplayDescriptor]?
    let activeIndex: UInt32?
    let shape: String?
    let visible: Bool?
    let text: String?
    let pngBase64: String?
    let name: String?
    let enabled: Bool?
    let percent: Int?
    let errorCode: String?
    let errorMessage: String?
    let errorDetail: String?
    let verboseMode: Bool?
    let diagnosticReport: String?
    let payload: Payload?

    private enum CodingKeys: String, CodingKey {
        case type, state, displays, shape, visible, text, percent, handle, title, prompt, attempt, reason
        case name, enabled
        case pngBase64 = "png_base64"
        case canRemember = "can_remember"
        case maxAttempts = "max_attempts"
        case isRetry = "is_retry"
        case sessionHandle = "session_handle"
        case onlineState = "online_state"
        case routeTag = "route_tag"
        case engineFallbackReason = "engine_fallback_reason"
        case activeIndex = "active_index"
        case errorCode = "error_code"
        case errorMessage = "error_message"
        case errorDetail = "error_detail"
        case verboseMode = "verbose_mode"
        case diagnosticReport = "diagnostic_report"
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        type = try values.decode(Kind.self, forKey: .type)
        switch type {
        case .sessionTwoFactorRequired, .sessionPasswordRequired, .fsDirList, .fsJobProgress,
             .fsOverrideConfirm, .terminalOutput:
            sessionHandle = try values.decode(UInt64.self, forKey: .handle)
        default:
            sessionHandle = try values.decodeIfPresent(UInt64.self, forKey: .sessionHandle)
        }
        onlineState = try values.decodeIfPresent(KfrRdOnlineState.self, forKey: .onlineState)
        let decodedState = try values.decodeIfPresent(String.self, forKey: .state)
        state = decodedState
        let reconnecting = type == .sessionState && decodedState == "reconnecting"
        reconnectAttempt = reconnecting ? try values.decodeIfPresent(Int.self, forKey: .attempt) : nil
        reconnectMaxAttempts = reconnecting ? try values.decodeIfPresent(Int.self, forKey: .maxAttempts) : nil
        reconnectReason = reconnecting ? try values.decodeIfPresent(String.self, forKey: .reason) : nil
        routeTag = try values.decodeIfPresent(String.self, forKey: .routeTag)
        engineFallbackReason = try values.decodeIfPresent(String.self, forKey: .engineFallbackReason)
        displays = try values.decodeIfPresent([RemoteDisplayDescriptor].self, forKey: .displays)
        activeIndex = try values.decodeIfPresent(UInt32.self, forKey: .activeIndex)
        shape = try values.decodeIfPresent(String.self, forKey: .shape)
        visible = try values.decodeIfPresent(Bool.self, forKey: .visible)
        text = try values.decodeIfPresent(String.self, forKey: .text)
        pngBase64 = try values.decodeIfPresent(String.self, forKey: .pngBase64)
        name = try values.decodeIfPresent(String.self, forKey: .name)
        enabled = try values.decodeIfPresent(Bool.self, forKey: .enabled)
        percent = try values.decodeIfPresent(Int.self, forKey: .percent)
        errorCode = try values.decodeIfPresent(String.self, forKey: .errorCode)
        errorMessage = try values.decodeIfPresent(String.self, forKey: .errorMessage)
        errorDetail = try values.decodeIfPresent(String.self, forKey: .errorDetail)
        verboseMode = try values.decodeIfPresent(Bool.self, forKey: .verboseMode)
        diagnosticReport = try values.decodeIfPresent(String.self, forKey: .diagnosticReport)
        payload = switch type {
        case .assemblyInstallProgress: .assemblyInstallProgress(try AssemblyInstallProgress(from: decoder))
        case .incomingRequest: .incomingRequest(try KfrRdIncomingPeer(from: decoder))
        case .incomingConnected: .incomingConnected(try KfrRdIncomingPeer(from: decoder))
        case .incomingClosed: .incomingClosed(try KfrRdIncomingClosure(from: decoder))
        case .sessionTwoFactorRequired, .sessionPasswordRequired:
            .authentication(KfrRdAuthenticationChallenge(
                title: try values.decode(String.self, forKey: .title),
                text: try values.decode(String.self, forKey: .text),
                isTwoFactor: type == .sessionTwoFactorRequired,
                isRetry: type == .sessionPasswordRequired ? try values.decode(Bool.self, forKey: .isRetry) : false,
                canRemember: nil
            ))
        case .sessionState where decodedState == "auth_required" || decodedState == "two_factor_required":
            .authentication(KfrRdAuthenticationChallenge(
                title: decodedState == "two_factor_required" ? "两步验证" : "设备密码",
                text: try values.decodeIfPresent(String.self, forKey: .prompt) ?? "",
                isTwoFactor: decodedState == "two_factor_required",
                isRetry: try values.decodeIfPresent(Bool.self, forKey: .isRetry) ?? false,
                canRemember: try values.decodeIfPresent(Bool.self, forKey: .canRemember)
            ))
        case .fsDirList: .directory(try KfrRdDirectory(from: decoder))
        case .fsJobProgress: .fileJob(try KfrRdFileJob(from: decoder))
        case .fsOverrideConfirm: .fileOverride(try KfrRdFileOverride(from: decoder))
        case .terminalOutput: .terminal(try KfrRdTerminalOutput(from: decoder))
        case .cursorShape: .cursorShape(try KfrRdCursorShape(from: decoder))
        case .quality: .quality(try KfrRdSessionStats(from: decoder))
        default: nil
        }
    }
}

struct KfrRdIncomingPeer: Decodable, Identifiable, Sendable {
    let connectionId: UInt32
    let peerId: String
    let name: String
    let ip: String
    let authorized: Bool?

    var id: UInt32 { connectionId }

    private enum CodingKeys: String, CodingKey {
        case connectionId = "conn_id"
        case peerId = "peer_id"
        case name, ip, authorized
    }
}

struct KfrRdIncomingClosure: Decodable, Sendable {
    let connectionId: UInt32
    let peerId: String

    private enum CodingKeys: String, CodingKey {
        case connectionId = "conn_id"
        case peerId = "peer_id"
    }
}

enum KfrRdIncomingAction: String, Sendable {
    case accept, reject, disconnect

    var label: String {
        switch self {
        case .accept: "接受"
        case .reject: "拒绝"
        case .disconnect: "立即断开"
        }
    }
}

struct KfrRdAuthenticationChallenge: Identifiable, Sendable {
    let id = UUID()
    let title: String
    let text: String
    let isTwoFactor: Bool
    let isRetry: Bool
    let canRemember: Bool?
}

public struct KfrRdCursorShape: Decodable, Equatable, Sendable {
    public let cursorId: UInt64
    public let hotx: Int
    public let hoty: Int
    public let width: Int
    public let height: Int
    public let colorsBase64: String

    private enum CodingKeys: String, CodingKey {
        case cursorId = "cursor_id"
        case hotx, hoty, width, height
        case colorsBase64 = "colors_base64"
    }

    public init(cursorId: UInt64, hotx: Int, hoty: Int, width: Int, height: Int, colorsBase64: String) {
        self.cursorId = cursorId
        self.hotx = hotx
        self.hoty = hoty
        self.width = width
        self.height = height
        self.colorsBase64 = colorsBase64
    }
}
