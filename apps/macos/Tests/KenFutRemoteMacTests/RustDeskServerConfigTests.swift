import Foundation
import Testing
@testable import KenFutRemoteMac

struct RustDeskServerConfigTests {
    private let expected = RustDeskServerConfig(
        idServer: "id.example.test:21116", relayServer: "relay.example.test:21117",
        apiServer: "https://api.example.test", key: "TEST_TOKEN="
    )

    @Test(arguments: [
        #"{"host":"id.example.test:21116","relay":"relay.example.test:21117","api":"https://api.example.test","key":"TEST_TOKEN="}"#,
        #"{"id_server":"id.example.test:21116","relay_server":"relay.example.test:21117","api_server":"https://api.example.test","key":"TEST_TOKEN="}"#,
        #"{"custom-rendezvous-server":"id.example.test:21116","relay-server":"relay.example.test:21117","api-server":"https://api.example.test","key":"TEST_TOKEN="}"#
    ])
    func jsonAliases(json: String) throws {
        #expect(try RustDeskServerConfig.parse(json) == expected)
        let base64 = Data(json.utf8).base64EncodedString()
        #expect(try RustDeskServerConfig.parse(base64) == expected)
        #expect(try RustDeskServerConfig.parse(String(base64.reversed())) == expected)
    }

    @Test func urlSafeUnpaddedExport() throws {
        let json = #"{"host":"id.example.test:21116","relay":"relay.example.test:21117","api":"https://api.example.test","key":"TEST_TOKEN=🗝"}"#
        let base64 = Data(json.utf8).base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
        var config = expected
        config.key += "🗝"
        #expect(try RustDeskServerConfig.parse(base64) == config)
        #expect(try RustDeskServerConfig.parse(String(base64.reversed())) == config)
    }

    @Test func textSeparatorsAndOptionalBlankValues() throws {
        let text = """
            ID 服务器： id.example.test:21116
            中继服务器: relay.example.test:21117
            API 服务器=https://api.example.test
            公钥 Key=TEST_TOKEN=
            """
        #expect(try RustDeskServerConfig.parse(text) == expected)
        #expect(try RustDeskServerConfig.parse("host: id.example.test\r\nRelay:\r\nAPI:\r\nKey:") ==
            RustDeskServerConfig(idServer: "id.example.test"))
    }

    @Test(arguments: [
        "", " \n", "%%%invalid", "Relay: relay.example.test", "ID: one\nhost: two\nRelay:\nAPI:\nKey:",
        #"{"host":"id.example.test","relay":"","api":"","key":3}"#,
        #"{"host":"","relay":"","api":"","key":""}"#,
        #"{"host":"id.example.test","relay":"","api":"","key":"\u0000"}"#
    ])
    func rejectsInvalidInput(raw: String) {
        #expect(throws: KfrRdBridgeError.invalidServerConfig) {
            try RustDeskServerConfig.parse(raw)
        }
    }

    @Test func rustDeskExportMayOmitUnusedFields() throws {
        let config = RustDeskServerConfig(idServer: "id.example.test")
        #expect(try RustDeskServerConfig.parse(#"{"host":"id.example.test"}"#) == config)
        #expect(try RustDeskServerConfig.parse("host=id.example.test") == config)
    }

    @Test func bridgeWireConfigUsesFrozenKeys() throws {
        let data = try JSONEncoder().encode(expected)
        let json = try #require(JSONSerialization.jsonObject(with: data) as? [String: String])
        #expect(json == [
            "id_server": expected.idServer, "relay_server": expected.relayServer,
            "api_server": expected.apiServer, "key": expected.key
        ])
    }

    @Test(arguments: ["kfr://AbC_def-123", "https://remote.example.test"])
    func bootstrapRPCPreservesInput(input: String) throws {
        let payload = try KfrRdBridge.bootstrapParametersJSON("  \(input)\n")
        let parameters = try JSONDecoder().decode([String: String].self, from: Data(payload.utf8))
        #expect(parameters == ["server_url": input])
    }

    @Test(arguments: [" \n", "kfr://AbC\0def"])
    func bootstrapRPCRejectsInvalidText(input: String) {
        #expect(throws: KfrRdBridgeError.invalidText) {
            try KfrRdBridge.bootstrapParametersJSON(input)
        }
    }

    @Test func missingLibraryAndMissingSymbolFailExplicitly() {
        #expect(throws: KfrRdBridgeError.libraryUnavailable) {
            try KfrRdBridge(libraryPath: "/nonexistent/libkfr_rd_bridge.dylib", configDirectory: "/nonexistent")
        }
        #expect(throws: KfrRdBridgeError.missingSymbol("kfr_rd_abi_version")) {
            try KfrRdBridge(libraryPath: "/usr/lib/libSystem.B.dylib", configDirectory: "/nonexistent")
        }
    }

    @Test func wireEnumsMatchAbi() {
        #expect(KfrRdSessionMode.allCases.map(\.rawValue) == [0, 1, 2, 3, 4])
        #expect(KfrRdVideoFrameKind.allCases.map(\.rawValue) == [0, 1, 2, 3])
    }
}
