// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Dedicated CAMetalLayer + off-main-thread CAMetalDisplayLink presentation engine with zero-copy
// CVMetalTextureCache (FP16 NV12 BT.709 & BGRA), triple-buffered GPU backpressure, and low-power idle skip.

import AppKit
import CoreVideo
import Metal
import os
import QuartzCore
import SwiftUI

/// Frame presentation configuration passed into the independent Metal display-link renderer.
public struct MetalRenderConfiguration: Sendable, Equatable {
    public let targetFps: Int
    public let isPaused: Bool
    public let excludeWindowFromCapture: Bool

    public init(
        targetFps: Int,
        isPaused: Bool = false,
        excludeWindowFromCapture: Bool = true
    ) {
        self.targetFps = max(30, min(240, targetFps))
        self.isPaused = isPaused
        self.excludeWindowFromCapture = excludeWindowFromCapture
    }
}

public struct MetalRenderStats: Sendable, Equatable {
    public let fps: Double
    public let width: Int
    public let height: Int
    public let totalPresentedFrames: Int
    public let decodeMs: Double
    public let encodeMs: Double
    public let gpuMs: Double
    public let coalescedDrops: Int
    public let pixelFormatLabel: String

    public init(
        fps: Double,
        width: Int,
        height: Int,
        totalPresentedFrames: Int,
        decodeMs: Double = 0,
        encodeMs: Double,
        gpuMs: Double,
        coalescedDrops: Int,
        pixelFormatLabel: String
    ) {
        self.fps = fps
        self.width = width
        self.height = height
        self.totalPresentedFrames = totalPresentedFrames
        self.decodeMs = decodeMs
        self.encodeMs = encodeMs
        self.gpuMs = gpuMs
        self.coalescedDrops = coalescedDrops
        self.pixelFormatLabel = pixelFormatLabel
    }

    public var renderedFps: Double { fps }
    public var renderMs: Double { decodeMs + encodeMs + gpuMs }
}

public enum MetalRendererError: Error, LocalizedError, Sendable {
    case noMetalDevice
    case commandQueueCreationFailed
    case textureCacheCreationFailed(CVReturn)
    case shaderCompilationFailed(String)
    case pipelineCreationFailed(String)
    case textureCreationFailed(CVReturn)
    case offscreenTextureFailed

    public var errorDescription: String? {
        switch self {
        case .noMetalDevice: "未检测到可用的 Apple Metal GPU 设备。"
        case .commandQueueCreationFailed: "Metal CommandQueue 创建失败。"
        case .textureCacheCreationFailed(let code): "CVMetalTextureCache 初始化失败 (CVReturn \(code))。"
        case .shaderCompilationFailed(let msg): "Metal 着色器编译失败：\(msg)"
        case .pipelineCreationFailed(let msg): "Metal 渲染管线创建失败：\(msg)"
        case .textureCreationFailed(let code): "零拷贝纹理绑定失败 (CVReturn \(code))。"
        case .offscreenTextureFailed: "离屏校验纹理创建失败。"
        }
    }
}

private let kMetalBlitShaderSource = """
#include <metal_stdlib>
using namespace metal;

struct VertexOut {
    float4 position [[position]];
    float2 uv;
};

struct AspectUniforms {
    float2 scale;
};

struct YCbCrUniforms {
    float yOffset;
    float yScale;
    float cbcrScale;
    /// 采样值到 [0,1] 的换算系数：8-bit 通道为 1.0，10-bit P010（10 bit 放在 16 bit 高位）为 1024/1023。
    float rawScale;
};

vertex VertexOut kfr_quad_vertex(uint vid [[vertex_id]], constant AspectUniforms &u [[buffer(0)]]) {
    const float2 positions[4] = {
        float2(-1.0, -1.0),
        float2( 1.0, -1.0),
        float2(-1.0,  1.0),
        float2( 1.0,  1.0),
    };
    const float2 uvs[4] = {
        float2(0.0, 1.0),
        float2(1.0, 1.0),
        float2(0.0, 0.0),
        float2(1.0, 0.0),
    };
    VertexOut out;
    out.position = float4(positions[vid] * u.scale, 0.0, 1.0);
    out.uv = uvs[vid];
    return out;
}

fragment half4 kfr_bgra_fragment(VertexOut in [[stage_in]], texture2d<half> tex [[texture(0)]]) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    return tex.sample(s, in.uv);
}

fragment half4 kfr_nv12_fragment(
    VertexOut in [[stage_in]],
    texture2d<half> texY [[texture(0)]],
    texture2d<half> texCbCr [[texture(1)]],
    constant YCbCrUniforms &u [[buffer(0)]]
) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    // FP16 (half) arithmetic doubles ALU throughput and halves register pressure on Apple Silicon GPUs.
    half y = (texY.sample(s, in.uv).r * half(u.rawScale) - half(u.yOffset)) * half(u.yScale);
    half2 cbcr = (texCbCr.sample(s, in.uv).rg * half(u.rawScale) - half2(0.5h, 0.5h)) * half(u.cbcrScale);
    // ITU-R BT.709 YCbCr -> RGB matrix
    half r = y + 1.5748h * cbcr.y;
    half g = y - 0.1873h * cbcr.x - 0.4681h * cbcr.y;
    half b = y + 1.8556h * cbcr.x;
    return half4(saturate(half3(r, g, b)), 1.0h);
}

// HDR10 码流按 BT.2020 + ST.2084 (PQ) 编码；这里还原线性光、转到 BT.709 色域并按 SDR 参考白
// 100 nit 曝光，最后做 BT.709 伽马压缩，让 10-bit P010 帧在 SDR 显示通道上可读。
inline float3 kfr_pq_eotf(float3 encoded) {
    const float m1 = 0.1593017578125;
    const float m2 = 78.84375;
    const float c1 = 0.8359375;
    const float c2 = 18.8515625;
    const float c3 = 18.6875;
    float3 p = pow(max(encoded, 0.0), float3(1.0 / m2));
    float3 numerator = max(p - c1, 0.0);
    float3 denominator = max(c2 - c3 * p, 1.0e-6);
    return pow(numerator / denominator, float3(1.0 / m1));
}

fragment half4 kfr_nv12_hdr_fragment(
    VertexOut in [[stage_in]],
    texture2d<float> texY [[texture(0)]],
    texture2d<float> texCbCr [[texture(1)]],
    constant YCbCrUniforms &u [[buffer(0)]]
) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    float y = (texY.sample(s, in.uv).r * u.rawScale - u.yOffset) * u.yScale;
    float2 cbcr = (texCbCr.sample(s, in.uv).rg * u.rawScale - float2(0.5, 0.5)) * u.cbcrScale;
    // BT.2020 非恒定亮度 YCbCr -> RGB
    float3 rgb = float3(
        y + 1.4746 * cbcr.y,
        y - 0.1646 * cbcr.x - 0.5714 * cbcr.y,
        y + 1.8814 * cbcr.x
    );
    float3 linear2020 = kfr_pq_eotf(clamp(rgb, 0.0, 1.0));
    // BT.2020 -> BT.709 色域矩阵
    const float3x3 rec2020ToRec709 = float3x3(
        float3( 1.6605, -0.1246, -0.0182),
        float3(-0.5876,  1.1329, -0.1006),
        float3(-0.0728, -0.0083,  1.1187)
    );
    float3 linear709 = max(rec2020ToRec709 * linear2020, 0.0);
    // PQ 以 10000 nit 归一，SDR 参考白为 100 nit，因此放大 100 倍后压到 [0,1] 并做伽马压缩。
    float3 sdr = pow(clamp(linear709 * 100.0, 0.0, 1.0), float3(1.0 / 2.2));
    return half4(half3(sdr), 1.0h);
}
"""

