// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Pure formatter and Smart Paste parser for one-click connection passcode packs.

import Foundation

public struct SmartPasteResult: Equatable, Sendable {
    public let endpoint: String?
    public let passcode: String?

    public var hasBoth: Bool {
        guard let endpoint, !endpoint.isEmpty, let passcode, passcode.count == 6 else {
            return false
        }
        return true
    }

    public init(endpoint: String?, passcode: String?) {
        self.endpoint = endpoint
        self.passcode = passcode
    }
}

public enum ConnectionPasscodePack {
    /// 生成一键分享连接口令包。
    public static func format(address: String, passcode: String) -> String {
        let cleanAddr = address.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanCode = passcode.trimmingCharacters(in: .whitespacesAndNewlines)
        return "KenFutRemote 连接地址: \(cleanAddr) | 验证码: \(cleanCode)"
    }

    /// 智能解析用户粘贴的连接文本，自动提取目标地址与 6 位数字验证码。
    /// 支持：
    /// - `KenFutRemote 连接地址: 192.168.5.9:52888 | 验证码: 123456`
    /// - 多行旧版格式（`局域网地址：...` / `Address: ...` + `验证码：...` / `Code: ...`）
    /// - `192.168.5.9:52888#123456` / `[::1]:52888#123456` / `192.168.5.9#123456`
    /// - `192.168.5.9:52888 123456` / `192.168.5.9 123456`
    public static func parseSmartPaste(_ raw: String) -> SmartPasteResult {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            return SmartPasteResult(endpoint: nil, passcode: nil)
        }

        // 1. 优先匹配 `endpoint#123456`（含 IPv6 `[::1]:52888#123456`）
        if let hashIdx = trimmed.lastIndex(of: "#") {
            let left = String(trimmed[..<hashIdx]).trimmingCharacters(in: .whitespacesAndNewlines)
            let right = String(trimmed[trimmed.index(after: hashIdx)...]).trimmingCharacters(in: .whitespacesAndNewlines)
            if isSixDigitCode(right), isLikelyEndpoint(left) {
                return SmartPasteResult(endpoint: left, passcode: right)
            }
        }

        // 2. 匹配标签化口令包（连接地址/局域网地址/Address + 验证码/Code）
        let labeledEndpoint = firstCapture(
            in: trimmed,
            pattern: #"(?:连接地址|局域网地址|Address)\s*[:：]\s*(\[[^\]]+\](?::\d{1,5})?|[A-Za-z0-9._-]+(?::\d{1,5})?)(?=$|[\s|,;])"#
        ).flatMap { isLikelyEndpoint($0) ? $0 : nil }
        let labeledCode = firstCapture(
            in: trimmed,
            pattern: #"(?:6\s*位验证码|验证码|Code)\s*[:：]\s*(\d{6})(?!\d)"#
        )
        if labeledEndpoint != nil || labeledCode != nil {
            return SmartPasteResult(endpoint: labeledEndpoint, passcode: labeledCode)
        }

        // 3. 匹配空白/竖线/逗号分隔的 `<endpoint> <6-digit-code>`
        let parts = trimmed
            .components(separatedBy: CharacterSet(charactersIn: " \t\r\n|,;"))
            .filter { !$0.isEmpty }
        if parts.count == 2 {
            if isLikelyEndpoint(parts[0]), isSixDigitCode(parts[1]) {
                return SmartPasteResult(endpoint: parts[0], passcode: parts[1])
            }
            if isSixDigitCode(parts[0]), isLikelyEndpoint(parts[1]) {
                return SmartPasteResult(endpoint: parts[1], passcode: parts[0])
            }
        }

        return SmartPasteResult(endpoint: nil, passcode: nil)
    }

    private static func isSixDigitCode(_ s: String) -> Bool {
        s.count == 6 && s.allSatisfy { $0.isASCII && $0.isNumber }
    }

    private static func isLikelyEndpoint(_ s: String) -> Bool {
        guard !s.isEmpty, s.count <= 253, !s.contains(" ") else { return false }
        if s.hasPrefix("[") {
            guard let closeBracket = s.firstIndex(of: "]") else { return false }
            let after = s[s.index(after: closeBracket)...]
            if after.isEmpty { return true }
            guard after.hasPrefix(":"), let port = UInt16(after.dropFirst()), port > 0 else { return false }
            return true
        }
        if let colon = s.lastIndex(of: ":") {
            let hostPart = s[..<colon]
            let portPart = s[s.index(after: colon)...]
            guard !hostPart.isEmpty, let port = UInt16(portPart), port > 0 else { return false }
            return hostPart.contains(".") || hostPart == "localhost"
        }
        return s.contains(".")
    }

    private static func firstCapture(in text: String, pattern: String) -> String? {
        guard let regex = try? NSRegularExpression(pattern: pattern, options: [.caseInsensitive]) else {
            return nil
        }
        let range = NSRange(text.startIndex..<text.endIndex, in: text)
        guard let match = regex.firstMatch(in: text, options: [], range: range),
              match.numberOfRanges >= 2,
              let captureRange = Range(match.range(at: 1), in: text)
        else {
            return nil
        }
        return String(text[captureRange]).trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

enum RecentAssistHistory {
    private static let defaultsKey = "kfr.recent_assist_endpoints"
    private static let maxCount = 6

    static func load() -> [String] {
        UserDefaults.standard.stringArray(forKey: defaultsKey) ?? []
    }

    static func record(_ endpoint: String) -> [String] {
        let trimmed = endpoint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return load() }
        var list = load().filter { $0.caseInsensitiveCompare(trimmed) != .orderedSame }
        list.insert(trimmed, at: 0)
        if list.count > maxCount {
            list = Array(list.prefix(maxCount))
        }
        UserDefaults.standard.set(list, forKey: defaultsKey)
        return list
    }
}
