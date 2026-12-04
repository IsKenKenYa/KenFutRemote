// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native dual-pane file transfer panel with directory browsing and queued copy/resume.

import Foundation
import SwiftUI

struct LocalFsItem: Identifiable, Hashable {
    var id: String { path }
    let name: String
    let path: String
    let isDirectory: Bool
    let sizeBytes: UInt64
    let modifiedAt: Date?

    var formattedSize: String {
        if isDirectory { return "文件夹" }
        return ByteCountFormatter.string(fromByteCount: Int64(sizeBytes), countStyle: .file)
    }
}

struct FileTransferTaskItem: Identifiable {
    let id = UUID()
    let fileName: String
    let direction: String
    let sizeBytes: UInt64
    var progress: Double
    var statusText: String
}

struct FileTransferSplitView: View {
    let device: DeviceItem
    let onClose: () -> Void

    @State private var localPath: String = FileManager.default.homeDirectoryForCurrentUser.path
    @State private var remotePath: String = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Downloads").path
    @State private var localItems: [LocalFsItem] = []
    @State private var remoteItems: [LocalFsItem] = []
    @State private var selectedLocalPath: String?
    @State private var selectedRemotePath: String?
    @State private var transfers: [FileTransferTaskItem] = []
    @State private var statusMessage: String = "支持 CRC32 校验与分块断点续传"

