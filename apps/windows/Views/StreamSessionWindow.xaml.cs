// KenFutRemote Windows Native Shell (AGPL-3.0-only)
// 串流窗口负责装配视频画布、悬浮工具与输入路由。

using System.Runtime.InteropServices;
using System.Threading.Channels;
using KenFutRemote.WinUI.Bridge;
using KenFutRemote.WinUI.Diagnostics;
using KenFutRemote.WinUI.Models;
using KenFutRemote.WinUI.NativeStream;
using KenFutRemote.WinUI.Rendering;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Graphics;
using WinRT.Interop;

namespace KenFutRemote.WinUI.Views;

public sealed partial class StreamSessionWindow : Window
{
    private const uint WDA_NONE = 0x0;
    private const uint WDA_EXCLUDEFROMCAPTURE = 0x00000011;
    private const int DWMWA_USE_IMMERSIVE_DARK_MODE = 20;
    private const uint WM_SETCURSOR = 0x0020;
    private const int HTCLIENT = 1;
    private const nuint CursorSubclassId = 0x4B465201;

    private delegate IntPtr SubclassProc(
        IntPtr hWnd, uint uMsg, IntPtr wParam, IntPtr lParam, nuint uIdSubclass, nuint dwRefData);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("user32.dll")]
    private static extern IntPtr SetCursor(IntPtr hCursor);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr FindWindowExW(
        IntPtr hWndParent, IntPtr hWndChildAfter, string? lpszClass, string? lpszWindow);

    [DllImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowSubclass(
        IntPtr hWnd, SubclassProc pfnSubclass, nuint uIdSubclass, nuint dwRefData);

    [DllImport("comctl32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RemoveWindowSubclass(
        IntPtr hWnd, SubclassProc pfnSubclass, nuint uIdSubclass);

    [DllImport("comctl32.dll")]
    private static extern IntPtr DefSubclassProc(
        IntPtr hWnd, uint uMsg, IntPtr wParam, IntPtr lParam);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attr, ref int attrValue, int attrSize);

    private readonly ActiveStreamSession _session;
    private readonly bool _allowTearing;
    private readonly int _displayRefreshHz;
    private readonly WindowsDiagnosticsManager _diagnostics;
    private RustDeskStreamFrames? _rdFrames;
    private RustDeskInput? _rdInput;
    private ulong _rdSession;
    private IStreamInputSink? InputSink => _rdInput;
    private readonly Action<StreamSessionWindow> _onDisconnected;
    private KfrRdTarget? _target;
    private ContentDialog? _authDialog;
    private KfrRdEvent? _pendingChallenge;
    private FileTransferSplitView? _files;
    private TerminalSessionView? _terminal;
    private readonly TextBlock _toolStatus = UiFactory.Caption("正在连接远端…");

    private readonly StreamInputRouter _inputRouter;
    private readonly DispatcherTimer _timingPollTimer;
    private readonly StreamFloatingCapsuleBar _capsuleBar;
    private readonly StreamConnectionQualityPanel? _qualityPanel;
    private readonly AppShellController _shell;
    private readonly StreamDragDropOverlay _dragDrop;

    private LocalSurfacePreview? _preview;
    private bool _mediaReady;
    private int _mediaAttempt;
    private DirectFlipStreamWindow? _directFlipWindow;
    private Win32KeyboardHook? _keyboardHook;
    private readonly RemoteHardwareCursorCache _cursorCache = new();
    private readonly SubclassProc _cursorSubclassProc;
    private IntPtr _cursorSubclassHwnd = IntPtr.Zero;
    private IntPtr _activeHardwareCursor = IntPtr.Zero;
    private bool _pointerOverVideo;
    private bool _pollingStreamMetrics;
    private bool _excludeSelfFromCapture = true;
    private bool _showTelemetryOsd;
    private bool _remotePrivacyEnabled;
    private bool _remoteAudioMuted;
    private bool _isFullScreen;
    private string _activePreset;
    private int _activeTargetFps;
    private KfrRdDisplay[] _remoteDisplays = [];
    private uint _activeDisplayIndex;
    private string? _dismissedWarningKey;
    private bool _disconnectNotified;
    private bool _started;
    private bool _startingStream;
    private Task _streamCleanup = Task.CompletedTask;
    private Task _streamStart = Task.CompletedTask;
    private Task? _closing;
    private bool _allowClose;
    private bool IsLocalPreview => _target is null;
    private bool IsTool => _target?.Mode is KfrRdSessionMode.FileTransfer or KfrRdSessionMode.Terminal;
    private bool _remoteAllowsInput = true;
    private bool MayControl => _target?.Mode == KfrRdSessionMode.Control && _remoteAllowsInput;
    private bool IsViewOnly => _inputRouter.IsViewOnly;
    private bool AllowRemoteInput => !_disconnectNotified && MayControl && !IsViewOnly && _mediaReady;

    private bool _hudMenuOpen;

    internal StreamSessionWindow(
        ActiveStreamSession session, AppShellController shell, Action<StreamSessionWindow> onDisconnected,
        Action<DeviceItem, KfrRdSessionMode> openTool)
    {
        _session = session;
        _target = session.RdTarget;
        _allowTearing = shell.GpuReport.AllowTearingDirectFlipReady;
        _displayRefreshHz = Math.Max(60, shell.GpuReport.PrimaryDisplay.RefreshHz);
        _diagnostics = shell.Diagnostics;
        _onDisconnected = onDisconnected;
        _shell = shell;
        _timingPollTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(250) };
        _timingPollTimer.Tick += OnTimingPollTick;
        _cursorSubclassProc = OnCursorSubclassMessage;

        InitializeComponent();
        _inputRouter = new StreamInputRouter(
            VideoInputSurface, session.Device.Platform, shell.KeyboardMapping,
            !MayControl);
        _activePreset = shell.StreamPreset;
        _activeTargetFps = AppShellController.PresetTargetFps(_activePreset);

        Title = _target?.Mode switch
        {
            KfrRdSessionMode.FileTransfer => $"文件传输 · {session.Device.DisplayName}",
            KfrRdSessionMode.Terminal => $"远程终端 · {session.Device.DisplayName}",
            _ => $"远控画面 · {session.Device.DisplayName}",
        };
        AppWindow.Resize(new SizeInt32(1280, 760));
        AppWindow.SetIcon(Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico"));


        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        int dark = 1;
        int titleResult = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, ref dark, sizeof(int));
        if (titleResult < 0) System.Diagnostics.Trace.TraceWarning($"无法设置串流标题栏颜色：0x{titleResult:X8}");
        if (MayControl)
        {
            _keyboardHook = new Win32KeyboardHook(
                hwnd,
                (sc, down) =>
                {
                    if (AllowRemoteInput && InputSink is { } client)
                        _inputRouter.OnKey(client, sc, down);
                })
            {
                IsViewOnly = IsViewOnly,
                CaptureSystemShortcuts = shell.KeyboardMapping.PassSystemShortcuts,
            };
            try { _keyboardHook.Install(); }
            catch (System.ComponentModel.Win32Exception)
            {
                _keyboardHook.Dispose();
                _keyboardHook = null;
            }
        }
        if (!IsTool) _qualityPanel = new StreamConnectionQualityPanel(IsLocalPreview, RestoreVideoFocus);
        _capsuleBar = new StreamFloatingCapsuleBar(
            deviceName: session.Device.DisplayName,
            initialRouteLabel: IsLocalPreview ? "本机预览" : "等待连接",
            initialPreset: _activePreset,
            isLocalPreview: IsLocalPreview,
            onSelectDisplay: index => SendLiveReconfigure(displayIndex: index),
            onSelectPreset: preset => SendLiveReconfigure(preset: preset),
            onTogglePrivacy: TogglePrivacy,
            onToggleMute: ToggleRemoteMute,
            onSendKeyChord: SendSystemKeyChord,
            onOpenFileTransfer: () => openTool(session.Device, KfrRdSessionMode.FileTransfer),
            onOpenTerminal: () => openTool(session.Device, KfrRdSessionMode.Terminal),
            onToggleQuality: () => _qualityPanel?.Toggle(),
            onToggleOsd: ToggleOsd,
            onToggleExcludeSelf: ToggleExcludeSelf,
            onOpenDirectFlip: OpenDirectFlipHwnd,
            onToggleFullscreen: ToggleFullScreen,
            onDisconnect: () => _ = RequestCloseAsync(),
            onReturnFocus: RestoreVideoFocus,
            mayControl: MayControl,
            isViewOnly: IsViewOnly,
            onToggleViewOnly: ToggleViewOnly,
            readMapping: () => _shell.KeyboardMapping,
            onMappingChanged: _shell.SetKeyboardMapping,
            onMenuOpenChanged: SetHudMenuOpen);
        FloatingCapsuleHost.Children.Add(_capsuleBar.RootElement);
        _dragDrop = new StreamDragDropOverlay(VideoInputSurface, TransferProgressHost, GetRustDeskDropSender);
        _shell.KeyboardMappingChanged += ApplyKeyboardMapping;
        if (!IsLocalPreview) _shell.RustDesk.EventReceived += OnRustDeskEvent;
        if (MayControl && _keyboardHook is null)
            _capsuleBar.SetShortcutCaptureUnavailable();

        if (IsTool)
        {
            VideoInputSurface.Visibility = FloatingCapsuleHost.Visibility = Visibility.Collapsed;
            _toolStatus.HorizontalAlignment = HorizontalAlignment.Center;
            _toolStatus.VerticalAlignment = VerticalAlignment.Center;
            ToolSessionHost.Children.Add(_toolStatus);
        }
        else if (IsLocalPreview)
        {
            _excludeSelfFromCapture = ApplyCaptureExclusion(true);
            _capsuleBar.SetExcludeSelf(_excludeSelfFromCapture);
            _capsuleBar.SetStatusText("正在启动本机预览…");
        }
        else _capsuleBar.SetStatusText("正在连接远端…");
        if (_qualityPanel is not null) ConnectionQualityHost.Children.Add(_qualityPanel);


        Activated += (_, args) =>
        {
            if (args.WindowActivationState == WindowActivationState.Deactivated)
            {
                if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
                if (_keyboardHook is { } hook) hook.InputActive = false;
            }
            else RestoreVideoFocus();
        };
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
            if (!IsLocalPreview && !IsTool) InstallCursorSubclass();
            StartStream();
        };
    }

    private void StartStream()
    {
        if (_startingStream || _disconnectNotified) return;
        _startingStream = true;
        _streamStart = StartStreamAsync();
    }

    private async Task StartStreamAsync()
    {
        ErrorOverlay.Visibility = Visibility.Collapsed;
        _qualityPanel?.Reset("等待中");
        if (!IsLocalPreview) SetLiveRoute("");
        try
        {
            if (IsLocalPreview) await StartPreviewAsync();
            else if (_target is { } target)
            {
                if (IsTool) await StartToolAsync(target);
                else await StartRustDeskAsync(target);
            }
        }
        catch (Exception ex)
        {
            if (!_disconnectNotified) ShowConnectionError(ex.Message);
        }
        finally { _startingStream = false; }
    }

    private async Task<D3D11VideoSurface?> PrepareSurfaceAsync(bool local)
    {
        float scaleX = StreamSwapChainPanel.CompositionScaleX;
        float scaleY = StreamSwapChainPanel.CompositionScaleY;
        uint width = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualWidth * scaleX));
        uint height = (uint)Math.Max(64, Math.Round(StreamSwapChainPanel.ActualHeight * scaleY));
        var surface = await Task.Run(() =>
        {
            var prepared = new D3D11VideoSurface();
            prepared.InitializeForComposition(width, height, scaleX, scaleY, bindPrimaryOutput: local, videoSupport: !local);
            return prepared;
        });
        if (_disconnectNotified)
        {
            await Task.Run(surface.Dispose);
            return null;
        }
        try { surface.AttachToPanel(StreamSwapChainPanel); }
        catch
        {
            await Task.Run(surface.Dispose);
            throw;
        }
        return surface;
    }

    private async Task StartToolAsync(KfrRdTarget target)
    {
        StopRemoteClient();
        await _streamCleanup;
        if (_disconnectNotified) return;
        _toolStatus.Text = "正在连接远端…";
        ulong handle = await Task.Run(() => _shell.RustDesk.Connect(target));
        if (_disconnectNotified) await Task.Run(() => _shell.RustDesk.Disconnect(handle));
        else _rdSession = handle;
    }


    private async Task StartRustDeskAsync(KfrRdTarget target)
    {
        int attempt = ++_mediaAttempt;
        StopRemoteClient();
        await _streamCleanup;
        if (_disconnectNotified) return;
        _remoteAllowsInput = true;
        SetViewOnly(target.Mode == KfrRdSessionMode.ViewOnly);
        _capsuleBar.SetControlAvailable(MayControl);

        _capsuleBar.SetStatusText("正在连接 RustDesk 设备…");
        var surface = await PrepareSurfaceAsync(local: false);
        if (surface is null) return;
        var frames = new RustDeskStreamFrames(surface);
        var bridge = _shell.RustDesk;
        ulong handle = 0;
        int firstFrame = 0;
        int frameError = 0;
        try
        {
            handle = await Task.Run(() => bridge.Connect(target, (data, width, height, luid) =>
            {
                frames.Present(data, width, height, luid);
                bool recovered = Interlocked.Exchange(ref frameError, 0) != 0;
                if (Interlocked.Exchange(ref firstFrame, 1) != 0 && !recovered) return;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt) return;
                    Volatile.Write(ref _mediaReady, true);
                    _inputRouter.RemoteVideoWidth = (int)width;
                    _inputRouter.RemoteVideoHeight = (int)height;
                    ErrorOverlay.Visibility = Visibility.Collapsed;
                    _capsuleBar.SetStatusText("远端画面已连接", isHealthy: true);
                    RestoreVideoFocus();
                });
            }, error =>
            {
                if (Interlocked.Exchange(ref frameError, 1) != 0) return;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (_disconnectNotified || attempt != _mediaAttempt) return;
                    Volatile.Write(ref _mediaReady, false);
                    ShowConnectionError(error.Message);
                });
            }));
            if (_disconnectNotified) return;
            _rdFrames = frames;
            _rdSession = handle;
            _rdInput = new RustDeskInput(bridge, handle, message => DispatcherQueue.TryEnqueue(() =>
            {
                if (_rdSession == handle) _capsuleBar.SetNotice(message);
            }));
            _timingPollTimer.Start();
            RestoreVideoFocus();
        }
        finally
        {
            if (!ReferenceEquals(_rdFrames, frames))
            {
                if (handle != 0) await Task.Run(() => bridge.Disconnect(handle));
                await Task.Run(frames.Dispose);
            }
        }
    }

    private Action<string[]>? GetRustDeskDropSender()
    {
        ulong handle = _rdSession;
        if (handle == 0 || IsViewOnly || !Volatile.Read(ref _mediaReady)) return null;
        return paths => _shell.RustDesk.SendFiles(handle, paths);
    }

    private void OnRustDeskEvent(KfrRdEvent message)
    {
        if (message.Handle is not { } handle) return;
        ulong current = Volatile.Read(ref _rdSession);
        if (current != 0 && current != handle) return;

        DispatcherQueue.TryEnqueue(async () =>
        {
            if (_rdSession == 0 && _startingStream) await _streamStart;
            if (_disconnectNotified || handle != _rdSession) return;
            switch (message.Type)
            {
                case "session_2fa_required":
                case "session_password_required":
                    if (_authDialog is not null) _pendingChallenge = message;
                    else await PromptForAuthenticationAsync(message.Type == "session_2fa_required", message.IsRetry == true);
                    break;
                case "session_state" when message.State == "connected":
                    if (IsTool) ShowConnectedTool(handle);
                    else
                    {
                        if (!_mediaReady) _capsuleBar.SetStatusText("已连接，正在等待远端画面…");
                        string preset = _activePreset;
                        string codec = _shell.PreferredCodec;
                        string? peerId = _target?.PeerId is { Length: > 0 } rawPeerId && !rawPeerId.Contains(':')
                            ? rawPeerId
                            : null;
                        UpdateHighFpsWarning();
                        _ = Task.Run(async () =>
                        {
                            try
                            {
                                await _shell.RustDesk.SetStreamPresetAsync(preset, peerId, handle);
                                await _shell.RustDesk.SetPreferredCodecAsync(codec, peerId, handle);
                            }
                            catch (KfrRdBridgeException) { /* 初始预设同步失败不阻断已建成的会话 */ }
                        });
                    }
                    break;
                case "session_state" when message.State is "closed" or "disconnected" or "error" or "failed":
                    _mediaAttempt++;
                    _mediaReady = false;
                    _remoteAllowsInput = false;
                    if (_rdInput is { } input)
                    {
                        input.DiscardPendingActions();
                        _inputRouter.ReleaseAllInputs(input);
                    }
                    _capsuleBar.SetControlAvailable(false);
                    if (_authDialog is { Tag: true } prompt)
                    {
                        _pendingChallenge = null;
                        _authDialog = null;
                        prompt.Hide();
                    }
                    ClearTool();
                    ShowConnectionError(
                        message.ErrorMessage ?? "远端会话已断开，请检查对方设备状态后重试。",
                        "已断开",
                        message.ErrorCode,
                        message.ErrorDetail,
                        message.DiagnosticReport,
                        message.VerboseMode);
                    break;
                case "route_changed" when message.RouteTag is { } route:
                    SetLiveRoute(route);
                    break;
                case "displays" when message.Displays is { } displays && message.ActiveIndex is { } active:
                    _remoteDisplays = displays;
                    _activeDisplayIndex = active;
                    _capsuleBar.SetRemoteDisplays(displays.Select(display =>
                        (display.Index, FormatDisplayLabel(display))).ToArray(), active);
                    UpdateHighFpsWarning();
                    break;
                case "cursor" when message.Cursor is { } shape:
                    if (long.TryParse(shape, out long cachedCursorId))
                    {
                        if (_cursorCache.TryGet(cachedCursorId, out IntPtr cached))
                            ApplyHardwareCursor(cached);
                    }
                    else
                    {
                        ClearHardwareCursor();
                        VideoInputSurface.SetRemoteCursor(shape);
                    }
                    break;
                case "cursor_shape" when message.CursorId is { } cursorId &&
                    message.CursorWidth is { } cursorWidth &&
                    message.CursorHeight is { } cursorHeight &&
                    message.ColorsBase64 is { } colorsBase64:
                    IntPtr hCursor = _cursorCache.GetOrCreate(
                        cursorId,
                        cursorWidth,
                        cursorHeight,
                        message.CursorHotX ?? 0,
                        message.CursorHotY ?? 0,
                        colorsBase64);
                    if (hCursor != IntPtr.Zero) ApplyHardwareCursor(hCursor);
                    break;
                case "clipboard" when _mediaReady && message.Text is { } text && !IsViewOnly:
                    try
                    {
                        var clipboard = new Windows.ApplicationModel.DataTransfer.DataPackage();
                        clipboard.SetText(text);
                        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(clipboard);
                    }
                    catch (COMException) { _capsuleBar.SetNotice("无法写入剪贴板，请检查系统剪贴板状态。"); }
                    break;
                case "file_progress" when message.Percent is >= 0 and <= 100:
                    _dragDrop.UpdateRustDeskProgress(message.Percent.Value);
                    break;
                case "file_progress" when message.State == "error":
                    _dragDrop.ReportTransferFailed();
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
        FrameworkElement view;
        if (_target?.Mode == KfrRdSessionMode.FileTransfer)
            view = _files = new FileTransferSplitView(_shell.RustDesk, handle, _session.Device.DisplayName, _session.Device.Platform);
        else view = _terminal = new TerminalSessionView(_shell.RustDesk, handle, _session.Device.DisplayName);
        ToolSessionHost.Children.Add(view);
    }

    private void ClearTool()
    {
        if (!IsTool) return;
        if (_files is { } files) ToolSessionHost.Children.Remove(files);
        if (_terminal is { } terminal) ToolSessionHost.Children.Remove(terminal);
        _files = null;
        _terminal = null;
        _toolStatus.Visibility = Visibility.Visible;
    }

    private string? _lastErrorCode;
    private string? _lastDiagnosticReport;

    private void ShowConnectionError(
        string message,
        string status = "连接异常",
        string? errorCode = null,
        string? errorDetail = null,
        string? diagnosticReport = null,
        bool? verboseMode = null)
    {
        if (IsTool) _toolStatus.Text = "";
        _qualityPanel?.Reset(status);
        bool incomingSpecific = !string.IsNullOrEmpty(errorCode) && errorCode != "KFR-CONN-1000";
        if (ErrorOverlay.Visibility == Visibility.Visible && !string.IsNullOrEmpty(_lastErrorCode) && _lastErrorCode != "KFR-CONN-1000" && !incomingSpecific)
        {
            return;
        }
        _lastErrorCode = errorCode;
        ErrorDetailText.Text = message;
        if (!string.IsNullOrWhiteSpace(errorCode))
        {
            ErrorCodeText.Text = $"错误码：{errorCode}";
            ErrorCodeBadge.Visibility = Visibility.Visible;
        }
        else
        {
            ErrorCodeBadge.Visibility = Visibility.Collapsed;
        }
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
        else
        {
            ErrorVerboseBox.Visibility = Visibility.Collapsed;
        }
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
            _capsuleBar.SetNotice("无法写入剪贴板，请检查系统剪贴板状态。");
        }
    }

    private async Task PromptForAuthenticationAsync(bool twoFactor, bool isRetry, bool closeOnCancel = true)
    {
        var secret = new PasswordBox
        {
            Header = twoFactor ? "6 位数字验证码" : "设备密码",
            MaxLength = twoFactor ? 6 : 1024,
        };
        var trust = new CheckBox { Content = "信任此设备" };
        var body = new StackPanel { Spacing = 8 };
        if (isRetry) body.Children.Add(UiFactory.Caption("密码验证失败，请重新输入。"));
        body.Children.Add(secret);
        if (twoFactor) body.Children.Add(trust);
        var feedback = UiFactory.Caption("");
        body.Children.Add(feedback);
        var dialog = new ContentDialog
        {
            XamlRoot = Content.XamlRoot,
            Title = twoFactor ? "双重验证" : "输入远端密码",
            Content = body, PrimaryButtonText = "提交", CloseButtonText = "取消",
            IsPrimaryButtonEnabled = false, Tag = twoFactor,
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
            if (closeOnCancel) await RequestCloseAsync();
            return;
        }
        if (!twoFactor && _target is { } target)
        {
            _target = target with { Password = secret.Password };
            _pendingChallenge = null;
            StartStream();
        }
        else if (_pendingChallenge is { } pending)
        {
            _pendingChallenge = null;
            await PromptForAuthenticationAsync(pending.Type == "session_2fa_required", pending.IsRetry == true);
        }
        secret.Password = "";
    }

    private async void OnTimingPollTick(object? sender, object e)
    {
        ulong handle = _rdSession;
        if (handle == 0 || _pollingStreamMetrics || !_mediaReady) return;
        _pollingStreamMetrics = true;
        try
        {
            var stats = await Task.Run(() => _shell.RustDesk.GetStats(handle));
            if (_rdSession != handle || !_mediaReady) return;
            if (!string.IsNullOrWhiteSpace(stats.RouteTag)) SetLiveRoute(stats.RouteTag);
            _qualityPanel?.UpdateRemote(stats);
            _capsuleBar.UpdateTelemetry(stats.Fps, stats.RttMs,
                $"{stats.Codec} · {stats.Width}×{stats.Height} · {stats.BitrateKbps:F0} kbps");
            if (stats.Width > 0 && stats.Height > 0)
            {
                _inputRouter.RemoteVideoWidth = (int)stats.Width;
                _inputRouter.RemoteVideoHeight = (int)stats.Height;
            }
            if (_showTelemetryOsd)
            {
                OsdFpsLine.Text = $"{stats.Fps:F1} FPS · RTT {stats.RttMs:F1} ms";
                OsdTimingLine.Text = $"{stats.Codec} · {stats.Width}×{stats.Height}";
                OsdBottleneckLine.Text = $"{stats.BitrateKbps:F0} kbps";
            }
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession != handle || !_mediaReady) return;
            _timingPollTimer.Stop();
            _qualityPanel?.Reset("统计不可用");
            _capsuleBar.SetNotice(error.Message);
        }
        finally { _pollingStreamMetrics = false; }
    }

    private void SetLiveRoute(string tag)
    {
        _capsuleBar.SetLiveRouteTag(tag);
        _qualityPanel?.SetRoute(_capsuleBar.RouteLabel);
    }

    private async Task StartPreviewAsync()
    {
        StopPreview();
        await _streamCleanup;
        if (_disconnectNotified) return;

        var preview = new LocalSurfacePreview();
        preview.TelemetryUpdated += sample => UpdateTelemetryHud(preview, sample);
        preview.ErrorOccurred += err => DispatcherQueue.TryEnqueue(() =>
        {
            if (_disconnectNotified) return;
            ShowConnectionError(err);
        });

        try
        {
            var surface = await PrepareSurfaceAsync(local: true);
            if (surface is null) return;
            await Task.Run(() => preview.StartForComposition(surface, _activeTargetFps));
            if (!_disconnectNotified) _preview = preview;
        }
        finally
        {
            if (!ReferenceEquals(_preview, preview)) await Task.Run(preview.Dispose);
        }
    }

    private void UpdateTelemetryHud(LocalSurfacePreview preview, LoopbackTelemetry t)
    {
        string jank = ClassifyLoopbackJank(t);
        _diagnostics.RecordPerfSample(t.RenderFps, t.CaptureFps, t.RenderMs, t.CaptureMs, t.CaptureWidth, t.CaptureHeight, t.PixelFormat, jank);
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_disconnectNotified || !ReferenceEquals(_preview, preview)) return;
            if (t.RenderFps > 0)
            {
                ErrorOverlay.Visibility = Visibility.Collapsed;
                _qualityPanel?.UpdatePreview(t);
            }
            _capsuleBar.UpdateTelemetry(t.RenderFps, t.RenderMs,
                $"{t.RenderFps:F0} FPS · 采集 {t.CaptureFps:F0} FPS · {t.CaptureWidth}×{t.CaptureHeight}");
            if (_showTelemetryOsd)
            {
                OsdFpsLine.Text = $"显示 {t.RenderFps:F1} FPS · 刷新率 {_displayRefreshHz} Hz";
                OsdTimingLine.Text = $"显示 {t.RenderMs:F2} ms · 采集 {t.CaptureMs:F2} ms · 丢帧 {t.DroppedFrames}";
                OsdBottleneckLine.Text = $"{t.CaptureWidth}×{t.CaptureHeight} · {t.PixelFormat}";
            }
        });
    }

    internal static string ClassifyLoopbackJank(LoopbackTelemetry sample)
    {
        if (sample.DroppedFrames == 0 && sample.RenderMs <= 4.5 && sample.CaptureMs <= 8.0) return "healthy";
        return sample.DroppedFrames > 4 ? "frame_loss" : (sample.RenderMs > 6.5 ? "render" : "capture");
    }


    private void StopPreview()
    {
        if (_preview is not { } preview) return;
        _preview = null;
        _qualityPanel?.Reset("等待中");
        _streamCleanup = Task.Run(preview.Dispose);
    }
    private void StopRemoteClient()
    {
        _timingPollTimer.Stop();
        _mediaReady = false;
        if (_keyboardHook is { } hook) hook.InputActive = false;
        _directFlipWindow?.Close();
        ClearTool();
        ulong handle = _rdSession;
        if (handle == 0) return;
        var input = _rdInput;
        var frames = _rdFrames;
        if (input is not null)
        {
            input.DiscardPendingActions();
            _inputRouter.ReleaseAllInputs(input);
        }
        _rdSession = 0;
        _rdInput = null;
        _rdFrames = null;
        _streamCleanup = Task.Run(async () =>
        {
            if (input is not null) await input.StopAsync();
            try { _shell.RustDesk.Disconnect(handle); }
            finally { frames?.Dispose(); }
        });
    }


    private void OnSwapChainPanelSizeChanged(object sender, SizeChangedEventArgs e)
    {
        uint w = (uint)Math.Max(64, Math.Round(e.NewSize.Width * StreamSwapChainPanel.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(e.NewSize.Height * StreamSwapChainPanel.CompositionScaleY));
        _preview?.RequestResize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
        _rdFrames?.Resize(w, h, StreamSwapChainPanel.CompositionScaleX, StreamSwapChainPanel.CompositionScaleY);
    }

    private void OnSwapChainPanelScaleChanged(SwapChainPanel sender, object args)
    {
        uint w = (uint)Math.Max(64, Math.Round(sender.ActualWidth * sender.CompositionScaleX));
        uint h = (uint)Math.Max(64, Math.Round(sender.ActualHeight * sender.CompositionScaleY));
        _preview?.RequestResize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
        _rdFrames?.Resize(w, h, sender.CompositionScaleX, sender.CompositionScaleY);
    }

    private void OnVideoPointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _pointerOverVideo = true;
        IntPtr hCursor = Volatile.Read(ref _activeHardwareCursor);
        if (hCursor != IntPtr.Zero) SetCursor(hCursor);
    }

    private void OnVideoPointerExited(object sender, PointerRoutedEventArgs e) => _pointerOverVideo = false;
    private void OnVideoPointerMoved(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerMoved(sink, e); }
    private void OnVideoPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        RestoreVideoFocus();
        if (AllowRemoteInput && InputSink is { } client) _inputRouter.OnPointerPressed(client, e);
    }
    private void OnVideoPointerReleased(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerReleased(sink, e); }
    private void OnVideoPointerCaptureLost(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerCaptureLost(sink); }
    private void OnVideoPointerWheelChanged(object sender, PointerRoutedEventArgs e) { if (AllowRemoteInput && InputSink is { } sink) _inputRouter.OnPointerWheelChanged(sink, e); }
    private void OnRootPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_hudMenuOpen || VideoInputSurface.FocusState == FocusState.Unfocused ||
            !AllowRemoteInput || InputSink is not { } client) return;
        e.Handled = true;
        _inputRouter.OnKey(client, e, true);
    }

    private void OnRootPreviewKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (_hudMenuOpen || VideoInputSurface.FocusState == FocusState.Unfocused ||
            !AllowRemoteInput || InputSink is not { } client) return;
        e.Handled = true;
        _inputRouter.OnKey(client, e, false);
    }

    private void RestoreVideoFocus()
    {
        if (_hudMenuOpen || _disconnectNotified || IsTool || _authDialog is not null) return;
        bool focused = VideoInputSurface.Focus(FocusState.Programmatic);
        if (_keyboardHook is { } hook) hook.InputActive = focused && InputSink is not null;
    }

    private void OnVideoLostFocus(object sender, RoutedEventArgs e)
    {
        if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
        if (_keyboardHook is { } hook && VideoInputSurface.FocusState == FocusState.Unfocused)
            hook.InputActive = false;
    }

    private void SetHudMenuOpen(bool open)
    {
        _hudMenuOpen = open;
        if (open)
        {
            if (_keyboardHook is { } hook) hook.InputActive = false;
            if (InputSink is { } client) _inputRouter.ReleaseAllInputs(client);
        }
        else RestoreVideoFocus();
    }

    private void ToggleViewOnly() => SetViewOnly(!IsViewOnly);

    internal void SetViewOnly(bool value)
    {
        if (!value && !MayControl) return;
        _inputRouter.SetViewOnly(value, InputSink);
        if (_keyboardHook is { } hook) hook.IsViewOnly = IsViewOnly;
        _capsuleBar.SetViewOnly(IsViewOnly);
    }

    private void ApplyKeyboardMapping(KeyboardMapping mapping)
    {
        _inputRouter.SetMapping(mapping, InputSink);
        if (_keyboardHook is { } hook) hook.CaptureSystemShortcuts = mapping.PassSystemShortcuts;
    }

    private async void SendLiveReconfigure(string? preset = null, uint? displayIndex = null)
    {
        ulong handle = _rdSession;
        if (!_mediaReady)
        {
            _capsuleBar.SetNotice("远端连接建立后即可调整串流参数。");
            return;
        }

        try
        {
            if (preset is { } selectedPreset)
            {
                _activePreset = selectedPreset;
                _activeTargetFps = AppShellController.PresetTargetFps(selectedPreset);
                _shell.StreamPreset = selectedPreset;
                _shell.TargetFps = _activeTargetFps;
                _capsuleBar.SetTargetPreset(selectedPreset);
                _dismissedWarningKey = null;
                UpdateHighFpsWarning();

                string? peerId = _target?.PeerId is { Length: > 0 } rawPeerId && !rawPeerId.Contains(':')
                    ? rawPeerId
                    : null;
                var result = await _shell.RustDesk.SetStreamPresetAsync(selectedPreset, peerId, handle);
                if (_rdSession != handle) return;
                if (result.TargetFps > 0)
                {
                    _activeTargetFps = result.TargetFps;
                    _shell.TargetFps = result.TargetFps;
                }
            }
            if (displayIndex is { } display)
            {
                await Task.Run(() => _shell.RustDesk.SwitchDisplay(handle, display));
                if (_rdSession != handle) return;
                _activeDisplayIndex = display;
                _dismissedWarningKey = null;
                UpdateHighFpsWarning();
            }
        }
        catch (KfrRdBridgeException error) { _capsuleBar.SetNotice(error.Message); }
    }

    private static string FormatDisplayLabel(KfrRdDisplay display)
    {
        string hz = display.RefreshRateHz > 0 ? $" · {display.RefreshRateHz}Hz" : "";
        string kind = display.IsVirtual ? " · 虚拟屏" : "";
        return $"{display.Name} · {display.Width}×{display.Height}{hz}{kind}";
    }

    private void UpdateHighFpsWarning()
    {
        if (IsLocalPreview || IsTool) return;
        KfrRdDisplay? current = _remoteDisplays.FirstOrDefault(d => d.Index == _activeDisplayIndex);
        int targetFps = AppShellController.PresetTargetFps(_activePreset);

        string? warningKey = null;
        string? title = null;
        string? message = null;

        if (current is { IsVirtual: true } &&
            ((current.RefreshRateHz > 0 && targetFps > current.RefreshRateHz) || targetFps > _displayRefreshHz))
        {
            int limitHz = current.RefreshRateHz > 0 ? Math.Min(current.RefreshRateHz, _displayRefreshHz) : _displayRefreshHz;
            warningKey = $"virtual:{current.Index}:{_activePreset}:{limitHz}";
            title = "虚拟显示器高刷新率提示";
            message = $"当前为虚拟显示器，目标 {targetFps}Hz 高于物理刷新率（{limitHz}Hz），将显著增加 GPU 与带宽负载。";
        }
        else if (_activePreset == "ultra_240")
        {
            warningKey = $"ultra:{_activeDisplayIndex}";
            title = "高帧率负载提示";
            message = "极速原画（165/240Hz）会显著提升 GPU 编解码与网络带宽占用，若出现掉帧可切换回流畅高刷。";
        }

        if (warningKey is null || warningKey == _dismissedWarningKey)
        {
            StreamWarningBar.IsOpen = false;
            StreamWarningBar.Visibility = Visibility.Collapsed;
            return;
        }

        StreamWarningBar.Tag = warningKey;
        StreamWarningBar.Title = title!;
        StreamWarningBar.Message = message!;
        StreamWarningBar.Visibility = Visibility.Visible;
        StreamWarningBar.IsOpen = true;
    }

    private void OnStreamWarningBarClosed(InfoBar sender, InfoBarClosedEventArgs args)
    {
        if (args.Reason == InfoBarCloseReason.CloseButton && sender.Tag is string key)
            _dismissedWarningKey = key;
        sender.Visibility = Visibility.Collapsed;
        RestoreVideoFocus();
    }

    private void InstallCursorSubclass()
    {
        if (_cursorSubclassHwnd != IntPtr.Zero) return;
        IntPtr hwnd = WindowNative.GetWindowHandle(this);
        IntPtr xamlBridge = FindWindowExW(hwnd, IntPtr.Zero, "Microsoft.UI.Content.DesktopChildSiteBridge", null);
        IntPtr target = xamlBridge != IntPtr.Zero ? xamlBridge : hwnd;
        if (target != IntPtr.Zero && SetWindowSubclass(target, _cursorSubclassProc, CursorSubclassId, 0))
            _cursorSubclassHwnd = target;
    }

    private void RemoveCursorSubclass()
    {
        if (_cursorSubclassHwnd == IntPtr.Zero) return;
        RemoveWindowSubclass(_cursorSubclassHwnd, _cursorSubclassProc, CursorSubclassId);
        _cursorSubclassHwnd = IntPtr.Zero;
    }

    private IntPtr OnCursorSubclassMessage(
        IntPtr hWnd, uint uMsg, IntPtr wParam, IntPtr lParam, nuint uIdSubclass, nuint dwRefData)
    {
        if (uMsg == WM_SETCURSOR && ((int)(lParam.ToInt64() & 0xFFFF)) == HTCLIENT)
        {
            IntPtr hCursor = Volatile.Read(ref _activeHardwareCursor);
            if (_pointerOverVideo && hCursor != IntPtr.Zero)
            {
                SetCursor(hCursor);
                return (IntPtr)1;
            }
        }
        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }

    private void ApplyHardwareCursor(IntPtr hCursor)
    {
        Volatile.Write(ref _activeHardwareCursor, hCursor);
        if (_pointerOverVideo && hCursor != IntPtr.Zero) SetCursor(hCursor);
        _directFlipWindow?.SetRemoteCursor(hCursor);
    }

    private void ClearHardwareCursor()
    {
        Volatile.Write(ref _activeHardwareCursor, IntPtr.Zero);
        _cursorCache.ClearActive();
        _directFlipWindow?.SetRemoteCursor(IntPtr.Zero);
    }

    private async void TogglePrivacy()
    {
        ulong handle = _rdSession;
        bool next = !_remotePrivacyEnabled;
        if (await RunRustDeskCommandAsync(handle, () => _shell.RustDesk.SetPrivacyMode(handle, next)))
        {
            _remotePrivacyEnabled = next;
            _capsuleBar.SetPrivacyActive(next);
        }
    }

    private async void ToggleRemoteMute()
    {
        ulong handle = _rdSession;
        bool next = !_remoteAudioMuted;
        if (await RunRustDeskCommandAsync(handle, () => _shell.RustDesk.SetAudioMute(handle, next)))
        {
            _remoteAudioMuted = next;
            _capsuleBar.SetMuted(next);
        }
    }


    private void SendSystemKeyChord(StreamKeyChord chord)
    {
        if (!AllowRemoteInput || InputSink is not { } input) return;
        switch (chord)
        {
            case StreamKeyChord.Sas:
                ulong handle = _rdSession;
                _ = RunRustDeskCommandAsync(handle, () => _shell.RustDesk.SendSas(handle));
                break;
            case StreamKeyChord.WinOrCmd:
                input.SendKey(0xE05B, true, 0x08);
                input.SendKey(0xE05B, false, 0x00);
                break;
            case StreamKeyChord.AltTab:
                input.SendKey(0x0038, true, 0x04);
                input.SendKey(0x000F, true, 0x04);
                input.SendKey(0x000F, false, 0x04);
                input.SendKey(0x0038, false, 0x00);
                break;
            case StreamKeyChord.LockScreen:
                if (_session.Device.Platform == DevicePlatform.Macos)
                {
                    input.SendKey(0x001D, true, 0x02);
                    input.SendKey(0xE05B, true, 0x0A);
                    input.SendKey(0x0010, true, 0x0A);
                    input.SendKey(0x0010, false, 0x0A);
                    input.SendKey(0xE05B, false, 0x02);
                    input.SendKey(0x001D, false, 0x00);
                }
                else
                {
                    input.SendKey(0xE05B, true, 0x08);
                    input.SendKey(0x0026, true, 0x08);
                    input.SendKey(0x0026, false, 0x08);
                    input.SendKey(0xE05B, false, 0x00);
                }
                break;
        }
    }

    private void ToggleFullScreen()
    {
        _isFullScreen = !_isFullScreen;
        AppWindow.SetPresenter(_isFullScreen ? AppWindowPresenterKind.FullScreen : AppWindowPresenterKind.Overlapped);
    }

    private void ToggleOsd()
    {
        _showTelemetryOsd = !_showTelemetryOsd;
        TelemetryOsdPanel.Visibility = _showTelemetryOsd ? Visibility.Visible : Visibility.Collapsed;
        _capsuleBar.SetOsdVisible(_showTelemetryOsd);
    }

    private void ToggleExcludeSelf()
    {
        bool exclude = !_excludeSelfFromCapture;
        if (!ApplyCaptureExclusion(exclude)) return;
        _excludeSelfFromCapture = exclude;
        _capsuleBar.SetExcludeSelf(_excludeSelfFromCapture);
    }

    private bool ApplyCaptureExclusion(bool exclude)
    {
        if (SetWindowDisplayAffinity(WindowNative.GetWindowHandle(this), exclude ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE))
            return true;
        _capsuleBar.SetNotice("无法更改本机预览的窗口采集设置。");
        return false;
    }

    private async void OpenDirectFlipHwnd()
    {
        if (_directFlipWindow is not null || _startingStream) return;
        if (!IsLocalPreview)
        {
            if (_rdFrames is null || !_mediaReady)
            {
                _capsuleBar.SetNotice("远端画面就绪后可打开独立显示窗口。");
                return;
            }
            LaunchDirectFlipHwnd();
            return;
        }
        StopPreview();
        _startingStream = true;
        try { await _streamCleanup; }
        catch (Exception ex)
        {
            if (!_disconnectNotified)
            {
                ErrorDetailText.Text = ex.Message;
                ErrorOverlay.Visibility = Visibility.Visible;
            }
            return;
        }
        finally { _startingStream = false; }
        if (_disconnectNotified) return;
        LaunchDirectFlipHwnd();
    }

    private void LaunchDirectFlipHwnd()
    {
        _directFlipWindow = new DirectFlipStreamWindow();
        _directFlipWindow.Closed += () =>
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                _directFlipWindow = null;
                if (!_disconnectNotified && IsLocalPreview) StartStream();
            });
        };
        _directFlipWindow.Launch(_session.Device.DisplayName, _activeTargetFps, _allowTearing,
            IsLocalPreview && _excludeSelfFromCapture, _diagnostics, _rdFrames);
        IntPtr currentCursor = Volatile.Read(ref _activeHardwareCursor);
        if (currentCursor != IntPtr.Zero) _directFlipWindow.SetRemoteCursor(currentCursor);
    }

    private async void OnRetryCaptureClick(object sender, RoutedEventArgs e)
    {
        if (_startingStream || _authDialog is not null || _disconnectNotified) return;
        if (IsLocalPreview)
        {
            _lastErrorCode = null;
            _lastDiagnosticReport = null;
            ErrorOverlay.Visibility = Visibility.Collapsed;
            StartStream();
        }
        else
        {
            await PromptForAuthenticationAsync(twoFactor: false, isRetry: false, closeOnCancel: false);
        }
    }

    internal Task RequestCloseAsync() => _closing ??= CloseStreamAsync();

    private async Task CloseStreamAsync()
    {
        if (_disconnectNotified) return;
        _disconnectNotified = true;
        await Task.Yield();
        _shell.KeyboardMappingChanged -= ApplyKeyboardMapping;
        _shell.RustDesk.EventReceived -= OnRustDeskEvent;
        _dragDrop.Dispose();
        _capsuleBar.Stop();
        _keyboardHook?.Dispose(); _keyboardHook = null;
        _authDialog?.Hide();
        Volatile.Write(ref _activeHardwareCursor, IntPtr.Zero);
        RemoveCursorSubclass();
        _directFlipWindow?.SetRemoteCursor(IntPtr.Zero);
        _directFlipWindow?.Close(); _directFlipWindow = null;
        StopPreview(); StopRemoteClient();
        try { await Task.WhenAll(_streamStart, _streamCleanup); }
        catch (Exception ex) { System.Diagnostics.Trace.TraceError(ex.Message); }
        _cursorCache.Dispose();
        _onDisconnected(this);
        _allowClose = true;
        Close();
    }
    private async Task<bool> RunRustDeskCommandAsync(ulong handle, Action command)
    {
        if (!_mediaReady || handle == 0)
        {
            _capsuleBar.SetNotice("请等待远端画面连接。");
            return false;
        }
        try
        {
            await Task.Run(command);
            return _rdSession == handle;
        }
        catch (KfrRdBridgeException error)
        {
            if (_rdSession == handle) _capsuleBar.SetNotice(error.Message);
            return false;
        }
    }


    private sealed class RustDeskInput : IStreamInputSink
    {
        private readonly Channel<(object Payload, bool Release)> _events =
            Channel.CreateUnbounded<(object, bool)>(new() { SingleReader = true });
        private readonly Task _worker;
        private volatile bool _discardActions;

        internal RustDeskInput(KfrRdBridgeClient bridge, ulong handle, Action<string> onError)
        {
            _worker = Task.Run(async () =>
            {
                bool reported = false;
                await foreach (var (payload, release) in _events.Reader.ReadAllAsync())
                {
                    if (_discardActions && !release) continue;
                    try { bridge.SendInput(handle, payload); reported = false; }
                    catch (KfrRdBridgeException error)
                    {
                        if (!reported) onError(error.Message);
                        reported = true;
                    }
                }
            });
        }

        internal Task StopAsync()
        {
            _events.Writer.TryComplete();
            return _worker;
        }

        internal void DiscardPendingActions() => _discardActions = true;

        public void SendMouseAbs(double x, double y) => _events.Writer.TryWrite((new { type = "mouse_move", x, y }, false));
        public void SendMouseButton(int button, bool pressed) => _events.Writer.TryWrite((new { type = "mouse_button", button, pressed }, !pressed));
        public void SendMouseWheel(int x, int y) => _events.Writer.TryWrite((new { type = "mouse_wheel", x, y }, false));
        public void SendKey(ushort scancode, bool pressed, byte modifiers) =>
            _events.Writer.TryWrite((new { type = "key", scancode, pressed, modifiers }, !pressed));
    }
}
