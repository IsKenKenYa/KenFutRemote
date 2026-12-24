// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 原生 Win32 系统托盘常驻与 Session 0 系统服务管理。

using System.ComponentModel;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace KenFutRemote.WinUI.Bridge;

internal sealed record TrayQuickConnectDevice(string DeviceId, string DisplayName);

internal sealed class WindowsSystemTray : IDisposable
{
    private const uint WmUser = 0x0400;
    private const uint WmTrayIcon = WmUser + 0x51;
    private const uint WmCommand = 0x0111;
    private const uint WmPowerBroadcast = 0x0218;
    private const uint PbtApmPowerStatusChange = 0x000A;
    private const uint PbtApmResumeAutomatic = 0x0012;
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
    private const uint MfGrayed = 0x00000001;
    private const uint MfSeparator = 0x00000800;
    private const uint TpmRightButton = 0x0002;
    private const uint TpmReturnCmd = 0x0100;

    private const uint CmdShowWindow = 1001;
    private const uint CmdInstallService = 1002;
    private const uint CmdExitUiOnly = 1003;
    private const uint CmdExitAndStopService = 1004;
    private const uint CmdStartService = 1005;
    private const uint CmdQuickConnectBase = 2000;
    private const int MaxQuickConnectDevices = 6;
    private const string ServiceName = "KenFutRemote";
    private const int ErrorServiceDoesNotExist = 1060;
    private const int ErrorCancelled = 1223;
    private static readonly TimeSpan ServiceTimeout = TimeSpan.FromSeconds(15);
    private static readonly TimeSpan ServicePollInterval = TimeSpan.FromMilliseconds(250);
    private static readonly SemaphoreSlim ServiceActionGate = new(1, 1);

    private readonly DispatcherQueue _dispatcher = DispatcherQueue.GetForCurrentThread();
    private readonly Action _onShow;
    private readonly Action _onExit;
    private readonly Action _onPowerChanged;
    private readonly Func<IReadOnlyList<TrayQuickConnectDevice>>? _getQuickConnectDevices;
    private readonly Action<string>? _onQuickConnect;
    private readonly WndProcDelegate _wndProc;
    private TrayQuickConnectDevice[] _menuQuickDevices = [];
    private IntPtr _hwnd;
    private IntPtr _hIcon;
    private bool _iconAdded;
    private bool _disposed;
    private bool _queryingMenu;
    private bool _serviceActionPending;

    internal bool IsIconAdded => _iconAdded;

    internal WindowsSystemTray(
        Action onShow,
        Action onExit,
        Action onPowerChanged,
        Func<IReadOnlyList<TrayQuickConnectDevice>>? getQuickConnectDevices = null,
        Action<string>? onQuickConnect = null)
    {
        _onShow = onShow;
        _onExit = onExit;
        _onPowerChanged = onPowerChanged;
        _getQuickConnectDevices = getQuickConnectDevices;
        _onQuickConnect = onQuickConnect;
        _wndProc = WindowProc;
        InitializeHiddenWindowAndIcon();
    }

    internal static bool IsServiceBinaryPresent() =>
        File.Exists(Path.Combine(AppContext.BaseDirectory, "kfr-service.exe"));

    internal static KfrRdServiceStatus QueryScmServiceStatus()
    {
        const uint scManagerConnect = 0x0001;
        const uint serviceQueryStatus = 0x0004;
        IntPtr manager = OpenSCManagerW(null, null, scManagerConnect);
        if (manager == IntPtr.Zero) return new(false, false, "unknown", "windows_scm");
        try
        {
            IntPtr service = OpenServiceW(manager, ServiceName, serviceQueryStatus);
            if (service == IntPtr.Zero)
            {
                string state = Marshal.GetLastWin32Error() == ErrorServiceDoesNotExist ? "not_installed" : "unknown";
                return new(false, false, state, "windows_scm");
            }
            try
            {
                string state = QueryServiceStatus(service, out var status) ? status.CurrentState switch
                {
                    1 => "stopped",
                    2 => "starting",
                    3 => "stopping",
                    4 => "running",
                    _ => "unknown",
                } : "unknown";
                return new(true, state == "running", state, "windows_scm");
            }
            finally { CloseScmHandle(service); }
        }
        finally { CloseScmHandle(manager); }
    }

    private static void CloseScmHandle(IntPtr handle)
    {
        if (!CloseServiceHandle(handle))
            Trace.TraceWarning($"无法释放系统服务句柄（Win32 {Marshal.GetLastWin32Error()}）。");
    }

