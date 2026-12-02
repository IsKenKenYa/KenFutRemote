// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Managed wrapper for Rust `CoreController` session state machine, GPU policy, telemetry jank, and redaction.

using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;
using KenFutRemote.WinUI.Models;

namespace KenFutRemote.WinUI.Bridge;

public enum DevicePlatform { Windows = 0, Macos = 1, Linux = 2, Ios = 3, Android = 4 }
public enum SharePermission { ViewOnly, Control, Admin }

public sealed class RustPolicyVerdictDto
{
    [JsonPropertyName("matched_rule_id")] public string? MatchedRuleId { get; set; }
    [JsonPropertyName("disable_codecs")] public List<string> DisableCodecs { get; set; } = [];
    [JsonPropertyName("disable_chroma_444")] public bool DisableChroma444 { get; set; }
    [JsonPropertyName("disable_hdr")] public bool DisableHdr { get; set; }
    [JsonPropertyName("max_fps")] public ushort MaxFps { get; set; } = 240;
    [JsonPropertyName("reason")] public string Reason { get; set; } = "";
    [JsonPropertyName("note")] public string Note { get; set; } = "";
}

public sealed class RustSessionSnapshotDto
{
    [JsonPropertyName("state")] public string State { get; set; } = "Idle";
    [JsonPropertyName("transport_tier")] public string? TransportTier { get; set; }
    [JsonPropertyName("session_id")] public string? SessionId { get; set; }
    [JsonPropertyName("target_device_id")] public string? TargetDeviceId { get; set; }
}

internal sealed class ServerDeviceRecordDto
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("owner_user_id")] public string OwnerUserId { get; set; } = "";
    [JsonPropertyName("display_name")] public string DisplayName { get; set; } = "";
    [JsonPropertyName("platform")] public string Platform { get; set; } = "windows";
    [JsonPropertyName("last_observed_addr")] public string? LastObservedAddr { get; set; }
    [JsonPropertyName("last_seen_unix")] public long LastSeenUnix { get; set; }
}

public sealed class RustCoreControllerClient : IDisposable
{
    private readonly object _lock = new();
    private readonly KfrCoreControllerSafeHandle _handle;
    private string? _activeSessionId;

    public bool IsLoaded { get; }
    public bool HasM2Exports { get; }
    public uint CoreAbiVersion { get; }
    public string? LastError { get; private set; }

    public RustCoreControllerClient()
    {
        try
        {
            CoreAbiVersion = KfrStreamNative.GetCoreAbiVersion();
            _handle = new KfrCoreControllerSafeHandle(KfrStreamNative.ControllerCreate());
            IsLoaded = !_handle.IsInvalid;
            HasM2Exports = KfrStreamNative.ClampVideoPacketSizeChecked(1, 1400) > 0;
        }
        catch (Exception ex) when (ex is DllNotFoundException or EntryPointNotFoundException or BadImageFormatException)
        {
            _handle = new KfrCoreControllerSafeHandle();
            IsLoaded = false;
            HasM2Exports = false;
            LastError = ex.Message;
        }
    }

    public RustSessionSnapshotDto BeginLocalSession(
        string targetDeviceId, string sessionId, ConnectionRoute route,
        StreamSettings settings, int width, int height)
    {
        lock (_lock)
        {
            if (_handle.IsInvalid || _handle.IsClosed) return new RustSessionSnapshotDto();
            if (_activeSessionId is not null && HasM2Exports)
                _ = KfrStreamNative.ControllerDisconnectForSession(_handle, _activeSessionId);
            else
                KfrStreamNative.ControllerDisconnect(_handle);
            _activeSessionId = null;

            byte tier = route switch
            {
                ConnectionRoute.L1DirectUdp => 1,
                ConnectionRoute.L2QuicRelay => 2,
                _ => 3,
            };
            if (KfrStreamNative.ControllerConnect(_handle, targetDeviceId, sessionId, "local-user", Environment.MachineName, (byte)DevicePlatform.Windows) != 0 ||
                KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 1, tier) != 0 ||
                KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 2, tier) != 0 ||
                (tier >= 2 && KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 1) != 0) ||
                (tier >= 3 && KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 2) != 0) ||
                KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 3, tier) != 0)
            {
                LastError = "Rust CoreController state transition failed";
                return GetSnapshotLocked();
            }

            _activeSessionId = sessionId;
            LastError = null;
            byte codec = settings.Codec switch { VideoCodec.H264 => 1, VideoCodec.Hevc => 2, _ => 3 };
            _ = KfrStreamNative.ControllerUpdateCaptureForSession(
                _handle, sessionId, codec,
                (uint)Math.Clamp(width, 64, 16384), (uint)Math.Clamp(height, 64, 16384),
                (ushort)Math.Clamp(settings.TargetFps, 1, 240),
                (uint)Math.Clamp(settings.BitrateKbps, 1_000, 500_000), 1, 0);
            return GetSnapshotLocked();
        }
    }

    public int Disconnect(string? sessionId = null)
    {
        lock (_lock)
        {
            if (_handle.IsInvalid || _handle.IsClosed) return -1;
            string? sid = sessionId ?? _activeSessionId;
            if (!string.IsNullOrEmpty(sid) && HasM2Exports)
            {
                int rc = KfrStreamNative.ControllerDisconnectForSession(_handle, sid);
                if (rc is 0 or -4 && _activeSessionId == sid) _activeSessionId = null;
                return rc;
            }
            KfrStreamNative.ControllerDisconnect(_handle);
            _activeSessionId = null;
            return 0;
        }
    }

    private RustSessionSnapshotDto GetSnapshotLocked()
    {
        IntPtr ptr = KfrStreamNative.ControllerSnapshotJson(_handle);
        if (ptr == IntPtr.Zero) return new RustSessionSnapshotDto();
        try { return JsonSerializer.Deserialize<RustSessionSnapshotDto>(Marshal.PtrToStringUTF8(ptr) ?? "{}") ?? new(); }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public RustPolicyVerdictDto EvaluateGpuPolicy(string role, string platform, string gpuName)
    {
        if (!IsLoaded) return new RustPolicyVerdictDto { Reason = "CoreUnavailable" };
        IntPtr ptr = KfrStreamNative.EvaluateGpuPolicyJson(role, platform, gpuName);
        if (ptr == IntPtr.Zero) return new RustPolicyVerdictDto { Reason = "Unavailable" };
        try { return JsonSerializer.Deserialize<RustPolicyVerdictDto>(Marshal.PtrToStringUTF8(ptr) ?? "{}") ?? new(); }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public string? RedactDiagnostics(string inputUtf8)
    {
        if (!IsLoaded || !HasM2Exports || string.IsNullOrEmpty(inputUtf8)) return null;
        IntPtr ptr = KfrStreamNative.DiagnosticsRedactJson(inputUtf8);
        if (ptr == IntPtr.Zero) return null;
        try { return Marshal.PtrToStringUTF8(ptr); }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public string ClassifyJank(ulong capUs, ulong encUs, ulong netUs, ulong jitUs, ulong decUs, ulong renUs, uint dropped)
    {
        if (!IsLoaded || !HasM2Exports) return "unknown";
        return KfrStreamNative.TelemetryClassifyJank(capUs, encUs, netUs, jitUs, decUs, renUs, dropped) switch
        {
            0 => "capture", 1 => "encode", 2 => "transport", 3 => "decode", 4 => "render", 5 => "frame_loss", _ => "unknown",
        };
    }

    public void Dispose()
    {
        lock (_lock) { _activeSessionId = null; _handle.Dispose(); }
    }
}
