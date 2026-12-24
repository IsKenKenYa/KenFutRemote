// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import SwiftUI

struct StreamConnectionQualityPanel: View {
    let isLocalMacLoopback: Bool
    let routeLabel: String
    let rdStats: KfrRdSessionStats?
    let measuredRenderFps: Double
    let measuredCaptureFps: Double
    let displayRefreshHz: Double
    let measuredGpuMs: Double
    var measuredRenderMs: Double = 0
    let coalescedDrops: Int
    let captureWidth: Int
    let captureHeight: Int
    let pixelFormatLabel: String

    let service: KfrRdService
    let peerId: String?
    let sessionHandle: UInt64?
    var onPersistTransportMode: ((StreamTransportMode) -> Void)? = nil

    @Environment(\.locale) private var locale
    @State private var transport: StreamTransportMode?
    @State private var bitrate: KfrRdStreamBitrateSetting?
    @State private var isSaving = false
    @State private var transportError: String?
    @State private var transportNotice: String?
    @State private var bitrateError: String?
    @State private var bitrateNotice: String?

    nonisolated static let reconnectTransportNotice = "已保存传输协议，下次重连生效"

    private var capabilities: KfrRdSessionCapabilities {
        rdStats?.capabilities ?? .rustdeskDefault
    }

    private var receivedFps: Double? {
        if !isLocalMacLoopback, let rx = rdStats?.rxFps, rx > 0 {
            return Double(rx)
        }
        return positive(rdStats?.fps ?? measuredCaptureFps)
    }

    private var effectiveRenderMs: Double? {
        positive(measuredRenderMs > 0 ? measuredRenderMs : measuredGpuMs)
    }

    private var resolutionLabel: String {
        let width = rdStats.flatMap { $0.width > 0 ? Int($0.width) : nil } ?? captureWidth
        let height = rdStats.flatMap { $0.height > 0 ? Int($0.height) : nil } ?? captureHeight
        return width > 0 && height > 0 ? "\(width) × \(height)" : "—"
    }

