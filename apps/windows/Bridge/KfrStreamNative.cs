// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Pure P/Invoke declarations matching `crates/kfr-core/native/include/kfr_stream.h` (single-port :52888).

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Bridge;

public sealed class KfrCoreControllerSafeHandle : SafeHandle
{
    public KfrCoreControllerSafeHandle() : base(IntPtr.Zero, ownsHandle: true) { }
    public KfrCoreControllerSafeHandle(IntPtr preexistingHandle) : base(IntPtr.Zero, ownsHandle: true) => SetHandle(preexistingHandle);
    public override bool IsInvalid => handle == IntPtr.Zero;
    protected override bool ReleaseHandle()
    {
        if (handle != IntPtr.Zero) KfrStreamNative.ControllerDestroy(handle);
        return true;
    }
}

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
        KfrCoreControllerSafeHandle handle, string targetDeviceId, string sessionId,
        string userId, string clientDeviceId, byte platformCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_apply_event", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerApplyEvent(
        KfrCoreControllerSafeHandle handle, string sessionId, byte eventCode, byte tierCode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture")]
    public static partial int ControllerUpdateCapture(
        KfrCoreControllerSafeHandle handle, byte codecCode, uint width, uint height,
        ushort fps, uint bitrateKbps, byte chromaCode, byte hdr10);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_update_capture_for_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerUpdateCaptureForSession(
        KfrCoreControllerSafeHandle handle, string sessionId, byte codecCode, uint width, uint height,
        ushort fps, uint bitrateKbps, byte chromaCode, byte hdr10);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect")]
    public static partial void ControllerDisconnect(KfrCoreControllerSafeHandle handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_disconnect_for_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int ControllerDisconnectForSession(KfrCoreControllerSafeHandle handle, string sessionId);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_controller_snapshot_json")]
    public static partial IntPtr ControllerSnapshotJson(KfrCoreControllerSafeHandle handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size")]
    public static partial ushort ClampVideoPacketSize(byte tierCode, ushort requestedSize);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_clamp_video_packet_size_checked")]
    public static partial int ClampVideoPacketSizeChecked(byte tierCode, ushort requestedSize);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_evaluate_gpu_policy_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr EvaluateGpuPolicyJson(string role, string platform, string gpuName);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_diagnostics_redact_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr DiagnosticsRedactJson(string inputUtf8);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_rank_candidates_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr RankCandidatesJson(string candidatesJson);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_telemetry_classify_jank")]
    public static partial byte TelemetryClassifyJank(
        ulong captureUs, ulong encodeUs, ulong networkUs, ulong jitterUs,
        ulong decodeUs, ulong renderUs, uint droppedBefore);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_port_forward_validate")]
    public static partial int PortForwardValidate(ushort remotePort);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_string_free")]
    public static partial void StringFree(IntPtr ptr);

    // Unified Single-Port (:52888) Store + Single-Cert Host + Direct Connect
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
        IntPtr storeHandle, string bindAddr, string displayName, byte platformCode, string tempPasscode,
        uint nativeW, uint nativeH, ushort maxFps, byte codecsMask,
        IntPtr onInputCb, IntPtr onSessionCb, IntPtr userCtx, out IntPtr errOut);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_assist_config", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostSetAssistConfig(
        IntPtr hostHandle, byte allowRemoteAssist, byte allowUnattendedPaired,
        byte policyCode, string? tempPasscode, string? customPasscode);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_frame")]
    public static unsafe partial int CoreHostSendFrame(
        IntPtr hostHandle, ulong frameId, ulong ptsUs, byte codec, byte flags,
        ushort width, ushort height, byte* payloadPtr, uint payloadLen);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_control_callback")]
    public static partial int CoreHostSetControlCallback(IntPtr hostHandle, IntPtr onControlCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_control_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostSendControlJson(IntPtr hostHandle, string jsonUtf8);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_audio_pcm16")]
    public static unsafe partial int CoreHostSendAudioPcm16(
        IntPtr hostHandle, uint seq, ulong timestampUs, short* pcm16Ptr, uint sampleCount);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_stop")]
    public static partial void CoreHostStop(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_direct_connect_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreDirectConnectJson(
        IntPtr storeHandle, string endpointAddr, string? passcodeOrNull, byte pairPermanently,
        string clientDisplayName, byte clientPlatformCode, uint timeoutMs);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_probe_host_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreProbeHostJson(IntPtr storeHandle, string endpointAddr, uint timeoutMs);

    // Media client (`kfr-media-v1` on single port :52888)
    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_connect", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr MediaClientConnect(
        string endpointAddr, string spkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps, byte codecsMask, byte enableE2ee,
        IntPtr onFrameCb, IntPtr onStateCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_send_input")]
    public static partial int MediaClientSendInput(IntPtr handle, byte packetType, int a, int b, int c, int d);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_set_control_callback")]
    public static partial int MediaClientSetControlCallback(IntPtr handle, IntPtr onControlCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_set_audio_callback")]
    public static partial int MediaClientSetAudioCallback(IntPtr handle, IntPtr onAudioCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_send_control_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int MediaClientSendControlJson(IntPtr handle, string jsonUtf8);

    [LibraryImport("kfr_core", EntryPoint = "kfr_media_client_disconnect")]
    public static partial void MediaClientDisconnect(IntPtr handle);

    // Native WMF/D3D11VA Hardware Codec (compiled into kfr_core.dll)
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_codec_probe_decoder")]
    public static partial int WinCodecProbeDecoder(byte codec);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_create")]
    public static partial IntPtr WinEncCreate(IntPtr d3d11Device, byte codec, uint width, uint height, ushort fps, uint bitrateKbps);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_encode_texture")]
    public static unsafe partial int WinEncEncodeTexture(
        IntPtr enc, IntPtr bgraTex2D, ulong ptsUs, byte forceIdr,
        byte* outBuf, uint outCap, out uint outLen, out byte outIsIdr);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_enc_destroy")]
    public static partial void WinEncDestroy(IntPtr enc);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_create")]
    public static partial IntPtr WinDecCreate(IntPtr d3d11Device, byte codec, uint width, uint height);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_decode")]
    public static unsafe partial int WinDecDecode(
        IntPtr dec, byte* annexB, uint len, ulong ptsUs, IntPtr dstBgraTex2D,
        out uint outWidth, out uint outHeight);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_dec_destroy")]
    public static partial void WinDecDestroy(IntPtr dec);
}
