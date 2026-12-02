// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Unified in-process Host (`kfr_core_host_*`, single process & single TLS cert for :52888 + :52889)
// and Remote Media Client (`kfr_media_client_*` + shared `D3D11VideoSurface` + D3D11VA hardware decode).

using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

/// <summary>
/// Single-process unified Host: runs BOTH `:52888` auth/pairing (including Ed25519 zero-code unattended)
/// AND `:52889` E2EE QUIC media inside `kfr_core.dll` using ONE identity cert, with zero-idle DXGI capture
/// + WMF hardware encode (Intel QSV / NVENC / AMF) + Win32 SendInput injection.
/// </summary>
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

    private readonly object _lock = new();
    private readonly Action<string>? _onLog;
    private IntPtr _hostHandle;
    private InputCallbackDelegate? _inputCbKeepAlive;
    private SessionCallbackDelegate? _sessionCbKeepAlive;
    private volatile bool _captureRunning;
    private volatile int _forceIdrFlag;
    private Thread? _captureThread;

    public bool IsRunning { get { lock (_lock) return _hostHandle != IntPtr.Zero; } }
    public string? LastError { get; private set; }

    public WindowsUnifiedHost(Action<string>? onLog = null) => _onLog = onLog;

    public bool Start(
        KfrUnifiedStoreClient store,
        string displayName,
        string tempPasscode,
        uint nativeW,
        uint nativeH,
        ushort maxFps = 144,
        string authBind = "0.0.0.0:52888",
        string mediaBind = "0.0.0.0:52889")
    {
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero) return true;
            if (!store.IsOpen) { LastError = "统一状态库未初始化"; return false; }

            _inputCbKeepAlive = OnNativeInput;
            _sessionCbKeepAlive = OnNativeSession;

            IntPtr errPtr = IntPtr.Zero;
            IntPtr h = KfrStreamNative.CoreHostStart(
                store.RawHandle,
                authBind,
                mediaBind,
                displayName,
                (byte)DevicePlatform.Windows,
                tempPasscode,
                Math.Max(640u, nativeW),
                Math.Max(360u, nativeH),
                Math.Clamp(maxFps, (ushort)30, (ushort)240),
                0x03, // HEVC + H.264
                Marshal.GetFunctionPointerForDelegate(_inputCbKeepAlive),
                Marshal.GetFunctionPointerForDelegate(_sessionCbKeepAlive),
                IntPtr.Zero,
                out errPtr);

            if (errPtr != IntPtr.Zero)
            {
                LastError = Marshal.PtrToStringUTF8(errPtr);
                KfrStreamNative.StringFree(errPtr);
            }
            if (h == IntPtr.Zero)
            {
                _inputCbKeepAlive = null;
                _sessionCbKeepAlive = null;
                return false;
            }

            _hostHandle = h;
            LastError = null;
        }
        _onLog?.Invoke($"统一主机服务已就绪 ({authBind} + {mediaBind}，单证书零分裂)");
        return true;
    }

    public bool UpdateAssistConfig(bool allowAssist, bool allowUnattended, byte policyCode, string? tempCode, string? customCode)
    {
        IntPtr h;
        lock (_lock) h = _hostHandle;
        if (h == IntPtr.Zero) return false;
        return KfrStreamNative.CoreHostSetAssistConfig(
            h, allowAssist ? (byte)1 : (byte)0, allowUnattended ? (byte)1 : (byte)0,
            policyCode, tempCode, customCode) == 0;
    }

    public void Stop()
    {
        StopCaptureThread();
        IntPtr h;
        lock (_lock) { h = _hostHandle; _hostHandle = IntPtr.Zero; }
        if (h != IntPtr.Zero) KfrStreamNative.CoreHostStop(h);
        lock (_lock) { _inputCbKeepAlive = null; _sessionCbKeepAlive = null; }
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
            _onLog?.Invoke($"远端设备已接入 ({w}×{h} @ {fps} FPS, {bitrateKbps / 1000} Mbps)");
            StartCaptureThread(codec, w, h, fps, bitrateKbps);
        }
        else if (state == 2)
        {
            _onLog?.Invoke("远端设备已断开，停止采集与硬件编码");
            StopCaptureThread();
        }
        else if (state == 3)
        {
            Interlocked.Exchange(ref _forceIdrFlag, 1);
        }
    }

    private void StartCaptureThread(byte codec, uint targetW, uint targetH, ushort fps, uint bitrateKbps)
    {
        StopCaptureThread();
        _captureRunning = true;
        Interlocked.Exchange(ref _forceIdrFlag, 1);
        _captureThread = new Thread(() => CaptureAndEncodeLoop(codec, targetW, targetH, fps, bitrateKbps))
        {
            IsBackground = true, Name = "KenFutRemote.HostEncoder", Priority = ThreadPriority.Highest,
        };
        _captureThread.Start();
    }

    private void StopCaptureThread()
    {
        _captureRunning = false;
        var t = _captureThread;
        _captureThread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(1500);
    }

    private unsafe void CaptureAndEncodeLoop(byte codec, uint reqW, uint reqH, ushort fps, uint bitrateKbps)
    {
        IntPtr factory2 = IntPtr.Zero, adapter = IntPtr.Zero, output1 = IntPtr.Zero;
        IntPtr device = IntPtr.Zero, context = IntPtr.Zero, dupl = IntPtr.Zero, enc = IntPtr.Zero;
        try
        {
            if (!D3D11VideoSurface.TryFindPrimaryHardwareOutput(out factory2, out adapter, out output1, out _, out int deskW, out int deskH))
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
            if (enc == IntPtr.Zero && codec == 2)
            {
                codec = 1;
                enc = KfrStreamNative.WinEncCreate(device, codec, encW, encH, fps, bitrateKbps);
            }
            if (enc == IntPtr.Zero) return;

            var outVtbl = *(IntPtr**)output1;
            var dupOutput = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)outVtbl[22];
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
                    var acquire = (delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8];
                    var releaseFrame = (delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14];
                    uint waitMs = (uint)Math.Clamp(1000 / Math.Max(30, (int)fps), 2, 16);
                    DXGI_OUTDUPL_FRAME_INFO info = default;
                    IntPtr res = IntPtr.Zero;
                    int hr = acquire(dupl, waitMs, &info, &res);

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
                                    IntPtr hostH;
                                    lock (_lock) hostH = _hostHandle;
                                    if (hostH != IntPtr.Zero)
                                    {
                                        KfrStreamNative.CoreHostSendFrame(hostH, frameId, ptsUs, codec, isIdr != 0 ? (byte)0x01 : (byte)0x00, (ushort)encW, (ushort)encH, pOut, outLen);
                                    }
                                }
                            }
                            finally { Marshal.Release(srcTex); }
                        }
                    }
                    finally { Marshal.Release(res); releaseFrame(dupl); }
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