    internal static Task RunServiceActionAsync(string action) => Task.Run(async () =>
    {
        bool installing = action == "install";
        string expectedState = action switch
        {
            "install" or "start" => "running",
            "stop" => "stopped",
            _ => throw new ArgumentOutOfRangeException(nameof(action)),
        };
        string executable = installing
            ? Path.Combine(AppContext.BaseDirectory, "kfr-service.exe")
            : Path.Combine(Environment.SystemDirectory, "sc.exe");
        if (!ServiceActionGate.Wait(0))
            throw new InvalidOperationException("正在执行系统服务操作，请等待完成后重试。");
        try
        {
            if (installing && QueryScmServiceStatus().State != "not_installed")
                throw new InvalidOperationException("无法确认系统服务尚未安装，请刷新状态后重试。");
            using var process = Process.Start(new ProcessStartInfo
            {
                FileName = executable,
                Arguments = installing ? "--install-service" : $"{action} {ServiceName}",
                UseShellExecute = true,
                Verb = "runas",
                WindowStyle = ProcessWindowStyle.Hidden,
            }) ?? throw new InvalidOperationException("无法启动系统服务操作，请重试。");
            using var timeout = new CancellationTokenSource(ServiceTimeout);
            await process.WaitForExitAsync(timeout.Token).ConfigureAwait(false);
            if (process.ExitCode != 0)
                throw new InvalidOperationException($"系统服务操作失败（退出码 {process.ExitCode}），请检查服务状态后重试。");
            while (true)
            {
                var status = QueryScmServiceStatus();
                if (status.State == expectedState) return;
                if (status.State is "unknown" or "not_installed")
                    throw new InvalidOperationException("无法确认系统服务状态，请在 Windows 服务中查看。");
                await Task.Delay(ServicePollInterval, timeout.Token).ConfigureAwait(false);
            }
        }
        catch (Win32Exception ex) when (ex.NativeErrorCode == ErrorCancelled)
        {
            throw new InvalidOperationException("已取消管理员授权。", ex);
        }
        catch (OperationCanceledException ex)
        {
            throw new InvalidOperationException("等待系统服务状态变更超时，请检查服务状态后重试。", ex);
        }
        finally { ServiceActionGate.Release(); }
    });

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
        szInfo = "",
        szInfoTitle = "",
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
                QueueContextMenu();
                return IntPtr.Zero;
            }
        }
        else if (msg == WmCommand)
        {
            HandleMenuCommand((uint)wParam.ToInt64() & 0xFFFF);
            return IntPtr.Zero;
        }
        else if (msg == WmPowerBroadcast && !_disposed &&
                 wParam.ToInt64() is PbtApmPowerStatusChange or PbtApmResumeAutomatic)
        {
            _onPowerChanged();
            return new IntPtr(1);
        }
        return DefWindowProc(hWnd, msg, wParam, lParam);
    }

    private async void QueueContextMenu()
    {
        if (_queryingMenu || !GetCursorPos(out var point)) return;
        _queryingMenu = true;
        var (status, installerPresent) = await Task.Run(() => (QueryScmServiceStatus(), IsServiceBinaryPresent()))
            .ConfigureAwait(false);
        _dispatcher.TryEnqueue(() =>
        {
            try { if (!_disposed) ShowContextMenu(status, installerPresent, point); }
            finally { _queryingMenu = false; }
        });
    }

    private void ShowContextMenu(KfrRdServiceStatus status, bool installerPresent, PointStruct point)
    {
        IntPtr menu = CreatePopupMenu();
        if (menu == IntPtr.Zero) return;
        try
        {
            _menuQuickDevices = (_getQuickConnectDevices?.Invoke() ?? [])
                .Take(MaxQuickConnectDevices)
                .ToArray();
            if (_menuQuickDevices.Length > 0)
            {
                for (int i = 0; i < _menuQuickDevices.Length; i++)
                {
                    AppendMenu(
                        menu,
                        MfString,
                        (UIntPtr)(CmdQuickConnectBase + (uint)i),
                        $"快速连接：{_menuQuickDevices[i].DisplayName}");
                }
                AppendMenu(menu, MfSeparator, UIntPtr.Zero, null);
            }

            AppendMenu(menu, MfString, (UIntPtr)CmdShowWindow, "打开 KenFutRemote");
            uint actionFlags = _serviceActionPending ? MfGrayed : MfString;
            if (status.State == "not_installed" && installerPresent)
            {
                AppendMenu(menu, actionFlags, (UIntPtr)CmdInstallService, "安装系统服务（支持锁屏/UAC 控制）");
            }
            if (status.State == "stopped")
            {
                AppendMenu(menu, actionFlags, (UIntPtr)CmdStartService, "启动后台服务");
            }
            AppendMenu(menu, MfSeparator, UIntPtr.Zero, null);
            if (status.Running)
            {
                AppendMenu(menu, MfGrayed, UIntPtr.Zero, "后台服务：运行中");
                AppendMenu(menu, actionFlags, (UIntPtr)CmdExitUiOnly, "仅关闭托盘界面（保留后台服务）");
                AppendMenu(menu, actionFlags, (UIntPtr)CmdExitAndStopService, "彻底退出（并停止后台服务）");
            }
            else
            {
                AppendMenu(menu, actionFlags, (UIntPtr)CmdExitUiOnly, "退出 KenFutRemote");
            }

            SetForegroundWindow(_hwnd);
            uint selected = TrackPopupMenuEx(menu, TpmRightButton | TpmReturnCmd, point.X, point.Y, _hwnd, IntPtr.Zero);
            if (selected != 0) HandleMenuCommand(selected);
        }
        finally
        {
            DestroyMenu(menu);
        }
    }

    private void HandleMenuCommand(uint cmd)
    {
        if (cmd >= CmdQuickConnectBase && cmd < CmdQuickConnectBase + (uint)MaxQuickConnectDevices)
        {
            int index = (int)(cmd - CmdQuickConnectBase);
            if (index < _menuQuickDevices.Length)
                _onQuickConnect?.Invoke(_menuQuickDevices[index].DeviceId);
            return;
        }
        if (_serviceActionPending && cmd != CmdShowWindow) return;
        switch (cmd)
        {
            case CmdShowWindow:
                _onShow();
                break;
            case CmdInstallService:
                RunTrayServiceAction("install");
                break;
            case CmdStartService:
                RunTrayServiceAction("start");
                break;
            case CmdExitUiOnly:
                _onExit();
                break;
            case CmdExitAndStopService:
                RunTrayServiceAction("stop", exitAfterStop: true);
                break;
        }
    }

    private async void RunTrayServiceAction(string action, bool exitAfterStop = false)
    {
        _serviceActionPending = true;
        bool succeeded = false;
        try
        {
            await RunServiceActionAsync(action).ConfigureAwait(false);
            succeeded = true;
        }
        catch (Exception ex)
        {
            await Task.Run(() =>
            {
                string message = ex.Message;
                if (exitAfterStop)
                {
                    string service = QueryScmServiceStatus().State switch
                    {
                        "running" => "后台服务仍在运行。",
                        "stopped" or "not_installed" => "后台服务当前未运行。",
                        "stopping" => "后台服务仍在停止中。",
                        _ => "无法确认后台服务已停止。",
                    };
                    message += $"\n{service} KenFutRemote 将保留在托盘。";
                }
                const uint warningOnTop = 0x00040030;
                if (MessageBoxW(IntPtr.Zero, message, "KenFutRemote", warningOnTop) == 0)
                    Trace.TraceWarning(message);
            }).ConfigureAwait(false);
        }
        _dispatcher.TryEnqueue(() =>
        {
            _serviceActionPending = false;
            if (!_disposed && succeeded && exitAfterStop) _onExit();
        });
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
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
        public uint dwState;
        public uint dwStateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)]
        public string szInfo;
        public uint uTimeoutOrVersion;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)]
        public string szInfoTitle;
        public uint dwInfoFlags;
        public Guid guidItem;
        public IntPtr hBalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ServiceStatus
    {
        public uint ServiceType;
        public uint CurrentState;
        public uint ControlsAccepted;
        public uint Win32ExitCode;
        public uint ServiceSpecificExitCode;
        public uint CheckPoint;
        public uint WaitHint;
    }

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern IntPtr OpenSCManagerW(string? machineName, string? databaseName, uint desiredAccess);

    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern IntPtr OpenServiceW(IntPtr manager, string serviceName, uint desiredAccess);

    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern bool QueryServiceStatus(IntPtr service, out ServiceStatus status);

    [DllImport("advapi32.dll", SetLastError = true)]
    private static extern bool CloseServiceHandle(IntPtr handle);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int MessageBoxW(IntPtr hwnd, string text, string caption, uint type);

    [StructLayout(LayoutKind.Sequential)]
    private struct PointStruct
    {
        public int X;
        public int Y;
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandle(string? lpModuleName);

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
