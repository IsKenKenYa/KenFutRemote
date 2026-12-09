// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live host & client controllers bridging single-port `:52888` `kfr-media-v1` QUIC C ABI
// with ScreenCaptureKit (video + 48kHz stereo audio + multi-display), VideoToolbox hardware Annex-B,
// CAMetalDisplayLink, CGEventPost, bidirectional clipboard, remote cursor shape, adaptive bitrate, and PLI.

import AppKit
import CoreGraphics
import CoreVideo
import Foundation
import os
import VideoToolbox

/// 静止画面降帧决策（纯逻辑，便于单元测试）：
/// 静止态下按宿主协商出的 `static_fps`（1..15）间隔放行编码，活动态永远逐帧放行；
/// 任意输入事件立即恢复活动态，下一帧无条件编码，不引入额外帧延迟。
struct StaticContentThrottle: Sendable, Equatable {
    /// 协商出的静止帧率，来自 `kfr_core_host_capabilities_json`；nil 表示尚未协商，保持逐帧编码。
    private(set) var staticFps: UInt16?
    private(set) var isStatic = false
    private var lastEmitUs: UInt64?

    init(staticFps: UInt16? = nil) {
        self.staticFps = staticFps.map { max(1, min(15, $0)) }
    }

    mutating func setNegotiatedStaticFps(_ fps: UInt16) {
        staticFps = max(1, min(15, fps))
    }

    mutating func setStatic(_ value: Bool) {
        guard isStatic != value else { return }
        isStatic = value
        lastEmitUs = nil
    }

    /// 返回 true 表示这一帧要送去硬件编码。
    mutating func shouldEncode(nowUs: UInt64) -> Bool {
        guard isStatic, let staticFps, staticFps > 0 else { return true }
        let intervalUs = 1_000_000 / UInt64(staticFps)
        if let lastEmitUs, nowUs >= lastEmitUs, nowUs - lastEmitUs < intervalUs {
            return false
        }
        lastEmitUs = nowUs
        return true
    }

    /// 输入事件打断静止态：下一帧必定编码。
    mutating func resumeLive() {
        isStatic = false
        lastEmitUs = nil
    }
}

/// Unified single-port (`:52888`) host controller:
/// Uses ONE `KfrCoreHostHandle*` (`kfr_core_host_start`) serving BOTH `kfr-lan-direct-v1` (auth/pairing)
/// and `kfr-media-v1` (E2EE video + audio + input + control) on ONE TLS 1.3 cert.
public final class MacRemoteMediaHost: @unchecked Sendable {
    private let unifiedCore: KfrUnifiedCoreBridge
    private let inputInjector = MacInputInjector()
    private let lock = NSLock()
    private let relayAttachCondition = NSCondition()
    private var activeRelayAttaches: Int = 0
    private var isStoppingHost: Bool = false

    private var hostHandle: UnsafeMutableRawPointer?
    private var captureSource: LocalScreenCaptureSource?
    private var encoder: VideoToolboxAnnexBEncoder?
    private var retainedSelf: Unmanaged<MacRemoteMediaHost>?
    private var onLog: (@Sendable (String) -> Void)?
    private var onStreamError: (@Sendable (String) -> Void)?
    private var onPrivacyModeRequest: (@Sendable (Bool) -> Void)?
    private var onSendSasRequest: (@Sendable () -> Void)?
    private var onVirtualDisplayToggleRequest: (@Sendable (Bool, UInt32, UInt32, UInt16) -> Void)?
    private var onSessionEnded: (@Sendable () -> Void)?
    private var excludedWindowIDs: Set<CGWindowID> = []
    private var captureGeneration: UInt64 = 0

    // Live session parameters & congestion-adaptive bitrate state
    private var activeCodec: VideoCodec = .hevc
    private var activeWidth: Int = 1920
    private var activeHeight: Int = 1080
    private var activeFps: Int = 120
    private var activeBitrateKbps: Int = 24_000
    private var activeDisplayIndex: Int = 0
    private var audioEnabled: Bool = true
    private var didLogAudioPermissionDenied = false
    private var congestionDropsInWindow: Int = 0
    private var congestionWindowStart: CFAbsoluteTime = 0

    /// 宿主协商出的静止画面帧率与降帧决策，两者都只在被控会话存活期间使用。
    private var negotiatedStaticFps: UInt16?
    private var throttle = StaticContentThrottle()

    // Main-actor host session helpers (clipboard + cursor shape watcher)
    private nonisolated(unsafe) var hostClipboardSync: MacClipboardSyncController?
    private nonisolated(unsafe) var hostFileClipboardOffer: MacFileClipboardOfferController?
    private nonisolated(unsafe) var cursorPollTimer: Timer?
    private nonisolated(unsafe) var lastSentCursorShape: String = ""
    /// 本机鼠标/键盘监听：本机用户一动就把采集从静止帧率恢复到满帧。
    private nonisolated(unsafe) var localInputMonitor: Any?
    /// 显示器拓扑变更与休眠唤醒监听：活跃会话期间自动重建 SCStream 与 VideoToolbox。
    private nonisolated(unsafe) var displayReconfigObserver: NSObjectProtocol?
    private nonisolated(unsafe) var workspaceWakeObserver: NSObjectProtocol?
    private nonisolated(unsafe) var rebuildDebounceTask: Task<Void, Never>?

    public init(
        unifiedCore: KfrUnifiedCoreBridge,
        onPrivacyModeRequest: (@Sendable (Bool) -> Void)? = nil,
        onSendSasRequest: (@Sendable () -> Void)? = nil,
        onVirtualDisplayToggleRequest: (@Sendable (Bool, UInt32, UInt32, UInt16) -> Void)? = nil,
        onSessionEnded: (@Sendable () -> Void)? = nil,
        onStreamError: (@Sendable (String) -> Void)? = nil,
        onLog: (@Sendable (String) -> Void)? = nil
    ) {
        self.unifiedCore = unifiedCore
        self.onPrivacyModeRequest = onPrivacyModeRequest
        self.onSendSasRequest = onSendSasRequest
        self.onVirtualDisplayToggleRequest = onVirtualDisplayToggleRequest
        self.onSessionEnded = onSessionEnded
        self.onStreamError = onStreamError
        self.onLog = onLog
    }

    /// 实时同步隐私屏黑幕窗口 ID 给正在运行的 ScreenCaptureKit 流。
    public func updateExcludedWindowIDs(_ ids: Set<CGWindowID>) {
        let src: LocalScreenCaptureSource? = lock.withLock {
            excludedWindowIDs = ids
            return captureSource
        }
        if let src {
            Task {
                await src.updateExcludedWindowIDs(ids)
            }
        }
    }

