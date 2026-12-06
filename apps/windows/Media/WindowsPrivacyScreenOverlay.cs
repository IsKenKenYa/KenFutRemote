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
    private const uint WM_QUIT = 0x0012;
    private const uint WM_APP_TOGGLE = 0x8003;

    private readonly object _lock = new();
    private Thread? _thread;
    private uint _threadId;
    private bool _desiredEnabled;
    private bool _disposed;

    public bool IsEnabled
    {
        get { lock (_lock) return _desiredEnabled; }
    }

    /// 立即切换进程内防窥隐私屏（仅对物理屏幕变黑，DXGI 采集与远端画面不受影响）。
    public void SetEnabled(bool enabled)
    {
        if (_disposed) return;
        uint tid;
        lock (_lock)
        {
            _desiredEnabled = enabled;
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
            PostThreadMessageW(tid, WM_APP_TOGGLE, enabled ? (IntPtr)1 : IntPtr.Zero, IntPtr.Zero);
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
        lock (_lock)
        {
            _threadId = GetCurrentThreadId();
            initial = _desiredEnabled;
        }

        int x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        int y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        int w = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
        int h = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));

        IntPtr hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            "STATIC",
            "KenFutRemote Privacy Shield",
            WS_POPUP,
            x, y, w, h,
            IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
        if (hwnd == IntPtr.Zero) return;

        // 关键：从 DXGI/Desktop Duplication 中剔除该黑色遮罩窗，确保远端依然看到正常桌面。
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        ApplyState(hwnd, initial);

        try
        {
            while (GetMessageW(out MSG msg, IntPtr.Zero, 0, 0) > 0)
            {
                if (msg.hwnd == IntPtr.Zero && msg.message == WM_APP_TOGGLE)
                {
                    ApplyState(hwnd, msg.wParam != IntPtr.Zero);
                    continue;
                }
                TranslateMessage(ref msg);
                DispatchMessageW(ref msg);
            }
        }
        finally
        {
            ApplyState(hwnd, false);
            DestroyWindow(hwnd);
        }
    }

    private static void ApplyState(IntPtr hwnd, bool enabled)
    {
        if (enabled)
        {
            int x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            int y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            int w = Math.Max(1, GetSystemMetrics(SM_CXVIRTUALSCREEN));
            int h = Math.Max(1, GetSystemMetrics(SM_CYVIRTUALSCREEN));
            SetWindowPos(hwnd, (IntPtr)(-1), x, y, w, h, 0x0040);
            ShowWindow(hwnd, SW_SHOW);
        }
        else
        {
            ShowWindow(hwnd, SW_HIDE);
        }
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

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateWindowExW(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight,
        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr hWnd);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int nIndex);
    [DllImport("user32.dll")] private static extern bool PostThreadMessageW(uint idThread, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);
    [DllImport("user32.dll")] private static extern bool PeekMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax, uint wRemoveMsg);
    [DllImport("user32.dll")] private static extern bool TranslateMessage(ref MSG lpMsg);
    [DllImport("user32.dll")] private static extern IntPtr DispatchMessageW(ref MSG lpMsg);
    [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
}
