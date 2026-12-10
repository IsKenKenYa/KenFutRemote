import SwiftUI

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
    @State private var removal: KfrRdDirectoryEntry?

    private struct Pane {
        var directory: KfrRdDirectory?
        var path = ""
        var selection: String?
        var loading = false
        var selectedEntry: KfrRdDirectoryEntry? { directory?.entries.first { $0.id == selection } }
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
                    .disabled(local.selectedEntry == nil || remote.directory == nil)
                Button("← 下载") { transfer(upload: false) }
                    .disabled(remote.selectedEntry == nil || local.directory == nil)
                Spacer()
                Button("新建远端文件夹") { folderName = ""; showNewFolder = true }
                    .disabled(remote.directory == nil)
                Button("删除远端项目", role: .destructive) { removal = remote.selectedEntry }
                    .disabled(remote.selectedEntry == nil)
            }
            .disabled(!ready || local.loading || remote.loading)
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
        .alert("删除远端项目", isPresented: Binding(
            get: { removal != nil },
            set: { if !$0 { removal = nil } }
        ), presenting: removal) { entry in
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) {
                Task { await mutate(.remove, RemoveParameters(path: entry.path, is_dir: entry.isDirectory)) }
            }
        } message: { entry in
            Text("确定删除「\(entry.name)」？")
        }
    }

    private func pane(_ title: String, state: Binding<Pane>, isRemote: Bool) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.subheadline.weight(.semibold))
            HStack {
                TextField("目录路径", text: state.path)
                    .textFieldStyle(.roundedBorder)
                    .onSubmit { open(state.wrappedValue.path, isRemote: isRemote) }
                Button("打开") { open(state.wrappedValue.path, isRemote: isRemote) }
                    .disabled(state.wrappedValue.loading)
                Button("主目录") { open("", isRemote: isRemote) }
                    .disabled(state.wrappedValue.loading)
                if state.wrappedValue.loading { ProgressView().controlSize(.small) }
            }
            List(state.wrappedValue.directory?.entries ?? [], selection: state.selection) { entry in
                HStack {
                    Label(entry.name, systemImage: entry.isDirectory ? "folder" : "doc")
                        .lineLimit(1)
                    Spacer()
                    if entry.isDirectory {
                        Button("打开") { open(entry.path, isRemote: isRemote) }
                            .buttonStyle(.borderless)
                            .disabled(state.wrappedValue.loading)
                    } else {
                        Text(entry.size.formatted(.byteCount(style: .file)))
                            .foregroundStyle(.secondary)
                    }
                }
                .tag(entry.id)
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
                Text("任务 \(job.id) · 已传输 \(job.finishedSize.formatted(.byteCount(style: .file)))")
                if job.speed > 0 {
                    Text("\(job.speed.formatted(.number.precision(.fractionLength(0)))) 字节/秒")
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
                        local = Pane(directory: directory, path: directory.path)
                    } else {
                        remote = Pane(directory: directory, path: directory.path)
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
        let source = upload ? local.selectedEntry : remote.selectedEntry
        let destination = upload ? remote.directory : local.directory
        guard ready, let source, let destination else { return }
        guard !destination.path.isEmpty, Self.isFileName(source.name) else {
            errorMessage = "请选择可写入的目标目录，并检查文件名。"
            return
        }
        let to = Self.join(destination.path, source.name)
        Task {
            do {
                let reply = try await call(upload ? .upload : .download, TransferParameters(path: source.path, to: to))
                if let id = reply.jobId, jobs[id]?.done != true {
                    uploads[id] = upload
                    if jobs[id] == nil { queuedJobs.insert(id) }
                }
            } catch {
                errorMessage = error.localizedDescription
            }
        }
    }

    private func createFolder() {
        guard let directory = remote.directory, !directory.path.isEmpty, Self.isFileName(folderName) else {
            errorMessage = "请打开远端目标目录并输入有效的文件夹名称。"
            return
        }
        let path = Self.join(directory.path, folderName)
        Task { await mutate(.createDirectory, DirectoryParameters(path: path, is_remote: true)) }
    }

    private func mutate<T: Encodable & Sendable>(_ operation: KfrRdFileOperation, _ parameters: T) async {
        guard ready else { return }
        do {
            let reply = try await call(operation, parameters)
            if let id = reply.jobId, jobs[id] == nil { queuedJobs.insert(id) }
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

    private static func join(_ parent: String, _ name: String) -> String {
        if parent.hasSuffix("/") || parent.hasSuffix("\\") { return parent + name }
        let windowsPath = parent.contains("\\") || parent.dropFirst().first == ":"
        return parent + (windowsPath ? "\\" : "/") + name
    }
}
