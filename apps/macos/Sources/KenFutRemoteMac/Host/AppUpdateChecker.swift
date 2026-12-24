// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 内置 GitHub Releases 更新检查器，支持每 24 小时静默检查与手动检查下载。

import AppKit
import Foundation
import Observation

struct AppUpdateReleaseInfo: Equatable, Sendable {
    let version: String
    let title: String
    let releaseNotes: String
    let downloadURL: URL
    let releasePageURL: URL
    let isDmgAsset: Bool
}

@MainActor
@Observable
final class AppUpdateChecker {
    enum Status: Equatable, Sendable {
        case idle
        case checking
        case upToDate(latestVersion: String)
        case updateAvailable(AppUpdateReleaseInfo)
        case failed(String)
    }

    typealias DataFetcher = @Sendable (URLRequest) async throws -> (Data, URLResponse)

    nonisolated static let latestReleaseEndpoint = URL(
        string: "https://api.github.com/repos/IsKenKenYa/KenFutRemote/releases/latest"
    )!
    nonisolated static let lastUpdateCheckAtKey = "kfr.lastUpdateCheckAt"
    nonisolated static let autoCheckIntervalSeconds: TimeInterval = 24 * 60 * 60
    nonisolated static let requestTimeoutSeconds: TimeInterval = 8

    let currentVersion: String
    private(set) var status: Status = .idle
    private(set) var lastCheckedAt: Date?
    private(set) var isChecking = false

    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let fetchData: DataFetcher

    var availableUpdate: AppUpdateReleaseInfo? {
        if case .updateAvailable(let info) = status { return info }
        return nil
    }

    init(
        currentVersion: String? = nil,
        defaults: UserDefaults = .standard,
        fetchData: @escaping DataFetcher = { request in
            try await URLSession.shared.data(for: request)
        }
    ) {
        let bundleVersion = (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let resolved = currentVersion?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.currentVersion = (resolved?.isEmpty == false ? resolved : nil)
            ?? (bundleVersion?.isEmpty == false ? bundleVersion : nil)
            ?? "0.1.0"
        self.defaults = defaults
        self.fetchData = fetchData
        let timestamp = defaults.double(forKey: Self.lastUpdateCheckAtKey)
        if timestamp > 0 {
            lastCheckedAt = Date(timeIntervalSince1970: timestamp)
        }
    }

    func shouldAutoCheck(now: Date = Date()) -> Bool {
        guard let lastCheckedAt else { return true }
        return now.timeIntervalSince(lastCheckedAt) >= Self.autoCheckIntervalSeconds
    }

    func checkIfDue(now: Date = Date()) async {
        guard shouldAutoCheck(now: now) else { return }
        await performCheck(silent: true, now: now)
    }

    func checkNow(now: Date = Date()) async {
        await performCheck(silent: false, now: now)
    }

    func openDownloadPage() {
        guard let info = availableUpdate else { return }
        NSWorkspace.shared.open(info.downloadURL)
    }

    private func performCheck(silent: Bool, now: Date) async {
        guard !isChecking else { return }
        isChecking = true
        defer { isChecking = false }

        let previousStatus = status
        if !silent {
            status = .checking
        }

        var request = URLRequest(url: Self.latestReleaseEndpoint)
        request.httpMethod = "GET"
        request.timeoutInterval = Self.requestTimeoutSeconds
        request.cachePolicy = .reloadIgnoringLocalCacheData
        request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
        request.setValue("KenFutRemote-macOS/\(currentVersion)", forHTTPHeaderField: "User-Agent")

        do {
            let (data, response) = try await fetchData(request)
            guard let http = response as? HTTPURLResponse else {
                status = silent ? previousStatus : .failed("更新服务器返回了无效响应，请稍后重试。")
                return
            }

            if http.statusCode == 404 {
                recordCheckTimestamp(now)
                status = silent ? previousStatus : .upToDate(latestVersion: currentVersion)
                return
            }
            if http.statusCode == 403 || http.statusCode == 429 {
                status = silent ? previousStatus : .failed("更新检查请求过于频繁，请稍后再试。")
                return
            }
            guard (200...299).contains(http.statusCode) else {
                status = silent ? previousStatus : .failed("检查更新失败（HTTP \(http.statusCode)），请稍后重试。")
                return
            }

            guard let release = Self.parseRelease(from: data) else {
                status = silent ? previousStatus : .failed("无法解析更新信息，请前往发布页查看。")
                return
            }

            recordCheckTimestamp(now)
            if Self.compareSemVer(currentVersion, release.version) == .orderedAscending {
                status = .updateAvailable(release)
            } else {
                status = .upToDate(latestVersion: release.version)
            }
        } catch {
            status = silent ? previousStatus : .failed("无法连接更新服务器，请检查网络后重试。")
        }
    }

    private func recordCheckTimestamp(_ date: Date) {
        lastCheckedAt = date
        defaults.set(date.timeIntervalSince1970, forKey: Self.lastUpdateCheckAtKey)
    }

    /// 遵循 SemVer 2.0.0 规则比较版本号（支持 `v` 前缀、预发布标签与 `+build` 元数据）。
    nonisolated static func compareSemVer(_ lhs: String, _ rhs: String) -> ComparisonResult {
        let left = ParsedSemVer(lhs)
        let right = ParsedSemVer(rhs)

        let maxCore = max(left.core.count, right.core.count)
        for index in 0..<maxCore {
            let lValue = index < left.core.count ? left.core[index] : 0
            let rValue = index < right.core.count ? right.core[index] : 0
            if lValue != rValue {
                return lValue < rValue ? .orderedAscending : .orderedDescending
            }
        }

        switch (left.preRelease, right.preRelease) {
        case (nil, nil):
            return .orderedSame
        case (nil, .some):
            return .orderedDescending
        case (.some, nil):
            return .orderedAscending
        case (.some(let lParts), .some(let rParts)):
            let common = min(lParts.count, rParts.count)
            for index in 0..<common {
                let cmp = comparePreReleaseIdentifier(lParts[index], rParts[index])
                if cmp != .orderedSame { return cmp }
            }
            if lParts.count == rParts.count { return .orderedSame }
            return lParts.count < rParts.count ? .orderedAscending : .orderedDescending
        }
    }

    nonisolated static func parseRelease(from data: Data, preferredArch: String? = nil) -> AppUpdateReleaseInfo? {
        struct WireAsset: Decodable {
            let name: String
            let browserDownloadUrl: String

            private enum CodingKeys: String, CodingKey {
                case name
                case browserDownloadUrl = "browser_download_url"
            }
        }

        struct WireRelease: Decodable {
            let tagName: String
            let name: String?
            let body: String?
            let htmlUrl: String
            let assets: [WireAsset]?

            private enum CodingKeys: String, CodingKey {
                case name, body, assets
                case tagName = "tag_name"
                case htmlUrl = "html_url"
            }
        }

        guard let wire = try? JSONDecoder().decode(WireRelease.self, from: data) else {
            return nil
        }
        let version = wire.tagName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !version.isEmpty,
              let pageURL = validatedHTTPSURL(wire.htmlUrl) else {
            return nil
        }

        let archToken = preferredArch ?? currentArchitectureToken()
        let dmgAssets = (wire.assets ?? []).compactMap { asset -> (name: String, url: URL)? in
            guard asset.name.lowercased().hasSuffix(".dmg"),
                  let url = validatedHTTPSURL(asset.browserDownloadUrl) else { return nil }
            return (asset.name, url)
        }
        let matchedDmg = dmgAssets.first(where: { $0.name.lowercased().contains(archToken) })
            ?? dmgAssets.first(where: { $0.name.lowercased().contains("universal") })
            ?? dmgAssets.first

        let rawNotes = (wire.body ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let title = (wire.name?.trimmingCharacters(in: .whitespacesAndNewlines)).flatMap { $0.isEmpty ? nil : $0 }
            ?? version

        return AppUpdateReleaseInfo(
            version: version,
            title: title,
            releaseNotes: rawNotes,
            downloadURL: matchedDmg?.url ?? pageURL,
            releasePageURL: pageURL,
            isDmgAsset: matchedDmg != nil
        )
    }

    private nonisolated static func validatedHTTPSURL(_ raw: String) -> URL? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed),
              url.scheme?.lowercased() == "https",
              url.host?.isEmpty == false else {
            return nil
        }
        return url
    }