struct YCbCrUniforms {
    var yOffset: Float
    var yScale: Float
    var cbcrScale: Float
    var rawScale: Float

    static let fullRange = YCbCrUniforms(yOffset: 0.0, yScale: 1.0, cbcrScale: 1.0, rawScale: 1.0)
    static let videoRange = YCbCrUniforms(
        yOffset: 16.0 / 255.0,
        yScale: 255.0 / 219.0,
        cbcrScale: 255.0 / 224.0,
        rawScale: 1.0
    )
    /// P010 10-bit 视频范围：10 bit 存放在 16 bit 高位，采样归一化后需乘 1024/1023 才回到 10 bit 刻度。
    static let videoRange10Bit = YCbCrUniforms(
        yOffset: 64.0 / 1023.0,
        yScale: 1023.0 / 876.0,
        cbcrScale: 1023.0 / 896.0,
        rawScale: 1024.0 / 1023.0
    )
    static let fullRange10Bit = YCbCrUniforms(yOffset: 0.0, yScale: 1.0, cbcrScale: 1.0, rawScale: 1024.0 / 1023.0)
}

private struct SendablePixelBuffer: @unchecked Sendable {
    let buffer: CVPixelBuffer
    let decodeMs: Double
    let onPresented: (@Sendable () -> Void)?
}

/// Thread-safe handle owned by `StreamSessionView` so `MetalStreamView.makeNSView` never mutates
/// SwiftUI `@State` during a view update pass. Only buffers an early frame *before* the renderer
/// attaches, then immediately releases it so ScreenCaptureKit's IOSurface pool is never starved.
public final class StreamRenderController: @unchecked Sendable {
    private struct State: @unchecked Sendable {
        var renderer: MetalStreamRenderer?
        var preAttachBuffer: SendablePixelBuffer?
        var submittedFrameCount: Int = 0
        var lastFrameSubmittedAt: ContinuousClock.Instant?
        var nextFrameWake: (@Sendable () -> Void)?
    }

    private let lock = OSAllocatedUnfairLock(initialState: State())

    public init() {}

    func attach(renderer: MetalStreamRenderer) {
        let buffered = lock.withLock { state -> SendablePixelBuffer? in
            state.renderer = renderer
            let pending = state.preAttachBuffer
            state.preAttachBuffer = nil
            return pending
        }
        if let buffered {
            renderer.submitPixelBuffer(buffered.buffer, decodeMs: buffered.decodeMs, onPresented: buffered.onPresented)
        }
    }

    func detach(renderer: MetalStreamRenderer) {
        lock.withLock { state in
            if state.renderer === renderer {
                state.renderer = nil
            }
        }
    }

    public func submitPixelBuffer(
        _ pixelBuffer: CVPixelBuffer,
        decodeMs: Double = 0,
        onPresented: (@Sendable () -> Void)? = nil
    ) {
        let wrapped = SendablePixelBuffer(buffer: pixelBuffer, decodeMs: decodeMs, onPresented: onPresented)
        let now = ContinuousClock.now
        let (target, wakeHandler) = lock.withLock { state -> (MetalStreamRenderer?, (@Sendable () -> Void)?) in
            state.submittedFrameCount += 1
            state.lastFrameSubmittedAt = now
            let wake = state.nextFrameWake
            state.nextFrameWake = nil
            if let renderer = state.renderer {
                return (renderer, wake)
            }
            state.preAttachBuffer = wrapped
            return (nil, wake)
        }
        target?.submitPixelBuffer(wrapped.buffer, decodeMs: wrapped.decodeMs, onPresented: wrapped.onPresented)
        wakeHandler?()
    }

