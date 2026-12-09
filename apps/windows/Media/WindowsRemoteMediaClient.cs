// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Remote Media Client (`kfr_core_media_client_*` + shared `D3D11VideoSurface` + D3D11VA hardware decode).

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Threading.Channels;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

public sealed class TimingPercentileDto
{
    [JsonPropertyName("p50")] public ulong P50 { get; set; }
    [JsonPropertyName("p90")] public ulong P90 { get; set; }
    [JsonPropertyName("p99")] public ulong P99 { get; set; }
}

public sealed class MediaTimingSnapshotDto
{
    [JsonPropertyName("samples")] public int Samples { get; set; }
    [JsonPropertyName("accepted")] public uint Accepted { get; set; }
    [JsonPropertyName("dropped")] public uint Dropped { get; set; }
    [JsonPropertyName("capture")] public TimingPercentileDto Capture { get; set; } = new();
    [JsonPropertyName("encode")] public TimingPercentileDto Encode { get; set; } = new();
    [JsonPropertyName("packetize")] public TimingPercentileDto Packetize { get; set; } = new();
    [JsonPropertyName("pacer")] public TimingPercentileDto Pacer { get; set; } = new();
    [JsonPropertyName("recv_to_assembly")] public TimingPercentileDto RecvToAssembly { get; set; } = new();
    [JsonPropertyName("decode")] public TimingPercentileDto Decode { get; set; } = new();
    [JsonPropertyName("render")] public TimingPercentileDto Render { get; set; } = new();
    [JsonPropertyName("last_jank")] public string LastJank { get; set; } = "Transport";

    public static string FormatUsAsMs(ulong us) => (us / 1000.0).ToString("F2");
}

/// <summary>
/// Remote media client using shared `D3D11VideoSurface` + D3D11VA hardware decode + QUIC E2EE datagram input.
/// </summary>
public sealed unsafe class WindowsRemoteMediaClient : IDisposable, KenFutRemote.WinUI.Views.IStreamInputSink
{
    private const int DecodeQueueCapacity = 3;
    private sealed record EncodedFrame(ulong Id, ulong PtsUs, byte Codec, byte Flags, ushort Width, ushort Height, byte[] Payload)
    {
        public bool IsKeyframe => (Flags & 0x01) != 0;
    }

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
    private D3D11VideoSurface? _directFlipSurface;
    private D3D11VideoSurface? _decoderSurface;
    private Channel<EncodedFrame>? _decodeQueue;
    private Thread? _decodeThread;
    private IntPtr _decoder, _decodedTex, _decodedSrv;
    private byte _activeCodec;
    private uint _decW, _decH;
    private string _gpuLabel = "D3D11VA";

