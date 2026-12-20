import Foundation

struct KfrRdAcknowledgment: Decodable, Sendable {
    let ok: Bool
}

enum WakeOnLanAddress {
    /// 校验并规范化 6 字节 MAC 地址（兼容冒号、短横线、点号或无分隔符），输出 `AA:BB:CC:DD:EE:FF`。
    static func normalize(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.utf8.contains(0) else { return nil }
        var hex: [UInt8] = []
        hex.reserveCapacity(12)
        for byte in trimmed.utf8 {
            if byte == 0x3A || byte == 0x2D || byte == 0x2E { // ':', '-', '.'
                continue
            }
            let isDigit = (0x30...0x39).contains(byte)
            let isUpperHex = (0x41...0x46).contains(byte)
            let isLowerHex = (0x61...0x66).contains(byte)
            guard isDigit || isUpperHex || isLowerHex else { return nil }
            hex.append(isLowerHex ? (byte - 32) : byte)
        }
        guard hex.count == 12 else { return nil }
        var formatted = String()
        formatted.reserveCapacity(17)
        for index in stride(from: 0, to: 12, by: 2) {
            if index > 0 { formatted.append(":") }
            formatted.append(Character(UnicodeScalar(hex[index])))
            formatted.append(Character(UnicodeScalar(hex[index + 1])))
        }
        return formatted
    }

    static func isValid(_ raw: String) -> Bool {
        normalize(raw) != nil
    }
}

struct KfrRdBootstrapServerResponse: Decodable, Equatable, Sendable {
    let idServer: String
    let relayServer: String
    let apiServer: String
    let key: String
    let allowRegister: Bool?
    let serverVersion: String?

    var serverConfig: RustDeskServerConfig {
        RustDeskServerConfig(
            idServer: idServer,
            relayServer: relayServer,
            apiServer: apiServer,
            key: key
        )
    }
}

struct KfrRdStreamPresetReply: Decodable, Equatable, Sendable {
    let ok: Bool
    let preset: String
    let targetFps: UInt32
}

struct KfrRdPreferredCodecReply: Decodable, Equatable, Sendable {
    let ok: Bool
    let codec: String
}

struct KfrRdPermanentPasswordStatus: Decodable, Sendable {
    var hasPassword: Bool
    var verificationMethod: String
    var allowSameAccount: Bool?
}

enum KfrRdVerificationMethod: String, CaseIterable, Codable, Identifiable, Sendable {
    case temporary = "use-temporary-password"
    case permanent = "use-permanent-password"
    case both = "use-both-passwords"

    var id: Self { self }

    var label: String {
        switch self {
        case .temporary: "仅一次性密码"
        case .permanent: "仅固定密码"
        case .both: "一次性密码或固定密码"
        }
    }
}

struct KfrRdAudioDeviceList: Decodable, Sendable {
    struct Device: Decodable, Identifiable, Sendable {
        let id: String
        let name: String
        let isDefault: Bool
    }

    let devices: [Device]
    var selected: String
}

enum KfrRdFileOperation: String, Sendable {
    case readDirectory = "read_dir"
    case upload, download, cancel
    case createDirectory = "create_dir"
    case remove
    case confirmOverride = "confirm_override"

    var label: String {
        switch self {
        case .readDirectory: "读取远端目录"
        case .upload: "上传文件"
        case .download: "下载文件"
        case .cancel: "取消传输"
        case .createDirectory: "新建远端文件夹"
        case .remove: "删除远端项目"
        case .confirmOverride: "提交覆盖选择"
        }
    }
}

struct KfrRdFileReply: Decodable, Sendable {
    let ok: Bool
    let jobId: Int32?
}

struct KfrRdDirectoryEntry: Decodable, Identifiable, Sendable {
    let name: String
    let path: String
    let isDirectory: Bool
    let size: UInt64
    let modified: Int64

    var id: String { path }

    private enum CodingKeys: String, CodingKey {
        case name, path, size, modified
        case isDirectory = "is_dir"
    }
}

struct KfrRdDirectory: Decodable, Sendable {
    let path: String
    let entries: [KfrRdDirectoryEntry]
    let isLocal: Bool?

    private enum CodingKeys: String, CodingKey {
        case path, entries
        case isLocal = "is_local"
    }
}

struct KfrRdFileJob: Decodable, Identifiable, Sendable {
    let jobId: Int32
    let fileNum: Int32
    let speed: Double
    let finishedSize: UInt64
    let totalSize: UInt64
    let done: Bool
    let error: String?

    var id: Int32 { jobId }

    private enum CodingKeys: String, CodingKey {
        case jobId = "job_id"
        case fileNum = "file_num"
        case finishedSize = "finished_size"
        case totalSize = "total_size"
        case speed, done, error
    }
}

struct KfrRdFileOverride: Decodable, Identifiable, Sendable {
    let jobId: Int32
    let path: String
    let fileNum: Int32
    let isUpload: Bool?

    var id: String { "\(jobId)/\(fileNum)" }

    private enum CodingKeys: String, CodingKey {
        case jobId = "job_id"
        case fileNum = "file_num"
        case isUpload = "is_upload"
        case path
    }
}

enum KfrRdTerminalOperation: String, Sendable {
    case open, input, resize, close

    var label: String {
        switch self {
        case .open: "打开远程终端"
        case .input: "发送终端输入"
        case .resize: "调整终端大小"
        case .close: "关闭远程终端"
        }
    }
}

struct KfrRdTerminalOutput: Decodable, Sendable {
    let terminalId: Int32
    let data: Data
    let closed: Bool
    let error: String?

    private enum CodingKeys: String, CodingKey {
        case terminalId = "terminal_id"
        case data = "data_base64"
        case closed, error
    }
}
