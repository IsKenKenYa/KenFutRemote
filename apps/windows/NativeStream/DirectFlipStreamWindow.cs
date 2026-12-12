// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Launches an independent pure Win32 HWND outside WinUI 3 XAML composition so the
// native D3D11 FLIP_DISCARD renderer preserves DirectFlip / Independent Flip.

using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.Rendering;
using KenFutRemote.WinUI.Views;

namespace KenFutRemote.WinUI.NativeStream;

public sealed class DirectFlipStreamWindow : IDisposable
{
    private const uint WS_OVERLAPPEDWINDOW = 0x00CF0000;
    private const uint WS_VISIBLE = 0x10000000;
    private const uint WS_POPUP = 0x80000000;
    private const int SW_SHOW = 5;
    private const uint WM_SIZE = 0x0005;
    private const uint WM_CLOSE = 0x0010;
    private const uint WM_KILLFOCUS = 0x0008;
    private const uint WM_CAPTURECHANGED = 0x0215;
    private const uint WM_SETCURSOR = 0x0020;
    private const uint WM_DPICHANGED = 0x02E0;
    private const int HTCLIENT = 1;
    private const uint WM_SURFACE_STOPPED = 0x8001;
    private const uint WM_SET_REMOTE_CURSOR = 0x8002;
    private const uint WM_RELEASE_REMOTE_INPUT = 0x8003;
    private const uint WM_DESTROY = 0x0002;
    private const uint WM_KEYDOWN = 0x0100;
    private const uint WM_KEYUP = 0x0101;
    private const uint WM_SYSKEYDOWN = 0x0104;
    private const uint WM_SYSKEYUP = 0x0105;
    private const int VK_ESCAPE = 0x1B;
    private const int VK_F11 = 0x7A;
    private const int VK_O = 0x4F;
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

    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize;
        public uint style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public IntPtr hInstance;
        public IntPtr hIcon;
        public IntPtr hCursor;
        public IntPtr hbrBackground;
        public string? lpszMenuName;
        public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MSG
    {
        public IntPtr hwnd;
        public uint message;
        public IntPtr wParam;
        public IntPtr lParam;
        public uint time;
        public int ptX;
        public int ptY;
        public uint lPrivate;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT
    {
        public int Left, Top, Right, Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT { public int X, Y; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MONITORINFO
    {
        public uint cbSize;
        public RECT rcMonitor;
        public RECT rcWork;
        public uint dwFlags;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(in WNDCLASSEXW lpwcx);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight,
        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

    [DllImport("user32.dll")]
    private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern bool SetWindowTextW(IntPtr hWnd, string lpString);

    [DllImport("user32.dll")]
    private static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForSystem();

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(IntPtr hwnd);

    [DllImport("user32.dll")]
    private static extern bool GetCursorPos(out POINT point);

    [DllImport("user32.dll")]
    private static extern IntPtr WindowFromPoint(POINT point);

    [DllImport("user32.dll")]
    private static extern bool ScreenToClient(IntPtr hwnd, ref POINT point);

    [DllImport("user32.dll")]
    private static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);

    [DllImport("user32.dll")]
    private static extern bool TranslateMessage(in MSG lpMsg);

    [DllImport("user32.dll")]
    private static extern IntPtr DispatchMessageW(in MSG lpMsg);

    [DllImport("user32.dll")]
    private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern void PostQuitMessage(int nExitCode);

    [DllImport("user32.dll")]
    private static extern bool PostMessageW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")]
    private static extern bool DestroyWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern IntPtr LoadCursorW(IntPtr hInstance, IntPtr lpCursorName);

    [DllImport("user32.dll")]
    private static extern IntPtr SetCursor(IntPtr hCursor);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadImageW(IntPtr hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("user32.dll")]
    private static extern IntPtr SetWindowLongPtrW(IntPtr hWnd, int nIndex, IntPtr dwNewLong);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    private static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint dwFlags);

    [DllImport("user32.dll")]
    private static extern bool GetMonitorInfoW(IntPtr hMonitor, ref MONITORINFO lpmi);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? lpModuleName);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private static bool _classRegistered;
    private static readonly object _classLock = new();
    private static readonly ConcurrentDictionary<IntPtr, DirectFlipStreamWindow> Windows = new();
    private static readonly WndProcDelegate WindowProc = DispatchWindowMessage;
    private const string ClassName = "KenFutRemoteDirectFlipHwnd";

    private Thread? _windowThread;
    private LocalSurfacePreview? _loopback;
    private RustDeskStreamFrames? _rustDeskFrames;
    private D3D11VideoSurface? _remoteSurface;
    private DirectFlipStreamInput? _remoteInput;
    private volatile bool _remoteInputEnabled;
    private bool _stoppingSurface;
    private volatile bool _closeRequested;
    private bool _isFullscreen;
    private volatile bool _showDetailedTelemetryInTitle;
    private RECT _windowedRect;
    private RemoteCursorState _remoteCursor = new();
    private readonly RemoteHardwareCursorCache _cursorCache = new();
    private IntPtr _windowCursor;
    private IntPtr _nativeHwnd;
    private readonly TaskCompletionSource _completion = new(TaskCreationOptions.RunContinuationsAsynchronously);

    public IntPtr NativeHwnd => Volatile.Read(ref _nativeHwnd);
    internal Task Completion => _completion.Task;
    internal string? FailureMessage { get; private set; }
    public event Action? Closed;

    internal void SetRemoteInputEnabled(bool enabled)
    {
        _remoteInputEnabled = enabled;
        IntPtr hwnd = NativeHwnd;
        if (!enabled && hwnd != IntPtr.Zero && !PostMessageW(hwnd, WM_RELEASE_REMOTE_INPUT, IntPtr.Zero, IntPtr.Zero))
            Trace.TraceWarning("独立显示窗口未收到释放输入通知。");
    }

    internal void SetRemoteCursor(RemoteCursorState cursor)
    {
        Volatile.Write(ref _remoteCursor, cursor);
        IntPtr hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero && !_closeRequested &&
            !PostMessageW(hwnd, WM_SET_REMOTE_CURSOR, IntPtr.Zero, IntPtr.Zero))
            Trace.TraceWarning("独立显示窗口未收到光标变更通知。");
    }

