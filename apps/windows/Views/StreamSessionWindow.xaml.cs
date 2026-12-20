// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// WinUI 3 tool session window for File Transfer and Remote Terminal (video sessions run in pure Win32 HWND).

using System.Runtime.InteropServices;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Graphics;
using WinRT.Interop;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow : Window, ISessionHandle
{
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private readonly ActiveStreamSession _session;
    private readonly AppShellController _shell;
    private readonly WindowsDiagnosticsManager _diagnostics;
    private readonly Action<ISessionHandle> _onClosed;
    private readonly TextBlock _toolStatus = UiFactory.Caption("正在连接远端…");

    private KfrRdTarget? _target;
    private ulong _rdSession;
    private FileTransferSplitView? _files;
    private TerminalSessionView? _terminal;
    private ContentDialog? _authDialog;
    private KfrRdEvent? _pendingChallenge;
    private Task _connectTask = Task.CompletedTask;
    private Task _cleanupTask = Task.CompletedTask;
    private Task? _closing;
    private bool _started;
    private bool _connecting;
    private bool _disconnectNotified;
    private bool _allowClose;
    private string? _lastErrorCode;
    private string? _lastDiagnosticReport;

    internal string DeviceId => _session.Device.Id;
    internal KfrRdSessionMode? ToolMode => _target?.Mode;

    internal StreamSessionWindow(
        ActiveStreamSession session,
        AppShellController shell,
        Action<ISessionHandle> onClosed)
    {
        _session = session;
        _shell = shell;
        _diagnostics = shell.Diagnostics;
        _target = session.RdTarget;
        _onClosed = onClosed;

        InitializeComponent();
        Title = _target?.Mode == KfrRdSessionMode.FileTransfer
            ? $"文件传输 · {session.Device.DisplayName}"
            : $"远程终端 · {session.Device.DisplayName}";
        AppWindow.Resize(new SizeInt32(1080, 700));
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico"));

        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        if (DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int)) < 0)
            System.Diagnostics.Trace.TraceWarning("无法设置工具会话标题栏深色样式。");

        _toolStatus.HorizontalAlignment = HorizontalAlignment.Center;
        _toolStatus.VerticalAlignment = VerticalAlignment.Center;
        ToolSessionHost.Children.Add(_toolStatus);

        _shell.RustDesk.EventReceived += OnRustDeskEvent;
        AppWindow.Closing += (sender, args) =>
        {
            if (_allowClose) return;
            args.Cancel = true;
            _ = RequestCloseAsync();
        };
        ((FrameworkElement)Content).Loaded += (_, _) =>
        {
            if (_started) return;
            _started = true;
            StartConnect();
        };
    }

    private void StartConnect()
    {
        if (_connecting || _disconnectNotified || _target is not { } target) return;
        _connecting = true;
        _connectTask = ConnectAsync(target);
    }

    private async Task ConnectAsync(KfrRdTarget target)
    {
        ErrorOverlay.Visibility = Visibility.Collapsed;
        _toolStatus.Text = "正在连接远端…";
        _toolStatus.Visibility = Visibility.Visible;
        try
        {
            StopSession();
            await _cleanupTask;
            if (_disconnectNotified) return;
            ulong handle = await Task.Run(() => _shell.RustDesk.Connect(target));
            if (_disconnectNotified)
                await Task.Run(() => _shell.RustDesk.Disconnect(handle));
            else
                _rdSession = handle;
        }
        catch (Exception ex)
        {
            if (!_disconnectNotified)
            {
                _diagnostics.Log("ERROR", "connection", $"tool_connect_failed type={ex.GetType().Name}");
                ShowConnectionError(ex.Message);
            }
        }
        finally
        {
            _connecting = false;
        }
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Handle is not { } handle) return;
        ulong current = Volatile.Read(ref _rdSession);
        if (current != 0 && current != handle) return;

        DispatcherQueue.TryEnqueue(async () =>
        {
            if (_rdSession == 0 && _connecting) await _connectTask;
            if (_disconnectNotified || handle != _rdSession) return;
            switch (message.Type)
            {
                case "session_2fa_required":
                case "session_password_required":
                case "session_state" when message.State is "auth_required" or "two_factor_required":
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    if (_authDialog is not null) _pendingChallenge = message;
                    else await PromptForAuthenticationAsync(message);
                    break;
                case "session_state" when message.State == "reconnecting":
                    ClearTool();
                    _toolStatus.Text = message.Attempt is { } retry && message.MaxAttempts is { } max
                        ? $"正在重新连接（{retry}/{max}）…"
                        : "正在重新连接…";
                    break;
                case "session_state" when message.State == "connected":
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    ShowConnectedTool(handle);
                    break;
                case "session_state" when message.State is "closed" or "disconnected" or "error" or "failed":
                    if (_authDialog is { Tag: true } prompt)
                    {
                        _pendingChallenge = null;
                        _authDialog = null;
                        prompt.Hide();
                    }
                    if (_authDialog is not null && message.State == "error" &&
                        string.IsNullOrWhiteSpace(message.ErrorMessage) && string.IsNullOrWhiteSpace(message.ErrorCode))
                        break;
                    ClearTool();
                    ShowConnectionError(
                        message.ErrorMessage ?? message.Error ?? "远端会话已断开，请检查对方设备状态后重试。",
                        message.ErrorCode,
                        message.ErrorDetail,
                        message.DiagnosticReport,
                        message.VerboseMode);
                    break;
                case "fs_dir_list":
                case "fs_job_progress":
                case "fs_override_confirm":
                    _files?.ApplyEvent(message);
                    break;
                case "terminal_output":
                    _terminal?.ApplyEvent(message);
                    break;
            }
        });
    }

    private void ShowConnectedTool(ulong handle)
    {
        if (_files is not null || _terminal is not null) return;
        _toolStatus.Visibility = Visibility.Collapsed;
        FrameworkElement view = _target?.Mode == KfrRdSessionMode.FileTransfer
            ? (_files = new FileTransferSplitView(_shell.RustDesk, handle, _session.Device.DisplayName, _session.Device.Platform))
            : (_terminal = new TerminalSessionView(_shell.RustDesk, handle, _session.Device.DisplayName));
        ToolSessionHost.Children.Add(view);
    }

    private void ClearTool()
    {
        if (_files is { } files)
        {
            ToolSessionHost.Children.Remove(files);
            files.ConnectionLost();
        }
        if (_terminal is { } terminal) ToolSessionHost.Children.Remove(terminal);
        _files = null;
        _terminal = null;
        _toolStatus.Visibility = Visibility.Visible;
    }

    private void ShowConnectionError(
        string message,
        string? errorCode = null,
        string? errorDetail = null,
        string? diagnosticReport = null,
        bool? verboseMode = null)
    {
        _toolStatus.Text = "";
        bool incomingSpecific = !string.IsNullOrEmpty(errorCode) && errorCode != "KFR-CONN-1000";
        if (ErrorOverlay.Visibility == Visibility.Visible &&
            !string.IsNullOrEmpty(_lastErrorCode) && _lastErrorCode != "KFR-CONN-1000" && !incomingSpecific)
            return;

        _lastErrorCode = errorCode;
        ErrorDetailText.Text = message;
        if (!string.IsNullOrWhiteSpace(errorCode))
        {
            ErrorCodeText.Text = $"错误码：{errorCode}";
            ErrorCodeBadge.Visibility = Visibility.Visible;
        }
        else ErrorCodeBadge.Visibility = Visibility.Collapsed;

        string? payload = !string.IsNullOrWhiteSpace(diagnosticReport)
            ? diagnosticReport
            : (!string.IsNullOrWhiteSpace(errorDetail)
                ? $"Error Code: {errorCode ?? "KFR-CONN-1000"}\nSummary: {message}\nDetail: {errorDetail}"
                : null);
        _lastDiagnosticReport = payload;
        CopyDiagnosticButton.Content = "复制诊断信息";
        CopyDiagnosticButton.Visibility = string.IsNullOrWhiteSpace(payload) ? Visibility.Collapsed : Visibility.Visible;
#if DEBUG
        bool showVerbose = verboseMode ?? true;
#else
        bool showVerbose = verboseMode ?? false;
#endif
        if (showVerbose && !string.IsNullOrWhiteSpace(payload))
        {
            ErrorVerboseText.Text = payload;
            ErrorVerboseBox.Visibility = Visibility.Visible;
        }
        else ErrorVerboseBox.Visibility = Visibility.Collapsed;
        ErrorOverlay.Visibility = Visibility.Visible;
    }

    private async void OnCopyDiagnosticClick(object sender, RoutedEventArgs e)
    {
        if (string.IsNullOrWhiteSpace(_lastDiagnosticReport)) return;
        try
        {
            var data = new Windows.ApplicationModel.DataTransfer.DataPackage();
            data.SetText(_lastDiagnosticReport);
            Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(data);
            CopyDiagnosticButton.Content = "已复制诊断信息";
            await Task.Delay(2000);
            CopyDiagnosticButton.Content = "复制诊断信息";
        }
        catch (COMException)
        {
            CopyDiagnosticButton.Content = "复制失败";
        }
    }

    private void OnRetryClick(object sender, RoutedEventArgs e)
    {
        if (_connecting || _authDialog is not null || _disconnectNotified) return;
        _lastErrorCode = null;
        _lastDiagnosticReport = null;
        ErrorOverlay.Visibility = Visibility.Collapsed;
        StartConnect();
    }

    private async Task PromptForAuthenticationAsync(KfrRdEvent challenge)
    {
        bool twoFactor = challenge.Type == "session_2fa_required" || challenge.State == "two_factor_required";
        var secret = new PasswordBox
        {
            Header = twoFactor ? "6 位数字验证码" : "设备密码",
            MaxLength = twoFactor ? 6 : 1024,
        };
        var trust = new CheckBox { Content = "信任此设备" };
        var body = new StackPanel { Spacing = 8 };
        if (!string.IsNullOrWhiteSpace(challenge.Prompt))
            body.Children.Add(UiFactory.Caption(challenge.Prompt));
        else if (challenge.IsRetry == true)
            body.Children.Add(UiFactory.Caption("密码验证失败，请重新输入。"));
        body.Children.Add(secret);
        if (twoFactor && challenge.CanRemember != false) body.Children.Add(trust);
        var feedback = UiFactory.Caption("");
        body.Children.Add(feedback);

        var dialog = new ContentDialog
        {
            XamlRoot = Content.XamlRoot,
            Title = twoFactor ? "双重验证" : "输入远端密码",
            Content = body,
            PrimaryButtonText = "提交",
            CloseButtonText = "取消",
            IsPrimaryButtonEnabled = false,
            Tag = twoFactor,
        };
        secret.PasswordChanged += (_, _) => dialog.IsPrimaryButtonEnabled = twoFactor
            ? secret.Password.Length == 6 && secret.Password.All(char.IsAsciiDigit)
            : secret.Password.Length > 0;
        ulong handle = _rdSession;
        dialog.PrimaryButtonClick += async (_, args) =>
        {
            if (!twoFactor) return;
            var deferral = args.GetDeferral();
            string code = secret.Password;
            bool trusted = trust.IsChecked == true;
            try { await Task.Run(() => _shell.RustDesk.SubmitTwoFactor(handle, code, trusted)); }
            catch (KfrRdBridgeException error)
            {
                args.Cancel = true;
                feedback.Text = error.Message;
            }
            finally { deferral.Complete(); }
        };

        _authDialog = dialog;
        ContentDialogResult result;
        bool stillCurrent;
        try
        {
            result = await dialog.ShowAsync();
            stillCurrent = ReferenceEquals(_authDialog, dialog);
        }
        finally
        {
            if (ReferenceEquals(_authDialog, dialog)) _authDialog = null;
        }
        if (!stillCurrent || _disconnectNotified || handle != _rdSession)
        {
            secret.Password = "";
            return;
        }
        if (result != ContentDialogResult.Primary)
        {
            await RequestCloseAsync();
            return;
        }
        if (!twoFactor && _target is { } target)
        {
            _target = target with { Password = secret.Password };
            _pendingChallenge = null;
            StartConnect();
        }
        else if (_pendingChallenge is { } pending)
        {
            _pendingChallenge = null;
            await PromptForAuthenticationAsync(pending);
        }
        secret.Password = "";
    }

    private void StopSession()
    {
        ClearTool();
        ulong handle = _rdSession;
        if (handle == 0) return;
        _rdSession = 0;
        _cleanupTask = Task.Run(() => _shell.RustDesk.Disconnect(handle));
    }

    public Task RequestCloseAsync() => _closing ??= CloseAsync();

    private async Task CloseAsync()
    {
        if (_disconnectNotified) return;
        _disconnectNotified = true;
        await Task.Yield();
        _shell.RustDesk.EventReceived -= OnRustDeskEvent;
        _authDialog?.Hide();
        StopSession();
        try { await Task.WhenAll(_connectTask, _cleanupTask); }
        catch (Exception ex) { System.Diagnostics.Trace.TraceError(ex.Message); }
        _onClosed(this);
        _allowClose = true;
        Close();
    }
}
