// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live host & client controllers bridging single-port `:52888` `kfr-media-v1` QUIC C ABI
// with ScreenCaptureKit (video + 48kHz stereo audio + multi-display), VideoToolbox hardware Annex-B,
// CAMetalDisplayLink, CGEventPost, bidirectional clipboard, remote cursor shape, adaptive bitrate, and PLI.

import AppKit
import CoreGraphics
import CoreVideo
import Foundation
import os

/// Unified single-port (`:52888`) host controller:
/// Uses ONE `KfrCoreHostHandle*` (`kfr_core_host_start`) serving BOTH `kfr-lan-direct-v1` (auth/pairing)
/// and `kfr-media-v1` (E2EE video + audio + input + control) on ONE TLS 1.3 cert.
public final class MacRemoteMediaHost: @unchecked Sendable {
    private let unifiedCore: KfrUnifiedCoreBridge
    private let inputInjector = MacInputInjector()
    private let lock = NSLock()

    private var hostHandle: UnsafeMutableRawPointer?
    private var captureSource: LocalScreenCaptureSource?
    private var encoder: VideoToolboxAnnexBEncoder?
    private var retainedSelf: Unmanaged<MacRemoteMediaHost>?
    private var onLog: (@Sendable (String) -> Void)?
    private var onPrivacyModeRequest: (@Sendable (Bool) -> Void)?

    // Live session parameters & congestion-adaptive bitrate state
    private var activeCodec: VideoCodec = .hevc
    private var activeWidth: Int = 1920
    private var activeHeight: Int = 1080
    private var activeFps: Int = 120
    private var activeBitrateKbps: Int = 24_000
    private var activeDisplayIndex: Int = 0
    private var audioEnabled: Bool = true
    private var audioSeq: UInt32 = 0
    private var congestionDropsInWindow: Int = 0
    private var congestionWindowStart: CFAbsoluteTime = 0

    // Main-actor host session helpers (clipboard + cursor shape watcher)
    private nonisolated(unsafe) var hostClipboardSync: MacClipboardSyncController?
    private nonisolated(unsafe) var cursorPollTimer: Timer?
    private nonisolated(unsafe) var lastSentCursorShape: String = ""

