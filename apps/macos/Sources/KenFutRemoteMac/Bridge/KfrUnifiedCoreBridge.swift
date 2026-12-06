// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Thin Swift wrapper over shared Rust `kfr-core` (`libkfr_core.dylib`) unified single-directory
// state store (`kfr-state.json` + `identity/`), single-port `:52888` ALPN-multiplexed host,
// and zero-code Ed25519 unattended pairing (`PublicKeyAuth`), mirroring `KfrUnifiedStoreClient.cs`.

import Darwin
import Foundation

public struct StoreInfoDTO: Codable, Sendable, Equatable {
    public let data_dir: String
    public let state_path: String
    public let identity_dir: String
    public let cert_path: String
    public let key_path: String
    public let spki_sha256_hex: String
    public let ed25519_pub_hex: String
    public let local_device_id: String
}

public struct KfrPreferencesDTO: Codable, Sendable, Equatable {
    public var language: String
    public var preferred_codec: String
    public var target_fps: UInt16
    public var bitrate_mbps: UInt16
    public var allow_remote_assist: Bool
    public var allow_unattended_paired: Bool
    public var assist_code_policy: String
    public var custom_assist_code: String
    public var server_url: String
    public var force_relay: Bool
    public var onboarding_completed: Bool
    public var diagnostics_opt_in: Bool

    public static let `default` = KfrPreferencesDTO(
        language: "zh-CN",
        preferred_codec: "hevc",
        target_fps: 144,
        bitrate_mbps: 50,
        allow_remote_assist: false,
        allow_unattended_paired: true,
        assist_code_policy: "temp_only",
        custom_assist_code: "",
        server_url: "",
        force_relay: false,
        onboarding_completed: false,
        diagnostics_opt_in: false
    )

    public init(
        language: String,
        preferred_codec: String,
        target_fps: UInt16,
        bitrate_mbps: UInt16,
        allow_remote_assist: Bool,
        allow_unattended_paired: Bool,
        assist_code_policy: String,
        custom_assist_code: String,
        server_url: String,
        force_relay: Bool = false,
        onboarding_completed: Bool,
        diagnostics_opt_in: Bool
    ) {
        self.language = language
        self.preferred_codec = preferred_codec
        self.target_fps = target_fps
        self.bitrate_mbps = bitrate_mbps
        self.allow_remote_assist = allow_remote_assist
        self.allow_unattended_paired = allow_unattended_paired
        self.assist_code_policy = assist_code_policy
        self.custom_assist_code = custom_assist_code
        self.server_url = server_url
        self.force_relay = force_relay
        self.onboarding_completed = onboarding_completed
        self.diagnostics_opt_in = diagnostics_opt_in
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.language = try c.decodeIfPresent(String.self, forKey: .language) ?? "zh-CN"
        self.preferred_codec = try c.decodeIfPresent(String.self, forKey: .preferred_codec) ?? "hevc"
        self.target_fps = try c.decodeIfPresent(UInt16.self, forKey: .target_fps) ?? 144
        self.bitrate_mbps = try c.decodeIfPresent(UInt16.self, forKey: .bitrate_mbps) ?? 50
        self.allow_remote_assist = try c.decodeIfPresent(Bool.self, forKey: .allow_remote_assist) ?? false
        self.allow_unattended_paired = try c.decodeIfPresent(Bool.self, forKey: .allow_unattended_paired) ?? true
        self.assist_code_policy = try c.decodeIfPresent(String.self, forKey: .assist_code_policy) ?? "temp_only"
        self.custom_assist_code = try c.decodeIfPresent(String.self, forKey: .custom_assist_code) ?? ""
        self.server_url = try c.decodeIfPresent(String.self, forKey: .server_url) ?? ""
        self.force_relay = try c.decodeIfPresent(Bool.self, forKey: .force_relay) ?? false
        self.onboarding_completed = try c.decodeIfPresent(Bool.self, forKey: .onboarding_completed) ?? false
        self.diagnostics_opt_in = try c.decodeIfPresent(Bool.self, forKey: .diagnostics_opt_in) ?? false
    }
}

public struct SavedDirectHostDTO: Codable, Sendable, Equatable, Identifiable {
    public let id: String
    public let endpoint: String
    public let display_name: String
    public let platform: String
    public let spki_sha256_hex: String
    public let paired: Bool
    public let added_at_unix: UInt64
    public let last_connected_unix: UInt64
}

public struct PairedClientRecordDTO: Codable, Sendable, Equatable, Identifiable {
    public var id: String { ed25519_pub_hex }
    public let client_device_id: String
    public let display_name: String
    public let platform: String
    public let ed25519_pub_hex: String
    public let paired_at_unix: UInt64
    public let last_seen_unix: UInt64
}

public struct KfrAppStateDTO: Codable, Sendable, Equatable {
    public let schema_version: UInt32
    public let local_device_id: String
    public let local_display_name: String
    public var preferences: KfrPreferencesDTO
    public var saved_hosts: [SavedDirectHostDTO]
    public var paired_clients: [PairedClientRecordDTO]
}

