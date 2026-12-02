// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Live host & client controllers bridging `kfr_media_*` QUIC C ABI (`kfr_core.dll`, UDP :52889)
// with DXGI Desktop Duplication, native C++ WMF/D3D11VA hardware H.264/HEVC codec,
// FLIP_DISCARD SwapChainPanel presentation, and Win32 SendInput.

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

/// <summary>
/// Host-side controller: binds UDP `:52889` (`kfr-media-v1`) using `kfrd`'s persistent Ed25519 TLS 1.3 cert,
/// polls `kfrd` Named Pipe IPC for authorized 128-bit session IDs, captures desktop via DXGI Desktop Duplication,
/// encodes in VRAM via native WMF hardware MFT (Intel QSV / NVENC / AMF) to Annex-B HEVC/H.264,
/// and injects incoming mouse/keyboard datagrams via Win32 `SendInput`.
/// </summary>
public sealed class WindowsRemoteMediaHost : IDisposable
{
    private static readonly Guid IID_IDXGIFactory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
    private static readonly Guid IID_IDXGIOutput1 = new("00cddea8-939b-4b83-a340-a685226666cc");
    private static readonly Guid IID_ID3D11Texture2D = new("6f15aaf2-d208-4e89-9ab4-489535d34f9c");

    private const uint D3D_DRIVER_TYPE_UNKNOWN = 0;
    private const uint D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20;
    private const uint D3D11_CREATE_DEVICE_VIDEO_SUPPORT = 0x800;
    private const uint D3D11_SDK_VERSION = 7;
    private const uint DXGI_ADAPTER_FLAG_SOFTWARE = 2;
    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private unsafe struct DXGI_ADAPTER_DESC1
    {
        public fixed char Description[128];
        public uint VendorId, DeviceId, SubSysId, Revision;
        public nuint DedicatedVideoMemory, DedicatedSystemMemory, SharedSystemMemory;
        public long AdapterLuid;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private unsafe struct DXGI_OUTPUT_DESC
    {
        public fixed char DeviceName[32];
        public int Left, Top, Right, Bottom;
        public int AttachedToDesktop;
        public uint Rotation;
        public IntPtr Monitor;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_OUTDUPL_FRAME_INFO
    {
        public long LastPresentTime, LastMouseUpdateTime;
        public uint AccumulatedFrames;
        public int RectsCoalesced, ProtectedContentMaskedOut;
        public int PointerPosX, PointerPosY, PointerVisible;
        public uint TotalMetadataBufferSize, PointerShapeBufferSize;
    }

    [DllImport("dxgi.dll")]
    private static extern int CreateDXGIFactory1(in Guid riid, out IntPtr ppFactory);

    [DllImport("d3d11.dll")]
    private static extern unsafe int D3D11CreateDevice(
        IntPtr pAdapter, uint driverType, IntPtr software, uint flags,
        uint* pFeatureLevels, uint featureLevels, uint sdkVersion,
        out IntPtr ppDevice, out uint pFeatureLevel, out IntPtr ppImmediateContext);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void InputCallbackDelegate(IntPtr ctx, byte packetType, int a, int b, int c, int d);

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate void SessionCallbackDelegate(IntPtr ctx, byte state, byte codec, uint w, uint h, ushort fps, uint bitrateKbps);

    private readonly object _lock = new();
    private readonly DaemonIpcClient _daemonIpc;
    private readonly Action<string>? _onLog;

    private IntPtr _hostHandle;
    private InputCallbackDelegate? _inputCbKeepAlive;
    private SessionCallbackDelegate? _sessionCbKeepAlive;
    private CancellationTokenSource? _pollCts;

    private volatile bool _captureRunning;
    private volatile int _forceIdrFlag;
    private Thread? _captureThread;

    public bool IsRunning
    {
        get { lock (_lock) return _hostHandle != IntPtr.Zero; }
    }

    public WindowsRemoteMediaHost(DaemonIpcClient daemonIpc, Action<string>? onLog = null)
    {
        _daemonIpc = daemonIpc;
        _onLog = onLog;
    }

    public bool Start(string certPath, string keyPath, uint nativeW, uint nativeH, ushort maxFps = 144, string bindAddr = "0.0.0.0:52889")
    {
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero) return true;
            if (string.IsNullOrWhiteSpace(certPath) || string.IsNullOrWhiteSpace(keyPath)) return false;

            _inputCbKeepAlive = OnNativeInput;
            _sessionCbKeepAlive = OnNativeSession;

            IntPtr handle = KfrStreamNative.MediaHostStart(
                bindAddr,
                certPath,
                keyPath,
                Math.Max(640u, nativeW),
                Math.Max(360u, nativeH),
                Math.Clamp(maxFps, (ushort)30, (ushort)240),
                0x03, // HEVC + H.264 hardware QSV/NVENC/AMF
                Marshal.GetFunctionPointerForDelegate(_inputCbKeepAlive),
                Marshal.GetFunctionPointerForDelegate(_sessionCbKeepAlive),
                IntPtr.Zero);

            if (handle == IntPtr.Zero)
            {
                _inputCbKeepAlive = null;
                _sessionCbKeepAlive = null;
                return false;
            }

            _hostHandle = handle;
            _pollCts = new CancellationTokenSource();
            var ct = _pollCts.Token;
            _ = Task.Run(() => PollAuthorizedSessionsLoopAsync(ct), ct);
        }

        _onLog?.Invoke($"Windows 媒体推流服务已就绪 (UDP {bindAddr})");
        return true;
    }

