import AppKit
import Testing
@testable import KenFutRemoteMac

@MainActor
struct IncomingPrivacyTests {
    @Test
    func preferenceDefaultsOffAndPersistsWithoutActivatingPrivacy() throws {
        let suite = "kfr.tests.incoming-privacy.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let store = AppStore(defaults: defaults)
        #expect(!store.autoPrivacyScreenOnIncoming)
        store.autoPrivacyScreenOnIncoming = true
        #expect(!store.privacyScreen.isActive)
        #expect(AppStore(defaults: defaults).autoPrivacyScreenOnIncoming)
        store.autoPrivacyScreenOnIncoming = false
        #expect(!AppStore(defaults: defaults).autoPrivacyScreenOnIncoming)
    }

    @Test
    func privacyFollowsScreenRecordingPermissionAndEndsWithTheLastController() async throws {
        _ = NSApplication.shared
        let suite = "kfr.tests.incoming-privacy.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let request = try peerEvent("incoming_request", id: 1, authorized: false)
        let first = try peerEvent("incoming_connected", id: 1, authorized: true)
        let second = try peerEvent("incoming_connected", id: 2, authorized: true)
        let firstClosed = try peerEvent("incoming_closed", id: 1, authorized: true)
        let secondClosed = try peerEvent("incoming_closed", id: 2, authorized: true)
        let store = AppStore(defaults: defaults)
        let mayReceiveControl = store.canEnableIncomingControl

        store.applyRustDeskEvent(first)
        #expect(!store.privacyScreen.isActive)
        store.applyRustDeskEvent(firstClosed)

        store.autoPrivacyScreenOnIncoming = true
        store.applyRustDeskEvent(request)
        #expect(store.incomingRequests.count == 1)
        #expect(!store.privacyScreen.isActive)

        store.applyRustDeskEvent(first)
        #expect(store.incomingRequests.isEmpty)
        #expect(store.privacyScreen.isActive == mayReceiveControl)
        store.applyRustDeskEvent(second)
        store.applyRustDeskEvent(firstClosed)
        #expect(store.privacyScreen.isActive == mayReceiveControl)
        store.applyRustDeskEvent(secondClosed)
        #expect(!store.privacyScreen.isActive)
        await store.shutdownForExit()
    }

    private func peerEvent(_ type: String, id: UInt32, authorized: Bool) throws -> KfrRdEvent {
        let json = """
        {"type":"\(type)","conn_id":\(id),"peer_id":"123456789","name":"Test Mac","ip":"127.0.0.1","authorized":\(authorized)}
        """
        return try JSONDecoder().decode(KfrRdEvent.self, from: Data(json.utf8))
    }
}