public struct UnifiedHostStatusDTO: Codable, Sendable, Equatable {
    public let running: Bool
    public let bind_addr: String
    public let spki_sha256_hex: String
    public let ed25519_pub_hex: String
    public let allow_remote_assist: Bool
    public let allow_unattended_paired: Bool
    public let paired_clients_count: Int
}

/// `kfr_stream.h` 的 `KFR_PERM_*` 能力位，同时驱动 `kfr_core_host_set_permissions` 与设置界面的开关。
public enum HostPermission: UInt16, CaseIterable, Sendable, Identifiable {
    case view = 0x0001
    case input = 0x0002
    case audio = 0x0004
    case clipboard = 0x0008
    case fileTransfer = 0x0010
    case portForward = 0x0020
    case privacyMode = 0x0040

    public static let allBits: UInt16 = 0x007F

    public var id: UInt16 { rawValue }

    /// 界面只提供可远程授予的能力开关；画面查看是被控的前提，始终保留。
    public static let toggleable: [HostPermission] = [
        .input, .audio, .clipboard, .fileTransfer, .portForward, .privacyMode,
    ]

    public var title: String {
        switch self {
        case .view: "查看画面"
        case .input: "键鼠控制"
        case .audio: "声音"
        case .clipboard: "剪贴板"
        case .fileTransfer: "文件传输"
        case .portForward: "端口映射"
        case .privacyMode: "隐私屏"
        }
    }

    public var consequence: String {
        switch self {
        case .view: "允许对方看到本机画面。"
        case .input: "允许对方操作本机鼠标与键盘；关闭后对方只能看画面。"
        case .audio: "允许对方听到本机系统声音；关闭后对方立即静音。"
        case .clipboard: "允许双方复制粘贴文本；关闭后剪贴板不再互传。"
        case .fileTransfer: "允许对方在本机读写共享文件；关闭后文件传输请求被拒绝。"
        case .portForward: "允许对方在本机建立端口转发；关闭后已建立的转发被切断。"
        case .privacyMode: "允许对方开启隐私屏遮挡本机显示器；关闭后对方无法开启。"
        }
    }

    /// 把权限位翻译成中文名称列表，用于向用户说明本次撤销了哪些能力。
    public static func titles(for mask: UInt16) -> String {
        let names = allCases.filter { mask & $0.rawValue != 0 }.map(\.title)
        return names.isEmpty ? "无" : names.joined(separator: "、")
    }
}

/// Mirrors Rust `kfr_protocol::extensions::media::HostMediaCapabilities`, including the static-FPS
/// value the host actually negotiated after clamping the native shell's request to 1..15.
public struct HostMediaCapabilitiesDTO: Codable, Sendable, Equatable {
    public let codecs: [String]
    public let allow_chroma_444: Bool
    public let allow_hdr10: Bool
    public let max_fps: UInt16
    public let default_static_fps: UInt16
    public let audio_bitrate_bps: UInt32
}

public struct DirectConnectResultDTO: Codable, Sendable, Equatable {
    public let ok: Bool
    public let accepted: Bool
    public let paired: Bool
    public let needs_passcode: Bool
    public let endpoint: String
    public let media_endpoint: String
    public let host_display_name: String
    public let host_platform: String
    public let spki_sha256_hex: String
    public let session_id: String?
    public let reason: String?
    public let error: String?
}

public struct HostProbeResultDTO: Codable, Sendable, Equatable {
    public let endpoint: String
    public let online: Bool
    public let rtt_ms: UInt32?
    public let spki_match: Bool
    public let error: String?
}

