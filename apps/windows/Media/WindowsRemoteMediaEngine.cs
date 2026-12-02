// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Remote media client using shared `D3D11VideoSurface` + D3D11VA hardware decode,
// WASAPI low-latency 48kHz stereo playback (`MediaClientSetAudioCallback`), and E2EE control stream.

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

public sealed unsafe class WindowsRemoteMediaClient : IDisposable
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void FrameCallbackDelegate(IntPtr ctx, ulong frameId, ulong ptsUs, byte codec, byte flags, ushort width, ushort height, IntPtr payload, uint payloadLen);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void StateCallbackDelegate(IntPtr ctx, byte state, IntPtr detailUtf8);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void ControlCallbackDelegate(IntPtr ctx, IntPtr jsonUtf8);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void AudioCallbackDelegate(IntPtr ctx, uint seq, ulong ptsUs, IntPtr pcm16Ptr, uint sampleCount);

    private readonly object _renderLock = new();
    private readonly object _handleLock = new();
    private readonly Action<byte, string> _onStateChange;
    private readonly Action<LoopbackTelemetry> _onTelemetry;
    private readonly Action<string>? _onControlJson;
    private readonly WasapiAudioPlayer _audioPlayer;

    private IntPtr _clientHandle;
    private FrameCallbackDelegate? _frameCbKeepAlive;
    private StateCallbackDelegate? _stateCbKeepAlive;
    private ControlCallbackDelegate? _controlCbKeepAlive;
    private AudioCallbackDelegate? _audioCbKeepAlive;

    private D3D11VideoSurface? _surface;
    private IntPtr _decoder, _decodedTex, _decodedSrv;
    private byte _activeCodec;
    private uint _decW, _decH;
    private string _gpuLabel = "D3D11VA";

    private readonly Stopwatch _statsSw = Stopwatch.StartNew();
    private double _lastStatsSec, _lastPliSec, _renderMsAccum;
    private ulong _lastFrameId;
    private int _framesInWindow;

    public bool IsAudioMuted => _audioPlayer.IsMuted;
    public string? AudioError => _audioPlayer.LastError;

    public WindowsRemoteMediaClient(
        Action<byte, string> onStateChange,
        Action<LoopbackTelemetry> onTelemetry,
        Action<string>? onControlJson = null,
        Action<string>? onAudioError = null)
    {
        _onStateChange = onStateChange;
        _onTelemetry = onTelemetry;
        _onControlJson = onControlJson;
        _audioPlayer = new WasapiAudioPlayer(onAudioError);
    }

    public bool StartAndConnect(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialW, uint initialH, float scaleX, float scaleY,
        string endpointAddr, string spkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps)
    {
        Disconnect();

        var surface = new D3D11VideoSurface();
        surface.InitializeForSwapChainPanel(panel, initialW, initialH, scaleX, scaleY, bindPrimaryOutput: false, videoSupport: true);
        lock (_renderLock) _surface = surface;

        byte codecsMask = KfrStreamNative.WinCodecProbeDecoder(2) == 1 ? (byte)0x03 : (byte)0x01;
        _frameCbKeepAlive = OnNativeFrame;
        _stateCbKeepAlive = OnNativeState;
        _controlCbKeepAlive = OnNativeControl;
        _audioCbKeepAlive = OnNativeAudio;

        IntPtr h = KfrStreamNative.MediaClientConnect(
            endpointAddr, spkiPinHex, sessionId, prefW, prefH, prefFps, bitrateKbps, codecsMask, 1,
            Marshal.GetFunctionPointerForDelegate(_frameCbKeepAlive),
            Marshal.GetFunctionPointerForDelegate(_stateCbKeepAlive), IntPtr.Zero);

        if (h == IntPtr.Zero)
        {
            _onStateChange(4, "无法发起加密媒体连接（地址或指纹无效）。");
            Disconnect();
            return false;
        }

        _audioPlayer.Start();
        KfrStreamNative.MediaClientSetControlCallback(h, Marshal.GetFunctionPointerForDelegate(_controlCbKeepAlive), IntPtr.Zero);
        KfrStreamNative.MediaClientSetAudioCallback(h, Marshal.GetFunctionPointerForDelegate(_audioCbKeepAlive), IntPtr.Zero);

        lock (_handleLock) _clientHandle = h;
        return true;
    }

    public void RequestResize(uint pxW, uint pxH, float scaleX, float scaleY)
    {
        lock (_renderLock) _surface?.RequestResize(pxW, pxH, scaleX, scaleY);
    }

    public void SetAudioMuted(bool muted) => _audioPlayer.SetMuted(muted);

    public void SendMouseAbs(double normX, double normY) =>
        SendInput(0x01, (int)Math.Clamp(Math.Round(normX * 65535.0), 0, 65535), (int)Math.Clamp(Math.Round(normY * 65535.0), 0, 65535), 0, 0);
    public void SendMouseButton(int button, bool pressed) => SendInput(0x03, button, pressed ? 1 : 0, 0, 0);
    public void SendMouseWheel(int dx, int dy) => SendInput(0x04, dx, dy, 0, 0);
    public void SendKey(ushort scancode, bool pressed, byte modifiers) => SendInput(0x05, scancode, pressed ? 1 : 0, modifiers, 0);

    public bool SendControlJson(string json)
    {
        IntPtr h; lock (_handleLock) h = _clientHandle;
        return h != IntPtr.Zero && KfrStreamNative.MediaClientSendControlJson(h, json) == 0;
    }

    public bool SendClipboardText(ulong seq, string text) =>
        SendControlJson(JsonSerializer.Serialize(new { type = "clipboard_text", seq, text }));

    public bool SendAudioConfig(bool enabled) =>
        SendControlJson(JsonSerializer.Serialize(new { type = "audio_config", enabled }));

    public bool SendPrivacyMode(bool enabled) =>
        SendControlJson(JsonSerializer.Serialize(new { type = "privacy_mode", enabled }));

    public bool SendReconfigureStream(uint width, uint height, ushort fps, uint bitrateKbps, uint? displayIndex)
    {
        string json = displayIndex.HasValue
            ? JsonSerializer.Serialize(new { type = "reconfigure_stream", width, height, fps, bitrate_kbps = bitrateKbps, display_index = displayIndex.Value })
            : JsonSerializer.Serialize(new { type = "reconfigure_stream", width, height, fps, bitrate_kbps = bitrateKbps });
        return SendControlJson(json);
    }

    public void RequestKeyframeThrottled(string reason)
    {
        double now = _statsSw.Elapsed.TotalSeconds;
        if (now - _lastPliSec < 0.5) return;
        _lastPliSec = now;
        SendControlJson(JsonSerializer.Serialize(new { type = "request_keyframe", reason }));
    }

    private void SendInput(byte type, int a, int b, int c, int d)
    {
        IntPtr h; lock (_handleLock) h = _clientHandle;
        if (h != IntPtr.Zero) KfrStreamNative.MediaClientSendInput(h, type, a, b, c, d);
    }

    public void Disconnect()
    {
        IntPtr h;
        lock (_handleLock) { h = _clientHandle; _clientHandle = IntPtr.Zero; }
        if (h != IntPtr.Zero)
        {
            KfrStreamNative.MediaClientSetAudioCallback(h, IntPtr.Zero, IntPtr.Zero);
            KfrStreamNative.MediaClientSetControlCallback(h, IntPtr.Zero, IntPtr.Zero);
            KfrStreamNative.MediaClientDisconnect(h);
        }

        _audioPlayer.Stop();
        lock (_renderLock)
        {
            if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
            if (_decodedSrv != IntPtr.Zero) { Marshal.Release(_decodedSrv); _decodedSrv = IntPtr.Zero; }
            if (_decodedTex != IntPtr.Zero) { Marshal.Release(_decodedTex); _decodedTex = IntPtr.Zero; }
            _surface?.Dispose();
            _surface = null;
        }
        _frameCbKeepAlive = null; _stateCbKeepAlive = null;
        _controlCbKeepAlive = null; _audioCbKeepAlive = null;
    }

    public void Dispose() { Disconnect(); _audioPlayer.Dispose(); }

    private void OnNativeState(IntPtr ctx, byte state, IntPtr detailUtf8) =>
        _onStateChange(state, detailUtf8 != IntPtr.Zero ? (Marshal.PtrToStringUTF8(detailUtf8) ?? "") : "");

    private void OnNativeControl(IntPtr ctx, IntPtr jsonUtf8)
    {
        if (jsonUtf8 == IntPtr.Zero || _onControlJson is null) return;
        string? json = Marshal.PtrToStringUTF8(jsonUtf8);
        if (!string.IsNullOrWhiteSpace(json)) _onControlJson(json);
    }

    private void OnNativeAudio(IntPtr ctx, uint seq, ulong ptsUs, IntPtr pcm16Ptr, uint sampleCount)
    {
        if (pcm16Ptr != IntPtr.Zero && sampleCount > 0)
            _audioPlayer.EnqueuePcm16((short*)pcm16Ptr, (int)sampleCount);
    }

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
                _activeCodec = codec; _decW = w; _decH = h;
                _gpuLabel = codec == 2 ? "D3D11VA HEVC" : "D3D11VA H.264";
                (_decodedTex, _decodedSrv) = _surface.CreateBgraTextureWithSrv(w, h, renderTarget: true);
            }
            if (_decodedTex == IntPtr.Zero || _decodedSrv == IntPtr.Zero) return;

            bool isIdr = (flags & 0x01) != 0;
            if (_lastFrameId > 0 && frameId > _lastFrameId + 1 && !isIdr) RequestKeyframeThrottled("frame_gap");
            if (frameId > _lastFrameId) _lastFrameId = frameId;

            int decRc = KfrStreamNative.WinDecDecode(_decoder, (byte*)payload, payloadLen, ptsUs, _decodedTex, out uint outW, out uint outH);
            if (decRc < 0) { RequestKeyframeThrottled("win_dec_err"); return; }
            if (decRc == 1)
            {
                _surface.WaitFrameLatency(32);
                _surface.PresentSrv(_decodedSrv, outW > 0 ? outW : _decW, outH > 0 ? outH : _decH, vsync: true);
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
}
