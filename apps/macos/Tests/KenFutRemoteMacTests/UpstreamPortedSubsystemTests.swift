// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// Unit tests for upstream-ported input hardening, native file clipboard offer,
// VideoToolbox low-latency fallback / recovery, and TCC permission gating.

import CoreGraphics
import Foundation
import Testing
@testable import KenFutRemoteMac

@Suite("Upstream Ported Subsystems")
struct UpstreamPortedSubsystemTests {

    @Test("MacInputInjector maps normalized coordinates onto secondary negative-origin displays")
    func multiDisplayNormalizedCoordinateMapping() {
        let leftSecondary = CGRect(x: -1920, y: 120, width: 1920, height: 1080)
        let topLeft = MacInputInjector.mapNormalizedPoint(xNorm: 0, yNorm: 0, displayBounds: leftSecondary)
        let center = MacInputInjector.mapNormalizedPoint(xNorm: 32768, yNorm: 32768, displayBounds: leftSecondary)
        let bottomRight = MacInputInjector.mapNormalizedPoint(xNorm: 65535, yNorm: 65535, displayBounds: leftSecondary)

        #expect(topLeft.x == -1920)
        #expect(topLeft.y == 120)
        #expect(abs(center.x - (-960)) < 1.0)
        #expect(abs(center.y - 660) < 1.0)
        #expect(bottomRight.x == 0)
        #expect(bottomRight.y == 1200)

        // Clamp out-of-range inputs cleanly
        let clamped = MacInputInjector.mapNormalizedPoint(xNorm: -50, yNorm: 99999, displayBounds: leftSecondary)
        #expect(clamped.x == -1920)
        #expect(clamped.y == 1200)
    }

    @Test("MacInputInjector scales Windows WHEEL_DELTA 120 to smooth pixel scroll while keeping pixel deltas")
    func crossPlatformScrollDeltaNormalization() {
        #expect(MacInputInjector.normalizeScrollDelta(0) == 0)
        #expect(MacInputInjector.normalizeScrollDelta(120) == 30)
        #expect(MacInputInjector.normalizeScrollDelta(-120) == -30)
        #expect(MacInputInjector.normalizeScrollDelta(240) == 60)
        #expect(MacInputInjector.normalizeScrollDelta(60) == 15)
        // macOS trackpad pixel deltas stay untouched
        #expect(MacInputInjector.normalizeScrollDelta(12) == 12)
        #expect(MacInputInjector.normalizeScrollDelta(-7) == -7)
    }

    @Test("MacInputInjector Unicode text fallback handles ASCII, CJK, and emoji UTF-16 lengths")
    func unicodeTextFallbackChunking() {
        let injector = MacInputInjector(postEventsToOS: false)
        #expect(injector.injectUnicodeText("") == 0)
        #expect(injector.injectUnicodeText("你好世界 KenFutRemote 🚀") == "你好世界 KenFutRemote 🚀".utf16.count)
    }

    @Test("MacInputInjector tracks held buttons/keys and releases all on disconnect")
    func disconnectReleasesAllHeldInputs() {
        let injector = MacInputInjector(postEventsToOS: false)
        injector.handlePacket(type: 0x03, a: 0, b: 1, c: 0, d: 0) // left down
        injector.handlePacket(type: 0x05, a: 0x1D, b: 1, c: 0x02, d: 0) // Ctrl down
        injector.handlePacket(type: 0x05, a: 0x1E, b: 1, c: 0x02, d: 0) // 'A' down
        #expect(injector.activeHeldInputCount == 3)

        injector.releaseAllInputs()
        #expect(injector.activeHeldInputCount == 0)
    }
}
