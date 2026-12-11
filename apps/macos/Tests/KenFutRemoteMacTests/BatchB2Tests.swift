import Foundation
import Testing
@testable import KenFutRemoteMac

struct BatchB2Tests {
    @Test @MainActor func settingsSurviveStoreRecreation() throws {
        let suite = "KenFutRemote.BatchB2.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let store = AppStore(defaults: defaults)
        #expect(store.settings == .default)
        #expect(store.streamKeyboardSettings == StreamKeyboardSettings())
        #expect(!store.diagnostics.verboseLoggingEnabled)
        #expect(!store.keepAwakeAlways)

        store.settings.captureResolution = .nativeHiDPI
        store.settings.targetFps = 144
        store.settings.streamPreset = .smooth144
        store.settings.preferredCodec = .av1
        store.streamKeyboardSettings.smartMatch = false
        store.streamKeyboardSettings.control = .alt
        store.streamKeyboardSettings.command = .control
        store.streamKeyboardSettings.alt = .command
        store.streamKeyboardSettings.systemShortcutPassthrough = true
        store.streamKeyboardSettings.naturalScroll = true
        store.diagnostics.perfRecordingEnabled = true
        store.diagnostics.verboseLoggingEnabled = true
        store.keepAwakeAlways = true

        let restored = AppStore(defaults: defaults)
        #expect(restored.settings == store.settings)
        #expect(restored.streamKeyboardSettings == store.streamKeyboardSettings)
        #expect(restored.diagnostics.verboseLoggingEnabled)
        #expect(restored.diagnostics.perfRecordingEnabled)
        #expect(restored.keepAwakeAlways)
    }

    @Test func sessionStateDecodesPasswordChallenge() throws {
        let event = try decode(#"{"type":"session_state","session_handle":7,"state":"auth_required","prompt":"输入设备密码","can_remember":true}"#)
        #expect(event.state == "auth_required")
        #expect(event.sessionHandle == 7)
        guard case .authentication(let challenge) = event.payload else {
            Issue.record("缺少密码验证提示")
            return
        }
        #expect(!challenge.isTwoFactor)
        #expect(challenge.text == "输入设备密码")
        #expect(challenge.canRemember == true)
    }

    @Test func sessionStateDecodesTwoFactorChallenge() throws {
        let event = try decode(#"{"type":"session_state","session_handle":7,"state":"two_factor_required"}"#)
        #expect(event.state == "two_factor_required")
        guard case .authentication(let challenge) = event.payload else {
            Issue.record("缺少两步验证提示")
            return
        }
        #expect(challenge.isTwoFactor)
    }

    @Test func sessionStateDecodesReconnectProgress() throws {
        let event = try decode(#"{"type":"session_state","session_handle":7,"state":"reconnecting","attempt":2,"max_attempts":5,"reason":"transient drop"}"#)
        #expect(event.state == "reconnecting")
        #expect(event.reconnectAttempt == 2)
        #expect(event.reconnectMaxAttempts == 5)
        #expect(event.reconnectReason == "transient drop")
        #expect(event.payload == nil)
    }

    @Test func remoteDeviceStartsWithoutAResolutionHint() {
        let device = DeviceItem(id: "123", displayName: "Remote", platform: .windows,
                                isOnline: true, route: .l1DirectUdp)
        #expect(device.resolutionHint.isEmpty)
    }

    @Test @MainActor func sleepPreventionTracksPreferenceAndBothSessionDirections() throws {
        let suite = "KenFutRemote.BatchB2.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let store = AppStore(defaults: defaults)
        #expect(!store.shouldPreventSleep)
        store.keepAwakeAlways = true
        #expect(store.shouldPreventSleep)
        store.keepAwakeAlways = false
        #expect(!store.shouldPreventSleep)

        let outbound = store.openRustDeskSession(peerId: "123", password: "", platform: .windows, viewOnly: true)
        #expect(store.shouldPreventSleep)
        store.applyRustDeskEvent(try decode(#"{"type":"incoming_connected","conn_id":42,"peer_id":"456","name":"Remote","ip":"127.0.0.1"}"#))
        store.disconnect(sessionId: outbound.id)
        #expect(store.shouldPreventSleep)
        store.applyRustDeskEvent(try decode(#"{"type":"incoming_closed","conn_id":42,"peer_id":"456"}"#))
        #expect(!store.shouldPreventSleep)
    }

    private func decode(_ json: String) throws -> KfrRdEvent {
        try JSONDecoder().decode(KfrRdEvent.self, from: Data(json.utf8))
    }
}
