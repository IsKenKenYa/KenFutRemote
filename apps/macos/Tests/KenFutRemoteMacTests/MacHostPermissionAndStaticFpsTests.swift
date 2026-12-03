// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// 覆盖本次 ABI 升级与静止画面降帧新增的纯逻辑：权限位映射、静止帧率节流、内容签名、P010 渲染。

import CoreVideo
import Darwin
import Foundation
@preconcurrency import ScreenCaptureKit
import Testing
@testable import KenFutRemoteMac

@Suite("macOS 权限位、静止画面降帧与 10-bit 渲染")
struct MacHostPermissionAndStaticFpsTests {
    @Test("权限位映射覆盖 kfr_stream.h 全部 KFR_PERM_* 位且互不重叠")
    func hostPermissionBitmapMapping() {
        #expect(HostPermission.view.rawValue == 0x0001)
        #expect(HostPermission.input.rawValue == 0x0002)
        #expect(HostPermission.audio.rawValue == 0x0004)
        #expect(HostPermission.clipboard.rawValue == 0x0008)
        #expect(HostPermission.fileTransfer.rawValue == 0x0010)
        #expect(HostPermission.portForward.rawValue == 0x0020)
        #expect(HostPermission.privacyMode.rawValue == 0x0040)
        #expect(HostPermission.allBits == 0x007F)
        #expect(HostPermission.titles(for: 0) == "无")
        #expect(HostPermission.titles(for: HostPermission.input.rawValue | HostPermission.audio.rawValue) == "键鼠控制、声音")
        // 界面开关只覆盖可远程授予的能力，画面查看不提供开关。
        #expect(!HostPermission.toggleable.contains(.view))
        #expect(HostPermission.toggleable.count == 6)
    }

    @Test("静止画面节流：活动态逐帧放行，静止态按 static_fps 间隔放行，输入事件立即恢复")
    func staticContentThrottleIntervals() {
        var throttle = StaticContentThrottle(staticFps: 5)
        // 尚未进入静止态：永远放行。
        let liveFirst = throttle.shouldEncode(nowUs: 0)
        let liveSecond = throttle.shouldEncode(nowUs: 1)
        #expect(liveFirst)
        #expect(liveSecond)

        // 5 FPS → 200ms 间隔。
        throttle.setStatic(true)
        let firstStaticFrame = throttle.shouldEncode(nowUs: 1_000_000)
        let tooSoon = throttle.shouldEncode(nowUs: 1_050_000)
        let stillTooSoon = throttle.shouldEncode(nowUs: 1_199_999)
        let nextInterval = throttle.shouldEncode(nowUs: 1_200_000)
        #expect(firstStaticFrame)
        #expect(!tooSoon)
        #expect(!stillTooSoon)
        #expect(nextInterval)

        // 输入事件打断静止态：下一帧必定编码，不允许引入额外延迟。
        throttle.resumeLive()
        #expect(!throttle.isStatic)
        let resumedFirst = throttle.shouldEncode(nowUs: 1_200_001)
        let resumedSecond = throttle.shouldEncode(nowUs: 1_200_002)
        #expect(resumedFirst)
        #expect(resumedSecond)
    }

    @Test("静止画面节流：15 FPS 上限、未协商静止帧率时保持逐帧编码")
    func staticContentThrottleClamping() {
        var noStaticFps = StaticContentThrottle(staticFps: nil)
        noStaticFps.setStatic(true)
        let first = noStaticFps.shouldEncode(nowUs: 10)
        let second = noStaticFps.shouldEncode(nowUs: 11)
        #expect(first)
        #expect(second)

        var clamped = StaticContentThrottle(staticFps: 60)
        #expect(clamped.staticFps == 15)
        clamped.setNegotiatedStaticFps(0)
        #expect(clamped.staticFps == 1)
    }