    deinit {
        stop()
    }

    public var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return hostHandle != nil
    }

    public func start(
        bindAddr: String = "0.0.0.0:52888",
        displayName: String,
        tempPasscode: String,
        permissions: UInt16
    ) -> (started: Bool, error: String?) {
        lock.lock()
        if hostHandle != nil {
            lock.unlock()
            return (true, nil)
        }

        let mainId = CGMainDisplayID()
        let mode = CGDisplayCopyDisplayMode(mainId)
        let bounds = CGDisplayBounds(mainId)
        let nativeW = UInt32(max(640, mode?.pixelWidth ?? Int(bounds.width.rounded())))
        let nativeH = UInt32(max(360, mode?.pixelHeight ?? Int(bounds.height.rounded())))
        let maxFps: UInt16 = UInt16(max(60, min(240, Int((mode?.refreshRate ?? 144).rounded()))))
        let codecsMask = Self.provenCodecsMask(width: Int(nativeW), height: Int(nativeH))

        let ctx = Unmanaged.passRetained(self)
        let result = unifiedCore.startHost(
            bindAddr: bindAddr,
            displayName: displayName,
            tempPasscode: tempPasscode,
            nativeWidth: nativeW,
            nativeHeight: nativeH,
            maxFps: maxFps,
            codecsMask: codecsMask,
            permissions: permissions,
            // 0 表示由 Rust 宿主按自身配置决定静止画面帧率（clamp 到 1..15），
            // 真实生效值随后从 kfr_core_host_capabilities_json 读回，不在采集/编码循环里写死。
            staticFps: 0,
            onInput: { rawCtx, pktType, a, b, c, d in
                guard let rawCtx else { return }
                let host = Unmanaged<MacRemoteMediaHost>.fromOpaque(rawCtx).takeUnretainedValue()
                host.inputInjector.handlePacket(type: pktType, a: a, b: b, c: c, d: d)
                host.noteInputActivity()
            },
            onSession: { rawCtx, state, codec, w, h, fps, brKbps in
                guard let rawCtx else { return }
                let host = Unmanaged<MacRemoteMediaHost>.fromOpaque(rawCtx).takeUnretainedValue()
                host.handleSessionEvent(state: state, codecCode: codec, width: w, height: h, fps: fps, bitrateKbps: brKbps)
            },
            userCtx: ctx.toOpaque()
        )
        guard let handle = result.handle else {
            ctx.release()
            lock.unlock()
            return (false, result.error ?? "单端口 :52888 主机启动失败")
        }
        _ = unifiedCore.setHostControlCallback(
            hostHandle: handle,
            onControl: { rawCtx, jsonPtr in
                guard let rawCtx, let jsonPtr else { return }
                let host = Unmanaged<MacRemoteMediaHost>.fromOpaque(rawCtx).takeUnretainedValue()
                host.handleControlJson(String(cString: jsonPtr))
            },
            userCtx: ctx.toOpaque()
        )
        let capabilities = unifiedCore.hostCapabilities(hostHandle: handle)
        if let capabilities {
            let staticFps = capabilities.default_static_fps
            // 这里仍持有 `lock`（start 全程串行化句柄发布），直接写字段，不能再嵌套加锁。
            negotiatedStaticFps = staticFps
            throttle.setNegotiatedStaticFps(staticFps)
            onLog?(
                "宿主协商能力：编码 \(capabilities.codecs.joined(separator: "/")) · 4:4:4 \(capabilities.allow_chroma_444 ? "开启" : "关闭") · HDR10 \(capabilities.allow_hdr10 ? "开启" : "关闭") · 静止画面 \(staticFps) FPS · 音频 \(capabilities.audio_bitrate_bps / 1000) kbps"
            )
        } else {
            onStreamError?("读取宿主编码能力失败（kfr_core_host_capabilities_json 无返回），静止画面降帧保持关闭。")
            onLog?("读取宿主编码能力失败，静止画面降帧保持关闭")
        }
        self.hostHandle = handle
        self.retainedSelf = ctx
        lock.unlock()
        onLog?("单端口统一主机已启动 (UDP \(bindAddr)，认证/音视频/键鼠/剪贴板同端口同证书)")
        return (true, nil)
    }

    /// 只把真实探测通过的硬件编码器写进能力掩码：AV1 在没有硬件编码器的 Mac 上探测失败就不上报，
    /// 交给 Rust 正常协商到 HEVC/H.264，而不是在编码器内部悄悄换成别的 codec。
    /// `ALLOW_CHROMA_444` / `ALLOW_HDR10` 需要 4:4:4 或 10-bit 采集面同时成立，ScreenCaptureKit
    /// 目前只产出 8-bit NV12，因此两位保持清零，协商固定为 4:2:0 SDR。
    static func provenCodecsMask(width: Int, height: Int) -> UInt8 {
        var mask: UInt8 = 0
        if VideoToolboxAnnexBEncoder.isHardwareEncoderAvailable(codec: .h264, width: width, height: height) {
            mask |= 0x01
        }
        if VideoToolboxAnnexBEncoder.isHardwareEncoderAvailable(codec: .hevc, width: width, height: height) {
            mask |= 0x02
        }
        if VideoToolboxAnnexBEncoder.isHardwareEncoderAvailable(codec: .av1, width: width, height: height) {
            mask |= 0x04
        }
        return mask
    }

    @discardableResult
    public func updateAssistConfig(
        allowRemoteAssist: Bool,
        allowUnattendedPaired: Bool,
        policyCode: UInt8,
        tempPasscode: String,
        customPasscode: String
    ) -> Bool {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return false }
        return unifiedCore.setHostAssistConfig(
            hostHandle: handle,
            allowRemoteAssist: allowRemoteAssist,
            allowUnattendedPaired: allowUnattendedPaired,
            policyCode: policyCode,
            tempPasscode: tempPasscode,
            customPasscode: customPasscode
        )
    }

    public func currentStatus() -> UnifiedHostStatusDTO? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.hostStatus(hostHandle: handle)
    }

    /// 实时替换宿主授予远端的权限位，返回本次被撤销的位（界面据此说明哪项能力被切断）；
    /// nil 表示宿主尚未运行。
    @discardableResult
    public func setPermissions(_ permissions: UInt16) -> UInt16? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.setHostPermissions(hostHandle: handle, permissions: permissions)
    }

    /// 宿主当前实际执行的权限位，界面加载开关时以它为准。
    public func grantedPermissions() -> UInt16? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.grantedHostPermissions(hostHandle: handle)
    }

    /// 宿主协商出的编码能力（含静止画面帧率与音频码率）。
    public func capabilities() -> HostMediaCapabilitiesDTO? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.hostCapabilities(hostHandle: handle)
    }

    /// 调整宿主 Opus 目标码率（6000..510000 bps），返回 C ABI 状态码。
    @discardableResult
    public func setAudioBitrate(_ bitrateBps: UInt32) -> Int32? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.setHostAudioBitrate(hostHandle: handle, bitrateBps: bitrateBps)
    }

    /// 读取宿主侧逐阶段延迟分位统计（capture / encode / packetize / pacer）。
    public func timingSnapshot() -> MediaTimingSnapshotDTO? {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle else { return nil }
        return unifiedCore.hostTimingSnapshot(hostHandle: handle)
    }

    private func acquireRelayAttachHandle() -> UnsafeMutableRawPointer? {
        relayAttachCondition.lock()
        defer { relayAttachCondition.unlock() }
        let handle = lock.withLock { hostHandle }
        guard !isStoppingHost, let handle else { return nil }
        activeRelayAttaches += 1
        return handle
    }

    private func releaseRelayAttachHandle() {
        relayAttachCondition.lock()
        activeRelayAttaches = max(0, activeRelayAttaches - 1)
        if activeRelayAttaches == 0 {
            relayAttachCondition.broadcast()
        }
        relayAttachCondition.unlock()
    }

    /// 收到信令服务器下发的 RelayTicket 后，先授权该中转会话，再在后台线程并发接入中转。
    /// 通过 `relayAttachCondition` 持有活跃计数，保证 `stop()` 在后台接入彻底返回前绝不释放 `hostHandle`。
    public func authorizeAndAttachRelay(
        sessionId: String,
        clientDeviceId: String,
        clientEd25519PubHex: String,
        relayAddr: String,
        ticketIdHex: String,
        relaySpkiPinHex: String,
        maxPermissions: UInt16 = 0x01FF
    ) async -> Int32 {
        guard let handle = acquireRelayAttachHandle() else { return -1 }
        defer { releaseRelayAttachHandle() }

        let authRc = unifiedCore.authorizeHostRelaySession(
            hostHandle: handle,
            sessionId: sessionId,
            clientDeviceId: clientDeviceId,
            clientEd25519PubHex: clientEd25519PubHex,
            maxPermissions: maxPermissions
        )
        guard authRc == 0 else { return authRc }
        let core = unifiedCore
        let handleAddr = UInt(bitPattern: handle)
        return await Task.detached(priority: .userInitiated) {
            guard let ptr = UnsafeMutableRawPointer(bitPattern: handleAddr) else { return Int32(-1) }
            return core.attachHostRelay(
                hostHandle: ptr,
                relayAddr: relayAddr,
                ticketIdHex: ticketIdHex,
                relaySpkiPinHex: relaySpkiPinHex
            )
        }.value
    }

    public func stop() {
        relayAttachCondition.lock()
        isStoppingHost = true
        while activeRelayAttaches > 0 {
            relayAttachCondition.wait()
        }
        relayAttachCondition.unlock()

        stopActiveCaptureAndEncoder()
        onSessionEnded?()
        lock.lock()
        let handle = hostHandle
        let retained = retainedSelf
        hostHandle = nil
        retainedSelf = nil
        lock.unlock()

        if let handle {
            _ = unifiedCore.setHostControlCallback(hostHandle: handle, onControl: nil, userCtx: nil)
            unifiedCore.stopHost(hostHandle: handle)
        }
        retained?.release()

        relayAttachCondition.lock()
        isStoppingHost = false
        relayAttachCondition.unlock()
    }

    private func sendControl(_ payload: SessionControlPayload) {
        lock.lock()
        let handle = hostHandle
        lock.unlock()
        guard let handle, let json = payload.encodeJson() else { return }
        _ = unifiedCore.sendHostControlJson(hostHandle: handle, json: json)
    }

    private func handleControlJson(_ json: String) {
        guard let msg = SessionControlPayload.decodeJson(json) else { return }
        switch msg {
        case .clipboardText(_, let text):
            Task { @MainActor [weak self] in
                self?.hostClipboardSync?.applyRemoteText(text)
            }
        case .clipboardImage(_, _, _, _, let dataBase64):
            Task { @MainActor [weak self] in
                self?.hostClipboardSync?.applyRemoteImage(dataBase64: dataBase64)
            }

        case .clipboardFileOffer(let offerId, let entries):
            Task { @MainActor [weak self] in
                guard let self else { return }
                let offerEntries = entries.map { MacClipboardFileEntry(name: $0.name, size: $0.size) }
                let promise = MacClipboardFilePromise(id: offerId, entries: offerEntries) {
                    entries.compactMap { item in
                        let url = URL(fileURLWithPath: item.remote_path)
                        return FileManager.default.fileExists(atPath: url.path) ? url : nil
                    }
                }
                if self.hostFileClipboardOffer == nil {
                    self.hostFileClipboardOffer = MacFileClipboardOfferController(onLog: self.onLog)
                }
                _ = self.hostFileClipboardOffer?.offer(promise)
            }
        case .requestKeyframe:
            lock.lock()
            encoder?.requestKeyframe()
            lock.unlock()
        case .reconfigureStream(let w, let h, let fps, let brKbps, let displayIndex):
            lock.lock()
            if w >= 640 { activeWidth = Int(w) }
            if h >= 360 { activeHeight = Int(h) }
            activeFps = Int(max(30, min(240, fps)))
            activeBitrateKbps = Int(max(2_000, min(500_000, brKbps)))
            if let displayIndex { activeDisplayIndex = Int(displayIndex) }
            let codec = activeCodec
            let cw = activeWidth
            let ch = activeHeight
            let cfps = activeFps
            let cbr = activeBitrateKbps
            let cdisp = activeDisplayIndex
            let caudio = audioEnabled
            lock.unlock()
            onLog?("远端动态调整流参数：\(cw)×\(ch) @ \(cfps) FPS, \(cbr / 1000) Mbps, 显示器 #\(cdisp)")
            Task { [weak self] in
                await self?.startCaptureAndEncoder(
                    codec: codec,
                    width: cw,
                    height: ch,
                    fps: cfps,
                    bitrateKbps: cbr,
                    displayIndex: cdisp,
                    capturesAudio: caudio
                )
                await self?.publishDisplayList()
            }
        case .audioConfig(let enabled):
            lock.lock()
            let changed = (audioEnabled != enabled)
            audioEnabled = enabled
            if enabled {
                // 远端主动重新开启声音：允许再次尝试发送，权限被拒时会重新提示一次。
                didLogAudioPermissionDenied = false
            }
            let codec = activeCodec
            let cw = activeWidth
            let ch = activeHeight
            let cfps = activeFps
            let cbr = activeBitrateKbps
            let cdisp = activeDisplayIndex
            lock.unlock()
            if changed {
                Task { [weak self] in
                    await self?.startCaptureAndEncoder(
                        codec: codec,
                        width: cw,
                        height: ch,
                        fps: cfps,
                        bitrateKbps: cbr,
                        displayIndex: cdisp,
                        capturesAudio: enabled
                    )
                }
            }
        case .privacyMode(let enabled):
            onPrivacyModeRequest?(enabled)
        case .sendSas:
            onSendSasRequest?()
        case .virtualDisplayToggle(let enabled, let width, let height, let refreshHz):
            onVirtualDisplayToggleRequest?(enabled, width, height, refreshHz)
            Task { [weak self] in
                await self?.publishDisplayList()
            }
        case .displayList, .cursorShape, .sessionPermissions, .permissionRevoked:
            // 这些消息由被控端发往主控端，被控端自身收到时无需处理。
            break
        }
    }

    private func handleSessionEvent(
        state: UInt8,
        codecCode: UInt8,
        width: UInt32,
        height: UInt32,
        fps: UInt16,
        bitrateKbps: UInt32
    ) {
        if state == 1 {
            guard let negotiatedCodec = KfrStreamCodecCode.codec(fromFrameCode: codecCode) else {
                let message = "被控端协商到未知的编码格式编号 \(codecCode)，已停止启动采集；请在对端改选 H.264 或 HEVC 后重新连接。"
                onStreamError?(message)
                onLog?(message)
                return
            }
            let codec = negotiatedCodec
            lock.lock()
            activeCodec = codec
            activeWidth = Int(width)
            activeHeight = Int(height)
            activeFps = Int(fps)
            activeBitrateKbps = Int(bitrateKbps)
            activeDisplayIndex = 0
            audioEnabled = true
            didLogAudioPermissionDenied = false
            congestionDropsInWindow = 0
            congestionWindowStart = CFAbsoluteTimeGetCurrent()
            lock.unlock()
            onLog?("远端客户端已接入媒体会话 (\(width)×\(height) @ \(fps) FPS, \(bitrateKbps / 1000) Mbps)")
            if !AXIsProcessTrusted() {
                let hint = "远端已接入画面，但本机尚未授予「辅助功能」权限，远端键鼠暂不可用；请前往 系统设置 → 隐私与安全性 → 辅助功能 勾选 KenFutRemote。"
                onLog?(hint)
                onStreamError?(hint)
            }
            Task { [weak self] in
                await self?.startCaptureAndEncoder(
                    codec: codec,
                    width: Int(width),
                    height: Int(height),
                    fps: Int(fps),
                    bitrateKbps: Int(bitrateKbps),
                    displayIndex: 0,
                    capturesAudio: true
                )
                await self?.startHostPeripherals()
            }
        } else if state == 2 {
            onLog?("远端客户端已断开，停止屏幕/音频采集与硬件编码并自动退出隐私屏与残余键鼠状态")
            inputInjector.releaseAllInputs()
            stopActiveCaptureAndEncoder()
            onSessionEnded?()
        } else if state == 3 {
            lock.lock()
            encoder?.requestKeyframe()
            lock.unlock()
        }
    }

    @MainActor
    private func publishDisplayList() {
        let displays = MacCursorShapeHelper.enumerateLocalDisplays()
        lock.lock()
        let activeIdx = UInt32(max(0, min(activeDisplayIndex, max(0, displays.count - 1))))
        lock.unlock()
        sendControl(.displayList(displays: displays, activeIndex: activeIdx))
    }

    @MainActor
    private func startHostPeripherals() {
        publishDisplayList()
        installLocalInputMonitor()
        installDisplayAndWakeObservers()

        let clip = MacClipboardSyncController()
        clip.start(
            enabled: true,
            onLocalTextChanged: { [weak self] seq, text in
                self?.sendControl(.clipboardText(seq: seq, text: text))
            },
            onLocalImageChanged: { [weak self] seq, mime, width, height, dataBase64 in
                self?.sendControl(.clipboardImage(seq: seq, mime: mime, width: width, height: height, dataBase64: dataBase64))
            },
            onLocalFilesChanged: { [weak self] offerId, entries in
                self?.sendControl(.clipboardFileOffer(offerId: offerId, entries: entries))
            }
        )
        hostClipboardSync = clip
        if hostFileClipboardOffer == nil {
            hostFileClipboardOffer = MacFileClipboardOfferController(onLog: onLog)
        }

        lastSentCursorShape = ""
        cursorPollTimer?.invalidate()
        cursorPollTimer = Timer.scheduledTimer(withTimeInterval: 0.12, repeats: true) { [weak self] _ in
            Task { @MainActor [weak self] in
                guard let self else { return }
                let shape = MacCursorShapeHelper.detectCurrentHostCursorShape()
                if shape != self.lastSentCursorShape {
                    self.lastSentCursorShape = shape
                    self.sendControl(.cursorShape(shape: shape))
                }
            }
        }
    }

    /// 本机鼠标/键盘一有动作就把采集恢复到满帧。全局事件监听需要辅助功能或输入监控权限，
    /// 权限不足时明确记录提示，恢复满帧仍有逐帧画面变化检测兜底。
    @MainActor
    private func installLocalInputMonitor() {
        guard localInputMonitor == nil else { return }
        localInputMonitor = NSEvent.addGlobalMonitorForEvents(
            matching: [.mouseMoved, .leftMouseDown, .rightMouseDown, .otherMouseDown, .scrollWheel, .keyDown]
        ) { [weak self] _ in
            self?.noteInputActivity()
        }
        if localInputMonitor == nil {
            onLog?("未能安装本机输入监听（缺少辅助功能/输入监控权限）；静止画面恢复将只依赖逐帧画面变化检测。")
        }
    }

    @MainActor
    private func removeLocalInputMonitor() {
        if let monitor = localInputMonitor {
            NSEvent.removeMonitor(monitor)
            localInputMonitor = nil
        }
    }

    @MainActor
    private func installDisplayAndWakeObservers() {
        removeDisplayAndWakeObservers()
        displayReconfigObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.scheduleCaptureRebuild(reason: "显示器分辨率/刷新率或拓扑变更")
            }
        }
        workspaceWakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor [weak self] in
                self?.scheduleCaptureRebuild(reason: "系统从休眠唤醒")
            }
        }
    }

    @MainActor
    private func removeDisplayAndWakeObservers() {
        rebuildDebounceTask?.cancel()
        rebuildDebounceTask = nil
        if let obs = displayReconfigObserver {
            NotificationCenter.default.removeObserver(obs)
            displayReconfigObserver = nil
        }
        if let obs = workspaceWakeObserver {
            NSWorkspace.shared.notificationCenter.removeObserver(obs)
            workspaceWakeObserver = nil
        }
    }

    @MainActor
    private func scheduleCaptureRebuild(reason: String) {
        rebuildDebounceTask?.cancel()
        rebuildDebounceTask = Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(350))
            guard !Task.isCancelled, let self else { return }
            let snapshot: (VideoCodec, Int, Int, Int, Int, Int, Bool)? = self.lock.withLock {
                guard self.captureSource != nil, self.encoder != nil else { return nil }
                return (
                    self.activeCodec,
                    self.activeWidth,
                    self.activeHeight,
                    self.activeFps,
                    self.activeBitrateKbps,
                    self.activeDisplayIndex,
                    self.audioEnabled
                )
            }
            guard let (codec, w, h, fps, br, dispIdx, audio) = snapshot else { return }
            self.onLog?("检测到\(reason)，正在自动重建被控端采集与硬件编码管线")
            self.publishDisplayList()
            await self.startCaptureAndEncoder(
                codec: codec,
                width: w,
                height: h,
                fps: fps,
                bitrateKbps: br,
                displayIndex: dispIdx,
                capturesAudio: audio
            )
        }
    }

    @MainActor
    private func stopHostPeripherals() {
        hostClipboardSync?.stop()
        hostClipboardSync = nil
        hostFileClipboardOffer?.clear()
        hostFileClipboardOffer = nil
        cursorPollTimer?.invalidate()
        cursorPollTimer = nil
        lastSentCursorShape = ""
        removeLocalInputMonitor()
        removeDisplayAndWakeObservers()
    }

    private func startCaptureAndEncoder(
        codec: VideoCodec,
        width: Int,
        height: Int,
        fps: Int,
        bitrateKbps: Int,
        displayIndex: Int,
        capturesAudio: Bool
    ) async {
        stopCaptureAndEncoderOnly()
        let startTime = CFAbsoluteTimeGetCurrent()
        let resolutionPreset: CaptureResolutionPreset =
            width <= 1920 ? .esports1080p : (width <= 2560 ? .balancedLogical : .nativeHiDPI)

        do {
            let enc = try VideoToolboxAnnexBEncoder(
                codec: codec,
                width: width,
                height: height,
                targetFps: fps,
                bitrateKbps: bitrateKbps,
                onEncodeError: { [weak self] message in
                    self?.onLog?("被控端编码异常：\(message)")
                    self?.onStreamError?(message)
                }
            ) { [weak self] frameId, ptsUs, cCode, isIdr, w16, h16, annexB, capStart, capDone, encStart, encDone in
                guard let self else { return }
                self.lock.lock()
                let handle = self.hostHandle
                self.lock.unlock()
                guard let handle else { return }
                let flags: UInt8 = isIdr ? 0x01 : 0x00
                let rc = self.unifiedCore.sendHostFrameTimed(
                    hostHandle: handle,
                    frameId: frameId,
                    ptsUs: ptsUs,
                    codec: cCode,
                    flags: flags,
                    width: w16,
                    height: h16,
                    payload: annexB,
                    captureStartUs: capStart,
                    captureDoneUs: capDone,
                    encodeStartUs: encStart,
                    encodeDoneUs: encDone
                )
                if rc == 1 {
                    self.noteCongestionDrop()
                }
            }

            let source = LocalScreenCaptureSource(
                onFrame: { [weak self] pixelBuffer in
                    let captureStartUs = self?.unifiedCore.mediaTimingNowUs ?? 0
                    let ptsUs = UInt64(max(0, (CFAbsoluteTimeGetCurrent() - startTime) * 1_000_000.0))
                    if let self {
                        var shouldEncode = true
                        self.lock.lock()
                        shouldEncode = self.throttle.shouldEncode(nowUs: ptsUs)
                        self.lock.unlock()
                        guard shouldEncode else { return }
                    }
                    let captureDoneUs = self?.unifiedCore.mediaTimingNowUs ?? 0
                    let coreRef = self?.unifiedCore
                    enc.encode(
                        pixelBuffer: pixelBuffer,
                        ptsUs: ptsUs,
                        captureStartUs: captureStartUs,
                        captureDoneUs: captureDoneUs,
                        timingNowUs: { coreRef?.mediaTimingNowUs ?? 0 }
                    )
                },
                onAudioPcm16: { [weak self] samples, ptsUs in
                    guard let self else { return }
                    self.lock.lock()
                    let handle = self.hostHandle
                    let enabled = self.audioEnabled
                    self.lock.unlock()
                    guard enabled, let handle else { return }
                    let status = self.unifiedCore.sendHostAudioPcm16(
                        hostHandle: handle,
                        timestampUs: ptsUs,
                        samples: samples
                    )
                    // -9 = 会话没有 AUDIO 权限：停止继续编码发送，等远端重新请求声音或重连会话。
                    if status == -9 {
                        self.handleAudioPermissionDenied()
                    }
                },
                onActivityChange: { [weak self] activity in
                    self?.handleCaptureActivity(activity, liveFps: fps, resolutionPreset: resolutionPreset)
                },
                onError: { [weak self] err in
                    self?.onLog?("被控端采集异常：\(err)")
                    self?.onStreamError?(err)
                }
            )

            // 先登记句柄与代次号再启动采集；若启动期间会话已断开，立刻停止并丢弃，绝不残留后台 SCStream。
            let myGeneration: UInt64 = lock.withLock {
                self.captureGeneration &+= 1
                self.throttle.setStatic(false)
                self.encoder = enc
                self.captureSource = source
                return self.captureGeneration
            }
            let currentExcluded = lock.withLock { excludedWindowIDs }

            let displays = await MainActor.run { MacCursorShapeHelper.enumerateLocalDisplays() }
            let clampedIdx = max(0, min(displayIndex, max(0, displays.count - 1)))
            if displays.indices.contains(clampedIdx) {
                inputInjector.setActiveDisplayID(CGDirectDisplayID(displays[clampedIdx].id))
            } else {
                inputInjector.setActiveDisplayID(CGMainDisplayID())
            }

            try await source.start(
                targetFps: fps,
                resolutionPreset: resolutionPreset,
                filterMode: .fastDisplayDirect,
                displayIndex: displayIndex,
                capturesAudio: capturesAudio,
                excludedWindowIDs: currentExcluded,
                bypassPreflight: false
            )

            let stillCurrent = lock.withLock { self.captureGeneration == myGeneration }
            if !stillCurrent {
                await source.stop()
                enc.invalidate()
            }
        } catch {
            stopCaptureAndEncoderOnly()
            let message = "启动被控端视频编码链路失败：\(error.localizedDescription)"
            onLog?(message)
            onStreamError?(message)
        }
    }

    /// 画面进入静止或恢复活动时切换采集帧率，并用同一份状态约束编码节流。
    private func handleCaptureActivity(
        _ activity: LocalCaptureActivity,
        liveFps: Int,
        resolutionPreset: CaptureResolutionPreset
    ) {
        var targetFps = liveFps
        lock.lock()
        switch activity {
        case .live:
            throttle.setStatic(false)
        case .staticContent:
            guard let staticFps = negotiatedStaticFps else {
                lock.unlock()
                return
            }
            throttle.setStatic(true)
            targetFps = Int(max(1, min(staticFps, UInt16(clamping: liveFps))))
        }
        let source = captureSource
        lock.unlock()

        guard let source else { return }
        onLog?("画面活动度 \(activity == .live ? "恢复活动" : "静止")：采集与编码切换到 \(targetFps) FPS")
        Task {
            await source.update(targetFps: targetFps, resolutionPreset: resolutionPreset)
        }
    }

    /// 任意输入事件（远端数据报或本机鼠标键盘）立即把采集恢复到满帧。
    private func noteInputActivity() {
        lock.lock()
        throttle.resumeLive()
        let source = captureSource
        lock.unlock()
        source?.notifyActivity()
    }

    /// 宿主返回 -9：本会话没有声音权限。立即停止音频编码，并把可操作的恢复办法告诉用户。
    private func handleAudioPermissionDenied() {
        lock.lock()
        audioEnabled = false
        let firstReport = !didLogAudioPermissionDenied
        didLogAudioPermissionDenied = true
        lock.unlock()
        guard firstReport else { return }
        let message = "远端会话没有声音权限，已停止发送系统音频。若需要对方听到声音，请在本机「设置 → 权限与安全 → 被控端权限」打开「声音」，再让对方重新开启声音。"
        onLog?(message)
        onStreamError?(message)
    }

    private func noteCongestionDrop() {
        let now = CFAbsoluteTimeGetCurrent()
        var shouldStepDown: (VideoCodec, Int, Int, Int, Int, Int, Bool)?
        lock.lock()
        if now - congestionWindowStart > 2.0 {
            congestionWindowStart = now
            congestionDropsInWindow = 1
        } else {
            congestionDropsInWindow += 1
        }
        if congestionDropsInWindow >= 4 && activeBitrateKbps > 4_000 {
            activeBitrateKbps = max(4_000, Int(Double(activeBitrateKbps) * 0.8))
            congestionDropsInWindow = 0
            congestionWindowStart = now
            shouldStepDown = (activeCodec, activeWidth, activeHeight, activeFps, activeBitrateKbps, activeDisplayIndex, audioEnabled)
        } else {
            encoder?.requestKeyframe()
        }
        lock.unlock()

        if let (c, w, h, f, br, d, a) = shouldStepDown {
            onLog?("检测到网络拥塞丢帧，自动下调码率至 \(br / 1000) Mbps 并刷新关键帧")
            Task { [weak self] in
                await self?.startCaptureAndEncoder(
                    codec: c, width: w, height: h, fps: f, bitrateKbps: br, displayIndex: d, capturesAudio: a
                )
            }
        }
    }

    private func stopCaptureAndEncoderOnly() {
        lock.lock()
        captureGeneration &+= 1
        let src = captureSource
        let enc = encoder
        captureSource = nil
        encoder = nil
        lock.unlock()

        enc?.invalidate()
        if let src {
            Task { await src.stop() }
        }
    }

    private func stopActiveCaptureAndEncoder() {
        inputInjector.releaseAllInputs()
        stopCaptureAndEncoderOnly()
        Task { @MainActor [weak self] in
            self?.stopHostPeripherals()
        }
    }
}

