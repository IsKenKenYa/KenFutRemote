// KenFutRemote macOS Native Shell (AGPL-3.0-only)
// Canonical media timing DTOs and bilingual (zh-CN / en-US) status code mappings matching `kfr-protocol`.

import Foundation

public struct TimingPercentileDTO: Codable, Sendable, Equatable {
    public let p50: UInt64
    public let p90: UInt64
    public let p99: UInt64

    public static let zero = TimingPercentileDTO(p50: 0, p90: 0, p99: 0)
}

public struct MediaTimingSnapshotDTO: Codable, Sendable, Equatable {
    public let samples: Int
    public let accepted: UInt32
    public let dropped: UInt32
    public let capture: TimingPercentileDTO
    public let encode: TimingPercentileDTO
    public let packetize: TimingPercentileDTO
    public let pacer: TimingPercentileDTO
    public let recv_to_assembly: TimingPercentileDTO
    public let decode: TimingPercentileDTO
    public let render: TimingPercentileDTO
    public let network: TimingPercentileDTO
    public let e2e: TimingPercentileDTO
    public let last_jank: String
    public let e2e_available: Bool

    public static func formatUsAsMs(_ us: UInt64) -> String {
        String(format: "%.2f", Double(us) / 1000.0)
    }
}

public enum MediaStatusMapper {
    public static let allKnownCodes: [String] = [
        "media_session_connecting",
        "media_session_ready",
        "media_session_closed",
        "media_connect_timeout",
        "relay_timeout",
        "relay_tls_failed",
        "relay_attach_failed",
        "tls_spki_mismatch",
        "tls_handshake_failed",
        "e2ee_negotiation_failed",
        "media_negotiation_failed",
        "audio_decoder_init_failed",
        "media_session_rejected",
        "unauthorized_session",
        "invalid_auth",
        "identity_mismatch",
        "relay_identity_untrusted",
        "permission_denied_clipboard",
        "no_common_codec",
        "host_busy",
        "queue_full",
        "view_permission_denied",
        "preempted_by_owner",
    ]

    public static func localizedMessage(for code: String, language: String = "zh-CN") -> String {
        let isEn = language.lowercased().hasPrefix("en")
        let table = isEn ? enMessages : zhMessages
        return table[code] ?? code
    }

    private static let zhMessages: [String: String] = [
        "media_session_connecting": "正在建立加密媒体连接…",
        "media_session_ready": "加密媒体通道已就绪",
        "media_session_closed": "远端媒体会话已断开",
        "media_connect_timeout": "直连远端超时，请检查目标网络或切换至中转通道。",
        "relay_timeout": "中转服务器配对超时，请确认被控端在线后重试。",
        "relay_tls_failed": "中转服务器 TLS 证书校验失败，请检查服务器证书与指纹配置。",
        "relay_attach_failed": "无法接入中转服务器，请检查中转地址与票据是否过期。",
        "tls_spki_mismatch": "对端设备证书指纹与本地信任记录不一致，请核实后重新配对。",
        "tls_handshake_failed": "TLS 1.3 握手失败，请确认对端已启动服务且放行 UDP 52888。",
        "e2ee_negotiation_failed": "端到端加密密钥协商失败，请升级双端版本后重试。",
        "media_negotiation_failed": "视频与音频参数协商失败，请重新连接。",
        "audio_decoder_init_failed": "音频解码器初始化失败，画面将继续传输但无远端声音。",
        "media_session_rejected": "远端主机拒绝了媒体会话请求，请重新验证后连接。",
        "unauthorized_session": "会话凭证无效或已过期，请重新验证后再进入远控。",
        "invalid_auth": "身份验证报文格式错误，请确认双端协议版本一致。",
        "identity_mismatch": "对端身份签名校验未通过，已中断连接以防中间人攻击。",
        "relay_identity_untrusted": "中转链路缺少受信任的宿主身份公钥，请通过账号同步或直连配对后重试。",
        "permission_denied_clipboard": "对端未授予剪贴板权限，本次剪贴板同步已被拒绝。",
        "no_common_codec": "双方没有共同支持的硬件视频编码格式，请在设置中改选 H.264 或 HEVC。",
        "host_busy": "被控端当前正被其他设备控制，请稍后再试。",
        "queue_full": "被控端并发连接队列已满，请稍后重试。",
        "view_permission_denied": "被控端已关闭画面查看权限，请在被控端设置中开启。",
        "preempted_by_owner": "当前控制会话已被设备拥有者接管并断开。",
    ]

    private static let enMessages: [String: String] = [
        "media_session_connecting": "Establishing encrypted media session...",
        "media_session_ready": "Encrypted media channel ready",
        "media_session_closed": "Remote media session closed",
        "media_connect_timeout": "Direct connection timed out. Check target network or use relay.",
        "relay_timeout": "Relay pairing timed out. Ensure the host is online and retry.",
        "relay_tls_failed": "Relay TLS certificate verification failed. Check server certificate pin.",
        "relay_attach_failed": "Failed to attach to relay server. Check relay address and ticket.",
        "tls_spki_mismatch": "Peer certificate fingerprint does not match saved trust. Re-pair after verifying.",
        "tls_handshake_failed": "TLS 1.3 handshake failed. Ensure host service is running on UDP 52888.",
        "e2ee_negotiation_failed": "End-to-end encryption key exchange failed. Update both sides and retry.",
        "media_negotiation_failed": "Media stream negotiation failed. Please reconnect.",
        "audio_decoder_init_failed": "Audio decoder initialization failed. Video continues without audio.",
        "media_session_rejected": "Remote host rejected the media session. Re-authenticate and try again.",
        "unauthorized_session": "Session token is invalid or expired. Re-authenticate to connect.",
        "invalid_auth": "Invalid authentication payload. Verify client and host versions match.",
        "identity_mismatch": "Peer identity signature verification failed. Connection aborted.",
        "relay_identity_untrusted": "Trusted host identity key missing for relay. Pair or sync via account first.",
        "permission_denied_clipboard": "Clipboard permission is not granted by the remote host.",
        "no_common_codec": "No common video codec available. Switch to H.264 or HEVC in settings.",
        "host_busy": "Remote host is currently controlled by another session.",
        "queue_full": "Remote host connection queue is full. Retry shortly.",
        "view_permission_denied": "Screen viewing permission is disabled on the remote host.",
        "preempted_by_owner": "Session was closed because the device owner took control.",
    ]
}
