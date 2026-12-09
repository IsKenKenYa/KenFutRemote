// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Independent native dual-pane file transfer panel backed by `:52888` `kfr-sidecar-v1`.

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
    let isLocalDevice: Bool
    let unifiedCore: KfrUnifiedCoreBridge?
    let sidecar: SidecarClientBridge
    let onClose: () -> Void

    @State private var localPath: String = FileManager.default.homeDirectoryForCurrentUser.path
    @State private var remotePath: String = ""
    @State private var remoteRoots: [SidecarRootVolumeDTO] = []
    @State private var localItems: [LocalFsItem] = []
    @State private var remoteItems: [LocalFsItem] = []
    @State private var selectedLocalPath: String?
    @State private var selectedRemotePath: String?
    @State private var transfers: [FileTransferTaskItem] = []
    @State private var statusMessage: String = "支持 CRC32 校验与分块断点续传"
    @State private var sidecarSession: SidecarSessionContext?
    @State private var passcodeInput: String = ""
    @State private var needsPasscode: Bool = false
    @State private var isConnecting: Bool = false

    private var canTransfer: Bool {
        isLocalDevice || sidecarSession != nil
    }

    var body: some View {
        VStack(spacing: 0) {
            headerBar
            if !isLocalDevice && needsPasscode {
                passcodeBar
            }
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
                    title: "远端目录 · \(device.displayName)",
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
                remotePath = FileManager.default.homeDirectoryForCurrentUser
                    .appendingPathComponent("Downloads").path
                reloadRemote()
            } else {
                connectRemoteSidecar(passcode: nil)
            }
        }
    }

    private var headerBar: some View {
        HStack(spacing: 12) {
            Image(systemName: KfrIcon.fileTransfer.rawValue)
                .foregroundStyle(CcPalette.accentText)
            VStack(alignment: .leading, spacing: 2) {
                Text("双栏文件管理 · \(device.displayName)")
                    .font(.headline)
                Text(statusMessage)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer()
            if !isLocalDevice && !remoteRoots.isEmpty {
                Picker("卷", selection: $remotePath) {
                    ForEach(remoteRoots) { root in
                        Text(root.label).tag(root.path)
                    }
                }
                .labelsHidden()
                .frame(width: 140)
                .onChange(of: remotePath) { _, _ in
                    reloadRemote()
                }
            }
            Button {
                transferSelected(upload: true)
            } label: {
                Label("发送到右侧", systemImage: "arrow.right.circle")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(!canTransfer || selectedLocalPath == nil)

            Button {
                transferSelected(upload: false)
            } label: {
                Label("拉取到左侧", systemImage: "arrow.left.circle")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(!canTransfer || selectedRemotePath == nil)

            Button("关闭") {
                onClose()
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
    }

    private var passcodeBar: some View {
        HStack(spacing: 8) {
            Text("该设备尚未永久配对，请输入 6 位验证码以建立 Sidecar 文件通道：")
                .font(.caption)
                .foregroundStyle(.secondary)
            SecureField("6 位验证码", text: $passcodeInput)
                .textFieldStyle(.roundedBorder)
                .frame(width: 120)
            Button("连接") {
                connectRemoteSidecar(passcode: passcodeInput)
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .disabled(isConnecting || passcodeInput.count < 6)
            Spacer()
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 8)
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
                        .foregroundStyle(item.isDirectory ? CcPalette.accentText : CcPalette.textSecondary)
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
                Text("选中任意文件并点击上方发送或拉取，即可经 :52888 Sidecar 通道分块传输。")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            } else {
                ForEach(transfers.prefix(4)) { task in
                    HStack(spacing: 10) {
                        Text(task.direction)
                            .font(CcType.caption)
                            .foregroundStyle(CcPalette.accentText)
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

    private func connectRemoteSidecar(passcode: String?) {
        guard let endpoint = device.observedAddress, !endpoint.isEmpty else {
            statusMessage = "该设备未上报直连地址，无法拨号 :52888 Sidecar。"
            return
        }
        guard let unifiedCore else {
            statusMessage = "统一核心未初始化，无法建立远端文件通道。"
            return
        }
        isConnecting = true
        statusMessage = "正在通过 :52888 认证并连接远端 Sidecar 文件通道…"
        let clientName = Host.current().localizedName ?? "KenFutRemote-Mac"
        Task {
            let res = await unifiedCore.directConnect(
                endpointAddr: endpoint,
                passcode: passcode,
                pairPermanently: false,
                clientDisplayName: clientName
            )
            await MainActor.run {
                isConnecting = false
                if res.accepted, let sid = res.session_id, !res.spki_sha256_hex.isEmpty {
                    let ctx = SidecarSessionContext(
                        endpoint: res.endpoint.isEmpty ? endpoint : res.endpoint,
                        spkiSha256Hex: res.spki_sha256_hex,
                        sessionId: sid
                    )
                    sidecarSession = ctx
                    needsPasscode = false
                    statusMessage = "已连接远端 Sidecar（\(ctx.endpoint)）"
                    loadRemoteRoots(ctx: ctx)
                } else if res.needs_passcode {
                    needsPasscode = true
                    statusMessage = "需要 6 位验证码以认证远端文件通道。"
                } else {
                    statusMessage = "远端认证失败：\(res.error ?? res.reason ?? "未知错误")"
                }
            }
        }
    }

    private func loadRemoteRoots(ctx: SidecarSessionContext) {
        let bridge = sidecar
        Task.detached {
            let result = bridge.listRoots(ctx: ctx)
            await MainActor.run {
                switch result {
                case .success(let roots):
                    remoteRoots = roots
                    if remotePath.isEmpty, let first = roots.first {
                        remotePath = first.path
                    }
                    reloadRemote()
                case .failure(let err):
                    statusMessage = "获取远端根目录失败：\(err.localizedDescription)"
                }
            }
        }
    }

    private func reloadLocal() {
        localItems = Self.enumerateDirectory(at: localPath)
    }

    private func reloadRemote() {
        if isLocalDevice {
            remoteItems = Self.enumerateDirectory(at: remotePath)
            return
        }
        guard let ctx = sidecarSession, !remotePath.isEmpty else {
            remoteItems = []
            return
        }
        let targetPath = remotePath
        let bridge = sidecar
        Task.detached {
            let result = bridge.listDirectory(ctx: ctx, path: targetPath, includeHidden: false)
            await MainActor.run {
                switch result {
                case .success(let entries):
                    remoteItems = entries.map {
                        LocalFsItem(
                            name: $0.name,
                            path: $0.path,
                            isDirectory: $0.is_dir,
                            sizeBytes: $0.size_bytes,
                            modifiedAt: $0.modified_unix_secs > 0
                                ? Date(timeIntervalSince1970: TimeInterval($0.modified_unix_secs))
                                : nil
                        )
                    }
                case .failure(let err):
                    statusMessage = "读取远端目录失败：\(err.localizedDescription)"
                }
            }
        }
    }

    private func transferSelected(upload: Bool) {
        let sourcePath = upload ? selectedLocalPath : selectedRemotePath
        guard let sourcePath else { return }
        let fileName = URL(fileURLWithPath: sourcePath).lastPathComponent
        let task = FileTransferTaskItem(
            fileName: fileName,
            direction: upload ? "上传" : "下载",
            sizeBytes: 0,
            progress: 0.15,
            statusText: "传输中…"
        )
        transfers.insert(task, at: 0)
        let taskId = task.id

        if isLocalDevice {
            let destDir = upload ? remotePath : localPath
            Task.detached {
                let srcURL = URL(fileURLWithPath: sourcePath)
                let destURL = Self.uniqueDestinationURL(in: URL(fileURLWithPath: destDir), fileName: fileName)
                do {
                    try FileManager.default.copyItem(at: srcURL, to: destURL)
                    await MainActor.run {
                        if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                            transfers[idx].progress = 1.0
                            transfers[idx].statusText = "已完成 (\(destURL.lastPathComponent))"
                        }
                        reloadLocal()
                        reloadRemote()
                    }
                } catch {
                    await MainActor.run {
                        if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                            transfers[idx].statusText = "失败: \(error.localizedDescription)"
                        }
                    }
                }
            }
            return
        }

        guard let ctx = sidecarSession else { return }
        let bridge = sidecar
        let targetRemoteDir = remotePath
        let targetLocalDir = localPath
        Task.detached {
            let result: Result<UInt64, Error>
            if upload {
                let sep = targetRemoteDir.contains("\\") ? "\\" : "/"
                let destRemote = targetRemoteDir.hasSuffix(sep) ? "\(targetRemoteDir)\(fileName)" : "\(targetRemoteDir)\(sep)\(fileName)"
                result = bridge.uploadFile(ctx: ctx, localPath: sourcePath, remotePath: destRemote)
            } else {
                let destLocal = Self.uniqueDestinationURL(in: URL(fileURLWithPath: targetLocalDir), fileName: fileName).path
                result = bridge.downloadFile(ctx: ctx, remotePath: sourcePath, localPath: destLocal)
            }
            await MainActor.run {
                switch result {
                case .success(let bytes):
                    if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                        transfers[idx].progress = 1.0
                        transfers[idx].statusText = "已完成 (\(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file)))"
                    }
                    statusMessage = "已通过 Sidecar \(upload ? "上传" : "下载") \(fileName)"
                    reloadLocal()
                    reloadRemote()
                case .failure(let err):
                    if let idx = transfers.firstIndex(where: { $0.id == taskId }) {
                        transfers[idx].statusText = "失败: \(err.localizedDescription)"
                    }
                    statusMessage = "传输失败：\(err.localizedDescription)"
                }
            }
        }
    }

    private nonisolated static func uniqueDestinationURL(in dir: URL, fileName: String) -> URL {
        let fm = FileManager.default
        let base = dir.appendingPathComponent(fileName)
        if !fm.fileExists(atPath: base.path) { return base }
        let stem = base.deletingPathExtension().lastPathComponent
        let ext = base.pathExtension
        for idx in 1..<10_000 {
            let name = ext.isEmpty ? "\(stem) (\(idx))" : "\(stem) (\(idx)).\(ext)"
            let candidate = dir.appendingPathComponent(name)
            if !fm.fileExists(atPath: candidate.path) { return candidate }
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
        ) else { return [] }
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
            if lhs.isDirectory != rhs.isDirectory { return lhs.isDirectory && !rhs.isDirectory }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }
}
