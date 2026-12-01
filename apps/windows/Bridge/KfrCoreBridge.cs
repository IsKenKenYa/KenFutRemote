// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin C# P/Invoke bridge into shared Rust `crates/kfr-core` (`kfr_core.dll`)
// + kfr-server HTTP device sync mirroring apps/macos KfrCoreBridge.swift.

using System.Net.Http;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;
using KenFutRemote.WinUI.Models;

namespace KenFutRemote.WinUI.Bridge;

public enum DevicePlatform
{
    Windows = 0,
    Macos = 1,
    Linux = 2,
    Ios = 3,
    Android = 4,
}

public enum SharePermission
{
    ViewOnly,
    Control,
    Admin,
}

public sealed record DeviceSummary(
    string DeviceId,
    string DisplayName,
    DevicePlatform Platform,
    bool IsOnline,
    string? OwnerUsername = null,
    SharePermission? Permission = null,
    uint? MaxRelayBitrateKbps = null);

public interface IKfrCoreClient
{
    Task<IReadOnlyList<DeviceSummary>> ListOwnedDevicesAsync(CancellationToken ct = default);
    Task<IReadOnlyList<DeviceSummary>> ListSharedDevicesAsync(CancellationToken ct = default);
}

public sealed class RustPolicyVerdictDto
{
    [JsonPropertyName("matched_rule_id")] public string? MatchedRuleId { get; set; }
    [JsonPropertyName("disable_codecs")] public List<string> DisableCodecs { get; set; } = [];
    [JsonPropertyName("disable_chroma_444")] public bool DisableChroma444 { get; set; }
    [JsonPropertyName("disable_hdr")] public bool DisableHdr { get; set; }
    [JsonPropertyName("max_fps")] public ushort MaxFps { get; set; }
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

/// <summary>
/// Direct P/Invoke bindings to shared Rust `crates/kfr-core` (`kfr_core.dll`).
/// </summary>
public static partial class KfrStreamNative
{
    public const uint AbiVersion = 1;

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_abi_version")]
    public static partial uint GetCoreAbiVersion();

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_exchange_stream_interface")]
    public static partial IntPtr ExchangeClientInterface(uint abiVersion);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_create")]
    public static partial IntPtr ControllerCreate();

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_destroy")]
    public static partial void ControllerDestroy(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_connect", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerConnect(
        IntPtr handle,
        string targetDeviceId,
        string sessionId,
        string userId,
        string clientDeviceId,
        byte platformCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_apply_event", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerApplyEvent(
        IntPtr handle,
        string sessionId,
        byte eventCode,
        byte tierCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture")]
    public static partial int ControllerUpdateCapture(
        IntPtr handle,
        byte codecCode,
        uint width,
        uint height,
        ushort fps,
        uint bitrateKbps,
        byte chromaCode,
        byte hdr10);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect")]
    public static partial void ControllerDisconnect(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_snapshot_json")]
    public static partial IntPtr ControllerSnapshotJson(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size")]
    public static partial ushort ClampVideoPacketSize(byte tierCode, ushort requestedSize);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_evaluate_gpu_policy_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr EvaluateGpuPolicyJson(string role, string platform, string gpuName);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_string_free")]
    public static partial void StringFree(IntPtr ptr);
}

/// <summary>
/// Managed wrapper owning a live Rust `CoreController` handle from `kfr_core.dll`.
/// Keeps all session state machine, MTU clamping, and GPU policy evaluation inside shared Rust.
/// </summary>
public sealed class RustCoreControllerClient : IDisposable
{
    private IntPtr _handle;

    public uint CoreAbiVersion { get; }
    public bool StreamApiReady { get; }
    public ushort LanPacketSizeBytes { get; }
    public ushort RelayPacketSizeBytes { get; }

    public RustCoreControllerClient()
    {
        CoreAbiVersion = KfrStreamNative.GetCoreAbiVersion();
        StreamApiReady = KfrStreamNative.ExchangeClientInterface(KfrStreamNative.AbiVersion) != IntPtr.Zero;
        LanPacketSizeBytes = KfrStreamNative.ClampVideoPacketSize(1, 1400);
        RelayPacketSizeBytes = KfrStreamNative.ClampVideoPacketSize(2, 1400);
        _handle = KfrStreamNative.ControllerCreate();
    }

    public RustSessionSnapshotDto BeginLocalSession(
        string targetDeviceId,
        string sessionId,
        ConnectionRoute route,
        StreamSettings settings,
        int width,
        int height)
    {
        if (_handle == IntPtr.Zero) return new RustSessionSnapshotDto();

        // Ensure clean state before connecting (M1 single active session invariant in Rust Session)
        KfrStreamNative.ControllerDisconnect(_handle);

        byte tier = route switch
        {
            ConnectionRoute.L1DirectUdp => 1,
            ConnectionRoute.L2QuicRelay => 2,
            _ => 3,
        };

        KfrStreamNative.ControllerConnect(_handle, targetDeviceId, sessionId, "local-user", Environment.MachineName, (byte)DevicePlatform.Windows);
        KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 1, tier); // Dialed
        KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 2, tier); // Authorized
        if (tier >= 2) KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 1); // L1 RouteFailed -> L2
        if (tier >= 3) KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 2); // L2 RouteFailed -> L3
        KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 3, tier); // RouteReady

