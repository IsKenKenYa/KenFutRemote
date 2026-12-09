import CryptoKit
import Foundation
import Security
import SwiftASN1

struct AccountServerURL {
    let configuredURL: URL
    let url: URL
    let authority: String
    let pin: String?

    init(_ raw: String) throws {
        guard var parts = URLComponents(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = parts.scheme?.lowercased(),
              let host = parts.host?.lowercased(), !host.isEmpty,
              parts.user == nil, parts.password == nil, parts.fragment == nil,
              let configuredURL = parts.url
        else { throw AccountAuthError.invalidUrl }
        guard scheme == "https" || (scheme == "http" && ["127.0.0.1", "localhost", "::1", "[::1]"].contains(host))
        else { throw AccountAuthError.insecureRemoteUrl }

        let query = parts.queryItems ?? []
        let pins = query.filter { $0.name.lowercased() == "pin" }
        if pins.isEmpty {
            pin = nil
        } else {
            guard scheme == "https", pins.count == 1, let value = pins.first?.value else {
                throw AccountServerTrustError.invalidPin
            }
            let normalized = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            let hex = (normalized.hasPrefix("sha256:") ? String(normalized.dropFirst(7)) : normalized)
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .replacingOccurrences(of: ":", with: "")
            guard hex.utf8.count == 64, hex.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
            else { throw AccountServerTrustError.invalidPin }
            pin = hex
            let remaining = query.filter { $0.name.lowercased() != "pin" }
            parts.queryItems = remaining.isEmpty ? nil : remaining
        }
        guard let url = parts.url else { throw AccountAuthError.invalidUrl }
        self.configuredURL = configuredURL
        self.url = url
        authority = "\(host):\(parts.port ?? (scheme == "https" ? 443 : 80))"
    }
}

enum AccountServerTrustError: LocalizedError {
    case invalidPin
    case invalidCertificate
    case keychain(OSStatus)
    case mismatch(expected: String, actual: String)

    var errorDescription: String? {
        switch self {
        case .invalidPin:
            "服务器地址的 pin 必须是 64 位十六进制 SHA-256 指纹，并使用 HTTPS。"
        case .invalidCertificate:
            "无法验证服务器证书。请检查证书的主机名、有效期和用途。"
        case .keychain(let status):
            "无法访问 Keychain 中的服务器证书指纹（\(status)）。请解锁登录钥匙串后重试。"
        case .mismatch(let expected, let actual):
            "服务器证书指纹不一致（预期 \(expected.prefix(16))，收到 \(actual.prefix(16))）。可能存在中间人攻击。请向管理员核对完整指纹；确认更换后可更新 URL 的 pin，或在钥匙串访问中删除该服务器的证书指纹。"
        }
    }
}

enum AccountServerTrust {
    static func fingerprint(certificateDER: Data) throws -> String {
        let certificate = try DER.parse(Array(certificateDER))
        guard certificate.identifier == .sequence, case .constructed(let nodes) = certificate.content else {
            throw AccountServerTrustError.invalidCertificate
        }
        var certificateFields = nodes.makeIterator()
        guard let tbs = certificateFields.next(), tbs.identifier == .sequence,
              case .constructed(let fields) = tbs.content
        else { throw AccountServerTrustError.invalidCertificate }
        var fieldsIterator = fields.makeIterator()
        guard let first = fieldsIterator.next() else { throw AccountServerTrustError.invalidCertificate }
        // TBSCertificate 可带版本号，SPKI 紧随 subject 字段。使用证书中的原始 DER 字节。
        if first.identifier != .integer { _ = fieldsIterator.next() }
        for _ in 0..<4 { _ = fieldsIterator.next() }
        guard let spki = fieldsIterator.next(), spki.identifier == .sequence else {
            throw AccountServerTrustError.invalidCertificate
        }
        return SHA256.hash(data: Data(spki.encodedBytes)).map { String(format: "%02x", $0) }.joined()
    }

    static func match(expected: String, actual: String) throws {
        guard actual == expected else { throw AccountServerTrustError.mismatch(expected: expected, actual: actual) }
    }

    static func pinToEnroll(stored: String?, received: String) throws -> String? {
        guard let stored else { return received }
        try match(expected: stored, actual: received)
        return nil
    }
}

struct AccountServerPinStore {
    let authority: String

