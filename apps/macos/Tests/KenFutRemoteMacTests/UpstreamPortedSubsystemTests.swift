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

    @Test("MacFileClipboardOffer sanitizes filenames and places files atomically without clobbering")
    func nativeFileClipboardOfferAtomicPlacement() throws {
        #expect(MacFileClipboardOfferController.sanitizeFilename("../../etc/passwd") == "passwd")
        #expect(MacFileClipboardOfferController.sanitizeFilename("a:b\\c.txt ") == "a_b_c.txt")
        #expect(MacFileClipboardOfferController.sanitizeFilename("...") == "received_file")

        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("kfr-clip-test-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        let targetDir = root.appendingPathComponent("dest", isDirectory: true)
        try fm.createDirectory(at: targetDir, withIntermediateDirectories: true)

        let existing = targetDir.appendingPathComponent("report.pdf")
        try Data("original".utf8).write(to: existing)

        let incoming = root.appendingPathComponent("staged.bin")
        try Data("remote-bytes".utf8).write(to: incoming)

        let placed = try MacFileClipboardOfferController.placeFileAtomically(
            from: incoming,
            toDirectory: targetDir,
            preferredName: "report.pdf"
        )
        #expect(placed.lastPathComponent == "report (2).pdf")
        #expect(try Data(contentsOf: existing) == Data("original".utf8))
        #expect(try Data(contentsOf: placed) == Data("remote-bytes".utf8))
    }

    @Test("MacFileClipboardOffer marker matcher ignores source inode and matches pasted copy")
    func nativeFileClipboardMarkerMatching() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("kfr-marker-test-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        let token = UUID().uuidString
        let markerName = ".kfr-paste-\(token)"
        let sourceURL = root.appendingPathComponent(markerName)
        try Data(token.utf8).write(to: sourceURL)

        var st = stat()
        #expect(stat(sourceURL.path, &st) == 0)

        // Source marker itself must be ignored
        #expect(
            MacFileClipboardOfferController.matchPastedMarker(
                candidatePath: sourceURL.path,
                markerName: markerName,
                token: token,
                sourceDevice: st.st_dev,
                sourceInode: st.st_ino
            ) == nil
        )

        // Simulated Finder paste into another folder produces a distinct inode with the same token
        let destDir = root.appendingPathComponent("Desktop", isDirectory: true)
        try fm.createDirectory(at: destDir, withIntermediateDirectories: true)
        let pastedURL = destDir.appendingPathComponent(markerName)
        try Data(token.utf8).write(to: pastedURL)

        let matched = MacFileClipboardOfferController.matchPastedMarker(
            candidatePath: pastedURL.path,
            markerName: markerName,
            token: token,
            sourceDevice: st.st_dev,
            sourceInode: st.st_ino
        )
        #expect(matched?.path == pastedURL.path)
        let watchPaths = MacFileClipboardOfferController.defaultWatchPaths()
        #expect(!watchPaths.isEmpty)
        #expect(!watchPaths.contains("/"))
    }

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

    @Test("SessionControlPayload round-trips clipboardFileOffer entries")
    func clipboardFileOfferControlRoundTrip() throws {
        let items = [
            ClipboardFileOfferItem(name: "demo.txt", size: 4096, remotePath: "/Users/test/demo.txt"),
            ClipboardFileOfferItem(name: "photo.png", size: 102_400, remotePath: "/Users/test/photo.png"),
        ]
        let json = try #require(
            SessionControlPayload.clipboardFileOffer(offerId: "offer-123", entries: items).encodeJson()
        )
        let decoded = try #require(SessionControlPayload.decodeJson(json))
        if case .clipboardFileOffer(let offerId, let decodedItems) = decoded {
            #expect(offerId == "offer-123")
            #expect(decodedItems == items)
        } else {
            Issue.record("Expected .clipboardFileOffer payload")
        }
    }

    @Test("MacAccountAuthClient merges address book aliases/favorites and selects lowest-latency healthy relay")
    func addressBookMergeAndRelayNodeSelection() {
        let devices = [
            DeviceItem(id: "dev-a", displayName: "Alpha", platform: .macos, isOnline: true, route: .l1DirectUdp),
            DeviceItem(id: "dev-b", displayName: "Beta", platform: .windows, isOnline: true, route: .l1DirectUdp),
        ]
        let entries = [
            AddressBookEntryDTO(
                user_id: "u1",
                device_id: "dev-b",
                alias: "主力工作站",
                group_name: "研发组",
                tags: ["4K", "Win11"],
                notes: "",
                favorite: true,
                updated_at_unix: 100
            )
        ]
        let merged = MacAccountAuthClient.mergeAddressBook(devices: devices, entries: entries)
        #expect(merged.count == 2)
        #expect(merged[0].id == "dev-b")
        #expect(merged[0].displayName == "★ 主力工作站")
        #expect(merged[0].resolutionHint == "研发组 · 4K / Win11")

        let nodes = [
            RelayNodeDescriptorDTO(node_id: "bad", relay_addr: "10.0.0.1:4433", relay_spki_pin_hex: "aa", region: "us", healthy: false, active_sessions: 0, max_sessions: 100, latency_hint_ms: 5),
            RelayNodeDescriptorDTO(node_id: "slow", relay_addr: "10.0.0.2:4433", relay_spki_pin_hex: "bb", region: "eu", healthy: true, active_sessions: 1, max_sessions: 100, latency_hint_ms: 85),
            RelayNodeDescriptorDTO(node_id: "fast", relay_addr: "10.0.0.3:4433", relay_spki_pin_hex: "cc", region: "ap", healthy: true, active_sessions: 8, max_sessions: 100, latency_hint_ms: 18),
        ]
        let best = MacAccountAuthClient.selectBestRelayNode(from: nodes)
        #expect(best?.node_id == "fast")
    }
}
