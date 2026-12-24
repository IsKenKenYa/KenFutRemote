// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Single shared Hardware D3D11 + DXGI FLIP_DISCARD SwapChain + Aspect-Fit HLSL presenter.
// Used by BOTH local DXGI loopback AND live remote D3D11VA hardware-decoded streams.

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

namespace KenFutRemote.WinUI.Rendering;

public sealed unsafe class D3D11VideoSurface : IDisposable
{
    internal static readonly Guid IID_IDXGIFactory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
    internal static readonly Guid IID_IDXGIOutput1 = new("00cddea8-939b-4b83-a340-a685226666cc");
    internal static readonly Guid IID_IDXGISwapChain2 = new("a8be2ac4-199f-4946-b331-79599fb98de7");
    internal static readonly Guid IID_IDXGISwapChain3 = new("94d99bdb-f1f8-4ab0-b236-7da0170edab1");
    internal static readonly Guid IID_ID3D11Texture2D = new("6f15aaf2-d208-4e89-9ab4-489535d34f9c");
    private static readonly Guid IID_IDXGIResource = new("035f3ab4-482e-4e50-b41f-8a7f8bd8960b");
    private static readonly Guid IID_IDXGIKeyedMutex = new("9d8e1289-d7b3-465f-8126-250e349af85d");
    private static readonly Guid IID_IDXGIDevice = new("54ec77fa-1377-44e6-8c32-88fd5f44c84c");
    private static readonly Guid IID_IDXGIAdapter1 = new("29038f61-3839-4626-91fd-086879011a05");
    private const int DXGI_ERROR_NOT_FOUND = unchecked((int)0x887A0002);
    private const int WAIT_TIMEOUT = 258;
    private ulong? _adapterLuid;
    private ulong _failedAdapterLuid;
    private Exception? _adapterError;

    internal const uint D3D_DRIVER_TYPE_UNKNOWN = 0;
    internal const uint D3D_DRIVER_TYPE_HARDWARE = 1;
    internal const uint D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20;
    internal const uint D3D11_CREATE_DEVICE_VIDEO_SUPPORT = 0x800;
    internal const uint D3D11_SDK_VERSION = 7;
    internal const uint DXGI_FORMAT_R10G10B10A2_UNORM = 24;
    internal const uint DXGI_FORMAT_B8G8R8A8_UNORM = 87;
    private const uint DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 = 12;
    private const uint DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT = 0x1;
    private const uint DXGI_FORMAT_UNKNOWN = 0;
    private const uint DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20;
    private const uint DXGI_SCALING_STRETCH = 0;
    private const uint DXGI_SWAP_EFFECT_FLIP_DISCARD = 4;
    private const uint DXGI_ALPHA_MODE_IGNORE = 3;
    private const uint DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT = 64;
    private const uint DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING = 2048;
    private const uint DXGI_PRESENT_ALLOW_TEARING = 0x00000200;
    private const uint DXGI_MWA_NO_ALT_ENTER = 2;
    internal const uint DXGI_ADAPTER_FLAG_SOFTWARE = 2;
    internal const uint D3D11_BIND_SHADER_RESOURCE = 0x8;
    internal const uint D3D11_BIND_RENDER_TARGET = 0x20;
    private const uint D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX = 0x100;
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

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    internal struct DXGI_ADAPTER_DESC1 { public fixed char Description[128]; public uint VendorId, DeviceId, SubSysId, Revision; public nuint DedicatedVideoMemory, DedicatedSystemMemory, SharedSystemMemory; public long AdapterLuid; public uint Flags; }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    internal struct DXGI_OUTPUT_DESC { public fixed char DeviceName[32]; public int Left, Top, Right, Bottom, AttachedToDesktop; public uint Rotation; public IntPtr Monitor; }

