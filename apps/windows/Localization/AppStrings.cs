// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Lightweight extensible localization table (zh-CN + en-US built-in; community locales can be added cleanly).

namespace KenFutRemote.WinUI.Localization;

public static class AppStrings
{
    public const string ZhCn = "zh-CN";
    public const string EnUs = "en-US";

    public static string CurrentLanguage { get; set; } = ZhCn;

    public static bool IsEnglish => string.Equals(CurrentLanguage, EnUs, StringComparison.OrdinalIgnoreCase);

    public static string T(string key) =>
        (IsEnglish ? EnTable : ZhTable).TryGetValue(key, out string? val)
            ? val
            : (ZhTable.TryGetValue(key, out string? fallback) ? fallback : key);

    public static string F(string key, params object[] args) => string.Format(T(key), args);

    public static string MediaStatus(string code)
    {
        if (string.IsNullOrWhiteSpace(code)) return "";
        string key = "media_status." + code;
        var table = IsEnglish ? EnTable : ZhTable;
        if (table.TryGetValue(key, out string? mapped)) return mapped;
        if (ZhTable.TryGetValue(key, out string? zhMapped)) return zhMapped;
        return code;
    }

    private static readonly Dictionary<string, string> ZhTable = new()
    {
        // Sidebar & Navigation
        ["nav.my_devices"] = "我的设备",
        ["nav.add_direct"] = "添加直连设备",
        ["nav.all_devices"] = "全部设备",
        ["nav.shared_devices"] = "好友共享",
        ["nav.no_shared"] = "暂无好友共享设备",
        ["nav.remote_assist"] = "远程协助",
        ["nav.start_assist"] = "发起或接受协助",
        ["nav.settings"] = "权限与系统设置",
        ["nav.gpu_diag"] = "显卡与硬件诊断",
        ["nav.preferences"] = "偏好设置",

        // Header & Status
        ["status.online"] = "在线",
        ["status.offline"] = "离线",
        ["status.connected"] = "已连接",
        ["status.watching"] = "观看中",
        ["status.local_mode"] = "局域网独立模式",
        ["action.enter_control"] = "进入远控",
        ["action.watch_mode"] = "观看模式",
        ["action.show_window"] = "显示远控窗口",
        ["action.disconnect"] = "断开连接",
        ["action.details"] = "详情",
        ["action.copy_id"] = "复制设备 ID",
        ["action.file_transfer"] = "文件传输",
        ["action.terminal"] = "终端",
        ["action.port_forward"] = "端口映射",
        ["action.ok"] = "好",
        ["action.cancel"] = "取消",
        ["action.save"] = "保存",
        ["action.close"] = "关闭",

        // Device Stage
        ["stage.connected_title"] = "已建立远程连接",
        ["stage.connected_banner"] = "本机正在通过{0}控制此设备",
        ["stage.connection_info"] = "连接信息",
        ["stage.lan_direct"] = "局域网直连",
        ["stage.relay"] = "加密中转",
        ["stage.tls_fallback"] = "加密通道",
        ["stage.lan_ready_hint"] = "局域网设备 · 已信任",

        // Direct Device Page (LAN / Mesh / Public IPv4 / IPv6 — separated from Remote Assist)
        ["direct.title"] = "添加直连设备（局域网 / 组网 / 公网 IP）",
        ["direct.card_title"] = "添加自有或组网主机到「我的设备」",
        ["direct.desc"] = "支持局域网 IP、Tailscale / WireGuard / EasyTier 组网 IP 或公网 IPv4 / IPv6 地址。验证成功后将永久保存到左侧「我的设备」，重启不丢失。",
        ["direct.alias_placeholder"] = "自定义设备备注名（可选，默认使用对方主机名）",
        ["direct.addr_placeholder"] = "主机地址（如 192.168.5.9、100.64.0.9 或 [240e::1]:52888）",
        ["direct.add_btn"] = "验证并保存设备",
        ["direct.saved_list"] = "已保存的直连设备",
        ["direct.none_saved"] = "尚未添加直连设备；验证任意局域网或公网主机后会自动显示于此。",

        // Remote Assist (Pure Temporary Assist)
        ["assist.local_card"] = "本机临时协助",
        ["assist.status_ready_on"] = "已允许远控 · 局域网地址：{0} · 加密服务已就绪",
        ["assist.status_ready_off"] = "等待开启 · 打开右侧开关后，局域网设备即可通过地址 {0} 连接本机",
        ["assist.status_starting"] = "正在准备本机远程协助服务…",
        ["assist.status_error"] = "本地服务未就绪：{0}",
        ["assist.allow_on"] = "允许协助",
        ["assist.allow_off"] = "已关闭",
        ["assist.start_service"] = "启动本地服务",
        ["assist.device_id"] = "本设备 ID",
        ["assist.verify_mode"] = "验证方式：",
        ["assist.policy_temp"] = "仅使用临时验证码",
        ["assist.policy_custom"] = "仅使用自定义验证码",
        ["assist.policy_both"] = "同时使用两种验证码",
        ["assist.custom_code_btn"] = "自定义验证码…",
        ["assist.copy_share"] = "复制并分享",
        ["assist.copied"] = "已复制 ✓",
        ["assist.partner_card"] = "连接伙伴设备",
        ["assist.tab_partner"] = "伙伴设备 ID",
        ["assist.tab_lan"] = "局域网直连",
        ["assist.lan_desc"] = "无需服务器，输入对方局域网 IP 和 6 位验证码即可加密连接并自动保存到「我的设备」。",
        ["assist.ip_placeholder"] = "对方局域网 IP（如 192.168.5.9）",
        ["assist.code_placeholder"] = "6 位验证码",
        ["assist.add_device"] = "连接并添加设备",
        ["assist.connecting"] = "正在连接…",
        ["assist.trusted_device"] = "✓ 已信任设备 {0}（加密指纹已锚定）",
        ["assist.clear_trust"] = "取消信任",
        ["assist.added_title"] = "已添加「{0}」到我的设备",
        ["assist.open_device"] = "立即进入控制",

        // Settings Tabs
        ["settings.tab_general"] = "常规",
        ["settings.tab_hardware"] = "权限与硬件",
        ["settings.tab_stream"] = "画质与串流",
        ["settings.tab_network"] = "账户与网络",
        ["settings.tab_diagnostics"] = "诊断与日志",
        ["settings.language"] = "界面语言 / Language",
        ["settings.static_fps"] = "静态画面帧率",
        ["settings.static_fps_hint"] = "桌面连续静止时降低采集与编码频率，省带宽也省电；画面一变或收到远端键鼠输入会立刻恢复实时帧率。",
        ["settings.static_fps_value"] = "当前生效：{0} 帧/秒（1–15）",
        ["settings.static_fps_offline"] = "主机服务未运行，静态画面帧率暂时无法调整。",

        // Host Permission Bitmap
        ["perm.title"] = "远端会话权限",
        ["perm.hint"] = "关闭某一项后，正在进行的远端会话会立刻失去该能力，对端会收到撤销通知。",
        ["perm.input"] = "允许键鼠控制",
        ["perm.audio"] = "允许声音",
        ["perm.clipboard"] = "允许剪贴板",
        ["perm.file_transfer"] = "允许文件传输",
        ["perm.port_forward"] = "允许端口映射",
        ["perm.privacy_mode"] = "允许隐私屏",
        ["host.audio_error"] = "系统声音采集异常：{0}",

        // Firewall Banner
        ["fw.banner_title"] = "需要放行局域网防火墙，其他设备才能连接本机",
        ["fw.banner_desc"] = "仅在「专用 / 家庭局域网」放行远程通信端口，不会开放公共 Wi-Fi。",
        ["fw.banner_btn"] = "一键授权放行",

        // Stream Window
        ["stream.title"] = "远控画面 — {0}",
        ["stream.osd_show"] = "性能 OSD",
        ["stream.osd_hide"] = "隐藏 OSD",
        ["stream.disconnect"] = "断开",
        ["stream.retry"] = "重试连接",
        ["stream.reauth_title"] = "输入「{0}」的 6 位验证码",
        ["stream.reauth_desc"] = "为保障安全，每次重新连接需要核对对方屏幕上的 6 位验证码。",
        ["stream.reauth_btn"] = "立即连接",

        // Media Status Codes (23 canonical codes from kfr-protocol)
        ["media_status.media_session_connecting"] = "正在建立加密媒体连接…",
        ["media_status.media_session_ready"] = "加密媒体通道已就绪",
        ["media_status.media_session_closed"] = "远端媒体会话已断开",
        ["media_status.media_connect_timeout"] = "直连远端超时，请检查目标网络或切换至中转通道。",
        ["media_status.relay_timeout"] = "中转服务器配对超时，请确认被控端在线后重试。",
        ["media_status.relay_tls_failed"] = "中转服务器 TLS 证书校验失败，请检查服务器证书与指纹配置。",
        ["media_status.relay_attach_failed"] = "无法接入中转服务器，请检查中转地址与票据是否过期。",
        ["media_status.tls_spki_mismatch"] = "对端设备证书指纹与本地信任记录不一致，请核实后重新配对。",
        ["media_status.tls_handshake_failed"] = "TLS 1.3 握手失败，请确认对端已启动服务且放行 UDP 52888。",
        ["media_status.e2ee_negotiation_failed"] = "端到端加密密钥协商失败，请升级双端版本后重试。",
        ["media_status.media_negotiation_failed"] = "视频与音频参数协商失败，请重新连接。",
        ["media_status.audio_decoder_init_failed"] = "音频解码器初始化失败，画面将继续传输但无远端声音。",
        ["media_status.media_session_rejected"] = "远端主机拒绝了媒体会话请求，请重新验证后连接。",
        ["media_status.unauthorized_session"] = "会话凭证无效或已过期，请重新验证后再进入远控。",
        ["media_status.invalid_auth"] = "身份验证报文格式错误，请确认双端协议版本一致。",
        ["media_status.identity_mismatch"] = "对端身份签名校验未通过，已中断连接以防中间人攻击。",
        ["media_status.relay_identity_untrusted"] = "中转链路缺少受信任的宿主身份公钥，请通过账号同步或直连配对后重试。",
        ["media_status.permission_denied_clipboard"] = "对端未授予剪贴板权限，本次剪贴板同步已被拒绝。",
        ["media_status.no_common_codec"] = "双方没有共同支持的硬件视频编码格式，请在设置中改选 H.264 或 HEVC。",
        ["media_status.host_busy"] = "被控端当前正被其他设备控制，请稍后再试。",
        ["media_status.queue_full"] = "被控端并发连接队列已满，请稍后重试。",
        ["media_status.view_permission_denied"] = "被控端已关闭画面查看权限，请在被控端设置中开启。",
        ["media_status.preempted_by_owner"] = "当前控制会话已被设备拥有者接管并断开。",
    };

