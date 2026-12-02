// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Thin C# P/Invoke bridge into shared Rust `crates/kfr-core` (`kfr_core.dll`)
// using SafeHandle for thread-safe native lifetime + M2 C ABI exports + kfr-server HTTP sync.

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

/// <summary>
/// SafeHandle wrapping Rust `KfrCoreControllerHandle` so Dispose() cannot race active P/Invoke calls.
/// </summary>
public sealed class KfrCoreControllerSafeHandle : SafeHandle
{
    public KfrCoreControllerSafeHandle() : base(IntPtr.Zero, ownsHandle: true) { }

    public KfrCoreControllerSafeHandle(IntPtr preexistingHandle) : base(IntPtr.Zero, ownsHandle: true)
    {
        SetHandle(preexistingHandle);
    }

    public override bool IsInvalid => handle == IntPtr.Zero;

    protected override bool ReleaseHandle()
    {
        if (handle != IntPtr.Zero)
        {
            KfrStreamNative.ControllerDestroy(handle);
        }
        return true;
    }
}

/// <summary>
/// Direct P/Invoke bindings to shared Rust `crates/kfr-core` (`kfr_core.dll`) matching `kfr_stream.h`.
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
        KfrCoreControllerSafeHandle handle,
        string targetDeviceId,
        string sessionId,
        string userId,
        string clientDeviceId,
        byte platformCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_apply_event", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerApplyEvent(
        KfrCoreControllerSafeHandle handle,
        string sessionId,
        byte eventCode,
        byte tierCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture")]
    public static partial int ControllerUpdateCapture(
        KfrCoreControllerSafeHandle handle,
        byte codecCode,
        uint width,
        uint height,
        ushort fps,
        uint bitrateKbps,
        byte chromaCode,
        byte hdr10);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture_for_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerUpdateCaptureForSession(
        KfrCoreControllerSafeHandle handle,
        string sessionId,
        byte codecCode,
        uint width,
        uint height,
        ushort fps,
        uint bitrateKbps,
        byte chromaCode,
        byte hdr10);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect")]
    public static partial void ControllerDisconnect(KfrCoreControllerSafeHandle handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect_for_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerDisconnectForSession(
        KfrCoreControllerSafeHandle handle,
        string sessionId);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_snapshot_json")]
    public static partial IntPtr ControllerSnapshotJson(KfrCoreControllerSafeHandle handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size")]
    public static partial ushort ClampVideoPacketSize(byte tierCode, ushort requestedSize);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size_checked")]
    public static partial int ClampVideoPacketSizeChecked(byte tierCode, ushort requestedSize);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_evaluate_gpu_policy_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr EvaluateGpuPolicyJson(string role, string platform, string gpuName);

    // M2 exports: free returned UTF-8 pointers with StringFree(ptr).
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_diagnostics_redact_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr DiagnosticsRedactJson(string inputUtf8);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_rank_candidates_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr RankCandidatesJson(string candidatesJson);

    // Returns: 0=capture, 1=encode, 2=transport, 3=decode, 4=render, 5=frame_loss
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_telemetry_classify_jank")]
    public static partial byte TelemetryClassifyJank(
        ulong captureUs,
        ulong encodeUs,
        ulong networkUs,
        ulong jitterUs,
        ulong decodeUs,
        ulong renderUs,
        uint droppedBefore);

    // Returns: 0=valid, -1=port 0, -2=forbidden Apollo admin HTTPS (47990)
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_port_forward_validate")]
    public static partial int PortForwardValidate(ushort remotePort);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_string_free")]
    public static partial void StringFree(IntPtr ptr);

    // M2.5 Live Single-QUIC Media C ABI (`ALPN "kfr-media-v1"`, UDP :52889)
    [LibraryImport("kfr_core", EntryPoint = "kfr_media_host_start", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr MediaHostStart(
        string bindAddr,
        string certPemPath,
        string keyPemPath,
        uint nativeWidth,
        uint nativeHeight,
        ushort maxFps,
        byte codecsMask,
        IntPtr onInputCb,
        IntPtr onSessionCb,
        IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_host_authorize_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int MediaHostAuthorizeSession(IntPtr handle, string sessionId);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_host_send_frame")]
    public static unsafe partial int MediaHostSendFrame(
        IntPtr handle,
        ulong frameId,
        ulong ptsUs,
        byte codec,
        byte flags,
        ushort width,
        ushort height,
        byte* payloadPtr,
        uint payloadLen);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_host_stop")]
    public static partial void MediaHostStop(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_connect", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr MediaClientConnect(
        string endpointAddr,
        string spkiPinHex,
        string sessionId,
        uint prefW,
        uint prefH,
        ushort prefFps,
        uint bitrateKbps,
        byte codecsMask,
        byte enableE2ee,
        IntPtr onFrameCb,
        IntPtr onStateCb,
        IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_send_input")]
    public static partial int MediaClientSendInput(
        IntPtr handle,
        byte packetType,
        int a,
        int b,
        int c,
        int d);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_disconnect")]
    public static partial void MediaClientDisconnect(IntPtr handle);

    // Native Windows Media Foundation + D3D11VA Hardware Codec C ABI (compiled into kfr_core.dll)
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_codec_probe_decoder")]
    public static partial int WinCodecProbeDecoder(byte codec);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_create")]
    public static partial IntPtr WinEncCreate(
        IntPtr d3d11Device,
        byte codec,
        uint width,
        uint height,
        ushort fps,
        uint bitrateKbps);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_encode_texture")]
    public static unsafe partial int WinEncEncodeTexture(
        IntPtr enc,
        IntPtr bgraTex2D,
        ulong ptsUs,
        byte forceIdr,
        byte* outBuf,
        uint outCap,
        out uint outLen,
        out byte outIsIdr);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_destroy")]
    public static partial void WinEncDestroy(IntPtr enc);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_create")]
    public static partial IntPtr WinDecCreate(
        IntPtr d3d11Device,
        byte codec,
        uint width,
        uint height);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_decode")]
    public static unsafe partial int WinDecDecode(
        IntPtr dec,
        byte* annexB,
        uint len,
        ulong ptsUs,
        IntPtr dstBgraTex2D,
        out uint outWidth,
        out uint outHeight);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_destroy")]
    public static partial void WinDecDestroy(IntPtr dec);

    // Unified Single-Directory State Store + Single-Cert Host (:52888 + :52889) + Ed25519 Unattended Direct Connect
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_open", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr StoreOpen(string? dataDirOrNull);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_close")]
    public static partial void StoreClose(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_info_json")]
    public static partial IntPtr StoreInfoJson(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_get_state_json")]
    public static partial IntPtr StoreGetStateJson(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_update_preferences_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int StoreUpdatePreferencesJson(IntPtr handle, string prefsJson);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_upsert_host_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int StoreUpsertHostJson(IntPtr handle, string hostJson);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_remove_host", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int StoreRemoveHost(IntPtr handle, string endpointOrId);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_revoke_paired_client", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int StoreRevokePairedClient(IntPtr handle, string ed25519PubHex);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_start", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreHostStart(
        IntPtr storeHandle,
        string authBindAddr,
        string mediaBindAddr,
        string displayName,
        byte platformCode,
        string tempPasscode,
        uint nativeW,
        uint nativeH,
        ushort maxFps,
        byte codecsMask,
        IntPtr onInputCb,
        IntPtr onSessionCb,
        IntPtr userCtx,
        out IntPtr errOut);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_assist_config", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostSetAssistConfig(
        IntPtr hostHandle,
        byte allowRemoteAssist,
        byte allowUnattendedPaired,
        byte policyCode,
        string? tempPasscode,
        string? customPasscode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_frame")]
    public static unsafe partial int CoreHostSendFrame(
        IntPtr hostHandle,
        ulong frameId,
        ulong ptsUs,
        byte codec,
        byte flags,
        ushort width,
        ushort height,
        byte* payloadPtr,
        uint payloadLen);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_status_json")]
    public static partial IntPtr CoreHostStatusJson(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_stop")]
    public static partial void CoreHostStop(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_direct_connect_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreDirectConnectJson(
        IntPtr storeHandle,
        string endpointAddr,
        string? passcodeOrNull,
        byte pairPermanently,
        string clientDisplayName,
        byte clientPlatformCode,
        uint timeoutMs);
}

// Unified State Store DTOs (1:1 with crates/kfr-core/src/store.rs & host_service.rs)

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

public sealed class KfrPreferencesDto
{
    [JsonPropertyName("language")] public string Language { get; set; } = "zh-CN";
    [JsonPropertyName("preferred_codec")] public string PreferredCodec { get; set; } = "auto";
    [JsonPropertyName("target_fps")] public ushort TargetFps { get; set; } = 120;
    [JsonPropertyName("bitrate_mbps")] public ushort BitrateMbps { get; set; } = 24;
    [JsonPropertyName("allow_remote_assist")] public bool AllowRemoteAssist { get; set; }
    [JsonPropertyName("allow_unattended_paired")] public bool AllowUnattendedPaired { get; set; } = true;
    [JsonPropertyName("assist_code_policy")] public string AssistCodePolicy { get; set; } = "temp_only";
    [JsonPropertyName("custom_assist_code")] public string CustomAssistCode { get; set; } = "";
    [JsonPropertyName("server_url")] public string ServerUrl { get; set; } = "";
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

/// <summary>
/// Thin managed wrapper around shared Rust `KfrCoreStoreHandle` (ONE `kfr-state.json` + ONE `identity/`).
/// </summary>
public sealed class KfrUnifiedStoreClient : IDisposable
{
    private IntPtr _handle;
    public IntPtr RawHandle => _handle;
    public bool IsOpen => _handle != IntPtr.Zero;
    public StoreInfoDto Info { get; private set; } = new();

    public KfrUnifiedStoreClient(string? dataDirOverride = null)
    {
        try
        {
            _handle = KfrStreamNative.StoreOpen(dataDirOverride);
            if (_handle != IntPtr.Zero)
            {
                Info = ReadJson<StoreInfoDto>(KfrStreamNative.StoreInfoJson(_handle)) ?? new StoreInfoDto();
            }
        }
        catch { _handle = IntPtr.Zero; }
    }

    public KfrAppStateDto GetState() =>
        _handle == IntPtr.Zero
            ? new KfrAppStateDto()
            : ReadJson<KfrAppStateDto>(KfrStreamNative.StoreGetStateJson(_handle)) ?? new KfrAppStateDto();

    public bool UpdatePreferences(KfrPreferencesDto prefs) =>
        _handle != IntPtr.Zero && KfrStreamNative.StoreUpdatePreferencesJson(_handle, JsonSerializer.Serialize(prefs)) == 0;

    public bool UpsertHost(SavedDirectHostDto host) =>
        _handle != IntPtr.Zero && KfrStreamNative.StoreUpsertHostJson(_handle, JsonSerializer.Serialize(host)) == 0;

    public bool RemoveHost(string endpointOrId) =>
        _handle != IntPtr.Zero && KfrStreamNative.StoreRemoveHost(_handle, endpointOrId) == 0;

    public bool RevokePairedClient(string ed25519PubHex) =>
        _handle != IntPtr.Zero && KfrStreamNative.StoreRevokePairedClient(_handle, ed25519PubHex) == 0;

    public Task<DirectConnectResultDto> DirectConnectAsync(
        string endpointAddr,
        string? passcodeOrNull,
        bool pairPermanently,
        string clientDisplayName,
        uint timeoutMs = 4500)
    {
        return Task.Run(() =>
        {
            if (_handle == IntPtr.Zero)
                return new DirectConnectResultDto { Ok = false, Error = "统一状态库未打开" };
            IntPtr ptr = KfrStreamNative.CoreDirectConnectJson(
                _handle, endpointAddr, passcodeOrNull, pairPermanently ? (byte)1 : (byte)0,
                clientDisplayName, (byte)DevicePlatform.Windows, timeoutMs);
            return ReadJson<DirectConnectResultDto>(ptr)
                ?? new DirectConnectResultDto { Ok = false, Error = "核心返回空响应" };
        });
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
        IntPtr h = Interlocked.Exchange(ref _handle, IntPtr.Zero);
        if (h != IntPtr.Zero) KfrStreamNative.StoreClose(h);
    }
}

/// <summary>
/// Thread-safe managed wrapper owning a live Rust `CoreController` handle from `kfr_core.dll`.
/// Keeps session state machine, MTU clamping, GPU policy evaluation, secret redaction,
/// 6-stage jank classification, P2P candidate ranking, and port-forward validation in shared Rust.
/// </summary>
public sealed class RustCoreControllerClient : IDisposable
{
    private readonly object _stateLock = new();
    private readonly KfrCoreControllerSafeHandle _handle;
    private string? _activeSessionId;

    public bool IsLoaded { get; }
    public bool HasM2Exports { get; }
    public uint CoreAbiVersion { get; }
    public bool StreamApiReady { get; }
    public int LanPacketSizeBytes { get; }
    public int RelayPacketSizeBytes { get; }
    public string? LastError { get; private set; }

    public RustCoreControllerClient()
    {
        try
        {
            CoreAbiVersion = KfrStreamNative.GetCoreAbiVersion();
            StreamApiReady = KfrStreamNative.ExchangeClientInterface(KfrStreamNative.AbiVersion) != IntPtr.Zero;
            _handle = new KfrCoreControllerSafeHandle(KfrStreamNative.ControllerCreate());
            IsLoaded = !_handle.IsInvalid;

            try
            {
                LanPacketSizeBytes = KfrStreamNative.ClampVideoPacketSizeChecked(1, 1400);
                RelayPacketSizeBytes = KfrStreamNative.ClampVideoPacketSizeChecked(2, 1400);
                HasM2Exports = true;
            }
            catch (EntryPointNotFoundException)
            {
                // Preserve core session lifecycle when running against an older ABI v1 DLL without M2 extensions.
                LanPacketSizeBytes = KfrStreamNative.ClampVideoPacketSize(1, 1400);
                RelayPacketSizeBytes = KfrStreamNative.ClampVideoPacketSize(2, 1400);
                HasM2Exports = false;
            }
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
        string targetDeviceId,
        string sessionId,
        ConnectionRoute route,
        StreamSettings settings,
        int width,
        int height)
    {
        lock (_stateLock)
        {
            if (_handle.IsInvalid || _handle.IsClosed)
            {
                return new RustSessionSnapshotDto();
            }

            if (_activeSessionId is not null && HasM2Exports)
            {
                _ = KfrStreamNative.ControllerDisconnectForSession(_handle, _activeSessionId);
                _activeSessionId = null;
            }
            else
            {
                KfrStreamNative.ControllerDisconnect(_handle);
                _activeSessionId = null;
            }

            byte tier = route switch
            {
                ConnectionRoute.L1DirectUdp => 1,
                ConnectionRoute.L2QuicRelay => 2,
                _ => 3,
            };

            int rc = KfrStreamNative.ControllerConnect(
                _handle, targetDeviceId, sessionId, "local-user", Environment.MachineName, (byte)DevicePlatform.Windows);
            if (rc != 0)
            {
                LastError = FormatCoreError("connect", rc);
                return GetSnapshotLocked();
            }

            if ((rc = KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 1, tier)) != 0 || // Dialed
                (rc = KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 2, tier)) != 0)   // Authorized
            {
                LastError = FormatCoreError("apply_event", rc);
                return GetSnapshotLocked();
            }

            if (tier >= 2 && (rc = KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 1)) != 0)
            {
                LastError = FormatCoreError("l1_fallback", rc);
                return GetSnapshotLocked();
            }
            if (tier >= 3 && (rc = KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 4, 2)) != 0)
            {
                LastError = FormatCoreError("l2_fallback", rc);
                return GetSnapshotLocked();
            }
            if ((rc = KfrStreamNative.ControllerApplyEvent(_handle, sessionId, 3, tier)) != 0) // RouteReady
            {
                LastError = FormatCoreError("route_ready", rc);
                return GetSnapshotLocked();
            }

            _activeSessionId = sessionId;
            LastError = null;
            _ = UpdateCaptureSettingsLocked(sessionId, settings, width, height);
            return GetSnapshotLocked();
        }
    }

    public int UpdateCaptureSettings(StreamSettings settings, int width, int height, string? sessionId = null)
    {
        lock (_stateLock)
        {
            if (_handle.IsInvalid || _handle.IsClosed) return -1;
            string? sid = sessionId ?? _activeSessionId;
            if (string.IsNullOrEmpty(sid)) return -4;
            return UpdateCaptureSettingsLocked(sid, settings, width, height);
        }
    }

    private int UpdateCaptureSettingsLocked(string sessionId, StreamSettings settings, int width, int height)
    {
        byte codec = settings.Codec switch
        {
            VideoCodec.H264 => 1,
            VideoCodec.Hevc => 2,
            _ => 3,
        };
        int rc = HasM2Exports
            ? KfrStreamNative.ControllerUpdateCaptureForSession(
                _handle,
                sessionId,
                codec,
                (uint)Math.Clamp(width, 64, 16384),
                (uint)Math.Clamp(height, 64, 16384),
                (ushort)Math.Clamp(settings.TargetFps, 1, 240),
                (uint)Math.Clamp(settings.BitrateKbps, 1_000, 500_000),
                1, // Yuv420
                0)
            : KfrStreamNative.ControllerUpdateCapture(
                _handle,
                codec,
                (uint)Math.Clamp(width, 64, 16384),
                (uint)Math.Clamp(height, 64, 16384),
                (ushort)Math.Clamp(settings.TargetFps, 1, 240),
                (uint)Math.Clamp(settings.BitrateKbps, 1_000, 500_000),
                1,
                0);
        if (rc != 0)
        {
            LastError = FormatCoreError("update_capture_for_session", rc);
        }
        return rc;
    }

    public int Disconnect(string? sessionId = null)
    {
        lock (_stateLock)
        {
            if (_handle.IsInvalid || _handle.IsClosed) return -1;
            string? sid = sessionId ?? _activeSessionId;
            if (!string.IsNullOrEmpty(sid) && HasM2Exports)
            {
                int rc = KfrStreamNative.ControllerDisconnectForSession(_handle, sid);
                if (rc == 0 || rc == -4)
                {
                    if (_activeSessionId == sid) _activeSessionId = null;
                }
                else
                {
                    LastError = FormatCoreError("disconnect_for_session", rc);
                }
                return rc;
            }
            KfrStreamNative.ControllerDisconnect(_handle);
            _activeSessionId = null;
            return 0;
        }
    }

    public RustSessionSnapshotDto GetSnapshot()
    {
        lock (_stateLock)
        {
            return GetSnapshotLocked();
        }
    }

    private RustSessionSnapshotDto GetSnapshotLocked()
    {
        if (_handle.IsInvalid || _handle.IsClosed) return new RustSessionSnapshotDto();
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
        if (!IsLoaded) return new RustPolicyVerdictDto { Reason = "CoreUnavailable" };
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

    public string? RedactDiagnostics(string inputUtf8)
    {
        if (!IsLoaded || !HasM2Exports || string.IsNullOrEmpty(inputUtf8)) return null;
        try
        {
            IntPtr ptr = KfrStreamNative.DiagnosticsRedactJson(inputUtf8);
            if (ptr == IntPtr.Zero) return null;
            try
            {
                return Marshal.PtrToStringUTF8(ptr);
            }
            finally
            {
                KfrStreamNative.StringFree(ptr);
            }
        }
        catch (EntryPointNotFoundException)
        {
            return null;
        }
    }

    public string? RankCandidatesJson(string candidatesJson)
    {
        if (!IsLoaded || !HasM2Exports || string.IsNullOrEmpty(candidatesJson)) return null;
        try
        {
            IntPtr ptr = KfrStreamNative.RankCandidatesJson(candidatesJson);
            if (ptr == IntPtr.Zero) return null;
            try
            {
                return Marshal.PtrToStringUTF8(ptr);
            }
            finally
            {
                KfrStreamNative.StringFree(ptr);
            }
        }
        catch (EntryPointNotFoundException)
        {
            return null;
        }
    }

    public string ClassifyJank(
        ulong captureUs,
        ulong encodeUs,
        ulong networkUs,
        ulong jitterUs,
        ulong decodeUs,
        ulong renderUs,
        uint droppedBefore)
    {
        if (!IsLoaded || !HasM2Exports) return "unknown";
        try
        {
            byte code = KfrStreamNative.TelemetryClassifyJank(
                captureUs, encodeUs, networkUs, jitterUs, decodeUs, renderUs, droppedBefore);
            return code switch
            {
                0 => "capture",
                1 => "encode",
                2 => "transport",
                3 => "decode",
                4 => "render",
                5 => "frame_loss",
                _ => "unknown",
            };
        }
        catch (EntryPointNotFoundException)
        {
            return "unknown";
        }
    }

    public (bool Valid, string Reason) ValidatePortForward(ushort remotePort)
    {
        if (!IsLoaded || !HasM2Exports)
        {
            if (remotePort == 0) return (false, "端口号不能为 0");
            if (remotePort == 47990) return (false, "禁止转发 Apollo 管理 HTTPS 端口 :47990");
            return (true, "valid");
        }
        try
        {
            int rc = KfrStreamNative.PortForwardValidate(remotePort);
            return rc switch
            {
                0 => (true, "valid"),
                -1 => (false, "端口号不能为 0"),
                -2 => (false, "禁止转发 Apollo 管理 HTTPS 端口 :47990"),
                _ => (false, $"端口校验失败 (code {rc})"),
            };
        }
        catch (EntryPointNotFoundException)
        {
            if (remotePort == 0) return (false, "端口号不能为 0");
            if (remotePort == 47990) return (false, "禁止转发 Apollo 管理 HTTPS 端口 :47990");
            return (true, "valid");
        }
    }

    private static string FormatCoreError(string op, int code) => code switch
    {
        -4 => $"{op}: 会话未激活或会话 ID 不匹配 (-4)",
        -5 => $"{op}: 无效枚举参数 (-5)",
        -6 => $"{op}: 采集参数越界（允许 1..240 FPS，1..500 Mbps） (-6)",
        _ => $"{op}: 共享核心返回错误码 {code}",
    };

    public void Dispose()
    {
        lock (_stateLock)
        {
            _activeSessionId = null;
            _handle.Dispose();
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
                ObservedAddress = rec.LastObservedAddr,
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
