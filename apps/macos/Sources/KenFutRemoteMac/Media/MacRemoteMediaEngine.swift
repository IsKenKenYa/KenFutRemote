// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live host & client controllers bridging `kfr_media_*` QUIC C ABI (`libkfr_core.dylib`)
// with ScreenCaptureKit, VideoToolbox hardware Annex-B HEVC/H.264, CAMetalDisplayLink, and CGEventPost.

import AppKit
import CoreGraphics
import CoreVideo
import Foundation
import os

/// Unified single-port (`:52888`) host controller:
/// Uses ONE `KfrCoreHostHandle*` (`kfr_core_host_start`) serving BOTH `kfr-lan-direct-v1` (auth/pairing)
/// and `kfr-media-v1` (E2EE video + input) on ONE TLS 1.3 cert — zero `:52889`, zero `kfrd` child process.
public final class MacRemoteMediaHost: @unchecked Sendable {
    private let unifiedCore: KfrUnifiedCoreBridge
    private let inputInjector = MacInputInjector()
    private let lock = NSLock()

    private var hostHandle: UnsafeMutableRawPointer?
    private var captureSource: LocalScreenCaptureSource?
    private var encoder: VideoToolboxAnnexBEncoder?
    private var retainedSelf: Unmanaged<MacRemoteMediaHost>?
    private var onLog: (@Sendable (String) -> Void)?

    public init(unifiedCore: KfrUnifiedCoreBridge, onLog: (@Sendable (String) -> Void)? = nil) {
        self.unifiedCore = unifiedCore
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

        let bounds = CGDisplayBounds(CGMainDisplayID())
        let nativeW = UInt32(max(640, Int(bounds.width.rounded())))
        let nativeH = UInt32(max(360, Int(bounds.height.rounded())))
        let maxFps: UInt16 = 144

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
        self.hostHandle = handle
        self.retainedSelf = ctx
        lock.unlock()
        onLog?("单端口统一主机已启动 (UDP \(bindAddr)，认证与 E2EE 媒体同端口同证书)")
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
            unifiedCore.stopHost(hostHandle: handle)
        }
        retained?.release()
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
            onLog?("远端客户端已接入媒体会话 (\(width)×\(height) @ \(fps) FPS, \(bitrateKbps / 1000) Mbps)")
            Task { [weak self] in
                await self?.startCaptureAndEncoder(
                    codec: codecCode == 1 ? .h264 : .hevc,
                    width: Int(width),
                    height: Int(height),
                    fps: Int(fps),
                    bitrateKbps: Int(bitrateKbps)
                )
            }
        } else if state == 2 {
            onLog?("远端客户端已断开，停止屏幕采集与硬件编码并释放残余键鼠状态（0% 空闲损耗）")
            inputInjector.releaseAllInputs()
            stopActiveCaptureAndEncoder()
        } else if state == 3 {
            lock.lock()
            encoder?.requestKeyframe()
            lock.unlock()
        }
    }

    private func startCaptureAndEncoder(
        codec: VideoCodec,
        width: Int,
        height: Int,
        fps: Int,
        bitrateKbps: Int
    ) async {
        stopActiveCaptureAndEncoder()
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
                _ = self.unifiedCore.sendHostFrame(
                    hostHandle: handle,
                    frameId: frameId,
                    ptsUs: ptsUs,
                    codec: cCode,
                    flags: flags,
                    width: w16,
                    height: h16,
                    payload: annexB
                )
            }

            let source = LocalScreenCaptureSource(
                onFrame: { pixelBuffer in
                    let ptsUs = UInt64(max(0, (CFAbsoluteTimeGetCurrent() - startTime) * 1_000_000.0))
                    enc.encode(pixelBuffer: pixelBuffer, ptsUs: ptsUs)
                },
                onError: { [weak self] err in
                    self?.onLog?("被控端采集异常：\(err)")
                }
            )
            try await source.start(
                targetFps: fps,
                resolutionPreset: width <= 1920 ? .esports1080p : (width <= 2560 ? .balancedLogical : .nativeHiDPI),
                filterMode: .fastDisplayDirect,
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

    private func stopActiveCaptureAndEncoder() {
        inputInjector.releaseAllInputs()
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
}

/// Client-side controller: dials `<host_ip>:52889` (`kfr-media-v1`) with strict SPKI TOFU pin + E2EE,
/// decodes live Annex-B HEVC/H.264 frames via hardware `VideoToolboxAnnexBDecoder` straight into
/// `StreamRenderController` (`CAMetalDisplayLink`), and sends mouse/keyboard events over RFC 9221 `QUIC DATAGRAM`.
public final class MacRemoteMediaClient: @unchecked Sendable {
    private let rustCore: RustCoreDynamicClient
    private let renderController: StreamRenderController
    private let decoder: VideoToolboxAnnexBDecoder
    private let onStateChange: @Sendable (UInt8, String) -> Void
    private let lock = NSLock()

    private var clientHandle: UnsafeMutableRawPointer?
    private var retainedSelf: Unmanaged<MacRemoteMediaClient>?

    public init(
        rustCore: RustCoreDynamicClient,
        renderController: StreamRenderController,
        onStateChange: @escaping @Sendable (UInt8, String) -> Void
    ) {
        self.rustCore = rustCore
        self.renderController = renderController
        self.onStateChange = onStateChange
        self.decoder = VideoToolboxAnnexBDecoder { pixelBuffer, _ in
            renderController.submitPixelBuffer(pixelBuffer)
        }
    }

    deinit {
        disconnect()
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
            onFrame: { rawCtx, _, ptsUs, codecCode, _, _, _, ptr, len in
                guard let rawCtx, let ptr, len > 0 else { return }
                let client = Unmanaged<MacRemoteMediaClient>.fromOpaque(rawCtx).takeUnretainedValue()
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
        lock.lock()
        clientHandle = handle
        retainedSelf = ctx
        lock.unlock()
        return true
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
        lock.lock()
        let handle = clientHandle
        let retained = retainedSelf
        clientHandle = nil
        retainedSelf = nil
        lock.unlock()

        if let handle {
            rustCore.disconnectMediaClient(handle: handle)
        }
        decoder.invalidate()
        retained?.release()
    }
}
