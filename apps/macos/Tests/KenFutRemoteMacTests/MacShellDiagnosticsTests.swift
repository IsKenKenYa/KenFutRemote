// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)

import CoreMedia
import CoreVideo
import Darwin
import Foundation
@preconcurrency import Metal
import os
import Testing
import VideoToolbox
@testable import KenFutRemoteMac

@Suite("macOS Permissions & Metal Pipeline Diagnostics")
struct MacShellDiagnosticsTests {
    @Test("Input Monitoring distinguishes Accessibility superset from direct grant")
    @MainActor
    func inputMonitoringResolution() {
        #expect(
            MacPermissionsManager.resolveInputMonitoringState(
                listenEventGranted: true,
                accessibilityGranted: true
            ) == .grantedViaAccessibility
        )
        #expect(
            MacPermissionsManager.resolveInputMonitoringState(
                listenEventGranted: true,
                accessibilityGranted: false
            ) == .granted
        )
        #expect(
            MacPermissionsManager.resolveInputMonitoringState(
                listenEventGranted: false,
                accessibilityGranted: false
            ) == .denied
        )
    }

    @Test("Full Disk Access probe handles missing paths, unreadable paths, and readable paths")
    @MainActor
    func fullDiskAccessPathEvaluation() throws {
        let missing = ["/nonexistent/kfr-test-tcc-1.db", "/nonexistent/kfr-test-tcc-2.db"]
        #expect(MacPermissionsManager.evaluateFullDiskAccessPaths(missing) == .unknown)

        let tmpDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kfr-fda-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmpDir) }

        let readableFile = tmpDir.appendingPathComponent("readable.txt").path
        FileManager.default.createFile(atPath: readableFile, contents: Data("ok".utf8))
        #expect(MacPermissionsManager.evaluateFullDiskAccessPaths([missing[0], readableFile]) == .granted)

        let unreadableFile = tmpDir.appendingPathComponent("unreadable.txt").path
        FileManager.default.createFile(
            atPath: unreadableFile,
            contents: Data("secret".utf8),
            attributes: [.posixPermissions: 0o000]
        )
        defer { try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: unreadableFile) }
        #expect(MacPermissionsManager.evaluateFullDiskAccessPaths([missing[0], unreadableFile]) == .denied)
    }

    @Test("Zero-copy CVPixelBuffer -> CVMetalTextureCache -> Metal shader renders exact BGRA color")
    func metalZeroCopyOffscreenSelfTest() throws {
        let expected: (b: UInt8, g: UInt8, r: UInt8, a: UInt8) = (b: 210, g: 120, r: 45, a: 255)
        let actual = try MetalStreamRenderer.renderOffscreenSelfTest(bgraColor: expected)
        #expect(abs(Int(actual.b) - Int(expected.b)) <= 2)
        #expect(abs(Int(actual.g) - Int(expected.g)) <= 2)
        #expect(abs(Int(actual.r) - Int(expected.r)) <= 2)
        #expect(actual.a == 255)
    }

    @Test("Zero-copy dual-plane NV12 (420f BT.709) Metal shader renders accurate neutral and chroma pixels")
    func metalZeroCopyNV12SelfTest() throws {
        // Neutral mid-gray: Y=128, Cb=128, Cr=128 -> R=128, G=128, B=128
        let gray = try MetalStreamRenderer.renderOffscreenNV12SelfTest(yVal: 128, cbVal: 128, crVal: 128)
        #expect(abs(Int(gray.r) - 128) <= 2)
        #expect(abs(Int(gray.g) - 128) <= 2)
        #expect(abs(Int(gray.b) - 128) <= 2)
        #expect(gray.a == 255)

        // Saturated red-ish: Y=128, Cb=128, Cr=200 -> R should clearly exceed G and B
        let warm = try MetalStreamRenderer.renderOffscreenNV12SelfTest(yVal: 128, cbVal: 128, crVal: 200)
        #expect(Int(warm.r) > Int(warm.g) + 80)
        #expect(Int(warm.r) > Int(warm.b) + 60)
    }

    @Test("StreamSettings and MetalRenderConfiguration support 240 FPS and 500 Mbps targets")
    func highFpsAndBitrateTargets() async throws {
        #expect(StreamSettings.supportedFrameRates.contains(240))
        #expect(StreamSettings.maxBitrateMbps == 500)

        let renderCfg = MetalRenderConfiguration(targetFps: 240)
        #expect(renderCfg.targetFps == 240)

        let local = DeviceItem(
            id: "local-this-mac",
            displayName: "Test Mac",
            platform: .macos,
            isOnline: true,
            route: .l1DirectUdp
        )
        let bridge = LocalKfrCoreBridge(localDevice: local)
        try await bridge.saveSettings(
            StreamSettings(
                codec: .hevc,
                targetFps: 240,
                bitrateKbps: 500_000,
                serverUrl: "http://127.0.0.1:4432",
                captureResolution: .esports1080p
            )
        )
        let loaded = await bridge.loadSettings()
        #expect(loaded.targetFps == 240)
        #expect(loaded.bitrateKbps == 500_000)
        #expect(loaded.captureResolution == .esports1080p)
    }

    @Test("macOS dynamic bridge binds shared Rust libkfr_core.dylib C ABI and Apple M4 240 FPS policy")
    func rustCoreDylibRoundTrip() throws {
        let rust = RustCoreDynamicClient()
        guard rust.isLoaded else {
            // Skip gracefully only if cargo has not produced libkfr_core.dylib yet.
            return
        }
        #expect(rust.coreAbiVersion == 1)
        #expect(rust.streamApiReady)
        #expect(rust.lanPacketSizeBytes == 1400)
        #expect(rust.relayPacketSizeBytes == 1024)

        let verdict = try #require(rust.evaluateGpuPolicy(role: "client", platform: "macos", gpuName: "Apple M4"))
        #expect(verdict.matched_rule_id == "macos-apple-silicon-m3-m4-hw-av1-decode")
        #expect(verdict.max_fps == 240)
        #expect(verdict.disable_codecs.isEmpty)

        let snap = try #require(
            rust.beginSession(
                targetDeviceId: "local-this-mac",
                sessionId: "swift-dylib-test",
                route: .l1DirectUdp,
                settings: .default,
                width: 2560,
                height: 1440
            )
        )
        #expect(snap.state == "Streaming")
        #expect(snap.transport_tier == "l1_direct_udp")
        rust.disconnectSession(sessionId: "swift-dylib-test")

        // Verify M2 C ABI additions unconditionally (redaction, jank classification, P2P ranking, :47990 blocklist)
        let redacted = try #require(rust.redactViaRust("Bearer secret_tok_999 passcode=001234 ticket_id=tkt_abc"))
        #expect(!redacted.contains("secret_tok_999"))
        #expect(!redacted.contains("001234"))
        #expect(!redacted.contains("tkt_abc"))
        #expect(rust.redactViaRust("embedded\0nul") == nil)

        let cause = try #require(
            rust.classifyJank(
                captureUs: 500, encodeUs: 800, networkUs: 12_000, jitterUs: 3_000, decodeUs: 900, renderUs: 200, droppedBefore: 0
            )
        )
        #expect(cause == "transport")

        let ranked = try #require(
            rust.rankCandidatesJson(#"[{"address":"1.2.3.4:443","kind":"domestic_relay"},{"address":"100.64.1.2:47998","kind":"mesh"},{"address":"192.168.1.20:47998","kind":"host"}]"#)
        )
        let lanIdx = try #require(ranked.range(of: "192.168.1.20")?.lowerBound)
        let meshIdx = try #require(ranked.range(of: "100.64.1.2")?.lowerBound)
        let relayIdx = try #require(ranked.range(of: "1.2.3.4")?.lowerBound)
        #expect(lanIdx < meshIdx && meshIdx < relayIdx)

        #expect(try #require(rust.validatePortForward(remotePort: 47_990)) == -2)
        #expect(try #require(rust.validatePortForward(remotePort: 22)) == 0)
    }

    @Test("Diagnostics secret redactor strips Bearer tokens, quoted JSON passwords, ticket_id, and Argon2id hashes")
    func diagnosticsRedactionSafety() {
        let raw = #"Authorization: Bearer secret_abc.123 {"password": "multi word secret", "ticket_id": "tkt_live_9"} passcode=001234 hash=$argon2id$v=19$m=19456,t=2,p=1$salt$digest otp: 987654"#
        let redacted = MacDiagnosticsManager.redactSecrets(raw)
        #expect(!redacted.contains("secret_abc.123"))
        #expect(!redacted.contains("multi word secret"))
        #expect(!redacted.contains("tkt_live_9"))
        #expect(!redacted.contains("001234"))
        #expect(!redacted.contains("$argon2id$"))
        #expect(!redacted.contains("987654"))
        #expect(redacted.contains("<REDACTED>"))
        #expect(redacted.contains("<REDACTED_ARGON2ID>"))
    }

    @Test("Account auth enforces https:// for non-loopback hosts and allows local loopback dev")
    func accountAuthHttpsEnforcement() {
        #expect((try? MacAccountAuthClient.validateServerUrl("http://127.0.0.1:4432")) != nil)
        #expect((try? MacAccountAuthClient.validateServerUrl("https://kfr.example.com:4432")) != nil)
        #expect((try? MacAccountAuthClient.validateServerUrl("http://192.168.5.10:4432")) == nil)
    }

    @Test("KfrUnifiedCoreBridge runs real single-port :52888 pairing, zero-code PublicKeyAuth, and revocation via libkfr_core.dylib")
    func unifiedCoreSinglePortPairingAndRevocationRoundTrip() async throws {
        let rust = RustCoreDynamicClient()
        guard rust.isLoaded else { return }

        let hostDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kfr-swift-host-\(UUID().uuidString)", isDirectory: true)
        let clientDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kfr-swift-client-\(UUID().uuidString)", isDirectory: true)
        defer {
            try? FileManager.default.removeItem(at: hostDir)
            try? FileManager.default.removeItem(at: clientDir)
        }

        let hostStore = KfrUnifiedCoreBridge(rustCore: rust, dataDirOverride: hostDir.path)
        let clientStore = KfrUnifiedCoreBridge(rustCore: rust, dataDirOverride: clientDir.path)
        #expect(hostStore.isOpen)
        #expect(clientStore.isOpen)

        let started = hostStore.startHost(
            bindAddr: "127.0.0.1:0",
            displayName: "SwiftHostMac",
            tempPasscode: "482910",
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
        var hostStopped = false
        defer {
            if !hostStopped {
                hostStore.stopHost(hostHandle: hostHandle)
            }
        }

        #expect(hostStore.setHostAssistConfig(
            hostHandle: hostHandle,
            allowRemoteAssist: true,
            allowUnattendedPaired: true,
            policyCode: 0,
            tempPasscode: "482910",
            customPasscode: ""
        ))
        let status = try #require(hostStore.hostStatus(hostHandle: hostHandle))
        let bindAddr = status.bind_addr

        // 1. First connection with 6-digit code & pairPermanently = true
        let first = await clientStore.directConnect(
            endpointAddr: bindAddr,
            passcode: "482910",
            pairPermanently: true,
            clientDisplayName: "SwiftClientMac",
            timeoutMs: 4000
        )
        #expect(first.accepted)
        #expect(first.paired)
        #expect(first.media_endpoint == bindAddr)
        #expect(first.session_id != nil)

        // 1b. Upsert custom alias for saved direct host and verify round-trip in kfr-state.json
        let aliased = SavedDirectHostDTO(
            id: first.endpoint,
            endpoint: first.endpoint,
            display_name: "书房测试主机",
            platform: first.host_platform,
            spki_sha256_hex: first.spki_sha256_hex,
            paired: first.paired,
            added_at_unix: 1,
            last_connected_unix: 1
        )
        #expect(clientStore.upsertHost(aliased))
        let stateAfterAlias = try #require(clientStore.getState())
        #expect(stateAfterAlias.saved_hosts.first(where: { $0.endpoint == first.endpoint })?.display_name == "书房测试主机")

        // 2. Disable temporary Remote Assist — paired Ed25519 client must STILL reconnect with ZERO passcode!
        #expect(hostStore.setHostAssistConfig(
            hostHandle: hostHandle,
            allowRemoteAssist: false,
            allowUnattendedPaired: true,
            policyCode: 0,
            tempPasscode: "482910",
            customPasscode: ""
        ))
        let second = await clientStore.directConnect(
            endpointAddr: bindAddr,
            passcode: nil,
            pairPermanently: false,
            clientDisplayName: "SwiftClientMac",
            timeoutMs: 4000
        )
        #expect(second.accepted)
        #expect(second.paired)
        #expect(second.media_endpoint == bindAddr)

        // 3. Revoke client Ed25519 pubkey on host -> zero-code reconnect must be blocked immediately!
        let clientPub = try #require(clientStore.info?.ed25519_pub_hex)
        #expect(hostStore.revokePairedClient(clientPub))
        let third = await clientStore.directConnect(
            endpointAddr: bindAddr,
            passcode: nil,
            pairPermanently: false,
            clientDisplayName: "SwiftClientMac",
            timeoutMs: 4000
        )
        #expect(!third.accepted)
        #expect(third.needs_passcode)

        // 4. Non-auth QUIC presence probe reports online while host runs, and offline after stop!
        let probeUp = await clientStore.probeHost(endpointAddr: bindAddr, timeoutMs: 1000)
        #expect(probeUp.online)
        #expect(probeUp.spki_match)
        #expect(probeUp.rtt_ms != nil)

        hostStore.stopHost(hostHandle: hostHandle)
        hostStopped = true
        let probeDown = await clientStore.probeHost(endpointAddr: bindAddr, timeoutMs: 350)
        #expect(!probeDown.online)
        #expect(probeDown.rtt_ms == nil)
    }

    @Test("MacInputInjector tracks held buttons/keys and clears all held state on releaseAllInputs()")
    func macInputInjectorReleasesStuckButtonsAndKeys() {
        let injector = MacInputInjector(postEventsToOS: false)
        #expect(injector.activeHeldInputCount == 0)

        // Simulate left mouse press, right mouse press, and two Set 1 key presses (A=0x1E, Q=0x10) without matching releases
        injector.handlePacket(type: 0x03, a: 0, b: 1, c: 0, d: 0)
        injector.handlePacket(type: 0x03, a: 1, b: 1, c: 0, d: 0)
        injector.handlePacket(type: 0x05, a: 0x001E, b: 1, c: 0x08, d: 0)
        injector.handlePacket(type: 0x05, a: 0x0010, b: 1, c: 0, d: 0)
        #expect(injector.activeHeldInputCount == 4)

        // Release one button normally
        injector.handlePacket(type: 0x03, a: 1, b: 0, c: 0, d: 0)
        #expect(injector.activeHeldInputCount == 3)

        // Disconnect / watchdog triggers releaseAllInputs() -> zero stuck inputs remain
        injector.releaseAllInputs()
        #expect(injector.activeHeldInputCount == 0)
    }

    @Test("MacKeycodeMapper losslessly maps macOS kVK <-> PC/AT Set 1 scancodes including extended keys and Ctrl<->Cmd swap")
    func macKeycodeMapperRoundTripAndSwap() throws {
        // Spot-check critical keys that were previously scrambled when raw kVK was sent to Windows SendInput
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x00) == 0x001E) // kVK_ANSI_A -> Set1 A
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x01) == 0x001F) // kVK_ANSI_S -> Set1 S (NOT Esc!)
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x24) == 0x001C) // kVK_Return -> Set1 Enter
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x35) == 0x0001) // kVK_Escape -> Set1 Esc
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x31) == 0x0039) // kVK_Space -> Set1 Space
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x7B) == 0xE04B) // kVK_LeftArrow -> Set1 Extended Left
        #expect(MacKeycodeMapper.macKeyCodeToSet1Scancode(0x75) == 0xE053) // kVK_ForwardDelete -> Set1 Extended Delete

        // Reverse check with Ctrl <-> Cmd swap (Windows Ctrl+C -> macOS Cmd+C)
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0x001E, swapCtrlCmd: true) == 0x00) // Set1 A -> kVK_ANSI_A
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0x001D, swapCtrlCmd: false) == 0x3B) // LCtrl -> kVK_Control
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0x001D, swapCtrlCmd: true) == 0x37)  // LCtrl -> kVK_Command
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0xE05B, swapCtrlCmd: true) == 0x3B)  // LWin -> kVK_Control
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0xE01D, swapCtrlCmd: true) == 0x36)  // RCtrl -> kVK_RightCommand
        #expect(MacKeycodeMapper.set1ScancodeToMacKeyCode(0xE05C, swapCtrlCmd: true) == 0x3E)  // RWin -> kVK_RightControl

        // Exhaustive 1:1 round-trip over every canonical ANSI / F-key / Numpad / Navigation / Modifier entry
        #expect(MacKeycodeMapper.allCanonicalPairs.count >= 90)
        for pair in MacKeycodeMapper.allCanonicalPairs {
            let toSet1 = try #require(MacKeycodeMapper.macKeyCodeToSet1Scancode(pair.mac))
            #expect(toSet1 == pair.set1)
            let backToMac = try #require(MacKeycodeMapper.set1ScancodeToMacKeyCode(pair.set1, swapCtrlCmd: false))
            #expect(UInt16(backToMac) == pair.mac)
        }

        // Win32 VirtualKey -> macOS CGKeyCode mapping (letters, digits, Enter, Backspace, arrows, Ctrl <-> Cmd)
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x41, swapCtrlCmd: true) == 0x00) // VK_A -> kVK_ANSI_A
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x30, swapCtrlCmd: true) == 0x1D) // VK_0 -> kVK_ANSI_0
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x0D, swapCtrlCmd: true) == 0x24) // VK_RETURN -> kVK_Return
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x08, swapCtrlCmd: true) == 0x33) // VK_BACK -> kVK_Delete
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x20, swapCtrlCmd: true) == 0x31) // VK_SPACE -> kVK_Space
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x26, swapCtrlCmd: true) == 0x7E) // VK_UP -> kVK_UpArrow
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x28, swapCtrlCmd: true) == 0x7D) // VK_DOWN -> kVK_DownArrow
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x25, swapCtrlCmd: true) == 0x7B) // VK_LEFT -> kVK_LeftArrow
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x27, swapCtrlCmd: true) == 0x7C) // VK_RIGHT -> kVK_RightArrow
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0xA2, swapCtrlCmd: true) == 0x37) // VK_LCONTROL -> kVK_Command
        #expect(MacKeycodeMapper.winVirtualKeyToMacKeyCode(0x5B, swapCtrlCmd: true) == 0x3B) // VK_LWIN -> kVK_Control
    }

    @Test("SessionControlPayload JSON round-trips clipboard, displays, cursor shape, audio, privacy, and PLI")
    func sessionControlPayloadRoundTrip() throws {
        let clipJson = try #require(SessionControlPayload.clipboardText(seq: 7, text: "双向剪贴板测试").encodeJson())
        if case .clipboardText(let seq, let text)? = SessionControlPayload.decodeJson(clipJson) {
            #expect(seq == 7)
            #expect(text == "双向剪贴板测试")
        } else {
            Issue.record("Failed to decode clipboard_text")
        }

        let disp = RemoteDisplayDescriptor(index: 1, name: "LG HDR 4K", width: 2560, height: 1440, refresh_hz: 165, is_primary: false)
        let dispJson = try #require(SessionControlPayload.displayList(displays: [disp], activeIndex: 1).encodeJson())
        if case .displayList(let list, let active)? = SessionControlPayload.decodeJson(dispJson) {
            #expect(list == [disp])
            #expect(active == 1)
        } else {
            Issue.record("Failed to decode display_list")
        }

        let reconfigJson = try #require(
            SessionControlPayload.reconfigureStream(width: 2560, height: 1440, fps: 144, bitrateKbps: 30_000, displayIndex: 1).encodeJson()
        )
        if case .reconfigureStream(let w, let h, let fps, let br, let di)? = SessionControlPayload.decodeJson(reconfigJson) {
            #expect(w == 2560 && h == 1440 && fps == 144 && br == 30_000 && di == 1)
        } else {
            Issue.record("Failed to decode reconfigure_stream")
        }

        let cursorJson = try #require(SessionControlPayload.cursorShape(shape: "i_beam").encodeJson())
        if case .cursorShape(let shape)? = SessionControlPayload.decodeJson(cursorJson) {
            #expect(shape == "i_beam")
        } else {
            Issue.record("Failed to decode cursor_shape")
        }
    }

    @Test("StreamSessionView HUD telemetry formatter handles both remote E2EE QUIC and local loopback without varargs crash")
    func streamTelemetrySummaryFormatterRegression() {
        // Regression for SIGSEGV at 0x780 (1920) when remote E2EE format string had 5 specifiers vs 7 args.
        let remote = StreamSessionView.formatTelemetrySummary(
            isLocalMacLoopback: false,
            renderFps: 120.4,
            captureFps: 0,
            displayRefreshHz: 144,
            width: 1920,
            height: 1080,
            pixelFormatLabel: "NV12",
            gpuMs: 0.42
        )
        #expect(remote == "120 FPS (E2EE QUIC) · 1920×1080 NV12 · GPU 0.42ms")

        let local = StreamSessionView.formatTelemetrySummary(
            isLocalMacLoopback: true,
            renderFps: 144.0,
            captureFps: 143.8,
            displayRefreshHz: 144.0,
            width: 2560,
            height: 1440,
            pixelFormatLabel: "NV12",
            gpuMs: 0.25
        )
        #expect(local == "144 FPS (采集 144 / 屏 144Hz) · 2560×1440 NV12 · GPU 0.25ms")
    }

    @Test("VideoToolbox hardware Annex-B HEVC encoder -> decoder round-trip produces zero-copy IOSurface")
    func videoToolboxAnnexBCodecRoundTrip() throws {
        let width = 640
        let height = 360
        let decodedCount = OSAllocatedUnfairLock(initialState: 0)
        let decoder = VideoToolboxAnnexBDecoder { pb, _, _, _, _ in
            if CVPixelBufferGetIOSurface(pb) != nil && CVPixelBufferGetWidth(pb) == width {
                decodedCount.withLock { $0 += 1 }
            }
        }
        defer { decoder.invalidate() }

        let encodedCount = OSAllocatedUnfairLock(initialState: 0)
        let encoder = try VideoToolboxAnnexBEncoder(
            codec: .hevc,
            width: width,
            height: height,
            targetFps: 60,
            bitrateKbps: 6_000
        ) { _, ptsUs, codecCode, _, _, _, annexB, _, _, _, _ in
            encodedCount.withLock { $0 += 1 }
            annexB.withUnsafeBytes { raw in
                guard let ptr = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
                decoder.decode(annexB: UnsafeBufferPointer(start: ptr, count: annexB.count), codecCode: codecCode, ptsUs: ptsUs)
            }
        }
        defer { encoder.invalidate() }

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var pbOpt: CVPixelBuffer?
        #expect(
            CVPixelBufferCreate(
                kCFAllocatorDefault, width, height,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                attrs as CFDictionary, &pbOpt
            ) == kCVReturnSuccess
        )
        let pb = try #require(pbOpt)

        for i in 0..<5 {
            encoder.encode(pixelBuffer: pb, ptsUs: UInt64(i) * 16_666)
        }
        encoder.flush()
        decoder.waitForFrames()

        #expect(encodedCount.withLock { $0 } >= 5)
        #expect(decodedCount.withLock { $0 } >= 5)
    }

    @Test("StreamRenderController tracks early submitted frames before view attach")
    func controllerBuffersEarlyFrame() throws {
        let controller = StreamRenderController()
        var pb: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault,
            16,
            16,
            kCVPixelFormatType_32BGRA,
            nil,
            &pb
        )
        #expect(status == kCVReturnSuccess)
        let buffer = try #require(pb)
        controller.submitPixelBuffer(buffer)
        #expect(controller.submittedFrameCount == 1)
    }
}

