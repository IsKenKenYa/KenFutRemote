// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Dynamic C ABI bridge for `:52888` Sidecar (`kfr-sidecar-v1`) and PortForward (`kfr-portfwd-v1`).

import Darwin
import Foundation

public struct SidecarRootVolumeDTO: Decodable, Sendable, Equatable, Identifiable {
    public var id: String { path }
    public let label: String
    public let path: String
}

public struct SidecarFsEntryDTO: Decodable, Sendable, Equatable {
    public let name: String
    public let path: String
    public let is_dir: Bool
    public let is_symlink: Bool
    public let size_bytes: UInt64
    public let modified_unix_secs: UInt64
}

public struct SidecarPtyPollDTO: Decodable, Sendable {
    public let ok: Bool
    public let output: String?
    public let exited: Bool?
    public let exit_code: Int32?
    public let error: String?
}

public struct SidecarPortForwardStatusDTO: Decodable, Sendable {
    public let id: String
    public let active: Bool
    public let bytes_tx: UInt64
    public let bytes_rx: UInt64
    public let error: String?
}

public struct SidecarSessionContext: Sendable, Equatable {
    public let endpoint: String
    public let spkiSha256Hex: String
    public let sessionId: String
}

enum StreamDropError: LocalizedError {
    case message(String)

    var errorDescription: String? {
        switch self { case .message(let explanation): explanation }
    }
}

