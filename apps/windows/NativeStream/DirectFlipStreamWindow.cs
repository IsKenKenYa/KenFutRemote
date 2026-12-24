// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Single native Win32 HWND remote-control window hosting D3D11 FLIP_DISCARD + DirectFlip,
// native hardware cursor (WM_SETCURSOR), WH_KEYBOARD_LL, WM_INPUT relative mouse,
// IME composition, Explorer drag-drop (WM_DROPFILES), and minimal auto-hiding Win32 HUD.

using System.Collections.Concurrent;
using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Rendering;
using KenFutRemote.WinUI.Views;

namespace KenFutRemote.WinUI.NativeStream;

internal sealed record StreamOverlayState(
    string Title,
    string Detail,
    string? ErrorCode = null,
    string? DiagnosticPayload = null,
    bool IsError = false);

public sealed class DirectFlipStreamWindow : IDisposable
{
    private const uint WS_OVERLAPPEDWINDOW = 0x00CF0000;
    private const uint WS_VISIBLE = 0x10000000;
    private const uint WS_POPUP = 0x80000000;
    private const int SW_SHOW = 5;
    private const int SW_RESTORE = 9;
    private const uint WM_DESTROY = 0x0002;
    private const uint WM_MOVE = 0x0003;
    private const uint WM_SIZE = 0x0005;
    private const uint WM_ACTIVATE = 0x0006;
    private const uint WM_SETFOCUS = 0x0007;
    private const uint WM_KILLFOCUS = 0x0008;
    private const uint WM_PAINT = 0x000F;
    private const uint WM_CLOSE = 0x0010;
    private const uint WM_ERASEBKGND = 0x0014;
    private const uint WM_SETCURSOR = 0x0020;
    private const uint WM_KEYDOWN = 0x0100;
    private const uint WM_KEYUP = 0x0101;
    private const uint WM_CHAR = 0x0102;
    private const uint WM_SYSKEYDOWN = 0x0104;
    private const uint WM_SYSKEYUP = 0x0105;
    private const uint WM_IME_STARTCOMPOSITION = 0x010D;
    private const uint WM_IME_ENDCOMPOSITION = 0x010E;
    private const uint WM_IME_COMPOSITION = 0x010F;
    private const uint WM_MOUSEMOVE = 0x0200;
    private const uint WM_CAPTURECHANGED = 0x0215;
    private const uint WM_DROPFILES = 0x0233;
    private const uint WM_DPICHANGED = 0x02E0;
    private const int HTCLIENT = 1;
    private const int WA_INACTIVE = 0;
    private const int SIZE_RESTORED = 0;
    private const int SIZE_MINIMIZED = 1;
    private const int SIZE_MAXIMIZED = 2;
    private const int VK_RETURN = 0x0D;
    private const int VK_ESCAPE = 0x1B;
    private const int VK_F11 = 0x7A;
    private const int VK_M = 0x4D;
    private const int VK_H = 0x48;
    private const int VK_O = 0x4F;
    private const int VK_SHIFT = 0x10;
    private const int GWL_STYLE = -16;
    private const uint SWP_NOMOVE = 0x0002;
    private const uint SWP_NOZORDER = 0x0004;
    private const uint SWP_NOACTIVATE = 0x0010;
    private const uint SWP_FRAMECHANGED = 0x0020;
    private const uint SWP_NOOWNERZORDER = 0x0200;
    private const uint MONITOR_DEFAULTTONEAREST = 2;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;
    private const uint IMAGE_ICON = 1;
    private const uint LR_LOADFROMFILE = 0x0010;
    private const uint LR_DEFAULTSIZE = 0x0040;
    private const int DefaultWidth = 1280, DefaultHeight = 760;
    private const uint DefaultDpi = 96;
    private const int TRANSPARENT = 1;
    private const uint DT_SINGLELINE = 0x0020;
    private const uint DT_VCENTER = 0x0004;
    private const uint DT_CENTER = 0x0001;

    private const uint WM_SURFACE_STOPPED = 0x8001;
    private const uint WM_SET_REMOTE_CURSOR = 0x8002;
    private const uint WM_RELEASE_REMOTE_INPUT = 0x8003;
    private const uint WM_UPDATE_HUD = 0x8004;
    private const uint WM_SHOW_NOTICE = 0x8005;
    private const uint WM_TOGGLE_FULLSCREEN = 0x8006;
    private const uint WM_TOGGLE_RELATIVE_MOUSE = 0x8007;
    private const uint WM_ACTIVATE_WINDOW = 0x8008;
    private const uint WM_UPDATE_MAPPING = 0x8009;
    private const uint WM_OPEN_HUD_MENU = 0x800A;
    private const uint WM_REQUEST_USER_CLOSE = 0x800B;
    private const uint WM_SET_OVERLAY = 0x800C;
    private const uint WM_RELEASE_HELD_INPUTS = 0x800D;

    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    private static bool _classRegistered;
    private static readonly object ClassLock = new();
    private static readonly ConcurrentDictionary<IntPtr, DirectFlipStreamWindow> Windows = new();
    private static readonly WndProcDelegate WindowProc = DispatchWindowMessage;
    private const string ClassName = "KenFutRemoteDirectFlipHwnd";

    private readonly object _surfaceAttachLock = new();
    private readonly object _renderTelemetryLock = new();
    private Thread? _windowThread;
    private LocalSurfacePreview? _loopback;
    private RustDeskStreamFrames? _rustDeskFrames;
    private D3D11VideoSurface? _remoteSurface;
    private DirectFlipStreamInput? _remoteInput;
    private Win32KeyboardHook? _keyboardHook;
    private readonly Win32RelativeMouseLock _relativeMouseLock = new();
    private NativeStreamHud? _hud;
    private NativeStreamOverlay? _overlay;
    private StreamOverlayState? _overlayState;
    private NativeHudActions? _hudActions;
    private NativeHudState _hudState = new("远端设备");
    private Action<string[]>? _onFilesDropped;
    private Action<bool>? _onFullscreenChanged;
    private Action<bool>? _onRelativeMouseChanged;
    private Action<bool>? _onCapturePausedChanged;
    private Action<bool>? _onMinimizedChanged;
    private Func<bool>? _confirmUserClose;
    private Action<string>? _onCopyDiagnostic;
    private Func<KeyboardMapping>? _readMapping;
    private DevicePlatform _targetPlatform;
    private string? _pendingNotice;
    private bool _enableHdr10;
    private bool _confirmingClose;
    private volatile bool _remoteInputEnabled;
    private volatile bool _mayControl;
    private volatile bool _isViewOnly;
    private volatile bool _minimized;
    private bool _stoppingSurface;
    private volatile bool _closeRequested;
    private bool _isFullscreen;
    private bool _isFocused;
    private volatile bool _showDetailedTelemetryInTitle;
    private double _renderedFps;
    private double _renderMs;
    private int _renderWindowFrames;
    private long _renderWindowStartTicks;
    private long _lastRenderPresentTicks;
    private RECT _windowedRect;
    private RemoteCursorState _remoteCursor = new();
    private readonly RemoteHardwareCursorCache _cursorCache = new();
    private IntPtr _windowCursor;
    private IntPtr _nativeHwnd;
    private readonly TaskCompletionSource _completion = new(TaskCreationOptions.RunContinuationsAsynchronously);
    private readonly TaskCompletionSource<bool> _ready = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public IntPtr NativeHwnd => Volatile.Read(ref _nativeHwnd);
    internal Task Completion => _completion.Task;
    internal Task<bool> SurfaceReady => _ready.Task;
    internal bool IsHdr10Active => _remoteSurface?.IsHdr10Active ?? false;
    internal bool IsMinimized => _minimized;
    internal string? FailureMessage { get; private set; }
    public event Action? Closed;

    internal bool SetHdr10Enabled(bool enabled) => _remoteSurface?.SetHdr10Enabled(enabled) ?? false;

    internal (double RenderedFps, double RenderMs) ReadRenderTelemetry()
    {
        long now = Stopwatch.GetTimestamp();
        lock (_renderTelemetryLock)
        {
            if (_minimized || _lastRenderPresentTicks == 0) return (0, 0);
            double sinceLast = (now - _lastRenderPresentTicks) / (double)Stopwatch.Frequency;
            if (sinceLast >= 1.5) return (0, _renderMs);
            if (_renderedFps <= 0 && _renderWindowFrames > 0 && _renderWindowStartTicks != 0)
            {
                double elapsed = (now - _renderWindowStartTicks) / (double)Stopwatch.Frequency;
                if (elapsed >= 0.1) return (_renderWindowFrames / elapsed, _renderMs);
            }
            return (_renderedFps, _renderMs);
        }
    }

