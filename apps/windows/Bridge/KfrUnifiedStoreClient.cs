// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin managed DTOs & wrapper for shared Rust `KfrCoreStoreHandle` (ONE `kfr-state.json` + ONE `identity/`).

using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace KenFutRemote.WinUI.Bridge;

public sealed class StoreInfoDto
{
    [JsonPropertyName("data_dir")] public string DataDir { get; set; } = "";
    [JsonPropertyName("state_path")] public string StatePath { get; set; } = "";
    [JsonPropertyName("identity_dir")] public string IdentityDir { get; set; } = "";
    [JsonPropertyName("cert_path")] public string CertPath { get; set; } = "";
    [JsonPropertyName("key_path")] public string KeyPath { get; set; } = "";
    [JsonPropertyName("spki_sha256_hex")] public string SpkiSha256Hex { get; set; } = "";
    [JsonPropertyName("ed25519_pub_hex")] public string Ed25519PubHex { get; set; } = "";
    [JsonPropertyName("local_device_id")] public string LocalDeviceId { get; set; } = "";
}

public sealed record KfrPreferencesDto
{
    [JsonPropertyName("language")] public string Language { get; set; } = "zh-CN";
    [JsonPropertyName("preferred_codec")] public string PreferredCodec { get; set; } = "auto";
    [JsonPropertyName("target_fps")] public ushort TargetFps { get; set; } = 120;
    [JsonPropertyName("bitrate_mbps")] public ushort BitrateMbps { get; set; } = 24;
    // 静态画面帧率（1..15）：桌面连续不变时按此帧率采集与编码，画面一变立刻恢复实时帧率。
    [JsonPropertyName("static_fps")] public ushort StaticFps { get; set; } = 5;
    [JsonPropertyName("host_permissions")] public ushort HostPermissions { get; set; } = 0x007F;
    [JsonPropertyName("allow_remote_assist")] public bool AllowRemoteAssist { get; set; }
    [JsonPropertyName("allow_unattended_paired")] public bool AllowUnattendedPaired { get; set; } = true;
    [JsonPropertyName("assist_code_policy")] public string AssistCodePolicy { get; set; } = "temp_only";
    [JsonPropertyName("custom_assist_code")] public string CustomAssistCode { get; set; } = "";
    [JsonPropertyName("server_url")] public string ServerUrl { get; set; } = "";
    [JsonPropertyName("force_relay")] public bool ForceRelay { get; set; }
    [JsonPropertyName("onboarding_completed")] public bool OnboardingCompleted { get; set; }
    [JsonPropertyName("diagnostics_opt_in")] public bool DiagnosticsOptIn { get; set; }
}

public sealed class SavedDirectHostDto
{
    [JsonPropertyName("id")] public string Id { get; set; } = "";
    [JsonPropertyName("endpoint")] public string Endpoint { get; set; } = "";
    [JsonPropertyName("display_name")] public string DisplayName { get; set; } = "";
    [JsonPropertyName("platform")] public string Platform { get; set; } = "macos";
    [JsonPropertyName("spki_sha256_hex")] public string SpkiSha256Hex { get; set; } = "";
    [JsonPropertyName("paired")] public bool Paired { get; set; }
    [JsonPropertyName("added_at_unix")] public ulong AddedAtUnix { get; set; }
    [JsonPropertyName("last_connected_unix")] public ulong LastConnectedUnix { get; set; }
}

public sealed class PairedClientRecordDto
{
    [JsonPropertyName("client_device_id")] public string ClientDeviceId { get; set; } = "";
    [JsonPropertyName("display_name")] public string DisplayName { get; set; } = "";
    [JsonPropertyName("platform")] public string Platform { get; set; } = "macos";
    [JsonPropertyName("ed25519_pub_hex")] public string Ed25519PubHex { get; set; } = "";
    [JsonPropertyName("paired_at_unix")] public ulong PairedAtUnix { get; set; }
    [JsonPropertyName("last_seen_unix")] public ulong LastSeenUnix { get; set; }
}

