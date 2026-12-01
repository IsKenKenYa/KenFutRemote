// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Live LAN Direct IP (:52888) QUIC/TLS 1.3 SPKI TOFU + 6-digit passcode bootstrap via `kfrd`.

import Foundation
import SwiftUI

private struct LanBootstrapResponseDTO: Decodable, Sendable {
    let accepted: Bool
    let host_display_name: String
    let host_platform: String
    let gamestream_port: UInt16
    let spki_sha256_hex: String
    let session_id: String?
    let reason: String?
}

struct RemoteAssistView: View {
    @Bindable var store: AppStore
    @State private var targetAddress = "127.0.0.1:52888"
    @State private var passcode = ""
    @State private var isConnecting = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?
    @State private var lastVerifiedResponse: LanBootstrapResponseDTO?
    @State private var pinnedFingerprint: String?

    private static let tofuDefaultsKey = "org.kenfutremote.lanDirectTofuPins.v1"

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text("局域网直连（LAN Direct IP · QUIC/TLS 1.3）")
                            .font(.headline)
                        Spacer()
                        Text("UDP :52888")
                            .font(.caption.monospacedDigit())
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(.quaternary, in: Capsule())
                    }
                    Text("无需公网服务器，直接通过 QUIC + TLS 1.3 SPKI SHA-256 TOFU 指纹固定与 6 位口令连接局域网内的 Windows / macOS 被控端。")
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    HStack(spacing: 10) {
                        TextField("主机地址（如 192.168.1.20:52888）", text: $targetAddress)
                            .textFieldStyle(.roundedBorder)
                            .onChange(of: targetAddress) { _, _ in
                                refreshStoredPin()
                            }
                        TextField("6 位口令", text: $passcode)
                            .textFieldStyle(.roundedBorder)
                            .frame(width: 110)
                        Button {
                            Task { await performLanDirectBootstrap() }
                        } label: {
                            if isConnecting {
                                ProgressView().controlSize(.small)
                            } else {
                                Text("直连引导")
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(isConnecting || trimmedPasscode.count != 6)
                    }

                    if let pin = pinnedFingerprint {
                        HStack(spacing: 8) {
                            Image(systemName: "checkmark.shield.fill")
                                .foregroundStyle(.green)
                            Text("已固定 TOFU 指纹：\(pin.prefix(16))…\(pin.suffix(8))")
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                            Spacer()
                            Button("清除指纹") {
                                clearStoredPin(for: normalizedEndpointKey)
                                refreshStoredPin()
                            }
                            .controlSize(.mini)
                            .buttonStyle(.bordered)
                        }
                        .padding(8)
                        .background(Color.green.opacity(0.08), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    }
                }
                .padding(20)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
                )

                if let banner = statusBanner {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 8) {
                            Image(systemName: banner.isError ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                                .foregroundStyle(banner.isError ? .orange : .green)
                            Text(banner.title)
                                .font(.system(size: 13.5, weight: .semibold))
                        }
                        Text(banner.detail)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)

                        if let verified = lastVerifiedResponse, verified.accepted {
                            HStack(spacing: 10) {
                                Button("添加到设备列表并选中") {
                                    addVerifiedHostToStore(verified)
                                }
                                .buttonStyle(.borderedProminent)
                                .controlSize(.small)
                            }
                            .padding(.top, 4)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
                    .background(
                        (banner.isError ? Color.orange : Color.green).opacity(0.10),
                        in: RoundedRectangle(cornerRadius: 12, style: .continuous)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .stroke((banner.isError ? Color.orange : Color.green).opacity(0.30), lineWidth: 0.8)
                    )
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text("被控端快速启动命令（Windows / macOS 通用）")
                        .font(.system(size: 12.5, weight: .semibold))
                    Text("kfrd --lan-direct-bind 0.0.0.0:52888 --lan-direct-passcode 001234 --lan-direct-cert cert.pem --lan-direct-key key.pem --skip-host-check")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(nsColor: .controlBackgroundColor).opacity(0.7), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
            .padding(28)
            .frame(maxWidth: 760)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            refreshStoredPin()
        }
    }

    private var trimmedAddress: String {
        targetAddress.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var trimmedPasscode: String {
        passcode.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var normalizedEndpointKey: String {
        let addr = trimmedAddress
        if addr.contains(":") { return addr }
        return "\(addr):52888"
    }

    private func performLanDirectBootstrap() async {
        guard trimmedPasscode.count == 6, trimmedPasscode.allSatisfy(\.isNumber) else {
            statusBanner = (true, "口令格式无效", "请输入被控端显示的 6 位纯数字连接口令。")
            return
        }
        guard let kfrdPath = Self.locateKfrdBinary() else {
            statusBanner = (
                true,
                "未找到 kfrd 守护进程二进制",
                "请先执行 `cargo build --release -p kfr-daemon --bin kfrd` 编译 kfrd，或将其随应用打包到 Contents/MacOS/kfrd。"
            )
            return
        }

        isConnecting = true
        lastVerifiedResponse = nil
        defer { isConnecting = false }

        let endpoint = trimmedAddress
        let endpointKey = normalizedEndpointKey
        let code = trimmedPasscode
        let existingPin = loadStoredPin(for: endpointKey)

        let result = await Task.detached(priority: .userInitiated) {
            Self.runKfrdBootstrap(
                kfrdPath: kfrdPath,
                endpoint: endpoint,
                passcode: code,
                storedPin: existingPin
            )
        }.value

        switch result {
        case .success(let response):
            lastVerifiedResponse = response
            if response.accepted {
                saveStoredPin(response.spki_sha256_hex, for: endpointKey)
                refreshStoredPin()
                statusBanner = (
                    false,
                    "TLS 1.3 SPKI TOFU 校验通过：已连接到 \(response.host_display_name)",
                    "平台：\(response.host_platform) · GameStream 端口：:\(response.gamestream_port) · Session：\(response.session_id ?? "-") · SPKI：\(response.spki_sha256_hex)"
                )
            } else {
                let reasonText: String = switch response.reason {
                case "incorrect_passcode": "6 位连接口令错误，请核对被控端屏幕上的口令。"
                case "rate_limited": "连续错误次数过多，已被被控端限流锁定 30 秒。"
                default: response.reason ?? "被控端拒绝了引导请求。"
                }
                statusBanner = (true, "引导被拒绝", reasonText)
            }
        case .failure(let error):
            let detail = error.localizedDescription
            if detail.localizedCaseInsensitiveContains("SPKI mismatch") {
                statusBanner = (
                    true,
                    "安全告警：远端证书指纹（SPKI）发生变化！",
                    "当前主机证书与已固定的 TOFU 指纹不匹配，已阻止发送口令。若确认主机重新生成了证书，请点击上方「清除指纹」后重试。\n详情：\(detail)"
                )
            } else {
                statusBanner = (true, "局域网直连引导失败", detail)
            }
        }
    }

    private func addVerifiedHostToStore(_ response: LanBootstrapResponseDTO) {
        let hostIp = trimmedAddress.split(separator: ":").first.map(String.init) ?? trimmedAddress
        let platform = DevicePlatform(rawValue: response.host_platform) ?? .windows
        let item = DeviceItem(
            id: "lan-\(hostIp)-\(response.gamestream_port)",
            displayName: response.host_display_name,
            platform: platform,
            isOnline: true,
            route: .l1DirectUdp,
            observedAddress: "\(hostIp):\(response.gamestream_port)",
            resolutionHint: "LAN Direct · TOFU 已认证"
        )
        store.registerLanDirectDevice(item)
    }

    private func refreshStoredPin() {
        pinnedFingerprint = loadStoredPin(for: normalizedEndpointKey)
    }

    private func loadStoredPin(for key: String) -> String? {
        let map = UserDefaults.standard.dictionary(forKey: Self.tofuDefaultsKey) as? [String: String]
        return map?[key]
    }

    private func saveStoredPin(_ pin: String, for key: String) {
        var map = (UserDefaults.standard.dictionary(forKey: Self.tofuDefaultsKey) as? [String: String]) ?? [:]
        map[key] = pin
        UserDefaults.standard.set(map, forKey: Self.tofuDefaultsKey)
    }

    private func clearStoredPin(for key: String) {
        var map = (UserDefaults.standard.dictionary(forKey: Self.tofuDefaultsKey) as? [String: String]) ?? [:]
        map.removeValue(forKey: key)
        UserDefaults.standard.set(map, forKey: Self.tofuDefaultsKey)
    }

    private static func locateKfrdBinary() -> String? {
        let fm = FileManager.default
        var candidates: [String] = []
        if let bundleExecDir = Bundle.main.executableURL?.deletingLastPathComponent() {
            candidates.append(bundleExecDir.appendingPathComponent("kfrd").path)
            // Walk up from `apps/macos/.build/KenFutRemote.app/Contents/MacOS` to workspace `target/`.
            let repoRoot = bundleExecDir
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
                .deletingLastPathComponent()
            candidates.append(repoRoot.appendingPathComponent("target/release/kfrd").path)
            candidates.append(repoRoot.appendingPathComponent("target/debug/kfrd").path)
        }
        candidates.append("/usr/local/bin/kfrd")
        candidates.append("/opt/homebrew/bin/kfrd")

        for path in candidates where fm.isExecutableFile(atPath: path) {
            return path
        }
        return nil
    }

    nonisolated private static func runKfrdBootstrap(
        kfrdPath: String,
        endpoint: String,
        passcode: String,
        storedPin: String?
    ) -> Result<LanBootstrapResponseDTO, Error> {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: kfrdPath)
        var args = [
            "--lan-direct-connect", endpoint,
            "--platform", "macos",
        ]
        if let storedPin, !storedPin.isEmpty {
            args.append(contentsOf: ["--lan-direct-pin", storedPin])
        }
        process.arguments = args
        // Pass the 6-digit passcode via environment variable so it never leaks into `ps aux` argv.
        var env = ProcessInfo.processInfo.environment
        env["KFR_LAN_DIRECT_PASSCODE"] = passcode
        process.environment = env

        let stdoutPipe = Pipe()
        let stderrPipe = Pipe()
        process.standardOutput = stdoutPipe
        process.standardError = stderrPipe

        do {
            try process.run()
            process.waitUntilExit()
        } catch {
            return .failure(error)
        }

        let outData = stdoutPipe.fileHandleForReading.readDataToEndOfFile()
        let errData = stderrPipe.fileHandleForReading.readDataToEndOfFile()
        let errText = String(data: errData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""

        guard process.terminationStatus == 0 else {
            let msg = errText.isEmpty ? "kfrd 退出码 \(process.terminationStatus)" : errText
            return .failure(NSError(domain: "KenFutRemote.LanDirect", code: Int(process.terminationStatus), userInfo: [
                NSLocalizedDescriptionKey: msg,
            ]))
        }

        do {
            let dto = try JSONDecoder().decode(LanBootstrapResponseDTO.self, from: outData)
            return .success(dto)
        } catch {
            return .failure(error)
        }
    }
}
