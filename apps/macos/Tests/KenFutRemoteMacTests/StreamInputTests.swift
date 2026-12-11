import AppKit
import Carbon.HIToolbox
import Testing
@testable import KenFutRemoteMac

struct StreamInputTests {
    @Test
    @MainActor
    func testViewingSuppressesAllInputAndControlCanResume() {
        var sent: [StreamInputEvent] = []
        let router = StreamInputRouter(isViewOnly: true, mayControl: true)
        router.attach { sent.append($0) }
        router.grantInput(true)
        let events: [StreamInputEvent] = [
            .move(0.4, 0.6), .button(1, true), .wheel(3, -2),
            .key(0x001E, true, 0), .sas,
        ]
        for event in events { router.send(event) }
        #expect(sent.isEmpty)

        router.setViewOnly(false)
        for event in events { router.send(event) }
        #expect(sent == events)
        router.setViewOnly(true)
        #expect(sent.contains(.button(1, false)))
        #expect(sent.contains(.key(0x001E, false, 0)))
        sent.removeAll()
        for event in events { router.send(event) }
        #expect(sent.isEmpty)
    }

    @Test
    @MainActor
    func testHostViewOnlyGrantCannotBeUpgradedLocally() {
        var sent: [StreamInputEvent] = []
        let router = StreamInputRouter(isViewOnly: true, mayControl: false)
        router.attach { sent.append($0) }
        router.grantInput(true)
        router.setViewOnly(false)
        router.send(.key(0x001E, true, 0))
        #expect(sent.isEmpty)
    }

    @Test
    func testSmartAndCustomMappingPreserveModifierSideAndUpdateFlags() {
        var settings = StreamKeyboardSettings()
        #expect(settings.map(0xE05C, flags: .command, source: .macos, target: .windows)
                == MappedStreamKey(scanCode: 0xE01D, modifiers: 0x02))
        #expect(settings.map(0x001D, flags: [.control, .shift], source: .windows, target: .macos)
                == MappedStreamKey(scanCode: 0xE05B, modifiers: 0x09))
        #expect(settings.map(0x001D, flags: .control, source: .macos, target: .macos)
                == MappedStreamKey(scanCode: 0x001D, modifiers: 0x02))

        settings.smartMatch = false
        settings.command = .alt
        settings.alt = .control
        #expect(settings.map(0xE05C, flags: [.command, .option], source: .macos, target: .windows)
                == MappedStreamKey(scanCode: 0xE038, modifiers: 0x06))
    }

    @Test
    func testMacSystemShortcutCanBePassedThroughToRemote() {
        var settings = StreamKeyboardSettings()
        #expect(settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_W), flags: .command) == false)
        #expect(settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_T), flags: .command) == false)
        #expect(settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_H), flags: .command))
        settings.smartMatch = false
        #expect(settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_W), flags: .command))
        #expect(!settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_W), flags: [.command, .control]))
        settings.systemShortcutPassthrough = true
        #expect(!settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_W), flags: .command))
        #expect(!settings.keepsShortcutLocal(keyCode: UInt16(kVK_ANSI_T), flags: .command))
    }

    @Test(arguments: [(kVK_ANSI_W, UInt16(0x0011)), (kVK_ANSI_T, UInt16(0x0014))])
    func testWindowsSmartMatchMapsCommandToControl(keyCode: Int, expectedScanCode: UInt16) throws {
        let scanCode = try #require(MacKeycodeMapper.macKeyCodeToSet1Scancode(UInt16(keyCode)))
        #expect(StreamKeyboardSettings().map(scanCode, flags: .command, target: .windows)
                == MappedStreamKey(scanCode: expectedScanCode, modifiers: 0x02))
    }

    @Test
    func testCommandQRequiresConfirmationWithEitherShortcutMode() {
        var settings = StreamKeyboardSettings()
        let q = UInt16(kVK_ANSI_Q)
        #expect(settings.requiresQuitConfirmation(keyCode: q, flags: .command))
        #expect(!settings.requiresQuitConfirmation(keyCode: q, flags: .control))
        settings.smartMatch = false
        #expect(!settings.requiresQuitConfirmation(keyCode: q, flags: .command))
        settings.systemShortcutPassthrough = true
        #expect(settings.requiresQuitConfirmation(keyCode: q, flags: .command))
        #expect(!settings.requiresQuitConfirmation(keyCode: UInt16(kVK_ANSI_W), flags: .command))
    }

    @Test @MainActor
    func testChangingMappingDuringKeyPressReleasesOriginalRemoteKey() {
        var sent: [StreamInputEvent] = []
        let router = StreamInputRouter(isViewOnly: false, mayControl: true)
        router.attach { sent.append($0) }
        router.grantInput(true)
        router.sendPhysicalKey(55, pressed: true, mapped: .init(scanCode: 0x001D, modifiers: 0x02))
        router.sendPhysicalKey(55, pressed: false, mapped: .init(scanCode: 0xE05B, modifiers: 0))
        router.sendPhysicalKey(55, pressed: true, mapped: .init(scanCode: 0xE05B, modifiers: 0x08))
        #expect(sent == [.key(0x001D, true, 0x02), .key(0x001D, false, 0), .key(0xE05B, true, 0x08)])
    }
}