    @Test("内容签名只读取 16×9 网格亮度，画面变化能被检出")
    func lumaSignatureDetectsContentChange() {
        let width = 64
        let height = 36
        let bytesPerRow = width
        var dark = [UInt8](repeating: 10, count: bytesPerRow * height)
        let darkSignature = dark.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return [UInt8]() }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: bytesPerRow,
                width: width,
                height: height
            )
        }
        #expect(darkSignature.count == LocalScreenCaptureSource.signatureColumns * LocalScreenCaptureSource.signatureRows)
        #expect(darkSignature.allSatisfy { $0 == 10 })

        // 只改一个被采样到的像素（x=8 是第 2 列采样点，y=4 是第 1 行采样点），签名必须变化。
        dark[4 * bytesPerRow + 8] = 200
        let changedSignature = dark.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return [UInt8]() }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: bytesPerRow,
                width: width,
                height: height
            )
        }
        #expect(changedSignature != darkSignature)

        // 空尺寸不产生签名，避免除零。
        let emptySignature = darkSignature.withUnsafeBytes { raw -> [UInt8] in
            guard let base = raw.baseAddress else { return [] }
            return LocalScreenCaptureSource.lumaSignature(
                baseAddress: base,
                bytesPerRow: 0,
                width: 0,
                height: 0
            )
        }
        #expect(emptySignature.isEmpty)
    }

    @Test("dirtyRects 缺失视为未知、存在但为空表示整帧无像素改变")
    func dirtyRectsParsing() {
        #expect(LocalScreenCaptureSource.dirtyRects(from: nil) == nil)
        #expect(LocalScreenCaptureSource.dirtyRects(from: [[: ]]) == nil)

        let empty: [[SCStreamFrameInfo: Any]] = [[.dirtyRects: [NSValue]()]]
        #expect(LocalScreenCaptureSource.dirtyRects(from: empty)?.isEmpty == true)

        let rect = CGRect(x: 1, y: 2, width: 3, height: 4)
        let populated: [[SCStreamFrameInfo: Any]] = [[.dirtyRects: [NSValue(rect: rect)]]]
        #expect(LocalScreenCaptureSource.dirtyRects(from: populated) == [rect])
    }

    @Test("宿主能力掩码只上报探测通过的 codec，且从不上报 4:4:4 与 HDR10 位")
    func provenCodecsMaskNeverClaimsUnprovenCapabilities() {
        let mask = MacRemoteMediaHost.provenCodecsMask(width: 1920, height: 1080)
        // 允差位必须清零：macOS 采集面是 8-bit NV12，无法证明能输出 4:4:4 / HDR10。
        #expect(mask & 0x08 == 0)
        #expect(mask & 0x10 == 0)
        // Apple Silicon 一定有 H.264 硬件编码器；HEVC 视机型而定，所以只断言 H.264 位。
        #expect(mask & 0x01 != 0)
        #expect(mask & ~UInt8(0x07) == 0)
    }

    @Test("宿主权限位与协商能力可实时读写（真实 libkfr_core.dylib）")
    func hostPermissionAndCapabilitiesRoundTrip() throws {
        let rust = RustCoreDynamicClient()
        guard rust.isLoaded, let dylib = rust.rawDylibHandle else { return }
        // 仓库里已构建好的 dylib 可能早于本次 C ABI 升级，缺新符号时跳过而不是伪造结果。
        let requiredSymbols = [
            "kfr_core_host_capabilities_json",
            "kfr_core_host_set_permissions",
            "kfr_core_host_granted_permissions",
            "kfr_core_host_set_audio_bitrate",
        ]
        guard requiredSymbols.allSatisfy({ dlsym(dylib, $0) != nil }) else { return }

        let dataDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kfr-swift-permission-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: dataDir) }
        let store = KfrUnifiedCoreBridge(rustCore: rust, dataDirOverride: dataDir.path)
        #expect(store.isOpen)

        let started = store.startHost(
            bindAddr: "127.0.0.1:0",
            displayName: "SwiftPermissionHost",
            tempPasscode: "123456",
            nativeWidth: 1920,
            nativeHeight: 1080,
            maxFps: 144,
            codecsMask: 0x03,
            permissions: HostPermission.allBits,
            staticFps: 5,
            onInput: nil,
            onSession: nil,
            userCtx: nil
        )
        let hostHandle = try #require(started.handle)
        defer { store.stopHost(hostHandle: hostHandle) }

        // 能力回读：静止帧率必须落在 kfr_stream.h 约定的 1..15，且未证明的 4:4:4 / HDR10 位为 false。
        let capabilities = try #require(store.hostCapabilities(hostHandle: hostHandle))
        #expect((1...15).contains(capabilities.default_static_fps))
        #expect(!capabilities.codecs.isEmpty)
        #expect(capabilities.allow_chroma_444 == false)
        #expect(capabilities.allow_hdr10 == false)

        // 权限位实时读写：只剩画面查看时，返回值必须是本次被撤销的位。
        #expect(store.grantedHostPermissions(hostHandle: hostHandle) == HostPermission.allBits)
        let revoked = try #require(
            store.setHostPermissions(hostHandle: hostHandle, permissions: HostPermission.view.rawValue)
        )
        #expect(revoked == HostPermission.allBits & ~HostPermission.view.rawValue)
        #expect(store.grantedHostPermissions(hostHandle: hostHandle) == HostPermission.view.rawValue)
    }

    @Test("权限控制消息按 SessionControlMsg 的 snake_case 结构双向解析")
    func permissionControlPayloadRoundTrip() throws {
        // 与 Rust `SessionControlMsg`（`#[serde(tag = "type", rename_all = "snake_case")]`）一致的真实 JSON 形状。
        let rustRevokedJson = #"{"type":"permission_revoked","permission":2,"reason":"revoked_by_owner"}"#
        guard case .permissionRevoked(let permission, let reason)? = SessionControlPayload.decodeJson(rustRevokedJson) else {
            Issue.record("Failed to decode Rust permission_revoked")
            return
        }
        #expect(permission == HostPermission.input.rawValue)
        #expect(reason == "revoked_by_owner")

        let rustSnapshotJson = #"{"type":"session_permissions","permissions":127}"#
        guard case .sessionPermissions(let permissions)? = SessionControlPayload.decodeJson(rustSnapshotJson) else {
            Issue.record("Failed to decode Rust session_permissions")
            return
        }
        #expect(permissions == HostPermission.allBits)

        let encoded = try #require(
            SessionControlPayload.permissionRevoked(permission: HostPermission.audio.rawValue, reason: "policy").encodeJson()
        )
        guard case .permissionRevoked(let roundTripPermission, let roundTripReason)? = SessionControlPayload.decodeJson(encoded) else {
            Issue.record("Failed to round-trip permission_revoked")
            return
        }
        #expect(roundTripPermission == HostPermission.audio.rawValue)
        #expect(roundTripReason == "policy")
    }

    @Test("10-bit P010 渲染把中性灰还原成 R=G=B，并随亮度单调变亮")
    func p010NeutralGrayscaleIsMonotonic() throws {
        // BT.2020 中性色度位于 10-bit 刻度 512。
        let dark = try MetalStreamRenderer.renderOffscreenP010SelfTest(y10: 320, cb10: 512, cr10: 512)
        let bright = try MetalStreamRenderer.renderOffscreenP010SelfTest(y10: 768, cb10: 512, cr10: 512)

        #expect(abs(Int(dark.r) - Int(dark.g)) <= 2)
        #expect(abs(Int(dark.g) - Int(dark.b)) <= 2)
        #expect(abs(Int(bright.r) - Int(bright.g)) <= 2)
        #expect(abs(Int(bright.g) - Int(bright.b)) <= 2)
        #expect(bright.r > dark.r)
        #expect(dark.r > 0)
    }
}