    internal void ReleaseAllHeldInputs()
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_RELEASE_HELD_INPUTS, IntPtr.Zero, IntPtr.Zero);
    }

    internal bool ReattachFrames(RustDeskStreamFrames nextFrames, bool mayControl, bool isViewOnly)
    {
        lock (_surfaceAttachLock)
        {
            if (_closeRequested || NativeHwnd == IntPtr.Zero || _remoteSurface is not { } surface)
                return false;
            _mayControl = mayControl;
            _isViewOnly = isViewOnly;
            _rustDeskFrames?.DetachSurface(surface);
            surface.ResetForReconnect();
            surface.SetPaused(_minimized);
            ResetRenderTelemetry();
            if (!nextFrames.AttachSurface(surface))
                return false;
            _rustDeskFrames = nextFrames;
        }
        SetOverlayState(null);
        return true;
    }

    internal void SetOverlayState(StreamOverlayState? state)
    {
        Volatile.Write(ref _overlayState, state);
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_SET_OVERLAY, IntPtr.Zero, IntPtr.Zero);
    }

    internal void RequestUserClose()
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_REQUEST_USER_CLOSE, IntPtr.Zero, IntPtr.Zero);
    }

    internal void SetRemoteInputEnabled(bool enabled)
    {
        _remoteInputEnabled = enabled;
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_RELEASE_REMOTE_INPUT, enabled ? (IntPtr)1 : IntPtr.Zero, IntPtr.Zero);
    }

    internal void SetViewOnly(bool viewOnly)
    {
        _isViewOnly = viewOnly;
        SetRemoteInputEnabled(_remoteInputEnabled);
    }

    internal void SetKeyboardMapping(KeyboardMapping mapping)
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_UPDATE_MAPPING, mapping.PassSystemShortcuts ? (IntPtr)1 : IntPtr.Zero, IntPtr.Zero);
    }

    internal void SetRemoteCursor(RemoteCursorState cursor)
    {
        Volatile.Write(ref _remoteCursor, cursor);
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_SET_REMOTE_CURSOR, IntPtr.Zero, IntPtr.Zero);
    }

    internal void UpdateHud(NativeHudState state, bool wake = false)
    {
        Volatile.Write(ref _hudState, state);
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_UPDATE_HUD, wake ? (IntPtr)1 : IntPtr.Zero, IntPtr.Zero);
    }

    internal void ShowNotice(string text)
    {
        Volatile.Write(ref _pendingNotice, text);
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_SHOW_NOTICE, IntPtr.Zero, IntPtr.Zero);
    }

    internal void ToggleFullscreen()
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_TOGGLE_FULLSCREEN, IntPtr.Zero, IntPtr.Zero);
    }

    internal void ToggleRelativeMouse()
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_TOGGLE_RELATIVE_MOUSE, IntPtr.Zero, IntPtr.Zero);
    }

    internal void ActivateWindow()
    {
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested)
            PostMessageW(hwnd, WM_ACTIVATE_WINDOW, IntPtr.Zero, IntPtr.Zero);
    }

    internal void SetRemoteInput(IStreamInputSink? sink)
    {
        Volatile.Write(ref _rawInputSink, sink);
        DirectFlipStreamInput? router = sink is not null && _readMapping is { } readMapping
            ? new DirectFlipStreamInput(sink, () => _remoteSurface?.PresentedVideoSize ?? default, readMapping, _targetPlatform)
            : null;
        Volatile.Write(ref _remoteInput, router);
    }

    internal void Launch(
        NativeHudState initialHud,
        int targetFps,
        bool allowTearing,
        bool excludeFromCapture,
        bool enableHdr10,
        WindowsDiagnosticsManager diagnostics,
        RustDeskStreamFrames? rustDeskFrames,
        IStreamInputSink? input,
        Func<KeyboardMapping> readMapping,
        DevicePlatform targetPlatform,
        NativeHudActions hudActions,
        Action<string[]> onFilesDropped,
        Action<bool> onFullscreenChanged,
        Action<bool> onRelativeMouseChanged,
        Action<bool> onCapturePausedChanged,
        Func<bool>? confirmUserClose = null,
        Action<string>? onCopyDiagnostic = null,
        Action<bool>? onMinimizedChanged = null)
    {
        if (_windowThread is not null) return;
        _hudState = initialHud;
        _hudActions = hudActions;
        _onFilesDropped = onFilesDropped;
        _onFullscreenChanged = onFullscreenChanged;
        _onRelativeMouseChanged = onRelativeMouseChanged;
        _onCapturePausedChanged = onCapturePausedChanged;
        _onMinimizedChanged = onMinimizedChanged;
        _confirmUserClose = confirmUserClose;
        _onCopyDiagnostic = onCopyDiagnostic;
        _readMapping = readMapping;
        _targetPlatform = targetPlatform;
        _enableHdr10 = enableHdr10;
        _mayControl = initialHud.MayControl;
        _isViewOnly = initialHud.IsViewOnly;
        _rustDeskFrames = rustDeskFrames;
        if (rustDeskFrames is not null && input is not null) SetRemoteInput(input);

        _windowThread = new Thread(() =>
        {
            try { WindowThreadMain(initialHud.DeviceName, targetFps, allowTearing, excludeFromCapture, diagnostics); }
            finally
            {
                _ready.TrySetResult(false);
                _cursorCache.Dispose();
                _completion.TrySetResult();
                Closed?.Invoke();
            }
        })
        {
            IsBackground = true,
            Name = "KenFutRemote.DirectFlipHwnd",
        };
        _windowThread.SetApartmentState(ApartmentState.STA);
        _windowThread.Start();
    }

    public void Close()
    {
        _closeRequested = true;
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero) PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
    }

    public void Dispose() => Close();

    private void WindowThreadMain(
        string deviceName, int targetFps, bool allowTearing, bool excludeFromCapture, WindowsDiagnosticsManager diagnostics)
    {
        IntPtr hInstance = GetModuleHandleW(null);
        lock (ClassLock)
        {
            if (!_classRegistered)
            {
                string icoPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
                IntPtr hIcon = File.Exists(icoPath)
                    ? LoadImageW(IntPtr.Zero, icoPath, IMAGE_ICON, 0, 0, LR_LOADFROMFILE | LR_DEFAULTSIZE)
                    : IntPtr.Zero;
                var wc = new WNDCLASSEXW
                {
                    cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                    lpfnWndProc = Marshal.GetFunctionPointerForDelegate(WindowProc),
                    hInstance = hInstance,
                    hIcon = hIcon,
                    hIconSm = hIcon,
                    hCursor = LoadCursorW(IntPtr.Zero, (IntPtr)32512), // IDC_ARROW
                    lpszClassName = ClassName,
                };
                _classRegistered = RegisterClassExW(in wc) != 0;
                if (!_classRegistered)
                    Trace.TraceError($"无法注册原生远控窗口（Win32 {Marshal.GetLastWin32Error()}）。");
            }
        }
        if (!_classRegistered)
        {
            FailureMessage = "无法注册原生远控窗口，请重新打开应用后重试。";
            _ready.TrySetResult(false);
            return;
        }

        string baseTitle = _rustDeskFrames is null
            ? $"{deviceName} · 本机预览 [O 性能信息 · F11 全屏 · Esc 退出]"
            : $"{deviceName} · 远控画面";
        uint systemDpi = GetDpiForSystem();
        IntPtr hwnd = CreateWindowExW(
            0, ClassName, baseTitle, WS_OVERLAPPEDWINDOW,
            120, 80, ScaleWindowSize(DefaultWidth, systemDpi), ScaleWindowSize(DefaultHeight, systemDpi),
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);

        if (hwnd == IntPtr.Zero)
        {
            Trace.TraceError($"无法创建原生远控窗口（Win32 {Marshal.GetLastWin32Error()}）。");
            FailureMessage = "无法创建原生远控窗口，请重新打开应用后重试。";
            _ready.TrySetResult(false);
            return;
        }

        Windows[hwnd] = this;
        Volatile.Write(ref _nativeHwnd, hwnd);
        uint windowDpi = GetDpiForWindow(hwnd);
        if (windowDpi != 0 && windowDpi != systemDpi)
        {
            SetWindowPos(hwnd, IntPtr.Zero, 0, 0,
                ScaleWindowSize(DefaultWidth, windowDpi), ScaleWindowSize(DefaultHeight, windowDpi),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        UpdateWindowCursor(hwnd, windowDpi);

        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (excludeFromCapture) SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        if (_rustDeskFrames is not null) DragAcceptFiles(hwnd, true);

        GetClientRect(hwnd, out var clientRect);
        uint width = (uint)Math.Max(64, clientRect.Right - clientRect.Left);
        uint height = (uint)Math.Max(64, clientRect.Bottom - clientRect.Top);
        if (_rustDeskFrames is { } frames)
        {
            var surface = new D3D11VideoSurface();
            try
            {
                surface.InitializeForHwnd(hwnd, width, height, allowTearing, bindPrimaryOutput: false,
                    videoSupport: true, enableHdr10: _enableHdr10);
                surface.FramePresented += RecordRenderedFrame;
                bool initiallyMinimized = IsIconic(hwnd);
                _minimized = initiallyMinimized;
                surface.SetPaused(initiallyMinimized);
                if (!frames.AttachSurface(surface)) throw new InvalidOperationException("远端会话已关闭。");
                _remoteSurface = surface;
            }
            catch (Exception ex)
            {
                surface.FramePresented -= RecordRenderedFrame;
                surface.Dispose();
                FailureMessage = $"无法初始化 D3D11 远控窗口：{ex.Message}";
            }
        }
        else
        {
            StartLocalPreview(hwnd, width, height, deviceName, targetFps, allowTearing, diagnostics);
            bool initiallyMinimized = IsIconic(hwnd);
            _minimized = initiallyMinimized;
            _loopback?.SetPaused(initiallyMinimized);
        }

        if (_rustDeskFrames is not null && _mayControl && FailureMessage is null)
        {
            var hook = new Win32KeyboardHook(
                hwnd,
                (sc, down) =>
                {
                    if (AllowActiveRemoteInput && _remoteInput is { } input)
                        input.SendScancode(sc, down);
                },
                () => _remoteInput?.ReleaseKeys(),
                onToggleRelativeMouse: () => ToggleRelativeMouseOnThread(hwnd),
                onToggleFullscreen: () => PostMessageW(hwnd, WM_TOGGLE_FULLSCREEN, IntPtr.Zero, IntPtr.Zero),
                onOpenHudMenu: () => PostMessageW(hwnd, WM_OPEN_HUD_MENU, IntPtr.Zero, IntPtr.Zero))
            {
                IsViewOnly = _isViewOnly,
                CaptureSystemShortcuts = _readMapping?.Invoke().PassSystemShortcuts ?? true,
            };
            hook.CapturePausedChanged += paused =>
            {
                if (paused) UnlockRelativeMouseOnThread();
                _onCapturePausedChanged?.Invoke(paused);
            };
            try
            {
                hook.Install();
                _keyboardHook = hook;
            }
            catch (Win32Exception error)
            {
                Trace.TraceWarning(error.Message);
                hook.Dispose();
            }
        }

        if (_hudActions is { } actions && FailureMessage is null)
        {
            var wrapped = WrapHudActions(hwnd, actions);
            _hud = new NativeStreamHud(hwnd, Volatile.Read(ref _hudState), wrapped);
            _overlay = new NativeStreamOverlay(
                hwnd,
                () => wrapped.Retry(),
                () => PostMessageW(hwnd, WM_REQUEST_USER_CLOSE, IntPtr.Zero, IntPtr.Zero),
                payload => _onCopyDiagnostic?.Invoke(payload));
        }

        _ready.TrySetResult(FailureMessage is null);
        if (_closeRequested || FailureMessage is not null) Close();
        else
        {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }

        int messageResult;
        while ((messageResult = GetMessageW(out MSG msg, IntPtr.Zero, 0, 0)) > 0)
        {
            TranslateMessage(in msg);
            DispatchMessageW(in msg);
        }

        if (messageResult < 0)
        {
            Trace.TraceError("原生远控窗口无法读取消息循环。");
            DestroyWindow(hwnd);
            StopSurface();
        }
        _keyboardHook?.Dispose();
        _keyboardHook = null;
        UnlockRelativeMouseOnThread();
        _overlay?.Dispose();
        _overlay = null;
        _hud?.Dispose();
        _hud = null;
        Windows.TryRemove(hwnd, out _);
        Volatile.Write(ref _nativeHwnd, IntPtr.Zero);
    }

    private NativeHudActions WrapHudActions(IntPtr hwnd, NativeHudActions actions) => actions with
    {
        MenuOpenChanged = open =>
        {
            if (open)
            {
                UnlockRelativeMouseOnThread();
                _remoteInput?.ReleaseAll(hwnd);
            }
            SyncKeyboardHookState();
            actions.MenuOpenChanged(open);
        },
    };

    private bool CanHookKeyboard =>
        !_closeRequested && _remoteInputEnabled && !_isViewOnly && _isFocused && _hud?.IsMenuOpen != true;

    private bool AllowActiveRemoteInput =>
        CanHookKeyboard && _keyboardHook?.CapturePaused != true;

    private void SyncKeyboardHookState()
    {
        if (_keyboardHook is not { } hook) return;
        hook.IsViewOnly = _isViewOnly;
        hook.InputActive = CanHookKeyboard;
    }

    private void StartLocalPreview(IntPtr hwnd, uint width, uint height, string deviceName, int targetFps, bool allowTearing,
        WindowsDiagnosticsManager diagnostics)
    {
        _loopback = new LocalSurfacePreview();
        _loopback.TelemetryUpdated += t =>
        {
            lock (_renderTelemetryLock)
            {
                _renderedFps = t.RenderFps;
                _renderMs = t.RenderMs;
                _lastRenderPresentTicks = Stopwatch.GetTimestamp();
            }
            string jank = StreamFormatting.ClassifyLoopbackJank(t);
            diagnostics.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
            if (NativeHwnd != IntPtr.Zero)
            {
                string title = _showDetailedTelemetryInTitle
                    ? $"{deviceName} · {t.RenderFps:F0} FPS (采集 {t.CaptureFps:F0}) · Ren {t.RenderMs:F2}ms / Cap {t.CaptureMs:F2}ms · Drop {t.DroppedFrames} · {t.PresentPath}"
                    : $"{deviceName} · {t.RenderFps:F0} FPS · {t.CaptureWidth}×{t.CaptureHeight} · {t.PresentPath}  [O 详情 · F11 全屏 · Esc 退出]";
                SetWindowTextW(NativeHwnd, title);
            }
        };
        _loopback.ErrorOccurred += err => ShowNotice($"本机预览异常：{err}");
        try { _loopback.StartForHwnd(hwnd, width, height, targetFps, allowTearing); }
        catch (Exception ex) { FailureMessage = $"无法启动本机预览：{ex.Message}"; }
    }

    private static IntPtr DispatchWindowMessage(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam) =>
        Windows.TryGetValue(hwnd, out var window) ? window.WndProc(hwnd, msg, wParam, lParam) : DefWindowProcW(hwnd, msg, wParam, lParam);

    private static int ScaleWindowSize(int size, uint dpi) =>
        (int)Math.Round(size * ((dpi == 0 ? DefaultDpi : dpi) / (double)DefaultDpi));

    private void RequestSurfaceResize(IntPtr hwnd)
    {
        if (!GetClientRect(hwnd, out var rect) || rect.Right <= rect.Left || rect.Bottom <= rect.Top) return;
        uint width = (uint)(rect.Right - rect.Left), height = (uint)(rect.Bottom - rect.Top);
        _remoteSurface?.RequestResize(width, height);
        _loopback?.RequestResize(width, height);
        UpdateRelativeMouseClipOnThread(hwnd);
    }

    private void UpdateWindowCursor(IntPtr hwnd, uint dpi)
    {
        if (_rustDeskFrames is null) return;
        var cursor = Volatile.Read(ref _remoteCursor);
        IntPtr handle = IntPtr.Zero;
        if (cursor.Visible)
        {
            if (cursor.Bitmap is { } bitmap) handle = _cursorCache.GetOrCreate(bitmap, dpi);
            if (handle == IntPtr.Zero) handle = RemoteHardwareCursorCache.GetSystemCursor(cursor.Shape);
        }
        _windowCursor = handle;
        if (!_relativeMouseLock.IsLocked &&
            GetCursorPos(out var point) && WindowFromPoint(point) == hwnd &&
            ScreenToClient(hwnd, ref point) && GetClientRect(hwnd, out var client) &&
            point.X >= client.Left && point.X < client.Right && point.Y >= client.Top && point.Y < client.Bottom)
            SetCursor(handle);
    }

    private IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_MOVE:
                _hud?.OnOwnerBoundsChanged();
                _overlay?.OnOwnerBoundsChanged();
                UpdateRelativeMouseClipOnThread(hWnd);
                return IntPtr.Zero;

            case WM_SIZE:
            {
                long sizeType = wParam.ToInt64();
                bool nowMinimized = sizeType switch
                {
                    SIZE_MINIMIZED => true,
                    SIZE_RESTORED or SIZE_MAXIMIZED => IsIconic(hWnd),
                    _ => IsIconic(hWnd),
                };
                UpdateMinimizedState(hWnd, nowMinimized);
                if (!nowMinimized)
                {
                    RequestSurfaceResize(hWnd);
                    _hud?.OnOwnerBoundsChanged();
                }
                _overlay?.OnOwnerBoundsChanged();
                return IntPtr.Zero;
            }

            case WM_DPICHANGED:
                var suggested = Marshal.PtrToStructure<RECT>(lParam);
                SetWindowPos(hWnd, IntPtr.Zero, suggested.Left, suggested.Top,
                    suggested.Right - suggested.Left, suggested.Bottom - suggested.Top, SWP_NOZORDER | SWP_NOACTIVATE);
                RequestSurfaceResize(hWnd);
                UpdateWindowCursor(hWnd, (uint)(wParam.ToInt64() & 0xFFFF));
                _hud?.OnOwnerBoundsChanged();
                _overlay?.OnOwnerBoundsChanged();
                return IntPtr.Zero;

            case WM_ACTIVATE:
                if ((wParam.ToInt64() & 0xFFFF) == WA_INACTIVE)
                {
                    UnlockRelativeMouseOnThread();
                    _remoteInput?.ReleaseAll(hWnd);
                    _hud?.OnOwnerDeactivated();
                }
                break;

            case WM_SETFOCUS:
                _isFocused = true;
                SyncKeyboardHookState();
                return IntPtr.Zero;

            case WM_KILLFOCUS:
                _isFocused = false;
                UnlockRelativeMouseOnThread();
                _remoteInput?.ReleaseAll(hWnd);
                SyncKeyboardHookState();
                return IntPtr.Zero;

            case WM_ERASEBKGND:
                return (IntPtr)1;

            case WM_PAINT:
                PaintWaitingCanvas(hWnd);
                return IntPtr.Zero;

            case Win32KeyboardHook.WmHotKey:
                if (_keyboardHook?.HandleHotKeyMessage(wParam) == true) return IntPtr.Zero;
                break;

            case Win32RelativeMouseLock.WmInput:
                if (_relativeMouseLock.IsLocked && AllowActiveRemoteInput && _remoteInput is not null)
                    ForwardRelativeMouseOnThread(lParam);
                break;

            case WM_KEYDOWN:
            case WM_KEYUP:
            case WM_SYSKEYDOWN:
            case WM_SYSKEYUP:
                if (HandleKey(hWnd, msg, wParam, lParam)) return IntPtr.Zero;
                break;

            case WM_IME_STARTCOMPOSITION:
            case WM_IME_ENDCOMPOSITION:
            case WM_IME_COMPOSITION:
            case WM_CHAR:
                if (AllowActiveRemoteInput && _remoteInput is { } imeInput &&
                    imeInput.HandleImeOrChar(hWnd, msg, wParam, lParam, _keyboardHook?.IsCapturing == true))
                    return IntPtr.Zero;
                break;

            case WM_CAPTURECHANGED:
                _remoteInput?.OnCaptureChanged(hWnd);
                break;

            case WM_SETCURSOR:
                if (_rustDeskFrames is not null && (lParam.ToInt64() & 0xFFFF) == HTCLIENT)
                {
                    SetCursor(_relativeMouseLock.IsLocked ? IntPtr.Zero : _windowCursor);
                    return (IntPtr)1;
                }
                break;

            case WM_DROPFILES:
                HandleDropFiles(wParam);
                return IntPtr.Zero;

            case WM_SET_REMOTE_CURSOR:
                UpdateWindowCursor(hWnd, GetDpiForWindow(hWnd));
                return IntPtr.Zero;

            case WM_RELEASE_REMOTE_INPUT:
                bool enabled = wParam != IntPtr.Zero;
                if (!enabled || _isViewOnly)
                {
                    UnlockRelativeMouseOnThread();
                    _remoteInput?.ReleaseAll(hWnd);
                }
                SyncKeyboardHookState();
                return IntPtr.Zero;

            case WM_RELEASE_HELD_INPUTS:
                UnlockRelativeMouseOnThread();
                _remoteInput?.ReleaseAll(hWnd);
                SyncKeyboardHookState();
                return IntPtr.Zero;

            case WM_UPDATE_MAPPING:
                if (_keyboardHook is { } kh) kh.CaptureSystemShortcuts = wParam != IntPtr.Zero;
                SyncKeyboardHookState();
                return IntPtr.Zero;

            case WM_UPDATE_HUD:
                var nextHud = Volatile.Read(ref _hudState);
                _hud?.UpdateState(nextHud, wake: wParam != IntPtr.Zero);
                if (_rustDeskFrames is not null)
                {
                    string title = nextHud.StaleFrameWarning
                        ? $"{nextHud.DeviceName} · 等待远端响应… · {nextHud.RouteLabel}"
                        : nextHud.IsHealthy && !string.IsNullOrWhiteSpace(nextHud.TelemetryLine)
                            ? $"{nextHud.DeviceName} · {nextHud.TelemetryLine} · {nextHud.RouteLabel}"
                            : $"{nextHud.DeviceName} · {nextHud.StatusText}";
                    SetWindowTextW(hWnd, title);
                }
                if (_remoteSurface?.PresentedVideoSize.Width == 0) InvalidateRect(hWnd, IntPtr.Zero, false);
                return IntPtr.Zero;

            case WM_SHOW_NOTICE:
                if (Volatile.Read(ref _pendingNotice) is { Length: > 0 } notice) _hud?.ShowNotice(notice);
                return IntPtr.Zero;

            case WM_TOGGLE_FULLSCREEN:
                ToggleBorderlessFullscreen(hWnd);
                return IntPtr.Zero;

            case WM_TOGGLE_RELATIVE_MOUSE:
                ToggleRelativeMouseOnThread(hWnd);
                return IntPtr.Zero;

            case WM_OPEN_HUD_MENU:
                _hud?.ShowPopupMenu();
                return IntPtr.Zero;

            case WM_ACTIVATE_WINDOW:
                ShowWindow(hWnd, SW_RESTORE);
                SetForegroundWindow(hWnd);
                return IntPtr.Zero;

            case WM_SET_OVERLAY:
                _overlay?.UpdateState(Volatile.Read(ref _overlayState));
                if (_remoteSurface?.PresentedVideoSize.Width == 0) InvalidateRect(hWnd, IntPtr.Zero, false);
                return IntPtr.Zero;

            case WM_REQUEST_USER_CLOSE:
                if (!_closeRequested) PostMessageW(hWnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
                return IntPtr.Zero;

            case WM_CLOSE:
                if (!_closeRequested && _confirmUserClose is { } confirmClose)
                {
                    if (_confirmingClose) return IntPtr.Zero;
                    _confirmingClose = true;
                    bool allow;
                    try { allow = confirmClose(); }
                    finally { _confirmingClose = false; }
                    if (!allow) return IntPtr.Zero;
                }
                _closeRequested = true;
                UnlockRelativeMouseOnThread();
                _remoteInput?.ReleaseAll(hWnd);
                _overlay?.Dispose();
                _overlay = null;
                _hud?.Dispose();
                _hud = null;
                if (!_stoppingSurface)
                {
                    _stoppingSurface = true;
                    _ = Task.Run(() =>
                    {
                        try { StopSurface(); }
                        catch (Exception ex) { Trace.TraceError(ex.Message); }
                        PostMessageW(hWnd, WM_SURFACE_STOPPED, IntPtr.Zero, IntPtr.Zero);
                    });
                }
                return IntPtr.Zero;

            case WM_SURFACE_STOPPED:
                DestroyWindow(hWnd);
                return IntPtr.Zero;

            case WM_DESTROY:
                PostQuitMessage(0);
                return IntPtr.Zero;
        }

        if (msg == WM_MOUSEMOVE && !_relativeMouseLock.IsLocked)
        {
            int clientY = unchecked((short)(lParam.ToInt64() >> 16));
            _hud?.OnOwnerPointerMoved(clientY, GetDpiForWindow(hWnd));
        }

        if (AllowActiveRemoteInput && _remoteSurface is not null &&
            _remoteInput?.HandleMouse(hWnd, msg, wParam, lParam) == true)
            return DirectFlipStreamInput.IsXButtonMessage(msg) ? (IntPtr)1 : IntPtr.Zero;

        return DefWindowProcW(hWnd, msg, wParam, lParam);
    }

    private void PaintWaitingCanvas(IntPtr hwnd)
    {
        IntPtr hdc = BeginPaint(hwnd, out var ps);
        if (hdc == IntPtr.Zero) return;
        try
        {
            if (_loopback is not null || (_remoteSurface?.PresentedVideoSize.Width ?? 0) != 0) return;
            GetClientRect(hwnd, out var rect);
            IntPtr brush = CreateSolidBrush(0x00120D0A); // BGR #0A0D12
            uint dpi = GetDpiForWindow(hwnd);
            IntPtr font = CreateFontW(-ScaleWindowSize(15, dpi), 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI");
            IntPtr oldFont = font != IntPtr.Zero ? SelectObject(hdc, font) : IntPtr.Zero;
            try
            {
                FillRect(hdc, ref rect, brush);
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, 0x00D8D0C8);
                string text = Volatile.Read(ref _hudState).StatusText;
                DrawTextW(hdc, text, text.Length, ref rect, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            finally
            {
                if (oldFont != IntPtr.Zero) SelectObject(hdc, oldFont);
                if (font != IntPtr.Zero) DeleteObject(font);
                if (brush != IntPtr.Zero) DeleteObject(brush);
            }
        }
        finally { EndPaint(hwnd, in ps); }
    }

    private void HandleDropFiles(IntPtr hDrop)
    {
        try
        {
            uint count = DragQueryFileW(hDrop, 0xFFFFFFFF, null, 0);
            if (count == 0) return;
            var paths = new List<string>((int)count);
            for (uint i = 0; i < count; i++)
            {
                uint length = DragQueryFileW(hDrop, i, null, 0);
                if (length == 0) continue;
                char[] buffer = new char[length + 1];
                if (DragQueryFileW(hDrop, i, buffer, (uint)buffer.Length) > 0)
                    paths.Add(new string(buffer, 0, (int)length));
            }
            if (paths.Count > 0) _onFilesDropped?.Invoke(paths.ToArray());
        }
        finally { DragFinish(hDrop); }
    }

    private void ToggleRelativeMouseOnThread(IntPtr hwnd)
    {
        if (_relativeMouseLock.NeedsRelease)
        {
            UnlockRelativeMouseOnThread();
            return;
        }
        if (!AllowActiveRemoteInput || !Win32RelativeMouseLock.IsForegroundWindow(hwnd)) return;
        if (!GetClientRect(hwnd, out var client)) return;
        var (vw, vh) = _remoteSurface?.PresentedVideoSize ?? default;
        if (!StreamPointerGeometry.TryGetVideoClientRect(client.Right - client.Left, client.Bottom - client.Top, vw, vh, out var clip))
            return;
        try
        {
            _relativeMouseLock.Lock(hwnd, clip);
            if (_remoteInput is not null) _remoteInput.RelativeMouseLocked = _relativeMouseLock.IsLocked;
            if (_relativeMouseLock.IsLocked) _hud?.SetSuppressed(true);
            _onRelativeMouseChanged?.Invoke(_relativeMouseLock.IsLocked);
        }
        catch (Win32Exception error)
        {
            Trace.TraceWarning(error.Message);
            _hud?.ShowNotice($"无法锁定相对鼠标（{error.NativeErrorCode}）");
        }
    }

    private void UnlockRelativeMouseOnThread()
    {
        if (!_relativeMouseLock.NeedsRelease) return;
        try { _relativeMouseLock.Unlock(); }
        catch (Win32Exception error) { Trace.TraceWarning(error.Message); }
        if (_remoteInput is not null) _remoteInput.RelativeMouseLocked = false;
        _hud?.SetSuppressed(false);
        _onRelativeMouseChanged?.Invoke(false);
    }

    private void UpdateRelativeMouseClipOnThread(IntPtr hwnd)
    {
        if (!_relativeMouseLock.IsLocked) return;
        if (!GetClientRect(hwnd, out var client)) { UnlockRelativeMouseOnThread(); return; }
        var (vw, vh) = _remoteSurface?.PresentedVideoSize ?? default;
        if (!StreamPointerGeometry.TryGetVideoClientRect(client.Right - client.Left, client.Bottom - client.Top, vw, vh, out var clip))
        {
            UnlockRelativeMouseOnThread();
            return;
        }
        try { _relativeMouseLock.UpdateClip(hwnd, clip); }
        catch (Win32Exception error)
        {
            Trace.TraceWarning(error.Message);
            UnlockRelativeMouseOnThread();
        }
    }

    private void ForwardRelativeMouseOnThread(IntPtr rawInput)
    {
        if (_remoteInput is null) return;
        if (GetRawInputSink() is not { } sink) return;
        try { _relativeMouseLock.Forward(rawInput, sink); }
        catch (Win32Exception error)
        {
            Trace.TraceWarning(error.Message);
            UnlockRelativeMouseOnThread();
        }
    }

    private IStreamInputSink? _rawInputSink;
    internal void SetRawInputSink(IStreamInputSink? sink) => Volatile.Write(ref _rawInputSink, sink);
    private IStreamInputSink? GetRawInputSink() => Volatile.Read(ref _rawInputSink);

    private void RecordRenderedFrame(double presentMs)
    {
        long now = Stopwatch.GetTimestamp();
        lock (_renderTelemetryLock)
        {
            _renderMs = presentMs;
            _lastRenderPresentTicks = now;
            if (_renderWindowStartTicks == 0)
            {
                _renderWindowStartTicks = now;
                _renderWindowFrames = 1;
                return;
            }
            _renderWindowFrames++;
            double elapsed = (now - _renderWindowStartTicks) / (double)Stopwatch.Frequency;
            if (elapsed >= 0.5)
            {
                _renderedFps = _renderWindowFrames / elapsed;
                _renderWindowStartTicks = now;
                _renderWindowFrames = 0;
            }
        }
    }

    private void ResetRenderTelemetry()
    {
        lock (_renderTelemetryLock)
        {
            _renderedFps = 0;
            _renderMs = 0;
            _renderWindowFrames = 0;
            _renderWindowStartTicks = 0;
            _lastRenderPresentTicks = 0;
        }
    }

    private void UpdateMinimizedState(IntPtr hwnd, bool minimized)
    {
        // 与 ReattachFrames 共享 _surfaceAttachLock，避免重连线程用旧的最小化状态覆盖最新恢复态。
        lock (_surfaceAttachLock)
        {
            if (_minimized == minimized) return;
            _minimized = minimized;
            _remoteSurface?.SetPaused(minimized);
            _loopback?.SetPaused(minimized);
        }
        ResetRenderTelemetry();
        if (minimized)
        {
            UnlockRelativeMouseOnThread();
            _remoteInput?.ReleaseAll(hwnd);
            _hud?.OnOwnerMinimized();
        }
        _onMinimizedChanged?.Invoke(minimized);
    }

    private void StopSurface()
    {
        D3D11VideoSurface? surface;
        lock (_surfaceAttachLock)
        {
            surface = Interlocked.Exchange(ref _remoteSurface, null);
            if (surface is not null)
            {
                surface.FramePresented -= RecordRenderedFrame;
                _rustDeskFrames?.DetachSurface(surface);
            }
        }
        surface?.Dispose();
        Interlocked.Exchange(ref _loopback, null)?.Dispose();
    }

    private bool HandleKey(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam)
    {
        uint key = unchecked((uint)wParam.ToInt64());
        bool down = message is WM_KEYDOWN or WM_SYSKEYDOWN;
        bool firstDown = down && (lParam.ToInt64() & (1L << 30)) == 0;
        bool local = _rustDeskFrames is null;

        if (key == VK_F11)
        {
            if (firstDown) ToggleBorderlessFullscreen(hwnd);
            return true;
        }
        if (Volatile.Read(ref _overlayState) is { IsError: true })
        {
            if (key == VK_RETURN && firstDown) { _hudActions?.Retry(); return true; }
            if (key == VK_ESCAPE && firstDown) { RequestUserClose(); return true; }
            return true;
        }
        if (key == VK_H && firstDown && Win32KeyboardHook.IsCtrlAltDown() && GetKeyState(VK_SHIFT) < 0)
        {
            _hud?.ShowPopupMenu();
            return true;
        }
        if (!local && key == VK_M && firstDown && Win32KeyboardHook.IsCtrlAltDown())
        {
            ToggleRelativeMouseOnThread(hwnd);
            return true;
        }
        if (local && key == VK_ESCAPE)
        {
            if (firstDown) Close();
            return true;
        }
        if (local && key == VK_O)
        {
            if (firstDown) _showDetailedTelemetryInTitle = !_showDetailedTelemetryInTitle;
            return true;
        }
        if (_keyboardHook?.IsCapturing == true) return false;
        if (AllowActiveRemoteInput && _remoteSurface is { } surface && _remoteInput is { } input)
        {
            if (!down || surface.PresentedVideoSize.Width != 0) input.SendKey(key, lParam, down);
            return true;
        }
        return false;
    }

    private void ToggleBorderlessFullscreen(IntPtr hwnd)
    {
        if (!_isFullscreen)
        {
            GetWindowRect(hwnd, out _windowedRect);
            var mi = new MONITORINFO { cbSize = (uint)Marshal.SizeOf<MONITORINFO>() };
            if (GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), ref mi))
            {
                SetWindowLongPtrW(hwnd, GWL_STYLE, (IntPtr)unchecked((int)(WS_POPUP | WS_VISIBLE)));
                SetWindowPos(hwnd, IntPtr.Zero, mi.rcMonitor.Left, mi.rcMonitor.Top,
                    mi.rcMonitor.Right - mi.rcMonitor.Left, mi.rcMonitor.Bottom - mi.rcMonitor.Top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
                _isFullscreen = true;
                _onFullscreenChanged?.Invoke(true);
                _hud?.OnOwnerBoundsChanged();
                _overlay?.OnOwnerBoundsChanged();
            }
        }
        else
        {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (IntPtr)(WS_OVERLAPPEDWINDOW | WS_VISIBLE));
            SetWindowPos(hwnd, IntPtr.Zero, _windowedRect.Left, _windowedRect.Top,
                Math.Max(640, _windowedRect.Right - _windowedRect.Left),
                Math.Max(360, _windowedRect.Bottom - _windowedRect.Top),
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            _isFullscreen = false;
            _onFullscreenChanged?.Invoke(false);
            _hud?.OnOwnerBoundsChanged();
            _overlay?.OnOwnerBoundsChanged();
        }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize, style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra, cbWndExtra;
        public IntPtr hInstance, hIcon, hCursor, hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MSG
    {
        public IntPtr hwnd;
        public uint message;
        public IntPtr wParam, lParam;
        public uint time;
        public int ptX, ptY;
        public uint lPrivate;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MONITORINFO
    {
        public uint cbSize;
        public RECT rcMonitor, rcWork;
        public uint dwFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct PAINTSTRUCT
    {
        public IntPtr hdc;
        public int fErase;
        public RECT rcPaint;
        public int fRestore, fIncUpdate;
        public fixed byte rgbReserved[32];
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(in WNDCLASSEXW lpwcx);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight, IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern bool SetWindowTextW(IntPtr hWnd, string lpString);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] private static extern uint GetDpiForSystem();
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(POINT point);
    [DllImport("user32.dll")] private static extern bool ScreenToClient(IntPtr hwnd, ref POINT point);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);
    [DllImport("user32.dll")] private static extern bool TranslateMessage(in MSG lpMsg);
    [DllImport("user32.dll")] private static extern IntPtr DispatchMessageW(in MSG lpMsg);
    [DllImport("user32.dll")] private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern void PostQuitMessage(int nExitCode);
    [DllImport("user32.dll")] private static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr lpCursorName);
    [DllImport("user32.dll")] private static extern IntPtr SetCursor(IntPtr hCursor);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr LoadImageW(IntPtr hInst, string name, uint type, int cx, int cy, uint fuLoad);
    [DllImport("user32.dll")] private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);
    [DllImport("user32.dll")] private static extern IntPtr SetWindowLongPtrW(IntPtr hWnd, int nIndex, IntPtr dwNewLong);
    [DllImport("user32.dll", SetLastError = true)] private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] private static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint dwFlags);
    [DllImport("user32.dll")] private static extern bool GetMonitorInfoW(IntPtr hMonitor, ref MONITORINFO lpmi);
    [DllImport("user32.dll")] private static extern short GetKeyState(int vk);
    [DllImport("user32.dll")] private static extern bool InvalidateRect(IntPtr hwnd, IntPtr rect, bool erase);
    [DllImport("user32.dll")] private static extern IntPtr BeginPaint(IntPtr hwnd, out PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern bool EndPaint(IntPtr hwnd, in PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern int FillRect(IntPtr hdc, ref RECT rect, IntPtr brush);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int DrawTextW(IntPtr hdc, string text, int count, ref RECT rect, uint format);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetModuleHandleW(string? lpModuleName);
    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);
    [DllImport("shell32.dll")] private static extern void DragAcceptFiles(IntPtr hwnd, [MarshalAs(UnmanagedType.Bool)] bool accept);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)] private static extern uint DragQueryFileW(IntPtr hDrop, uint iFile, [Out] char[]? lpszFile, uint cch);
    [DllImport("shell32.dll")] private static extern void DragFinish(IntPtr hDrop);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateSolidBrush(uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] private static extern int SetBkMode(IntPtr hdc, int mode);
    [DllImport("gdi32.dll")] private static extern uint SetTextColor(IntPtr hdc, uint color);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr CreateFontW(int h, int w, int esc, int ori, int weight, uint italic, uint under, uint strike, uint cs, uint outP, uint clipP, uint qual, uint pitch, string face);
}