    private var legacyBitrate: Double? {
        guard let kbps = rdStats?.bitrateKbps, kbps > 0 else { return nil }
        return kbps / 1000.0
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("连接质量").font(.headline)
                Spacer()
                Text(routeLabel)
                    .font(.caption.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(.quaternary, in: Capsule())
            }
            Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 5) {
                if let engine = rdStats?.engineLabel {
                    metric("串流引擎", engine)
                }
                metric("RTT", format(rdStats?.rttMs ?? (isLocalMacLoopback ? 0 : nil), "%.0f ms"))
                metric("接收帧率", format(receivedFps, "%.0f FPS"))
                if let decodeLabel = Self.formattedDecodeFps(rdStats?.decodeFps, isLocalMacLoopback: isLocalMacLoopback) {
                    metric("解码帧率", decodeLabel)
                }
                metric("渲染帧率", format(positive(measuredRenderFps), "%.0f FPS"))
                metric("渲染耗时", format(effectiveRenderMs, "%.2f ms"))
                metric("目标码率", format(rdStats?.targetBitrateMbps ?? legacyBitrate, "%.1f Mbps"))
                metric("实际码率", format(rdStats?.actualBitrateMbps ?? legacyBitrate, "%.1f Mbps"))
                if !isLocalMacLoopback {
                    metric("码率上限", Self.formatCeiling(rdStats?.effectiveCeilingMbps, reason: rdStats?.ceilingReason))
                }
                metric("分辨率", resolutionLabel)
                metric("编码", rdStats.flatMap { $0.codec.isEmpty ? nil : $0.codec }
                       ?? (isLocalMacLoopback ? "\(pixelFormatLabel) · ScreenCaptureKit" : pixelFormatLabel))
                if !isLocalMacLoopback {
                    metric("FEC 恢复率", Self.formatFecRecoveryRate(rdStats?.fecRecoveryRate, locale: locale))
                }
                metric("显示刷新率", format(rdStats?.displayRefreshHz.map(Double.init) ?? positive(displayRefreshHz), "%.0f Hz"))
                metric("合并丢帧", "\(coalescedDrops)")
            }
            if let sessionHandle {
                Divider()
                qualityControls(sessionHandle)
            }
        }
        .padding(14)
        .frame(width: 292)
        .task(id: sessionHandle) { await loadSettings() }
    }

    private func metric(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(.secondary)
            Text(value).monospacedDigit()
        }
        .font(.caption)
    }

    private func positive(_ value: Double) -> Double? { value > 0 ? value : nil }

    private func format(_ value: Double?, _ pattern: String) -> String {
        guard let value else { return "—" }
        return String(format: pattern, value)
    }

    nonisolated static func formattedDecodeFps(_ decodeFps: Int?, isLocalMacLoopback: Bool) -> String? {
        guard !isLocalMacLoopback, let decodeFps, decodeFps > 0 else { return nil }
        return "\(decodeFps) FPS"
    }

    nonisolated static func effectiveTransportSessionHandle(
        liveTransportSwitch: Bool,
        sessionHandle: UInt64
    ) -> UInt64? {
        liveTransportSwitch ? sessionHandle : nil
    }

    nonisolated static func formatCeiling(_ mbps: UInt32?, reason: String?) -> String {
        guard let mbps else { return "—" }
        let label = switch reason {
        case "usb_wired": String(localized: "USB 直连")
        case "lan_direct": String(localized: "局域网直连")
        case "public_relay_cap": String(localized: "公网中继")
        case "direct_cap": String(localized: "直连限速")
        default: ""
        }
        return label.isEmpty ? "\(mbps) Mbps" : "\(mbps) Mbps · \(label)"
    }

    nonisolated static func formatFecRecoveryRate(_ rate: Double?, locale: Locale) -> String {
        guard let rate else { return "—" }
        return rate.formatted(.percent.precision(.fractionLength(1)).locale(locale))
    }

    nonisolated static func bitrateClampHint(requested: UInt32?, ceiling: UInt32?, reason: String?) -> String? {
        guard let requested, let ceiling, requested > ceiling else { return nil }
        if reason == "public_relay_cap" || reason == "direct_cap" {
            return String(localized: "当前路径上限为 \(ceiling) Mbps，使用局域网或 USB 直连可提高上限。")
        }
        return String(localized: "当前路径上限为 \(ceiling) Mbps。")
    }

    private func qualityControls(_ handle: UInt64) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            let transportSuffix = capabilities.liveTransportSwitch ? "" : "（重连生效）"
            Picker("传输协议", selection: Binding(get: { transport }, set: { mode in
                if let mode { changeTransport(mode, handle: handle) }
            })) {
                if transport == nil { Text("—").tag(nil as StreamTransportMode?) }
                ForEach(StreamTransportMode.allCases, id: \.self) { mode in
                    Text("\(mode.displayName)\(transportSuffix)").tag(Optional(mode))
                }
            }
            .disabled(transport == nil || isSaving)
            .help(capabilities.liveTransportSwitch ? "调整当前会话传输协议" : "当前引擎修改传输协议将保存并在下次重连后生效")
            if !capabilities.liveTransportSwitch && transportNotice == nil {
                Text("当前高刷引擎调整传输协议将在下次重连后生效。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let transportNotice {
                Text(transportNotice)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let transportError { Text(transportError).font(.caption).foregroundStyle(CcPalette.danger) }

            let reconnectSuffix = capabilities.liveBitrateSwitch ? "" : "（重连生效）"
            Picker("目标码率", selection: Binding(get: { bitrate?.bitrateMbps }, set: { value in
                if let value { changeBitrate(value, handle: handle) }
            })) {
                if let current = bitrate?.bitrateMbps {
                    if StreamBitratePreset(rawValue: current) == nil {
                        Text("\(StreamBitratePreset.label(for: current))\(reconnectSuffix)").tag(Optional(current))
                    }
                } else {
                    Text("—").tag(nil as UInt32?)
                }
                ForEach(StreamBitratePreset.allCases, id: \.self) { preset in
                    Text("\(preset.displayName)\(reconnectSuffix)").tag(Optional(preset.rawValue))
                }
            }
            .disabled(bitrate == nil || isSaving)
            .help(capabilities.liveBitrateSwitch ? "调整当前会话目标码率" : "当前引擎修改码率将保存并在下次重连后生效")
            if !capabilities.liveBitrateSwitch && bitrateNotice == nil {
                Text("当前高刷引擎调整码率将在下次重连后生效。")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let bitrateNotice {
                Text(bitrateNotice)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let hint = Self.bitrateClampHint(
                requested: bitrate?.bitrateMbps,
                ceiling: rdStats?.effectiveCeilingMbps,
                reason: rdStats?.ceilingReason
            ) {
                Text(hint).font(.caption).foregroundStyle(.secondary)
            }
            if let bitrateError { Text(bitrateError).font(.caption).foregroundStyle(CcPalette.danger) }
        }
        .pickerStyle(.menu)
    }

    private func loadSettings() async {
        guard sessionHandle != nil else { return }
        transport = nil
        bitrate = nil
        transportError = nil
        transportNotice = nil
        bitrateError = nil
        bitrateNotice = nil
        do {
            let setting = try await service.getTransportMode()
            guard !Task.isCancelled else { return }
            transport = setting.mode
        } catch {
            guard !Task.isCancelled else { return }
            transportError = "无法读取传输协议，请检查连接组件版本。"
        }
        do {
            let setting = try await service.getStreamBitrate()
            guard !Task.isCancelled else { return }
            bitrate = setting
        } catch {
            guard !Task.isCancelled else { return }
            bitrateError = "无法读取码率，请检查连接组件版本。"
        }
    }

    private func changeTransport(_ mode: StreamTransportMode, handle: UInt64) {
        guard mode != transport, !isSaving else { return }
        let liveSwitch = capabilities.liveTransportSwitch
        let previous = transport
        transport = mode
        isSaving = true
        transportError = nil
        transportNotice = nil
        Task {
            defer { isSaving = false }
            do {
                // 不支持实时切换传输协议的引擎（如 Moonlight）只持久化偏好，不向当前会话下发实时控制命令。
                let saved = try await service.setTransportMode(
                    mode,
                    peerId: peerId,
                    sessionHandle: Self.effectiveTransportSessionHandle(
                        liveTransportSwitch: liveSwitch,
                        sessionHandle: handle
                    )
                ).mode
                transport = saved
                onPersistTransportMode?(saved)
                if !liveSwitch {
                    transportNotice = Self.reconnectTransportNotice
                }
            } catch {
                transport = previous
                transportError = "无法切换传输协议，已恢复原设置。"
            }
        }
    }

    private func changeBitrate(_ value: UInt32, handle: UInt64) {
        guard let previous = bitrate, value != previous.bitrateMbps, !isSaving else { return }
        let liveSwitch = capabilities.liveBitrateSwitch
        bitrate = KfrRdStreamBitrateSetting(bitrateMbps: value, chroma444: previous.chroma444, ok: nil)
        isSaving = true
        bitrateError = nil
        bitrateNotice = nil
        Task {
            defer { isSaving = false }
            do {
                // 不支持实时切码率的引擎（如 Moonlight）只持久化偏好，避免对当前会话发起无效实时控制。
                self.bitrate = try await service.setStreamBitrate(
                    value,
                    chroma444: previous.chroma444,
                    peerId: peerId,
                    sessionHandle: liveSwitch ? handle : nil
                )
                if !liveSwitch {
                    bitrateNotice = "已保存码率偏好（\(StreamBitratePreset.label(for: value))），重连后生效。"
                }
            } catch {
                self.bitrate = previous
                bitrateError = "无法调整码率，已恢复原设置。"
            }
        }
    }
}

struct StreamQualityBadge: View {
    let label: String
    @Binding var showQualityPanel: Bool
    let qualityPanel: StreamConnectionQualityPanel

    private var displayLabel: String {
        if qualityPanel.rdStats?.engineFallbackReason != nil,
           let engineLabel = qualityPanel.rdStats?.engineLabel {
            return "\(label) · \(engineLabel)"
        }
        return label
    }

    var body: some View {
        Button {
            showQualityPanel.toggle()
        } label: {
            HStack(spacing: 4) {
                Text(displayLabel).lineLimit(1)
                Image(systemName: "chevron.down").font(.system(size: 8, weight: .semibold))
            }
            .font(CcType.footnote)
            .foregroundStyle(CcPalette.overlayText)
            .padding(.horizontal, 7)
            .frame(height: 22)
            .background(CcPalette.overlayBtn, in: Capsule())
        }
        .buttonStyle(.plain)
        .help(qualityPanel.rdStats?.engineLabel ?? "连接质量")
        .accessibilityLabel(["连接质量", label, qualityPanel.rdStats?.engineLabel].compactMap { $0 }.joined(separator: "，"))
        .popover(isPresented: $showQualityPanel, arrowEdge: .bottom) { qualityPanel }
    }
}
