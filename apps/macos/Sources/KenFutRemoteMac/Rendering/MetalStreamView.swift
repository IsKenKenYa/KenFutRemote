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
    public let encodeMs: Double
    public let gpuMs: Double
    public let coalescedDrops: Int
    public let pixelFormatLabel: String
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
    float _pad;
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
    half y = (texY.sample(s, in.uv).r - half(u.yOffset)) * half(u.yScale);
    half2 cbcr = (texCbCr.sample(s, in.uv).rg - half2(0.5h, 0.5h)) * half(u.cbcrScale);
    // ITU-R BT.709 YCbCr -> RGB matrix
    half r = y + 1.5748h * cbcr.y;
    half g = y - 0.1873h * cbcr.x - 0.4681h * cbcr.y;
    half b = y + 1.8556h * cbcr.x;
    return half4(saturate(half3(r, g, b)), 1.0h);
}
"""

private struct YCbCrUniforms {
    var yOffset: Float
    var yScale: Float
    var cbcrScale: Float
    var pad: Float = 0

    static let fullRange = YCbCrUniforms(yOffset: 0.0, yScale: 1.0, cbcrScale: 1.0)
    static let videoRange = YCbCrUniforms(
        yOffset: 16.0 / 255.0,
        yScale: 255.0 / 219.0,
        cbcrScale: 255.0 / 224.0
    )
}

private struct SendablePixelBuffer: @unchecked Sendable {
    let buffer: CVPixelBuffer
}

/// Thread-safe handle owned by `StreamSessionView` so `MetalStreamView.makeNSView` never mutates
/// SwiftUI `@State` during a view update pass. Only buffers an early frame *before* the renderer
/// attaches, then immediately releases it so ScreenCaptureKit's IOSurface pool is never starved.
public final class StreamRenderController: @unchecked Sendable {
    private struct State: @unchecked Sendable {
        var renderer: MetalStreamRenderer?
        var preAttachBuffer: SendablePixelBuffer?
        var submittedFrameCount: Int = 0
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
            renderer.submitPixelBuffer(buffered.buffer)
        }
    }

    func detach(renderer: MetalStreamRenderer) {
        lock.withLock { state in
            if state.renderer === renderer {
                state.renderer = nil
            }
        }
    }

    public func submitPixelBuffer(_ pixelBuffer: CVPixelBuffer) {
        let wrapped = SendablePixelBuffer(buffer: pixelBuffer)
        let target = lock.withLock { state -> MetalStreamRenderer? in
            state.submittedFrameCount += 1
            if let renderer = state.renderer {
                return renderer
            }
            state.preAttachBuffer = wrapped
            return nil
        }
        target?.submitPixelBuffer(wrapped.buffer)
    }

    public var submittedFrameCount: Int {
        lock.withLock { $0.submittedFrameCount }
    }

    public func clearPendingFrame() {
        lock.withLock { state in
            state.preAttachBuffer = nil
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
    }

    private struct SharedState: @unchecked Sendable {
        var latestBuffer: SendablePixelBuffer?
        var coalescedDropsInWindow: Int = 0
        var configuration: MetalRenderConfiguration
        var screenMaxFps: Int = 144
        var drawableSize: CGSize = .zero
        var isActive: Bool = false
        var activeGeneration: UInt64 = 0
        var gpuMsAccum: Double = 0
        var gpuSamplesInWindow: Int = 0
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
              let nv12Fn = library.makeFunction(name: "kfr_nv12_fragment")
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

        do {
            let bgraState = try device.makeRenderPipelineState(descriptor: bgraDesc)
            let nv12State = try device.makeRenderPipelineState(descriptor: nv12Desc)
            return .success(Pipelines(bgra: bgraState, nv12: nv12State))
        } catch {
            return .failure(.pipelineCreationFailed(error.localizedDescription))
        }
    }

    // MARK: - Headless GPU Self-Tests

    static func renderOffscreenSelfTest(
        bgraColor: (b: UInt8, g: UInt8, r: UInt8, a: UInt8),
        width: Int = 64,
        height: Int = 64
    ) throws -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        guard let device = MTLCreateSystemDefaultDevice() else {
            throw MetalRendererError.noMetalDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalRendererError.commandQueueCreationFailed
        }
        let pipelines = try buildPipelines(device: device).get()

        var cache: CVMetalTextureCache?
        let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard cacheStatus == kCVReturnSuccess, let cache else {
            throw MetalRendererError.textureCacheCreationFailed(cacheStatus)
        }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pixelBufferOpt: CVPixelBuffer?
        let pbStatus = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_32BGRA,
            attrs as CFDictionary,
            &pixelBufferOpt
        )
        guard pbStatus == kCVReturnSuccess, let pixelBuffer = pixelBufferOpt else {
            throw MetalRendererError.textureCreationFailed(pbStatus)
        }

        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        if let base = CVPixelBufferGetBaseAddress(pixelBuffer) {
            let bytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
            for y in 0..<height {
                let row = base.advanced(by: y * bytesPerRow).assumingMemoryBound(to: UInt8.self)
                for x in 0..<width {
                    let offset = x * 4
                    row[offset] = bgraColor.b
                    row[offset + 1] = bgraColor.g
                    row[offset + 2] = bgraColor.r
                    row[offset + 3] = bgraColor.a
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

        var cvTex: CVMetalTexture?
        let texStatus = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .bgra8Unorm, width, height, 0, &cvTex
        )
        guard texStatus == kCVReturnSuccess,
              let cvTex,
              let srcTex = CVMetalTextureGetTexture(cvTex)
        else {
            throw MetalRendererError.textureCreationFailed(texStatus)
        }

        let dstTex = try makeOffscreenTarget(device: device, width: width, height: height)
        guard let cmd = queue.makeCommandBuffer() else {
            throw MetalRendererError.offscreenTextureFailed
        }

        var scale = SIMD2<Float>(1.0, 1.0)
        let pass = makeClearPass(target: dstTex)
        if let encoder = cmd.makeRenderCommandEncoder(descriptor: pass) {
            encoder.setRenderPipelineState(pipelines.bgra)
            encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
            encoder.setFragmentTexture(srcTex, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        cmd.commit()
        cmd.waitUntilCompleted()

        CVMetalTextureCacheFlush(cache, 0)
        return readCenterPixel(from: dstTex, width: width, height: height)
    }

    static func renderOffscreenNV12SelfTest(
        yVal: UInt8,
        cbVal: UInt8,
        crVal: UInt8,
        width: Int = 64,
        height: Int = 64
    ) throws -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        guard let device = MTLCreateSystemDefaultDevice() else {
            throw MetalRendererError.noMetalDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalRendererError.commandQueueCreationFailed
        }
        let pipelines = try buildPipelines(device: device).get()

        var cache: CVMetalTextureCache?
        let cacheStatus = CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
        guard cacheStatus == kCVReturnSuccess, let cache else {
            throw MetalRendererError.textureCacheCreationFailed(cacheStatus)
        }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pixelBufferOpt: CVPixelBuffer?
        let pbStatus = CVPixelBufferCreate(
            kCFAllocatorDefault,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            attrs as CFDictionary,
            &pixelBufferOpt
        )
        guard pbStatus == kCVReturnSuccess, let pixelBuffer = pixelBufferOpt else {
            throw MetalRendererError.textureCreationFailed(pbStatus)
        }

        CVPixelBufferLockBaseAddress(pixelBuffer, [])
        if let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) {
            let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
            for y in 0..<height {
                memset(yBase.advanced(by: y * yStride), Int32(yVal), width)
            }
        }
        if let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) {
            let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
            let uvH = height / 2
            let uvW = width / 2
            for y in 0..<uvH {
                let row = uvBase.advanced(by: y * uvStride).assumingMemoryBound(to: UInt8.self)
                for x in 0..<uvW {
                    row[x * 2] = cbVal
                    row[x * 2 + 1] = crVal
                }
            }
        }
        CVPixelBufferUnlockBaseAddress(pixelBuffer, [])

        var cvTexY: CVMetalTexture?
        var cvTexUV: CVMetalTexture?
        let sY = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .r8Unorm, width, height, 0, &cvTexY
        )
        let sUV = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault, cache, pixelBuffer, nil, .rg8Unorm, width / 2, height / 2, 1, &cvTexUV
        )
        guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
              let cvTexY, let cvTexUV,
              let texY = CVMetalTextureGetTexture(cvTexY),
              let texUV = CVMetalTextureGetTexture(cvTexUV)
        else {
            throw MetalRendererError.textureCreationFailed(sY != kCVReturnSuccess ? sY : sUV)
        }

        let dstTex = try makeOffscreenTarget(device: device, width: width, height: height)
        guard let cmd = queue.makeCommandBuffer() else {
            throw MetalRendererError.offscreenTextureFailed
        }

        var scale = SIMD2<Float>(1.0, 1.0)
        var ycbcr = YCbCrUniforms.fullRange
        let pass = makeClearPass(target: dstTex)
        if let encoder = cmd.makeRenderCommandEncoder(descriptor: pass) {
            encoder.setRenderPipelineState(pipelines.nv12)
            encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
            encoder.setFragmentTexture(texY, index: 0)
            encoder.setFragmentTexture(texUV, index: 1)
            encoder.setFragmentBytes(&ycbcr, length: MemoryLayout<YCbCrUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
            encoder.endEncoding()
        }
        cmd.commit()
        cmd.waitUntilCompleted()

        CVMetalTextureCacheFlush(cache, 0)
        return readCenterPixel(from: dstTex, width: width, height: height)
    }

    private static func makeOffscreenTarget(
        device: MTLDevice,
        width: Int,
        height: Int
    ) throws -> MTLTexture {
        let desc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm,
            width: width,
            height: height,
            mipmapped: false
        )
        desc.usage = [.renderTarget, .shaderRead]
        desc.storageMode = .shared
        guard let tex = device.makeTexture(descriptor: desc) else {
            throw MetalRendererError.offscreenTextureFailed
        }
        return tex
    }

    private static func makeClearPass(target: MTLTexture) -> MTLRenderPassDescriptor {
        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        return pass
    }

    private static func readCenterPixel(
        from tex: MTLTexture,
        width: Int,
        height: Int
    ) -> (b: UInt8, g: UInt8, r: UInt8, a: UInt8) {
        var pixel = [UInt8](repeating: 0, count: 4)
        tex.getBytes(
            &pixel,
            bytesPerRow: width * 4,
            from: MTLRegionMake2D(width / 2, height / 2, 1, 1),
            mipmapLevel: 0
        )
        return (b: pixel[0], g: pixel[1], r: pixel[2], a: pixel[3])
    }

    // MARK: - Lifecycle & Display Link

    func start() {
        if let initError, !hasReportedInitError {
            hasReportedInitError = true
            onError?(initError.localizedDescription)
            return
        }

        let (gen, targetFps, screenMax) = stateLock.withLock { st -> (UInt64, Int, Int) in
            st.isActive = true
            st.activeGeneration &+= 1
            return (st.activeGeneration, st.configuration.targetFps, st.screenMaxFps)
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
            self.runDisplayLinkThread(generation: gen, initialTargetFps: targetFps, screenMaxFps: screenMax)
        }
        thread.name = "com.iskenkenya.kfremote.metal.displaylink.\(gen)"
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    private func runDisplayLinkThread(generation: UInt64, initialTargetFps: Int, screenMaxFps: Int) {
        autoreleasepool {
            let runLoop = RunLoop.current
            let cfRunLoop = CFRunLoopGetCurrent()

            // Abort immediately if `stop()` or a newer `start()` superseded this generation
            // before the worker thread even published its RunLoop.
            threadLifecycleLock.lock()
            let stillCurrent = (activeWorkerGeneration == generation) && stateLock.withLock {
                $0.isActive && $0.activeGeneration == generation
            }
            guard stillCurrent else {
                threadLifecycleLock.unlock()
                return
            }

            let link = CAMetalDisplayLink(metalLayer: metalLayer)
            link.delegate = self
            link.preferredFrameLatency = 1.0
            link.preferredFrameRateRange = Self.frameRateRange(
                targetFps: initialTargetFps,
                screenMaxFps: screenMaxFps
            )
            link.isPaused = false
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
        let screenMax = stateLock.withLock { st -> Int in
            st.configuration = newConfiguration
            return st.screenMaxFps
        }
        applyDisplayLinkRange(targetFps: newConfiguration.targetFps, screenMaxFps: screenMax, isPaused: newConfiguration.isPaused)
    }

    func updateScreenMaxRefreshRate(_ maxFps: Int) {
        let clampedScreen = max(60, min(240, maxFps))
        let cfg = stateLock.withLock { st -> MetalRenderConfiguration? in
            guard st.screenMaxFps != clampedScreen else { return nil }
            st.screenMaxFps = clampedScreen
            return st.configuration
        }
        if let cfg {
            applyDisplayLinkRange(targetFps: cfg.targetFps, screenMaxFps: clampedScreen, isPaused: cfg.isPaused)
        }
    }

    private func applyDisplayLinkRange(targetFps: Int, screenMaxFps: Int, isPaused: Bool) {
        threadLifecycleLock.lock()
        let cfLoop = displayLinkRunLoop
        let link = displayLink
        threadLifecycleLock.unlock()

        if let cfLoop, let link {
            let range = Self.frameRateRange(targetFps: targetFps, screenMaxFps: screenMaxFps)
            CFRunLoopPerformBlock(cfLoop, CFRunLoopMode.commonModes.rawValue) {
                link.preferredFrameRateRange = range
                link.isPaused = isPaused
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
    func submitPixelBuffer(_ pixelBuffer: CVPixelBuffer) {
        let wrapped = SendablePixelBuffer(buffer: pixelBuffer)
        stateLock.withLock { st in
            if st.latestBuffer != nil {
                st.coalescedDropsInWindow += 1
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
        let taken = stateLock.withLock { st -> (SendablePixelBuffer?, CGSize, Bool) in
            guard st.isActive, !st.configuration.isPaused, st.drawableSize.width >= 1, st.drawableSize.height >= 1 else {
                return (nil, st.drawableSize, false)
            }
            let buf = st.latestBuffer
            st.latestBuffer = nil
            return (buf, st.drawableSize, true)
        }

        // Low-power idle skip: when no new frame arrived since the last tick, don't wake the GPU.
        guard taken.2, let wrapped = taken.0 else {
            return
        }

        presentPixelBuffer(wrapped.buffer, drawable: update.drawable, drawableSize: taken.1)
    }

    private func presentPixelBuffer(
        _ pixelBuffer: CVPixelBuffer,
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
        let isBiPlanarNV12 = CVPixelBufferGetPlaneCount(pixelBuffer) >= 2 && (
            pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ||
            pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        )
        let formatLabel = isBiPlanarNV12 ? "NV12" : "BGRA"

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

            if isBiPlanarNV12 {
                let uvW = CVPixelBufferGetWidthOfPlane(pixelBuffer, 1)
                let uvH = CVPixelBufferGetHeightOfPlane(pixelBuffer, 1)
                var cvTexY: CVMetalTexture?
                var cvTexUV: CVMetalTexture?
                let sY = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, textureCache, pixelBuffer, nil, .r8Unorm, srcW, srcH, 0, &cvTexY
                )
                let sUV = CVMetalTextureCacheCreateTextureFromImage(
                    kCFAllocatorDefault, textureCache, pixelBuffer, nil, .rg8Unorm, uvW, uvH, 1, &cvTexUV
                )
                guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
                      let cvTexY, let cvTexUV,
                      let texY = CVMetalTextureGetTexture(cvTexY),
                      let texUV = CVMetalTextureGetTexture(cvTexUV)
                else {
                    onError?(MetalRendererError.textureCreationFailed(sY != kCVReturnSuccess ? sY : sUV).localizedDescription)
                    return
                }

                var ycbcr = (pixelFormat == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
                    ? YCbCrUniforms.videoRange
                    : YCbCrUniforms.fullRange

                if let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) {
                    encoder.setRenderPipelineState(pipelines.nv12)
                    encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
                    encoder.setFragmentTexture(texY, index: 0)
                    encoder.setFragmentTexture(texUV, index: 1)
                    encoder.setFragmentBytes(&ycbcr, length: MemoryLayout<YCbCrUniforms>.stride, index: 0)
                    encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                    encoder.endEncoding()
                }

                nonisolated(unsafe) let keepY = cvTexY
                nonisolated(unsafe) let keepUV = cvTexUV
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
                    sem.signal()
                }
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
                    encodeMs: encodeMs,
                    gpuMs: 0,
                    coalescedDrops: 0,
                    pixelFormatLabel: formatLabel
                )
            )
        } else if elapsed >= 0.5 {
            let fps = Double(framesInWindow) / elapsed
            let avgEncodeMs = encodeMsAccum / Double(max(1, framesInWindow))
            let (avgGpuMs, drops) = stateLock.withLock { st -> (Double, Int) in
                let gpu = st.gpuSamplesInWindow > 0 ? st.gpuMsAccum / Double(st.gpuSamplesInWindow) : 0
                let d = st.coalescedDropsInWindow
                st.gpuMsAccum = 0
                st.gpuSamplesInWindow = 0
                st.coalescedDropsInWindow = 0
                return (gpu, d)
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
                    encodeMs: avgEncodeMs,
                    gpuMs: avgGpuMs,
                    coalescedDrops: drops,
                    pixelFormatLabel: formatLabel
                )
            )
        }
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

    init(
        configuration: MetalRenderConfiguration,
        controller: StreamRenderController,
        onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)?,
        onError: (@Sendable (String) -> Void)?
    ) {
        self.controller = controller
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

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window {
            // Keep default `.readOnly` sharing type: setting `.none` on large visible windows
            // forces WindowServer into a slow 60Hz dual-tree exclusion pass during window dragging.
            window.sharingType = .readOnly
            syncDisplayRefreshAndGeometry()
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
        controller?.detach(renderer: renderer)
        renderer.stop()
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

    public init(
        configuration: MetalRenderConfiguration,
        controller: StreamRenderController,
        onStatsUpdate: (@Sendable (MetalRenderStats) -> Void)? = nil,
        onError: (@Sendable (String) -> Void)? = nil
    ) {
        self.configuration = configuration
        self.controller = controller
        self.onStatsUpdate = onStatsUpdate
        self.onError = onError
    }

    public func makeNSView(context: Context) -> MetalStreamHostView {
        MetalStreamHostView(
            configuration: configuration,
            controller: controller,
            onStatsUpdate: onStatsUpdate,
            onError: onError
        )
    }

    public func updateNSView(_ nsView: MetalStreamHostView, context: Context) {
        nsView.update(configuration: configuration)
    }

    public static func dismantleNSView(_ nsView: MetalStreamHostView, coordinator: ()) {
        nsView.shutdown()
    }
}