    public void Stop()
    {
        StopCaptureThread();

        IntPtr handleToStop;
        CancellationTokenSource? cts;
        lock (_lock)
        {
            handleToStop = _hostHandle;
            _hostHandle = IntPtr.Zero;
            cts = _pollCts;
            _pollCts = null;
        }

        try { cts?.Cancel(); } catch { }
        cts?.Dispose();

        if (handleToStop != IntPtr.Zero)
        {
            KfrStreamNative.MediaHostStop(handleToStop);
        }

        lock (_lock)
        {
            _inputCbKeepAlive = null;
            _sessionCbKeepAlive = null;
        }
    }

    public void Dispose() => Stop();

    private async Task PollAuthorizedSessionsLoopAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested)
        {
            try
            {
                var sessions = await _daemonIpc.PollAuthorizedSessionsAsync(ct);
                if (sessions.Count > 0)
                {
                    IntPtr h;
                    lock (_lock) h = _hostHandle;
                    if (h != IntPtr.Zero)
                    {
                        foreach (string sid in sessions)
                        {
                            KfrStreamNative.MediaHostAuthorizeSession(h, sid);
                        }
                    }
                }
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch
            {
                // Keep polling quietly while host is active
            }

            try { await Task.Delay(250, ct); } catch (OperationCanceledException) { break; }
        }
    }

    private void OnNativeInput(IntPtr ctx, byte packetType, int a, int b, int c, int d)
    {
        switch (packetType)
        {
            case 0x01:
                WindowsInputInjector.InjectMouseAbs((ushort)Math.Clamp(a, 0, 65535), (ushort)Math.Clamp(b, 0, 65535));
                break;
            case 0x02:
                WindowsInputInjector.InjectMouseRel((short)Math.Clamp(a, short.MinValue, short.MaxValue), (short)Math.Clamp(b, short.MinValue, short.MaxValue));
                break;
            case 0x03:
                WindowsInputInjector.InjectMouseButton((byte)a, b != 0);
                break;
            case 0x04:
                WindowsInputInjector.InjectMouseWheel((short)Math.Clamp(a, short.MinValue, short.MaxValue), (short)Math.Clamp(b, short.MinValue, short.MaxValue));
                break;
            case 0x05:
                WindowsInputInjector.InjectKey((ushort)a, b != 0, swapCtrlCmd: (c & 0x10) != 0);
                break;
        }
    }

    private void OnNativeSession(IntPtr ctx, byte state, byte codec, uint w, uint h, ushort fps, uint bitrateKbps)
    {
        if (state == 1)
        {
            _onLog?.Invoke($"远端客户端已接入 Windows 媒体推流 ({w}×{h} @ {fps} FPS, {bitrateKbps / 1000} Mbps, codec={codec})");
            StartCaptureThread(codec, w, h, fps, bitrateKbps);
        }
        else if (state == 2)
        {
            _onLog?.Invoke("远端客户端已断开，停止桌面采集与硬件编码（0% 空闲损耗）");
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
            IsBackground = true,
            Name = "KenFutRemote.MediaHostEncoder",
            Priority = ThreadPriority.Highest,
        };
        _captureThread.Start();
    }

    private void StopCaptureThread()
    {
        _captureRunning = false;
        var t = _captureThread;
        _captureThread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread)
        {
            t.Join(1500);
        }
    }

    private unsafe void CaptureAndEncodeLoop(byte codec, uint reqW, uint reqH, ushort fps, uint bitrateKbps)
    {
        IntPtr factory2 = IntPtr.Zero, adapter = IntPtr.Zero, output1 = IntPtr.Zero;
        IntPtr device = IntPtr.Zero, context = IntPtr.Zero, dupl = IntPtr.Zero, enc = IntPtr.Zero;

        try
        {
            if (CreateDXGIFactory1(in IID_IDXGIFactory2, out factory2) < 0 || factory2 == IntPtr.Zero) return;
            var fVtbl = *(IntPtr**)factory2;
            var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)fVtbl[12];
            uint desktopW = reqW, desktopH = reqH;

            for (uint ai = 0; ; ai++)
            {
                IntPtr cand = IntPtr.Zero;
                if (enumAdapters1(factory2, ai, &cand) < 0 || cand == IntPtr.Zero) break;
                var aVtbl = *(IntPtr**)cand;
                var getDesc1 = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)aVtbl[10];
                DXGI_ADAPTER_DESC1 ad = default;
                getDesc1(cand, &ad);
                if ((ad.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0) { Marshal.Release(cand); continue; }

                var enumOutputs = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)aVtbl[7];
                IntPtr outPtr = IntPtr.Zero;
                for (uint oi = 0; enumOutputs(cand, oi, &outPtr) >= 0 && outPtr != IntPtr.Zero; oi++)
                {
                    if (Marshal.QueryInterface(outPtr, in IID_IDXGIOutput1, out IntPtr out1) == 0 && out1 != IntPtr.Zero)
                    {
                        var oVtbl = *(IntPtr**)out1;
                        var getOutDesc = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_OUTPUT_DESC*, int>)oVtbl[7];
                        DXGI_OUTPUT_DESC od = default;
                        if (getOutDesc(out1, &od) >= 0 && od.AttachedToDesktop != 0)
                        {
                            adapter = cand;
                            output1 = out1;
                            desktopW = (uint)Math.Max(640, Math.Abs(od.Right - od.Left));
                            desktopH = (uint)Math.Max(360, Math.Abs(od.Bottom - od.Top));
                            Marshal.Release(outPtr);
                            goto Found;
                        }
                        Marshal.Release(out1);
                    }
                    Marshal.Release(outPtr);
                    outPtr = IntPtr.Zero;
                }
                Marshal.Release(cand);
            }

        Found:
            if (adapter == IntPtr.Zero || output1 == IntPtr.Zero)
            {
                _onLog?.Invoke("被控端推流失败：未找到活动硬件显示器输出");
                return;
            }

            uint* levels = stackalloc uint[] { 0xb100, 0xb000 };
            if (D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, IntPtr.Zero,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    levels, 2, D3D11_SDK_VERSION, out device, out _, out context) < 0 || device == IntPtr.Zero)
            {
                _onLog?.Invoke("被控端推流失败：D3D11CreateDevice 失败");
                return;
            }

            uint encW = Math.Min(desktopW, Math.Max(640u, reqW)) & ~1u;
            uint encH = Math.Min(desktopH, Math.Max(360u, reqH)) & ~1u;
            enc = KfrStreamNative.WinEncCreate(device, codec, encW, encH, fps, bitrateKbps);
            if (enc == IntPtr.Zero && codec == 2)
            {
                // Fallback to H.264 if HEVC encoder MFT unavailable
                codec = 1;
                enc = KfrStreamNative.WinEncCreate(device, codec, encW, encH, fps, bitrateKbps);
            }
            if (enc == IntPtr.Zero)
            {
                _onLog?.Invoke($"被控端推流失败：无法初始化硬件编码器 (codec={codec}, {encW}x{encH})");
                return;
            }

            var out1Vtbl = *(IntPtr**)output1;
            var dupOutput = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)out1Vtbl[22];

            byte[] outBuffer = new byte[4 * 1024 * 1024];
            var sw = Stopwatch.StartNew();
            ulong frameId = 0;

            fixed (byte* pOut = outBuffer)
            {
                while (_captureRunning)
                {
                    if (dupl == IntPtr.Zero)
                    {
                        IntPtr d = IntPtr.Zero;
                        if (dupOutput(output1, device, &d) < 0 || d == IntPtr.Zero)
                        {
                            Thread.Sleep(100);
                            continue;
                        }
                        dupl = d;
                    }

                    var dVtbl = *(IntPtr**)dupl;
                    var acquire = (delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8];
                    var releaseFrame = (delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14];

                    uint waitMs = (uint)Math.Clamp(1000 / Math.Max(30, (int)fps), 2, 16);
                    DXGI_OUTDUPL_FRAME_INFO info = default;
                    IntPtr res = IntPtr.Zero;
                    int hr = acquire(dupl, waitMs, &info, &res);

                    if (hr == DXGI_ERROR_ACCESS_LOST)
                    {
                        Marshal.Release(dupl);
                        dupl = IntPtr.Zero;
                        Thread.Sleep(80);
                        continue;
                    }
                    if (hr == DXGI_ERROR_WAIT_TIMEOUT || hr < 0 || res == IntPtr.Zero)
                    {
                        continue;
                    }

                    try
                    {
                        if (Marshal.QueryInterface(res, in IID_ID3D11Texture2D, out IntPtr srcTex) == 0 && srcTex != IntPtr.Zero)
                        {
                            try
                            {
                                ulong ptsUs = (ulong)(sw.Elapsed.TotalMilliseconds * 1000.0);
                                byte forceIdr = (byte)Interlocked.Exchange(ref _forceIdrFlag, 0);
                                int encRes = KfrStreamNative.WinEncEncodeTexture(
                                    enc, srcTex, ptsUs, forceIdr, pOut, (uint)outBuffer.Length, out uint outLen, out byte isIdr);
                                if (encRes == 1 && outLen > 0)
                                {
                                    frameId++;
                                    IntPtr hostH;
                                    lock (_lock) hostH = _hostHandle;
                                    if (hostH != IntPtr.Zero)
                                    {
                                        KfrStreamNative.MediaHostSendFrame(
                                            hostH, frameId, ptsUs, codec, isIdr != 0 ? (byte)0x01 : (byte)0x00,
                                            (ushort)encW, (ushort)encH, pOut, outLen);
                                    }
                                }
                            }
                            finally
                            {
                                Marshal.Release(srcTex);
                            }
                        }
                    }
                    finally
                    {
                        Marshal.Release(res);
                        releaseFrame(dupl);
                    }
                }
            }
        }
        catch (Exception ex)
        {
            _onLog?.Invoke($"被控端推流异常：{ex.Message}");
        }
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
/// Client-side controller: dials `<host_ip>:52889` (`kfr-media-v1`) with strict SPKI TOFU pin + E2EE,
/// decodes live Annex-B HEVC/H.264 frames via native D3D11VA hardware decoder (`kfr_core_win_dec_*`)
/// straight into a WinUI 3 `SwapChainPanel` (`FLIP_DISCARD`), and sends mouse/keyboard over `QUIC DATAGRAM`.
/// </summary>
public sealed unsafe class WindowsRemoteMediaClient : IDisposable
{
    private static readonly Guid IID_IDXGIFactory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
    private static readonly Guid IID_IDXGISwapChain2 = new("a8be2ac4-199f-4946-b331-79599fb98de7");
    private static readonly Guid IID_ID3D11Texture2D = new("6f15aaf2-d208-4e89-9ab4-489535d34f9c");
    private static readonly Guid IID_ISwapChainPanelNative = new("63aad0b8-7c24-40ff-85a8-640d944cc325");