    internal void Launch(
        string deviceName, int targetFps, bool allowTearing, bool excludeFromCapture,
        WindowsDiagnosticsManager diagnostics, RustDeskStreamFrames? rustDeskFrames,
        IStreamInputSink? input, Func<KeyboardMapping> readMapping, DevicePlatform targetPlatform)
    {
        if (_windowThread is not null) return;
        _rustDeskFrames = rustDeskFrames;
        if (rustDeskFrames is not null && input is not null)
            _remoteInput = new DirectFlipStreamInput(input, () => _remoteSurface?.PresentedVideoSize ?? default,
                readMapping, targetPlatform);
        _windowThread = new Thread(() =>
        {
            try { WindowThreadMain(deviceName, targetFps, allowTearing, excludeFromCapture, diagnostics); }
            finally
            {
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
        var hwnd = NativeHwnd;
        if (hwnd != IntPtr.Zero)
        {
            if (!PostMessageW(hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero))
                Trace.TraceWarning("无法关闭独立显示窗口。");
        }
    }

    public void Dispose()
    {
        Close();
    }

    private void WindowThreadMain(
        string deviceName,
        int targetFps,
        bool allowTearing,
        bool excludeFromCapture,
        WindowsDiagnosticsManager diagnostics)
    {
        IntPtr hInstance = GetModuleHandleW(null);
        lock (_classLock)
        {
            if (!_classRegistered)
            {
                string icoPath = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
                IntPtr hIcon = System.IO.File.Exists(icoPath)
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
                    Trace.TraceError($"无法注册独立显示窗口（Win32 {Marshal.GetLastWin32Error()}）。");
            }
        }
        if (!_classRegistered)
        {
            FailureMessage = "无法注册独立低延迟窗口，请重新打开应用后重试。";
            return;
        }

        string baseTitle = _rustDeskFrames is null
            ? $"{deviceName} · 独立低延迟窗口 [O 性能信息 · F11 全屏 · Esc 退出]"
            : $"{deviceName} · 独立低延迟窗口 [F11 全屏 · 关闭窗口返回主控]";
        uint systemDpi = GetDpiForSystem();
        IntPtr hwnd = CreateWindowExW(
            0,
            ClassName,
            baseTitle,
            WS_OVERLAPPEDWINDOW,
            120, 80, ScaleWindowSize(DefaultWidth, systemDpi), ScaleWindowSize(DefaultHeight, systemDpi),
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);

        if (hwnd == IntPtr.Zero)
        {
            Trace.TraceError($"无法创建独立显示窗口（Win32 {Marshal.GetLastWin32Error()}）。");
            FailureMessage = "无法创建独立低延迟窗口，请重新打开应用后重试。";
            return;
        }

        Windows[hwnd] = this;
        Volatile.Write(ref _nativeHwnd, hwnd);
        uint windowDpi = GetDpiForWindow(hwnd);
        if (windowDpi != 0 && windowDpi != systemDpi &&
            !SetWindowPos(hwnd, IntPtr.Zero, 0, 0, ScaleWindowSize(DefaultWidth, windowDpi),
                ScaleWindowSize(DefaultHeight, windowDpi), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE))
            Trace.TraceWarning($"无法按显示器 DPI 调整独立显示窗口（Win32 {Marshal.GetLastWin32Error()}）。");
        UpdateWindowCursor(hwnd, windowDpi);

        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));

        if (excludeFromCapture)
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }

        GetClientRect(hwnd, out var clientRect);

        uint width = (uint)Math.Max(64, clientRect.Right - clientRect.Left);
        uint height = (uint)Math.Max(64, clientRect.Bottom - clientRect.Top);
        if (_rustDeskFrames is { } frames)
        {
            var surface = new D3D11VideoSurface();
            try
            {
                surface.InitializeForHwnd(hwnd, width, height, allowTearing, bindPrimaryOutput: false, videoSupport: true);
                if (!frames.AttachDirectFlipSurface(surface))
                    throw new InvalidOperationException("远端会话已断开。");
                _remoteSurface = surface;
            }
            catch (Exception ex)
            {
                surface.Dispose();
                FailureMessage = $"无法启动独立低延迟窗口：{ex.Message}";
            }
        }
        else
        {
            StartLocalPreview(hwnd, width, height, deviceName, targetFps, allowTearing, diagnostics);
        }
        if (_closeRequested || FailureMessage is not null) Close();
        else ShowWindow(hwnd, SW_SHOW);

        int messageResult;
        while ((messageResult = GetMessageW(out MSG msg, IntPtr.Zero, 0, 0)) > 0)
        {
            TranslateMessage(in msg);
            DispatchMessageW(in msg);
        }

        if (messageResult < 0)
        {
            Trace.TraceError("独立显示窗口无法读取窗口消息。");
            DestroyWindow(hwnd);
            StopSurface();
        }
        Windows.TryRemove(hwnd, out _);
        Volatile.Write(ref _nativeHwnd, IntPtr.Zero);
    }