/// Client-side controller: dials `<host_ip>:52888` (`kfr-media-v1`) with strict SPKI TOFU pin + E2EE,
/// decodes live Annex-B HEVC/H.264 frames via hardware `VideoToolboxAnnexBDecoder`, plays 48kHz stereo
/// audio via `MacLiveAudioPlayer`, syncs clipboard/cursor/displays over the E2EE control stream,
/// and triggers automatic PLI keyframe requests on decode error or packet gaps.
public final class MacRemoteMediaClient: @unchecked Sendable {
    private let rustCore: RustCoreDynamicClient
    private let renderController: StreamRenderController
    private let audioPlayer = MacLiveAudioPlayer()
    private let onStateChange: @Sendable (UInt8, String) -> Void
    private let onControlMessage: @Sendable (String) -> Void
    private let onGrantedPermissionsChange: @Sendable (UInt16) -> Void
    private let lock = NSLock()
    private let relayAttachCondition = NSCondition()
    private var activeRelayAttaches: Int = 0
    private var isStoppingHost: Bool = false

    private var decoder: VideoToolboxAnnexBDecoder!
    private var clientHandle: UnsafeMutableRawPointer?
    private var retainedSelf: Unmanaged<MacRemoteMediaClient>?
    private var lastFrameId: UInt64 = 0
    private var lastPliRequestTime: CFAbsoluteTime = 0
    private var grantedPermissions: UInt16 = 0

