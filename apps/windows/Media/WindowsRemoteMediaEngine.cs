// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Unified in-process Host (`kfr_core_host_*`, single process & single TLS cert for :52888 + :52889)
// and Remote Media Client (`kfr_media_client_*` + shared `D3D11VideoSurface` + D3D11VA hardware decode).

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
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

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void ControlCallbackDelegate(IntPtr ctx, IntPtr jsonUtf8);

    [StructLayout(LayoutKind.Sequential)]
    private struct CURSORINFO
    {
        public uint cbSize;
        public uint flags;
        public IntPtr hCursor;
        public int ptX;
        public int ptY;
    }

    private const uint CF_UNICODETEXT = 13;
    private const uint GMEM_MOVEABLE = 0x0002;
    private const uint CURSOR_SHOWING = 0x00000001;

    [DllImport("user32.dll")] private static extern bool GetCursorInfo(ref CURSORINFO pci);
    [DllImport("user32.dll")] private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr lpCursorName);
    [DllImport("user32.dll")] private static extern bool OpenClipboard(IntPtr hWndNewOwner);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll")] private static extern bool EmptyClipboard();
    [DllImport("user32.dll")] private static extern IntPtr GetClipboardData(uint uFormat);
    [DllImport("user32.dll")] private static extern IntPtr SetClipboardData(uint uFormat, IntPtr hMem);
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint uFlags, nuint dwBytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr hMem);

    private readonly object _lock = new();
    private readonly Action<string>? _onLog;
    private IntPtr _hostHandle;
    private InputCallbackDelegate? _inputCbKeepAlive;
    private SessionCallbackDelegate? _sessionCbKeepAlive;
    private ControlCallbackDelegate? _controlCbKeepAlive;
    private volatile bool _captureRunning;
    private volatile int _forceIdrFlag;
    private Thread? _captureThread;
    private Thread? _peripheralsThread;
    private byte _curCodec = 2;
    private uint _curW = 2560, _curH = 1440, _curBitrateKbps = 24_000;
    private ushort _curFps = 120;
    private string _lastSyncedClipboard = "";
    private uint _lastClipboardSeq;
    private ulong _localClipMsgSeq;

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
        string bindAddr = "0.0.0.0:52888")
    {
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero) return true;
            if (!store.IsOpen) { LastError = store.OpenError ?? "统一状态库未初始化"; return false; }

            _inputCbKeepAlive = OnNativeInput;
            _sessionCbKeepAlive = OnNativeSession;

            IntPtr errPtr = IntPtr.Zero;
            IntPtr h = KfrStreamNative.CoreHostStart(
                store.RawHandle,
                bindAddr,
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
            _controlCbKeepAlive = OnNativeControl;
            KfrStreamNative.CoreHostSetControlCallback(h, Marshal.GetFunctionPointerForDelegate(_controlCbKeepAlive), IntPtr.Zero);
            LastError = null;
        }
        _onLog?.Invoke($"统一单端口主机已就绪 ({bindAddr}，单证书零分裂)");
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
            _curCodec = codec; _curW = w; _curH = h; _curFps = fps; _curBitrateKbps = bitrateKbps;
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

    private void OnNativeControl(IntPtr ctx, IntPtr jsonUtf8)
    {
        if (jsonUtf8 == IntPtr.Zero) return;
        string? json = Marshal.PtrToStringUTF8(jsonUtf8);
        if (string.IsNullOrWhiteSpace(json)) return;
        try
        {
            using var doc = JsonDocument.Parse(json);
            if (!doc.RootElement.TryGetProperty("type", out var typeProp)) return;
            string? type = typeProp.GetString();
            if (type == "clipboard_text" && doc.RootElement.TryGetProperty("text", out var txtProp))
            {
                string text = txtProp.GetString() ?? "";
                ApplyRemoteClipboardText(text);
            }
            else if (type == "reconfigure_stream")
            {
                uint w = doc.RootElement.TryGetProperty("width", out var wp) && wp.GetUInt32() >= 640 ? wp.GetUInt32() : _curW;
                uint h = doc.RootElement.TryGetProperty("height", out var hp) && hp.GetUInt32() >= 360 ? hp.GetUInt32() : _curH;
                ushort fps = doc.RootElement.TryGetProperty("fps", out var fp) ? (ushort)Math.Clamp((int)fp.GetUInt16(), 30, 240) : _curFps;
                uint br = doc.RootElement.TryGetProperty("bitrate_kbps", out var bp) ? Math.Clamp(bp.GetUInt32(), 2000u, 500_000u) : _curBitrateKbps;
                _curW = w; _curH = h; _curFps = fps; _curBitrateKbps = br;
                _onLog?.Invoke($"远端动态调整流参数：{w}×{h} @ {fps} FPS, {br / 1000} Mbps");
                ThreadPool.QueueUserWorkItem(_ => StartCaptureThread(_curCodec, _curW, _curH, _curFps, _curBitrateKbps));
            }
        }
        catch { /* ignore malformed control JSON */ }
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
        _peripheralsThread = new Thread(PeripheralsLoop)
        {
            IsBackground = true, Name = "KenFutRemote.HostPeripherals",
        };
        _peripheralsThread.Start();
    }

    private void StopCaptureThread()
    {
        _captureRunning = false;
        var t = _captureThread; _captureThread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join(1500);
        var pt = _peripheralsThread; _peripheralsThread = null;
        if (pt is not null && pt.IsAlive && pt != Thread.CurrentThread) pt.Join(500);
    }

    private void PeripheralsLoop()
    {
        SendHostControlJson($"{{\"type\":\"display_list\",\"active_index\":0,\"displays\":[{{\"index\":0,\"name\":\"主显示器\",\"width\":{_curW},\"height\":{_curH},\"refresh_hz\":{_curFps},\"is_primary\":true}}]}}");
        IntPtr hArrow = LoadCursorW(IntPtr.Zero, (IntPtr)32512);
        IntPtr hIBeam = LoadCursorW(IntPtr.Zero, (IntPtr)32513);
        IntPtr hWait = LoadCursorW(IntPtr.Zero, (IntPtr)32514);
        IntPtr hCross = LoadCursorW(IntPtr.Zero, (IntPtr)32515);
        IntPtr hSizeWE = LoadCursorW(IntPtr.Zero, (IntPtr)32644);
        IntPtr hSizeNS = LoadCursorW(IntPtr.Zero, (IntPtr)32645);
        IntPtr hNo = LoadCursorW(IntPtr.Zero, (IntPtr)32648);
        IntPtr hHand = LoadCursorW(IntPtr.Zero, (IntPtr)32649);
        string lastShape = "";
        _lastClipboardSeq = GetClipboardSequenceNumber();

        while (_captureRunning)
        {
            var ci = new CURSORINFO { cbSize = (uint)Marshal.SizeOf<CURSORINFO>() };
            if (GetCursorInfo(ref ci))
            {
                string shape = (ci.flags & CURSOR_SHOWING) == 0 ? "hidden"
                    : ci.hCursor == hIBeam ? "i_beam"
                    : ci.hCursor == hHand ? "pointing_hand"
                    : ci.hCursor == hSizeWE ? "resize_left_right"
                    : ci.hCursor == hSizeNS ? "resize_up_down"
                    : ci.hCursor == hCross ? "crosshair"
                    : ci.hCursor == hWait ? "wait"
                    : ci.hCursor == hNo ? "not_allowed"
                    : ci.hCursor == hArrow ? "arrow" : "arrow";
                if (shape != lastShape)
                {
                    lastShape = shape;
                    SendHostControlJson($"{{\"type\":\"cursor_shape\",\"shape\":\"{shape}\"}}");
                }
            }

            uint seq = GetClipboardSequenceNumber();
            if (seq != _lastClipboardSeq)
            {
                _lastClipboardSeq = seq;
                string? clip = ReadLocalClipboardText();
                if (!string.IsNullOrEmpty(clip) && clip != _lastSyncedClipboard && clip.Length <= 65536)
                {
                    _lastSyncedClipboard = clip;
                    _localClipMsgSeq++;
                    string payload = JsonSerializer.Serialize(new { type = "clipboard_text", seq = _localClipMsgSeq, text = clip });
                    SendHostControlJson(payload);
                }
            }
            Thread.Sleep(150);
        }
    }

    private void SendHostControlJson(string json)
    {
        IntPtr h;
        lock (_lock) h = _hostHandle;
        if (h != IntPtr.Zero) KfrStreamNative.CoreHostSendControlJson(h, json);
    }

    private string? ReadLocalClipboardText()
    {
        if (!OpenClipboard(IntPtr.Zero)) return null;
        try
        {
            IntPtr hData = GetClipboardData(CF_UNICODETEXT);
            if (hData == IntPtr.Zero) return null;
            IntPtr ptr = GlobalLock(hData);
            if (ptr == IntPtr.Zero) return null;
            try { return Marshal.PtrToStringUni(ptr); }
            finally { GlobalUnlock(hData); }
        }
        finally { CloseClipboard(); }
    }

    private void ApplyRemoteClipboardText(string text)
    {
        if (string.IsNullOrEmpty(text) || text == _lastSyncedClipboard) return;
        if (!OpenClipboard(IntPtr.Zero)) return;
        try
        {
            EmptyClipboard();
            int byteCount = (text.Length + 1) * 2;
            IntPtr hMem = GlobalAlloc(GMEM_MOVEABLE, (nuint)byteCount);
            if (hMem == IntPtr.Zero) return;
            IntPtr ptr = GlobalLock(hMem);
            if (ptr == IntPtr.Zero) return;
            try { Marshal.Copy(text.ToCharArray(), 0, ptr, text.Length); Marshal.WriteInt16(ptr, text.Length * 2, 0); }
            finally { GlobalUnlock(hMem); }
            if (SetClipboardData(CF_UNICODETEXT, hMem) != IntPtr.Zero)
            {
                _lastSyncedClipboard = text;
                _lastClipboardSeq = GetClipboardSequenceNumber();
            }
        }
        finally { CloseClipboard(); }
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
                                        int sendRc = KfrStreamNative.CoreHostSendFrame(hostH, frameId, ptsUs, codec, isIdr != 0 ? (byte)0x01 : (byte)0x00, (ushort)encW, (ushort)encH, pOut, outLen);
                                        if (sendRc == 1) Interlocked.Exchange(ref _forceIdrFlag, 1);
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
    private double _lastPliSec;
    private ulong _lastFrameId;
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

    private void RequestKeyframeThrottled(string reason)
    {
        double now = _statsSw.Elapsed.TotalSeconds;
        if (now - _lastPliSec < 0.5) return;
        _lastPliSec = now;
        IntPtr h;
        lock (_handleLock) h = _clientHandle;
        if (h != IntPtr.Zero)
            KfrStreamNative.MediaClientSendControlJson(h, $"{{\"type\":\"request_keyframe\",\"reason\":\"{reason}\"}}");
    }
}