    public var submittedFrameCount: Int {
        lock.withLock { $0.submittedFrameCount }
    }

    public var lastFrameSubmittedAt: ContinuousClock.Instant? {
        lock.withLock { $0.lastFrameSubmittedAt }
    }

    /// 一次性注册下一帧到达唤醒回调（仅在进入 5 秒无帧保护后挂接，正常 240 FPS 热路径零额外开销）。
    public func armNextFrameWake(_ handler: @escaping @Sendable () -> Void) {
        lock.withLock { state in
            state.nextFrameWake = handler
        }
    }

    public func clearNextFrameWake() {
        lock.withLock { state in
            state.nextFrameWake = nil
        }
    }

    public func clearPendingFrame() {
        lock.withLock { state in
            state.preAttachBuffer = nil
            state.lastFrameSubmittedAt = nil
            state.nextFrameWake = nil
        }
    }
}

/// Dedicated off-main-thread `CAMetalDisplayLink` presentation engine.
/// Consumes only the latest incoming IOSurface on each display-link tick, skips idle ticks for zero GPU
/// overhead on static desktops, and bounds in-flight GPU work to 3 frames for flat RAM footprint.
final class MetalStreamRenderer: NSObject, CAMetalDisplayLinkDelegate, @unchecked Sendable {
    struct Pipelines {
        let bgra: MTLRenderPipelineState
        let nv12: MTLRenderPipelineState
        let nv12Hdr: MTLRenderPipelineState
    }

    private struct SharedState: @unchecked Sendable {
        var latestBuffer: SendablePixelBuffer?
        var coalescedDropsInWindow: Int = 0
        var configuration: MetalRenderConfiguration
        var isWindowVisibilityPaused: Bool = false
        var resetStatsWindow: Bool = false
        var screenMaxFps: Int = 144
        var drawableSize: CGSize = .zero
        var isActive: Bool = false
        var activeGeneration: UInt64 = 0
        var gpuMsAccum: Double = 0
        var gpuSamplesInWindow: Int = 0
        var decodeMsAccum: Double = 0
        var decodeSamplesInWindow: Int = 0

        var effectiveIsPaused: Bool {
            configuration.isPaused || isWindowVisibilityPaused
        }
    }

    private let stateLock: OSAllocatedUnfairLock<SharedState>
    private let inFlightSemaphore = DispatchSemaphore(value: 3)

    private let metalLayer: CAMetalLayer
    private let device: MTLDevice?
    private let commandQueue: MTLCommandQueue?
    private let pipelines: Pipelines?
    private let initError: MetalRendererError?
    private var textureCache: CVMetalTextureCache?

    // Dedicated display-link thread + RunLoop (strictly off main thread), keyed by generation
    // so rapid start/stop/reattach never leaks a worker or cancels a newer worker.
    private let threadLifecycleLock = NSLock()
    private var activeWorkerGeneration: UInt64 = 0
    private var displayLinkRunLoop: CFRunLoop?
    private var displayLink: CAMetalDisplayLink?
    private var hasReportedInitError = false

