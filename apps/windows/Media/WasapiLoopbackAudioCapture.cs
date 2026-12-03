// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 系统声音采集：用 WASAPI 环回（loopback）抓取默认播放设备的混音，转成 48 kHz / 16-bit / 立体声
// 交错 PCM16，再交给 kfr_core 主机的 Opus 通道（kfr_core_host_send_audio_pcm16）。
// COM 接口全部手写声明，不引入任何 NuGet 音频库；每个 HRESULT 都显式检查，失败必须给出可读原因。

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;

namespace KenFutRemote.WinUI.Media;

internal sealed unsafe class WasapiLoopbackAudioCapture : IDisposable
{
    // WASAPI / MMDevice 常量（mmdeviceapi.h、audioclient.h）。
    private const int ClsCtxAll = 0x17;
    private const int EDataFlowRender = 0;
    private const int ERoleConsole = 0;
    private const int ShareModeShared = 0;
    private const uint StreamFlagsLoopback = 0x00020000;
    private const uint StreamFlagsEventCallback = 0x00040000;
    private const uint BufferFlagsSilent = 0x00000002;
    private const short WaveFormatPcm = 1;
    private const short WaveFormatIeeeFloat = 3;
    private const short WaveFormatExtensible = unchecked((short)0xFFFE);

    // 设备失效必须停采并报错；AUDCLNT_S_BUFFER_EMPTY 是「暂时没数据」的成功码，不是错误。
    private const int AudClntEDeviceInvalidated = unchecked((int)0x88890004);
    private const int AudClntSBufferEmpty = unchecked((int)0x08890001);
    private const int RpcEChangedMode = unchecked((int)0x80010106);
    private const int CoInitMultithreaded = 0x0;

    // 100 ns 单位；100 ms 缓冲足以吸收调度抖动，又不至于把声音延迟堆到人耳可辨。
    private const long BufferDuration100Ns = 1_000_000;
    private const uint WaitObject0 = 0;
    private const uint WaitTimeout = 0x102;
    private const uint WaitFailed = 0xFFFFFFFF;

    // 采集目标格式与 `kfr_stream.h` 的音频通道参数保持一致：48 kHz / 立体声 / 16-bit。
    private const int TargetSampleRate = (int)KfrStreamNative.AudioSampleRate;
    private const int TargetChannels = (int)KfrStreamNative.AudioChannels;
    private const int TargetBitsPerSample = 16;
    // 连续发送失败到这个次数就不再假装还在工作，直接停采并把原因交给界面。
    private const int MaxConsecutiveSendFailures = 50;

    private static readonly Guid IidAudioClient = new("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2");
    private static readonly Guid IidAudioCaptureClient = new("C8ADBD64-E71E-48a0-A4DE-185C395CD317");
    private static readonly Guid SubTypeIeeeFloat = new("00000003-0000-0010-8000-00aa00389b71");

    [DllImport("kernel32.dll")] private static extern IntPtr CreateEventW(IntPtr attributes, bool manualReset, bool initialState, string? name);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll")] private static extern bool QueryPerformanceCounter(out long counter);
    [DllImport("kernel32.dll")] private static extern bool QueryPerformanceFrequency(out long frequency);
    [DllImport("ole32.dll")] private static extern int CoInitializeEx(IntPtr reserved, int flags);
    [DllImport("ole32.dll")] private static extern void CoUninitialize();