    private void StartLocalPreview(IntPtr hwnd, uint width, uint height, string deviceName, int targetFps, bool allowTearing,
        WindowsDiagnosticsManager diagnostics)
    {
        _loopback = new LocalSurfacePreview();
        _loopback.TelemetryUpdated += t =>
        {
            string jank = StreamSessionWindow.ClassifyLoopbackJank(t);
            diagnostics.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
            if (NativeHwnd != IntPtr.Zero)
            {
                string title = _showDetailedTelemetryInTitle
                    ? $"{deviceName} · {t.RenderFps:F0} FPS (采集 {t.CaptureFps:F0}) · Ren {t.RenderMs:F2}ms / Cap {t.CaptureMs:F2}ms · Drop {t.DroppedFrames} · Cause={jank} · {t.PresentPath}"
                    : $"{deviceName} · {t.RenderFps:F0} FPS · {t.CaptureWidth}×{t.CaptureHeight} · {t.PresentPath} · {t.GpuName}  [O 窗口标题归因 · F11 全屏 · Esc 退出]";
                SetWindowTextW(NativeHwnd, title);
            }
        };

        try
        {
            _loopback.StartForHwnd(
                hwnd,
                width,
                height,
                targetFps,
                allowTearing);
        }
        catch (Exception ex)
        {
            FailureMessage = $"无法启动独立低延迟窗口：{ex.Message}";
        }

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
        if (GetCursorPos(out var point) && WindowFromPoint(point) == hwnd &&
            ScreenToClient(hwnd, ref point) && GetClientRect(hwnd, out var client) &&
            point.X >= client.Left && point.X < client.Right && point.Y >= client.Top && point.Y < client.Bottom)
            SetCursor(handle);
    }