    private const uint D3D_DRIVER_TYPE_HARDWARE = 1;
    private const uint D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20;
    private const uint D3D11_CREATE_DEVICE_VIDEO_SUPPORT = 0x800;
    private const uint D3D11_SDK_VERSION = 7;
    private const uint DXGI_FORMAT_B8G8R8A8_UNORM = 87;
    private const uint DXGI_FORMAT_UNKNOWN = 0;
    private const uint DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20;
    private const uint DXGI_SCALING_STRETCH = 0;
    private const uint DXGI_SWAP_EFFECT_FLIP_DISCARD = 4;
    private const uint DXGI_ALPHA_MODE_IGNORE = 3;
    private const uint DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT = 64;
    private const uint D3D11_BIND_SHADER_RESOURCE = 0x8;
    private const uint D3D11_BIND_RENDER_TARGET = 0x20;
    private const uint D3D11_BIND_CONSTANT_BUFFER = 0x4;
    private const uint D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST = 4;
    private const uint D3D11_FILTER_MIN_MAG_MIP_LINEAR = 0x15;
    private const uint D3D11_TEXTURE_ADDRESS_CLAMP = 3;
    private const uint D3D11_COMPARISON_NEVER = 1;

    private const string HlslSource = """
        cbuffer AspectCB : register(b0) { float2 sourceScale; float2 padding; };
        Texture2D videoTex : register(t0);
        SamplerState linearSampler : register(s0);
        struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
        VSOut VSMain(uint id : SV_VertexID) {
            VSOut o;
            o.uv = float2((id << 1) & 2, id & 2);
            o.pos = float4(o.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
            return o;
        }
        float4 PSMain(VSOut i) : SV_Target {
            float2 sampleUV = (i.uv - 0.5) * sourceScale + 0.5;
            if (any(sampleUV < 0.0) || any(sampleUV > 1.0)) return float4(0.04, 0.05, 0.07, 1.0);
            return float4(videoTex.SampleLevel(linearSampler, sampleUV, 0).rgb, 1.0);
        }
        """;