    private nonisolated static func currentArchitectureToken() -> String {
        #if arch(arm64)
        "arm64"
        #else
        "x86_64"
        #endif
    }

    private struct ParsedSemVer {
        let core: [Int]
        let preRelease: [String]?

        init(_ raw: String) {
            var trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.hasPrefix("v") || trimmed.hasPrefix("V") {
                trimmed.removeFirst()
            }
            // 忽略 SemVer 构建元数据（+...）。
            if let plusIndex = trimmed.firstIndex(of: "+") {
                trimmed = String(trimmed[..<plusIndex])
            }
            let corePart: String
            let prePart: String?
            if let dashIndex = trimmed.firstIndex(of: "-") {
                corePart = String(trimmed[..<dashIndex])
                let tail = String(trimmed[trimmed.index(after: dashIndex)...])
                prePart = tail.isEmpty ? nil : tail
            } else {
                corePart = trimmed
                prePart = nil
            }
            core = corePart.split(separator: ".").map { Int($0) ?? 0 }
            preRelease = prePart?.split(separator: ".").map(String.init)
        }
    }

    private nonisolated static func comparePreReleaseIdentifier(_ lhs: String, _ rhs: String) -> ComparisonResult {
        let lInt = lhs.allSatisfy(\.isASCII) && lhs.allSatisfy(\.isNumber) ? Int(lhs) : nil
        let rInt = rhs.allSatisfy(\.isASCII) && rhs.allSatisfy(\.isNumber) ? Int(rhs) : nil
        switch (lInt, rInt) {
        case (.some(let l), .some(let r)):
            if l == r { return .orderedSame }
            return l < r ? .orderedAscending : .orderedDescending
        case (.some, nil):
            return .orderedAscending
        case (nil, .some):
            return .orderedDescending
        case (nil, nil):
            if lhs == rhs { return .orderedSame }
            return lhs < rhs ? .orderedAscending : .orderedDescending
        }
    }
}