    [StructLayout(LayoutKind.Sequential)] internal struct DXGI_SAMPLE_DESC { public uint Count, Quality; }
    [StructLayout(LayoutKind.Sequential)] private struct DXGI_SWAP_CHAIN_DESC1 { public uint Width, Height, Format; public int Stereo; public DXGI_SAMPLE_DESC SampleDesc; public uint BufferUsage, BufferCount, Scaling, SwapEffect, AlphaMode, Flags; }
    [StructLayout(LayoutKind.Sequential)] internal struct D3D11_TEXTURE2D_DESC { public uint Width, Height, MipLevels, ArraySize, Format; public DXGI_SAMPLE_DESC SampleDesc; public uint Usage, BindFlags, CPUAccessFlags, MiscFlags; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_SAMPLER_DESC { public uint Filter, AddressU, AddressV, AddressW; public float MipLODBias; public uint MaxAnisotropy, ComparisonFunc; public fixed float BorderColor[4]; public float MinLOD, MaxLOD; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_BUFFER_DESC { public uint ByteWidth, Usage, BindFlags, CPUAccessFlags, MiscFlags, StructureByteStride; }
    [StructLayout(LayoutKind.Sequential)] private struct D3D11_VIEWPORT { public float TopLeftX, TopLeftY, Width, Height, MinDepth, MaxDepth; }
    [StructLayout(LayoutKind.Sequential)] private struct AspectConstants { public float ScaleX, ScaleY, Pad0, Pad1; }

    [DllImport("dxgi.dll")] internal static extern int CreateDXGIFactory1(in Guid riid, out IntPtr ppFactory);
    [DllImport("d3d11.dll")] internal static extern int D3D11CreateDevice(IntPtr pAdapter, uint driverType, IntPtr software, uint flags, uint* pFeatureLevels, uint featureLevels, uint sdkVersion, out IntPtr ppDevice, out uint pFeatureLevel, out IntPtr ppImmediateContext);
    [DllImport("d3dcompiler_47.dll")] private static extern int D3DCompile(byte* pSrcData, nuint srcDataSize, [MarshalAs(UnmanagedType.LPStr)] string? pSourceName, IntPtr pDefines, IntPtr pInclude, [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint, [MarshalAs(UnmanagedType.LPStr)] string pTarget, uint flags1, uint flags2, out IntPtr ppCode, out IntPtr ppErrorMsgs);
    [DllImport("kernel32.dll", SetLastError = true)] private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);
    [DllImport("kernel32.dll", SetLastError = true)] private static extern bool CloseHandle(IntPtr hObject);

    public IntPtr Factory2 { get; private set; }
    public IntPtr Adapter1 { get; private set; }
    public IntPtr Output1 { get; private set; }
    public IntPtr Device { get; private set; }
    public IntPtr Context { get; private set; }
    public string GpuName { get; private set; } = "Hardware GPU";
    public int OutputWidth { get; private set; }
    public int OutputHeight { get; private set; }
    public uint SwapWidth { get; private set; }
    public uint SwapHeight { get; private set; }
    public bool IsHwndMode { get; private set; }
    public bool AllowTearing { get; private set; }
    public bool Hdr10Requested { get; private set; }
    public bool IsHdr10Active { get; private set; }

    private IntPtr _swapChain1, _swapChain2, _waitable, _backBufferRtv;
    private IntPtr _vs, _ps, _sampler, _cb;
    private uint _swapFlags;
    private uint _desiredW = 1280, _desiredH = 720;
    private sealed record ResizeRequest(uint Width, uint Height);
    private ResizeRequest? _resizeRequest;
    private readonly object _renderLock = new();
    private readonly object _presentLifecycle = new();
    private AutoResetEvent? _presentWake;
    private Thread? _presentThread;
    private volatile bool _disposed;
    private volatile bool _paused;
    private int _forceRedrawOnResume;
    private int _resizeErrorReported;
    private Action<Exception>? _onResizeError;
    private IntPtr _hwnd;
    private readonly object _frameLock = new();
    private readonly SharedFrame?[] _frames = new SharedFrame?[2];
    private SharedFrame? _latestFrame;
    private IntPtr _copyDevice, _copyContext;
    private ulong _initialAdapterLuid, _copyAdapterLuid, _frameSequence;
    private long _presentedSize;
    private D3D11_TEXTURE2D_DESC _frameDescription;

    public bool IsPaused => _paused;
    internal event Action<double>? FramePresented;

    internal (uint Width, uint Height) PresentedVideoSize
    {
        get
        {
            long size = Volatile.Read(ref _presentedSize);
            return ((uint)(size >> 32), unchecked((uint)size));
        }
    }

    private sealed class SharedFrame
    {
        public IntPtr Texture, CopyMutex, Handle, RenderSrv, RenderMutex;
        public uint Width, Height;

        public void ReleaseRenderView()
        {
            if (RenderSrv != IntPtr.Zero) { Marshal.Release(RenderSrv); RenderSrv = IntPtr.Zero; }
            if (RenderMutex != IntPtr.Zero) { Marshal.Release(RenderMutex); RenderMutex = IntPtr.Zero; }
        }

        public void Release()
        {
            ReleaseRenderView();
            if (CopyMutex != IntPtr.Zero) Marshal.Release(CopyMutex);
            if (Texture != IntPtr.Zero) Marshal.Release(Texture);
        }
    }

    public static bool TryFindPrimaryHardwareOutput(
        out IntPtr factory2, out IntPtr adapter1, out IntPtr output1,
        out string gpuName, out int width, out int height, IntPtr monitor = default)
    {
        factory2 = adapter1 = output1 = IntPtr.Zero;
        gpuName = "Unknown GPU";
        width = height = 0;

        if (CreateDXGIFactory1(in IID_IDXGIFactory2, out factory2) < 0 || factory2 == IntPtr.Zero)
            return false;

        var fVtbl = VTable(factory2);
        var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)fVtbl[12];

        for (uint ai = 0; ; ai++)
        {
            IntPtr cand = IntPtr.Zero;
            if (enumAdapters1(factory2, ai, &cand) < 0 || cand == IntPtr.Zero) break;

            var aVtbl = VTable(cand);
            var getDesc1 = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)aVtbl[10];
            DXGI_ADAPTER_DESC1 ad = default;
            getDesc1(cand, &ad);
            if ((ad.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0)
            {
                Marshal.Release(cand);
                continue;
            }

            var enumOutputs = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)aVtbl[7];
            IntPtr outPtr = IntPtr.Zero;
            for (uint oi = 0; enumOutputs(cand, oi, &outPtr) >= 0 && outPtr != IntPtr.Zero; oi++)
            {
                if (Marshal.QueryInterface(outPtr, in IID_IDXGIOutput1, out IntPtr out1) == 0 && out1 != IntPtr.Zero)
                {
                    var oVtbl = VTable(out1);
                    var getOutDesc = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_OUTPUT_DESC*, int>)oVtbl[7];
                    DXGI_OUTPUT_DESC od = default;
                    if (getOutDesc(out1, &od) >= 0 && od.AttachedToDesktop != 0 &&
                        (monitor == IntPtr.Zero || od.Monitor == monitor))
                    {
                        adapter1 = cand;
                        output1 = out1;
                        gpuName = new string(ad.Description).TrimEnd('\0');
                        width = Math.Abs(od.Right - od.Left);
                        height = Math.Abs(od.Bottom - od.Top);
                        Marshal.Release(outPtr);
                        return true;
                    }
                    Marshal.Release(out1);
                }
                Marshal.Release(outPtr);
                outPtr = IntPtr.Zero;
            }
            Marshal.Release(cand);
        }