@Suite("macOS 240 FPS / 500 Mbps Hardware Pipeline Benchmarks", .serialized)
struct MacHardwarePipelineBenchmarks {
    @Test("Zero-copy Metal NV12 pipeline sustains high FPS at 2560x1440 (>=240 FPS) and 3840x2160 (>=144 FPS)")
    func metalNV12Throughput240FpsBenchmark() throws {
        guard let device = MTLCreateSystemDefaultDevice(),
              let queue = device.makeCommandQueue()
        else {
            Issue.record("No Metal GPU available")
            return
        }
        let pipelines = try MetalStreamRenderer.buildPipelines(device: device).get()
        var cache: CVMetalTextureCache?
        #expect(CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache) == kCVReturnSuccess)
        let textureCache = try #require(cache)

        for (label, width, height, minFps) in [
            ("1440p", 2560, 1440, 240.0),
            ("4K", 3840, 2160, 144.0),
        ] {
            let attrs: [String: Any] = [
                kCVPixelBufferIOSurfacePropertiesKey as String: [:],
                kCVPixelBufferMetalCompatibilityKey as String: true,
            ]
            var pbOpt: CVPixelBuffer?
            #expect(
                CVPixelBufferCreate(
                    kCFAllocatorDefault,
                    width,
                    height,
                    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                    attrs as CFDictionary,
                    &pbOpt
                ) == kCVReturnSuccess
            )
            let pb = try #require(pbOpt)

            let dstDesc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .bgra8Unorm,
                width: width,
                height: height,
                mipmapped: false
            )
            dstDesc.usage = [.renderTarget]
            dstDesc.storageMode = .private
            let dstTex = try #require(device.makeTexture(descriptor: dstDesc))