    // 默认播放设备枚举器（CLSID_MMDeviceEnumerator）。
    [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
    internal class MmDeviceEnumeratorComObject { }

    [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMDeviceEnumerator
    {
        [PreserveSig] int EnumAudioEndpoints(int dataFlow, uint stateMask, out IntPtr devices);
        [PreserveSig] int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice? endpoint);
        [PreserveSig] int GetDevice([MarshalAs(UnmanagedType.LPWStr)] string id, out IMMDevice? device);
        [PreserveSig] int RegisterEndpointNotificationCallback(IntPtr callback);
        [PreserveSig] int UnregisterEndpointNotificationCallback(IntPtr callback);
    }

    [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMDevice
    {
        [PreserveSig] int Activate(ref Guid iid, uint clsCtx, IntPtr activationParams, out IntPtr instance);
        [PreserveSig] int OpenPropertyStore(uint access, out IntPtr propertyStore);
        [PreserveSig] int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
        [PreserveSig] int GetState(out uint state);
    }

    // 方法顺序必须与 audioclient.h 的 COM vtable 一致。
    [ComImport, Guid("1CB9AD4C-DBFA-4c32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IAudioClient
    {
        [PreserveSig] int Initialize(int shareMode, uint streamFlags, long bufferDuration, long periodicity, IntPtr format, IntPtr sessionGuid);
        [PreserveSig] int GetBufferSize(out uint frameCount);
        [PreserveSig] int GetStreamLatency(out long latency);
        [PreserveSig] int GetCurrentPadding(out uint framePadding);
        [PreserveSig] int IsFormatSupported(int shareMode, IntPtr format, out IntPtr closestMatch);
        [PreserveSig] int GetMixFormat(out IntPtr format);
        [PreserveSig] int GetDevicePeriod(out long defaultPeriod, out long minimumPeriod);
        [PreserveSig] int Start();
        [PreserveSig] int Stop();
        [PreserveSig] int Reset();
        [PreserveSig] int SetEventHandle(IntPtr eventHandle);
        [PreserveSig] int GetService(ref Guid iid, out IntPtr service);
    }

    // Windows SDK audioclient.h：IUnknown 由运行期提供（0..2），其余 18 项按槽位完整声明。
    // 3 Initialize, 4 GetBufferSize, 5 GetStreamLatency, 6 GetCurrentPadding,
    // 7 IsFormatSupported, 8 GetMixFormat, 9 GetDevicePeriod, 10 Start, 11 Stop,
    // 12 Reset, 13 SetEventHandle, 14 GetService, 15 IsOffloadCapable,
    // 16 SetClientProperties, 17 GetBufferSizeLimits, 18 GetSharedModeEnginePeriod,
    // 19 GetCurrentSharedModeEnginePeriod, 20 InitializeSharedAudioStream。
    [ComImport, Guid("7ED4EE07-8E67-4CD4-8C1A-2B7A5987AD42"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAudioClient3
    {
        [PreserveSig] int Initialize(int shareMode, uint streamFlags, long bufferDuration, long periodicity, IntPtr format, IntPtr sessionGuid);
        [PreserveSig] int GetBufferSize(out uint frameCount);
        [PreserveSig] int GetStreamLatency(out long latency);
        [PreserveSig] int GetCurrentPadding(out uint framePadding);
        [PreserveSig] int IsFormatSupported(int shareMode, IntPtr format, out IntPtr closestMatch);
        [PreserveSig] int GetMixFormat(out IntPtr format);
        [PreserveSig] int GetDevicePeriod(out long defaultPeriod, out long minimumPeriod);
        [PreserveSig] int Start();
        [PreserveSig] int Stop();
        [PreserveSig] int Reset();
        [PreserveSig] int SetEventHandle(IntPtr eventHandle);
        [PreserveSig] int GetService(ref Guid iid, out IntPtr service);
        [PreserveSig] int IsOffloadCapable(int category, out int offloadCapable);
        [PreserveSig] int SetClientProperties(IntPtr properties);
        [PreserveSig] int GetBufferSizeLimits(IntPtr format, int eventDriven, out long minBufferDuration, out long maxBufferDuration);
        [PreserveSig] int GetSharedModeEnginePeriod(IntPtr format, out uint defaultPeriod, out uint fundamentalPeriod, out uint minPeriod, out uint maxPeriod);
        [PreserveSig] int GetCurrentSharedModeEnginePeriod(out IntPtr format, out uint currentPeriod);
        [PreserveSig] int InitializeSharedAudioStream(uint streamFlags, uint periodInFrames, IntPtr format, IntPtr sessionGuid);
    }

    [ComImport, Guid("C8ADBD64-E71E-48a0-A4DE-185C395CD317"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private interface IAudioCaptureClient
    {
        [PreserveSig] int GetBuffer(out IntPtr data, out uint framesToRead, out uint flags, out ulong devicePosition, out ulong qpcPosition);
        [PreserveSig] int ReleaseBuffer(uint framesRead);
        [PreserveSig] int GetNextPacketSize(out uint framesInNextPacket);
    }

    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    internal struct WAVEFORMATEX
    {
        public ushort wFormatTag;
        public ushort nChannels;
        public uint nSamplesPerSec;
        public uint nAvgBytesPerSec;
        public ushort nBlockAlign;
        public ushort wBitsPerSample;
        public ushort cbSize;
    }

    [StructLayout(LayoutKind.Sequential, Pack = 1)]
    private struct WAVEFORMATEXTENSIBLE
    {
        public WAVEFORMATEX Format;
        public ushort wValidBitsPerSample;
        public uint dwChannelMask;
        public Guid subFormat;
    }

    private readonly IntPtr _hostHandle;
    private readonly Action<string>? _onError;
    private readonly ManualResetEventSlim _ready = new(false);
    private readonly object _lifecycleLock = new();

    private short[] _pcm16 = new short[TargetChannels * 512];
    private Thread? _thread;
    private volatile bool _stopRequested;
    private volatile bool _faulted;
    private bool _startWaiting;
    private bool _disposed;
    private bool _mixFloat;
    private int _mixChannelStride = TargetChannels;
    private double _qpcFrequency;
    private int _consecutiveSendFailures;

    public WasapiLoopbackAudioCapture(IntPtr hostHandle, Action<string>? onError = null)
    {
        _hostHandle = hostHandle;
        _onError = onError;
    }

    /// <summary>最近一次采集失败的具体原因；成功启动时为 null。</summary>
    public string? LastError { get; private set; }

    /// <summary>启动采集线程并等待音频客户端就绪；失败返回 false 且 LastError 说明原因。</summary>
    public bool Start()
    {
        lock (_lifecycleLock)
        {
            if (_disposed) return false;
            if (_thread is not null) return !_faulted && !_stopRequested;
            if (_hostHandle == IntPtr.Zero)
            {
                LastError = "主机句柄为空，无法启动系统声音采集";
                return false;
            }
            if (!QueryPerformanceFrequency(out long qpcHz) || qpcHz <= 0)
            {
                LastError = "QueryPerformanceFrequency 调用失败，无法为系统声音生成单调时间戳";
                return false;
            }
            _qpcFrequency = qpcHz;

            try
            {
                _thread = new Thread(CaptureThreadMain)
                {
                    IsBackground = true,
                    Name = "KenFutRemote.WasapiLoopback",
                    Priority = ThreadPriority.AboveNormal,
                };
                _thread.Start();
            }
            catch (Exception ex)
            {
                _thread = null;
                LastError = $"无法创建系统声音采集线程：{ex.Message}";
                return false;
            }
            _startWaiting = true;
        }

        try
        {
            if (!_ready.Wait(TimeSpan.FromSeconds(5)))
            {
                _stopRequested = true;
                LastError = "系统声音采集线程 5 秒内未就绪（音频驱动无响应）";
                return false;
            }
            return !_stopRequested && LastError is null;
        }
        finally
        {
            lock (_lifecycleLock)
            {
                _startWaiting = false;
                Monitor.PulseAll(_lifecycleLock);
            }
        }
    }

    /// <summary>取消采集并等待线程退出；主机句柄在此方法返回前不得释放。</summary>
    public void Dispose()
    {
        lock (_lifecycleLock)
        {
            if (_disposed) return;
            _disposed = true;
            _stopRequested = true;
            // 音频事件只由采集线程操作，避免停止方触碰已关闭的 Win32 HANDLE。
            // 驱动调用即使超时也必须等待 Join，不能继续释放 Rust 主机句柄。
            _thread?.Join();
            while (_startWaiting) Monitor.Wait(_lifecycleLock);
            _ready.Dispose();
            _thread = null;
        }
    }

    private void CaptureThreadMain()
    {
        bool comInitialized = false;
        try
        {
            int hr = CoInitializeEx(IntPtr.Zero, CoInitMultithreaded);
            if (hr < 0)
            {
                ReportFailure(hr == RpcEChangedMode
                    ? "系统声音采集线程已被初始化为其他 COM 单元模型，无法建立 MTA 音频客户端。"
                    : $"系统声音采集线程初始化 COM 失败：HRESULT 0x{hr:X8}");
                return;
            }
            comInitialized = true;
            if (!_stopRequested) RunCapture();
        }
        catch (Exception ex)
        {
            ReportFailure($"系统声音采集异常终止：{ex.Message}");
        }
        finally
        {
            if (comInitialized) CoUninitialize();
            _ready.Set();
        }
    }

    private void RunCapture()
    {
        IMMDeviceEnumerator? enumerator = null;
        IMMDevice? device = null;
        IAudioClient? client = null;
        IAudioCaptureClient? capture = null;
        IntPtr formatPtr = IntPtr.Zero;
        IntPtr eventHandle = IntPtr.Zero;
        bool streaming = false;
        try
        {
            enumerator = (IMMDeviceEnumerator)new MmDeviceEnumeratorComObject();
            int hr = enumerator.GetDefaultAudioEndpoint(EDataFlowRender, ERoleConsole, out device);
            if (hr < 0 || device is null)
            {
                ReportFailure($"没有可用的默认播放设备（HRESULT 0x{hr:X8}），系统声音无法采集。请先在 Windows 声音设置里启用一个播放设备。");
                return;
            }

            if (_stopRequested || !PrepareAudioStream(device, out client, out capture, out formatPtr, out eventHandle, out streaming)) return;
            _ready.Set();

            ulong lastTsUs = 0;
            while (!_stopRequested && !_faulted)
            {
                uint waited = WaitForSingleObject(eventHandle, 200);
                if (_stopRequested) break;
                if (waited == WaitTimeout) continue;
                if (waited != WaitObject0)
                {
                    ReportFailure(waited == WaitFailed
                        ? "等待音频事件失败（WaitForSingleObject 返回 WAIT_FAILED）"
                        : $"等待音频事件返回未知状态 0x{waited:X8}");
                    break;
                }
                PumpPackets(capture!, ref lastTsUs);
            }
        }
        catch (Exception ex)
        {
            ReportFailure($"系统声音采集异常终止：{ex.Message}");
        }
        finally
        {
            if (streaming && client is not null)
            {
                int stopHr = client.Stop();
                // 退出路径上停止失败只补一条诊断，不掩盖之前记录的真实错误。
                if (stopHr < 0) _onError?.Invoke($"停止 WASAPI 采集返回 HRESULT 0x{stopHr:X8}");
            }
            ReleaseCom(capture);
            ReleaseCom(client);
            if (eventHandle != IntPtr.Zero) CloseHandle(eventHandle);
            if (formatPtr != IntPtr.Zero) Marshal.FreeCoTaskMem(formatPtr);
            ReleaseCom(device);
            ReleaseCom(enumerator);
        }
    }

    /// <summary>
    /// 取默认渲染设备的混音格式；若它不是 48 kHz 可直接转换的格式，按 AUDCLNT_E_UNSUPPORTED_FORMAT
    /// 重试路径明确请求 PCM 48 kHz / 16-bit / 立体声，两条路都失败就把具体 HRESULT 交给界面。
    /// </summary>
    private bool PrepareAudioStream(
        IMMDevice device,
        out IAudioClient? client,
        out IAudioCaptureClient? capture,
        out IntPtr formatPtr,
        out IntPtr eventHandle,
        out bool streaming)
    {
        client = null;
        capture = null;
        formatPtr = IntPtr.Zero;
        eventHandle = IntPtr.Zero;
        streaming = false;

        if (!ActivateAudioClient(device, out client) || client is null) return false;

        int hr = client.GetMixFormat(out formatPtr);
        if (hr < 0 || formatPtr == IntPtr.Zero)
        {
            ReportFailure($"读取默认播放设备混音格式失败（HRESULT 0x{hr:X8}），系统声音无法采集。");
            return false;
        }

        WAVEFORMATEX mix = Marshal.PtrToStructure<WAVEFORMATEX>(formatPtr);
        bool mixFloat = IsFloatFormat(formatPtr, mix);
        string mixDesc = DescribeFormat(mix, mixFloat);
        bool convertible = mix.nSamplesPerSec == TargetSampleRate
                           && mix.nChannels >= 1
                           && ((mixFloat && mix.wBitsPerSample == 32)
                               || (!mixFloat && mix.wBitsPerSample == TargetBitsPerSample));

        if (!convertible)
        {
            // 混音格式无法直转：释放混音格式，改走「显式请求 PCM 48k」的重试路径。
            Marshal.FreeCoTaskMem(formatPtr);
            formatPtr = IntPtr.Zero;
            ReleaseCom(client);
            client = null;

            int retryHr = RequestExplicitPcm48k(device, out client, out formatPtr);
            if (client is null || formatPtr == IntPtr.Zero)
            {
                ReportFailure($"当前播放设备混音格式为 {mixDesc}，无法直接转成 48 kHz 立体声 PCM16；" +
                              $"改请求 PCM 48 kHz 也失败（HRESULT 0x{retryHr:X8}）。" +
                              "请在 Windows 声音设置中把该播放设备的采样率改为 48 kHz 后重试。");
                return false;
            }
            mixFloat = false;
            mix = Marshal.PtrToStructure<WAVEFORMATEX>(formatPtr);
        }

        _mixFloat = mixFloat;
        // 多声道设备按原始声道步长取样，只保留左前/右前两个通道组成标准立体声。
        _mixChannelStride = Math.Max(1, (int)mix.nChannels);

        uint streamFlags = StreamFlagsLoopback | StreamFlagsEventCallback;
        // 显式 PCM 重试已调用 Initialize，不能对同一个 IAudioClient 再次初始化。
        if (convertible && !InitializeStream(client!, formatPtr, streamFlags, out string? initFailure))
        {
            ReportFailure($"初始化环回音频流失败：{initFailure}");
            return false;
        }

        eventHandle = CreateEventW(IntPtr.Zero, manualReset: false, initialState: false, name: null);
        if (eventHandle == IntPtr.Zero)
        {
            ReportFailure("创建音频事件句柄失败（CreateEventW 返回空），系统声音无法采集。");
            return false;
        }
        hr = client!.SetEventHandle(eventHandle);
        if (hr < 0)
        {
            ReportFailure($"绑定音频事件句柄失败（HRESULT 0x{hr:X8}）。");
            return false;
        }

        Guid captureIid = IidAudioCaptureClient;
        hr = client.GetService(ref captureIid, out IntPtr capturePtr);
        if (hr < 0 || capturePtr == IntPtr.Zero)
        {
            ReportFailure($"获取 IAudioCaptureClient 失败（HRESULT 0x{hr:X8}），系统声音无法采集。");
            return false;
        }
        try
        {
            capture = (IAudioCaptureClient)Marshal.GetObjectForIUnknown(capturePtr);
        }
        finally
        {
            Marshal.Release(capturePtr);
        }

        hr = client.GetBufferSize(out uint frameCount);
        if (hr < 0)
        {
            ReportFailure($"读取音频缓冲帧数失败（HRESULT 0x{hr:X8}）。");
            return false;
        }
        if (frameCount > 0 && _pcm16.Length < frameCount * TargetChannels)
        {
            _pcm16 = new short[checked((int)frameCount * TargetChannels)];
        }

        if (_stopRequested) return false;
        hr = client.Start();
        if (hr < 0)
        {
            ReportFailure($"启动环回音频流失败（HRESULT 0x{hr:X8}）。");
            return false;
        }
        streaming = true;
        return true;
    }

    private bool ActivateAudioClient(IMMDevice device, out IAudioClient? client)
    {
        client = null;
        Guid iid = IidAudioClient;
        int hr = device.Activate(ref iid, ClsCtxAll, IntPtr.Zero, out IntPtr instance);
        if (hr < 0 || instance == IntPtr.Zero)
        {
            ReportFailure($"激活 IAudioClient 失败（HRESULT 0x{hr:X8}），系统声音无法采集。");
            return false;
        }
        try
        {
            client = (IAudioClient)Marshal.GetObjectForIUnknown(instance);
        }
        finally
        {
            Marshal.Release(instance);
        }
        return true;
    }

    /// <summary>
    /// 以显式 WAVEFORMATEX 请求 PCM 48 kHz / 16-bit / 立体声。共享模式下这要求设备本身支持该格式；
    /// 不支持时返回具体 HRESULT，由调用方转成面向用户的可操作提示。
    /// </summary>
    private int RequestExplicitPcm48k(IMMDevice device, out IAudioClient? client, out IntPtr formatPtr)
    {
        client = null;
        formatPtr = IntPtr.Zero;
        if (!ActivateAudioClient(device, out client) || client is null) return unchecked((int)0x80004005);

        var pcm = new WAVEFORMATEX
        {
            wFormatTag = WaveFormatPcm,
            nChannels = TargetChannels,
            nSamplesPerSec = TargetSampleRate,
            wBitsPerSample = TargetBitsPerSample,
            nBlockAlign = (ushort)(TargetChannels * TargetBitsPerSample / 8),
            nAvgBytesPerSec = (uint)(TargetSampleRate * TargetChannels * TargetBitsPerSample / 8),
            cbSize = 0,
        };
        formatPtr = Marshal.AllocCoTaskMem(Marshal.SizeOf<WAVEFORMATEX>());
        Marshal.StructureToPtr(pcm, formatPtr, fDeleteOld: false);

        uint streamFlags = StreamFlagsLoopback | StreamFlagsEventCallback;
        int hr = client.Initialize(ShareModeShared, streamFlags, BufferDuration100Ns, 0, formatPtr, IntPtr.Zero);
        if (hr < 0)
        {
            // 显式请求同样失败：把失败码原样返回，由上层组织成可操作的提示。
            Marshal.FreeCoTaskMem(formatPtr);
            formatPtr = IntPtr.Zero;
            ReleaseCom(client);
            client = null;
        }
        return hr;
    }

    /// <summary>
    /// 优先用 IAudioClient3 的最短共享模式周期开流；不可用或失败时回落到 IAudioClient 的 100 ms 缓冲。
    /// </summary>
    private static bool InitializeStream(IAudioClient client, IntPtr formatPtr, uint streamFlags, out string? failure)
    {
        failure = null;
        int engineHr = unchecked((int)0x80004005);
        if (client is IAudioClient3 client3)
        {
            engineHr = client3.GetSharedModeEnginePeriod(formatPtr, out uint defaultPeriod, out _, out uint minPeriod, out uint maxPeriod);
            if (engineHr >= 0)
            {
                uint floor = minPeriod == 0 ? 1u : minPeriod;
                uint ceiling = maxPeriod < floor ? floor : maxPeriod;
                uint period = Math.Clamp(defaultPeriod == 0 ? floor : defaultPeriod, floor, ceiling);
                int sharedHr = client3.InitializeSharedAudioStream(streamFlags, period, formatPtr, IntPtr.Zero);
                if (sharedHr >= 0) return true;
                engineHr = sharedHr;
            }
        }

        int hr = client.Initialize(ShareModeShared, streamFlags, BufferDuration100Ns, 0, formatPtr, IntPtr.Zero);
        if (hr >= 0) return true;
        failure = engineHr >= 0
            ? $"IAudioClient3 与 IAudioClient 开流均失败（HRESULT 0x{hr:X8}）"
            : $"IAudioClient3 不可用（HRESULT 0x{engineHr:X8}），IAudioClient 开流失败（HRESULT 0x{hr:X8}）";
        return false;
    }

    /// <summary>把当前可读的音频包读空；每次唤醒最多处理 64 个包，保证停止路径不被长时间占用。</summary>
    private void PumpPackets(IAudioCaptureClient capture, ref ulong lastTsUs)
    {
        for (int guard = 0; guard < 64 && !_stopRequested && !_faulted; guard++)
        {
            int hr = capture.GetNextPacketSize(out uint framesInNext);
            if (hr == AudClntEDeviceInvalidated)
            {
                ReportFailure("默认播放设备已失效（AUDCLNT_E_DEVICE_INVALIDATED），系统声音采集已停止；请重新连接或检查播放设备。");
                return;
            }
            if (hr < 0)
            {
                ReportFailure($"读取音频包长度失败（HRESULT 0x{hr:X8}），系统声音采集已停止。");
                return;
            }
            if (framesInNext == 0) return;

            hr = capture.GetBuffer(out IntPtr data, out uint frames, out uint flags, out _, out _);
            if (hr == AudClntEDeviceInvalidated)
            {
                ReportFailure("默认播放设备已失效（AUDCLNT_E_DEVICE_INVALIDATED），系统声音采集已停止；请重新连接或检查播放设备。");
                return;
            }
            if (hr == AudClntSBufferEmpty) return;
            if (hr < 0)
            {
                ReportFailure($"读取音频数据失败（HRESULT 0x{hr:X8}），系统声音采集已停止。");
                return;
            }
            if (frames == 0)
            {
                int emptyHr = capture.ReleaseBuffer(0);
                if (emptyHr < 0) ReportFailure($"归还空音频缓冲失败（HRESULT 0x{emptyHr:X8}）。");
                return;
            }

            try
            {
                SendConverted(data, frames, (flags & BufferFlagsSilent) != 0, ref lastTsUs);
            }
            finally
            {
                int releaseHr = capture.ReleaseBuffer(frames);
                if (releaseHr < 0 && !_faulted)
                {
                    ReportFailure($"归还音频缓冲失败（HRESULT 0x{releaseHr:X8}），系统声音采集已停止。");
                }
            }
        }
    }

    private void SendConverted(IntPtr data, uint frames, bool silent, ref ulong lastTsUs)
    {
        int needed = checked((int)frames * TargetChannels);
        if (_pcm16.Length < needed) _pcm16 = new short[needed];

        if (!QueryPerformanceCounter(out long qpc))
        {
            ReportFailure("QueryPerformanceCounter 调用失败，无法为系统声音生成单调时间戳。");
            return;
        }
        ulong tsUs = ToMonotonicMicroseconds(qpc, ref lastTsUs);

        fixed (short* dst = _pcm16)
        {
            if (silent || data == IntPtr.Zero)
            {
                new Span<short>(dst, needed).Clear();
            }
            else if (_mixFloat)
            {
                // 混音格式是 float32：夹紧到 [-1, 1] 后再转 int16，避免爆音。
                float* src = (float*)data;
                for (int i = 0; i < (int)frames; i++)
                {
                    float left = src[i * _mixChannelStride];
                    float right = _mixChannelStride > 1 ? src[i * _mixChannelStride + 1] : left;
                    dst[i * 2] = ToPcm16(left);
                    dst[i * 2 + 1] = ToPcm16(right);
                }
            }
            else
            {
                // 混音格式已是 16-bit PCM：多声道设备按原始声道步长取样，只保留左前/右前两个通道。
                short* src = (short*)data;
                for (int i = 0; i < (int)frames; i++)
                {
                    short left = src[i * _mixChannelStride];
                    short right = _mixChannelStride > 1 ? src[i * _mixChannelStride + 1] : left;
                    dst[i * 2] = left;
                    dst[i * 2 + 1] = right;
                }
            }

            int rc = KfrStreamNative.CoreHostSendAudioPcm16(_hostHandle, tsUs, dst, (uint)needed);
            if (rc == KfrStreamNative.MediaErrAudioPermissionDenied)
            {
                ReportFailure("本次远端会话没有「允许声音」权限，系统声音采集已停止（可在权限设置中重新开启）。");
                return;
            }
            if (rc is KfrStreamNative.MediaErrNoConnection or KfrStreamNative.MediaErrSendFailed)
            {
                ReportFailure($"音频数据报发送失败（返回码 {rc}）：对端连接可能已经断开，系统声音采集已停止。");
                return;
            }
            if (rc == KfrStreamNative.MediaErrNotReady)
            {
                // 对端没有协商声音通道时主机不安装 Opus 编码器，这里停采即可，不必每帧重试。
                ReportFailure("对端没有启用声音通道（返回码 -5），系统声音采集已停止。");
                return;
            }
            if (rc == KfrStreamNative.MediaErrInvalidArgument)
            {
                ReportFailure("核心判定音频缓冲区参数非法，系统声音采集已停止；请反馈该问题以便修正采样格式换算。");
                return;
            }
            if (rc < 0)
            {
                _consecutiveSendFailures++;
                if (_consecutiveSendFailures >= MaxConsecutiveSendFailures)
                {
                    ReportFailure($"连续 {_consecutiveSendFailures} 次发送系统声音失败（返回码 {rc}），系统声音采集已停止。");
                }
                return;
            }
            _consecutiveSendFailures = 0;
        }
    }

    /// <summary>
    /// QueryPerformanceCounter 直接换算成微秒；严格递增，避免时间戳回退让对端音频时钟抖动。
    /// </summary>
    private ulong ToMonotonicMicroseconds(long qpc, ref ulong lastTsUs)
    {
        double us = qpc * 1_000_000.0 / _qpcFrequency;
        ulong ts = us <= 0 ? 1UL : (ulong)us;
        if (ts <= lastTsUs) ts = lastTsUs + 1;
        lastTsUs = ts;
        return ts;
    }

    private static short ToPcm16(float sample)
    {
        if (float.IsNaN(sample)) return 0;
        float clamped = sample > 1f ? 1f : sample < -1f ? -1f : sample;
        return (short)MathF.Round(clamped * 32767f);
    }

    private static bool IsFloatFormat(IntPtr formatPtr, in WAVEFORMATEX format)
    {
        if (format.wFormatTag == WaveFormatIeeeFloat) return true;
        if (format.wFormatTag != WaveFormatExtensible || format.cbSize < 22) return false;
        WAVEFORMATEXTENSIBLE extensible = Marshal.PtrToStructure<WAVEFORMATEXTENSIBLE>(formatPtr);
        return extensible.subFormat == SubTypeIeeeFloat;
    }

    private static string DescribeFormat(in WAVEFORMATEX format, bool isFloat)
    {
        string tag = format.wFormatTag == WaveFormatExtensible
            ? (isFloat ? "EXTENSIBLE/IEEE_FLOAT" : "EXTENSIBLE/PCM")
            : isFloat ? "IEEE_FLOAT" : format.wFormatTag == WaveFormatPcm ? "PCM" : $"0x{format.wFormatTag:X4}";
        return $"{format.nSamplesPerSec} Hz / {format.nChannels} ch / {format.wBitsPerSample}-bit {tag}";
    }

    private void ReportFailure(string message)
    {
        if (_faulted) return;
        _faulted = true;
        LastError = message;
        _ready.Set();
        _onError?.Invoke(message);
    }

    internal static void ReleaseCom(object? comObject)
    {
        if (comObject is null) return;
        try
        {
            Marshal.ReleaseComObject(comObject);
        }
        catch (ArgumentException)
        {
            // 该对象已由运行期释放过（不是 COM 运行期包装），这里无需再次释放。
        }
    }
}
