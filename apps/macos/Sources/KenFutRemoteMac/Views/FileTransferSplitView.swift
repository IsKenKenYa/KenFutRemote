import SwiftUI

struct FileTransferSessionView: View {
    let service: KfrRdService
    let device: DeviceItem
    let password: String
    @Environment(\.dismiss) private var dismiss
    @State private var handle: UInt64?
    @State private var connected = false
    @State private var challenge: KfrRdAuthenticationChallenge?
    @State private var nextPassword: String?
    @State private var attempt = UUID()
    @State private var errorMessage: String?

    var body: some View {
        Group {
            if let handle, connected {
                FileTransferSplitView(service: service, handle: handle, peerName: device.displayName)
            } else {
                VStack(spacing: CcSpace.s3) {
                    if let errorMessage {
                        Text(errorMessage).foregroundStyle(CcPalette.danger)
                    } else if challenge == nil {
                        ProgressView("正在连接文件传输…").controlSize(.small)
                    } else {
                        Text("等待身份验证")
                    }
                    Button("关闭") { dismiss() }
                        .buttonStyle(KfrActionButtonStyle(variant: .secondary))
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(minWidth: 720, minHeight: 440)
        .task(id: attempt) { await connect(attempt) }
        .sheet(item: $challenge) { required in
            SessionAuthenticationSheet(challenge: required, submit: { code, trusted in
                guard let handle, challenge?.id == required.id else { return }
                if required.isTwoFactor {
                    try await service.perform { try $0.submitTwoFactor(handle, code: code, trustDevice: trusted) }
                    if challenge?.id == required.id { challenge = nil }
                } else {
                    challenge = nil
                    nextPassword = code
                    attempt = UUID()
                }
            }, cancel: { dismiss() })
            .id(required.id)
        }
    }

    private func connect(_ current: UUID) async {
        let credential = nextPassword ?? password
        nextPassword = nil
        var link: KfrRdSessionLink?
        do {
            let opened = try await service.openSession(peerId: device.id, password: credential, mode: .fileTransfer)
            link = opened
            guard opened.supportsFileTransfer else {
                throw KfrRdBridgeError.missingSymbol("kfr_rd_session_fs_call")
            }
            if current == attempt && !Task.isCancelled {
                handle = opened.handle
                for await event in opened.events where event.sessionHandle == opened.handle {
                    guard current == attempt, !Task.isCancelled else { break }
                    if case .authentication(let required) = event.payload {
                        challenge = required
                        connected = false
                    } else if event.type == .sessionState {
                        if event.state == "connected" {
                            challenge = nil
                            connected = true
                        } else if event.state == "reconnecting" {
                            connected = false
                        } else if challenge == nil,
                                  ["closed", "disconnected", "failed", "error"].contains(event.state ?? "") {
                            break
                        }
                    }
                }
                if current == attempt && !Task.isCancelled {
                    errorMessage = "文件传输连接已结束，请检查对方设备后重新连接。"
                }
            }
        } catch {
            if current == attempt && !Task.isCancelled { errorMessage = error.localizedDescription }
        }
        if current == attempt {
            handle = nil
            connected = false
        }
        if let link { await service.closeSession(link.handle) }
    }
}

struct FileTransferSplitView: View {
    let service: KfrRdService
    let handle: UInt64
    let peerName: String
    @Environment(\.dismiss) private var dismiss
    @State private var local = Pane()
    @State private var remote = Pane()
    @State private var ready = false
    @State private var errorMessage: String?
    @State private var uploads: [Int32: Bool] = [:]
    @State private var jobs: [Int32: KfrRdFileJob] = [:]
    @State private var queuedJobs: Set<Int32> = []
    @State private var cancelledJobs: Set<Int32> = []
    @State private var overrides: [KfrRdFileOverride] = []
    @State private var submittingOverride = false
    @State private var showNewFolder = false
    @State private var folderName = ""
    @State private var removal: Removal?
    @State private var submittingBatch = false

    private struct Pane {
        var directory: KfrRdDirectory?
        var path = ""
        var selection: Set<String> = []
        var loading = false
        var selectedEntries: [KfrRdDirectoryEntry] { directory?.entries.filter { selection.contains($0.path) } ?? [] }

        mutating func update(_ listing: KfrRdDirectory) {
            if directory?.path != listing.path {
                selection.removeAll()
            } else if !selection.isEmpty {
                selection.formIntersection(listing.entries.lazy.map(\.path))
            }
            directory = listing
            path = listing.path
            loading = false
        }
    }

    private struct Removal {
        let entries: [KfrRdDirectoryEntry]
        let isRemote: Bool
    }

    private struct DirectoryParameters: Encodable, Sendable {
        let path: String
        let is_remote: Bool
    }

    private struct TransferParameters: Encodable, Sendable {
        let path: String
        let to: String
    }

    private struct RemoveParameters: Encodable, Sendable {
        let path: String
        let is_dir: Bool
        let is_remote: Bool
    }

    private struct JobParameters: Encodable, Sendable {
        let job_id: Int32
    }

    private struct OverrideParameters: Encodable, Sendable {
        let job_id: Int32
        let file_num: Int32
        let need_override: Bool
        let is_upload: Bool
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("文件传输 · \(peerName)").font(.headline)
                Spacer()
                Button("关闭") { dismiss() }
            }
            HSplitView {
                pane("本机", state: $local, isRemote: false)
                pane("远端", state: $remote, isRemote: true)
            }
            .disabled(!ready)
            HStack {
                Button("上传 →") { transfer(upload: true) }
                    .disabled(local.selection.isEmpty || remote.directory == nil)
                Button("← 下载") { transfer(upload: false) }
                    .disabled(remote.selection.isEmpty || local.directory == nil)
                Spacer()
                Button("新建远端文件夹") { folderName = ""; showNewFolder = true }
                    .disabled(remote.directory == nil)
                Button("删除本机所选", role: .destructive) {
                    removal = Removal(entries: local.selectedEntries, isRemote: false)
                }
                .disabled(local.selection.isEmpty)
                Button("删除远端所选", role: .destructive) {
                    removal = Removal(entries: remote.selectedEntries, isRemote: true)
                }
                .disabled(remote.selection.isEmpty)
            }
            .disabled(!ready || local.loading || remote.loading || submittingBatch)
            if let request = overrides.first {
                HStack {
                    Text("目标已存在：\(request.path)").lineLimit(2)
                    Spacer()
                    Button("跳过") { confirm(request, overwrite: false) }
                    Button("覆盖", role: .destructive) { confirm(request, overwrite: true) }
                }
                .disabled(!ready || submittingOverride)
            }
            if !jobs.isEmpty || !queuedJobs.isEmpty {
                ScrollView {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(queuedJobs.sorted(by: >), id: \.self) { id in
                            HStack {
                                ProgressView().controlSize(.small)
                                Text("任务 \(id) · 等待远端响应")
                                Button("取消") { cancel(id) }.disabled(!ready)
                            }
                        }
                        ForEach(jobs.values.sorted { $0.id > $1.id }) { job in jobRow(job) }
                    }
                }
                .frame(maxHeight: 120)
            }
            if let errorMessage {
                Text(errorMessage).font(.footnote).foregroundStyle(CcPalette.danger)
            }
        }
        .padding(16)
        .frame(minWidth: 760, minHeight: 440)
        .task { await listen() }
        .alert("新建远端文件夹", isPresented: $showNewFolder) {
            TextField("文件夹名称", text: $folderName)
            Button("取消", role: .cancel) {}
            Button("新建") { createFolder() }
                .disabled(!Self.isFileName(folderName))
        }
        .alert("删除所选项目", isPresented: Binding(
            get: { removal != nil },
            set: { if !$0 { removal = nil } }
        ), presenting: removal) { request in
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) {
                performBatch(request.entries) { entry in
                    let reply = try await call(.remove, RemoveParameters(path: entry.path, is_dir: entry.isDirectory,
                                                                         is_remote: request.isRemote))
                    track(reply)
                }
            }
        } message: { request in
            Text("确定删除\(request.isRemote ? "远端" : "本机")选中的 \(request.entries.count) 个项目？")
        }
    }

    private func pane(_ title: String, state: Binding<Pane>, isRemote: Bool) -> some View {
        let parent = state.wrappedValue.directory.flatMap { Self.parentPath(of: $0.path, isRemote: isRemote) }
        return VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.subheadline.weight(.semibold))
            HStack {
                TextField("目录路径", text: state.path)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { open(state.wrappedValue.path, isRemote: isRemote) }
                Button("打开") { open(state.wrappedValue.path, isRemote: isRemote) }
                    .disabled(state.wrappedValue.loading)
                Button("主目录") { open("", isRemote: isRemote) }
                    .disabled(state.wrappedValue.loading)
                Button("..") {
                    if let parent { open(parent, isRemote: isRemote) }
                }
                .help("打开上级目录")
                .disabled(parent == nil || state.wrappedValue.loading)
                if state.wrappedValue.loading { ProgressView().controlSize(.small) }
            }
            List(selection: state.selection) {
                if let parent {
                    Button {
                        open(parent, isRemote: isRemote)
                    } label: {
                        Label("..", systemImage: "arrow.up")
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .selectionDisabled()
                    .disabled(state.wrappedValue.loading)
                }
                ForEach(state.wrappedValue.directory?.entries ?? []) { entry in
                    HStack {
                        Label(entry.name, systemImage: entry.isDirectory ? "folder" : "doc")
                            .lineLimit(1)
                        Spacer()
                        if entry.isDirectory {
                            Button("打开") { open(entry.path, isRemote: isRemote) }
                                .buttonStyle(.borderless)
                                .disabled(state.wrappedValue.loading)
                        } else {
                            Text(FileTransferFormatting.size(entry.size))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .contentShape(Rectangle())
                    .simultaneousGesture(TapGesture(count: 2).onEnded {
                        if entry.isDirectory { open(entry.path, isRemote: isRemote) }
                    })
                    .tag(entry.path)
                }
            }
        }
        .padding(8)
        .frame(minWidth: 330)
    }

    private func jobRow(_ job: KfrRdFileJob) -> some View {
        HStack {
            if let error = job.error, !error.isEmpty {
                Text("任务 \(job.id) 失败，请检查文件权限和连接。")
                    .foregroundStyle(CcPalette.danger)
            } else if job.done {
                Text("任务 \(job.id) 已完成")
            } else {
                if job.totalSize > 0 {
                    ProgressView(value: Double(min(job.finishedSize, job.totalSize)), total: Double(job.totalSize))
                } else {
                    ProgressView().controlSize(.small)
                }
                Text("任务 \(job.id) · 已传输 \(FileTransferFormatting.size(job.finishedSize))")
                if job.speed > 0 {
                    Text(FileTransferFormatting.speed(job.speed))
                }
                Button("取消") { cancel(job.id) }.disabled(!ready)
            }
        }
    }

    private func listen() async {
        do {
            let handle = handle
            let events = try await service.perform { $0.eventStream { $0.sessionHandle == handle } }
            ready = true
            open("", isRemote: false)
            open("", isRemote: true)
            for await event in events where event.sessionHandle == handle {
                if event.type == .sessionState, ["closed", "disconnected", "error", "failed"].contains(event.state ?? "") {
                    ready = false
                    local.loading = false
                    remote.loading = false
                    errorMessage = "远端会话已断开，请重新连接。"
                    return
                }
                switch event.payload {
                case .directory(let directory):
                    if directory.isLocal == true {
                        local.update(directory)
                    } else {
                        remote.update(directory)
                    }
                case .fileJob(let job):
                    guard !cancelledJobs.contains(job.id) else { continue }
                    queuedJobs.remove(job.id)
                    if job.id == 0, let error = job.error, !error.isEmpty {
                        local.loading = false
                        remote.loading = false
                        errorMessage = "无法读取目录，请检查路径和访问权限。"
                    } else {
                        jobs[job.id] = job
                        if job.done {
                            uploads.removeValue(forKey: job.id)
                            overrides.removeAll { $0.jobId == job.id }
                            if let path = local.directory?.path { open(path, isRemote: false) }
                            if let path = remote.directory?.path { open(path, isRemote: true) }
                        }
                    }
                case .fileOverride(let request):
                    if !cancelledJobs.contains(request.jobId), !overrides.contains(where: { $0.id == request.id }) {
                        overrides.append(request)
                    }
                default:
                    break
                }
            }
        } catch {
            ready = false
            errorMessage = error.localizedDescription
        }
    }

    private func call<T: Encodable & Sendable>(_ operation: KfrRdFileOperation, _ parameters: T) async throws -> KfrRdFileReply {
        let handle = handle
        return try await service.perform { try $0.fileCall(handle, operation: operation, parameters: parameters) }
    }

    private func open(_ path: String, isRemote: Bool) {
        guard ready, !(isRemote ? remote.loading : local.loading) else { return }
        if isRemote { remote.loading = true } else { local.loading = true }
        errorMessage = nil
        Task {
            do {
                _ = try await call(.readDirectory, DirectoryParameters(path: path, is_remote: isRemote))
            } catch {
                if isRemote { remote.loading = false } else { local.loading = false }
                errorMessage = error.localizedDescription
            }
        }
    }

    private func transfer(upload: Bool) {
        let sources = upload ? local.selectedEntries : remote.selectedEntries
        let destination = upload ? remote.directory : local.directory
        guard ready, let destination, !sources.isEmpty else { return }
        guard !destination.path.isEmpty, sources.allSatisfy({ Self.isFileName($0.name) }) else {
            errorMessage = "请选择可写入的目标目录，并检查文件名。"
            return
        }
        performBatch(sources) { source in
            let to = Self.join(destination.path, source.name, isRemote: upload)
            let reply = try await call(upload ? .upload : .download, TransferParameters(path: source.path, to: to))
            track(reply, upload: upload)
        }
    }

    private func performBatch(_ entries: [KfrRdDirectoryEntry],
                              operation: @escaping (KfrRdDirectoryEntry) async throws -> Void) {
        guard ready, !submittingBatch, !entries.isEmpty else { return }
        submittingBatch = true
        errorMessage = nil
        Task {
            defer { submittingBatch = false }
            var failures = 0
            var firstError: String?
            for entry in entries {
                guard ready else { return }
                do { try await operation(entry) }
                catch {
                    failures += 1
                    if firstError == nil { firstError = error.localizedDescription }
                }
            }
            if let firstError {
                errorMessage = "\(failures) 个项目未能提交。\(firstError)"
            }
        }
    }

    private func track(_ reply: KfrRdFileReply, upload: Bool? = nil) {
        guard let id = reply.jobId, jobs[id]?.done != true else { return }
        if let upload { uploads[id] = upload }
        if jobs[id] == nil { queuedJobs.insert(id) }
    }

    private func createFolder() {
        guard let directory = remote.directory, !directory.path.isEmpty, Self.isFileName(folderName) else {
            errorMessage = "请打开远端目标目录并输入有效的文件夹名称。"
            return
        }
        let path = Self.join(directory.path, folderName, isRemote: true)
        Task { await mutate(.createDirectory, DirectoryParameters(path: path, is_remote: true)) }
    }

    private func mutate<T: Encodable & Sendable>(_ operation: KfrRdFileOperation, _ parameters: T) async {
        guard ready else { return }
        do {
            let reply = try await call(operation, parameters)
            track(reply)
        }
        catch { errorMessage = error.localizedDescription }
    }

    private func cancel(_ id: Int32) {
        Task {
            do {
                _ = try await call(.cancel, JobParameters(job_id: id))
                cancelledJobs.insert(id)
                queuedJobs.remove(id)
                jobs.removeValue(forKey: id)
                uploads.removeValue(forKey: id)
                overrides.removeAll { $0.jobId == id }
            } catch { errorMessage = error.localizedDescription }
        }
    }

    private func confirm(_ request: KfrRdFileOverride, overwrite: Bool) {
        guard let upload = request.isUpload ?? uploads[request.jobId] else {
            errorMessage = "无法确认传输方向，请取消该任务后重试。"
            return
        }
        submittingOverride = true
        Task {
            defer { submittingOverride = false }
            do {
                _ = try await call(.confirmOverride, OverrideParameters(job_id: request.jobId,
                    file_num: request.fileNum, need_override: overwrite, is_upload: upload))
                overrides.removeAll { $0.id == request.id }
            } catch { errorMessage = error.localizedDescription }
        }
    }

    private static func isFileName(_ name: String) -> Bool {
        !name.isEmpty && name != "." && name != ".." && !name.contains("/") && !name.contains("\\") && !name.utf8.contains(0)
    }

    static func join(_ parent: String, _ name: String, isRemote: Bool) -> String {
        if parent.hasSuffix("/") || parent.hasSuffix("\\") { return parent + name }
        return parent + (usesWindowsPath(parent, isRemote: isRemote) ? "\\" : "/") + name
    }

    private static func parentPath(of path: String, isRemote: Bool) -> String? {
        guard !path.isEmpty else { return nil }
        if usesWindowsPath(path, isRemote: isRemote) {
            let path = path.replacingOccurrences(of: "/", with: "\\")
            let parts = path.split(separator: "\\")
            if path.hasPrefix("\\\\") {
                guard parts.count > 2 else { return nil }
                return "\\\\" + parts.dropLast().joined(separator: "\\")
            }
            guard parts.count > 1 else { return nil }
            let parent = parts.dropLast().joined(separator: "\\")
            return parts.count == 2 && parent.hasSuffix(":") ? parent + "\\" : parent
        }
        guard path != "/" else { return nil }
        let parent = (path as NSString).deletingLastPathComponent
        return parent.isEmpty || parent == path ? nil : parent
    }

    private static func usesWindowsPath(_ path: String, isRemote: Bool) -> Bool {
        isRemote && (path.hasPrefix("\\") || path.dropFirst().first == ":")
    }
}

@MainActor
enum FileTransferFormatting {
    private static let byteFormatter: ByteCountFormatter = {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .decimal
        formatter.allowedUnits = [.useBytes, .useKB, .useMB, .useGB]
        return formatter
    }()

    static func size(_ bytes: UInt64) -> String {
        byteFormatter.string(fromByteCount: Int64(clamping: bytes))
    }

    static func speed(_ bytesPerSecond: Double) -> String {
        size(bytesPerSecond) + "/s"
    }

    static func size(_ bytes: Double) -> String {
        let count = bytes >= Double(Int64.max) ? Int64.max : Int64(max(0, bytes))
        return byteFormatter.string(fromByteCount: count)
    }
}
