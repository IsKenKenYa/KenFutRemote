// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 原生 Win32 系统托盘常驻、防休眠（SetThreadExecutionState）与 Session 0 系统服务管理。

using System.Diagnostics;
using System.Runtime.InteropServices;

namespace KenFutRemote.WinUI.Bridge;

internal sealed class WindowsSystemTray : IDisposable
{
    private const uint WmUser = 0x0400;
    private const uint WmTrayIcon = WmUser + 0x51;
    private const uint WmCommand = 0x0111;
    private const uint WmLButtonUp = 0x0202;
    private const uint WmLButtonDblClk = 0x0203;
    private const uint WmRButtonUp = 0x0205;

    private const uint NimAdd = 0x00000000;
    private const uint NimDelete = 0x00000002;
    private const uint NifMessage = 0x00000001;
    private const uint NifIcon = 0x00000002;
    private const uint NifTip = 0x00000004;

    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x00000010;
    private const uint LrDefaultSize = 0x00000040;

    private const uint MfString = 0x00000000;
    private const uint MfSeparator = 0x00000800;
    private const uint TpmRightButton = 0x0002;
    private const uint TpmReturnCmd = 0x0100;

    private const uint EsContinuous = 0x80000000;
    private const uint EsSystemRequired = 0x00000001;

    private const uint CmdShowWindow = 1001;
    private const uint CmdInstallService = 1002;
    private const uint CmdExitUiOnly = 1003;
    private const uint CmdExitAndStopService = 1004;

    private readonly Action _onShow;
    private readonly Action _onExit;
    private readonly WndProcDelegate _wndProc;
    private IntPtr _hwnd;
    private IntPtr _hIcon;
    private bool _iconAdded;
    private bool _disposed;

    internal bool IsIconAdded => _iconAdded;

    internal WindowsSystemTray(Action onShow, Action onExit)
    {
        _onShow = onShow;
        _onExit = onExit;
        _wndProc = WindowProc;
        SetThreadExecutionState(EsContinuous | EsSystemRequired);
        InitializeHiddenWindowAndIcon();
    }

    internal static bool IsServiceBinaryPresent() =>
        File.Exists(Path.Combine(AppContext.BaseDirectory, "kfr-service.exe"));