    var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "KenFutRemote HTTPS certificate",
         kSecAttrAccount as String: authority]
    }

    func enroll(_ fingerprint: String) throws {
        var item = query
        item[kSecValueData as String] = Data(fingerprint.utf8)
        let status = SecItemAdd(item as CFDictionary, nil)
        if status == errSecDuplicateItem, let expected = try read() {
            try AccountServerTrust.match(expected: expected, actual: fingerprint)
        } else if status != errSecSuccess {
            throw AccountServerTrustError.keychain(status)
        }
    }

    func read() throws -> String? {
        var lookup = query
        lookup[kSecReturnData as String] = true
        var result: CFTypeRef?
        let status = SecItemCopyMatching(lookup as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data, let pin = String(data: data, encoding: .utf8) else {
            throw AccountServerTrustError.keychain(status == errSecSuccess ? errSecDecode : status)
        }
        return pin
    }
}

final class AccountServerTransport: @unchecked Sendable {
    private struct SessionKey: Hashable {
        let authority: String
        let pin: String?
    }

    private let lock = NSLock()
    private var sessions: [SessionKey: URLSession] = [:]

    func data(for request: URLRequest) async throws -> (Data, URLResponse) {
        guard let configuredURL = request.url else { throw AccountAuthError.invalidUrl }
        let server = try AccountServerURL(configuredURL.absoluteString)
        let key = SessionKey(authority: server.authority, pin: server.pin)
        // 各 pin 使用独立连接池，避免复用按另一组信任条件建立的连接。
        let session = lock.withLock {
            if let existing = sessions[key] { return existing }
            let configuration = URLSessionConfiguration.ephemeral
            configuration.tlsMinimumSupportedProtocolVersion = .TLSv12
            let session = URLSession(configuration: configuration)
            sessions[key] = session
            return session
        }
        var wireRequest = request
        wireRequest.url = server.url
        let delegate = TrustDelegate(server: server)
        do {
            return try await session.data(for: wireRequest, delegate: delegate)
        } catch {
            throw delegate.validationError ?? error
        }
    }

    deinit {
        for session in sessions.values { session.finishTasksAndInvalidate() }
    }

    private final class TrustDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
        private let server: AccountServerURL
        private let lock = NSLock()
        private var failure: (any Error)?

        init(server: AccountServerURL) { self.server = server }

        var validationError: (any Error)? { lock.withLock { failure } }

        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest) async -> URLRequest? {
            nil
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge) async
            -> (URLSession.AuthChallengeDisposition, URLCredential?) {
            guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
                  let trust = challenge.protectionSpace.serverTrust
            else { return (.performDefaultHandling, nil) }
            do {
                let store = AccountServerPinStore(authority: server.authority)
                let storedPin = try server.pin ?? store.read()
                let systemTrusted = SecTrustEvaluateWithError(trust, nil)
                if systemTrusted && storedPin == nil { return (.performDefaultHandling, nil) }
                guard let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first else {
                    throw AccountServerTrustError.invalidCertificate
                }
                let fingerprint = try AccountServerTrust.fingerprint(certificateDER: SecCertificateCopyData(leaf) as Data)
                let firstSeen = try AccountServerTrust.pinToEnroll(stored: storedPin, received: fingerprint)
                if !systemTrusted {
                    // 允许自签名证书用于 IP 地址。受信 CA 证书的主机名错误需要显式 pin。
                    guard SecTrustSetPolicies(trust, SecPolicyCreateSSL(true, nil)) == errSecSuccess,
                          storedPin != nil || !SecTrustEvaluateWithError(trust, nil)
                    else {
                        throw AccountServerTrustError.invalidCertificate
                    }
                    try Self.evaluatePinnedCertificate(leaf, trust: trust)
                }
                if let firstSeen { try store.enroll(firstSeen) }
                return (.useCredential, URLCredential(trust: trust))
            } catch {
                lock.withLock { failure = error }
                return (.cancelAuthenticationChallenge, nil)
            }
        }

        private static func evaluatePinnedCertificate(_ leaf: SecCertificate, trust: SecTrust) throws {
            guard SecTrustSetAnchorCertificates(trust, [leaf] as CFArray) == errSecSuccess else {
                throw AccountServerTrustError.invalidCertificate
            }
            var error: CFError?
            if SecTrustEvaluateWithError(trust, &error) { return }
            // 自签名证书可省略 EKU。保留 X.509 校验，并拒绝明确限制为其他用途的证书。
            guard let error, CFErrorGetCode(error) == Int(errSecInvalidExtendedKeyUsage),
                  let values = SecCertificateCopyValues(leaf, [kSecOIDExtendedKeyUsage] as CFArray, nil) as? [String: Any],
                  values[kSecOIDExtendedKeyUsage as String] == nil,
                  SecTrustSetPolicies(trust, SecPolicyCreateBasicX509()) == errSecSuccess,
                  SecTrustEvaluateWithError(trust, nil)
            else { throw AccountServerTrustError.invalidCertificate }
        }
    }
}
