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

    // `kfr_stream.h` 的远程会话权限位图（KFR_PERM_*）。主机是唯一权威，按位授予并按包复核，
    // 撤销后对端下一条数据包立即失效。
    public const ushort PermView = 0x0001;
    public const ushort PermInput = 0x0002;
    public const ushort PermAudio = 0x0004;
    public const ushort PermClipboard = 0x0008;
    public const ushort PermFileTransfer = 0x0010;
    public const ushort PermPortForward = 0x0020;
    public const ushort PermPrivacyMode = 0x0040;
    public const ushort PermAll = 0x007F;

    // `kfr_stream.h` 的 codecs_mask 位：低三位是编解码能力，0x08 / 0x10 只有在硬件探测
    // 拿到确凿证据后才允许置位，置位即代表同意协商 4:4:4 / HDR10，不允许猜测。
    public const byte CodecMaskH264 = 0x01;
    public const byte CodecMaskHevc = 0x02;
    public const byte CodecMaskAv1 = 0x04;
    public const byte CodecMaskAllowChroma444 = 0x08;
    public const byte CodecMaskAllowHdr10 = 0x10;

    // `kfr_stream.h` 的媒体返回码，C# 侧按码给出可操作的提示而不是统一报「失败」。
    public const int MediaErrAudioPermissionDenied = -9;
    public const int MediaErrNoConnection = -4;
    public const int MediaErrNotReady = -5;
    public const int MediaErrInvalidArgument = -6;
    public const int MediaErrSendFailed = -8;

    // 音频通道固定参数（KFR_AUDIO_*），Windows 环回采集按此格式转换后再送进 Opus 编码器。
    public const uint AudioSampleRate = 48_000;
    public const uint AudioChannels = 2;

    /// <summary>
    /// `kfr_win_codec.cpp` 中 `KfrWinEncoderCaps` 的托管镜像，字段顺序与 C++ 结构体逐字节一致。
    /// 每一位都来自 Media Foundation 枚举到的硬件 MFT 事实。
    /// </summary>
    [StructLayout(LayoutKind.Sequential)]
    public struct WinEncoderCaps
    {
        public byte H264;
        public byte Hevc;
        public byte Av1;
        public byte HevcMain10;
        public byte Av1TenBit;
        public byte Chroma444;
        // 端到端是否真能按 4:4:4 / 10-bit 编码；编码封装没有 AYUV / P010 输入路径时恒为 0。
        public byte HighFidelityEncodePath;
        public byte Reserved1;
    }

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

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_store_sign_signal_challenge_hex", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr StoreSignSignalChallengeHex(
        IntPtr handle, string deviceId, string nonceHex, long expiresAtUnix, string candidatesJson);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_prepare_relay_identity", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int PrepareRelayIdentity(IntPtr storeHandle, string sessionId, string hostEd25519PubHex);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_start", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreHostStart(
        IntPtr storeHandle, string bindAddr, string displayName, byte platformCode, string tempPasscode,
        uint nativeW, uint nativeH, ushort maxFps, byte codecsMask, ushort permissions, ushort staticFps,
        IntPtr onInputCb, IntPtr onSessionCb, IntPtr userCtx, out IntPtr errOut);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_authorize_relay_session", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostAuthorizeRelaySession(
        IntPtr hostHandle, string sessionId, string clientDeviceId, string clientEd25519PubHex);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_authorize_relay_session_scoped", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostAuthorizeRelaySessionScoped(
        IntPtr hostHandle, string sessionId, string clientDeviceId, string clientEd25519PubHex, ushort maxPermissions);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_attach_relay", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostAttachRelay(
        IntPtr hostHandle, string relayAddr, string ticketIdHex, string relaySpkiPinHex);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_assist_config", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostSetAssistConfig(
        IntPtr hostHandle, byte allowRemoteAssist, byte allowUnattendedPaired,
        byte policyCode, string? tempPasscode, string? customPasscode);

    // 替换整张权限位图并返回本次被撤销的位，防止界面上出现「看起来关了但实际仍放行」的假开关。
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_permissions")]
    public static partial ushort CoreHostSetPermissions(IntPtr hostHandle, ushort permissions);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_granted_permissions")]
    public static partial ushort CoreHostGrantedPermissions(IntPtr hostHandle);

    // 返回 HostMediaCapabilities JSON；用 kfr_core_string_free 释放。
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_capabilities_json")]
    public static partial IntPtr CoreHostCapabilitiesJson(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_audio_bitrate")]
    public static partial int CoreHostSetAudioBitrate(IntPtr hostHandle, uint bitrateBps);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_frame")]
    public static unsafe partial int CoreHostSendFrame(
        IntPtr hostHandle, ulong frameId, ulong ptsUs, byte codec, byte flags,
        ushort width, ushort height, byte* payloadPtr, uint payloadLen);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_frame_timed")]
    public static unsafe partial int CoreHostSendFrameTimed(
        IntPtr hostHandle, ulong frameId, ulong ptsUs, byte codec, byte flags,
        ushort width, ushort height, byte* payloadPtr, uint payloadLen,
        ulong captureStartUs, ulong captureDoneUs, ulong encodeStartUs, ulong encodeDoneUs);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_timing_json")]
    public static partial IntPtr CoreHostTimingJson(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_timing_now_us")]
    public static partial ulong MediaTimingNowUs();

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_set_control_callback")]
    public static partial int CoreHostSetControlCallback(IntPtr hostHandle, IntPtr onControlCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_control_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int CoreHostSendControlJson(IntPtr hostHandle, string jsonUtf8);

    // 任意长度的交错立体声 PCM16 都会被重新切分成 10 ms Opus 包，序号由主机自己分配。
    // 返回本次排队的包数，或 MediaErrAudioPermissionDenied 表示会话缺少声音权限。
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_send_audio_pcm16")]
    public static unsafe partial int CoreHostSendAudioPcm16(
        IntPtr hostHandle, ulong timestampUs, short* pcm16Ptr, uint sampleCount);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_host_stop")]
    public static partial void CoreHostStop(IntPtr hostHandle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_direct_connect_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreDirectConnectJson(
        IntPtr storeHandle, string endpointAddr, string? passcodeOrNull, byte pairPermanently,
        string clientDisplayName, byte clientPlatformCode, uint timeoutMs);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_direct_connect_with_candidates_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreDirectConnectWithCandidatesJson(
        IntPtr storeHandle, string endpointAddr, string stunCandidatesJson, string sessionTokenHex,
        string? passcodeOrNull, byte pairPermanently, string clientDisplayName, byte clientPlatformCode, uint timeoutMs);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_probe_host_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr CoreProbeHostJson(IntPtr storeHandle, string endpointAddr, uint timeoutMs);

    // Media client (`kfr-media-v1` on single port :52888)
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_connect", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr MediaClientConnect(
        string endpointAddr, string spkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps, byte codecsMask,
        byte allowChroma444, byte allowHdr10, ushort staticFps, byte enableE2ee,
        IntPtr onFrameCb, IntPtr onStateCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_connect_relay", StringMarshalling = StringMarshalling.Utf8)]
    public static partial IntPtr MediaClientConnectRelay(
        string relayAddr, string ticketIdHex, string relaySpkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps, byte codecsMask, byte enableE2ee,
        IntPtr onFrameCb, IntPtr onStateCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_report_present")]
    public static partial int MediaClientReportPresent(
        IntPtr handle, ulong frameId, ulong decodeStartUs, ulong decodeDoneUs, ulong presentDoneUs);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_timing_json")]
    public static partial IntPtr MediaClientTimingJson(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_route_tag")]
    public static partial IntPtr MediaClientRouteTag(IntPtr handle);

    // 主机授予本次会话的权限位图；握手完成前为 0。
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_granted_permissions")]
    public static partial ushort MediaClientGrantedPermissions(IntPtr handle);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_send_input")]
    public static partial int MediaClientSendInput(IntPtr handle, byte packetType, int a, int b, int c, int d);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_set_control_callback")]
    public static partial int MediaClientSetControlCallback(IntPtr handle, IntPtr onControlCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_set_audio_callback")]
    public static partial int MediaClientSetAudioCallback(IntPtr handle, IntPtr onAudioCb, IntPtr userCtx);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_send_control_json", StringMarshalling = StringMarshalling.Utf8)]
    public static partial int MediaClientSendControlJson(IntPtr handle, string jsonUtf8);

    [LibraryImport("kfr_core", EntryPoint = "kfr_core_media_client_disconnect")]
    public static partial void MediaClientDisconnect(IntPtr handle);

    // Native WMF/D3D11VA Hardware Codec (compiled into kfr_core.dll)
    [LibraryImport("kfr_core", EntryPoint = "kfr_core_win_codec_probe_decoder")]
    public static partial int WinCodecProbeDecoder(byte codec);

    // 硬件编码器能力探测（直接由 `kfr_win_codec.cpp` 导出，不经过 Rust 包装）。
    // 返回 0 表示探测完成，负数为 Media Foundation 启动失败；caps 的每一位都来自真实 MFT 枚举。
    [LibraryImport("kfr_core", EntryPoint = "kfr_win_codec_probe_encoder_caps")]
    public static partial int WinCodecProbeEncoderCaps(out WinEncoderCaps caps);

    // 编码器诊断文本（借用指针，生命周期到 kfr_core_win_enc_destroy 为止），例如 ICodecAPI 缺失的说明。
    [LibraryImport("kfr_core", EntryPoint = "kfr_win_enc_diagnostic")]
    public static partial IntPtr WinEncDiagnostic(IntPtr enc);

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