internal sealed class NativeStreamOverlay : IDisposable
{
    private enum OverlayButtonKind { Retry, CopyDiagnostic, Close }
    private readonly record struct OverlayButton(OverlayButtonKind Kind, RECT Rect, string Label, bool Primary);

    private const string OverlayClassName = "KenFutRemoteNativeStreamOverlay";
    private const uint WS_POPUP = 0x80000000;
    private const uint WS_EX_TOOLWINDOW = 0x00000080;
    private const uint WS_EX_NOACTIVATE = 0x08000000;
    private const int SW_HIDE = 0;
    private const int SW_SHOWNOACTIVATE = 4;
    private const uint SWP_NOACTIVATE = 0x0010;
    private const uint SWP_NOZORDER = 0x0004;
    private const uint WM_PAINT = 0x000F;
    private const uint WM_ERASEBKGND = 0x0014;
    private const uint WM_MOUSEACTIVATE = 0x0021;
    private const uint WM_MOUSEMOVE = 0x0200;
    private const uint WM_LBUTTONUP = 0x0202;
    private const uint WM_MOUSELEAVE = 0x02A3;
    private const int MA_NOACTIVATE = 3;
    private const uint TME_LEAVE = 0x00000002;
    private const int TRANSPARENT = 1;
    private const int PS_SOLID = 0;
    private const uint DT_LEFT = 0x0000;
    private const uint DT_CENTER = 0x0001;
    private const uint DT_VCENTER = 0x0004;
    private const uint DT_WORDBREAK = 0x0010;
    private const uint DT_SINGLELINE = 0x0020;
    private const uint DT_END_ELLIPSIS = 0x8000;
    private const uint SRCCOPY = 0x00CC0020;

