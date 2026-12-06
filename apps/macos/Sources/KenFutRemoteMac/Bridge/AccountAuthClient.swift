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

public struct RelayTicketDTO: Codable, Sendable, Equatable {
    public let ticket_id: String
    public let session_id: String
    public let tenant_id: String
    public let host_device_id: String
    public let client_device_id: String
    public let requesting_user_id: String
    public let role: String
    public let allow_datagrams: Bool
    public let allow_reliable_streams: Bool
    public let max_bitrate_kbps: UInt32
    public let expires_at_unix: Int64
}

public struct RelayTicketPairResponseDTO: Codable, Sendable, Equatable {
    public let session_id: String
    public let relay_addr: String
    public let relay_spki_pin_hex: String
    public let host_public_key_ed25519: String
    public let client_ticket: RelayTicketDTO
}

public struct AddressBookEntryDTO: Codable, Sendable, Equatable {
    public let user_id: String
    public let device_id: String
    public let alias: String
    public let group_name: String
    public let tags: [String]
    public let notes: String
    public let favorite: Bool
    public let updated_at_unix: Int64
}

public struct RelayNodeDescriptorDTO: Codable, Sendable, Equatable {
    public let node_id: String
    public let relay_addr: String
    public let relay_spki_pin_hex: String
    public let region: String
    public let healthy: Bool
    public let active_sessions: UInt64
    public let max_sessions: UInt64
    public let latency_hint_ms: UInt32
}

public struct SignalChallengeDTO: Codable, Sendable, Equatable {
    public let device_id: String
    public let nonce_hex: String
    public let expires_at_unix: Int64
}

public struct PresenceTokenDTO: Codable, Sendable, Equatable {
    public let token: String
    public let expires_at_unix: Int64
}

public struct SignalEventMessageDTO: Decodable, Sendable {
    public let type: String
    public let ticket_id: String?
    public let session_id: String?
    public let host_device_id: String?
    public let client_device_id: String?
}

public struct SignalAccessDecisionDTO: Decodable, Sendable {
    public let allowed: Bool?
    public let effective_permission: String?
    public let is_owner: Bool?
}

