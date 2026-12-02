// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Dual-mode Remote Assist: consumer-friendly Device ID + temp/custom passcode ergonomics,
// paired with decentralized zero-relay LAN Direct IP (:52888) QUIC/TLS 1.3 SPKI TOFU bootstrap.

import AppKit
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

private enum AssistPasscodePolicy: String, CaseIterable, Identifiable {
    case temporaryOnly = "仅使用临时验证码"
    case customOnly = "仅使用自定义验证码"
    case both = "同时使用两种验证码"

    var id: String { rawValue }
}

private enum RemoteAssistConnectMode: String, CaseIterable, Identifiable {
    case partnerId = "伙伴设备 ID"
    case lanDirect = "局域网直连 (:52888)"

    var id: String { rawValue }
}

struct RemoteAssistView: View {
    @Bindable var store: AppStore

    // Consumer-friendly local assist host controls (persisted in AppStore / Keychain, synced to kfrd :52888)
    @State private var localAssistId = RemoteAssistView.loadOrCreateAssistId()
    @State private var customCodeDraft = ""
    @State private var showCodePlaintext = true
    @State private var showCustomCodeSheet = false
    @State private var copiedToast = false

    // Outbound connect controls (Partner ID or Decentralized LAN Direct :52888)
    @State private var connectMode: RemoteAssistConnectMode = .lanDirect
    @State private var partnerDeviceId = ""
    @State private var partnerPasscode = ""
    @State private var lanPasscode = ""
    @State private var isConnecting = false
    @State private var statusBanner: (isError: Bool, title: String, detail: String)?
    @State private var lastVerifiedResponse: LanBootstrapResponseDTO?
    @State private var pinnedFingerprint: String?

    private static let tofuDefaultsKey = "com.iskenkenya.kfremote.lanDirectTofuPins.v1"
    private static let assistIdDefaultsKey = "com.iskenkenya.kfremote.localAssistId.v1"

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                localAssistCard
                outboundConnectCard

