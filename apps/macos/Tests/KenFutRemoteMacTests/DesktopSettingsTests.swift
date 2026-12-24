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
}
