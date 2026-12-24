import AppKit
import CoreVideo
import Foundation
import os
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

    @Test func appUpdateCheckerComparesSemVerAndPreReleases() {
        #expect(AppUpdateChecker.compareSemVer("0.1.0", "0.2.0") == .orderedAscending)
        #expect(AppUpdateChecker.compareSemVer("v1.2.3", "1.2.3") == .orderedSame)
        #expect(AppUpdateChecker.compareSemVer("V1.10.0", "v1.2.9") == .orderedDescending)
        #expect(AppUpdateChecker.compareSemVer("1.2", "1.2.0") == .orderedSame)
        #expect(AppUpdateChecker.compareSemVer("1.2.3+build.1", "1.2.3+build.99") == .orderedSame)

        // SemVer 2.0.0 预发布优先级：正式版 > rc > beta.10 > beta.2 > alpha > 纯数字预发布。
        #expect(AppUpdateChecker.compareSemVer("1.2.0-rc.1", "1.2.0") == .orderedAscending)
        #expect(AppUpdateChecker.compareSemVer("1.2.0", "1.2.0-rc.1") == .orderedDescending)
        #expect(AppUpdateChecker.compareSemVer("1.2.0-alpha", "1.2.0-beta") == .orderedAscending)
        #expect(AppUpdateChecker.compareSemVer("1.2.0-beta.2", "1.2.0-beta.10") == .orderedAscending)
        #expect(AppUpdateChecker.compareSemVer("1.0.0-1", "1.0.0-alpha") == .orderedAscending)
        #expect(AppUpdateChecker.compareSemVer("1.0.0-alpha", "1.0.0-alpha.1") == .orderedAscending)
    }

    @Test @MainActor func appUpdateCheckerParsesReleaseAndThrottlesAutoCheck() async throws {
        let suite = "KenFutRemote.UpdateChecker.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let releaseJSON = Data("""
        {
          "tag_name": "v1.4.0",
          "name": "KenFutRemote 1.4.0",
          "body": "新增原生虚拟显示器与网络体检。",
          "html_url": "https://github.com/IsKenKenYa/KenFutRemote/releases/tag/v1.4.0",
          "assets": [
            {
              "name": "KenFutRemote-1.4.0-x86_64.dmg",
              "browser_download_url": "https://github.com/IsKenKenYa/KenFutRemote/releases/download/v1.4.0/KenFutRemote-1.4.0-x86_64.dmg"
            },
            {
              "name": "KenFutRemote-1.4.0-arm64.dmg",
              "browser_download_url": "https://github.com/IsKenKenYa/KenFutRemote/releases/download/v1.4.0/KenFutRemote-1.4.0-arm64.dmg"
            }
          ]
        }
        """.utf8)

        let parsedArm = try #require(AppUpdateChecker.parseRelease(from: releaseJSON, preferredArch: "arm64"))
        #expect(parsedArm.version == "v1.4.0")
        #expect(parsedArm.isDmgAsset)
        #expect(parsedArm.downloadURL.lastPathComponent == "KenFutRemote-1.4.0-arm64.dmg")
        #expect(parsedArm.releaseNotes == "新增原生虚拟显示器与网络体检。")

        // 无 .dmg 附件时回退到 Release 页面。
        let noDmgJSON = Data("""
        {
          "tag_name": "v1.4.0",
          "html_url": "https://github.com/IsKenKenYa/KenFutRemote/releases/tag/v1.4.0",
          "assets": []
        }
        """.utf8)
        let parsedPage = try #require(AppUpdateChecker.parseRelease(from: noDmgJSON))
        #expect(!parsedPage.isDmgAsset)
        #expect(parsedPage.downloadURL == parsedPage.releasePageURL)

        // 拒绝非 HTTPS 下载链接。
        let insecureJSON = Data(#"{"tag_name":"v1.4.0","html_url":"http://example.test/release"}"#.utf8)
        #expect(AppUpdateChecker.parseRelease(from: insecureJSON) == nil)

        let requestCount = OSAllocatedUnfairLock(initialState: 0)
        let checker = AppUpdateChecker(currentVersion: "0.1.0", defaults: defaults) { request in
            requestCount.withLock { $0 += 1 }
            #expect(request.value(forHTTPHeaderField: "Accept") == "application/vnd.github+json")
            #expect(request.timeoutInterval == 8)
            let response = HTTPURLResponse(
                url: AppUpdateChecker.latestReleaseEndpoint,
                statusCode: 200,
                httpVersion: nil,
                headerFields: nil
            )!
            return (releaseJSON, response)
        }

        let t0 = Date(timeIntervalSince1970: 1_700_000_000)
        #expect(checker.shouldAutoCheck(now: t0))
        await checker.checkIfDue(now: t0)
        #expect(requestCount.withLock { $0 } == 1)
        #expect(checker.availableUpdate?.version == "v1.4.0")
        #expect(defaults.double(forKey: AppUpdateChecker.lastUpdateCheckAtKey) == t0.timeIntervalSince1970)

        // 24 小时内不再重复自动检查。
        let within24h = t0.addingTimeInterval(60 * 60 * 12)
        #expect(!checker.shouldAutoCheck(now: within24h))
        await checker.checkIfDue(now: within24h)
        #expect(requestCount.withLock { $0 } == 1)

        // 满 24 小时后再次自动检查。
        let after24h = t0.addingTimeInterval(60 * 60 * 24)
        #expect(checker.shouldAutoCheck(now: after24h))
        await checker.checkIfDue(now: after24h)
        #expect(requestCount.withLock { $0 } == 2)
    }

    @Test @MainActor func virtualDisplayPresetsAndUnavailableGuard() async throws {
        #expect(VirtualDisplayPreset.allCases.count == 4)

        #expect(VirtualDisplayPreset.hd1080.pixelWidth == 1920)
        #expect(VirtualDisplayPreset.hd1080.pixelHeight == 1080)
        #expect(!VirtualDisplayPreset.hd1080.isHiDPI)
        #expect(VirtualDisplayPreset.hd1080.scaleFactor == 1)
        #expect(VirtualDisplayPreset.hd1080.modeWidth == 1920)
        #expect(VirtualDisplayPreset.hd1080.modeHeight == 1080)
        #expect(VirtualDisplayPreset.hd1080.hiDPIFlag == 0)

        #expect(VirtualDisplayPreset.qhd1440Retina.pixelWidth == 2560)
        #expect(VirtualDisplayPreset.qhd1440Retina.pixelHeight == 1440)
        #expect(VirtualDisplayPreset.qhd1440Retina.isHiDPI)
        #expect(VirtualDisplayPreset.qhd1440Retina.scaleFactor == 2)
        #expect(VirtualDisplayPreset.qhd1440Retina.modeWidth == 1280)
        #expect(VirtualDisplayPreset.qhd1440Retina.modeHeight == 720)
        #expect(VirtualDisplayPreset.qhd1440Retina.hiDPIFlag == 1)

        #expect(VirtualDisplayPreset.wqxga1600Retina.modeWidth == 1280)
        #expect(VirtualDisplayPreset.wqxga1600Retina.modeHeight == 800)
        #expect(VirtualDisplayPreset.wqxga1600Retina.isHiDPI)

        #expect(VirtualDisplayPreset.uhd4kRetina.pixelWidth == 3840)
        #expect(VirtualDisplayPreset.uhd4kRetina.pixelHeight == 2160)
        #expect(VirtualDisplayPreset.uhd4kRetina.modeWidth == 1920)
        #expect(VirtualDisplayPreset.uhd4kRetina.modeHeight == 1080)
        #expect(VirtualDisplayPreset.uhd4kRetina.isHiDPI)

        // Retina 面板与标准面板毫米尺寸均应合理为正值。
        for preset in VirtualDisplayPreset.allCases {
            #expect(preset.sizeInMillimeters.width > 200)
            #expect(preset.sizeInMillimeters.height > 120)
        }

        // Retina -> 1x 禁止原地切换，其余方向允许原地 apply。
        #expect(!VirtualDisplayPreset.canResizeInPlace(from: .qhd1440Retina, to: .hd1080))
        #expect(VirtualDisplayPreset.canResizeInPlace(from: .hd1080, to: .qhd1440Retina))
        #expect(VirtualDisplayPreset.canResizeInPlace(from: .qhd1440Retina, to: .uhd4kRetina))

        // 运行时缺少 CGVirtualDisplay 类时安全失败并持久化所选预设。
        let suite = "KenFutRemote.VirtualDisplay.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let controller = MacVirtualDisplayController(defaults: defaults, availabilityProbe: { false })
        #expect(!controller.isAvailable)
        let ok = await controller.createOrResize(preset: .uhd4kRetina)
        #expect(!ok)
        #expect(!controller.isActive)
        #expect(controller.activeDisplayID == nil)
        #expect(controller.lastError != nil)
        #expect(MacVirtualDisplayController(defaults: defaults).preferredPreset == .uhd4kRetina)
    }

    @Test func networkDiagnosisReportDecodingAndWsRelayRouteLabel() throws {
        let fullPayload = Data("""
        {
          "checked_at_unix_ms": 1700000000000,
          "api": { "configured": true, "reachable": true, "rtt_ms": 24, "detail": "https://api.example.test" },
          "stun": { "configured": true, "reachable": true, "rtt_ms": 18, "reflexive_addr": "1.2.3.4:54321", "detail": "" },
          "udp_relay": { "configured": true, "reachable": true, "detail": "1.2.3.4:21118" },
          "ws_relay": { "configured": true, "reachable": true, "rtt_ms": 26, "detail": "wss://relay.example.test/api/v1/relay/ws" },
          "direct_paths": { "usb_wired": 0, "lan_v4": 1, "tailscale_vip": 0, "global_ipv6": 1 },
          "host_ready": { "easytier_available": true, "easytier_running": true, "apollo_available": false, "apollo_running": false },
          "summary": "直连与 HTTPS 隧道中继均正常"
        }
        """.utf8)

        let report = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: fullPayload)
        #expect(report.checkedAtUnixMs == 1_700_000_000_000)
        #expect(report.api.configured && report.api.reachable && report.api.rttMs == 24)
        #expect(report.api.detail == "https://api.example.test")
        #expect(report.stun.reflexiveAddr == "1.2.3.4:54321")
        #expect(report.stun.rttMs == 18)
        #expect(report.udpRelay.reachable && report.udpRelay.rttMs == nil)
        #expect(report.wsRelay.reachable && report.wsRelay.rttMs == 26)
        #expect(report.directPaths.usbWired == 0 && report.directPaths.lanV4 == 1 && report.directPaths.globalIpv6 == 1)
        #expect(report.hostReady.easytierAvailable && report.hostReady.easytierRunning && !report.hostReady.apolloAvailable)
        #expect(report.summary == "直连与 HTTPS 隧道中继均正常")

        // 兼容旧版桥接返回空对象或缺失/浮点字段。
        let minimal = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: Data("{}".utf8))
        #expect(minimal.checkedAtUnixMs == 0)
        #expect(!minimal.api.configured && !minimal.api.reachable)
        #expect(minimal.directPaths == .empty)
        #expect(minimal.hostReady == .empty)
        #expect(minimal.summary.isEmpty)

        let partial = try JSONDecoder().decode(
            NetworkDiagnosisReport.self,
            from: Data(#"{"stun":{"configured":true,"reachable":true,"rtt_ms":18.6,"reflexive_addr":"  "}}"#.utf8)
        )
        #expect(partial.stun.rttMs == 19)
        #expect(partial.stun.reflexiveAddr == nil)

        // ws_relay 路由标签映射。
        #expect(StreamTransportMode.routeLabel(transportTier: "ws_relay", routeTag: nil) == "HTTPS 隧道中继")
        #expect(StreamTransportMode.routeLabel(transportTier: nil, routeTag: "ws_relay") == "HTTPS 隧道中继")
        #expect(StreamTransportMode.routeLabel(transportTier: "WS_RELAY", routeTag: "relay") == "HTTPS 隧道中继")
        #expect(StreamTransportMode.routeLabel(transportTier: "ws-relay", routeTag: nil) == "HTTPS 隧道中继")
    }

    @Test func menuBarQuickConnectSortsFavoritesAndOnlineAndCapsAtSix() {
        let devices = [
            DeviceItem(id: "local-this-mac", displayName: "This Mac", platform: .macos, isOnline: true, route: .l1DirectUdp, favorite: true),
            DeviceItem(id: "off-normal", displayName: "Offline PC", platform: .windows, isOnline: false, route: .l1DirectUdp, favorite: false),
            DeviceItem(id: "off-fav", displayName: "★ NAS", platform: .linux, isOnline: false, route: .l1DirectUdp, favorite: true),
            DeviceItem(id: "on-b", displayName: "Bravo", platform: .windows, isOnline: true, route: .l1DirectUdp, favorite: false),
            DeviceItem(id: "on-fav-2", displayName: "★ Studio", platform: .macos, isOnline: true, route: .l1DirectUdp, favorite: true),
            DeviceItem(id: "on-fav-1", displayName: "★ Desk", platform: .windows, isOnline: true, route: .l1DirectUdp, favorite: true),
            DeviceItem(id: "on-a", displayName: "Alpha", platform: .windows, isOnline: true, route: .l1DirectUdp, favorite: false),
            DeviceItem(id: "on-c", displayName: "Charlie", platform: .linux, isOnline: true, route: .l1DirectUdp, favorite: false),
            DeviceItem(id: "on-d", displayName: "Delta", platform: .windows, isOnline: true, route: .l1DirectUdp, favorite: false),
        ]

        let result = AppStore.quickConnectDevices(from: devices)
        #expect(result.count == 6)
        #expect(result.map(\.id) == ["on-fav-1", "on-fav-2", "on-a", "on-b", "on-c", "on-d"])

        // 仅当在线设备不足 6 台时才补充收藏离线设备，普通离线设备永不出现。
        let fewer = [devices[1], devices[2], devices[3], devices[5]]
        #expect(AppStore.quickConnectDevices(from: fewer).map(\.id) == ["on-fav-1", "on-b", "off-fav"])

        // 新增设置项可被搜索索引命中。
        #expect(SettingsSearchIndex.search("虚拟显示器").contains { $0.id == "stream.virtualDisplay" && $0.tab == .stream })
        #expect(SettingsSearchIndex.search("体检").contains { $0.id == "diagnostics.networkDoctor" && $0.tab == .diagnostics })
        #expect(SettingsSearchIndex.search("更新").contains { $0.id == "about.update" && $0.tab == .about })
    }

    @Test func sessionCapabilitiesDecodeMoonlightRustDeskAndLegacyPayloads() throws {
        let moonlightJSON = Data("""
        {
          "engine": "apollo_moonlight",
          "fps": 144,
          "rx_fps": 142,
          "decode_fps": 140,
          "last_frame_age_ms": 14,
          "last_peer_activity_age_ms": 12,
          "rtt_ms": 5.5,
          "route_tag": "lan",
          "codec": "HEVC",
          "width": 2560,
          "height": 1440,
          "bitrate_kbps": 80000,
          "capabilities": {
            "live_fps_switch": false,
            "live_display_switch": false,
            "live_privacy_mode": false,
            "live_bitrate_switch": false,
            "live_transport_switch": false,
            "clipboard": false,
            "sas": false,
            "gamepad": true
          }
        }
        """.utf8)
        let moonlight = try JSONDecoder().decode(KfrRdSessionStats.self, from: moonlightJSON)
        #expect(moonlight.capabilities == .moonlightDefault)
        #expect(!moonlight.capabilities.liveFpsSwitch)
        #expect(!moonlight.capabilities.liveDisplaySwitch)
        #expect(!moonlight.capabilities.livePrivacyMode)
        #expect(!moonlight.capabilities.liveBitrateSwitch)
        #expect(!moonlight.capabilities.liveTransportSwitch)
        #expect(!moonlight.capabilities.clipboard)
        #expect(!moonlight.capabilities.sas)
        #expect(moonlight.capabilities.gamepad)
        #expect(moonlight.rxFps == 142)
        #expect(moonlight.decodeFps == 140)
        #expect(moonlight.lastFrameAgeMs == 14)
        #expect(moonlight.lastPeerActivityAgeMs == 12)

        let rustdeskJSON = Data("""
        {
          "type": "quality",
          "session_handle": 42,
          "engine": "rustdesk",
          "fps": 60,
          "rx_fps": 59.6,
          "decode_fps": 58.6,
          "last_frame_age_ms": 22.4,
          "rtt_ms": 11,
          "route_tag": "direct",
          "codec": "H264",
          "width": 1920,
          "height": 1080,
          "bitrate_kbps": 12000,
          "capabilities": {
            "live_fps_switch": true,
            "live_display_switch": true,
            "live_privacy_mode": true,
            "live_bitrate_switch": true,
            "live_transport_switch": true,
            "clipboard": true,
            "sas": true,
            "gamepad": false
          }
        }
        """.utf8)
        let event = try JSONDecoder().decode(KfrRdEvent.self, from: rustdeskJSON)
        guard case .quality(let rustdesk) = event.payload else {
            Issue.record("Expected quality event payload")
            return
        }
        #expect(rustdesk.capabilities == .rustdeskDefault)
        #expect(rustdesk.capabilities.liveFpsSwitch)
        #expect(rustdesk.capabilities.liveDisplaySwitch)
        #expect(rustdesk.capabilities.livePrivacyMode)
        #expect(rustdesk.capabilities.liveBitrateSwitch)
        #expect(rustdesk.capabilities.liveTransportSwitch)
        #expect(rustdesk.capabilities.clipboard)
        #expect(rustdesk.capabilities.sas)
        #expect(!rustdesk.capabilities.gamepad)
        #expect(rustdesk.rxFps == 60)
        #expect(rustdesk.decodeFps == 59)
        #expect(rustdesk.lastFrameAgeMs == 22)

        // 旧桥接缺失 capabilities / rx_fps / decode_fps / last_frame_age_ms 时应回落到标准 RustDesk 能力。
        let legacyJSON = Data("""
        {
          "fps": 60,
          "rtt_ms": 9,
          "route_tag": "direct",
          "codec": "H264",
          "width": 1920,
          "height": 1080,
          "bitrate_kbps": 5000
        }
        """.utf8)
        let legacy = try JSONDecoder().decode(KfrRdSessionStats.self, from: legacyJSON)
        #expect(legacy.capabilities == .rustdeskDefault)
        #expect(legacy.capabilities.liveTransportSwitch)
        #expect(legacy.rxFps == nil)
        #expect(legacy.decodeFps == nil)
        #expect(legacy.lastFrameAgeMs == nil)
        #expect(legacy.lastPeerActivityAgeMs == nil)

        // 部分字段对象按缺省规则补齐。
        let partialCapsJSON = Data("""
        {
          "fps": 60,
          "rtt_ms": 9,
          "route_tag": "direct",
          "codec": "H264",
          "width": 1920,
          "height": 1080,
          "bitrate_kbps": 5000,
          "capabilities": { "live_privacy_mode": false }
        }
        """.utf8)
        let partialCaps = try JSONDecoder().decode(KfrRdSessionStats.self, from: partialCapsJSON)
        #expect(!partialCaps.capabilities.livePrivacyMode)
        #expect(partialCaps.capabilities.liveFpsSwitch)
        #expect(partialCaps.capabilities.liveTransportSwitch)
        #expect(!partialCaps.capabilities.gamepad)
    }

    @Test func streamLivenessGuardFiveSecondStaleAndRecovery() {
        var guardState = StreamLivenessGuard()
        let tStart = ContinuousClock.now

        // 收到首帧前不触发超时保护。
        let beforeFirstFrame = guardState.evaluate(now: tStart.advanced(by: .seconds(10)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(beforeFirstFrame == .unchanged)
        #expect(!guardState.isStale)

        // 收到首帧后正常 1s 节拍检查：<= 5.0 秒不触发，> 5.0 秒（无新帧且无对端活性）触发。
        let t0 = tStart.advanced(by: .seconds(10))
        let firstRecovered = guardState.recordFrame(at: t0)
        #expect(!firstRecovered)
        for sec in 1...5 {
            let tick = guardState.evaluate(now: t0.advanced(by: .seconds(sec)), isConnected: true, isReconnecting: false, isWindowVisible: true)
            #expect(tick == .unchanged)
            #expect(!guardState.isStale)
        }
        // 陈旧的 ageMs (>5000ms) 不得伪造活跃状态。
        let ignoredStaleAge = guardState.recordPeerActivity(at: t0.advanced(by: .milliseconds(5050)), ageMs: 5200)
        #expect(!ignoredStaleAge)

        let afterBoundary = guardState.evaluate(now: t0.advanced(by: .milliseconds(5100)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(afterBoundary == .becameStale)
        #expect(guardState.isStale)
        // 已处于 stale 时重复评估不重复发送 becameStale。
        let repeatedStale = guardState.evaluate(now: t0.advanced(by: .seconds(6)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(repeatedStale == .unchanged)

        // 下一帧到达立即恢复。
        let tFrame = t0.advanced(by: .seconds(7))
        let frameRecovered = guardState.recordFrame(at: tFrame)
        #expect(frameRecovered)
        #expect(!guardState.isStale)
        let afterRecovery = guardState.evaluate(now: tFrame.advanced(by: .seconds(2)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(afterRecovery == .unchanged)

        // 窗口最小化或被遮挡期间持续刷新基准时间，恢复可见后重新计满 5 秒。
        let tMinEnd = tFrame.advanced(by: .seconds(60))
        let whileMinimized = guardState.evaluate(now: tMinEnd, isConnected: true, isReconnecting: false, isWindowVisible: false)
        #expect(whileMinimized == .unchanged)
        #expect(!guardState.isStale)
        for sec in 1...4 {
            let visibleTick = guardState.evaluate(now: tMinEnd.advanced(by: .seconds(sec)), isConnected: true, isReconnecting: false, isWindowVisible: true)
            #expect(visibleTick == .unchanged)
        }
        let staleAfterDeminiaturize = guardState.evaluate(now: tMinEnd.advanced(by: .milliseconds(5100)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(staleAfterDeminiaturize == .becameStale)

        // 对端控制/遥测响应到达同样立即恢复输入。
        let tPeerReply = tMinEnd.advanced(by: .seconds(6))
        let peerRecovered = guardState.recordPeerActivity(at: tPeerReply, ageMs: 120)
        #expect(peerRecovered)
        #expect(!guardState.isStale)

        // 系统唤醒 / 取消最小化应重置计时并立即解除瞬时卡顿态。
        for sec in 7...11 {
            _ = guardState.evaluate(now: tMinEnd.advanced(by: .seconds(sec)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        }
        #expect(guardState.isStale)
        let tWake = tMinEnd.advanced(by: .seconds(20))
        let wakeRecovered = guardState.handleWake(at: tWake)
        #expect(wakeRecovered)
        #expect(!guardState.isStale)
        let afterWake = guardState.evaluate(now: tWake.advanced(by: .seconds(2)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(afterWake == .unchanged)

        // 重连或断开立即清除卡顿态。
        for sec in 3...6 {
            _ = guardState.evaluate(now: tWake.advanced(by: .seconds(sec)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        }
        #expect(guardState.isStale)
        let duringReconnect = guardState.evaluate(now: tWake.advanced(by: .seconds(7)), isConnected: true, isReconnecting: true, isWindowVisible: true)
        #expect(duringReconnect == .recovered)
        #expect(!guardState.isStale)
    }

    @Test func streamLivenessGuardStaticDesktopAndTimerStallProtection() {
        var guardState = StreamLivenessGuard()
        let t0 = ContinuousClock.now
        _ = guardState.recordFrame(at: t0)

        // 静态桌面：超过 10 秒没有新视频帧，但对端质量/RTT/心跳活性持续刷新，绝不暂停键鼠输入。
        for sec in 1...10 {
            let now = t0.advanced(by: .seconds(sec))
            if sec % 2 == 0 {
                let recovered = guardState.recordPeerActivity(at: now, ageMs: 200)
                #expect(!recovered)
            }
            let transition = guardState.evaluate(now: now, isConnected: true, isReconnecting: false, isWindowVisible: true)
            #expect(transition == .unchanged)
            #expect(!guardState.isStale)
        }

        // 随后对端失联：无视频帧且无对端活性（即使上报越来越旧的 ageMs 也不得延长超时窗口），满 5 秒后进入 stale。
        // 最近一次真实对端活性在 t0 + 10s - 0.2s = t0 + 9.8s，因此在 t0 + 14.9s（间隔 5.1s）应触发。
        let t12 = t0.advanced(by: .seconds(12))
        _ = guardState.recordPeerActivity(at: t12, ageMs: 2200) // 反推真实时刻仍为 t0 + 9.8s
        #expect(guardState.evaluate(now: t12, isConnected: true, isReconnecting: false, isWindowVisible: true) == .unchanged)
        let t14 = t0.advanced(by: .seconds(14))
        _ = guardState.recordPeerActivity(at: t14, ageMs: 4200) // 反推真实时刻仍为 t0 + 9.8s
        #expect(guardState.evaluate(now: t14, isConnected: true, isReconnecting: false, isWindowVisible: true) == .unchanged)
        let t15 = t0.advanced(by: .seconds(15))
        let becameStale = guardState.evaluate(now: t15, isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(becameStale == .becameStale)
        #expect(guardState.isStale)

        // 对端下一条实时遥测/控制事件到达后立即恢复。
        let peerReplyRecovered = guardState.recordPeerActivity(at: t15.advanced(by: .seconds(1)))
        #expect(peerReplyRecovered)
        #expect(!guardState.isStale)

        // 本地休眠或调度卡顿（>3 秒定时跳变）：重置计时器，不立即误报 stale。
        let tBeforeStall = t15.advanced(by: .seconds(2))
        #expect(guardState.evaluate(now: tBeforeStall, isConnected: true, isReconnecting: false, isWindowVisible: true) == .unchanged)
        let tAfterStall = tBeforeStall.advanced(by: .seconds(8)) // 跳变 8s > 3s
        let stallTick = guardState.evaluate(now: tAfterStall, isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(stallTick == .unchanged)
        #expect(!guardState.isStale)
        // 跳变重置后满 5 秒仍无任何帧与对端活性时才进入 stale。
        for sec in 1...4 {
            let tick = guardState.evaluate(now: tAfterStall.advanced(by: .seconds(sec)), isConnected: true, isReconnecting: false, isWindowVisible: true)
            #expect(tick == .unchanged)
        }
        let staleAfterStall = guardState.evaluate(now: tAfterStall.advanced(by: .milliseconds(5100)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(staleAfterStall == .becameStale)
    }

    @Test @MainActor func streamInputRouterPausesReleasesHeldKeysAndRestoresOnStaleFrame() {
        var sent: [StreamInputEvent] = []
        let router = StreamInputRouter(isViewOnly: false, mayControl: true)
        router.attach(supportsReleaseAll: true) { sent.append($0) }
        router.grantInput(true)
        #expect(router.acceptsInput)

        router.send(.key(0x001D, true, 0x02)) // Left Ctrl pressed
        #expect(sent == [.key(0x001D, true, 0x02)])

        // 进入 5 秒无帧保护：必须先发 releaseAll 释放按住的修饰键，再禁用输入。
        router.setStaleFramePaused(true)
        #expect(!router.acceptsInput)
        #expect(sent.last == .releaseAll)

        // 暂停期间的新输入被拦截。
        router.send(.key(0x001E, true, 0))
        #expect(sent.count == 2)

        // 新帧恢复后立即可重新输入。
        router.setStaleFramePaused(false)
        #expect(router.acceptsInput)
        router.send(.key(0x001E, true, 0))
        #expect(sent.last == .key(0x001E, true, 0))
    }

    @Test func networkDiagnosisReportDecodesProbeDepthAndRttMs() throws {
        let payload = Data("""
        {
          "checked_at_unix_ms": 1700000123456,
          "api": { "configured": true, "reachable": true, "rtt_ms": 12, "probe_depth": "http", "detail": "https://api.example.test" },
          "stun": { "configured": true, "reachable": true, "rtt_ms": 15, "reflexive_addr": "1.2.3.4:40000", "detail": "stun.example.test" },
          "udp_relay": { "configured": true, "reachable": true, "rtt_ms": 18, "probe_depth": "handshake", "detail": "1.2.3.4:21118" },
          "ws_relay": { "configured": true, "reachable": true, "rtt_ms": 26, "probe_depth": "tls_websocket", "detail": "wss://relay.example.test/api/v1/relay/ws" },
          "direct_paths": { "usb_wired": 1, "lan_v4": 1, "tailscale_vip": 0, "global_ipv6": 0 },
          "host_ready": { "easytier_available": true, "easytier_running": true, "apollo_available": true, "apollo_running": true },
          "summary": "所有探测通过"
        }
        """.utf8)

        let report = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: payload)
        #expect(report.udpRelay.rttMs == 18)
        #expect(report.udpRelay.probeDepth == "handshake")
        #expect(report.udpRelay.statusLabel == "握手正常 · 18 ms")
        #expect(report.wsRelay.rttMs == 26)
        #expect(report.wsRelay.probeDepth == "tls_websocket")
        #expect(report.wsRelay.statusLabel == "握手正常 · 26 ms")
        #expect(report.api.statusLabel == "已连通 · 12 ms")

        let failedAndShallowPayload = Data("""
        {
          "udp_relay": { "configured": true, "reachable": false, "rtt_ms": null, "probe_depth": "handshake", "detail": "UDP 握手超时" },
          "ws_relay": { "configured": true, "reachable": true, "rtt_ms": 9, "probe_depth": "tcp_only", "detail": "仅 TCP 连通" },
          "api": { "configured": true, "reachable": true, "probe_depth": "dns_only", "detail": "仅解析域名" },
          "stun": { "configured": false, "reachable": false, "probe_depth": "  ", "detail": "" }
        }
        """.utf8)
        let failedReport = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: failedAndShallowPayload)
        #expect(failedReport.udpRelay.statusLabel == "握手失败")
        #expect(failedReport.udpRelay.detail == "UDP 握手超时")
        #expect(failedReport.wsRelay.statusLabel == "仅 TCP 连通 · 9 ms")
        #expect(failedReport.wsRelay.isShallowProbeOnly)
        #expect(failedReport.api.statusLabel == "仅域名解析")
        #expect(failedReport.api.isShallowProbeOnly)
        #expect(failedReport.stun.probeDepth == nil)
        #expect(failedReport.stun.statusLabel == "未配置")
    }

    @Test func metalWindowVisibilityPauseAndRenderTelemetryHelpers() throws {
        #expect(MetalStreamHostView.shouldPauseRendering(isMiniaturized: true, isVisible: true, occlusionState: .visible))
        #expect(MetalStreamHostView.shouldPauseRendering(isMiniaturized: false, isVisible: false, occlusionState: .visible))
        #expect(MetalStreamHostView.shouldPauseRendering(isMiniaturized: false, isVisible: true, occlusionState: []))
        #expect(!MetalStreamHostView.shouldPauseRendering(isMiniaturized: false, isVisible: true, occlusionState: .visible))

        let stats = MetalRenderStats(
            fps: 119.8,
            width: 1920,
            height: 1080,
            totalPresentedFrames: 120,
            decodeMs: 1.25,
            encodeMs: 0.35,
            gpuMs: 0.90,
            coalescedDrops: 0,
            pixelFormatLabel: "NV12"
        )
        #expect(stats.renderedFps == 119.8)
        #expect(abs(stats.renderMs - 2.50) < 0.0001)

        // 验证 StreamRenderController 的一次性下一帧唤醒回调仅触发一次并记录收帧时间戳。
        let controller = StreamRenderController()
        let wokeCount = OSAllocatedUnfairLock(initialState: 0)
        controller.armNextFrameWake { wokeCount.withLock { $0 += 1 } }

        var pixelBuffer: CVPixelBuffer?
        let status = CVPixelBufferCreate(
            kCFAllocatorDefault, 16, 16, kCVPixelFormatType_32BGRA, nil, &pixelBuffer
        )
        #expect(status == kCVReturnSuccess)
        let buffer = try #require(pixelBuffer)

        controller.submitPixelBuffer(buffer, decodeMs: 1.1)
        #expect(controller.lastFrameSubmittedAt != nil)
        #expect(wokeCount.withLock { $0 } == 1)

        // 后续帧不重复触发，确保 240 FPS 热路径无冗余唤醒。
        controller.submitPixelBuffer(buffer, decodeMs: 1.0)
        #expect(wokeCount.withLock { $0 } == 1)
    }

    @Test func streamLivenessGuardNeverTrustsCachedRttOnStaleLink() throws {
        func decodeStats(_ json: String) throws -> KfrRdSessionStats {
            try JSONDecoder().decode(KfrRdSessionStats.self, from: Data(json.utf8))
        }

        // 1. 旧桥接缺失 last_peer_activity_age_ms 时，仅有缓存 rtt_ms > 0（fps=0, bitrate=0）绝不能击穿 5 秒超时保护。
        var legacyGuard = StreamLivenessGuard()
        let t0 = ContinuousClock.now
        _ = legacyGuard.recordFrame(at: t0)
        let cachedRttOnly = try decodeStats("""
        {"fps":0,"rtt_ms":18,"route_tag":"direct","codec":"H265","width":1920,"height":1080,"bitrate_kbps":0}
        """)
        for sec in 1...5 {
            let now = t0.advanced(by: .seconds(sec))
            let recovered = legacyGuard.recordStats(cachedRttOnly, fromLiveQualityEvent: true, at: now)
            #expect(!recovered)
            let tick = legacyGuard.evaluate(now: now, isConnected: true, isReconnecting: false, isWindowVisible: true)
            #expect(tick == .unchanged)
        }
        let tStale = t0.advanced(by: .milliseconds(5100))
        let staleRttRecovered = legacyGuard.recordStats(cachedRttOnly, fromLiveQualityEvent: true, at: tStale)
        #expect(!staleRttRecovered)
        let staleTransition = legacyGuard.evaluate(now: tStale, isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(staleTransition == .becameStale)
        #expect(legacyGuard.isStale)

        // 2. 带有陈旧 last_frame_age_ms (>5000ms) 且有缓存 rtt_ms > 0 同样不得恢复。
        let staleFrameWithRtt = try decodeStats("""
        {"fps":0,"rtt_ms":18,"last_frame_age_ms":6400,"route_tag":"direct","codec":"H265","width":1920,"height":1080,"bitrate_kbps":0}
        """)
        let staleFrameRecovered = legacyGuard.recordStats(staleFrameWithRtt, fromLiveQualityEvent: true, at: tStale.advanced(by: .seconds(1)))
        #expect(!staleFrameRecovered)
        #expect(legacyGuard.isStale)

        // 3. 轮询快照（fromLiveQualityEvent == false）在缺少 age 字段时不得仅凭缓存 fps/bitrate 恢复。
        let legacyFlowing = try decodeStats("""
        {"fps":60,"rtt_ms":18,"route_tag":"direct","codec":"H265","width":1920,"height":1080,"bitrate_kbps":12000}
        """)
        let polledRecovered = legacyGuard.recordStats(legacyFlowing, fromLiveQualityEvent: false, at: tStale.advanced(by: .seconds(2)))
        #expect(!polledRecovered)
        #expect(legacyGuard.isStale)

        // 4. 实时事件（fromLiveQualityEvent == true）出现真实流流量（fps > 0 或 bitrate_kbps > 0）才允许旧桥接回退恢复。
        let liveFlowRecovered = legacyGuard.recordStats(legacyFlowing, fromLiveQualityEvent: true, at: tStale.advanced(by: .seconds(3)))
        #expect(liveFlowRecovered)
        #expect(!legacyGuard.isStale)

        // 5. 新桥接携带 last_peer_activity_age_ms 时严格按年龄反推：陈旧年龄不刷新，新鲜年龄立即恢复。
        var modernGuard = StreamLivenessGuard()
        _ = modernGuard.recordFrame(at: t0)
        let stalePeerAge = try decodeStats("""
        {"fps":0,"rtt_ms":12,"last_peer_activity_age_ms":5400,"route_tag":"lan","codec":"HEVC","width":2560,"height":1440,"bitrate_kbps":0}
        """)
        for sec in 1...5 {
            let now = t0.advanced(by: .seconds(sec))
            _ = modernGuard.recordStats(stalePeerAge, fromLiveQualityEvent: true, at: now)
            _ = modernGuard.evaluate(now: now, isConnected: true, isReconnecting: false, isWindowVisible: true)
        }
        let modernStale = modernGuard.evaluate(now: t0.advanced(by: .milliseconds(5100)), isConnected: true, isReconnecting: false, isWindowVisible: true)
        #expect(modernStale == .becameStale)
        #expect(modernGuard.isStale)

        let freshPeerAge = try decodeStats("""
        {"fps":0,"rtt_ms":12,"last_peer_activity_age_ms":180,"route_tag":"lan","codec":"HEVC","width":2560,"height":1440,"bitrate_kbps":0}
        """)
        let modernRecovered = modernGuard.recordStats(freshPeerAge, fromLiveQualityEvent: false, at: t0.advanced(by: .seconds(6)))
        #expect(modernRecovered)
        #expect(!modernGuard.isStale)
    }

    @Test func networkDiagnosisReportHonestWssProbeDepths() throws {
        let payload = Data("""
        {
          "api": { "configured": true, "reachable": true, "rtt_ms": 14, "probe_depth": "http_bootstrap", "detail": "https://api.example.test/api/v1/bootstrap" },
          "stun": { "configured": true, "reachable": true, "rtt_ms": 20, "probe_depth": "stun_binding", "detail": "stun.example.test" },
          "udp_relay": { "configured": true, "reachable": true, "rtt_ms": 17, "probe_depth": "handshake", "detail": "1.2.3.4:21118" },
          "ws_relay": { "configured": true, "reachable": true, "rtt_ms": 28, "probe_depth": "tls_websocket", "detail": "wss://relay.example.test/api/v1/relay/ws" }
        }
        """.utf8)
        let okReport = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: payload)
        #expect(okReport.wsRelay.statusLabel == "握手正常 · 28 ms")
        #expect(!okReport.wsRelay.isShallowProbeOnly)
        #expect(!okReport.wsRelay.isRejectedProbe)
        #expect(okReport.wsRelay.statusTone == .healthy)

        // 未登录收到 HTTP 401（http_auth_required）：如实展示警告态，绝不伪装绿色“握手正常”。
        let authRequiredPayload = Data("""
        {
          "ws_relay": {
            "configured": true,
            "reachable": true,
            "rtt_ms": 23,
            "probe_depth": "http_auth_required",
            "detail": "TLS 已连通，请先登录账号后再验证隧道握手（HTTP 401）"
          },
          "api": {
            "configured": true,
            "reachable": true,
            "probe_depth": "http_auth_required",
            "detail": "需要登录"
          }
        }
        """.utf8)
        let authRequired = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: authRequiredPayload)
        #expect(authRequired.wsRelay.statusLabel == "TLS 可达（需登录验权） · 23 ms")
        #expect(authRequired.wsRelay.isShallowProbeOnly)
        #expect(!authRequired.wsRelay.isRejectedProbe)
        #expect(authRequired.wsRelay.statusTone == .warning)
        #expect(authRequired.api.statusLabel == "TLS 可达（需登录验权）")
        #expect(authRequired.api.statusTone == .warning)

        // 入口拒绝（http_rejected）与握手失败（tls_websocket + reachable=false）一律标红并保留 detail。
        let rejectedPayload = Data("""
        {
          "ws_relay": {
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "http_rejected",
            "detail": "中继入口拒绝访问（HTTP 403），可能被反向代理或安全策略拦截"
          },
          "udp_relay": {
            "configured": true,
            "reachable": false,
            "rtt_ms": null,
            "probe_depth": "tls_websocket",
            "detail": "TLS/WebSocket 握手超时"
          }
        }
        """.utf8)
        let rejected = try JSONDecoder().decode(NetworkDiagnosisReport.self, from: rejectedPayload)
        #expect(rejected.wsRelay.statusLabel == "入口拒绝")
        #expect(rejected.wsRelay.isRejectedProbe)
        #expect(rejected.wsRelay.statusTone == .error)
        #expect(rejected.wsRelay.detail.contains("HTTP 403"))
        #expect(rejected.udpRelay.statusLabel == "握手失败")
        #expect(rejected.udpRelay.statusTone == .error)
        #expect(rejected.udpRelay.detail == "TLS/WebSocket 握手超时")

        // 防御性约束：即便出现 http_rejected + reachable=true 也绝不标绿。
        let defensiveRejected = NetworkDiagnosisReport.ProbeResult(
            configured: true, reachable: true, rttMs: 10, probeDepth: "http_rejected", detail: "HTTP 403"
        )
        #expect(defensiveRejected.statusLabel == "入口拒绝")
        #expect(defensiveRejected.statusTone == .error)
    }

    @Test @MainActor func transportSwitchReconnectPolicyDecodeFpsAndSettingsPersistence() throws {
        // 不支持实时切换传输协议（如 Moonlight）时禁止携带 live sessionHandle，并展示明确重连提示。
        #expect(StreamConnectionQualityPanel.effectiveTransportSessionHandle(
            liveTransportSwitch: false, sessionHandle: 77
        ) == nil)
        #expect(StreamConnectionQualityPanel.effectiveTransportSessionHandle(
            liveTransportSwitch: true, sessionHandle: 77
        ) == 77)
        #expect(StreamConnectionQualityPanel.reconnectTransportNotice == "已保存传输协议，下次重连生效")

        // 解码帧率仅在远端会话且 decode_fps > 0 时显示。
        #expect(StreamConnectionQualityPanel.formattedDecodeFps(140, isLocalMacLoopback: false) == "140 FPS")
        #expect(StreamConnectionQualityPanel.formattedDecodeFps(0, isLocalMacLoopback: false) == nil)
        #expect(StreamConnectionQualityPanel.formattedDecodeFps(nil, isLocalMacLoopback: false) == nil)
        #expect(StreamConnectionQualityPanel.formattedDecodeFps(140, isLocalMacLoopback: true) == nil)

        // StreamSettings 兼容缺失 transportMode 的历史持久化 JSON，并可完整往返保存。
        let legacySettingsData = Data("""
        {"targetFps":144,"captureResolution":"balanced_logical","streamPreset":"smooth_144","preferredCodec":"auto"}
        """.utf8)
        let decodedLegacy = try JSONDecoder().decode(StreamSettings.self, from: legacySettingsData)
        #expect(decodedLegacy.transportMode == .auto)

        let suite = "KenFutRemote.TransportSettings.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let store = AppStore(defaults: defaults)
        #expect(store.settings.transportMode == .auto)
        var updated = store.settings
        updated.transportMode = .lanDirect
        store.settings = updated
        #expect(AppStore(defaults: defaults).settings.transportMode == .lanDirect)
    }
}