public struct SignalEventDTO: Decodable, Sendable {
    public let message: SignalEventMessageDTO
    public let access: SignalAccessDecisionDTO?
    public let peer_public_key_ed25519: String?
    public let relay_addr: String?
    public let relay_spki_pin_hex: String?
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
        password: String,
        totpCode: String? = nil
    ) async throws -> AuthTokenPairDTO {
        let base = try Self.validateServerUrl(serverUrl)
        var body: [String: Any] = [
            "tenant_id": tenantId,
            "username": username,
            "password": password,
        ]
        if let code = totpCode?.trimmingCharacters(in: .whitespacesAndNewlines), !code.isEmpty {
            body["totp_code"] = code
        }
        let pair: AuthTokenPairDTO = try await postJson(url: base.appendingPathComponent("api/v1/auth/token"), body: body)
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
        let rawDevices = records.map { rec -> DeviceItem in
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
        // 非阻塞叠加云端地址簿（别名/分组/标签/收藏置顶）；旧版服务端无该路由时优雅忽略。
        let addressBook = (try? await listAddressBook()) ?? []
        return Self.mergeAddressBook(devices: rawDevices, entries: addressBook)
    }

    /// 纯合并函数：将云端地址簿的别名、分组、标签与收藏状态合入设备列表并按收藏置顶排序。
    public static func mergeAddressBook(devices: [DeviceItem], entries: [AddressBookEntryDTO]) -> [DeviceItem] {
        guard !entries.isEmpty else { return devices }
        let map = Dictionary(entries.map { ($0.device_id, $0) }, uniquingKeysWith: { _, latest in latest })
        let merged = devices.map { dev -> (DeviceItem, Bool) in
            guard let entry = map[dev.id] else { return (dev, false) }
            let baseName = entry.alias.isEmpty ? dev.displayName : entry.alias
            let displayName = entry.favorite ? "★ \(baseName)" : baseName
            var meta: [String] = []
            if !entry.group_name.isEmpty { meta.append(entry.group_name) }
            if !entry.tags.isEmpty { meta.append(entry.tags.joined(separator: " / ")) }
            let hint = meta.isEmpty ? dev.resolutionHint : meta.joined(separator: " · ")
            let updated = DeviceItem(
                id: dev.id,
                displayName: displayName,
                platform: dev.platform,
                isOnline: dev.isOnline,
                route: dev.route,
                observedAddress: dev.observedAddress,
                resolutionHint: hint,
                ownerUsername: dev.ownerUsername,
                sharePermission: dev.sharePermission,
                maxRelayBitrateKbps: dev.maxRelayBitrateKbps,
                lanSessionId: dev.lanSessionId,
                lanSpkiPin: dev.lanSpkiPin,
                mediaPort: dev.mediaPort
            )
            return (updated, entry.favorite)
        }
        return merged.sorted { lhs, rhs in
            if lhs.1 != rhs.1 { return lhs.1 }
            return lhs.0.displayName.localizedStandardCompare(rhs.0.displayName) == .orderedAscending
        }.map(\.0)
    }

    /// 从候选 Relay 节点列表中选出健康且延迟最低的节点。
    public static func selectBestRelayNode(from nodes: [RelayNodeDescriptorDTO]) -> RelayNodeDescriptorDTO? {
        nodes
            .filter { $0.healthy && !$0.relay_addr.isEmpty && !$0.relay_spki_pin_hex.isEmpty }
            .min { a, b in
                if a.latency_hint_ms != b.latency_hint_ms { return a.latency_hint_ms < b.latency_hint_ms }
                return a.active_sessions < b.active_sessions
            }
    }

    public func listAddressBook() async throws -> [AddressBookEntryDTO] {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/address-book"))
        req.timeoutInterval = 4.0
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        return try JSONDecoder().decode([AddressBookEntryDTO].self, from: data)
    }

    public func upsertAddressBookEntry(
        deviceId: String,
        alias: String,
        groupName: String,
        tags: [String] = [],
        notes: String = "",
        favorite: Bool = false
    ) async throws -> AddressBookEntryDTO {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/address-book/\(deviceId)"))
        req.httpMethod = "PUT"
        req.timeoutInterval = 4.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: [
            "alias": alias,
            "group_name": groupName,
            "tags": tags,
            "notes": notes,
            "favorite": favorite,
        ])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        return try JSONDecoder().decode(AddressBookEntryDTO.self, from: data)
    }

    @discardableResult
    public func revokeMyDevice(deviceId: String) async throws -> Int {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/devices/\(deviceId)/revoke"))
        req.httpMethod = "POST"
        req.timeoutInterval = 4.0
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        struct RevokeReply: Decodable { let ok: Bool; let kicked_sessions: Int? }
        let reply = try JSONDecoder().decode(RevokeReply.self, from: data)
        guard reply.ok else {
            throw AccountAuthError.serverError(http.statusCode, "服务端拒绝吊销该设备")
        }
        return reply.kicked_sessions ?? 0
    }

    public struct TotpSetupResponseDTO: Codable, Sendable, Equatable {
        public let secret_base32: String
        public let otpauth_uri: String
        public let enabled: Bool
    }

    public func setupTotp() async throws -> TotpSetupResponseDTO {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/totp/setup"))
        req.httpMethod = "POST"
        req.timeoutInterval = 4.0
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        return try JSONDecoder().decode(TotpSetupResponseDTO.self, from: data)
    }

    public func enableTotp(code: String) async throws {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/totp/enable"))
        req.httpMethod = "POST"
        req.timeoutInterval = 4.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: ["code": code.trimmingCharacters(in: .whitespacesAndNewlines)])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let statusCode = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(statusCode, String(data: data, encoding: .utf8) ?? "")
        }
    }

    public func disableTotp(code: String) async throws {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/totp"))
        req.httpMethod = "DELETE"
        req.timeoutInterval = 4.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: ["code": code.trimmingCharacters(in: .whitespacesAndNewlines)])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let statusCode = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(statusCode, String(data: data, encoding: .utf8) ?? "")
        }
    }

    public func listRelayNodes() async throws -> [RelayNodeDescriptorDTO] {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/relay/nodes"))
        req.timeoutInterval = 3.0
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            return []
        }
        return (try? JSONDecoder().decode([RelayNodeDescriptorDTO].self, from: data)) ?? []
    }

    public func requestRelayTickets(
        sessionId: String,
        hostDeviceId: String,
        clientDeviceId: String
    ) async throws -> RelayTicketPairResponseDTO {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/relay/tickets"))
        req.httpMethod = "POST"
        req.timeoutInterval = 5.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: [
            "session_id": sessionId,
            "host_device_id": hostDeviceId,
            "client_device_id": clientDeviceId,
        ])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        // 严格以服务端签发票据中的 relay_addr 与 relay_spki_pin_hex 为唯一权威，避免被额外节点列表覆盖。
        return try JSONDecoder().decode(RelayTicketPairResponseDTO.self, from: data)
    }

    public func registerMyDevice(
        id: String,
        displayName: String,
        platform: String,
        publicKeyEd25519: String
    ) async throws {
        let (base, accessToken) = try await validAccessSession()
        var req = URLRequest(url: base.appendingPathComponent("api/v1/me/devices/register"))
        req.httpMethod = "POST"
        req.timeoutInterval = 4.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(accessToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: [
            "id": id,
            "display_name": displayName,
            "platform": platform,
            "public_key_ed25519": publicKeyEd25519,
        ])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse,
              (200..<300).contains(http.statusCode) || http.statusCode == 409
        else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
    }

    public func authenticateDevicePresence(
        deviceId: String,
        publicKeyEd25519: String,
        signChallenge: @Sendable (SignalChallengeDTO) -> String?
    ) async throws -> PresenceTokenDTO {
        guard let stored = loadStoredSession() else {
            throw AccountAuthError.serverError(401, "请先登录账号")
        }
        let base = try Self.validateServerUrl(stored.serverUrl)
        struct ChallengeReply: Decodable {
            let device_id: String
            let nonce_hex: String
            let expires_at_unix: Int64
        }
        let reply: ChallengeReply = try await postJson(
            url: base.appendingPathComponent("api/v1/signal/challenge"),
            body: [
                "type": "request_challenge",
                "device_id": deviceId,
                "public_key_ed25519": publicKeyEd25519,
            ]
        )
        let challenge = SignalChallengeDTO(
            device_id: reply.device_id,
            nonce_hex: reply.nonce_hex,
            expires_at_unix: reply.expires_at_unix
        )
        guard let sigHex = signChallenge(challenge), !sigHex.isEmpty else {
            throw AccountAuthError.serverError(500, "无法使用本机 Ed25519 身份签名信令挑战")
        }
        return try await postJson(
            url: base.appendingPathComponent("api/v1/signal/verify"),
            body: [
                "type": "verify_challenge",
                "device_id": deviceId,
                "nonce_hex": challenge.nonce_hex,
                "signature_ed25519_hex": sigHex,
                "lan_candidates": [],
            ]
        )
    }

    public func pollSignalEvents(deviceId: String, presenceToken: String) async throws -> [SignalEventDTO] {
        guard let stored = loadStoredSession() else {
            throw AccountAuthError.serverError(401, "请先登录账号")
        }
        let base = try Self.validateServerUrl(stored.serverUrl)
        var req = URLRequest(url: base.appendingPathComponent("api/v1/signal/events"))
        req.httpMethod = "POST"
        req.timeoutInterval = 4.0
        req.setValue("application/json", forHTTPHeaderField: "Content-Type")
        req.setValue("Bearer \(presenceToken)", forHTTPHeaderField: "Authorization")
        req.httpBody = try JSONSerialization.data(withJSONObject: ["device_id": deviceId])
        let (data, resp) = try await URLSession.shared.data(for: req)
        guard let http = resp as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
            let code = (resp as? HTTPURLResponse)?.statusCode ?? -1
            throw AccountAuthError.serverError(code, String(data: data, encoding: .utf8) ?? "")
        }
        return try JSONDecoder().decode([SignalEventDTO].self, from: data)
    }

    private func validAccessSession() async throws -> (URL, String) {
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
        return (try Self.validateServerUrl(stored.serverUrl), accessToken)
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
