// KenFutRemote macOS Native Shell (AGPL-3.0-only)

import SwiftUI

struct DeviceGridView: View {
    let devices: [DeviceItem]
    let onRefresh: () -> Void
    let onConnect: (DeviceItem) -> Void

    private let columns = [
        GridItem(.adaptive(minimum: 260, maximum: 340), spacing: 16)
    ]

    var body: some View {
        Group {
            if devices.isEmpty {
                ContentUnavailableView(
                    "No Devices Registered",
                    systemImage: "desktopcomputer",
                    description: Text("Sign in or start kfr-daemon on a Windows or macOS host to list devices here.")
                )
            } else {
                ScrollView {
                    LazyVGrid(columns: columns, spacing: 16) {
                        ForEach(devices) { device in
                            DeviceCard(device: device, onConnect: { onConnect(device) })
                        }
                    }
                    .padding(20)
                }
            }
        }
        .navigationTitle("My Devices")
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(action: onRefresh) {
                    Label("Refresh", systemImage: "arrow.clockwise")
                }
            }
        }
    }
}

private struct DeviceCard: View {
    let device: DeviceItem
    let onConnect: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                Image(systemName: device.platform.symbolName)
                    .font(.title2)
                    .foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(device.displayName)
                        .font(.headline)
                        .lineLimit(1)
                    Text(device.platform.displayName)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Circle()
                    .fill(device.isOnline ? Color.green : Color.secondary.opacity(0.4))
                    .frame(width: 8, height: 8)
            }

            HStack(spacing: 8) {
                Text(device.route.shortLabel)
                    .font(.caption2.weight(.medium))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(.quaternary, in: Capsule())
                Text(device.resolutionHint)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }

            HStack {
                Spacer()
                Button("Connect", action: onConnect)
                    .buttonStyle(.borderedProminent)
                    .disabled(!device.isOnline)
            }
        }
        .padding(14)
        .background(.background.secondary, in: RoundedRectangle(cornerRadius: 12))
    }
}
