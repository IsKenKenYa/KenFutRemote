// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Single-source-of-truth atomic JSON preferences store in `~/Library/Application Support/KenFutRemote/preferences.json`
// plus macOS Keychain storage for optional custom 6-digit passcode (zero plaintext secrets in JSON).

import Foundation
import Security

public struct PersistedAppPreferences: Codable, Sendable, Equatable {
    public var schemaVersion: Int
    public var allowIncomingAssist: Bool
    public var keepMacAwake: Bool
    public var closeWindowBehavior: String
    public var passcodePolicyRaw: String
    public var lastLanTargetAddress: String
    public var streamSettings: StreamSettings
    public var savedLanDevices: [DeviceItem]

    public static let `default` = PersistedAppPreferences(
        schemaVersion: 1,
        allowIncomingAssist: false,
        keepMacAwake: true,
        closeWindowBehavior: "隐藏到菜单栏",
        passcodePolicyRaw: "同时使用两种验证码",
        lastLanTargetAddress: "192.168.5.10:52888",
        streamSettings: .default,
        savedLanDevices: []
    )
}

public final class AppPreferencesStore: Sendable {
    private static let customCodeKeychainService = "com.iskenkenya.kfremote.passcode.v1"
    private static let customCodeKeychainAccount = "custom-assist-passcode"

    public let fileURL: URL

    public init(directoryURL: URL? = nil) {
        let baseDir: URL
        if let directoryURL {
            baseDir = directoryURL
        } else {
            let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
                ?? FileManager.default.temporaryDirectory
            baseDir = appSupport.appendingPathComponent("KenFutRemote", isDirectory: true)
        }
        self.fileURL = baseDir.appendingPathComponent("preferences.json")
    }

    public func load() -> PersistedAppPreferences {
        guard let data = try? Data(contentsOf: fileURL),
              let decoded = try? JSONDecoder().decode(PersistedAppPreferences.self, from: data)
        else {
            return .default
        }
        return decoded
    }

    /// Atomically persists non-secret preferences to disk. Ephemeral `lanSessionId` tokens are stripped
    /// from saved LAN devices before writing so only durable host metadata + SPKI pins are stored.
    public func save(_ prefs: PersistedAppPreferences) {
        var sanitized = prefs
        sanitized.savedLanDevices = prefs.savedLanDevices.map { dev in
            DeviceItem(
                id: dev.id,
                displayName: dev.displayName,
                platform: dev.platform,
                isOnline: dev.isOnline,
                route: dev.route,
                observedAddress: dev.observedAddress,
                resolutionHint: dev.resolutionHint,
                ownerUsername: dev.ownerUsername,
                sharePermission: dev.sharePermission,
                maxRelayBitrateKbps: dev.maxRelayBitrateKbps,
                lanSessionId: nil,
                lanSpkiPin: dev.lanSpkiPin,
                mediaPort: dev.mediaPort
            )
        }
        do {
            let dir = fileURL.deletingLastPathComponent()
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
            let data = try encoder.encode(sanitized)
            try data.write(to: fileURL, options: .atomic)
        } catch {
            // Best-effort persistence; never crash UI on disk error.
        }
    }

    // MARK: - Keychain Storage for Optional Custom 6-Digit Passcode

    public func loadCustomPasscode() -> String {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.customCodeKeychainService,
            kSecAttrAccount as String: Self.customCodeKeychainAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data,
              let code = String(data: data, encoding: .utf8),
              code.count == 6,
              code.allSatisfy(\.isNumber)
        else { return "" }
        return code
    }

    public func saveCustomPasscode(_ code: String) {
        let deleteQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.customCodeKeychainService,
            kSecAttrAccount as String: Self.customCodeKeychainAccount,
        ]
        SecItemDelete(deleteQuery as CFDictionary)

        guard code.count == 6, code.allSatisfy(\.isNumber), let data = code.data(using: .utf8) else {
            return
        }
        let addQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.customCodeKeychainService,
            kSecAttrAccount as String: Self.customCodeKeychainAccount,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            kSecValueData as String: data,
        ]
        SecItemAdd(addQuery as CFDictionary, nil)
    }
}