    public init(
        rustCore: RustCoreDynamicClient,
        renderController: StreamRenderController,
        onControlMessage: @escaping @Sendable (String) -> Void = { _ in },
        onGrantedPermissionsChange: @escaping @Sendable (UInt16) -> Void = { _ in },
        onStateChange: @escaping @Sendable (UInt8, String) -> Void
    ) {
        self.rustCore = rustCore
        self.renderController = renderController
        self.onControlMessage = onControlMessage
        self.onGrantedPermissionsChange = onGrantedPermissionsChange
        self.onStateChange = onStateChange
        self.decoder = VideoToolboxAnnexBDecoder(
            onSetupError: { [weak self] message in
                self?.onStateChange(4, message)
            },
            onDecoded: { [weak self] pixelBuffer, _, frameId, decodeStartUs, decodeDoneUs in
                let clientRef = self
                renderController.submitPixelBuffer(pixelBuffer) {
                    guard let client = clientRef, frameId != 0, decodeStartUs != 0, decodeDoneUs != 0 else { return }
                    client.lock.lock()
                    let handle = client.clientHandle
                    client.lock.unlock()
                    guard let handle else { return }
                    let presentDoneUs = client.rustCore.mediaTimingNowUs()
                    guard presentDoneUs >= decodeDoneUs else { return }
                    _ = client.rustCore.reportMediaClientPresent(
                        handle: handle,
                        frameId: frameId,
                        decodeStartUs: decodeStartUs,
                        decodeDoneUs: decodeDoneUs,
                        presentDoneUs: presentDoneUs
                    )
                }
            },
            onDecodeError: { [weak self] in
                self?.requestKeyframeThrottled(reason: "vt_decode_error")
            }
        )
    }