    private let onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)?
    private let onError: (@Sendable (String) -> Void)?

    // Accessed strictly on the display-link thread.
    private var totalPresentedFrames = 0
    private var framesInWindow = 0
    private var encodeMsAccum = 0.0
    private var windowStartTime = CFAbsoluteTimeGetCurrent()

    init(
        metalLayer: CAMetalLayer,
        configuration: MetalRenderConfiguration,
        onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)? = nil,
        onError: (@Sendable (String) -> Void)? = nil
    ) {
        self.metalLayer = metalLayer
        self.stateLock = OSAllocatedUnfairLock(initialState: SharedState(configuration: configuration))
        self.onStatsUpdate = onStatsUpdate
        self.onError = onError

        if let device = MTLCreateSystemDefaultDevice() {
            self.device = device
            if let queue = device.makeCommandQueue() {
                self.commandQueue = queue
                var cache: CVMetalTextureCache?
                let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
                if cacheStatus == kCVReturnSuccess, let cache {
                    self.textureCache = cache
                    switch Self.buildPipelines(device: device) {
                    case .success(let built):
                        self.pipelines = built
                        self.initError = nil
                    case .failure(let error):
                        self.pipelines = nil
                        self.initError = error
                    }
                } else {
                    self.textureCache = nil
                    self.pipelines = nil
                    self.initError = .textureCacheCreationFailed(cacheStatus)
                }
            } else {
                self.commandQueue = nil
                self.textureCache = nil
                self.pipelines = nil
                self.initError = .commandQueueCreationFailed
            }
        } else {
            self.device = nil
            self.commandQueue = nil
            self.textureCache = nil
            self.pipelines = nil
            self.initError = .noMetalDevice
        }

        super.init()

        metalLayer.device = self.device
        metalLayer.pixelFormat = .bgra8Unorm
        metalLayer.framebufferOnly = true
        metalLayer.presentsWithTransaction = false
        metalLayer.maximumDrawableCount = 3
        metalLayer.displaySyncEnabled = true
        metalLayer.allowsNextDrawableTimeout = true
    }

    static func buildPipelines(device: MTLDevice) -> Result<Pipelines, MetalRendererError> {
        let library: MTLLibrary
        do {
            library = try device.makeLibrary(source: kMetalBlitShaderSource, options: nil)
        } catch {
            return .failure(.shaderCompilationFailed(error.localizedDescription))
        }
        guard let vertexFn = library.makeFunction(name: "kfr_quad_vertex"),
              let bgraFn = library.makeFunction(name: "kfr_bgra_fragment"),
              let nv12Fn = library.makeFunction(name: "kfr_nv12_fragment"),
              let nv12HdrFn = library.makeFunction(name: "kfr_nv12_hdr_fragment")
        else {
            return .failure(.shaderCompilationFailed("Missing Metal shader entry point"))
        }

        let bgraDesc = MTLRenderPipelineDescriptor()
        bgraDesc.vertexFunction = vertexFn
        bgraDesc.fragmentFunction = bgraFn
        bgraDesc.colorAttachments[0].pixelFormat = .bgra8Unorm

        let nv12Desc = MTLRenderPipelineDescriptor()
        nv12Desc.vertexFunction = vertexFn
        nv12Desc.fragmentFunction = nv12Fn
        nv12Desc.colorAttachments[0].pixelFormat = .bgra8Unorm

        let nv12HdrDesc = MTLRenderPipelineDescriptor()
        nv12HdrDesc.vertexFunction = vertexFn
        nv12HdrDesc.fragmentFunction = nv12HdrFn
        nv12HdrDesc.colorAttachments[0].pixelFormat = .bgra8Unorm

        do {
            let bgraState = try device.makeRenderPipelineState(descriptor: bgraDesc)
            let nv12State = try device.makeRenderPipelineState(descriptor: nv12Desc)
            let nv12HdrState = try device.makeRenderPipelineState(descriptor: nv12HdrDesc)
            return .success(Pipelines(bgra: bgraState, nv12: nv12State, nv12Hdr: nv12HdrState))
        } catch {
            return .failure(.pipelineCreationFailed(error.localizedDescription))
        }
    }

    // MARK: - Lifecycle & Display Link

    func start() {
        if let initError, !hasReportedInitError {
            hasReportedInitError = true
            onError?(initError.localizedDescription)
            return
        }

        let (gen, targetFps, screenMax, initialPaused) = stateLock.withLock { st -> (UInt64, Int, Int, Bool) in
            st.isActive = true
            st.activeGeneration &+= 1
            return (st.activeGeneration, st.configuration.targetFps, st.screenMaxFps, st.effectiveIsPaused)
        }

        threadLifecycleLock.lock()
        let prevLoop = displayLinkRunLoop
        let prevLink = displayLink
        activeWorkerGeneration = gen
        displayLinkRunLoop = nil
        displayLink = nil
        threadLifecycleLock.unlock()

        if let prevLoop {
            CFRunLoopPerformBlock(prevLoop, CFRunLoopMode.commonModes.rawValue) {
                prevLink?.isPaused = true
                CFRunLoopStop(prevLoop)
            }
            CFRunLoopWakeUp(prevLoop)
        }

        let thread = Thread { [weak self] in
            guard let self else { return }
            self.runDisplayLinkThread(
                generation: gen,
                initialTargetFps: targetFps,
                screenMaxFps: screenMax,
                initialPaused: initialPaused
            )
        }
        thread.name = "com.iskenkenya.kfremote.metal.displaylink.\(gen)"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    private func runDisplayLinkThread(
        generation: UInt64,
        initialTargetFps: Int,
        screenMaxFps: Int,
        initialPaused: Bool
    ) {
        autoreleasepool {
            let runLoop = RunLoop.current
            let cfRunLoop = CFRunLoopGetCurrent()

            // Abort immediately if `stop()` or a newer `start()` superseded this generation
            // before the worker thread even published its RunLoop.
            // Re-read the latest visibility/rate state under `threadLifecycleLock` so a resume
            // that arrived before `displayLink` was published cannot be lost.
            threadLifecycleLock.lock()
            let currentState = stateLock.withLock { st -> (Int, Int, Bool)? in
                guard st.isActive, st.activeGeneration == generation else { return nil }
                return (st.configuration.targetFps, st.screenMaxFps, st.effectiveIsPaused)
            }
            guard activeWorkerGeneration == generation,
                  let (currentTargetFps, currentScreenMax, currentPaused) = currentState else {
                threadLifecycleLock.unlock()
                return
            }

            let link = CAMetalDisplayLink(metalLayer: metalLayer)
            link.delegate = self
            link.preferredFrameLatency = 1.0
            link.preferredFrameRateRange = Self.frameRateRange(
                targetFps: currentTargetFps,
                screenMaxFps: currentScreenMax
            )
            link.isPaused = currentPaused
            link.add(to: runLoop, forMode: .common)

            displayLinkRunLoop = cfRunLoop
            displayLink = link
            threadLifecycleLock.unlock()

            windowStartTime = CFAbsoluteTimeGetCurrent()
            framesInWindow = 0
            encodeMsAccum = 0

            CFRunLoopRun()

            link.invalidate()
            threadLifecycleLock.lock()
            if activeWorkerGeneration == generation {
                if displayLink === link { displayLink = nil }
                if displayLinkRunLoop === cfRunLoop { displayLinkRunLoop = nil }
            }
            threadLifecycleLock.unlock()
        }
    }

    func updateConfiguration(_ newConfiguration: MetalRenderConfiguration) {
        let (screenMax, effectivePaused) = stateLock.withLock { st -> (Int, Bool) in
            st.configuration = newConfiguration
            return (st.screenMaxFps, st.effectiveIsPaused)
        }
        applyDisplayLinkRange(targetFps: newConfiguration.targetFps, screenMaxFps: screenMax, isPaused: effectivePaused)
    }

    func updateScreenMaxRefreshRate(_ maxFps: Int) {
        let clampedScreen = max(60, min(240, maxFps))
        let update = stateLock.withLock { st -> (MetalRenderConfiguration, Bool)? in
            guard st.screenMaxFps != clampedScreen else { return nil }
            st.screenMaxFps = clampedScreen
            return (st.configuration, st.effectiveIsPaused)
        }
        if let (cfg, effectivePaused) = update {
            applyDisplayLinkRange(targetFps: cfg.targetFps, screenMaxFps: clampedScreen, isPaused: effectivePaused)
        }
    }

    /// 窗口最小化或被完全遮挡时暂停 CAMetalDisplayLink 与 drawable 获取，降低后台 GPU 占用；
    /// 恢复可见时重置统计窗口并立刻恢复渲染，解码侧仍持续保留最新帧以秒级恢复画面。
    func setWindowVisibilityPaused(_ paused: Bool) {
        let update = stateLock.withLock { st -> (Int, Int, Bool, Bool)? in
            guard st.isWindowVisibilityPaused != paused else { return nil }
            st.isWindowVisibilityPaused = paused
            if !paused {
                st.resetStatsWindow = true
                st.coalescedDropsInWindow = 0
                st.gpuMsAccum = 0
                st.gpuSamplesInWindow = 0
                st.decodeMsAccum = 0
                st.decodeSamplesInWindow = 0
            }
            return (st.configuration.targetFps, st.screenMaxFps, st.effectiveIsPaused, paused)
        }
        guard let (targetFps, screenMax, effectivePaused, flushCache) = update else { return }
        applyDisplayLinkRange(
            targetFps: targetFps,
            screenMaxFps: screenMax,
            isPaused: effectivePaused,
            flushTextureCache: flushCache
        )
    }

    private func applyDisplayLinkRange(
        targetFps: Int,
        screenMaxFps: Int,
        isPaused: Bool,
        flushTextureCache: Bool = false
    ) {
        threadLifecycleLock.lock()
        let cfLoop = displayLinkRunLoop
        let link = displayLink
        threadLifecycleLock.unlock()

        if let cfLoop, let link {
            let range = Self.frameRateRange(targetFps: targetFps, screenMaxFps: screenMaxFps)
            CFRunLoopPerformBlock(cfLoop, CFRunLoopMode.commonModes.rawValue) { [weak self] in
                link.preferredFrameRateRange = range
                link.isPaused = isPaused
                if flushTextureCache, let cache = self?.textureCache {
                    CVMetalTextureCacheFlush(cache, 0)
                }
            }
            CFRunLoopWakeUp(cfLoop)
        }
    }

    func updateDrawableSize(_ size: CGSize, scale: CGFloat) {
        guard size.width > 0, size.height > 0 else { return }
        let pixelWidth = max(1, Int((size.width * scale).rounded()))
        let pixelHeight = max(1, Int((size.height * scale).rounded()))
        let nextSize = CGSize(width: pixelWidth, height: pixelHeight)

        let changed = stateLock.withLock { st -> Bool in
            guard st.drawableSize != nextSize else { return false }
            st.drawableSize = nextSize
            return true
        }
        if changed {
            metalLayer.drawableSize = nextSize
        }
    }

    /// Zero-copy submission: atomically replaces the pending slot (coalescing stale frames)
    /// so `CAMetalDisplayLink` always draws the freshest IOSurface with minimum latency.
    func submitPixelBuffer(
        _ pixelBuffer: CVPixelBuffer,
        decodeMs: Double = 0,
        onPresented: (@Sendable () -> Void)? = nil
    ) {
        let wrapped = SendablePixelBuffer(buffer: pixelBuffer, decodeMs: decodeMs, onPresented: onPresented)
        stateLock.withLock { st in
            if st.latestBuffer != nil && !st.effectiveIsPaused {
                st.coalescedDropsInWindow += 1
            }
            if !st.effectiveIsPaused && decodeMs > 0 && decodeMs < 1000 {
                st.decodeMsAccum += decodeMs
                st.decodeSamplesInWindow += 1
            }
            st.latestBuffer = wrapped
        }
    }

    func stop() {
        stateLock.withLock { st in
            st.isActive = false
            st.activeGeneration &+= 1
            st.latestBuffer = nil
        }

        threadLifecycleLock.lock()
        activeWorkerGeneration &+= 1
        let cfLoop = displayLinkRunLoop
        let link = displayLink
        displayLinkRunLoop = nil
        displayLink = nil
        threadLifecycleLock.unlock()

        if let cfLoop {
            CFRunLoopPerformBlock(cfLoop, CFRunLoopMode.commonModes.rawValue) {
                link?.isPaused = true
                CFRunLoopStop(cfLoop)
            }
            CFRunLoopWakeUp(cfLoop)
        }

        if let cache = textureCache {
            CVMetalTextureCacheFlush(cache, 0)
        }
    }

    // MARK: - CAMetalDisplayLinkDelegate (runs strictly on dedicated display-link thread)

    func metalDisplayLink(_ link: CAMetalDisplayLink, needsUpdate update: CAMetalDisplayLink.Update) {
        let taken = stateLock.withLock { st -> (SendablePixelBuffer?, CGSize, Bool, Bool) in
            let shouldReset = st.resetStatsWindow
            if shouldReset { st.resetStatsWindow = false }
            guard st.isActive, !st.effectiveIsPaused, st.drawableSize.width >= 1, st.drawableSize.height >= 1 else {
                return (nil, st.drawableSize, false, shouldReset)
            }
            let buf = st.latestBuffer
            st.latestBuffer = nil
            return (buf, st.drawableSize, true, shouldReset)
        }

        if taken.3 {
            windowStartTime = CFAbsoluteTimeGetCurrent()
            framesInWindow = 0
            encodeMsAccum = 0
        }

        // Low-power idle skip: when hidden/paused or no new frame arrived since the last tick, don't wake the GPU.
        guard taken.2, let wrapped = taken.0 else {
            return
        }

        presentPixelBuffer(
            wrapped.buffer,
            decodeMs: wrapped.decodeMs,
            onPresented: wrapped.onPresented,
            drawable: update.drawable,
            drawableSize: taken.1
        )
    }

    private func presentPixelBuffer(
        _ pixelBuffer: CVPixelBuffer,
        decodeMs: Double,
        onPresented: (@Sendable () -> Void)?,
        drawable: CAMetalDrawable,
        drawableSize: CGSize
    ) {
        guard let commandQueue, let pipelines, let textureCache else { return }

        // Non-blocking triple-buffer check: skip busy tick rather than stalling display-link thread.
        guard inFlightSemaphore.wait(timeout: .now()) == .success else {
            stateLock.withLock { $0.coalescedDropsInWindow += 1 }
            return
        }
        var releasedSemaphoreToGpu = false
        defer {
            if !releasedSemaphoreToGpu {
                inFlightSemaphore.signal()
            }
        }

        let srcW = CVPixelBufferGetWidth(pixelBuffer)
        let srcH = CVPixelBufferGetHeight(pixelBuffer)
        guard srcW > 0, srcH > 0 else { return }

        let pixelFormat = CVPixelBufferGetPixelFormatType(pixelBuffer)
        let isTenBitBiPlanar = CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 && (
            pixelFormat == kCVPixelFormatType_420YpCbCr10BiPlanarFullRange ||
            pixelFormat == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        )
        let isBiPlanarNV12 = !isTenBitBiPlanar && CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 && (
            pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ||
            pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        )
        let formatLabel = isTenBitBiPlanar ? "P010" : (isBiPlanarNV12 ? "NV12" : "BGRA")

        let encodeStart = CFAbsoluteTimeGetCurrent()
        var presentedThisFrame = false

        autoreleasepool {
            guard let commandBuffer = commandQueue.makeCommandBuffer() else { return }

            let srcAspect = Float(srcW) / Float(srcH)
            let dstAspect = Float(drawableSize.width) / Float(drawableSize.height)
            var scale: SIMD2<Float> = if srcAspect > dstAspect {
                SIMD2<Float>(1.0, dstAspect / srcAspect)
            } else {
                SIMD2<Float>(srcAspect / dstAspect, 1.0)
            }

            let isFullBleed = scale.x >= 0.999 && scale.y >= 0.999
            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = drawable.texture
            pass.colorAttachments[0].loadAction = isFullBleed ? .dontCare : .clear
            pass.colorAttachments[0].storeAction = .store
            if !isFullBleed {
                pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.04, green: 0.05, blue: 0.07, alpha: 1.0)
            }

            let sem = inFlightSemaphore
            let lockRef = stateLock

            if isTenBitBiPlanar {
                let ycbcr = (pixelFormat == kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange)
                    ? YCbCrUniforms.videoRange10Bit
                    : YCbCrUniforms.fullRange10Bit
                guard encodeBiPlanar(
                    pixelBuffer: pixelBuffer,
                    commandBuffer: commandBuffer,
                    pass: pass,
                    textureCache: textureCache,
                    scale: &scale,
                    lumaFormat: .r16Unorm,
                    chromaFormat: .rg16Unorm,
                    pipeline: pipelines.nv12Hdr,
                    ycbcr: ycbcr,
                    semaphore: sem
                ) else { return }
            } else if isBiPlanarNV12 {
                let ycbcr = (pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
                    ? YCbCrUniforms.videoRange
                    : YCbCrUniforms.fullRange
                guard encodeBiPlanar(
                    pixelBuffer: pixelBuffer,
                    commandBuffer: commandBuffer,
                    pass: pass,
                    textureCache: textureCache,
                    scale: &scale,
                    lumaFormat: .r8Unorm,
                    chromaFormat: .rg8Unorm,
                    pipeline: pipelines.nv12,
                    ycbcr: ycbcr,
                    semaphore: sem
                ) else { return }
            } else {
                var cvTex: CVMetalTexture?
                let status = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, textureCache, pixelBuffer, nil, .bgra8Unorm, srcW, srcH, 0, &cvTex
                )
                guard status == kCVReturnSuccess,
                      let cvTex,
                      let srcTexture = CVMetalTextureGetTexture(cvTex)
                else {
                    onError?(MetalRendererError.textureCreationFailed(status).localizedDescription)
                    return
                }

                if let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) {
                    encoder.setRenderPipelineState(pipelines.bgra)
                    encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
                    encoder.setFragmentTexture(srcTexture, index: 0)
                    encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                    encoder.endEncoding()
                }

                nonisolated(unsafe) let retainedTexture = cvTex
                commandBuffer.addCompletedHandler { completed in
                    _ = retainedTexture
                    let gpuMs = (completed.gpuEndTime - completed.gpuStartTime) * 1000.0
                    if gpuMs >= 0 && gpuMs < 1000 {
                        lockRef.withLock { st in
                            st.gpuMsAccum += gpuMs
                            st.gpuSamplesInWindow += 1
                        }
                    }
                    sem.signal()
                }
            }

            guard stateLock.withLock({ $0.isActive }) else {
                return
            }
            if let onPresented {
                commandBuffer.addCompletedHandler { _ in
                    onPresented()
                }
            }
            releasedSemaphoreToGpu = true
            commandBuffer.present(drawable)
            commandBuffer.commit()
            presentedThisFrame = true
        }

        CVMetalTextureCacheFlush(textureCache, 0)

        guard presentedThisFrame else { return }

        let encodeMs = (CFAbsoluteTimeGetCurrent() - encodeStart) * 1000.0
        totalPresentedFrames += 1
        framesInWindow += 1
        encodeMsAccum += encodeMs

        let now = CFAbsoluteTimeGetCurrent()
        let elapsed = now - windowStartTime
        if totalPresentedFrames == 1 {
            onStatsUpdate?(
                MetalRenderStats(
                    fps: 0,
                    width: srcW,
                    height: srcH,
                    totalPresentedFrames: totalPresentedFrames,
                    decodeMs: decodeMs,
                    encodeMs: encodeMs,
                    gpuMs: 0,
                    coalescedDrops: 0,
                    pixelFormatLabel: formatLabel
                )
            )
        } else if elapsed >= 0.5 {
            let fps = Double(framesInWindow) / elapsed
            let avgEncodeMs = encodeMsAccum / Double(max(1, framesInWindow))
            let (avgGpuMs, avgDecodeMs, drops) = stateLock.withLock { st -> (Double, Double, Int) in
                let gpu = st.gpuSamplesInWindow > 0 ? st.gpuMsAccum / Double(st.gpuSamplesInWindow) : 0
                let dec = st.decodeSamplesInWindow > 0 ? st.decodeMsAccum / Double(st.decodeSamplesInWindow) : 0
                let d = st.coalescedDropsInWindow
                st.gpuMsAccum = 0
                st.gpuSamplesInWindow = 0
                st.decodeMsAccum = 0
                st.decodeSamplesInWindow = 0
                st.coalescedDropsInWindow = 0
                return (gpu, dec, d)
            }
            framesInWindow = 0
            encodeMsAccum = 0
            windowStartTime = now
            onStatsUpdate?(
                MetalRenderStats(
                    fps: fps,
                    width: srcW,
                    height: srcH,
                    totalPresentedFrames: totalPresentedFrames,
                    decodeMs: avgDecodeMs,
                    encodeMs: avgEncodeMs,
                    gpuMs: avgGpuMs,
                    coalescedDrops: drops,
                    pixelFormatLabel: formatLabel
                )
            )
        }
    }

    /// 双平面零拷贝纹理 + YCbCr 着色器提交，8-bit NV12 与 10-bit P010 共用同一路径，
    /// 只有纹理格式、像素着色器与归一化系数不同。
    private func encodeBiPlanar(
        pixelBuffer: CVPixelBuffer,
        commandBuffer: MTLCommandBuffer,
        pass: MTLRenderPassDescriptor,
        textureCache: CVMetalTextureCache,
        scale: inout SIMD2<Float>,
        lumaFormat: MTLPixelFormat,
        chromaFormat: MTLPixelFormat,
        pipeline: MTLRenderPipelineState,
        ycbcr: YCbCrUniforms,
        semaphore: DispatchSemaphore
    ) -> Bool {
        let srcW = CVPixelBufferGetWidth(pixelBuffer)
        let srcH = CVPixelBufferGetHeight(pixelBuffer)
        let uvW = CVPixelBufferGetWidthOfPlane(pixelBuffer, 1)
        let uvH = CVPixelBufferGetHeightOfPlane(pixelBuffer, 1)
        var cvTexY: CVMetalTexture?
        var cvTexUV: CVMetalTexture?
        let sY = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, textureCache, pixelBuffer, nil, lumaFormat, srcW, srcH, 0, &cvTexY
        )
        let sUV = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, textureCache, pixelBuffer, nil, chromaFormat, uvW, uvH, 1, &cvTexUV
        )
        guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
              let cvTexY, let cvTexUV,
              let texY = CVMetalTextureGetTexture(cvTexY),
              let texUV = CVMetalTextureGetTexture(cvTexUV)
        else {
            onError?(MetalRendererError.textureCreationFailed(sY != kCVReturnSuccess ? sY : sUV).localizedDescription)
            return false
        }

        guard let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) else {
            return false
        }
        var uniforms = ycbcr
        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
        encoder.setFragmentTexture(texY, index: 0)
        encoder.setFragmentTexture(texUV, index: 1)
        encoder.setFragmentBytes(&uniforms, length: MemoryLayout<YCbCrUniforms>.stride, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        encoder.endEncoding()

        nonisolated(unsafe) let keepY = cvTexY
        nonisolated(unsafe) let keepUV = cvTexUV
        let lockRef = stateLock
        commandBuffer.addCompletedHandler { completed in
            _ = keepY
            _ = keepUV
            let gpuMs = (completed.gpuEndTime - completed.gpuStartTime) * 1000.0
            if gpuMs >= 0 && gpuMs < 1000 {
                lockRef.withLock { st in
                    st.gpuMsAccum += gpuMs
                    st.gpuSamplesInWindow += 1
                }
            }
            semaphore.signal()
        }
        return true
    }

    private static func frameRateRange(targetFps: Int, screenMaxFps: Int) -> CAFrameRateRange {
        let effectiveMax = Float(max(60, min(240, min(targetFps, screenMaxFps))))
        // Keep `minimum` at 120Hz on 120/144/240Hz displays so macOS ProMotion does not halve cadence to 60Hz.
        let effectiveMin: Float = effectiveMax >= 120 ? 120 : 60
        return CAFrameRateRange(minimum: effectiveMin, maximum: effectiveMax, preferred: effectiveMax)
    }
}