    internal static bool LaunchServiceAction(string argument)
    {
        string serviceExe = Path.Combine(AppContext.BaseDirectory, "kfr-service.exe");
        if (!File.Exists(serviceExe)) return false;
        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = serviceExe,
                Arguments = argument,
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            });
            return true;
        }
        catch (Exception ex)
        {
            Trace.WriteLine($"[KFR] LaunchServiceAction({argument}) failed: {ex.Message}");
            return false;
        }
    }

    private void InitializeHiddenWindowAndIcon()
    {
        string className = $"KfrTrayHost_{Environment.ProcessId}";
        var wc = new WndClassEx
        {
            cbSize = (uint)Marshal.SizeOf<WndClassEx>(),
            lpfnWndProc = _wndProc,
            hInstance = GetModuleHandle(null),
            lpszClassName = className,
        };
        RegisterClassEx(ref wc);
        _hwnd = CreateWindowEx(0, className, "KenFutRemoteTray", 0, 0, 0, 0, 0, IntPtr.Zero, IntPtr.Zero, wc.hInstance, IntPtr.Zero);
        if (_hwnd == IntPtr.Zero) return;

        string iconPath = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
        if (File.Exists(iconPath))
        {
            _hIcon = LoadImage(IntPtr.Zero, iconPath, ImageIcon, 16, 16, LrLoadFromFile | LrDefaultSize);
        }

        var nid = CreateNotifyIconData();
        _iconAdded = Shell_NotifyIcon(NimAdd, ref nid);
    }

    private NotifyIconData CreateNotifyIconData() => new()
    {
        cbSize = (uint)Marshal.SizeOf<NotifyIconData>(),
        hWnd = _hwnd,
        uID = 1,
        uFlags = NifMessage | NifTip | (_hIcon != IntPtr.Zero ? NifIcon : 0),
        uCallbackMessage = WmTrayIcon,
        hIcon = _hIcon,
        szTip = "KenFutRemote · 后台在线待命",
    };

    private IntPtr WindowProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
    {
        if (msg == WmTrayIcon)
        {
            uint mouseMsg = (uint)lParam.ToInt64() & 0xFFFF;
            if (mouseMsg is WmLButtonUp or WmLButtonDblClk)
            {
                _onShow();
                return IntPtr.Zero;
            }
            if (mouseMsg == WmRButtonUp)
            {
                ShowContextMenu();
                return IntPtr.Zero;
            }
        }
        else if (msg == WmCommand)
        {
            HandleMenuCommand((uint)wParam.ToInt64() & 0xFFFF);
            return IntPtr.Zero;
        }
        return DefWindowProc(hWnd, msg, wParam, lParam);
    }

    private void ShowContextMenu()
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return;
        try
        {
            AppendMenu(menu, MfString, (UIntPtr)CmdShowWindow, "打开 KenFutRemote");
            if (IsServiceBinaryPresent())
            {
                AppendMenu(menu, MfString, (UIntPtr)CmdInstallService, "安装系统服务（支持锁屏/UAC 控制）");
            }
            AppendMenu(menu, MfSeparator, UIntPtr.Zero, null);
            if (IsServiceBinaryPresent())
            {
                AppendMenu(menu, MfString, (UIntPtr)CmdExitUiOnly, "仅关闭托盘界面（保留后台服务）");
                AppendMenu(menu, MfString, (UIntPtr)CmdExitAndStopService, "彻底退出（并停止后台服务）");
            }
            else
            {
                AppendMenu(menu, MfString, (UIntPtr)CmdExitUiOnly, "退出 KenFutRemote");
            }

            GetCursorPos(out var pt);
            SetForegroundWindow(_hwnd);
            uint selected = TrackPopupMenuEx(menu, TpmRightButton | TpmReturnCmd, pt.X, pt.Y, _hwnd, IntPtr.Zero);
            if (selected != 0) HandleMenuCommand(selected);
        }
        finally
        {
            DestroyMenu(menu);
        }
    }

    private void HandleMenuCommand(uint cmd)
    {
        switch (cmd)
        {
            case CmdShowWindow:
                _onShow();
                break;
            case CmdInstallService:
                LaunchServiceAction("--install-service");
                break;
            case CmdExitUiOnly:
                _onExit();
                break;
            case CmdExitAndStopService:
                StopBackgroundService();
                _onExit();
                break;
        }
    }

    private static void StopBackgroundService()
    {
        try
        {
            var proc = Process.Start(new ProcessStartInfo
            {
                FileName = "sc.exe",
                Arguments = "stop KenFutRemote",
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            });
            proc?.WaitForExit(3000);
        }
        catch (Exception ex)
        {
            Trace.WriteLine($"[KFR] StopBackgroundService failed: {ex.Message}");
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        SetThreadExecutionState(EsContinuous);
        if (_iconAdded && _hwnd != IntPtr.Zero)
        {
            var nid = CreateNotifyIconData();
            Shell_NotifyIcon(NimDelete, ref nid);
            _iconAdded = false;
        }
        if (_hIcon != IntPtr.Zero)
        {
            DestroyIcon(_hIcon);
            _hIcon = IntPtr.Zero;
        }
        if (_hwnd != IntPtr.Zero)
        {
            DestroyWindow(_hwnd);
            _hwnd = IntPtr.Zero;
        }
    }

    private delegate IntPtr WndProcDelegate(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WndClassEx
    {
        public uint cbSize;
        public uint style;
        public WndProcDelegate lpfnWndProc;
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

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct NotifyIconData
    {
        public uint cbSize;
        public IntPtr hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public IntPtr hIcon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
        public string szTip;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct PointStruct
    {
        public int X;
        public int Y;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandle(string? lpModuleName);

    [DllImport("kernel32.dll")]
    private static extern uint SetThreadExecutionState(uint esFlags);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern ushort RegisterClassEx(ref WndClassEx lpwcx);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr CreateWindowEx(
        uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
        int x, int y, int nWidth, int nHeight,
        IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

    [DllImport("user32.dll")]
    private static extern bool DestroyWindow(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr DefWindowProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr LoadImage(IntPtr hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [DllImport("user32.dll")]
    private static extern bool DestroyIcon(IntPtr hIcon);

    [DllImport("user32.dll")]
    private static extern IntPtr CreatePopupMenu();

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern bool AppendMenu(IntPtr hMenu, uint uFlags, UIntPtr uIDNewItem, string? lpNewItem);

    [DllImport("user32.dll")]
    private static extern bool DestroyMenu(IntPtr hMenu);

    [DllImport("user32.dll")]
    private static extern bool GetCursorPos(out PointStruct lpPoint);

    [DllImport("user32.dll")]
    private static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    private static extern uint TrackPopupMenuEx(IntPtr hMenu, uint uFlags, int x, int y, IntPtr hWnd, IntPtr lptpm);

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    private static extern bool Shell_NotifyIcon(uint dwMessage, ref NotifyIconData lpData);
}
