// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// Unit tests for upstream-ported input hardening, native file clipboard offer,
// VideoToolbox low-latency fallback / recovery, and TCC permission gating.

import CoreGraphics
import Foundation
import Testing
import VideoToolbox
@testable import KenFutRemoteMac

@Suite("Upstream Ported Subsystems")
struct UpstreamPortedSubsystemTests {


    @Test("VideoToolboxAnnexBEncoder detects malfunction errors and self-heals session")
    func videoToolboxMalfunctionSelfHealing() throws {
        #expect(VideoToolboxAnnexBEncoder.shouldResetEncoderSession(for: kVTVideoEncoderMalfunctionErr))
        #expect(VideoToolboxAnnexBEncoder.shouldResetEncoderSession(for: kVTInvalidSessionErr))
        #expect(!VideoToolboxAnnexBEncoder.shouldResetEncoderSession(for: noErr))

        let encoder = try VideoToolboxAnnexBEncoder(
            codec: .h264,
            width: 640,
            height: 360,
            targetFps: 60,
            bitrateKbps: 4_000,
            onEncoded: { _, _, _, _, _, _, _, _, _, _, _ in }
        )
        defer { encoder.invalidate() }

        // Simulating hardware malfunction triggers an immediate session rebuild
        #expect(encoder.resetSessionIfNeeded(for: kVTVideoEncoderMalfunctionErr))
        // Second trigger within 1s is debounced cleanly
        #expect(!encoder.resetSessionIfNeeded(for: kVTVideoEncoderMalfunctionErr))
    }

    @Test("MacPermissionsManager evaluates host TCC readiness accurately")
    @MainActor
    func hostTccReadinessDecision() {
        #expect(
            MacPermissionsManager.evaluateHostReadiness(
                screenCaptureGranted: false,
                accessibilityGranted: false
            ) == .missingScreenCapture
        )
        #expect(
            MacPermissionsManager.evaluateHostReadiness(
                screenCaptureGranted: false,
                accessibilityGranted: true
            ) == .missingScreenCapture
        )
        #expect(
            MacPermissionsManager.evaluateHostReadiness(
                screenCaptureGranted: true,
                accessibilityGranted: false
            ) == .missingAccessibility
        )
        #expect(
            MacPermissionsManager.evaluateHostReadiness(
                screenCaptureGranted: true,
                accessibilityGranted: true
            ) == .ready
        )
    }

}