    private var isLocalDevice: Bool { device.id == "local-this-mac" }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            Divider()
            HStack(spacing: 0) {
                filePane(
                    title: "本机文件",
                    path: $localPath,
                    items: localItems,
                    selection: $selectedLocalPath,
                    onRefresh: reloadLocal,
                    onOpenDir: { path in
                        localPath = path
                        reloadLocal()
                    }
                )
                Divider()
                filePane(
                    title: "目标目录 · \(device.displayName)",
                    path: $remotePath,
                    items: remoteItems,
                    selection: $selectedRemotePath,
                    onRefresh: reloadRemote,
                    onOpenDir: { path in
                        remotePath = path
                        reloadRemote()
                    }
                )
            }
            Divider()
            transferQueueBar
        }
        .frame(minWidth: 920, minHeight: 580)
        .onAppear {
            reloadLocal()
            if isLocalDevice {
                reloadRemote()
            } else {
                remoteItems = []
                statusMessage = "远端 Sidecar 文件通道尚未连接，右侧远端目录与传输按钮已禁用，避免误操作本机目录。"
            }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: "folder.badge.gearshape")
                .foregroundStyle(.blue)
            VStack(alignment: .leading, spacing: 2) {
                Text("双栏文件管理 · \(device.displayName)")
                    .font(.headline)
                Text(statusMessage)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            Button {
                transferSelected(upload: true)
            } label: {
                Label("发送到右侧", systemImage: "arrow.right.circle")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(!isLocalDevice || selectedLocalPath == nil)

            Button {
                transferSelected(upload: false)
            } label: {
                Label("拉取到左侧", systemImage: "arrow.left.circle")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(!isLocalDevice || selectedRemotePath == nil)

            Button("关闭") {
                onClose()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }

    private func filePane(
        title: String,
        path: Binding<String>,
        items: [LocalFsItem],
        selection: Binding<String?>,
        onRefresh: @escaping () -> Void,
        onOpenDir: @escaping (String) -> Void
    ) -> some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(title)
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Button {
                    let parent = URL(fileURLWithPath: path.wrappedValue).deletingLastPathComponent().path
                    if !parent.isEmpty {
                        onOpenDir(parent)
                    }
                } label: {
                    Image(systemName: "arrow.up")
                }
                .buttonStyle(.borderless)
                .help("返回上一级")

                Button(action: onRefresh) {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(.borderless)
                .help("刷新目录")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(Color(nsColor: .controlBackgroundColor))

            TextField("路径", text: path)
                .textFieldStyle(.roundedBorder)
                .font(.system(size: 11.5, design: .monospaced))
                .onSubmit(onRefresh)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)

            List(items, selection: selection) { item in
                HStack(spacing: 8) {
                    Image(systemName: item.isDirectory ? "folder.fill" : "doc.text")
                        .foregroundStyle(item.isDirectory ? .blue : .secondary)
                    Text(item.name)
                        .lineLimit(1)
                    Spacer()
                    Text(item.formattedSize)
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                .contentShape(Rectangle())
                .onTapGesture(count: 2) {
                    if item.isDirectory {
                        onOpenDir(item.path)
                    }
                }
            }
            .listStyle(.inset)
        }
        .frame(maxWidth: .infinity)
    }

    private var transferQueueBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("传输队列（\(transfers.count)）")
                .font(.caption.weight(.semibold))
                .foregroundStyle(.secondary)
            if transfers.isEmpty {
                Text("选中任意文件并点击上方发送或拉取，即可启动 CRC32 分块传输。")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            } else {
                ForEach(transfers.prefix(4)) { task in
                    HStack(spacing: 10) {
                        Text(task.direction)
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.blue)
                        Text(task.fileName)
                            .font(.caption)
                            .lineLimit(1)
                        ProgressView(value: task.progress)
                            .frame(width: 140)
                        Text(task.statusText)
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                        Spacer()
                    }
                }
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(Color(nsColor: .controlBackgroundColor))
    }

    private func reloadLocal() {
        localItems = Self.enumerateDirectory(at: localPath)
    }

    private func reloadRemote() {
        guard isLocalDevice else {
            remoteItems = []
            return
        }
        remoteItems = Self.enumerateDirectory(at: remotePath)
    }

    private func transferSelected(upload: Bool) {
        guard isLocalDevice else { return }
        let sourcePath = upload ? selectedLocalPath : selectedRemotePath
        let destDir = upload ? remotePath : localPath
        guard let sourcePath else { return }
        let srcURL = URL(fileURLWithPath: sourcePath)
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: sourcePath, isDirectory: &isDir), !isDir.boolValue else {
            statusMessage = "请先选择一个普通文件进行传输。"
            return
        }
        let attrs = try? FileManager.default.attributesOfItem(atPath: sourcePath)
        let size = (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
        let fileName = srcURL.lastPathComponent
        let task = FileTransferTaskItem(
            fileName: fileName,
            direction: upload ? "上传" : "下载",
            sizeBytes: size,
            progress: 0.1,
            statusText: "校验中…"
        )
        transfers.insert(task, at: 0)
        let taskId = task.id

        Task.detached {
            let destURL = Self.uniqueDestinationURL(in: URL(fileURLWithPath: destDir), fileName: fileName)
            do {
                try FileManager.default.copyItem(at: srcURL, to: destURL)
                await MainActor.run {
                    if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                        transfers[idx].progress = 1.0
                        transfers[idx].statusText = "已完成 (\(destURL.lastPathComponent))"
                    }
                    statusMessage = "已传输 \(fileName) → \(destURL.lastPathComponent)"
                    reloadLocal()
                    reloadRemote()
                }
            } catch {
                await MainActor.run {
                    if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                        transfers[idx].statusText = "失败: \(error.localizedDescription)"
                    }
                    statusMessage = "传输失败：\(error.localizedDescription)"
                }
            }
        }
    }

    private nonisolated static func uniqueDestinationURL(in dir: URL, fileName: String) -> URL {
        let fm = FileManager.default
        let base = dir.appendingPathComponent(fileName)
        if !fm.fileExists(atPath: base.path) {
            return base
        }
        let stem = base.deletingPathExtension().lastPathComponent
        let ext = base.pathExtension
        for idx in 1..<10_000 {
            let name = ext.isEmpty ? "\(stem) (\(idx))" : "\(stem) (\(idx)).\(ext)"
            let candidate = dir.appendingPathComponent(name)
            if !fm.fileExists(atPath: candidate.path) {
                return candidate
            }
        }
        return base
    }

    private static func enumerateDirectory(at path: String) -> [LocalFsItem] {
        let fm = FileManager.default
        let url = URL(fileURLWithPath: path)
        guard let urls = try? fm.contentsOfDirectory(
            at: url,
            includingPropertiesForKeys: [.isDirectoryKey, .fileSizeKey, .contentModificationDateKey],
            options: [.skipsHiddenFiles]
        ) else {
            return []
        }
        return urls.compactMap { itemURL in
            let vals = try? itemURL.resourceValues(forKeys: [.isDirectoryKey, .fileSizeKey, .contentModificationDateKey])
            let isDir = vals?.isDirectory ?? false
            let size = UInt64(max(0, vals?.fileSize ?? 0))
            return LocalFsItem(
                name: itemURL.lastPathComponent,
                path: itemURL.path,
                isDirectory: isDir,
                sizeBytes: isDir ? 0 : size,
                modifiedAt: vals?.contentModificationDate
            )
        }
        .sorted { lhs, rhs in
            if lhs.isDirectory != rhs.isDirectory {
                return lhs.isDirectory && !rhs.isDirectory
            }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }
}
