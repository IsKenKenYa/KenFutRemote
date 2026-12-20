import Foundation
import Testing
@testable import KenFutRemoteMac

struct DesktopSettingsTests {
    @Test(arguments: [false, true], [false, true])
    func sleepPrevention(hasActiveSession: Bool, isOnACPower: Bool) {
        #expect(SleepPreventionMode.off.shouldPreventSleep(hasActiveSession: hasActiveSession, isOnACPower: isOnACPower)
                == hasActiveSession)
        #expect(SleepPreventionMode.always.shouldPreventSleep(hasActiveSession: hasActiveSession, isOnACPower: isOnACPower))
        #expect(SleepPreventionMode.acPowerOnly.shouldPreventSleep(
            hasActiveSession: hasActiveSession, isOnACPower: isOnACPower
        ) == isOnACPower)
    }

    @Test(arguments: [false, true])
    @MainActor func migratesLegacySleepPreference(legacy: Bool) throws {
        let suite = "KenFutRemote.DesktopSettings.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(legacy, forKey: "kfr.keepAwakeAlways")

        let store = AppStore(defaults: defaults)
        #expect(store.sleepPreventionMode == (legacy ? .always : .off))
        store.sleepPreventionMode = .acPowerOnly
        #expect(AppStore(defaults: defaults).sleepPreventionMode == .acPowerOnly)
    }

    @Test func incomingControlRequiresScreenRecording() {
        #expect(AppStore.permitsIncomingControl(screenRecording: .granted))
        #expect(!AppStore.permitsIncomingControl(screenRecording: .denied))
        #expect(!AppStore.permitsIncomingControl(screenRecording: .unknown))
        #expect(!AppStore.permitsIncomingControl(screenRecording: .grantedViaAccessibility))
        #expect(!AppStore.permitsIncomingControl(screenRecording: .granted, grantedAtLaunch: false))
    }

    @Test func assemblyStatusDecodesEngineAndAvailability() throws {
        let data = Data(#"{"moonlight_available":true,"preferred_engine":"apollo_moonlight","easytier":{"available":true,"running":false},"apollo":{"available":false,"running":false},"peer_caps":{}}"#.utf8)
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        let status = try decoder.decode(AssemblyStatus.self, from: data)
        #expect(status.preferredEngine == .apolloMoonlight)
        #expect(status.moonlightAvailable)
        #expect(status.easytier.available && !status.easytier.running)
        #expect(!status.apollo.available)
    }

    @Test(arguments: ["auto", "apollo_moonlight", "rustdesk"])
    func preferredEngineRoundTrips(wireValue: String) throws {
        let data = Data("\"\(wireValue)\"".utf8)
        let engine = try JSONDecoder().decode(PreferredStreamEngine.self, from: data)
        #expect(try JSONEncoder().encode(engine) == data)
    }

    @Test(arguments: [nil, "apollo_moonlight", "rustdesk"] as [String?])
    func sessionStatsDecodeOptionalEngine(engine: String?) throws {
        var stats: [String: Any] = [
            "fps": 60, "rtt_ms": 12, "route_tag": "direct", "codec": "h264",
            "width": 1920, "height": 1080, "bitrate_kbps": 4200,
        ]
        stats["engine"] = engine
        let data = try JSONSerialization.data(withJSONObject: stats)
        #expect(try JSONDecoder().decode(KfrRdSessionStats.self, from: data).engine == engine)
    }

    @Test func settingsSearchIndexMatchesTabsAndBreadcrumbs() {
        #expect(SettingsSearchIndex.search("").isEmpty)
        #expect(SettingsSearchIndex.search("   ").isEmpty)

        let passwordHits = SettingsSearchIndex.search("密码")
        #expect(passwordHits.contains { $0.tab == .security && $0.breadcrumb == "安全 › 密码" })

        let bitrateHits = SettingsSearchIndex.search("码率")
        #expect(bitrateHits.contains { $0.tab == .stream && $0.breadcrumb == "串流 › 画面" })

        let onboardingHits = SettingsSearchIndex.search("引导")
        #expect(onboardingHits.contains { $0.tab == .general && $0.breadcrumb == "常规 › 被控" })

        #expect(SettingsSearchIndex.search("不存在的设置项xyz").isEmpty)
    }

    @Test func launchctlPrintParserDistinguishesRunningAndStoppedStates() {
        let runningOutput = """
        system/com.iskenkenya.kfremote.service = {
            active count = 1
            state = running
            pid = 1234
        }
        """
        let stoppedOutput = """
        system/com.iskenkenya.kfremote.service = {
            active count = 0
            state = not running
        }
        """
        #expect(MacSystemServiceHost.parseLaunchctlPrintRunning(runningOutput))
        #expect(!MacSystemServiceHost.parseLaunchctlPrintRunning(stoppedOutput))
        #expect(!MacSystemServiceHost.parseLaunchctlPrintRunning(""))
    }

    @Test func binaryDriftDetectionComparesSizeAndSha256() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("kfr-drift-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }

        let bundled = dir.appendingPathComponent("bundled")
        let installed = dir.appendingPathComponent("installed")
        try Data("same-binary-payload-v1".utf8).write(to: bundled)

        // 目标文件缺失视为存在漂移。
        #expect(MacSystemServiceHost.detectBinaryDrift(bundledPath: bundled.path, installedPath: installed.path))

        // 内容完全一致无漂移。
        try Data("same-binary-payload-v1".utf8).write(to: installed)
        #expect(!MacSystemServiceHost.detectBinaryDrift(bundledPath: bundled.path, installedPath: installed.path))

        // 等长但内容不同应检出漂移。
        try Data("same-binary-payload-v2".utf8).write(to: installed)
        #expect(MacSystemServiceHost.detectBinaryDrift(bundledPath: bundled.path, installedPath: installed.path))

        // 体积不同应检出漂移。
        try Data("short".utf8).write(to: installed)
        #expect(MacSystemServiceHost.detectBinaryDrift(bundledPath: bundled.path, installedPath: installed.path))
    }

    @Test func streamDisconnectConfirmationAndDropHintLogic() {
        #expect(StreamSessionView.disconnectConfirmationReason(hasActiveFileTransfers: false, hasOpenTerminal: false) == nil)
        #expect(StreamSessionView.disconnectConfirmationReason(hasActiveFileTransfers: true, hasOpenTerminal: false)?.contains("文件传输") == true)
        #expect(StreamSessionView.disconnectConfirmationReason(hasActiveFileTransfers: false, hasOpenTerminal: true)?.contains("终端") == true)
        #expect(StreamSessionView.disconnectConfirmationReason(hasActiveFileTransfers: true, hasOpenTerminal: true)?.contains("文件传输") == true)

        var tracker = StreamDropHintTracker()
        let t0 = ContinuousClock.now
        tracker.record(coalescedDrops: 1, now: t0)
        #expect(!tracker.isVisible)
        tracker.record(coalescedDrops: 2, now: t0.advanced(by: .seconds(1)))
        #expect(!tracker.isVisible)
        tracker.record(coalescedDrops: 1, now: t0.advanced(by: .seconds(2)))
        #expect(tracker.isVisible)

        tracker.markBitrateLowered(now: t0.advanced(by: .seconds(3)))
        #expect(!tracker.isVisible)
        // 冷却期内不再触发。
        tracker.record(coalescedDrops: 10, now: t0.advanced(by: .seconds(5)))
        #expect(!tracker.isVisible)
        // 冷却期后突增丢帧 > 3 立即触发。
        tracker.record(coalescedDrops: 5, now: t0.advanced(by: .seconds(20)))
        #expect(tracker.isVisible)
        // 忽略后本次会话不再提示。
        tracker.dismiss()
        #expect(!tracker.isVisible)
        tracker.record(coalescedDrops: 9, now: t0.advanced(by: .seconds(40)))
        #expect(!tracker.isVisible)

        #expect(StreamDropHintTracker.suggestedLowerBitrateMbps(currentKbps: 120_000, targetMbps: nil) == 50)
        #expect(StreamDropHintTracker.suggestedLowerBitrateMbps(currentKbps: 60_000, targetMbps: nil) == 25)
        #expect(StreamDropHintTracker.suggestedLowerBitrateMbps(currentKbps: 20_000, targetMbps: nil) == 10)
    }

    @Test func sleepPreventionTitlesAndSearchIndexMatch() {
        #expect(SleepPreventionMode.off.title == "关闭")
        #expect(SleepPreventionMode.always.title == "始终保持唤醒")
        #expect(SleepPreventionMode.acPowerOnly.title == "仅接通电源时唤醒")

        let hits = SettingsSearchIndex.search("休眠")
        #expect(hits.contains { $0.id == "general.sleep" && $0.tab == .general })
    }

    @Test @MainActor func wakeOnLanMacValidationAndPersistence() throws {
        #expect(WakeOnLanAddress.normalize("aa:bb:cc:dd:ee:ff") == "AA:BB:CC:DD:EE:FF")
        #expect(WakeOnLanAddress.normalize("01-23-45-67-89-ab") == "01:23:45:67:89:AB")
        #expect(WakeOnLanAddress.normalize("0123.4567.89ab") == "01:23:45:67:89:AB")
        #expect(WakeOnLanAddress.normalize("  aabbccddeeff  ") == "AA:BB:CC:DD:EE:FF")
        #expect(!WakeOnLanAddress.isValid(""))
        #expect(!WakeOnLanAddress.isValid("bad-mac"))
        #expect(!WakeOnLanAddress.isValid("AA:BB:CC:DD:EE"))
        #expect(!WakeOnLanAddress.isValid("AA:BB:CC:DD:EE:GG"))

        let suite = "KenFutRemote.WakeOnLan.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let store = AppStore(defaults: defaults)
        #expect(!store.setWakeOnLanMac("not-a-mac", for: "peer-1"))
        #expect(store.wakeOnLanMac(for: "peer-1") == nil)

        #expect(store.setWakeOnLanMac("aa-bb-cc-dd-ee-ff", for: "peer-1"))
        #expect(store.wakeOnLanMac(for: "peer-1") == "AA:BB:CC:DD:EE:FF")
        #expect(AppStore(defaults: defaults).wakeOnLanMac(for: "peer-1") == "AA:BB:CC:DD:EE:FF")

        #expect(store.setWakeOnLanMac("   ", for: "peer-1"))
        #expect(store.wakeOnLanMac(for: "peer-1") == nil)
        #expect(AppStore(defaults: defaults).wakeOnLanMac(for: "peer-1") == nil)
    }

    @Test func gamepadBitmaskTriggersSticksAndActiveMask() {
        #expect(GamepadInputState.buttonFlags() == 0)
        #expect(GamepadInputState.buttonFlags(a: true) == MoonlightGamepadFlags.a)
        #expect(GamepadInputState.buttonFlags(b: true) == MoonlightGamepadFlags.b)
        #expect(GamepadInputState.buttonFlags(x: true) == MoonlightGamepadFlags.x)
        #expect(GamepadInputState.buttonFlags(y: true) == MoonlightGamepadFlags.y)
        #expect(GamepadInputState.buttonFlags(up: true, right: true, leftShoulder: true, start: true, leftThumbstick: true)
                == (MoonlightGamepadFlags.up | MoonlightGamepadFlags.right | MoonlightGamepadFlags.leftShoulder
                    | MoonlightGamepadFlags.play | MoonlightGamepadFlags.leftStickClick))
        #expect(GamepadInputState.buttonFlags(down: true, left: true, rightShoulder: true, back: true, rightThumbstick: true, home: true)
                == (MoonlightGamepadFlags.down | MoonlightGamepadFlags.left | MoonlightGamepadFlags.rightShoulder
                    | MoonlightGamepadFlags.back | MoonlightGamepadFlags.rightStickClick | MoonlightGamepadFlags.special))

        #expect(GamepadInputState.encodeTrigger(-0.5) == 0)
        #expect(GamepadInputState.encodeTrigger(0.0) == 0)
        #expect(GamepadInputState.encodeTrigger(0.5) == 128)
        #expect(GamepadInputState.encodeTrigger(1.0) == 255)
        #expect(GamepadInputState.encodeTrigger(2.0) == 255)

        #expect(GamepadInputState.encodeStickAxis(-2.0) == Int16.min)
        #expect(GamepadInputState.encodeStickAxis(-1.0) == Int16.min)
        #expect(GamepadInputState.encodeStickAxis(0.0) == 0)
        #expect(GamepadInputState.encodeStickAxis(1.0) == Int16.max)
        #expect(GamepadInputState.encodeStickAxis(2.0) == Int16.max)

        #expect(GamepadInputState.activeMask(for: []) == 0)
        #expect(GamepadInputState.activeMask(for: [0]) == 0x0001)
        #expect(GamepadInputState.activeMask(for: [0, 2]) == 0x0005)
    }
}