            let frameCount = 120
            let start = CFAbsoluteTimeGetCurrent()
            var lastCmd: MTLCommandBuffer?
            var scale = SIMD2<Float>(1.0, 1.0)
            var ycbcr: (Float, Float, Float, Float) = (0.0, 1.0, 1.0, 0.0)

            for _ in 0..<frameCount {
                autoreleasepool {
                    var cvY: CVMetalTexture?
                    var cvUV: CVMetalTexture?
                    _ = CVMetalTextureCacheCreateTextureFromImage(
                        kCFAllocatorDefault, textureCache, pb, nil, .r8Unorm, width, height, 0, &cvY
                    )
                    _ = CVMetalTextureCacheCreateTextureFromImage(
                        kCFAllocatorDefault, textureCache, pb, nil, .rg8Unorm, width / 2, height / 2, 1, &cvUV
                    )
                    guard let cvY, let cvUV,
                          let texY = CVMetalTextureGetTexture(cvY),
                          let texUV = CVMetalTextureGetTexture(cvUV),
                          let cmd = queue.makeCommandBuffer()
                    else { return }

                    let pass = MTLRenderPassDescriptor()
                    pass.colorAttachments[0].texture = dstTex
                    pass.colorAttachments[0].loadAction = .dontCare
                    pass.colorAttachments[0].storeAction = .store
                    if let enc = cmd.makeRenderCommandEncoder(descriptor: pass) {
                        enc.setRenderPipelineState(pipelines.nv12)
                        enc.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
                        enc.setFragmentTexture(texY, index: 0)
                        enc.setFragmentTexture(texUV, index: 1)
                        enc.setFragmentBytes(&ycbcr, length: MemoryLayout<(Float, Float, Float, Float)>.stride, index: 0)
                        enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                        enc.endEncoding()
                    }
                    cmd.commit()
                    lastCmd = cmd
                }
            }
            lastCmd?.waitUntilCompleted()
            let elapsed = CFAbsoluteTimeGetCurrent() - start
            let fps = Double(frameCount) / elapsed
            let msPerFrame = (elapsed * 1000.0) / Double(frameCount)
            print("[BENCH-METAL] \(label) (\(width)x\(height) NV12): \(String(format: "%.1f", fps)) FPS (\(String(format: "%.2f", msPerFrame)) ms/frame)")
            CVMetalTextureCacheFlush(textureCache, 0)
            #expect(fps >= minFps, "Expected Metal NV12 \(label) throughput >= \(minFps) FPS, got \(fps)")
        }
    }

    @Test("Simulated remote HEVC 500 Mbps / 240 FPS VideoToolbox hardware encode + decode loop")
    func videoToolboxHevc500MbpsHardwareLoop() throws {
        let width = 2560
        let height = 1440
        let frameCount = 60

        var compSessionOpt: VTCompressionSession?
        let encoderSpec: [String: Any] = [
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true
        ]
        let createStatus = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: Int32(width),
            height: Int32(height),
            codecType: kCMVideoCodecType_HEVC,
            encoderSpecification: encoderSpec as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: nil,
            refcon: nil,
            compressionSessionOut: &compSessionOpt
        )
        #expect(createStatus == noErr)
        let compSession = try #require(compSessionOpt)
        defer { VTCompressionSessionInvalidate(compSession) }

        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: 240))
        // Target 500 Mbps (500_000_000 bits/sec)
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: 500_000_000))
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: 120))
        #expect(VTCompressionSessionPrepareToEncodeFrames(compSession) == noErr)

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var srcPbOpt: CVPixelBuffer?
        #expect(
            CVPixelBufferCreate(
                kCFAllocatorDefault,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                attrs as CFDictionary,
                &srcPbOpt
            ) == kCVReturnSuccess
        )
        let srcPb = try #require(srcPbOpt)

        // Populate a simple non-blank luma gradient so the hardware encoder does real work.
        CVPixelBufferLockBaseAddress(srcPb, [])
        if let yBase = CVPixelBufferGetBaseAddressOfPlane(srcPb, 0) {
            let stride = CVPixelBufferGetBytesPerRowOfPlane(srcPb, 0)
            for y in 0..<height {
                memset(yBase.advanced(by: y * stride), Int32((y * 255) / height), width)
            }
        }
        if let uvBase = CVPixelBufferGetBaseAddressOfPlane(srcPb, 1) {
            let stride = CVPixelBufferGetBytesPerRowOfPlane(srcPb, 1)
            for y in 0..<(height / 2) {
                memset(uvBase.advanced(by: y * stride), 128, width)
            }
        }
        CVPixelBufferUnlockBaseAddress(srcPb, [])

        final class Collector: @unchecked Sendable {
            var encodedSamples: [CMSampleBuffer] = []
            var totalBytes: Int = 0
            var decodedFrames: Int = 0
            var decodedIOSurfaceBacked: Int = 0
        }
        let collector = Collector()

        let encodeStart = CFAbsoluteTimeGetCurrent()
        for idx in 0..<frameCount {
            let pts = CMTime(value: CMTimeValue(idx), timescale: 240)
            let duration = CMTime(value: 1, timescale: 240)
            let status = VTCompressionSessionEncodeFrame(
                compSession,
                imageBuffer: srcPb,
                presentationTimeStamp: pts,
                duration: duration,
                frameProperties: nil,
                infoFlagsOut: nil
            ) { status, _, sampleBuffer in
                guard status == noErr, let sampleBuffer else { return }
                collector.encodedSamples.append(sampleBuffer)
                if let dataBuf = CMSampleBufferGetDataBuffer(sampleBuffer) {
                    collector.totalBytes += CMBlockBufferGetDataLength(dataBuf)
                }
            }
            #expect(status == noErr)
        }
        #expect(VTCompressionSessionCompleteFrames(compSession, untilPresentationTimeStamp: .invalid) == noErr)
        let encodeElapsed = CFAbsoluteTimeGetCurrent() - encodeStart

        #expect(collector.encodedSamples.count == frameCount)
        let firstSample = try #require(collector.encodedSamples.first)
        let fmtDesc = try #require(CMSampleBufferGetFormatDescription(firstSample))

        // Hardware decode back to zero-copy IOSurface-backed NV12 CVPixelBuffers.
        let dstAttrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var decompSessionOpt: VTDecompressionSession?
        let decompStatus = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: fmtDesc,
            decoderSpecification: [
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder as String: true
            ] as CFDictionary,
            imageBufferAttributes: dstAttrs as CFDictionary,
            outputCallback: nil,
            decompressionSessionOut: &decompSessionOpt
        )
        #expect(decompStatus == noErr)
        let decompSession = try #require(decompSessionOpt)
        defer { VTDecompressionSessionInvalidate(decompSession) }

        let decodeStart = CFAbsoluteTimeGetCurrent()
        for sample in collector.encodedSamples {
            let status = VTDecompressionSessionDecodeFrame(
                decompSession,
                sampleBuffer: sample,
                flags: [],
                infoFlagsOut: nil
            ) { status, _, imageBuffer, _, _ in
                guard status == noErr, let imageBuffer else { return }
                collector.decodedFrames += 1
                if CVPixelBufferGetIOSurface(imageBuffer) != nil {
                    collector.decodedIOSurfaceBacked += 1
                }
            }
            #expect(status == noErr)
        }
        #expect(VTDecompressionSessionWaitForAsynchronousFrames(decompSession) == noErr)
        let decodeElapsed = CFAbsoluteTimeGetCurrent() - decodeStart

        let encodeFps = Double(frameCount) / encodeElapsed
        let decodeFps = Double(collector.decodedFrames) / decodeElapsed
        print(
            "[BENCH-VT] HEVC 1440p (cfg 240 FPS / 500 Mbps): encode=\(String(format: "%.1f", encodeFps)) FPS (\(String(format: "%.2f", encodeElapsed * 1000 / Double(frameCount))) ms/f), decode=\(String(format: "%.1f", decodeFps)) FPS (\(String(format: "%.2f", decodeElapsed * 1000 / Double(frameCount))) ms/f), encodedBytes=\(collector.totalBytes), ioSurfaceZeroCopy=\(collector.decodedIOSurfaceBacked)/\(frameCount)"
        )
        #expect(collector.decodedFrames == frameCount)
        #expect(collector.decodedIOSurfaceBacked == frameCount)
    }
}