/// Owns a live `KfrCoreStoreHandle*` from `libkfr_core.dylib` and exposes all unified single-port
/// `:52888` store, host, and direct-connect C ABI operations.
public final class KfrUnifiedCoreBridge: @unchecked Sendable {
    private typealias FnStoreOpen = @convention(c) (UnsafePointer<CChar>?) -> UnsafeMutableRawPointer?
    private typealias FnStoreClose = @convention(c) (UnsafeMutableRawPointer?) -> Void
    private typealias FnStoreJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnStoreMutJson = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>?) -> Int32
    private typealias FnStringFree = @convention(c) (UnsafeMutablePointer<CChar>?) -> Void

    private typealias FnHostStart = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt8, UnsafePointer<CChar>?,
        UInt32, UInt32, UInt16, UInt8, UInt16, UInt16,
        RustCoreDynamicClient.MediaInputCallback?, RustCoreDynamicClient.MediaHostSessionCallback?,
        UnsafeMutableRawPointer?, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> UnsafeMutableRawPointer?
    private typealias FnHostSetConfig = @convention(c) (
        UnsafeMutableRawPointer?, UInt8, UInt8, UInt8, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostSetPermissions = @convention(c) (UnsafeMutableRawPointer?, UInt16) -> UInt16
    private typealias FnHostGrantedPermissions = @convention(c) (UnsafeMutableRawPointer?) -> UInt16
    private typealias FnHostCapabilitiesJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnHostSendFrame = @convention(c) (
        UnsafeMutableRawPointer?, UInt64, UInt64, UInt8, UInt8, UInt16, UInt16, UnsafePointer<UInt8>?, UInt32
    ) -> Int32
    private typealias FnHostSendFrameTimed = @convention(c) (
        UnsafeMutableRawPointer?, UInt64, UInt64, UInt8, UInt8, UInt16, UInt16, UnsafePointer<UInt8>?, UInt32,
        UInt64, UInt64, UInt64, UInt64
    ) -> Int32
    private typealias FnHostTimingJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnHostAuthorizeRelaySession = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostAuthorizeRelaySessionScoped = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt16
    ) -> Int32
    private typealias FnHostAttachRelay = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnStoreSignChallengeHex = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, Int64, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnPrepareRelayIdentity = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostSetControlCb = @convention(c) (
        UnsafeMutableRawPointer?, RustCoreDynamicClient.MediaControlCallback?, UnsafeMutableRawPointer?
    ) -> Int32
    private typealias FnHostSendControlJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostSendAudioPcm16 = @convention(c) (
        UnsafeMutableRawPointer?, UInt64, UnsafePointer<Int16>?, UInt32
    ) -> Int32
    private typealias FnHostSetAudioBitrate = @convention(c) (UnsafeMutableRawPointer?, UInt32) -> Int32
    private typealias FnHostStatusJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnHostStop = @convention(c) (UnsafeMutableRawPointer?) -> Void

    private typealias FnDirectConnectJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UInt8, UnsafePointer<CChar>?, UInt8, UInt32
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnDirectConnectWithCandidatesJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt8, UnsafePointer<CChar>?,
        UInt8, UInt32
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnProbeHostJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UInt32
    ) -> UnsafeMutablePointer<CChar>?

    private let lock = NSLock()
    private let rustCore: RustCoreDynamicClient
    private var storeHandle: UnsafeMutableRawPointer?

    private let fnStoreClose: FnStoreClose?
    private let fnStoreInfoJson: FnStoreJson?
    private let fnStoreGetStateJson: FnStoreJson?
    private let fnStoreUpdatePrefs: FnStoreMutJson?
    private let fnStoreUpsertHost: FnStoreMutJson?
    private let fnStoreRemoveHost: FnStoreMutJson?
    private let fnStoreRevokePaired: FnStoreMutJson?
    private let fnHostStart: FnHostStart?
    private let fnHostSetConfig: FnHostSetConfig?
    private let fnHostSetPermissions: FnHostSetPermissions?
    private let fnHostGrantedPermissions: FnHostGrantedPermissions?
    private let fnHostCapabilitiesJson: FnHostCapabilitiesJson?
    private let fnHostSendFrame: FnHostSendFrame?
    private let fnHostSendFrameTimed: FnHostSendFrameTimed?
    private let fnHostTimingJson: FnHostTimingJson?
    private let fnHostAuthorizeRelaySession: FnHostAuthorizeRelaySession?
    private let fnHostAuthorizeRelaySessionScoped: FnHostAuthorizeRelaySessionScoped?
    private let fnHostAttachRelay: FnHostAttachRelay?
    private let fnStoreSignChallengeHex: FnStoreSignChallengeHex?
    private let fnPrepareRelayIdentity: FnPrepareRelayIdentity?
    private let fnHostSetControlCb: FnHostSetControlCb?
    private let fnHostSendControlJson: FnHostSendControlJson?
    private let fnHostSendAudioPcm16: FnHostSendAudioPcm16?
    private let fnHostSetAudioBitrate: FnHostSetAudioBitrate?
    private let fnHostStatusJson: FnHostStatusJson?
    private let fnHostStop: FnHostStop?
    private let fnDirectConnectJson: FnDirectConnectJson?
    private let fnDirectConnectWithCandidatesJson: FnDirectConnectWithCandidatesJson?
    private let fnProbeHostJson: FnProbeHostJson?
    private let fnStringFree: FnStringFree?

    public let isOpen: Bool
    public let openError: String?
    public let info: StoreInfoDTO?

    public init(rustCore: RustCoreDynamicClient, dataDirOverride: String? = nil) {
        self.rustCore = rustCore
        guard let lib = rustCore.rawDylibHandle else {
            self.storeHandle = nil
            self.fnStoreClose = nil
            self.fnStoreInfoJson = nil
            self.fnStoreGetStateJson = nil
            self.fnStoreUpdatePrefs = nil
            self.fnStoreUpsertHost = nil
            self.fnStoreRemoveHost = nil
            self.fnStoreRevokePaired = nil
            self.fnHostStart = nil
            self.fnHostSetConfig = nil
            self.fnHostSetPermissions = nil
            self.fnHostGrantedPermissions = nil
            self.fnHostCapabilitiesJson = nil
            self.fnHostSendFrame = nil
            self.fnHostSendFrameTimed = nil
            self.fnHostTimingJson = nil
            self.fnHostAuthorizeRelaySession = nil
            self.fnHostAuthorizeRelaySessionScoped = nil
            self.fnHostAttachRelay = nil
            self.fnStoreSignChallengeHex = nil
            self.fnPrepareRelayIdentity = nil
            self.fnHostSetControlCb = nil
            self.fnHostSendControlJson = nil
            self.fnHostSendAudioPcm16 = nil
            self.fnHostSetAudioBitrate = nil
            self.fnHostStatusJson = nil
            self.fnHostStop = nil
            self.fnDirectConnectJson = nil
            self.fnDirectConnectWithCandidatesJson = nil
            self.fnProbeHostJson = nil
            self.fnStringFree = nil
            self.isOpen = false
            self.openError = "未加载 libkfr_core.dylib，无法打开统一状态仓库"
            self.info = nil
            return
        }

        func sym<T>(_ name: String, as type: T.Type) -> T? {
            guard let ptr = dlsym(lib, name) else { return nil }
            return unsafeBitCast(ptr, to: T.self)
        }

        let fnOpen = sym("kfr_core_store_open", as: FnStoreOpen.self)
        self.fnStoreClose = sym("kfr_core_store_close", as: FnStoreClose.self)
        self.fnStoreInfoJson = sym("kfr_core_store_info_json", as: FnStoreJson.self)
        self.fnStoreGetStateJson = sym("kfr_core_store_get_state_json", as: FnStoreJson.self)
        self.fnStoreUpdatePrefs = sym("kfr_core_store_update_preferences_json", as: FnStoreMutJson.self)
        self.fnStoreUpsertHost = sym("kfr_core_store_upsert_host_json", as: FnStoreMutJson.self)
        self.fnStoreRemoveHost = sym("kfr_core_store_remove_host", as: FnStoreMutJson.self)
        self.fnStoreRevokePaired = sym("kfr_core_store_revoke_paired_client", as: FnStoreMutJson.self)
        self.fnHostStart = sym("kfr_core_host_start", as: FnHostStart.self)
        self.fnHostSetConfig = sym("kfr_core_host_set_assist_config", as: FnHostSetConfig.self)
        self.fnHostSetPermissions = sym("kfr_core_host_set_permissions", as: FnHostSetPermissions.self)
        self.fnHostGrantedPermissions = sym("kfr_core_host_granted_permissions", as: FnHostGrantedPermissions.self)
        self.fnHostCapabilitiesJson = sym("kfr_core_host_capabilities_json", as: FnHostCapabilitiesJson.self)
        self.fnHostSendFrame = sym("kfr_core_host_send_frame", as: FnHostSendFrame.self)
        self.fnHostSendFrameTimed = sym("kfr_core_host_send_frame_timed", as: FnHostSendFrameTimed.self)
        self.fnHostTimingJson = sym("kfr_core_host_timing_json", as: FnHostTimingJson.self)
        self.fnHostAuthorizeRelaySession = sym("kfr_core_host_authorize_relay_session", as: FnHostAuthorizeRelaySession.self)
        self.fnHostAuthorizeRelaySessionScoped = sym("kfr_core_host_authorize_relay_session_scoped", as: FnHostAuthorizeRelaySessionScoped.self)
        self.fnHostAttachRelay = sym("kfr_core_host_attach_relay", as: FnHostAttachRelay.self)
        self.fnStoreSignChallengeHex = sym("kfr_core_store_sign_signal_challenge_hex", as: FnStoreSignChallengeHex.self)
        self.fnPrepareRelayIdentity = sym("kfr_core_prepare_relay_identity", as: FnPrepareRelayIdentity.self)
        self.fnHostSetControlCb = sym("kfr_core_host_set_control_callback", as: FnHostSetControlCb.self)
        self.fnHostSendControlJson = sym("kfr_core_host_send_control_json", as: FnHostSendControlJson.self)
        self.fnHostSendAudioPcm16 = sym("kfr_core_host_send_audio_pcm16", as: FnHostSendAudioPcm16.self)
        self.fnHostSetAudioBitrate = sym("kfr_core_host_set_audio_bitrate", as: FnHostSetAudioBitrate.self)
        self.fnHostStatusJson = sym("kfr_core_host_status_json", as: FnHostStatusJson.self)
        self.fnHostStop = sym("kfr_core_host_stop", as: FnHostStop.self)
        self.fnDirectConnectJson = sym("kfr_core_direct_connect_json", as: FnDirectConnectJson.self)
        self.fnDirectConnectWithCandidatesJson = sym("kfr_core_direct_connect_with_candidates_json", as: FnDirectConnectWithCandidatesJson.self)
        self.fnProbeHostJson = sym("kfr_core_probe_host_json", as: FnProbeHostJson.self)
        self.fnStringFree = sym("kfr_core_string_free", as: FnStringFree.self)

        guard let fnOpen, fnStoreClose != nil, fnStringFree != nil else {
            self.storeHandle = nil
            self.isOpen = false
            self.openError = "libkfr_core.dylib 缺少统一存储 C ABI 符号，请重新构建"
            self.info = nil
            return
        }

        let handle: UnsafeMutableRawPointer? = if let dir = dataDirOverride, !dir.isEmpty {
            dir.withCString { fnOpen($0) }
        } else {
            fnOpen(nil)
        }
        self.storeHandle = handle
        self.isOpen = (handle != nil)
        if let handle {
            let ptr = self.fnStoreInfoJson?(handle)
            self.info = Self.decodeAndFree(ptr, free: self.fnStringFree)
            self.openError = nil
        } else {
            self.info = nil
            self.openError = "kfr_core_store_open 返回空句柄（请检查目录权限或证书完整性）"
        }
    }

    deinit {
        lock.lock()
        let h = storeHandle
        storeHandle = nil
        lock.unlock()
        if let h {
            fnStoreClose?(h)
        }
    }

    public func getState() -> KfrAppStateDTO? {
        lock.lock()
        let h = storeHandle
        lock.unlock()
        guard let h, let fnStoreGetStateJson else { return nil }
        return Self.decodeAndFree(fnStoreGetStateJson(h), free: fnStringFree)
    }

    @discardableResult
    public func updatePreferences(_ prefs: KfrPreferencesDTO) -> Bool {
        lock.lock()
        let h = storeHandle
        lock.unlock()
        guard let h, let fnStoreUpdatePrefs,
              let data = try? JSONEncoder().encode(prefs),
              let json = String(data: data, encoding: .utf8)
        else { return false }
        return json.withCString { fnStoreUpdatePrefs(h, $0) } == 0
    }

    @discardableResult
    public func upsertHost(_ host: SavedDirectHostDTO) -> Bool {
        lock.lock()
        let h = storeHandle
        lock.unlock()
        guard let h, let fnStoreUpsertHost,
              let data = try? JSONEncoder().encode(host),
              let json = String(data: data, encoding: .utf8)
        else { return false }
        return json.withCString { fnStoreUpsertHost(h, $0) } == 0
    }

    @discardableResult
    public func removeHost(_ endpointOrId: String) -> Bool {
        lock.lock()
        let h = storeHandle
        lock.unlock()
        guard let h, let fnStoreRemoveHost else { return false }
        return endpointOrId.withCString { fnStoreRemoveHost(h, $0) } == 0
    }

    @discardableResult
    public func revokePairedClient(_ ed25519PubHex: String) -> Bool {
        lock.lock()
        let h = storeHandle
        lock.unlock()
        guard let h, let fnStoreRevokePaired else { return false }
        return ed25519PubHex.withCString { fnStoreRevokePaired(h, $0) } == 0
    }

    /// Starts the single-port (`:52888`) ALPN-multiplexed host (auth/pairing + E2EE media on ONE cert).
    /// `permissions` is the initial capability bitmap (KFR_PERM_*) and `staticFps` the static-content
    /// capture rate (0 lets the Rust host apply its own default of 1..15).
    public func startHost(
        bindAddr: String = "0.0.0.0:52888",
        displayName: String,
        tempPasscode: String,
        nativeWidth: UInt32,
        nativeHeight: UInt32,
        maxFps: UInt16,
        codecsMask: UInt8,
        permissions: UInt16,
        staticFps: UInt16,
        onInput: RustCoreDynamicClient.MediaInputCallback?,
        onSession: RustCoreDynamicClient.MediaHostSessionCallback?,
        userCtx: UnsafeMutableRawPointer?
    ) -> (handle: UnsafeMutableRawPointer?, error: String?) {
        lock.lock()
        let store = storeHandle
        lock.unlock()
        guard let store, let fnHostStart else {
            return (nil, openError ?? "统一状态库未就绪")
        }
        var errPtr: UnsafeMutablePointer<CChar>?
        let handle = bindAddr.withCString { bPtr in
            displayName.withCString { nPtr in
                tempPasscode.withCString { pPtr in
                    fnHostStart(
                        store, bPtr, nPtr, 1, pPtr, // platform_code 1 = macOS
                        nativeWidth, nativeHeight, maxFps, codecsMask, permissions, staticFps,
                        onInput, onSession, userCtx, &errPtr
                    )
                }
            }
        }
        var errMsg: String?
        if let errPtr {
            errMsg = String(cString: errPtr)
            fnStringFree?(errPtr)
        }
        return (handle, errMsg)
    }

    /// Replaces the granted capability bitmap live. Returns the newly revoked bits so the UI can
    /// explain exactly which remote capability stopped working, or nil when the symbol is missing.
    public func setHostPermissions(
        hostHandle: UnsafeMutableRawPointer,
        permissions: UInt16
    ) -> UInt16? {
        guard let fnHostSetPermissions else { return nil }
        return fnHostSetPermissions(hostHandle, permissions)
    }

    /// Bitmap the host is currently enforcing; read back on load so toggles reflect reality.
    public func grantedHostPermissions(hostHandle: UnsafeMutableRawPointer) -> UInt16? {
        guard let fnHostGrantedPermissions else { return nil }
        return fnHostGrantedPermissions(hostHandle)
    }

    /// Negotiated codec/chroma/HDR/FPS capabilities, including the clamped `default_static_fps`.
    public func hostCapabilities(hostHandle: UnsafeMutableRawPointer) -> HostMediaCapabilitiesDTO? {
        guard let fnHostCapabilitiesJson else { return nil }
        return Self.decodeAndFree(fnHostCapabilitiesJson(hostHandle), free: fnStringFree)
    }

    /// Re-installs the host Opus encoder at `bitrateBps` (6000..510000). Returns the C ABI status.
    @discardableResult
    public func setHostAudioBitrate(
        hostHandle: UnsafeMutableRawPointer,
        bitrateBps: UInt32
    ) -> Int32 {
        guard let fnHostSetAudioBitrate else { return -99 }
        return fnHostSetAudioBitrate(hostHandle, bitrateBps)
    }

    @discardableResult
    public func setHostAssistConfig(
        hostHandle: UnsafeMutableRawPointer,
        allowRemoteAssist: Bool,
        allowUnattendedPaired: Bool,
        policyCode: UInt8,
        tempPasscode: String,
        customPasscode: String
    ) -> Bool {
        guard let fnHostSetConfig else { return false }
        return tempPasscode.withCString { tPtr in
            customPasscode.withCString { cPtr in
                fnHostSetConfig(
                    hostHandle,
                    allowRemoteAssist ? 1 : 0,
                    allowUnattendedPaired ? 1 : 0,
                    policyCode,
                    tPtr,
                    cPtr
                ) == 0
            }
        }
    }

    @discardableResult
    public func sendHostFrame(
        hostHandle: UnsafeMutableRawPointer,
        frameId: UInt64,
        ptsUs: UInt64,
        codec: UInt8,
        flags: UInt8,
        width: UInt16,
        height: UInt16,
        payload: Data
    ) -> Int32 {
        guard let fnHostSendFrame else { return -99 }
        return payload.withUnsafeBytes { raw in
            let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            return fnHostSendFrame(hostHandle, frameId, ptsUs, codec, flags, width, height, ptr, UInt32(payload.count))
        }
    }

    @discardableResult
    public func sendHostFrameTimed(
        hostHandle: UnsafeMutableRawPointer,
        frameId: UInt64,
        ptsUs: UInt64,
        codec: UInt8,
        flags: UInt8,
        width: UInt16,
        height: UInt16,
        payload: Data,
        captureStartUs: UInt64,
        captureDoneUs: UInt64,
        encodeStartUs: UInt64,
        encodeDoneUs: UInt64
    ) -> Int32 {
        guard let fnHostSendFrameTimed else {
            return sendHostFrame(
                hostHandle: hostHandle, frameId: frameId, ptsUs: ptsUs,
                codec: codec, flags: flags, width: width, height: height, payload: payload
            )
        }
        return payload.withUnsafeBytes { raw in
            let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self)
            return fnHostSendFrameTimed(
                hostHandle, frameId, ptsUs, codec, flags, width, height, ptr, UInt32(payload.count),
                captureStartUs, captureDoneUs, encodeStartUs, encodeDoneUs
            )
        }
    }

    public func hostTimingSnapshot(hostHandle: UnsafeMutableRawPointer) -> MediaTimingSnapshotDTO? {
        guard let fnHostTimingJson else { return nil }
        return Self.decodeAndFree(fnHostTimingJson(hostHandle), free: fnStringFree)
    }

    @discardableResult
    public func authorizeHostRelaySession(
        hostHandle: UnsafeMutableRawPointer,
        sessionId: String,
        clientDeviceId: String,
        clientEd25519PubHex: String,
        maxPermissions: UInt16 = 0x01FF
    ) -> Int32 {
        return sessionId.withCString { sidPtr in
            clientDeviceId.withCString { cidPtr in
                clientEd25519PubHex.withCString { pubPtr in
                    if let fnHostAuthorizeRelaySessionScoped {
                        return fnHostAuthorizeRelaySessionScoped(
                            hostHandle, sidPtr, cidPtr, pubPtr, maxPermissions
                        )
                    }
                    // 旧版动态库缺少带权限上限的导出符号：受限会话必须拒绝接入，禁止降级放行完整权限。
                    guard maxPermissions == 0x01FF, let fnHostAuthorizeRelaySession else {
                        return -11
                    }
                    return fnHostAuthorizeRelaySession(hostHandle, sidPtr, cidPtr, pubPtr)
                }
            }
        }
    }

    @discardableResult
    public func attachHostRelay(
        hostHandle: UnsafeMutableRawPointer,
        relayAddr: String,
        ticketIdHex: String,
        relaySpkiPinHex: String
    ) -> Int32 {
        guard let fnHostAttachRelay else { return -99 }
        return relayAddr.withCString { addrPtr in
            ticketIdHex.withCString { tickPtr in
                relaySpkiPinHex.withCString { pinPtr in
                    fnHostAttachRelay(hostHandle, addrPtr, tickPtr, pinPtr)
                }
            }
        }
    }

    public func signSignalChallengeHex(
        deviceId: String,
        nonceHex: String,
        expiresAtUnix: Int64,
        candidatesJson: String = "[]"
    ) -> String? {
        let store = lock.withLock { storeHandle }
        guard let store, let fnStoreSignChallengeHex, let fnStringFree else { return nil }
        let ptr: UnsafeMutablePointer<CChar>? = deviceId.withCString { devPtr in
            nonceHex.withCString { noncePtr in
                candidatesJson.withCString { candPtr in
                    fnStoreSignChallengeHex(store, devPtr, noncePtr, expiresAtUnix, candPtr)
                }
            }
        }
        guard let ptr else { return nil }
        defer { fnStringFree(ptr) }
        return String(cString: ptr)
    }

    @discardableResult
    public func prepareRelayIdentity(sessionId: String, hostEd25519PubHex: String) -> Int32 {
        let store = lock.withLock { storeHandle }
        guard let store, let fnPrepareRelayIdentity else { return -99 }
        return sessionId.withCString { sidPtr in
            hostEd25519PubHex.withCString { pubPtr in
                fnPrepareRelayIdentity(store, sidPtr, pubPtr)
            }
        }
    }

    public var mediaTimingNowUs: UInt64 {
        rustCore.mediaTimingNowUs()
    }

    @discardableResult
    public func setHostControlCallback(
        hostHandle: UnsafeMutableRawPointer,
        onControl: RustCoreDynamicClient.MediaControlCallback?,
        userCtx: UnsafeMutableRawPointer?
    ) -> Int32 {
        guard let fnHostSetControlCb else { return -99 }
        return fnHostSetControlCb(hostHandle, onControl, userCtx)
    }

    @discardableResult
    public func sendHostControlJson(
        hostHandle: UnsafeMutableRawPointer,
        json: String
    ) -> Int32 {
        guard let fnHostSendControlJson else { return -99 }
        return json.withCString { fnHostSendControlJson(hostHandle, $0) }
    }

    /// Encodes interleaved 48 kHz stereo PCM16 and sends it as Opus DATAGRAMs. Any chunk length is
    /// accepted because the Rust host re-chunks into 10 ms frames and assigns sequence numbers itself.
    @discardableResult
    public func sendHostAudioPcm16(
        hostHandle: UnsafeMutableRawPointer,
        timestampUs: UInt64,
        samples: [Int16]
    ) -> Int32 {
        guard let fnHostSendAudioPcm16, samples.count >= 2 else { return -99 }
        return samples.withUnsafeBufferPointer { buf in
            fnHostSendAudioPcm16(hostHandle, timestampUs, buf.baseAddress, UInt32(buf.count))
        }
    }

    public func hostStatus(hostHandle: UnsafeMutableRawPointer) -> UnifiedHostStatusDTO? {
        guard let fnHostStatusJson else { return nil }
        return Self.decodeAndFree(fnHostStatusJson(hostHandle), free: fnStringFree)
    }

    public func stopHost(hostHandle: UnsafeMutableRawPointer) {
        fnHostStop?(hostHandle)
    }

    /// Lightweight non-auth QUIC TLS 1.3 reachability & RTT probe executed off the main thread.
    public func probeHost(endpointAddr: String, timeoutMs: UInt32 = 900) async -> HostProbeResultDTO {
        await Task.detached(priority: .utility) { [self] in
            let store = lock.withLock { storeHandle }
            guard let store, let fnProbeHostJson else {
                return HostProbeResultDTO(
                    endpoint: endpointAddr, online: false, rtt_ms: nil, spki_match: false,
                    error: openError ?? "统一状态库未就绪"
                )
            }
            let rawPtr = endpointAddr.withCString { epPtr in
                fnProbeHostJson(store, epPtr, timeoutMs)
            }
            if let dto: HostProbeResultDTO = Self.decodeAndFree(rawPtr, free: fnStringFree) {
                return dto
            }
            return HostProbeResultDTO(
                endpoint: endpointAddr, online: false, rtt_ms: nil, spki_match: false, error: "探测响应解析失败"
            )
        }.value
    }

    /// Runs `kfr_core_direct_connect_with_candidates_json` (LAN + STUN UDP hole-punch candidates) off the caller thread.
    public func directConnectWithCandidates(
        endpointAddr: String,
        stunCandidates: [String],
        sessionTokenHex: String = "0000000000000000",
        passcode: String? = nil,
        pairPermanently: Bool = false,
        clientDisplayName: String = Host.current().localizedName ?? "Mac",
        timeoutMs: UInt32 = 3000
    ) async -> DirectConnectResultDTO {
        await Task.detached(priority: .userInitiated) {
            let store = self.lock.withLock { self.storeHandle }
            guard let store, let fn = self.fnDirectConnectWithCandidatesJson else {
                return DirectConnectResultDTO(
                    ok: false, accepted: false, paired: false, needs_passcode: false,
                    endpoint: endpointAddr, media_endpoint: "", host_display_name: "",
                    host_platform: "", spki_sha256_hex: "", session_id: nil, reason: nil,
                    error: self.openError ?? "统一状态库缺少 STUN 候选直连符号"
                )
            }
            let candidatesJson = (try? String(data: JSONEncoder().encode(stunCandidates), encoding: .utf8)) ?? "[]"
            let ptr: UnsafeMutablePointer<CChar>? = endpointAddr.withCString { epPtr in
                candidatesJson.withCString { candPtr in
                    sessionTokenHex.withCString { tokPtr in
                        clientDisplayName.withCString { namePtr in
                            if let code = passcode, !code.isEmpty {
                                return code.withCString { cPtr in
                                    fn(store, epPtr, candPtr, tokPtr, cPtr, pairPermanently ? 1 : 0, namePtr, 1, timeoutMs)
                                }
                            }
                            return fn(store, epPtr, candPtr, tokPtr, nil, pairPermanently ? 1 : 0, namePtr, 1, timeoutMs)
                        }
                    }
                }
            }
            if let dto: DirectConnectResultDTO = Self.decodeAndFree(ptr, free: self.fnStringFree) {
                return dto
            }
            return DirectConnectResultDTO(
                ok: false, accepted: false, paired: false, needs_passcode: false,
                endpoint: endpointAddr, media_endpoint: "", host_display_name: "",
                host_platform: "", spki_sha256_hex: "", session_id: nil, reason: nil,
                error: "STUN 候选直连响应解析失败"
            )
        }.value
    }

    /// Runs `kfr_core_direct_connect_json` off the caller thread (pass `nil` passcode for zero-code Ed25519 PublicKeyAuth).
    public func directConnect(
        endpointAddr: String,
        passcode: String?,
        pairPermanently: Bool,
        clientDisplayName: String,
        timeoutMs: UInt32 = 4500
    ) async -> DirectConnectResultDTO {
        await Task.detached(priority: .userInitiated) {
            self.directConnectSync(
                endpointAddr: endpointAddr,
                passcode: passcode,
                pairPermanently: pairPermanently,
                clientDisplayName: clientDisplayName,
                timeoutMs: timeoutMs
            )
        }.value
    }

    public func directConnectSync(
        endpointAddr: String,
        passcode: String?,
        pairPermanently: Bool,
        clientDisplayName: String,
        timeoutMs: UInt32 = 4500
    ) -> DirectConnectResultDTO {
        lock.lock()
        let store = storeHandle
        lock.unlock()
        guard let store, let fnDirectConnectJson else {
            return DirectConnectResultDTO(
                ok: false, accepted: false, paired: false, needs_passcode: false,
                endpoint: endpointAddr, media_endpoint: "", host_display_name: "",
                host_platform: "", spki_sha256_hex: "", session_id: nil, reason: nil,
                error: openError ?? "统一状态库未打开"
            )
        }
        let ptr: UnsafeMutablePointer<CChar>? = endpointAddr.withCString { epPtr in
            clientDisplayName.withCString { namePtr in
                if let code = passcode, !code.isEmpty {
                    return code.withCString { cPtr in
                        fnDirectConnectJson(store, epPtr, cPtr, pairPermanently ? 1 : 0, namePtr, 1, timeoutMs)
                    }
                } else {
                    return fnDirectConnectJson(store, epPtr, nil, pairPermanently ? 1 : 0, namePtr, 1, timeoutMs)
                }
            }
        }
        return Self.decodeAndFree(ptr, free: fnStringFree) ?? DirectConnectResultDTO(
            ok: false, accepted: false, paired: false, needs_passcode: false,
            endpoint: endpointAddr, media_endpoint: "", host_display_name: "",
            host_platform: "", spki_sha256_hex: "", session_id: nil, reason: nil,
            error: "kfr-core 返回空响应"
        )
    }

    /// Detects the active non-loopback LAN IPv4 address of this Mac for sharing (`e.g. 192.168.5.9:52888`).
    public static func primaryLanIPv4Address() -> String? {
        var ifaddrPtr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddrPtr) == 0, let first = ifaddrPtr else { return nil }
        defer { freeifaddrs(ifaddrPtr) }

        var fallback: String?
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let curr = cursor {
            let flags = Int32(curr.pointee.ifa_flags)
            let isUp = (flags & IFF_UP) != 0
            let isLoopback = (flags & IFF_LOOPBACK) != 0
            if isUp && !isLoopback, let sa = curr.pointee.ifa_addr, sa.pointee.sa_family == UInt8(AF_INET) {
                var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                if getnameinfo(sa, socklen_t(sa.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 {
                    let nulIndex = host.firstIndex(of: 0) ?? host.endIndex
                    let ip = String(decoding: host[..<nulIndex].map { UInt8(bitPattern: $0) }, as: UTF8.self)
                    let ifName = String(cString: curr.pointee.ifa_name)
                    if ifName == "en0" || ifName == "en1" { return ip }
                    if fallback == nil { fallback = ip }
                }
            }
            cursor = curr.pointee.ifa_next
        }
        return fallback
    }

    private static func decodeAndFree<T: Decodable>(
        _ ptr: UnsafeMutablePointer<CChar>?,
        free: FnStringFree?
    ) -> T? {
        guard let ptr else { return nil }
        defer { free?(ptr) }
        let json = String(cString: ptr)
        guard !json.isEmpty else { return nil }
        return try? JSONDecoder().decode(T.self, from: Data(json.utf8))
    }
}
