// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Unified in-process Host (`kfr_core_host_*`, one process & one TLS cert on single-port UDP :52888)
// and Remote Media Client (`kfr_core_media_client_*` + shared `D3D11VideoSurface` + D3D11VA hardware decode).

using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text.Json;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Rendering;

namespace KenFutRemote.WinUI.Media;

/// <summary>
/// Single-process unified Host: auth/pairing media (`ALPN "kfr-lan-direct-v1"`) and E2EE media
/// (`ALPN "kfr-media-v1"`) share the same UDP `:52888` endpoint and ONE identity cert inside
/// `kfr_core.dll`, with DXGI capture + WMF hardware encode + WASAPI loopback audio + Win32 SendInput.
/// </summary>
public sealed class WindowsUnifiedHost : IDisposable
{
    private const int DXGI_ERROR_WAIT_TIMEOUT = unchecked((int)0x887A0027);
    private const int DXGI_ERROR_ACCESS_LOST = unchecked((int)0x887A0026);
    // 画面连续静止这么久之后转入静态帧率；输入事件或第一帧变化立刻回到实时帧率。
    private const long StaticEnterMs = 300;
    // 收到远端输入后保持实时帧率的窗口，避免一次点击后立刻又降频。
    private const long InputLiveWindowMs = 1000;
    private const int DefaultStaticFps = 5;