    deinit {
        disconnect()
    }

    public func setAudioMuted(_ muted: Bool) {
        audioPlayer.setMuted(muted)
    }

    /// 远端为本会话授予的权限位（握手完成后才有值）。
    public var currentGrantedPermissions: UInt16 {
        lock.lock()
        defer { lock.unlock() }
        return grantedPermissions
    }

    /// 读取主控端逐阶段延迟分位统计（recv_to_assembly / decode / render / last_jank）。
    public func streamMetrics() -> (timing: MediaTimingSnapshotDTO?, routeTag: String?) {
        lock.withLock {
            guard let clientHandle else { return (nil, nil) }
            return (rustCore.mediaClientTimingSnapshot(handle: clientHandle),
                    rustCore.mediaClientRouteTag(handle: clientHandle))
        }
    }

    public func connect(
        endpointAddr: String,
        spkiPinHex: String,
        sessionId: String,
        preferredWidth: UInt32,
        preferredHeight: UInt32,
        preferredFps: UInt16,
        bitrateKbps: UInt32,
        enableE2ee: Bool = false
    ) -> Bool {
        disconnect()
        guard rustCore.isMediaTransportSupported else {
            onStateChange(4, "当前 libkfr_core.dylib 不包含 kfr-media-v1 导出符号，请重新构建。")
            return false
        }

        lock.lock()
        lastFrameId = 0
        lastPliRequestTime = 0
        grantedPermissions = 0
        lock.unlock()

        // 基于硬件探测动态上报解码能力掩码：H.264 + HEVC + 硬件 AV1（如支持）+ HDR10。
        let decoderMask = Self.provenDecoderCodecsMask()
        let allowHdr10 = (decoderMask & 0x10) != 0
        let ctx = Unmanaged.passRetained(self)
        let handle = rustCore.connectMediaClient(
            endpointAddr: endpointAddr,
            spkiPinHex: spkiPinHex,
            sessionId: sessionId,
            preferredWidth: preferredWidth,
            preferredHeight: preferredHeight,
            preferredFps: preferredFps,
            bitrateKbps: bitrateKbps,
            codecsMask: decoderMask,
            allowChroma444: false,
            allowHdr10: allowHdr10,
            // 0 表示按 Rust 客户端默认的静止画面帧率请求，宿主会再 clamp 到自己的 1..15。
            staticFps: 0,
            enableE2ee: enableE2ee,
            onFrame: { rawCtx, frameId, ptsUs, codecCode, flags, width, height, ptr, len in
                guard let rawCtx, let ptr, len > 0 else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let decodeStartUs = client.rustCore.mediaTimingNowUs()
                client.checkFrameGap(frameId: frameId, isIdr: (flags & 0x01) != 0)
                // 帧头 HDR10 位（0x04）表示该码流是 10-bit PQ，解码器必须按 P010 输出。
                client.decoder.setHdr10Output((flags & 0x04) != 0)
                let buf = UnsafeBufferPointer(start: ptr, count: Int(len))
                client.decoder.decode(
                    annexB: buf,
                    codecCode: codecCode,
                    ptsUs: ptsUs,
                    frameId: frameId,
                    decodeStartUs: decodeStartUs,
                    timingNowUs: { client.rustCore.mediaTimingNowUs() },
                    frameWidth: UInt32(width),
                    frameHeight: UInt32(height)
                )
            },
            onState: { rawCtx, state, detailPtr in
                guard let rawCtx else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let msg = detailPtr.map { String(cString: $0) } ?? ""
                if state == 2 {
                    client.publishGrantedPermissions()
                }
                client.onStateChange(state, msg)
            },
            userCtx: ctx.toOpaque()
        )
        return finishConnect(handle: handle, ctx: ctx, errorDetail: "无法发起 QUIC 媒体连接（参数或 SPKI 指纹无效）。")
    }

