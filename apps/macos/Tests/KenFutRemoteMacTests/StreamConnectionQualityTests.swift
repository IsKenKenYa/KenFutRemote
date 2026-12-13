import Foundation
import Testing
@testable import KenFutRemoteMac

struct StreamConnectionQualityTests {
    @Test(arguments: [
        ("rustdesk", "\"peer_apollo_unavailable\"", "RustDesk（对端 Apollo 未就绪，已自动回退）"),
        ("rustdesk", "\"route_unreachable\"", "RustDesk（Apollo 路径不可达，已自动回退）"),
        ("rustdesk", "\"moonlight_connection_failed\"", "RustDesk（Moonlight 连接失败，已自动回退）"),
        ("apollo_moonlight", "null", "Apollo · Moonlight")
    ])
    func formatsEngineFromSessionTelemetry(engine: String, reason: String, label: String) throws {
        let quality = """
            {"type":"quality","engine":"\(engine)","engine_fallback_reason":\(reason),
             "fps":60,"rtt_ms":1,"route_tag":"direct","codec":"H264","width":1920,"height":1080,"bitrate_kbps":1000}
            """
        let event = try JSONDecoder().decode(KfrRdEvent.self, from: Data(quality.utf8))
        guard case .quality(let stats) = event.payload else {
            Issue.record("缺少连接质量数据")
            return
        }
        #expect(event.engineFallbackReason == stats.engineFallbackReason)
        #expect(stats.engineLabel == label)
    }

    @Test(arguments: [
        (500, "usb_wired", "500 Mbps · USB 直连"),
        (500, "lan_direct", "500 Mbps · 局域网直连"),
        (120, "public_relay_cap", "120 Mbps · 公网中继"),
        (120, "direct_cap", "120 Mbps · 直连限速"),
        (120, "new_route", "120 Mbps")
    ] as [(UInt32, String, String)])
    func formatsCeiling(mbps: UInt32, reason: String, label: String) {
        #expect(StreamConnectionQualityPanel.formatCeiling(mbps, reason: reason) == label)
    }

    @Test func formatsStatsWithoutOptionalFields() {
        #expect(StreamConnectionQualityPanel.formatCeiling(nil, reason: "usb_wired") == "—")
        #expect(StreamConnectionQualityPanel.formatCeiling(120, reason: nil) == "120 Mbps")
        #expect(StreamConnectionQualityPanel.formatFecRecoveryRate(nil, locale: Locale(identifier: "en_US")) == "—")
    }

    @Test(arguments: [(0.0, "0.0%"), (0.1236, "12.4%"), (1.0, "100.0%")])
    func formatsFecRecoveryRate(rate: Double, label: String) {
        #expect(StreamConnectionQualityPanel.formatFecRecoveryRate(rate, locale: Locale(identifier: "en_US")) == label)
    }

    @Test func warnsOnlyAboveTheLiveCeiling() {
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 200, ceiling: 120, reason: "public_relay_cap") ==
                "当前路径上限为 120 Mbps，使用局域网或 USB 直连可提高上限。")
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 200, ceiling: 500, reason: "lan_direct") == nil)
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 120, ceiling: 120, reason: nil) == nil)
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 0, ceiling: 120, reason: nil) == nil)
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: nil, ceiling: 120, reason: nil) == nil)
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 200, ceiling: nil, reason: nil) == nil)
    }

    @Test(arguments: ["lan_direct", "usb_wired", "new_route"])
    func warnsWithoutRouteAdviceWhenAHigherCeilingIsUnknown(reason: String) {
        #expect(StreamConnectionQualityPanel.bitrateClampHint(requested: 500, ceiling: 400, reason: reason) ==
                "当前路径上限为 400 Mbps。")
    }
}
