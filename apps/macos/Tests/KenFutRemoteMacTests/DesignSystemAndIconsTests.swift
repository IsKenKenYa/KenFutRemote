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

    @Test("SettingsTab has exact 7 tabs matching macOS design spec")
    func settingsTabOrderAndLabels() {
        let tabs = SettingsTab.allCases
        #expect(tabs.map(\.rawValue) == ["常规", "安全", "串流", "键盘", "网络", "诊断", "关于"])
        for tab in tabs {
            #expect(!tab.symbolName.isEmpty)
        }
    }

    @Test("Device IDs with at least six ASCII digits are grouped in threes")
    func deviceIdGrouping() {
        #expect(kfrFormatDeviceId("318905264") == "318 905 264")
        #expect(kfrFormatDeviceId("1881846512") == "188 184 651 2")
        #expect(kfrFormatDeviceId("  482117905  ") == "482 117 905")
        #expect(kfrFormatDeviceId("") == "—")
        #expect(kfrFormatDeviceId("   ") == "—")
        #expect(kfrFormatDeviceId("192.168.1.20") == "192.168.1.20")
        #expect(kfrFormatDeviceId("\u{85}12 3456\u{A0}") == "123 456")
        #expect(kfrFormatDeviceId(" 12 345 ") == "12 345")
        #expect(kfrFormatDeviceId(" １２３４５６ ") == "１２３４５６")
    }

    @Test
    func deviceLabelsPreferEngineFieldsAndAcceptLegacyResponses() throws {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let localFields = #""device_id":"1881846512","one_time_password":"TEST_TOKEN","online_state":"online""#
        let legacyLocal = try decoder.decode(KfrRdLocalIdentity.self, from: Data("{\(localFields)}".utf8))
        let localJSON = #"{"formatted_id":"Engine ID","# + localFields + "}"
        let local = try decoder.decode(KfrRdLocalIdentity.self, from: Data(localJSON.utf8))
        #expect(legacyLocal.displayDeviceId == "188 184 651 2")
        #expect(local.displayDeviceId == "Engine ID")

        let peerJSON = #"""
            {"peers":[
                {"id":"123456789","alias":"Legacy","formatted_id":"123 456 789","display_name":"Engine name","favorite":true},
                {"id":"123456789","alias":"  Legacy alias  "},
                {"id":"123456789","alias":" "},
                {"id":"123456789","alias":"\u200b"},
                {"id":"123456789","display_name":"★ Lab","favorite":false}
            ]}
            """#
        let peers = try decoder.decode(KfrRdPeerList.self, from: Data(peerJSON.utf8)).peers
        #expect(peers.first?.formattedId == "123 456 789")
        #expect(peers.map(\.label) == ["★ Engine name", "Legacy alias", "123 456 789", "\u{200B}", "★ Lab"])
        #expect(peers.last?.favorite == false)
    }

    @Test("KfrAppearanceMode maps to expected SwiftUI ColorScheme values")
    func appearanceModeMapping() {
        #expect(KfrAppearanceMode.system.colorScheme == nil)
        #expect(KfrAppearanceMode.light.colorScheme == .light)
        #expect(KfrAppearanceMode.dark.colorScheme == .dark)
        #expect(KfrAppearanceMode.allCases.map(\.title) == ["跟随系统", "浅色", "深色"])
    }
}