    /// 通过 kfr-server 中转通道建立媒体会话（Rust 核心强制启用内层 E2EE 与双向身份签名校验）。
    public func connectRelay(
        relayAddr: String,
        ticketIdHex: String,
        relaySpkiPinHex: String,
        sessionId: String,
        preferredWidth: UInt32,
        preferredHeight: UInt32,
        preferredFps: UInt16,
        bitrateKbps: UInt32
    ) -> Bool {
        disconnect()
        guard rustCore.isMediaTransportSupported else {
            onStateChange(4, "当前 libkfr_core.dylib 不包含 kfr-media-v1 导出符号，请重新构建。")
            return false
        }

        lock.lock()
        lastFrameId = 0
        lastPliRequestTime = 0
        grantedPermissions = 0
        lock.unlock()

        let decoderMask = Self.provenDecoderCodecsMask()
        let ctx = Unmanaged.passRetained(self)
        let handle = rustCore.connectMediaClientRelay(
            relayAddr: relayAddr,
            ticketIdHex: ticketIdHex,
            relaySpkiPinHex: relaySpkiPinHex,
            sessionId: sessionId,
            preferredWidth: preferredWidth,
            preferredHeight: preferredHeight,
            preferredFps: preferredFps,
            bitrateKbps: bitrateKbps,
            codecsMask: decoderMask,
            onFrame: { rawCtx, frameId, ptsUs, codecCode, flags, width, height, ptr, len in
                guard let rawCtx, let ptr, len > 0 else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let decodeStartUs = client.rustCore.mediaTimingNowUs()
                client.checkFrameGap(frameId: frameId, isIdr: (flags & 0x01) != 0)
                client.decoder.setHdr10Output((flags & 0x04) != 0)
                let buf = UnsafeBufferPointer(start: ptr, count: Int(len))
                client.decoder.decode(
                    annexB: buf,
                    codecCode: codecCode,
                    ptsUs: ptsUs,
                    frameId: frameId,
                    decodeStartUs: decodeStartUs,
                    timingNowUs: { client.rustCore.mediaTimingNowUs() },
                    frameWidth: UInt32(width),
                    frameHeight: UInt32(height)
                )
            },
            onState: { rawCtx, state, detailPtr in
                guard let rawCtx else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let msg = detailPtr.map { String(cString: $0) } ?? ""
                if state == 2 {
                    client.publishGrantedPermissions()
                }
                client.onStateChange(state, msg)
            },
            userCtx: ctx.toOpaque()
        )
        return finishConnect(handle: handle, ctx: ctx, errorDetail: "relay_attach_failed")
    }