// MARK: - Paced Steady-State CPU / GPU / Memory / High-Bitrate Efficiency Profiler

private struct ResourceSampler {
    static func processCpuSeconds() -> Double {
        var ru = rusage()
        getrusage(RUSAGE_SELF, &ru)
        let user = Double(ru.ru_utime.tv_sec) + Double(ru.ru_utime.tv_usec) / 1_000_000.0
        let sys = Double(ru.ru_stime.tv_sec) + Double(ru.ru_stime.tv_usec) / 1_000_000.0
        return user + sys
    }

    /// Returns Apple's canonical `phys_footprint` in MiB (same metric reported by Activity Monitor).
    static func physicalFootprintMiB() -> Double {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(
            MemoryLayout<task_vm_info_data_t>.stride / MemoryLayout<natural_t>.stride
        )
        let kr: kern_return_t = withUnsafeMutablePointer(to: &info) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { intPtr in
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), intPtr, &count)
            }
        }
        guard kr == KERN_SUCCESS else { return -1 }
        return Double(info.phys_footprint) / (1024.0 * 1024.0)
    }

    static func percentile(_ sorted: [Double], _ p: Double) -> Double {
        guard !sorted.isEmpty else { return 0 }
        let idx = min(sorted.count - 1, max(0, Int((Double(sorted.count - 1) * p).rounded())))
        return sorted[idx]
    }
}

