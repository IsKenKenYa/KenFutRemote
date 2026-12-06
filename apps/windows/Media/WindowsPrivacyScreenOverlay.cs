// SPDX-License-Identifier: AGPL-3.0-only
// In-process Windows desktop privacy screen overlay (`WDA_EXCLUDEFROMCAPTURE`) running on its own
// dedicated Win32 UI thread so desktop-hosted sessions never depend on an external `kfrd` pipe.

using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Media;

public sealed class WindowsPrivacyScreenOverlay : IDisposable
{
    private const uint WS_POPUP = 0x8000_0000;
    private const uint WS_EX_TOPMOST = 0x0000_0008;
    private const uint WS_EX_TOOLWINDOW = 0x0000_0080;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x0000_0011;
    private const int SM_XVIRTUALSCREEN = 76;
    private const int SM_YVIRTUALSCREEN = 77;
    private const int SM_CXVIRTUALSCREEN = 78;
    private const int SM_CYVIRTUALSCREEN = 79;
    private const int SW_SHOW = 5;
    private const int SW_HIDE = 0;
    private const int BLACK_BRUSH = 4;
    private const uint WM_QUIT = 0x0012;
    private const uint WM_PAINT = 0x000F;
    private const uint WM_ERASEBKGND = 0x0014;
    private const uint WM_APP_TOGGLE = 0x8003;
    private const string WindowClassName = "KfrPrivacyShieldWnd";

    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    private readonly object _lock = new();
    private readonly WndProcDelegate _wndProc;
    private Thread? _thread;
    private uint _threadId;
    private bool _desiredEnabled;
    private bool _desiredBlockInput;
    private bool _inputBlocked;
    private bool _disposed;

    public string? LastError { get; private set; }

    public WindowsPrivacyScreenOverlay()
    {
        _wndProc = ShieldWndProc;
    }

    public bool IsEnabled
    {
        get { lock (_lock) return _desiredEnabled; }
    }

    /// 立即切换进程内防窥隐私屏（仅对物理屏幕绘制纯黑遮罩，DXGI 采集与远端画面不受影响；
    /// 默认不调用全局 BlockInput 以免阻断媒体回调线程的远端键鼠 SendInput 注入）。
    public void SetEnabled(bool enabled, bool blockLocalInput = false)
    {
        if (_disposed) return;
        uint tid;
        lock (_lock)
        {
            _desiredEnabled = enabled;
            _desiredBlockInput = enabled && blockLocalInput;
            if (enabled && _thread is null)
            {
                _thread = new Thread(RunOverlayLoop)
                {
                    IsBackground = true,
                    Name = "kfr-win-privacy-overlay",
                };
                _thread.Start();
            }
            tid = _threadId;
        }
        if (tid != 0)
        {
            PostThreadMessageW(
                tid,
                WM_APP_TOGGLE,
                enabled ? (IntPtr)1 : IntPtr.Zero,
                blockLocalInput ? (IntPtr)1 : IntPtr.Zero);
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        uint tid;
        Thread? thread;
        lock (_lock)
        {
            _desiredEnabled = false;
            _desiredBlockInput = false;
            tid = _threadId;
            thread = _thread;
        }
        if (tid != 0) PostThreadMessageW(tid, WM_QUIT, IntPtr.Zero, IntPtr.Zero);
        thread?.Join(TimeSpan.FromSeconds(1));
    }

    private void RunOverlayLoop()
    {
        PeekMessageW(out _, IntPtr.Zero, 0, 0, 0);
        bool initial;
        bool initialBlock;
        lock (_lock)
        {
            if (_disposed)
            {
                _thread = null;
                return;
            }
            _threadId = GetCurrentThreadId();
            initial = _desiredEnabled;
            initialBlock = _desiredBlockInput;
        }

        IntPtr hInstance = GetModuleHandleW(null);
        IntPtr blackBrush = GetStockObject(BLACK_BRUSH);
        var wc = new WNDCLASSEXW
        {
            cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
            lpfnWndProc = Marshal.GetFunctionPointerForDelegate(_wndProc),
            hInstance = hInstance,
            hbrBackground = blackBrush,
            lpszClassName = WindowClassName,
        };
        RegisterClassExW(ref wc);

        int x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        int y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        int w = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
        int h = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));