    private IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_SIZE:
                RequestSurfaceResize(hWnd);
                return IntPtr.Zero;

            case WM_DPICHANGED:
                var suggested = Marshal.PtrToStructure<RECT>(lParam);
                if (!SetWindowPos(hWnd, IntPtr.Zero, suggested.Left, suggested.Top,
                        suggested.Right - suggested.Left, suggested.Bottom - suggested.Top, SWP_NOZORDER | SWP_NOACTIVATE))
                    Trace.TraceWarning($"无法应用独立显示窗口的新 DPI（Win32 {Marshal.GetLastWin32Error()}）。");
                RequestSurfaceResize(hWnd);
                UpdateWindowCursor(hWnd, (uint)(wParam.ToInt64() & 0xFFFF));
                return IntPtr.Zero;

            case WM_KEYDOWN:
            case WM_KEYUP:
            case WM_SYSKEYDOWN:
            case WM_SYSKEYUP:
                if (HandleKey(hWnd, msg, wParam, lParam)) return IntPtr.Zero;
                break;

            case WM_KILLFOCUS:
            case WM_RELEASE_REMOTE_INPUT:
                _remoteInput?.ReleaseAll(hWnd);
                break;

            case WM_CAPTURECHANGED:
                _remoteInput?.OnCaptureChanged(hWnd);
                break;

            case WM_SETCURSOR:
                if (_rustDeskFrames is not null && (lParam.ToInt64() & 0xFFFF) == HTCLIENT)
                {
                    SetCursor(_windowCursor);
                    return (IntPtr)1;
                }
                break;

            case WM_SET_REMOTE_CURSOR:
                UpdateWindowCursor(hWnd, GetDpiForWindow(hWnd));
                return IntPtr.Zero;

            case WM_CLOSE:
                _closeRequested = true;
                _remoteInput?.ReleaseAll(hWnd);
                if (!_stoppingSurface)
                {
                    _stoppingSurface = true;
                    // Present 可能等待窗口线程处理消息，退出时也要继续处理消息。
                    _ = Task.Run(() =>
                    {
                        try { StopSurface(); }
                        catch (Exception ex) { Trace.TraceError(ex.Message); }
                        if (!PostMessageW(hWnd, WM_SURFACE_STOPPED, IntPtr.Zero, IntPtr.Zero))
                            Trace.TraceError("独立显示窗口未收到退出通知。");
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

        if (!_closeRequested && _remoteInputEnabled && _remoteSurface is not null &&
            _remoteInput?.HandleMouse(hWnd, msg, wParam, lParam) == true)
            return DirectFlipStreamInput.IsXButtonMessage(msg) ? (IntPtr)1 : IntPtr.Zero;
        return DefWindowProcW(hWnd, msg, wParam, lParam);
    }

    private void StopSurface()
    {
        if (Interlocked.Exchange(ref _remoteSurface, null) is { } surface)
        {
            _rustDeskFrames?.DetachDirectFlipSurface(surface);
            surface.Dispose();
        }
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
        if ((local && key == VK_ESCAPE) ||
            (!local && Win32KeyboardHook.IsPauseKey(key) && Win32KeyboardHook.IsCtrlAltDown()))
        {
            if (firstDown) Close();
            return true;
        }
        if (local && key == VK_O)
        {
            if (firstDown) _showDetailedTelemetryInTitle = !_showDetailedTelemetryInTitle;
            return true;
        }
        if (!_closeRequested && _remoteInputEnabled && _remoteSurface is { } surface && _remoteInput is { } input)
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
                SetWindowPos(
                    hwnd,
                    IntPtr.Zero,
                    mi.rcMonitor.Left,
                    mi.rcMonitor.Top,
                    mi.rcMonitor.Right - mi.rcMonitor.Left,
                    mi.rcMonitor.Bottom - mi.rcMonitor.Top,
                    SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
                _isFullscreen = true;
            }
        }
        else
        {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (IntPtr)(WS_OVERLAPPEDWINDOW | WS_VISIBLE));
            SetWindowPos(
                hwnd,
                IntPtr.Zero,
                _windowedRect.Left,
                _windowedRect.Top,
                Math.Max(640, _windowedRect.Right - _windowedRect.Left),
                Math.Max(360, _windowedRect.Bottom - _windowedRect.Top),
                SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            _isFullscreen = false;
        }
    }
}
