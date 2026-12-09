// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// 串流窗口右侧边缘连接质量面板（收起时仅留 22×72pt 把手），遵循 kfr-design-system.html .perf 规范。

import SwiftUI

struct StreamConnectionQualityPanel: View {
    @Binding var isExpanded: Bool

    let isLocalMacLoopback: Bool
    let routeLabel: String
    let rdStats: KfrRdSessionStats?
    let liveTiming: MediaTimingSnapshotDTO?
    let measuredRenderFps: Double
    let measuredCaptureFps: Double
    let displayRefreshHz: Double
    let activeTargetFps: Int
    let activeBitrateKbps: UInt32
    let measuredGpuMs: Double
    let measuredEncodeMs: Double
    let coalescedDrops: Int
    let captureWidth: Int
    let captureHeight: Int
    let pixelFormatLabel: String

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var effectiveFps: Int {
        if measuredRenderFps > 0 { return Int(measuredRenderFps.rounded()) }
        return activeTargetFps
    }

    private var healthStatus: (label: String, color: Color) {
        if measuredRenderFps <= 0 { return ("等待中", CcPalette.warning) }
        if measuredRenderFps >= 55 && coalescedDrops == 0 { return ("流畅", CcPalette.overlayLiveDot) }
        if measuredRenderFps >= 25 { return ("良好", CcPalette.overlayLiveDot) }
        return ("波动", CcPalette.warning)
    }

    private var codecLabel: String {
        if let stats = rdStats, !stats.codec.isEmpty {
            return "\(stats.codec) · VideoToolbox"
        }
        return isLocalMacLoopback ? "NV12 · ScreenCaptureKit" : "\(pixelFormatLabel) · VideoToolbox"
    }

    private var resolutionLabel: String {
        let w = (rdStats?.width ?? 0) > 0 ? Int(rdStats!.width) : captureWidth
        let h = (rdStats?.height ?? 0) > 0 ? Int(rdStats!.height) : captureHeight
        guard w > 0, h > 0 else { return "—" }
        return "\(w)×\(h) · \(effectiveFps) Hz"
    }

    private var rttLabel: String {
        if let rtt = rdStats?.rttMs, rtt > 0 {
            return String(format: "%.0f ms", rtt)
        }
        if let timing = liveTiming, timing.samples > 0 {
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(timing.network.p50)) ms"
        }
        return isLocalMacLoopback ? "0 ms" : "—"
    }

    private var timingRowLabel: String {
        liveTiming.map { $0.samples > 0 ? "组装 P90" : "抖动" } ?? "抖动"
    }

    private var timingRowValue: String {
        if let timing = liveTiming, timing.samples > 0 {
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(timing.recv_to_assembly.p90)) ms"
        }
        return "—"
    }

    private var bitrateLabel: String {
        if let kbps = rdStats?.bitrateKbps, kbps > 0 {
            return String(format: "%.1f Mbps", kbps / 1000.0)
        }
        return String(format: "%.1f Mbps", Double(activeBitrateKbps) / 1000.0)
    }

    private var dropsLabel: String {
        let total = coalescedDrops + Int(liveTiming?.dropped ?? 0)
        return "\(total)"
    }

    private var decodeLabel: String {
        if let timing = liveTiming, timing.samples > 0 {
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(timing.decode.p50)) ms"
        }
        return "—"
    }

    private var renderLabel: String {
        if let timing = liveTiming, timing.samples > 0 {
            return "\(MediaTimingSnapshotDTO.formatUsAsMs(timing.render.p50)) ms"
        }
        return measuredGpuMs > 0 ? String(format: "%.2f ms", measuredGpuMs) : "—"
    }

    var body: some View {
        HStack(spacing: 0) {
            edgeHandle
            if isExpanded {
                qualityCard
                    .padding(.trailing, CcSpace.s3)
                    .transition(reduceMotion ? .opacity : .move(edge: .trailing).combined(with: .opacity))
            }
        }
        .animation(reduceMotion ? nil : CcMotion.easeSlow, value: isExpanded)
    }

    private var edgeHandle: some View {
        Button {
            isExpanded.toggle()
        } label: {
            VStack(spacing: 6) {
                Image(systemName: KfrIcon.activity.rawValue)
                    .font(.system(size: 13, weight: .medium))
                Image(systemName: isExpanded ? KfrIcon.chevronRight.rawValue : KfrIcon.chevronLeft.rawValue)
                    .font(.system(size: 10, weight: .semibold))
            }
            .foregroundStyle(CcPalette.overlayText)
            .frame(width: 22, height: 72)
            .background(
                CcPalette.overlayBg,
                in: UnevenRoundedRectangle(
                    topLeadingRadius: 10,
                    bottomLeadingRadius: 10,
                    bottomTrailingRadius: 0,
                    topTrailingRadius: 0
                )
            )
            .overlay {
                UnevenRoundedRectangle(
                    topLeadingRadius: 10,
                    bottomLeadingRadius: 10,
                    bottomTrailingRadius: 0,
                    topTrailingRadius: 0
                )
                .strokeBorder(CcPalette.overlayBorder, lineWidth: 1)
                .allowsHitTesting(false)
            }
        }
        .buttonStyle(.plain)
        .help(isExpanded ? "收起连接质量面板" : "展开连接质量面板")
        .accessibilityLabel(isExpanded ? "收起连接质量面板" : "展开连接质量面板")
    }

    private var qualityCard: some View {
        VStack(alignment: .leading, spacing: CcSpace.s2) {
            HStack(spacing: 6) {
                Image(systemName: KfrIcon.activity.rawValue)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(CcPalette.overlayText)
                Text("连接质量")
                    .font(CcType.footnoteMedium)
                    .foregroundStyle(CcPalette.overlayText)
                Spacer()
                Text(healthStatus.label)
                    .font(CcType.caption)
                    .foregroundStyle(healthStatus.color)
                    .padding(.horizontal, 8)
                    .frame(height: 20)
                    .background(healthStatus.color.opacity(0.16), in: Capsule())
            }

            metricRow("路径", routeLabel)
            metricRow("编码", codecLabel)
            metricRow("分辨率", resolutionLabel)

            overlayDivider

            metricRow("RTT", rttLabel)
            metricRow(timingRowLabel, timingRowValue)
            metricRow("码率", bitrateLabel)
            metricRow("丢帧", dropsLabel)

            overlayDivider

            metricRow("解码", decodeLabel)
            metricRow("呈现", renderLabel)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(width: 240)
        .modifier(CcGlassSurface(
            shape: RoundedRectangle(cornerRadius: CcRadius.card),
            tint: CcPalette.overlayBg,
            dark: true
        ))
    }

    private func metricRow(_ label: String, _ value: String) -> some View {
        HStack(spacing: CcSpace.s3) {
            Text(label)
                .font(CcType.caption)
                .foregroundStyle(CcPalette.overlayMuted)
            Spacer()
            Text(value)
                .font(CcType.captionMono.monospacedDigit())
                .foregroundStyle(CcPalette.overlayText)
                .lineLimit(1)
        }
    }

    private var overlayDivider: some View {
        Rectangle()
            .fill(CcPalette.overlayBorder)
            .frame(height: 1)
            .padding(.vertical, 2)
    }
}
