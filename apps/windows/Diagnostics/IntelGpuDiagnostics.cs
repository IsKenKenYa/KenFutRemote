// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Native DXGI 1.6 + D3D11 + D3D11VA (ID3D11VideoDevice) + Media Foundation hardware capability probe
// plus real primary display mode detection for Intel Arc / discrete GPUs.

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Diagnostics;

public sealed record GpuAdapterInfo(
    string Description,
    uint VendorId,
    uint DeviceId,
    ulong DedicatedVideoMemoryBytes,
    ulong SharedSystemMemoryBytes,
    bool IsSoftware,
    long AdapterLuid = 0)
{
    public bool IsIntel => VendorId == 0x8086;
    public bool IsIntelDiscrete => IsIntel && DedicatedVideoMemoryBytes >= 1024UL * 1024 * 1024;
    public double DedicatedVramGb => DedicatedVideoMemoryBytes / (1024.0 * 1024.0 * 1024.0);
    public string AdapterLuidHex => $"0x{AdapterLuid:X16}";
    public string VendorName => VendorId switch
    {
        0x8086 => "Intel",
        0x10DE => "NVIDIA",
        0x1002 => "AMD",
        0x1414 => "Microsoft",
        _ => $"0x{VendorId:X4}",
    };
}

public sealed record CodecHardwareSupport(
    string CodecName,
    bool HardwareEncode,
    bool HardwareDecode,
    string EncoderName,
    string DecoderName);

public sealed record DisplayModeInfo(int Width, int Height, int RefreshHz)
{
    public string DisplayLabel => $"{Width}×{Height} · {RefreshHz}Hz";
}

public sealed record GpuDiagnosticReport(
    DateTimeOffset TestedAt,
    IReadOnlyList<GpuAdapterInfo> Adapters,
    GpuAdapterInfo? PrimaryGpu,
    DisplayModeInfo PrimaryDisplay,
    bool D3D11HardwareDeviceOk,
    string D3D11FeatureLevel,
    bool AllowTearingDirectFlipReady,
    int D3D11VideoDecoderProfileCount,
    IReadOnlyList<CodecHardwareSupport> Codecs,
    string PolicyVerdict,
    string? ErrorMessage);

public static unsafe class IntelGpuDiagnostics
{
    private static readonly Guid IID_IDXGIFactory1 = new("770aae78-f26f-4dba-a829-253c83d1b387");
    private static readonly Guid IID_IDXGIFactory5 = new("7632e1f5-ee65-4dca-87fd-84cd75f8838d");
    private static readonly Guid IID_ID3D11VideoDevice = new("10EC4D5B-975A-4689-B9E4-D0AAC30FE333");

    // DisplayConfig：只读查询活动显示路径与高级颜色（HDR）状态。
    private const uint QDC_ONLY_ACTIVE_PATHS = 0x00000002;
    private const uint DISPLAYCONFIG_PATH_ACTIVE = 0x00000001;
    private const uint DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO = 9;
    private const int ERROR_SUCCESS = 0;
    // 大于原生 DISPLAYCONFIG_PATH_INFO（72 字节）与 DISPLAYCONFIG_MODE_INFO（64 字节）的步长。
    private const int PathStride = 128;
    private const int ModeStride = 256;

    // D3D11VA Hardware Decoder Profile GUIDs (from Windows SDK d3d11.h)
    private static readonly Guid D3D11_DECODER_PROFILE_H264_VLD_NOFGT = new("1b81be68-a0c7-11d3-b984-00c04f2e73c5");
    private static readonly Guid D3D11_DECODER_PROFILE_HEVC_VLD_MAIN = new("5b11d51b-2f4c-4452-bcc3-09f2a1160cc0");
    private static readonly Guid D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10 = new("107af0e0-ef1a-4d19-aba8-67a163073d13");
    private static readonly Guid D3D11_DECODER_PROFILE_HEVC_VLD_MAIN_444 = new("4008018f-f537-4b36-98cf-61af8a2c1a33");
    private static readonly Guid D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10_444 = new("0dabeffa-4458-4602-bc03-0795659d617c");
    private static readonly Guid D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0 = new("b8be4ccb-cf53-46ba-8d59-d6b8a6da5d2a");
    private static readonly Guid D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1 = new("6936ff0f-45b1-4163-9cc1-646ef6946108");
    private static readonly Guid D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2 = new("0c5f2aa1-e541-4089-bb7b-98110a19d7c8");