public sealed class KfrAppStateDto
{
    [JsonPropertyName("schema_version")] public uint SchemaVersion { get; set; } = 1;
    [JsonPropertyName("local_device_id")] public string LocalDeviceId { get; set; } = "";
    [JsonPropertyName("local_display_name")] public string LocalDisplayName { get; set; } = "";
    [JsonPropertyName("preferences")] public KfrPreferencesDto Preferences { get; set; } = new();
    [JsonPropertyName("saved_hosts")] public List<SavedDirectHostDto> SavedHosts { get; set; } = [];
    [JsonPropertyName("paired_clients")] public List<PairedClientRecordDto> PairedClients { get; set; } = [];
}

public sealed class DirectConnectResultDto
{
    [JsonPropertyName("ok")] public bool Ok { get; set; }
    [JsonPropertyName("accepted")] public bool Accepted { get; set; }
    [JsonPropertyName("paired")] public bool Paired { get; set; }
    [JsonPropertyName("needs_passcode")] public bool NeedsPasscode { get; set; }
    [JsonPropertyName("endpoint")] public string Endpoint { get; set; } = "";
    [JsonPropertyName("media_endpoint")] public string MediaEndpoint { get; set; } = "";
    [JsonPropertyName("host_display_name")] public string HostDisplayName { get; set; } = "";
    [JsonPropertyName("host_platform")] public string HostPlatform { get; set; } = "";
    [JsonPropertyName("spki_sha256_hex")] public string SpkiSha256Hex { get; set; } = "";
    [JsonPropertyName("session_id")] public string? SessionId { get; set; }
    [JsonPropertyName("reason")] public string? Reason { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
}

public sealed class KfrUnifiedStoreClient : IDisposable
{
    private IntPtr _handle;
    private readonly object _handleUse = new();
    public IntPtr RawHandle => _handle;
    public bool IsOpen => _handle != IntPtr.Zero;
    public string? OpenError { get; }
    public StoreInfoDto Info { get; } = new();

    public KfrUnifiedStoreClient(string? dataDirOverride = null)
    {
        try
        {
            _handle = KfrStreamNative.StoreOpen(dataDirOverride);
            if (_handle != IntPtr.Zero)
            {
                Info = ReadJson<StoreInfoDto>(KfrStreamNative.StoreInfoJson(_handle)) ?? new StoreInfoDto();
            }
            else
            {
                OpenError = "kfr_core_store_open 返回空句柄（请检查数据目录权限或证书完整性）";
            }
        }
        catch (Exception ex)
        {
            _handle = IntPtr.Zero;
            OpenError = ex.Message;
        }
    }

    public KfrAppStateDto GetState() =>
        WithHandle(handle => handle == IntPtr.Zero
            ? new KfrAppStateDto()
            : ReadJson<KfrAppStateDto>(KfrStreamNative.StoreGetStateJson(handle)) ?? new KfrAppStateDto());

    public bool UpdatePreferences(KfrPreferencesDto prefs) =>
        WithHandle(handle => handle != IntPtr.Zero && KfrStreamNative.StoreUpdatePreferencesJson(handle, JsonSerializer.Serialize(prefs)) == 0);

    public bool UpsertHost(SavedDirectHostDto host) =>
        WithHandle(handle => handle != IntPtr.Zero && KfrStreamNative.StoreUpsertHostJson(handle, JsonSerializer.Serialize(host)) == 0);

    public bool RemoveHost(string endpointOrId) =>
        WithHandle(handle => handle != IntPtr.Zero && KfrStreamNative.StoreRemoveHost(handle, endpointOrId) == 0);

    public bool RevokePairedClient(string ed25519PubHex) =>
        WithHandle(handle => handle != IntPtr.Zero && KfrStreamNative.StoreRevokePairedClient(handle, ed25519PubHex) == 0);

    public string? SignSignalChallengeHex(string deviceId, string nonceHex, long expiresAtUnix, string candidatesJson = "[]") =>
        WithHandle<string?>(handle =>
    {
        if (handle == IntPtr.Zero) return null;
        IntPtr ptr = KfrStreamNative.StoreSignSignalChallengeHex(handle, deviceId, nonceHex, expiresAtUnix, candidatesJson);
        if (ptr == IntPtr.Zero) return null;
        try { return Marshal.PtrToStringUTF8(ptr); }
        finally { KfrStreamNative.StringFree(ptr); }
    });