    private delegate IntPtr WndProcDelegate(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    private static readonly WndProcDelegate OverlayProc = DispatchMessage;
    private static readonly ConcurrentDictionary<IntPtr, NativeStreamOverlay> Instances = new();
    private static readonly object ClassLock = new();
    private static bool _classRegistered;

    private readonly IntPtr _ownerHwnd;
    private readonly Action _onRetry;
    private readonly Action _onClose;
    private readonly Action<string> _onCopyDiagnostic;
    private readonly List<OverlayButton> _buttons = [];
    private IntPtr _hwnd;
    private StreamOverlayState? _state;
    private OverlayButtonKind? _hovered;
    private bool _copiedDiagnostic;
    private bool _visible;
    private bool _trackingLeave;
    private bool _disposed;

    public NativeStreamOverlay(IntPtr ownerHwnd, Action onRetry, Action onClose, Action<string> onCopyDiagnostic)
    {
        _ownerHwnd = ownerHwnd;
        _onRetry = onRetry;
        _onClose = onClose;
        _onCopyDiagnostic = onCopyDiagnostic;
        CreateWindow();
    }

    public void UpdateState(StreamOverlayState? state)
    {
        if (_disposed || _hwnd == IntPtr.Zero) return;
        _state = state;
        _copiedDiagnostic = false;
        _hovered = null;
        if (state is null)
        {
            Hide();
            return;
        }
        RepositionAndPaint();
        Show();
    }

    public void OnOwnerBoundsChanged()
    {
        if (_disposed || _hwnd == IntPtr.Zero || _state is null) return;
        if (IsIconic(_ownerHwnd))
        {
            Hide();
            return;
        }
        RepositionAndPaint();
        if (!_visible) Show();
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        if (_hwnd != IntPtr.Zero)
        {
            Instances.TryRemove(_hwnd, out _);
            DestroyWindow(_hwnd);
            _hwnd = IntPtr.Zero;
        }
    }

    private void CreateWindow()
    {
        IntPtr hInstance = GetModuleHandleW(null);
        lock (ClassLock)
        {
            if (!_classRegistered)
            {
                var wc = new WNDCLASSEXW
                {
                    cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                    lpfnWndProc = Marshal.GetFunctionPointerForDelegate(OverlayProc),
                    hInstance = hInstance,
                    hCursor = LoadCursorW(IntPtr.Zero, (IntPtr)32512),
                    lpszClassName = OverlayClassName,
                };
                _classRegistered = RegisterClassExW(in wc) != 0;
            }
        }
        if (!_classRegistered) return;
        _hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            OverlayClassName,
            "",
            WS_POPUP,
            0, 0, 440, 196,
            _ownerHwnd,
            IntPtr.Zero,
            hInstance,
            IntPtr.Zero);
        if (_hwnd != IntPtr.Zero) Instances[_hwnd] = this;
    }