@Suite("macOS Steady-State Efficiency & Endurance Profiler", .serialized)
struct MacResourceEfficiencyBenchmarks {
    /// Generates a realistic high-motion scrolling/textured NV12 clip encoded via VideoToolbox HEVC
    /// using real-time rate control (`AverageBitRate` + `DataRateLimits`) so actual bitrate stays in
    /// the real 150-500 Mbps range instead of incompressible white noise.
    private func buildHighBitrateHevcClip(
        width: Int,
        height: Int,
        targetFps: Int,
        targetBitrateBps: Int,
        uniqueFrames: Int
    ) throws -> (samples: [CMSampleBuffer], actualMbps: Double, encodeAvgMs: Double) {
        var compSessionOpt: VTCompressionSession?
        let createStatus = VTCompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            width: Int32(width),
            height: Int32(height),
            codecType: kCMVideoCodecType_HEVC,
            encoderSpecification: [
                kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder as String: true
            ] as CFDictionary,
            imageBufferAttributes: nil,
            compressedDataAllocator: nil,
            outputCallback: nil,
            refcon: nil,
            compressionSessionOut: &compSessionOpt
        )
        #expect(createStatus == noErr)
        let compSession = try #require(compSessionOpt)
        defer { VTCompressionSessionInvalidate(compSession) }

        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: targetFps))
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: targetBitrateBps))
        let maxBytesPerSec = max(1, (targetBitrateBps / 8) * 12 / 10)
        VTSessionSetProperty(
            compSession,
            key: kVTCompressionPropertyKey_DataRateLimits,
            value: [NSNumber(value: maxBytesPerSec), NSNumber(value: 1)] as CFArray
        )
        VTSessionSetProperty(compSession, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: uniqueFrames))
        #expect(VTCompressionSessionPrepareToEncodeFrames(compSession) == noErr)

        let attrs: [String: Any] = [
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        var srcPbOpt: CVPixelBuffer?
        #expect(
            CVPixelBufferCreate(
                kCFAllocatorDefault,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                attrs as CFDictionary,
                &srcPbOpt
            ) == kCVReturnSuccess
        )
        let srcPb = try #require(srcPbOpt)

        // Build a structured high-detail scrolling pattern (smooth blocks + fine edges + motion)
        // resembling real 3D game / desktop scrolling rather than pure random white noise.
        let patternLen = width + 512
        var patternRow = [UInt8](repeating: 0, count: patternLen)
        for x in 0..<patternLen {
            let block = (x / 16) * 29
            let fine = ((x % 16) < 2) ? 45 : 0
            patternRow[x] = UInt8((block + fine) & 0xFF)
        }

        final class EncCollector: @unchecked Sendable {
            var samples: [CMSampleBuffer] = []
            var totalBytes: Int = 0
        }
        let collector = EncCollector()

        let encStart = CFAbsoluteTimeGetCurrent()
        for f in 0..<uniqueFrames {
            CVPixelBufferLockBaseAddress(srcPb, [])
            if let yBase = CVPixelBufferGetBaseAddressOfPlane(srcPb, 0) {
                let stride = CVPixelBufferGetBytesPerRowOfPlane(srcPb, 0)
                patternRow.withUnsafeBytes { rawBuf in
                    let srcPtr = rawBuf.baseAddress!
                    for y in 0..<height {
                        let bandShift = ((y / 32) * 19 + f * 6) & 0x1FF
                        memcpy(yBase.advanced(by: y * stride), srcPtr.advanced(by: bandShift), width)
                    }
                }
            }
            if let uvBase = CVPixelBufferGetBaseAddressOfPlane(srcPb, 1) {
                let stride = CVPixelBufferGetBytesPerRowOfPlane(srcPb, 1)
                let uvH = height / 2
                for y in 0..<uvH {
                    let v = Int32(((y / 8 + f * 3) & 0x7F) + 64)
                    memset(uvBase.advanced(by: y * stride), v, width)
                }
            }
            CVPixelBufferUnlockBaseAddress(srcPb, [])

            let pts = CMTime(value: CMTimeValue(f), timescale: CMTimeScale(targetFps))
            let dur = CMTime(value: 1, timescale: CMTimeScale(targetFps))
            let st = VTCompressionSessionEncodeFrame(
                compSession,
                imageBuffer: srcPb,
                presentationTimeStamp: pts,
                duration: dur,
                frameProperties: nil,
                infoFlagsOut: nil
            ) { status, _, sampleBuffer in
                guard status == noErr, let sampleBuffer else { return }
                collector.samples.append(sampleBuffer)
                if let dataBuf = CMSampleBufferGetDataBuffer(sampleBuffer) {
                    collector.totalBytes += CMBlockBufferGetDataLength(dataBuf)
                }
            }
            #expect(st == noErr)
        }
        #expect(VTCompressionSessionCompleteFrames(compSession, untilPresentationTimeStamp: .invalid) == noErr)
        let encElapsed = CFAbsoluteTimeGetCurrent() - encStart

        let clipDurationSec = Double(uniqueFrames) / Double(targetFps)
        let actualMbps = (Double(collector.totalBytes) * 8.0) / (clipDurationSec * 1_000_000.0)
        let encodeAvgMs = (encElapsed * 1000.0) / Double(max(1, uniqueFrames))
        return (collector.samples, actualMbps, encodeAvgMs)
    }

    @Test("Paced steady-state client profile: async VT decode + triple-buffered zero-copy Metal (CPU%, GPU duty%, RAM flat)")
    func pacedSteadyStateResourceProfile() throws {
        guard let device = MTLCreateSystemDefaultDevice(),
              let queue = device.makeCommandQueue()
        else {
            Issue.record("No Metal GPU available")
            return
        }
        let pipelines = try MetalStreamRenderer.buildPipelines(device: device).get()
        var cache: CVMetalTextureCache?
        #expect(CVMetalTextureCacheCreate(kCFAllocatorDefault, nil, device, nil, &cache) == kCVReturnSuccess)
        let textureCache = try #require(cache)

        let totalCores = ProcessInfo.processInfo.processorCount
        print("[PROF-SYS] Device=\(device.name), LogicalCores=\(totalCores), InitialFootprint=\(String(format: "%.1f", ResourceSampler.physicalFootprintMiB())) MiB")

        struct Scenario {
            let name: String
            let width: Int
            let height: Int
            let targetFps: Int
            let durationSec: Double
            let targetBitrateMbps: Int
        }

        let scenarios: [Scenario] = [
            Scenario(name: "1440p@120FPS (High-Bitrate HEVC -> Async ZeroCopy Metal)", width: 2560, height: 1440, targetFps: 120, durationSec: 2.5, targetBitrateMbps: 250),
            Scenario(name: "1440p@240FPS (500Mbps Cap HEVC -> Async ZeroCopy Metal)", width: 2560, height: 1440, targetFps: 240, durationSec: 3.0, targetBitrateMbps: 500),
            Scenario(name: "4K@120FPS (500Mbps Cap HEVC -> Async ZeroCopy Metal)", width: 3840, height: 2160, targetFps: 120, durationSec: 2.5, targetBitrateMbps: 500),
        ]

        for sc in scenarios {
            let uniqueFrames = 120
            let clip = try buildHighBitrateHevcClip(
                width: sc.width,
                height: sc.height,
                targetFps: sc.targetFps,
                targetBitrateBps: sc.targetBitrateMbps * 1_000_000,
                uniqueFrames: uniqueFrames
            )
            #expect(clip.samples.count == uniqueFrames)
            let firstSample = try #require(clip.samples.first)
            let fmtDesc = try #require(CMSampleBufferGetFormatDescription(firstSample))

            var decompOpt: VTDecompressionSession?
            let dstAttrs: [String: Any] = [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
                kCVPixelBufferIOSurfacePropertiesKey as String: [:],
                kCVPixelBufferMetalCompatibilityKey as String: true,
            ]
            #expect(
                VTDecompressionSessionCreate(
                    allocator: kCFAllocatorDefault,
                    formatDescription: fmtDesc,
                    decoderSpecification: [
                        kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder as String: true
                    ] as CFDictionary,
                    imageBufferAttributes: dstAttrs as CFDictionary,
                    outputCallback: nil,
                    decompressionSessionOut: &decompOpt
                ) == noErr
            )
            let decomp = try #require(decompOpt)
            defer { VTDecompressionSessionInvalidate(decomp) }

            let dstDesc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .bgra8Unorm,
                width: sc.width,
                height: sc.height,
                mipmapped: false
            )
            dstDesc.usage = [.renderTarget]
            dstDesc.storageMode = .private
            let dstTex = try #require(device.makeTexture(descriptor: dstDesc))

            // Warm up decoder & texture cache before sampling baseline RAM.
            for w in 0..<15 {
                let sample = clip.samples[w % uniqueFrames]
                _ = VTDecompressionSessionDecodeFrame(decomp, sampleBuffer: sample, flags: [], infoFlagsOut: nil) { _, _, _, _, _ in }
            }
            VTDecompressionSessionWaitForAsynchronousFrames(decomp)
            CVMetalTextureCacheFlush(textureCache, 0)

            let totalFrames = Int((Double(sc.targetFps) * sc.durationSec).rounded())
            let frameIntervalSec = 1.0 / Double(sc.targetFps)

            struct MetricsState: Sendable {
                var gpuTimesMs: [Double] = []
                var decodedCount = 0
                var presentedCount = 0
                var droppedFrames = 0
            }
            let metricsLock = OSAllocatedUnfairLock(initialState: MetricsState())
            let inFlightSem = DispatchSemaphore(value: 3)
            let renderQueue = DispatchQueue(label: "com.iskenkenya.kfremote.prof.metal", qos: .userInteractive)
            nonisolated(unsafe) let sharedCache = textureCache
            let sharedQueue = queue
            let sharedPipeline = pipelines.nv12
            let sharedDst = dstTex
            let srcW = sc.width
            let srcH = sc.height

            let memWarmStart = ResourceSampler.physicalFootprintMiB()
            var memPeak = memWarmStart
            var memAtQuarter = memWarmStart
            let cpuStart = ResourceSampler.processCpuSeconds()
            let wallStart = CFAbsoluteTimeGetCurrent()

            for i in 0..<totalFrames {
                let targetTime = wallStart + Double(i) * frameIntervalSec
                let now = CFAbsoluteTimeGetCurrent()
                let delta = targetTime - now
                if delta > 0 {
                    var req = timespec(
                        tv_sec: Int(delta),
                        tv_nsec: Int((delta - floor(delta)) * 1_000_000_000.0)
                    )
                    nanosleep(&req, nil)
                }

                let sample = clip.samples[i % uniqueFrames]
                // True asynchronous hardware decode matching real client architecture:
                // Media Engine decodes frame N+1 while Metal GPU renders frame N.
                let decodeFlags: VTDecodeFrameFlags = [._EnableAsynchronousDecompression]
                let st = VTDecompressionSessionDecodeFrame(
                    decomp,
                    sampleBuffer: sample,
                    flags: decodeFlags,
                    infoFlagsOut: nil
                ) { status, _, imageBuffer, _, _ in
                    guard status == noErr, let imageBuffer else {
                        metricsLock.withLock { $0.droppedFrames += 1 }
                        return
                    }
                    metricsLock.withLock { $0.decodedCount += 1 }

                    // Enforce triple-buffered GPU backpressure (max 3 IOSurface frames in flight).
                    guard inFlightSem.wait(timeout: .now() + .milliseconds(25)) == .success else {
                        metricsLock.withLock { $0.droppedFrames += 1 }
                        return
                    }

                    nonisolated(unsafe) let pb = imageBuffer
                    renderQueue.async {
                        var signaledByGpu = false
                        defer {
                            if !signaledByGpu { inFlightSem.signal() }
                        }
                        autoreleasepool {
                            var cvY: CVMetalTexture?
                            var cvUV: CVMetalTexture?
                            let sY = CVMetalTextureCacheCreateTextureFromImage(
                                kCFAllocatorDefault, sharedCache, pb, nil, .r8Unorm, srcW, srcH, 0, &cvY
                            )
                            let sUV = CVMetalTextureCacheCreateTextureFromImage(
                                kCFAllocatorDefault, sharedCache, pb, nil, .rg8Unorm, srcW / 2, srcH / 2, 1, &cvUV
                            )
                            guard sY == kCVReturnSuccess, sUV == kCVReturnSuccess,
                                  let cvY, let cvUV,
                                  let texY = CVMetalTextureGetTexture(cvY),
                                  let texUV = CVMetalTextureGetTexture(cvUV),
                                  let cmd = sharedQueue.makeCommandBuffer()
                            else {
                                metricsLock.withLock { $0.droppedFrames += 1 }
                                return
                            }

                            var scale = SIMD2<Float>(1.0, 1.0)
                            var ycbcr: (Float, Float, Float, Float) = (0.0, 1.0, 1.0, 0.0)
                            let pass = MTLRenderPassDescriptor()
                            pass.colorAttachments[0].texture = sharedDst
                            pass.colorAttachments[0].loadAction = .dontCare
                            pass.colorAttachments[0].storeAction = .store
                            if let enc = cmd.makeRenderCommandEncoder(descriptor: pass) {
                                enc.setRenderPipelineState(sharedPipeline)
                                enc.setVertexBytes(&scale, length: MemoryLayout<SIMD2<Float>>.stride, index: 0)
                                enc.setFragmentTexture(texY, index: 0)
                                enc.setFragmentTexture(texUV, index: 1)
                                enc.setFragmentBytes(&ycbcr, length: MemoryLayout<(Float, Float, Float, Float)>.stride, index: 0)
                                enc.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
                                enc.endEncoding()
                            }
                            nonisolated(unsafe) let keepY = cvY
                            nonisolated(unsafe) let keepUV = cvUV
                            cmd.addCompletedHandler { completed in
                                _ = keepY
                                _ = keepUV
                                let gpuMs = (completed.gpuEndTime - completed.gpuStartTime) * 1000.0
                                metricsLock.withLock { st in
                                    st.presentedCount += 1
                                    if gpuMs >= 0 && gpuMs < 1000 {
                                        st.gpuTimesMs.append(gpuMs)
                                    }
                                }
                                inFlightSem.signal()
                            }
                            signaledByGpu = true
                            cmd.commit()
                        }
                        // Immediately return completed IOSurfaces to VideoToolbox's ring pool.
                        CVMetalTextureCacheFlush(sharedCache, 0)
                    }
                }
                if st != noErr {
                    metricsLock.withLock { $0.droppedFrames += 1 }
                }

                if (i + 1) % 60 == 0 {
                    let memNow = ResourceSampler.physicalFootprintMiB()
                    memPeak = max(memPeak, memNow)
                    if memAtQuarter == memWarmStart && i >= totalFrames / 4 {
                        memAtQuarter = memNow
                    }
                }
            }

            VTDecompressionSessionWaitForAsynchronousFrames(decomp)
            renderQueue.sync {
                if let syncCmd = sharedQueue.makeCommandBuffer() {
                    syncCmd.commit()
                    syncCmd.waitUntilCompleted()
                }
                CVMetalTextureCacheFlush(sharedCache, 0)
            }

            let wallElapsed = CFAbsoluteTimeGetCurrent() - wallStart
            let cpuElapsed = ResourceSampler.processCpuSeconds() - cpuStart
            let memEnd = ResourceSampler.physicalFootprintMiB()
            let memDrift = memEnd - memAtQuarter

            let snap = metricsLock.withLock { $0 }
            let singleCoreCpuPct = (cpuElapsed / wallElapsed) * 100.0
            let totalMachineCpuPct = singleCoreCpuPct / Double(max(1, totalCores))
            let achievedFps = Double(snap.presentedCount) / wallElapsed

            let sortedGpu = snap.gpuTimesMs.sorted()
            let gpuAvgMs = sortedGpu.reduce(0, +) / Double(max(1, sortedGpu.count))
            let gpuP95Ms = ResourceSampler.percentile(sortedGpu, 0.95)
            let gpuP99Ms = ResourceSampler.percentile(sortedGpu, 0.99)
            let gpuDutyPct = (gpuAvgMs / (frameIntervalSec * 1000.0)) * 100.0

            print(
                """
                [PROF] \(sc.name)
                  Bitrate(actual): \(String(format: "%.1f", clip.actualMbps)) Mbps | Achieved: \(String(format: "%.1f", achievedFps)) / \(sc.targetFps) FPS | Presented: \(snap.presentedCount)/\(totalFrames) | Drops: \(snap.droppedFrames)
                  CPU: \(String(format: "%.1f", totalMachineCpuPct))% total M4 (\(String(format: "%.1f", singleCoreCpuPct))% of 1 core)
                  GPU: avg=\(String(format: "%.2f", gpuAvgMs))ms P95=\(String(format: "%.2f", gpuP95Ms))ms P99=\(String(format: "%.2f", gpuP99Ms))ms | GPU Duty: \(String(format: "%.1f", gpuDutyPct))% of \(String(format: "%.2f", frameIntervalSec * 1000.0))ms budget
                  RAM (phys_footprint): start=\(String(format: "%.1f", memWarmStart)) MiB, peak=\(String(format: "%.1f", memPeak)) MiB, end=\(String(format: "%.1f", memEnd)) MiB, steady-drift=\(String(format: "%+.2f", memDrift)) MiB
                """
            )

            // Keep target assertions strict on low CPU, zero leaks, and realistic high availability
            // (GPU wall duration includes shared-host preemption on live desktops).
            #expect(totalMachineCpuPct < 8.0, "Expected total CPU < 8%, got \(totalMachineCpuPct)%")
            #expect(memDrift < 8.0, "Memory footprint grew by \(memDrift) MiB — possible IOSurface/texture leak!")
            #expect(Double(snap.presentedCount) / Double(totalFrames) >= 0.95, "Expected >=95% frame delivery, got \(snap.presentedCount)/\(totalFrames)")
        }
    }
}
