// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Thin dynamic C ABI bridge into shared Rust `crates/kfr-core` (`libkfr_core.dylib`),
// mirroring `apps/windows/Bridge/KfrCoreBridge.cs` so macOS and Windows share one Rust control plane.

import Darwin
import Foundation
import Metal

public struct RustPolicyVerdict: Decodable, Sendable, Equatable {
    public let matched_rule_id: String?
    public let disable_codecs: [String]
    public let disable_chroma_444: Bool
    public let disable_hdr: Bool
    public let max_fps: UInt16
    public let reason: String
    public let note: String
}

public struct RustSessionSnapshot: Decodable, Sendable, Equatable {
    public let state: String
    public let transport_tier: String?
    public let session_id: String?
    public let target_device_id: String?
}

/// Thread-safe dynamic wrapper owning a live `KfrCoreControllerHandle*` from `libkfr_core.dylib`.
/// Synchronizes handle lifetime with a lock so `deinit` never races active FFI calls.
public final class RustCoreDynamicClient: @unchecked Sendable {
    private typealias FnAbiVersion = @convention(c) () -> UInt32
    private typealias FnExchange = @convention(c) (UInt32) -> UnsafeRawPointer?
    private typealias FnCreate = @convention(c) () -> UnsafeMutableRawPointer?
    private typealias FnDestroy = @convention(c) (UnsafeMutableRawPointer?) -> Void
    private typealias FnConnect = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt8
    ) -> Int32
    private typealias FnApplyEvent = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UInt8, UInt8
    ) -> Int32
    private typealias FnUpdateCaptureForSession = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UInt8, UInt32, UInt32, UInt16, UInt32, UInt8, UInt8
    ) -> Int32
    private typealias FnDisconnectForSession = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<CChar>?
    ) -> Int32
    private typealias FnDisconnect = @convention(c) (UnsafeMutableRawPointer?) -> Void
    private typealias FnSnapshotJson = @convention(c) (UnsafeMutableRawPointer?) -> UnsafeMutablePointer<CChar>?
    private typealias FnClampChecked = @convention(c) (UInt8, UInt16) -> Int32
    private typealias FnEvalPolicy = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnStringFree = @convention(c) (UnsafeMutablePointer<CChar>?) -> Void
    private typealias FnRedactJson = @convention(c) (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?
    private typealias FnRankCandidatesJson = @convention(c) (UnsafePointer<CChar>?) -> UnsafeMutablePointer<CChar>?
    private typealias FnClassifyJank = @convention(c) (
        UInt64, UInt64, UInt64, UInt64, UInt64, UInt64, UInt32
    ) -> UInt8
    private typealias FnValidatePortForward = @convention(c) (UInt16) -> Int32

    private let lock = NSLock()
    private var dylib: UnsafeMutableRawPointer?
    private var controllerHandle: UnsafeMutableRawPointer?

    private let fnDestroy: FnDestroy?
    private let fnConnect: FnConnect?
    private let fnApplyEvent: FnApplyEvent?
    private let fnUpdateCaptureForSession: FnUpdateCaptureForSession?
    private let fnDisconnectForSession: FnDisconnectForSession?
    private let fnDisconnect: FnDisconnect?
    private let fnSnapshotJson: FnSnapshotJson?
    private let fnClampChecked: FnClampChecked?
    private let fnEvalPolicy: FnEvalPolicy?
    private let fnStringFree: FnStringFree?
    private let fnRedactJson: FnRedactJson?
    private let fnRankCandidatesJson: FnRankCandidatesJson?
    private let fnClassifyJank: FnClassifyJank?
    private let fnValidatePortForward: FnValidatePortForward?

    public let isLoaded: Bool
    public let loadedPath: String?
    public let coreAbiVersion: UInt32
    public let streamApiReady: Bool
    public let lanPacketSizeBytes: Int
    public let relayPacketSizeBytes: Int

    public init(explicitDylibPath: String? = nil) {
        let candidatePath = explicitDylibPath ?? Self.locateDylibPath()
        guard let path = candidatePath, let lib = dlopen(path, RTLD_NOW | RTLD_LOCAL) else {
            self.dylib = nil
            self.controllerHandle = nil
            self.fnDestroy = nil
            self.fnConnect = nil
            self.fnApplyEvent = nil
            self.fnUpdateCaptureForSession = nil
            self.fnDisconnectForSession = nil
            self.fnDisconnect = nil
            self.fnSnapshotJson = nil
            self.fnClampChecked = nil
            self.fnEvalPolicy = nil
            self.fnStringFree = nil
            self.fnRedactJson = nil
            self.fnRankCandidatesJson = nil
            self.fnClassifyJank = nil
            self.fnValidatePortForward = nil
            self.isLoaded = false
            self.loadedPath = nil
            self.coreAbiVersion = 0
            self.streamApiReady = false
            self.lanPacketSizeBytes = 1400
            self.relayPacketSizeBytes = 1024
            return
        }

        func sym<T>(_ name: String, as type: T.Type) -> T? {
            guard let ptr = dlsym(lib, name) else { return nil }
            return unsafeBitCast(ptr, to: T.self)
        }

        let fAbi = sym("kfr_core_abi_version", as: FnAbiVersion.self)
        let fExchange = sym("kfr_core_exchange_stream_interface", as: FnExchange.self)
        let fCreate = sym("kfr_core_controller_create", as: FnCreate.self)
        let fDestroy = sym("kfr_core_controller_destroy", as: FnDestroy.self)
        let fStringFree = sym("kfr_core_string_free", as: FnStringFree.self)

        // Validate ABI version and required lifecycle symbols BEFORE creating any Rust handle.
        let abi = fAbi?() ?? 0
        guard abi == 1, let fCreate, fDestroy != nil, fStringFree != nil else {
            dlclose(lib)
            self.dylib = nil
            self.controllerHandle = nil
            self.fnDestroy = nil
            self.fnConnect = nil
            self.fnApplyEvent = nil
            self.fnUpdateCaptureForSession = nil
            self.fnDisconnectForSession = nil
            self.fnDisconnect = nil
            self.fnSnapshotJson = nil
            self.fnClampChecked = nil
            self.fnEvalPolicy = nil
            self.fnStringFree = nil
            self.fnRedactJson = nil
            self.fnRankCandidatesJson = nil
            self.fnClassifyJank = nil
            self.fnValidatePortForward = nil
            self.isLoaded = false
            self.loadedPath = nil
            self.coreAbiVersion = abi
            self.streamApiReady = false
            self.lanPacketSizeBytes = 1400
            self.relayPacketSizeBytes = 1024
            return
        }

        self.dylib = lib
        self.fnDestroy = fDestroy
        self.fnConnect = sym("kfr_core_controller_connect", as: FnConnect.self)
        self.fnApplyEvent = sym("kfr_core_controller_apply_event", as: FnApplyEvent.self)
        self.fnUpdateCaptureForSession = sym("kfr_core_controller_update_capture_for_session", as: FnUpdateCaptureForSession.self)
        self.fnDisconnectForSession = sym("kfr_core_controller_disconnect_for_session", as: FnDisconnectForSession.self)
        self.fnDisconnect = sym("kfr_core_controller_disconnect", as: FnDisconnect.self)
        self.fnSnapshotJson = sym("kfr_core_controller_snapshot_json", as: FnSnapshotJson.self)
        self.fnClampChecked = sym("kfr_core_clamp_video_packet_size_checked", as: FnClampChecked.self)
        self.fnEvalPolicy = sym("kfr_core_evaluate_gpu_policy_json", as: FnEvalPolicy.self)
        self.fnStringFree = fStringFree
        self.fnRedactJson = sym("kfr_core_diagnostics_redact_json", as: FnRedactJson.self)
        self.fnRankCandidatesJson = sym("kfr_core_rank_candidates_json", as: FnRankCandidatesJson.self)
        self.fnClassifyJank = sym("kfr_core_telemetry_classify_jank", as: FnClassifyJank.self)
        self.fnValidatePortForward = sym("kfr_core_port_forward_validate", as: FnValidatePortForward.self)

        self.coreAbiVersion = abi
        self.streamApiReady = (fExchange?(1) != nil)
        self.controllerHandle = fCreate()
        self.lanPacketSizeBytes = Int(self.fnClampChecked?(1, 1400) ?? 1400)
        self.relayPacketSizeBytes = Int(self.fnClampChecked?(2, 1400) ?? 1024)
        self.isLoaded = (self.controllerHandle != nil)
        self.loadedPath = path
    }

    deinit {
        lock.lock()
        if let handle = controllerHandle {
            fnDestroy?(handle)
            controllerHandle = nil
        }
        if let lib = dylib {
            dlclose(lib)
            dylib = nil
        }
        lock.unlock()
    }

    public func evaluateLocalGpuPolicy(role: String = "client") -> RustPolicyVerdict? {
        let gpuName = MTLCreateSystemDefaultDevice()?.name ?? "Apple Silicon"
        return evaluateGpuPolicy(role: role, platform: "macos", gpuName: gpuName)
    }

    public func evaluateGpuPolicy(role: String, platform: String, gpuName: String) -> RustPolicyVerdict? {
        lock.lock()
        defer { lock.unlock() }
        guard let fnEvalPolicy, let fnStringFree else { return nil }
        let rawPtr: UnsafeMutablePointer<CChar>? = role.withCString { rPtr in
            platform.withCString { pPtr in
                gpuName.withCString { gPtr in
                    fnEvalPolicy(rPtr, pPtr, gPtr)
                }
            }
        }
        guard let rawPtr else { return nil }
        defer { fnStringFree(rawPtr) }
        let json = String(cString: rawPtr)
        return try? JSONDecoder().decode(RustPolicyVerdict.self, from: Data(json.utf8))
    }

    public func beginSession(
        targetDeviceId: String,
        sessionId: String,
        route: ConnectionRoute,
        settings: StreamSettings,
        width: UInt32,
        height: UInt32
    ) -> RustSessionSnapshot? {
        lock.lock()
        defer { lock.unlock() }
        guard let handle = controllerHandle,
              let fnConnect,
              let fnApplyEvent,
              let fnUpdateCaptureForSession,
              let fnDisconnect
        else { return nil }

        fnDisconnect(handle)
        let tier: UInt8 = switch route {
        case .l1DirectUdp: 1
        case .l2QuicRelay: 2
        case .l3Tls443Fallback: 3
        }
        let hostName = ProcessInfo.processInfo.hostName
        let connRc: Int32 = targetDeviceId.withCString { tPtr in
            sessionId.withCString { sPtr in
                "local-user".withCString { uPtr in
                    hostName.withCString { cPtr in
                        fnConnect(handle, tPtr, sPtr, uPtr, cPtr, 1) // 1 = macOS
                    }
                }
            }
        }
        guard connRc == 0 else { return nil }

        _ = sessionId.withCString { sPtr in
            _ = fnApplyEvent(handle, sPtr, 1, tier) // Dialed
            _ = fnApplyEvent(handle, sPtr, 2, tier) // Authorized
            if tier >= 2 { _ = fnApplyEvent(handle, sPtr, 4, 1) }
            if tier >= 3 { _ = fnApplyEvent(handle, sPtr, 4, 2) }
            _ = fnApplyEvent(handle, sPtr, 3, tier) // RouteReady
            let codecCode: UInt8 = switch settings.codec {
            case .h264: 1
            case .hevc: 2
            case .av1: 3
            }
            return fnUpdateCaptureForSession(
                handle,
                sPtr,
                codecCode,
                max(640, width),
                max(360, height),
                UInt16(max(30, min(240, settings.targetFps))),
                UInt32(max(1_000, min(500_000, settings.bitrateKbps))),
                1, // Yuv420
                0
            )
        }
        return snapshotLocked()
    }

    public func disconnectSession(sessionId: String) {
        lock.lock()
        defer { lock.unlock() }
        guard let handle = controllerHandle else { return }
        if let fnDisconnectForSession {
            _ = sessionId.withCString { fnDisconnectForSession(handle, $0) }
        } else {
            fnDisconnect?(handle)
        }
    }

    public func snapshot() -> RustSessionSnapshot? {
        lock.lock()
        defer { lock.unlock() }
        return snapshotLocked()
    }

    /// Calls shared Rust `kfr_core_diagnostics_redact_json` to sanitize logs/JSON uniformly across OSes.
    public func redactViaRust(_ input: String) -> String? {
        guard !input.utf8.contains(0) else { return nil }
        lock.lock()
        defer { lock.unlock() }
        guard let fnRedactJson, let fnStringFree else { return nil }
        guard let rawPtr = input.withCString({ fnRedactJson($0) }) else { return nil }
        defer { fnStringFree(rawPtr) }
        return String(cString: rawPtr)
    }

    /// Calls shared Rust `kfr_core_rank_candidates_json` (LAN > WireGuard/Tailscale Mesh > IPv6 > STUN > Relay).
    public func rankCandidatesJson(_ candidatesJson: String) -> String? {
        guard !candidatesJson.utf8.contains(0) else { return nil }
        lock.lock()
        defer { lock.unlock() }
        guard let fnRankCandidatesJson, let fnStringFree else { return nil }
        guard let rawPtr = candidatesJson.withCString({ fnRankCandidatesJson($0) }) else { return nil }
        defer { fnStringFree(rawPtr) }
        return String(cString: rawPtr)
    }

    /// Calls shared Rust `kfr_core_telemetry_classify_jank` (microseconds -> canonical JankCause label).
    public func classifyJank(
        captureUs: UInt64,
        encodeUs: UInt64,
        networkUs: UInt64,
        jitterUs: UInt64,
        decodeUs: UInt64,
        renderUs: UInt64,
        droppedBefore: UInt32
    ) -> String? {
        lock.lock()
        defer { lock.unlock() }
        guard let fnClassifyJank else { return nil }
        let code = fnClassifyJank(captureUs, encodeUs, networkUs, jitterUs, decodeUs, renderUs, droppedBefore)
        return switch code {
        case 0: "capture"
        case 1: "encode"
        case 2: "transport"
        case 3: "decode"
        case 4: "render"
        case 5: "frame_loss"
        default: "unknown"
        }
    }

    /// Calls shared Rust `kfr_core_port_forward_validate` (blocks port 0 and Apollo admin HTTPS 47990).
    public func validatePortForward(remotePort: UInt16) -> Int32? {
        lock.lock()
        defer { lock.unlock() }
        return fnValidatePortForward?(remotePort)
    }

    private func snapshotLocked() -> RustSessionSnapshot? {
        guard let handle = controllerHandle, let fnSnapshotJson, let fnStringFree else { return nil }
        guard let rawPtr = fnSnapshotJson(handle) else { return nil }
        defer { fnStringFree(rawPtr) }
        let json = String(cString: rawPtr)
        return try? JSONDecoder().decode(RustSessionSnapshot.self, from: Data(json.utf8))
    }

    private static func locateDylibPath() -> String? {
        let fm = FileManager.default
        var candidates: [String] = []
        if let envPath = ProcessInfo.processInfo.environment["KFR_CORE_DYLIB_PATH"], !envPath.isEmpty {
            candidates.append(envPath)
        }
        if let frameworks = Bundle.main.privateFrameworksURL {
            candidates.append(frameworks.appendingPathComponent("libkfr_core.dylib").path)
        }
        if let execDir = Bundle.main.executableURL?.deletingLastPathComponent() {
            candidates.append(execDir.appendingPathComponent("libkfr_core.dylib").path)
            let repoRoot = execDir
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
            candidates.append(repoRoot.appendingPathComponent("target/release/libkfr_core.dylib").path)
            candidates.append(repoRoot.appendingPathComponent("target/debug/libkfr_core.dylib").path)
        }
        #if DEBUG
        let cwd = fm.currentDirectoryPath
        candidates.append(cwd + "/target/release/libkfr_core.dylib")
        candidates.append(cwd + "/target/debug/libkfr_core.dylib")
        candidates.append(cwd + "/../../target/release/libkfr_core.dylib")
        candidates.append(cwd + "/../../target/debug/libkfr_core.dylib")
        #endif

        for path in candidates where fm.fileExists(atPath: path) {
            return path
        }
        return nil
    }
}