        UpdateCaptureSettings(settings, width, height);
        return GetSnapshot();
    }

    public void UpdateCaptureSettings(StreamSettings settings, int width, int height)
    {
        if (_handle == IntPtr.Zero) return;
        byte codec = settings.Codec switch
        {
            VideoCodec.H264 => 1,
            VideoCodec.Hevc => 2,
            _ => 3,
        };
        KfrStreamNative.ControllerUpdateCapture(
            _handle,
            codec,
            (uint)Math.Max(640, width),
            (uint)Math.Max(360, height),
            (ushort)Math.Clamp(settings.TargetFps, 30, 165),
            (uint)Math.Max(2000, settings.BitrateKbps),
            1, // Yuv420
            0);
    }

    public void Disconnect()
    {
        if (_handle != IntPtr.Zero)
        {
            KfrStreamNative.ControllerDisconnect(_handle);
        }
    }

    public RustSessionSnapshotDto GetSnapshot()
    {
        if (_handle == IntPtr.Zero) return new RustSessionSnapshotDto();
        IntPtr ptr = KfrStreamNative.ControllerSnapshotJson(_handle);
        if (ptr == IntPtr.Zero) return new RustSessionSnapshotDto();
        try
        {
            string json = Marshal.PtrToStringUTF8(ptr) ?? "{}";
            return JsonSerializer.Deserialize<RustSessionSnapshotDto>(json) ?? new RustSessionSnapshotDto();
        }
        finally
        {
            KfrStreamNative.StringFree(ptr);
        }
    }

    public RustPolicyVerdictDto EvaluateGpuPolicy(string role, string platform, string gpuName)
    {
        IntPtr ptr = KfrStreamNative.EvaluateGpuPolicyJson(role, platform, gpuName);
        if (ptr == IntPtr.Zero) return new RustPolicyVerdictDto { Reason = "Unavailable" };
        try
        {
            string json = Marshal.PtrToStringUTF8(ptr) ?? "{}";
            return JsonSerializer.Deserialize<RustPolicyVerdictDto>(json) ?? new RustPolicyVerdictDto();
        }
        finally
        {
            KfrStreamNative.StringFree(ptr);
        }
    }

    public void Dispose()
    {
        if (_handle != IntPtr.Zero)
        {
            KfrStreamNative.ControllerDestroy(_handle);
            _handle = IntPtr.Zero;
        }
    }
}

/// <summary>
/// HTTP directory sync against `kfr-server` `/api/v1/devices` (mirrors apps/macos LocalKfrCoreBridge).
/// </summary>
public sealed class LocalKfrCoreBridge
{
    private static readonly HttpClient Http = new() { Timeout = TimeSpan.FromSeconds(3) };

    public async Task<(List<DeviceItem> Owned, List<DeviceItem> Shared)> SyncFromServerAsync(
        string serverUrl,
        string userId,
        string? adminToken,
        CancellationToken ct = default)
    {
        string trimmed = serverUrl.Trim().TrimEnd('/');
        if (!trimmed.StartsWith("http://", StringComparison.OrdinalIgnoreCase) &&
            !trimmed.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
        {
            throw new InvalidOperationException("服务端地址必须以 http:// 或 https:// 开头。");
        }

        string url = $"{trimmed}/api/v1/devices?user_id={Uri.EscapeDataString(userId.Trim())}";
        using var req = new HttpRequestMessage(HttpMethod.Get, url);
        if (!string.IsNullOrWhiteSpace(adminToken))
        {
            req.Headers.Authorization = new AuthenticationHeaderValue("Bearer", adminToken.Trim());
        }

        using var resp = await Http.SendAsync(req, ct);
        if (!resp.IsSuccessStatusCode)
        {
            throw new InvalidOperationException($"无法连接信令服务端：HTTP {(int)resp.StatusCode}");
        }

        await using var stream = await resp.Content.ReadAsStreamAsync(ct);
        var records = await JsonSerializer.DeserializeAsync<List<ServerDeviceRecordDto>>(stream, cancellationToken: ct)
                      ?? [];

        long now = DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        var owned = new List<DeviceItem>();
        var shared = new List<DeviceItem>();

        foreach (var rec in records)
        {
            var platform = rec.Platform.ToLowerInvariant() switch
            {
                "windows" => DevicePlatform.Windows,
                "macos" => DevicePlatform.Macos,
                "linux" => DevicePlatform.Linux,
                "ios" => DevicePlatform.Ios,
                "android" => DevicePlatform.Android,
                _ => DevicePlatform.Linux,
            };
            bool online = rec.LastSeenUnix != 0 && (now - rec.LastSeenUnix) < 120;
            bool isOwner = string.Equals(rec.OwnerUserId, userId.Trim(), StringComparison.Ordinal);

            var item = new DeviceItem
            {
                Id = rec.Id,
                DisplayName = rec.DisplayName,
                Platform = platform,
                IsOnline = online,
                Route = ConnectionRoute.L1DirectUdp,
                ResolutionHint = "原生串流",
                OwnerUsername = isOwner ? null : rec.OwnerUserId,
                SharePermission = isOwner ? null : SharePermission.Control,
            };

            if (isOwner) owned.Add(item);
            else shared.Add(item);
        }

        return (owned, shared);
    }
}
