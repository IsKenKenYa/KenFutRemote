// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Milestone C account auth client: HTTPS-enforced `kfr-server` login / invite-register / refresh-rotation /
// `/api/v1/me/devices` with macOS Keychain zero-plaintext refresh token storage (mirroring Windows DPAPI).

import Foundation
import Security

public struct ServerUserDTO: Codable, Sendable, Equatable {
    public let id: String
    public let tenant_id: String
    public let username: String
    public let role: String
    public let created_at_unix: Int64
}

public struct AuthTokenPairDTO: Decodable, Sendable {
    public let access_token: String
    public let access_expires_at_unix: Int64
    public let refresh_token: String
    public let refresh_expires_at_unix: Int64
    public let user: ServerUserDTO
}

public struct StoredAccountSession: Codable, Sendable, Equatable {
    public let serverUrl: String
    public let tenantId: String
    public let user: ServerUserDTO
    public let refreshToken: String
}

public enum AccountAuthError: Error, LocalizedError, Sendable {
    case insecureRemoteUrl
    case invalidUrl
    case serverError(Int, String)

    public var errorDescription: String? {
        switch self {
        case .insecureRemoteUrl:
            "安全策略：非本机地址必须使用 https:// 连接 kfr-server，禁止明文 HTTP 传输密码与令牌。"
        case .invalidUrl:
            "无效的 kfr-server 地址。"
        case .serverError(let code, let detail):
            "服务端返回 HTTP \(code)：\(detail)"
        }
    }
}

public final class MacAccountAuthClient: @unchecked Sendable {
    private static let keychainService = "com.iskenkenya.kfremote.account.v1"
    private static let keychainAccount = "refresh-session"

    private var cachedAccessToken: String?
    private var cachedAccessExpiry: Int64 = 0

    public init() {}

