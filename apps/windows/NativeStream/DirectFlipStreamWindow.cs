// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// Launches an independent pure Win32 HWND outside WinUI 3 XAML composition so the
// native D3D11 FLIP_DISCARD renderer preserves DirectFlip / Independent Flip.

using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Media;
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
    private const uint WM_REMOTE_SURFACE_DETACHED = 0x8001;
    private const uint WM_DESTROY = 0x0002;
    private const uint WM_KEYDOWN = 0x0100;
    private const int VK_ESCAPE = 0x1B;
    private const int VK_F11 = 0x7A;
    private const int VK_O = 0x4F;
    private const int GWL_STYLE = -16;
    private const uint SWP_FRAMECHANGED = 0x0020;
    private const uint SWP_NOOWNERZORDER = 0x0200;
    private const uint MONITOR_DEFAULTTONEAREST = 2;
    private const uint WDA_NONE = 0x0;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;
    private const uint IMAGE_ICON = 1;
    private const uint LR_LOADFROMFILE = 0x0010;
    private const uint LR_DEFAULTSIZE = 0x0040;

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
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT
    {
        public int Left, Top, Right, Bottom;
    }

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

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadImageW(IntPtr hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("user32.dll")]
    private static extern IntPtr SetWindowLongPtrW(IntPtr hWnd, int nIndex, IntPtr dwNewLong);

    [DllImport("user32.dll")]
    private static extern IntPtr GetWindowLongPtrW(IntPtr hWnd, int nIndex);

    [DllImport("user32.dll")]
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
    private WindowsRemoteMediaClient? _remoteClient;
    private RustDeskStreamFrames? _rustDeskFrames;
    private D3D11VideoSurface? _remoteSurface;
    private bool _detachingRemoteSurface;
    private volatile bool _closeRequested;
    private bool _isFullscreen;
    private bool _showDetailedTelemetryInTitle;
    private RECT _windowedRect;

    public IntPtr NativeHwnd { get; private set; } = IntPtr.Zero;
    public bool IsOpen => NativeHwnd != IntPtr.Zero;

    public event Action? Closed;

    public void Launch(
        string deviceName,
        int targetFps,
        bool allowTearing,
        bool excludeFromCapture = true,
        RustCoreControllerClient? rustCore = null,
        WindowsDiagnosticsManager? diagnostics = null,
        WindowsRemoteMediaClient? remoteClient = null)
        => Launch(deviceName, targetFps, allowTearing, excludeFromCapture, rustCore, diagnostics, remoteClient, null);

    internal void Launch(
        string deviceName, int targetFps, bool allowTearing, bool excludeFromCapture,
        RustCoreControllerClient? rustCore, WindowsDiagnosticsManager? diagnostics,
        WindowsRemoteMediaClient? remoteClient, RustDeskStreamFrames? rustDeskFrames)
    {
        if (_windowThread is not null) return;
        _remoteClient = remoteClient;
        _rustDeskFrames = rustDeskFrames;

        _windowThread = new Thread(() => WindowThreadMain(deviceName, targetFps, allowTearing, excludeFromCapture, rustCore, diagnostics))
        {
            IsBackground = true,
            Name = "KenFutRemote.DirectFlipHwnd",
        };
        _windowThread.SetApartmentState(ApartmentState.STA);
        _windowThread.Start();
    }

    public void UpdateTargetFps(int targetFps)
    {
        _loopback?.UpdateTargetFps(targetFps);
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
        RustCoreControllerClient? rustCore,
        WindowsDiagnosticsManager? diagnostics)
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
            Closed?.Invoke();
            return;
        }

        string baseTitle = $"KenFutRemote DirectFlip — {deviceName}  [O 窗口标题归因 · F11 全屏 · Esc 退出]";
        IntPtr hwnd = CreateWindowExW(
            0,
            ClassName,
            baseTitle,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            120, 80, 1280, 760,
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);

        if (hwnd == IntPtr.Zero)
        {
            Trace.TraceError($"无法创建独立显示窗口（Win32 {Marshal.GetLastWin32Error()}）。");
            Closed?.Invoke();
            return;
        }

        NativeHwnd = hwnd;
        Windows[hwnd] = this;

        int dark = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));

        if (excludeFromCapture)
        {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        }

        ShowWindow(hwnd, SW_SHOW);
        GetClientRect(hwnd, out var clientRect);

        uint width = (uint)Math.Max(64, clientRect.Right - clientRect.Left);
        uint height = (uint)Math.Max(64, clientRect.Bottom - clientRect.Top);
        if (_remoteClient is not null || _rustDeskFrames is not null)
        {
            var surface = new D3D11VideoSurface();
            try
            {
                surface.InitializeForHwnd(hwnd, width, height, allowTearing, bindPrimaryOutput: false, videoSupport: true);
                bool linked = _rustDeskFrames is { } frames
                    ? frames.AttachDirectFlipSurface(surface)
                    : _remoteClient?.AttachDirectFlipSurface(surface) == true;
                if (!linked)
                    throw new InvalidOperationException("远端会话已断开。");
                _remoteSurface = surface;
                SetWindowTextW(hwnd, $"{deviceName} · 观看窗口 [F11 全屏 · Esc 返回控制]");
            }
            catch (Exception ex)
            {
                surface.Dispose();
                SetWindowTextW(hwnd, $"DirectFlip 初始化失败：{ex.Message}");
            }
        }
        else
        {
            StartLocalPreview(hwnd, width, height, deviceName, targetFps, allowTearing, rustCore, diagnostics);
        }
        if (_closeRequested) Close();

        while (GetMessageW(out MSG msg, IntPtr.Zero, 0, 0) > 0)
        {
            TranslateMessage(in msg);
            DispatchMessageW(in msg);
        }

        if (_remoteSurface is { } attached)
        {
            _remoteClient?.DetachDirectFlipSurface(attached);
            _rustDeskFrames?.DetachDirectFlipSurface(attached);
            attached.Dispose();
            _remoteSurface = null;
        }
        _loopback?.Dispose();
        _loopback = null;
        Windows.TryRemove(hwnd, out _);
        NativeHwnd = IntPtr.Zero;
        Closed?.Invoke();
    }

    private void StartLocalPreview(IntPtr hwnd, uint width, uint height, string deviceName, int targetFps, bool allowTearing,
        RustCoreControllerClient? rustCore, WindowsDiagnosticsManager? diagnostics)
    {
        _loopback = new LocalSurfacePreview();
        _loopback.TelemetryUpdated += t =>
        {
            string jank = StreamSessionWindow.ClassifyLoopbackJank(rustCore, t);
            diagnostics?.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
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
            SetWindowTextW(hwnd, $"DirectFlip 初始化失败: {ex.Message}");
        }

    }

    private static IntPtr DispatchWindowMessage(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam) =>
        Windows.TryGetValue(hwnd, out var window) ? window.WndProc(hwnd, msg, wParam, lParam) : DefWindowProcW(hwnd, msg, wParam, lParam);

    private IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        switch (msg)
        {
            case WM_SIZE:
                if (GetClientRect(hWnd, out var rc))
                {
                    uint w = (uint)Math.Max(0, rc.Right - rc.Left);
                    uint h = (uint)Math.Max(0, rc.Bottom - rc.Top);
                    if (w > 0 && h > 0)
                    {
                        _remoteSurface?.RequestResize(w, h);
                        _loopback?.RequestResize(w, h);
                    }
                }
                return IntPtr.Zero;

            case WM_KEYDOWN:
                int vk = (int)wParam;
                if (vk == VK_ESCAPE)
                {
                    PostMessageW(hWnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero);
                    return IntPtr.Zero;
                }
                if (vk == VK_F11)
                {
                    ToggleBorderlessFullscreen(hWnd);
                    return IntPtr.Zero;
                }
                if (vk == VK_O)
                {
                    _showDetailedTelemetryInTitle = !_showDetailedTelemetryInTitle;
                    return IntPtr.Zero;
                }
                break;

            case WM_CLOSE:
                if (_remoteSurface is { } surface)
                {
                    if (_detachingRemoteSurface) return IntPtr.Zero;
                    _detachingRemoteSurface = true;
                    // Present 可能等待窗口线程处理消息，退出时也要继续处理消息。
                    _ = Task.Run(() =>
                    {
                        _remoteClient?.DetachDirectFlipSurface(surface);
                        _rustDeskFrames?.DetachDirectFlipSurface(surface);
                        if (!PostMessageW(hWnd, WM_REMOTE_SURFACE_DETACHED, IntPtr.Zero, IntPtr.Zero))
                            Trace.TraceError("独立显示窗口未收到退出通知。");
                    });
                    return IntPtr.Zero;
                }
                DestroyWindow(hWnd);
                return IntPtr.Zero;

            case WM_REMOTE_SURFACE_DETACHED:
                DestroyWindow(hWnd);
                return IntPtr.Zero;

            case WM_DESTROY:
                PostQuitMessage(0);
                return IntPtr.Zero;
        }

        return DefWindowProcW(hWnd, msg, wParam, lParam);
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