/// AppKit host view backed directly by a dedicated `CAMetalLayer` and `CAMetalDisplayLink`.
@MainActor
public final class MetalStreamHostView: NSView {
    private let metalLayer = CAMetalLayer()
    let renderer: MetalStreamRenderer
    private weak var controller: StreamRenderController?
    private var windowObservers: [NSObjectProtocol] = []
    private var lastReportedVisibility: Bool?
    var onWindowVisibilityChanged: (@MainActor @Sendable (Bool) -> Void)?

    nonisolated static func shouldPauseRendering(
        isMiniaturized: Bool,
        isVisible: Bool,
        occlusionState: NSWindow.OcclusionState
    ) -> Bool {
        isMiniaturized || !isVisible || !occlusionState.contains(.visible)
    }

    init(
        configuration: MetalRenderConfiguration,
        controller: StreamRenderController,
        onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)?,
        onError: (@Sendable (String) -> Void)?,
        onWindowVisibilityChanged: (@MainActor @Sendable (Bool) -> Void)? = nil
    ) {
        self.controller = controller
        self.onWindowVisibilityChanged = onWindowVisibilityChanged
        self.renderer = MetalStreamRenderer(
            metalLayer: metalLayer,
            configuration: configuration,
            onStatsUpdate: onStatsUpdate,
            onError: onError
        )
        super.init(frame: .zero)
        wantsLayer = true
        layerContentsRedrawPolicy = .never
        controller.attach(renderer: renderer)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    public override func makeBackingLayer() -> CALayer {
        metalLayer
    }

    public override func viewWillMove(toWindow newWindow: NSWindow?) {
        if newWindow !== window {
            removeWindowObservers()
        }
        super.viewWillMove(toWindow: newWindow)
    }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        removeWindowObservers()
        if let window {
            // Keep default `.readOnly` sharing type: setting `.none` on large visible windows
            // forces WindowServer into a slow 60Hz dual-tree exclusion pass during window dragging.
            window.sharingType = .readOnly
            installWindowObservers(for: window)
            syncDisplayRefreshAndGeometry()
            syncWindowVisibility(for: window)
            renderer.start()
        } else {
            renderer.stop()
        }
    }

    public override func layout() {
        super.layout()
        syncDisplayRefreshAndGeometry()
    }

    public override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        syncDisplayRefreshAndGeometry()
    }

    func update(configuration: MetalRenderConfiguration) {
        renderer.updateConfiguration(configuration)
    }

    func shutdown() {
        removeWindowObservers()
        controller?.detach(renderer: renderer)
        renderer.stop()
    }

    private func installWindowObservers(for window: NSWindow) {
        let nc = NotificationCenter.default
        let names: [Notification.Name] = [
            NSWindow.didMiniaturizeNotification,
            NSWindow.didDeminiaturizeNotification,
            NSWindow.didChangeOcclusionStateNotification,
        ]
        for name in names {
            windowObservers.append(
                nc.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated {
                        guard let self, let currentWindow = self.window else { return }
                        self.syncWindowVisibility(for: currentWindow)
                    }
                }
            )
        }
        windowObservers.append(
            nc.addObserver(forName: NSWindow.didChangeScreenNotification, object: window, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.syncDisplayRefreshAndGeometry() }
            }
        )
    }

    private func removeWindowObservers() {
        for observer in windowObservers {
            NotificationCenter.default.removeObserver(observer)
        }
        windowObservers.removeAll()
    }

    private func syncWindowVisibility(for window: NSWindow) {
        let shouldPause = Self.shouldPauseRendering(
            isMiniaturized: window.isMiniaturized,
            isVisible: window.isVisible,
            occlusionState: window.occlusionState
        )
        renderer.setWindowVisibilityPaused(shouldPause)
        let isVisible = !shouldPause
        if lastReportedVisibility != isVisible {
            lastReportedVisibility = isVisible
            onWindowVisibilityChanged?(isVisible)
        }
    }

    private func syncDisplayRefreshAndGeometry() {
        let screen = window?.screen ?? NSScreen.main
        let scale = window?.backingScaleFactor ?? screen?.backingScaleFactor ?? 2.0
        let screenMaxHz = screen?.maximumFramesPerSecond ?? 120
        renderer.updateScreenMaxRefreshRate(screenMaxHz)
        metalLayer.contentsScale = scale
        if bounds.size.width > 0 && bounds.size.height > 0 {
            renderer.updateDrawableSize(bounds.size, scale: scale)
        }
    }
}