    public init(
        unifiedCore: KfrUnifiedCoreBridge,
        onPrivacyModeRequest: (@Sendable (Bool) -> Void)? = nil,
        onLog: (@Sendable (String) -> Void)? = nil
    ) {
        self.unifiedCore = unifiedCore
        self.onPrivacyModeRequest = onPrivacyModeRequest
        self.onLog = onLog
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
        tempPasscode: String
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

        let ctx = Unmanaged.passRetained(self)
        let result = unifiedCore.startHost(
            bindAddr: bindAddr,
            displayName: displayName,
            tempPasscode: tempPasscode,
            nativeWidth: nativeW,
            nativeHeight: nativeH,
            maxFps: maxFps,
            codecsMask: 0x03, // HEVC + H.264 HW encode on Apple Silicon
            onInput: { rawCtx, pktType, a, b, c, d in
                guard let rawCtx else { return }
                let host = Unmanaged<MacRemoteMediaHost>.fromOpaque(rawCtx).takeUnretainedValue()
                host.inputInjector.handlePacket(type: pktType, a: a, b: b, c: c, d: d)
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
        self.hostHandle = handle
        self.retainedSelf = ctx
        lock.unlock()
        onLog?("单端口统一主机已启动 (UDP \(bindAddr)，认证/音视频/键鼠/剪贴板同端口同证书)")
        return (true, nil)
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

    public func stop() {
        stopActiveCaptureAndEncoder()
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
        case .displayList, .cursorShape:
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
            let codec: VideoCodec = codecCode == 1 ? .h264 : .hevc
            lock.lock()
            activeCodec = codec
            activeWidth = Int(width)
            activeHeight = Int(height)
            activeFps = Int(fps)
            activeBitrateKbps = Int(bitrateKbps)
            activeDisplayIndex = 0
            audioEnabled = true
            congestionDropsInWindow = 0
            congestionWindowStart = CFAbsoluteTimeGetCurrent()
            lock.unlock()
            onLog?("远端客户端已接入媒体会话 (\(width)×\(height) @ \(fps) FPS, \(bitrateKbps / 1000) Mbps)")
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
            onLog?("远端客户端已断开，停止屏幕/音频采集与硬件编码并释放残余键鼠状态（0% 空闲损耗）")
            inputInjector.releaseAllInputs()
            stopActiveCaptureAndEncoder()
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

        let clip = MacClipboardSyncController()
        clip.start(enabled: true) { [weak self] seq, text in
            self?.sendControl(.clipboardText(seq: seq, text: text))
        }
        hostClipboardSync = clip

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

    @MainActor
    private func stopHostPeripherals() {
        hostClipboardSync?.stop()
        hostClipboardSync = nil
        cursorPollTimer?.invalidate()
        cursorPollTimer = nil
        lastSentCursorShape = ""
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

        do {
            let enc = try VideoToolboxAnnexBEncoder(
                codec: codec,
                width: width,
                height: height,
                targetFps: fps,
                bitrateKbps: bitrateKbps
            ) { [weak self] frameId, ptsUs, cCode, isIdr, w16, h16, annexB in
                guard let self else { return }
                self.lock.lock()
                let handle = self.hostHandle
                self.lock.unlock()
                guard let handle else { return }
                let flags: UInt8 = isIdr ? 0x01 : 0x00
                let rc = self.unifiedCore.sendHostFrame(
                    hostHandle: handle,
                    frameId: frameId,
                    ptsUs: ptsUs,
                    codec: cCode,
                    flags: flags,
                    width: w16,
                    height: h16,
                    payload: annexB
                )
                if rc == 1 {
                    self.noteCongestionDrop()
                }
            }

            let source = LocalScreenCaptureSource(
                onFrame: { pixelBuffer in
                    let ptsUs = UInt64(max(0, (CFAbsoluteTimeGetCurrent() - startTime) * 1_000_000.0))
                    enc.encode(pixelBuffer: pixelBuffer, ptsUs: ptsUs)
                },
                onAudioPcm16: { [weak self] samples, ptsUs in
                    guard let self else { return }
                    self.lock.lock()
                    let handle = self.hostHandle
                    let enabled = self.audioEnabled
                    self.audioSeq &+= 1
                    let seq = self.audioSeq
                    self.lock.unlock()
                    guard enabled, let handle else { return }
                    _ = self.unifiedCore.sendHostAudioPcm16(
                        hostHandle: handle,
                        seq: seq,
                        timestampUs: ptsUs,
                        samples: samples
                    )
                },
                onError: { [weak self] err in
                    self?.onLog?("被控端采集异常：\(err)")
                }
            )
            try await source.start(
                targetFps: fps,
                resolutionPreset: width <= 1920 ? .esports1080p : (width <= 2560 ? .balancedLogical : .nativeHiDPI),
                filterMode: .fastDisplayDirect,
                displayIndex: displayIndex,
                capturesAudio: capturesAudio,
                bypassPreflight: false
            )

            lock.withLock {
                self.encoder = enc
                self.captureSource = source
            }
        } catch {
            onLog?("启动被控端视频编码链路失败：\(error.localizedDescription)")
        }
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
    private let lock = NSLock()

    private var decoder: VideoToolboxAnnexBDecoder!
    private var clientHandle: UnsafeMutableRawPointer?
    private var retainedSelf: Unmanaged<MacRemoteMediaClient>?
    private var lastFrameId: UInt64 = 0
    private var lastPliRequestTime: CFAbsoluteTime = 0

    public init(
        rustCore: RustCoreDynamicClient,
        renderController: StreamRenderController,
        onControlMessage: @escaping @Sendable (String) -> Void = { _ in },
        onStateChange: @escaping @Sendable (UInt8, String) -> Void
    ) {
        self.rustCore = rustCore
        self.renderController = renderController
        self.onControlMessage = onControlMessage
        self.onStateChange = onStateChange
        self.decoder = VideoToolboxAnnexBDecoder(
            onDecoded: { pixelBuffer, _ in
                renderController.submitPixelBuffer(pixelBuffer)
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

    public func connect(
        endpointAddr: String,
        spkiPinHex: String,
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
        lock.unlock()

        let ctx = Unmanaged.passRetained(self)
        let handle = rustCore.connectMediaClient(
            endpointAddr: endpointAddr,
            spkiPinHex: spkiPinHex,
            sessionId: sessionId,
            preferredWidth: preferredWidth,
            preferredHeight: preferredHeight,
            preferredFps: preferredFps,
            bitrateKbps: bitrateKbps,
            codecsMask: 0x03, // HEVC + H.264
            enableE2ee: true,
            onFrame: { rawCtx, frameId, ptsUs, codecCode, flags, _, _, ptr, len in
                guard let rawCtx, let ptr, len > 0 else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                client.checkFrameGap(frameId: frameId, isIdr: (flags & 0x01) != 0)
                let buf = UnsafeBufferPointer(start: ptr, count: Int(len))
                client.decoder.decode(annexB: buf, codecCode: codecCode, ptsUs: ptsUs)
            },
            onState: { rawCtx, state, detailPtr in
                guard let rawCtx else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                let msg = detailPtr.map { String(cString: $0) } ?? ""
                client.onStateChange(state, msg)
            },
            userCtx: ctx.toOpaque()
        )
        guard let handle else {
            ctx.release()
            onStateChange(4, "无法发起 QUIC 媒体连接（参数或 SPKI 指纹无效）。")
            return false
        }

        _ = rustCore.setMediaClientControlCallback(
            handle: handle,
            onControl: { rawCtx, jsonPtr in
                guard let rawCtx, let jsonPtr else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
                client.onControlMessage(String(cString: jsonPtr))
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
