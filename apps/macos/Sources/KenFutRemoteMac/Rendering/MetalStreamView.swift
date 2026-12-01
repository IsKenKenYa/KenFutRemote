// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Dedicated CAMetalLayer + off-main-thread render queue with zero-copy CVMetalTextureCache
// presentation (used by both local ScreenCaptureKit loopback and future VideoToolbox decode).

import AppKit
import CoreVideo
import Metal
import QuartzCore
import SwiftUI

/// Frame presentation configuration passed into the independent Metal render queue.
public struct MetalRenderConfiguration: Sendable, Equatable {
    public let targetFps: Int
    public let isPaused: Bool

    public init(targetFps: Int, isPaused: Bool = false) {
        self.targetFps = max(30, min(144, targetFps))
        self.isPaused = isPaused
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

fragment float4 kfr_quad_fragment(VertexOut in [[stage_in]], texture2d<float> tex [[texture(0)]]) {
    constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
    return tex.sample(s, in.uv);
}
"""

/// Independent Metal presentation controller bound strictly to a dedicated serial queue.
final class MetalStreamRenderer: @unchecked Sendable {
    private let renderQueue = DispatchQueue(
        label: "org.kenfutremote.metal.render",
        qos: .userInteractive
    )
    private let metalLayer: CAMetalLayer
    private let device: MTLDevice?
    private let commandQueue: MTLCommandQueue?
    private let pipelineState: MTLRenderPipelineState?
    private var textureCache: CVMetalTextureCache?

    private var configuration: MetalRenderConfiguration
    private var drawableSize: CGSize = .zero
    private var isActive = false

    private var onFpsUpdate: (@Sendable (Double, Int, Int) -> Void)?
    private var framesInWindow = 0
    private var windowStartTime = CFAbsoluteTimeGetCurrent()

    init(
        metalLayer: CAMetalLayer,
        configuration: MetalRenderConfiguration,
        onFpsUpdate: (@Sendable (Double, Int, Int) -> Void)? = nil
    ) {
        self.metalLayer = metalLayer
        self.device = MTLCreateSystemDefaultDevice()
        self.commandQueue = self.device?.makeCommandQueue()
        self.configuration = configuration
        self.onFpsUpdate = onFpsUpdate

        if let device {
            var cache: CVMetalTextureCache?
            CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache)
            self.textureCache = cache
            self.pipelineState = Self.buildPipeline(device: device)
        } else {
            self.textureCache = nil
            self.pipelineState = nil
        }

        metalLayer.device = self.device
        metalLayer.pixelFormat = .bgra8Unorm
        metalLayer.framebufferOnly = true
        metalLayer.presentsWithTransaction = false
        metalLayer.maximumDrawableCount = 2
        metalLayer.displaySyncEnabled = true
        metalLayer.allowsNextDrawableTimeout = true
    }

    private static func buildPipeline(device: MTLDevice) -> MTLRenderPipelineState? {
        guard let library = try? device.makeLibrary(source: kMetalBlitShaderSource, options: nil),
              let vertexFn = library.makeFunction(name: "kfr_quad_vertex"),
              let fragmentFn = library.makeFunction(name: "kfr_quad_fragment")
        else {
            return nil
        }
        let desc = MTLRenderPipelineDescriptor()
        desc.vertexFunction = vertexFn
        desc.fragmentFunction = fragmentFn
        desc.colorAttachments[0].pixelFormat = .bgra8Unorm
        return try? device.makeRenderPipelineState(descriptor: desc)
    }

    func start() {
        renderQueue.async { [weak self] in
            guard let self else { return }
            self.isActive = true
            self.framesInWindow = 0
            self.windowStartTime = CFAbsoluteTimeGetCurrent()
            self.presentBlankSurfaceLocked()
        }
    }

    func updateConfiguration(_ newConfiguration: MetalRenderConfiguration) {
        renderQueue.async { [weak self] in
            guard let self else { return }
            self.configuration = newConfiguration
        }
    }

    func updateDrawableSize(_ size: CGSize, scale: CGFloat) {
        let pixelWidth = max(1, Int((size.width * scale).rounded()))
        let pixelHeight = max(1, Int((size.height * scale).rounded()))
        let nextSize = CGSize(width: pixelWidth, height: pixelHeight)

        renderQueue.async { [weak self] in
            guard let self else { return }
            guard self.drawableSize != nextSize else { return }
            self.drawableSize = nextSize
            self.metalLayer.drawableSize = nextSize
        }
    }

    /// Zero-copy presentation of a `BGRA8Unorm` `CVPixelBuffer` (IOSurface-backed).
    func submitPixelBuffer(_ pixelBuffer: CVPixelBuffer) {
        // Retain the CoreVideo buffer across the async dispatch to the dedicated Metal queue.
        nonisolated(unsafe) let retainedBuffer = pixelBuffer
        renderQueue.async { [weak self] in
            self?.presentPixelBufferLocked(retainedBuffer)
        }
    }

    func stop() {
        renderQueue.sync {
            self.isActive = false
            if let cache = self.textureCache {
                CVMetalTextureCacheFlush(cache, 0)
            }
        }
    }

    private func presentPixelBufferLocked(_ pixelBuffer: CVPixelBuffer) {
        guard isActive,
              !configuration.isPaused,
              drawableSize.width >= 1,
              drawableSize.height >= 1,
              let commandQueue,
              let pipelineState,
              let textureCache
        else {
            return
        }

        let srcW = CVPixelBufferGetWidth(pixelBuffer)
        let srcH = CVPixelBufferGetHeight(pixelBuffer)
        guard srcW > 0, srcH > 0 else { return }

        autoreleasepool {
            var cvTex: CVMetalTexture?
            let status = CVMetalTextureCacheCreateTextureFromImage(
                kCFAllocatorDefault,
                textureCache,
                pixelBuffer,
                nil,
                .bgra8Unorm,
                srcW,
                srcH,
                0,
                &cvTex
            )
            guard status == kCVReturnSuccess,
                  let cvTex,
                  let srcTexture = CVMetalTextureGetTexture(cvTex),
                  let drawable = metalLayer.nextDrawable(),
                  let commandBuffer = commandQueue.makeCommandBuffer()
            else {
                return
            }

            // Compute aspect-fit quad scale so the remote desktop never stretches.
            let srcAspect = Float(srcW) / Float(srcH)
            let dstAspect = Float(drawableSize.width) / Float(drawableSize.height)
            var scale: SIMD2<Float> = if srcAspect > dstAspect {
                SIMD2<Float>(1.0, dstAspect / srcAspect)
            } else {
                SIMD2<Float>(srcAspect / dstAspect, 1.0)
            }

            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = drawable.texture
            pass.colorAttachments[0].loadAction = .clear
            pass.colorAttachments[0].storeAction = .store
            pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.04, green: 0.05, blue: 0.07, alpha: 1.0)

            if let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) {
                encoder.setRenderPipelineState(pipelineState)
                encoder.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
                encoder.setFragmentTexture(srcTexture, index: 0)
                encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                encoder.endEncoding()
            }

            commandBuffer.present(drawable)
            commandBuffer.commit()

            framesInWindow += 1
            let now = CFAbsoluteTimeGetCurrent()
            let elapsed = now - windowStartTime
            if elapsed >= 0.5 {
                let fps = Double(framesInWindow) / elapsed
                framesInWindow = 0
                windowStartTime = now
                onFpsUpdate?(fps, srcW, srcH)
            }
        }
    }

    private func presentBlankSurfaceLocked() {
        guard isActive,
              drawableSize.width >= 1,
              drawableSize.height >= 1,
              let commandQueue
        else {
            return
        }

        autoreleasepool {
            guard let drawable = metalLayer.nextDrawable(),
                  let commandBuffer = commandQueue.makeCommandBuffer()
            else {
                return
            }
            let pass = MTLRenderPassDescriptor()
            pass.colorAttachments[0].texture = drawable.texture
            pass.colorAttachments[0].loadAction = .clear
            pass.colorAttachments[0].storeAction = .store
            pass.colorAttachments[0].clearColor = MTLClearColor(red: 0.05, green: 0.06, blue: 0.08, alpha: 1.0)
            if let encoder = commandBuffer.makeRenderCommandEncoder(descriptor: pass) {
                encoder.endEncoding()
            }
            commandBuffer.present(drawable)
            commandBuffer.commit()
        }
    }
}

/// AppKit host view backed directly by a dedicated `CAMetalLayer`.
@MainActor
public final class MetalStreamHostView: NSView {
    private let metalLayer = CAMetalLayer()
    let renderer: MetalStreamRenderer

    init(
        configuration: MetalRenderConfiguration,
        onFpsUpdate: (@Sendable (Double, Int, Int) -> Void)?
    ) {
        self.renderer = MetalStreamRenderer(
            metalLayer: metalLayer,
            configuration: configuration,
            onFpsUpdate: onFpsUpdate
        )
        super.init(frame: .zero)
        wantsLayer = true
        layerContentsRedrawPolicy = .never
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
        if window != nil {
            syncDrawableGeometry()
            renderer.start()
        } else {
            renderer.stop()
        }
    }

    public override func layout() {
        super.layout()
        syncDrawableGeometry()
    }

    public override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        syncDrawableGeometry()
    }

    func update(configuration: MetalRenderConfiguration) {
        renderer.updateConfiguration(configuration)
    }

    func shutdown() {
        renderer.stop()
    }

    private func syncDrawableGeometry() {
        let scale = window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2.0
        metalLayer.contentsScale = scale
        renderer.updateDrawableSize(bounds.size, scale: scale)
    }
}

/// SwiftUI bridge hosting `MetalStreamHostView` and exposing its `MetalStreamRenderer` handle.
public struct MetalStreamView: NSViewRepresentable {
    public let configuration: MetalRenderConfiguration
    let onRendererReady: @MainActor (MetalStreamRenderer) -> Void
    let onFpsUpdate: (@Sendable (Double, Int, Int) -> Void)?

    init(
        configuration: MetalRenderConfiguration,
        onRendererReady: @escaping @MainActor (MetalStreamRenderer) -> Void = { _ in },
        onFpsUpdate: (@Sendable (Double, Int, Int) -> Void)? = nil
    ) {
        self.configuration = configuration
        self.onRendererReady = onRendererReady
        self.onFpsUpdate = onFpsUpdate
    }

    public func makeNSView(context: Context) -> MetalStreamHostView {
        let view = MetalStreamHostView(configuration: configuration, onFpsUpdate: onFpsUpdate)
        onRendererReady(view.renderer)
        return view
    }

    public func updateNSView(_ nsView: MetalStreamHostView, context: Context) {
        nsView.update(configuration: configuration)
    }

    public static func dismantleNSView(_ nsView: MetalStreamHostView, coordinator: ()) {
        nsView.shutdown()
    }
}
