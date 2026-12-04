// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// Verifies Relay fallback scheduling, Force Relay mode, and complete bilingual media status code mapping.

import Foundation
import XCTest
@testable import KenFutRemoteMac

final class MacRelayAndTelemetryTests: XCTestCase {
    private func sampleRelayResponse() -> RelayTicketPairResponseDTO {
        RelayTicketPairResponseDTO(
            session_id: "sess-relay-test",
            relay_addr: "127.0.0.1:4433",
            relay_spki_pin_hex: String(repeating: "a1", count: 32),
            host_public_key_ed25519: String(repeating: "b2", count: 32),
            client_ticket: RelayTicketDTO(
                ticket_id: String(repeating: "c3", count: 32),
                session_id: "sess-relay-test",
                tenant_id: "default",
                host_device_id: "host-1",
                client_device_id: "client-1",
                requesting_user_id: "user-1",
                role: "client",
                allow_datagrams: true,
                allow_reliable_streams: true,
                max_bitrate_kbps: 20_000,
                expires_at_unix: 1_900_000_000
            )
        )
    }

    func testAllKnownStatusCodesHaveChineseAndEnglishMappings() {
        for code in MediaStatusMapper.allKnownCodes {
            let zh = MediaStatusMapper.localizedMessage(for: code, language: "zh-CN")
            let en = MediaStatusMapper.localizedMessage(for: code, language: "en-US")
            XCTAssertNotEqual(zh, code, "Missing zh-CN mapping for \(code)")
            XCTAssertNotEqual(en, code, "Missing en-US mapping for \(code)")
            XCTAssertFalse(zh.isEmpty)
            XCTAssertFalse(en.isEmpty)
        }
    }

    func testSchedulerFallsBackToRelayWhenDirectProbeFails() async {
        let expected = sampleRelayResponse()
        let recorder = ProbeRecorder()
        let plan = await MacRelayFallbackScheduler.decideRoute(
            forceRelay: false,
            hasDirectEndpoint: true,
            hasRelayAccount: true,
            probeDirect: { timeoutMs in
                await recorder.recordProbe(timeoutMs)
                return false
            },
            requestRelayTicket: { expected }
        )
        let probedTimeout = await recorder.lastTimeoutMs
        XCTAssertEqual(probedTimeout, 2_500)
        XCTAssertEqual(plan, .relay(expected))
    }

    func testSchedulerSkipsDirectProbeWhenForceRelayIsEnabled() async {
        let expected = sampleRelayResponse()
        let recorder = ProbeRecorder()
        let plan = await MacRelayFallbackScheduler.decideRoute(
            forceRelay: true,
            hasDirectEndpoint: true,
            hasRelayAccount: true,
            probeDirect: { timeoutMs in
                await recorder.recordProbe(timeoutMs)
                return true
            },
            requestRelayTicket: { expected }
        )
        let probed = await recorder.didProbe
        XCTAssertFalse(probed)
        XCTAssertEqual(plan, .relay(expected))
    }

    func testSchedulerKeepsDirectWhenReachable() async {
        let expected = sampleRelayResponse()
        let recorder = ProbeRecorder()
        let plan = await MacRelayFallbackScheduler.decideRoute(
            forceRelay: false,
            hasDirectEndpoint: true,
            hasRelayAccount: true,
            probeDirect: { _ in true },
            requestRelayTicket: {
                await recorder.recordRelayRequest()
                return expected
            }
        )
        let requestedRelay = await recorder.didRequestRelay
        XCTAssertFalse(requestedRelay)
        XCTAssertEqual(plan, .direct)
    }

    func testSchedulerFailsFastWhenForceRelayWithoutAccount() async {
        let expected = sampleRelayResponse()
        let plan = await MacRelayFallbackScheduler.decideRoute(
            forceRelay: true,
            hasDirectEndpoint: true,
            hasRelayAccount: false,
            probeDirect: { _ in true },
            requestRelayTicket: { expected }
        )
        if case .failed(let msg) = plan {
            XCTAssertTrue(msg.contains("kfr-server"))
        } else {
            XCTFail("Expected failure when Force Relay is enabled without account")
        }
    }

    func testSchedulerPrefersStunPunchBeforeRelayFallback() async {
        let expected = sampleRelayResponse()
        let recorder = ProbeRecorder()
        let plan = await MacRelayFallbackScheduler.decideRoute(
            forceRelay: false,
            hasDirectEndpoint: true,
            hasRelayAccount: true,
            probeDirect: { _ in false },
            attemptStunPunch: { "203.0.113.10:52888" },
            requestRelayTicket: {
                await recorder.recordRelayRequest()
                return expected
            }
        )
        let requestedRelay = await recorder.didRequestRelay
        XCTAssertFalse(requestedRelay)
        XCTAssertEqual(plan, .stunDirect("203.0.113.10:52888"))
    }
}

private actor ProbeRecorder {
    var didProbe = false
    var lastTimeoutMs: UInt32 = 0
    var didRequestRelay = false

    func recordProbe(_ timeoutMs: UInt32) {
        didProbe = true
        lastTimeoutMs = timeoutMs
    }

    func recordRelayRequest() {
        didRequestRelay = true
    }
}