                if let banner = statusBanner {
                    statusResultCard(banner)
                }
            }
            .padding(28)
            .frame(maxWidth: 780)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            refreshStoredPin()
        }
        .sheet(isPresented: $showCustomCodeSheet) {
            customCodeEditorSheet
        }
    }

    // MARK: - Card 1: 本设备（零门槛协助 + 验证方式切换）

    private var localAssistCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("本设备（自动托管 kfrd :52888）")
                        .font(.system(size: 15, weight: .semibold))
                    Text(store.daemonStatusMessage)
                        .font(.caption)
                        .foregroundStyle(store.allowIncomingAssist ? .green : .secondary)
                }
                Spacer()
                Toggle(
                    "允许他人远程协助",
                    isOn: Binding(
                        get: { store.allowIncomingAssist },
                        set: { nextVal in
                            Task { await store.setIncomingAssistEnabled(nextVal) }
                        }
                    )
                )
                .toggleStyle(.switch)
                .controlSize(.small)
                .disabled(!store.permissions.isScreenCaptureGranted)
            }

            if !store.permissions.isScreenCaptureGranted {
                Text("提示：请先在「权限与安全」开启录屏权限，才能接受外部远程协助。")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }

            HStack(alignment: .top, spacing: 32) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("局域网直连地址（Windows / Mac 可直连）")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Text(store.localLanEndpoint)
                        .font(.system(size: 20, weight: .bold).monospacedDigit())
                        .textSelection(.enabled)
                    Text("设备 ID：\(formattedAssistId)")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.tertiary)
                        .textSelection(.enabled)
                }

                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 4) {
                        Text("验证方式：")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Menu {
                            ForEach(AssistPasscodePolicy.allCases) { policy in
                                Button {
                                    Task { await store.updatePasscodePolicy(policy.rawValue) }
                                } label: {
                                    if currentPolicy == policy {
                                        Label(policy.rawValue, systemImage: "checkmark")
                                    } else {
                                        Text(policy.rawValue)
                                    }
                                }
                            }
                            Divider()
                            Button("修改自定义验证码…") {
                                customCodeDraft = store.customAssistPasscode
                                showCustomCodeSheet = true
                            }
                        } label: {
                            HStack(spacing: 3) {
                                Text(currentPolicy.rawValue)
                                    .font(.caption.weight(.medium))
                                Image(systemName: "chevron.down")
                                    .font(.system(size: 9, weight: .semibold))
                            }
                            .foregroundStyle(.primary)
                        }
                        .menuStyle(.borderlessButton)
                        .fixedSize()
                    }

                    HStack(spacing: 8) {
                        Text(displayedPasscode)
                            .font(.system(size: 24, weight: .bold).monospacedDigit())
                            .foregroundStyle(store.allowIncomingAssist ? .primary : .secondary)

                        Button {
                            showCodePlaintext.toggle()
                        } label: {
                            Image(systemName: showCodePlaintext ? "eye" : "eye.slash")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help(showCodePlaintext ? "隐藏验证码" : "显示验证码")

                        Button {
                            Task { await store.rotateLocalPasscode() }
                        } label: {
                            Image(systemName: "arrow.clockwise")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .help("实时通过本地 IPC 轮换 6 位验证码")
                    }

                    if let spki = store.daemonStatus?.spki_sha256_hex, !spki.isEmpty {
                        Text("本机 SPKI：\(spki.prefix(16))…\(spki.suffix(8))")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.tertiary)
                    } else {
                        Text("开启开关后将自动生成持久 Ed25519 TLS 1.3 证书并同步 6 位口令。")
                            .font(.caption2)
                            .foregroundStyle(.tertiary)
                    }
                }

                Spacer()

                Button {
                    copyAssistInvite()
                } label: {
                    Text(copiedToast ? "已复制" : "复制并分享")
                        .font(.system(size: 12.5, weight: .medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
            }
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    // MARK: - Card 2: 远控伙伴设备 / 局域网去中心化直连 (:52888)

    private var outboundConnectCard: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("远控伙伴设备")
                    .font(.system(size: 15, weight: .semibold))
                Spacer()
                Picker("", selection: $connectMode) {
                    ForEach(RemoteAssistConnectMode.allCases) { mode in
                        Text(mode.rawValue).tag(mode)
                    }
                }
                .labelsHidden()
                .pickerStyle(.segmented)
                .frame(width: 260)
                .controlSize(.small)
            }

            if connectMode == .partnerId {
                Text("通过伙伴的【9 位设备 ID】与【6 位验证码】连接（优先 P2P 直连，不可达时自动经自建中继兜底）。")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                HStack(spacing: 10) {
                    TextField("请输入伙伴的设备 ID", text: $partnerDeviceId)
                        .textFieldStyle(.roundedBorder)
                    TextField("6 位验证码", text: $partnerPasscode)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 110)
                    Button("连接") {
                        statusBanner = (
                            false,
                            "已准备通过信令服务连接伙伴 \(partnerDeviceId)",
                            "请在「设置 → 网络」填写自建 kfr-server 地址与账号同步在线设备；若双方在同一局域网或 Tailscale/WireGuard 组网下，可切换到右侧「局域网直连 (:52888)」零服务器秒连。"
                        )
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(partnerDeviceId.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else {
                Text("去中心化无中转站直连：直接通过 UDP :52888（QUIC + TLS 1.3 SPKI SHA-256 TOFU 指纹锚定 + 6 位口令）连接局域网或 WireGuard/Tailscale 组网内的 Windows / macOS 主机。")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                HStack(spacing: 10) {
                    TextField(
                        "主机 IP（如 192.168.5.10:52888 或 Tailscale IP）",
                        text: Binding(
                            get: { store.lastLanTargetAddress },
                            set: { val in
                                store.lastLanTargetAddress = val
                                store.persistPreferences()
                                refreshStoredPin()
                            }
                        )
                    )
                    .textFieldStyle(.roundedBorder)
                    TextField("6 位口令", text: $lanPasscode)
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
                    .disabled(isConnecting || trimmedLanPasscode.count != 6)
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
        }
        .padding(20)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .stroke(Color.primary.opacity(0.08), lineWidth: 0.8)
        )
    }

    private func statusResultCard(_ banner: (isError: Bool, title: String, detail: String)) -> some View {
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
                Button("添加到设备列表并选中") {
                    addVerifiedHostToStore(verified)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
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

    private var customCodeEditorSheet: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("设置自定义 6 位验证码（安全存盘于 macOS Keychain）")
                .font(.headline)
            TextField("请输入 6 位数字验证码", text: $customCodeDraft)
                .textFieldStyle(.roundedBorder)
            HStack {
                Spacer()
                Button("取消") { showCustomCodeSheet = false }
                Button("保存") {
                    let digits = customCodeDraft.filter(\.isNumber)
                    if digits.count == 6 {
                        showCustomCodeSheet = false
                        Task { await store.updateCustomPasscode(digits) }
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(customCodeDraft.filter(\.isNumber).count != 6)
            }
        }
        .padding(20)
        .frame(width: 340)
    }

    // MARK: - Helpers

    private var currentPolicy: AssistPasscodePolicy {
        AssistPasscodePolicy(rawValue: store.passcodePolicyRaw) ?? .both
    }

    private var formattedAssistId: String {
        let raw = localAssistId.filter(\.isNumber)
        guard raw.count == 9 else { return localAssistId }
        let a = raw.prefix(3)
        let b = raw.dropFirst(3).prefix(3)
        let c = raw.suffix(3)
        return "\(a) \(b) \(c)"
    }

    private var displayedPasscode: String {
        let raw: String = switch currentPolicy {
        case .temporaryOnly: store.localTemporaryPasscode
        case .customOnly: store.customAssistPasscode.count == 6 ? store.customAssistPasscode : "未设置"
        case .both: store.localTemporaryPasscode
        }
        return showCodePlaintext ? raw : "••••••"
    }

    private func copyAssistInvite() {
        let codeToShare: String = switch currentPolicy {
        case .customOnly: store.customAssistPasscode.count == 6 ? store.customAssistPasscode : "未设置自定义验证码"
        case .temporaryOnly, .both: store.localTemporaryPasscode
        }
        let text = "KenFutRemote 远程协助\n局域网地址：\(store.localLanEndpoint)\n设备 ID：\(formattedAssistId)\n6 位验证码：\(codeToShare)"
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedToast = true
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(1.5))
            copiedToast = false
        }
    }

    private var trimmedAddress: String {
        store.lastLanTargetAddress.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var trimmedLanPasscode: String {
        lanPasscode.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var normalizedEndpointKey: String {
        let addr = trimmedAddress
        if addr.contains(":") { return addr }
        return "\(addr):52888"
    }

    private func performLanDirectBootstrap() async {
        guard trimmedLanPasscode.count == 6, trimmedLanPasscode.allSatisfy(\.isNumber) else {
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
        let code = trimmedLanPasscode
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
                case "incoming_disabled": "被控端尚未开启「允许他人远程协助」开关，请先在对方窗口中开启。"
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
            resolutionHint: "LAN Direct · TOFU 已认证 (:52889)",
            lanSessionId: response.session_id,
            lanSpkiPin: response.spki_sha256_hex,
            mediaPort: 52_889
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

    private static func loadOrCreateAssistId() -> String {
        if let saved = UserDefaults.standard.string(forKey: assistIdDefaultsKey), saved.count == 9 {
            return saved
        }
        let generated = String(format: "%09d", Int.random(in: 100_000_000...999_999_999))
        UserDefaults.standard.set(generated, forKey: assistIdDefaultsKey)
        return generated
    }

    private static func generateSixDigitCode() -> String {
        String(format: "%06d", Int.random(in: 0...999_999))
    }

    private static func locateKfrdBinary() -> String? {
        let fm = FileManager.default
        var candidates: [String] = []
        if let bundleExecDir = Bundle.main.executableURL?.deletingLastPathComponent() {
            candidates.append(bundleExecDir.appendingPathComponent("kfrd").path)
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