    [StructLayout(LayoutKind.Sequential)] private struct DXGI_SAMPLE_DESC { public uint Count, Quality; }
    [StructLayout(LayoutKind.Sequential)] private struct DXGI_SWAP_CHAIN_DESC1 { public uint Width, Height, Format; public int Stereo; public DXGI_SAMPLE_DESC SampleDesc; public uint BufferUsage, BufferCount, Scaling, SwapEffect, AlphaMode, Flags; }
    [StructLayout(LayoutKind.Sequential)] private struct DXGI_MATRIX_3X2_F { public float _11, _12, _21, _22, _31, _32; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_TEXTURE2D_DESC { public uint Width, Height, MipLevels, ArraySize, Format; public DXGI_SAMPLE_DESC SampleDesc; public uint Usage, BindFlags, CPUAccessFlags, MiscFlags; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_SAMPLER_DESC { public uint Filter, AddressU, AddressV, AddressW; public float MipLODBias; public uint MaxAnisotropy, ComparisonFunc; public fixed float BorderColor[4]; public float MinLOD, MaxLOD; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_BUFFER_DESC { public uint ByteWidth, Usage, BindFlags, CPUAccessFlags, MiscFlags, StructureByteStride; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_VIEWPORT { public float TopLeftX, TopLeftY, Width, Height, MinDepth, MaxDepth; }
    [StructLayout(LayoutKind.Sequential)] private struct AspectConstants { public float ScaleX, ScaleY, Pad0, Pad1; }

    [DllImport("dxgi.dll")] private static extern int CreateDXGIFactory1(in Guid riid, out IntPtr ppFactory);
    [DllImport("d3d11.dll")] private static extern int D3D11CreateDevice(IntPtr pAdapter, uint driverType, IntPtr software, uint flags, uint* pFeatureLevels, uint featureLevels, uint sdkVersion, out IntPtr ppDevice, out uint pFeatureLevel, out IntPtr ppImmediateContext);
    [DllImport("d3dcompiler_47.dll")] private static extern int D3DCompile(byte* pSrcData, nuint srcDataSize, [MarshalAs(UnmanagedType.LPStr)] string? pSourceName, IntPtr pDefines, IntPtr pInclude, [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint, [MarshalAs(UnmanagedType.LPStr)] string pTarget, uint flags1, uint flags2, out IntPtr ppCode, out IntPtr ppErrorMsgs);
    [DllImport("kernel32.dll")] private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr hObject);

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

    private IntPtr _factory2, _device, _context, _swapChain1, _swapChain2, _waitable, _backBufferRtv;
    private IntPtr _vs, _ps, _sampler, _cb;
    private IntPtr _decoder, _decodedTex, _decodedSrv;
    private byte _activeCodec;
    private uint _decW, _decH;
    private uint _swapW, _swapH;
    private uint _desiredW = 1280, _desiredH = 720;
    private float _scaleX = 1.0f, _scaleY = 1.0f;
    private bool _resizePending;

    private readonly Stopwatch _statsSw = Stopwatch.StartNew();
    private double _lastStatsSec;
    private int _framesInWindow;
    private double _decodeRenderMsAccum;
    private string _gpuLabel = "D3D11VA Hardware Decode";

    public WindowsRemoteMediaClient(Action<byte, string> onStateChange, Action<LoopbackTelemetry> onTelemetry)
    {
        _onStateChange = onStateChange;
        _onTelemetry = onTelemetry;
    }

    public bool StartAndConnect(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialWidth,
        uint initialHeight,
        float scaleX,
        float scaleY,
        string endpointAddr,
        string spkiPinHex,
        string sessionId,
        uint prefW,
        uint prefH,
        ushort prefFps,
        uint bitrateKbps)
    {
        Disconnect();

        _desiredW = Math.Max(64u, initialWidth);
        _desiredH = Math.Max(64u, initialHeight);
        _scaleX = scaleX > 0 ? scaleX : 1.0f;
        _scaleY = scaleY > 0 ? scaleY : 1.0f;

        InitD3D11SwapChain(panel, _desiredW, _desiredH);

        // Auto-probe Windows HEVC decoder availability; always include H.264 (inbox on all Windows 10/11).
        bool hevcDecOk = KfrStreamNative.WinCodecProbeDecoder(2) == 1;
        byte codecsMask = hevcDecOk ? (byte)0x03 : (byte)0x01;

        _frameCbKeepAlive = OnNativeFrame;
        _stateCbKeepAlive = OnNativeState;

        IntPtr h = KfrStreamNative.MediaClientConnect(
            endpointAddr,
            spkiPinHex,
            sessionId,
            prefW,
            prefH,
            prefFps,
            bitrateKbps,
            codecsMask,
            1, // E2EE enabled
            Marshal.GetFunctionPointerForDelegate(_frameCbKeepAlive),
            Marshal.GetFunctionPointerForDelegate(_stateCbKeepAlive),
            IntPtr.Zero);

        if (h == IntPtr.Zero)
        {
            _onStateChange(4, "无法发起 QUIC 媒体连接（参数或 SPKI 指纹无效）。");
            ReleaseD3D11();
            return false;
        }

        lock (_handleLock) _clientHandle = h;
        return true;
    }

    public void RequestResize(uint pxW, uint pxH, float scaleX, float scaleY)
    {
        lock (_renderLock)
        {
            _desiredW = Math.Max(64u, pxW);
            _desiredH = Math.Max(64u, pxH);
            _scaleX = scaleX > 0 ? scaleX : 1.0f;
            _scaleY = scaleY > 0 ? scaleY : 1.0f;
            _resizePending = true;
        }
    }

    public void SendMouseAbs(double normX, double normY)
    {
        int nx = (int)Math.Clamp(Math.Round(normX * 65535.0), 0, 65535);
        int ny = (int)Math.Clamp(Math.Round(normY * 65535.0), 0, 65535);
        SendInput(0x01, nx, ny, 0, 0);
    }

    public void SendMouseButton(int button, bool pressed) => SendInput(0x03, button, pressed ? 1 : 0, 0, 0);
    public void SendMouseWheel(int dx, int dy) => SendInput(0x04, dx, dy, 0, 0);
    public void SendKey(ushort scancode, bool pressed, byte modifiers) => SendInput(0x05, scancode, pressed ? 1 : 0, modifiers, 0);

    private void SendInput(byte type, int a, int b, int c, int d)
    {
        IntPtr h;
        lock (_handleLock) h = _clientHandle;
        if (h != IntPtr.Zero)
        {
            KfrStreamNative.MediaClientSendInput(h, type, a, b, c, d);
        }
    }

    public void Disconnect()
    {
        IntPtr h;
        lock (_handleLock)
        {
            h = _clientHandle;
            _clientHandle = IntPtr.Zero;
        }

        if (h != IntPtr.Zero)
        {
            KfrStreamNative.MediaClientDisconnect(h);
        }

        lock (_renderLock)
        {
            ReleaseD3D11();
        }
        _frameCbKeepAlive = null;
        _stateCbKeepAlive = null;
    }

    public void Dispose() => Disconnect();

    private void OnNativeState(IntPtr ctx, byte state, IntPtr detailUtf8)
    {
        string detail = detailUtf8 != IntPtr.Zero ? (Marshal.PtrToStringUTF8(detailUtf8) ?? "") : "";
        _onStateChange(state, detail);
    }

    private void OnNativeFrame(IntPtr ctx, ulong frameId, ulong ptsUs, byte codec, byte flags, ushort width, ushort height, IntPtr payload, uint payloadLen)
    {
        if (payload == IntPtr.Zero || payloadLen == 0) return;

        lock (_renderLock)
        {
            if (_device == IntPtr.Zero || _swapChain1 == IntPtr.Zero) return;

            long t0 = Stopwatch.GetTimestamp();
            HandlePendingResizeLocked();

            uint w = Math.Max(64u, (uint)width);
            uint h = Math.Max(64u, (uint)height);
            if (_decoder == IntPtr.Zero || _activeCodec != codec || _decW != w || _decH != h)
            {
                if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
                ReleaseDecodedTextureLocked();

                _decoder = KfrStreamNative.WinDecCreate(_device, codec, w, h);
                if (_decoder == IntPtr.Zero) return;
                _activeCodec = codec;
                _decW = w;
                _decH = h;
                _gpuLabel = codec == 2 ? "D3D11VA HEVC" : "D3D11VA H.264";
                CreateDecodedTextureLocked(w, h);
            }

            if (_decodedTex == IntPtr.Zero || _decodedSrv == IntPtr.Zero) return;

            int decRes = KfrStreamNative.WinDecDecode(_decoder, (byte*)payload, payloadLen, ptsUs, _decodedTex, out uint outW, out uint outH);
            if (decRes == 1)
            {
                if (_waitable != IntPtr.Zero) WaitForSingleObject(_waitable, 32);
                RenderAndPresentLocked(outW > 0 ? outW : _decW, outH > 0 ? outH : _decH);
                long t1 = Stopwatch.GetTimestamp();
                _decodeRenderMsAccum += (t1 - t0) * 1000.0 / Stopwatch.Frequency;
                _framesInWindow++;

                double nowSec = _statsSw.Elapsed.TotalSeconds;
                double elapsed = nowSec - _lastStatsSec;
                if (elapsed >= 0.5)
                {
                    double fps = _framesInWindow / elapsed;
                    double avgMs = _framesInWindow > 0 ? _decodeRenderMsAccum / _framesInWindow : 0;
                    _framesInWindow = 0;
                    _decodeRenderMsAccum = 0;
                    _lastStatsSec = nowSec;

                    _onTelemetry(new LoopbackTelemetry(
                        fps, fps, 0, avgMs, 0,
                        (int)(outW > 0 ? outW : _decW),
                        (int)(outH > 0 ? outH : _decH),
                        _gpuLabel,
                        "QUIC :52889 E2EE",
                        "Zero-Copy D3D11VA (FLIP_DISCARD)"));
                }
            }
        }
    }

    private void InitD3D11SwapChain(Microsoft.UI.Xaml.Controls.SwapChainPanel panel, uint w, uint h)
    {
        if (CreateDXGIFactory1(in IID_IDXGIFactory2, out _factory2) < 0)
            throw new InvalidOperationException("CreateDXGIFactory1 failed");

        uint* levels = stackalloc uint[] { 0xb100, 0xb000 };
        if (D3D11CreateDevice(IntPtr.Zero, D3D_DRIVER_TYPE_HARDWARE, IntPtr.Zero,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                levels, 2, D3D11_SDK_VERSION, out _device, out _, out _context) < 0)
            throw new InvalidOperationException("D3D11CreateDevice failed for remote media viewer");

        var desc = new DXGI_SWAP_CHAIN_DESC1
        {
            Width = w,
            Height = h,
            Format = DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1 },
            BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount = 2,
            Scaling = DXGI_SCALING_STRETCH,
            SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode = DXGI_ALPHA_MODE_IGNORE,
            Flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
        };
        var fVtbl = *(IntPtr**)_factory2;
        var createComp = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, DXGI_SWAP_CHAIN_DESC1*, IntPtr, IntPtr*, int>)fVtbl[24];
        IntPtr sc1 = IntPtr.Zero;
        if (createComp(_factory2, _device, &desc, IntPtr.Zero, &sc1) < 0 || sc1 == IntPtr.Zero)
            throw new InvalidOperationException("CreateSwapChainForComposition failed");
        _swapChain1 = sc1;
        _swapW = w;
        _swapH = h;

        if (Marshal.QueryInterface(_swapChain1, in IID_IDXGISwapChain2, out _swapChain2) == 0 && _swapChain2 != IntPtr.Zero)
        {
            var sc2Vtbl = *(IntPtr**)_swapChain2;
            ((delegate* unmanaged[Stdcall]<IntPtr, uint, int>)sc2Vtbl[31])(_swapChain2, 1);
            _waitable = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)sc2Vtbl[33])(_swapChain2);
        }

        // Bind to WinUI 3 SwapChainPanel
        IntPtr panelUnk = WinRT.MarshalInspectable<Microsoft.UI.Xaml.Controls.SwapChainPanel>.FromManaged(panel);
        try
        {
            if (Marshal.QueryInterface(panelUnk, in IID_ISwapChainPanelNative, out IntPtr nativePanel) == 0 && nativePanel != IntPtr.Zero)
            {
                try
                {
                    var pVtbl = *(IntPtr**)nativePanel;
                    ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, int>)pVtbl[3])(nativePanel, _swapChain1);
                }
                finally { Marshal.Release(nativePanel); }
            }
        }
        finally { Marshal.Release(panelUnk); }

        ApplyScaleTransformLocked(_scaleX, _scaleY);
        CreateBackBufferRtvLocked();
        CreatePipelineLocked();
    }

    private void ApplyScaleTransformLocked(float sx, float sy)
    {
        if (_swapChain2 == IntPtr.Zero) return;
        var m = new DXGI_MATRIX_3X2_F { _11 = 1.0f / Math.Max(0.1f, sx), _22 = 1.0f / Math.Max(0.1f, sy) };
        var sc2Vtbl = *(IntPtr**)_swapChain2;
        ((delegate* unmanaged[Stdcall]<IntPtr, DXGI_MATRIX_3X2_F*, int>)sc2Vtbl[34])(_swapChain2, &m);
    }

    private void CreateBackBufferRtvLocked()
    {
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        var scVtbl = *(IntPtr**)_swapChain1;
        Guid texIid = IID_ID3D11Texture2D;
        IntPtr backTex = IntPtr.Zero;
        if (((delegate* unmanaged[Stdcall]<IntPtr, uint, Guid*, IntPtr*, int>)scVtbl[9])(_swapChain1, 0, &texIid, &backTex) < 0) return;
        try
        {
            var devVtbl = *(IntPtr**)_device;
            IntPtr rtv = IntPtr.Zero;
            ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[9])(_device, backTex, IntPtr.Zero, &rtv);
            _backBufferRtv = rtv;
        }
        finally { Marshal.Release(backTex); }
    }

    private void CreateDecodedTextureLocked(uint w, uint h)
    {
        var desc = new D3D11_TEXTURE2D_DESC
        {
            Width = w,
            Height = h,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1 },
            BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE,
        };
        var devVtbl = *(IntPtr**)_device;
        IntPtr tex = IntPtr.Zero, srv = IntPtr.Zero;
        if (((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, IntPtr, IntPtr*, int>)devVtbl[5])(_device, &desc, IntPtr.Zero, &tex) >= 0 && tex != IntPtr.Zero)
        {
            _decodedTex = tex;
            if (((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[7])(_device, tex, IntPtr.Zero, &srv) >= 0)
            {
                _decodedSrv = srv;
            }
        }
    }

    private void ReleaseDecodedTextureLocked()
    {
        if (_decodedSrv != IntPtr.Zero) { Marshal.Release(_decodedSrv); _decodedSrv = IntPtr.Zero; }
        if (_decodedTex != IntPtr.Zero) { Marshal.Release(_decodedTex); _decodedTex = IntPtr.Zero; }
    }

    private void CreatePipelineLocked()
    {
        byte[] src = Encoding.UTF8.GetBytes(HlslSource);
        var devVtbl = *(IntPtr**)_device;
        fixed (byte* pSrc = src)
        {
            D3DCompile(pSrc, (nuint)src.Length, "kfr_remote.hlsl", IntPtr.Zero, IntPtr.Zero, "VSMain", "vs_5_0", 0, 0, out IntPtr vsBlob, out IntPtr vsErr);
            if (vsErr != IntPtr.Zero) Marshal.Release(vsErr);
            if (vsBlob != IntPtr.Zero)
            {
                var bVtbl = *(IntPtr**)vsBlob;
                IntPtr vs = IntPtr.Zero;
                ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, nuint, IntPtr, IntPtr*, int>)devVtbl[12])(
                    _device, ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)bVtbl[3])(vsBlob), ((delegate* unmanaged[Stdcall]<IntPtr, nuint>)bVtbl[4])(vsBlob), IntPtr.Zero, &vs);
                _vs = vs;
                Marshal.Release(vsBlob);
            }

            D3DCompile(pSrc, (nuint)src.Length, "kfr_remote.hlsl", IntPtr.Zero, IntPtr.Zero, "PSMain", "ps_5_0", 0, 0, out IntPtr psBlob, out IntPtr psErr);
            if (psErr != IntPtr.Zero) Marshal.Release(psErr);
            if (psBlob != IntPtr.Zero)
            {
                var bVtbl = *(IntPtr**)psBlob;
                IntPtr ps = IntPtr.Zero;
                ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, nuint, IntPtr, IntPtr*, int>)devVtbl[15])(
                    _device, ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)bVtbl[3])(psBlob), ((delegate* unmanaged[Stdcall]<IntPtr, nuint>)bVtbl[4])(psBlob), IntPtr.Zero, &ps);
                _ps = ps;
                Marshal.Release(psBlob);
            }
        }

        var sampDesc = new D3D11_SAMPLER_DESC
        {
            Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU = D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV = D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW = D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy = 1,
            ComparisonFunc = D3D11_COMPARISON_NEVER,
            MaxLOD = float.MaxValue,
        };
        IntPtr samp = IntPtr.Zero;
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_SAMPLER_DESC*, IntPtr*, int>)devVtbl[23])(_device, &sampDesc, &samp);
        _sampler = samp;

        var cbDesc = new D3D11_BUFFER_DESC { ByteWidth = (uint)sizeof(AspectConstants), BindFlags = D3D11_BIND_CONSTANT_BUFFER };
        IntPtr cb = IntPtr.Zero;
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_BUFFER_DESC*, IntPtr, IntPtr*, int>)devVtbl[3])(_device, &cbDesc, IntPtr.Zero, &cb);
        _cb = cb;
    }

    private void HandlePendingResizeLocked()
    {
        if (!_resizePending) return;
        _resizePending = false;
        if (_desiredW == _swapW && _desiredH == _swapH) { ApplyScaleTransformLocked(_scaleX, _scaleY); return; }

        var ctxVtbl = *(IntPtr**)_context;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33])(_context, 0, null, IntPtr.Zero);
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        var scVtbl = *(IntPtr**)_swapChain1;
        if (((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, uint, uint, uint, int>)scVtbl[13])(
            _swapChain1, 0, _desiredW, _desiredH, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT) >= 0)
        {
            _swapW = _desiredW;
            _swapH = _desiredH;
            CreateBackBufferRtvLocked();
            ApplyScaleTransformLocked(_scaleX, _scaleY);
        }
    }

    private void RenderAndPresentLocked(uint srcW, uint srcH)
    {
        if (_backBufferRtv == IntPtr.Zero || _decodedSrv == IntPtr.Zero) return;
        var ctxVtbl = *(IntPtr**)_context;

        float srcAspect = (float)srcW / Math.Max(1u, srcH);
        float dstAspect = (float)_swapW / Math.Max(1u, _swapH);
        float ratio = dstAspect / srcAspect;
        var cb = new AspectConstants { ScaleX = ratio > 1.0f ? ratio : 1.0f, ScaleY = ratio > 1.0f ? 1.0f : 1.0f / ratio };

        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, IntPtr, void*, uint, uint, void>)ctxVtbl[48])(_context, _cb, 0, IntPtr.Zero, &cb, 0, 0);
        var vp = new D3D11_VIEWPORT { Width = _swapW, Height = _swapH, MinDepth = 0, MaxDepth = 1 };
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, D3D11_VIEWPORT*, void>)ctxVtbl[44])(_context, 1, &vp);
        IntPtr rtv = _backBufferRtv;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33])(_context, 1, &rtv, IntPtr.Zero);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, void>)ctxVtbl[24])(_context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[11])(_context, _vs, IntPtr.Zero, 0);
        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[9])(_context, _ps, IntPtr.Zero, 0);
        IntPtr cbPtr = _cb, srvPtr = _decodedSrv, sampPtr = _sampler;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[16])(_context, 0, 1, &cbPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[8])(_context, 0, 1, &srvPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[10])(_context, 0, 1, &sampPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, void>)ctxVtbl[13])(_context, 3, 0);
        IntPtr nullSrv = IntPtr.Zero;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[8])(_context, 0, 1, &nullSrv);

        var scVtbl = *(IntPtr**)_swapChain1;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, int>)scVtbl[8])(_swapChain1, 1, 0);
    }

    private void ReleaseD3D11()
    {
        if (_decoder != IntPtr.Zero) { KfrStreamNative.WinDecDestroy(_decoder); _decoder = IntPtr.Zero; }
        ReleaseDecodedTextureLocked();
        if (_cb != IntPtr.Zero) { Marshal.Release(_cb); _cb = IntPtr.Zero; }
        if (_sampler != IntPtr.Zero) { Marshal.Release(_sampler); _sampler = IntPtr.Zero; }
        if (_ps != IntPtr.Zero) { Marshal.Release(_ps); _ps = IntPtr.Zero; }
        if (_vs != IntPtr.Zero) { Marshal.Release(_vs); _vs = IntPtr.Zero; }
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        if (_waitable != IntPtr.Zero) { CloseHandle(_waitable); _waitable = IntPtr.Zero; }
        if (_swapChain2 != IntPtr.Zero) { Marshal.Release(_swapChain2); _swapChain2 = IntPtr.Zero; }
        if (_swapChain1 != IntPtr.Zero) { Marshal.Release(_swapChain1); _swapChain1 = IntPtr.Zero; }
        if (_context != IntPtr.Zero) { Marshal.Release(_context); _context = IntPtr.Zero; }
        if (_device != IntPtr.Zero) { Marshal.Release(_device); _device = IntPtr.Zero; }
        if (_factory2 != IntPtr.Zero) { Marshal.Release(_factory2); _factory2 = IntPtr.Zero; }
    }
}
