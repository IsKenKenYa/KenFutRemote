// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Real Zero-Copy GPU local screen loopback:
//   IDXGIOutput1::DuplicateOutput -> Intel Arc / Hardware ID3D11Texture2D -> D3D11 Aspect-Fit Blit -> DXGI FLIP_DISCARD SwapChain
// Supports both WinUI 3 SwapChainPanel (CreateSwapChainForComposition) and independent Win32 HWND (CreateSwapChainForHwnd DirectFlip).

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;

namespace KenFutRemote.WinUI.Rendering;

public readonly record struct LoopbackTelemetry(
    double CaptureFps,
    double RenderFps,
    double CaptureMs,
    double RenderMs,
    uint DroppedFrames,
    int CaptureWidth,
    int CaptureHeight,
    string PixelFormat,
    string GpuName,
    string PresentPath);

public sealed unsafe class D3D11ZeroCopyLoopback : IDisposable
{
    private static readonly Guid IID_IDXGIFactory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");
    private static readonly Guid IID_IDXGIOutput1 = new("00cddea8-939b-4b83-a340-a685226666cc");
    private static readonly Guid IID_IDXGISwapChain2 = new("a8be2ac4-199f-4946-b331-79599fb98de7");
    private static readonly Guid IID_ID3D11Texture2D = new("6f15aaf2-d208-4e89-9ab4-489535d34f9c");
    private static readonly Guid IID_ISwapChainPanelNative = new("63aad0b8-7c24-40ff-85a8-640d944cc325");

