import Foundation

struct RustDeskServerConfig: Codable, Equatable, Sendable {
    var idServer = ""
    var relayServer = ""
    var apiServer = ""
    var key = ""
    private static let idAliases = ["id_server", "custom-rendezvous-server", "host", "id", "id 服务器"]

    enum CodingKeys: String, CodingKey {
        case idServer = "id_server"
        case relayServer = "relay_server"
        case apiServer = "api_server"
        case key
    }

    static func parse(_ raw: String) throws -> Self {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { throw KfrRdBridgeError.invalidServerConfig }
        if text.first == "{" {
            return try parseJSON(Data(text.utf8))
        }
        if let fields = try textFields(text) {
            return try config(fields)
        }
        let encoded = String(text.filter { !$0.isWhitespace })
        for candidate in [encoded, String(encoded.reversed())] {
            var standard = candidate.replacingOccurrences(of: "-", with: "+")
                .replacingOccurrences(of: "_", with: "/")
            let remainder = standard.utf8.count % 4
            if remainder == 1 { continue }
            if remainder != 0 { standard += String(repeating: "=", count: 4 - remainder) }
            if let data = Data(base64Encoded: standard), let config = try? parseJSON(data) {
                return config
            }
        }
        throw KfrRdBridgeError.invalidServerConfig
    }

    private static func parseJSON(_ data: Data) throws -> Self {
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
            throw KfrRdBridgeError.invalidServerConfig
        }
        var fields: [String: Any] = [:]
        for (key, value) in json {
            guard fields.updateValue(value, forKey: key.lowercased()) == nil else {
                throw KfrRdBridgeError.invalidServerConfig
            }
        }
        return try config(fields)
    }

    private static func textFields(_ text: String) throws -> [String: Any]? {
        var fields: [String: Any] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            if line.allSatisfy(\.isWhitespace) { continue }
            guard let separator = line.firstIndex(where: { ":：=".contains($0) }) else { return nil }
            let label = line[..<separator].trimmingCharacters(in: .whitespaces).lowercased()
            guard !label.isEmpty else { return nil }
            guard fields[label] == nil else { throw KfrRdBridgeError.invalidServerConfig }
            fields[label] = String(line[line.index(after: separator)...])
        }
        return idAliases.contains { fields[$0] != nil } ? fields : nil
    }

    private static func config(_ fields: [String: Any]) throws -> Self {
        func field(_ aliases: [String]) throws -> String {
            let values = aliases.compactMap { fields[$0] }
            if values.isEmpty { return "" }
            guard values.count == 1, let value = values.first as? String,
                  !value.utf8.contains(0) else { throw KfrRdBridgeError.invalidServerConfig }
            return value.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let config = try Self(
            idServer: field(idAliases),
            relayServer: field(["relay_server", "relay-server", "relay", "中继服务器"]),
            apiServer: field(["api_server", "api-server", "api", "api 服务器"]),
            key: field(["key", "公钥 key"])
        )
        guard !config.idServer.isEmpty else { throw KfrRdBridgeError.invalidServerConfig }
        return config
    }
}