    /// Enforces `https://` for all non-loopback hosts (matching Windows `AccountAuthClient.cs`).
    public static func validateServerUrl(_ raw: String) throws -> URL {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines).trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        guard let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(),
              let host = url.host?.lowercased(),
              (scheme == "https" || scheme == "http")
        else {
            throw AccountAuthError.invalidUrl
        }
        let isLoopback = (host == "127.0.0.1" || host == "localhost" || host == "::1")
        if scheme != "https" && !isLoopback {
            throw AccountAuthError.insecureRemoteUrl
        }
        return url
    }

    public func login(
        serverUrl: String,
        tenantId: String = "default",
        username: String,
        password: String
    ) async throws -> AuthTokenPairDTO {
        let base = try Self.validateServerUrl(serverUrl)
        let body: [String: Any] = [
            "tenant_id": tenantId,
            "username": username,
            "password": password,
        ]
        let pair: AuthTokenPairDTO = try await postJson(url: base.appendingPathComponent("api/v1/auth/login"), body: body)
        cacheAndPersist(pair: pair, serverUrl: base.absoluteString, tenantId: tenantId)
        return pair
    }

    public func register(
        serverUrl: String,
        tenantId: String = "default",
        username: String,
        password: String,
        inviteCode: String?
    ) async throws -> AuthTokenPairDTO {
        let base = try Self.validateServerUrl(serverUrl)
        var body: [String: Any] = [
            "tenant_id": tenantId,
            "username": username,
            "password": password,
        ]
        if let code = inviteCode?.trimmingCharacters(in: .whitespacesAndNewlines), !code.isEmpty {
            body["invite_code"] = code
        }
        let pair: AuthTokenPairDTO = try await postJson(url: base.appendingPathComponent("api/v1/auth/register"), body: body)
        cacheAndPersist(pair: pair, serverUrl: base.absoluteString, tenantId: tenantId)
        return pair
    }

    public func refreshSession() async throws -> AuthTokenPairDTO {
        guard let stored = loadStoredSession() else {
            throw AccountAuthError.serverError(401, "未找到已保存的登录会话")
        }
        let base = try Self.validateServerUrl(stored.serverUrl)
        let pair: AuthTokenPairDTO = try await postJson(
            url: base.appendingPathComponent("api/v1/auth/refresh"),
            body: ["refresh_token": stored.refreshToken]
        )
        cacheAndPersist(pair: pair, serverUrl: base.absoluteString, tenantId: stored.tenantId)
        return pair
    }

    public func logout() async {
        if let stored = loadStoredSession(),
           let base = try? Self.validateServerUrl(stored.serverUrl)
        {
            var req = URLRequest(url: base.appendingPathComponent("api/v1/auth/logout"))
            req.httpMethod = "POST"
            req.setValue("application/json", forHTTPHeaderField: "Content-Type")
            req.httpBody = try? JSONSerialization.data(withJSONObject: ["refresh_token": stored.refreshToken])
            req.timeoutInterval = 3.0
            _ = try? await URLSession.shared.data(for: req)
        }
        cachedAccessToken = nil
        cachedAccessExpiry = 0
        deleteStoredSession()
    }

    public func listMyDevices() async throws -> [DeviceItem] {
        guard let stored = loadStoredSession() else {
            throw AccountAuthError.serverError(401, "请先登录账号")
        }
        let now = Int64(Date().timeIntervalSince1970)
        let accessToken: String
        if let tok = cachedAccessToken, cachedAccessExpiry > now + 30 {
            accessToken = tok
        } else {
            accessToken = try await refreshSession().access_token
        }

        let base = try Self.validateServerUrl(stored.serverUrl)
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/devices"))
        req.timeoutInterval = 4.0
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")

        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }

        struct SelfDeviceDTO: Decodable {
            let id: String
            let owner_user_id: String
            let display_name: String
            let platform: String
            let last_observed_addr: String?
            let last_seen_unix: Int64
        }

        let records = try JSONDecoder().decode([SelfDeviceDTO].self, from: data)
        return records.map { rec in
            let platform = DevicePlatform(rawValue: rec.platform) ?? .windows
            let online = rec.last_seen_unix > 0 && (now - rec.last_seen_unix) < 120
            let isOwner = rec.owner_user_id == stored.user.id
            return DeviceItem(
                id: rec.id,
                displayName: rec.display_name,
                platform: platform,
                isOnline: online,
                route: .l1DirectUdp,
                observedAddress: rec.last_observed_addr,
                resolutionHint: "账号同步设备",
                ownerUsername: isOwner ? nil : rec.owner_user_id,
                sharePermission: isOwner ? nil : .control
            )
        }
    }

    // MARK: - Keychain Zero-Plaintext Storage

    public func loadStoredSession() -> StoredAccountSession? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.keychainService,
            kSecAttrAccount as String: Self.keychainAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        var result: AnyObject?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess,
              let data = result as? Data
        else { return nil }
        return try? JSONDecoder().decode(StoredAccountSession.self, from: data)
    }

    private func cacheAndPersist(pair: AuthTokenPairDTO, serverUrl: String, tenantId: String) {
        cachedAccessToken = pair.access_token
        cachedAccessExpiry = pair.access_expires_at_unix
        let stored = StoredAccountSession(
            serverUrl: serverUrl,
            tenantId: tenantId,
            user: pair.user,
            refreshToken: pair.refresh_token
        )
        guard let data = try? JSONEncoder().encode(stored) else { return }
        deleteStoredSession()
        let add: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.keychainService,
            kSecAttrAccount as String: Self.keychainAccount,
            kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            kSecValueData as String: data,
        ]
        SecItemAdd(add as CFDictionary, nil)
    }

    private func deleteStoredSession() {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.keychainService,
            kSecAttrAccount as String: Self.keychainAccount,
        ]
        SecItemDelete(query as CFDictionary)
    }

    private func postJson<T: Decodable>(url: URL, body: [String: Any]) async throws -> T {
        var req = URLRequest(url: url)
        req.httpMethod = "POST"
        req.timeoutInterval = 5.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.httpBody = try JSONSerialization.data(withJSONObject: body)

        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            let detail = String(data: data, encoding: .utf8) ?? ""
            throw AccountAuthError.serverError(code, detail)
        }
        return try JSONDecoder().decode(T.self, from: data)
    }
}