/// <summary>
/// Remote media client using shared `D3D11VideoSurface` + D3D11VA hardware decode + QUIC E2EE datagram input.
/// </summary>
public sealed unsafe class WindowsRemoteMediaClient : IDisposable
{
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void FrameCallbackDelegate(IntPtr ctx, ulong frameId, ulong ptsUs, byte codec, byte flags, ushort width, ushort height, IntPtr payload, uint payloadLen);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void StateCallbackDelegate(IntPtr ctx, byte state, IntPtr detailUtf8);

    private readonly object _renderLock = new();
    private readonly object _handleLock = new();
    private readonly Action<byte, string> _onStateChange;
    private readonly Action<LoopbackTelemetry> _onTelemetry;

    private IntPtr _clientHandle;
    private FrameCallbackDelegate? _frameCbKeepAlive;
    private StateCallbackDelegate? _stateCbKeepAlive;

    private D3D11VideoSurface? _surface;
    private IntPtr _decoder, _decodedTex, _decodedSrv;
    private byte _activeCodec;
    private uint _decW, _decH;
    private string _gpuLabel = "D3D11VA";

    private readonly Stopwatch _statsSw = Stopwatch.StartNew();
    private double _lastStatsSec;
    private int _framesInWindow;
    private double _renderMsAccum;

    public WindowsRemoteMediaClient(Action<byte, string> onStateChange, Action<LoopbackTelemetry> onTelemetry)
    {
        _onStateChange = onStateChange;
        _onTelemetry = onTelemetry;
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
        lock (_handleLock) _clientHandle = h;
        return true;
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
        lock (_handleLock) { h = _clientHandle; _clientHandle = IntPtr.Zero; }
        if (h != IntPtr.Zero) KfrStreamNative.MediaClientDisconnect(h);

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

            if (KfrStreamNative.WinDecDecode(_decoder, (byte*)payload, payloadLen, ptsUs, _decodedTex, out uint outW, out uint outH) == 1)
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
                        _gpuLabel, "QUIC :52889 E2EE", "Zero-Copy D3D11VA"));
                }
            }
        }
    }
}