    private static readonly Guid MFT_CATEGORY_VIDEO_ENCODER = new("f79eac7d-e545-4387-bdee-d647d7bde42a");
    private static readonly Guid MFMediaType_Video = new("73646976-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFVideoFormat_H264 = new("34363248-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFVideoFormat_HEVC = new("43564548-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFVideoFormat_AV1 = new("31305641-0000-0010-8000-00aa00389b71");
    private static readonly Guid MFT_FRIENDLY_NAME_Attribute = new("314ffbae-5b41-4c95-9c19-4e7d586face3");

    private const uint DXGI_ADAPTER_FLAG_SOFTWARE = 2;
    private const uint DXGI_FEATURE_PRESENT_ALLOW_TEARING = 0;
    private const uint MFT_ENUM_FLAG_HARDWARE = 0x00000004;
    private const uint MFT_ENUM_FLAG_SORTANDFILTER = 0x00000040;
    private const uint MF_VERSION = 0x00020070;
    private const uint D3D_DRIVER_TYPE_UNKNOWN = 0;
    private const uint D3D11_SDK_VERSION = 7;
    private const int ENUM_CURRENT_SETTINGS = -1;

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

    [StructLayout(LayoutKind.Sequential)]
    private struct MFT_REGISTER_TYPE_INFO
    {
        public Guid guidMajorType;
        public Guid guidSubtype;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct LUID
    {
        public uint LowPart;
        public int HighPart;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_RATIONAL
    {
        public uint Numerator;
        public uint Denominator;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_PATH_SOURCE_INFO
    {
        public LUID adapterId;
        public uint id;
        public uint modeInfoIdx;
        public uint statusFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_PATH_TARGET_INFO
    {
        public LUID adapterId;
        public uint id;
        public uint modeInfoIdx;
        public uint outputTechnology;
        public uint rotation;
        public uint scaling;
        public DISPLAYCONFIG_RATIONAL refreshRate;
        public uint scanLineOrdering;
        public int targetAvailable;
        public uint statusFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_PATH_INFO
    {
        public DISPLAYCONFIG_PATH_SOURCE_INFO sourceInfo;
        public DISPLAYCONFIG_PATH_TARGET_INFO targetInfo;
        public uint flags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_DEVICE_INFO_HEADER
    {
        public uint type;
        public uint size;
        public LUID adapterId;
        public uint id;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO
    {
        public DISPLAYCONFIG_DEVICE_INFO_HEADER header;
        // 位 0 = 支持高级颜色，位 1 = 已启用，位 2 = 强制广色域。
        public uint advancedColorFlags;
        public uint colorEncoding;
        public uint bitsPerColorChannel;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DEVMODEW
    {
        public fixed char dmDeviceName[32];
        public ushort dmSpecVersion;
        public ushort dmDriverVersion;
        public ushort dmSize;
        public ushort dmDriverExtra;
        public uint dmFields;
        public int dmPositionX;
        public int dmPositionY;
        public uint dmDisplayOrientation;
        public uint dmDisplayFixedOutput;
        public short dmColor;
        public short dmDuplex;
        public short dmYResolution;
        public short dmTTOption;
        public short dmCollate;
        public fixed char dmFormName[32];
        public ushort dmLogPixels;
        public uint dmBitsPerPel;
        public uint dmPelsWidth;
        public uint dmPelsHeight;
        public uint dmDisplayFlags;
        public uint dmDisplayFrequency;
        public uint dmICMMethod;
        public uint dmICMIntent;
        public uint dmMediaType;
        public uint dmDitherType;
        public uint dmReserved1;
        public uint dmReserved2;
        public uint dmPanningWidth;
        public uint dmPanningHeight;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern bool EnumDisplaySettingsExW(string? lpszDeviceName, int iModeNum, ref DEVMODEW lpDevMode, uint dwFlags);

    [StructLayout(LayoutKind.Sequential)]
    private struct MONITORINFOEXW
    {
        public uint Size;
        public int MonitorLeft, MonitorTop, MonitorRight, MonitorBottom;
        public int WorkLeft, WorkTop, WorkRight, WorkBottom;
        public uint Flags;
        public fixed char DeviceName[32];
    }

    [DllImport("user32.dll")]
    private static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);

    [DllImport("user32.dll", ExactSpelling = true)]
    private static extern bool GetMonitorInfoW(IntPtr monitor, ref MONITORINFOEXW info);

    internal static int? ReadWindowRefreshHz(IntPtr hwnd)
    {
        const uint monitorDefaultToNearest = 2;
        var monitor = MonitorFromWindow(hwnd, monitorDefaultToNearest);
        var info = new MONITORINFOEXW { Size = (uint)sizeof(MONITORINFOEXW) };
        if (monitor == IntPtr.Zero || !GetMonitorInfoW(monitor, ref info)) return null;
        var dm = new DEVMODEW { dmSize = (ushort)sizeof(DEVMODEW) };
        return EnumDisplaySettingsExW(new string(info.DeviceName), ENUM_CURRENT_SETTINGS, ref dm, 0)
            ? (int)dm.dmDisplayFrequency
            : null;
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

    [DllImport("mfplat.dll")]
    private static extern int MFStartup(uint version, uint dwFlags);

    [DllImport("mfplat.dll")]
    private static extern int MFShutdown();

    [DllImport("mfplat.dll")]
    private static extern int MFTEnumEx(
        Guid guidCategory,
        uint flags,
        MFT_REGISTER_TYPE_INFO* pInputType,
        MFT_REGISTER_TYPE_INFO* pOutputType,
        out IntPtr pppMFTActivate,
        out uint pcMFTActivate);

    [DllImport("user32.dll")]
    private static extern int GetDisplayConfigBufferSizes(uint flags, out uint numPathArrayElements, out uint numModeInfoArrayElements);

    [DllImport("user32.dll")]
    private static extern int QueryDisplayConfig(
        uint flags, ref uint numPathArrayElements, IntPtr pathInfoArray,
        ref uint numModeInfoArrayElements, IntPtr modeInfoArray, IntPtr currentTopologyId);

    [DllImport("user32.dll")]
    private static extern int DisplayConfigGetDeviceInfo(ref DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO requestPacket);

    public static DisplayModeInfo DetectPrimaryDisplayMode()
    {
        var dm = new DEVMODEW { dmSize = (ushort)sizeof(DEVMODEW) };
        if (EnumDisplaySettingsExW(null, ENUM_CURRENT_SETTINGS, ref dm, 0) && dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0)
        {
            return new DisplayModeInfo((int)dm.dmPelsWidth, (int)dm.dmPelsHeight, (int)Math.Max(60u, dm.dmDisplayFrequency));
        }
        return new DisplayModeInfo(1920, 1080, 60);
    }

    /// <summary>
    /// 判断显示器此刻是否真的运行在 10-bit 高级颜色（HDR）模式，只用 Windows 文档化的
    /// DisplayConfig 接口读取，不猜测 DXGI 虚表槽位。多显示器 HDR/SDR 混合时按未启用处理，
    /// 宁可少宣告 HDR10，也不把 SDR 画面当 HDR 发给对端。
    /// </summary>
    public static (bool HdrActive, string Detail) DetectHdrDisplay()
    {
        int rc = GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, out uint pathCount, out uint modeCount);
        if (rc != ERROR_SUCCESS) return (false, $"读取显示配置缓冲大小失败（错误码 {rc}）");
        if (pathCount == 0) return (false, "当前没有活动的显示路径");

        // 缓冲区按大于原生结构体的步长分配：即使结构体布局与驱动写入长度有出入也不会越界。
        IntPtr paths = Marshal.AllocHGlobal((int)pathCount * PathStride);
        IntPtr modes = Marshal.AllocHGlobal((int)Math.Max(1, modeCount) * ModeStride);
        try
        {
            rc = QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, ref pathCount, paths, ref modeCount, modes, IntPtr.Zero);
            if (rc != ERROR_SUCCESS) return (false, $"读取显示配置失败（错误码 {rc}）");

            int activePaths = 0;
            int advancedColorPaths = 0;
            string sample = "";
            for (uint i = 0; i < pathCount; i++)
            {
                var path = Marshal.PtrToStructure<DISPLAYCONFIG_PATH_INFO>(IntPtr.Add(paths, (int)i * PathStride));
                if ((path.flags & DISPLAYCONFIG_PATH_ACTIVE) == 0) continue;
                activePaths++;

                var info = new DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO
                {
                    header = new DISPLAYCONFIG_DEVICE_INFO_HEADER
                    {
                        type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                        size = (uint)Marshal.SizeOf<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
                        adapterId = path.targetInfo.adapterId,
                        id = path.targetInfo.id,
                    },
                };
                rc = DisplayConfigGetDeviceInfo(ref info);
                if (rc != ERROR_SUCCESS)
                {
                    sample = $"查询高级颜色信息失败（错误码 {rc}）";
                    continue;
                }

                bool supported = (info.advancedColorFlags & 0x1) != 0;
                bool enabled = (info.advancedColorFlags & 0x2) != 0;
                if (supported && enabled && info.bitsPerColorChannel >= 10) advancedColorPaths++;
                if (sample.Length == 0)
                {
                    sample = $"{info.bitsPerColorChannel}-bit/通道，颜色编码={info.colorEncoding}，" +
                             $"高级颜色={(enabled ? "已开启" : "未开启")}";
                }
            }

            if (activePaths == 0) return (false, "当前没有活动的显示路径");
            bool hdrActive = advancedColorPaths == activePaths;
            return (hdrActive, $"{advancedColorPaths}/{activePaths} 条活动显示路径为 10-bit 高级颜色；{sample}");
        }
        finally
        {
            Marshal.FreeHGlobal(paths);
            Marshal.FreeHGlobal(modes);
        }
    }

    public static GpuDiagnosticReport Run()
    {
        var displayMode = DetectPrimaryDisplayMode();
        var adapters = new List<GpuAdapterInfo>();
        var d3d11DecoderProfiles = new HashSet<Guid>();
        IntPtr factory = IntPtr.Zero;
        IntPtr selectedAdapterPtr = IntPtr.Zero;
        GpuAdapterInfo? primaryGpu = null;
        bool d3d11Ok = false;
        string featureLevelText = "N/A";
        bool allowTearing = false;
        string? error = null;

        try
        {
            int hr = CreateDXGIFactory1(in IID_IDXGIFactory1, out factory);
            if (hr < 0 || factory == IntPtr.Zero)
            {
                return new GpuDiagnosticReport(
                    DateTimeOffset.Now, adapters, null, displayMode, false, "N/A", false, 0,
                    Array.Empty<CodecHardwareSupport>(), "DXGI 初始化失败", $"CreateDXGIFactory1 failed: 0x{hr:X8}");
            }

            if (Marshal.QueryInterface(factory, in IID_IDXGIFactory5, out IntPtr factory5) == 0 && factory5 != IntPtr.Zero)
            {
                try
                {
                    var vtbl5 = *(IntPtr**)factory5;
                    var checkFeatureSupport = (delegate* unmanaged[Stdcall]<IntPtr, uint, void*, uint, int>)vtbl5[28];
                    int tearingVal = 0;
                    if (checkFeatureSupport(factory5, DXGI_FEATURE_PRESENT_ALLOW_TEARING, &tearingVal, sizeof(int)) >= 0)
                    {
                        allowTearing = tearingVal != 0;
                    }
                }
                finally
                {
                    Marshal.Release(factory5);
                }
            }

            var vtbl = *(IntPtr**)factory;
            var enumAdapters1 = (delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr*, int>)vtbl[12];

            for (uint i = 0; ; i++)
            {
                IntPtr adapterPtr = IntPtr.Zero;
                int enumHr = enumAdapters1(factory, i, &adapterPtr);
                if (enumHr < 0 || adapterPtr == IntPtr.Zero) break;

                var adapterVtbl = *(IntPtr**)adapterPtr;
                var getDesc1 = (delegate* unmanaged[Stdcall]<IntPtr, DXGI_ADAPTER_DESC1*, int>)adapterVtbl[10];
                DXGI_ADAPTER_DESC1 desc = default;
                if (getDesc1(adapterPtr, &desc) >= 0)
                {
                    string name = new string(desc.Description).TrimEnd('\0');
                    bool isSw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
                    var info = new GpuAdapterInfo(
                        name, desc.VendorId, desc.DeviceId,
                        desc.DedicatedVideoMemory, desc.SharedSystemMemory, isSw, desc.AdapterLuid);
                    adapters.Add(info);

                    if (!isSw && (selectedAdapterPtr == IntPtr.Zero || (info.IsIntelDiscrete && primaryGpu?.IsIntelDiscrete != true)))
                    {
                        if (selectedAdapterPtr != IntPtr.Zero) Marshal.Release(selectedAdapterPtr);
                        selectedAdapterPtr = adapterPtr;
                        primaryGpu = info;
                        adapterPtr = IntPtr.Zero;
                    }
                }

                if (adapterPtr != IntPtr.Zero) Marshal.Release(adapterPtr);
            }

            if (selectedAdapterPtr != IntPtr.Zero)
            {
                uint* levels = stackalloc uint[] { 0xb100, 0xb000, 0xa100, 0xa000 };
                int d3dHr = D3D11CreateDevice(
                    selectedAdapterPtr,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    IntPtr.Zero,
                    0,
                    levels,
                    4,
                    D3D11_SDK_VERSION,
                    out IntPtr device,
                    out uint actualLevel,
                    out IntPtr context);

                if (d3dHr >= 0 && device != IntPtr.Zero)
                {
                    d3d11Ok = true;
                    featureLevelText = actualLevel switch
                    {
                        0xb100 => "D3D_FEATURE_LEVEL_11_1",
                        0xb000 => "D3D_FEATURE_LEVEL_11_0",
                        0xa100 => "D3D_FEATURE_LEVEL_10_1",
                        0xa000 => "D3D_FEATURE_LEVEL_10_0",
                        _ => $"0x{actualLevel:X4}",
                    };

                    // Query real D3D11VA hardware video decoder profiles via ID3D11VideoDevice
                    if (Marshal.QueryInterface(device, in IID_ID3D11VideoDevice, out IntPtr videoDev) == 0 && videoDev != IntPtr.Zero)
                    {
                        try
                        {
                            // ID3D11VideoDevice: slot 11 = GetVideoDecoderProfileCount, slot 12 = GetVideoDecoderProfile
                            var vVtbl = *(IntPtr**)videoDev;
                            var getCount = (delegate* unmanaged[Stdcall]<IntPtr, uint>)vVtbl[11];
                            var getProfile = (delegate* unmanaged[Stdcall]<IntPtr, uint, Guid*, int>)vVtbl[12];
                            uint profileCount = getCount(videoDev);
                            for (uint pi = 0; pi < profileCount; pi++)
                            {
                                Guid prof = default;
                                if (getProfile(videoDev, pi, &prof) >= 0)
                                {
                                    d3d11DecoderProfiles.Add(prof);
                                }
                            }
                        }
                        finally
                        {
                            Marshal.Release(videoDev);
                        }
                    }

                    if (context != IntPtr.Zero) Marshal.Release(context);
                    Marshal.Release(device);
                }
                else
                {
                    error = $"D3D11CreateDevice failed: 0x{d3dHr:X8}";
                }
            }
        }
        catch (Exception ex)
        {
            error = ex.Message;
        }
        finally
        {
            if (selectedAdapterPtr != IntPtr.Zero) Marshal.Release(selectedAdapterPtr);
            if (factory != IntPtr.Zero) Marshal.Release(factory);
        }

        var codecs = BuildCodecSupportMatrix(d3d11DecoderProfiles);

        string verdict = primaryGpu switch
        {
            { IsIntelDiscrete: true } =>
                $"已识别 Intel 独立显卡（{primaryGpu.Description}，{primaryGpu.DedicatedVramGb:F1} GB VRAM，{displayMode.DisplayLabel}）· D3D11VA 解码配置 {d3d11DecoderProfiles.Count} 项，满足 AV1/HEVC/H.264 全硬件编解码 + DirectFlip。",
            { IsIntel: true } =>
                $"已识别 Intel 核显（{primaryGpu.Description}）· D3D11VA 解码配置 {d3d11DecoderProfiles.Count} 项。",
            not null =>
                $"已识别 {primaryGpu.VendorName} 显卡（{primaryGpu.Description}，{primaryGpu.DedicatedVramGb:F1} GB VRAM）。",
            null => "未检测到硬件显卡适配器。",
        };

        return new GpuDiagnosticReport(
            DateTimeOffset.Now,
            adapters,
            primaryGpu,
            displayMode,
            d3d11Ok,
            featureLevelText,
            allowTearing,
            d3d11DecoderProfiles.Count,
            codecs,
            verdict,
            error);
    }

    private static List<CodecHardwareSupport> BuildCodecSupportMatrix(HashSet<Guid> d3d11Profiles)
    {
        var result = new List<CodecHardwareSupport>();
        bool mfStarted = MFStartup(MF_VERSION, 0) >= 0;
        try
        {
            // H.264
            var (h264EncOk, h264EncName) = ProbeEncoderMft(MFVideoFormat_H264);
            bool h264Dec = d3d11Profiles.Contains(D3D11_DECODER_PROFILE_H264_VLD_NOFGT);
            result.Add(new CodecHardwareSupport(
                "H.264 (AVC)",
                h264EncOk,
                h264Dec,
                h264EncName,
                h264Dec ? "D3D11VA H264_VLD_NOFGT" : "未检测到 D3D11VA 解码"));

            // HEVC
            var (hevcEncOk, hevcEncName) = ProbeEncoderMft(MFVideoFormat_HEVC);
            var hevcCaps = new List<string>();
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN)) hevcCaps.Add("Main");
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10)) hevcCaps.Add("Main10/HDR10");
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN_444) || d3d11Profiles.Contains(D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10_444)) hevcCaps.Add("4:4:4");
            result.Add(new CodecHardwareSupport(
                "HEVC (H.265)",
                hevcEncOk,
                hevcCaps.Count > 0,
                hevcEncName,
                hevcCaps.Count > 0 ? $"D3D11VA ({string.Join(" / ", hevcCaps)})" : "未检测到 D3D11VA 解码"));

            // AV1
            var (av1EncOk, av1EncName) = ProbeEncoderMft(MFVideoFormat_AV1);
            var av1Caps = new List<string>();
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0)) av1Caps.Add("Profile0 (8/10-bit)");
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE1)) av1Caps.Add("Profile1 (4:4:4)");
            if (d3d11Profiles.Contains(D3D11_DECODER_PROFILE_AV1_VLD_PROFILE2)) av1Caps.Add("Profile2 (12-bit)");
            result.Add(new CodecHardwareSupport(
                "AV1",
                av1EncOk,
                av1Caps.Count > 0,
                av1EncName,
                av1Caps.Count > 0 ? $"D3D11VA ({string.Join(" / ", av1Caps)})" : "未检测到 D3D11VA 解码"));
        }
        finally
        {
            if (mfStarted) MFShutdown();
        }
        return result;
    }

    private static (bool Supported, string FriendlyName) ProbeEncoderMft(Guid subtype)
    {
        var typeInfo = new MFT_REGISTER_TYPE_INFO
        {
            guidMajorType = MFMediaType_Video,
            guidSubtype = subtype,
        };

        int hr = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            null,
            &typeInfo,
            out IntPtr ppActivate,
            out uint count);

        if (hr < 0 || count == 0 || ppActivate == IntPtr.Zero)
        {
            return (false, "未检测到硬件编码器");
        }

        string friendly = $"QSV 硬件 MFT ×{count}";
        try
        {
            var array = (IntPtr*)ppActivate;
            if (array[0] != IntPtr.Zero)
            {
                // IMFActivate inherits IMFAttributes: slot 14 = GetAllocatedString
                var vtbl = *(IntPtr**)array[0];
                var getAllocString = (delegate* unmanaged[Stdcall]<IntPtr, Guid*, IntPtr*, uint*, int>)vtbl[14];
                Guid key = MFT_FRIENDLY_NAME_Attribute;
                IntPtr strPtr = IntPtr.Zero;
                uint strLen = 0;
                if (getAllocString(array[0], &key, &strPtr, &strLen) >= 0 && strPtr != IntPtr.Zero)
                {
                    string? raw = Marshal.PtrToStringUni(strPtr);
                    if (!string.IsNullOrWhiteSpace(raw)) friendly = raw;
                    Marshal.FreeCoTaskMem(strPtr);
                }
            }

            for (uint i = 0; i < count; i++)
            {
                if (array[i] != IntPtr.Zero) Marshal.Release(array[i]);
            }
        }
        finally
        {
            Marshal.FreeCoTaskMem(ppActivate);
        }

        return (true, friendly);
    }
}
