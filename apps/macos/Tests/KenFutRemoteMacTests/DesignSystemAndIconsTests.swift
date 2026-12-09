// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// 验证设计令牌、语义图标表、HarmonyOS 平台解析与品牌矢量 SVG 资源打包渲染。

import AppKit
import Foundation
import Testing
@testable import KenFutRemoteMac

@Suite("Design System Tokens & Brand SVG Assets")
struct DesignSystemAndIconsTests {
    @Test("All DevicePlatform cases load valid template brand SVGs and render non-empty pixels")
    func brandSvgAssetsLoadAndRender() throws {
        for platform in DevicePlatform.allCases {
            let nsImage = try #require(
                KfrBrandAssets.templateImage(for: platform),
                "Missing brand SVG asset for \(platform.rawValue) (\(platform.brandAssetName).svg)"
            )
            #expect(nsImage.isTemplate)
            #expect(nsImage.size.width > 0 && nsImage.size.height > 0)

            var rect = CGRect(x: 0, y: 0, width: 24, height: 24)
            let cgImage = try #require(
                nsImage.cgImage(forProposedRect: &rect, context: nil, hints: nil),
                "Failed to rasterize brand SVG for \(platform.rawValue)"
            )
            #expect(cgImage.width > 0 && cgImage.height > 0)
        }
    }

    @Test("DevicePlatform.from parses platform strings including HarmonyOS")
    func devicePlatformParsing() {
        #expect(DevicePlatform.from(raw: "HarmonyOS") == .harmonyos)
        #expect(DevicePlatform.from(raw: "harmony") == .harmonyos)
        #expect(DevicePlatform.from(raw: "OpenHarmony") == .harmonyos)
        #expect(DevicePlatform.from(raw: "macOS") == .macos)
        #expect(DevicePlatform.from(raw: "Mac OS") == .macos)
        #expect(DevicePlatform.from(raw: "Windows") == .windows)
        #expect(DevicePlatform.from(raw: "Ubuntu") == .linux)
        #expect(DevicePlatform.from(raw: "Android") == .android)
        #expect(DevicePlatform.from(raw: "iPadOS") == .ios)
        #expect(DevicePlatform.from(raw: "unknown-os") == nil)
    }

    @Test("Design tokens match kfr-tokens.css scale and radii")
    func designTokenValues() {
        #expect(CcSpace.s1 == 4)
        #expect(CcSpace.s2 == 8)
        #expect(CcSpace.s3 == 12)
        #expect(CcSpace.s4 == 16)
        #expect(CcSpace.s5 == 20)
        #expect(CcSpace.s6 == 24)
        #expect(CcSpace.s8 == 32)
        #expect(CcSpace.s10 == 40)

        #expect(CcRadius.control == 6)
        #expect(CcRadius.row == 8)
        #expect(CcRadius.card == 12)
        #expect(CcRadius.panel == 16)

        #expect(CcMotion.fast == 0.12)
        #expect(CcMotion.base == 0.18)
        #expect(CcMotion.slow == 0.26)
    }
}
