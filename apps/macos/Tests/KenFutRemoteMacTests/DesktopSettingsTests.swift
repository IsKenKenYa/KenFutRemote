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
}