    private static readonly Dictionary<string, string> EnTable = new()
    {
        // Sidebar & Navigation
        ["nav.my_devices"] = "My Devices",
        ["nav.add_direct"] = "Add Direct Device",
        ["nav.all_devices"] = "All Devices",
        ["nav.shared_devices"] = "Shared With Me",
        ["nav.no_shared"] = "No shared devices yet",
        ["nav.remote_assist"] = "Remote Assist",
        ["nav.start_assist"] = "Quick Remote Assist",
        ["nav.settings"] = "Permissions & Settings",
        ["nav.gpu_diag"] = "GPU & Hardware Diagnostics",
        ["nav.preferences"] = "Preferences",

        // Header & Status
        ["status.online"] = "Online",
        ["status.offline"] = "Offline",
        ["status.connected"] = "Connected",
        ["status.watching"] = "Viewing",
        ["status.local_mode"] = "Standalone LAN Mode",
        ["action.enter_control"] = "Connect",
        ["action.watch_mode"] = "View Only",
        ["action.show_window"] = "Show Stream Window",
        ["action.disconnect"] = "Disconnect",
        ["action.details"] = "Details",
        ["action.copy_id"] = "Copy Device ID",
        ["action.file_transfer"] = "File Transfer",
        ["action.terminal"] = "Terminal",
        ["action.port_forward"] = "Port Forward",
        ["action.ok"] = "OK",
        ["action.cancel"] = "Cancel",
        ["action.save"] = "Save",
        ["action.close"] = "Close",

        // Device Stage
        ["stage.connected_title"] = "Remote Session Active",
        ["stage.connected_banner"] = "Streaming this device via {0}",
        ["stage.connection_info"] = "Connection Info",
        ["stage.lan_direct"] = "LAN Direct",
        ["stage.relay"] = "Encrypted Relay",
        ["stage.tls_fallback"] = "Encrypted Tunnel",
        ["stage.lan_ready_hint"] = "LAN Device · Trusted",

        // Direct Device Page
        ["direct.title"] = "Add Direct Device (LAN / Mesh / Public IP)",
        ["direct.card_title"] = "Add Owned or Mesh Host to My Devices",
        ["direct.desc"] = "Supports LAN IP, Tailscale / WireGuard / EasyTier Mesh IP, or public IPv4 / IPv6. Verified hosts are saved permanently in My Devices.",
        ["direct.alias_placeholder"] = "Custom label (optional, defaults to remote hostname)",
        ["direct.addr_placeholder"] = "Host IP (e.g. 192.168.5.9, 100.64.0.9, or [240e::1]:52888)",
        ["direct.add_btn"] = "Verify & Save Device",
        ["direct.saved_list"] = "Saved Direct Devices",
        ["direct.none_saved"] = "No direct devices saved yet.",

        // Remote Assist
        ["assist.local_card"] = "This Device (Temporary Assist)",
        ["assist.status_ready_on"] = "Ready for incoming assist · LAN: {0} · Encrypted stream ready",
        ["assist.status_ready_off"] = "Paused · Turn on the switch to allow LAN devices to connect via {0}",
        ["assist.status_starting"] = "Starting local remote assist service…",
        ["assist.status_error"] = "Local service not ready: {0}",
        ["assist.allow_on"] = "Allow Assist",
        ["assist.allow_off"] = "Off",
        ["assist.start_service"] = "Start Local Service",
        ["assist.device_id"] = "Device ID",
        ["assist.verify_mode"] = "Verification:",
        ["assist.policy_temp"] = "Temporary Code Only",
        ["assist.policy_custom"] = "Custom Code Only",
        ["assist.policy_both"] = "Both Temporary & Custom",
        ["assist.custom_code_btn"] = "Custom Code…",
        ["assist.copy_share"] = "Copy & Share",
        ["assist.copied"] = "Copied ✓",
        ["assist.partner_card"] = "Connect to Partner",
        ["assist.tab_partner"] = "Partner Device ID",
        ["assist.tab_lan"] = "LAN Direct",
        ["assist.lan_desc"] = "No server required. Enter your partner's LAN IP and 6-digit code to verify and save to My Devices.",
        ["assist.ip_placeholder"] = "Host LAN IP (e.g. 192.168.5.9)",
        ["assist.code_placeholder"] = "6-digit code",
        ["assist.add_device"] = "Connect & Save",
        ["assist.connecting"] = "Connecting…",
        ["assist.trusted_device"] = "✓ Trusted host {0} (fingerprint pinned)",
        ["assist.clear_trust"] = "Forget Trust",
        ["assist.added_title"] = "Added \"{0}\" to My Devices",
        ["assist.open_device"] = "Open & Control",

        // Settings Tabs
        ["settings.tab_general"] = "General",
        ["settings.tab_hardware"] = "Permissions & GPU",
        ["settings.tab_stream"] = "Video & Stream",
        ["settings.tab_network"] = "Account & Network",
        ["settings.tab_diagnostics"] = "Diagnostics & Logs",
        ["settings.language"] = "Language / 界面语言",
        ["settings.static_fps"] = "Static Desktop Frame Rate",
        ["settings.static_fps_hint"] = "Lowers capture and encode rate while the desktop is static to save bandwidth and power. The first changed frame or any remote keyboard/mouse input instantly restores the live frame rate.",
        ["settings.static_fps_value"] = "Active: {0} fps (1–15)",
        ["settings.static_fps_offline"] = "The host service is not running, so the static frame rate cannot be changed right now.",

        // Host Permission Bitmap
        ["perm.title"] = "Remote Session Permissions",
        ["perm.hint"] = "Switching an item off revokes it from the live remote session immediately and notifies the remote side.",
        ["perm.input"] = "Allow Keyboard & Mouse Control",
        ["perm.audio"] = "Allow System Audio",
        ["perm.clipboard"] = "Allow Clipboard Sync",
        ["perm.file_transfer"] = "Allow File Transfer",
        ["perm.port_forward"] = "Allow Port Forwarding",
        ["perm.privacy_mode"] = "Allow Privacy Screen",
        ["host.audio_error"] = "System audio capture failed: {0}",

        // Firewall Banner
        ["fw.banner_title"] = "Allow Windows Firewall so other LAN devices can reach this PC",
        ["fw.banner_desc"] = "Opens Private/Home LAN ports only — Public Wi-Fi remains protected.",
        ["fw.banner_btn"] = "Allow Automatically",

        // Stream Window
        ["stream.title"] = "Remote View — {0}",
        ["stream.osd_show"] = "Perf OSD",
        ["stream.osd_hide"] = "Hide OSD",
        ["stream.disconnect"] = "Disconnect",
        ["stream.retry"] = "Retry",
        ["stream.reauth_title"] = "Enter 6-Digit Code for \"{0}\"",
        ["stream.reauth_desc"] = "For security, enter the 6-digit verification code shown on the remote device to start streaming.",
        ["stream.reauth_btn"] = "Connect Now",

        // Media Status Codes (23 canonical codes from kfr-protocol)
        ["media_status.media_session_connecting"] = "Establishing encrypted media session...",
        ["media_status.media_session_ready"] = "Encrypted media channel ready",
        ["media_status.media_session_closed"] = "Remote media session closed",
        ["media_status.media_connect_timeout"] = "Direct connection timed out. Check target network or use relay.",
        ["media_status.relay_timeout"] = "Relay pairing timed out. Ensure the host is online and retry.",
        ["media_status.relay_tls_failed"] = "Relay TLS certificate verification failed. Check server certificate pin.",
        ["media_status.relay_attach_failed"] = "Failed to attach to relay server. Check relay address and ticket.",
        ["media_status.tls_spki_mismatch"] = "Peer certificate fingerprint does not match saved trust. Re-pair after verifying.",
        ["media_status.tls_handshake_failed"] = "TLS 1.3 handshake failed. Ensure host service is running on UDP 52888.",
        ["media_status.e2ee_negotiation_failed"] = "End-to-end encryption key exchange failed. Update both sides and retry.",
        ["media_status.media_negotiation_failed"] = "Media stream negotiation failed. Please reconnect.",
        ["media_status.audio_decoder_init_failed"] = "Audio decoder initialization failed. Video continues without audio.",
        ["media_status.media_session_rejected"] = "Remote host rejected the media session. Re-authenticate and try again.",
        ["media_status.unauthorized_session"] = "Session token is invalid or expired. Re-authenticate to connect.",
        ["media_status.invalid_auth"] = "Invalid authentication payload. Verify client and host versions match.",
        ["media_status.identity_mismatch"] = "Peer identity signature verification failed. Connection aborted.",
        ["media_status.relay_identity_untrusted"] = "Trusted host identity key missing for relay. Pair or sync via account first.",
        ["media_status.permission_denied_clipboard"] = "Clipboard permission is not granted by the remote host.",
        ["media_status.no_common_codec"] = "No common video codec available. Switch to H.264 or HEVC in settings.",
        ["media_status.host_busy"] = "Remote host is currently controlled by another session.",
        ["media_status.queue_full"] = "Remote host connection queue is full. Retry shortly.",
        ["media_status.view_permission_denied"] = "Screen viewing permission is disabled on the remote host.",
        ["media_status.preempted_by_owner"] = "Session was closed because the device owner took control.",
    };
}