    private func finishConnect(
        handle: UnsafeMutableRawPointer?,
        ctx: Unmanaged<MacRemoteMediaClient>,
        errorDetail: String
    ) -> Bool {
        guard let handle else {
            ctx.release()
            onStateChange(4, errorDetail)
            return false
        }

        _ = rustCore.setMediaClientControlCallback(
            handle: handle,
            onControl: { rawCtx, jsonPtr in
                guard let rawCtx, let jsonPtr else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let json = String(cString: jsonPtr)
                switch SessionControlPayload.decodeJson(json) {
                case .sessionPermissions, .permissionRevoked:
                    client.publishGrantedPermissions()
                default:
                    break
                }
                client.onControlMessage(json)
            },
            userCtx: ctx.toOpaque()
        )
        _ = rustCore.setMediaClientAudioCallback(
            handle: handle,
            onAudio: { rawCtx, _, _, pcmPtr, sampleCount in
                guard let rawCtx, let pcmPtr, sampleCount >= 2 else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let buf = UnsafeBufferPointer(start: pcmPtr, count: Int(sampleCount))
                client.audioPlayer.enqueueInterleavedPCM16(buf)
            },
            userCtx: ctx.toOpaque()
        )

        lock.lock()
        clientHandle = handle
        retainedSelf = ctx
        lock.unlock()
        return true
    }