public final class SidecarClientBridge: @unchecked Sendable {
    private typealias FnStringFree = @convention(c) (UnsafeMutablePointer<CChar>?) -> Void
    private typealias FnListRoots = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnListDir = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt8
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnTransferFile = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnClipboardStage = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnPtyOpen = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt16, UInt16
    ) -> UnsafeMutableRawPointer?
    private typealias FnPtyWrite = @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int
    ) -> Int32
    private typealias FnPtyResize = @convention(c) (
        UnsafeMutableRawPointer?, UInt16, UInt16
    ) -> Int32
    private typealias FnPtyPoll = @convention(c) (
        UnsafeMutableRawPointer?, UInt32
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnPtyClose = @convention(c) (UnsafeMutableRawPointer?) -> Void
    private typealias FnPortFwdStart = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?,
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, UnsafePointer<CChar>?, UInt16
    ) -> UnsafeMutableRawPointer?
    private typealias FnPortFwdStatus = @convention(c) (
        UnsafeMutableRawPointer?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnPortFwdStop = @convention(c) (UnsafeMutableRawPointer?) -> Void
    private typealias FnLocalIpcCall = @convention(c) (
        UnsafePointer<CChar>?, UnsafePointer<CChar>?
    ) -> UnsafeMutablePointer<CChar>?
    private typealias FnMacVirtualDisplayToggle = @convention(c) (
        UInt8, UInt32, UInt32, UInt16
    ) -> UnsafeMutablePointer<CChar>?

    private let fnStringFree: FnStringFree?
    private let fnListRoots: FnListRoots?
    private let fnListDir: FnListDir?
    private let fnDownloadFile: FnTransferFile?
    private let fnUploadFile: FnTransferFile?
    private let fnClipboardStage: FnClipboardStage?
    private let fnPtyOpen: FnPtyOpen?
    private let fnPtyWrite: FnPtyWrite?
    private let fnPtyResize: FnPtyResize?
    private let fnPtyPoll: FnPtyPoll?
    private let fnPtyClose: FnPtyClose?
    private let fnPortFwdStart: FnPortFwdStart?
    private let fnPortFwdStatus: FnPortFwdStatus?
    private let fnPortFwdStop: FnPortFwdStop?
    private let fnLocalIpcCall: FnLocalIpcCall?
    private let fnMacVirtualDisplayToggle: FnMacVirtualDisplayToggle?

    public init(rustCore: RustCoreDynamicClient?) {
        guard let lib = rustCore?.rawDylibHandle else {
            self.fnStringFree = nil
            self.fnListRoots = nil
            self.fnListDir = nil
            self.fnDownloadFile = nil
            self.fnUploadFile = nil
            self.fnClipboardStage = nil
            self.fnPtyOpen = nil
            self.fnPtyWrite = nil
            self.fnPtyResize = nil
            self.fnPtyPoll = nil
            self.fnPtyClose = nil
            self.fnPortFwdStart = nil
            self.fnPortFwdStatus = nil
            self.fnPortFwdStop = nil
            self.fnLocalIpcCall = nil
            self.fnMacVirtualDisplayToggle = nil
            return
        }
        func sym<T>(_ name: String, as type: T.Type) -> T? {
            guard let ptr = dlsym(lib, name) else { return nil }
            return unsafeBitCast(ptr, to: T.self)
        }
        self.fnStringFree = sym("kfr_core_string_free", as: FnStringFree.self)
        self.fnListRoots = sym("kfr_core_sidecar_list_roots", as: FnListRoots.self)
        self.fnListDir = sym("kfr_core_sidecar_list_dir", as: FnListDir.self)
        self.fnDownloadFile = sym("kfr_core_sidecar_download_file", as: FnTransferFile.self)
        self.fnUploadFile = sym("kfr_core_sidecar_upload_file", as: FnTransferFile.self)
        self.fnClipboardStage = sym("kfr_core_sidecar_clipboard_stage", as: FnClipboardStage.self)
        self.fnPtyOpen = sym("kfr_core_sidecar_pty_open", as: FnPtyOpen.self)
        self.fnPtyWrite = sym("kfr_core_sidecar_pty_write", as: FnPtyWrite.self)
        self.fnPtyResize = sym("kfr_core_sidecar_pty_resize", as: FnPtyResize.self)
        self.fnPtyPoll = sym("kfr_core_sidecar_pty_poll", as: FnPtyPoll.self)
        self.fnPtyClose = sym("kfr_core_sidecar_pty_close", as: FnPtyClose.self)
        self.fnPortFwdStart = sym("kfr_core_portfwd_start", as: FnPortFwdStart.self)
        self.fnPortFwdStatus = sym("kfr_core_portfwd_status", as: FnPortFwdStatus.self)
        self.fnPortFwdStop = sym("kfr_core_portfwd_stop", as: FnPortFwdStop.self)
        self.fnLocalIpcCall = sym("kfr_core_local_ipc_call", as: FnLocalIpcCall.self)
        self.fnMacVirtualDisplayToggle = sym("kfr_core_macos_virtual_display_toggle", as: FnMacVirtualDisplayToggle.self)
    }

    private func takeString(_ ptr: UnsafeMutablePointer<CChar>?) -> String? {
        guard let ptr else { return nil }
        defer { fnStringFree?(ptr) }
        return String(cString: ptr)
    }

    public func stageClipboardFiles(ctx: SidecarSessionContext, localPaths: [String]) -> Result<[ClipboardFileOfferItem], Error> {
        guard let fn = fnClipboardStage else {
            return .failure(NSError(domain: "Sidecar", code: -1, userInfo: [NSLocalizedDescriptionKey: "kfr_core_sidecar_clipboard_stage 不可用"]))
        }
        guard let pathsData = try? JSONEncoder().encode(localPaths),
              let pathsJson = String(data: pathsData, encoding: .utf8),
              let json = takeString(fn(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, pathsJson)),
              let data = json.data(using: .utf8)
        else {
            return .failure(NSError(domain: "Sidecar", code: -2, userInfo: [NSLocalizedDescriptionKey: "空响应"]))
        }
        struct StagedDTO: Decodable { let name: String; let size: UInt64; let remote_path: String }
        struct Resp: Decodable { let ok: Bool; let files: [StagedDTO]?; let error: String? }
        do {
            let r = try JSONDecoder().decode(Resp.self, from: data)
            if r.ok, let files = r.files {
                return .success(files.map { ClipboardFileOfferItem(name: $0.name, size: $0.size, remotePath: $0.remote_path) })
            }
            return .failure(NSError(domain: "Sidecar", code: -3, userInfo: [NSLocalizedDescriptionKey: r.error ?? "推送剪贴板文件失败"]))
        } catch {
            return .failure(error)
        }
    }

    public func listRoots(ctx: SidecarSessionContext) -> Result<[SidecarRootVolumeDTO], Error> {
        guard let fn = fnListRoots else {
            return .failure(NSError(domain: "Sidecar", code: -1, userInfo: [NSLocalizedDescriptionKey: "kfr_core_sidecar_list_roots 不可用"]))
        }
        guard let json = takeString(fn(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId)),
              let data = json.data(using: .utf8)
        else {
            return .failure(NSError(domain: "Sidecar", code: -2, userInfo: [NSLocalizedDescriptionKey: "空响应"]))
        }
        struct Resp: Decodable { let ok: Bool; let volumes: [SidecarRootVolumeDTO]?; let error: String? }
        do {
            let r = try JSONDecoder().decode(Resp.self, from: data)
            if r.ok, let v = r.volumes { return .success(v) }
            return .failure(NSError(domain: "Sidecar", code: -3, userInfo: [NSLocalizedDescriptionKey: r.error ?? "列举远端卷失败"]))
        } catch {
            return .failure(error)
        }
    }

    public func listDirectory(ctx: SidecarSessionContext, path: String, includeHidden: Bool = false) -> Result<[SidecarFsEntryDTO], Error> {
        guard let fn = fnListDir else {
            return .failure(NSError(domain: "Sidecar", code: -1, userInfo: [NSLocalizedDescriptionKey: "kfr_core_sidecar_list_dir 不可用"]))
        }
        guard let json = takeString(fn(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, path, includeHidden ? 1 : 0)),
              let data = json.data(using: .utf8)
        else {
            return .failure(NSError(domain: "Sidecar", code: -2, userInfo: [NSLocalizedDescriptionKey: "空响应"]))
        }
        struct Resp: Decodable { let ok: Bool; let entries: [SidecarFsEntryDTO]?; let error: String? }
        do {
            let r = try JSONDecoder().decode(Resp.self, from: data)
            if r.ok, let entries = r.entries { return .success(entries) }
            return .failure(NSError(domain: "Sidecar", code: -3, userInfo: [NSLocalizedDescriptionKey: r.error ?? "读取远端目录失败"]))
        } catch {
            return .failure(error)
        }
    }

    public func downloadFile(ctx: SidecarSessionContext, remotePath: String, localPath: String) -> Result<UInt64, Error> {
        guard let fn = fnDownloadFile else {
            return .failure(NSError(domain: "Sidecar", code: -1, userInfo: [NSLocalizedDescriptionKey: "kfr_core_sidecar_download_file 不可用"]))
        }
        return parseTransferResult(takeString(fn(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, remotePath, localPath)))
    }

    public func uploadFile(ctx: SidecarSessionContext, localPath: String, remotePath: String) -> Result<UInt64, Error> {
        guard let fn = fnUploadFile else {
            return .failure(NSError(domain: "Sidecar", code: -1, userInfo: [NSLocalizedDescriptionKey: "kfr_core_sidecar_upload_file 不可用"]))
        }
        return parseTransferResult(takeString(fn(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, localPath, remotePath)))
    }

    func remoteHome(ctx: SidecarSessionContext, platform: DevicePlatform) throws -> String {
        if platform != .windows {
            let roots = try listRoots(ctx: ctx).get()
            guard let home = roots.first(where: { $0.label == "个人目录" }) else {
                throw StreamDropError.message("远端未提供个人目录。请在文件传输面板中选择目标目录。")
            }
            return home.path
        }

        // Windows 的 Sidecar 目录列表只提供盘符。通过同一认证会话读取远端进程的用户目录。
        guard let shell = openPty(ctx: ctx, cols: 512) else {
            throw StreamDropError.message("无法读取 Windows 用户目录。请检查远端控制权限。")
        }
        defer { closePty(shell) }
        let marker = "KFR_HOME_\(UUID().uuidString)="
        let endMarker = ":END_KFR_HOME"
        guard writePty(shell, text: "chcp 65001>nul & echo \(marker)%USERPROFILE%\(endMarker)\r\n") else {
            throw StreamDropError.message("无法读取 Windows 用户目录。请检查连接后重试。")
        }

        let deadline = ContinuousClock.now + .seconds(4)
        var output = ""
        while ContinuousClock.now < deadline {
            try Task.checkCancellation()
            guard let poll = pollPty(shell, timeoutMs: 200), poll.ok else { break }
            if let chunk = poll.output { output += chunk }
            while let end = output.firstIndex(where: { $0.isNewline }) {
                let line = output[..<end]
                if let home = Self.windowsHome(in: line, marker: marker, endMarker: endMarker) { return home }
                output.removeSubrange(...end)
            }
            if poll.exited == true { break }
        }
        throw StreamDropError.message("未收到 Windows 用户目录。请在文件传输面板中选择目标目录。")
    }

    static func windowsHome(in line: Substring, marker: String, endMarker: String) -> String? {
        guard let start = line.range(of: marker) else { return nil }
        let response = line[start.upperBound...]
        guard let end = response.range(of: endMarker) else { return nil }
        let home = response[..<end.lowerBound]
        guard !home.isEmpty, !home.contains("%USERPROFILE%"), !home.contains("\u{FFFD}") else { return nil }
        return String(home)
    }

    private func parseTransferResult(_ json: String?) -> Result<UInt64, Error> {
        guard let json, let data = json.data(using: .utf8) else {
            return .failure(NSError(domain: "Sidecar", code: -2, userInfo: [NSLocalizedDescriptionKey: "传输响应为空"]))
        }
        struct Resp: Decodable { let ok: Bool; let bytes: UInt64?; let error: String? }
        do {
            let r = try JSONDecoder().decode(Resp.self, from: data)
            if r.ok { return .success(r.bytes ?? 0) }
            return .failure(NSError(domain: "Sidecar", code: -3, userInfo: [NSLocalizedDescriptionKey: r.error ?? "文件传输失败"]))
        } catch {
            return .failure(error)
        }
    }

    public func openPty(ctx: SidecarSessionContext, cols: UInt16 = 120, rows: UInt16 = 36) -> UnsafeMutableRawPointer? {
        fnPtyOpen?(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, cols, rows)
    }

    public func writePty(_ handle: UnsafeMutableRawPointer, text: String) -> Bool {
        guard let fn = fnPtyWrite else { return false }
        let bytes = Array(text.utf8)
        return bytes.withUnsafeBufferPointer { buf in
            fn(handle, buf.baseAddress, buf.count) == 0
        }
    }

    public func resizePty(_ handle: UnsafeMutableRawPointer, cols: UInt16, rows: UInt16) -> Bool {
        fnPtyResize?(handle, cols, rows) == 0
    }

    public func pollPty(_ handle: UnsafeMutableRawPointer, timeoutMs: UInt32 = 80) -> SidecarPtyPollDTO? {
        guard let fn = fnPtyPoll,
              let json = takeString(fn(handle, timeoutMs)),
              let data = json.data(using: .utf8)
        else { return nil }
        return try? JSONDecoder().decode(SidecarPtyPollDTO.self, from: data)
    }

    public func closePty(_ handle: UnsafeMutableRawPointer) {
        fnPtyClose?(handle)
    }

    public func startPortForward(
        ctx: SidecarSessionContext,
        ruleId: String,
        localBind: String,
        remoteHost: String,
        remotePort: UInt16
    ) -> UnsafeMutableRawPointer? {
        fnPortFwdStart?(ctx.endpoint, ctx.spkiSha256Hex, ctx.sessionId, ruleId, localBind, remoteHost, remotePort)
    }

    public func portForwardStatus(_ handle: UnsafeMutableRawPointer) -> SidecarPortForwardStatusDTO? {
        guard let fn = fnPortFwdStatus,
              let json = takeString(fn(handle)),
              let data = json.data(using: .utf8)
        else { return nil }
        struct Resp: Decodable { let ok: Bool; let status: SidecarPortForwardStatusDTO? }
        return (try? JSONDecoder().decode(Resp.self, from: data))?.status
    }

    public func stopPortForward(_ handle: UnsafeMutableRawPointer) {
        fnPortFwdStop?(handle)
    }

    public func callLocalIpc(requestJson: String, endpoint: String? = nil) -> String? {
        guard let fn = fnLocalIpcCall else { return nil }
        if let endpoint {
            return takeString(fn(endpoint, requestJson))
        }
        return takeString(fn(nil, requestJson))
    }

    public func toggleMacVirtualDisplay(enabled: Bool, width: UInt32, height: UInt32, refreshHz: UInt16) -> String {
        guard let fn = fnMacVirtualDisplayToggle else {
            return "{\"ok\":false,\"error\":\"kfr_core_macos_virtual_display_toggle unavailable\"}"
        }
        return takeString(fn(enabled ? 1 : 0, width, height, refreshHz))
            ?? "{\"ok\":false,\"error\":\"empty response\"}"
    }
}