    public int PrepareRelayIdentity(string sessionId, string hostEd25519PubHex) =>
        WithHandle(handle => handle == IntPtr.Zero ? -1 : KfrStreamNative.PrepareRelayIdentity(handle, sessionId, hostEd25519PubHex));

    public Task<DirectConnectResultDto> DirectConnectAsync(
        string endpointAddr, string? passcodeOrNull, bool pairPermanently,
        string clientDisplayName, uint timeoutMs = 4500) =>
        Task.Run(() => WithHandle(handle =>
        {
            if (handle == IntPtr.Zero)
                return new DirectConnectResultDto { Ok = false, Error = OpenError ?? "统一状态库未打开" };
            IntPtr ptr = KfrStreamNative.CoreDirectConnectJson(
                handle, endpointAddr, passcodeOrNull, pairPermanently ? (byte)1 : (byte)0,
                clientDisplayName, (byte)DevicePlatform.Windows, timeoutMs);
            return ReadJson<DirectConnectResultDto>(ptr)
                ?? new DirectConnectResultDto { Ok = false, Error = "核心返回空响应" };
        }));

    public Task<DirectConnectResultDto> DirectConnectWithCandidatesAsync(
        string endpointAddr, IReadOnlyList<string> stunCandidates, string sessionTokenHex,
        string? passcodeOrNull, bool pairPermanently, string clientDisplayName, uint timeoutMs = 3000) =>
        Task.Run(() => WithHandle(handle =>
        {
            if (handle == IntPtr.Zero)
                return new DirectConnectResultDto { Ok = false, Error = OpenError ?? "统一状态库未打开" };
            string candJson = JsonSerializer.Serialize(stunCandidates);
            IntPtr ptr = KfrStreamNative.CoreDirectConnectWithCandidatesJson(
                handle, endpointAddr, candJson, sessionTokenHex, passcodeOrNull,
                pairPermanently ? (byte)1 : (byte)0, clientDisplayName, (byte)DevicePlatform.Windows, timeoutMs);
            return ReadJson<DirectConnectResultDto>(ptr)
                ?? new DirectConnectResultDto { Ok = false, Error = "核心返回空响应" };
        }));

    public Task<HostProbeResultDto> ProbeHostAsync(string endpointAddr, uint timeoutMs = 900) =>
        Task.Run(() => WithHandle(handle =>
        {
            if (handle == IntPtr.Zero)
                return new HostProbeResultDto { Endpoint = endpointAddr, Online = false, Error = OpenError ?? "统一状态库未打开" };
            IntPtr ptr = KfrStreamNative.CoreProbeHostJson(handle, endpointAddr, timeoutMs);
            return ReadJson<HostProbeResultDto>(ptr)
                ?? new HostProbeResultDto { Endpoint = endpointAddr, Online = false, Error = "探测返回空响应" };
        }));

    private T WithHandle<T>(Func<IntPtr, T> use)
    {
        lock (_handleUse) return use(_handle);
    }

    private static T? ReadJson<T>(IntPtr ptr)
    {
        if (ptr == IntPtr.Zero) return default;
        try
        {
            string s = Marshal.PtrToStringUTF8(ptr) ?? "";
            return string.IsNullOrWhiteSpace(s) ? default : JsonSerializer.Deserialize<T>(s);
        }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public void Dispose()
    {
        lock (_handleUse)
        {
            IntPtr h = Interlocked.Exchange(ref _handle, IntPtr.Zero);
            if (h != IntPtr.Zero) KfrStreamNative.StoreClose(h);
        }
    }
}

public sealed class HostProbeResultDto
{
    [JsonPropertyName("endpoint")] public string Endpoint { get; set; } = "";
    [JsonPropertyName("online")] public bool Online { get; set; }
    [JsonPropertyName("rtt_ms")] public uint? RttMs { get; set; }
    [JsonPropertyName("spki_match")] public bool SpkiMatch { get; set; }
    [JsonPropertyName("error")] public string? Error { get; set; }
}