        IntPtr hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            WindowClassName,
            "KenFutRemote Privacy Shield",
            WS_POPUP,
            x, y, w, h,
            IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);
        if (hwnd == IntPtr.Zero)
        {
            ResetOnFatalError($"CreateWindowExW failed (err={Marshal.GetLastWin32Error()})");
            return;
        }

        // 关键：必须确认 WDA_EXCLUDEFROMCAPTURE 生效；若系统不支持或失败，立即销毁窗口，绝不留黑屏挡住远控采集。
        if (!SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE))
        {
            int err = Marshal.GetLastWin32Error();
            DestroyWindow(hwnd);
            ResetOnFatalError($"SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed (err={err})");
            return;
        }

        LastError = null;
        ApplyState(hwnd, initial, initialBlock);

        try
        {
            while (GetMessageW(out MSG msg, IntPtr.Zero, 0, 0) > 0)
            {
                if (msg.hwnd == IntPtr.Zero && msg.message == WM_APP_TOGGLE)
                {
                    ApplyState(hwnd, msg.wParam != IntPtr.Zero, msg.lParam != IntPtr.Zero);
                    continue;
                }
                TranslateMessage(ref msg);
                DispatchMessageW(ref msg);
            }
        }
        finally
        {
            ApplyState(hwnd, false, false);
            DestroyWindow(hwnd);
            lock (_lock)
            {
                _threadId = 0;
                _thread = null;
            }
        }
    }

    private void ResetOnFatalError(string message)
    {
        LastError = message;
        lock (_lock)
        {
            _desiredEnabled = false;
            _desiredBlockInput = false;
            _threadId = 0;
            _thread = null;
        }
    }

    private void ApplyState(IntPtr hwnd, bool enabled, bool blockLocalInput)
    {
        if (enabled)
        {
            int x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            int y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            int w = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
            int h = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));
            SetWindowPos(hwnd, (IntPtr)(-1), x, y, w, h, 0x0040);
            ShowWindow(hwnd, SW_SHOW);
            InvalidateRect(hwnd, IntPtr.Zero, true);
            UpdateWindow(hwnd);
            if (blockLocalInput && !_inputBlocked)
            {
                _inputBlocked = BlockInput(true);
            }
            else if (!blockLocalInput && _inputBlocked)
            {
                BlockInput(false);
                _inputBlocked = false;
            }
        }
        else
        {
            if (_inputBlocked)
            {
                BlockInput(false);
                _inputBlocked = false;
            }
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    private static IntPtr ShieldWndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        if (msg == WM_ERASEBKGND)
        {
            if (GetClientRect(hWnd, out RECT rc))
            {
                FillRect(wParam, ref rc, GetStockObject(BLACK_BRUSH));
                return (IntPtr)1;
            }
        }
        else if (msg == WM_PAINT)
        {
            IntPtr hdc = BeginPaint(hWnd, out PAINTSTRUCT ps);
            if (hdc != IntPtr.Zero)
            {
                FillRect(hdc, ref ps.rcPaint, GetStockObject(BLACK_BRUSH));
                EndPaint(hWnd, ref ps);
            }
            return IntPtr.Zero;
        }
        return DefWindowProcW(hWnd, msg, wParam, lParam);
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RECT
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PAINTSTRUCT
    {
        public IntPtr hdc;
        public int fErase;
        public RECT rcPaint;
        public int fRestore;
        public int fIncUpdate;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 32)]
        public byte[]? rgbReserved;
    }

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

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(ref WNDCLASSEXW lpwcx);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight,
        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] private static extern bool InvalidateRect(IntPtr hWnd, IntPtr lpRect, bool bErase);
    [DllImport("user32.dll")] private static extern bool UpdateWindow(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool GetClientRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] private static extern IntPtr BeginPaint(IntPtr hWnd, out PAINTSTRUCT lpPaint);
    [DllImport("user32.dll")] private static extern bool EndPaint(IntPtr hWnd, ref PAINTSTRUCT lpPaint);
    [DllImport("user32.dll")] private static extern int FillRect(IntPtr hDC, ref RECT lprc, IntPtr hbr);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll", SetLastError = true)] private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);
    [DllImport("user32.dll")] private static extern bool BlockInput(bool fBlockIt);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int nIndex);
    [DllImport("user32.dll")] private static extern bool PostThreadMessageW(uint idThread, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);
    [DllImport("user32.dll")] private static extern bool PeekMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax, uint wRemoveMsg);
    [DllImport("user32.dll")] private static extern bool TranslateMessage(ref MSG lpMsg);
    [DllImport("user32.dll")] private static extern IntPtr DispatchMessageW(ref MSG lpMsg);
    [DllImport("gdi32.dll")] private static extern IntPtr GetStockObject(int fnObject);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] private static extern IntPtr GetModuleHandleW(string? lpModuleName);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
}
