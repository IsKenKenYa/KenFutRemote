using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

internal enum KfrRdInputEventKind : uint
{
    MouseMoveAbs = 0,
    MouseMoveRel = 1,
    MouseButton = 2,
    MouseWheel = 3,
    Key = 4,
    ReleaseAll = 5,
}

[StructLayout(LayoutKind.Sequential)]
internal struct KfrRdInputEvent
{
    public uint Kind;
    public uint Code;
    public uint Flags;
    public uint Reserved;
    public double A;
    public double B;
}

internal static class KfrRdBridgeNative
{
    internal const string Library = "kfr_rd_bridge";
    internal const double WindowsWheelDeltaPerStep = 120;

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    internal delegate void EventCallback(IntPtr eventJson, IntPtr userData);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    internal delegate void VideoCallback(ulong session, int frameKind, IntPtr data, nuint length,
        uint width, uint height, ulong ptsUs, ulong extraLuid, IntPtr userData);

    [DllImport(Library, EntryPoint = "kfr_rd_abi_version", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern uint AbiVersion();

    [DllImport(Library, EntryPoint = "kfr_rd_init", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int Init([MarshalAs(UnmanagedType.LPUTF8Str)] string configDirectory);

    [DllImport(Library, EntryPoint = "kfr_rd_shutdown", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void Shutdown();

    [DllImport(Library, EntryPoint = "kfr_rd_free_string", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void FreeString(IntPtr pointer);

    [DllImport(Library, EntryPoint = "kfr_rd_rpc_call", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr RpcCall([MarshalAs(UnmanagedType.LPUTF8Str)] string method,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string parametersJson);

    [DllImport(Library, EntryPoint = "kfr_rd_set_event_callback", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void SetEventCallback(EventCallback? callback, IntPtr userData);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_incoming_accept", ExactSpelling = true)]
    internal static extern int AcceptIncoming(uint connectionId);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_incoming_reject", ExactSpelling = true)]
    internal static extern int RejectIncoming(uint connectionId);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_incoming_disconnect", ExactSpelling = true)]
    internal static extern int DisconnectIncoming(uint connectionId);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_session_submit_2fa", ExactSpelling = true)]
    internal static extern int SubmitTwoFactor(ulong session, [MarshalAs(UnmanagedType.LPUTF8Str)] string code, int trustDevice);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_session_fs_call", ExactSpelling = true)]
    internal static extern IntPtr FileCall(ulong session, [MarshalAs(UnmanagedType.LPUTF8Str)] string operation,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string parameters);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, EntryPoint = "kfr_rd_session_terminal_call", ExactSpelling = true)]
    internal static extern int TerminalCall(ulong session, [MarshalAs(UnmanagedType.LPUTF8Str)] string operation,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string parameters);

    [DllImport(Library, EntryPoint = "kfr_rd_session_connect", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern ulong Connect([MarshalAs(UnmanagedType.LPUTF8Str)] string peerId,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string password, int mode);

    [DllImport(Library, EntryPoint = "kfr_rd_session_disconnect", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void Disconnect(ulong session);

    [DllImport(Library, EntryPoint = "kfr_rd_session_stats_json", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern IntPtr Stats(ulong session);

    [DllImport(Library, EntryPoint = "kfr_rd_session_set_video_callback", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern void SetVideoCallback(ulong session, VideoCallback? callback, IntPtr userData);

    [DllImport(Library, EntryPoint = "kfr_rd_session_set_fps", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SetFps(ulong session, uint fps);

    [DllImport(Library, EntryPoint = "kfr_rd_session_switch_display", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SwitchDisplay(ulong session, uint display);

    [DllImport(Library, EntryPoint = "kfr_rd_session_set_privacy_mode", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SetPrivacyMode(ulong session, int enabled);

    [DllImport(Library, EntryPoint = "kfr_rd_session_set_audio_mute", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SetAudioMute(ulong session, int muted);

    [DllImport(Library, EntryPoint = "kfr_rd_session_send_sas", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SendSas(ulong session);

    [DllImport(Library, EntryPoint = "kfr_rd_session_send_input_json", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SendInput(ulong session, [MarshalAs(UnmanagedType.LPUTF8Str)] string inputJson);

    [DllImport(Library, EntryPoint = "kfr_rd_session_send_input_events", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern unsafe int SendInputEvents(ulong session, KfrRdInputEvent* events, nuint count);

    [DllImport(Library, EntryPoint = "kfr_rd_session_send_files_json", CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    internal static extern int SendFiles(ulong session, [MarshalAs(UnmanagedType.LPUTF8Str)] string pathsJson);
}

public sealed class KfrRdBridgeException(string message, Exception? inner = null) : Exception(message, inner);

public sealed record KfrRdLocalIdentity(
    [property: JsonPropertyName("device_id")] string DeviceId,
    [property: JsonPropertyName("one_time_password")] string OneTimePassword,
    [property: JsonPropertyName("online_state")] JsonElement OnlineState,
    [property: JsonPropertyName("account_username")] string? AccountUsername = null,
    [property: JsonPropertyName("formatted_id")] string? FormattedId = null)
{
    internal string DisplayDeviceId => FormattedId ?? KfrRdBridgeClient.FormatDeviceId(DeviceId);
}

public sealed record KfrRdSessionCapabilities(
    [property: JsonPropertyName("live_fps_switch")] bool LiveFpsSwitch = true,
    [property: JsonPropertyName("live_display_switch")] bool LiveDisplaySwitch = true,
    [property: JsonPropertyName("live_privacy_mode")] bool LivePrivacyMode = true,
    [property: JsonPropertyName("live_bitrate_switch")] bool LiveBitrateSwitch = true,
    [property: JsonPropertyName("live_transport_switch")] bool LiveTransportSwitch = true,
    [property: JsonPropertyName("clipboard")] bool Clipboard = true,
    [property: JsonPropertyName("sas")] bool Sas = true,
    [property: JsonPropertyName("gamepad")] bool Gamepad = false)
{
    public static KfrRdSessionCapabilities DefaultRustDesk { get; } = new();

    public static KfrRdSessionCapabilities DefaultMoonlight { get; } = new(
        LiveFpsSwitch: false,
        LiveDisplaySwitch: false,
        LivePrivacyMode: false,
        LiveBitrateSwitch: false,
        LiveTransportSwitch: false,
        Clipboard: false,
        Sas: false,
        Gamepad: true);

    internal static KfrRdSessionCapabilities Resolve(KfrRdSessionCapabilities? reported, string? engine) =>
        reported ?? (string.Equals(engine, KfrRdPreferredEngine.ApolloMoonlight, StringComparison.Ordinal)
            ? DefaultMoonlight
            : DefaultRustDesk);
}

public sealed record KfrRdSessionStats(
    [property: JsonPropertyName("fps")] double Fps,
    [property: JsonPropertyName("rtt_ms")] double RttMs,
    [property: JsonPropertyName("route_tag")] string RouteTag,
    [property: JsonPropertyName("codec")] string Codec,
    [property: JsonPropertyName("width")] uint Width,
    [property: JsonPropertyName("height")] uint Height,
    [property: JsonPropertyName("bitrate_kbps")] double BitrateKbps,
    [property: JsonPropertyName("transport_tier")] string? TransportTier = null,
    [property: JsonPropertyName("fec_recovery_rate")] double? FecRecoveryRate = null,
    [property: JsonPropertyName("target_bitrate_mbps")] double? TargetBitrateMbps = null,
    [property: JsonPropertyName("actual_bitrate_mbps")] double? ActualBitrateMbps = null,
    [property: JsonPropertyName("display_refresh_hz")] int? DisplayRefreshHz = null,
    [property: JsonPropertyName("effective_ceiling_mbps")] uint? EffectiveCeilingMbps = null,
    [property: JsonPropertyName("ceiling_reason")] string? CeilingReason = null,
    [property: JsonPropertyName("engine")] string? Engine = null,
    [property: JsonPropertyName("engine_fallback_reason")] string? EngineFallbackReason = null,
    [property: JsonPropertyName("udp_video_frames_dropped")] ulong? UdpVideoFramesDropped = null,
    [property: JsonPropertyName("capabilities")] KfrRdSessionCapabilities? Capabilities = null,
    [property: JsonPropertyName("rx_fps")] int? RxFps = null,
    [property: JsonPropertyName("decode_fps")] int? DecodeFps = null,
    [property: JsonPropertyName("last_frame_age_ms")] ulong? LastFrameAgeMs = null,
    [property: JsonPropertyName("last_peer_activity_age_ms")] ulong? LastPeerActivityAgeMs = null)
{
    internal string? EngineLabel => KfrRdPreferredEngine.SessionLabel(Engine, EngineFallbackReason);
    internal KfrRdSessionCapabilities EffectiveCapabilities => KfrRdSessionCapabilities.Resolve(Capabilities, Engine);
}

internal sealed record KfrRdPreferredEngine([property: JsonPropertyName("engine")] string Engine)
{
    internal const string Auto = "auto";
    internal const string ApolloMoonlight = "apollo_moonlight";
    internal const string RustDesk = "rustdesk";

    internal static string? SessionLabel(string? engine, string? fallbackReason) => (engine, fallbackReason) switch
    {
        (ApolloMoonlight, _) => "高刷直连模式",
        (RustDesk, "peer_apollo_unavailable") => "标准兼容模式（对端高清串流宿主未就绪，已自动回退）",
        (RustDesk, "route_unreachable") => "标准兼容模式（高刷直连路径不可达，已自动回退）",
        (RustDesk, "moonlight_connection_failed") => "标准兼容模式（高刷直连失败，已自动回退）",
        (RustDesk, { } reason) => $"标准兼容模式（{reason}，已自动回退）",
        (RustDesk, null) => "标准兼容模式",
        _ => engine,
    };
}

internal sealed record KfrRdSidecarStatus(
    [property: JsonPropertyName("available")] bool Available,
    [property: JsonPropertyName("running")] bool Running);

internal sealed record KfrRdAssemblyStatus(
    [property: JsonPropertyName("moonlight_available")] bool MoonlightAvailable,
    [property: JsonPropertyName("easytier")] KfrRdSidecarStatus EasyTier,
    [property: JsonPropertyName("apollo")] KfrRdSidecarStatus Apollo);

internal sealed record KfrRdApolloHostResult(
    [property: JsonPropertyName("apollo")] KfrRdSidecarStatus Apollo);

public sealed record KfrRdServiceStatus(
    [property: JsonPropertyName("installed")] bool Installed,
    [property: JsonPropertyName("running")] bool Running,
    [property: JsonPropertyName("state")] string State,
    [property: JsonPropertyName("backend")] string Backend);

public sealed record KfrRdServiceControlResult(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("state")] string State);

public enum KfrRdSessionMode { Control = 0, ViewOnly = 1, FileTransfer = 2, Terminal = 3, PortForward = 4 }
public enum KfrRdVideoFrameKind { H264 = 0, H265 = 1, PixelBuffer = 2, D3D11SharedHandle = 3 }

public sealed record KfrRdTarget(string PeerId, string Password, KfrRdSessionMode Mode);

internal sealed record RustDeskPeerList([property: JsonPropertyName("peers")] RustDeskPeer[] Peers);

internal sealed record RustDeskPeer(
    [property: JsonPropertyName("id")] string Id,
    [property: JsonPropertyName("alias")] string? Alias = null,
    [property: JsonPropertyName("platform")] string? Platform = null,
    [property: JsonPropertyName("online")] bool Online = false,
    [property: JsonPropertyName("favorite")] bool Favorite = false,
    [property: JsonPropertyName("formatted_id")] string? FormattedId = null,
    [property: JsonPropertyName("display_name")] string? DisplayName = null)
{
    internal string Label => (Favorite ? "★ " : "") + (DisplayName ??
        (string.IsNullOrWhiteSpace(Alias) ? FormattedId ?? KfrRdBridgeClient.FormatDeviceId(Id) : Alias.Trim()));
}

internal sealed record KfrRdEvent(
    [property: JsonPropertyName("type")] string Type,
    [property: JsonPropertyName("session_handle")] ulong? SessionHandle = null,
    [property: JsonPropertyName("state")] string? State = null,
    [property: JsonPropertyName("route_tag")] string? RouteTag = null,
    [property: JsonPropertyName("displays")] KfrRdDisplay[]? Displays = null,
    [property: JsonPropertyName("active_index")] uint? ActiveIndex = null,
    [property: JsonPropertyName("shape")] string? Cursor = null,
    [property: JsonPropertyName("text")] string? Text = null,
    [property: JsonPropertyName("percent")] int? Percent = null,
    [property: JsonPropertyName("progress")] int? Progress = null,
    [property: JsonPropertyName("message")] string? Message = null,
    [property: JsonPropertyName("handle")] ulong? FeatureHandle = null,
    [property: JsonPropertyName("conn_id")] uint? ConnectionId = null,
    [property: JsonPropertyName("peer_id")] string? PeerId = null,
    [property: JsonPropertyName("name")] string? Name = null,
    [property: JsonPropertyName("ip")] string? Ip = null,
    [property: JsonPropertyName("authorized")] bool? Authorized = null,
    [property: JsonPropertyName("title")] string? Title = null,
    [property: JsonPropertyName("is_retry")] bool? IsRetry = null,
    [property: JsonPropertyName("path")] string? Path = null,
    [property: JsonPropertyName("entries")] KfrRdFileEntry[]? Entries = null,
    [property: JsonPropertyName("job_id")] int? JobId = null,
    [property: JsonPropertyName("file_num")] int? FileNumber = null,
    [property: JsonPropertyName("speed")] double? Speed = null,
    [property: JsonPropertyName("finished_size")] ulong? FinishedSize = null,
    [property: JsonPropertyName("total_size")] ulong? TotalSize = null,
    [property: JsonPropertyName("done")] bool? Done = null,
    [property: JsonPropertyName("error")] string? Error = null,
    [property: JsonPropertyName("error_code")] string? ErrorCode = null,
    [property: JsonPropertyName("error_message")] string? ErrorMessage = null,
    [property: JsonPropertyName("error_detail")] string? ErrorDetail = null,
    [property: JsonPropertyName("verbose_mode")] bool? VerboseMode = null,
    [property: JsonPropertyName("diagnostic_report")] string? DiagnosticReport = null,
    [property: JsonPropertyName("terminal_id")] int? TerminalId = null,
    [property: JsonPropertyName("data_base64")] string? DataBase64 = null,
    [property: JsonPropertyName("closed")] bool? Closed = null,
    [property: JsonPropertyName("cursor_id")] long? CursorId = null,
    [property: JsonPropertyName("hotx")] int? CursorHotX = null,
    [property: JsonPropertyName("hoty")] int? CursorHotY = null,
    [property: JsonPropertyName("width")] int? CursorWidth = null,
    [property: JsonPropertyName("height")] int? CursorHeight = null,
    [property: JsonPropertyName("colors_base64")] string? ColorsBase64 = null,
    [property: JsonPropertyName("can_remember")] bool? CanRemember = null,
    [property: JsonPropertyName("prompt")] string? Prompt = null,
    [property: JsonPropertyName("attempt")] int? Attempt = null,
    [property: JsonPropertyName("max_attempts")] int? MaxAttempts = null,
    [property: JsonPropertyName("reason")] string? Reason = null,
    [property: JsonPropertyName("visible")] bool? Visible = null,
    [property: JsonPropertyName("transport_tier")] string? TransportTier = null,
    [property: JsonPropertyName("is_local")] bool? IsLocal = null,
    [property: JsonPropertyName("engine")] string? Engine = null,
    [property: JsonPropertyName("engine_fallback_reason")] string? EngineFallbackReason = null,
    [property: JsonPropertyName("capabilities")] KfrRdSessionCapabilities? Capabilities = null,
    [property: JsonPropertyName("rtt_ms")] double? RttMs = null,
    [property: JsonPropertyName("fps")] double? Fps = null,
    [property: JsonPropertyName("decode_fps")] int? DecodeFps = null,
    [property: JsonPropertyName("bitrate_kbps")] double? BitrateKbps = null,
    [property: JsonPropertyName("last_peer_activity_age_ms")] ulong? LastPeerActivityAgeMs = null,
    [property: JsonPropertyName("png_base64")] string? PngBase64 = null,
    [property: JsonPropertyName("enabled")] bool? Enabled = null,
    [property: JsonPropertyName("controller_number")] ushort? ControllerNumber = null,
    [property: JsonPropertyName("low_freq_motor")] ushort? LowFreqMotor = null,
    [property: JsonPropertyName("high_freq_motor")] ushort? HighFreqMotor = null)
{
    internal ulong? Handle => FeatureHandle ?? SessionHandle;
    [JsonIgnore] internal string? PermissionName => Name;
    [JsonIgnore] internal byte[]? TerminalBytes { get; init; }
}

internal sealed record KfrRdFileEntry(
    string Name, string Path, bool IsDir, ulong Size, long Modified)
{
    public override string ToString() => IsDir ? $"[文件夹] {Name}" : $"{Name}　{FormatSize(Size)}";

    internal static string FormatSize(double bytes) => bytes switch
    {
        >= 1_073_741_824 => $"{bytes / 1_073_741_824:0.##} GB",
        >= 1_048_576 => $"{bytes / 1_048_576:0.##} MB",
        >= 1_024 => $"{bytes / 1_024:0.##} KB",
        _ => $"{bytes:0} B",
    };
}

internal sealed record KfrRdPasswordStatus(bool HasPassword, string VerificationMethod, bool AllowSameAccount = true);
internal sealed record KfrRdRemoteAssistState(bool Enabled);
internal sealed record KfrRdRemoteAssistResult(bool Ok, bool Enabled);
internal sealed record KfrRdClearPasswordResult(bool Ok, bool HasPassword);
internal sealed record KfrRdApproveModeResult(bool Ok, string VerificationMethod);
internal sealed record KfrRdAudioDevice(string Id, string Name, bool IsDefault)
{
    public override string ToString() => IsDefault ? $"{Name}（默认）" : Name;
}
internal sealed record KfrRdAudioDevices(KfrRdAudioDevice[] Devices, string Selected);
internal sealed record KfrRdAudioSelection(bool Ok, string Selected);
internal sealed record KfrRdFileReply(bool Ok, int? JobId = null);

public sealed record KfrRdBootstrapResult(
    [property: JsonPropertyName("id_server")] string IdServer = "",
    [property: JsonPropertyName("relay_server")] string RelayServer = "",
    [property: JsonPropertyName("api_server")] string ApiServer = "",
    [property: JsonPropertyName("key")] string Key = "",
    [property: JsonPropertyName("allow_register")] bool? AllowRegister = null,
    [property: JsonPropertyName("server_version")] string? ServerVersion = null)
{
    public RustDeskServerConfig ToServerConfig() => new(IdServer, RelayServer, ApiServer, Key);
}

public sealed record KfrRdStreamPresetResult(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("preset")] string Preset = "balanced_60",
    [property: JsonPropertyName("target_fps")] int TargetFps = 60);

public sealed record KfrRdPreferredCodecResult(
    [property: JsonPropertyName("ok")] bool Ok,
    [property: JsonPropertyName("codec")] string Codec = "auto");

internal sealed record KfrRdDisplay(
    [property: JsonPropertyName("index")] uint Index,
    [property: JsonPropertyName("name")] string Name,
    [property: JsonPropertyName("width")] uint Width,
    [property: JsonPropertyName("height")] uint Height,
    [property: JsonPropertyName("refresh_rate_hz")] int RefreshRateHz = 0,
    [property: JsonPropertyName("is_virtual")] bool IsVirtual = false);

internal sealed record KfrRdUsbInterface(string Name, string Ip, string Kind);
internal sealed record KfrRdTransportMode(string Mode, KfrRdUsbInterface[] UsbInterfaces);
internal sealed record KfrRdTransportModeResult(bool Ok, string Mode);
internal sealed record KfrRdStreamBitrate(
    int BitrateMbps, [property: JsonPropertyName("chroma_444")] bool Chroma444);
internal sealed record KfrRdStreamBitrateResult(
    bool Ok, int BitrateMbps, [property: JsonPropertyName("chroma_444")] bool Chroma444);
internal sealed record KfrRdAutoLock(bool Enabled);
internal sealed record KfrRdAutoLockResult(bool Ok, bool Enabled);

public sealed record KfrRdNetworkEndpointProbe(
    [property: JsonPropertyName("configured")] bool Configured = false,
    [property: JsonPropertyName("reachable")] bool Reachable = false,
    [property: JsonPropertyName("rtt_ms")] double? RttMs = null,
    [property: JsonPropertyName("detail")] string? Detail = null,
    [property: JsonPropertyName("probe_depth")] string? ProbeDepth = null);

public sealed record KfrRdStunProbe(
    [property: JsonPropertyName("configured")] bool Configured = false,
    [property: JsonPropertyName("reachable")] bool Reachable = false,
    [property: JsonPropertyName("rtt_ms")] double? RttMs = null,
    [property: JsonPropertyName("reflexive_addr")] string? ReflexiveAddr = null,
    [property: JsonPropertyName("detail")] string? Detail = null);

public sealed record KfrRdUdpRelayProbe(
    [property: JsonPropertyName("configured")] bool Configured = false,
    [property: JsonPropertyName("reachable")] bool Reachable = false,
    [property: JsonPropertyName("detail")] string? Detail = null,
    [property: JsonPropertyName("rtt_ms")] ulong? RttMs = null,
    [property: JsonPropertyName("probe_depth")] string? ProbeDepth = null);

public sealed record KfrRdDirectPathsProbe(
    [property: JsonPropertyName("usb_wired")] int UsbWired = 0,
    [property: JsonPropertyName("lan_v4")] int LanV4 = 0,
    [property: JsonPropertyName("tailscale_vip")] int TailscaleVip = 0,
    [property: JsonPropertyName("global_ipv6")] int GlobalIpv6 = 0);

public sealed record KfrRdHostReadyProbe(
    [property: JsonPropertyName("easytier_available")] bool EasyTierAvailable = false,
    [property: JsonPropertyName("easytier_running")] bool EasyTierRunning = false,
    [property: JsonPropertyName("apollo_available")] bool ApolloAvailable = false,
    [property: JsonPropertyName("apollo_running")] bool ApolloRunning = false);

public sealed record KfrRdNetworkDiagnosticReport(
    [property: JsonPropertyName("checked_at_unix_ms")] long CheckedAtUnixMs = 0,
    [property: JsonPropertyName("api")] KfrRdNetworkEndpointProbe? Api = null,
    [property: JsonPropertyName("stun")] KfrRdStunProbe? Stun = null,
    [property: JsonPropertyName("udp_relay")] KfrRdUdpRelayProbe? UdpRelay = null,
    [property: JsonPropertyName("ws_relay")] KfrRdNetworkEndpointProbe? WsRelay = null,
    [property: JsonPropertyName("direct_paths")] KfrRdDirectPathsProbe? DirectPaths = null,
    [property: JsonPropertyName("host_ready")] KfrRdHostReadyProbe? HostReady = null,
    [property: JsonPropertyName("summary")] string Summary = "");

internal static class NetworkDoctorFormatter
{
    internal static string FormatEndpointProbe(KfrRdNetworkEndpointProbe? probe)
    {
        if (probe is null || !probe.Configured) return "未配置";
        return FormatProbeResult(probe.Reachable, probe.RttMs, probe.ProbeDepth, probe.Detail);
    }

    internal static string FormatStunProbe(KfrRdStunProbe? probe)
    {
        if (probe is null || !probe.Configured) return "未配置";
        string status = probe.Reachable ? "可达" : "不可达";
        string rtt = probe.RttMs is { } ms ? $" · {ms:F0} ms" : "";
        string addr = string.IsNullOrWhiteSpace(probe.ReflexiveAddr) ? "" : $" · 反射地址 {probe.ReflexiveAddr.Trim()}";
        string detail = string.IsNullOrWhiteSpace(probe.Detail) ? "" : $"（{probe.Detail.Trim()}）";
        return $"{status}{rtt}{addr}{detail}";
    }

    internal static string FormatUdpRelayProbe(KfrRdUdpRelayProbe? probe)
    {
        if (probe is null || !probe.Configured) return "未配置";
        return FormatProbeResult(probe.Reachable, probe.RttMs is { } ms ? (double)ms : null, probe.ProbeDepth, probe.Detail);
    }

    internal static string FormatProbeResult(bool reachable, double? rttMs, string? probeDepth, string? detail)
    {
        string rtt = rttMs is { } ms ? $" · {ms:F0} ms" : "";
        string trimmedDetail = detail?.Trim() ?? "";
        string detailSuffix = trimmedDetail.Length > 0 ? $"（{trimmedDetail}）" : "";
        string rawDepth = probeDepth?.Trim() ?? "";
        string normalizedDepth = rawDepth.ToLowerInvariant();

        if (normalizedDepth == "http_auth_required")
            return $"TLS 可达（需登录验权）{rtt}{detailSuffix}";
        if (normalizedDepth == "http_rejected")
            return trimmedDetail.Length > 0
                ? $"不可达{rtt}{detailSuffix}"
                : $"不可达{rtt}（入口拒绝）";

        if (!reachable)
        {
            if (trimmedDetail.Length > 0) return $"不可达{rtt}{detailSuffix}";
            string reason = normalizedDepth switch
            {
                "handshake" or "udp_handshake" or "relay_handshake" or "tls_websocket" or "ws_handshake"
                    or "wss_handshake" or "websocket_handshake" or "websocket" or "protocol_handshake" => "握手失败或无响应",
                "tls_handshake" or "tls" => "TLS 握手失败",
                "tcp_connect" or "tcp" => "TCP 连接失败",
                "dns_only" or "dns" or "resolve" => "域名解析失败",
                _ => "",
            };
            return reason.Length > 0 ? $"不可达（{reason}）" : "不可达";
        }

        string status = normalizedDepth switch
        {
            "" or "none" => "可达",
            "handshake" or "udp_handshake" or "relay_handshake" or "tls_websocket" or "ws_handshake"
                or "wss_handshake" or "websocket_handshake" or "websocket" or "protocol_handshake" => "握手正常",
            "stun_binding" => "STUN 绑定正常",
            "tls_handshake" or "tls" => "TLS 握手正常",
            "http" or "http_get" or "http_bootstrap" => "接口响应正常",
            "tcp_connect" or "tcp" => "TCP 连通（未验握手）",
            "dns_only" or "dns" or "resolve" => "仅完成域名解析",
            _ when normalizedDepth.Contains("handshake", StringComparison.Ordinal)
                || normalizedDepth.Contains("websocket", StringComparison.Ordinal)
                || normalizedDepth.Contains("echo", StringComparison.Ordinal)
                || normalizedDepth.Contains("ping", StringComparison.Ordinal)
                || normalizedDepth.Contains("pong", StringComparison.Ordinal)
                || normalizedDepth.Contains("ack", StringComparison.Ordinal) => "握手正常",
            _ => $"可达（{rawDepth}）",
        };
        return $"{status}{rtt}{detailSuffix}";
    }

    internal static bool HasAnyDirectPath(KfrRdDirectPathsProbe? paths) =>
        paths is not null && (paths.UsbWired > 0 || paths.LanV4 > 0 || paths.TailscaleVip > 0 || paths.GlobalIpv6 > 0);

    internal static string FormatDirectPaths(KfrRdDirectPathsProbe? paths)
    {
        if (paths is null) return "未检测到";
        var available = new List<string>(4);
        if (paths.UsbWired > 0) available.Add(paths.UsbWired > 1 ? $"USB 有线 ×{paths.UsbWired}" : "USB 有线");
        if (paths.LanV4 > 0) available.Add(paths.LanV4 > 1 ? $"局域网 IPv4 ×{paths.LanV4}" : "局域网 IPv4");
        if (paths.TailscaleVip > 0) available.Add(paths.TailscaleVip > 1 ? $"虚拟网 VIP ×{paths.TailscaleVip}" : "虚拟网 VIP");
        if (paths.GlobalIpv6 > 0) available.Add(paths.GlobalIpv6 > 1 ? $"公网 IPv6 ×{paths.GlobalIpv6}" : "公网 IPv6");
        return available.Count > 0 ? string.Join(" · ", available) : "未检测到直连路径";
    }

    internal static string FormatHostReady(KfrRdHostReadyProbe? host)
    {
        if (host is null) return "未知";
        string easyTier = host.EasyTierRunning ? "运行中" : (host.EasyTierAvailable ? "已安装未运行" : "未安装");
        string apollo = host.ApolloRunning ? "运行中" : (host.ApolloAvailable ? "已安装未运行" : "未安装");
        return $"智能组网：{easyTier} · 高清串流宿主：{apollo}";
    }
}

internal static class WakeOnLanAddress
{
    internal static string? Normalize(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return null;
        string trimmed = raw.Trim();
        if (trimmed.Contains('\0')) return null;

        Span<char> hex = stackalloc char[12];
        int count = 0;
        foreach (char ch in trimmed)
        {
            if (ch is ':' or '-' or '.') continue;
            if (!Uri.IsHexDigit(ch) || count >= 12) return null;
            hex[count++] = char.ToUpperInvariant(ch);
        }
        if (count != 12) return null;

        Span<char> formatted = stackalloc char[17];
        int dst = 0;
        for (int i = 0; i < 12; i += 2)
        {
            if (i > 0) formatted[dst++] = ':';
            formatted[dst++] = hex[i];
            formatted[dst++] = hex[i + 1];
        }
        return new string(formatted);
    }

    internal static bool IsValid(string? raw) => Normalize(raw) is not null;
}

internal sealed record KfrRdTransportModeRequest(
    [property: JsonPropertyName("mode")] string Mode,
    [property: JsonPropertyName("peer_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? PeerId,
    [property: JsonPropertyName("session_handle"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] ulong? SessionHandle);

internal sealed record KfrRdStreamBitrateRequest(
    [property: JsonPropertyName("bitrate_mbps")] int BitrateMbps,
    [property: JsonPropertyName("chroma_444")] bool Chroma444,
    [property: JsonPropertyName("peer_id"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? PeerId,
    [property: JsonPropertyName("session_handle"), JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] ulong? SessionHandle);

public sealed class KfrRdBridgeClient : IDisposable
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        RespectRequiredConstructorParameters = true,
        RespectNullableAnnotations = true,
    };
    private readonly string _configDirectory = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "KenFutRemote");
    private readonly object _lifecycle = new();
    private readonly Dictionary<ulong, KfrRdBridgeNative.VideoCallback?> _sessions = [];
    private readonly Dictionary<ulong, HashSet<(KfrRdInputEventKind Kind, uint Code)>> _legacyHeldInputs = [];
    private static volatile bool _binaryInputUnavailable;
    private KfrRdBridgeNative.EventCallback? _eventCallback;
    private bool _initialized;
    private bool _disposed;

    internal event Action<KfrRdEvent>? EventReceived;
    internal string? AccountName { get; private set; }

    public RustDeskServerConfig GetServerConfig() => Call<RustDeskServerConfig>("get_server_config", "读取服务器配置");

    public RustDeskServerConfig SetServerConfig(RustDeskServerConfig config) =>
        Call<RustDeskServerConfig>("set_server_config", "保存服务器配置", config);

    public KfrRdServiceStatus GetServiceStatus() =>
        Call<KfrRdServiceStatus>("get_service_status", "读取系统服务状态");

    public KfrRdServiceControlResult ControlService(string action) =>
        Call<KfrRdServiceControlResult>("control_service", "控制系统服务", new { action });

    public Task<KfrRdBootstrapResult> BootstrapServerAsync(string serverUrl)
    {
        string trimmed = serverUrl.Trim();
        if (string.IsNullOrEmpty(trimmed))
            throw new KfrRdBridgeException("请输入 https:// 服务器网址或单行 kfr:// 接入码。");
        return Task.Run(() => Call<KfrRdBootstrapResult>(
            "bootstrap_server", "同步服务器配置", new { server_url = trimmed }));
    }

    public Task<KfrRdStreamPresetResult> SetStreamPresetAsync(
        string preset, string? peerId = null, ulong? sessionHandle = null)
    {
        var parameters = new Dictionary<string, object> { ["preset"] = preset };
        if (!string.IsNullOrWhiteSpace(peerId)) parameters["peer_id"] = peerId;
        if (sessionHandle is > 0) parameters["session_handle"] = sessionHandle.Value;
        return Task.Run(() => Call<KfrRdStreamPresetResult>("set_stream_preset", "切换串流预设", parameters));
    }

    public Task<KfrRdPreferredCodecResult> SetPreferredCodecAsync(
        string codec, string? peerId = null, ulong? sessionHandle = null)
    {
        var parameters = new Dictionary<string, object> { ["codec"] = codec };
        if (!string.IsNullOrWhiteSpace(peerId)) parameters["peer_id"] = peerId;
        if (sessionHandle is > 0) parameters["session_handle"] = sessionHandle.Value;
        return Task.Run(() => Call<KfrRdPreferredCodecResult>("set_preferred_codec", "切换首选视频编码器", parameters));
    }

    internal Task<KfrRdTransportModeResult> SetTransportModeAsync(
        string mode, string? peerId = null, ulong? sessionHandle = null) =>
        Task.Run(() => Call<KfrRdTransportModeResult>("set_transport_mode", "切换传输方式",
            new KfrRdTransportModeRequest(mode, peerId, sessionHandle)));

    internal Task<KfrRdTransportMode> GetTransportModeAsync() =>
        Task.Run(() => Call<KfrRdTransportMode>("get_transport_mode", "读取传输方式"));

    internal Task<KfrRdStreamBitrateResult> SetStreamBitrateAsync(
        int bitrateMbps, bool chroma444 = false, string? peerId = null, ulong? sessionHandle = null) =>
        Task.Run(() => Call<KfrRdStreamBitrateResult>("set_stream_bitrate", "调整串流码率",
            new KfrRdStreamBitrateRequest(bitrateMbps, chroma444, peerId, sessionHandle)));

    internal Task<KfrRdStreamBitrate> GetStreamBitrateAsync() =>
        Task.Run(() => Call<KfrRdStreamBitrate>("get_stream_bitrate", "读取串流码率"));

    internal Task<KfrRdAutoLockResult> SetAutoLockOnDisconnectAsync(bool enabled) =>
        Task.Run(() => Call<KfrRdAutoLockResult>("set_auto_lock_on_disconnect", "设置断开时锁屏", new { enabled }));

    internal Task<KfrRdAutoLock> GetAutoLockOnDisconnectAsync() =>
        Task.Run(() => Call<KfrRdAutoLock>("get_auto_lock_on_disconnect", "读取断开时锁屏设置"));

    internal Task<KfrRdPreferredEngine> GetPreferredEngineAsync() =>
        Task.Run(() => Call<KfrRdPreferredEngine>("get_preferred_engine", "读取优先引擎"));

    internal Task<KfrRdPreferredEngine> SetPreferredEngineAsync(string engine) =>
        Task.Run(() => Call<KfrRdPreferredEngine>("set_preferred_engine", "更新优先引擎", new { engine }));

    internal Task<KfrRdAssemblyStatus> GetAssemblyStatusAsync() =>
        Task.Run(() => Call<KfrRdAssemblyStatus>("get_assembly_status", "读取连接引擎状态"));

    internal async Task<KfrRdAssemblyStatus> InstallAssemblyComponentsAsync(Action<int, string> onProgress)
    {
        void Report(KfrRdEvent update)
        {
            if (update is { Type: "assembly_install_progress", Progress: int percent, Message: string message })
                onProgress(percent, message);
        }

        EventReceived += Report;
        try
        {
            return await Task.Run(() =>
            {
                lock (_lifecycle) EnsureInitialized();
                return Decode<KfrRdAssemblyStatus>(
                    KfrRdBridgeNative.RpcCall("install_assembly_components", "{}"), "下载并初始化组件");
            }).ConfigureAwait(false);
        }
        finally { EventReceived -= Report; }
    }

    internal Task<KfrRdApolloHostResult> SetApolloHostEnabledAsync(bool enabled) =>
        Task.Run(() => Call<KfrRdApolloHostResult>("set_apollo_host_enabled", "更新高清串流宿主", new { enabled }));

    public KfrRdNetworkDiagnosticReport DiagnoseNetwork()
    {
        lock (_lifecycle) EnsureInitialized();
        return Decode<KfrRdNetworkDiagnosticReport>(
            KfrRdBridgeNative.RpcCall("diagnose_network", "{}"), "网络与链路体检");
    }

    public Task<KfrRdNetworkDiagnosticReport> DiagnoseNetworkAsync() =>
        Task.Run(DiagnoseNetwork);

    public void SendWakeOnLan(string mac, string? broadcastIp = null, ushort port = 9)
    {
        string normalizedMac = WakeOnLanAddress.Normalize(mac)
            ?? throw new KfrRdBridgeException("MAC 地址格式无效，请输入如 AA:BB:CC:DD:EE:FF 的 6 字节地址。");
        string? cleanedBroadcast = string.IsNullOrWhiteSpace(broadcastIp) ? null : broadcastIp.Trim();
        if (cleanedBroadcast is not null && cleanedBroadcast.Contains('\0'))
            throw new KfrRdBridgeException("广播地址含有无效字符。");
        var result = Call<CommandResponse>("send_wol", "发送远程唤醒信号", new
        {
            mac = normalizedMac,
            broadcast_ip = cleanedBroadcast,
            port = port == 0 ? (ushort)9 : port,
        });
        if (!result.Ok) throw new KfrRdBridgeException("远程唤醒信号未发送，请检查网络后重试。");
    }

    public void SendGamepadEvent(
        ulong session,
        byte controllerNumber,
        ushort activeMask,
        uint buttonFlags,
        byte leftTrigger,
        byte rightTrigger,
        short leftX,
        short leftY,
        short rightX,
        short rightY) =>
        WithSession(session, () =>
        {
            var result = Call<CommandResponse>("send_gamepad_event", "发送手柄输入", new
            {
                session_handle = session,
                controller_number = controllerNumber,
                active_gamepad_mask = activeMask,
                button_flags = buttonFlags,
                left_trigger = leftTrigger,
                right_trigger = rightTrigger,
                left_stick_x = leftX,
                left_stick_y = leftY,
                right_stick_x = rightX,
                right_stick_y = rightY,
            });
            if (!result.Ok) throw new KfrRdBridgeException("手柄输入未发送。");
            return true;
        });

    public KfrRdLocalIdentity GetLocalIdentity()
    {
        var identity = Call<KfrRdLocalIdentity>("get_local_identity", "读取本机 ID");
        if (!string.IsNullOrWhiteSpace(identity.AccountUsername))
        {
            AccountName = identity.AccountUsername;
        }
        return identity;
    }

    internal static string FormatDeviceId(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return "—";
        string trimmed = raw.Trim();
        string compact = trimmed.Replace(" ", "");
        if (compact.Length < 6 || !compact.All(char.IsAsciiDigit)) return trimmed;

        var formatted = new System.Text.StringBuilder(compact.Length + (compact.Length - 1) / 3);
        for (int index = 0; index < compact.Length; index++)
        {
            if (index > 0 && index % 3 == 0) formatted.Append(' ');
            formatted.Append(compact[index]);
        }
        return formatted.ToString();
    }

    public string RefreshOneTimePassword() =>
        Call<PasswordResponse>("refresh_one_time_password", "刷新一次性密码").Password;

    private sealed record PasswordResponse([property: JsonPropertyName("one_time_password")] string Password);
    private sealed record LoginResponse([property: JsonPropertyName("access_token")] string AccessToken);
    private sealed record CommandResponse(bool Ok);

    internal KfrRdPasswordStatus GetPermanentPasswordStatus() =>
        Call<KfrRdPasswordStatus>("get_permanent_password_status", "读取固定密码状态");

    internal KfrRdRemoteAssistState GetRemoteAssistEnabled() =>
        Call<KfrRdRemoteAssistState>("get_remote_assist_enabled", "读取远程协助设置");

    internal KfrRdRemoteAssistResult SetRemoteAssistEnabled(bool enabled) =>
        Call<KfrRdRemoteAssistResult>("set_remote_assist_enabled", "保存远程协助设置", new { enabled });

    internal KfrRdClearPasswordResult ClearPermanentPassword() =>
        Call<KfrRdClearPasswordResult>("clear_permanent_password", "清除固定密码");

    internal KfrRdApproveModeResult SetApproveMode(string verificationMethod) =>
        Call<KfrRdApproveModeResult>("set_approve_mode", "保存密码验证方式",
            new { verification_method = verificationMethod });

    internal KfrRdAudioDevices ListAudioDevices() =>
        Call<KfrRdAudioDevices>("list_audio_devices", "读取音频设备");

    internal KfrRdAudioSelection SetAudioDevice(string deviceId) =>
        Call<KfrRdAudioSelection>("set_audio_device", "选择音频设备", new { device_id = deviceId });

    internal void SetPermanentPassword(string password, string verificationMethod)
    {
        var result = Call<CommandResponse>("set_permanent_password", "保存固定密码",
            new { password, verification_method = verificationMethod });
        if (!result.Ok) throw new KfrRdBridgeException("固定密码未保存，请检查验证方式后重试。");
    }

    internal void SetAllowSameAccount(bool enabled)
    {
        var result = Call<CommandResponse>("set_allow_same_account", "保存同账号免密设置", new { enabled });
        if (!result.Ok) throw new KfrRdBridgeException("同账号免密设置未保存，请重试。");
    }

    internal void AcceptIncoming(uint id) => IncomingCommand(() => KfrRdBridgeNative.AcceptIncoming(id), "接受连接");
    internal void RejectIncoming(uint id) => IncomingCommand(() => KfrRdBridgeNative.RejectIncoming(id), "拒绝连接");
    internal void DisconnectIncoming(uint id) => IncomingCommand(() => KfrRdBridgeNative.DisconnectIncoming(id), "断开主控连接");

    internal void SubmitTwoFactor(ulong session, string code, bool trustDevice)
    {
        if (code.Length != 6 || !code.All(char.IsAsciiDigit))
            throw new KfrRdBridgeException("请输入 6 位数字验证码。");
        Command(session, () => KfrRdBridgeNative.SubmitTwoFactor(session, code, trustDevice ? 1 : 0), "提交验证码");
    }

    internal KfrRdFileReply FileCall(ulong session, string operation, object parameters) =>
        WithSession(session, () => WithAvailableExport(() => Decode<KfrRdFileReply>(
            KfrRdBridgeNative.FileCall(session, operation, JsonSerializer.Serialize(parameters)), "操作远端文件")));

    internal void TerminalCall(ulong session, string operation, object parameters) => Command(session,
        () => KfrRdBridgeNative.TerminalCall(session, operation, JsonSerializer.Serialize(parameters)), "操作远程终端");

    private void IncomingCommand(Func<int> send, string operation)
    {
        lock (_lifecycle)
        {
            EnsureInitialized();
            Check(WithAvailableExport(send), operation);
        }
    }

    internal void Login(string username, string password, string? totpCode)
    {
        var request = new Dictionary<string, string> { ["username"] = username, ["password"] = password };
        if (!string.IsNullOrWhiteSpace(totpCode)) request["totp_code"] = totpCode;
        var response = Call<LoginResponse>("api_login", "登录 RustDesk", request);
        if (string.IsNullOrEmpty(response.AccessToken)) throw new KfrRdBridgeException("登录失败，请检查账号与服务器设置。");
        AccountName = username;
    }

    internal void Logout()
    {
        Call<JsonElement>("api_logout", "退出登录");
        AccountName = null;
    }

    public T Call<T>(string method, string operation, object? parameters = null)
    {
        lock (_lifecycle)
        {
            EnsureInitialized();
            return Decode<T>(KfrRdBridgeNative.RpcCall(method, JsonSerializer.Serialize(parameters ?? new { })), operation);
        }
    }

    internal ulong Connect(KfrRdTarget target, Action<IntPtr, uint, uint, ulong>? present = null, Action<Exception>? onError = null)
    {
        if (target.PeerId.Contains('\0') || target.Password.Contains('\0'))
            throw new KfrRdBridgeException("连接信息含有无效字符。");
        lock (_lifecycle)
        {
            EnsureInitialized();
            ulong handle = KfrRdBridgeNative.Connect(target.PeerId, target.Password, (int)target.Mode);
            if (handle == 0) throw new KfrRdBridgeException("无法创建远程会话，请检查设备 ID、密码和服务器设置。");
            if (present is null)
            {
                _sessions.Add(handle, null);
                return handle;
            }
            KfrRdBridgeNative.VideoCallback callback = (_, kind, data, _, width, height, _, luid, _) =>
            {
                try
                {
                    if ((KfrRdVideoFrameKind)kind != KfrRdVideoFrameKind.D3D11SharedHandle || data == IntPtr.Zero)
                        throw new KfrRdBridgeException("远端发送了当前 Windows 无法显示的画面格式。");
                    present(data, width, height, luid);
                }
                catch (Exception exception) { onError?.Invoke(exception); }
            };
            _sessions.Add(handle, callback);
            KfrRdBridgeNative.SetVideoCallback(handle, callback, IntPtr.Zero);
            return handle;
        }
    }

    public void Disconnect(ulong handle)
    {
        lock (_lifecycle)
        {
            if (!_sessions.TryGetValue(handle, out var callback)) return;
            if (callback is not null) KfrRdBridgeNative.SetVideoCallback(handle, null, IntPtr.Zero);
            KfrRdBridgeNative.Disconnect(handle);
            _sessions.Remove(handle);
            _legacyHeldInputs.Remove(handle);
            GC.KeepAlive(callback);
        }
    }

    public KfrRdSessionStats GetStats(ulong session) =>
        WithSession(session, () => Decode<KfrRdSessionStats>(KfrRdBridgeNative.Stats(session), "读取会话统计"));

    public void SetFps(ulong session, uint fps) => Command(session, () => KfrRdBridgeNative.SetFps(session, fps), "调整帧率");
    public void SwitchDisplay(ulong session, uint display) => Command(session, () => KfrRdBridgeNative.SwitchDisplay(session, display), "切换显示器");
    public void SetPrivacyMode(ulong session, bool enabled) => Command(session, () => KfrRdBridgeNative.SetPrivacyMode(session, enabled ? 1 : 0), "切换隐私模式");
    public void SetAudioMute(ulong session, bool muted) => Command(session, () => KfrRdBridgeNative.SetAudioMute(session, muted ? 1 : 0), "调整声音");
    public void SendSas(ulong session) => Command(session, () => KfrRdBridgeNative.SendSas(session), "发送安全按键");
    public void SendInput(ulong session, object input) => Command(session,
        () => KfrRdBridgeNative.SendInput(session, JsonSerializer.Serialize(input)), "发送输入");

    // 会话关闭前，调用方先等待输入队列发送完毕。
    internal unsafe void SendInputEvents(ulong session, ReadOnlySpan<KfrRdInputEvent> events)
    {
        if (events.IsEmpty) return;
        if (!_binaryInputUnavailable)
        {
            try
            {
                fixed (KfrRdInputEvent* pointer = events)
                    Check(KfrRdBridgeNative.SendInputEvents(session, pointer, (nuint)events.Length), "发送输入");
                return;
            }
            catch (EntryPointNotFoundException)
            {
                _binaryInputUnavailable = true;
            }
        }
        SendLegacyInputEvents(session, events);
    }

    private void SendLegacyInputEvents(ulong session, ReadOnlySpan<KfrRdInputEvent> events)
    {
        lock (_lifecycle)
        {
            if (!_sessions.ContainsKey(session)) throw new KfrRdBridgeException("远程会话已断开。");
            if (!_legacyHeldInputs.TryGetValue(session, out var held))
                _legacyHeldInputs.Add(session, held = []);
            foreach (ref readonly var input in events)
            {
                var kind = (KfrRdInputEventKind)input.Kind;
                if (kind == KfrRdInputEventKind.ReleaseAll)
                {
                    // 旧版 JSON 输入没有 release_all，以已发出的按键和鼠标按下记录生成松开事件。
                    foreach (var (heldKind, code) in held.ToArray())
                    {
                        SendInput(session, LegacyButtonOrKey(heldKind, code, 0));
                        held.Remove((heldKind, code));
                    }
                    continue;
                }
                object payload = kind switch
                {
                    KfrRdInputEventKind.MouseMoveAbs => new { type = "mouse_move", x = input.A, y = input.B },
                    KfrRdInputEventKind.MouseWheel => new
                    {
                        type = "mouse_wheel",
                        x = (int)Math.Round(input.A * KfrRdBridgeNative.WindowsWheelDeltaPerStep),
                        y = (int)Math.Round(input.B * KfrRdBridgeNative.WindowsWheelDeltaPerStep),
                    },
                    KfrRdInputEventKind.MouseButton or KfrRdInputEventKind.Key => LegacyButtonOrKey(kind, input.Code, input.Flags),
                    _ => throw new KfrRdBridgeException("当前连接组件不支持此输入，请更新应用。"),
                };
                SendInput(session, payload);
                if (kind is KfrRdInputEventKind.MouseButton or KfrRdInputEventKind.Key)
                {
                    if ((input.Flags & 1) != 0) held.Add((kind, input.Code));
                    else held.Remove((kind, input.Code));
                }
            }
        }
    }

    private static object LegacyButtonOrKey(KfrRdInputEventKind kind, uint code, uint flags) =>
        kind == KfrRdInputEventKind.Key
            ? new { type = "key", scancode = code, pressed = (flags & 1) != 0, modifiers = (flags >> 8) & 0x0F }
            : new { type = "mouse_button", button = code, pressed = (flags & 1) != 0 };

    public void SetClipboard(ulong session, string text) =>
        SetClipboard(session, text, static () => true);

    internal bool SetClipboard(ulong session, string text, Func<bool> canSend) =>
        WithSession(session, () =>
        {
            if (!canSend()) return false;
            Call<CommandResponse>("set_clipboard", "同步剪贴板", new { session_handle = session, text });
            return true;
        });

    internal bool SetClipboardImage(ulong session, byte[] pngBytes, Func<bool> canSend) =>
        WithSession(session, () =>
        {
            if (!canSend()) return false;
            Call<CommandResponse>("set_clipboard_image", "同步图片剪贴板",
                new { session_handle = session, png_base64 = Convert.ToBase64String(pngBytes) });
            return true;
        });
    public void SendFiles(ulong session, IReadOnlyList<string> paths) => Command(session,
        () => KfrRdBridgeNative.SendFiles(session, JsonSerializer.Serialize(paths)), "发送文件");

    public void Dispose()
    {
        lock (_lifecycle)
        {
            if (_disposed) return;
            _disposed = true;
            if (!_initialized) return;
            foreach (ulong handle in _sessions.Keys.ToArray()) Disconnect(handle);
            KfrRdBridgeNative.SetEventCallback(null, IntPtr.Zero);
            KfrRdBridgeNative.Shutdown();
            _eventCallback = null;
        }
    }

    private void EnsureInitialized()
    {
        if (_disposed) throw new KfrRdBridgeException("连接组件已关闭，请重新打开应用。");
        if (_initialized) return;
        try
        {
            uint version = KfrRdBridgeNative.AbiVersion();
            if (version != 1) throw new KfrRdBridgeException($"RustDesk 连接组件版本为 {version}，请安装 ABI 1 版本。");
            Check(KfrRdBridgeNative.Init(_configDirectory), "初始化 RustDesk");
            _eventCallback = OnEvent;
            KfrRdBridgeNative.SetEventCallback(_eventCallback, IntPtr.Zero);
            _initialized = true;
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            throw new KfrRdBridgeException("无法加载 RustDesk 连接组件，请检查应用安装。", error);
        }
    }

    private void OnEvent(IntPtr pointer, IntPtr _)
    {
        // 事件字符串只在回调期间有效，由 Rust 管理。
        try
        {
            if (Marshal.PtrToStringUTF8(pointer) is { } json &&
                DecodeEvent(json) is { } message)
                EventReceived?.Invoke(message);
        }
        catch (Exception error) { System.Diagnostics.Debug.WriteLine($"RustDesk 事件处理失败（{error.GetType().Name}）。"); }
    }

    internal static KfrRdEvent? DecodeEvent(string json)
    {
        var message = JsonSerializer.Deserialize<KfrRdEvent>(json, JsonOptions);
        if (message is not { Type: "terminal_output", DataBase64: { Length: > 0 } encoded }) return message;
        try { return message with { TerminalBytes = Convert.FromBase64String(encoded) }; }
        catch (FormatException) { return message with { Error = "收到无效的终端输出。" }; }
    }

    private T WithSession<T>(ulong session, Func<T> action)
    {
        lock (_lifecycle)
        {
            if (!_sessions.ContainsKey(session)) throw new KfrRdBridgeException("远程会话已断开。");
            return action();
        }
    }

    private void Command(ulong session, Func<int> send, string operation) =>
        Check(WithSession(session, () => WithAvailableExport(send)), operation);

    private static T WithAvailableExport<T>(Func<T> action)
    {
        try { return action(); }
        catch (EntryPointNotFoundException error)
        {
            throw new KfrRdBridgeException("当前连接组件不支持此功能，请更新应用后重试。", error);
        }
    }

    private static void Check(int status, string operation)
    {
        if (status != 0) throw new KfrRdBridgeException($"{operation}失败（{status}），请检查设置或连接后重试。");
    }

    private static T Decode<T>(IntPtr pointer, string operation)
    {
        if (pointer == IntPtr.Zero) throw new KfrRdBridgeException($"{operation}失败，请检查连接组件与服务器设置。");
        try
        {
            string json = Marshal.PtrToStringUTF8(pointer) ?? throw new JsonException();
            using var document = JsonDocument.Parse(json);
            JsonElement value = document.RootElement;
            if (value.ValueKind == JsonValueKind.String)
                throw new KfrRdBridgeException(ReadErrorText(value) ??
                    $"{operation}未完成，请检查服务器配置或权限后重试。");
            if (value.ValueKind != JsonValueKind.Object) throw new JsonException();
            if ((value.TryGetProperty("ok", out var ok) && ok.ValueKind == JsonValueKind.False) ||
                (value.TryGetProperty("error", out var error) && error.ValueKind is not (JsonValueKind.Null or JsonValueKind.False)) ||
                (value.TryGetProperty("error_message", out var errorMessage) && ReadErrorText(errorMessage) is not null))
                throw new KfrRdBridgeException(ReadErrorText(value) ??
                    $"{operation}未完成，请检查服务器配置或权限后重试。");
            try { return value.Deserialize<T>(JsonOptions) ?? throw new JsonException(); }
            catch (JsonException decodeError) when (ReadErrorText(value) is { } message)
            {
                throw new KfrRdBridgeException(message, decodeError);
            }
        }
        catch (JsonException error) { throw new KfrRdBridgeException($"无法读取{operation}的结果。", error); }
        finally { KfrRdBridgeNative.FreeString(pointer); }
    }

    private static string? ReadErrorText(JsonElement value)
    {
        if (value.ValueKind == JsonValueKind.String)
        {
            string? message = value.GetString();
            return string.IsNullOrWhiteSpace(message) ? null : message;
        }
        if (value.ValueKind != JsonValueKind.Object) return null;
        foreach (string name in new[] { "error_message", "message", "detail", "error" })
        {
            if (value.TryGetProperty(name, out var field) && ReadErrorText(field) is { } message &&
                message is not ("unsupported_method" or "Unknown RPC method"))
                return message;
        }
        return value.TryGetProperty("error", out var error) &&
            ReadErrorText(error) is "unsupported_method" or "Unknown RPC method"
            ? "当前连接组件不支持此功能，请更新应用后重试。"
            : null;
    }
}