    private const uint D3D_DRIVER_TYPE_UNKNOWN = 0;
    private const uint D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20;
    private const uint D3D11_SDK_VERSION = 7;
    private const uint DXGI_FORMAT_B8G8R8A8_UNORM = 87;
    private const uint DXGI_FORMAT_UNKNOWN = 0;
    private const uint DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20;
    private const uint DXGI_SCALING_STRETCH = 0;
    private const uint DXGI_SWAP_EFFECT_FLIP_DISCARD = 4;
    private const uint DXGI_ALPHA_MODE_IGNORE = 3;
    private const uint DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT = 64;
    private const uint DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING = 2048;
    private const uint DXGI_PRESENT_ALLOW_TEARING = 0x00000200;
    private const uint DXGI_MWA_NO_ALT_ENTER = 2;
    private const uint DXGI_ADAPTER_FLAG_SOFTWARE = 2;

    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);
    private const int DXGI_STATUS_OCCLUDED = 0x087A0001;

    private const uint D3D11_BIND_SHADER_RESOURCE = 0x8;
    private const uint D3D11_BIND_CONSTANT_BUFFER = 0x4;
    private const uint D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST = 4;
    private const uint D3D11_FILTER_MIN_MAG_MIP_LINEAR = 0x15;
    private const uint D3D11_TEXTURE_ADDRESS_CLAMP = 3;
    private const uint D3D11_COMPARISON_NEVER = 1;

    private const string HlslSource = """
        cbuffer AspectCB : register(b0)
        {
            float2 sourceScale;
            float2 padding;
        };
        Texture2D desktopTex : register(t0);
        SamplerState linearSampler : register(s0);

        struct VSOut
        {
            float4 pos : SV_Position;
            float2 uv  : TEXCOORD0;
        };

        VSOut VSMain(uint id : SV_VertexID)
        {
            VSOut o;
            o.uv = float2((id << 1) & 2, id & 2);
            o.pos = float4(o.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
            return o;
        }

        float4 PSMain(VSOut i) : SV_Target
        {
            float2 sampleUV = (i.uv - 0.5) * sourceScale + 0.5;
            if (any(sampleUV < 0.0) || any(sampleUV > 1.0))
            {
                return float4(0.04, 0.05, 0.07, 1.0);
            }
            float3 rgb = desktopTex.SampleLevel(linearSampler, sampleUV, 0).rgb;
            return float4(rgb, 1.0);
        }
        """;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DXGI_ADAPTER_DESC1
    {
        public fixed char Description[128];
        public uint VendorId;
        public uint DeviceId;
        public uint SubSysId;
        public uint Revision;
        public nuint DedicatedVideoMemory;
        public nuint DedicatedSystemMemory;
        public nuint SharedSystemMemory;
        public long AdapterLuid;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DXGI_OUTPUT_DESC
    {
        public fixed char DeviceName[32];
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
        public int AttachedToDesktop;
        public uint Rotation;
        public IntPtr Monitor;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_SAMPLE_DESC
    {
        public uint Count;
        public uint Quality;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_SWAP_CHAIN_DESC1
    {
        public uint Width;
        public uint Height;
        public uint Format;
        public int Stereo;
        public DXGI_SAMPLE_DESC SampleDesc;
        public uint BufferUsage;
        public uint BufferCount;
        public uint Scaling;
        public uint SwapEffect;
        public uint AlphaMode;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_MATRIX_3X2_F
    {
        public float _11, _12, _21, _22, _31, _32;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DXGI_OUTDUPL_FRAME_INFO
    {
        public long LastPresentTime;
        public long LastMouseUpdateTime;
        public uint AccumulatedFrames;
        public int RectsCoalesced;
        public int ProtectedContentMaskedOut;
        public int PointerPosX;
        public int PointerPosY;
        public int PointerVisible;
        public uint TotalMetadataBufferSize;
        public uint PointerShapeBufferSize;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct D3D11_TEXTURE2D_DESC
    {
        public uint Width;
        public uint Height;
        public uint MipLevels;
        public uint ArraySize;
        public uint Format;
        public DXGI_SAMPLE_DESC SampleDesc;
        public uint Usage;
        public uint BindFlags;
        public uint CPUAccessFlags;
        public uint MiscFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct D3D11_SAMPLER_DESC
    {
        public uint Filter;
        public uint AddressU;
        public uint AddressV;
        public uint AddressW;
        public float MipLODBias;
        public uint MaxAnisotropy;
        public uint ComparisonFunc;
        public fixed float BorderColor[4];
        public float MinLOD;
        public float MaxLOD;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct D3D11_BUFFER_DESC
    {
        public uint ByteWidth;
        public uint Usage;
        public uint BindFlags;
        public uint CPUAccessFlags;
        public uint MiscFlags;
        public uint StructureByteStride;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct D3D11_VIEWPORT
    {
        public float TopLeftX;
        public float TopLeftY;
        public float Width;
        public float Height;
        public float MinDepth;
        public float MaxDepth;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct AspectConstants
    {
        public float ScaleX;
        public float ScaleY;
        public float Pad0;
        public float Pad1;
    }

    [DllImport("dxgi.dll")]
    private static extern int CreateDXGIFactory1(in Guid riid, out IntPtr ppFactory);

    [DllImport("d3d11.dll")]
    private static extern int D3D11CreateDevice(
        IntPtr pAdapter,
        uint driverType,
        IntPtr software,
        uint flags,
        uint* pFeatureLevels,
        uint featureLevels,
        uint sdkVersion,
        out IntPtr ppDevice,
        out uint pFeatureLevel,
        out IntPtr ppImmediateContext);

    [DllImport("d3dcompiler_47.dll")]
    private static extern int D3DCompile(
        byte* pSrcData,
        nuint srcDataSize,
        [MarshalAs(UnmanagedType.LPStr)] string? pSourceName,
        IntPtr pDefines,
        IntPtr pInclude,
        [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint,
        [MarshalAs(UnmanagedType.LPStr)] string pTarget,
        uint flags1,
        uint flags2,
        out IntPtr ppCode,
        out IntPtr ppErrorMsgs);

    [DllImport("kernel32.dll")]
    private static extern uint WaitForSingleObject(IntPtr hHandle, uint dwMilliseconds);

    [DllImport("kernel32.dll")]
    private static extern bool CloseHandle(IntPtr hObject);

    private readonly object _resizeLock = new();
    private volatile bool _running;
    private Thread? _renderThread;

    private uint _desiredWidth = 1280;
    private uint _desiredHeight = 720;
    private float _scaleX = 1.0f;
    private float _scaleY = 1.0f;
    private bool _resizePending;
    private int _targetFps = 120;
    private bool _isHwndMode;
    private bool _allowTearing;

    private IntPtr _factory2;
    private IntPtr _adapter1;
    private IntPtr _output1;
    private IntPtr _device;
    private IntPtr _context;
    private IntPtr _duplication;
    private IntPtr _swapChain1;
    private IntPtr _swapChain2;
    private IntPtr _waitableHandle;
    private IntPtr _backBufferRtv;

    private IntPtr _vs;
    private IntPtr _ps;
    private IntPtr _sampler;
    private IntPtr _constantBuffer;

    private IntPtr _cachedDesktopTex;
    private IntPtr _cachedDesktopSrv;
    private uint _cachedTexW;
    private uint _cachedTexH;
    private uint _cachedTexFmt;

    private uint _swapWidth;
    private uint _swapHeight;
    private uint _swapFlags;

    public string GpuName { get; private set; } = "Unknown GPU";
    public int CaptureWidth { get; private set; }
    public int CaptureHeight { get; private set; }
    public string PresentPath => _isHwndMode
        ? (_allowTearing ? "DirectFlip HWND (FLIP_DISCARD + Tearing)" : "DirectFlip HWND (FLIP_DISCARD)")
        : "Zero-Copy D3D11 (FLIP_DISCARD)";

    public event Action<LoopbackTelemetry>? TelemetryUpdated;
    public event Action<string>? ErrorOccurred;

    /// <summary>
    /// Initializes D3D11 + DXGI Desktop Duplication on the GPU owning the primary desktop output,
    /// creates a FLIP_DISCARD composition swapchain, and binds it to a WinUI 3 SwapChainPanel.
    /// Must be called on the UI thread (for ISwapChainPanelNative::SetSwapChain), then starts background loop.
    /// </summary>
    public void StartForSwapChainPanel(
        Microsoft.UI.Xaml.Controls.SwapChainPanel panel,
        uint initialWidth,
        uint initialHeight,
        float compositionScaleX,
        float compositionScaleY,
        int targetFps)
    {
        _isHwndMode = false;
        _targetFps = Math.Clamp(targetFps, 30, 240);
        _desiredWidth = Math.Max(64, initialWidth);
        _desiredHeight = Math.Max(64, initialHeight);
        _scaleX = compositionScaleX > 0 ? compositionScaleX : 1.0f;
        _scaleY = compositionScaleY > 0 ? compositionScaleY : 1.0f;

        InitDeviceAndOutput();
        CreateCompositionSwapChain(_desiredWidth, _desiredHeight);

        // Bind IDXGISwapChain1 to WinUI 3 SwapChainPanel via ISwapChainPanelNative::SetSwapChain (vtable slot 3)
        IntPtr panelUnknown = WinRT.MarshalInspectable<Microsoft.UI.Xaml.Controls.SwapChainPanel>.FromManaged(panel);
        try
        {
            int qiHr = Marshal.QueryInterface(panelUnknown, in IID_ISwapChainPanelNative, out IntPtr nativePanel);
            if (qiHr < 0 || nativePanel == IntPtr.Zero)
            {
                throw new InvalidOperationException($"QueryInterface(ISwapChainPanelNative) failed: 0x{qiHr:X8}");
            }
            try
            {
                var vtbl = *(IntPtr**)nativePanel;
                var setSwapChain = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, int>)vtbl[3];
                int hr = setSwapChain(nativePanel, _swapChain1);
                if (hr < 0)
                {
                    throw new InvalidOperationException($"ISwapChainPanelNative::SetSwapChain failed: 0x{hr:X8}");
                }
            }
            finally
            {
                Marshal.Release(nativePanel);
            }
        }
        finally
        {
            Marshal.Release(panelUnknown);
        }

        ApplyCompositionScaleTransform(_scaleX, _scaleY);
        CreateShadersAndPipeline();
        StartLoopThread();
    }

    /// <summary>
    /// Initializes D3D11 + DXGI Desktop Duplication + FLIP_DISCARD SwapChain directly on an independent Win32 HWND
    /// (zero XAML composition overhead, preserving DirectFlip / Independent Flip).
    /// </summary>
    public void StartForHwnd(IntPtr hwnd, uint initialWidth, uint initialHeight, int targetFps, bool allowTearing)
    {
        _isHwndMode = true;
        _allowTearing = allowTearing;
        _targetFps = Math.Clamp(targetFps, 30, 240);
        _desiredWidth = Math.Max(64, initialWidth);
        _desiredHeight = Math.Max(64, initialHeight);

        InitDeviceAndOutput();
        CreateHwndSwapChain(hwnd, _desiredWidth, _desiredHeight);
        CreateShadersAndPipeline();
        StartLoopThread();
    }

    public void RequestResize(uint pixelWidth, uint pixelHeight, float scaleX = 1.0f, float scaleY = 1.0f)
    {
        lock (_resizeLock)
        {
            _desiredWidth = Math.Max(64, pixelWidth);
            _desiredHeight = Math.Max(64, pixelHeight);
            _scaleX = scaleX > 0 ? scaleX : 1.0f;
            _scaleY = scaleY > 0 ? scaleY : 1.0f;
            _resizePending = true;
        }
    }

    public void UpdateTargetFps(int fps)
    {
        _targetFps = Math.Clamp(fps, 30, 240);
    }

    public void Stop()
    {
        _running = false;
        var t = _renderThread;
        _renderThread = null;
        if (t is not null && t.IsAlive && t != Thread.CurrentThread)
        {
            t.Join(1500);
        }
        ReleaseAllCom();
    }

    public void Dispose()
    {
        Stop();
    }

    // MARK: - Device, Output & SwapChain Initialization

    private void InitDeviceAndOutput()
    {
        int hr = CreateDXGIFactory1(in IID_IDXGIFactory2, out _factory2);
        if (hr < 0 || _factory2 == IntPtr.Zero)
        {
            throw new InvalidOperationException($"CreateDXGIFactory1(IDXGIFactory2) failed: 0x{hr:X8}");
        }

        // Find the hardware adapter (e.g. Intel Arc B580) that owns an active desktop output
        var factoryVtbl = *(IntPtr**)_factory2;
        var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)factoryVtbl[12];

        for (uint ai = 0; ; ai++)
        {
            IntPtr adapter = IntPtr.Zero;
            if (enumAdapters1(_factory2, ai, &adapter) < 0 || adapter == IntPtr.Zero)
            {
                break;
            }

            var adapterVtbl = *(IntPtr**)adapter;
            var getDesc1 = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)adapterVtbl[10];
            DXGI_ADAPTER_DESC1 aDesc = default;
            getDesc1(adapter, &aDesc);

            if ((aDesc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0)
            {
                Marshal.Release(adapter);
                continue;
            }

            // IDXGIAdapter::EnumOutputs is vtable slot 7
            var enumOutputs = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)adapterVtbl[7];
            IntPtr output = IntPtr.Zero;
            for (uint oi = 0; enumOutputs(adapter, oi, &output) >= 0 && output != IntPtr.Zero; oi++)
            {
                if (Marshal.QueryInterface(output, in IID_IDXGIOutput1, out IntPtr output1) == 0 && output1 != IntPtr.Zero)
                {
                    var outVtbl = *(IntPtr**)output1;
                    var getOutDesc = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_OUTPUT_DESC*, int>)outVtbl[7];
                    DXGI_OUTPUT_DESC oDesc = default;
                    if (getOutDesc(output1, &oDesc) >= 0 && oDesc.AttachedToDesktop != 0)
                    {
                        _adapter1 = adapter;
                        _output1 = output1;
                        GpuName = new string(aDesc.Description).TrimEnd('\0');
                        CaptureWidth = Math.Abs(oDesc.Right - oDesc.Left);
                        CaptureHeight = Math.Abs(oDesc.Bottom - oDesc.Top);
                        Marshal.Release(output);
                        goto FoundAdapter;
                    }
                    Marshal.Release(output1);
                }
                Marshal.Release(output);
                output = IntPtr.Zero;
            }

            Marshal.Release(adapter);
        }

    FoundAdapter:
        if (_adapter1 == IntPtr.Zero || _output1 == IntPtr.Zero)
        {
            throw new InvalidOperationException("未找到挂载桌面的硬件显卡输出（IDXGIOutput1）。");
        }

        uint* levels = stackalloc uint[] { 0xb100, 0xb000, 0xa100, 0xa000 };
        hr = D3D11CreateDevice(
            _adapter1,
            D3D_DRIVER_TYPE_UNKNOWN,
            IntPtr.Zero,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            levels,
            4,
            D3D11_SDK_VERSION,
            out _device,
            out _,
            out _context);

        if (hr < 0 || _device == IntPtr.Zero || _context == IntPtr.Zero)
        {
            throw new InvalidOperationException($"D3D11CreateDevice on {GpuName} failed: 0x{hr:X8}");
        }

        CreateDuplication();
    }

    private void CreateDuplication()
    {
        if (_duplication != IntPtr.Zero)
        {
            Marshal.Release(_duplication);
            _duplication = IntPtr.Zero;
        }

        // IDXGIOutput1::DuplicateOutput is vtable slot 22
        var outVtbl = *(IntPtr**)_output1;
        var dupOutput = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)outVtbl[22];
        IntPtr dupl = IntPtr.Zero;
        int hr = dupOutput(_output1, _device, &dupl);
        _duplication = dupl;
        if (hr < 0 || _duplication == IntPtr.Zero)
        {
            throw new InvalidOperationException($"DXGI Desktop Duplication (DuplicateOutput) 失败: 0x{hr:X8}（请确认未在远程桌面会话或 UAC 安全桌面下运行）");
        }
    }

    private void CreateCompositionSwapChain(uint width, uint height)
    {
        _swapFlags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
        var desc = new DXGI_SWAP_CHAIN_DESC1
        {
            Width = width,
            Height = height,
            Format = DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo = 0,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount = 2,
            Scaling = DXGI_SCALING_STRETCH,
            SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode = DXGI_ALPHA_MODE_IGNORE,
            Flags = _swapFlags,
        };

        // IDXGIFactory2::CreateSwapChainForComposition is vtable slot 24
        var vtbl = *(IntPtr**)_factory2;
        var createComp = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, DXGI_SWAP_CHAIN_DESC1*, IntPtr, IntPtr*, int>)vtbl[24];
        IntPtr sc1 = IntPtr.Zero;
        int hr = createComp(_factory2, _device, &desc, IntPtr.Zero, &sc1);
        _swapChain1 = sc1;
        if (hr < 0 || _swapChain1 == IntPtr.Zero)
        {
            throw new InvalidOperationException($"CreateSwapChainForComposition failed: 0x{hr:X8}");
        }

        InitSwapChain2AndBackBuffer(width, height);
    }

    private void CreateHwndSwapChain(IntPtr hwnd, uint width, uint height)
    {
        _swapFlags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT |
                     (_allowTearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0u);

        var desc = new DXGI_SWAP_CHAIN_DESC1
        {
            Width = width,
            Height = height,
            Format = DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo = 0,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount = 2,
            Scaling = DXGI_SCALING_STRETCH,
            SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode = DXGI_ALPHA_MODE_IGNORE,
            Flags = _swapFlags,
        };

        // IDXGIFactory2::CreateSwapChainForHwnd is vtable slot 15
        var vtbl = *(IntPtr**)_factory2;
        var createHwnd = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, DXGI_SWAP_CHAIN_DESC1*, IntPtr, IntPtr, IntPtr*, int>)vtbl[15];
        IntPtr sc1 = IntPtr.Zero;
        int hr = createHwnd(_factory2, _device, hwnd, &desc, IntPtr.Zero, IntPtr.Zero, &sc1);
        _swapChain1 = sc1;
        if (hr < 0 || _swapChain1 == IntPtr.Zero)
        {
            throw new InvalidOperationException($"CreateSwapChainForHwnd failed: 0x{hr:X8}");
        }

        // MakeWindowAssociation (vtable slot 8) to disable Alt+Enter takeover
        var makeAssoc = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, int>)vtbl[8];
        makeAssoc(_factory2, hwnd, DXGI_MWA_NO_ALT_ENTER);

        InitSwapChain2AndBackBuffer(width, height);
    }

    private void InitSwapChain2AndBackBuffer(uint width, uint height)
    {
        if (Marshal.QueryInterface(_swapChain1, in IID_IDXGISwapChain2, out _swapChain2) == 0 && _swapChain2 != IntPtr.Zero)
        {
            var sc2Vtbl = *(IntPtr**)_swapChain2;
            // SetMaximumFrameLatency = slot 31, GetFrameLatencyWaitableObject = slot 33
            var setMaxLat = (delegate* unmanaged[Stdcall]<IntPtr, uint, int>)sc2Vtbl[31];
            setMaxLat(_swapChain2, 1);

            var getWaitable = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)sc2Vtbl[33];
            _waitableHandle = getWaitable(_swapChain2);
        }

        _swapWidth = width;
        _swapHeight = height;
        CreateBackBufferRtv();
    }

    private void ApplyCompositionScaleTransform(float scaleX, float scaleY)
    {
        if (_isHwndMode || _swapChain2 == IntPtr.Zero) return;
        var m = new DXGI_MATRIX_3X2_F
        {
            _11 = 1.0f / Math.Max(0.1f, scaleX),
            _22 = 1.0f / Math.Max(0.1f, scaleY),
        };
        var sc2Vtbl = *(IntPtr**)_swapChain2;
        // SetMatrixTransform = slot 34
        var setMatrix = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_MATRIX_3X2_F*, int>)sc2Vtbl[34];
        setMatrix(_swapChain2, &m);
    }

    private void CreateBackBufferRtv()
    {
        if (_backBufferRtv != IntPtr.Zero)
        {
            Marshal.Release(_backBufferRtv);
            _backBufferRtv = IntPtr.Zero;
        }

        // IDXGISwapChain::GetBuffer = slot 9
        var scVtbl = *(IntPtr**)_swapChain1;
        var getBuffer = (delegate* unmanaged[Stdcall]<IntPtr, uint, Guid*, IntPtr*, int>)scVtbl[9];
        Guid texIid = IID_ID3D11Texture2D;
        IntPtr backTex = IntPtr.Zero;
        int hr = getBuffer(_swapChain1, 0, &texIid, &backTex);
        if (hr < 0 || backTex == IntPtr.Zero)
        {
            throw new InvalidOperationException($"SwapChain::GetBuffer failed: 0x{hr:X8}");
        }

        try
        {
            // ID3D11Device::CreateRenderTargetView = slot 9
            var devVtbl = *(IntPtr**)_device;
            var createRtv = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[9];
            IntPtr rtv = IntPtr.Zero;
            hr = createRtv(_device, backTex, IntPtr.Zero, &rtv);
            _backBufferRtv = rtv;
            if (hr < 0 || _backBufferRtv == IntPtr.Zero)
            {
                throw new InvalidOperationException($"CreateRenderTargetView failed: 0x{hr:X8}");
            }
        }
        finally
        {
            Marshal.Release(backTex);
        }
    }

    private void CreateShadersAndPipeline()
    {
        byte[] srcBytes = Encoding.UTF8.GetBytes(HlslSource);
        var devVtbl = *(IntPtr**)_device;

        fixed (byte* pSrc = srcBytes)
        {
            // Compile & create Vertex Shader
            int hr = D3DCompile(pSrc, (nuint)srcBytes.Length, "kfr_blit.hlsl", IntPtr.Zero, IntPtr.Zero, "VSMain", "vs_5_0", 0, 0, out IntPtr vsBlob, out IntPtr vsErr);
            if (vsErr != IntPtr.Zero) Marshal.Release(vsErr);
            if (hr < 0 || vsBlob == IntPtr.Zero) throw new InvalidOperationException($"D3DCompile(VSMain) failed: 0x{hr:X8}");
            try
            {
                var blobVtbl = *(IntPtr**)vsBlob;
                var getPtr = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)blobVtbl[3];
                var getSize = (delegate* unmanaged[Stdcall]<IntPtr, nuint>)blobVtbl[4];
                // ID3D11Device::CreateVertexShader = slot 12
                var createVs = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, nuint, IntPtr, IntPtr*, int>)devVtbl[12];
                IntPtr vs = IntPtr.Zero;
                hr = createVs(_device, getPtr(vsBlob), getSize(vsBlob), IntPtr.Zero, &vs);
                _vs = vs;
                if (hr < 0) throw new InvalidOperationException($"CreateVertexShader failed: 0x{hr:X8}");
            }
            finally
            {
                Marshal.Release(vsBlob);
            }

            // Compile & create Pixel Shader
            hr = D3DCompile(pSrc, (nuint)srcBytes.Length, "kfr_blit.hlsl", IntPtr.Zero, IntPtr.Zero, "PSMain", "ps_5_0", 0, 0, out IntPtr psBlob, out IntPtr psErr);
            if (psErr != IntPtr.Zero) Marshal.Release(psErr);
            if (hr < 0 || psBlob == IntPtr.Zero) throw new InvalidOperationException($"D3DCompile(PSMain) failed: 0x{hr:X8}");
            try
            {
                var blobVtbl = *(IntPtr**)psBlob;
                var getPtr = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr>)blobVtbl[3];
                var getSize = (delegate* unmanaged[Stdcall]<IntPtr, nuint>)blobVtbl[4];
                // ID3D11Device::CreatePixelShader = slot 15
                var createPs = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, nuint, IntPtr, IntPtr*, int>)devVtbl[15];
                IntPtr ps = IntPtr.Zero;
                hr = createPs(_device, getPtr(psBlob), getSize(psBlob), IntPtr.Zero, &ps);
                _ps = ps;
                if (hr < 0) throw new InvalidOperationException($"CreatePixelShader failed: 0x{hr:X8}");
            }
            finally
            {
                Marshal.Release(psBlob);
            }
        }

        // Create linear sampler (ID3D11Device::CreateSamplerState = slot 23)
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
        var createSamp = (delegate* unmanaged[Stdcall]<IntPtr, D3D11_SAMPLER_DESC*, IntPtr*, int>)devVtbl[23];
        IntPtr samp = IntPtr.Zero;
        int sHr = createSamp(_device, &sampDesc, &samp);
        _sampler = samp;
        if (sHr < 0) throw new InvalidOperationException($"CreateSamplerState failed: 0x{sHr:X8}");

        // Create constant buffer (ID3D11Device::CreateBuffer = slot 3)
        var cbDesc = new D3D11_BUFFER_DESC
        {
            ByteWidth = (uint)sizeof(AspectConstants),
            Usage = 0,
            BindFlags = D3D11_BIND_CONSTANT_BUFFER,
        };
        var createBuf = (delegate* unmanaged[Stdcall]<IntPtr, D3D11_BUFFER_DESC*, IntPtr, IntPtr*, int>)devVtbl[3];
        IntPtr cb = IntPtr.Zero;
        int cbHr = createBuf(_device, &cbDesc, IntPtr.Zero, &cb);
        _constantBuffer = cb;
        if (cbHr < 0) throw new InvalidOperationException($"CreateBuffer failed: 0x{cbHr:X8}");
    }

    // MARK: - Dedicated Off-UI-Thread Capture + Zero-Copy GPU Render Loop

    private void StartLoopThread()
    {
        _running = true;
        _renderThread = new Thread(RenderLoopMain)
        {
            IsBackground = true,
            Name = "KenFutRemote.D3D11Loopback",
            Priority = ThreadPriority.Highest,
        };
        _renderThread.Start();
    }

    private void RenderLoopMain()
    {
        var sw = Stopwatch.StartNew();
        double lastReportSec = 0;
        int capturedInWindow = 0;
        int presentedInWindow = 0;
        uint droppedInWindow = 0;
        double captureMsAccum = 0;
        double renderMsAccum = 0;

        while (_running)
        {
            try
            {
                HandlePendingResize();

                if (_duplication == IntPtr.Zero)
                {
                    Thread.Sleep(50);
                    CreateDuplication();
                    continue;
                }

                // 1. Acquire next desktop frame on hardware GPU (zero CPU copy)
                var duplVtbl = *(IntPtr**)_duplication;
                var acquire = (delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)duplVtbl[8];
                var releaseFrame = (delegate* unmanaged[Stdcall]<IntPtr, int>)duplVtbl[14];

                uint timeoutMs = (uint)Math.Clamp(1000 / Math.Max(30, _targetFps), 2, 16);
                DXGI_OUTDUPL_FRAME_INFO frameInfo = default;
                IntPtr desktopResource = IntPtr.Zero;
                int hr = acquire(_duplication, timeoutMs, &frameInfo, &desktopResource);

                bool gotNewDesktopFrame = false;

                if (hr >= 0 && desktopResource != IntPtr.Zero)
                {
                    // Measure only GPU texture acquisition/copy processing work (exclude idle desktop wait in AcquireNextFrame).
                    long capT0 = Stopwatch.GetTimestamp();
                    try
                    {
                        if (Marshal.QueryInterface(desktopResource, in IID_ID3D11Texture2D, out IntPtr srcTex) == 0 && srcTex != IntPtr.Zero)
                        {
                            try
                            {
                                UpdateCachedGpuTexture(srcTex);
                                gotNewDesktopFrame = true;
                                capturedInWindow++;
                                if (frameInfo.AccumulatedFrames > 1)
                                {
                                    droppedInWindow += frameInfo.AccumulatedFrames - 1;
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
                        Marshal.Release(desktopResource);
                        releaseFrame(_duplication);
                    }
                    long capT1 = Stopwatch.GetTimestamp();
                    captureMsAccum += (capT1 - capT0) * 1000.0 / Stopwatch.Frequency;
                }
                else if (hr == DXGI_ERROR_ACCESS_LOST)
                {
                    // Mode switch / UAC / secure desktop: recreate duplication cleanly
                    ReleaseCachedTexture();
                    Marshal.Release(_duplication);
                    _duplication = IntPtr.Zero;
                    Thread.Sleep(80);
                    continue;
                }
                else if (hr != DXGI_ERROR_WAIT_TIMEOUT)
                {
                    Thread.Sleep(16);
                    continue;
                }

                // 2. Render & Present via DXGI FLIP_DISCARD when we have a frame (either newly captured or cached during static desktop)
                if (_cachedDesktopSrv != IntPtr.Zero && (gotNewDesktopFrame || presentedInWindow == 0 || _resizePending))
                {
                    if (_waitableHandle != IntPtr.Zero)
                    {
                        WaitForSingleObject(_waitableHandle, 32);
                    }

                    long renT0 = Stopwatch.GetTimestamp();
                    RenderAndPresent();
                    long renT1 = Stopwatch.GetTimestamp();
                    renderMsAccum += (renT1 - renT0) * 1000.0 / Stopwatch.Frequency;
                    presentedInWindow++;
                }

                // 3. Emit live telemetry every 0.5 seconds (2Hz)
                double nowSec = sw.Elapsed.TotalSeconds;
                double elapsed = nowSec - lastReportSec;
                if (elapsed >= 0.5)
                {
                    double capFps = capturedInWindow / elapsed;
                    double renFps = presentedInWindow / elapsed;
                    double avgCapMs = capturedInWindow > 0 ? captureMsAccum / capturedInWindow : 0;
                    double avgRenMs = presentedInWindow > 0 ? renderMsAccum / presentedInWindow : 0;
                    uint drops = droppedInWindow;

                    capturedInWindow = 0;
                    presentedInWindow = 0;
                    droppedInWindow = 0;
                    captureMsAccum = 0;
                    renderMsAccum = 0;
                    lastReportSec = nowSec;

                    TelemetryUpdated?.Invoke(new LoopbackTelemetry(
                        capFps,
                        renFps,
                        avgCapMs,
                        avgRenMs,
                        drops,
                        (int)_cachedTexW > 0 ? (int)_cachedTexW : CaptureWidth,
                        (int)_cachedTexH > 0 ? (int)_cachedTexH : CaptureHeight,
                        "BGRA8",
                        GpuName,
                        PresentPath));
                }
            }
            catch (Exception ex)
            {
                if (_running)
                {
                    ErrorOccurred?.Invoke(ex.Message);
                    Thread.Sleep(250);
                }
            }
        }
    }

    private void HandlePendingResize()
    {
        uint w, h;
        float sx, sy;
        lock (_resizeLock)
        {
            if (!_resizePending) return;
            w = _desiredWidth;
            h = _desiredHeight;
            sx = _scaleX;
            sy = _scaleY;
            _resizePending = false;
        }

        if (w == _swapWidth && h == _swapHeight)
        {
            ApplyCompositionScaleTransform(sx, sy);
            return;
        }

        var ctxVtbl = *(IntPtr**)_context;
        // OMSetRenderTargets = slot 33
        var omSetRt = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33];
        omSetRt(_context, 0, null, IntPtr.Zero);

        if (_backBufferRtv != IntPtr.Zero)
        {
            Marshal.Release(_backBufferRtv);
            _backBufferRtv = IntPtr.Zero;
        }

        // IDXGISwapChain::ResizeBuffers = slot 13
        var scVtbl = *(IntPtr**)_swapChain1;
        var resizeBuffers = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, uint, uint, uint, int>)scVtbl[13];
        int hr = resizeBuffers(_swapChain1, 0, w, h, DXGI_FORMAT_UNKNOWN, _swapFlags);
        if (hr >= 0)
        {
            _swapWidth = w;
            _swapHeight = h;
            CreateBackBufferRtv();
            ApplyCompositionScaleTransform(sx, sy);
        }
    }

    private void UpdateCachedGpuTexture(IntPtr srcTex)
    {
        // ID3D11Texture2D::GetDesc = slot 10
        var texVtbl = *(IntPtr**)srcTex;
        var getDesc = (delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, void>)texVtbl[10];
        D3D11_TEXTURE2D_DESC desc = default;
        getDesc(srcTex, &desc);

        if (_cachedDesktopTex == IntPtr.Zero || _cachedTexW != desc.Width || _cachedTexH != desc.Height || _cachedTexFmt != desc.Format)
        {
            ReleaseCachedTexture();

            var cacheDesc = new D3D11_TEXTURE2D_DESC
            {
                Width = desc.Width,
                Height = desc.Height,
                MipLevels = 1,
                ArraySize = 1,
                Format = desc.Format,
                SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
                Usage = 0, // D3D11_USAGE_DEFAULT (GPU-only VRAM!)
                BindFlags = D3D11_BIND_SHADER_RESOURCE,
            };

            var devVtbl = *(IntPtr**)_device;
            // CreateTexture2D = slot 5, CreateShaderResourceView = slot 7
            var createTex = (delegate* unmanaged[Stdcall]<IntPtr, D3D11_TEXTURE2D_DESC*, IntPtr, IntPtr*, int>)devVtbl[5];
            IntPtr cTex = IntPtr.Zero;
            int hr = createTex(_device, &cacheDesc, IntPtr.Zero, &cTex);
            _cachedDesktopTex = cTex;
            if (hr < 0 || _cachedDesktopTex == IntPtr.Zero) return;

            var createSrv = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, IntPtr*, int>)devVtbl[7];
            IntPtr cSrv = IntPtr.Zero;
            hr = createSrv(_device, _cachedDesktopTex, IntPtr.Zero, &cSrv);
            _cachedDesktopSrv = cSrv;
            if (hr < 0 || _cachedDesktopSrv == IntPtr.Zero)
            {
                ReleaseCachedTexture();
                return;
            }

            _cachedTexW = desc.Width;
            _cachedTexH = desc.Height;
            _cachedTexFmt = desc.Format;
            CaptureWidth = (int)desc.Width;
            CaptureHeight = (int)desc.Height;
        }

        // Pure GPU-to-GPU VRAM copy inside Intel Arc B580 (zero CPU readback!)
        var ctxVtbl = *(IntPtr**)_context;
        var copyResource = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, void>)ctxVtbl[47];
        copyResource(_context, _cachedDesktopTex, srcTex);
    }

    private void RenderAndPresent()
    {
        if (_backBufferRtv == IntPtr.Zero || _cachedDesktopSrv == IntPtr.Zero) return;

        var ctxVtbl = *(IntPtr**)_context;

        float srcAspect = (float)_cachedTexW / Math.Max(1u, _cachedTexH);
        float dstAspect = (float)_swapWidth / Math.Max(1u, _swapHeight);
        float ratio = dstAspect / srcAspect;
        var cb = new AspectConstants
        {
            ScaleX = ratio > 1.0f ? ratio : 1.0f,
            ScaleY = ratio > 1.0f ? 1.0f : 1.0f / ratio,
        };

        // UpdateSubresource = slot 48
        var updateSub = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, uint, IntPtr, void*, uint, uint, void>)ctxVtbl[48];
        updateSub(_context, _constantBuffer, 0, IntPtr.Zero, &cb, 0, 0);

        // RSSetViewports = slot 44
        var vp = new D3D11_VIEWPORT { Width = _swapWidth, Height = _swapHeight, MinDepth = 0, MaxDepth = 1 };
        var rsSetVp = (delegate* unmanaged[Stdcall]<IntPtr, uint, D3D11_VIEWPORT*, void>)ctxVtbl[44];
        rsSetVp(_context, 1, &vp);

        // OMSetRenderTargets = slot 33
        IntPtr rtv = _backBufferRtv;
        var omSetRt = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, IntPtr, void>)ctxVtbl[33];
        omSetRt(_context, 1, &rtv, IntPtr.Zero);

        // IASetPrimitiveTopology = slot 24
        var iaSetTopo = (delegate* unmanaged[Stdcall]<IntPtr, uint, void>)ctxVtbl[24];
        iaSetTopo(_context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

        // VSSetShader = slot 11, PSSetShader = slot 9
        var vsSet = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[11];
        vsSet(_context, _vs, IntPtr.Zero, 0);

        var psSet = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr, uint, void>)ctxVtbl[9];
        psSet(_context, _ps, IntPtr.Zero, 0);

        // PSSetConstantBuffers = slot 16, PSSetShaderResources = slot 8, PSSetSamplers = slot 10
        IntPtr cbPtr = _constantBuffer;
        var psSetCb = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[16];
        psSetCb(_context, 0, 1, &cbPtr);

        IntPtr srv = _cachedDesktopSrv;
        var psSetSrv = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[8];
        psSetSrv(_context, 0, 1, &srv);

        IntPtr samp = _sampler;
        var psSetSamp = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, IntPtr*, void>)ctxVtbl[10];
        psSetSamp(_context, 0, 1, &samp);

        // Draw = slot 13
        var draw = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, void>)ctxVtbl[13];
        draw(_context, 3, 0);

        // Unbind SRV
        IntPtr nullSrv = IntPtr.Zero;
        psSetSrv(_context, 0, 1, &nullSrv);

        // IDXGISwapChain::Present = slot 8
        var scVtbl = *(IntPtr**)_swapChain1;
        var present = (delegate* unmanaged[Stdcall]<IntPtr, uint, uint, int>)scVtbl[8];
        uint syncInterval = (_isHwndMode && _allowTearing) ? 0u : 1u;
        uint presentFlags = (_isHwndMode && _allowTearing) ? DXGI_PRESENT_ALLOW_TEARING : 0u;
        int hr = present(_swapChain1, syncInterval, presentFlags);
        if (hr == DXGI_STATUS_OCCLUDED)
        {
            Thread.Sleep(16);
        }
    }

    private void ReleaseCachedTexture()
    {
        if (_cachedDesktopSrv != IntPtr.Zero) { Marshal.Release(_cachedDesktopSrv); _cachedDesktopSrv = IntPtr.Zero; }
        if (_cachedDesktopTex != IntPtr.Zero) { Marshal.Release(_cachedDesktopTex); _cachedDesktopTex = IntPtr.Zero; }
        _cachedTexW = 0;
        _cachedTexH = 0;
        _cachedTexFmt = 0;
    }

    private void ReleaseAllCom()
    {
        ReleaseCachedTexture();
        if (_context != IntPtr.Zero)
        {
            var ctxVtbl = *(IntPtr**)_context;
            var clearState = (delegate* unmanaged[Stdcall]<IntPtr, void>)ctxVtbl[110];
            clearState(_context);
            var flush = (delegate* unmanaged[Stdcall]<IntPtr, void>)ctxVtbl[111];
            flush(_context);
        }
        if (_constantBuffer != IntPtr.Zero) { Marshal.Release(_constantBuffer); _constantBuffer = IntPtr.Zero; }
        if (_sampler != IntPtr.Zero) { Marshal.Release(_sampler); _sampler = IntPtr.Zero; }
        if (_ps != IntPtr.Zero) { Marshal.Release(_ps); _ps = IntPtr.Zero; }
        if (_vs != IntPtr.Zero) { Marshal.Release(_vs); _vs = IntPtr.Zero; }
        if (_backBufferRtv != IntPtr.Zero) { Marshal.Release(_backBufferRtv); _backBufferRtv = IntPtr.Zero; }
        if (_waitableHandle != IntPtr.Zero) { CloseHandle(_waitableHandle); _waitableHandle = IntPtr.Zero; }
        if (_swapChain2 != IntPtr.Zero) { Marshal.Release(_swapChain2); _swapChain2 = IntPtr.Zero; }
        if (_swapChain1 != IntPtr.Zero) { Marshal.Release(_swapChain1); _swapChain1 = IntPtr.Zero; }
        if (_duplication != IntPtr.Zero) { Marshal.Release(_duplication); _duplication = IntPtr.Zero; }
        if (_context != IntPtr.Zero) { Marshal.Release(_context); _context = IntPtr.Zero; }
        if (_device != IntPtr.Zero) { Marshal.Release(_device); _device = IntPtr.Zero; }
        if (_output1 != IntPtr.Zero) { Marshal.Release(_output1); _output1 = IntPtr.Zero; }
        if (_adapter1 != IntPtr.Zero) { Marshal.Release(_adapter1); _adapter1 = IntPtr.Zero; }
        if (_factory2 != IntPtr.Zero) { Marshal.Release(_factory2); _factory2 = IntPtr.Zero; }
    }
}
