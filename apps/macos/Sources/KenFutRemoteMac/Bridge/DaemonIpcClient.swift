// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// OS-native Unix Domain Socket (`$TMPDIR/kfr-daemon.sock`) length-prefixed JSON-RPC client
// and user-mode auto-managed `kfrd` (:52888 LAN Direct IP listener) supervisor,
// symmetrically mirroring `apps/windows/Bridge/DaemonIpcClient.cs`.

import Darwin
import Foundation

public struct DaemonIpcStatusDTO: Decodable, Sendable, Equatable {
    public let running: Bool
    public let pid: UInt32
    public let platform: String
    public let bind_addr: String
    public let spki_sha256_hex: String
    public let incoming_enabled: Bool
    public let passcode_configured: Bool
    public let cert_path: String?
    public let key_path: String?
}

public struct DaemonIpcResponseDTO: Decodable, Sendable, Equatable {
    public let ok: Bool
    public let status: DaemonIpcStatusDTO?
    public let error: String?
    public let authorized_sessions: [String]?
}

/// Thread-safe Unix Domain Socket client + user-mode `kfrd` process supervisor.
public final class MacDaemonIpcClient: @unchecked Sendable {
    private static let maxFrameBytes = 64 * 1024

    public let socketPath: String
    private let lock = NSLock()
    private var managedProcess: Process?

    public init(socketPath: String? = nil) {
        if let socketPath, !socketPath.isEmpty {
            self.socketPath = socketPath
        } else if let xdg = ProcessInfo.processInfo.environment["XDG_RUNTIME_DIR"],
                  !xdg.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        {
            self.socketPath = xdg.trimmingCharacters(in: CharacterSet(charactersIn: "/")) + "/kfr-daemon.sock"
        } else {
            let tmp = FileManager.default.temporaryDirectory.path.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            self.socketPath = "/\(tmp)/kfr-daemon.sock"
        }
    }

    deinit {
        stopManagedDaemon()
    }

    public var ownsDaemonProcess: Bool {
        lock.lock()
        defer { lock.unlock() }
        return managedProcess?.isRunning == true
    }

    /// Connects to an existing `kfrd` via UDS IPC, or automatically spawns user-mode `kfrd` on `0.0.0.0:52888`
    /// with auto-generated persistent Ed25519 TLS 1.3 identity and incoming assistance disabled by default.
    public func ensureListening(
        initialPasscode: String,
        bindAddress: String = "0.0.0.0:52888",
        startIncomingDisabled: Bool = true
    ) async -> (status: DaemonIpcStatusDTO?, error: String?) {
        if let existing = await getStatus(), existing.running {
            return (existing, nil)
        }

        guard let kfrdPath = Self.locateKfrdBinary() else {
            return (nil, "未找到 kfrd 守护进程，请运行 ./scripts/build-macos.sh 重新打包。")
        }
        guard initialPasscode.count == 6, initialPasscode.allSatisfy(\.isNumber) else {
            return (nil, "初始口令必须为 6 位纯数字。")
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: kfrdPath)
        var args = [
            "--lan-direct-bind", bindAddress,
            "--skip-host-check",
            "--platform", "macos",
            "--ipc-endpoint", socketPath,
        ]
        if startIncomingDisabled {
            args.append("--lan-direct-start-disabled")
        }
        proc.arguments = args

        var env = ProcessInfo.processInfo.environment
        env["KFR_LAN_DIRECT_PASSCODE"] = initialPasscode
        proc.environment = env

        let stderrPipe = Pipe()
        proc.standardError = stderrPipe
        proc.standardOutput = FileHandle.nullDevice

        do {
            try proc.run()
        } catch {
            return (nil, "启动 kfrd 失败：\(error.localizedDescription)")
        }

        lock.withLock {
            managedProcess = proc
        }

        for _ in 0..<30 {
            try? await Task.sleep(for: .milliseconds(120))
            if !proc.isRunning {
                let errData = stderrPipe.fileHandleForReading.readDataToEndOfFile()
                let errStr = String(data: errData, encoding: .utf8)?
                    .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                return (nil, errStr.isEmpty ? "kfrd 提前退出（code \(proc.terminationStatus)）" : errStr)
            }
            if let st = await getStatus(), st.running {
                return (st, nil)
            }
        }
        return (nil, "等待 kfrd 本地 IPC (\(socketPath)) 就绪超时。")
    }

    public func getStatus() async -> DaemonIpcStatusDTO? {
        let resp = await sendRequest(["op": "status"])
        return (resp?.ok == true) ? resp?.status : nil
    }

    public func setPasscode(_ sixDigitCode: String) async -> DaemonIpcResponseDTO {
        guard sixDigitCode.count == 6, sixDigitCode.allSatisfy(\.isNumber) else {
            return DaemonIpcResponseDTO(ok: false, status: nil, error: "口令必须为 6 位纯数字", authorized_sessions: nil)
        }
        return await sendRequest(["op": "set_passcode", "passcode": sixDigitCode])
            ?? DaemonIpcResponseDTO(ok: false, status: nil, error: "无法连接本地 kfrd IPC", authorized_sessions: nil)
    }

    public func setIncomingEnabled(_ enabled: Bool) async -> DaemonIpcResponseDTO {
        await sendRequest(["op": "set_incoming_enabled", "enabled": enabled])
            ?? DaemonIpcResponseDTO(ok: false, status: nil, error: "无法连接本地 kfrd IPC", authorized_sessions: nil)
    }

