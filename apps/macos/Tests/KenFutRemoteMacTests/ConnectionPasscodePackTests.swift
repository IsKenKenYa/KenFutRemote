// KenFutRemote macOS Native Shell Tests (AGPL-3.0-only)
// Unit tests for ConnectionPasscodePack formatting and Smart Paste parsing.

import Foundation
import Testing
@testable import KenFutRemoteMac

@Suite("ConnectionPasscodePack Smart Paste Tests")
struct ConnectionPasscodePackTests {
    @Test("Format and round-trip standard passcode pack")
    func formatAndRoundTripStandardPack() {
        let packed = ConnectionPasscodePack.format(address: "192.168.5.9:52888", passcode: "123456")
        #expect(packed == "KenFutRemote 连接地址: 192.168.5.9:52888 | 验证码: 123456")

        let parsed = ConnectionPasscodePack.parseSmartPaste(packed)
        #expect(parsed.hasBoth)
        #expect(parsed.endpoint == "192.168.5.9:52888")
        #expect(parsed.passcode == "123456")
    }

    @Test("Parse multiline Chinese and English labeled invites")
    func parseMultilineLabeledInvites() {
        let zh = """
        KenFutRemote 远程协助
        局域网地址：10.0.0.18:52888
        设备 ID：770 583 134
        6 位验证码：654321
        """
        let parsedZh = ConnectionPasscodePack.parseSmartPaste(zh)
        #expect(parsedZh.hasBoth)
        #expect(parsedZh.endpoint == "10.0.0.18:52888")
        #expect(parsedZh.passcode == "654321")

        let en = "KenFutRemote\nAddress: host.example.test:52888\nCode: 009876"
        let parsedEn = ConnectionPasscodePack.parseSmartPaste(en)
        #expect(parsedEn.hasBoth)
        #expect(parsedEn.endpoint == "host.example.test:52888")
        #expect(parsedEn.passcode == "009876")
    }

    @Test("Parse hash and whitespace combined formats including IPv6")
    func parseHashAndWhitespaceFormats() {
        let ipv4Hash = ConnectionPasscodePack.parseSmartPaste("192.168.5.9:52888#123456")
        #expect(ipv4Hash.endpoint == "192.168.5.9:52888")
        #expect(ipv4Hash.passcode == "123456")

        let ipv6Hash = ConnectionPasscodePack.parseSmartPaste("[::1]:52888#987654")
        #expect(ipv6Hash.endpoint == "[::1]:52888")
        #expect(ipv6Hash.passcode == "987654")

        let spaceSep = ConnectionPasscodePack.parseSmartPaste("192.168.5.9:52888 246810")
        #expect(spaceSep.endpoint == "192.168.5.9:52888")
        #expect(spaceSep.passcode == "246810")

        let reversedSpace = ConnectionPasscodePack.parseSmartPaste("246810 192.168.5.9")
        #expect(reversedSpace.endpoint == "192.168.5.9")
        #expect(reversedSpace.passcode == "246810")
    }

    @Test("Reject plain endpoints and malformed codes without interfering")
    func rejectPlainAndMalformedInputs() {
        #expect(!ConnectionPasscodePack.parseSmartPaste("").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("192.168.5.9:52888").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("192.168.5.9:52888#12345").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("192.168.5.9:52888#1234567").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("Address: host.example.test:123456 | Code: 123456").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("Address: host.example.test:0 | Code: 123456").hasBoth)
        #expect(!ConnectionPasscodePack.parseSmartPaste("hello world").hasBoth)
    }
}
