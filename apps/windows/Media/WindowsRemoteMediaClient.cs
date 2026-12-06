// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Remote Media Client (`kfr_core_media_client_*` + shared `D3D11VideoSurface` + D3D11VA hardware decode).

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

/// <summary>
/// Remote media client using shared `D3D11VideoSurface` + D3D11VA hardware decode + QUIC E2EE datagram input.
/// </summary>
public sealed unsafe class WindowsRemoteMediaClient : IDisposable
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void FrameCallbackDelegate(IntPtr ctx, ulong frameId, ulong ptsUs, byte codec, byte flags, ushort width, ushort height, IntPtr payload, uint payloadLen);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void StateCallbackDelegate(IntPtr ctx, byte state, IntPtr detailUtf8);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void AudioCallbackDelegate(IntPtr ctx, uint seq, ulong timestampUs, IntPtr pcm16, uint sampleCount);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void ClientControlCallbackDelegate(IntPtr ctx, IntPtr jsonUtf8);

    public event Action<string>? ControlMessageReceived;

    private readonly object _renderLock = new();
    private readonly object _handleLock = new();
    private ClientControlCallbackDelegate? _controlCbKeepAlive;
    private readonly Action<byte, string> _onStateChange;
    private readonly Action<LoopbackTelemetry> _onTelemetry;

    private IntPtr _clientHandle;
    private FrameCallbackDelegate? _frameCbKeepAlive;
    private StateCallbackDelegate? _stateCbKeepAlive;
    private AudioCallbackDelegate? _audioCbKeepAlive;
    private WasapiAudioPlayback? _audioPlayback;

    private D3D11VideoSurface? _surface;
    private IntPtr _decoder, _decodedTex, _decodedSrv;
    private byte _activeCodec;
    private uint _decW, _decH;
    private string _gpuLabel = "D3D11VA";

    private readonly Stopwatch _statsSw = Stopwatch.StartNew();
    private double _lastStatsSec;
    private double _lastPliSec;
    private ulong _lastFrameId;
    private int _framesInWindow;
    private double _renderMsAccum;
    private volatile bool _audioMuted;

    public void SetAudioMuted(bool muted) => _audioMuted = muted;

    public WindowsRemoteMediaClient(Action<byte, string> onStateChange, Action<LoopbackTelemetry> onTelemetry)
    {
        _onStateChange = onStateChange;
        _onTelemetry = onTelemetry;
    }

    public bool StartAndConnect(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialW, uint initialH, float scaleX, float scaleY,
        string endpointAddr, string spkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps, ushort staticFps,
        bool enableE2ee = false)
    {
        return StartAndConnectCore(
            panel, initialW, initialH, scaleX, scaleY,
            codecsMask => KfrStreamNative.MediaClientConnect(
                endpointAddr, spkiPinHex, sessionId, prefW, prefH, prefFps, bitrateKbps, codecsMask,
                allowChroma444: 0, allowHdr10: 0,
                staticFps: (ushort)Math.Clamp((int)staticFps, 1, 15),
                enableE2ee: enableE2ee ? (byte)1 : (byte)0,
                Marshal.GetFunctionPointerForDelegate(_frameCbKeepAlive!),
                Marshal.GetFunctionPointerForDelegate(_stateCbKeepAlive!), IntPtr.Zero),
            failDetail: "无法发起加密媒体连接（地址或指纹无效）。");
    }

    public bool StartAndConnectRelay(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialW, uint initialH, float scaleX, float scaleY,
        string relayAddr, string ticketIdHex, string relaySpkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps)
    {
        return StartAndConnectCore(
            panel, initialW, initialH, scaleX, scaleY,
            codecsMask => KfrStreamNative.MediaClientConnectRelay(
                relayAddr, ticketIdHex, relaySpkiPinHex, sessionId,
                prefW, prefH, prefFps, bitrateKbps, codecsMask, enableE2ee: 1,
                Marshal.GetFunctionPointerForDelegate(_frameCbKeepAlive!),
                Marshal.GetFunctionPointerForDelegate(_stateCbKeepAlive!), IntPtr.Zero),
            failDetail: "relay_attach_failed");
    }

    private bool StartAndConnectCore(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialW, uint initialH, float scaleX, float scaleY,
        Func<byte, IntPtr> dialHandle,
        string failDetail)
    {
        Disconnect();

        var surface = new D3D11VideoSurface();
        surface.InitializeForSwapChainPanel(panel, initialW, initialH, scaleX, scaleY, bindPrimaryOutput: false, videoSupport: true);
        lock (_renderLock) _surface = surface;

        // 按本机 D3D11VA 硬件解码器实际具备的能力申报：H.264 恒定可用，HEVC / AV1 需探测到解码器。
        byte codecsMask = KfrStreamNative.CodecMaskH264;
        if (KfrStreamNative.WinCodecProbeDecoder(2) == 1) codecsMask |= KfrStreamNative.CodecMaskHevc;
        if (KfrStreamNative.WinCodecProbeDecoder(3) == 1) codecsMask |= KfrStreamNative.CodecMaskAv1;
        var playback = new WasapiAudioPlayback(message => Trace.TraceError(message));
        _frameCbKeepAlive = OnNativeFrame;
        _stateCbKeepAlive = (ctx, state, detail) =>
        {
            // Rust 的断开状态回调不能等待自己的工作任务退出。
            if (state is 3 or 4) StopRemoteAudio(playback);
            OnNativeState(ctx, state, detail);
        };

        IntPtr h = dialHandle(codecsMask);

        if (h == IntPtr.Zero)
        {
            _onStateChange(4, failDetail);
            Disconnect();
            return false;
        }
        int audioRc = 0;
        int controlRc = 0;
        lock (_handleLock)
        {
            _clientHandle = h;
            _audioPlayback = playback;
            ClientControlCallbackDelegate controlCallback = (_, jsonUtf8) =>
            {
                if (jsonUtf8 == IntPtr.Zero) return;
                string? json = Marshal.PtrToStringUTF8(jsonUtf8);
                if (!string.IsNullOrWhiteSpace(json)) ControlMessageReceived?.Invoke(json);
            };
            controlRc = KfrStreamNative.MediaClientSetControlCallback(h, Marshal.GetFunctionPointerForDelegate(controlCallback), IntPtr.Zero);
            if (controlRc == 0) _controlCbKeepAlive = controlCallback;

            if (!playback.IsStopRequested)
            {
                AudioCallbackDelegate audioCallback = (_, _, _, pcm16, sampleCount) =>
                {
                    if (!_audioMuted) playback.Enqueue(pcm16, sampleCount);
                };
                audioRc = KfrStreamNative.MediaClientSetAudioCallback(h, Marshal.GetFunctionPointerForDelegate(audioCallback), IntPtr.Zero);
                if (audioRc == 0)
                {
                    _audioCbKeepAlive = audioCallback;
                    playback.Start();
                }
            }
        }
        if (controlRc != 0)
        {
            Trace.TraceWarning($"注册远端控制通道回调失败（返回码 {controlRc}）");
        }
        if (audioRc != 0)
        {
            _onStateChange(4, $"注册远端声音回调失败（返回码 {audioRc}），请检查核心组件版本后重试。");
            Disconnect();
            return false;
        }
        return true;
    }

    public MediaTimingSnapshotDto? GetTimingSnapshot()
    {
        IntPtr h;
        lock (_handleLock) h = _clientHandle;
        if (h == IntPtr.Zero) return null;
        IntPtr ptr = KfrStreamNative.MediaClientTimingJson(h);
        if (ptr == IntPtr.Zero) return null;
        try
        {
            string? json = Marshal.PtrToStringUTF8(ptr);
            return string.IsNullOrWhiteSpace(json) ? null : JsonSerializer.Deserialize<MediaTimingSnapshotDto>(json);
        }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public void RequestResize(uint pxW, uint pxH, float scaleX, float scaleY)
    {
        lock (_renderLock) _surface?.RequestResize(pxW, pxH, scaleX, scaleY);
    }

    public void SendMouseAbs(double normX, double normY) =>
        SendInput(0x01, (int)Math.Clamp(Math.Round(normX * 65535.0), 0, 65535), (int)Math.Clamp(Math.Round(normY * 65535.0), 0, 65535), 0, 0);
    public void SendMouseButton(int button, bool pressed) => SendInput(0x03, button, pressed ? 1 : 0, 0, 0);
    public void SendMouseWheel(int dx, int dy) => SendInput(0x04, dx, dy, 0, 0);
    public void SendKey(ushort scancode, bool pressed, byte modifiers) => SendInput(0x05, scancode, pressed ? 1 : 0, modifiers, 0);

    private void SendInput(byte type, int a, int b, int c, int d)
    {
        IntPtr h;
        lock (_handleLock) h = _clientHandle;
        if (h != IntPtr.Zero) KfrStreamNative.MediaClientSendInput(h, type, a, b, c, d);
    }

    public void Disconnect()
    {
        IntPtr h;
        WasapiAudioPlayback? playback;
        AudioCallbackDelegate? audioCallback;
        ClientControlCallbackDelegate? controlCallback;
        lock (_handleLock)
        {
            h = _clientHandle;
            _clientHandle = IntPtr.Zero;
            playback = _audioPlayback;
            _audioPlayback = null;
            audioCallback = _audioCbKeepAlive;
            _audioCbKeepAlive = null;
            controlCallback = _controlCbKeepAlive;
            _controlCbKeepAlive = null;
        }
        playback?.RequestStop();
        try
        {
            if (h != IntPtr.Zero)
            {
                try
                {
                    if (controlCallback is not null)
                    {
                        _ = KfrStreamNative.MediaClientSetControlCallback(h, IntPtr.Zero, IntPtr.Zero);
                    }
                    if (audioCallback is not null)
                    {
                        int rc = KfrStreamNative.MediaClientSetAudioCallback(h, IntPtr.Zero, IntPtr.Zero);
                        if (rc != 0) Trace.TraceError($"注销远端声音回调失败（返回码 {rc}）");
                    }
                }
                finally { KfrStreamNative.MediaClientDisconnect(h); }
            }
        }
        finally
        {
            // 注销并等待 Rust 工作任务退出后才能释放委托及播放器。
            GC.KeepAlive(controlCallback);
            GC.KeepAlive(audioCallback);
            playback?.Dispose();
        }

        lock (_renderLock)
        {
            if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
            if (_decodedSrv != IntPtr.Zero) { Marshal.Release(_decodedSrv); _decodedSrv = IntPtr.Zero; }
            if (_decodedTex != IntPtr.Zero) { Marshal.Release(_decodedTex); _decodedTex = IntPtr.Zero; }
            _surface?.Dispose();
            _surface = null;
        }
        _frameCbKeepAlive = null;
        _stateCbKeepAlive = null;
    }

    public void Dispose() => Disconnect();

    private void StopRemoteAudio(WasapiAudioPlayback playback)
    {
        playback.RequestStop();
        lock (_handleLock)
        {
            if (!ReferenceEquals(_audioPlayback, playback) || _clientHandle == IntPtr.Zero || _audioCbKeepAlive is null) return;
            int rc = KfrStreamNative.MediaClientSetAudioCallback(_clientHandle, IntPtr.Zero, IntPtr.Zero);
            if (rc == 0) _audioCbKeepAlive = null;
            else Trace.TraceError($"注销远端声音回调失败（返回码 {rc}）");
        }
    }

    private void OnNativeState(IntPtr ctx, byte state, IntPtr detailUtf8) =>
        _onStateChange(state, detailUtf8 != IntPtr.Zero ? (Marshal.PtrToStringUTF8(detailUtf8) ?? "") : "");

    private void OnNativeFrame(IntPtr ctx, ulong frameId, ulong ptsUs, byte codec, byte flags, ushort width, ushort height, IntPtr payload, uint payloadLen)
    {
        if (payload == IntPtr.Zero || payloadLen == 0) return;
        lock (_renderLock)
        {
            if (_surface is null || _surface.Device == IntPtr.Zero) return;
            long t0 = Stopwatch.GetTimestamp();
            _surface.ApplyPendingResize();

            uint w = Math.Max(64u, (uint)width);
            uint h = Math.Max(64u, (uint)height);
            if (_decoder == IntPtr.Zero || _activeCodec != codec || _decW != w || _decH != h)
            {
                if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
                if (_decodedSrv != IntPtr.Zero) { Marshal.Release(_decodedSrv); _decodedSrv = IntPtr.Zero; }
                if (_decodedTex != IntPtr.Zero) { Marshal.Release(_decodedTex); _decodedTex = IntPtr.Zero; }

                _decoder = KfrStreamNative.WinDecCreate(_surface.Device, codec, w, h);
                if (_decoder == IntPtr.Zero) return;
                _activeCodec = codec;
                _decW = w; _decH = h;
                _gpuLabel = codec == 2 ? "D3D11VA HEVC" : "D3D11VA H.264";
                (_decodedTex, _decodedSrv) = _surface.CreateBgraTextureWithSrv(w, h, renderTarget: true);
            }
            if (_decodedTex == IntPtr.Zero || _decodedSrv == IntPtr.Zero) return;

            bool isIdr = (flags & 0x01) != 0;
            if (_lastFrameId > 0 && frameId > _lastFrameId + 1 && !isIdr) RequestKeyframeThrottled("frame_gap");
            if (frameId > _lastFrameId) _lastFrameId = frameId;

            ulong decodeStartUs = KfrStreamNative.MediaTimingNowUs();
            int decRc = KfrStreamNative.WinDecDecode(_decoder, (byte*)payload, payloadLen, ptsUs, _decodedTex, out uint outW, out uint outH);
            ulong decodeDoneUs = KfrStreamNative.MediaTimingNowUs();
            if (decRc < 0) { RequestKeyframeThrottled("win_dec_err"); return; }
            if (decRc == 1)
            {
                _surface.WaitFrameLatency(32);
                _surface.PresentSrv(_decodedSrv, outW > 0 ? outW : _decW, outH > 0 ? outH : _decH, vsync: true);
                ulong presentDoneUs = KfrStreamNative.MediaTimingNowUs();
                IntPtr clientHandle;
                lock (_handleLock) clientHandle = _clientHandle;
                if (clientHandle != IntPtr.Zero && decodeStartUs > 0 && decodeDoneUs >= decodeStartUs && presentDoneUs >= decodeDoneUs)
                {
                    KfrStreamNative.MediaClientReportPresent(clientHandle, frameId, decodeStartUs, decodeDoneUs, presentDoneUs);
                }
                _renderMsAccum += (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
                _framesInWindow++;

                double nowSec = _statsSw.Elapsed.TotalSeconds;
                double elapsed = nowSec - _lastStatsSec;
                if (elapsed >= 0.5)
                {
                    double fps = _framesInWindow / elapsed;
                    double avgMs = _framesInWindow > 0 ? _renderMsAccum / _framesInWindow : 0;
                    _framesInWindow = 0; _renderMsAccum = 0; _lastStatsSec = nowSec;
                    _onTelemetry(new LoopbackTelemetry(
                        fps, fps, 0, avgMs, 0,
                        (int)(outW > 0 ? outW : _decW), (int)(outH > 0 ? outH : _decH),
                        _gpuLabel, "QUIC :52888 E2EE", "Zero-Copy D3D11VA"));
                }
            }
        }
    }

    private void RequestKeyframeThrottled(string reason)
    {
        double now = _statsSw.Elapsed.TotalSeconds;
        if (now - _lastPliSec < 0.5) return;
        _lastPliSec = now;
        SendControlJson($"{{\"type\":\"request_keyframe\",\"reason\":\"{reason}\"}}");
    }

    public void SendControlJson(string json)
    {
        IntPtr h;
        lock (_handleLock) h = _clientHandle;
        if (h != IntPtr.Zero)
            KfrStreamNative.MediaClientSendControlJson(h, json);
    }
}