    /// 握手完成后读取宿主实际授予的权限位并推给界面，避免本地猜测远端能力。
    private func publishGrantedPermissions() {
        var permissions: UInt16 = 0
        lock.lock()
        let handle = clientHandle
        lock.unlock()
        if let handle, let granted = rustCore.mediaClientGrantedPermissions(handle: handle) {
            permissions = granted
        }
        lock.lock()
        grantedPermissions = permissions
        lock.unlock()
        onGrantedPermissionsChange(permissions)
    }

    private func checkFrameGap(frameId: UInt64, isIdr: Bool) {
        var gapDetected = false
        lock.lock()
        if lastFrameId > 0 && frameId > lastFrameId + 1 && !isIdr {
            gapDetected = true
        }
        if frameId > lastFrameId {
            lastFrameId = frameId
        }
        lock.unlock()
        if gapDetected {
            requestKeyframeThrottled(reason: "frame_sequence_gap")
        }
    }

    public func requestKeyframeThrottled(reason: String) {
        let now = CFAbsoluteTimeGetCurrent()
        lock.lock()
        let allowed = (now - lastPliRequestTime) >= 0.5
        if allowed { lastPliRequestTime = now }
        lock.unlock()
        guard allowed else { return }
        sendControl(.requestKeyframe(reason: reason))
    }

    public func sendControl(_ payload: SessionControlPayload) {
        lock.lock()
        let handle = clientHandle
        lock.unlock()
        guard let handle, let json = payload.encodeJson() else { return }
        _ = rustCore.sendMediaClientControlJson(handle: handle, json: json)
    }

    /// 依据本机 VideoToolbox 硬件能力构造客户端解码掩码（bit0=H.264, bit1=HEVC, bit2=AV1, bit4=HDR10）。
    public static func provenDecoderCodecsMask() -> UInt8 {
        var mask: UInt8 = 0x01
        if VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) {
            mask |= 0x02 | 0x10
        }
        if VTIsHardwareDecodeSupported(kCMVideoCodecType_AV1) {
            mask |= 0x04
        }
        return mask
    }

    public func sendMouseAbs(normX: Double, normY: Double) {
        let nx = Int32(max(0, min(65535, Int((normX * 65535.0).rounded()))))
        let ny = Int32(max(0, min(65535, Int((normY * 65535.0).rounded()))))
        sendInput(type: 0x01, a: nx, b: ny, c: 0, d: 0)
    }

    public func sendMouseButton(button: Int32, pressed: Bool) {
        sendInput(type: 0x03, a: button, b: pressed ? 1 : 0, c: 0, d: 0)
    }

    public func sendMouseWheel(dx: Int32, dy: Int32) {
        sendInput(type: 0x04, a: dx, b: dy, c: 0, d: 0)
    }

    public func sendKey(keyCode: UInt16, pressed: Bool, modifiers: UInt8) {
        sendInput(type: 0x05, a: Int32(keyCode), b: pressed ? 1 : 0, c: Int32(modifiers), d: 0)
    }

    private func sendInput(type: UInt8, a: Int32, b: Int32, c: Int32, d: Int32) {
        lock.lock()
        let handle = clientHandle
        lock.unlock()
        guard let handle else { return }
        _ = rustCore.sendMediaClientInput(handle: handle, packetType: type, a: a, b: b, c: c, d: d)
    }

    public func disconnect() {
        audioPlayer.stop()
        lock.lock()
        let handle = clientHandle
        let retained = retainedSelf
        clientHandle = nil
        retainedSelf = nil
        lock.unlock()

        if let handle {
            _ = rustCore.setMediaClientControlCallback(handle: handle, onControl: nil, userCtx: nil)
            _ = rustCore.setMediaClientAudioCallback(handle: handle, onAudio: nil, userCtx: nil)
            rustCore.disconnectMediaClient(handle: handle)
        }
        decoder.invalidate()
        retained?.release()
    }
}
