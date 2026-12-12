import Foundation
import Testing
@testable import KenFutRemoteMac

struct StreamBatchTests {
    @Test @MainActor
    func nativeReleaseAllClearsHeldButtonsAndKeys() {
        let input = StreamInputRouter(isViewOnly: false, mayControl: true)
        var sent: [StreamInputEvent] = []
        input.attach(supportsReleaseAll: true) { sent.append($0) }
        input.grantInput(true)
        input.send(.button(0, true))
        input.send(.key(0x1e, true, 0))
        input.releaseHeldInput()
        input.send(.button(0, false))
        input.send(.key(0x1e, false, 0))
        #expect(sent == [.button(0, true), .key(0x1e, true, 0), .releaseAll])
    }

    @Test
    func inputMatchesTheCLayoutAndEncoding() throws {
        typealias Layout = MemoryLayout<KfrRdInputEvent>
        #expect(Layout.size == 32)
        #expect(Layout.stride == 32)
        #expect(Layout.alignment == 8)
        #expect(Layout.offset(of: \.kind) == 0)
        #expect(Layout.offset(of: \.code) == 4)
        #expect(Layout.offset(of: \.flags) == 8)
        #expect(Layout.offset(of: \.reserved) == 12)
        #expect(Layout.offset(of: \.a) == 16)
        #expect(Layout.offset(of: \.b) == 24)
        #expect(KfrRdInputEventKind.mouseMoveRel == 1)

        let cases: [(StreamInputEvent, KfrRdInputEvent)] = [
            (.move(0.25, 0.75), .init(kind: 0, a: 0.25, b: 0.75)),
            (.button(4, true), .init(kind: 2, code: 4, flags: 1)),
            (.button(4, false), .init(kind: 2, code: 4)),
            (.wheel(-2, 3), .init(kind: 3, a: -2, b: 3)),
            (.key(0xE01D, true, 0x0B), .init(kind: 4, code: 0xE01D, flags: 0x0B01)),
            (.key(0xE01D, false, 0x02), .init(kind: 4, code: 0xE01D, flags: 0x0200)),
            (.releaseAll, .init(kind: 5)),
        ]
        for (input, expected) in cases {
            #expect(input.binaryEvent == expected)
            if input != .releaseAll { #expect(try expected.legacyEvent() == input) }
        }
        #expect(StreamInputEvent.text("输入").binaryEvent == nil)
        #expect(StreamInputEvent.sas.binaryEvent == nil)
    }

    @Test
    func motionFlushesLatestOnlyAtTimerOrBeforeNonMove() throws {
        let latest = StreamInputEvent.move(0.8, 0.4)
        let move = try #require(latest.binaryEvent)
        var coalescer = StreamInputBatchCoalescer()
        #expect(StreamInputBatchCoalescer.motionInterval == .milliseconds(3))
        #expect(coalescer.append(.move(0.1, 0.2)).isEmpty)
        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.flush() == [.binary([move])])
        #expect(coalescer.flush().isEmpty)

        let immediate: [StreamInputEvent] = [.button(0, true), .key(0x1e, true, 0), .wheel(0, 1), .releaseAll]
        for input in immediate {
            let binary = try #require(input.binaryEvent)
            #expect(coalescer.append(.move(0.1, 0.2)).isEmpty)
            #expect(coalescer.append(latest).isEmpty)
            #expect(coalescer.append(input) == [.binary([move, binary])])
            #expect(coalescer.flush().isEmpty)
            #expect(coalescer.append(input) == [.binary([binary])])
        }

        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.append(.text("输入")) == [.binary([move]), .text("输入")])
        #expect(coalescer.append(latest).isEmpty)
        #expect(coalescer.append(.sas) == [.binary([move]), .sas])
    }

    @Test
    func telemetryAcceptsLegacyAndExtendedStats() throws {
        let legacyFields = #""fps":60,"rtt_ms":12.5,"route_tag":"LAN","codec":"h265","width":1920,"height":1080,"bitrate_kbps":11000"#
        let extendedFields = #""transport_tier":"kfr_udp_fec","fec_recovery_rate":0.6,"target_bitrate_mbps":50,"actual_bitrate_mbps":42.3,"display_refresh_hz":144"#
        let decoder = JSONDecoder()
        let legacy = try decoder.decode(KfrRdSessionStats.self, from: Data("{\(legacyFields)}".utf8))
        #expect(legacy.routeTag == "LAN")
        #expect(legacy.bitrateKbps == 11_000)
        #expect(legacy.transportTier == nil)
        #expect(legacy.fecRecoveryRate == nil)
        #expect(legacy.targetBitrateMbps == nil)
        #expect(legacy.actualBitrateMbps == nil)
        #expect(legacy.displayRefreshHz == nil)

        let wire = #"{"type":"quality","session_handle":8,"# + legacyFields + "," + extendedFields + "}"
        let extended = try decoder.decode(KfrRdSessionStats.self, from: Data("{\(legacyFields),\(extendedFields)}".utf8))
        let event = try decoder.decode(KfrRdEvent.self, from: Data(wire.utf8))
        guard case .quality(let quality) = event.payload else {
            Issue.record("Expected quality event")
            return
        }
        #expect(event.sessionHandle == 8)
        for stats in [extended, quality] {
            #expect(stats.transportTier == "kfr_udp_fec")
            #expect(stats.fecRecoveryRate == 0.6)
            #expect(stats.targetBitrateMbps == 50)
            #expect(stats.actualBitrateMbps == 42.3)
            #expect(stats.displayRefreshHz == 144)
        }
    }

    @Test
    func protocolAndBitrateUseContractValues() throws {
        #expect(StreamTransportMode.allCases.map(\.rawValue) == [
            "auto", "usb_wired", "lan_direct", "ipv6_direct", "kfr_udp_fec", "rustdesk_compat",
        ])
        #expect(StreamTransportMode.usbWired.displayName == "USB 有线")
        #expect(StreamTransportMode.routeLabel(transportTier: "usb_wired", routeTag: "Relay") == "USB-Wired")
        #expect(StreamTransportMode.routeLabel(transportTier: nil, routeTag: "WG-P2P-IPv6") == "IPv6 直连")
        #expect(StreamBitratePreset.allCases.map(\.rawValue) == [0, 10, 25, 50, 100, 200, 500])
        #expect(StreamBitratePreset.auto.displayName == "Auto")
        #expect(StreamBitratePreset.mbps500.displayName == "500 Mbps")

        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let mode = try decoder.decode(KfrRdTransportModeSetting.self, from: Data(
            #"{"mode":"auto","usb_interfaces":[{"name":"en5","ip":"169.254.1.2","kind":"usb_ncm"}]}"#.utf8))
        #expect(mode.mode == .auto)
        #expect(mode.usbInterfaces.first?.kind == .usbNcm)
        let bitrate = try decoder.decode(KfrRdStreamBitrateSetting.self,
            from: Data(#"{"bitrate_mbps":25,"chroma_444":true}"#.utf8))
        #expect(bitrate.bitrateMbps == 25)
        #expect(bitrate.chroma444)
    }
}