    // IDXGIOutput1 的虚表顺序为 GetDisplayModeList1 / FindClosestMatchingMode1 / GetDisplaySurfaceData1 /
    // DuplicateOutput，所以 DuplicateOutput 排在 IDXGIOutput 的 19 个槽位之后的第 4 个，即 22。
    private const int IDXGIOutput1_DuplicateOutput = 22;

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
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern uint RegisterClipboardFormatW(string lpszFormat);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)] private static extern uint DragQueryFileW(IntPtr hDrop, uint iFile, char[]? lpszFile, uint cch);
    [DllImport("kernel32.dll")] private static extern nuint GlobalSize(IntPtr hMem);
    private const uint CF_HDROP = 15;
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint uFlags, nuint dwBytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalFree(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr hMem);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr hMem);

    private readonly object _lock = new();
    private readonly ManualResetEventSlim _relayAttachIdle = new(true);
    private int _activeRelayAttaches;
    private bool _stoppingHost;
    private readonly Action<string>? _onLog;
    public event Action<bool>? PrivacyModeRequested;
    public event Action? SendSasRequested;
    public event Action<bool, uint, uint, ushort>? VirtualDisplayToggleRequested;
    public event Action? SessionDisconnected;
    public event Action<byte[]>? ClipboardImageReceived;
    private IntPtr _hostHandle;
    private InputCallbackDelegate? _inputCbKeepAlive;
    private SessionCallbackDelegate? _sessionCbKeepAlive;
    private ControlCallbackDelegate? _controlCbKeepAlive;
    private volatile bool _captureRunning;
    // 只通过 Interlocked / Volatile 访问，不声明 volatile 是为了能按引用传给编码发送辅助方法。
    private int _forceIdrFlag;
    private readonly WindowsFileClipboardOfferController _fileClipboardOffer = new();
    private readonly object _captureLock = new();
    private Thread? _captureThread;
    private Thread? _peripheralsThread;
    private WindowsDisplayTopology? _displayTopology;
    private sealed record CapturedDisplay(WindowsDisplayTopology Topology, WindowsDisplay Display);
    private CapturedDisplay? _captureDisplay;
    private WindowsDisplay? _selectedDisplay;
    private readonly object _displayLock = new();
    private int _captureRequest;
    private ulong _lastEncodedFrame;
    private byte _curCodec = 2;
    private uint _curW = 2560, _curH = 1440, _curBitrateKbps = 24_000;
    private ushort _curFps = 120;
    private string _lastSyncedClipboard = "";
    private uint _lastClipboardSeq;
    private ulong _localClipMsgSeq;
    private readonly object _audioLock = new();
    private WasapiLoopbackAudioCapture? _audioCapture;
    private long _lastInputTicks;
    private int _staticFps = DefaultStaticFps;
    // _audioLock 保护采集对象、代次号及音频 FFI 对主机句柄的使用。
    private int _audioGeneration;
    private bool _audioSessionActive;
    private bool _audioTransmissionEnabled = true;
    private int _audioRequest;

    public bool IsRunning { get { lock (_lock) return _hostHandle != IntPtr.Zero; } }
    public string? LastError { get; private set; }

    /// <summary>最近一次系统声音采集失败的具体原因；成功启动或未启动时为 null。</summary>
    public string? LastAudioError { get; private set; }

    /// <summary>静态桌面采集帧率（1..15 帧/秒），画面变化或远端输入会立即恢复实时帧率。</summary>
    public ushort StaticFps
    {
        get => (ushort)Volatile.Read(ref _staticFps);
        set => Volatile.Write(ref _staticFps, Math.Clamp((int)value, 1, 15));
    }

    public WindowsUnifiedHost(Action<string>? onLog = null) => _onLog = onLog;

    public bool Start(
        KfrUnifiedStoreClient store,
        string displayName,
        string tempPasscode,
        uint nativeW,
        uint nativeH,
        ushort maxFps = 144,
        ushort staticFps = 0,
        string bindAddr = "0.0.0.0:52888")
    {
        string? capabilityLog;
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero) return true;
            if (!store.IsOpen) { LastError = store.OpenError ?? "统一状态库未初始化"; return false; }

            _inputCbKeepAlive = OnNativeInput;
            _sessionCbKeepAlive = OnNativeSession;
            if (staticFps != 0) StaticFps = staticFps;

            byte codecsMask = ProbeCodecsMask(out string probeDetail);
            capabilityLog = $"codecs_mask=0x{codecsMask:X2}｜{probeDetail}｜static_fps={StaticFps}";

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
                codecsMask,
                KfrStreamNative.PermAll,
                StaticFps,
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

            // 记录核心实际协商出的媒体能力，排查「为什么只有 H.264」时不用猜。
            try
            {
                IntPtr capsPtr = KfrStreamNative.CoreHostCapabilitiesJson(h);
                if (capsPtr != IntPtr.Zero)
                {
                    string? capsJson = Marshal.PtrToStringUTF8(capsPtr);
                    KfrStreamNative.StringFree(capsPtr);
                    if (!string.IsNullOrWhiteSpace(capsJson)) capabilityLog += $"｜核心能力：{capsJson}";
                }
            }
            catch (EntryPointNotFoundException)
            {
                // 旧版 kfr_core.dll 没有能力查询导出：主机已启动，只是少一条诊断，不影响推流。
                capabilityLog += "｜kfr_core.dll 缺少能力查询导出（旧版 DLL）";
            }
        }
        _onLog?.Invoke(capabilityLog ?? "codecs_mask 探测结果为空");
        _onLog?.Invoke($"统一单端口主机已就绪 ({bindAddr}，认证与媒体共用同一监听端口与证书)");
        return true;
    }

    /// <summary>主机当前授予远端会话的权限位图；主机未运行时返回 0。</summary>
    public ushort GrantedPermissions()
    {
        IntPtr h;
        lock (_lock) h = _hostHandle;
        return h == IntPtr.Zero ? (ushort)0 : KfrStreamNative.CoreHostGrantedPermissions(h);
    }

    /// <summary>
    /// 整张替换权限位图并立刻生效，返回本次新撤销的位。声音权限被撤销时同步停掉环回采集；
    /// 重新放开时如果正在串流就立刻恢复采集。
    /// </summary>
    public ushort SetPermissions(ushort permissions)
    {
        lock (_audioLock)
        {
            IntPtr h;
            lock (_lock) h = _hostHandle;
            if (h == IntPtr.Zero)
            {
                string hostNotRunning = "主机未运行，权限开关暂时无法生效";
                LastError = hostNotRunning;
                _onLog?.Invoke(hostNotRunning);
                return 0;
            }

            ushort revoked = KfrStreamNative.CoreHostSetPermissions(h, permissions);
            if ((revoked & KfrStreamNative.PermAudio) != 0)
            {
                ++_audioGeneration;
                StopAudioCaptureLocked();
                string audioRevoked = "已关闭「允许声音」，系统声音采集已停止。";
                LastAudioError = audioRevoked;
                _onLog?.Invoke(audioRevoked);
            }
            else if ((permissions & KfrStreamNative.PermAudio) != 0 && _audioSessionActive && _audioCapture is null)
            {
                QueueAudioCaptureLocked(h);
            }
            if (revoked != 0) _onLog?.Invoke($"远端会话权限已更新，本次撤销位 0x{revoked:X2}");
            return revoked;
        }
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

    public MediaTimingSnapshotDto? GetTimingSnapshot()
    {
        IntPtr h;
        lock (_lock) h = _hostHandle;
        if (h == IntPtr.Zero) return null;
        IntPtr ptr = KfrStreamNative.CoreHostTimingJson(h);
        if (ptr == IntPtr.Zero) return null;
        try
        {
            string? json = Marshal.PtrToStringUTF8(ptr);
            return string.IsNullOrWhiteSpace(json) ? null : JsonSerializer.Deserialize<MediaTimingSnapshotDto>(json);
        }
        finally { KfrStreamNative.StringFree(ptr); }
    }

    public Task<int> AuthorizeAndAttachRelayAsync(
        string sessionId,
        string clientDeviceId,
        string clientEd25519PubHex,
        string relayAddr,
        string ticketIdHex,
        string relaySpkiPinHex,
        ushort maxPermissions = 0x01FF) =>
        Task.Run(() =>
        {
            IntPtr h;
            lock (_lock)
            {
                if (_stoppingHost || _hostHandle == IntPtr.Zero) return -1;
                h = _hostHandle;
                if (++_activeRelayAttaches == 1) _relayAttachIdle.Reset();
            }
            try
            {
                int authRc = KfrStreamNative.CoreHostAuthorizeRelaySessionScoped(
                    h, sessionId, clientDeviceId, clientEd25519PubHex, maxPermissions);
                if (authRc != 0) return authRc;
                return KfrStreamNative.CoreHostAttachRelay(h, relayAddr, ticketIdHex, relaySpkiPinHex);
            }
            finally
            {
                lock (_lock)
                {
                    if (--_activeRelayAttaches <= 0)
                    {
                        _activeRelayAttaches = 0;
                        _relayAttachIdle.Set();
                    }
                }
            }
        });

    public void Stop()
    {
        lock (_lock) { _stoppingHost = true; }
        // 必须等到所有活跃中转调用彻底返回（Rust 内部已有 10 秒超时上限），才能释放 _hostHandle。
        _relayAttachIdle.Wait();
        IntPtr h;
        lock (_audioLock)
        {
            _audioSessionActive = false;
            ++_audioGeneration;
            StopAudioCaptureLocked();
            lock (_lock) { h = _hostHandle; _hostHandle = IntPtr.Zero; }
        }
        StopCaptureThread();
        if (h != IntPtr.Zero)
        {
            KfrStreamNative.CoreHostSetControlCallback(h, IntPtr.Zero, IntPtr.Zero);
            KfrStreamNative.CoreHostStop(h);
        }
        lock (_lock)
        {
            _inputCbKeepAlive = null;
            _sessionCbKeepAlive = null;
            _controlCbKeepAlive = null;
            _stoppingHost = false;
        }
    }

    public void Dispose()
    {
        Stop();
        _fileClipboardOffer.Dispose();
    }

    private void OnNativeInput(IntPtr ctx, byte type, int a, int b, int c, int d)
    {
        // 任何远端输入到达都视为「用户在用」，静态画面节流必须立刻解除。
        MarkInputActivity();
        switch (type)
        {
            case 0x01:
                if (Volatile.Read(ref _captureDisplay) is { } current)
                {
                    var (x, y) = current.Topology.Map(current.Display, a, b);
                    WindowsInputInjector.InjectMouseAbs(x, y);
                }
                break;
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
            Interlocked.Increment(ref _captureRequest);
            lock (_displayLock)
            {
                _selectedDisplay = null;
                _displayTopology = null;
                Volatile.Write(ref _captureDisplay, null);
            }
            _curCodec = codec; _curW = w; _curH = h; _curFps = fps; _curBitrateKbps = bitrateKbps;
            _onLog?.Invoke($"远端设备已接入 ({w}×{h} @ {fps} FPS, {bitrateKbps / 1000} Mbps)");
            StartCaptureThread(codec, w, h, fps, bitrateKbps);

            lock (_audioLock)
            {
                IntPtr hostHandle;
                lock (_lock) hostHandle = _hostHandle;
                if (hostHandle == IntPtr.Zero) return;
                _audioSessionActive = true;
                _audioTransmissionEnabled = true;
                Interlocked.Increment(ref _audioRequest);
                ++_audioGeneration;
                StopAudioCaptureLocked();
                QueueAudioCaptureLocked(hostHandle);
            }
        }
        else if (state == 2)
        {
            Interlocked.Increment(ref _captureRequest);
            _onLog?.Invoke("远端设备已断开，停止采集与硬件编码并释放残余键鼠状态");
            WindowsInputInjector.ReleaseAllInputs();
            _fileClipboardOffer.Clear();
            lock (_audioLock)
            {
                _audioSessionActive = false;
                Interlocked.Increment(ref _audioRequest);
                ++_audioGeneration;
                StopAudioCaptureLocked();
            }
            StopCaptureThread();
            SessionDisconnected?.Invoke();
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
            else if (type == "clipboard_image" && doc.RootElement.TryGetProperty("data_base64", out var imgProp))
            {
                string b64 = imgProp.GetString() ?? "";
                if (!string.IsNullOrEmpty(b64) && b64.Length <= 12 * 1024 * 1024)
                {
                    try
                    {
                        byte[] pngBytes = Convert.FromBase64String(b64);
                        ClipboardImageReceived?.Invoke(pngBytes);
                    }
                    catch (FormatException ex) { Trace.WriteLine($"[kfr-host] malformed clipboard_image base64: {ex.Message}"); }
                }
            }
            else if (type == "clipboard_file_offer" && doc.RootElement.TryGetProperty("entries", out var entriesProp) && entriesProp.ValueKind == JsonValueKind.Array)
            {
                var items = new List<(string Name, ulong Size, string RemotePath)>();
                var offerEntries = new List<WindowsClipboardFileEntry>();
                foreach (var el in entriesProp.EnumerateArray())
                {
                    string name = el.TryGetProperty("name", out var np) ? (np.GetString() ?? "") : "";
                    string remotePath = el.TryGetProperty("remote_path", out var rp) ? (rp.GetString() ?? "") : "";
                    ulong size = el.TryGetProperty("size", out var sp) && sp.TryGetUInt64(out ulong s) ? s : 0;
                    if (string.IsNullOrWhiteSpace(name) || string.IsNullOrWhiteSpace(remotePath)) continue;
                    items.Add((name, size, remotePath));
                    offerEntries.Add(new WindowsClipboardFileEntry(name, size));
                }
                if (offerEntries.Count > 0)
                {
                    _fileClipboardOffer.Offer(offerEntries, () =>
                        Task.FromResult<IReadOnlyList<string>>(items.Select(x => x.RemotePath).Where(File.Exists).ToList()));
                }
            }
            else if (type == "reconfigure_stream")
            {
                uint w = doc.RootElement.TryGetProperty("width", out var wp) && wp.GetUInt32() >= 640 ? wp.GetUInt32() : _curW;
                uint h = doc.RootElement.TryGetProperty("height", out var hp) && hp.GetUInt32() >= 360 ? hp.GetUInt32() : _curH;
                ushort fps = doc.RootElement.TryGetProperty("fps", out var fp) ? (ushort)Math.Clamp((int)fp.GetUInt16(), 30, 240) : _curFps;
                uint br = doc.RootElement.TryGetProperty("bitrate_kbps", out var bp) ? Math.Clamp(bp.GetUInt32(), 2000u, 500_000u) : _curBitrateKbps;
                uint? display = doc.RootElement.TryGetProperty("display_index", out var dp) && dp.TryGetUInt32(out uint index) ? index : null;
                int request = Interlocked.Increment(ref _captureRequest);
                ThreadPool.QueueUserWorkItem(_ => ReconfigureCapture(w, h, fps, br, display, request));
            }
            else if (type == "audio_config" && doc.RootElement.TryGetProperty("enabled", out var audioEnabled) &&
                audioEnabled.ValueKind is JsonValueKind.True or JsonValueKind.False)
            {
                bool enabled = audioEnabled.GetBoolean();
                int request = Interlocked.Increment(ref _audioRequest);
                ThreadPool.QueueUserWorkItem(_ => SetRemoteAudio(enabled, request));
            }
            else if (type == "privacy_mode")
            {
                bool enabled = doc.RootElement.TryGetProperty("enabled", out var ep) && ep.GetBoolean();
                _onLog?.Invoke($"收到远端隐私屏切换请求：{(enabled ? "开启" : "关闭")}");
                PrivacyModeRequested?.Invoke(enabled);
            }
            else if (type == "send_sas")
            {
                _onLog?.Invoke("收到远端 Ctrl+Alt+Del (SAS) 注入请求");
                SendSasRequested?.Invoke();
            }
            else if (type == "virtual_display_toggle")
            {
                bool enabled = doc.RootElement.TryGetProperty("enabled", out var ep) && ep.GetBoolean();
                uint w = doc.RootElement.TryGetProperty("width", out var wp) ? wp.GetUInt32() : 1920u;
                uint h = doc.RootElement.TryGetProperty("height", out var hp) ? hp.GetUInt32() : 1080u;
                ushort hz = doc.RootElement.TryGetProperty("refresh_hz", out var rzp) ? rzp.GetUInt16() : (ushort)60;
                _onLog?.Invoke($"收到远端虚拟显示器切换请求：{(enabled ? "开启" : "关闭")} {w}×{h}@{hz}Hz");
                VirtualDisplayToggleRequested?.Invoke(enabled, w, h, hz);
            }
        }
        catch (Exception ex) { Trace.WriteLine($"[kfr-host] ignored malformed control JSON: {ex.Message}"); }
    }

    private void ReconfigureCapture(uint width, uint height, ushort fps, uint bitrate, uint? displayIndex, int? request = null)
    {
        lock (_captureLock)
        {
            if (!_captureRunning || (request.HasValue && request.Value != Volatile.Read(ref _captureRequest))) return;
            WindowsDisplay? display = null;
            CaptureSetup? prepared = null;
            if (displayIndex is uint index)
            {
                WindowsDisplayTopology? topology;
                lock (_displayLock)
                {
                    topology = _displayTopology;
                    if (topology is not null && index < topology.Displays.Length)
                        display = topology.Displays[(int)index];
                }
                if (topology is null || display is null)
                {
                    ReportDisplayFailure("选中的显示器已断开，请重新选择。");
                    return;
                }
                width = (uint)display.Width;
                height = (uint)display.Height;
                if (Volatile.Read(ref _captureDisplay)?.Display.Handle != display.Handle)
                {
                    try { prepared = PrepareCapture(topology, (int)index, _curCodec, width, height, fps, bitrate); }
                    catch (Exception ex)
                    {
                        ReportDisplayFailure(ex.Message);
                        return;
                    }
                }
                if (request.HasValue && request.Value != Volatile.Read(ref _captureRequest))
                {
                    prepared?.Dispose();
                    return;
                }
                lock (_displayLock) _selectedDisplay = display;
            }
            _curW = width; _curH = height; _curFps = fps; _curBitrateKbps = bitrate;
            StartCaptureThread(_curCodec, width, height, fps, bitrate, prepared);
        }
    }

    private void StartCaptureThread(byte codec, uint targetW, uint targetH, ushort fps, uint bitrateKbps, CaptureSetup? prepared = null)
    {
        lock (_captureLock)
        {
            lock (_lock)
            {
                if (_hostHandle == IntPtr.Zero)
                {
                    prepared?.Dispose();
                    return;
                }
            }
            StopCaptureThread();
            _captureRunning = true;
            Interlocked.Exchange(ref _forceIdrFlag, 1);
            _captureThread = new Thread(() => CaptureAndEncodeLoop(codec, targetW, targetH, fps, bitrateKbps, prepared))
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
    }

    private void StopCaptureThread()
    {
        lock (_captureLock)
        {
            _captureRunning = false;
            // 编码和外设线程也会使用同一个 Rust 主机句柄，不能在 Join 超时后继续释放它。
            var t = _captureThread;
            if (t is not null && t.IsAlive && t != Thread.CurrentThread) t.Join();
            _captureThread = null;
            var pt = _peripheralsThread;
            if (pt is not null && pt.IsAlive && pt != Thread.CurrentThread) pt.Join();
            _peripheralsThread = null;
        }
    }

    private void MarkInputActivity() => Interlocked.Exchange(ref _lastInputTicks, Stopwatch.GetTimestamp());

    /// <summary>距离上一次远端输入过去了多少毫秒；从未收到输入时返回最大值。</summary>
    private long InputActivityAgeMs()
    {
        long ticks = Volatile.Read(ref _lastInputTicks);
        if (ticks == 0) return long.MaxValue;
        return (long)((Stopwatch.GetTimestamp() - ticks) * 1000.0 / Stopwatch.Frequency);
    }

    /// <summary>
    /// 判断当前是否降频到静态帧率：画面连续静止超过阈值、且远端近期没有输入。
    /// 静态帧率不低于实时帧率时不存在可降空间，直接按实时帧率跑。
    /// </summary>
    private bool IsStaticMode(ushort fps, long msSinceChange)
    {
        if (StaticFps >= fps) return false;
        if (InputActivityAgeMs() < InputLiveWindowMs) return false;
        return msSinceChange >= StaticEnterMs;
    }

    /// <summary>
    /// 编码一帧并发送。返回 1 表示已编码并发出，0 表示已递交硬件编码器但本轮没有输出（异步管线正常状态，
    /// 下一轮会取到），-1 表示编码器失败，-2 表示主机句柄已不可用。
    /// </summary>
    private unsafe int EncodeAndSendFrame(
        IntPtr enc, byte codec, IntPtr srcTex, uint encW, uint encH, ulong ptsUs,
        byte* outBuf, int outCap, ref ulong frameId, ref int forceIdr,
        ulong captureStartUs = 0, ulong captureDoneUs = 0)
    {
        byte forceIdrNow = (byte)Interlocked.Exchange(ref forceIdr, 0);
        ulong encodeStartUs = KfrStreamNative.MediaTimingNowUs();
        int encRc = KfrStreamNative.WinEncEncodeTexture(enc, srcTex, ptsUs, forceIdrNow, outBuf, (uint)outCap, out uint outLen, out byte isIdr);
        ulong encodeDoneUs = KfrStreamNative.MediaTimingNowUs();
        if (encRc < 0)
        {
            // 编码失败不能把关键帧请求丢掉，否则对端会一直等不到可解码画面。
            Interlocked.Exchange(ref forceIdr, 1);
            return -1;
        }
        if (encRc != 1 || outLen == 0) return 0;

        IntPtr hostHandle;
        lock (_lock) hostHandle = _hostHandle;
        if (hostHandle == IntPtr.Zero) return -2;

        frameId++;
        int sendRc = KfrStreamNative.CoreHostSendFrameTimed(
            hostHandle, frameId, ptsUs, codec, isIdr != 0 ? (byte)0x01 : (byte)0x00, (ushort)encW, (ushort)encH,
            outBuf, outLen, captureStartUs, captureDoneUs, encodeStartUs, encodeDoneUs);
        if (sendRc == 1) Interlocked.Exchange(ref forceIdr, 1);
        return 1;
    }

    /// <summary>把编码器自己报告的诊断（例如 ICodecAPI 缺失）写进日志，而不是悄悄跳过低延迟设置。</summary>
    private void LogEncoderDiagnostic(IntPtr enc)
    {
        try
        {
            IntPtr textPtr = KfrStreamNative.WinEncDiagnostic(enc);
            string? text = textPtr == IntPtr.Zero ? null : Marshal.PtrToStringUTF8(textPtr);
            if (!string.IsNullOrWhiteSpace(text)) _onLog?.Invoke($"硬件编码器：{text}");
        }
        catch (EntryPointNotFoundException)
        {
            _onLog?.Invoke("kfr_core.dll 缺少编码器诊断导出（旧版 DLL），本次无法报告低延迟设置结果");
        }
    }

    /// <summary>
    /// 按硬件探测结果拼 codecs_mask：低三位是真实存在的硬件编码器，0x08 / 0x10 只在
    /// 「编码器 MFT 宣告 4:4:4」「10-bit 编码格式 + 显示器确实运行在 HDR10」同时成立时才置位。
    /// 探测失败一律回落到 H.264，不猜测高保真能力。
    /// </summary>
    private byte ProbeCodecsMask(out string detail)
    {
        byte mask = 0;
        try
        {
            if (KfrStreamNative.WinCodecProbeEncoderCaps(out KfrStreamNative.WinEncoderCaps caps) != 0)
            {
                detail = "硬件编码器能力探测返回失败，仅下发 H.264，不下发 4:4:4 / HDR10 能力位";
                return KfrStreamNative.CodecMaskH264;
            }

            if (caps.H264 != 0) mask |= KfrStreamNative.CodecMaskH264;
            if (caps.Hevc != 0) mask |= KfrStreamNative.CodecMaskHevc;
            if (caps.Av1 != 0) mask |= KfrStreamNative.CodecMaskAv1;
            if (mask == 0) mask = KfrStreamNative.CodecMaskH264;

            (bool hdrActive, string hdrDetail) = IntelGpuDiagnostics.DetectHdrDisplay();
            bool tenBitEncoder = caps.HevcMain10 != 0 || caps.Av1TenBit != 0;
            // 只有编码封装真的能按 4:4:4 / 10-bit 编码时才下发高保真能力位：只凭驱动注册信息就置位，
            // 会让主机承诺一幅它实际发不出来的画面（编码器仍按 NV12 8-bit 输出）。
            if (caps.HighFidelityEncodePath != 0)
            {
                if (caps.Chroma444 != 0) mask |= KfrStreamNative.CodecMaskAllowChroma444;
                if (tenBitEncoder && hdrActive) mask |= KfrStreamNative.CodecMaskAllowHdr10;
            }

            detail = $"编码器 H.264={caps.H264} HEVC={caps.Hevc} AV1={caps.Av1}，" +
                     $"HEVC Main10={caps.HevcMain10} AV1 10-bit={caps.Av1TenBit} 4:4:4={caps.Chroma444}，" +
                     $"端到端高保真编码={(caps.HighFidelityEncodePath != 0 ? "支持" : "不支持（当前只输出 NV12 8-bit）")}，" +
                     $"显示器 HDR={hdrDetail}";
        }
        catch (EntryPointNotFoundException)
        {
            detail = "kfr_core.dll 缺少硬件编码器能力探测导出（旧版 DLL），仅下发 H.264";
            return KfrStreamNative.CodecMaskH264;
        }
        catch (DllNotFoundException)
        {
            detail = "kfr_core.dll 未加载，无法探测硬件编码器，仅下发 H.264";
            return KfrStreamNative.CodecMaskH264;
        }
        return mask;
    }

    private void QueueAudioCaptureLocked(IntPtr host)
    {
        int generation = _audioGeneration;
        ThreadPool.QueueUserWorkItem(_ => StartAudioCaptureIfPermitted(host, generation));
    }

    private void SetRemoteAudio(bool enabled, int request)
    {
        lock (_audioLock)
        {
            if (request != Volatile.Read(ref _audioRequest) || !_audioSessionActive ||
                _audioTransmissionEnabled == enabled) return;
            _audioTransmissionEnabled = enabled;
            ++_audioGeneration;
            if (!enabled)
            {
                StopAudioCaptureLocked();
                return;
            }
            lock (_lock)
            {
                if (_hostHandle != IntPtr.Zero) QueueAudioCaptureLocked(_hostHandle);
            }
        }
    }

    /// <summary>
    /// 会话建立后按主机权限决定是否启动系统声音采集。没有声音权限只是不发声音，但失败原因必须留给界面。
    /// </summary>
    private void StartAudioCaptureIfPermitted(IntPtr host, int generation)
    {
        WasapiLoopbackAudioCapture capture;
        lock (_audioLock)
        {
            if (!_audioSessionActive || !_audioTransmissionEnabled || generation != _audioGeneration || _audioCapture is not null) return;
            lock (_lock)
            {
                if (_hostHandle != host) return;
            }
            ushort granted = KfrStreamNative.CoreHostGrantedPermissions(host);
            if ((granted & KfrStreamNative.PermAudio) == 0)
            {
                string noPermission = "本次会话没有「允许声音」权限，系统声音不会发送。";
                LastAudioError = noPermission;
                _onLog?.Invoke(noPermission);
                return;
            }

            // 初始化之前登记；停止方即使在 Start 之前到达，也能取消同一个对象。
            capture = new WasapiLoopbackAudioCapture(host, OnAudioCaptureError);
            _audioCapture = capture;
        }

        bool started = capture.Start();
        lock (_audioLock)
        {
            if (!ReferenceEquals(_audioCapture, capture)) return;
            if (!started)
            {
                LastAudioError = capture.LastError ?? "系统声音采集启动失败，原因未知";
                _onLog?.Invoke($"系统声音采集未启动：{LastAudioError}");
                StopAudioCaptureLocked();
                return;
            }
            LastAudioError = capture.LastError;
            if (LastAudioError is null) _onLog?.Invoke("系统声音采集已启动（48 kHz 立体声 → Opus 10 ms 包）");
        }
    }

    private void OnAudioCaptureError(string message)
    {
        LastAudioError = message;
        _onLog?.Invoke($"系统声音采集异常：{message}");
    }

    private void StopAudioCaptureLocked()
    {
        // 只有线程 Join 完成后才清空登记对象，避免另一条停止路径提前释放主机句柄。
        _audioCapture?.Dispose();
        _audioCapture = null;
    }

    private void PeripheralsLoop()
    {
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
                var files = ReadLocalClipboardFiles();
                if (files.Count > 0)
                {
                    string offerPayload = JsonSerializer.Serialize(new
                    {
                        type = "clipboard_file_offer",
                        offer_id = Guid.NewGuid().ToString("N"),
                        entries = files.Select(f => new { name = f.Name, size = f.Size, remote_path = f.Path }).ToArray(),
                    });
                    SendHostControlJson(offerPayload);
                }
                else if (ReadLocalClipboardPng() is byte[] pngBytes && pngBytes.Length is > 0 and <= 8 * 1024 * 1024)
                {
                    _localClipMsgSeq++;
                    string imgPayload = JsonSerializer.Serialize(new
                    {
                        type = "clipboard_image",
                        seq = _localClipMsgSeq,
                        mime = "image/png",
                        width = 0,
                        height = 0,
                        data_base64 = Convert.ToBase64String(pngBytes),
                    });
                    SendHostControlJson(imgPayload);
                }
                else
                {
                    string? clip = ReadLocalClipboardText();
                    if (!string.IsNullOrEmpty(clip) && clip != _lastSyncedClipboard && clip.Length <= 65536)
                    {
                        _lastSyncedClipboard = clip;
                        _localClipMsgSeq++;
                        string payload = JsonSerializer.Serialize(new { type = "clipboard_text", seq = _localClipMsgSeq, text = clip });
                        SendHostControlJson(payload);
                    }
                }
            }
            Thread.Sleep(150);
        }
    }

    internal void RefreshDisplayTopology(bool? virtualDisplayEnabled = null, string? notice = null)
    {
        try
        {
            var topology = WindowsDisplayTopology.Read();
            WindowsDisplay? selected;
            lock (_displayLock) selected = _selectedDisplay;
            int index = Array.FindIndex(topology.Displays, display => display.Handle == selected?.Handle);
            if (selected is not null && index < 0)
            {
                lock (_displayLock) _selectedDisplay = null;
                ReconfigureCapture(_curW, _curH, _curFps, _curBitrateKbps, null);
                PublishDisplays(topology, 0, notice, virtualDisplayEnabled);
                return;
            }
            int active = index < 0 ? 0 : index;
            if (Volatile.Read(ref _captureDisplay) is { } capture &&
                capture.Display.Handle == topology.Displays[active].Handle)
                Volatile.Write(ref _captureDisplay, new CapturedDisplay(topology, topology.Displays[active]));
            PublishDisplays(topology, active, notice, virtualDisplayEnabled);
        }
        catch (Exception ex)
        {
            _onLog?.Invoke($"无法刷新显示器列表：{ex.Message}");
        }
    }

    private void ReportDisplayFailure(string message)
    {
        if (Volatile.Read(ref _captureDisplay) is { } current)
            PublishDisplays(current.Topology, Array.IndexOf(current.Topology.Displays, current.Display), message);
        else
            SendHostControlJson(JsonSerializer.Serialize(new
            {
                type = "display_list", active_index = 0, displays = Array.Empty<object>(), notice = message,
            }));
        _onLog?.Invoke(message);
    }

    private void PublishDisplays(WindowsDisplayTopology topology, int active,
        string? notice = null, bool? virtualDisplayEnabled = null)
    {
        lock (_displayLock) _displayTopology = topology;
        SendHostControlJson(JsonSerializer.Serialize(new
        {
            type = "display_list", active_index = Math.Max(0, active),
            notice, virtual_display_enabled = virtualDisplayEnabled,
            displays = topology.Displays.Select((display, index) => new
            {
                index, name = display.Primary ? "主显示器" : $"显示器 {index + 1}",
                width = display.Width, height = display.Height, refresh_hz = _curFps, is_primary = display.Primary,
            }),
        }));
    }

    private void SendHostControlJson(string json)
    {
        lock (_lock)
        {
            if (_hostHandle != IntPtr.Zero && !_stoppingHost)
                KfrStreamNative.CoreHostSendControlJson(_hostHandle, json);
        }
    }

    internal static uint CurrentClipboardSequenceNumber() => GetClipboardSequenceNumber();

    internal static List<(string Name, ulong Size, string Path)> ReadLocalClipboardFiles()
    {
        var result = new List<(string, ulong, string)>();
        if (!OpenClipboard(IntPtr.Zero)) return result;
        try
        {
            IntPtr hDrop = GetClipboardData(CF_HDROP);
            if (hDrop == IntPtr.Zero) return result;
            uint count = DragQueryFileW(hDrop, 0xFFFF_FFFF, null, 0);
            for (uint i = 0; i < Math.Min(count, 64u); i++)
            {
                uint len = DragQueryFileW(hDrop, i, null, 0);
                if (len == 0 || len > 4096) continue;
                var buf = new char[len + 1];
                if (DragQueryFileW(hDrop, i, buf, len + 1) == 0) continue;
                string path = new(buf, 0, (int)len);
                if (!File.Exists(path)) continue;
                try
                {
                    var fi = new FileInfo(path);
                    result.Add((fi.Name, (ulong)Math.Max(0L, fi.Length), path));
                }
                catch (IOException) { continue; }
                catch (UnauthorizedAccessException) { continue; }
            }
            return result;
        }
        finally { CloseClipboard(); }
    }

    internal static byte[]? ReadLocalClipboardPng()
    {
        uint cfPng = RegisterClipboardFormatW("PNG");
        if (cfPng == 0 || !OpenClipboard(IntPtr.Zero)) return null;
        try
        {
            IntPtr hData = GetClipboardData(cfPng);
            if (hData == IntPtr.Zero) return null;
            nuint size = GlobalSize(hData);
            if (size == 0 || size > 8 * 1024 * 1024) return null;
            IntPtr ptr = GlobalLock(hData);
            if (ptr == IntPtr.Zero) return null;
            try
            {
                var bytes = new byte[(int)size];
                Marshal.Copy(ptr, bytes, 0, bytes.Length);
                return bytes;
            }
            finally { GlobalUnlock(hData); }
        }
        finally { CloseClipboard(); }
    }

    internal static string? ReadLocalClipboardText()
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

    internal static bool WriteLocalClipboardPng(byte[] pngBytes)
    {
        if (pngBytes.Length == 0 || pngBytes.Length > 8 * 1024 * 1024) return false;
        uint cfPng = RegisterClipboardFormatW("PNG");
        if (cfPng == 0) return false;
        IntPtr hMem = GlobalAlloc(GMEM_MOVEABLE, (nuint)pngBytes.Length);
        if (hMem == IntPtr.Zero) return false;
        IntPtr ptr = GlobalLock(hMem);
        if (ptr == IntPtr.Zero) { GlobalFree(hMem); return false; }
        try { Marshal.Copy(pngBytes, 0, ptr, pngBytes.Length); }
        finally { GlobalUnlock(hMem); }

        if (!OpenClipboard(IntPtr.Zero)) { GlobalFree(hMem); return false; }
        try
        {
            EmptyClipboard();
            if (SetClipboardData(cfPng, hMem) == IntPtr.Zero)
            {
                GlobalFree(hMem);
                return false;
            }
            return true;
        }
        finally { CloseClipboard(); }
    }

    public void ApplyRemoteClipboardPng(byte[] pngBytes)
    {
        if (WriteLocalClipboardPng(pngBytes))
        {
            _lastSyncedClipboard = "";
            _lastClipboardSeq = GetClipboardSequenceNumber();
        }
    }

    private void ApplyRemoteClipboardText(string text)
    {
        if (string.IsNullOrEmpty(text) || text == _lastSyncedClipboard) return;
        int byteCount = (text.Length + 1) * 2;
        IntPtr hMem = GlobalAlloc(GMEM_MOVEABLE, (nuint)byteCount);
        if (hMem == IntPtr.Zero) return;
        IntPtr ptr = GlobalLock(hMem);
        if (ptr == IntPtr.Zero) { GlobalFree(hMem); return; }
        try { Marshal.Copy(text.ToCharArray(), 0, ptr, text.Length); Marshal.WriteInt16(ptr, text.Length * 2, 0); }
        finally { GlobalUnlock(hMem); }

        if (!OpenClipboard(IntPtr.Zero)) { GlobalFree(hMem); return; }
        try
        {
            EmptyClipboard();
            if (SetClipboardData(CF_UNICODETEXT, hMem) != IntPtr.Zero)
            {
                _lastSyncedClipboard = text;
                _lastClipboardSeq = GetClipboardSequenceNumber();
            }
            else
            {
                GlobalFree(hMem);
            }
        }
        finally { CloseClipboard(); }
    }

    /// <summary>静态补帧失败时关闭静帧缓存，避免每个周期重复报同一个错误。</summary>
    private unsafe bool TryEncodeStill(
        IntPtr enc, byte codec, ref IntPtr stillTex, uint encW, uint encH, ulong ptsUs,
        byte* outBuf, int outCap, ref ulong frameId, ref int forceIdr)
    {
        if (stillTex == IntPtr.Zero) return false;
        if (EncodeAndSendFrame(enc, codec, stillTex, encW, encH, ptsUs, outBuf, outCap, ref frameId, ref forceIdr) != -1) return true;
        Marshal.Release(stillTex);
        stillTex = IntPtr.Zero;
        _onLog?.Invoke("静态画面补帧编码失败，已关闭静态补帧（实时画面路径不受影响）");
        return false;
    }

    private sealed class CaptureSetup(WindowsDisplayTopology topology, int active) : IDisposable
    {
        public WindowsDisplayTopology Topology { get; } = topology;
        public int Active { get; } = active;
        public WindowsDisplay Display => Topology.Displays[Active];
        public IntPtr Factory, Adapter, Output, Device, Context, Encoder, Duplication;
        public uint Width, Height;
        public byte Codec;

        public unsafe int Duplicate(out IntPtr duplication)
        {
            var vtable = *(IntPtr**)Output;
            var duplicate = (delegate* unmanaged[Stdcall]<IntPtr, IntPtr, IntPtr*, int>)vtable[IDXGIOutput1_DuplicateOutput];
            IntPtr handle = IntPtr.Zero;
            int result = duplicate(Output, Device, &handle);
            duplication = handle;
            return result;
        }

        public void Dispose()
        {
            if (Encoder != IntPtr.Zero) KfrStreamNative.WinEncDestroy(Encoder);
            if (Duplication != IntPtr.Zero) Marshal.Release(Duplication);
            if (Context != IntPtr.Zero) Marshal.Release(Context);
            if (Device != IntPtr.Zero) Marshal.Release(Device);
            if (Output != IntPtr.Zero) Marshal.Release(Output);
            if (Adapter != IntPtr.Zero) Marshal.Release(Adapter);
            if (Factory != IntPtr.Zero) Marshal.Release(Factory);
        }
    }

    private unsafe CaptureSetup PrepareCapture(WindowsDisplayTopology topology, int active, byte codec,
        uint reqW, uint reqH, ushort fps, uint bitrateKbps)
    {
        var setup = new CaptureSetup(topology, active);
        try
        {
            if (!D3D11VideoSurface.TryFindPrimaryHardwareOutput(out setup.Factory, out setup.Adapter, out setup.Output,
                out _, out int deskW, out int deskH, setup.Display.Handle))
                throw new InvalidOperationException("选中的显示器无法采集，请检查远端显示器和显卡驱动。");

            uint* levels = stackalloc uint[] { 0xb100, 0xb000 };
            if (D3D11VideoSurface.D3D11CreateDevice(setup.Adapter, D3D11VideoSurface.D3D_DRIVER_TYPE_UNKNOWN, IntPtr.Zero,
                    D3D11VideoSurface.D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11VideoSurface.D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                    levels, 2, D3D11VideoSurface.D3D11_SDK_VERSION, out setup.Device, out _, out setup.Context) < 0 || setup.Device == IntPtr.Zero)
                throw new InvalidOperationException("无法为选中的显示器创建 D3D11 视频设备。");

            setup.Width = Math.Min((uint)Math.Max(640, deskW), Math.Max(640u, reqW)) & ~1u;
            setup.Height = Math.Min((uint)Math.Max(360, deskH), Math.Max(360u, reqH)) & ~1u;
            setup.Encoder = KfrStreamNative.WinEncCreate(setup.Device, codec, setup.Width, setup.Height, fps, bitrateKbps);
            if (setup.Encoder == IntPtr.Zero && codec == 2)
            {
                codec = 1;
                setup.Encoder = KfrStreamNative.WinEncCreate(setup.Device, codec, setup.Width, setup.Height, fps, bitrateKbps);
            }
            if (setup.Encoder == IntPtr.Zero)
                throw new InvalidOperationException("无法启动选中显示器的编码器，请检查远端显卡驱动。");
            int hr = setup.Duplicate(out setup.Duplication);
            if (hr < 0 || setup.Duplication == IntPtr.Zero)
                throw new InvalidOperationException($"无法采集选中的显示器（0x{hr:X8}）。");
            setup.Codec = codec;
            return setup;
        }
        catch
        {
            setup.Dispose();
            throw;
        }
    }

    private unsafe void CaptureAndEncodeLoop(byte codec, uint reqW, uint reqH, ushort fps, uint bitrateKbps, CaptureSetup? setup)
    {
        IntPtr dupl = IntPtr.Zero;
        IntPtr stillTex = IntPtr.Zero;
        ulong frameId = _lastEncodedFrame;
        bool publishedDisplay = false;
        try
        {
            if (setup is null)
            {
                var topology = WindowsDisplayTopology.Read();
                WindowsDisplay? selected;
                lock (_displayLock) selected = _selectedDisplay;
                int active = selected is null ? 0 : Array.FindIndex(topology.Displays, display => display.Handle == selected.Handle);
                if (active < 0) throw new InvalidOperationException("选中的显示器已断开，请重新选择。");
                setup = PrepareCapture(topology, active, codec, reqW, reqH, fps, bitrateKbps);
            }
            IntPtr device = setup.Device, context = setup.Context, enc = setup.Encoder;
            uint encW = setup.Width, encH = setup.Height;
            codec = setup.Codec;
            dupl = setup.Duplication;
            setup.Duplication = IntPtr.Zero;
            LogEncoderDiagnostic(enc);

            byte[] outBuf = new byte[4 * 1024 * 1024];
            var sw = Stopwatch.StartNew();
            ulong lastPresentTime = 0;
            bool hasBaseline = false;
            long lastChangeMs = sw.ElapsedMilliseconds;
            long nextStaticMs = 0;
            bool stillDirty = true;
            bool stillCacheUnavailable = false;

            fixed (byte* pOut = outBuf)
            {
                while (_captureRunning)
                {
                    if (dupl == IntPtr.Zero)
                    {
                        int dupHr = setup.Duplicate(out IntPtr d);
                        if (dupHr < 0 || d == IntPtr.Zero)
                        {
                            _onLog?.Invoke($"桌面复制初始化失败（HRESULT 0x{dupHr:X8}），1 秒后重试");
                            Thread.Sleep(1000);
                            continue;
                        }
                        dupl = d;
                        hasBaseline = false;
                    }

                    long nowMs = sw.ElapsedMilliseconds;
                    bool staticMode = IsStaticMode(fps, nowMs - lastChangeMs);
                    // 静态模式把取帧等待拉长到静态周期：DWM 一提交新画面 AcquireNextFrame 立刻返回，
                    // 首个变化帧没有任何额外延迟；画面不变时不再按实时帧率空转。
                    uint waitMs = staticMode
                        ? (uint)Math.Clamp(1000 / Math.Max(1, (int)StaticFps), 2, 200)
                        : (uint)Math.Clamp(1000 / Math.Max(30, (int)fps), 2, 16);
                    ulong ptsUs = (ulong)(sw.Elapsed.TotalMilliseconds * 1000.0);
                    long staticPeriodMs = Math.Max(1, 1000 / Math.Max(1, (int)StaticFps));

                    var dVtbl = *(IntPtr**)dupl;
                    var acquire = (delegate* unmanaged[Stdcall]<IntPtr, uint, DXGI_OUTDUPL_FRAME_INFO*, IntPtr*, int>)dVtbl[8];
                    var releaseFrame = (delegate* unmanaged[Stdcall]<IntPtr, int>)dVtbl[14];
                    DXGI_OUTDUPL_FRAME_INFO info = default;
                    IntPtr res = IntPtr.Zero;
                    ulong captureStartUs = KfrStreamNative.MediaTimingNowUs();
                    int hr = acquire(dupl, waitMs, &info, &res);
                    ulong captureDoneUs = KfrStreamNative.MediaTimingNowUs();

                    if (hr == DXGI_ERROR_ACCESS_LOST)
                    {
                        Marshal.Release(dupl);
                        dupl = IntPtr.Zero;
                        Thread.Sleep(80);
                        continue;
                    }
                    if (hr == DXGI_ERROR_WAIT_TIMEOUT || hr < 0 || res == IntPtr.Zero)
                    {
                        // 失败但仍拿到纹理指针时先释放引用，避免每次失败泄漏一个桌面资源。
                        if (res != IntPtr.Zero) Marshal.Release(res);
                        // 完全没有新帧：按协商的 static_fps 重发静帧，保持对端画面新鲜并响应强制关键帧。
                        if (staticMode && (nowMs >= nextStaticMs || Volatile.Read(ref _forceIdrFlag) != 0))
                        {
                            nextStaticMs = nowMs + staticPeriodMs;
                            TryEncodeStill(enc, codec, ref stillTex, encW, encH, ptsUs, pOut, outBuf.Length, ref frameId, ref _forceIdrFlag);
                        }
                        continue;
                    }

                    try
                    {
                        if (Marshal.QueryInterface(res, in D3D11VideoSurface.IID_ID3D11Texture2D, out IntPtr srcTex) != 0 || srcTex == IntPtr.Zero) continue;
                        try
                        {
                            // 用 DXGI 的 AccumulatedFrames / LastPresentTime 判断画面是否真的变了，不逐帧比较纹理内容。
                            ulong presentTime = (ulong)info.LastPresentTime;
                            bool changed = !hasBaseline || info.AccumulatedFrames > 0 || presentTime != lastPresentTime;
                            lastPresentTime = presentTime;
                            hasBaseline = true;
                            if (changed)
                            {
                                lastChangeMs = nowMs;
                                nextStaticMs = nowMs + staticPeriodMs;
                                stillDirty = true;
                            }
                            else if (stillDirty && !stillCacheUnavailable)
                            {
                                // 变化刚结束：把当前画面存一份离屏 BGRA 副本，供静态补帧与强制关键帧使用。
                                if (stillTex == IntPtr.Zero && !D3D11VideoSurface.TryCreateCopyTarget(device, srcTex, out stillTex))
                                {
                                    stillCacheUnavailable = true;
                                    _onLog?.Invoke("静态画面缓存创建失败，静态模式下不再补帧（仅影响静止画面的刷新频率）");
                                }
                                if (stillTex != IntPtr.Zero)
                                {
                                    D3D11VideoSurface.CopyTextureResource(context, stillTex, srcTex);
                                    stillDirty = false;
                                }
                            }

                            bool forceIdrPending = Volatile.Read(ref _forceIdrFlag) != 0;
                            if (changed || !staticMode)
                            {
                                int sent = EncodeAndSendFrame(enc, codec, srcTex, encW, encH, ptsUs, pOut, outBuf.Length, ref frameId, ref _forceIdrFlag, captureStartUs, captureDoneUs);
                                if (sent == -1)
                                {
                                    _onLog?.Invoke("硬件编码失败，下一轮重新请求关键帧");
                                }
                                else if (sent == 1 && !publishedDisplay)
                                {
                                    publishedDisplay = true;
                                    Volatile.Write(ref _captureDisplay, new CapturedDisplay(setup.Topology, setup.Display));
                                    PublishDisplays(setup.Topology, setup.Active);
                                }
                            }
                            else if (stillTex != IntPtr.Zero && (nowMs >= nextStaticMs || forceIdrPending))
                            {
                                nextStaticMs = nowMs + staticPeriodMs;
                                TryEncodeStill(enc, codec, ref stillTex, encW, encH, ptsUs, pOut, outBuf.Length, ref frameId, ref _forceIdrFlag);
                            }
                        }
                        finally { Marshal.Release(srcTex); }
                    }
                    finally { Marshal.Release(res); releaseFrame(dupl); }
                }
            }
        }
        catch (Exception ex) { ReportDisplayFailure($"推流异常：{ex.Message}"); }
        finally
        {
            _lastEncodedFrame = frameId;
            if (stillTex != IntPtr.Zero) Marshal.Release(stillTex);
            if (dupl != IntPtr.Zero) Marshal.Release(dupl);
            setup?.Dispose();
        }
    }
}