    private readonly Stopwatch _statsSw = Stopwatch.StartNew();
    private double _lastStatsSec;
    private double _lastPliSec;
    private ulong _lastFrameId;
    private bool _needsKeyframe;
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
        D3D11VideoSurface surface,
        string endpointAddr, string spkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps, ushort staticFps,
        bool enableE2ee = false)
    {
        return StartAndConnectCore(
            surface,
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
        D3D11VideoSurface surface,
        string relayAddr, string ticketIdHex, string relaySpkiPinHex, string sessionId,
        uint prefW, uint prefH, ushort prefFps, uint bitrateKbps)
    {
        return StartAndConnectCore(
            surface,
            codecsMask => KfrStreamNative.MediaClientConnectRelay(
                relayAddr, ticketIdHex, relaySpkiPinHex, sessionId,
                prefW, prefH, prefFps, bitrateKbps, codecsMask, enableE2ee: 1,
                Marshal.GetFunctionPointerForDelegate(_frameCbKeepAlive!),
                Marshal.GetFunctionPointerForDelegate(_stateCbKeepAlive!), IntPtr.Zero),
            failDetail: "relay_attach_failed");
    }

    private bool StartAndConnectCore(
        D3D11VideoSurface surface,
        Func<byte, IntPtr> dialHandle,
        string failDetail)
    {
        Disconnect();

        lock (_renderLock) _surface = surface;
        EncodedFrame? droppedKeyframe = null;
        var queue = Channel.CreateBounded<EncodedFrame>(new BoundedChannelOptions(DecodeQueueCapacity)
        {
            SingleReader = true,
            FullMode = BoundedChannelFullMode.DropOldest,
            AllowSynchronousContinuations = false,
        }, dropped =>
        {
            // 队列满时额外保留最近被挤出的关键帧，画面可以尽快恢复。
            if (dropped.IsKeyframe) Interlocked.Exchange(ref droppedKeyframe, dropped);
        });
        _decodeQueue = queue;

        // 按本机 D3D11VA 硬件解码器实际具备的能力申报：H.264 恒定可用，HEVC / AV1 需探测到解码器。
        byte codecsMask = KfrStreamNative.CodecMaskH264;
        if (KfrStreamNative.WinCodecProbeDecoder(2) == 1) codecsMask |= KfrStreamNative.CodecMaskHevc;
        if (KfrStreamNative.WinCodecProbeDecoder(3) == 1) codecsMask |= KfrStreamNative.CodecMaskAv1;
        var playback = new WasapiAudioPlayback(message => Trace.TraceError(message));
        _frameCbKeepAlive = (ctx, frameId, ptsUs, codec, flags, width, height, payload, payloadLen) =>
        {
            if (!ReferenceEquals(Volatile.Read(ref _decodeQueue), queue) ||
                payload == IntPtr.Zero || payloadLen == 0 || payloadLen > int.MaxValue) return;
            // FFI 负载只在回调期间有效，解码线程只读取自己的副本。
            byte[] bytes = GC.AllocateUninitializedArray<byte>((int)payloadLen);
            Marshal.Copy(payload, bytes, 0, bytes.Length);
            queue.Writer.TryWrite(new EncodedFrame(frameId, ptsUs, codec, flags, width, height, bytes));
        };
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
        _lastFrameId = 0;
        _needsKeyframe = true;
        _lastPliSec = double.NegativeInfinity;
        _lastStatsSec = _statsSw.Elapsed.TotalSeconds;
        _framesInWindow = 0;
        _renderMsAccum = 0;
        _decodeThread = new Thread(() => RunDecodeQueue(queue, () => Interlocked.Exchange(ref droppedKeyframe, null)))
        {
            IsBackground = true,
            Name = "KenFutRemote.VideoDecode",
        };
        _decodeThread.SetApartmentState(ApartmentState.MTA);
        _decodeThread.Start();
        return true;
    }

    public MediaTimingSnapshotDto? GetTimingSnapshot()
    {
        IntPtr ptr;
        lock (_handleLock)
            ptr = _clientHandle == IntPtr.Zero ? IntPtr.Zero : KfrStreamNative.MediaClientTimingJson(_clientHandle);
        if (ptr == IntPtr.Zero) return null;
        try
        {
            string? json = Marshal.PtrToStringUTF8(ptr);
            return string.IsNullOrWhiteSpace(json) ? null : JsonSerializer.Deserialize<MediaTimingSnapshotDto>(json);
        }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public string? GetRouteTag()
    {
        IntPtr ptr;
        lock (_handleLock)
            ptr = _clientHandle == IntPtr.Zero ? IntPtr.Zero : KfrStreamNative.MediaClientRouteTag(_clientHandle);
        if (ptr == IntPtr.Zero) return null;
        try { return Marshal.PtrToStringUTF8(ptr); }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    internal ushort GrantedPermissions()
    {
        lock (_handleLock)
            return _clientHandle == IntPtr.Zero ? (ushort)0 : KfrStreamNative.MediaClientGrantedPermissions(_clientHandle);
    }

    public void RequestResize(uint pxW, uint pxH, float scaleX, float scaleY)
    {
        Volatile.Read(ref _surface)?.RequestResize(pxW, pxH, scaleX, scaleY);
    }

    internal bool AttachDirectFlipSurface(D3D11VideoSurface surface)
    {
        lock (_renderLock)
        {
            if (_surface is null || Volatile.Read(ref _decodeQueue) is null) return false;
            _directFlipSurface = surface;
            return true;
        }
    }

    internal void DetachDirectFlipSurface(D3D11VideoSurface surface)
    {
        lock (_renderLock)
        {
            if (!ReferenceEquals(_directFlipSurface, surface)) return;
            _directFlipSurface = null;
        }
    }

    public void SendMouseAbs(double normX, double normY) =>
        SendInput(0x01, (int)Math.Clamp(Math.Round(normX * 65535.0), 0, 65535), (int)Math.Clamp(Math.Round(normY * 65535.0), 0, 65535), 0, 0);
    public void SendMouseButton(int button, bool pressed) => SendInput(0x03, button, pressed ? 1 : 0, 0, 0);
    public void SendMouseWheel(int dx, int dy) => SendInput(0x04, dx, dy, 0, 0);
    public void SendKey(ushort scancode, bool pressed, byte modifiers) => SendInput(0x05, scancode, pressed ? 1 : 0, modifiers, 0);

    private void SendInput(byte type, int a, int b, int c, int d)
    {
        lock (_handleLock)
            if (_clientHandle != IntPtr.Zero) KfrStreamNative.MediaClientSendInput(_clientHandle, type, a, b, c, d);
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
        var queue = Interlocked.Exchange(ref _decodeQueue, null);
        queue?.Writer.TryComplete();
        playback?.RequestStop();
        try
        {
            if (h != IntPtr.Zero)
            {
                try
                {
                    if (controlCallback is not null)
                    {
                        int rc = KfrStreamNative.MediaClientSetControlCallback(h, IntPtr.Zero, IntPtr.Zero);
                        if (rc != 0) Trace.TraceError($"注销远端控制通道回调失败（返回码 {rc}）");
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
            _decodeThread?.Join();
            _decodeThread = null;
        }

        lock (_renderLock)
        {
            _directFlipSurface = null;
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

    private void RunDecodeQueue(Channel<EncodedFrame> queue, Func<EncodedFrame?> takeDroppedKeyframe)
    {
        try
        {
            while (queue.Reader.WaitToReadAsync().AsTask().GetAwaiter().GetResult() &&
                   ReferenceEquals(Volatile.Read(ref _decodeQueue), queue))
            {
                if (!queue.Reader.TryRead(out var frame)) continue;
                if (!frame.IsKeyframe && takeDroppedKeyframe() is { } keyframe && keyframe.Id > _lastFrameId)
                    DecodeAndPresent(keyframe);
                DecodeAndPresent(frame);
            }
        }
        catch (Exception ex)
        {
            Interlocked.CompareExchange(ref _decodeQueue, null, queue);
            queue.Writer.TryComplete();
            _onStateChange(4, $"远端视频解码失败：{ex.Message}");
        }
        finally
        {
            lock (_renderLock) ResetDecoder();
        }
    }

    private void DecodeAndPresent(EncodedFrame frame)
    {
        var (frameId, ptsUs, codec, _, width, height, payload) = frame;
        bool isIdr = frame.IsKeyframe;
        lock (_renderLock)
        {
            var surface = _directFlipSurface ?? _surface;
            if (surface is null || surface.Device == IntPtr.Zero) return;
            long t0 = Stopwatch.GetTimestamp();
            uint w = Math.Max(64u, (uint)width);
            uint h = Math.Max(64u, (uint)height);
            bool formatChanged = _activeCodec != codec || _decW != w || _decH != h;
            bool surfaceChanged = !ReferenceEquals(_decoderSurface, surface);
            if (_lastFrameId != 0 && frameId <= _lastFrameId && !(formatChanged && isIdr)) return;
            if (_lastFrameId != 0 && frameId != _lastFrameId + 1) _needsKeyframe = true;
            _lastFrameId = frameId;
            if ((_needsKeyframe || formatChanged || surfaceChanged) && !isIdr)
            {
                RequestKeyframeThrottled("frame_gap");
                return;
            }
            surface.ApplyPendingResize();
            if (_decoder == IntPtr.Zero || formatChanged || surfaceChanged)
            {
                ResetDecoder();

                _decoder = KfrStreamNative.WinDecCreate(surface.Device, codec, w, h);
                if (_decoder == IntPtr.Zero) throw new InvalidOperationException("无法创建 D3D11VA 解码器。");
                _decoderSurface = surface;
                _activeCodec = codec;
                _decW = w; _decH = h;
                _gpuLabel = codec switch { 2 => "D3D11VA HEVC", 3 => "D3D11VA AV1", _ => "D3D11VA H.264" };
                (_decodedTex, _decodedSrv) = surface.CreateBgraTextureWithSrv(w, h, renderTarget: true);
            }
            if (_decodedTex == IntPtr.Zero || _decodedSrv == IntPtr.Zero)
                throw new InvalidOperationException("无法创建 D3D11 视频纹理。");

            ulong decodeStartUs = KfrStreamNative.MediaTimingNowUs();
            int decRc;
            uint outW, outH;
            fixed (byte* bytes = payload)
                decRc = KfrStreamNative.WinDecDecode(_decoder, bytes, (uint)payload.Length, ptsUs, _decodedTex, out outW, out outH);
            ulong decodeDoneUs = KfrStreamNative.MediaTimingNowUs();
            _needsKeyframe = decRc < 0;
            if (_needsKeyframe) { RequestKeyframeThrottled("win_dec_err"); return; }
            if (decRc == 1)
            {
                surface.WaitFrameLatency(32);
                int presentRc = surface.PresentSrv(_decodedSrv, outW > 0 ? outW : _decW, outH > 0 ? outH : _decH, vsync: !surface.AllowTearing);
                if (presentRc < 0) throw new InvalidOperationException($"D3D11 显示失败（0x{presentRc:X8}）。");
                ulong presentDoneUs = KfrStreamNative.MediaTimingNowUs();
                lock (_handleLock)
                {
                    if (_clientHandle != IntPtr.Zero && decodeStartUs > 0 && decodeDoneUs >= decodeStartUs && presentDoneUs >= decodeDoneUs)
                        KfrStreamNative.MediaClientReportPresent(_clientHandle, frameId, decodeStartUs, decodeDoneUs, presentDoneUs);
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
                        _gpuLabel, surface.IsHwndMode ? "DirectFlip HWND" : "DXGI FLIP_DISCARD", "D3D11"));
                }
            }
        }
    }

    private void ResetDecoder()
    {
        if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
        if (_decodedSrv != IntPtr.Zero) { Marshal.Release(_decodedSrv); _decodedSrv = IntPtr.Zero; }
        if (_decodedTex != IntPtr.Zero) { Marshal.Release(_decodedTex); _decodedTex = IntPtr.Zero; }
        _decoderSurface = null;
        _needsKeyframe = true;
    }

    private void RequestKeyframeThrottled(string reason)
    {
        double now = _statsSw.Elapsed.TotalSeconds;
        if (now - _lastPliSec < 0.5) return;
        _lastPliSec = now;
        int rc = SendControlJson($"{{\"type\":\"request_keyframe\",\"reason\":\"{reason}\"}}");
        if (rc != 0 && Volatile.Read(ref _decodeQueue) is not null)
            Trace.TraceWarning($"请求视频关键帧失败（返回码 {rc}）。");
    }

    public int SendControlJson(string json)
    {
        lock (_handleLock)
            return _clientHandle == IntPtr.Zero ? -1 : KfrStreamNative.MediaClientSendControlJson(_clientHandle, json);
    }
}