        Marshal.Release(factory2);
        factory2 = IntPtr.Zero;
        return false;
    }

    public void InitializeForHwnd(IntPtr hwnd, uint width, uint height, bool allowTearing, bool bindPrimaryOutput,
        bool videoSupport = false, bool enableHdr10 = false)
    {
        IsHwndMode = true;
        AllowTearing = allowTearing;
        Hdr10Requested = enableHdr10;
        IsHdr10Active = false;
        _hwnd = hwnd;
        _desiredW = Math.Max(64u, width);
        _desiredH = Math.Max(64u, height);

        try
        {
            InitDevice(bindPrimaryOutput, videoSupport);
            if (videoSupport) _initialAdapterLuid = GetAdapterLuid();

            _swapFlags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT |
                         (allowTearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0u);
            CreateSwapChain();
            CreatePipeline();
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    internal void ResetForReconnect()
    {
        lock (_renderLock)
        {
            if (_disposed) return;
            lock (_frameLock) ReleaseFrames();
            Volatile.Write(ref _presentedSize, 0);
            Volatile.Write(ref _resizeErrorReported, 0);
        }
    }

    public bool SetHdr10Enabled(bool enabled)
    {
        bool active;
        lock (_renderLock)
        {
            Hdr10Requested = enabled;
            if (_disposed || _swapChain1 == IntPtr.Zero || Device == IntPtr.Zero || Factory2 == IntPtr.Zero)
                return false;
            if (IsHdr10Active == enabled) return IsHdr10Active;
            ReleaseSwapChainOnly();
            CreateSwapChain();
            active = IsHdr10Active;
        }
        SignalPresent(startIfNeeded: false);
        return active;
    }

    internal void EnableIdleRedraw(Action<Exception> onError) => _onResizeError = onError;

    /// <summary>窗口最小化时暂停着色器绘制与交换链呈现，恢复后立即重绘最新帧。</summary>
    public void SetPaused(bool paused)
    {
        bool wasPaused = _paused;
        _paused = paused;
        if (wasPaused && !paused && !_disposed)
        {
            Volatile.Write(ref _forceRedrawOnResume, 1);
            bool hasFrame;
            lock (_frameLock) hasFrame = _latestFrame is not null;
            if (hasFrame) SignalPresent(startIfNeeded: true);
        }
    }

    public void RequestResize(uint width, uint height)
    {
        if (_disposed) return;
        Volatile.Write(ref _resizeRequest, new ResizeRequest(Math.Max(64u, width), Math.Max(64u, height)));
        if (!_paused) SignalPresent(startIfNeeded: false);
    }

    private void SignalPresent(bool startIfNeeded)
    {
        lock (_presentLifecycle)
        {
            if (_disposed) return;
            if (_presentThread is null && startIfNeeded)
            {
                var wake = new AutoResetEvent(false);
                try
                {
                    var thread = new Thread(() => PresentLoop(wake))
                    {
                        IsBackground = true,
                        Name = "KenFutRemote.D3D11Present",
                        Priority = ThreadPriority.AboveNormal,
                    };
                    thread.Start();
                    _presentThread = thread;
                    _presentWake = wake;
                }
                catch
                {
                    wake.Dispose();
                    throw;
                }
            }
            _presentWake?.Set();
        }
    }

    private void PresentLoop(AutoResetEvent wake)
    {
        ulong presentedSequence = 0;
        bool redraw = false;
        while (wake.WaitOne() && !_disposed)
        {
            if (_paused) continue;
            try
            {
                lock (_renderLock)
                {
                    if (_disposed) return;
                    if (_paused) continue;
                    if (Interlocked.Exchange(ref _forceRedrawOnResume, 0) != 0) redraw = true;
                    ulong luid;
                    lock (_frameLock) luid = _copyAdapterLuid;
                    if (luid != 0 && (Device == IntPtr.Zero || GetAdapterLuid() != luid))
                    {
                        RecreateOnAdapter(luid);
                    }
                    redraw |= ApplyPendingResize();
                    lock (_frameLock)
                        if (_latestFrame is null || (!redraw && presentedSequence == _frameSequence)) continue;
                    WaitFrameLatency(16);
                    if (_disposed) return;
                    if (_paused) continue;
                    IntPtr srv, mutex;
                    uint width, height;
                    ulong sequence;
                    lock (_frameLock)
                    {
                        if (_latestFrame is not { } frame || _copyAdapterLuid != luid) continue;
                        BindFrameForRendering(frame);
                        mutex = frame.RenderMutex;
                        if (!TryAcquireFrame(mutex))
                        {
                            wake.Set();
                            continue;
                        }
                        srv = frame.RenderSrv;
                        width = frame.Width;
                        height = frame.Height;
                        sequence = _frameSequence;
                        Marshal.AddRef(mutex);
                        Marshal.AddRef(srv);
                    }
                    long presentStart = Stopwatch.GetTimestamp();
                    try
                    {
                        Marshal.ThrowExceptionForHR(PresentSrv(srv, width, height, vsync: false, mutex: mutex));
                    }
                    finally
                    {
                        Marshal.Release(srv);
                        Marshal.Release(mutex);
                    }
                    if (!_paused)
                    {
                        double presentMs = (Stopwatch.GetTimestamp() - presentStart) * 1000.0 / Stopwatch.Frequency;
                        presentedSequence = sequence;
                        Volatile.Write(ref _presentedSize, ((long)width << 32) | height);
                        redraw = false;
                        FramePresented?.Invoke(presentMs);
                    }
                }
                Volatile.Write(ref _resizeErrorReported, 0);
            }
            catch (Exception error) { ReportPresentError(error); }
        }
    }

    private void ReportPresentError(Exception error)
    {
        Volatile.Write(ref _presentedSize, 0);
        if (_disposed || Interlocked.Exchange(ref _resizeErrorReported, 1) != 0) return;
        if (_onResizeError is { } report) report(error);
        else System.Diagnostics.Trace.TraceError(error.Message);
    }

    public bool ApplyPendingResize()
    {
        if (Interlocked.Exchange(ref _resizeRequest, null) is not { } requested) return false;
        _desiredW = requested.Width;
        _desiredH = requested.Height;
        if (_swapChain1 == IntPtr.Zero) return false;
        if (_desiredW == SwapWidth && _desiredH == SwapHeight) return true;

        var ctxVtbl = VTable(Context);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33])(Context, 0, null, IntPtr.Zero);
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }

        var scVtbl = VTable(_swapChain1);
        int result = ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, uint, uint, uint, int>)scVtbl[13])(
            _swapChain1, 0, _desiredW, _desiredH, DXGI_FORMAT_UNKNOWN, _swapFlags);
        if (result < 0)
        {
            CreateBackBufferRtv();
            throw new InvalidOperationException($"无法调整串流画面大小（0x{result:X8}）。");
        }
        SwapWidth = _desiredW;
        SwapHeight = _desiredH;
        CreateBackBufferRtv();
        return true;
    }

    public void WaitFrameLatency(uint timeoutMs = 32)
    {
        if (_waitable == IntPtr.Zero) return;
        uint status = WaitForSingleObject(_waitable, timeoutMs);
        if (status == uint.MaxValue) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        if (status != 0 && status != WAIT_TIMEOUT)
            throw new InvalidOperationException($"无法等待串流画面显示（0x{status:X8}）。");
    }

    public int PresentSrv(IntPtr srv, uint srcW, uint srcH, bool vsync = true) =>
        PresentSrv(srv, srcW, srcH, vsync, IntPtr.Zero);

    private int PresentSrv(IntPtr srv, uint srcW, uint srcH, bool vsync, IntPtr mutex)
    {
        if (_paused)
        {
            if (mutex != IntPtr.Zero) ReleaseFrame(mutex);
            return 0;
        }
        try
        {
            if (_backBufferRtv == IntPtr.Zero || srv == IntPtr.Zero || _swapChain1 == IntPtr.Zero) return -1;
            DrawSrv(srv, srcW, srcH);
        }
        finally
        {
            if (mutex != IntPtr.Zero)
            {
                ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(Context)[111])(Context);
                ReleaseFrame(mutex);
            }
        }
        if (_paused) return 0;
        uint syncInterval = (IsHwndMode && AllowTearing && !vsync) ? 0u : 1u;
        uint presentFlags = (syncInterval == 0u && AllowTearing) ? DXGI_PRESENT_ALLOW_TEARING : 0u;
        var scVtbl = VTable(_swapChain1);
        return ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, int>)scVtbl[8])(_swapChain1, syncInterval, presentFlags);
    }

    private void DrawSrv(IntPtr srv, uint srcW, uint srcH)
    {
        var ctxVtbl = VTable(Context);

        float srcAspect = (float)srcW / Math.Max(1u, srcH);
        float dstAspect = (float)SwapWidth / Math.Max(1u, SwapHeight);
        float ratio = dstAspect / srcAspect;
        var cb = new AspectConstants { ScaleX = ratio > 1.0f ? ratio : 1.0f, ScaleY = ratio > 1.0f ? 1.0f : 1.0f / ratio };

        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, IntPtr, void*, uint, uint, void>)ctxVtbl[48])(Context, _cb, 0, IntPtr.Zero, &cb, 0, 0);
        var vp = new D3D11_VIEWPORT { Width = SwapWidth, Height = SwapHeight, MinDepth = 0, MaxDepth = 1 };
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, D3D11_VIEWPORT*, void>)ctxVtbl[44])(Context, 1, &vp);
        IntPtr rtv = _backBufferRtv;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33])(Context, 1, &rtv, IntPtr.Zero);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, void>)ctxVtbl[24])(Context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[11])(Context, _vs, IntPtr.Zero, 0);
        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[9])(Context, _ps, IntPtr.Zero, 0);
        IntPtr cbPtr = _cb, srvPtr = srv, sampPtr = _sampler;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[16])(Context, 0, 1, &cbPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[8])(Context, 0, 1, &srvPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[10])(Context, 0, 1, &sampPtr);
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, void>)ctxVtbl[13])(Context, 3, 0);
        IntPtr nullSrv = IntPtr.Zero;
        ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[8])(Context, 0, 1, &nullSrv);
    }

    internal bool PresentRustDeskFrame(IntPtr sharedHandle, uint width, uint height, ulong adapterLuid)
    {
        if (_disposed) return false;
        if (_paused && Volatile.Read(ref _presentedSize) != 0) return true;
        lock (_frameLock)
        {
            if (_disposed) return false;
            if (_paused && _latestFrame is not null) return true;
            if (width == 0 || height == 0) throw new InvalidOperationException("远端画面尺寸无效。");
            ulong luid = adapterLuid != 0 ? adapterLuid : _initialAdapterLuid;
            EnsureCopyDevice(luid);
            IntPtr borrowed = OpenSharedTexture(_copyDevice, sharedHandle);
            try { if (!CacheFrame(borrowed, width, height)) return false; }
            finally { Marshal.Release(borrowed); }
        }
        if (!_paused) SignalPresent(startIfNeeded: true);
        return true;
    }

    private void EnsureCopyDevice(ulong luid)
    {
        if (_copyDevice != IntPtr.Zero && _copyAdapterLuid == luid) return;
        ReleaseCopyDevice();
        Marshal.ThrowExceptionForHR(CreateDXGIFactory1(in IID_IDXGIFactory2, out var factory));
        try
        {
            IntPtr adapter = FindAdapter(factory, luid, out _);
            try
            {
                // 共享纹理在独立的 D3D11 context 上复制。显示和调整窗口大小可同时进行。
                Marshal.ThrowExceptionForHR(D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN,
                    IntPtr.Zero, D3D11_CREATE_DEVICE_BGRA_SUPPORT, null, 0, D3D11_SDK_VERSION,
                    out _copyDevice, out _, out _copyContext));
                _copyAdapterLuid = luid;
            }
            finally { Marshal.Release(adapter); }
        }
        finally { Marshal.Release(factory); }
    }

    private static IntPtr OpenSharedTexture(IntPtr device, IntPtr sharedHandle)
    {
        var textureId = IID_ID3D11Texture2D;
        IntPtr texture = IntPtr.Zero;
        int result = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, Guid*, IntPtr*, int>)VTable(device)[28])(
            device, sharedHandle, &textureId, &texture);
        if (result < 0 || texture == IntPtr.Zero)
            throw new InvalidOperationException($"无法打开远端共享纹理（0x{result:X8}）。");
        return texture;
    }

    private bool CacheFrame(IntPtr texture, uint width, uint height)
    {
        var desc = default(D3D11_TEXTURE2D_DESC);
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, void>)VTable(texture)[10])(texture, &desc);
        desc.Usage = desc.CPUAccessFlags = 0;
        desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
        desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
        if (_frameDescription.Width != desc.Width || _frameDescription.Height != desc.Height ||
            _frameDescription.Format != desc.Format || _frameDescription.MipLevels != desc.MipLevels ||
            _frameDescription.ArraySize != desc.ArraySize || _frameDescription.SampleDesc.Count != desc.SampleDesc.Count ||
            _frameDescription.SampleDesc.Quality != desc.SampleDesc.Quality)
        {
            ReleaseFrames();
            _frameDescription = desc;
        }

        // 优先保留上一帧。显示线程可能正在读取其中一个纹理。
        int next = _latestFrame is not null && ReferenceEquals(_latestFrame, _frames[0]) ? 1 : 0;
        var frame = _frames[next] ??= CreateSharedFrame(desc);
        if (!TryAcquireFrame(frame.CopyMutex))
        {
            frame = _frames[1 - next] ??= CreateSharedFrame(desc);
            if (!TryAcquireFrame(frame.CopyMutex)) return false;
        }
        try
        {
            CopyTextureResource(_copyContext, frame.Texture, texture);
            ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(_copyContext)[111])(_copyContext);
        }
        finally { ReleaseFrame(frame.CopyMutex); }
        frame.Width = width;
        frame.Height = height;
        _latestFrame = frame;
        _frameSequence++;
        return true;
    }

    private SharedFrame CreateSharedFrame(D3D11_TEXTURE2D_DESC desc)
    {
        var frame = new SharedFrame();
        try
        {
            IntPtr texture = IntPtr.Zero;
            Marshal.ThrowExceptionForHR(
                ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, IntPtr, IntPtr*, int>)VTable(_copyDevice)[5])(
                    _copyDevice, &desc, IntPtr.Zero, &texture));
            frame.Texture = texture;
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(texture, in IID_IDXGIKeyedMutex, out frame.CopyMutex));
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(texture, in IID_IDXGIResource, out var resource));
            try
            {
                IntPtr handle = IntPtr.Zero;
                Marshal.ThrowExceptionForHR(
                    ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr*, int>)VTable(resource)[8])(resource, &handle));
                frame.Handle = handle;
            }
            finally { Marshal.Release(resource); }
            return frame;
        }
        catch
        {
            frame.Release();
            throw;
        }
    }

    private void BindFrameForRendering(SharedFrame frame)
    {
        if (frame.RenderSrv != IntPtr.Zero) return;
        IntPtr texture = OpenSharedTexture(Device, frame.Handle);
        try
        {
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(texture, in IID_IDXGIKeyedMutex, out frame.RenderMutex));
            IntPtr srv = IntPtr.Zero;
            Marshal.ThrowExceptionForHR(
                ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)VTable(Device)[7])(
                    Device, texture, IntPtr.Zero, &srv));
            frame.RenderSrv = srv;
        }
        catch
        {
            frame.ReleaseRenderView();
            throw;
        }
        finally { Marshal.Release(texture); }
    }

    private static bool TryAcquireFrame(IntPtr mutex)
    {
        int status = ((delegate* unmanaged[Stdcall]<IntPtr, ulong, uint, int>)VTable(mutex)[8])(mutex, 0, 0);
        if (status == WAIT_TIMEOUT) return false;
        if (status != 0) throw new InvalidOperationException($"无法访问串流画面纹理（0x{status:X8}）。");
        return true;
    }

    private static void ReleaseFrame(IntPtr mutex) => Marshal.ThrowExceptionForHR(
        ((delegate* unmanaged[Stdcall]<IntPtr, ulong, int>)VTable(mutex)[9])(mutex, 0));

    private void RecreateOnAdapter(ulong luid)
    {
        if (_failedAdapterLuid == luid && _adapterError is { } previousError)
            throw new InvalidOperationException(previousError.Message, previousError);
        try
        {
            ReleaseGraphics();
            InitDevice(bindPrimaryOutput: false, videoSupport: true, adapterLuid: luid);
            CreateSwapChain();
            CreatePipeline();
            _failedAdapterLuid = 0;
            _adapterError = null;
        }
        catch (Exception error)
        {
            ReleaseGraphics();
            _failedAdapterLuid = luid;
            var failure = new InvalidOperationException("无法使用远端解码所用的显卡，请检查显卡驱动后重新连接。", error);
            _adapterError = failure;
            throw failure;
        }
    }

    private ulong GetAdapterLuid()
    {
        if (_adapterLuid is { } current) return current;
        Marshal.ThrowExceptionForHR(Marshal.QueryInterface(Device, in IID_IDXGIDevice, out IntPtr dxgiDevice));
        IntPtr adapter = IntPtr.Zero, adapter1 = IntPtr.Zero;
        try
        {
            Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<IntPtr, IntPtr*, int>)VTable(dxgiDevice)[7])(
                dxgiDevice, &adapter));
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(adapter, in IID_IDXGIAdapter1, out adapter1));
            DXGI_ADAPTER_DESC1 description = default;
            Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)VTable(adapter1)[10])(
                adapter1, &description));
            ulong luid = unchecked((ulong)description.AdapterLuid);
            _adapterLuid = luid;
            return luid;
        }
        finally
        {
            if (adapter1 != IntPtr.Zero) Marshal.Release(adapter1);
            if (adapter != IntPtr.Zero) Marshal.Release(adapter);
            Marshal.Release(dxgiDevice);
        }
    }

    public (IntPtr Tex, IntPtr Srv) CreateBgraTextureWithSrv(uint width, uint height, bool renderTarget)
    {
        var desc = new D3D11_TEXTURE2D_DESC
        {
            Width = width,
            Height = height,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1 },
            BindFlags = D3D11_BIND_SHADER_RESOURCE | (renderTarget ? D3D11_BIND_RENDER_TARGET : 0u),
        };
        var devVtbl = VTable(Device);
        IntPtr tex = IntPtr.Zero, srv = IntPtr.Zero;
        if (((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, IntPtr, IntPtr*, int>)devVtbl[5])(Device, &desc, IntPtr.Zero, &tex) >= 0 && tex != IntPtr.Zero)
        {
            if (((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[7])(Device, tex, IntPtr.Zero, &srv) >= 0)
            {
                return (tex, srv);
            }
            Marshal.Release(tex);
        }
        return (IntPtr.Zero, IntPtr.Zero);
    }

    /// <summary>按源纹理的尺寸与格式建一张离屏纹理，供静态画面缓存这类整块拷贝场景使用。</summary>
    internal static unsafe bool TryCreateCopyTarget(IntPtr device, IntPtr srcTex, out IntPtr target)
    {
        target = IntPtr.Zero;
        var srcDesc = default(D3D11_TEXTURE2D_DESC);
        // ID3D11Texture2D::GetDesc 在整个继承链上排在虚表槽位 10。
        ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, void>)VTable(srcTex)[10])(srcTex, &srcDesc);
        if (srcDesc.Width < 2 || srcDesc.Height < 2) return false;

        var desc = new D3D11_TEXTURE2D_DESC
        {
            Width = srcDesc.Width,
            Height = srcDesc.Height,
            MipLevels = 1,
            ArraySize = 1,
            Format = srcDesc.Format,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1 },
            // D3D11_USAGE_DEFAULT 才能用 CopyResource 从桌面复制纹理里整块拷贝。
            Usage = 0,
            BindFlags = D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
        };
        IntPtr created = IntPtr.Zero;
        // ID3D11Device::CreateTexture2D 在虚表槽位 5。
        int hr = ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, IntPtr, IntPtr*, int>)VTable(device)[5])(
            device, &desc, IntPtr.Zero, &created);
        if (hr < 0 || created == IntPtr.Zero) return false;
        target = created;
        return true;
    }

    /// <summary>ID3D11DeviceContext::CopyResource（虚表槽位 47）整块拷贝纹理内容。</summary>
    internal static unsafe void CopyTextureResource(IntPtr context, IntPtr dst, IntPtr src) =>
        ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, void>)VTable(context)[47])(context, dst, src);

    private static IntPtr* VTable(IntPtr instance) => ((IntPtr**)instance)[0];

    private void InitDevice(bool bindPrimaryOutput, bool videoSupport, ulong adapterLuid = 0)
    {
        uint flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | (videoSupport ? D3D11_CREATE_DEVICE_VIDEO_SUPPORT : 0u);
        uint* levels = stackalloc uint[] { 0xb100, 0xb000, 0xa100, 0xa000 };

        if (bindPrimaryOutput)
        {
            if (!TryFindPrimaryHardwareOutput(out var f2, out var a1, out var o1, out string name, out int w, out int h))
                throw new InvalidOperationException("未找到挂载桌面的硬件显卡输出（IDXGIOutput1）。");
            Factory2 = f2; Adapter1 = a1; Output1 = o1; GpuName = name; OutputWidth = w; OutputHeight = h;
            if (D3D11CreateDevice(Adapter1, D3D_DRIVER_TYPE_UNKNOWN, IntPtr.Zero, flags, levels, 4, D3D11_SDK_VERSION, out var dev, out _, out var ctx) < 0 || dev == IntPtr.Zero)
                throw new InvalidOperationException($"D3D11CreateDevice on {GpuName} failed");
            Device = dev; Context = ctx;
        }
        else
        {
            if (CreateDXGIFactory1(in IID_IDXGIFactory2, out var f2) < 0 || f2 == IntPtr.Zero)
                throw new InvalidOperationException("CreateDXGIFactory1 failed");
            Factory2 = f2;
            if (adapterLuid != 0)
            {
                Adapter1 = FindAdapter(f2, adapterLuid, out string name);
                GpuName = name;
            }
            uint driverType = Adapter1 == IntPtr.Zero ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_UNKNOWN;
            int result = D3D11CreateDevice(Adapter1, driverType, IntPtr.Zero, flags, levels, 2,
                D3D11_SDK_VERSION, out var dev, out _, out var ctx);
            if (result < 0 || dev == IntPtr.Zero)
                throw new InvalidOperationException($"无法创建设备 {GpuName}（0x{result:X8}）。");
            Device = dev; Context = ctx;
            if (adapterLuid != 0) _adapterLuid = adapterLuid;
        }
    }

    private static IntPtr FindAdapter(IntPtr factory, ulong luid, out string name)
    {
        var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)VTable(factory)[12];
        for (uint index = 0; ; index++)
        {
            IntPtr adapter = IntPtr.Zero;
            int result = enumAdapters1(factory, index, &adapter);
            if (result == DXGI_ERROR_NOT_FOUND)
                throw new InvalidOperationException("DXGI 未找到远端解码所用的显卡。");
            Marshal.ThrowExceptionForHR(result);
            bool keep = false;
            try
            {
                DXGI_ADAPTER_DESC1 desc = default;
                var getDesc1 = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)VTable(adapter)[10];
                Marshal.ThrowExceptionForHR(getDesc1(adapter, &desc));
                if (unchecked((ulong)desc.AdapterLuid) != luid) continue;
                name = new string(desc.Description).TrimEnd('\0');
                keep = true;
                return adapter;
            }
            finally
            {
                if (!keep) Marshal.Release(adapter);
            }
        }
    }

    private void CreateSwapChain()
    {
        var fVtbl = VTable(Factory2);
        IsHdr10Active = false;
        IntPtr swapChain = Hdr10Requested ? TryCreateHdr10SwapChain(fVtbl) : IntPtr.Zero;
        if (swapChain != IntPtr.Zero)
        {
            IsHdr10Active = true;
        }
        else
        {
            var desc = MakeSwapDesc(_desiredW, _desiredH, DXGI_FORMAT_B8G8R8A8_UNORM, _swapFlags);
            int result = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, DXGI_SWAP_CHAIN_DESC1*, IntPtr, IntPtr, IntPtr*, int>)fVtbl[15])(
                Factory2, Device, _hwnd, &desc, IntPtr.Zero, IntPtr.Zero, &swapChain);
            if (result < 0 || swapChain == IntPtr.Zero)
                throw new InvalidOperationException($"无法创建串流交换链（0x{result:X8}）。");
        }
        _swapChain1 = swapChain;
        Marshal.ThrowExceptionForHR(
            ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, int>)fVtbl[8])(Factory2, _hwnd, DXGI_MWA_NO_ALT_ENTER));
        InitSwapChain2(_desiredW, _desiredH);
    }

    private IntPtr TryCreateHdr10SwapChain(IntPtr* fVtbl)
    {
        var desc = MakeSwapDesc(_desiredW, _desiredH, DXGI_FORMAT_R10G10B10A2_UNORM, _swapFlags);
        IntPtr swapChain = IntPtr.Zero;
        int hr = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, DXGI_SWAP_CHAIN_DESC1*, IntPtr, IntPtr, IntPtr*, int>)fVtbl[15])(
            Factory2, Device, _hwnd, &desc, IntPtr.Zero, IntPtr.Zero, &swapChain);
        if (hr < 0 || swapChain == IntPtr.Zero) return IntPtr.Zero;

        IntPtr swapChain3 = IntPtr.Zero;
        try
        {
            if (Marshal.QueryInterface(swapChain, in IID_IDXGISwapChain3, out swapChain3) == 0 && swapChain3 != IntPtr.Zero)
            {
                var sc3Vtbl = VTable(swapChain3);
                uint support = 0;
                // IDXGISwapChain3::CheckColorSpaceSupport（虚表槽位 37）与 SetColorSpace1（虚表槽位 38）。
                int checkHr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, uint*, int>)sc3Vtbl[37])(
                    swapChain3, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, &support);
                if (checkHr >= 0 && (support & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT) != 0)
                {
                    int setHr = ((delegate* unmanaged[Stdcall]<IntPtr, uint, int>)sc3Vtbl[38])(
                        swapChain3, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                    if (setHr >= 0) return swapChain;
                }
            }
        }
        finally
        {
            if (swapChain3 != IntPtr.Zero) Marshal.Release(swapChain3);
        }

        // 显示器或显卡不支持 HDR10 时释放交换链并刷新上下文，回退到标准 8-bit BGRA。
        Marshal.Release(swapChain);
        if (Context != IntPtr.Zero)
            ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(Context)[111])(Context);
        return IntPtr.Zero;
    }

    private void ReleaseSwapChainOnly()
    {
        if (Context != IntPtr.Zero)
            ((delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)VTable(Context)[33])(Context, 0, null, IntPtr.Zero);
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        if (_waitable != IntPtr.Zero)
        {
            if (!CloseHandle(_waitable))
                System.Diagnostics.Trace.TraceError(new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error()).Message);
            _waitable = IntPtr.Zero;
        }
        if (_swapChain2 != IntPtr.Zero) { Marshal.Release(_swapChain2); _swapChain2 = IntPtr.Zero; }
        if (_swapChain1 != IntPtr.Zero) { Marshal.Release(_swapChain1); _swapChain1 = IntPtr.Zero; }
        if (Context != IntPtr.Zero)
            ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(Context)[111])(Context);
        IsHdr10Active = false;
    }

    private static DXGI_SWAP_CHAIN_DESC1 MakeSwapDesc(uint w, uint h, uint format, uint flags) => new()
    {
        Width = w, Height = h, Format = format,
        SampleDesc = new DXGI_SAMPLE_DESC { Count = 1 },
        BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount = 2,
        Scaling = DXGI_SCALING_STRETCH, SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode = DXGI_ALPHA_MODE_IGNORE, Flags = flags,
    };

    private void InitSwapChain2(uint w, uint h)
    {
        Marshal.ThrowExceptionForHR(Marshal.QueryInterface(_swapChain1, in IID_IDXGISwapChain2, out _swapChain2));
        var sc2Vtbl = VTable(_swapChain2);
        Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<IntPtr, uint, int>)sc2Vtbl[31])(_swapChain2, 1));
        _waitable = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)sc2Vtbl[33])(_swapChain2);
        if (_waitable == IntPtr.Zero) throw new InvalidOperationException("无法等待串流画面显示。");
        SwapWidth = w;
        SwapHeight = h;
        CreateBackBufferRtv();
    }

    private void CreateBackBufferRtv()
    {
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        var scVtbl = VTable(_swapChain1);
        Guid texIid = IID_ID3D11Texture2D;
        IntPtr backTex = IntPtr.Zero;
        Marshal.ThrowExceptionForHR(
            ((delegate* unmanaged[Stdcall]<IntPtr, uint, Guid*, IntPtr*, int>)scVtbl[9])(_swapChain1, 0, &texIid, &backTex));
        try
        {
            var devVtbl = VTable(Device);
            IntPtr rtv = IntPtr.Zero;
            Marshal.ThrowExceptionForHR(
                ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[9])(Device, backTex, IntPtr.Zero, &rtv));
            _backBufferRtv = rtv;
        }
        finally { Marshal.Release(backTex); }
    }

    private void CreatePipeline()
    {
        byte[] src = Encoding.UTF8.GetBytes(HlslSource);
        _vs = CreateShader(src, "VSMain", "vs_5_0", 12);
        _ps = CreateShader(src, "PSMain", "ps_5_0", 15);
        var devVtbl = VTable(Device);
        var sampDesc = new D3D11_SAMPLER_DESC
        {
            Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU = D3D11_TEXTURE_ADDRESS_CLAMP, AddressV = D3D11_TEXTURE_ADDRESS_CLAMP, AddressW = D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy = 1, ComparisonFunc = D3D11_COMPARISON_NEVER, MaxLOD = float.MaxValue,
        };
        IntPtr samp = IntPtr.Zero;
        Marshal.ThrowExceptionForHR(
            ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_SAMPLER_DESC*, IntPtr*, int>)devVtbl[23])(Device, &sampDesc, &samp));
        _sampler = samp;

        var cbDesc = new D3D11_BUFFER_DESC { ByteWidth = (uint)sizeof(AspectConstants), BindFlags = D3D11_BIND_CONSTANT_BUFFER };
        IntPtr cb = IntPtr.Zero;
        Marshal.ThrowExceptionForHR(
            ((delegate* unmanaged[Stdcall]<IntPtr, D3D11_BUFFER_DESC*, IntPtr, IntPtr*, int>)devVtbl[3])(Device, &cbDesc, IntPtr.Zero, &cb));
        _cb = cb;
    }

    private IntPtr CreateShader(byte[] source, string entryPoint, string target, int deviceSlot)
    {
        fixed (byte* code = source)
        {
            int result = D3DCompile(code, (nuint)source.Length, "kfr_surface.hlsl", IntPtr.Zero,
                IntPtr.Zero, entryPoint, target, 0, 0, out IntPtr blob, out IntPtr errors);
            if (errors != IntPtr.Zero) Marshal.Release(errors);
            try
            {
                Marshal.ThrowExceptionForHR(result);
                var blobVtbl = VTable(blob);
                IntPtr buffer = ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)blobVtbl[3])(blob);
                nuint length = ((delegate* unmanaged[Stdcall]<IntPtr, nuint>)blobVtbl[4])(blob);
                IntPtr shader = IntPtr.Zero;
                Marshal.ThrowExceptionForHR(
                    ((delegate* unmanaged[Stdcall]<IntPtr, IntPtr, nuint, IntPtr, IntPtr*, int>)VTable(Device)[deviceSlot])(
                        Device, buffer, length, IntPtr.Zero, &shader));
                return shader;
            }
            finally { if (blob != IntPtr.Zero) Marshal.Release(blob); }
        }
    }

    public void Dispose()
    {
        Thread? presentThread;
        lock (_presentLifecycle)
        {
            if (_disposed) return;
            _disposed = true;
            presentThread = _presentThread;
            _presentWake?.Set();
        }
        presentThread?.Join();
        try
        {
            lock (_renderLock)
            {
                lock (_frameLock) ReleaseCopyDevice();
                ReleaseGraphics();
            }
        }
        finally { _presentWake?.Dispose(); }
    }

    private void ReleaseFrames()
    {
        for (int i = 0; i < _frames.Length; i++)
        {
            _frames[i]?.Release();
            _frames[i] = null;
        }
        _latestFrame = null;
    }

    private void ReleaseCopyDevice()
    {
        ReleaseFrames();
        if (_copyContext != IntPtr.Zero) { Marshal.Release(_copyContext); _copyContext = IntPtr.Zero; }
        if (_copyDevice != IntPtr.Zero) { Marshal.Release(_copyDevice); _copyDevice = IntPtr.Zero; }
        _copyAdapterLuid = 0;
    }

    private void ReleaseGraphics()
    {
        Volatile.Write(ref _presentedSize, 0);
        _adapterLuid = null;
        if (Context != IntPtr.Zero)
            ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(Context)[110])(Context);
        if (_cb != IntPtr.Zero) { Marshal.Release(_cb); _cb = IntPtr.Zero; }
        if (_sampler != IntPtr.Zero) { Marshal.Release(_sampler); _sampler = IntPtr.Zero; }
        if (_ps != IntPtr.Zero) { Marshal.Release(_ps); _ps = IntPtr.Zero; }
        if (_vs != IntPtr.Zero) { Marshal.Release(_vs); _vs = IntPtr.Zero; }
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        if (_waitable != IntPtr.Zero)
        {
            if (!CloseHandle(_waitable))
                System.Diagnostics.Trace.TraceError(new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error()).Message);
            _waitable = IntPtr.Zero;
        }
        if (_swapChain2 != IntPtr.Zero) { Marshal.Release(_swapChain2); _swapChain2 = IntPtr.Zero; }
        if (_swapChain1 != IntPtr.Zero) { Marshal.Release(_swapChain1); _swapChain1 = IntPtr.Zero; }
        if (Context != IntPtr.Zero)
        {
            // DXGI 需要先释放并刷新旧的 Flip Model 交换链，才能在同一个 HWND 上创建新的交换链。
            ((delegate* unmanaged[Stdcall]<IntPtr, void>)VTable(Context)[111])(Context);
            Marshal.Release(Context);
            Context = IntPtr.Zero;
        }
        if (Device != IntPtr.Zero) { Marshal.Release(Device); Device = IntPtr.Zero; }
        if (Output1 != IntPtr.Zero) { Marshal.Release(Output1); Output1 = IntPtr.Zero; }
        if (Adapter1 != IntPtr.Zero) { Marshal.Release(Adapter1); Adapter1 = IntPtr.Zero; }
        if (Factory2 != IntPtr.Zero) { Marshal.Release(Factory2); Factory2 = IntPtr.Zero; }
    }
}
