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
        onboarding_completed: false,
        diagnostics_opt_in: false
    )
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
        UInt32, UInt32, UInt16, UInt8,
        RustCoreDynamicClient.MediaInputCallback?, RustCoreDynamicClient.MediaHostSessionCallback?,
        UnsafeMutableRawPointer?, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
    ) -> UnsafeMutableRawPointer?
    private typealias FnHostSetConfig = @convention(c) (
        UnsafeMutableRawPointer?, UInt8, UInt8, UInt8, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostSendFrame = @convention(c) (
        UnsafeMutableRawPointer?, UInt64, UInt64, UInt8, UInt8, UInt16, UInt16, UnsafePointer<UInt8>?, UInt32
    ) -> Int32
    private typealias FnHostSetControlCb = @convention(c) (
        UnsafeMutableRawPointer?, RustCoreDynamicClient.MediaControlCallback?, UnsafeMutableRawPointer?
    ) -> Int32
    private typealias FnHostSendControlJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnHostSendAudioPcm16 = @convention(c) (
        UnsafeMutableRawPointer?, UInt32, UInt64, UnsafePointer<Int16>?, UInt32
    ) -> Int32
    private typealias FnHostStatusJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnHostStop = @convention(c) (UnsafeMutableRawPointer?) -> Void

    private typealias FnDirectConnectJson = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UInt8, UnsafePointer<CChar>?, UInt8, UInt32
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
    private let fnHostSendFrame: FnHostSendFrame?
    private let fnHostSetControlCb: FnHostSetControlCb?
    private let fnHostSendControlJson: FnHostSendControlJson?
    private let fnHostSendAudioPcm16: FnHostSendAudioPcm16?
    private let fnHostStatusJson: FnHostStatusJson?
    private let fnHostStop: FnHostStop?
    private let fnDirectConnectJson: FnDirectConnectJson?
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
            self.fnHostSendFrame = nil
            self.fnHostSetControlCb = nil
            self.fnHostSendControlJson = nil
            self.fnHostSendAudioPcm16 = nil
            self.fnHostStatusJson = nil
            self.fnHostStop = nil
            self.fnDirectConnectJson = nil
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
        self.fnHostSendFrame = sym("kfr_core_host_send_frame", as: FnHostSendFrame.self)
        self.fnHostSetControlCb = sym("kfr_core_host_set_control_callback", as: FnHostSetControlCb.self)
        self.fnHostSendControlJson = sym("kfr_core_host_send_control_json", as: FnHostSendControlJson.self)
        self.fnHostSendAudioPcm16 = sym("kfr_core_host_send_audio_pcm16", as: FnHostSendAudioPcm16.self)
        self.fnHostStatusJson = sym("kfr_core_host_status_json", as: FnHostStatusJson.self)
        self.fnHostStop = sym("kfr_core_host_stop", as: FnHostStop.self)
        self.fnDirectConnectJson = sym("kfr_core_direct_connect_json", as: FnDirectConnectJson.self)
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
    public func startHost(
        bindAddr: String = "0.0.0.0:52888",
        displayName: String,
        tempPasscode: String,
        nativeWidth: UInt32,
        nativeHeight: UInt32,
        maxFps: UInt16,
        codecsMask: UInt8,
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
                        nativeWidth, nativeHeight, maxFps, codecsMask,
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

    @discardableResult
    public func sendHostAudioPcm16(
        hostHandle: UnsafeMutableRawPointer,
        seq: UInt32,
        timestampUs: UInt64,
        samples: [Int16]
    ) -> Int32 {
        guard let fnHostSendAudioPcm16, samples.count >= 2 else { return -99 }
        return samples.withUnsafeBufferPointer { buf in
            fnHostSendAudioPcm16(hostHandle, seq, timestampUs, buf.baseAddress, UInt32(buf.count))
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