/// SwiftUI bridge hosting `MetalStreamHostView` and binding cleanly to `StreamRenderController`.
public struct MetalStreamView: NSViewRepresentable {
    public let configuration: MetalRenderConfiguration
    public let controller: StreamRenderController
    let onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)?
    let onError: (@Sendable (String) -> Void)?
    let onWindowVisibilityChanged: (@MainActor @Sendable (Bool) -> Void)?

    public init(
        configuration: MetalRenderConfiguration,
        controller: StreamRenderController,
        onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)? = nil,
        onError: (@Sendable (String) -> Void)? = nil,
        onWindowVisibilityChanged: (@MainActor @Sendable (Bool) -> Void)? = nil
    ) {
        self.configuration = configuration
        self.controller = controller
        self.onStatsUpdate = onStatsUpdate
        self.onError = onError
        self.onWindowVisibilityChanged = onWindowVisibilityChanged
    }

    public func makeNSView(context: Context) -> MetalStreamHostView {
        MetalStreamHostView(
            configuration: configuration,
            controller: controller,
            onStatsUpdate: onStatsUpdate,
            onError: onError,
            onWindowVisibilityChanged: onWindowVisibilityChanged
        )
    }

    public func updateNSView(_ nsView: MetalStreamHostView, context: Context) {
        nsView.onWindowVisibilityChanged = onWindowVisibilityChanged
        nsView.update(configuration: configuration)
    }

    public static func dismantleNSView(_ nsView: MetalStreamHostView, coordinator: ()) {
        nsView.shutdown()
    }
}