    private void Show()
    {
        if (_hwnd == IntPtr.Zero || IsIconic(_ownerHwnd)) return;
        ShowWindow(_hwnd, SW_SHOWNOACTIVATE);
        _visible = true;
    }

    private void Hide()
    {
        if (_hwnd == IntPtr.Zero || !_visible) return;
        ShowWindow(_hwnd, SW_HIDE);
        _visible = false;
        _hovered = null;
    }

    private static IntPtr DispatchMessage(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam) =>
        Instances.TryGetValue(hwnd, out var overlay) ? overlay.WndProc(hwnd, msg, wParam, lParam) : DefWindowProcW(hwnd, msg, wParam, lParam);

    private IntPtr WndProc(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_MOUSEACTIVATE:
                return (IntPtr)MA_NOACTIVATE;
            case WM_ERASEBKGND:
                return (IntPtr)1;
            case WM_PAINT:
                Paint(hwnd);
                return IntPtr.Zero;
            case WM_MOUSEMOVE:
                if (!_trackingLeave)
                {
                    var tme = new TRACKMOUSEEVENT { cbSize = (uint)Marshal.SizeOf<TRACKMOUSEEVENT>(), dwFlags = TME_LEAVE, hwndTrack = hwnd };
                    _trackingLeave = TrackMouseEvent(ref tme);
                }
                int mx = unchecked((short)(lParam.ToInt64() & 0xFFFF));
                int my = unchecked((short)((lParam.ToInt64() >> 16) & 0xFFFF));
                var nextHover = HitTest(mx, my)?.Kind;
                if (nextHover != _hovered)
                {
                    _hovered = nextHover;
                    InvalidateRect(hwnd, IntPtr.Zero, false);
                }
                return IntPtr.Zero;
            case WM_MOUSELEAVE:
                _trackingLeave = false;
                if (_hovered is not null)
                {
                    _hovered = null;
                    InvalidateRect(hwnd, IntPtr.Zero, false);
                }
                return IntPtr.Zero;
            case WM_LBUTTONUP:
                int cx = unchecked((short)(lParam.ToInt64() & 0xFFFF));
                int cy = unchecked((short)((lParam.ToInt64() >> 16) & 0xFFFF));
                if (HitTest(cx, cy) is { } btn)
                {
                    switch (btn.Kind)
                    {
                        case OverlayButtonKind.Retry:
                            _onRetry();
                            break;
                        case OverlayButtonKind.CopyDiagnostic:
                            if (_state?.DiagnosticPayload is { Length: > 0 } payload)
                            {
                                _onCopyDiagnostic(payload);
                                _copiedDiagnostic = true;
                                RepositionAndPaint();
                            }
                            break;
                        case OverlayButtonKind.Close:
                            _onClose();
                            break;
                    }
                }
                return IntPtr.Zero;
        }
        return DefWindowProcW(hwnd, msg, wParam, lParam);
    }

    private OverlayButton? HitTest(int x, int y)
    {
        for (int i = 0; i < _buttons.Count; i++)
        {
            var r = _buttons[i].Rect;
            if (x >= r.Left && x <= r.Right && y >= r.Top && y <= r.Bottom)
                return _buttons[i];
        }
        return null;
    }

    private void RepositionAndPaint()
    {
        if (_hwnd == IntPtr.Zero || _ownerHwnd == IntPtr.Zero || _state is null) return;
        if (!GetClientRect(_ownerHwnd, out var client)) return;
        uint dpi = GetDpiForWindow(_ownerHwnd);
        int clientW = Math.Max(320, client.Right - client.Left);
        int clientH = Math.Max(220, client.Bottom - client.Top);
        int cardW = Math.Min(Scale(456, dpi), clientW - Scale(36, dpi));
        int cardH = Scale(_state.IsError ? 204 : 146, dpi);

        ComputeButtons(cardW, cardH, dpi);

        var origin = new POINT { X = (clientW - cardW) / 2, Y = (clientH - cardH) / 2 };
        ClientToScreen(_ownerHwnd, ref origin);
        SetWindowPos(_hwnd, IntPtr.Zero, origin.X, origin.Y, cardW, cardH, SWP_NOACTIVATE | SWP_NOZORDER);
        int radius = Scale(16, dpi);
        IntPtr rgn = CreateRoundRectRgn(0, 0, cardW + 1, cardH + 1, radius, radius);
        if (rgn != IntPtr.Zero && SetWindowRgn(_hwnd, rgn, true) == 0)
            DeleteObject(rgn);
        InvalidateRect(_hwnd, IntPtr.Zero, false);
    }

    private void ComputeButtons(int width, int height, uint dpi)
    {
        _buttons.Clear();
        if (_state is not { } state) return;
        int pad = Scale(20, dpi);
        int btnH = Scale(32, dpi);
        int btnGap = Scale(8, dpi);
        int btnBottom = height - Scale(18, dpi);
        int btnTop = btnBottom - btnH;
        int right = width - pad;

        if (state.IsError)
        {
            int retryW = Scale(96, dpi);
            _buttons.Add(new OverlayButton(OverlayButtonKind.Retry,
                new RECT { Left = right - retryW, Top = btnTop, Right = right, Bottom = btnBottom }, "重试连接", Primary: true));
            right -= retryW + btnGap;

            int closeW = Scale(72, dpi);
            _buttons.Add(new OverlayButton(OverlayButtonKind.Close,
                new RECT { Left = right - closeW, Top = btnTop, Right = right, Bottom = btnBottom }, "关闭", Primary: false));
            right -= closeW + btnGap;

            if (!string.IsNullOrWhiteSpace(state.DiagnosticPayload))
            {
                int copyW = Scale(108, dpi);
                _buttons.Add(new OverlayButton(OverlayButtonKind.CopyDiagnostic,
                    new RECT { Left = right - copyW, Top = btnTop, Right = right, Bottom = btnBottom },
                    _copiedDiagnostic ? "已复制诊断" : "复制诊断信息", Primary: false));
            }
        }
        else
        {
            int closeW = Scale(84, dpi);
            _buttons.Add(new OverlayButton(OverlayButtonKind.Close,
                new RECT { Left = right - closeW, Top = btnTop, Right = right, Bottom = btnBottom }, "取消连接", Primary: false));
        }
    }

    private void Paint(IntPtr hwnd)
    {
        IntPtr hdc = BeginPaint(hwnd, out var ps);
        if (hdc == IntPtr.Zero) return;
        uint dpi = GetDpiForWindow(hwnd);
        GetClientRect(hwnd, out var rect);
        int w = Math.Max(1, rect.Right - rect.Left);
        int h = Math.Max(1, rect.Bottom - rect.Top);

        IntPtr memDc = CreateCompatibleDC(hdc);
        IntPtr memBmp = memDc != IntPtr.Zero ? CreateCompatibleBitmap(hdc, w, h) : IntPtr.Zero;
        IntPtr prevBmp = memBmp != IntPtr.Zero ? SelectObject(memDc, memBmp) : IntPtr.Zero;
        IntPtr targetDc = memBmp != IntPtr.Zero ? memDc : hdc;

        IntPtr bgBrush = CreateSolidBrush(0x00241D1A); // BGR #1A1D24
        IntPtr borderPen = CreatePen(PS_SOLID, 1, 0x0052463E);
        IntPtr titleFont = CreateFontW(-Scale(16, dpi), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI");
        IntPtr bodyFont = CreateFontW(-Scale(13, dpi), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, "Segoe UI");
        IntPtr oldBrush = IntPtr.Zero, oldPen = IntPtr.Zero, oldFont = IntPtr.Zero;
        try
        {
            int radius = Scale(16, dpi);
            oldBrush = SelectObject(targetDc, bgBrush);
            oldPen = SelectObject(targetDc, borderPen);
            RoundRect(targetDc, 0, 0, w - 1, h - 1, radius, radius);

            if (_state is { } state)
            {
                int pad = Scale(20, dpi);
                uint dotColor = state.IsError ? 0x004444EFu : 0x000B9EF5u;
                IntPtr dotBrush = CreateSolidBrush(dotColor);
                IntPtr dotPen = CreatePen(PS_SOLID, 1, dotColor);
                try
                {
                    int dot = Scale(10, dpi);
                    SelectObject(targetDc, dotBrush);
                    SelectObject(targetDc, dotPen);
                    Ellipse(targetDc, pad, pad + Scale(5, dpi), pad + dot, pad + Scale(5, dpi) + dot);
                }
                finally
                {
                    SelectObject(targetDc, bgBrush);
                    SelectObject(targetDc, borderPen);
                    if (dotPen != IntPtr.Zero) DeleteObject(dotPen);
                    if (dotBrush != IntPtr.Zero) DeleteObject(dotBrush);
                }

                SetBkMode(targetDc, TRANSPARENT);
                oldFont = titleFont != IntPtr.Zero ? SelectObject(targetDc, titleFont) : IntPtr.Zero;
                SetTextColor(targetDc, 0x00F5F3F0u);
                var titleRect = new RECT { Left = pad + Scale(18, dpi), Top = pad, Right = w - pad, Bottom = pad + Scale(24, dpi) };
                DrawTextW(targetDc, state.Title, state.Title.Length, ref titleRect, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);

                if (bodyFont != IntPtr.Zero) SelectObject(targetDc, bodyFont);
                int bodyTop = pad + Scale(32, dpi);
                if (!string.IsNullOrWhiteSpace(state.ErrorCode))
                {
                    SetTextColor(targetDc, 0x00B2A8A4u);
                    string codeText = $"错误码：{state.ErrorCode}";
                    var codeRect = new RECT { Left = pad, Top = bodyTop, Right = w - pad, Bottom = bodyTop + Scale(20, dpi) };
                    DrawTextW(targetDc, codeText, codeText.Length, ref codeRect, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
                    bodyTop += Scale(22, dpi);
                }

                SetTextColor(targetDc, 0x00DCD6D2u);
                var detailRect = new RECT { Left = pad, Top = bodyTop, Right = w - pad, Bottom = h - Scale(60, dpi) };
                DrawTextW(targetDc, state.Detail, state.Detail.Length, ref detailRect, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);

                int btnRadius = Scale(8, dpi);
                for (int i = 0; i < _buttons.Count; i++)
                {
                    var btn = _buttons[i];
                    bool hover = _hovered == btn.Kind;
                    uint fill = btn.Primary
                        ? (hover ? 0x00F58055u : 0x00F06C3Du)
                        : (hover ? 0x00453B34u : 0x00332C28u);
                    uint stroke = btn.Primary ? 0x00FF9670u : 0x00584D46u;
                    IntPtr bBrush = CreateSolidBrush(fill);
                    IntPtr bPen = CreatePen(PS_SOLID, 1, stroke);
                    try
                    {
                        SelectObject(targetDc, bBrush);
                        SelectObject(targetDc, bPen);
                        RoundRect(targetDc, btn.Rect.Left, btn.Rect.Top, btn.Rect.Right, btn.Rect.Bottom, btnRadius, btnRadius);
                    }
                    finally
                    {
                        SelectObject(targetDc, bgBrush);
                        SelectObject(targetDc, borderPen);
                        if (bPen != IntPtr.Zero) DeleteObject(bPen);
                        if (bBrush != IntPtr.Zero) DeleteObject(bBrush);
                    }
                    SetTextColor(targetDc, 0x00FFFFFFu);
                    var br = btn.Rect;
                    DrawTextW(targetDc, btn.Label, btn.Label.Length, ref br, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }

            if (targetDc != hdc)
                BitBlt(hdc, 0, 0, w, h, targetDc, 0, 0, SRCCOPY);
        }
        finally
        {
            if (oldFont != IntPtr.Zero) SelectObject(targetDc, oldFont);
            if (oldPen != IntPtr.Zero) SelectObject(targetDc, oldPen);
            if (oldBrush != IntPtr.Zero) SelectObject(targetDc, oldBrush);
            if (bodyFont != IntPtr.Zero) DeleteObject(bodyFont);
            if (titleFont != IntPtr.Zero) DeleteObject(titleFont);
            if (borderPen != IntPtr.Zero) DeleteObject(borderPen);
            if (bgBrush != IntPtr.Zero) DeleteObject(bgBrush);
            if (prevBmp != IntPtr.Zero) SelectObject(memDc, prevBmp);
            if (memBmp != IntPtr.Zero) DeleteObject(memBmp);
            if (memDc != IntPtr.Zero) DeleteDC(memDc);
            EndPaint(hwnd, in ps);
        }
    }

    private static int Scale(int px, uint dpi) =>
        (int)Math.Round(px * ((dpi == 0 ? 96u : dpi) / 96.0));

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize, style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra, cbWndExtra;
        public IntPtr hInstance, hIcon, hCursor, hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential)] private struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] private struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct PAINTSTRUCT
    {
        public IntPtr hdc;
        public int fErase;
        public RECT rcPaint;
        public int fRestore, fIncUpdate;
        public fixed byte rgbReserved[32];
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct TRACKMOUSEEVENT { public uint cbSize, dwFlags; public IntPtr hwndTrack; public uint dwHoverTime; }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(in WNDCLASSEXW wc);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(uint exStyle, string cls, string title, uint style,
        int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr inst, IntPtr param);
    [DllImport("user32.dll")] private static extern IntPtr DefWindowProcW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr hwnd, ref POINT pt);
    [DllImport("user32.dll")] private static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern IntPtr LoadCursorW(IntPtr inst, IntPtr name);
    [DllImport("user32.dll")] private static extern bool InvalidateRect(IntPtr hwnd, IntPtr rect, bool erase);
    [DllImport("user32.dll")] private static extern IntPtr BeginPaint(IntPtr hwnd, out PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern bool EndPaint(IntPtr hwnd, in PAINTSTRUCT ps);
    [DllImport("user32.dll")] private static extern int SetWindowRgn(IntPtr hwnd, IntPtr rgn, bool redraw);
    [DllImport("user32.dll")] private static extern bool TrackMouseEvent(ref TRACKMOUSEEVENT tme);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int DrawTextW(IntPtr hdc, string text, int count, ref RECT rect, uint format);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetModuleHandleW(string? name);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleDC(IntPtr hdc);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateCompatibleBitmap(IntPtr hdc, int cx, int cy);
    [DllImport("gdi32.dll")] private static extern bool BitBlt(IntPtr hdc, int x, int y, int cx, int cy, IntPtr hdcSrc, int x1, int y1, uint rop);
    [DllImport("gdi32.dll")] private static extern bool DeleteDC(IntPtr hdc);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateSolidBrush(uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreatePen(int style, int width, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr hdc, IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool RoundRect(IntPtr hdc, int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll")] private static extern bool Ellipse(IntPtr hdc, int l, int t, int r, int b);
    [DllImport("gdi32.dll")] private static extern int SetBkMode(IntPtr hdc, int mode);
    [DllImport("gdi32.dll")] private static extern uint SetTextColor(IntPtr hdc, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr CreateRoundRectRgn(int l, int t, int r, int b, int w, int h);
    [DllImport("gdi32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr CreateFontW(int h, int w, int esc, int ori, int weight, uint italic, uint under, uint strike, uint cs, uint outP, uint clipP, uint qual, uint pitch, string face);
}