    public func pollAuthorizedSessions() async -> [String] {
        let resp = await sendRequest(["op": "poll_authorized_sessions"])
        return resp?.authorized_sessions ?? []
    }

    public func stopManagedDaemon() {
        lock.lock()
        let proc = managedProcess
        managedProcess = nil
        lock.unlock()
        guard let proc, proc.isRunning else { return }
        if let reqData = try? JSONSerialization.data(withJSONObject: ["op": "shutdown"]) {
            _ = Self.sendSync(socketPath: socketPath, reqData: reqData, timeoutMs: 400)
        }
        usleep(120_000)
        if proc.isRunning {
            proc.terminate()
        }
    }

    public func sendRequest(_ payload: [String: Any]) async -> DaemonIpcResponseDTO? {
        guard let reqData = try? JSONSerialization.data(withJSONObject: payload),
              !reqData.isEmpty,
              reqData.count <= Self.maxFrameBytes
        else { return nil }
        let path = socketPath
        return await Task.detached(priority: .userInitiated) {
            Self.sendSync(socketPath: path, reqData: reqData, timeoutMs: 1500)
        }.value
    }

    private nonisolated static func sendSync(
        socketPath: String,
        reqData: Data,
        timeoutMs: Int
    ) -> DaemonIpcResponseDTO? {
        guard !reqData.isEmpty, reqData.count <= maxFrameBytes else { return nil }

        let fd = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        defer { Darwin.close(fd) }

        var tv = timeval(tv_sec: timeoutMs / 1000, tv_usec: Int32((timeoutMs % 1000) * 1000))
        _ = setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        _ = setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))

        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let pathBytes = Array(socketPath.utf8)
        let maxSunPath = MemoryLayout.size(ofValue: addr.sun_path)
        guard pathBytes.count < maxSunPath else { return nil }
        withUnsafeMutablePointer(to: &addr.sun_path) { ptr in
            ptr.withMemoryRebound(to: UInt8.self, capacity: maxSunPath) { dst in
                for (i, b) in pathBytes.enumerated() { dst[i] = b }
                dst[pathBytes.count] = 0
            }
        }

        let connRc = withUnsafePointer(to: &addr) { ptr in
            ptr.withMemoryRebound(to: sockaddr.self, capacity: 1) { sa in
                Darwin.connect(fd, sa, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connRc == 0 else { return nil }

        var lenBE = UInt32(reqData.count).bigEndian
        let headerWritten = withUnsafeBytes(of: &lenBE) { raw in
            writeAll(fd: fd, bytes: raw.baseAddress!, count: 4)
        }
        guard headerWritten else { return nil }
        let bodyWritten = reqData.withUnsafeBytes { raw in
            writeAll(fd: fd, bytes: raw.baseAddress!, count: reqData.count)
        }
        guard bodyWritten else { return nil }

        var respLenBuf = [UInt8](repeating: 0, count: 4)
        guard readExact(fd: fd, into: &respLenBuf, count: 4) else { return nil }
        let respLen = Int(
            (UInt32(respLenBuf[0]) << 24)
            | (UInt32(respLenBuf[1]) << 16)
            | (UInt32(respLenBuf[2]) << 8)
            | UInt32(respLenBuf[3])
        )
        guard respLen > 0, respLen <= maxFrameBytes else { return nil }

        var respBytes = [UInt8](repeating: 0, count: respLen)
        guard readExact(fd: fd, into: &respBytes, count: respLen) else { return nil }
        return try? JSONDecoder().decode(DaemonIpcResponseDTO.self, from: Data(respBytes))
    }

    private nonisolated static func writeAll(fd: Int32, bytes: UnsafeRawPointer, count: Int) -> Bool {
        var offset = 0
        while offset < count {
            let n = Darwin.write(fd, bytes.advanced(by: offset), count - offset)
            if n <= 0 { return false }
            offset += n
        }
        return true
    }

    private nonisolated static func readExact(fd: Int32, into buffer: inout [UInt8], count: Int) -> Bool {
        var offset = 0
        return buffer.withUnsafeMutableBytes { raw in
            guard let base = raw.baseAddress else { return false }
            while offset < count {
                let n = Darwin.read(fd, base.advanced(by: offset), count - offset)
                if n <= 0 { return false }
                offset += n
            }
            return true
        }
    }

    /// Detects the active non-loopback LAN IPv4 address of this Mac for sharing (`e.g. 192.168.5.9:52888`).
    public static func primaryLanIPv4Address() -> String? {
        var ifaddrPtr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddrPtr) == 0, let first = ifaddrPtr else { return nil }
        defer { freeifaddrs(ifaddrPtr) }

        var fallback: String?
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let curr = cursor {
            let flags = Int32(curr.pointee.ifa_flags)
            let isUp = (flags & IFF_UP) != 0
            let isLoopback = (flags & IFF_LOOPBACK) != 0
            if isUp && !isLoopback, let sa = curr.pointee.ifa_addr, sa.pointee.sa_family == UInt8(AF_INET) {
                var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                if getnameinfo(sa, socklen_t(sa.pointee.sa_len), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 {
                    let nulIndex = host.firstIndex(of: 0) ?? host.endIndex
                    let ip = String(decoding: host[..<nulIndex].map { UInt8(bitPattern: $0) }, as: UTF8.self)
                    let ifName = String(cString: curr.pointee.ifa_name)
                    if ifName == "en0" || ifName == "en1" {
                        return ip
                    }
                    if fallback == nil { fallback = ip }
                }
            }
            cursor = curr.pointee.ifa_next
        }
        return fallback
    }

    public static func locateKfrdBinary() -> String? {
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
}
