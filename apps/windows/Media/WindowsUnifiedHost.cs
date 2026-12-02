// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Single-port (`:52888`) unified Host: DXGI Desktop Duplication + native WMF QSV/NVENC/AMF encode,
// WASAPI Loopback 48kHz stereo 10ms audio streaming, bidirectional clipboard, cursor shape, and Win32 SendInput.

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

public sealed class WindowsUnifiedHost : IDisposable
{
    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_OUTDUPL_FRAME_INFO
    {
        public long LastPresentTime, LastMouseUpdateTime;
        public uint AccumulatedFrames;
        public int RectsCoalesced, ProtectedContentMaskedOut;
        public int PointerPosX, PointerPosY, PointerVisible;
        public uint TotalMetadataBufferSize, PointerShapeBufferSize;
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void InputCallbackDelegate(IntPtr ctx, byte packetType, int a, int b, int c, int d);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void SessionCallbackDelegate(IntPtr ctx, byte state, byte codec, uint w, uint h, ushort fps, uint bitrateKbps);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void ControlCallbackDelegate(IntPtr ctx, IntPtr jsonUtf8);

    private readonly object _lock = new();
    private readonly object _audioLock = new();
    private readonly Action<string>? _onLog;
    private readonly WindowsClipboardSync _clipboard = new();
    private IntPtr _hostHandle;
    private InputCallbackDelegate? _inputCbKeepAlive;
    private SessionCallbackDelegate? _sessionCbKeepAlive;
    private ControlCallbackDelegate? _controlCbKeepAlive;
    private volatile bool _captureRunning;
    private volatile bool _audioEnabled = true;
    private volatile int _forceIdrFlag;
    private Thread? _captureThread;
    private Thread? _peripheralsThread;
    private WasapiAudioLoopback? _audioLoopback;
    private byte _curCodec = 2;
    private uint _curW = 2560, _curH = 1440, _curBitrateKbps = 24_000, _curDisplayIndex;
    private ushort _curFps = 120;

    public bool IsRunning { get { lock (_lock) return _hostHandle != IntPtr.Zero; } }
    public string? LastError { get; private set; }

    public WindowsUnifiedHost(Action<string>? onLog = null) => _onLog = onLog;

    public bool Start(
        KfrUnifiedStoreClient store, string displayName, string tempPasscode,
        uint nativeW, uint nativeH, ushort maxFps = 144, string bindAddr = "0.0.0.0:52888")
    {
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero) return true;
            if (!store.IsOpen) { LastError = store.OpenError ?? "统一状态库未初始化"; return false; }

            _inputCbKeepAlive = OnNativeInput;
            _sessionCbKeepAlive = OnNativeSession;

            IntPtr h = KfrStreamNative.CoreHostStart(
                store.RawHandle, bindAddr, displayName, (byte)DevicePlatform.Windows, tempPasscode,
                Math.Max(640u, nativeW), Math.Max(360u, nativeH), Math.Clamp(maxFps, (ushort)30, (ushort)240), 0x03,
                Marshal.GetFunctionPointerForDelegate(_inputCbKeepAlive),
                Marshal.GetFunctionPointerForDelegate(_sessionCbKeepAlive),
                IntPtr.Zero, out IntPtr errPtr);

            if (errPtr != IntPtr.Zero) { LastError = Marshal.PtrToStringUTF8(errPtr); KfrStreamNative.StringFree(errPtr); }
            if (h == IntPtr.Zero) { _inputCbKeepAlive = null; _sessionCbKeepAlive = null; return false; }

            _hostHandle = h;
            _controlCbKeepAlive = OnNativeControl;
            KfrStreamNative.CoreHostSetControlCallback(h, Marshal.GetFunctionPointerForDelegate(_controlCbKeepAlive), IntPtr.Zero);
            LastError = null;
        }
        _onLog?.Invoke($"统一单端口主机已就绪 ({bindAddr})");
        return true;
    }

    public bool UpdateAssistConfig(bool allowAssist, bool allowUnattended, byte policyCode, string? tempCode, string? customCode)
    {
        IntPtr h; lock (_lock) h = _hostHandle;
        return h != IntPtr.Zero && KfrStreamNative.CoreHostSetAssistConfig(
            h, allowAssist ? (byte)1 : (byte)0, allowUnattended ? (byte)1 : (byte)0,
            policyCode, tempCode, customCode) == 0;
    }

    public void Stop()
    {
        StopCaptureAndAudio();
        IntPtr h;
        lock (_lock) { h = _hostHandle; _hostHandle = IntPtr.Zero; }
        if (h != IntPtr.Zero)
        {
            KfrStreamNative.CoreHostSetControlCallback(h, IntPtr.Zero, IntPtr.Zero);
            KfrStreamNative.CoreHostStop(h);
        }
        lock (_lock) { _inputCbKeepAlive = null; _sessionCbKeepAlive = null; _controlCbKeepAlive = null; }
    }

    public void Dispose() => Stop();

    private void OnNativeInput(IntPtr ctx, byte type, int a, int b, int c, int d)
    {
        switch (type)
        {
            case 0x01: WindowsInputInjector.InjectMouseAbs((ushort)Math.Clamp(a, 0, 65535), (ushort)Math.Clamp(b, 0, 65535)); break;
            case 0x02: WindowsInputInjector.InjectMouseRel((short)Math.Clamp(a, short.MinValue, short.MaxValue), (short)Math.Clamp(b, short.MinValue, short.MaxValue)); break;
            case 0x03: WindowsInputInjector.InjectMouseButton((byte)a, b != 0); break;
            case 0x04: WindowsInputInjector.InjectMouseWheel((short)Math.Clamp(a, short.MinValue, short.MaxValue), (short)Math.Clamp(b, short.MinValue, short.MaxValue)); break;
            case 0x05: WindowsInputInjector.InjectKey((ushort)a, b != 0, swapCtrlCmd: (c & 0x10) != 0); break;
        }
    }

    private void OnNativeSession(IntPtr ctx, byte state, byte codec, uint w, uint h, ushort fps, uint bitrateKbps)
    {
        if (state == 1)
        {
            _curCodec = codec; _curW = w; _curH = h; _curFps = fps; _curBitrateKbps = bitrateKbps; _audioEnabled = true;
            _onLog?.Invoke($"远端设备已接入 ({w}×{h} @ {fps} FPS, {bitrateKbps / 1000} Mbps)");
            StartCaptureAndAudio(codec, w, h, fps, bitrateKbps);
        }
        else if (state == 2)
        {
            _onLog?.Invoke("远端设备已断开，停止采集、音频与硬件编码");
            StopCaptureAndAudio();
        }
        else if (state == 3)
        {
            Interlocked.Exchange(ref _forceIdrFlag, 1);
        }
    }

    private void OnNativeControl(IntPtr ctx, IntPtr jsonUtf8)
    {
        if (jsonUtf8 == IntPtr.Zero) return;
        string? json = Marshal.PtrToStringUTF8(jsonUtf8);
        if (string.IsNullOrWhiteSpace(json)) return;
        try
        {
            using var doc = JsonDocument.Parse(json);
            if (!doc.RootElement.TryGetProperty("type", out var tp)) return;
            switch (tp.GetString())
            {
                case "clipboard_text":
                    if (doc.RootElement.TryGetProperty("text", out var txt))
                        _clipboard.ApplyRemoteText(txt.GetString() ?? "");
                    break;
                case "audio_config":
                    if (doc.RootElement.TryGetProperty("enabled", out var en))
                    {
                        _audioEnabled = en.GetBoolean();
                        ThreadPool.QueueUserWorkItem(_ => ReconcileAudioCaptureState());
                    }
                    break;
                case "reconfigure_stream":
                    uint w = doc.RootElement.TryGetProperty("width", out var wp) && wp.GetUInt32() >= 640 ? wp.GetUInt32() : _curW;
                    uint h = doc.RootElement.TryGetProperty("height", out var hp) && hp.GetUInt32() >= 360 ? hp.GetUInt32() : _curH;
                    ushort fps = doc.RootElement.TryGetProperty("fps", out var fp) ? (ushort)Math.Clamp((int)fp.GetUInt16(), 30, 240) : _curFps;
                    uint br = doc.RootElement.TryGetProperty("bitrate_kbps", out var bp) ? Math.Clamp(bp.GetUInt32(), 2000u, 500_000u) : _curBitrateKbps;
                    if (doc.RootElement.TryGetProperty("display_index", out var dp) && dp.ValueKind == JsonValueKind.Number)
                        _curDisplayIndex = dp.GetUInt32();
                    _curW = w; _curH = h; _curFps = fps; _curBitrateKbps = br;
                    _onLog?.Invoke($"远端动态调整流参数：{w}×{h} @ {fps} FPS, {br / 1000} Mbps (屏 #{_curDisplayIndex})");
                    ThreadPool.QueueUserWorkItem(_ => StartCaptureAndAudio(_curCodec, _curW, _curH, _curFps, _curBitrateKbps));
                    break;
            }
        }
        catch { }
    }

    private void StartCaptureAndAudio(byte codec, uint targetW, uint targetH, ushort fps, uint bitrateKbps)
    {
        StopCaptureAndAudio();
        _captureRunning = true;
        Interlocked.Exchange(ref _forceIdrFlag, 1);

        _captureThread = new Thread(() => CaptureAndEncodeLoop(codec, targetW, targetH, fps, bitrateKbps))
        {
            IsBackground = true, Name = "KenFutRemote.HostEncoder", Priority = ThreadPriority.Highest,
        };
        _captureThread.Start();

        _peripheralsThread = new Thread(PeripheralsLoop) { IsBackground = true, Name = "KenFutRemote.HostPeripherals" };
        _peripheralsThread.Start();

        if (_audioEnabled) StartAudioLoopback();
    }

    private void StopCaptureAndAudio()
    {
        _captureRunning = false;
        StopAudioLoopback();
        var t = _captureThread; _captureThread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(1500);
        var pt = _peripheralsThread; _peripheralsThread = null;
        if (pt is not null && pt.IsAlive && pt != Thread.CurrentThread) pt.Join(500);
    }

    private void ReconcileAudioCaptureState()
    {
        // Serialize audio lifecycle transitions under _audioLock and reconcile against the latest flags
        // so rapid toggle bursts on ThreadPool can never finish out of order.
        lock (_audioLock)
        {
            bool shouldRun = _captureRunning && _audioEnabled;
            if (shouldRun)
            {
                if (_audioLoopback is null) StartAudioLoopbackLocked();
            }
            else
            {
                StopAudioLoopbackLocked();
            }
        }
    }

    private void StartAudioLoopback()
    {
        lock (_audioLock) StartAudioLoopbackLocked();
    }

    private unsafe void StartAudioLoopbackLocked()
    {
        StopAudioLoopbackLocked();
        var loop = new WasapiAudioLoopback((seq, ptsUs, pcm, sampleCount) =>
        {
            IntPtr h; lock (_lock) h = _hostHandle;
            if (h == IntPtr.Zero || !_audioEnabled) return;
            fixed (short* p = pcm)
                KfrStreamNative.CoreHostSendAudioPcm16(h, seq, ptsUs, p, (uint)sampleCount);
        }, _onLog);
        _audioLoopback = loop;
        loop.Start();
    }

    private void StopAudioLoopback()
    {
        lock (_audioLock) StopAudioLoopbackLocked();
    }

    private void StopAudioLoopbackLocked()
    {
        var a = _audioLoopback;
        _audioLoopback = null;
        a?.Dispose();
    }

    private void PeripheralsLoop()
    {
        var displays = WindowsHostPeripherals.EnumerateAttachedDisplays(_curFps);
        if (displays.Count == 0) displays.Add(new RemoteDisplayInfo(0, "主显示器", _curW, _curH, _curFps, true));
        SendHostControlJson(WindowsHostPeripherals.SerializeDisplayList(displays, Math.Min(_curDisplayIndex, (uint)(displays.Count - 1))));

        string lastShape = "";
        _clipboard.ResetBaseline();
        while (_captureRunning)
        {
            string? shape = WindowsHostPeripherals.DetectCursorShape();
            if (shape is not null && shape != lastShape)
            {
                lastShape = shape;
                SendHostControlJson($"{{\"type\":\"cursor_shape\",\"shape\":\"{shape}\"}}");
            }
            if (_clipboard.TryPollLocalChange(out ulong seq, out string text))
                SendHostControlJson(JsonSerializer.Serialize(new { type = "clipboard_text", seq, text }));
            Thread.Sleep(150);
        }
    }

    private void SendHostControlJson(string json)
    {
        IntPtr h; lock (_lock) h = _hostHandle;
        if (h != IntPtr.Zero) KfrStreamNative.CoreHostSendControlJson(h, json);
    }

    private unsafe void CaptureAndEncodeLoop(byte codec, uint reqW, uint reqH, ushort fps, uint bitrateKbps)
    {
        IntPtr factory2 = IntPtr.Zero, adapter = IntPtr.Zero, output1 = IntPtr.Zero;
        IntPtr device = IntPtr.Zero, context = IntPtr.Zero, dupl = IntPtr.Zero, enc = IntPtr.Zero;
        try
        {
            uint displayIdx = _curDisplayIndex;
            if (!D3D11VideoSurface.TryFindPrimaryHardwareOutput(out factory2, out adapter, out output1, out _, out int deskW, out int deskH, displayIdx) &&
                (displayIdx == 0 || !D3D11VideoSurface.TryFindPrimaryHardwareOutput(out factory2, out adapter, out output1, out _, out deskW, out deskH, 0)))
            {
                _onLog?.Invoke("推流失败：未找到活动硬件显示器输出");
                return;
            }
            uint* levels = stackalloc uint[] { 0xb100, 0xb000 };
            if (D3D11VideoSurface.D3D11CreateDevice(adapter, D3D11VideoSurface.D3D_DRIVER_TYPE_UNKNOWN, IntPtr.Zero,
                    D3D11VideoSurface.D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11VideoSurface.D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    levels, 2, D3D11VideoSurface.D3D11_SDK_VERSION, out device, out _, out context) < 0 || device == IntPtr.Zero)
                return;

            uint encW = Math.Min((uint)Math.Max(640, deskW), Math.Max(640u, reqW)) & ~1u;
            uint encH = Math.Min((uint)Math.Max(360, deskH), Math.Max(360u, reqH)) & ~1u;
            enc = KfrStreamNative.WinEncCreate(device, codec, encW, encH, fps, bitrateKbps);
            if (enc == IntPtr.Zero && codec == 2) { codec = 1; enc = KfrStreamNative.WinEncCreate(device, codec, encW, encH, fps, bitrateKbps); }
            if (enc == IntPtr.Zero) return;

            var dupOutput = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)(*(IntPtr**)output1)[22];
            byte[] outBuf = new byte[4 * 1024 * 1024];
            var sw = Stopwatch.StartNew();
            ulong frameId = 0;

            fixed (byte* pOut = outBuf)
            {
                while (_captureRunning)
                {
                    if (dupl == IntPtr.Zero)
                    {
                        IntPtr d = IntPtr.Zero;
                        if (dupOutput(output1, device, &d) < 0 || d == IntPtr.Zero) { Thread.Sleep(100); continue; }
                        dupl = d;
                    }
                    var dVtbl = *(IntPtr**)dupl;
                    uint waitMs = (uint)Math.Clamp(1000 / Math.Max(30, (int)fps), 2, 16);
                    DXGI_OUTDUPL_FRAME_INFO info = default;
                    IntPtr res = IntPtr.Zero;
                    int hr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8])(dupl, waitMs, &info, &res);

                    if (hr == DXGI_ERROR_ACCESS_LOST) { Marshal.Release(dupl); dupl = IntPtr.Zero; Thread.Sleep(80); continue; }
                    if (hr == DXGI_ERROR_WAIT_TIMEOUT || hr < 0 || res == IntPtr.Zero) continue;

                    try
                    {
                        if (Marshal.QueryInterface(res, in D3D11VideoSurface.IID_ID3D11Texture2D, out IntPtr srcTex) == 0 && srcTex != IntPtr.Zero)
                        {
                            try
                            {
                                ulong ptsUs = (ulong)(sw.Elapsed.TotalMilliseconds * 1000.0);
                                byte forceIdr = (byte)Interlocked.Exchange(ref _forceIdrFlag, 0);
                                if (KfrStreamNative.WinEncEncodeTexture(enc, srcTex, ptsUs, forceIdr, pOut, (uint)outBuf.Length, out uint outLen, out byte isIdr) == 1 && outLen > 0)
                                {
                                    frameId++;
                                    IntPtr hostH; lock (_lock) hostH = _hostHandle;
                                    if (hostH != IntPtr.Zero)
                                    {
                                        int rc = KfrStreamNative.CoreHostSendFrame(hostH, frameId, ptsUs, codec, isIdr != 0 ? (byte)0x01 : (byte)0x00, (ushort)encW, (ushort)encH, pOut, outLen);
                                        if (rc == 1) Interlocked.Exchange(ref _forceIdrFlag, 1);
                                    }
                                }
                            }
                            finally { Marshal.Release(srcTex); }
                        }
                    }
                    finally { Marshal.Release(res); ((delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14])(dupl); }
                }
            }
        }
        catch (Exception ex) { _onLog?.Invoke($"推流异常：{ex.Message}"); }
        finally
        {
            if (enc != IntPtr.Zero) KfrStreamNative.WinEncDestroy(enc);
            if (dupl != IntPtr.Zero) Marshal.Release(dupl);
            if (context != IntPtr.Zero) Marshal.Release(context);
            if (device != IntPtr.Zero) Marshal.Release(device);
            if (output1 != IntPtr.Zero) Marshal.Release(output1);
            if (adapter != IntPtr.Zero) Marshal.Release(adapter);
            if (factory2 != IntPtr.Zero) Marshal.Release(factory2);
        }
    }
}
